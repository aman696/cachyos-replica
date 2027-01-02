//! `kestrel gui`: the chat of the TUI in a browser page. Design: docs/superpowers/specs/2026-12-24-kestrel-gui-design.md
//!
//! - here: the loop, which owns `App` like the one of the screen (`ui/mod.rs`) and shares its rounds (`ui/work.rs`)
//! - `http.rs`: the two servers; `api.rs`, `data.rs`: requests; `wire.rs`: `App` as JSON; `uploads.rs`
//! - `transcribe.rs`: what the user says as text
//! - `tor.rs`: the Tor Browser of a throwaway VM
//! - `artifacts.rs`: what Qwen made; `export.rs`: the chat as a file; `html.rs`: Markdown to HTML; `page/`: the page

mod api;
mod artifacts;
mod code;
pub mod control;
mod data;
pub(crate) mod export;
mod html;
mod http;
mod tor;
mod transcribe;
mod uploads;
mod wire;

use crate::json::escape_str;
use crate::model::Switcher;
use crate::turn::{Config, ToolScope};
use crate::ui::app::{is_command, rules, Action, App};
use crate::ui::{act, CatchUp, Work, FRAME};
use api::{refuse, status, Api, Ask, Call, Refused, Reply, Told};
use artifacts::Artifacts;
use std::io::{self, IsTerminal, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};
use tor::Tor;
use wire::{View, Wire};

/// Between two messages to the page: at most 12 a second, and fewer when they are big.
const PAUSE: Duration = Duration::from_millis(85);
const PAUSE_MAX: Duration = Duration::from_millis(400);

