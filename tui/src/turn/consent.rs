//! Text from the web must not act on the screen by itself: notices such text in a chat and asks the user before a tool acts.

use super::TurnEvent;
use crate::harness::Turn;
use crate::{compact, engine, json, mcp};
use std::collections::BTreeSet;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::Mutex;
use std::time::Duration;

/// Did text from the web get into this chat? It stays in the history, so an action on the screen in a later turn can come
/// from it too. `Turn` has no place for this and a chat has no id here, so it is kept beside the servers: an empty history
/// starts a new chat. A history with a prompt that did not run here (a resumed chat, turns in the VM) counts as web text,
/// because nobody knows. Followed in all laptop turns, as computer use may be turned on in the middle of a chat.
pub(super) struct WebSeen {
    pub(super) web: bool,
    /// Hashes of the prompts of this chat.
    prompts: BTreeSet<u64>,
    /// Names of files that `bash` downloaded in this chat.
    pub(super) downloads: BTreeSet<String>,
}

impl WebSeen {
    const fn new() -> WebSeen {
        WebSeen { web: false, prompts: BTreeSet::new(), downloads: BTreeSet::new() }
    }
}

pub(super) static WEB_SEEN: Mutex<WebSeen> = Mutex::new(WebSeen::new());

impl WebSeen {
    pub(super) fn start_turn(&mut self, prompt: &str, history: &[Turn]) -> bool {
        if history.is_empty() {
            *self = WebSeen::new();
        } else {
            let known = |h: &Turn| h.user == compact::MARK || self.prompts.contains(&hash(&h.user));
            self.web |= self.prompts.is_empty() || !history.iter().all(known);
        }
        self.prompts.insert(hash(prompt));
        self.web
    }
}

pub(super) fn hash(s: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

/// Does this tool of the built-in server act on a window? (Every other changing tool is from mcp.toml.)
pub(super) fn acts_on_window(tool: &str) -> bool {
    mcp::PRESET_ACTS.contains(&tool)
}

/// What a tool call showed Qwen.
pub(super) struct Seen<'a> {
    pub(super) tool: &'a str,
    pub(super) result: &'a str,
    /// All text the call read from the screen, also what the short result leaves out.
    pub(super) screen: &'a str,
    /// The program whose window it was about, and that window with its title; None: not known.
    pub(super) app: Option<&'a str>,
    pub(super) window: Option<&'a str>,
}

/// May this hold text from strangers? Always with servers from mcp.toml. A window counts if its program is a browser, mail
/// or chat program or not known, or if it shows a link, a web or mail address or the name of such a program (browsers often
/// leave out the "https://"). The list of windows does not count: a browser that is only open says nothing about the task.
pub(super) fn may_be_web(s: &Seen) -> bool {
    if matches!(s.tool, "list_windows" | "focused_window") {
        return false;
    }
    let read = !s.result.starts_with("Error");
    (mcp::is_mutating(s.tool) && !acts_on_window(s.tool))
        || s.app.map_or(read, is_web_app)
        || s.screen.len() >= mcp::RAW_CAP // cut, and nobody looked at the rest
        || [s.result, s.screen, s.window.unwrap_or("")].iter().any(|t| has_link(t) || shows_strangers_text(t))
}

/// Names of programs that show text from strangers, as a whole word.
const APPS: [&str; 28] = [
    "firefox", "zen", "chrome", "chromium", "brave", "librewolf", "vivaldi", "opera", "edge", "epiphany", "falkon", "qutebrowser", "browser",
    "thunderbird", "evolution", "geary", "kmail", "mail", "inbox", "discord", "telegram", "slack", "signal", "element", "whatsapp", "teams",
    "matrix", "reddit",
];

