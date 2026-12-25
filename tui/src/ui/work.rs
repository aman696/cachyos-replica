//! What runs beside the front end, the screen or the browser page: one worker thread per turn or switch of the model, and
//! the scheduled tasks. Both front ends go through the same rounds, which also start the messages that wait in the queue
//! (`app/queue.rs`).

use super::app::{Action, App};
use super::catchup::CatchUp;
use crate::engine::{self, progress, Model, SwitchFailed};
use crate::handoff::Draft;
use crate::model::{self, Switched, Switcher};
use crate::turn::{self, Page, TurnEvent};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, Scope, ScopedJoinHandle};
use std::time::{Duration, Instant};

pub const FRAME: Duration = Duration::from_millis(33);

/// What the user started and needs the engine for.
pub enum Job {
    Turn(String),
    /// The line the user typed, and what it means.
    See(String, Box<turn::See>),
    Compact,
    Handoff(Box<Draft>),
    Switch(Model),
    /// The first model of this kestrel. The bool: --restart.
    First(Model, bool),
    /// A round of the goal that no message of the user starts.
    Round,
    Footprint(Box<crate::footprint::Ask>),
    Learn(String),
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
            Job::Turn(p) => app.start_turn(p),
            Job::See(p, _) => app.start_see(p),
            Job::Compact | Job::Handoff(_) | Job::Footprint(_) | Job::Learn(_) => app.start_job(),
            Job::Switch(m) => app.start_switch(m),
            Job::First(m, _) => app.start_first(m),
            Job::Round => app.start_round(),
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
            Some(Job::Round) => self.start_turn(app, crate::goal::GO_ON.into()),
            Some(Job::See(_, s)) => self.start_see(app, s),
            Some(Job::Compact) => self.start_compact(app),
            Some(Job::Handoff(d)) => self.start_handoff(app, d),
            Some(Job::Switch(m)) => self.start_switch(app, m),
            Some(Job::First(m, restart)) => self.start_first(app, m, restart),
            Some(Job::Footprint(a)) => self.start_footprint(app, a),
            Some(Job::Learn(what)) => self.start_learn(app, what),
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
            Some(Job::First(want, _)) => {
                app.end_switch(&Switched { want, res: Err(SwitchFailed { why: "Cancelled".into(), running: None }), now: None });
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
        // a round of a goal has no words of the user
        let along = match if prompt == crate::goal::GO_ON { Ok(String::new()) } else { app.along(&prompt) } {
            Ok(a) => a,
            Err(e) => return app.apply(TurnEvent::Error(e)), // such as a skill that has just been removed
        };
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
            let prompt = if along.is_empty() { prompt } else { prompt + &along };
            if !along.is_empty() {
                let _ = tx.send(TurnEvent::Attached(prompt.clone()));
            }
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

    fn start_footprint(&mut self, app: &App, ask: Box<crate::footprint::Ask>) {
        let (cfg, tx, c) = (app.cfg.clone(), self.tx.clone(), self.new_cancel());
        thread::spawn(move || crate::footprint::run(&cfg, *ask, &c, &tx));
    }

    fn start_learn(&mut self, app: &App, what: String) {
        let (cfg, tx, c) = (app.cfg.clone(), self.tx.clone(), self.new_cancel());
        thread::spawn(move || crate::learn::cycle::run(&cfg, &what, &c, &tx));
    }

    fn start_switch(&mut self, app: &App, want: Model) {
        let (engine, low_ram, tx, c) = (self.engine, app.cfg.low_ram, self.tx.clone(), self.new_cancel());
        self.switch = Some(self.sc.spawn(move || {
            model::switch(engine, want, low_ram, &c, &mut |s| {
                let _ = tx.send(TurnEvent::Log(s.to_string()));
            })
        }));
    }

    /// The screen or the page has just opened. Loads the model if there is none yet.
    pub fn load_first(&mut self, app: &mut App) {
        if self.engine.lock().unwrap_or_else(PoisonError::into_inner).current().is_none() {
            let (m, restart) = (app.cfg.engine.clone(), app.cfg.restart);
            self.begin(app, Job::First(m, restart));
        }
    }

    fn start_first(&mut self, app: &App, want: Model, restart: bool) {
        let (engine, how, port, tx, c) = (self.engine, (app.cfg.low_ram, restart), app.cfg.port, self.tx.clone(), self.new_cancel());
        self.switch = Some(self.sc.spawn(move || {
            let (over, name, t0) = (AtomicBool::new(false), want.name.clone(), Instant::now());
            let data = crate::settings::data_dir().filter(|_| !cfg!(test));
            thread::scope(|sc| {
                sc.spawn(|| {
                    let last = data.as_deref().and_then(|d| progress::last_start(d, &name));
                    let next = || {
                        let end = Instant::now() + progress::EVERY;
                        while Instant::now() < end && !over.load(Ordering::SeqCst) {
                            thread::sleep(FRAME);
                        }
                        !over.load(Ordering::SeqCst) && !c.load(Ordering::SeqCst)
                    };
                    while next() {
                        let _ = tx.send(TurnEvent::Loading(progress::describe(progress::read_so_far(port), last)));
                    }
                });
                let done = model::first(engine, want, how, &c, &mut |s| {
                    let _ = tx.send(TurnEvent::Log(s.to_string()));
                });
                over.store(true, Ordering::SeqCst);
                if let (Ok(true), Some(d), Some(bytes)) = (&done.res, &data, progress::read_so_far(port)) {
                    progress::keep_start(d, &name, progress::Start { bytes, secs: t0.elapsed().as_secs() });
                }
                done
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
        let mut ended_well = false;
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
                // A stop can come too late, and the turn still ends well: then nothing starts, either. Without a flag it is
                // the end of nothing that runs.
                ended_well = self.cancel.take().is_some_and(|c| !c.load(Ordering::SeqCst));
                if self.quit_after_stop {
                    r.leave = true;
                    return r;
                }
            }
        }
        if let Some(done) = switched {
            self.cancel = None;
            let first = app.starting;
            app.end_switch(&done);
            r.changed = true;
            if self.quit_after_stop {
                r.leave = true;
                return r;
            }
            // what the user wrote meanwhile; after a failure it goes back into the input line below
            if first && done.res.is_ok() {
                self.start_queued(app);
            }
        }
        if ended_well {
            self.start_queued(app); // a message of the user steers the goal: its turn is the next round
            if app.goal_goes_on() {
                self.begin(app, Job::Round);
            }
        }
        // before the scheduled tasks get the engine
        if !app.busy {
            app.goal_stands_still();
            app.give_back();
        }
        let idle = !app.busy && !self.quit_after_stop;
        r.changed |= self.catchup.tick(app, idle);
        self.start_waiting(app);
        r.changed |= app.tick_terminals(Instant::now());
        r
    }

    /// The next message that waits. One that needs no turn, such as "save this as NAME", is done at once.
    fn start_queued(&mut self, app: &mut App) {
        while let Some(text) = app.next_queued() {
            let action = app.send_queued(text);
            act(app, action, self);
        }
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
        Action::Submit(_) | Action::See(_) | Action::Compact | Action::Handoff(_) | Action::Switch(_) | Action::RunTask(_) | Action::Footprint(_) | Action::Learn(_) | Action::Round if w.quit_after_stop => return false,
        Action::Submit(p) => w.begin(app, Job::Turn(p)),
        // "/stop" while nothing of the user runs
        Action::Cancel if !app.busy => {
            if !w.catchup.stop_by_user(app) {
                app.meta("Nothing is running.");
            }
        }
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
        Action::Round => w.begin(app, Job::Round),
        Action::Footprint(a) => w.begin(app, Job::Footprint(a)),
        Action::Learn(what) => w.begin(app, Job::Learn(what)),
        Action::RunTask(name) => w.catchup.run_task(app, name),
        Action::Confirm(_) | Action::None => {}
    }
    app.quit && !app.busy && !w.catchup.running()
}

#[cfg(test)]
mod tests {
    use super::super::app::Block;
    use super::*;
    use crate::harness::{RouteDecision, Turn};
    use crate::model::testutil::Fake;
    use crate::turn::Config;

    /// A turn as `begin` leaves it, but without a worker: the test says how it ends.
    fn with_turn(cfg: Config, queued: &[&str], test: impl FnOnce(&mut App, &mut Work<Fake>)) {
        let engine = Mutex::new(Fake::new("qwen"));
        // each turn that starts here ends at once with an error
        let mut app = App::for_tests(Config { no_model: true, ..cfg });
        app.start_turn("first");
        queued.iter().for_each(|t| app.queue(t).unwrap());
        thread::scope(|sc| {
            let mut w = Work::new(sc, &engine, CatchUp::new(None));
            w.new_cancel();
            test(&mut app, &mut w);
        });
    }
    fn laptop() -> Config {
        Config { chat: true, ..Default::default() }
    }
    fn finished() -> TurnEvent {
        let route = RouteDecision { route: "chat".into(), profile: "plain".into(), query: String::new(), needs_research: "none".into(), reason: String::new() };
        TurnEvent::Finished { route, answer: "done".into() }
    }
    fn asked(app: &App) -> Vec<&str> {
        app.blocks.iter().filter_map(|b| if let Block::User(t) = b { Some(t.as_str()) } else { None }).collect()
    }

    #[test]
    fn the_oldest_message_starts_after_a_good_end() {
        for end in [finished(), TurnEvent::Idle] {
            with_turn(laptop(), &["one", "two"], |app, w| {
                w.tx.send(end).unwrap();
                w.round(app);
                assert!(app.busy && asked(app) == ["first", "one"] && app.queued()[0].text == "two");
                assert_eq!(app.input_hist, ["one"]);
            });
        }
    }

    #[test]
    fn nothing_starts_after_a_stop_or_an_error() {
        with_turn(laptop(), &["one"], |app, w| {
            w.tx.send(TurnEvent::Error("engine gone".into())).unwrap();
            w.round(app);
            assert!(!app.busy && asked(app) == ["first"] && app.input == "one" && app.queued().is_empty());
        });
        // the answer was ready before the stop reached the worker
        with_turn(laptop(), &["one"], |app, w| {
            act(app, Action::Cancel, w);
            assert!(app.queued().is_empty() && app.input == "one");
            app.queue("sent after the stop").unwrap();
            w.tx.send(finished()).unwrap();
            w.round(app);
            assert!(!app.busy && asked(app) == ["first"] && app.queued().is_empty());
            assert_eq!(app.input_hist, ["sent after the stop"], "not lost");
        });
        // before the job has started
        with_turn(laptop(), &["one"], |app, w| {
            w.cancel = None;
            w.waiting = Some(Job::Turn("first".into()));
            act(app, Action::Cancel, w);
            w.round(app);
            assert!(!app.busy && app.queued().is_empty() && app.input == "one" && asked(app) == ["first"]);
        });
    }

    #[test]
    fn a_late_end_of_an_old_turn_starts_nothing() {
        with_turn(laptop(), &["one"], |app, w| {
            w.cancel = None; // its end has been seen
            w.tx.send(finished()).unwrap();
            w.round(app);
            assert!(!app.busy && asked(app) == ["first"] && app.input == "one");
        });
    }

    #[test]
    fn nothing_starts_while_a_question_is_open_or_kestrel_ends() {
        with_turn(laptop(), &["y"], |app, w| {
            let (tx, rx) = mpsc::channel();
            w.tx.send(TurnEvent::Confirm("run it?".into(), tx)).unwrap();
            w.round(app);
            assert!(app.queued().len() == 1 && rx.try_recv().is_err());
            w.tx.send(finished()).unwrap();
            w.round(app);
            assert!(!app.busy && app.confirm.is_some() && rx.try_recv().is_err() && app.queued().is_empty() && asked(app) == ["first"]);
        });
        with_turn(laptop(), &["one"], |app, w| {
            act(app, Action::Quit, w);
            assert!(app.queued().is_empty());
            w.tx.send(finished()).unwrap();
            assert!(w.round(app).leave && !app.busy && asked(app) == ["first"]);
        });
    }

    #[test]
    fn saving_by_words_waits_for_the_answer_and_lets_the_next_message_start() {
        let d = std::env::temp_dir().join(format!("kestrel-queue-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let cfg = Config { memory: Some(crate::memory::Memory::open(d.clone())), ..Default::default() };
        with_turn(cfg, &["save this as notes", "go on", "last"], |app, w| {
            app.history.push(Turn { user: "q".into(), assistant: "an older answer".into() });
            w.tx.send(finished()).unwrap();
            w.round(app);
            assert!(app.busy && asked(app) == ["first", "save this as notes", "go on"] && app.queued().len() == 1, "{:?}", app.blocks);
            let saved = crate::memory::Memory::of_vm(app.cfg.memory.as_ref().unwrap()).show_dossier("notes").unwrap();
            assert!(saved.contains("done") && !saved.contains("older"), "the answer that has just ended: {}", saved);
        });
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_message_waits_for_compacting_too() {
        let summary = "The user builds a rover, and the motor pin is 17. It does not turn.";
        for (reply, starts) in [(summary, true), ("no", false)] {
            let port = engine::testutil::mock_server(vec![vec![(engine::testutil::sse_delta(None, Some(reply)), 0), ("data: [DONE]\n\n".into(), 0)]]);
            with_turn(Config { port, model: "m".into(), ..laptop() }, &[], |app, w| {
                app.busy = false;
                app.cfg.no_model = false;
                app.history = vec![Turn { user: "q".into(), assistant: "a".into() }; 5];
                act(app, Action::Compact, w);
                app.queue("and now?").unwrap();
                app.cfg.no_model = true;
                while app.busy && !app.queued().is_empty() {
                    w.round(app);
                    thread::sleep(Duration::from_millis(2));
                }
                assert_eq!((app.busy, asked(app).len(), app.input.is_empty()), (starts, 1 + usize::from(starts), starts), "{:?}", app.blocks);
            });
        }
    }

    #[test]
    fn a_waiting_message_comes_before_the_scheduled_tasks() {
        let d = std::env::temp_dir().join(format!("kestrel-queue-tasks-{}", std::process::id()));
        let cfg = Config { memory: Some(crate::memory::Memory::open(d)), ..laptop() };
        for (queued, tasks) in [(vec![], true), (vec!["one"], false)] {
            with_turn(cfg.clone(), &queued, |app, w| {
                app.cfg.no_model = false; // else no task ever runs
                w.catchup = CatchUp::of(&app.cfg);
                w.tx.send(finished()).unwrap();
                w.round(app);
                assert_eq!((w.catchup.running(), app.busy), (tasks, !tasks));
                w.end();
            });
        }
    }
}
