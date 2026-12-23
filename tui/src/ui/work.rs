//! What runs beside the front end, the screen or the browser page: one worker thread per turn or switch of the model, and
//! the scheduled tasks. Both front ends go through the same rounds.

use super::app::{Action, App};
use super::catchup::CatchUp;
use crate::engine::{self, Model, SwitchFailed};
use crate::handoff::Draft;
use crate::model::{self, Switched, Switcher};
use crate::turn::{self, Page, TurnEvent};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, Scope, ScopedJoinHandle};
use std::time::Duration;

pub const FRAME: Duration = Duration::from_millis(33);

/// What the user started and needs the engine for.
pub enum Job {
    Turn(String),
    /// The line the user typed, and what it means.
    See(String, Box<turn::See>),
    Compact,
    Handoff(Box<Draft>),
    Switch(Model),
}

/// What the threads beside the screen do.
pub struct Work<'scope, 'env, S> {
    sc: &'scope Scope<'scope, 'env>,
    /// Locked while the model is switched: never lock it on the thread of the screen.
    engine: &'env Mutex<S>,
    pub(super) tx: Sender<TurnEvent>,
    pub(super) rx: Receiver<TurnEvent>,
    /// Stops the present turn or switch.
    cancel: Option<Arc<AtomicBool>>,
    switch: Option<ScopedJoinHandle<'scope, Switched>>,
    /// On the way out.
    pub quit_after_stop: bool,
    pub catchup: CatchUp,
    /// Starts when the scheduled task has let go of the engine. `App::busy` is set already, so there is never a second one.
    waiting: Option<Job>,
}

impl<'scope, 'env, S: Switcher> Work<'scope, 'env, S> {
    pub fn new(sc: &'scope Scope<'scope, 'env>, engine: &'env Mutex<S>, catchup: CatchUp) -> Self {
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
    pub fn begin(&mut self, app: &mut App, job: Job) {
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
    pub fn quit(&mut self, app: &mut App) {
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
    pub fn switched(&mut self) -> Option<Switched> {
        let h = self.switch.take_if(|h| h.is_finished())?;
        Some(h.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
    }

    /// However the screen ended: do not leave the engine in the middle of a switch. It sets the flag back to start the
    /// previous model, which is not wanted now.
    pub fn end_switch(&mut self) {
        while self.switch.as_ref().is_some_and(|h| !h.is_finished()) {
            self.stop();
            thread::sleep(FRAME);
        }
    }

    /// The start of a round: has a signal or the user asked to leave, and can it be done now?
    pub fn leaving(&mut self, app: &mut App, stop: &AtomicBool) -> Round {
        let mut r = Round::default();
        if stop.load(Ordering::SeqCst) && !self.quit_after_stop {
            self.quit(app);
            r.changed = true;
        }
        r.leave = self.quit_after_stop && !app.busy && self.catchup.gone();
        if !r.leave && self.quit_after_stop && app.switching.is_some() {
            self.stop(); // again and again, see end_switch
        }
        r
    }

    /// The rest of a round, after the user's input: what the threads report goes into `app`, and what waits may start.
    pub fn round(&mut self, app: &mut App) -> Round {
        let mut r = Round::default();
        // Asked before the events are read: then its last status lines come first.
        let switched = self.switched();
        while let Ok(mut ev) = self.rx.try_recv() {
            let ends = matches!(ev, TurnEvent::Finished { .. } | TurnEvent::Idle | TurnEvent::Error(_));
            match &mut ev {
                TurnEvent::Finished { answer, .. } => r.answer = Some(answer.clone()),
                TurnEvent::Pages(p) => r.pages.extend(p.iter().cloned()),
                _ => {}
            }
            app.apply(ev);
            r.changed = true;
            if ends {
                self.cancel = None;
                if self.quit_after_stop {
                    r.leave = true;
                    return r;
                }
            }
        }
        if let Some(done) = switched {
            self.cancel = None;
            app.end_switch(&done);
            r.changed = true;
            if self.quit_after_stop {
                r.leave = true;
                return r;
            }
        }
        let idle = !app.busy && !self.quit_after_stop;
        r.changed |= self.catchup.tick(app, idle);
        self.start_waiting(app);
        r
    }

    /// However the loop ended: nothing of the engine may still be going on.
    pub fn end(&mut self) {
        self.end_switch();
        self.end_catchup();
    }

    /// Give a scheduled task the time to stop, but not for ever.
    fn end_catchup(&mut self) {
        self.catchup.leave();
        while !self.catchup.gone() {
            thread::sleep(FRAME);
        }
    }
}

/// What one round of the loop found out.
#[derive(Default)]
pub struct Round {
    /// There is something new to show.
    pub changed: bool,
    pub leave: bool,
    /// The answer of a turn that has just ended.
    pub answer: Option<String>,
    /// What a research VM has read.
    pub pages: Vec<Page>,
}

/// Do what a key asked for. True: leave now.
pub fn act<S: Switcher>(app: &mut App, action: Action, w: &mut Work<S>) -> bool {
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