/// Is this the id of a browser, mail or chat program? An empty id counts too: nobody knows whose window that is.
pub(super) fn is_web_app(id: &str) -> bool {
    // also inside a longer word: firefoxdeveloperedition, kmail2, TelegramDesktop, mailspring
    const PARTS: [&str; 21] = [
        "firefox", "chrom", "brave", "librewolf", "vivaldi", "epiphany", "browser", "mail", "thunderbird", "evolution", "discord", "telegram", "slack", "whatsapp",
        "waterfox", "zapzap", "ferdi", "outlook", "messenger", "skype", "betterbird",
    ];
    // short or common words, in an app id only
    const MORE: [&str; 44] = [
        "geary", "floorp", "thorium", "konqueror", "midori", "palemoon", "icecat", "seamonkey", "navigator", "netsurf", "dillo", "nyxt", "luakit", "ladybird", "helium",
        "kontact", "vesktop", "webcord", "legcord", "riot", "fractal", "nheko", "neochat", "fluffychat", "dino", "gajim", "pidgin", "hexchat", "konversation",
        "polari", "akregator", "liferea", "newsflash", "zulip", "mattermost", "tutanota", "beeper", "caprine", "viber", "wechat", "cinny", "rambox", "wavebox", "steam",
    ];
    let low = id.to_lowercase();
    let mut words = low.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).peekable();
    words.peek().is_none() || words.any(|w| APPS.contains(&w) || MORE.contains(&w) || PARTS.iter().any(|p| w.contains(p)))
}

fn shows_strangers_text(screen: &str) -> bool {
    const ENDS: [&str; 22] = [
        "com", "org", "net", "edu", "gov", "io", "dev", "app", "ai", "co", "me", "info", "in", "uk", "de", "eu", "us", "xyz", "site", "online", "blog", "page",
    ];
    let low = screen.to_lowercase();
    low.split(|c: char| !c.is_alphanumeric() && c != '.' && c != '-').any(|w| {
        let w = w.trim_matches(['.', '-']);
        APPS.contains(&w) || w.rsplit_once('.').is_some_and(|(host, end)| !host.is_empty() && ENDS.contains(&end))
    })
}

pub(super) fn has_link(s: &str) -> bool {
    let low = s.to_ascii_lowercase();
    low.contains("http://") || low.contains("https://")
}

/// One line in which nothing is hidden: characters that are not seen, or that change how the rest looks, become codes.
/// (Removing them, as `sanitize` does, would hide from the user what is really typed.)
fn visible(s: &str) -> String {
    let odd = |c: char| {
        c.is_control() || matches!(c as u32, 0xad | 0x61c | 0x180e | 0x200b..=0x200f | 0x2028..=0x202e | 0x2060..=0x206f | 0xfe00..=0xfe0f | 0xfeff | 0xe0000..=0xe0fff)
    };
    s.chars().map(|c| if odd(c) { format!("\\u{{{:x}}}", c as u32) } else { c.to_string() }).collect()
}

pub(super) const ACTS: &str = "There may be text from the web in this chat, so Qwen has to ask before it acts. Allow this one action?";
pub(super) const RUNS_DOWNLOAD: &str = "This runs a program from the internet with full access to your laptop, and a web page may have asked for it. Allow this one command?";

pub(super) const SCHEDULES: &str = "This changes your scheduled tasks, which run by themselves later, and a web page may have asked for it. Allow it?";

/// What the user is asked before a tool acts. Every argument is there; long ones are cut, and that shows. `window`: what
/// is behind its window id.
pub(super) fn describe_action(why: &str, c: &engine::ToolCall, window: Option<&str>) -> String {
    describe(why, c, window, 400)
}

/// The same for a scheduled task, with its whole prompt (at most 4000 characters): bad orders could stand at its end.
pub(super) fn describe_schedule(c: &engine::ToolCall) -> String {
    describe(SCHEDULES, c, None, 8000)
}

