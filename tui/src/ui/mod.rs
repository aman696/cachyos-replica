//! kestrel full-screen TUI: crossterm events + ratatui drawing; one worker thread per turn or switch of the model.

pub mod app;
pub mod view;

use crate::engine::{self, Model};
use crate::model::{self, Switched, Switcher};
use crate::turn::{self, Config, TurnEvent};
use app::{Action, App};
use crossterm::event::{self, Event, KeyEventKind};
use ratatui::backend::Backend;
use ratatui::Terminal;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, Scope, ScopedJoinHandle};
use std::time::{Duration, Instant};

const FRAME: Duration = Duration::from_millis(33);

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
}

impl<'scope, 'env, S: Switcher> Work<'scope, 'env, S> {
    fn new(sc: &'scope Scope<'scope, 'env>, engine: &'env Mutex<S>) -> Self {
        let (tx, rx) = mpsc::channel();
        Work { sc, engine, tx, rx, cancel: None, switch: None, quit_after_stop: false }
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

    fn start_turn(&mut self, app: &mut App, prompt: String) {
        app.start_turn(&prompt);
        let (cfg, hist, tx, c) = (app.cfg.clone(), app.history.clone(), self.tx.clone(), self.new_cancel());
        if let (Some(n), false) = (engine::battery_note(), cfg!(test)) {
            app.apply(TurnEvent::Activity(n.into()));
        }
        thread::spawn(move || turn::execute_turn(&cfg, &prompt, &hist, &c, &tx));
    }

    fn start_compact(&mut self, app: &mut App) {
        app.start_job();
        let (cfg, hist, tx, c) = (app.cfg.clone(), app.history.clone(), self.tx.clone(), self.new_cancel());
        thread::spawn(move || turn::compact_now(&cfg, &hist, &c, &tx));
    }

    fn start_switch(&mut self, app: &mut App, want: Model) {
        app.start_switch(&want);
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
}

/// Do what a key asked for. True: leave now.
fn act<S: Switcher>(app: &mut App, action: Action, w: &mut Work<S>) -> bool {
    match action {
        Action::Submit(p) => w.start_turn(app, p),
        Action::Cancel => {
            w.stop();
            app.begin_stop();
        }
        Action::Quit => {
            if !app.busy {
                return true;
            }
            w.stop();
            w.quit_after_stop = true;
            app.begin_stop();
            app.meta(if app.switching.is_some() { "Stopping the model before exit…" } else { "Stopping the current turn before exit…" });
        }
        Action::OpenLast => {
            // in the background: a server may need seconds to start
            let tx = w.tx.clone();
            thread::spawn(move || {
                let _ = tx.send(TurnEvent::Activity(crate::opener::open_last()));
            });
        }
        Action::Compact => w.start_compact(app),
        Action::Switch(m) => w.start_switch(app, *m),
        Action::Confirm(_) | Action::None => {}
    }
    app.quit && !app.busy
}

/// Run the TUI until the user quits. `stop` is set by SIGTERM/SIGHUP. No switch of the model runs any more afterwards.
pub fn run<S: Switcher>(cfg: Config, engine: &Mutex<S>, stop: &AtomicBool) -> io::Result<()> {
    let mut term = ratatui::init(); // raw mode + alternate screen + panic hook that restores the terminal
    // Keys are read on their own thread: when the terminal window is closed, the reader can hang forever, and kestrel
    // must still stop Qwen and everything else it started.
    let (key_tx, keys) = mpsc::channel();
    thread::spawn(move || while event::read().is_ok_and(|e| key_tx.send(e).is_ok()) {});
    let res = run_on(&mut term, &mut App::new(cfg), engine, &keys, stop);
    let _ = ratatui::try_restore(); // restore() would panic on a closed window
    res
}

fn run_on<B: Backend, S: Switcher>(term: &mut Terminal<B>, app: &mut App, engine: &Mutex<S>, keys: &Receiver<Event>, stop: &AtomicBool) -> io::Result<()> {
    thread::scope(|sc| {
        let mut w = Work::new(sc, engine);
        let res = event_loop(term, app, keys, &mut w, stop);
        w.end_switch();
        res
    })
}

fn event_loop<B: Backend, S: Switcher>(term: &mut Terminal<B>, app: &mut App, keys: &Receiver<Event>, w: &mut Work<S>, stop: &AtomicBool) -> io::Result<()> {
    app.meta("kestrel — local Qwen with offline engine gate. /help for commands.");
    let mut dirty = true;
    let mut last_draw = Instant::now() - FRAME;
    loop {
        if stop.load(Ordering::SeqCst) && !w.quit_after_stop {
            w.stop();
            app.begin_stop();
            w.quit_after_stop = true;
            if !app.busy {
                return Ok(());
            }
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
                    let action = app.on_key(k);
                    if act(app, action, w) {
                        return Ok(());
                    }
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
    use super::*;
    use crate::harness::Turn;
    use crate::model::testutil::Fake;
    use app::Block;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::backend::TestBackend;

    type Log = Arc<Mutex<Vec<String>>>;

    /// Runs the screen with a fake engine; `user` acts beside it and can watch which models start.
    fn session(fake: Fake, stop: &AtomicBool, user: impl FnOnce(&Sender<Event>, &Log) + Send) -> (App, Fake) {
        let (key_tx, keys) = mpsc::channel();
        let mut app = App::for_tests(Config { chat: true, model: "asked".into(), ..Default::default() });
        app.history = vec![Turn { user: "q".into(), assistant: "a".into() }; 3];
        let (window, log, engine) = (key_tx.clone(), fake.log.clone(), Mutex::new(fake));
        thread::scope(|sc| {
            sc.spawn(move || user(&key_tx, &log));
            let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
            run_on(&mut term, &mut app, &engine, &keys, stop).unwrap();
        });
        drop(window); // open until here
        (app, engine.into_inner().unwrap())
    }
    fn press(k: &Sender<Event>, code: KeyCode) {
        k.send(Event::Key(KeyEvent::new(code, KeyModifiers::NONE))).unwrap();
    }
    fn say(k: &Sender<Event>, text: &str) {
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
    fn a_screen_error_does_not_leave_a_switch_behind() {
        let engine = Mutex::new(Fake { slow: vec!["miro", "qwen"], ..Fake::new("qwen") });
        let mut app = App::for_tests(Config { chat: true, ..Default::default() });
        thread::scope(|sc| {
            let mut w = Work::new(sc, &engine);
            w.start_switch(&mut app, crate::model::testutil::find("miro").unwrap());
            w.end_switch();
            assert!(w.switched().unwrap().now.is_none());
        });
    }
}
