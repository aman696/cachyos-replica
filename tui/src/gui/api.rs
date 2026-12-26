//! `/api/do`, `/api/upload` and `/api/transcribe`, on the thread of the connection. What needs the chat goes to the loop, which owns `App`;
//! everything slow is done here, with a copy of the settings. `data.rs` answers `/api/get`.

use super::artifacts::Artifacts;
use super::data::FileList;
use super::export::Export;
use super::http::{Request, Response};
use super::tor::{Tor, TorAsk};
use super::transcribe::Transcriber;
use super::uploads::Uploads;
use crate::json::{self, escape_str, Val};
use crate::sanitize::clean;
use crate::trash::Trash;
use crate::turn::Config;
use crate::ui::app::{rules, schedule};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::time::{Duration, Instant};

/// How long a request waits for the loop.
const LIMIT: Duration = Duration::from_secs(8);

/// HTTP status and a text for the user.
#[derive(Debug, PartialEq)]
pub struct Refused(pub u16, pub String);

pub fn refuse<T>(status: u16, why: impl Into<String>) -> Result<T, Refused> {
    Err(Refused(status, why.into()))
}

pub fn status(status: u16) -> impl Fn(String) -> Refused {
    move |why| Refused(status, why)
}

/// What the loop is asked for.
#[derive(Debug)]
pub enum Ask {
    /// The settings as they are now, for work beside the loop.
    Config,
    Status,
    /// The chat as a Markdown file.
    Export,
    Send(String),
    /// `turn`: the number that the page got with the question.
    EditTurn { turn: u64, text: String },
    Regenerate,
    See { path: PathBuf, name: String, question: String },
    Stop,
    /// A message that waits, by its number.
    Unqueue(u64),
    ClearQueue,
    Confirm { id: u64, yes: bool },
    Resume(String),
    /// `mark`: of the chat as the user saw it. `files`: some of its files go, too, which `Api` does afterwards.
    DeleteChat { name: String, mark: String, files: bool },
    New,
    SaveDossier(String),
    RunTask(String),
    /// Turn a skill on or off.
    Skill { name: String, on: bool },
    Snippet { lang: String, text: String },
    Tor(TorAsk),
    Quit,
}

pub enum Told {
    Done,
    Text(String),
    Config(Box<Config>),
    Export(Export),
    /// Of a new artifact.
    Id(String),
}

pub type Reply = Result<Told, Refused>;

pub struct Call {
    pub ask: Ask,
    pub reply: Sender<Reply>,
    /// Nobody waits after this, so it must not be done any more.
    pub until: Instant,
}

pub struct Api {
    calls: Sender<Call>,
    pub(super) artifacts: Artifacts,
    pub uploads: Uploads,
    pub tor: Tor,
    pub voice: Transcriber,
    pub(super) trash: Trash,
    pub(super) files: FileList,
    pub(super) limit: Duration,
}

pub fn ok_json(body: String) -> Response {
    json_response(200, body)
}

fn json_response(status: u16, body: String) -> Response {
    Response { status, kind: "application/json".into(), body: body.into_bytes(), ..Response::default() }
}

