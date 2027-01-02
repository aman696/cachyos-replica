//! Laptop tools for chat mode: `bash`, `read`, `glob`, `grep`, `write`, `edit`, `open_result`, `crop_image`, `symbols`, `look_at`, and terminals (`pty/`). Full auto: Qwen runs them without asking
//! (Aman's choice). Runs in kestrel's working directory as the user.

mod broken;
mod command_rules;
mod download_rules;
mod file_tools;
mod hashline;
mod hints;
pub mod inside;
mod lost;
pub(crate) mod lsp;
mod memory_limit;
mod network_rules;
mod private;
mod pty;
mod root;
mod shell;
mod spill;
mod symbols;

pub(crate) use download_rules::{downloaded_files, runs_download};
pub(crate) use network_rules::sends_out;
pub(crate) use hints::{close_names, Errors};
#[cfg(test)]
pub(crate) use hints::FORCED;
pub use private::{command_reaches_private, is_private_call, is_private_path, reaches_private};
pub(crate) use root::names_root;
#[cfg(test)]
pub(crate) use spill::crops;
pub use spill::{clean_up, folder as output_folder, forget_crops, keep as keep_output, named as output_file};
pub use pty::{is_tool as is_terminal_tool, tool_defs as terminal_defs, Listed, Terminals, Typing};
use crate::engine::ToolCall;
use crate::json::{self, Val};
use crate::opener::{self, Panel, Target};
use crate::sanitize;
use command_rules::{starts_server, uses_tor};
use file_tools::{edit_file, read_file, write_file, PdfTexts};
use memory_limit::mem_limit;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

pub const BASH_TIMEOUT: Duration = Duration::from_secs(120);
const NO_TOR: &str = "the dark web (Tor, .onion) is not available in laptop mode; it runs only in the VM. Tell the user: /mode dark";
const OUT_CAP: usize = 30_000;

pub fn tool_defs() -> Vec<Val> {
    tool_defs_as(edits_by_hash(), map_tokens().is_some())
}

pub const LOOK: &str = "look_at";
const LOOK_DEF: &str = r#"{"type":"function","function":{"name":"look_at","description":"See what you made: draws a page (.html), a drawing (.svg) or a picture in a hidden browser without internet, tells errors, cut or overlapping text, and what you see in the picture. Use it after you made or changed something visual and before you show it. At most 3 times for a file.","parameters":{"type":"object","properties":{"path":{"type":"string"},"expect":{"type":"string","description":"what the picture should show, one sentence"},"at":{"type":"array","items":{"type":"number"},"description":"seconds after loading for each picture, at most 3; default [1]. For an animation for example [1, 5, 10]"},"do":{"type":"array","items":{"type":"string"},"description":"keys and clicks before the first picture, for games and buttons: \"ArrowLeft\", \"a\", \"Space\", \"click #start\""},"state":{"type":"string","description":"a JavaScript expression that is read at the end, for example the board of a game, to compare it with the picture"}},"required":["path"]}}}"#;

/// Is there what `look_at` needs? Asked once: a change of the tools makes the engine read the whole chat again.
pub(crate) fn can_look() -> bool {
    static CAN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CAN.get_or_init(|| crate::vision::Drawer::find().is_some())
}

/// KESTREL_EDIT_FORMAT=hashline
fn edits_by_hash() -> bool {
    hashline::wanted(std::env::var("KESTREL_EDIT_FORMAT").ok().as_deref())
}

/// KESTREL_MAP=off, or a number of tokens
fn map_tokens() -> Option<usize> {
    symbols::map_wanted(std::env::var("KESTREL_MAP").ok().as_deref())
}

