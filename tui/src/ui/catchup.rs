//! Scheduled tasks inside the screen: those missed while the laptop was off, and `/schedule run NAME`. They run on a
//! thread of their own with their own channel and never go through App::apply, so the chat, its history and `busy` do
//! not notice them. The engine has one slot: as soon as the user wants it, the worker is stopped, and what is left
//! starts again when the screen is idle.

use super::app::App;
use crate::memory::Memory;
use crate::schedule::{self, Notify, Outcome, Recorded, Settings, Task};
use crate::turn::{self, Config, ToolScope, TurnEvent};
use crate::{sanitize, web};
use std::any::Any;
use std::collections::VecDeque;
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// How often an idle screen looks for tasks that have become due.
const EVERY: Duration = Duration::from_secs(300);
/// The longest run of one task, as in scripts/kestrel_schedule.
const LIMIT: Duration = Duration::from_secs(900);
/// Leaving kestrel waits this long for the worker. A run without a result is simply due again.
const GRACE: Duration = Duration::from_secs(3);
/// After the user's last work nothing starts by itself for this long: the next message mostly comes soon, and a task that
/// is stopped begins again from zero.
const SETTLE: Duration = Duration::from_secs(60);
/// Qwen is in memory already, so a run costs less than one from the timer.
const MIN_BATTERY: u8 = 15;

/// All that a run touches outside this file; tests have their own.
pub trait World: Send + Sync {
    fn now(&self) -> i64;
    fn settings(&self) -> Result<Settings, String>;
    /// None: somebody else runs tasks. Held until it is dropped.
    fn lock(&self) -> Result<Option<Box<dyn Any>>, String>;
    fn note_new(&self) -> Result<(), String>;
    fn all(&self) -> Result<Vec<Task>, String>;
    fn due(&self) -> Result<Vec<(Task, i64)>, String>;
    fn battery_ok(&self, min: u8) -> Result<(), String>;
    fn warp_up(&self) -> bool;
    fn prompt(&self, task: &Task) -> String;
    fn turn(&self, cfg: &Config, prompt: &str, cancel: &AtomicBool, tx: &Sender<TurnEvent>);
    /// `at`: when it started for an answer, else when it ended.
    fn record(&self, task: &Task, slot: i64, outcome: &Outcome, at: i64) -> Result<Recorded, String>;
    /// The planned time that a run by hand stands for.
    fn slot_by_hand(&self, task: &Task) -> i64;
    /// Is there another kestrel? Its user could be waiting for an answer, and the engine has one slot.
    fn others(&self) -> bool;
}

pub struct Real {
    root: PathBuf,
    warp: String,
}

impl Real {
    pub fn new(memory: &Memory) -> Self {
        Real { root: memory.folder().to_path_buf(), warp: web::WARP_SOCKS.into() }
    }
}

impl World for Real {
    fn now(&self) -> i64 {
        schedule::now()
    }
    fn settings(&self) -> Result<Settings, String> {
        schedule::load_settings(&self.root)
    }
    fn lock(&self) -> Result<Option<Box<dyn Any>>, String> {
        Ok(schedule::try_lock(&self.root)?.map(|l| Box::new(l) as Box<dyn Any>))
    }
    fn note_new(&self) -> Result<(), String> {
        schedule::note_new_tasks(&self.root, self.now())
    }
    fn all(&self) -> Result<Vec<Task>, String> {
        schedule::list(&self.root)
    }
    fn due(&self) -> Result<Vec<(Task, i64)>, String> {
        schedule::due_tasks(&self.root, self.now())
    }
    fn battery_ok(&self, min: u8) -> Result<(), String> {
        schedule::battery_ok(min)
    }
    fn warp_up(&self) -> bool {
        self.warp.parse::<SocketAddr>().is_ok_and(|a| TcpStream::connect_timeout(&a, Duration::from_millis(500)).is_ok())
    }
    fn prompt(&self, task: &Task) -> String {
        schedule::build_task_prompt(&self.root, task, self.now())
    }
    fn turn(&self, cfg: &Config, prompt: &str, cancel: &AtomicBool, tx: &Sender<TurnEvent>) {
        turn::execute_turn(cfg, prompt, &[], cancel, tx);
    }
    fn record(&self, task: &Task, slot: i64, outcome: &Outcome, at: i64) -> Result<Recorded, String> {
        schedule::record_run(&self.root, task, slot, outcome, at)
    }
    fn slot_by_hand(&self, task: &Task) -> i64 {
        schedule::slot_by_hand(&self.root, task, self.now())
    }
    fn others(&self) -> bool {
        let me = std::process::id().to_string();
        std::fs::read_dir("/proc").into_iter().flatten().flatten().any(|p| {
            let pid = p.file_name();
            pid.to_string_lossy().bytes().all(|b| b.is_ascii_digit())
                && *pid != *me
                && std::fs::read_to_string(p.path().join("comm")).is_ok_and(|c| c.trim_end() == "kestrel")
        })
    }
}