/// `{"ok":true}`, with a remark if there is one.
fn done(text: Option<String>) -> String {
    text.map_or(r#"{"ok":true}"#.into(), |t| format!(r#"{{"ok":true,"text":{}}}"#, escape_str(&clean(&t))))
}

impl Api {
    pub fn new(calls: Sender<Call>, artifacts: Artifacts) -> Self {
        Api { calls, artifacts, uploads: Uploads::default(), tor: Tor::new("".as_ref()), voice: Transcriber::default(), trash: Trash::default(), files: FileList::default(), limit: LIMIT }
    }

    /// The whole answer to an `/api/*` request.
    pub fn answer(&self, r: &Request) -> Response {
        let res = match (r.method.as_str(), r.path.as_str()) {
            ("POST", "/api/do") => self.action(&r.body),
            ("POST", "/api/upload") => self.upload(r.arg("name"), &r.body),
            ("POST", "/api/transcribe") => self.voice.answer(r),
            ("GET", "/api/get") => self.get(r),
            ("GET", "/api/tor") => match self.tor.stream() {
                Ok(r) => return r,
                Err(e) => Err(e),
            },
            (_, "/api/do" | "/api/upload" | "/api/transcribe" | "/api/get" | "/api/tor") => refuse(405, "wrong method"),
            _ => refuse(404, "there is nothing at this address"),
        };
        match res {
            Ok(body) => ok_json(body),
            Err(Refused(status, why)) => json_response(status, format!(r#"{{"error":{}}}"#, escape_str(&clean(&why)))),
        }
    }

    pub(super) fn ask(&self, ask: Ask) -> Reply {
        let (reply, answer) = mpsc::channel();
        let ending = || Refused(503, "kestrel is ending.".into());
        self.calls.send(Call { ask, reply, until: Instant::now() + self.limit }).map_err(|_| ending())?;
        answer.recv_timeout(self.limit).unwrap_or_else(|e| match e {
            mpsc::RecvTimeoutError::Timeout => refuse(503, "kestrel is busy and did not answer in time. Try again."),
            mpsc::RecvTimeoutError::Disconnected => Err(ending()),
        })
    }

    pub(super) fn config(&self) -> Result<Config, Refused> {
        match self.ask(Ask::Config)? {
            Told::Config(c) => Ok(*c),
            _ => refuse(500, "no settings"),
        }
    }

    fn action(&self, body: &[u8]) -> Result<String, Refused> {
        let v = std::str::from_utf8(body).ok().and_then(|t| json::parse(t).ok()).ok_or(Refused(400, "the request is not valid JSON".into()))?;
        let text = |k: &str| v.get_str(k).map(str::to_string).ok_or_else(|| Refused(400, format!("{:?} is missing", k)));
        let named = |k: &str| text(k).and_then(|t| if t.trim().is_empty() { refuse(400, format!("{:?} is empty", k)) } else { Ok(t) });
        let ask = match v.get_str("do").unwrap_or("") {
            "send" => Ask::Send(named("text")?),
            "edit_turn" => match v.get("index").and_then(Val::as_u64) {
                Some(turn) => Ask::EditTurn { turn, text: named("text")? },
                None => return refuse(400, "\"index\" is needed"),
            },
            "regenerate" => Ask::Regenerate,
            "see" => {
                let (path, name) = self.uploads.find(&text("image")?).ok_or(Refused(404, "There is no such upload.".into()))?;
                Ask::See { path, name, question: v.get_str("question").unwrap_or("").into() }
            }
            "stop" => Ask::Stop,
            "unqueue" => Ask::Unqueue(v.get("id").and_then(Val::as_u64).ok_or(Refused(400, "\"id\" is needed".into()))?),
            "clear_queue" => Ask::ClearQueue,
            "confirm" => match (v.get("id").and_then(Val::as_u64), v.get("yes").and_then(Val::as_bool)) {
                (Some(id), Some(yes)) => Ask::Confirm { id, yes },
                _ => return refuse(400, "\"id\" and \"yes\" are needed"),
            },
            "resume" => Ask::Resume(named("name")?),
            "delete_chat" => return self.delete_chat(&v),
            "new" => Ask::New,
            "note_forget" => {
                let cfg = self.config()?;
                return rules::memory(&cfg).map_err(status(403))?.forget(&named("name")?).map(|t| done(Some(t))).map_err(status(404));
            }
            // here and not in the loop: it can take a moment
            "terminal_kill" => {
                let id = v.get("id").and_then(Val::as_u64).ok_or(Refused(400, "\"id\" is needed".into()))?;
                let cfg = self.config()?;
                return rules::terminals(&cfg).map_err(status(403))?.close(id).map(|()| done(None)).map_err(status(404));
            }
            "dossier_save" => Ask::SaveDossier(named("name")?),
            "schedule" => match (text("cmd")?.as_str(), named("name")?) {
                ("run", name) => Ask::RunTask(name),
                (cmd @ ("pause" | "resume" | "delete"), name) => {
                    let root = rules::schedule_root(&self.config()?).map_err(status(403))?;
                    return schedule::change(&root, cmd, &name).map(|t| done(Some(t))).map_err(status(404));
                }
                _ => return refuse(400, "\"cmd\" must be pause, resume, delete or run"),
            },
            "skill" => match v.get("on").and_then(Val::as_bool) {
                Some(on) => Ask::Skill { name: named("name")?, on },
                None => return refuse(400, "\"on\" is needed"),
            },
            "skill_add" => {
                let data = rules::skills(&self.config()?, "skills").map_err(status(403))?;
                let src = named("source")?;
                return crate::skills::add(&data, &src).map(|t| done(Some(t))).map_err(status(400));
            }
            "snippet" => Ask::Snippet { lang: text("lang")?, text: named("text")? },
            // can take a second
            "open_outside" => return self.artifacts.open_outside(&named("artifact")?).map(|()| done(None)).map_err(status(404)),
            "quit" => Ask::Quit,
            // straight into the VM: the loop would only slow it down
            "tor_input" => return self.tor.input(v.get("events").unwrap_or(&Val::Null)).map(|()| done(None)),
            other => match TorAsk::read(&v) {
                Some(ask) => Ask::Tor(ask?),
                None => return refuse(400, format!("unknown action {:?}", other)),
            },
        };
        Ok(match self.ask(ask)? {
            Told::Id(id) => format!(r#"{{"id":{}}}"#, escape_str(&id)),
            Told::Text(t) => done(Some(t)),
            _ => done(None),
        })
    }

    /// Deletes a saved chat, and of its files those that the user chose. The page names only places in the list of the
    /// server, never a path, and what may go is decided here again, right before each file.
    fn delete_chat(&self, v: &Val) -> Result<String, Refused> {
        let ids = v.get("files").and_then(Val::as_arr).and_then(|a| a.iter().map(|i| i.as_u64().map(|n| n as usize)).collect::<Option<BTreeSet<_>>>());
        let (Some(name), Some(mark), Some(ids)) = (v.get_str("name").filter(|n| !n.is_empty()), v.get_str("mark"), ids) else {
            return refuse(400, "\"name\", \"mark\" and \"files\" are needed");
        };
        let cfg = self.config()?;
        let m = rules::chats(&cfg).map_err(status(403))?;
        let chat = m.chat_files(name).map_err(status(404))?;
        if ids.iter().any(|i| *i >= chat.files.len()) {
            return refuse(400, "This file is not on the list of the chat.");
        }
        // the loop refuses it if the chat has changed since then; then no file is touched
        self.ask(Ask::DeleteChat { name: name.into(), mark: mark.into(), files: !ids.is_empty() })?;
        let others = m.others(name);
        let (mut gone, mut kept) = (0, Vec::new());
        for (i, f) in chat.files.iter().enumerate().filter(|(_, f)| !f.is_gone()) {
            let mut why = None;
            if ids.contains(&i) {
                why = m.must_stay(f, others.as_ref()).or_else(|| self.trash.put(&f.path).err());
                if why.is_none() {
                    self.artifacts.forget(&f.path);
                    gone += 1;
                    continue;
                }
            }
            // named, so that the user finds it again
            kept.push(format!(r#"{{"path":{},"why":{}}}"#, escape_str(&clean(&f.path.to_string_lossy())), why.map_or("null".into(), |w| escape_str(&clean(&w)))));
        }
        let count = |n: usize| if n == 1 { "1 file".to_string() } else { format!("{} files", n) };
        let mut text = "The chat is deleted.".to_string();
        if gone > 0 {
            text.push_str(&format!(" {} moved to the trash.", count(gone)));
        }
        if !kept.is_empty() {
            text.push_str(&format!(" {} kept.", count(kept.len())));
        }
        Ok(format!(r#"{{"ok":true,"text":{},"kept":[{}]}}"#, escape_str(&text), kept.join(",")))
    }

    fn upload(&self, name: &str, data: &[u8]) -> Result<String, Refused> {
        rules::files(&self.config()?).map_err(status(403))?;
        let (id, path) = self.uploads.keep(name, data).map_err(status(413))?;
        let token = format!("@\"{}\"", path.display());
        Ok(format!(r#"{{"upload":"{}","image":{},"token":{}}}"#, id, crate::vision::is_image(data), escape_str(&token)))
    }
}
