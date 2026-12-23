//! kestrel full-screen TUI: crossterm events + ratatui drawing; one worker thread per turn or switch of the model,
//! and one for scheduled tasks (`catchup.rs`), which makes room for the others.

pub mod app;
mod catchup;
pub mod view;

use crate::engine::{self, Model, SwitchFailed};
use crate::handoff::Draft;
use crate::model::{self, Switched, Switcher};
use crate::turn::{self, Config, TurnEvent};
use app::{Action, App};
use catchup::{CatchUp, World};
use crossterm::event::{self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEventKind, MouseEventKind};
use crossterm::execute;
use crossterm::style::Print;
use ratatui::backend::Backend;
use ratatui::Terminal;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, Scope, ScopedJoinHandle};
use std::time::{Duration, Instant};

/// Clicks and the wheel, without the moves of the mouse (crossterm's own command asks for those, too).
const MOUSE_ON: &str = "\x1b[?1000h\x1b[?1006h";
const MOUSE_OFF: &str = "\x1b[?1006l\x1b[?1000l";

const FRAME: Duration = Duration::from_millis(33);

/// What the user started and needs the engine for.
enum Job {
    Turn(String),
    /// The line the user typed, and what it means.
    See(String, Box<turn::See>),
    Compact,
    Handoff(Box<Draft>),
    Switch(Model),
}

/// What the threads beside the screen do.
struct Work<'scope, 'env, S> {
    sc: &'scope Scope<'scope, 'env>,
    /// Locked while the model is switched: never lock it on the thread of the screen.
    engine: &'env Mutex<S>,
    tx: Sender<TurnEvent>,
    rx: Receiver<TurnEvent>,
    /// Stops the present turn or switch.
    cancel: Option<Arc<AtomicBool>>,
    switch: Option<ScopedJoinHandle<'scope, Switched>>,
    quit_after_stop: bool,
    catchup: CatchUp,
    /// Starts when the scheduled task has let go of the engine. `App::busy` is set already, so there is never a second one.
    waiting: Option<Job>,
}

impl<'scope, 'env, S: Switcher> Work<'scope, 'env, S> {
    fn new(sc: &'scope Scope<'scope, 'env>, engine: &'env Mutex<S>, catchup: CatchUp) -> Self {
        let (tx, rx) = mpsc::channel();
        Work { sc, engine, tx, rx, cancel: None, switch: None, quit_after_stop: false, catchup, waiting: None }
    }

    fn new_cancel(&mut self) -> Arc<AtomicBool> {
        let c = Arc::new(AtomicBool::new(false));
        self.cancel = Some(c.clone());
        c
    }

    fn stop(&self) {
        if let Some(c) = &self.cancel {
            c.store(true, Ordering::SeqCst);
        }
    }

    /// Shows the job as running; it really starts as soon as the engine is free.
    fn begin(&mut self, app: &mut App, job: Job) {
        match &job {
            Job::Turn(p) | Job::See(p, _) => app.start_turn(p),
            Job::Compact | Job::Handoff(_) => app.start_job(),
            Job::Switch(m) => app.start_switch(m),
        }
        self.catchup.pause();
        self.waiting = Some(job);
        self.start_waiting(app);
    }

    fn start_waiting(&mut self, app: &mut App) {
        if self.catchup.running() {
            return;
        }
        match self.waiting.take() {
            Some(Job::Turn(p)) => self.start_turn(app, p),
            Some(Job::See(_, s)) => self.start_see(app, s),
            Some(Job::Compact) => self.start_compact(app),
            Some(Job::Handoff(d)) => self.start_handoff(app, d),
            Some(Job::Switch(m)) => self.start_switch(app, m),
            None => {}
        }
    }

    /// Esc before the job has started. True: there was one.
    fn drop_waiting(&mut self, app: &mut App) -> bool {
        match self.waiting.take() {
            None => return false,
            Some(Job::Switch(want)) => {
                let now = (!app.cfg.no_model).then(|| app.cfg.engine.clone());
                let res = Err(SwitchFailed { why: "Cancelled".into(), running: now.clone().map(Box::new) });
                app.end_switch(&Switched { want, res, now });
            }
            Some(_) => app.apply(TurnEvent::Error("stopped".into())),
        }
        true
    }