/// What the worker tells the screen.
enum Note {
    /// (task, line)
    Started(String, String),
    Line(String),
    /// (line, file): the result goes on the screen if the user is not busy with something else.
    Done(String, String),
    /// Shown once per session: the check comes back every few minutes. (what kind, line)
    Problem(String, String),
    /// Nothing starts by itself any more: a result could not be saved, so the same task would run again and again.
    Off(String),
}

/// Names from `/schedule run`. The worker takes one out when it is done, so a stopped one stays in.
type Asked = Arc<Mutex<VecDeque<String>>>;

fn lock(a: &Asked) -> MutexGuard<'_, VecDeque<String>> {
    a.lock().unwrap_or_else(PoisonError::into_inner)
}

/// May tasks run beside this chat? The VM modes keep the engine for the VM, and --tools marks a run for one purpose.
fn allowed(cfg: &Config) -> bool {
    cfg.chat && cfg.tools == ToolScope::Full && !cfg.no_model && cfg.mem().is_some()
}

/// The screen's side.
pub struct CatchUp {
    /// None: nothing ever runs.
    world: Option<Arc<dyn World>>,
    asked: Asked,
    worker: Option<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
    notes: Option<Receiver<Note>>,
    /// The task on the screen. None while the worker only looks for due tasks.
    shown: Option<String>,
    /// Esc: nothing starts by itself any more.
    off: bool,
    next_check: Instant,
    last_work: Option<Instant>,
    pub(super) settle: Duration,
    told: Vec<String>,
    leave_by: Option<Instant>,
    pub(super) limit: Duration,
    pub(super) grace: Duration,
}

impl CatchUp {
    /// With the tasks in the user's data folder.
    pub fn of(cfg: &Config) -> Self {
        Self::new(cfg.memory.as_ref().map(|m| Arc::new(Real::new(m)) as Arc<dyn World>))
    }

    pub fn new(world: Option<Arc<dyn World>>) -> Self {
        CatchUp {
            world,
            asked: Asked::default(),
            worker: None,
            stop: Arc::default(),
            notes: None,
            shown: None,
            off: false,
            next_check: Instant::now(),
            last_work: None,
            settle: if cfg!(test) { Duration::ZERO } else { SETTLE },
            told: Vec::new(),
            leave_by: None,
            limit: LIMIT,
            grace: GRACE,
        }
    }

    /// True until `tick` has seen the end: then the engine and the lock are free.
    pub fn running(&self) -> bool {
        self.worker.is_some()
    }