fn tool_defs_as(by_hash: bool, map: bool) -> Vec<Val> {
    let v = json::parse(
        r#"[
 {"type":"function","function":{"name":"bash","description":"Run a shell command (bash) on the user's laptop in the working directory. Returns stdout+stderr and the exit code. It waits until the command ends (at most 120 s): for a server or a program with a window use open_result instead.","parameters":{"type":"object","properties":{"command":{"type":"string"}},"required":["command"]}}},
 {"type":"function","function":{"name":"read","description":"Read a text file or a PDF. Lines are numbered. Optional offset (first line, 1-based) and limit (number of lines).","parameters":{"type":"object","properties":{"path":{"type":"string"},"offset":{"type":"integer"},"limit":{"type":"integer"},"ocr":{"type":"string","enum":["text","careful","picture"],"description":"only for an image file, or a PDF whose text is missing or garbled: looks at the pages instead. Use text, the fast reader (2 s a page, print, tables, numbers, code); it is the default and always comes first. Only if its text does not answer the question, once a page: careful (slow) for formulas, handwriting and other scripts such as Hindi, or picture (slow) to describe a drawing, circuit, plot or photo. Tables have | between the columns. A cell that is still blank or obscured after one fast and one careful read is unreadable: report that, do not retry, guess or take the number of another column. offset is then the first page and limit the number of pages (usual: text 3, the others 1; at most 3)"}},"required":["path"]}}},
 {"type":"function","function":{"name":"glob","description":"Find files by name. Patterns: * ? [a-z] {a,b} and ** for any folders; without a slash the pattern is for the file name in any folder. Skips .git, target, node_modules and __pycache__.","parameters":{"type":"object","properties":{"pattern":{"type":"string"},"path":{"type":"string","description":"folder to search; default: the working directory"}},"required":["pattern"]}}},
 {"type":"function","function":{"name":"grep","description":"Search the text of files with a regular expression (ripgrep). Returns file:line:text. Skips what git ignores.","parameters":{"type":"object","properties":{"pattern":{"type":"string"},"path":{"type":"string","description":"file or folder; default: the working directory"},"glob":{"type":"string","description":"only these files, e.g. *.rs"},"case_insensitive":{"type":"boolean"}},"required":["pattern"]}}},
 {"type":"function","function":{"name":"write","description":"Create or overwrite a file with the given content (parent folders are created).","parameters":{"type":"object","properties":{"path":{"type":"string"},"content":{"type":"string"}},"required":["path","content"]}}},
 {"type":"function","function":{"name":"edit","description":"Replace one exact piece of text in a file. 'old' must appear exactly once; include enough context.","parameters":{"type":"object","properties":{"path":{"type":"string"},"old":{"type":"string"},"new":{"type":"string"}},"required":["path","old","new"]}}},
 {"type":"function","function":{"name":"open_result","description":"Show finished work on the user's screen. Give ONE of: 'path' = a file made in this session (page, image, document; opens in its default app) or a folder with index.html (served locally, opens in the browser; use this when the page loads other files); 'command' = a program with its own window, or a server together with 'url' (http://127.0.0.1:PORT/...), which opens when the server answers. Commands run in the foreground (no &), without a terminal, and stop when kestrel exits. Call it again to restart after a change. If it fails you get the output.","parameters":{"type":"object","properties":{"path":{"type":"string"},"command":{"type":"string"},"url":{"type":"string"}}}}},
 {"type":"function","function":{"name":"crop_image","description":"Zoom into one part of a picture or a PDF page: cuts it out, enlarges it and reads its text. For dense schematics, plots, and small or hidden table cells, instead of reading whole pages again. Returns the path of the new picture; read (with ocr) and crop_image take it, too.","parameters":{"type":"object","properties":{"path":{"type":"string","description":"a PNG, JPEG, GIF, BMP or PDF file"},"page":{"type":"integer","description":"page of a PDF; default 1"},"box":{"type":"array","items":{"type":"number"},"minItems":4,"maxItems":4,"description":"[x1, y1, x2, y2] as fractions from 0.0 to 1.0 of the width and height, counted from the top left: [0.5, 0.0, 1.0, 0.5] is the top right quarter"},"scale":{"type":"number","description":"how much larger; default 2, at most 4"},"ocr":{"type":"boolean","description":"read the text in it; default true"}},"required":["path","box"]}}},
 {"type":"function","function":{"name":"symbols","description":"What is in source code (Rust, Python, C, C++, JavaScript, TypeScript): the functions, types and methods of a file or folder with their first and last line. With symbol you get the lines of that one, as read gives them. Use it before you read a long source file.","parameters":{"type":"object","properties":{"path":{"type":"string","description":"file or folder; default: the working directory"},"symbol":{"type":"string","description":"name of a function or type, or Type::method or Class.method"}}}}}
]"#,
    )
    .expect("static tool defs");
    let mut v = v.as_arr().unwrap().to_vec();
    if map {
        v[8] = json::parse(symbols::WITH_MAP).expect("static tool defs");
    }
    if by_hash {
        v[1] = json::parse(&v[1].to_json().replace("Read a text file or a PDF. Lines are numbered. Optional offset (first line, 1-based) and limit (number of lines).", hashline::READ)).expect("static tool defs");
        v[5] = json::parse(hashline::EDIT).expect("static tool defs");
    }
    if can_look() {
        v.push(json::parse(LOOK_DEF).expect("static tool defs"));
    }
    v
}