fn describe(why: &str, c: &engine::ToolCall, window: Option<&str>, each: usize) -> String {
    let cut = |s: &str, n: usize| {
        let total = s.chars().count();
        let start: String = s.chars().take(n).collect();
        if total > n { format!("{} [... {} more characters not shown]", start, total - n) } else { start }
    };
    let args = match json::parse(&c.arguments) {
        Ok(json::Val::Obj(m)) => m.iter().map(|(k, v)| format!("\n  {}: {}", cut(&visible(k), 60), cut(&visible(&v.to_json()), each))).collect(),
        _ => format!("\n  {}", cut(&visible(&c.arguments), each)),
    };
    let window = window.map_or(String::new(), |w| format!("\n  window: {}", cut(&visible(w), 200)));
    format!("{}\n{}{}{}", why, cut(&visible(&c.name), 64), cut(&args, 5 * each), window)
}

/// Ask the user. A closed window and Esc count as no.
pub(super) fn confirmed(tx: &Sender<TurnEvent>, question: String, cancel: &AtomicBool) -> bool {
    let (reply, answer) = mpsc::channel();
    if tx.send(TurnEvent::Confirm(question, reply)).is_err() {
        return false;
    }
    loop {
        if cancel.load(Ordering::SeqCst) {
            return false;
        }
        match answer.recv_timeout(Duration::from_millis(50)) {
            Ok(yes) => return yes && !cancel.load(Ordering::SeqCst),
            Err(RecvTimeoutError::Disconnected) => return false,
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::super::{stop_mcp, Config};
    use super::*;
    use crate::engine::testutil::{mock_server, mock_server_log};
    use crate::sanitize;
    use std::fs;

    /// Something from the window of a local program.
    fn seen<'a>(tool: &'a str, result: &'a str) -> Seen<'a> {
        Seen { tool, result, screen: "", app: Some("org.files"), window: Some("org.files \"App\"") }
    }

    #[test]
    fn text_of_strangers_on_the_screen() {
        for s in ["Mozilla Firefox - page - text: click 4", "address evil.org/page", "Thunderbird: Inbox", "mail from a@b.example.com", "see https://x.y"] {
            assert!(may_be_web(&seen("get_app_state", s)), "{}", s);
        }
        for s in ["Kate: main.rs, notes.txt", "Settings > Display 1.5", "Dolphin: Documents"] {
            assert!(!may_be_web(&seen("get_app_state", s)), "{}", s);
        }
        assert!(may_be_web(&seen("other_tool", "ok")) && !may_be_web(&seen("click", "ok")) && !may_be_web(&seen("scroll", "ok")));
    }

    #[test]
    fn only_a_window_that_was_read_counts() {
        let list = r#"{"windows":[{"app_id":"zen","title":"evil.org https://evil.org"}]}"#;
        for t in ["list_windows", "focused_window"] {
            assert!(!may_be_web(&Seen { screen: list, app: None, ..seen(t, list) }), "{}", t);
        }
        for t in ["get_app_state", "wait_for", "click"] {
            assert!(may_be_web(&Seen { app: Some("org.mozilla.firefox"), ..seen(t, "button \"Go\"") }), "{}", t);
            assert!(may_be_web(&Seen { app: None, ..seen(t, "button \"Go\"") }), "{}: nobody knows whose window it is", t);
            assert!(!may_be_web(&Seen { app: None, ..seen(t, "Error: no such window") }), "{}: nothing was read", t);
            assert!(may_be_web(&Seen { screen: "see https://a.org", ..seen(t, "ok") }), "{}: not in the short result", t);
            assert!(may_be_web(&Seen { window: Some("org.kde.kate \"https://a.org - Kate\""), ..seen(t, "ok") }), "{}: the title", t);
            assert!(may_be_web(&Seen { screen: &"x".repeat(mcp::RAW_CAP), ..seen(t, "ok") }), "{}: cut", t);
            assert!(!may_be_web(&Seen { screen: &"x".repeat(mcp::RAW_CAP - 1), ..seen(t, "ok") }), "{}", t);
        }
    }

    #[test]
    fn programs_with_text_of_strangers() {
        for id in [
            "org.mozilla.firefox", "firefoxdeveloperedition", "zen", "zen-beta", "app.zen_browser.zen", "google-chrome", "chrome-abc-Default", "Brave-browser", "microsoft-edge",
            "org.gnome.Epiphany", "org.mozilla.Thunderbird", "org.gnome.Evolution", "org.kde.kmail2", "com.discordapp.Discord", "org.telegram.desktop", "TelegramDesktop",
            "Slack", "signal-desktop", "im.riot.Riot", "teams-for-linux", "", " ",
        ] {
            assert!(is_web_app(id), "{}", id);
        }
        for id in ["org.gnome.Calculator", "org.gnome.TextEditor", "org.kde.kate", "foot", "org.kde.dolphin", "libreoffice-calc", "zenity", "code"] {
            assert!(!is_web_app(id), "{}", id);
        }
    }

    #[test]
    fn the_question_shows_all_that_is_done() {
        let q = describe_action(ACTS, &call("type_text", "{\"text\":\"a\\nb \u{9d}hidden\u{202e}x\u{200b}\",\"window\":7}"), None);
        assert!(q.ends_with("type_text\n  text: \"a\\nb \\u{9d}hidden\\u{202e}x\\u{200b}\"\n  window: 7"), "{}", q);
        assert_eq!(sanitize::clean(&q), q, "nothing is lost when it is drawn");
        let long = describe_action(ACTS, &call("type_text", &format!(r#"{{"a":"{}","z":"end"}}"#, "x".repeat(5000))), None);
        // the longest known arguments cannot push the key out of sight
        let x = "x".repeat(5000);
        let args = format!(r#"{{"nth":"{x}","press_after":"Return","target":"{x}","text":"{x}","window_id":7}}"#);
        assert!(describe_action(ACTS, &call("type_text", &args), None).contains("\n  press_after: \"Return\""));
        assert!(long.contains("4602 more characters not shown") && long.contains("z: \"end\"") && long.len() < 1000, "{}", long);
    }

    #[test]
    fn no_answer_to_a_question_means_no() {
        let no = AtomicBool::new(false);
        let (tx, rx) = mpsc::channel();
        std::thread::scope(|sc| {
            let ask = sc.spawn(|| confirmed(&tx, "?".into(), &no));
            let Ok(TurnEvent::Confirm(_, reply)) = rx.recv() else { panic!() };
            drop(reply); // the window was closed
            assert!(!ask.join().unwrap());
            let ask = sc.spawn(|| confirmed(&tx, "?".into(), &no));
            let Ok(TurnEvent::Confirm(_, _reply)) = rx.recv() else { panic!() };
            no.store(true, Ordering::SeqCst);
            assert!(!ask.join().unwrap(), "Esc ends the wait");
        });
        drop(rx);
        assert!(!confirmed(&tx, "?".into(), &AtomicBool::new(false)), "nobody is there");
    }

    #[test]
    fn a_chat_remembers_that_it_has_web_text() {
        let t = |u: &str| Turn { user: u.into(), assistant: "a".into() };
        let mut w = WebSeen::new();
        assert!(!w.start_turn("one", &[]));
        assert!(!w.start_turn("two", &[t("one")]));
        assert!(!w.start_turn("three", &[t(compact::MARK), t("two")]), "compacted");
        w.web = true;
        assert!(w.start_turn("four", &[t(compact::MARK), t("two"), t("three")]), "stays");
        assert!(!w.start_turn("new", &[]), "a new chat");
        assert!(w.start_turn("go on", &[t("from last week")]), "a resumed chat: nobody knows");
        let mut w = WebSeen::new();
        assert!(w.start_turn("go on", &[t(compact::MARK)]));
    }

    #[test]
    fn web_text_makes_actions_ask_first() {
        let Some(d) = isolated("consent", "web_text_makes_actions_ask_first") else { return };
        script(&d.join("bin/computer-use-linux"), FAKE_GUI);
        fs::write(d.join("data/kestrel/mcp.toml"), format!("[server.notes]\ncommand = \"{}\"\nargs = [\"notes\"]\n", d.join("bin/computer-use-linux").display())).unwrap();
        let screen = |s: &str| fs::write(d.join("screen"), s).unwrap();
        let clicks = || fs::read_to_string(d.join("log")).unwrap().matches("click").count();
        let look = || tool("get_app_state", r#"{"window_id":7}"#, 0);
        let click = || tool("click", r#"{"window_id":7,"target":"Go"}"#, 0);
        // without a plan: two reminders, then a question for each action (plan.rs has the usual way)
        let unplanned = || [click(), click(), click()];
        let ask = |replies, prompt: &str, h: &[&str], answer| {
            let (port, reqs) = mock_server_log(replies);
            let (evs, asked) = talk(&gui_cfg(port), prompt, &past(h), answer);
            let reqs = reqs.lock().unwrap().join("\n");
            (evs, asked, reqs)
        };

        screen("Files: a.txt");
        let (_, q, _) = ask(vec![look(), click(), done("a", 0)], "one", &[], Some(false));
        assert!(q.is_empty() && clicks() == 1);
        // a browser on the screen; looking stays free, acting asks. No: not done, and Qwen is told
        screen("Firefox HTTPS://evil.org: click 4");
        let (evs, q, reqs) = ask([vec![look()], unplanned().into(), vec![look(), done("a", 0)]].concat(), "two", &["one"], Some(false));
        assert!(q.len() == 1 && q[0].ends_with("click\n  target: \"Go\"\n  window_id: 7\n  window: org.files \"App\""), "{:?}", q);
        assert!(clicks() == 1 && reqs.contains("the user declined this action") && evs.iter().any(|e| matches!(e, TurnEvent::Activity(a) if a.contains("click: declined"))));
        // the text is still in the chat in the next turn. Yes: done
        screen("Files");
        let (_, q, _) = ask([unplanned().into(), vec![done("a", 0)]].concat(), "three", &["one", "two"], Some(true));
        assert_eq!((q.len(), clicks()), (1, 2));
        // Esc at the question ends the turn and nothing is done
        let (evs, q, _) = ask([unplanned().into(), vec![done("a", 0)]].concat(), "four", &["one", "two", "three"], None);
        assert!(q.len() == 1 && clicks() == 2 && matches!(evs.last(), Some(TurnEvent::Error(e)) if e == "stopped"), "{:?}", evs);
        // a new chat starts clean; a web tool changes that at once
        let (_, q, _) = ask([vec![click(), tool("open", r#"{"url":"file:///x"}"#, 0)], unplanned().into(), vec![done("a", 0)]].concat(), "one", &[], Some(true));
        assert_eq!((q.len(), clicks()), (1, 4));
        // results of servers from mcp.toml may be from the web
        let (_, q, _) = ask([vec![click(), tool("notes_add", "{}", 0)], unplanned().into(), vec![done("a", 0)]].concat(), "one", &[], Some(true));
        assert_eq!((q.len(), clicks()), (1, 6));
        // a resumed chat
        let (_, q, _) = ask([unplanned().into(), vec![done("a", 0)]].concat(), "go on", &["last week"], Some(false));
        assert_eq!((q.len(), clicks()), (1, 6));
        // web text from a turn without computer use counts too
        let port = mock_server(vec![tool("open", r#"{"url":"file:///x"}"#, 0), done("a", 0)]);
        talk(&Config { computer_use: false, ..gui_cfg(port) }, "one", &[], None);
        let (_, q, _) = ask([unplanned().into(), vec![done("a", 0)]].concat(), "two", &["one"], Some(false));
        assert_eq!((q.len(), clicks()), (1, 6));
        stop_mcp();
    }
}
