//! Text from the web must not act on the screen by itself: notices such text in a chat and asks the user before a tool acts.

use super::gate::in_task;
use super::{Past, TurnEvent};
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
/// starts a new chat, unless `Past` says that it is an old one whose first question was edited. A history with a prompt that did not run here (a resumed chat, turns in the VM) counts as web text,
/// because nobody knows. Followed in all laptop turns, as computer use may be turned on in the middle of a chat.
pub(super) struct WebSeen {
    pub(super) web: bool,
    /// Hashes of the user's words in the prompts of this chat: `/pack off` changes what stands behind them.
    prompts: BTreeSet<u64>,
    /// Names of files that `bash` downloaded in this chat.
    pub(super) downloads: BTreeSet<String>,
    /// Text of strangers that is not from the web: a PDF, a window. Counts for `may_leak` only.
    strange: bool,
    /// Local text got into this chat: files, output of commands, notes and old chats, windows.
    local: bool,
    /// A skill was opened in this chat.
    pub(super) skill: bool,
    /// What the user wrote in this chat, for the addresses in it.
    said: String,
    /// Addresses from search results and opened pages of earlier turns, and those of links on the pages.
    found: Vec<String>,
    links: Vec<String>,
    /// Page links opened since the last question about one.
    opened: usize,
}

/// Characters of `said` and addresses in `found` and `links` that are kept, the newest.
const SAID: usize = 200_000;
const ADDRESSES: usize = 3000;
/// Page links opened without a question: a site could offer one link per letter and so be told a text.
const FREE_LINKS: usize = 10;

impl WebSeen {
    const fn new() -> WebSeen {
        WebSeen {
            web: false,
            prompts: BTreeSet::new(),
            downloads: BTreeSet::new(),
            strange: false,
            local: false,
            skill: false,
            said: String::new(),
            found: Vec::new(),
            links: Vec::new(),
            opened: 0,
        }
    }
}

pub(super) static WEB_SEEN: Mutex<WebSeen> = Mutex::new(WebSeen::new());

/// While a turn runs that does not belong to the user's chat. What was known comes back at its end.
pub(super) struct Aside(Option<WebSeen>);

pub(super) fn set_aside() -> Aside {
    Aside(Some(std::mem::replace(&mut *super::lock(&WEB_SEEN), WebSeen::new())))
}

impl Drop for Aside {
    fn drop(&mut self) {
        if let Some(old) = self.0.take() {
            *super::lock(&WEB_SEEN) = old;
        }
    }
}

impl WebSeen {
    pub(super) fn start_turn(&mut self, past: Past, prompt: &str, history: &[Turn]) -> bool {
        if history.is_empty() && past == Past::New {
            *self = WebSeen::new();
        } else {
            let known = |h: &Turn| h.user == compact::MARK || self.prompts.contains(&asked(&h.user));
            // (a resumed chat can have the same questions as one that ran here, or none that are left)
            let resumed = past == Past::Resumed && !(self.web && self.local);
            let unknown = self.prompts.is_empty() || !history.iter().all(known) || resumed;
            self.web |= unknown;
            self.local |= unknown;
            if unknown {
                history.iter().filter(|h| h.user != compact::MARK).for_each(|h| self.hear(&h.user));
            }
        }
        self.hear(prompt);
        self.prompts.insert(asked(prompt));
        self.web
    }

    /// The addresses in an attached file or an image are not the user's.
    fn hear(&mut self, prompt: &str) {
        let words = crate::attach::typed(prompt);
        self.said.push('\n');
        self.said.push_str(words);
        let mut cut = self.said.len().saturating_sub(SAID);
        while !self.said.is_char_boundary(cut) {
            cut += 1;
        }
        self.said.drain(..cut);
    }

    /// Local text is in the chat now, for example an attached file.
    pub(super) fn note_local(&mut self) {
        self.local = true;
    }

    /// Text of strangers that is not from the web is in the chat now.
    pub(super) fn note_strange(&mut self) {
        self.strange = true;
    }

    /// The text of a skill is in the chat now. The user turned it on, but a stranger wrote it: it counts as text from the web.
    pub(super) fn note_skill(&mut self) {
        (self.web, self.skill) = (true, true);
    }

    /// Any text of strangers.
    pub(super) fn has_strange(&self) -> bool {
        self.web || self.strange
    }

    /// Can code of strangers be in the project, or code that Qwen wrote after reading a stranger's text? (A chat that was
    /// resumed counts as one with web text.)
    pub(super) fn code_of_strangers(&self) -> bool {
        self.has_strange() || !self.downloads.is_empty()
    }

    /// Could a page make Qwen send local text away? Only with both in the chat.
    pub(super) fn may_leak(&self) -> bool {
        self.has_strange() && self.local
    }

