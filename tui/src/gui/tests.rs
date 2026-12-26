//! The loop with a fake engine: a page that asks through `Api` and reads the messages. The last test uses the servers, too.

use super::http::Request;
use super::wire::tests::Page;
use super::*;
use crate::engine::testutil::{mock_server_log, sse_delta};
use crate::json::{self, Val};
use crate::memory::Memory;
use crate::model::testutil::Fake;
use crate::turn::TurnEvent;
use std::io::{BufRead, BufReader, Read};
use std::net::TcpStream;
use std::path::PathBuf;

mod goal;
mod sure;

struct Client<'a> {
    api: &'a Api,
    desk: &'a Mutex<Desk>,
    messages: Receiver<String>,
    page: Page,
    /// Everything but `state` and `blocks`.
    other: Vec<String>,
}

fn req(method: &str, path: &str, query: &[(&str, &str)], body: &[u8]) -> Request {
    Request { method: method.into(), path: path.into(), query: query.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), body: body.into(), ..Request::default() }
}

impl Client<'_> {
    fn call(&self, r: Request) -> (u16, Val) {
        let a = self.api.answer(&r);
        (a.status, json::parse(std::str::from_utf8(&a.body).unwrap()).unwrap())
    }
    fn act(&self, body: &str) -> (u16, Val) {
        self.call(req("POST", "/api/do", &[], body.as_bytes()))
    }
    fn send(&self, text: &str) -> (u16, Val) {
        self.act(&format!(r#"{{"do":"send","text":{}}}"#, escape_str(text)))
    }
    fn get(&self, what: &str, more: &[(&str, &str)]) -> (u16, Val) {
        self.call(req("GET", "/api/get", &[&[("what", what)], more].concat(), b""))
    }
    fn read(&mut self, m: String) {
        if !matches!(self.page.take(&m).0.as_str(), "state" | "blocks") {
            self.other.push(m);
        }
    }
    /// Reads until the page looks like this.
    fn until(&mut self, what: &str, ok: impl Fn(&Page) -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while !ok(&self.page) {
            match self.messages.recv_timeout(end.saturating_duration_since(Instant::now())) {
                Ok(m) => self.read(m),
                Err(_) => panic!("{}: {:?} {:?}", what, self.page.state, self.page.blocks),
            }
        }
    }
    fn until_idle(&mut self) {
        self.until("idle", |p| p.state.get("busy") == Some(&Val::Bool(false)));
    }
    /// All that has been sent up to now.
    fn catch_up(&mut self) {
        while let Ok(m) = self.messages.try_recv() {
            self.read(m);
        }
    }
    fn last(&self) -> &Val {
        self.page.blocks.last().unwrap()
    }
}

/// Runs the loop until `user` is done, then quits. Returns the desk, the engine and the messages that `user` did not read.
fn session(cfg: Config, fake: Fake, stop: &AtomicBool, user: impl FnOnce(&mut Client) + Send) -> (Desk, Fake, Vec<String>) {
    let artifacts = Artifacts::default();
    let trash = cfg.memory.as_ref().map(|m| m.folder().join("bin").into());
    let desk = Mutex::new(Desk::new(App::for_tests(cfg).for_page(), artifacts.clone()));
    let (tx, calls) = mpsc::channel();
    let (out, messages) = mpsc::channel();
    let (mut api, engine) = (Api::new(tx, artifacts), Mutex::new(fake));
    api.trash.path = trash; // never the real one
    let messages = thread::scope(|sc| {
        let (api, desk) = (&api, &desk);
        let page = sc.spawn(move || {
            let mut c = Client { api, desk, messages, page: Page::default(), other: Vec::new() };
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| user(&mut c)));
            stop.store(true, Ordering::SeqCst);
            if let Err(e) = res {
                lock(desk).app.busy = false; // a turn without a worker would never end
                std::panic::resume_unwind(e);
            }
            c.messages
        });
        serve_with(desk, &calls, &engine, CatchUp::new(None), stop, &|m| drop(out.send(m.to_string())));
        page.join().unwrap_or_else(|e| std::panic::resume_unwind(e))
    });
    api.uploads.close();
    drop(out);
    (desk.into_inner().unwrap(), engine.into_inner().unwrap(), messages.into_iter().collect())
}

