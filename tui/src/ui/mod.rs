//! kestrel full-screen TUI: crossterm events + ratatui drawing; one worker thread per turn or switch of the model,
//! and one for scheduled tasks (`catchup.rs`), which makes room for the others.

pub mod app;
mod catchup;
mod goal_bar;
pub mod view;
mod work;

pub(crate) use catchup::CatchUp;
pub(crate) use work::{act, Work, FRAME};

#[cfg(test)]
use crate::engine;
use crate::model::Switcher;
use crate::turn::Config;
use app::{Action, App};
use crossterm::event::{self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEventKind, MouseEventKind};
use crossterm::execute;
use crossterm::style::Print;
use ratatui::backend::Backend;
use ratatui::Terminal;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(test)]
use std::sync::mpsc::Sender;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
#[cfg(test)]
use std::sync::Arc;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};
#[cfg(test)]
use work::Job;

/// Clicks and the wheel, without the moves of the mouse (crossterm's own command asks for those, too).
const MOUSE_ON: &str = "\x1b[?1000h\x1b[?1006h";
const MOUSE_OFF: &str = "\x1b[?1006l\x1b[?1000l";

/// Run the TUI until the user quits. `stop` is set by SIGTERM/SIGHUP. No switch of the model runs any more afterwards.
pub fn run<S: Switcher>(cfg: Config, engine: &Mutex<S>, stop: &AtomicBool) -> io::Result<()> {
    let mut term = ratatui::init(); // raw mode + alternate screen + panic hook that restores the terminal
    // Pasted text comes as one event: line by line, each line end would be an Enter. Errors do not matter here: a terminal
    // that cannot do this ignores it, and a closed window shows up when drawing.
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = execute!(io::stdout(), DisableBracketedPaste, Print(MOUSE_OFF));
        hook(info);
    }));
    let _ = execute!(io::stdout(), EnableBracketedPaste, Print(MOUSE_ON));
    // Keys are read on their own thread: when the terminal window is closed, the reader can hang forever, and kestrel
    // must still stop Qwen and everything else it started.
    let (key_tx, keys) = mpsc::channel();
    thread::spawn(move || while event::read().is_ok_and(|e| key_tx.send(e).is_ok()) {});
    let catchup = CatchUp::of(&cfg);
    let res = run_on(&mut term, &mut App::new(cfg), engine, catchup, &keys, stop);
    let _ = execute!(io::stdout(), DisableBracketedPaste, Print(MOUSE_OFF));
    let _ = ratatui::try_restore(); // restore() would panic on a closed window
    res
}

fn run_on<B: Backend, S: Switcher>(term: &mut Terminal<B>, app: &mut App, engine: &Mutex<S>, catchup: CatchUp, keys: &Receiver<Event>, stop: &AtomicBool) -> io::Result<()> {
    thread::scope(|sc| {
        let mut w = Work::new(sc, engine, catchup);
        let res = event_loop(term, app, keys, &mut w, stop);
        w.end();
        app.end_terminals();
        res
    })
}