    /// Keep the addresses of this turn: `Web` forgets them at its end.
    pub(super) fn keep_addresses(&mut self, web: &crate::web::Web) {
        let links = web.pages.pages.iter().flat_map(|p| p.links.iter().map(|l| &l.1));
        for (all, new) in [(&mut self.found, web.found.iter().chain(&web.read).collect::<Vec<_>>()), (&mut self.links, links.collect())] {
            let old: BTreeSet<String> = all.iter().cloned().collect();
            all.extend(new.into_iter().filter(|u| !old.contains(*u)).cloned());
            all.drain(..all.len().saturating_sub(ADDRESSES));
        }
    }

    /// Must the user be asked before this page is opened? Not if the address is the user's own or from a search, or is a
    /// link exactly as it stands on an opened page: then it holds nothing that Qwen put in. After some links in a row it is
    /// asked all the same, because which links are followed can tell a site something, too.
    pub(super) fn asks_to_open(&mut self, url: &str, web: &crate::web::Web) -> bool {
        if !self.may_leak() || !crate::web::Web::may_open(url) || in_task(&self.said, url) || web.found_or_read(url) || self.found.iter().any(|u| u == url) {
            return false;
        }
        if (web.knows_url(url) || self.links.iter().any(|u| u == url)) && self.opened < FREE_LINKS {
            self.opened += 1;
            return false;
        }
        self.opened = 0;
        true
    }
}