    /// Stop everything, then leave.
    fn quit(&mut self, app: &mut App) {
        self.quit_after_stop = true;
        self.catchup.leave();
        if !self.drop_waiting(app) {
            self.stop();
            app.begin_stop();
        }
    }

    fn start_turn(&mut self, app: &mut App, prompt: String) {
        let (cfg, hist, tx, c) = (app.cfg.clone(), app.history.clone(), self.tx.clone(), self.new_cancel());
        if let (Some(n), false) = (engine::battery_note(), cfg!(test)) {
            app.apply(TurnEvent::Activity(n.into()));
        }
        thread::spawn(move || {
            // Only for what the user has typed here: other callers of a turn pass on text from elsewhere.
            let full = if cfg.chat && cfg.tools == turn::ToolScope::Full { crate::attach::expand(&prompt, &cfg.work_dir(), &c) } else { None };
            let prompt = full.map_or(prompt, |(full, notes)| {
                notes.into_iter().for_each(|n| drop(tx.send(TurnEvent::Activity(n))));
                let _ = tx.send(TurnEvent::Attached(full.clone()));
                full
            });
            turn::execute_turn(&cfg, &prompt, &hist, &c, &tx)
        });
    }

    fn start_see(&mut self, app: &App, see: Box<turn::See>) {
        let (cfg, hist, clip, tx, c) = (app.cfg.clone(), app.history.clone(), app.clipboard.clone(), self.tx.clone(), self.new_cancel());
        thread::spawn(move || turn::see_now(&cfg, &see, &hist, &clip, &crate::vision::Tools::find(), &c, &tx));
    }

    fn start_compact(&mut self, app: &App) {
        let (cfg, hist, tx, c) = (app.cfg.clone(), app.history.clone(), self.tx.clone(), self.new_cancel());
        thread::spawn(move || turn::compact_now(&cfg, &hist, &c, &tx));
    }

    fn start_handoff(&mut self, app: &App, draft: Box<Draft>) {
        let (cfg, hist, clip, tx, c) = (app.cfg.clone(), app.history.clone(), app.clipboard.clone(), self.tx.clone(), self.new_cancel());
        thread::spawn(move || turn::handoff_now(&cfg, &hist, &draft, &clip, &c, &tx));
    }

    fn start_switch(&mut self, app: &App, want: Model) {
        let (engine, low_ram, tx, c) = (self.engine, app.cfg.low_ram, self.tx.clone(), self.new_cancel());
        self.switch = Some(self.sc.spawn(move || {
            model::switch(engine, want, low_ram, &c, &mut |s| {
                let _ = tx.send(TurnEvent::Log(s.to_string()));
            })
        }));
    }