fn laptop(tag: &str) -> Config {
    let d = std::env::temp_dir().join(format!("kestrel-gui-test-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    Config { chat: true, model: "m".into(), memory: Some(Memory::open(d)), ..Default::default() }
}

fn reply(parts: &[&str], pause: u64) -> Vec<(String, u64)> {
    let mut v: Vec<(String, u64)> = parts.iter().map(|t| (sse_delta(None, Some(t)), pause)).collect();
    v.push(("data: [DONE]\n\n".into(), 0));
    v
}

fn error(r: &(u16, Val)) -> &str {
    r.1.get_str("error").unwrap_or("")
}

const OK: (u16, bool) = (200, true);
fn ok(r: (u16, Val)) -> (u16, bool) {
    (r.0, r.1.get("ok") == Some(&Val::Bool(true)))
}

#[test]
fn an_answer_streams_to_the_page() {
    let (port, log) = mock_server_log(vec![reply(&["Hel", "lo **", "you**"], 200)]);
    let t0 = Instant::now();
    let (desk, _, rest) = session(Config { port, ..laptop("stream") }, Fake::new("qwen"), &AtomicBool::new(false), |c| {
        assert_eq!(ok(c.send("hi\r\n\x1b[31mthere")), OK);
        c.catch_up();
        assert_eq!((c.page.texts("user"), c.page.state["busy"].as_bool()), (vec!["hi\nthere"], Some(true)), "before the reply");
        let busy = c.send("/status");
        assert!(busy.0 == 409 && error(&busy).contains("Commands wait"), "{:?}", busy);
        assert_eq!(c.act(r#"{"do":"new"}"#).0, 409);
        c.until("a part", |p| p.texts("answer") == ["…"]);
        c.until_idle();
        assert_eq!(c.page.texts("answer"), ["Hello **you**"]);
        assert!(c.last().get_str("html").unwrap().contains("<strong>you</strong>"));
        assert_eq!(c.page.state["turns"].as_u64(), Some(1));
        // a page that comes now gets the same
        let mut fresh = Page::default();
        fresh.take(&lock(c.desk).first());
        assert_eq!(fresh.blocks, c.page.blocks);
    });
    assert!(log.lock().unwrap()[0].contains("hi\\nthere") && desk.app.history.len() == 1);
    assert_eq!(rest.last().map(String::as_str), Some(r#"{"t":"bye"}"#));
    assert!(rest.iter().any(|m| m.contains(r#""stopping":true"#)), "{:?}", rest);
    assert!(rest.len() < 5 + (t0.elapsed().as_millis() / 85) as usize);
}

const REGENERATE: &str = r#"{"do":"regenerate"}"#;

fn edit(turn: u64, text: &str) -> String {
    format!(r#"{{"do":"edit_turn","index":{},"text":{}}}"#, turn, escape_str(text))
}

fn turn_of(p: &Page, q: &str) -> u64 {
    p.blocks.iter().rfind(|b| b.get_str("k") == Some("user") && b.get_str("text") == Some(q)).and_then(|b| b.get("turn")).and_then(Val::as_u64).unwrap()
}

#[test]
fn a_question_is_edited_and_an_answer_made_again() {
    let file = std::env::temp_dir().join(format!("kestrel-gui-again-{}.txt", std::process::id()));
    std::fs::write(&file, "old words").unwrap();
    let last = format!("sum up @{}", file.display());
    let (port, log) = mock_server_log(["A", "B", "C", "D", "E"].iter().map(|t| reply(&[t], 50)).collect());
    let cfg = Config { port, ..laptop("again") };
    let chats = cfg.memory.as_ref().unwrap().folder().join("chats");
    let (desk, ..) = session(cfg, Fake::new("qwen"), &AtomicBool::new(false), |c| {
        assert_eq!((c.act(REGENERATE).0, c.act(&edit(1, "x")).0), (404, 404), "an empty chat");
        for q in ["first", "second"] {
            assert_eq!(ok(c.send(q)), OK);
            c.catch_up();
            c.until_idle();
        }
        let (first, second) = (turn_of(&c.page, "first"), turn_of(&c.page, "second"));
        for (body, code) in [
            (edit(99, "x"), 404), (edit(second, " "), 400), (edit(second, "/clear"), 400), (r#"{"do":"edit_turn","text":"x"}"#.into(), 400),
            (r#"{"do":"edit_turn","index":-1,"text":"x"}"#.into(), 400), (format!(r#"{{"do":"edit_turn","index":{}}}"#, second), 400),
        ] {
            let r = c.act(&body);
            assert!(r.0 == code && !error(&r).is_empty(), "{}: {:?}", body, r);
        }
        assert_eq!(lock(c.desk).app.history.len(), 2, "nothing was cut");
        assert_eq!(ok(c.act(&edit(second, &last))), OK);
        assert_eq!((c.act(&edit(first, "x")).0, c.act(REGENERATE).0), (409, 409), "it is working");
        c.catch_up();
        assert_eq!((c.page.texts("user"), c.page.texts("answer")[0], c.page.state["regenerate"].as_bool()), (vec!["first", last.as_str()], "A", Some(false)));
        c.until_idle();
        assert_eq!((c.page.texts("answer"), c.page.state["regenerate"].as_bool()), (vec!["A", "C"], Some(true)));
        assert_eq!(c.act(&edit(second, "x")).0, 404, "an old page");
        // the file is read again
        std::fs::write(&file, "new words").unwrap();
        assert_eq!(ok(c.act(REGENERATE)), OK);
        c.catch_up();
        c.until_idle();
        assert_eq!((c.page.texts("user").len(), c.page.texts("answer")), (2, vec!["A", "D"]));
        assert_eq!(ok(c.act(&edit(first, "FIRST"))), OK);
        c.catch_up();
        c.until_idle();
        assert_eq!((c.page.texts("user"), c.page.texts("answer")), (vec!["FIRST"], vec!["E"]));
    });
    std::fs::remove_file(&file).unwrap();
    let log = log.lock().unwrap();
    assert!(log[2].contains("old words") && !log[2].contains("second"), "{:?}", log);
    assert!(log[3].contains("new words") && !log[3].contains("old words"));
    assert!(log[4].contains("FIRST") && !log[4].contains("sum up"));
    assert_eq!(desk.app.history.len(), 1);
    let saved: Vec<String> = std::fs::read_dir(chats).unwrap().map(|f| std::fs::read_to_string(f.unwrap().path()).unwrap()).collect();
    assert!(saved.len() == 1 && saved[0].lines().count() == 1 && saved[0].contains(r#""user":"FIRST""#), "{:?}", saved);
}

#[test]
fn a_question_is_not_edited_while_a_model_starts_or_when_the_file_was_changed() {
    let (port, _) = mock_server_log(vec![reply(&["A"], 0)]);
    let fake = Fake { slow: vec!["miro"], ..Fake::new("qwen") };
    session(Config { port, ..laptop("noedit") }, fake, &AtomicBool::new(false), |c| {
        c.send("first");
        c.catch_up();
        c.until_idle();
        let turn = turn_of(&c.page, "first");
        lock(c.desk).app.cfg.mem().unwrap().save_turn("of another kestrel", "x", &[]).unwrap();
        for body in [edit(turn, "x"), REGENERATE.into()] {
            let r = c.act(&body);
            assert!(r.0 == 500 && error(&r).contains("nothing was changed"), "{:?}", r);
        }
        assert_eq!(lock(c.desk).app.history.len(), 1);
        c.send("/model miro");
        c.until("the switch", |p| p.state.get("switching").and_then(Val::as_str) == Some("miro"));
        assert_eq!((c.act(&edit(turn, "x")).0, c.act(REGENERATE).0, c.page.state["regenerate"].as_bool()), (409, 409, Some(false)));
    });
}

fn waiting(p: &Page) -> Vec<(u64, String)> {
    let list = p.state["queued"].as_arr().unwrap();
    list.iter().map(|q| (q.get("id").unwrap().as_u64().unwrap(), q.get_str("text").unwrap().to_string())).collect()
}

#[test]
fn messages_wait_while_qwen_works_and_start_in_order() {
    let (port, log) = mock_server_log(vec![reply(&["one"; 5], 100), reply(&["two"], 0), reply(&["three"], 0)]);
    let (desk, ..) = session(Config { port, ..laptop("queue") }, Fake::new("qwen"), &AtomicBool::new(false), |c| {
        c.send("first");
        c.catch_up();
        assert!(waiting(&c.page).is_empty(), "the key is always there");
        for t in ["second\r\n\x1b[31mline", "/usr/lib/foo.py: error", "3", "4", "5"] {
            assert_eq!(ok(c.send(t)), OK, "{}", t);
        }
        let full = c.send("6");
        assert!(full.0 == 409 && error(&full).contains("5 messages"), "{:?}", full);
        assert_eq!((c.send("/think high").0, c.send("/quit").0, c.act(r#"{"do":"new"}"#).0), (409, 409, 409));
        c.catch_up();
        assert_eq!(waiting(&c.page)[..2], [(1, "second\nline".into()), (2, "/usr/lib/foo.py: error".into())]);
        assert_eq!(c.page.texts("user"), ["first"]);
        assert_eq!(ok(c.act(r#"{"do":"unqueue","id":3}"#)), OK);
        assert_eq!((c.act(r#"{"do":"unqueue","id":3}"#).0, c.act(r#"{"do":"unqueue","id":99}"#).0, c.act(r#"{"do":"unqueue"}"#).0), (409, 409, 400));
        c.act(r#"{"do":"unqueue","id":4}"#);
        c.act(r#"{"do":"unqueue","id":5}"#);
        c.until("all answers", |p| p.texts("answer") == ["oneoneoneoneone", "two", "three"] && p.state["busy"] == Val::Bool(false));
        assert_eq!(c.page.texts("user"), ["first", "second\nline", "/usr/lib/foo.py: error"]);
        assert!(waiting(&c.page).is_empty());
    });
    assert_eq!((log.lock().unwrap().len(), desk.app.history.len()), (3, 3));
    assert_eq!(desk.app.input_hist, ["first", "second\nline", "/usr/lib/foo.py: error"]);
}

#[test]
fn the_page_works_while_the_first_model_loads() {
    let (port, log) = mock_server_log(vec![reply(&["one"], 0), reply(&["two"], 0)]);
    let (fake, go) = Fake::loading();
    let (desk, fake, _) = session(Config { port, ..laptop("first") }, fake, &AtomicBool::new(false), |c| {
        c.until("the start", |p| p.state.get("starting") == Some(&Val::Bool(true)));
        assert_eq!((ok(c.send("first")), ok(c.send("second")), ok(c.send("/think high"))), (OK, OK, OK));
        let no = c.send("/compact");
        assert!(no.0 == 409 && error(&no).contains("needs the model"), "{:?}", no);
        // the switch of a skill works, so a wrong name is what is wrong; a test run needs the model
        let (skill, learn) = (c.act(r#"{"do":"skill","name":"nope","on":true}"#), c.send("/learn try x"));
        assert!(skill.0 == 404 && error(&skill).contains("no skill named nope"), "{:?}", skill);
        assert!(learn.0 == 409 && error(&learn).contains("needs the model"), "{:?}", learn);
        c.catch_up();
        assert_eq!((waiting(&c.page).len(), c.page.texts("user").len()), (2, 0), "nothing is asked before the model is there");
        go.store(true, Ordering::SeqCst);
        c.until("both answers", |p| p.texts("answer") == ["one", "two"] && p.state["busy"] == Val::Bool(false));
        assert_eq!(c.page.state["starting"], Val::Bool(false));
    });
    assert_eq!((log.lock().unwrap().len(), desk.app.history.len()), (2, 2));
    assert!(fake.now.is_some());
}

#[test]
fn a_cancelled_first_start_sends_nothing() {
    let (port, log) = mock_server_log(vec![reply(&["never"], 0)]);
    let (desk, fake, _) = session(Config { port, ..laptop("firststop") }, Fake::loading().0, &AtomicBool::new(false), |c| {
        c.send("hello");
        c.act(r#"{"do":"stop"}"#);
        c.until("the end", |p| p.state.get("no_model") == Some(&Val::Bool(true)) && p.state["busy"] == Val::Bool(false));
        assert!(waiting(&c.page).is_empty() && c.page.texts("user").is_empty());
    });
    assert!(log.lock().unwrap().is_empty() && fake.now.is_none() && desk.app.history.is_empty());
}

#[test]
fn stopping_and_clearing_empty_the_queue() {
    for how in [r#"{"do":"stop"}"#, r#"{"do":"send","text":" /stop "}"#, r#"{"do":"clear_queue"}"#] {
        let (port, log) = mock_server_log(vec![reply(&["a"; 10], 100), reply(&["never"], 0)]);
        let (desk, ..) = session(Config { port, ..laptop("queuestop") }, Fake::new("qwen"), &AtomicBool::new(false), |c| {
            c.send("count");
            c.until("a part", |p| p.texts("answer") == ["…"]);
            c.send("next");
            c.send("and next");
            assert_eq!(ok(c.act(how)), OK);
            c.catch_up();
            assert!(waiting(&c.page).is_empty(), "{}", how);
            c.until_idle();
            thread::sleep(FRAME * 4);
            c.catch_up();
            assert_eq!((c.page.texts("user"), c.page.texts("error").len()), (vec!["count"], usize::from(how != r#"{"do":"clear_queue"}"#)));
        });
        assert!(log.lock().unwrap().len() == 1 && desk.app.input.is_empty(), "the page gives the text back, not the server");
    }
}

#[test]
fn a_file_of_the_laptop_does_not_wait_for_a_vm_mode() {
    session(Config { chat: false, ..laptop("queuevm") }, Fake::new("qwen"), &AtomicBool::new(false), |c| {
        lock(c.desk).app.start_turn("q");
        let no = c.send("what is in @Cargo.toml");
        assert!(no.0 == 403 && error(&no).contains("Not sent: @Cargo.toml"), "{:?}", no);
        assert_eq!(ok(c.send("and what else?")), OK);
        assert_eq!(lock(c.desk).app.queued().len(), 1);
        lock(c.desk).app.apply(TurnEvent::Error("x".into()));
    });
}

#[test]
fn slash_commands_work_as_typed() {
    session(laptop("slash"), Fake::new("qwen"), &AtomicBool::new(false), |c| {
        c.send("/think high");
        c.send("/nonsense x");
        c.catch_up();
        assert_eq!(c.page.state["think"].as_str(), Some("high"));
        assert!(c.last().get_str("k") == Some("error") && c.last().get_str("text").unwrap().contains("Unknown command"));
        assert_eq!(ok(c.send("/stop")), OK);
        c.catch_up();
        assert_eq!(c.last().get_str("text"), Some("Nothing is running."));
        assert_eq!(ok(c.send("/model miro")), OK);
        c.until("the model", |p| p.state["model"].as_str() == Some("miro") && p.state["switching"] == Val::Null);
        let (s, v) = c.get("status", &[]);
        assert!(s == 200 && v.get_str("text").unwrap().contains("miro"), "{:?}", v);
        for bad in ["", "{", "[]", r#"{"do":"fly"}"#, r#"{"do":"send"}"#, r#"{"do":"send","text":" "}"#, r#"{"do":"confirm","id":1}"#, r#"{"do":"schedule","cmd":"add","name":"x"}"#] {
            assert_eq!(c.act(bad).0, 400, "{}", bad);
        }
        assert_eq!(c.act(r#"{"do":"see","image":"nope"}"#).0, 404);
        assert_eq!((c.call(req("GET", "/api/do", &[], b"")).0, c.call(req("GET", "/api/x", &[], b"")).0, c.get("x", &[]).0), (405, 404, 400));
        assert_eq!(ok(c.act(r#"{"do":"new"}"#)), OK);
        c.catch_up();
        assert!(c.page.blocks.len() == 1 && c.last().get_str("text").unwrap().contains("new chat"), "{:?}", c.page.blocks);
    });
}

#[test]
fn a_question_is_answered_by_number_and_not_too_early() {
    session(laptop("confirm"), Fake::new("qwen"), &AtomicBool::new(false), |c| {
        let ask = |c: &mut Client, n: u64| {
            let (tx, rx) = mpsc::channel();
            {
                let mut d = lock(c.desk);
                d.app.start_turn("q");
                d.app.apply(TurnEvent::Confirm(format!("question {}", n), tx));
            }
            c.get("status", &[]); // any request sends what is new
            c.until("the question", |p| p.state.get("confirm").and_then(|q| q.get("id")).and_then(Val::as_u64) == Some(n));
            rx
        };
        let answer = |c: &Client, id: u64, yes: bool| c.act(&format!(r#"{{"do":"confirm","id":{},"yes":{}}}"#, id, yes)).0;
        let first = ask(c, 1);
        assert_eq!((answer(c, 1, true), c.send("y").0), (409, 200), "a message waits and is no answer");
        assert!(first.try_recv().is_err());
        thread::sleep(Duration::from_millis(750));
        assert_eq!((answer(c, 0, true), answer(c, 1, true), answer(c, 1, true)), (409, 200, 409));
        assert_eq!(first.try_recv(), Ok(true));
        let second = ask(c, 2);
        // the pause also counts for a page that comes later
        thread::sleep(Duration::from_millis(750));
        lock(c.desk).first();
        assert_eq!((answer(c, 2, true), second.try_recv().is_err()), (409, true));
        assert_eq!((answer(c, 1, false), second.try_recv().is_err()), (409, true));
        assert_eq!((answer(c, 2, false), second.try_recv()), (200, Ok(false)));
        // stopping says no
        let third = ask(c, 3);
        assert_eq!((ok(c.act(r#"{"do":"stop"}"#)), third.try_recv()), (OK, Ok(false)));
        lock(c.desk).app.apply(TurnEvent::Error("stopped".into()));
    });
}

#[test]
fn another_chat_drops_the_artifacts() {
    let mut cfg = laptop("mode");
    let m = cfg.memory.as_mut().unwrap();
    m.save_turn("old", "chat", &[]).unwrap();
    m.new_chat();
    let mut desk = Desk::new(App::for_tests(cfg).for_page(), Artifacts::default());
    let engine = Mutex::new(Fake::new("qwen"));
    thread::scope(|sc| {
        let mut w = Work::new(sc, &engine, CatchUp::new(None));
        for (line, new) in [("/think low", false), ("/mode auto", true), ("/mode dark", false), ("/mode chat", true), ("/mode chat", false), ("/clear", true), ("/resume 1", true)] {
            // of a kind that every mode may show
            desk.artifacts.pages(vec![("http://a.org/".into(), "text".into(), vec![], String::new())]);
            desk.look_at_artifacts();
            assert!(desk.handle(Ask::Send(line.into()), &mut w).0.is_ok());
            desk.look_at_artifacts();
            assert_eq!(desk.artifacts.list().as_arr().unwrap().is_empty(), new, "{}", line);
        }
        assert_eq!(desk.app.history.len(), 1, "resumed");
    });
}

#[test]
fn the_vm_modes_and_limited_tools_get_nothing_of_the_laptop() {
    for limited in [None, Some(ToolScope::Web), Some(ToolScope::Readonly), Some(ToolScope::None)] {
        let mut cfg = laptop("refused");
        let m = cfg.memory.as_mut().unwrap();
        m.remember("plan", "Private.").unwrap();
        m.save_turn("old question", "old answer", &[]).unwrap();
        m.save_dossier("kernel", "text", &[]).unwrap();
        m.new_chat();
        let old = m.newest_chats(1)[0].name.clone();
        (cfg.chat, cfg.tools) = (limited.is_some(), limited.unwrap_or_default());
        let (desk, ..) = session(cfg, Fake::new("qwen"), &AtomicBool::new(false), |c| {
            c.get("status", &[]);
            c.catch_up();
            let before = c.page.blocks.len();
            let mut refused = vec![
                c.get("files", &[("q", "Cargo")]),
                c.get("chats", &[]),
                c.get("schedule", &[]),
                c.get("skills", &[]),
                c.get("packs", &[]),
                c.get("learn", &[]),
                c.act(r#"{"do":"skill","name":"helper","on":true}"#),
                c.get("run", &[("name", "2026-01-01_0000_x.md")]),
                c.call(req("POST", "/api/upload", &[("name", "a.png")], b"x")),
                c.act(&format!(r#"{{"do":"resume","name":"{}"}}"#, old)),
                c.get("chat_files", &[("name", &old)]),
                c.act(&format!(r#"{{"do":"delete_chat","name":"{}","mark":"x","files":[]}}"#, old)),
                c.act(r#"{"do":"schedule","cmd":"run","name":"x"}"#),
                c.act(r#"{"do":"schedule","cmd":"delete","name":"x"}"#),
                c.send("what is in @Cargo.toml"),
            ];
            if limited.is_none() {
                refused.extend([
                    c.get("notes", &[]),
                    c.get("note", &[("name", "plan")]),
                    c.act(r#"{"do":"note_forget","name":"plan"}"#),
                    c.act(r#"{"do":"snippet","lang":"html","text":"<b>"}"#),
                ]);
            }
            // the VM modes have their own list; the laptop's is not in it
            if limited.is_none() {
                assert_eq!(c.get("dossiers", &[]).1.get("dossiers").and_then(Val::as_arr).map(|a| a.len()), Some(0));
                assert_eq!(c.get("dossier", &[("name", "kernel")]).0, 404);
                assert_eq!(c.act(r#"{"do":"dossier_save","name":"x"}"#).0, 400, "no answer yet");
            }
            for r in &refused {
                assert!(r.0 == 403 && !error(r).is_empty(), "{:?}: {:?}", limited, r);
            }
            c.catch_up();
            assert_eq!(c.page.blocks.len(), before, "panels do not write into the chat");
            // the slash commands say the same
            c.send(&format!("/resume {}", old));
            c.send("/see x.png");
            c.catch_up();
            assert_eq!(c.page.texts("error").len(), 2, "{:?}", c.page.blocks);
        });
        assert!(desk.app.history.is_empty() && desk.app.cfg.memory.unwrap().show("plan").is_ok());
    }
}

#[test]
fn the_chat_is_exported_in_laptop_mode_only() {
    let (port, _) = mock_server_log(vec![reply(&["The ", "password: hunter2\n", "ends"], 0), reply(&["slow"; 20], 100)]);
    session(Config { port, ..laptop("export") }, Fake::new("qwen"), &AtomicBool::new(false), |c| {
        let none = c.get("export", &[]);
        assert!(none.0 == 404 && error(&none).contains("no finished question"), "{:?}", none);
        c.send("first");
        c.catch_up();
        c.until_idle();
        c.send("second");
        c.until("a part", |p| p.texts("answer").len() == 2);
        // it works while Qwen does, and changes nothing
        let before = lock(c.desk).app.blocks.len();
        let (s, v) = c.get("export", &[]);
        let text = v.get_str("text").unwrap();
        assert_eq!((s, text), (200, "# Chat with Qwen\n\n## You\n\n> first\n\n## Qwen\n\n> [removed: looked like a password or key]\n> ends\n"));
        assert_eq!((v.get("questions").and_then(Val::as_u64), v.get("hidden").and_then(Val::as_u64)), (Some(1), Some(1)));
        assert!(lock(c.desk).app.busy && lock(c.desk).app.blocks.len() == before);
        c.act(r#"{"do":"stop"}"#);
        c.until_idle();
        // a VM mode: refused, also with text that could be exported
        c.send("/mode dark");
        lock(c.desk).app.start_turn("dark");
        lock(c.desk).app.apply(TurnEvent::Error("stopped".into()));
        let no = c.get("export", &[]);
        assert!(no.0 == 403 && error(&no).contains("laptop mode only") && error(&no).contains("save this as"), "{:?}", no);
    });
    for tools in [ToolScope::Web, ToolScope::Readonly, ToolScope::None] {
        session(Config { tools, ..laptop("exportlimited") }, Fake::new("qwen"), &AtomicBool::new(false), |c| {
            lock(c.desk).app.start_turn("q");
            lock(c.desk).app.apply(TurnEvent::Error("stopped".into()));
            let no = c.get("export", &[]);
            assert!(no.0 == 403 && error(&no).contains("--tools"), "{:?}", no);
        });
    }
}

#[test]
fn skills_are_switched_and_packs_listed() {
    let cfg = laptop("skills");
    let root = cfg.memory.as_ref().unwrap().folder().to_path_buf();
    for (at, text) in [("skills/helper/SKILL.md", "---\nname: helper\ndescription: Helps.\n---\nx\n"), ("skills/bad/x", ""), ("packs/board.md", "# Board\nPin 17.")] {
        std::fs::create_dir_all(root.join(at).parent().unwrap()).unwrap();
        std::fs::write(root.join(at), text).unwrap();
    }
    session(cfg, Fake::new("qwen"), &AtomicBool::new(false), |c| {
        let first = |v: &(u16, Val), k: &str| v.1.get(k).and_then(Val::as_arr).and_then(|a| a.first()).cloned().unwrap_or_else(|| panic!("{}: {:?}", k, v));
        let v = c.get("skills", &[]);
        assert_eq!((first(&v, "skills").get_str("name"), first(&v, "skills").get_str("state")), (Some("helper"), Some("off")));
        assert_eq!(first(&v, "broken").get_str("name"), Some("bad"));
        assert_eq!((first(&v, "own").get_str("name"), first(&v, "own").get_str("state")), (Some("fix-bug"), Some("on")));
        assert_eq!(c.act(r#"{"do":"skill","name":"fix-bug","on":false}"#).0, 200);
        assert_eq!(first(&c.get("skills", &[]), "own").get_str("state"), Some("off"));
        assert_eq!(c.act(r#"{"do":"skill","name":"helper","on":true}"#).0, 200);
        assert_eq!(first(&c.get("skills", &[]), "skills").get_str("state"), Some("on"));
        assert_eq!((c.act(r#"{"do":"skill","name":"nope","on":true}"#).0, c.act(r#"{"do":"skill","name":"helper"}"#).0), (404, 400));
        c.send("/pack board");
        c.catch_up();
        assert!(c.last().get_str("text").unwrap().contains("is loaded"));
        let v = c.get("packs", &[]);
        assert_eq!((first(&v, "packs").get_str("about"), first(&v, "packs").get("loaded")), (Some("Board"), Some(&Val::Bool(true))));
    });
}

#[test]
fn failures_tests_and_rules_are_listed() {
    let cfg = laptop("learn");
    let root = cfg.memory.as_ref().unwrap().folder().to_path_buf();
    crate::learn::failures::add(&root, vec![crate::learn::Failure::new(crate::learn::Kind::Undo, "", "", "c"); 2]).unwrap();
    crate::learn::cases::save(&root, &std::env::temp_dir(), "one -- true", "q", None, &|_| None).unwrap();
    session(cfg, Fake::new("qwen"), &AtomicBool::new(false), |c| {
        let (code, v) = c.get("learn", &[]);
        assert_eq!(code, 200);
        let first = |k: &str| v.get(k).and_then(Val::as_arr).and_then(|a| a.first()).cloned();
        assert_eq!(first("failures").and_then(|f| f.get("count").and_then(Val::as_u64)), Some(2));
        assert!(first("tests").and_then(|t| t.as_str().map(str::to_string)) == Some("one".into()) && first("rules").is_none());
    });
}

#[test]
fn panels_show_the_notes_files_and_schedules() {
    let cfg = laptop("panels");
    let m = cfg.memory.as_ref().unwrap().clone();
    m.remember("editor", "Uses helix.").unwrap();
    m.save_dossier("kernel", "text", &[]).unwrap();
    let root = m.folder().to_path_buf();
    std::fs::write(root.join("schedules.toml"), "[[task]]\nname = \"news\"\nschedule = \"daily 09:00\"\nprompt = \"p\"\n").unwrap();
    std::fs::create_dir_all(root.join("schedules/runs")).unwrap();
    let file = "2026-12-21_0100_news.md";
    std::fs::write(root.join("schedules/runs").join(file), "# news\n\nresult\n").unwrap();
    std::fs::write(root.join("schedules/inbox.json"), format!(r#"{{"version":1,"runs":[{{"file":"{}","name":"news","time":1797811200,"read":false}}]}}"#, file)).unwrap();
    let (desk, ..) = session(cfg, Fake::new("qwen"), &AtomicBool::new(false), |c| {
        c.get("status", &[]);
        c.catch_up();
        let before = c.page.blocks.len();
        let first = |v: &(u16, Val), k: &str| v.1.get(k).and_then(Val::as_arr).and_then(|a| a.first()).cloned().unwrap_or_else(|| panic!("{}: {:?}", k, v));
        let v = c.get("notes", &[]);
        assert_eq!((first(&v, "notes").get_str("name"), first(&v, "notes").get_str("about")), (Some("editor"), Some("Uses helix.")));
        assert!(v.1.get_str("text").unwrap().contains("editor") && v.1.get_str("folder") == root.to_str());
        assert_eq!((c.get("note", &[("name", "editor")]).0, c.get("note", &[("name", "nope")]).0), (200, 404));
        assert_eq!(first(&c.get("dossiers", &[]), "dossiers").get_str("name"), Some("kernel"));
        assert_eq!((c.get("dossier", &[("name", "kernel")]).0, c.get("dossier", &[("name", "../x")]).0), (200, 404));
        let v = c.get("schedule", &[]);
        assert_eq!((first(&v, "tasks").get_str("name"), first(&v, "tasks").get_str("tools")), (Some("news"), Some("web")));
        assert_eq!((first(&v, "inbox").get_str("file"), first(&v, "inbox").get("time").and_then(Val::as_u64)), (Some(file), Some(1_797_811_200)));
        assert_eq!((c.get("run", &[("name", "1")]).0, c.get("run", &[("name", "../x.md")]).0), (400, 400));
        assert!(c.get("run", &[("name", file)]).1.get_str("html").unwrap().contains("result"));
        assert!(c.get("schedule", &[]).1.get("inbox").unwrap().as_arr().unwrap().is_empty(), "read");
        assert_eq!(ok(c.act(r#"{"do":"schedule","cmd":"pause","name":"news"}"#)), OK);
        assert_eq!(first(&c.get("schedule", &[]), "tasks").get("paused"), Some(&Val::Bool(true)));
        assert_eq!(c.act(r#"{"do":"schedule","cmd":"pause","name":"nope"}"#).0, 404);
        // tests run in tui/
        let v = c.get("files", &[("q", "Cargo.toml")]);
        assert_eq!((first(&v, "files").get_str("path"), first(&v, "files").get_str("token")), (Some("Cargo.toml"), Some("@Cargo.toml")));
        assert_eq!(ok(c.act(r#"{"do":"note_forget","name":"editor"}"#)), OK);
        assert_eq!(c.act(r#"{"do":"note_forget","name":"editor"}"#).0, 404);
        assert_eq!(c.act(r#"{"do":"dossier_save","name":"x"}"#).0, 400, "no answer yet");
        assert_eq!(c.act(r#"{"do":"snippet","lang":"html","text":"<b>"}"#).0, 403, "not from this chat");
        let v = c.get("models", &[]);
        assert!(v.0 == 200 && first(&v, "models").get("ctx").is_some());
        assert_eq!(c.get("source", &[("artifact", "nope")]).0, 404);
        c.catch_up();
        assert_eq!(c.page.blocks.len(), before, "panels do not write into the chat");
    });
    assert!(desk.app.history.is_empty());
}

#[test]
fn a_resumed_chat_shows_all_its_turns() {
    let mut cfg = laptop("resume");
    let m = cfg.memory.as_mut().unwrap();
    for i in 0..150 {
        m.save_turn(&format!("question {}", i), &format!("answer {}", i), &[]).unwrap();
    }
    m.new_chat();
    session(cfg, Fake::new("qwen"), &AtomicBool::new(false), |c| {
        let v = c.get("chats", &[]).1;
        let chat = &v.get("chats").unwrap().as_arr().unwrap()[0];
        let name = chat.get_str("name").unwrap().to_string();
        assert_eq!(chat.get("turns").and_then(Val::as_u64), Some(150));
        assert_eq!(c.get("chats", &[("q", "zebra")]).1.get("chats").unwrap().as_arr().unwrap().len(), 0);
        let all = |c: &mut Client| {
            c.catch_up();
            let (u, a) = (c.page.texts("user"), c.page.texts("answer"));
            assert!(u.len() == 150 && a.len() == 150 && u[0] == "question 0" && a[149] == "answer 149", "{} {}", u.len(), a.len());
        };
        assert_eq!(ok(c.act(&format!(r#"{{"do":"resume","name":"{}"}}"#, name))), OK);
        all(c);
        c.send("/status");
        all(c); // the next lines do not push them out
        assert_eq!(c.act(r#"{"do":"resume","name":"nope"}"#).0, 404);
        c.send("/clear");
        c.send("/resume 1");
        all(c);
    });
}

/// A folder with a fake `gio` as the only trash of this session, and one for the files of Qwen.
fn trash(cfg: &Config, tag: &str) -> (crate::clipboard::testutil::FakeClip, PathBuf) {
    let f = crate::clipboard::testutil::FakeClip::new(tag).add("gio", r#"[ -e "$D/full" ] && exit 1; mkdir -p "$D/trash" && mv -- "$3" "$D/trash/""#);
    let root = cfg.memory.as_ref().unwrap().folder().to_path_buf();
    std::fs::create_dir_all(&root).unwrap();
    std::os::unix::fs::symlink(&f.0, root.join("bin")).unwrap();
    let d = f.0.join("work");
    std::fs::create_dir(&d).unwrap();
    let d = d.canonicalize().unwrap();
    (f, d)
}

/// The open chat gets a turn that made these files.
fn made(m: &Memory, dir: &std::path::Path, names: &[&str]) {
    let one = |n: &&str| {
        std::fs::write(dir.join(n), n).unwrap();
        crate::memory::Wrote { path: dir.join(n), before: None, now: crate::memory::mark(&dir.join(n)).unwrap() }
    };
    m.save_turn_with("make the zebra files", "ok", &[], &names.iter().map(one).collect::<Vec<_>>()).unwrap();
}

fn delete(chat: &Val, ids: &str) -> String {
    format!(r#"{{"do":"delete_chat","name":"{}","mark":"{}","files":{}}}"#, chat.get_str("name").unwrap(), chat.get_str("mark").unwrap(), ids)
}

#[test]
fn a_chat_is_deleted_with_or_without_its_files() {
    use crate::opener::Panel;
    let mut cfg = laptop("delete");
    let (bin, d) = trash(&cfg, "guidelete");
    let m = cfg.memory.as_mut().unwrap();
    let root = m.folder().to_path_buf();
    let mut names = Vec::new();
    for files in [&["a.html", "b.txt", "c.txt"][..], &["keep.txt"], &["full.txt"]] {
        made(m, &d, files);
        names.push(m.chat_files("").unwrap().name);
        m.new_chat();
    }
    let there = |n: &str| d.join(n).exists();
    let chats = || std::fs::read_dir(root.join("chats")).unwrap().count();
    session(cfg, Fake::new("qwen"), &AtomicBool::new(false), |c| {
        let list = |c: &Client, n: &str| c.get("chat_files", &[("name", n)]).1;
        let first = list(c, &names[0]);
        let files = first.get("files").and_then(Val::as_arr).unwrap();
        assert!(files.len() == 3 && files[0].get_str("path") == d.join("a.html").to_str() && files[0].get("why") == Some(&Val::Null), "{:?}", first);
        assert_eq!((first.get_str("title"), first.get_str("list")), (Some("make the zebra files"), Some("all")));
        assert_eq!((c.get("chat_files", &[("name", "../memory/x")]).0, c.get("chat_files", &[]).0), (404, 404), "nothing was asked in the open one");
        // nothing changes by a wrong request
        for (body, code) in [
            (delete(&first, "[3]"), 400), (delete(&first, "[0,99]"), 400), (delete(&first, "[-1]"), 400), (delete(&first, r#"["/etc/passwd"]"#), 400), (delete(&first, "null"), 400),
            (r#"{"do":"delete_chat","files":[]}"#.into(), 400), (r#"{"do":"delete_chat","name":"nope","mark":"x","files":[]}"#.into(), 404),
            (delete(&first, "[0]").replace(first.get_str("mark").unwrap(), "1-0"), 409),
        ] {
            let r = c.act(&body);
            assert!(r.0 == code && !error(&r).is_empty(), "{}: {:?}", body, r);
        }
        assert!(chats() == 3 && there("a.html") && there("b.txt"));
        // shown in the panel, and one is changed after the list was shown
        c.api.artifacts.show_file(&d.join("a.html"), false, "x").unwrap();
        c.api.artifacts.show_file(&d.join("keep.txt"), false, "y").unwrap();
        std::fs::write(d.join("b.txt"), "mine").unwrap();
        let (s, r) = c.act(&delete(&first, "[0,1]"));
        assert_eq!((s, r.get_str("text")), (200, Some("The chat is deleted. 1 file moved to the trash. 2 files kept.")));
        let kept = r.get("kept").and_then(Val::as_arr).unwrap();
        assert!(kept.len() == 2 && kept[0].get_str("path") == d.join("b.txt").to_str() && kept[0].get_str("why") == Some("changed since then"), "{:?}", kept);
        assert!(kept[1].get_str("path") == d.join("c.txt").to_str() && kept[1].get("why") == Some(&Val::Null), "it was not chosen");
        assert!(!there("a.html") && there("b.txt") && there("c.txt") && bin.file("trash/a.html") == "a.html" && chats() == 2);
        let shown = c.api.artifacts.list();
        assert!(shown.as_arr().unwrap().len() == 1 && shown.as_arr().unwrap()[0].get_str("name") == Some("keep.txt"), "{:?}", shown);
        let left = c.get("chats", &[("q", "zebra")]).1;
        assert_eq!(left.get("chats").and_then(Val::as_arr).unwrap().len(), 2);
        // without the files
        let as_it_is = || (std::fs::read(d.join("keep.txt")).unwrap(), std::fs::metadata(d.join("keep.txt")).unwrap().modified().unwrap());
        let before = as_it_is();
        let r = c.act(&delete(&list(c, &names[1]), "[]"));
        assert_eq!(r.1.get_str("text"), Some("The chat is deleted. 1 file kept."));
        assert_eq!(r.1.get("kept").and_then(Val::as_arr).unwrap()[0].get_str("path"), d.join("keep.txt").to_str(), "the user is told where it is");
        assert!(as_it_is() == before && before.0 == b"keep.txt" && chats() == 1, "not touched");
        assert_eq!(c.api.artifacts.list().as_arr().unwrap().len(), 1, "and still in the panel");
        // a trash that takes nothing
        std::fs::write(bin.0.join("full"), "").unwrap();
        let r = c.act(&delete(&list(c, &names[2]), "[0]"));
        assert!(r.0 == 200 && r.1.to_json().contains("the trash did not take it") && there("full.txt"), "{:?}", r);
        assert_eq!(chats(), 0);
    });
}

#[test]
fn no_file_is_touched_when_the_chat_stays_or_there_is_no_trash() {
    use std::os::unix::fs::PermissionsExt;
    let mut cfg = laptop("deletefail");
    let (bin, d) = trash(&cfg, "guideletefail");
    let m = cfg.memory.as_mut().unwrap();
    let chats = m.folder().join("chats");
    made(m, &d, &["a.txt"]);
    let name = m.chat_files("").unwrap().name;
    m.new_chat();
    session(cfg, Fake::new("qwen"), &AtomicBool::new(false), |c| {
        let chat = c.get("chat_files", &[("name", &name)]).1;
        let mode = |n| std::fs::set_permissions(&chats, std::fs::Permissions::from_mode(n)).unwrap();
        mode(0o500);
        let r = c.act(&delete(&chat, "[0]"));
        mode(0o700);
        assert!(r.0 == 409 && error(&r).contains("nothing was changed") && d.join("a.txt").exists() && !bin.0.join("trash").exists(), "{:?}", r);
        std::fs::remove_file(bin.0.join("gio")).unwrap();
        let r = c.act(&delete(&chat, "[0]"));
        assert!(r.0 == 200 && r.1.to_json().contains("no trash program") && d.join("a.txt").exists(), "{:?}", r);
    });
}

#[test]
fn the_open_chat_is_deleted_only_when_nothing_runs_or_waits() {
    let (port, _) = mock_server_log(vec![reply(&["one"], 0), reply(&["a"; 10], 100)]);
    let mut cfg = Config { port, ..laptop("deleteopen") };
    let (_bin, d) = trash(&cfg, "guideleteopen");
    let m = cfg.memory.as_mut().unwrap();
    let chats = m.folder().join("chats");
    for _ in 0..2 {
        made(m, &d, &["a.txt"]);
        m.new_chat();
    }
    let old: Vec<String> = m.newest_chats(2).into_iter().map(|c| c.name).collect();
    session(cfg, Fake::new("qwen"), &AtomicBool::new(false), |c| {
        c.send("first");
        c.catch_up();
        c.until_idle();
        let open = c.get("chat_files", &[]).1;
        let two = c.get("chat_files", &[("name", &old[0])]).1;
        c.send("second");
        let r = c.act(&delete(&open, "[]"));
        assert!(r.0 == 409 && error(&r).contains("still working"), "{:?}", r);
        assert_eq!(c.act(&delete(&two, "[0]")).0, 409, "what the turn does with the files is not known yet");
        assert_eq!(c.act(&delete(&two, "[]")).0, 200, "another chat alone");
        c.catch_up();
        c.until_idle();
        assert_eq!(c.act(&delete(&open, "[]")).0, 409, "it has one more turn now");
        let open = c.get("chat_files", &[]).1;
        lock(c.desk).app.busy = true;
        lock(c.desk).app.queue("waits").unwrap();
        // the loop would start it at once, so it is asked directly
        {
            let mut d = lock(c.desk);
            d.app.busy = false;
            let engine = Mutex::new(Fake::new("qwen"));
            thread::scope(|sc| {
                let mut w = Work::new(sc, &engine, CatchUp::new(None));
                let ask = Ask::DeleteChat { name: open.get_str("name").unwrap().into(), mark: open.get_str("mark").unwrap().into(), files: false };
                assert!(matches!(d.handle(ask, &mut w).0, Err(Refused(409, why)) if why.contains("waiting")));
            });
            d.app.clear_queue();
        }
        assert_eq!(std::fs::read_dir(&chats).unwrap().count(), 2);
        assert_eq!(ok(c.act(&delete(&open, "[]"))), OK);
        c.catch_up();
        assert!(c.page.texts("user").is_empty() && c.page.state["turns"].as_u64() == Some(0), "a new chat");
        assert_eq!((std::fs::read_dir(&chats).unwrap().count(), c.get("chat_files", &[]).0), (1, 404));
    });
}

#[test]
fn uploads_are_kept_apart_and_removed() {
    let mut kept = PathBuf::new();
    let slot = &mut kept;
    session(laptop("upload"), Fake::new("qwen"), &AtomicBool::new(false), |c| {
        let (s, v) = c.call(req("POST", "/api/upload", &[("name", "../my shot.png")], b"\x89PNG\r\n\x1a\nx"));
        let token = v.get_str("token").unwrap();
        assert!(s == 200 && v.get("image") == Some(&Val::Bool(true)) && token.starts_with("@\"/") && token.ends_with("/my shot.png\""), "{}", token);
        *slot = c.api.uploads.find(v.get_str("upload").unwrap()).unwrap().0;
        assert!(slot.exists());
        let (_, v) = c.call(req("POST", "/api/upload", &[("name", "a.txt")], b"secret word"));
        assert_eq!(v.get("image"), Some(&Val::Bool(false)));
    });
    assert!(!kept.as_os_str().is_empty() && !kept.exists());
}

#[test]
fn leaving_during_a_turn_stops_it_first() {
    for how in ["quit", "signal"] {
        let (port, _) = mock_server_log(vec![reply(&["a"; 100], 100)]);
        let t0 = Instant::now();
        let (desk, _, rest) = session(Config { port, ..laptop("quit") }, Fake::new("qwen"), &AtomicBool::new(false), |c| {
            c.send("count");
            c.until("a part", |p| p.texts("answer") == ["…"]);
            if how == "quit" {
                assert_eq!(ok(c.act(r#"{"do":"quit"}"#)), OK);
                let late = c.send("more");
                assert!(matches!(late.0, 409 | 503), "{:?}", late);
            }
        });
        assert!(t0.elapsed() < Duration::from_secs(8) && !desk.app.busy, "{}", how);
        assert_eq!(rest.iter().filter(|m| m.contains(r#""t":"bye""#)).count(), 1);
        assert_eq!(rest.last().map(String::as_str), Some(r#"{"t":"bye"}"#));
    }
}

#[test]
fn leaving_during_a_switch_waits_for_its_end() {
    let fake = Fake { slow: vec!["miro", "qwen"], ..Fake::new("qwen") };
    let (_, engine, _) = session(laptop("switch"), fake, &AtomicBool::new(false), |c| {
        c.send("/model miro");
        c.until("the switch", |p| p.state.get("switching").and_then(Val::as_str) == Some("miro"));
        let busy = c.send("hello");
        assert!(busy.0 == 409 && error(&busy).contains("miro"), "{:?}", busy);
        assert_eq!(ok(c.send("/quit")), OK);
    });
    assert!(engine.now.is_none());
}

#[test]
fn a_call_that_nobody_waits_for_is_not_done() {
    let (tx, calls) = mpsc::channel();
    let mut api = Api::new(tx.clone(), Artifacts::default());
    api.limit = Duration::from_millis(50);
    let late = api.answer(&req("POST", "/api/do", &[], br#"{"do":"send","text":"/think high"}"#));
    assert_eq!(late.status, 503);
    let desk = Mutex::new(Desk::new(App::for_tests(laptop("late")).for_page(), Artifacts::default()));
    let think = lock(&desk).app.cfg.think.name();
    tx.send(Call { ask: Ask::Quit, reply: mpsc::channel().0, until: Instant::now() + Duration::from_secs(5) }).unwrap();
    serve_with(&desk, &calls, &Mutex::new(Fake::new("qwen")), CatchUp::new(None), &AtomicBool::new(false), &|_| {});
    assert_eq!(lock(&desk).app.cfg.think.name(), think);
    drop(calls);
    assert_eq!(api.answer(&req("GET", "/api/get", &[("what", "status")], b"")).status, 503, "after the end");
}

#[test]
fn pages_of_the_vm_are_listed_without_opening() {
    let mut desk = Desk::new(App::for_tests(Config::default()).for_page(), Artifacts::default());
    desk.artifacts.pages(vec![("http://a.onion/".into(), "Title\n\ntext".into(), vec![], String::new())]);
    assert!(desk.look_at_artifacts());
    let id = desk.artifacts.list().as_arr().unwrap()[0].get_str("id").unwrap().to_string();
    let m = desk.messages().concat();
    assert!(m.contains(&id) && m.contains("webpage") && !m.contains(r#""t":"open""#), "{}", m);
    // /open is for laptop mode, as on the screen
    let engine = Mutex::new(Fake::new("qwen"));
    thread::scope(|sc| {
        let mut w = Work::new(sc, &engine, CatchUp::new(None));
        assert!(desk.handle(Ask::Send("/open".into()), &mut w).0.is_ok());
        assert!(!desk.messages().concat().contains(r#""t":"open""#));
        // in laptop mode it opens the panel again
        desk.handle(Ask::Send("/mode chat".into()), &mut w).0.map(drop).unwrap();
        desk.look_at_artifacts();
        let id = desk.artifacts.snippet("html", "<b>").unwrap();
        desk.handle(Ask::Send("/open".into()), &mut w).0.map(drop).unwrap();
        assert_eq!(desk.messages().last(), Some(&format!(r#"{{"t":"open","artifact":"{}"}}"#, id)));
    });
}

/// The whole program without its terminal: servers, loop, answer, preview, end.
#[test]
fn a_chat_over_tcp() {
    let (port, _) = mock_server_log(vec![reply(&["```html\n", "<b>x</b>\n```"], 50)]);
    let gui = Gui::start(Config { port, ..laptop("tcp") }).unwrap();
    let (app, preview, key) = (gui.server.app, gui.server.preview, gui.server.key.clone());
    let http = |port: u16, line: &str, headers: &str, body: &str| {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        write!(s, "{} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{}\r\n{}", line, port, headers, body).unwrap();
        s
    };
    let whole = |mut s: TcpStream| {
        let mut t = String::new();
        s.read_to_string(&mut t).unwrap();
        t
    };
    let act = |body: &str| {
        let h = format!("X-Kestrel-Key: {}\r\nOrigin: http://127.0.0.1:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n", key, app, body.len());
        whole(http(app, "POST /api/do", &h, body))
    };
    let (engine, stop) = (Mutex::new(Fake::new("qwen")), AtomicBool::new(false));
    thread::scope(|sc| {
        sc.spawn(|| gui.serve_until_quit(&engine, &stop, false));
        // the loop must end, whatever fails here
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            assert!(whole(http(app, "GET /", "", "")).starts_with("HTTP/1.1 200"));
            assert!(whole(http(app, "GET /api/events", "", "")).starts_with("HTTP/1.1 401"));
            // deleting a chat has the checks of every action
            let body = r#"{"do":"delete_chat","name":"x","mark":"x","files":[]}"#;
            let own = format!("http://127.0.0.1:{}", app);
            for (k, origin, more, code) in [("wrong", own.as_str(), "", "401"), (&key, "http://evil.example", "", "403"), (&key, &own, "Sec-Fetch-Site: cross-site\r\n", "403"), (&key, &own, "", "404")] {
                let h = format!("X-Kestrel-Key: {}\r\nOrigin: {}\r\n{}Content-Type: application/json\r\nContent-Length: {}\r\n", k, origin, more, body.len());
                let r = whole(http(app, "POST /api/do", &h, body));
                assert!(r.starts_with(&format!("HTTP/1.1 {}", code)), "{} {} {}: {}", k, origin, more, r);
            }
            let events = http(app, "GET /api/events", &format!("X-Kestrel-Key: {}\r\n", key), "");
            let mut lines = BufReader::new(events).lines().map_while(Result::ok).filter_map(|l| l.strip_prefix("data: ").map(str::to_string));
            let mut page = Page::default();
            page.take(&lines.next().unwrap());
            assert_eq!(page.state["preview"].as_str(), Some(format!("http://127.0.0.1:{}", preview).as_str()));
            assert!(act(r#"{"do":"send","text":"hi"}"#).starts_with("HTTP/1.1 200"));
            while !(page.texts("answer") == ["```html\n<b>x</b>\n```"] && page.state["busy"] == Val::Bool(false)) {
                page.take(&lines.next().expect("the stream ended"));
            }
            let made = act(r#"{"do":"snippet","lang":"html","text":"<b>x</b>\n"}"#);
            let made = json::parse(made.split_once("\r\n\r\n").unwrap().1).unwrap();
            let line = format!("GET /{}/1/", made.get_str("id").unwrap());
            let shown = whole(http(preview, &line, "Sec-Fetch-Dest: iframe\r\n", ""));
            assert!(shown.starts_with("HTTP/1.1 200") && shown.ends_with("<b>x</b>\n") && shown.contains("sandbox"), "{}", shown);
            assert!(whole(http(preview, &line, "Sec-Fetch-Dest: document\r\n", "")).starts_with("HTTP/1.1 403"));
            assert!(act(r#"{"do":"quit"}"#).starts_with("HTTP/1.1 200"));
            assert_eq!(lines.last().as_deref(), Some(r#"{"t":"bye"}"#));
        }));
        stop.store(true, Ordering::SeqCst);
        if let Err(e) = res {
            std::panic::resume_unwind(e);
        }
    });
    // the thread that accepts closes its socket a moment after the end
    let ended = (0..200).any(|_| TcpStream::connect(("127.0.0.1", app)).is_err() || { thread::sleep(Duration::from_millis(10)); false });
    assert!(ended, "the servers have ended");
}

#[test]
fn a_late_open_of_the_laptop_does_not_show_in_a_vm_mode() {
    use crate::opener::Panel;
    let mut desk = Desk::new(App::for_tests(laptop("late-open")).for_page(), Artifacts::default());
    let engine = Mutex::new(Fake::new("qwen"));
    thread::scope(|sc| {
        let mut w = Work::new(sc, &engine, CatchUp::new(None));
        assert!(desk.handle(Ask::Send("/mode auto".into()), &mut w).0.is_ok());
        desk.look_at_artifacts();
        // the thread of /open runs beside the loop, and a server needs some seconds
        desk.artifacts.show_server("http://127.0.0.1:8000/", "x");
        desk.artifacts.pages(vec![("http://a.onion/".into(), "text".into(), vec![], String::new())]);
        assert!(desk.look_at_artifacts());
        let list = desk.artifacts.list();
        let kinds: Vec<_> = list.as_arr().unwrap().iter().filter_map(|a| a.get_str("kind")).collect();
        assert_eq!(kinds, ["webpage"]);
    });
}

#[test]
fn the_start_file_is_private_and_goes_away() {
    use std::os::unix::fs::PermissionsExt;
    let d = Doorway::new("http://127.0.0.1:1/#c=ab").unwrap();
    let path = d.0.clone();
    assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    assert!(std::fs::read_to_string(&path).unwrap().contains("0;url=http://127.0.0.1:1/#c=ab\""));
    drop(d);
    assert!(!path.exists());
}

#[test]
fn browser_lookup_prefers_direct_binary_and_falls_back() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("kestrel-browser-in-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // Empty PATH falls back to xdg-open.
    assert_eq!(browser_in(dir.as_os_str()), PathBuf::from("xdg-open"));
    // Direct browser binary wins over xdg-open.
    let zen = dir.join("zen-browser");
    std::fs::write(&zen, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&zen, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(browser_in(dir.as_os_str()), zen);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_tor_window_belongs_to_the_vm_modes() {
    let dir = super::tor::tests::folder("loop", "good");
    let done = |what: &str| super::tor::tests::until(what, || std::fs::read_to_string(dir.join("log")).ok().filter(|l| l.lines().filter(|l| *l == what).count() > 0));
    let open = r#"{"do":"tor_open","url":"http://a.onion/secret","pictures":true}"#;
    let state = |p: &Page| p.state.get("tor").and_then(|t| t.get_str("state")).unwrap_or("none").to_string();
    let vm = Config { repo_root: dir.clone(), chat: false, ..laptop("tor") };
    let (desk, _, rest) = session(vm, Fake::new("qwen"), &AtomicBool::new(false), |c| {
        assert_eq!((c.act(r#"{"do":"tor_open","url":"javascript:alert(1)"}"#).0, c.act(r#"{"do":"tor_open"}"#).0, c.act(r#"{"do":"tor_set"}"#).0), (400, 400, 409));
        assert_eq!((c.act(r#"{"do":"tor_input","events":[]}"#).0, c.call(req("GET", "/api/tor", &[], b"")).0, c.call(req("POST", "/api/tor", &[], b"{}")).0), (409, 409, 405));
        for end in [r#"{"do":"tor_close"}"#, r#"{"do":"new"}"#, r#"{"do":"send","text":"/mode chat"}"#] {
            assert_eq!(ok(c.act(open)), OK);
            c.until("the window", |p| state(p) == "ready");
            assert!(c.page.blocks.iter().all(|b| !b.to_json().contains("secret")), "not in the chat");
            assert_eq!(ok(c.act(end)), OK, "{}", end);
            c.until("no window", |p| state(p) == "none");
            done("end");
            std::fs::remove_file(dir.join("log")).unwrap();
        }
        let no = c.act(open);
        assert!(no.0 == 403 && error(&no).contains("VM modes"), "{:?}", no);
        c.send("/mode auto");
        c.act(open);
        c.until("the window", |p| state(p) == "ready");
    });
    assert!(desk.app.history.is_empty() && !desk.app.input_hist.iter().any(|l| l.contains("secret")));
    assert!(rest.iter().any(|m| m.contains(r#""tor":null"#)), "closed as soon as kestrel ends: {:?}", rest);
    desk.tor.end();
    done("end");
    assert!(!desk.tor.news());
    std::fs::remove_dir_all(&dir).unwrap();
}

/// With "no" as the answer: a yes would search for real.
#[test]
fn a_footprint_asks_the_page_and_leaves_no_trace() {
    let cfg = laptop("footprint");
    let data = cfg.memory.as_ref().unwrap().folder().to_path_buf();
    crate::footprint::store::save(&data, false, "20260102-030405", "# Public footprint\n\n<http://a.example.org/x>", r#"{"searched":"janex"}"#).unwrap();
    let (desk, _, _) = session(cfg, Fake::new("qwen"), &AtomicBool::new(false), |c| {
        let bad = c.send("/footprint Jane Example");
        assert!(bad.0 == 403 && error(&bad).contains("in quotes"), "{:?}", bad);
        assert!(error(&c.send("/footprint janex --dark")).contains("/mode dark"));
        assert_eq!(ok(c.send("/footprint janex about: Pune")), OK);
        c.until("the question", |p| p.state.get("confirm").is_some_and(|q| q.get_str("text").is_some_and(|t| t.contains("adult who agreed"))));
        let id = c.page.state["confirm"].get("id").and_then(Val::as_u64).unwrap();
        assert_eq!(ok(c.act(&format!(r#"{{"do":"confirm","id":{},"yes":false}}"#, id))), OK);
        c.until_idle();
        assert_eq!(c.page.texts("user"), [""; 0]);
        assert_eq!(ok(c.send("/footprint show 1")), OK);
        c.until("the result", |p| p.blocks.last().is_some_and(|b| b.get("aside") == Some(&Val::Bool(true))));
        assert_eq!(ok(c.send("/footprint delete 1")), OK);
        c.until("the question", |p| p.state.get("confirm").is_some_and(|q| q.get_str("text").is_some_and(|t| t.contains("for good"))));
    });
    assert!(desk.app.history.is_empty() && desk.app.input_hist.is_empty());
    assert_eq!(crate::footprint::store::list(&data, false).len(), 1, "without a yes it stays");
    std::fs::remove_dir_all(data).unwrap();
}

/// The real page and server with a painted screen, to look at in a browser: prints the address, ends when `stop` is in the
/// folder. With FILM=1 the whole screen changes all the time. cargo test --offline look_at_the_page -- --ignored --nocapture
#[test]
#[ignore]
fn look_at_the_page() {
    let dir = super::tor::tests::folder("look", "good");
    let screen = std::os::unix::net::UnixListener::bind(dir.join("s.sock")).unwrap();
    match std::env::var_os("FILM") {
        Some(_) => drop(super::tor::tests::film(screen, 1280, 800)),
        None => super::tor::tests::picture(screen, 1000, 700),
    }
    let gui = Gui::start(Config { repo_root: dir.clone(), chat: false, ..laptop("look") }).unwrap();
    lock(&gui.desk).artifacts.pages(vec![("http://a.onion/page".into(), "A page\n\nSome text.".into(), vec![], "A page".into())]);
    println!("http://127.0.0.1:{}/#k={}\n{}", gui.server.app, gui.server.key, dir.display());
    let (stop, end) = (Arc::new(AtomicBool::new(false)), dir.join("stop"));
    let s = stop.clone();
    thread::spawn(move || {
        while !end.exists() {
            thread::sleep(Duration::from_millis(200));
        }
        s.store(true, Ordering::SeqCst);
    });
    gui.serve_until_quit(&Mutex::new(Fake::new("qwen")), &stop, false);
    println!("{}", std::fs::read_to_string(dir.join("log")).unwrap_or_default());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn terminals_are_shown_and_ended_but_never_typed_into() {
    let open = |t: &crate::agent::Terminals| {
        let mut a = crate::agent::Agent::new(std::env::temp_dir());
        (a.terminals, a.mem) = (Some(t.clone()), None);
        let args = r#"{"command":"printf '<b>\\033[1mhi\\n'; exec cat"}"#;
        a.run(&crate::engine::ToolCall { id: "c".into(), name: "pty_open".into(), arguments: args.into() }, &AtomicBool::new(false));
    };
    let (port, _) = mock_server_log(vec![reply(&["slow"; 40], 100)]);
    let (desk, ..) = session(Config { port, ..laptop("terminals") }, Fake::new("qwen"), &AtomicBool::new(false), |c| {
        let all = |p: &Page| p.state.get("terminals").and_then(Val::as_arr).map_or(0, |a| a.len());
        c.catch_up();
        let t = lock(c.desk).app.cfg.terminals.clone().unwrap();
        open(&t);
        c.until("the terminal", |p| all(p) == 1);
        let one = c.page.state["terminals"].as_arr().unwrap()[0].clone();
        assert!(one.get("id").and_then(Val::as_u64) == Some(1) && one.get("alive") == Some(&Val::Bool(true)) && one.get_str("command").unwrap().contains("cat") && one.get("rev").is_some());
        let r = c.get("terminal", &[("id", "1")]);
        assert!(r.0 == 200 && r.1.get_str("text").unwrap().starts_with("<b>hi") && r.1.get("code") == Some(&Val::Null), "{:?}", r);
        assert_eq!([c.get("terminal", &[("id", "9")]).0, c.get("terminal", &[("id", "x")]).0, c.get("terminal", &[]).0], [404, 400, 400]);
        assert_eq!([c.act(r#"{"do":"terminal_kill","id":9}"#).0, c.act(r#"{"do":"terminal_kill"}"#).0], [404, 400]);
        // also while Qwen works
        c.send("q");
        c.until("busy", |p| p.state.get("busy") == Some(&Val::Bool(true)));
        assert_eq!(c.act(r#"{"do":"terminal_kill","id":1}"#).0, 200);
        c.until("its end", |p| p.state["terminals"].as_arr().unwrap()[0].get("alive") == Some(&Val::Bool(false)));
        assert_eq!(c.get("terminal", &[("id", "1")]).1.get("alive"), Some(&Val::Bool(false)));
        assert!(lock(c.desk).app.busy);
        c.act(r#"{"do":"stop"}"#);
        c.until_idle();
        open(&t);
    });
    let t = desk.app.cfg.terminals.unwrap();
    assert!(t.list().is_empty(), "they end with kestrel");
    let vm = Config { chat: false, ..laptop("terminals-vm") };
    for cfg in [vm, Config { tools: ToolScope::Readonly, ..laptop("terminals-ro") }] {
        session(cfg, Fake::new("qwen"), &AtomicBool::new(false), |c| {
            let t = lock(c.desk).app.cfg.terminals.clone().unwrap();
            open(&t);
            assert_eq!([c.get("terminal", &[("id", "1")]).0, c.act(r#"{"do":"terminal_kill","id":1}"#).0], [403, 403]);
            c.catch_up();
            assert_eq!(c.page.state.get("terminals").and_then(Val::as_arr).map(|a| a.len()), Some(0));
        });
    }
}
