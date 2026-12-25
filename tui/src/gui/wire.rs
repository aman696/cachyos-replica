//! The state of `App` as the JSON of the contract, and what of it has changed since the last message.
//!
//! The blocks stay in `App` only. Here is one mark per block, to find changes, and the HTML of each answer, which takes too
//! long to make again for every message.

use super::artifacts::Artifacts;
use super::code;
use super::html;
use super::tor::Tor;
use crate::agent::Listed;
use crate::json::escape_str;
use crate::sanitize::clean;
use crate::turn::StageState;
use crate::ui::app::{rules, schedule::scope, App, Block};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::time::Instant;

/// Up to this many bytes a text is compared as a whole.
const SMALL: usize = 4096;
const END: usize = 512;

/// What the page shows beside the chat itself.
pub struct View<'a> {
    pub app: &'a App,
    pub artifacts: &'a Artifacts,
    pub tor: &'a Tor,
    pub stopping: bool,
    /// Address of the preview server.
    pub preview: &'a str,
}

struct Shown {
    mark: u64,
    /// Of the text alone: an answer that ends changes its mark, but not its HTML.
    text: u64,
    /// Answers only.
    html: Box<str>,
}

pub struct Wire {
    cwd: String,
    /// For the greeting; may be empty.
    user: String,
    /// Is speech to text set up? The variables for it cannot change while kestrel runs.
    voice: bool,
    blocks: Vec<Shown>,
    /// The JSON of each key, as it was sent last.
    state: Vec<(&'static str, String)>,
    busy_since: Option<Instant>,
    /// `render`; tests have their own.
    render: fn(&str, bool) -> Box<str>,
}

fn hash(f: impl FnOnce(&mut DefaultHasher)) -> u64 {
    let mut h = DefaultHasher::new();
    f(&mut h);
    h.finish()
}

/// A long text only ever grows at its end or is replaced by another one, so its place, length and ends tell enough. This
/// runs for every block, several times a second.
fn mark_text(t: &str, h: &mut DefaultHasher) {
    if t.len() <= SMALL {
        return t.hash(h);
    }
    let b = t.as_bytes();
    (t.as_ptr() as usize, t.len(), &b[..END], &b[b.len() - END..]).hash(h);
}

fn num(n: f64) -> String {
    if n.is_finite() { format!("{:.1}", n) } else { "0".into() }
}

fn text(s: &str) -> String {
    escape_str(&clean(s))
}

/// The name of the login as a name: `sam` is "Sam".
fn name(login: &str) -> String {
    let login = clean(login);
    let mut c = login.trim().chars();
    c.next().map_or(String::new(), |first| first.to_uppercase().chain(c.take(30)).collect())
}

fn render(t: &str, links: bool) -> Box<str> {
    let t = clean(t);
    if links { html::render(&t) } else { html::render_no_links(&t) }.into_boxed_str()
}

/// An answer: is it finished, and may its addresses be links? The second depends on the mode it was made in.
fn answer(app: &App, i: usize) -> (bool, bool) {
    (app.live_answer() != Some(i), app.laptop_block(i))
}

/// Does it stand below the line of a kept result? It is no answer of this chat: it can be copied, not asked again or saved.
fn aside(app: &App, i: usize) -> &'static str {
    let above = i.checked_sub(1).and_then(|j| app.blocks.get(j));
    if matches!(above, Some(Block::Meta(t)) if t.starts_with(crate::footprint::RESULT)) { r#","aside":true"# } else { "" }
}

fn step_artifact(v: &View, i: usize, line: &str) -> Option<String> {
    v.app.laptop_block(i).then(|| v.artifacts.of_step(line)).flatten()
}

fn marks(v: &View, i: usize) -> (u64, u64) {
    let b = &v.app.blocks[i];
    let (kind, t) = match b {
        Block::User(t) => (0, t),
        Block::Stage { label, .. } => (1, label),
        Block::Activity(t) => (2, t),
        Block::Log(t) => (3, t),
        Block::Thinking { text, .. } => (4, text),
        Block::Answer(t) => (5, t),
        Block::Diff(t) => (6, t),
        Block::Error(t) => (7, t),
        Block::Meta(t) => (8, t),
    };
    let of_text = hash(|h| {
        kind.hash(h);
        mark_text(t, h);
        if let Block::Answer(_) = b {
            answer(v.app, i).1.hash(h);
        }
    });
    let mark = hash(|h| {
        of_text.hash(h);
        match b {
            Block::Stage { state, .. } => (*state as u8).hash(h),
            Block::Thinking { secs, .. } => secs.map(f64::to_bits).hash(h),
            Block::Answer(_) => answer(v.app, i).0.hash(h),
            Block::Activity(t) => step_artifact(v, i, t).hash(h),
            Block::User(_) => v.app.turn_at(i).hash(h),
            _ => {}
        }
    });
    (mark, of_text)
}

fn block(v: &View, i: usize, html: &str) -> String {
    let plain = |k: &str, t: &str| format!(r#"{{"k":"{}","text":{}}}"#, k, text(t));
    match &v.app.blocks[i] {
        Block::User(t) => {
            let turn = v.app.turn_at(i).map_or(String::new(), |n| format!(r#","turn":{}"#, n));
            format!(r#"{{"k":"user","text":{}{}}}"#, text(t), turn)
        }
        Block::Log(t) => plain("log", &clean(t).replace('\n', " ")),
        Block::Diff(t) => {
            let t = clean(t);
            format!(r#"{{"k":"diff","text":{},"html":{}}}"#, escape_str(&t), escape_str(&code::diff(&t)))
        }
        Block::Error(t) => plain("error", t),
        Block::Meta(t) => plain("note", t),
        Block::Stage { label, state, .. } => {
            let state = match state {
                StageState::Running => "running",
                StageState::Done => "done",
                StageState::Failed => "failed",
                StageState::Stopped => "stopped",
            };
            format!(r#"{{"k":"stage","label":{},"state":"{}"}}"#, text(label), state)
        }
        Block::Activity(t) => {
            let line = clean(t).replace('\n', " ");
            let failed = line.strip_suffix('✗').map(str::trim_end);
            let artifact = step_artifact(v, i, t).map_or(String::new(), |id| format!(r#","artifact":{}"#, escape_str(&id)));
            format!(r#"{{"k":"step","text":{},"ok":{}{}}}"#, escape_str(failed.unwrap_or(&line)), failed.is_none(), artifact)
        }
        Block::Thinking { text: t, secs, .. } => format!(r#"{{"k":"thinking","text":{},"secs":{}}}"#, text(t.trim()), secs.map_or("null".into(), num)),
        Block::Answer(t) if answer(v.app, i).0 => format!(r#"{{"k":"answer","html":{},"md":{}{}}}"#, escape_str(html), text(t), aside(v.app, i)),
        Block::Answer(_) => format!(r#"{{"k":"answer","html":{}}}"#, escape_str(html)),
    }
}

impl Wire {
    pub fn new() -> Self {
        let cwd = std::env::current_dir().unwrap_or_default();
        let user = escape_str(&name(&std::env::var("USER").unwrap_or_default()));
        Wire { cwd: text(&cwd.to_string_lossy()), user, voice: crate::voice::Tools::find().ready().is_ok(), blocks: Vec::new(), state: Vec::new(), busy_since: None, render }
    }

    fn state(&self, v: &View) -> Vec<(&'static str, String)> {
        let (app, cfg) = (v.app, &v.app.cfg);
        let word = |s: &str| format!("\"{}\"", s);
        let null = || "null".to_string();
        // of a chat that is over they would say nothing about the new one
        let (tor, tor_ready) = v.tor.json();
        let counted = app.busy || !app.history.is_empty();
        let usage = app.last_usage.filter(|_| counted);
        vec![
            ("model", text(&cfg.engine.name)),
            ("engine_ok", app.engine_ok.to_string()),
            ("no_model", cfg.no_model.to_string()),
            ("abliterated", cfg.abliterated.to_string()),
            ("mode", word(app.mode_label())),
            ("profile", text(cfg.profile.as_deref().unwrap_or("auto"))),
            ("think", word(cfg.think.name())),
            ("tools", word(scope(cfg.tools))),
            ("computer_use", cfg.computer_use.to_string()),
            ("low_ram", cfg.low_ram.to_string()),
            ("cwd", self.cwd.clone()),
            ("user", self.user.clone()),
            ("busy", app.busy.to_string()),
            ("switching", app.switching.as_deref().map_or_else(null, text)),
            ("starting", app.starting.to_string()),
            ("stopping", v.stopping.to_string()),
            ("context", app.context().filter(|_| counted).map_or_else(null, |(used, limit)| format!(r#"{{"used":{},"limit":{}}}"#, used, limit))),
            ("compacted", app.compacted.to_string()),
            ("speed", usage.filter(|u| u.2 > 0.0).map_or_else(null, |u| num(u.1 as f64 / u.2))),
            ("undo", app.undos().to_string()),
            ("turns", app.history.len().to_string()),
            ("regenerate", app.can_regenerate().to_string()),
            ("confirm", app.question().map_or_else(null, |(id, t)| format!(r#"{{"id":{},"text":{}}}"#, id, text(t.trim_end())))),
            ("queued", format!("[{}]", app.queued().iter().map(|q| format!(r#"{{"id":{},"text":{}}}"#, q.id, text(&q.text))).collect::<Vec<_>>().join(","))),
            ("goal", app.goal_json()),
            ("artifacts", v.artifacts.list().to_json()),
            ("preview", escape_str(v.preview)),
            ("terminals", terminals(app)),
            ("tor", tor),
            ("tor_ready", tor_ready.to_string()),
            ("voice", self.voice.to_string()),
        ]
    }

    /// The first message for a page.
    pub fn full(&self, v: &View) -> String {
        let mut s = String::from(r#"{"t":"state""#);
        for (k, j) in self.state(v) {
            s.push_str(&format!(r#","{}":{}"#, k, j));
        }
        s.push_str(&format!(r#","busy_secs":{},"blocks":["#, busy_secs(v.app)));
        for (i, b) in v.app.blocks.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            // something can have changed since the last `update`
            let fresh = match b {
                Block::Answer(t) if self.blocks.get(i).is_none_or(|o| o.text != marks(v, i).1) => Some((self.render)(t, answer(v.app, i).1)),
                _ => None,
            };
            let html = fresh.as_deref().or(self.blocks.get(i).map(|o| &*o.html)).unwrap_or("");
            s.push_str(&block(v, i, html));
        }
        s + "]}"
    }

    /// The messages that bring every page up to date.
    pub fn update(&mut self, v: &View) -> Vec<String> {
        let mut out = Vec::new();
        out.extend(self.changed_blocks(v));
        let new = self.state(v);
        let mut s = String::new();
        for (i, (k, j)) in new.iter().enumerate() {
            if self.state.get(i).is_none_or(|o| o.1 != *j) {
                s.push_str(&format!(r#","{}":{}"#, k, j));
            }
        }
        // the page counts by itself from the last start on
        let since = v.app.busy.then_some(v.app.busy_t0);
        if since != self.busy_since {
            s.push_str(&format!(r#","busy_secs":{}"#, busy_secs(v.app)));
        }
        (self.state, self.busy_since) = (new, since);
        if !s.is_empty() {
            out.push(format!(r#"{{"t":"state"{}}}"#, s));
        }
        out
    }

    fn changed_blocks(&mut self, v: &View) -> Option<String> {
        let now: Vec<(u64, u64)> = (0..v.app.blocks.len()).map(|i| marks(v, i)).collect();
        let from = now.iter().zip(&self.blocks).take_while(|(n, o)| n.0 == o.mark).count();
        if from == now.len() && from == self.blocks.len() {
            return None;
        }
        // Answers that only moved, or ended, keep their HTML.
        let mut old = self.blocks.split_off(from);
        let mut s = format!(r#"{{"t":"blocks","from":{},"blocks":["#, from);
        for (i, (mark, of_text)) in now.into_iter().enumerate().skip(from) {
            let html = match &v.app.blocks[i] {
                Block::Answer(t) => match old.iter_mut().find(|o| o.text == of_text && !o.html.is_empty()) {
                    Some(o) => std::mem::take(&mut o.html),
                    None => (self.render)(t, answer(v.app, i).1),
                },
                _ => "".into(),
            };
            if i > from {
                s.push(',');
            }
            s.push_str(&block(v, i, &html));
            self.blocks.push(Shown { mark, text: of_text, html });
        }
        Some(s + "]}")
    }
}

fn terminals(app: &App) -> String {
    let all = rules::terminals(&app.cfg).map_or(Vec::new(), |t| t.list());
    let one = |t: &Listed| format!(r#"{{"id":{},"command":{},"alive":{},"rev":{}}}"#, t.id, text(&t.command), t.alive, t.rev);
    format!("[{}]", all.iter().map(one).collect::<Vec<_>>().join(","))
}

fn busy_secs(app: &App) -> String {
    if app.busy { num(app.busy_t0.elapsed().as_secs_f64()) } else { "0".into() }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::json::{parse, Val};
    use crate::turn::{Config, ToolScope, TurnEvent};
    use std::cell::Cell;
    use std::collections::BTreeMap;

    /// What a page makes of the messages.
    #[derive(Default)]
    pub struct Page {
        pub blocks: Vec<Val>,
        pub state: BTreeMap<String, Val>,
    }

    impl Page {
        /// Returns the kind of the message, and for blocks where they begin.
        pub fn take(&mut self, m: &str) -> (String, usize) {
            let Val::Obj(mut o) = parse(m).unwrap() else { panic!("{}", m) };
            let Some(Val::Str(t)) = o.remove("t") else { panic!("{}", m) };
            let from = o.remove("from").map_or(0, |n| n.as_u64().unwrap() as usize);
            if let Some(Val::Arr(b)) = o.remove("blocks") {
                assert!(from <= self.blocks.len(), "a hole before {}", from);
                self.blocks.truncate(from);
                self.blocks.extend(b);
            }
            if t == "state" {
                self.state.extend(o);
            }
            (t, from)
        }
        pub fn texts(&self, k: &str) -> Vec<&str> {
            let key = if k == "answer" { "md" } else { "text" };
            self.blocks.iter().filter(|b| b.get_str("k") == Some(k)).map(|b| b.get_str(key).unwrap_or("…")).collect()
        }
    }

    thread_local!(static RENDERED: Cell<usize> = const { Cell::new(0) });

    fn counted(t: &str, links: bool) -> Box<str> {
        RENDERED.set(RENDERED.get() + 1);
        format!("{}:{}", if links { "links" } else { "plain" }, t).into()
    }

    struct Both {
        app: App,
        wire: Wire,
        page: Page,
    }

    impl Both {
        fn new(cfg: Config) -> Self {
            Both { app: App::for_tests(cfg).for_page(), wire: Wire { render: counted, ..Wire::new() }, page: Page::default() }
        }
        /// Sends what is new, and checks that the page then shows what a new page would. Returns where the blocks changed.
        fn sync(&mut self) -> Option<usize> {
            let (artifacts, tor) = (Artifacts::default(), Tor::new("".as_ref()));
            let v = View { app: &self.app, artifacts: &artifacts, tor: &tor, stopping: false, preview: "http://127.0.0.1:1" };
            let mut from = None;
            for m in self.wire.update(&v) {
                let (t, f) = self.page.take(&m);
                if t == "blocks" {
                    from = Some(f);
                }
            }
            let mut fresh = Page::default();
            fresh.take(&self.wire.full(&v));
            assert_eq!(self.page.blocks, fresh.blocks);
            for p in [&mut self.page, &mut fresh] {
                p.state.remove("busy_secs");
            }
            assert_eq!(self.page.state, fresh.state);
            assert!(self.wire.update(&v).is_empty(), "nothing is sent twice");
            from
        }
        fn apply(&mut self, e: TurnEvent) -> Option<usize> {
            self.app.apply(e);
            self.sync()
        }
    }

    fn laptop() -> Config {
        Config { chat: true, ..Default::default() }
    }
    fn finished(answer: &str) -> TurnEvent {
        let route = crate::harness::RouteDecision { route: "chat".into(), profile: "plain".into(), query: String::new(), needs_research: "none".into(), reason: String::new() };
        TurnEvent::Finished { route, answer: answer.into() }
    }

    #[test]
    fn the_page_learns_whether_speech_to_text_is_set_up() {
        for set_up in [true, false] {
            let mut b = Both::new(laptop());
            b.wire.voice = set_up;
            b.sync();
            assert_eq!(b.page.state["voice"], Val::Bool(set_up));
        }
    }

    #[test]
    fn the_login_becomes_a_name() {
        assert_eq!((name("sam"), name("élan"), name("  "), name("")), ("Sam".into(), "Élan".into(), String::new(), String::new()));
        assert!(!name("\x1b[31msam\u{7}").contains(['\x1b', '\u{7}']));
        assert_eq!(name(&"a".repeat(500)).len(), 31);
        let mut b = Both::new(laptop());
        b.sync();
        assert!(b.page.state["user"].as_str().is_some());
    }

    #[test]
    fn only_what_changed_is_sent() {
        let mut b = Both::new(laptop());
        assert_eq!(b.sync(), None);
        assert!(b.page.blocks.is_empty() && b.page.state["context"] == Val::Null && b.page.state["mode"].as_str() == Some("chat"));
        b.app.start_turn("why \x1b[31mred");
        assert_eq!(b.sync(), Some(0));
        assert_eq!(b.apply(TurnEvent::Thinking("hm".into())), Some(1));
        assert_eq!(b.page.blocks[1].get("secs"), Some(&Val::Null));
        assert_eq!(b.apply(TurnEvent::Token("First".into())), Some(1), "the thinking has ended, too");
        assert!(b.page.blocks[2].get("md").is_none() && b.page.blocks[1].get("secs").unwrap().as_f64().is_some());
        assert_eq!(b.apply(TurnEvent::Activity("$ false ✗".into())), Some(2), "the text before a step is final");
        assert_eq!((b.page.blocks[3].get_str("text"), b.page.blocks[3].get("ok")), (Some("$ false"), Some(&Val::Bool(false))));
        assert_eq!(b.apply(TurnEvent::Token("wrong".into())), Some(4));
        assert_eq!(b.apply(TurnEvent::Retract), Some(4));
        assert_eq!(b.page.blocks.len(), 4);
        assert_eq!(b.apply(TurnEvent::Token("right".into())), Some(4));
        let n = RENDERED.get();
        assert_eq!(b.apply(TurnEvent::Usage { prompt_tokens: 900, completion_tokens: 50, secs: 0.5 }), None);
        assert_eq!(b.apply(finished("right")), Some(4));
        assert_eq!((b.page.texts("answer"), b.page.texts("user")), (vec!["First", "right"], vec!["why red"]));
        assert_eq!(RENDERED.get(), n, "the end of an answer changes nothing in its HTML");
        assert_eq!(b.page.state["speed"].as_f64(), Some(100.0));
        assert_eq!(b.page.state["context"].get("used").and_then(Val::as_u64), Some(950));
        assert_eq!(b.page.state["context"].get("limit").and_then(Val::as_u64), Some(50_000), "where compacting starts, not the size of the model");
    }

    #[test]
    fn too_many_blocks_move_the_list_and_nothing_is_rendered_again() {
        let mut b = Both::new(laptop());
        for i in 0..60 {
            b.app.start_turn(&format!("q{}", i));
            b.app.apply(finished(&format!("a{}", i)));
        }
        b.sync();
        let n = RENDERED.get();
        let mut whole = 0;
        for i in 0..300 {
            whole += usize::from(b.apply(TurnEvent::Activity(format!("step {}", i))) == Some(0));
            assert!(b.page.blocks.len() <= 240);
        }
        assert!((1..=8).contains(&whole), "the whole list goes out rarely: {}", whole);
        assert_eq!(RENDERED.get(), n);
        assert_eq!(b.page.texts("step").last(), Some(&"step 299"));
    }

    #[test]
    fn a_long_text_that_grows_or_is_replaced_is_seen() {
        let mut b = Both::new(laptop());
        b.app.start_turn("q");
        b.apply(TurnEvent::Thinking("x".repeat(60_000)));
        assert_eq!(b.apply(TurnEvent::Thinking("y".into())), Some(1));
        b.apply(TurnEvent::Token("a".repeat(50_000)));
        assert_eq!(b.apply(TurnEvent::Token("b".into())), Some(2));
        b.app.apply(TurnEvent::Retract);
        assert_eq!(b.apply(TurnEvent::Token("c".repeat(50_001))), Some(2));
        assert_eq!(b.apply(finished("c")), Some(2));
    }

    #[test]
    fn many_long_blocks_are_compared_fast() {
        let mut b = Both::new(laptop());
        for _ in 0..100 {
            b.app.start_turn("q");
            b.app.apply(TurnEvent::Thinking("t ".repeat(32 << 10)));
            b.app.apply(finished(&"w ".repeat(4000)));
        }
        b.sync();
        b.app.start_turn("q");
        b.sync();
        let (artifacts, tor) = (Artifacts::default(), Tor::new("".as_ref()));
        let t0 = Instant::now();
        for _ in 0..100 {
            b.app.apply(TurnEvent::Token("more ".into()));
            let v = View { app: &b.app, artifacts: &artifacts, tor: &tor, stopping: false, preview: "" };
            let sent: usize = b.wire.update(&v).iter().map(String::len).sum();
            assert!(sent < 2000, "{}", sent);
        }
        assert!(t0.elapsed().as_millis() < 1000, "{:?}", t0.elapsed());
    }

    #[test]
    fn links_depend_on_the_mode_an_answer_was_made_in() {
        let mut b = Both::new(Config { force_net: Some("tor".into()), abliterated: true, ..Default::default() });
        let html = |b: &Both, i: usize| b.page.blocks.iter().filter(|x| x.get_str("k") == Some("answer")).nth(i).unwrap().get_str("html").unwrap().to_string();
        b.app.start_turn("q");
        b.app.apply(finished("http://a.onion"));
        // no message in between: the answer is first seen when the mode is another one
        b.app.send_line("/mode chat").unwrap();
        assert!(b.app.cfg.chat);
        b.sync();
        assert!(html(&b, 0).starts_with("plain:"));
        b.app.start_turn("q");
        b.apply(finished("http://a.onion"));
        assert!(html(&b, 0).starts_with("plain:") && html(&b, 1).starts_with("links:"));
        b.app.send_line("/mode auto").unwrap();
        b.app.start_turn("q");
        b.apply(TurnEvent::Token("x".into()));
        assert!(html(&b, 1).starts_with("links:") && html(&b, 2).starts_with("plain:"));
    }

    #[test]
    fn the_page_after_an_edit_is_that_of_a_fresh_one() {
        let mut b = Both::new(laptop());
        let turns = |b: &Both| b.page.blocks.iter().filter(|x| x.get_str("k") == Some("user")).map(|x| x.get("turn").and_then(Val::as_u64)).collect::<Vec<_>>();
        b.sync();
        assert_eq!(b.page.state["regenerate"], Val::Bool(false));
        for q in ["one", "two", "three"] {
            b.app.start_turn(q);
            b.sync();
            assert_eq!(b.page.state["regenerate"], Val::Bool(false), "still running");
            b.apply(finished(&format!("to {}", q)));
        }
        assert_eq!((turns(&b), b.page.state["regenerate"].as_bool()), (vec![Some(1), Some(2), Some(3)], Some(true)));
        let n = RENDERED.get();
        b.app.rewind(2).unwrap();
        assert_eq!(b.sync(), Some(2));
        assert_eq!((b.page.texts("answer"), b.page.state["turns"].as_u64(), RENDERED.get()), (vec!["to one"], Some(1), n));
        b.app.start_turn("two");
        assert_eq!((b.sync(), turns(&b)), (Some(2), vec![Some(1), Some(4)]));
        b.apply(finished("again"));
        // the numbers go when the questions become a summary or belong to an older chat
        b.app.start_job();
        b.app.apply(TurnEvent::Compacted { turns: 1, summary: "SUM".into() });
        b.apply(TurnEvent::Idle);
        assert_eq!((b.page.state["compacted"].as_u64(), &b.page.state["context"]), (Some(1), &Val::Null));
        assert_eq!((turns(&b), b.page.state["regenerate"].as_bool()), (vec![None, Some(4)], Some(true)));
        b.app.send_line("/mode auto").unwrap();
        b.sync();
        assert_eq!((turns(&b), b.page.state["regenerate"].as_bool()), (vec![None, None], Some(false)));
    }

    #[test]
    fn the_state_names_modes_and_tools() {
        for (tools, name) in [(ToolScope::Full, "full"), (ToolScope::Readonly, "readonly"), (ToolScope::Web, "web"), (ToolScope::None, "none")] {
            let mut b = Both::new(Config { tools, profile: Some("deep".into()), ..laptop() });
            b.sync();
            assert_eq!((b.page.state["tools"].as_str(), b.page.state["profile"].as_str(), b.page.state["think"].as_str()), (Some(name), Some("deep"), Some("auto")));
        }
    }
}
