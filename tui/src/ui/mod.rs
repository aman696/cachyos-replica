//! kestrel full-screen TUI: crossterm events + ratatui drawing; one worker thread per turn.

pub mod app;
pub mod view;

use crate::turn::{self, Config, TurnEvent};
use app::{Action, App};
use crossterm::event::{self, Event, KeyEventKind};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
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
    ratatui::restore();
    res
}

fn event_loop(term: &mut ratatui::DefaultTerminal, cfg: Config, stop: &'static AtomicBool) -> io::Result<()> {
    let mut app = App::new(cfg);
    app.meta("kestrel — local Qwen with offline engine gate. /help for commands.");
    let (tx, rx): (Sender<TurnEvent>, Receiver<TurnEvent>) = mpsc::channel();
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
        if event::poll(FRAME)? {
            match event::read()? {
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
            let ends = matches!(ev, TurnEvent::Finished { .. } | TurnEvent::Error(_));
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
            term.draw(|f| view::draw(f, &mut app))?;
            last_draw = Instant::now();
            dirty = false;
        }
    }
}
