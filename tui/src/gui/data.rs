//! `/api/get`: the data of the menus and panels. Nothing here changes the chat.

use super::api::{refuse, status, Api, Ask, Refused, Told};
use super::http::Request;
use super::html;
use crate::json::Val;
use crate::sanitize::clean;
use crate::ui::app::{rules, saved, schedule as tasks, skills as skills_cmd};
use crate::{attach, engine, learn, memory, schedule, skills};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

const CHATS: usize = 60;
const FILES: usize = 12;
/// An older list is still used, and made again beside it.
const FRESH: Duration = Duration::from_secs(15);

type Listed = Arc<Mutex<Option<(Instant, Arc<Vec<String>>)>>>;

/// The files of the working folder, for `@path`.
#[derive(Default)]
pub struct FileList {
    list: Listed,
    /// Held by whoever makes the list.
    making: Arc<Mutex<()>>,
}

impl FileList {
    fn get(&self) -> Arc<Vec<String>> {
        let known = |l: &Listed| l.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let make = |list: &Listed| {
            let files = Arc::new(attach::list(&std::env::current_dir().unwrap_or_default()));
            *list.lock().unwrap_or_else(PoisonError::into_inner) = Some((Instant::now(), files.clone()));
            files
        };
        if let Some((at, files)) = known(&self.list) {
            if at.elapsed() > FRESH {
                let (list, making) = (self.list.clone(), self.making.clone());
                // a panic for want of threads must not come from here: then the old list stays
                let _ = thread::Builder::new().spawn(move || {
                    if let Ok(_one) = making.try_lock() {
                        make(&list);
                    }
                });
            }
            return files;
        }
        let _one = self.making.lock().unwrap_or_else(PoisonError::into_inner);
        known(&self.list).map_or_else(|| make(&self.list), |(_, files)| files)
    }
}

fn s(t: &str) -> Val {
    Val::Str(clean(t))
}