    /// The user needs the engine. Not counted as a try; it starts again when the screen is idle.
    pub fn pause(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    /// Esc. False: there is nothing on the screen to stop.
    pub fn stop_by_user(&mut self, app: &mut App) -> bool {
        if !self.running() || self.shown.is_none() || self.off && self.stop.load(Ordering::SeqCst) {
            return false;
        }
        self.pause();
        self.off = true;
        lock(&self.asked).clear();
        app.meta("Scheduled tasks stopped until the next start of kestrel. /schedule run NAME runs one now.");
        true
    }

    /// `/schedule run NAME`: also when it is not due, and without a look at the battery, because the user asked for it.
    pub fn run_task(&mut self, app: &mut App, name: String) {
        if let Ok(Some(line)) | Err(line) = self.ask_for(&app.cfg, name) {
            app.meta(line);
        }
    }

    /// The same without a line in the chat. Ok: it runs soon, with a remark if it has to wait.
    pub fn ask_for(&mut self, cfg: &Config, name: String) -> Result<Option<String>, String> {
        if self.world.is_none() || !allowed(cfg) {
            return Err("Scheduled tasks need laptop mode with all tools and a running model.".into());
        }
        let mut asked = lock(&self.asked);
        if asked.contains(&name) || self.shown.as_ref() == Some(&name) {
            return Err(format!("Task \"{}\" is running or waiting already.", clean(&name)));
        }
        let line = self.shown.is_some().then(|| format!("Task \"{}\" comes after the present one.", clean(&name)));
        asked.push_back(name);
        Ok(line)
    }

    pub fn leave(&mut self) {
        self.pause();
        self.leave_by.get_or_insert(Instant::now() + self.grace);
    }

    /// After `leave`: need nobody wait any more?
    pub fn gone(&self) -> bool {
        self.worker.as_ref().is_none_or(|w| w.is_finished()) || self.leave_by.is_some_and(|t| Instant::now() >= t)
    }

    /// Called for every frame: shows what the worker says, and starts it when there may be work. `idle`: nothing of the
    /// user runs or waits. True: the screen has changed.
    pub fn tick(&mut self, app: &mut App, idle: bool) -> bool {
        if self.running() && !allowed(&app.cfg) {
            self.pause(); // the mode was changed
        }
        // Asked before the notes are read, so that none is left behind.
        let ended = self.worker.take_if(|w| w.is_finished());
        let mut changed = false;
        while let Some(n) = self.notes.as_ref().and_then(|r| r.try_recv().ok()) {
            let line = match n {
                Note::Started(name, line) => {
                    self.shown = Some(name);
                    line
                }
                Note::Line(line) => line,
                Note::Done(line, file) if idle => {
                    app.meta(line);
                    app.show_run(&file);
                    changed = true;
                    continue;
                }
                Note::Done(line, file) => format!("{} — /schedule open {}", line, file),
                Note::Off(line) => {
                    self.off = true;
                    line
                }
                Note::Problem(kind, _) if self.told.contains(&kind) => continue,
                Note::Problem(kind, line) => {
                    self.told.push(kind);
                    line
                }
            };
            app.meta(line);
            changed = true;
        }
        if let Some(w) = ended {
            if w.join().is_err() {
                self.off = true; // a bug in it must not come back every few minutes
                lock(&self.asked).clear();
                app.meta("Scheduled tasks stopped by a bug in kestrel until its next start. /schedule run NAME tries one again.");
                changed = true;
            }
            self.shown = None;
            self.next_check = Instant::now() + if self.stop.load(Ordering::SeqCst) { Duration::ZERO } else { EVERY };
        }
        if !idle {
            self.last_work = Some(Instant::now());
        }
        let auto = !self.off && Instant::now() >= self.next_check && self.last_work.is_none_or(|t| t.elapsed() >= self.settle);
        if idle && !self.running() && self.leave_by.is_none() && allowed(&app.cfg) && (auto || !lock(&self.asked).is_empty()) {
            self.start(&app.cfg);
        }
        changed
    }

    fn start(&mut self, cfg: &Config) {
        let Some(world) = self.world.clone() else { return };
        let (say, notes) = mpsc::channel();
        self.stop = Arc::default();
        self.notes = Some(notes);
        let w = Worker { world, cfg: cfg.clone(), asked: self.asked.clone(), stop: self.stop.clone(), say, auto: !self.off, limit: self.limit };
        self.worker = Some(thread::spawn(move || w.work()));
    }
}

struct Worker {
    world: Arc<dyn World>,
    /// Of the chat; a task gets only `isolated` parts of it.
    cfg: Config,
    asked: Asked,
    stop: Arc<AtomicBool>,
    say: Sender<Note>,
    /// Also the missed tasks, not only `asked`.
    auto: bool,
    limit: Duration,
}

impl Worker {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    fn line(&self, text: String) {
        let _ = self.say.send(Note::Line(text));
    }