fn event_loop<B: Backend, S: Switcher>(term: &mut Terminal<B>, app: &mut App, keys: &Receiver<Event>, w: &mut Work<S>, stop: &AtomicBool) -> io::Result<()> {
    app.meta("kestrel — local Qwen with offline engine gate. /help for commands.");
    w.load_first(app);
    let mut dirty = true;
    let mut last_draw = Instant::now() - FRAME;
    loop {
        let r = w.leaving(app, stop);
        dirty |= r.changed;
        if r.leave {
            return Ok(());
        }
        let key = keys.recv_timeout(FRAME);
        if key == Err(RecvTimeoutError::Disconnected) {
            stop.store(true, Ordering::SeqCst);
            thread::sleep(FRAME);
        }
        if let Ok(ev) = key {
            match ev {
                Event::Key(k) if k.kind != KeyEventKind::Release => {
                    // Esc on an empty line has nothing else to do; with a turn or a draft it means what it always does.
                    let free = k.code == KeyCode::Esc && !app.busy && app.input.is_empty() && app.confirm.is_none() && app.voice().is_none();
                    let action = if free && w.catchup.stop_by_user(app) { Action::None } else { app.on_key(k) };
                    if act(app, action, w) {
                        return Ok(());
                    }
                    dirty = true;
                }
                Event::Paste(text) => {
                    app.on_paste(&text);
                    dirty = true;
                }
                Event::Mouse(m) if matches!(m.kind, MouseEventKind::ScrollUp | MouseEventKind::ScrollDown) => {
                    app.on_wheel(m.kind == MouseEventKind::ScrollUp);
                    dirty = true;
                }
                Event::Resize(..) => dirty = true,
                _ => {}
            }
        }
        let r = w.round(app);
        dirty |= r.changed;
        if r.leave {
            return Ok(());
        }
        dirty |= app.tick_picker() | app.tick_voice();
        // redraw on change, and ~10 fps while busy for spinners/timers
        if dirty || ((app.busy || app.voice().is_some()) && last_draw.elapsed() >= Duration::from_millis(100)) {
            if let Err(e) = term.draw(|f| view::draw(f, app)) {
                if !w.quit_after_stop {
                    return Err(io::Error::other(e.to_string())); // while stopping, a closed window must not cut the clean-up short
                }
            }
            last_draw = Instant::now();
            dirty = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::app::WHEEL_LINES as WHEEL;
    use super::*;
    use crate::harness::Turn;
    use crate::model::testutil::Fake;
    use app::Block;
    use crossterm::event::{KeyEvent, KeyModifiers};
    use ratatui::backend::TestBackend;

    pub type Log = Arc<Mutex<Vec<String>>>;

    #[test]
    fn the_wheel_reaches_the_chat() {
        let stop = AtomicBool::new(false);
        let (app, _) = session(Fake::new("qwen"), &stop, |keys, _| {
            let wheel = |kind| Event::Mouse(crossterm::event::MouseEvent { kind, column: 1, row: 1, modifiers: KeyModifiers::NONE });
            for c in "/help".chars() {
                keys.send(Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))).unwrap();
            }
            keys.send(Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))).unwrap();
            thread::sleep(FRAME * 4); // drawn, so that there is something to scroll
            keys.send(wheel(MouseEventKind::Moved)).unwrap();
            keys.send(wheel(MouseEventKind::ScrollUp)).unwrap();
            thread::sleep(FRAME * 4);
            stop.store(true, Ordering::SeqCst);
        });
        assert!(app.top.is_some_and(|t| t + WHEEL <= app.max_top) && app.input.is_empty(), "{:?} of {}", app.top, app.max_top);
    }

    /// Runs the screen with a fake engine; `user` acts beside it and can watch which models start.
    fn session(fake: Fake, stop: &AtomicBool, user: impl FnOnce(&Sender<Event>, &Log) + Send) -> (App, Fake) {
        let cfg = Config { chat: true, model: "asked".into(), ..Default::default() };
        session_with(cfg, CatchUp::new(None), fake, stop, user)
    }
    pub fn session_with(cfg: Config, catchup: CatchUp, fake: Fake, stop: &AtomicBool, user: impl FnOnce(&Sender<Event>, &Log) + Send) -> (App, Fake) {
        let (key_tx, keys) = mpsc::channel();
        let mut app = App::for_tests(cfg);
        app.history = vec![Turn { user: "q".into(), assistant: "a".into() }; 3];
        let (window, log, engine) = (key_tx.clone(), fake.log.clone(), Mutex::new(fake));
        thread::scope(|sc| {
            sc.spawn(move || {
                // a failed check must end the screen, else the test would hang
                let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| user(&key_tx, &log)));
                res.unwrap_or_else(|e| {
                    stop.store(true, Ordering::SeqCst);
                    std::panic::resume_unwind(e)
                })
            });
            let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
            run_on(&mut term, &mut app, &engine, catchup, &keys, stop).unwrap();
        });
        drop(window); // open until here
        (app, engine.into_inner().unwrap())
    }
    pub fn press(k: &Sender<Event>, code: KeyCode) {
        k.send(Event::Key(KeyEvent::new(code, KeyModifiers::NONE))).unwrap();
    }
    pub fn say(k: &Sender<Event>, text: &str) {
        text.chars().for_each(|c| press(k, KeyCode::Char(c)));
        press(k, KeyCode::Enter);
    }
    /// Until this many models have been started.
    fn wait(log: &Log, n: usize) {
        let end = Instant::now() + Duration::from_secs(10);
        while log.lock().unwrap().len() < n {
            assert!(Instant::now() < end, "{:?}", log);
            thread::sleep(Duration::from_millis(5));
        }
        thread::sleep(Duration::from_millis(150)); // the screen follows
    }

    #[test]
    fn switching_and_leaving() {
        let (app, engine) = session(Fake::new("qwen"), &AtomicBool::new(false), |k, log| {
            say(k, "/model miro");
            wait(log, 1);
            say(k, "/quit");
        });
        assert_eq!(engine.now.unwrap().name, "miro");
        assert_eq!((app.cfg.model.as_str(), app.cfg.compact_at, app.history.len()), ("id-miro", 45_000, 3));
        assert!(app.blocks.iter().any(|b| matches!(b, Block::Log(l) if l.contains("Starting the model miro"))), "{:?}", app.blocks);
    }

    #[test]
    fn a_paste_of_several_lines_is_not_sent() {
        let (app, _) = session(Fake::new("qwen"), &AtomicBool::new(false), |k, _| {
            k.send(Event::Paste("a\nb\n".into())).unwrap();
            thread::sleep(Duration::from_millis(100));
            press(k, KeyCode::Char('c'));
            k.send(Event::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL))).unwrap();
        });
        assert!(app.input == "a\nb\nc" && app.input_hist.is_empty() && app.history.len() == 3, "{:?} {:?}", app.input, app.input_hist);
    }

    #[test]
    fn esc_goes_back_and_a_second_esc_ends_that_too() {
        let fake = Fake { slow: vec!["miro"], ..Fake::new("qwen") };
        let (app, engine) = session(fake, &AtomicBool::new(false), |k, log| {
            say(k, "/model miro");
            wait(log, 1);
            say(k, "a draft"); // stays in the input line
            press(k, KeyCode::Esc);
            wait(log, 2);
            press(k, KeyCode::Char('!'));
            thread::sleep(Duration::from_millis(100));
            press(k, KeyCode::Esc); // nothing runs: clears the line
            say(k, "/quit");
        });
        assert_eq!(engine.now.unwrap().name, "qwen");
        assert!(app.cfg.model == "asked" && !app.cfg.no_model && app.switching.is_none());
        assert_eq!(app.input_hist, ["/model miro", "/quit"], "the draft was not sent");

        let fake = Fake { slow: vec!["miro", "qwen"], ..Fake::new("qwen") };
        let (app, engine) = session(fake, &AtomicBool::new(false), |k, log| {
            say(k, "/model miro");
            wait(log, 1);
            press(k, KeyCode::Esc);
            wait(log, 2);
            press(k, KeyCode::Esc);
            thread::sleep(Duration::from_millis(200));
            say(k, "hello?"); // answered by an error at once
            thread::sleep(Duration::from_millis(200));
            say(k, "/quit");
        });
        assert!(engine.now.is_none() && app.cfg.no_model && !app.busy);
        assert!(matches!(app.blocks.last(), Some(Block::Error(e)) if e.contains("no model is running")), "{:?}", app.blocks);
    }

    #[test]
    fn leaving_during_a_switch_waits_for_its_end() {
        // Neither model would ever get ready: only a flag that is set again ends both starts.
        for how in ["signal", "/quit"] {
            let fake = Fake { slow: vec!["miro", "qwen"], ..Fake::new("qwen") };
            let stop = AtomicBool::new(false);
            let (_, engine) = session(fake, &stop, |k, log| {
                say(k, "/model miro");
                wait(log, 1);
                match how {
                    "/quit" => say(k, how),
                    _ => stop.store(true, Ordering::SeqCst),
                }
            });
            assert_eq!(*engine.log.lock().unwrap(), ["miro", "qwen"], "{}", how);
            assert!(engine.now.is_none());
        }
    }

    #[test]
    fn a_named_file_goes_to_qwen_and_stays_in_the_history() {
        let reply = |t: &str| vec![(engine::testutil::sse_delta(None, Some(t)), 0), ("data: [DONE]\n\n".into(), 0)];
        let (port, log) = engine::testutil::mock_server_log(vec![reply("one"), reply("two")]);
        let cfg = Config { chat: true, port, model: "m".into(), ..Default::default() };
        // tests run in tui/
        let (app, _) = session_with(cfg, CatchUp::new(None), Fake::new("qwen"), &AtomicBool::new(false), |k, _| {
            let sent = |n: usize| {
                let end = Instant::now() + Duration::from_secs(10);
                while log.lock().unwrap().len() < n {
                    assert!(Instant::now() < end);
                    thread::sleep(Duration::from_millis(5));
                }
                thread::sleep(Duration::from_millis(400));
            };
            say(k, "what is @Cargo.toml:1-2");
            sent(1);
            say(k, "and now?");
            sent(2);
            say(k, "/quit");
        });
        assert!(app.blocks.iter().any(|b| matches!(b, Block::User(t) if t == "what is @Cargo.toml:1-2")), "{:?}", app.blocks);
        assert!(app.blocks.iter().any(|b| matches!(b, Block::Activity(t) if t.starts_with("▤ attached Cargo.toml, lines 1 to 2 (2 lines)"))), "{:?}", app.blocks);
        assert!(app.history[3].user.contains("name = \"kestrel\"") && !app.history[3].user.contains("edition"), "{:?}", app.history[3]);
        assert!(log.lock().unwrap().iter().all(|r| r.contains("name = ")), "also with the second question");
    }

    #[cfg(unix)]
    #[test]
    fn a_long_handoff_runs_beside_the_screen() {
        let f = crate::clipboard::testutil::FakeClip::working("screen");
        let text = "Goal: build the rover. The motor pin is 17, and it does not turn.";
        let port = engine::testutil::mock_server(vec![vec![(engine::testutil::sse_delta(None, Some(text)), 0), ("data: [DONE]\n\n".into(), 0)]]);
        let mut app = App::for_tests(Config { chat: true, port, model: "m".into(), memory: Some(crate::memory::Memory::open(f.0.join("data"))), ..Default::default() });
        app.clipboard = f.clipboard();
        app.history = vec![Turn { user: "q".into(), assistant: "a".repeat(13_000) }];
        let engine = Mutex::new(Fake::new("qwen"));
        thread::scope(|sc| {
            let mut w = Work::new(sc, &engine, CatchUp::new(None));
            app.input = "/handoff why?".into();
            let action = app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
            act(&mut app, action, &mut w);
            assert!(app.busy);
            while app.busy {
                app.apply(w.rx.recv_timeout(Duration::from_secs(10)).unwrap());
            }
        });
        assert!(matches!(app.blocks.last(), Some(Block::Meta(m)) if m.contains("Copied to the clipboard")), "{:?}", app.blocks);
        assert!(f.got().contains(text) && f.got().ends_with("why?") && app.history.len() == 1);
    }

    #[test]
    fn a_screen_error_does_not_leave_a_switch_behind() {
        let engine = Mutex::new(Fake { slow: vec!["miro", "qwen"], ..Fake::new("qwen") });
        let mut app = App::for_tests(Config { chat: true, ..Default::default() });
        thread::scope(|sc| {
            let mut w = Work::new(sc, &engine, CatchUp::new(None));
            w.begin(&mut app, Job::Switch(crate::model::testutil::find("miro").unwrap()));
            w.end_switch();
            assert!(w.switched().unwrap().now.is_none());
        });
    }
}