/// Only the tools that change nothing, for runs without the user.
pub fn readonly_tool_defs() -> Vec<Val> {
    let mut v: Vec<Val> = tool_defs().into_iter().filter(|d| d.get("function").and_then(|f| f.get_str("name")).is_some_and(is_readonly_tool)).collect();
    // ocr takes minutes and gigabytes: not without the user
    fn without_ocr(v: &mut Val) {
        if let Val::Obj(m) = v {
            m.remove("ocr");
            m.values_mut().for_each(without_ocr);
        }
    }
    v.iter_mut().for_each(without_ocr);
    v
}

pub fn is_readonly_tool(name: &str) -> bool {
    matches!(name, "read" | "glob" | "grep" | "symbols")
}

pub fn is_agent_tool(name: &str) -> bool {
    matches!(name, "bash" | "read" | "glob" | "grep" | "write" | "edit" | "open_result" | "crop_image" | "symbols" | LOOK) || is_terminal_tool(name)
}

pub struct Agent {
    pub cwd: PathBuf,
    pub timeout: Duration,
    /// Memory limit of one `bash` command (a checked systemd size), None = no limit.
    pub mem: Option<String>,
    /// Files changed in this turn.
    pub undo: crate::undo::Snapshot,
    /// What `write` and `edit` left behind in this turn, for the list of the saved chat.
    pub wrote: Vec<crate::memory::Wrote>,
    pdfs: PdfTexts,
    /// Files that commands made in this turn, or whose loss was told.
    made: std::collections::BTreeSet<PathBuf>,
    /// Pages that OCR has read.
    seen: crate::vision::Seen,
    /// What the last `write` or `edit` changed, for the user's screen. Not for Qwen, who has just written it.
    pub step_diff: Option<String>,
    /// For scanned PDFs; None (runs without the user): never.
    pub ocr: Option<crate::vision::Tools>,
    /// Folder for output that is too long to show; None: the middle of it is lost.
    spill: Option<PathBuf>,
    /// `read` and `edit` work with tagged lines.
    hashline: bool,
    /// How much a failed call explains.
    errors: Errors,
    /// Tokens of the map that `symbols` draws of a large folder; None: no map.
    map: Option<usize>,
    /// What the map is drawn for.
    focus: symbols::Focus,
    /// The side panel of `kestrel gui` hears of written files.
    panel: Option<Arc<dyn Panel>>,
    /// None: this run has no terminals.
    pub terminals: Option<Terminals>,
    /// The hidden browser for `look_at`; None: it is not installed.
    pub drawer: Option<crate::vision::Drawer>,
    /// What the last `look_at` drew, for Qwen's eyes.
    pub drawn: Option<crate::vision::Drawn>,
    /// Type errors after `write` and `edit`. None: not wanted, or not safe in this chat.
    pub types: Option<lsp::Checker>,
}

fn short(s: &str, n: usize) -> String {
    let line = sanitize::clean(s).lines().next().unwrap_or("").to_string();
    let multi = s.trim_end().contains('\n');
    if line.chars().count() > n || multi {
        format!("{}…", line.chars().take(n).collect::<String>())
    } else {
        line
    }
}

/// The file a tool means by this path. Also used to decide what is private, so both always look at the same file.
pub(crate) fn resolve(p: &str, cwd: &Path, home: Option<&Path>) -> PathBuf {
    match p.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => home.unwrap_or(Path::new("")).join(rest.trim_start_matches('/')),
        _ => cwd.join(p), // an absolute path stays as it is
    }
}

impl Agent {
    pub fn new(cwd: PathBuf) -> Self {
        Agent { cwd, timeout: BASH_TIMEOUT, mem: mem_limit(std::env::var("KESTREL_BASH_MEM").ok().as_deref()), undo: Default::default(), wrote: Vec::new(), made: Default::default(), pdfs: Default::default(), seen: Default::default(), step_diff: None, ocr: None, spill: None, hashline: edits_by_hash(), errors: Errors::wanted(), map: map_tokens(), focus: Default::default(), panel: opener::panel(), terminals: None, drawer: None, drawn: None, types: None }
    }