    fn work(&self) {
        let res = match self.world.lock() {
            Ok(Some(_held)) => self.asked_tasks().and_then(|()| if self.auto { self.missed_tasks() } else { Ok(()) }),
            Ok(None) => {
                if !std::mem::take(&mut *lock(&self.asked)).is_empty() {
                    self.line("Scheduled tasks are running in the background now. Try /schedule run again later.".into());
                }
                Ok(())
            }
            Err(e) => Err(e),
        };
        if let Err(e) = res {
            lock(&self.asked).clear(); // else it would be tried for every frame
            let text = format!("Scheduled tasks: {}", clean(&e));
            let _ = self.say.send(Note::Problem(text.clone(), text));
        }
    }

    fn asked_tasks(&self) -> Result<(), String> {
        if !lock(&self.asked).is_empty() {
            self.world.note_new()?; // also finds out whether the state can be written, before Qwen works for nothing
        }
        while !self.stopped() {
            let Some(name) = lock(&self.asked).front().cloned() else { break };
            match self.world.all()?.into_iter().find(|t| t.name == name) {
                None => self.line(format!("There is no scheduled task \"{}\". /schedule lists them.", clean(&name))),
                Some(t) => {
                    let _ = self.say.send(Note::Started(name.clone(), format!("Running task \"{}\"… (esc stops it)", name)));
                    if !self.run(&t, self.world.slot_by_hand(&t), "Task") {
                        break;
                    }
                }
            }
            lock(&self.asked).retain(|n| *n != name);
        }
        Ok(())
    }

    fn missed_tasks(&self) -> Result<(), String> {
        let settings = self.world.settings()?;
        if !settings.catch_up_on_start || self.stopped() || self.world.others() {
            return Ok(());
        }
        self.world.note_new()?;
        let names: Vec<String> = self.world.due()?.into_iter().map(|(t, _)| t.name).collect();
        for (i, name) in names.iter().enumerate() {
            self.asked_tasks()?; // what the user asks for goes first
            if self.stopped() {
                break;
            }
            // Read again: it can have been paused, deleted or run meanwhile.
            let Some((task, slot)) = self.world.due()?.into_iter().find(|(t, _)| t.name == *name) else { continue };
            if let Err(why) = self.world.battery_ok(settings.min_battery.min(MIN_BATTERY)) {
                let _ = self.say.send(Note::Problem("battery".into(), format!("Missed tasks wait: {}", clean(&why))));
                break;
            }
            let _ = self.say.send(Note::Started(name.clone(), format!("Catching up missed task \"{}\" ({}/{})… (esc stops it)", name, i + 1, names.len())));
            if !self.run(&task, slot, "Missed task") {
                break;
            }
        }
        Ok(())
    }