fn obj<const N: usize>(fields: [(&str, Val); N]) -> Val {
    Val::Obj(fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

fn list<T>(items: impl IntoIterator<Item = T>, one: impl Fn(T) -> Val) -> Val {
    Val::Arr(items.into_iter().map(one).collect())
}

fn page(md: &str) -> Val {
    obj([("html", Val::Str(html::render(&clean(md))))])
}

fn names(items: Vec<(String, String)>) -> Val {
    list(items, |(name, about)| obj([("name", s(&name)), ("about", s(&about))]))
}

fn models() -> Val {
    let one = |m: engine::Model| {
        obj([
            ("name", s(&m.name)),
            ("description", s(&m.description)),
            ("abliterated", Val::Bool(m.abliterated)),
            ("server", Val::Bool(m.is_llama_server())),
            ("ctx", Val::Num(m.ctx.into())),
        ])
    };
    obj([
        ("models", list(engine::models(), one)),
        ("skipped", list(engine::skipped_models(), |(name, why)| obj([("name", s(&name)), ("why", s(&why))]))),
        ("default", engine::default_model().map_or(Val::Null, |m| s(&m.name))),
    ])
}

impl Api {
    pub(super) fn get(&self, r: &Request) -> Result<String, Refused> {
        let (what, q, name) = (r.arg("what"), r.arg("q").trim(), r.arg("name"));
        let v = match what {
            "models" => models(),
            "source" => self.source(r)?,
            "status" => match self.ask(Ask::Status)? {
                Told::Text(t) => obj([("text", s(&t))]),
                _ => return refuse(500, "no status"),
            },
            "export" => match self.ask(Ask::Export)? {
                Told::Export(e) => obj([("text", Val::Str(e.text)), ("questions", Val::Num(e.questions as f64)), ("hidden", Val::Num(e.hidden as f64))]),
                _ => return refuse(500, "no file"),
            },
            "chats" => {
                let cfg = self.config()?;
                let m = rules::chats(&cfg).map_err(status(403))?;
                let chats = if q.is_empty() { m.newest_chats(CHATS) } else { m.best_chats(q, CHATS) };
                let one = |c: crate::memory::Chat| obj([("name", Val::Str(c.name)), ("time", s(&c.time)), ("title", s(&c.title)), ("turns", Val::Num(c.turns as f64))]);
                obj([("chats", list(chats, one))])
            }
            "chat_files" => {
                let cfg = self.config()?;
                let c = rules::chats(&cfg).map_err(status(403))?.chat_files(name).map_err(status(404))?;
                let has = if c.listed == 0 { "none" } else if c.listed < c.turns { "part" } else { "all" };
                let one = |(i, f): (usize, memory::Made)| obj([("id", Val::Num(i as f64)), ("path", s(&f.path.to_string_lossy())), ("why", f.why.map_or(Val::Null, |w| s(&w)))]);
                obj([("name", Val::Str(c.name)), ("title", s(&c.title)), ("mark", Val::Str(c.mark)), ("list", s(has)), ("code", Val::Bool(c.code)), ("files", list(c.files.into_iter().enumerate(), one))])
            }
            "files" => {
                rules::files(&self.config()?).map_err(status(403))?;
                let files = self.files.get();
                let one = |p: String| obj([("token", Val::Str(attach::token(&p))), ("path", Val::Str(p))]);
                obj([("files", list(attach::best(&files, q, FILES), one)), ("partial", Val::Bool(files.len() >= attach::LIST_MAX))])
            }
            "notes" | "note" => {
                let cfg = self.config()?;
                let m = rules::memory(&cfg).map_err(status(403))?;
                match what {
                    "note" => page(&m.show(name).map_err(status(404))?),
                    _ => obj([("text", s(&saved::note_list(m))), ("notes", names(m.note_names())), ("folder", s(&m.folder().to_string_lossy()))]),
                }
            }
            "dossiers" | "dossier" => {
                let cfg = self.config()?;
                let m = rules::dossiers(&cfg).map_err(status(403))?;
                match what {
                    "dossier" => page(&m.show_dossier(name).map_err(status(404))?),
                    _ => obj([("dossiers", names(m.dossier_names()))]),
                }
            }
            "schedule" => {
                let root = rules::schedule_root(&self.config()?).map_err(status(403))?;
                let one = |t: schedule::Task| {
                    obj([
                        ("name", s(&t.name)),
                        ("when", s(&schedule::when_text(&t.when))),
                        ("state", s(&tasks::state(&root, &t))),
                        ("tools", s(tasks::scope(t.tools))),
                        ("paused", Val::Bool(t.paused)),
                    ])
                };
                let run = |r: schedule::RunSummary| obj([("file", s(&r.file)), ("time", Val::Num(r.time as f64)), ("name", s(&r.name))]);
                // a mistake in schedules.toml is for the user to repair
                obj([("tasks", list(schedule::list(&root).map_err(status(409))?, one)), ("inbox", list(schedule::inbox_unread(&root), run))])
            }
            "skills" => {
                let data = rules::skills(&self.config()?, "skills").map_err(status(403))?;
                let l = skills::list(&data);
                let one = |(k, st): (skills::Skill, skills::State)| {
                    obj([("name", s(&k.name)), ("about", s(&k.description)), ("state", s(st.name())), ("size", s(&skills_cmd::size(k.bytes))), ("folder", s(&k.source))])
                };
                let own = |(k, on): (skills::Own, bool)| obj([("name", s(&k.name)), ("about", s(&k.about)), ("state", s(if on { "on" } else { "off" })), ("size", s(&skills_cmd::size(k.bytes())))]);
                obj([
                    ("own", list(l.own, own)),
                    ("skills", list(l.skills, one)),
                    ("broken", list(l.broken, |(at, why)| obj([("name", s(&at)), ("why", s(&why))]))),
                    ("problem", l.problem.map_or(Val::Null, |p| s(&p))),
                    ("folder", s(&skills::folder(&data).to_string_lossy())),
                ])
            }
            "packs" => {
                let cfg = self.config()?;
                let data = rules::skills(&cfg, "pack").map_err(status(403))?;
                let loaded = |n: &str| cfg.skills.packs.iter().any(|p| p.name == n);
                let one = |(name, about, tokens): (String, String, usize)| obj([("loaded", Val::Bool(loaded(&name))), ("name", s(&name)), ("about", s(&about)), ("tokens", Val::Num(tokens as f64))]);
                obj([("packs", list(skills::packs::list(&data), one)), ("folder", s(&data.join("packs").to_string_lossy()))])
            }
            "learn" => {
                let data = rules::learn(&self.config()?).map_err(status(403))?;
                let group = |g: learn::failures::Group| obj([("text", s(&g.newest.text())), ("count", Val::Num(g.count as f64)), ("day", s(&g.newest.day))]);
                let rule = |r: learn::rules::Rule| obj([("text", s(&r.text)), ("test", s(&r.test)), ("before", Val::Num(r.before as f64)), ("after", Val::Num(r.after as f64)), ("runs", Val::Num(r.runs as f64))]);
                let (all, problem) = learn::rules::load(&data).map_or_else(|e| (Vec::new(), s(&e)), |r| (r, Val::Null));
                obj([
                    ("failures", list(learn::failures::groups(&learn::failures::load(&data)), group)),
                    ("tests", list(learn::cases::names(&data), |n| s(&n))),
                    ("rules", list(all, rule)),
                    ("problem", problem),
                    ("folder", s(&learn::folder(&data).to_string_lossy())),
                ])
            }
            "run" => {
                let root = rules::schedule_root(&self.config()?).map_err(status(403))?;
                // show_run takes a number, too, which would be another file as soon as a new result comes
                if !tasks::is_run(name) {
                    return refuse(400, "\"name\" must be the file of a result");
                }
                page(&schedule::show_run(&root, name).map_err(status(404))?)
            }
            "terminal" => {
                let cfg = self.config()?;
                let all = rules::terminals(&cfg).map_err(status(403))?;
                let id = r.arg("id").parse().map_err(|_| Refused(400, "\"id\" must be a number".into()))?;
                let t = all.text(id).map_err(status(404))?;
                obj([("text", s(&t.text)), ("alive", Val::Bool(t.alive)), ("rev", Val::Num(t.rev as f64)), ("code", t.code.map_or(Val::Null, |c| Val::Num(c.into())))])
            }
            _ => return refuse(400, format!("unknown data {:?}", what)),
        };
        Ok(v.to_json())
    }

    fn source(&self, r: &Request) -> Result<Val, Refused> {
        let id = r.arg("artifact");
        let known = self.artifacts.list();
        let Some(a) = known.as_arr().into_iter().flatten().find(|a| a.get_str("id") == Some(id)) else { return refuse(404, "This artifact is gone.") };
        let version = match r.arg("version") {
            "" => a.get("versions").and_then(Val::as_u64).unwrap_or(1) as usize,
            n => n.parse().map_err(|_| Refused(400, "\"version\" must be a number".into()))?,
        };
        let (text, lang) = self.artifacts.source(id, version).map_err(|e| {
            // the store knows no numbers
            let status = if e.contains("too long") { 413 } else if e.contains("any more") { 404 } else { 415 };
            Refused(status, e)
        })?;
        let html = super::code::source(&lang, &text).map_or(Val::Null, Val::Str);
        Ok(obj([("text", Val::Str(text)), ("lang", s(&lang)), ("html", html)]))
    }
}