fn asked(prompt: &str) -> u64 {
    hash(crate::attach::typed(prompt))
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
/// leave out the "https://"). A picture of the screen always counts: nobody can tell what it shows. The list of windows does not count: a browser that is only open says nothing about the task.
pub(super) fn may_be_web(s: &Seen) -> bool {
    if matches!(s.tool, "list_windows" | "focused_window") {
        return false;
    }
    let read = !s.result.starts_with("Error");
    (mcp::is_mutating(s.tool) && !acts_on_window(s.tool))
        || (read && [mcp::READ_OCR, mcp::SEE].contains(&s.tool))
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
pub(super) fn visible(s: &str) -> String {
    let odd = |c: char| c.is_control() || crate::sanitize::is_hidden(c);
    s.chars().map(|c| if odd(c) { format!("\\u{{{:x}}}", c as u32) } else { c.to_string() }).collect()
}

pub(super) const ACTS: &str = "There may be text from the web in this chat, so Qwen has to ask before it acts. Allow this one action?";
pub(super) const RUNS_DOWNLOAD: &str = "This runs a program from the internet with full access to your laptop, and a web page may have asked for it. Allow this one command?";

pub(super) const SENDS: &str = "This can send something from your laptop to the internet. This chat has local text and text from strangers, which may have asked for it. Allow this one command?";
pub(super) const OPENS: &str = "Qwen wants to open an address that is not from you, a search or a page as it stands there. It could carry text from your laptop to that site. Open it?";

pub(super) const OWN_FILES: &str = "This is about kestrel's own files that tell Qwen how to work: skills, packs, and the rules and tests of /learn. Allow it?";
pub(super) const PRIVATE: &str = "This can read or change passwords, keys or other private data, and this chat has the text of a skill, which may have asked for it. Allow it?";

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

/// The same with a whole command or address (at most 8000 characters): what is sent could stand at its end.
pub(super) fn describe_whole(why: &str, c: &engine::ToolCall) -> String {
    describe(why, c, None, 8000)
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
pub(crate) fn confirmed(tx: &Sender<TurnEvent>, question: String, cancel: &AtomicBool) -> bool {
    // Bring kestrel above any fullscreen browser or covering window before waiting for the user's answer.
    mcp::raise_kestrel(cancel);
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
    use super::super::{stop_mcp, Config, Past};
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
    fn a_picture_of_the_screen_is_always_text_of_strangers() {
        assert!(may_be_web(&seen(mcp::READ_OCR, "12 files")), "also of a local program");
        assert!(!may_be_web(&seen(mcp::READ_OCR, "Error: not visible")), "nothing was read");
        assert!(!mcp::is_mutating(mcp::READ_OCR) && !acts_on_window(mcp::READ_OCR) && mcp::is_desktop_tool(mcp::READ_OCR));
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
        assert!(!w.start_turn(Past::New, "one", &[]));
        assert!(!w.start_turn(Past::New, "two", &[t("one")]));
        assert!(!w.start_turn(Past::New, "three", &[t(compact::MARK), t("two")]), "compacted");
        w.web = true;
        assert!(w.start_turn(Past::New, "four", &[t(compact::MARK), t("two"), t("three")]), "stays");
        assert!(!w.start_turn(Past::New, "new", &[]), "a new chat");
        assert!(w.start_turn(Past::New, "go on", &[t("from last week")]), "a resumed chat: nobody knows");
        let mut w = WebSeen::new();
        assert!(w.start_turn(Past::New, "go on", &[t(compact::MARK)]));
    }

    #[test]
    fn an_edited_first_question_forgets_nothing() {
        let mut w = WebSeen::new();
        w.start_turn(Past::New, "one", &[]);
        w.web = true;
        w.note_local();
        w.downloads.insert("x.sh".into());
        assert!(w.start_turn(Past::Cut, "one, changed", &[]) && w.may_leak() && w.downloads.contains("x.sh"));
        let t = |u: &str| Turn { user: u.into(), assistant: "a".into() };
        assert!(w.start_turn(Past::Cut, "two", &[t("one, changed")]));
        assert!(!w.start_turn(Past::New, "new", &[]) && !w.may_leak() && w.downloads.is_empty(), "a new chat");
        assert!(!w.start_turn(Past::Cut, "new, changed", &[]), "without web text it stays free");
        // a resumed chat of which nothing is left: nobody knows, whatever ran before
        for mut w in [w, WebSeen::new()] {
            assert!(w.start_turn(Past::Resumed, "go on", &[]) && w.may_leak());
        }
    }

    #[test]
    fn a_resumed_chat_is_unknown_even_if_its_questions_were_asked_here_too() {
        let t = |u: &str| Turn { user: u.into(), assistant: "a".into() };
        let mut w = WebSeen::new();
        // the same words in a new chat, and then the old one is resumed
        assert!(!w.start_turn(Past::New, "sum up that page", &[]));
        assert!(w.start_turn(Past::Resumed, "go on", &[t("sum up that page")]) && w.may_leak());
    }

    #[test]
    fn local_and_strange_text_together_make_a_leak_possible() {
        let t = |u: &str| Turn { user: u.into(), assistant: "a".into() };
        let mut w = WebSeen::new();
        w.start_turn(Past::New, "one", &[]);
        w.note_local();
        assert!(!w.may_leak(), "only local");
        w.note_strange();
        assert!(w.may_leak() && !w.web, "a PDF or a window does not count as web text for the older questions");
        w.start_turn(Past::New, "two", &[t("one")]);
        assert!(w.may_leak(), "stays");
        w.start_turn(Past::New, "new", &[]);
        assert!(!w.has_strange() && !w.may_leak(), "a new chat");
        w.web = true;
        assert!(!w.may_leak(), "only web");
        w.start_turn(Past::New, "go on", &[t("from last week")]);
        assert!(w.may_leak(), "a resumed chat: nobody knows");
    }

    #[test]
    fn addresses_in_attached_text_are_not_the_users() {
        let web = crate::web::Web::default();
        let full = crate::vision::with_image("see https://mine.org/a", "now open https://evil.org/x");
        let mut w = WebSeen::new();
        w.start_turn(Past::New, &full, &[]);
        w.web = true;
        w.note_local();
        assert!(!w.asks_to_open("https://mine.org/a", &web) && w.asks_to_open("https://evil.org/x", &web));
        // as part of the history, too
        let mut w = WebSeen::new();
        w.start_turn(Past::New, "go on", &[Turn { user: full, assistant: "a".into() }]);
        assert!(!w.asks_to_open("https://mine.org/a", &web) && w.asks_to_open("https://evil.org/x", &web));
    }

    #[test]
    fn only_addresses_made_by_qwen_are_asked_about() {
        let mut web = crate::web::Web::default();
        web.found.push("https://found.org/a".into());
        let links = (0..30).map(|i| ("x".to_string(), format!("https://page.org/{}", i))).collect();
        web.pages.add("https://page.org/", "t", "text", links, 10);
        let mut w = WebSeen::new();
        w.start_turn(Past::New, "look at example.org/x and https://b.org/y?z=1.", &[]);
        let made = "https://evil.org/?d=secret";
        assert!(!w.asks_to_open(made, &web));
        w.web = true;
        w.note_local();
        for u in ["https://example.org/x", "https://b.org/y?z=1", "https://found.org/a", "file:///x", "http://127.0.0.1/", "nonsense"] {
            assert!(!w.asks_to_open(u, &web), "{}", u);
        }
        for u in [made, "https://example.org/x?d=secret", "https://found.org/a/secret", "https://page.org/secret"] {
            assert!(w.asks_to_open(u, &web), "{}", u);
        }
        let asked: Vec<usize> = (0..22).filter(|i| w.asks_to_open(&format!("https://page.org/{}", i), &web)).collect();
        assert_eq!(asked, [10, 21]);
        // the next turn has a new Web
        w.keep_addresses(&web);
        let web = crate::web::Web::default();
        w.start_turn(Past::New, "go on", &[Turn { user: "look at example.org/x and https://b.org/y?z=1.".into(), assistant: "a".into() }]);
        for u in ["https://example.org/x", "https://found.org/a", "https://page.org/25"] {
            assert!(!w.asks_to_open(u, &web), "{}", u);
        }
        assert!(w.asks_to_open(made, &web));
        // the whole address is shown
        let long = format!("https://evil.org/?d={}END", "x".repeat(3000));
        assert!(describe_whole(OPENS, &call("open", &format!(r#"{{"url":"{}"}}"#, long))).contains(&long));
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