    /// One task, with its result written down. False: stopped.
    fn run(&self, task: &Task, slot: i64, what: &str) -> bool {
        let started = self.world.now();
        let outcome = match task.tools {
            ToolScope::Full => Outcome::Failed("a scheduled task never gets all tools".into()),
            ToolScope::Web | ToolScope::Readonly if !self.world.warp_up() => Outcome::Deferred("WARP is not running".into()),
            _ => self.turn(task),
        };
        let name = &task.name;
        // The start, so that a planned time during the run is not lost. The waiting time after a failure begins at its end.
        let at = if matches!(outcome, Outcome::Answer(_)) { started } else { self.world.now() };
        let line = match (self.world.record(task, slot, &outcome, at), &outcome) {
            (Err(e), _) => {
                lock(&self.asked).clear();
                let line = format!("{} \"{}\": the result could not be saved: {}. Scheduled tasks stop until the next start of kestrel.", what, name, clean(&e));
                let _ = self.say.send(Note::Off(line));
                return false;
            }
            (_, Outcome::Yielded) => return false,
            (Ok(Recorded::Saved(file)), _) if task.notify != Notify::Never => {
                let _ = self.say.send(Note::Done(format!("{} \"{}\" finished", what, name), file));
                return true;
            }
            // the file and no number: numbers belong to the list that the user saw last
            (Ok(Recorded::Saved(file)), _) => format!("{} \"{}\" finished — /schedule open {}", what, name, file),
            (Ok(Recorded::NoUpdate), _) => format!("{} \"{}\": nothing new.", what, name),
            (_, Outcome::Deferred(why)) => format!("{} \"{}\" waits: {}.", what, name, clean(why)),
            (_, Outcome::Failed(why)) => format!("{} \"{}\" failed: {}", what, name, clean(why)),
            (_, Outcome::Answer(_)) => format!("{} \"{}\" gave no usable answer.", what, name),
        };
        self.line(line);
        outcome != Outcome::Yielded
    }

    fn turn(&self, task: &Task) -> Outcome {
        let (cfg, prompt) = (isolated(&self.cfg, task), self.world.prompt(task));
        // Its own flag: the time limit ends this task only, `stop` ends all.
        let cancel = AtomicBool::new(false);
        let (tx, rx) = mpsc::channel();
        let (t0, mut late) = (Instant::now(), false);
        let res = thread::scope(|sc| {
            let (cfg, prompt, cancel) = (&cfg, &prompt, &cancel);
            sc.spawn(move || self.world.turn(cfg, prompt, cancel, &tx));
            loop {
                late |= t0.elapsed() >= self.limit;
                if late || self.stopped() {
                    cancel.store(true, Ordering::SeqCst);
                }
                match rx.recv_timeout(Duration::from_millis(20)) {
                    Ok(TurnEvent::Finished { answer, .. }) => break Ok(answer),
                    Ok(TurnEvent::Error(e)) => break Err(e),
                    Ok(TurnEvent::Confirm(_, reply)) => {
                        let _ = reply.send(false); // nobody is watching
                    }
                    Err(RecvTimeoutError::Disconnected) => break Err("it ended without an answer".into()),
                    Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                }
            }
        });
        match res {
            // also when it was stopped just now: the work is done
            Ok(a) if !a.trim().is_empty() => Outcome::Answer(a),
            _ if self.stopped() => Outcome::Yielded,
            _ if late => Outcome::Failed(format!("not ready after {} minutes", self.limit.as_secs() / 60)),
            Ok(_) => Outcome::Failed("the answer was empty".into()),
            Err(e) => Outcome::Failed(e),
        }
    }
}

/// The settings of a run: from the chat only what says how to reach the engine. Everything that is not named here is off.
fn isolated(chat: &Config, task: &Task) -> Config {
    Config {
        chat: true,
        tools: task.tools,
        profile: Some(task.profile.clone()),
        // The same start folder as from the timer, not the one the user happens to be in.
        cwd: Some(task.cwd.clone().filter(|_| task.tools == ToolScope::Readonly).unwrap_or_else(|| "/".into())),
        // For `recall` only: no notes in the prompt, and never the file of the user's chat.
        memory: chat.mem().map(|m| {
            let mut m = Memory::open(m.folder().to_path_buf());
            m.index.clear();
            m
        }),
        port: chat.port,
        engine: chat.engine.clone(),
        model: chat.model.clone(),
        abliterated: chat.abliterated,
        compact_at: chat.compact_at,
        asked_compact_at: chat.asked_compact_at,
        repo_root: chat.repo_root.clone(),
        low_ram: chat.low_ram,
        ..Default::default()
    }
}

/// One short line for the screen; errors can hold text from the web.
fn clean(s: &str) -> String {
    sanitize::clean(s).replace('\n', " ").trim().trim_end_matches('.').chars().take(200).collect()
}

#[cfg(test)]
mod tests;