    /// The words of the user, for the map of `symbols`.
    pub fn asked(&mut self, question: &str) {
        self.focus.question = question.to_string();
    }

    /// Tests give the agent a panel of its own.
    #[cfg(test)]
    pub(crate) fn set_panel(&mut self, p: Arc<dyn Panel>) {
        self.panel = Some(p);
    }

    /// The side panel hears nothing of these files: a run that the user does not see as part of the chat.
    pub fn leave_panel(&mut self) {
        self.panel = None;
    }

    /// Keep long output in files, for the user's own chat.
    pub fn keep_long_output(&mut self) {
        self.spill = spill::folder();
    }

    #[cfg(test)]
    pub(crate) fn keep_output_in(&mut self, dir: PathBuf) {
        self.spill = Some(dir);
    }

    pub(crate) fn path(&self, p: &str) -> PathBuf {
        resolve(p, &self.cwd, std::env::var_os("HOME").map(PathBuf::from).as_deref())
    }

    fn open_target(&self, args: &Val) -> Result<Target, String> {
        let s = |k: &str| args.get_str(k).filter(|v| !v.trim().is_empty());
        match (s("path"), s("command")) {
            (Some(p), None) => Ok(Target::Path(self.path(p))),
            (None, Some(c)) => Ok(Target::Command { command: c.into(), url: s("url").map(str::to_string), cwd: self.cwd.clone() }),
            _ => Err("open_result needs either \"path\" or \"command\" (a server also needs \"url\")".into()),
        }
    }