/// All that the page shows. The loop changes it; a new page reads it for its first message. Never locked during a push,
/// and always changed before it: a page that comes in between then gets a change twice, but never misses one.
struct Desk {
    app: App,
    wire: Wire,
    artifacts: Artifacts,
    tor: Tor,
    /// Address of the preview server.
    preview: String,
    stopping: bool,
    /// To be shown in the panel with the next message.
    opens: Vec<String>,
    last_open: Option<String>,
    /// `App::chat_no` of the chat that the artifacts belong to.
    chat_no: u64,
    /// The question that the page has.
    asked: Option<u64>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Desk {
    fn new(app: App, artifacts: Artifacts) -> Self {
        let (chat_no, tor) = (app.chat_no(), Tor::new(&app.cfg.repo_root));
        Desk { app, wire: Wire::new(), artifacts, tor, preview: String::new(), stopping: false, opens: Vec::new(), last_open: None, chat_no, asked: None }
    }

    fn first(&mut self) -> String {
        // an open question appears on this page only now, too
        self.app.question_shown();
        self.wire.full(&View { app: &self.app, artifacts: &self.artifacts, tor: &self.tor, stopping: self.stopping, preview: &self.preview })
    }

    fn messages(&mut self) -> Vec<String> {
        let mut out = self.wire.update(&View { app: &self.app, artifacts: &self.artifacts, tor: &self.tor, stopping: self.stopping, preview: &self.preview });
        out.extend(self.opens.drain(..).map(|id| format!(r#"{{"t":"open","artifact":{}}}"#, escape_str(&id))));
        let question = self.app.question().map(|(id, q)| (id, q.to_string()));
        if let Some((qid, qtext)) = question {
            if Some(qid) != self.asked {
                let cue = if qtext.starts_with("Action paused:") {
                    "Action paused — need your help in the browser."
                } else {
                    "Need your OK."
                };
                crate::voice::tts::speak_async(cue);
                self.app.question_shown();
            }
            self.asked = Some(qid);
        } else {
            self.asked = None;
        }
        out
    }

    /// What was made in a chat goes with it. True: something has changed.
    fn look_at_artifacts(&mut self) -> bool {
        if self.app.chat_no() != self.chat_no {
            self.chat_no = self.app.chat_no();
            self.artifacts.clear();
            self.opens.clear();
            self.last_open = None;
            self.tor.close();
        }
        if !self.app.cfg.chat {
            self.artifacts.keep_only_pages();
        }
        let news = self.artifacts.news();
        // pages of the VM are only listed
        let open = news.open.filter(|_| self.app.cfg.chat);
        let changed = news.changed || open.is_some();
        if let Some(id) = open {
            self.last_open = Some(id.clone());
            self.opens.push(id);
        }
        changed
    }

    /// `/open` for something that needs no program started again: the one that was open last, else the newest.
    fn last_artifact(&self) -> Option<String> {
        let list = self.artifacts.list();
        let list = list.as_arr()?;
        let last = list.iter().find(|a| self.last_open.is_some() && a.get_str("id") == self.last_open.as_deref()).or(list.last())?;
        (last.get_str("kind") != Some("server")).then(|| last.get_str("id").map(str::to_string)).flatten()
    }

    /// Err: nothing new can start now.
    fn idle(&self) -> Result<(), Refused> {
        match (&self.app.switching, self.app.busy) {
            (Some(m), _) => refuse(409, format!("The model {} is still starting. Send it when it is ready, or stop first.", m)),
            (_, true) => refuse(409, "Qwen is still working. Wait for the answer, or stop it first."),
            _ => Ok(()),
        }
    }

    /// The same for what needs no model: while the first one loads, it works already.
    fn no_turn(&self) -> Result<(), Refused> {
        if self.app.starting { Ok(()) } else { self.idle() }
    }

    /// One request of the page. The bool: leave now.
    fn handle<S: Switcher>(&mut self, ask: Ask, w: &mut Work<S>) -> (Reply, bool) {
        match self.do_it(ask, w) {
            Ok((told, leave)) => (Ok(told), leave),
            Err(e) => (Err(e), false),
        }
    }

    fn do_it<S: Switcher>(&mut self, ask: Ask, w: &mut Work<S>) -> Result<(Told, bool), Refused> {
        let app = &mut self.app;
        if w.quit_after_stop && !matches!(ask, Ask::Config | Ask::Status | Ask::Export | Ask::Stop | Ask::Confirm { .. } | Ask::Quit) {
            return refuse(409, "kestrel is ending.");
        }
        let told = match ask {
            Ask::Config => Told::Config(Box::new(app.cfg.clone())),
            Ask::Status => Told::Text(app.status()),
            // also while Qwen works: what is finished does not change
            Ask::Export => {
                rules::export(&app.cfg).map_err(status(403))?;
                Told::Export(export::export(app).ok_or(Refused(404, "There is no finished question in this chat to export yet.".into()))?)
            }
            Ask::Send(text) => {
                if App::wants_to_stop(&text) {
                    return Ok((Told::Done, act(app, Action::Cancel, w)));
                }
                if let Some(res) = app.busy.then(|| app.goal_now(&text)).flatten() {
                    let code = if rules::goal(&app.cfg).is_err() { 403 } else { 409 };
                    let (line, action) = res.map_err(status(code))?;
                    return Ok((Told::Text(line), act(app, action, w)));
                }
                let free = app.starting && App::works_without_model(&text);
                if app.busy && !free && (app.switching.is_none() || (app.starting && !App::wants_to_quit(&text))) {
                    // what would refuse it later refuses it now
                    let res = app.queue_from_page(&text);
                    let code = if !is_command(&text) && app.names_a_file(&text).is_some() { 403 } else { 409 };
                    return res.map(|()| (Told::Done, false)).map_err(status(code));
                }
                // leaving works while a model starts, as on the screen
                if !free && (app.switching.is_none() || !App::wants_to_quit(&text)) {
                    self.idle()?;
                }
                return self.send(&text, w);
            }
            Ask::EditTurn { turn, text } => {
                app.goal_in_the_way().map_err(status(409))?;
                self.idle()?;
                self.app.has_turn(turn).map_err(status(404))?;
                return self.ask_again(turn, &text, w);
            }
            Ask::Regenerate => {
                app.goal_in_the_way().map_err(status(409))?;
                self.idle()?;
                let (turn, text) = self.app.last_question().ok_or(Refused(404, "There is no question in this chat that can be asked again.".into()))?;
                return self.ask_again(turn, &text, w);
            }
            Ask::New => {
                self.no_turn()?;
                return self.send("/clear", w);
            }
            Ask::See { path, name, question } => {
                self.idle()?;
                let action = self.app.see_image(path, &name, &question).map_err(status(403))?;
                return Ok((Told::Done, act(&mut self.app, action, w)));
            }
            // Esc. During a question it says no and ends the turn, too.
            Ask::Stop => {
                if app.busy {
                    act(app, Action::Cancel, w);
                } else {
                    w.catchup.stop_by_user(app);
                }
                Told::Done
            }
            Ask::Unqueue(id) => app.unqueue(id).map(|_| Told::Done).map_err(status(409))?,
            Ask::ClearQueue => {
                app.clear_queue();
                Told::Done
            }
            Ask::Confirm { id, yes } => app.answer_question(id, yes).map(|()| Told::Done).map_err(status(409))?,
            Ask::Resume(name) => {
                self.no_turn()?;
                rules::chats(&self.app.cfg).map_err(status(403))?;
                self.app.open_chat(&name).map(|()| Told::Done).map_err(status(404))?
            }
            Ask::DeleteChat { name, mark, files } => {
                let m = crate::ui::app::rules::chats(&app.cfg).map_err(status(403))?.clone();
                let open = m.is_open(&name);
                // a turn that runs is on no list yet, and it can use the files of another chat
                if open || files {
                    self.no_turn()?;
                }
                if open && !self.app.queued().is_empty() {
                    return refuse(409, "Messages are waiting in this chat. Remove them first.");
                }
                m.delete_chat(&name, &mark).map_err(status(409))?;
                if open {
                    return self.send("/clear", w);
                }
                Told::Done
            }
            Ask::SaveDossier(name) => {
                self.no_turn()?;
                rules::dossiers(&self.app.cfg).map_err(status(403))?;
                Told::Text(self.app.save_last_answer(&name).map_err(status(400))?)
            }
            Ask::RunTask(name) => {
                rules::schedule_root(&app.cfg).map_err(status(403))?;
                let name = app.scheduled(&name).map_err(status(404))?;
                w.catchup.ask_for(&app.cfg, name).map_err(status(409))?.map_or(Told::Done, Told::Text)
            }
            Ask::Skill { name, on } => {
                rules::skills(&app.cfg, "skills").map_err(status(403))?;
                self.no_turn()?;
                Told::Text(self.app.switch_skill(&name, on).map_err(status(404))?)
            }
            Ask::Snippet { lang, text } => {
                if !app.cfg.chat {
                    return refuse(403, "Code is shown in the panel in laptop mode only: nothing from the VM may run in your browser.");
                }
                if !app.holds_code(&text) {
                    return refuse(403, "This code is not from an answer of the present chat.");
                }
                Told::Id(self.artifacts.snippet(&lang, &text).map_err(status(400))?)
            }
            Ask::Tor(ask) => self.tor.handle(ask, &app.cfg).map(|()| Told::Done)?,
            Ask::Quit => return Ok((Told::Done, act(app, Action::Quit, w))),
        };
        Ok((told, false))
    }

    /// The chat goes back to before this question, and `text` is asked instead. Nothing is cut unless it can start.
    fn ask_again<S: Switcher>(&mut self, turn: u64, text: &str, w: &mut Work<S>) -> Result<(Told, bool), Refused> {
        let text = self.app.check_question(text).map_err(status(400))?;
        self.app.rewind(turn).map_err(status(500))?;
        Ok((Told::Done, act(&mut self.app, Action::Submit(text), w)))
    }

    fn send<S: Switcher>(&mut self, text: &str, w: &mut Work<S>) -> Result<(Told, bool), Refused> {
        let action = self.app.send_line(text).map_err(status(403))?;
        if action == Action::OpenLast {
            if let Some(id) = self.last_artifact() {
                self.opens.push(id);
                return Ok((Told::Done, false));
            }
        }
        Ok((Told::Done, act(&mut self.app, action, w)))
    }
}

/// When the next message may go out.
struct Pace(Instant);

impl Pace {
    fn sent(&mut self, bytes: usize) {
        self.0 = Instant::now() + (PAUSE + Duration::from_micros(bytes as u64 / 2)).min(PAUSE_MAX);
    }
}

/// Until the user quits. `push` sends one message to every page.
fn serve<S: Switcher>(desk: &Mutex<Desk>, calls: &Receiver<Call>, w: &mut Work<S>, stop: &AtomicBool, push: &dyn Fn(&str)) {
    let (mut pace, mut dirty) = (Pace(Instant::now()), true);
    loop {
        let first = calls.recv_timeout(FRAME);
        if matches!(first, Err(RecvTimeoutError::Disconnected)) {
            stop.store(true, Ordering::SeqCst); // cannot happen while the server runs
            thread::sleep(FRAME);
        }
        let mut replies = Vec::new();
        let mut out = Vec::new();
        let mut leave;
        {
            let d = &mut *lock(desk);
            let r = w.leaving(&mut d.app, stop);
            (dirty, leave) = (dirty || r.changed, r.leave);
            for call in first.ok().into_iter().chain(calls.try_iter()) {
                if leave || Instant::now() >= call.until {
                    continue; // without a reply: the page is told that nothing was done
                }
                let (reply, now) = d.handle(call.ask, w);
                leave |= now;
                replies.push((call.reply, reply));
            }
            if !leave {
                let r = w.round(&mut d.app);
                (dirty, leave) = (dirty || r.changed, r.leave);
                if !r.pages.is_empty() && !d.app.cfg.chat {
                    d.artifacts.pages(r.pages);
                }
                if let Some(a) = r.answer.filter(|_| d.app.cfg.chat && d.app.cfg.tools == ToolScope::Full) {
                    d.artifacts.look_into(&a, &d.app.cfg.work_dir());
                }
            }
            d.stopping = leave || w.quit_after_stop;
            dirty |= d.look_at_artifacts();
            if d.stopping || d.app.cfg.chat {
                d.tor.close(); // the Tor window belongs to the VM modes
            }
            dirty |= d.tor.news();
            // what the user did shows at once
            if !replies.is_empty() || leave || (dirty && Instant::now() >= pace.0) {
                out = d.messages();
                dirty = false;
            }
        }
        if !out.is_empty() {
            pace.sent(out.iter().map(String::len).sum());
        }
        out.iter().for_each(|m| push(m));
        for (to, reply) in replies {
            let _ = to.send(reply);
        }
        if leave {
            return push(r#"{"t":"bye"}"#);
        }
    }
}

/// The loop with the threads beside it. They have ended when it returns.
fn serve_with<S: Switcher>(desk: &Mutex<Desk>, calls: &Receiver<Call>, engine: &Mutex<S>, catchup: CatchUp, stop: &AtomicBool, push: &dyn Fn(&str)) {
    thread::scope(|sc| {
        let mut w = Work::new(sc, engine, catchup);
        w.load_first(&mut lock(desk).app);
        serve(desk, calls, &mut w, stop, push);
        w.end();
        lock(desk).app.end_terminals();
    })
}

/// A small page that only the user can read and that goes on to `url`. Every program can see the arguments of `xdg-open`,
/// so they name this file and not the address with its code.
struct Doorway(PathBuf);

impl Doorway {
    fn new(url: &str) -> io::Result<Doorway> {
        let folder = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(std::env::temp_dir);
        let path = folder.join(format!("kestrel-{}.html", &http::random()?[..16]));
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path)?;
        let door = Doorway(path);
        write!(f, "<!doctype html><meta charset=utf-8><meta name=referrer content=no-referrer><title>kestrel</title><meta http-equiv=refresh content=\"0;url={}\">", url)?;
        Ok(door)
    }
}

impl Drop for Doorway {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

extern "C" {
    fn poll(fds: *mut PollFd, count: u64, wait_ms: i32) -> i32;
    fn tcgetpgrp(fd: i32) -> i32;
    fn getpgrp() -> i32;
}

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

/// Each Enter in the terminal prints a new address, for one more tab. Never reads in the background, where that would stop kestrel.
fn addresses_on_enter(server: &http::Server, ended: &AtomicBool) {
    while !ended.load(Ordering::SeqCst) {
        let mut p = PollFd { fd: 0, events: 1, revents: 0 }; // POLLIN
        // SAFETY: one valid pollfd; the other calls take no pointers.
        let (ready, front) = unsafe { (poll(&mut p, 1, 300), tcgetpgrp(0) == getpgrp()) };
        if ready <= 0 || !front {
            if ready != 0 {
                thread::sleep(Duration::from_millis(300));
            }
            continue;
        }
        match io::stdin().read_line(&mut String::new()) {
            Ok(n) if n > 0 => show_address(server),
            _ => return,
        }
    }
}

fn show_address(server: &http::Server) {
    // not println!, which panics when the terminal is closed
    let _ = match server.login_url() {
        Ok(u) => writeln!(io::stdout(), "kestrel gui: {}", u),
        Err(e) => writeln!(io::stderr(), "kestrel: no address: {}", e),
    };
}

/// Known browser binaries tried directly before falling back to `xdg-open`.
const BROWSERS: [&str; 7] = ["zen-browser", "firefox", "librewolf", "waterfox", "chromium", "google-chrome", "brave"];

fn browser_in(path: &std::ffi::OsStr) -> PathBuf {
    BROWSERS.iter().find_map(|b| crate::mcp::on_path_in(path, b)).unwrap_or_else(|| PathBuf::from("xdg-open"))
}

/// In the user's browser directly (avoiding `xdg-open` indirection when a browser binary is on `PATH`). It stays open when
/// kestrel ends, and still receives only the private `Doorway` file so the one-time login code never appears in argv.
fn open_browser(file: &Path) -> io::Result<()> {
    let prog = std::env::var_os("PATH").map(|p| browser_in(&p)).unwrap_or_else(|| PathBuf::from("xdg-open"));
    let mut c = Command::new(prog);
    let mut child = c.arg(file).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0).spawn()?;
    // Some setups keep it running as long as the browser. A builder, because thread::spawn panics when there is no room.
    thread::Builder::new().stack_size(256 << 10).spawn(move || child.wait()).map(drop)
}

/// The page with its servers. `serve_until_quit` needs the engine; everything before works without.
struct Gui {
    server: http::Server,
    desk: Arc<Mutex<Desk>>,
    api: Arc<Api>,
    calls: Receiver<Call>,
    control_tx: mpsc::Sender<Call>,
    catchup: CatchUp,
}

impl Gui {
    fn start(cfg: Config) -> io::Result<Gui> {
        let catchup = CatchUp::of(&cfg);
        let artifacts = Artifacts::start();
        let (tx, calls) = mpsc::channel();
        let control_tx = tx.clone();
        let desk = Desk::new(App::new(cfg).for_page(), artifacts.clone());
        let mut api = Api::new(tx, artifacts.clone());
        api.tor = desk.tor.clone();
        let (api, desk) = (Arc::new(api), Arc::new(Mutex::new(desk)));
        let (a, d, previews) = (api.clone(), desk.clone(), artifacts.clone());
        let server = http::Server::start(Arc::new(move |r| a.answer(&r)), Arc::new(move |r| previews.serve(&r)), Arc::new(move || lock(&d).first()))?;
        artifacts.set_port(server.preview);
        lock(&desk).preview = format!("http://127.0.0.1:{}", server.preview);
        api.tor.check();
        Ok(Gui { server, desk, api, calls, control_tx, catchup })
    }

    /// The servers end with it, and wait a moment so that the last message gets out.
    fn serve_until_quit<S: Switcher>(self, engine: &Mutex<S>, stop: &AtomicBool, tty: bool) {
        let ended = Arc::new(AtomicBool::new(false));
        let _control = control::Control::start(self.control_tx, self.desk.clone(), ended.clone());
        thread::scope(|sc| {
            if tty {
                sc.spawn(|| addresses_on_enter(&self.server, &ended));
            }
            serve_with(&self.desk, &self.calls, engine, self.catchup, stop, &|m| self.server.push(m));
            ended.store(true, Ordering::SeqCst);
        });
        self.api.voice.end();
        self.api.uploads.close();
        self.api.tor.end();
    }
}

/// Run the page until the user quits. `stop` is set by the signals. No switch of the model runs any more afterwards.
pub fn run<S: Switcher>(cfg: Config, engine: &Mutex<S>, stop: &AtomicBool, open: bool) -> io::Result<()> {
    let gui = Gui::start(cfg)?;
    show_address(&gui.server);
    let tty = io::stdin().is_terminal();
    let more = if tty { " Enter: a new address." } else { "" };
    let _ = writeln!(io::stdout(), "It works once and for 2 minutes. Whoever opens it controls kestrel, so keep it to yourself.{} Ctrl-C ends kestrel.", more);
    let mut door = None;
    if open {
        match gui.server.login_url().and_then(|u| Doorway::new(&u)).and_then(|d| open_browser(&d.0).map(|()| d)) {
            Ok(d) => door = Some(d),
            Err(e) => {
                let _ = writeln!(io::stderr(), "kestrel: no browser opened ({}); open the address above yourself", e);
            }
        }
    }
    gui.serve_until_quit(engine, stop, tty);
    drop(door);
    Ok(())
}

#[cfg(test)]
mod tests;
