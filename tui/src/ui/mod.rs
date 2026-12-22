//! kestrel full-screen TUI: crossterm events + ratatui drawing; one worker thread per turn.

pub mod app;
pub mod view;

use crate::turn::{self, Config, TurnEvent};
use app::{Action, App};
use crossterm::event::{self, Event, KeyEventKind};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

const FRAME: Duration = Duration::from_millis(33);

fn spawn_turn(app: &mut App, prompt: String, tx: &Sender<TurnEvent>) -> Arc<AtomicBool> {
    app.start_turn(&prompt);
    let cancel = Arc::new(AtomicBool::new(false));
    let (cfg, hist, tx, c2) = (app.cfg.clone(), app.history.clone(), tx.clone(), cancel.clone());
    thread::spawn(move || turn::execute_turn(&cfg, &prompt, &hist, &c2, &tx));
    cancel
}

/// Run the TUI until the user quits. `stop` is set by SIGTERM/SIGHUP.
pub fn run(cfg: Config, stop: &'static AtomicBool) -> io::Result<()> {
    let mut term = ratatui::init(); // raw mode + alternate screen + panic hook that restores the terminal
    let res = event_loop(&mut term, cfg, stop);
    let _ = ratatui::try_restore(); // restore() would panic on a closed window
    res
}

fn event_loop(term: &mut ratatui::DefaultTerminal, cfg: Config, stop: &'static AtomicBool) -> io::Result<()> {
    let mut app = App::new(cfg);
    app.meta("kestrel — local Qwen with offline engine gate. /help for commands.");
    let (tx, rx): (Sender<TurnEvent>, Receiver<TurnEvent>) = mpsc::channel();
    // Keys are read on their own thread: when the terminal window is closed, the reader can hang forever, and kestrel
    // must still stop Qwen and everything else it started.
    let (key_tx, keys) = mpsc::channel();
    thread::spawn(move || while event::read().is_ok_and(|e| key_tx.send(e).is_ok()) {});
    let mut cancel: Option<Arc<AtomicBool>> = None;
    let mut quit_after_stop = false;
    let mut dirty = true;
    let mut last_draw = Instant::now() - FRAME;
    loop {
        if stop.load(Ordering::SeqCst) && !quit_after_stop {
            if let Some(c) = &cancel {
                c.store(true, Ordering::SeqCst);
            }
            app.begin_stop();
            quit_after_stop = true;
            if !app.busy {
                return Ok(());
            }
        }
        let key = keys.recv_timeout(FRAME);
        if key == Err(RecvTimeoutError::Disconnected) {
            stop.store(true, Ordering::SeqCst);
            thread::sleep(FRAME);
        }
        if let Ok(ev) = key {
            match ev {
                Event::Key(k) if k.kind != KeyEventKind::Release => {
                    match app.on_key(k) {
                        Action::Submit(p) => cancel = Some(spawn_turn(&mut app, p, &tx)),
                        Action::Cancel => {
                            if let Some(c) = &cancel {
                                c.store(true, Ordering::SeqCst);
                            }
                            app.begin_stop();
                        }
                        Action::Quit => {
                            if !app.busy {
                                return Ok(());
                            }
                            if let Some(c) = &cancel {
                                c.store(true, Ordering::SeqCst);
                            }
                            quit_after_stop = true;
                            app.begin_stop();
                            app.meta("Stopping the current turn before exit…");
                        }
                        Action::OpenLast => {
                            // in the background: a server may need seconds to start
                            let tx = tx.clone();
                            thread::spawn(move || {
                                let _ = tx.send(TurnEvent::Activity(crate::opener::open_last()));
                            });
                        }
                        Action::Compact => {
                            app.start_compact();
                            let c = Arc::new(AtomicBool::new(false));
                            let (cfg, hist, tx, c2) = (app.cfg.clone(), app.history.clone(), tx.clone(), c.clone());
                            thread::spawn(move || turn::compact_now(&cfg, &hist, &c2, &tx));
                            cancel = Some(c);
                        }
                        Action::Confirm(_) | Action::None => {}
                    }
                    if app.quit && !app.busy {
                        return Ok(());
                    }
                    dirty = true;
                }
                Event::Resize(..) => dirty = true,
                _ => {}
            }
        }
        while let Ok(ev) = rx.try_recv() {
            let ends = matches!(ev, TurnEvent::Finished { .. } | TurnEvent::Idle | TurnEvent::Error(_));
            app.apply(ev);
            dirty = true;
            if ends {
                cancel = None;
                if quit_after_stop {
                    return Ok(());
                }
            }
        }
        // redraw on change, and ~10 fps while busy for spinners/timers
        if dirty || (app.busy && last_draw.elapsed() >= Duration::from_millis(100)) {
            if let Err(e) = term.draw(|f| view::draw(f, &mut app)) {
                if !quit_after_stop {
                    return Err(e); // while stopping, a closed window must not cut the clean-up short
                }
            }
            last_draw = Instant::now();
            dirty = false;
        }
    }
}