    /// The result of a switch that has just ended.
    fn switched(&mut self) -> Option<Switched> {
        let h = self.switch.take_if(|h| h.is_finished())?;
        Some(h.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
    }

    /// However the screen ended: do not leave the engine in the middle of a switch. It sets the flag back to start the
    /// previous model, which is not wanted now.
    fn end_switch(&mut self) {
        while self.switch.as_ref().is_some_and(|h| !h.is_finished()) {
            self.stop();
            thread::sleep(FRAME);
        }
    }

    /// Give a scheduled task the time to stop, but not for ever.
    fn end_catchup(&mut self) {
        self.catchup.leave();
        while !self.catchup.gone() {
            thread::sleep(FRAME);
        }
    }
}

/// Do what a key asked for. True: leave now.
fn act<S: Switcher>(app: &mut App, action: Action, w: &mut Work<S>) -> bool {
    match action {
        // Leaving, and only a scheduled task has to end yet: nothing new starts, and a second "quit" does not wait.
        Action::Quit if w.quit_after_stop && !app.busy => return true,
        Action::Submit(_) | Action::See(_) | Action::Compact | Action::Handoff(_) | Action::Switch(_) | Action::RunTask(_) if w.quit_after_stop => return false,
        Action::Submit(p) => w.begin(app, Job::Turn(p)),
        Action::Cancel => {
            if !w.drop_waiting(app) {
                w.stop();
                app.begin_stop();
            }
        }
        Action::Quit => {
            if !app.busy && !w.catchup.running() {
                return true;
            }
            w.quit(app);
            app.meta(match (app.switching.is_some(), app.busy) {
                (true, _) => "Stopping the model before exit…",
                (_, true) => "Stopping the current turn before exit…",
                _ => "Stopping the scheduled task before exit…",
            });
        }
        Action::OpenLast => {
            // in the background: a server may need seconds to start
            let tx = w.tx.clone();
            thread::spawn(move || {
                let _ = tx.send(TurnEvent::Activity(crate::opener::open_last()));
            });
        }
        Action::See(s) => {
            let line = app.input_hist.last().cloned().unwrap_or_else(|| "/see".into());
            w.begin(app, Job::See(line, s));
        }
        Action::Compact => w.begin(app, Job::Compact),
        Action::Handoff(d) => w.begin(app, Job::Handoff(d)),
        Action::Switch(m) => w.begin(app, Job::Switch(*m)),
        Action::RunTask(name) => w.catchup.run_task(app, name),
        Action::Confirm(_) | Action::None => {}
    }
    app.quit && !app.busy && !w.catchup.running()
}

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
    let world = cfg.memory.as_ref().map(|m| Arc::new(catchup::Real::new(m)) as Arc<dyn World>);
    let res = run_on(&mut term, &mut App::new(cfg), engine, CatchUp::new(world), &keys, stop);
    let _ = execute!(io::stdout(), DisableBracketedPaste, Print(MOUSE_OFF));
    let _ = ratatui::try_restore(); // restore() would panic on a closed window
    res
}

fn run_on<B: Backend, S: Switcher>(term: &mut Terminal<B>, app: &mut App, engine: &Mutex<S>, catchup: CatchUp, keys: &Receiver<Event>, stop: &AtomicBool) -> io::Result<()> {
    thread::scope(|sc| {
        let mut w = Work::new(sc, engine, catchup);
        let res = event_loop(term, app, keys, &mut w, stop);
        w.end_switch();
        w.end_catchup();
        res
    })
}

fn event_loop<B: Backend, S: Switcher>(term: &mut Terminal<B>, app: &mut App, keys: &Receiver<Event>, w: &mut Work<S>, stop: &AtomicBool) -> io::Result<()> {
    app.meta("kestrel — local Qwen with offline engine gate. /help for commands.");
    let mut dirty = true;
    let mut last_draw = Instant::now() - FRAME;
    loop {
        if stop.load(Ordering::SeqCst) && !w.quit_after_stop {
            w.quit(app);
            dirty = true;
        }
        if w.quit_after_stop && !app.busy && w.catchup.gone() {
            return Ok(());
        }
        if w.quit_after_stop && app.switching.is_some() {
            w.stop(); // again and again, see end_switch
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
                    let free = k.code == KeyCode::Esc && !app.busy && app.input.is_empty() && app.confirm.is_none();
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
        // Asked before the events are read: then its last status lines come first.
        let switched = w.switched();
        while let Ok(ev) = w.rx.try_recv() {
            let ends = matches!(ev, TurnEvent::Finished { .. } | TurnEvent::Idle | TurnEvent::Error(_));
            app.apply(ev);
            dirty = true;
            if ends {
                w.cancel = None;
                if w.quit_after_stop {
                    return Ok(());
                }
            }
        }
        if let Some(done) = switched {
            w.cancel = None;
            app.end_switch(&done);
            dirty = true;
            if w.quit_after_stop {
                return Ok(());
            }
        }
        let idle = !app.busy && !w.quit_after_stop;
        dirty |= w.catchup.tick(app, idle);
        dirty |= app.tick_picker();
        w.start_waiting(app);
        // redraw on change, and ~10 fps while busy for spinners/timers
        if dirty || (app.busy && last_draw.elapsed() >= Duration::from_millis(100)) {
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