    /// Run one tool call: returns (activity line for the UI, result text for the model).
    pub fn run(&mut self, call: &ToolCall, cancel: &AtomicBool) -> (String, String) {
        let args = json::parse(&call.arguments).unwrap_or(Val::Null);
        let s = |k: &str| args.get_str(k).map(|v| v.to_string());
        let (label, res) = match call.name.as_str() {
            "bash" => match s("command").filter(|c| !c.trim().is_empty()) {
                None => ("$ (no command)".to_string(), Err("bash needs {\"command\": \"...\"}".to_string())),
                Some(c) if uses_tor(&c) => (format!("$ {}", short(&c, 80)), Err(NO_TOR.into())),
                Some(c) if starts_server(&c) => (
                    format!("$ {}", short(&c, 80)),
                    Err("not started: bash would wait for this server. Use open_result: with \"path\" = the folder that has index.html, or with \"command\" and \"url\"".into()),
                ),
                Some(c) => {
                    let watch = lost::Watch::new(&c, &self.cwd);
                    let res = self.bash(&c, cancel);
                    let note = self.after_command(watch).map_or(String::new(), |n| format!("\n{}", n));
                    (format!("$ {}", short(&c, 80)), res.map(|r| r + &note).map_err(|e| e + &note))
                }
            },
            "glob" | "grep" => {
                let Some(p) = s("pattern").filter(|p| !p.is_empty()) else {
                    return (format!("◆ {} (no pattern) ✗", call.name), format!("Error: {}", self.explained(call, &args, format!("{} needs a \"pattern\"", call.name))));
                };
                let path = s("path").filter(|p| !p.trim().is_empty());
                let place = path.as_ref().map_or(String::new(), |d| format!(" in {}", short(d, 40)));
                let label = format!("◆ {} {}{}", call.name, short(&p, 60), place);
                let path = path.unwrap_or_default();
                let res = if call.name == "glob" {
                    self.glob(&p, &path, cancel)
                } else {
                    self.grep(&p, &path, s("glob").as_deref(), args.get("case_insensitive").and_then(|v| v.as_bool()) == Some(true), cancel)
                };
                (label, res.map(|r| sanitize::clean(&r)))
            }
            "symbols" => {
                let text = |k: &str| s(k).filter(|v| !v.trim().is_empty());
                let (path, symbol, about) = (text("path"), text("symbol"), text("about").filter(|_| self.map.is_some()));
                let what: Vec<String> = symbol.iter().map(|n| short(n, 60)).chain(path.iter().map(|p| if symbol.is_some() { format!("in {}", short(p, 60)) } else { short(p, 60) })).collect();
                (format!("◆ symbols {}", what.join(" ")).trim_end().to_string(), self.symbols(&path.unwrap_or_default(), symbol.as_deref(), about.as_deref(), cancel))
            }
            "read" | "write" | "edit" => {
                let Some(p) = s("path").filter(|p| !p.trim().is_empty()) else {
                    return (format!("{} (no path) ✗", call.name), format!("Error: {}", self.explained(call, &args, format!("{} needs a \"path\"", call.name))));
                };
                let icon = if call.name == "read" { "▤" } else { "✎" };
                let label = format!("{} {} {}", icon, call.name, short(&p, 70));
                let full = self.path(&p);
                let mut step = crate::undo::Snapshot::default();
                if call.name != "read" {
                    self.undo.record(&full);
                    step.record(&full);
                }
                let new = !full.exists();
                let old = if call.name == "read" { None } else { broken::text_of(&full) };
                // a file that cannot be looked at was there before
                let before = if call.name == "read" || full.try_exists().is_ok_and(|there| !there) { None } else { Some(crate::memory::mark(&full).unwrap_or_default()) };
                let num = |k: &str| args.get(k).and_then(|v| v.as_u64());
                let by_ocr = crate::vision::Reader::from_arg(args.get("ocr")) != Ok(None) || crate::vision::is_picture_file(&full);
                let tagged = if self.hashline && call.name == "read" && !by_ocr { hashline::read(&full, num("offset"), num("limit")) } else { None };
                let res = match call.name.as_str() {
                    "read" if tagged.is_some() => Ok(tagged.unwrap_or_default()),
                    "edit" if self.hashline && args.get("edits").is_some() => hashline::edit(&full, args.get("edits").unwrap_or(&Val::Null)),
                    "read" => {
                        let (offset, limit) = (num("offset"), num("limit"));
                        crate::vision::Reader::from_arg(args.get("ocr"))
                            .and_then(|ocr| self.seen.read(self.ocr.as_ref(), &full, ocr, offset, limit, cancel, || read_file(&full, offset, limit, cancel, &mut self.pdfs)))
                    }
                    "write" => match s("content") {
                        None => Err("write needs \"content\"".into()),
                        Some(c) => write_file(&full, &c),
                    },
                    _ => match (s("old"), s("new")) {
                        (Some(o), Some(n)) if self.errors != Errors::Short => {
                            let (o, n) = hints::with_line_ends(&full, &o, &n);
                            edit_file(&full, &o, &n)
                        }
                        (Some(o), Some(n)) => edit_file(&full, &o, &n),
                        _ => Err("edit needs \"old\" and \"new\"".into()),
                    },
                };
                self.step_diff = step.finish().map(|s| s.step_diff(&self.cwd)).filter(|d| !d.is_empty());
                if self.map.is_some() && res.is_ok() {
                    self.focus.note(&full, call.name != "read");
                }
                if call.name != "read" && res.is_ok() {
                    if let Some((path, now)) = full.canonicalize().ok().and_then(|p| crate::memory::mark(&p).map(|m| (p, m))) {
                        self.wrote.push(crate::memory::Wrote { path, before, now });
                    }
                }
                if let Some(w) = self.panel.as_ref().filter(|_| call.name != "read" && res.is_ok()) {
                    w.wrote(&full, new, &label);
                }
                let told = if call.name != "read" && res.is_ok() { broken::note(&full, old.as_deref(), cancel) } else { None };
                let types = self.types.as_ref().filter(|_| call.name != "read" && res.is_ok()).and_then(|t| t.after_edit(&full, old.as_deref(), told.is_some(), cancel));
                (label, res.map(|r| [Some(r), told, types].into_iter().flatten().collect::<Vec<_>>().join("\n")))
            }
            "open_result" => match self.open_target(&args) {
                Ok(t @ Target::Command { .. }) if uses_tor(&call.arguments) => (opener::label(&t), Err(NO_TOR.into())),
                Ok(t) => (opener::label(&t), opener::OPENER.lock().unwrap().open(&t, cancel)),
                Err(e) => ("▶ open".to_string(), Err(e)),
            },
            "crop_image" => match s("path").filter(|p| !p.trim().is_empty()) {
                None => ("▤ crop_image (no path)".to_string(), Err("crop_image needs a \"path\"".into())),
                Some(p) => {
                    let dir = self.spill.as_ref().map(|d| d.join(crate::vision::CROPS));
                    (format!("▤ crop_image {}", short(&p, 70)), self.seen.crop(self.ocr.as_ref(), &self.path(&p), &args, dir.as_deref(), cancel))
                }
            },
            LOOK => match s("path").filter(|p| !p.trim().is_empty()) {
                None => ("◉ look_at (no path)".to_string(), Err("look_at needs a \"path\"".into())),
                Some(p) => {
                    let res = self.drawer.as_ref().ok_or_else(|| "look_at needs Firefox (or Zen, LibreWolf) and python3".to_string());
                    let res = res.and_then(|d| d.look(&self.path(&p), &crate::vision::Order::from_args(&args)?, cancel));
                    (format!("◉ look_at {}", short(&p, 70)), res.map(|d| {
                        let facts = d.facts.clone();
                        self.drawn = Some(d);
                        facts
                    }))
                }
            },
            t if is_terminal_tool(t) => self.terminal(call, cancel),
            other => (format!("? unknown tool {}", short(other, 30)), Err("unknown tool".into())),
        };
        // not under the output of a command, whose last line says how it ended
        let late = self.types.as_ref().filter(|_| res.is_ok() && is_readonly_tool(&call.name)).and_then(lsp::Checker::late);
        match res {
            Ok(out) => (label, late.map_or(out.clone(), |l| format!("{}\n{}", out, l))),
            Err(e) => (format!("{} ✗", label), format!("Error: {}", self.explained(call, &args, e))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn call(name: &str, args: &str) -> ToolCall {
        ToolCall { id: "c1".into(), name: name.into(), arguments: args.into() }
    }

    pub(super) fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kestrel-agent-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn defs_list_the_tools() {
        let names: Vec<String> = tool_defs().iter().map(|d| d.get("function").unwrap().get_str("name").unwrap().to_string()).collect();
        assert_eq!(names, ["bash", "read", "glob", "grep", "write", "edit", "open_result", "crop_image", "symbols"]);
        // ocr is slow and heavy: only with the user there
        let text = |v: Vec<Val>| Val::Arr(v).to_json();
        assert!(text(tool_defs()).contains("\"ocr\"") && !text(readonly_tool_defs()).contains("ocr"));
        assert!(is_agent_tool("bash") && is_agent_tool("open_result") && is_agent_tool("crop_image") && !is_agent_tool("search"));
    }

    #[test]
    fn readonly_defs_change_nothing() {
        let defs = readonly_tool_defs();
        let names: Vec<&str> = defs.iter().map(|d| d.get("function").unwrap().get_str("name").unwrap()).collect();
        assert_eq!(names, ["read", "glob", "grep", "symbols"]);
        for t in ["bash", "write", "edit", "open_result", "crop_image", LOOK, "remember", ""] {
            assert!(!is_readonly_tool(t), "{}", t);
        }
    }

    #[test]
    fn paths_are_resolved() {
        let r = |p| resolve(p, Path::new("/work"), Some(Path::new("/h")));
        for (p, want) in [("a/b", "/work/a/b"), ("", "/work"), ("/x", "/x"), ("~", "/h"), ("~/a", "/h/a"), ("~//a", "/h/a"), ("~x/a", "/work/~x/a")] {
            assert_eq!(r(p), PathBuf::from(want), "{}", p);
        }
    }

    #[test]
    fn write_and_edit_are_recorded_for_undo() {
        let d = tmpdir("undo").canonicalize().unwrap();
        write_file(&d.join("a.txt"), "one two").unwrap();
        let mut a = Agent::new(d.clone());
        let no = AtomicBool::new(false);
        a.run(&call("edit", r#"{"path":"a.txt","old":"one","new":"1"}"#), &no);
        a.run(&call("edit", r#"{"path":"a.txt","old":"two","new":"2"}"#), &no);
        a.run(&call("write", r#"{"path":"sub/new.txt","content":"x"}"#), &no);
        a.run(&call("edit", r#"{"path":"none.txt","old":"a","new":"b"}"#), &no);
        let s = std::mem::take(&mut a.undo).finish().unwrap();
        assert_eq!(s.undo(&d, false).unwrap().len(), 2);
        assert_eq!(std::fs::read_to_string(d.join("a.txt")).unwrap(), "one two");
        assert!(!d.join("sub").exists());
    }

    #[test]
    fn write_and_edit_tell_what_was_there_before() {
        let d = tmpdir("wrote").canonicalize().unwrap();
        std::fs::write(d.join("old.txt"), "one").unwrap();
        let mut a = Agent::new(d.clone());
        let no = AtomicBool::new(false);
        for (tool, args) in [
            ("write", r#"{"path":"new.txt","content":"one"}"#), ("edit", r#"{"path":"new.txt","old":"one","new":"2"}"#), ("edit", r#"{"path":"old.txt","old":"one","new":"2"}"#),
            ("edit", r#"{"path":"old.txt","old":"nope","new":"2"}"#), ("read", r#"{"path":"new.txt"}"#), ("bash", r#"{"command":"echo x > by-bash.txt"}"#),
        ] {
            a.run(&call(tool, args), &no);
        }
        let one = crate::memory::mark(&d.join("by-bash.txt")).map(|_| a.wrote[0].now.clone());
        let two = crate::memory::mark(&d.join("new.txt")).unwrap();
        let w = |f: &str, before: Option<String>, now: &str| crate::memory::Wrote { path: d.join(f), before, now: now.into() };
        assert_eq!(a.wrote, [w("new.txt", None, one.as_ref().unwrap()), w("new.txt", one.clone(), &two), w("old.txt", one, &two)]);
    }

    #[test]
    fn write_and_edit_show_what_they_changed() {
        let d = tmpdir("stepdiff").canonicalize().unwrap();
        let mut a = Agent::new(d.clone());
        let no = AtomicBool::new(false);
        a.run(&call("write", r#"{"path":"a.txt","content":"one\ntwo\n"}"#), &no);
        assert!(a.step_diff.take().unwrap().contains("+++ b/a.txt\n@@"));
        let (_, out) = a.run(&call("edit", r#"{"path":"a.txt","old":"two","new":"2"}"#), &no);
        let diff = a.step_diff.take().unwrap();
        assert!(diff.contains(" one\n-two\n+2\n"), "only this step: {}", diff);
        assert!(!out.contains("-two"), "not for Qwen: {}", out);
        a.run(&call("edit", r#"{"path":"a.txt","old":"nope","new":"2"}"#), &no);
        a.run(&call("read", r#"{"path":"a.txt"}"#), &no);
        assert!(a.step_diff.is_none());
    }

    #[test]
    fn the_panel_hears_of_written_files() {
        struct Fake(std::sync::Mutex<Vec<String>>);
        impl Panel for Fake {
            fn show_file(&self, _: &Path, _: bool, _: &str) -> Option<&'static str> {
                None
            }
            fn show_server(&self, _: &str, _: &str) {}
            fn wrote(&self, file: &Path, new: bool, label: &str) {
                self.0.lock().unwrap().push(format!("{} {} {}", file.display(), new, label));
            }
            fn close(&self) {}
        }
        let d = tmpdir("panel");
        let mut a = Agent::new(d.clone());
        assert!(a.panel.is_none(), "only kestrel gui has one");
        let w = Arc::new(Fake(Default::default()));
        a.set_panel(w.clone());
        let no = AtomicBool::new(false);
        a.run(&call("write", r#"{"path":"a.html","content":"one"}"#), &no);
        a.run(&call("edit", r#"{"path":"a.html","old":"one","new":"1"}"#), &no);
        a.run(&call("edit", r#"{"path":"a.html","old":"nope","new":"1"}"#), &no);
        a.run(&call("read", r#"{"path":"a.html"}"#), &no);
        let f = d.join("a.html");
        assert_eq!(*w.0.lock().unwrap(), [format!("{} true ✎ write a.html", f.display()), format!("{} false ✎ edit a.html", f.display())]);
    }

    #[test]
    fn open_result_reads_its_arguments() {
        let a = Agent::new("/work".into());
        let t = |j: &str| a.open_target(&json::parse(j).unwrap());
        assert_eq!(t(r#"{"path":"game/index.html"}"#), Ok(Target::Path("/work/game/index.html".into())));
        assert_eq!(
            t(r#"{"command":"python app.py","url":"http://127.0.0.1:5000/"}"#),
            Ok(Target::Command { command: "python app.py".into(), url: Some("http://127.0.0.1:5000/".into()), cwd: "/work".into() })
        );
        assert!(t("{}").is_err() && t(r#"{"url":"http://127.0.0.1:5000/"}"#).is_err() && t(r#"{"path":"a","command":"b"}"#).is_err());
        let (label, out) = Agent::new(tmpdir("open")).run(&call("open_result", r#"{"path":"nope.html"}"#), &AtomicBool::new(false));
        assert!(label.starts_with("▶ open ") && label.ends_with("nope.html ✗") && out.starts_with("Error"), "{} {}", label, out);
    }
}
