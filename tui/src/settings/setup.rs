//! `kestrel setup`: what kestrel can use on this laptop, what of it is on, and turning on what is found. It looks only in
//! known places (`find.rs`), tries each find with a quick harmless call, and writes `settings.toml` only after a yes.
//! Nothing is downloaded or installed. `/setup` in a chat shows the same list without calling a program.

use super::find::{Part, Places};
use super::{data_dir, file};
use crate::{agent, sanitize};
use std::io::{self, IsTerminal, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

const HELP: &str = "\
Usage: kestrel setup            Show what is installed, and turn on what is off
       kestrel setup --check    Only show it; exit code 1 if something that is on does not work
Nothing is downloaded or installed. Your answers go into settings.toml in kestrel's data folder.";

type Set = Vec<(String, String)>;

#[derive(Debug, PartialEq)]
pub(super) enum State {
    /// With what it works.
    On(String),
    /// Why it does not work, and the settings that repair it, if there are some.
    Broken(String, Set),
    /// What was found, and the settings that turn it on.
    Off(String, Set),
    /// It is there, but the user has to do something else for it.
    ByHand(String),
    /// What is missing.
    Missing(String),
}

pub(super) struct Row {
    pub name: &'static str,
    /// What the user has from it.
    pub gives: &'static str,
    pub state: State,
}

impl Row {
    fn set(&self) -> Option<&Set> {
        match &self.state {
            State::Broken(_, s) | State::Off(_, s) if !s.is_empty() => Some(s),
            _ => None,
        }
    }
}

/// A feature that needs all of these parts.
fn row(name: &'static str, gives: &'static str, parts: Vec<Part>) -> Row {
    let of = |f: &dyn Fn(&Part) -> Option<String>| parts.iter().filter_map(f).collect::<Vec<_>>().join("; ");
    let (broken, missing) = (of(&|p| p.wrong.clone()), of(&|p| p.pick.is_none().then(|| p.what.to_string())));
    let set: Set = parts.iter().filter(|p| !p.used).filter_map(|p| Some((file::name_of(p.key)?, p.pick.as_ref()?.to_string_lossy().into_owned()))).collect();
    let names = of(&|p| p.pick.as_ref().map(|f| if p.used { short(f) } else { f.display().to_string() }));
    let fixed = parts.iter().filter(|p| !p.used).find(|p| p.fixed).map(|p| format!("the variable {} is set where you started kestrel, and it wins over settings.toml", p.key));
    let state = match (missing.is_empty(), broken.is_empty(), fixed) {
        (true, true, _) if set.is_empty() => State::On(names),
        (_, false, Some(why)) => State::Broken(format!("{}; {}", broken, why), Set::new()),
        (true, false, None) => State::Broken(broken, set),
        (false, false, None) => State::Broken(broken, Set::new()),
        (true, true, Some(why)) => State::ByHand(format!("{}; {}", names, why)),
        (true, true, None) => State::Off(names, set),
        (false, true, _) => State::Missing(missing),
    };
    Row { name, gives, state }
}

fn short(p: &Path) -> String {
    p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned()
}

/// All that can be on or off, in the order of the list.
pub(super) fn rows(p: &Places) -> Vec<Row> {
    vec![
        row("Pictures", "/see, and drawings that Qwen opens", vec![p.vision_cli(), p.model("KESTREL_VISION_MODEL", "Qwen3-VL model", &["qwen3vl"], false), p.model("KESTREL_VISION_MMPROJ", "its mmproj file", &["qwen3vl"], true)]),
        Row { name: "Radeon for pictures", gives: "pictures are read on the AMD graphics chip, not on the CPU", state: p.chip() },
        row("Scans", "reads scanned PDFs, image files and pictures of windows", vec![p.rapidocr()]),
        row("Careful reader", "formulas, handwriting and other scripts in scans", vec![p.vision_cli(), p.model("KESTREL_OCR_MODEL", "PaddleOCR-VL model", &["paddleocr"], false), p.model("KESTREL_OCR_MMPROJ", "its mmproj file", &["paddleocr"], true)]),
        row("Voice", "/voice: speak instead of typing", vec![p.program("KESTREL_WHISPER_CLI", "whisper-cli", "--help"), p.model("KESTREL_WHISPER_MODEL", "whisper model (ggml-….bin)", &["ggml-"], false)]),
        row("Finding by meaning", "/resume WORDS and old notes, also with other words", vec![p.embed_server(), p.model("KESTREL_EMBED_MODEL", "embedding model", &["embed"], false)]),
        Row { name: "Type errors", gives: "Qwen hears of type and import errors right after an edit (Rust, Python)", state: p.language_servers() },
        Row { name: "Computer use", gives: "Qwen reads and uses windows (--no-computer-use: not in this start)", state: p.computer_use() },
        Row { name: "Mouse", gives: "clicks by position", state: p.mouse() },
        Row { name: "Web search", gives: "search and pages of the normal web", state: p.search() },
        Row { name: "Pages with JavaScript", gives: "reads web pages that are empty without it", state: p.on_path("lightpanda", "version") },
        Row { name: "PDF files", gives: "text and pages of PDFs", state: p.on_path("pdftotext", "-v") },
        Row { name: "Dark web VM", gives: "kestrel dark, /mode dark", state: p.vm() },
    ]
}

/// The list. What can be turned on has a number.
pub(super) fn table(rows: &[Row]) -> String {
    let wide = rows.iter().map(|r| r.name.chars().count()).max().unwrap_or(0);
    let mut out = String::new();
    let mut number = 0;
    let mut part = |title: &str, want: &dyn Fn(&State) -> Option<String>| {
        let mut lines = String::new();
        for r in rows {
            let Some(text) = want(&r.state) else { continue };
            let mark = r.set().map_or("   ".into(), |_| {
                number += 1;
                format!("{:>2}.", number)
            });
            lines.push_str(&format!("{} {:wide$}  {}\n    {:wide$}  {}\n", mark, r.name, r.gives, "", text));
        }
        if !lines.is_empty() {
            out.push_str(&format!("{}\n{}\n", title, lines));
        }
    };
    part("ON", &|s| if let State::On(t) = s { Some(format!("uses {}", t)) } else { None });
    part("ON, BUT IT DOES NOT WORK", &|s| match s {
        State::Broken(t, set) if set.is_empty() => Some(t.clone()),
        State::Broken(t, set) => Some(format!("{}. Found instead: {}", t, set.iter().map(|s| s.1.as_str()).collect::<Vec<_>>().join("; "))),
        _ => None,
    });
    part("FOUND, BUT OFF", &|s| if let State::Off(t, _) | State::ByHand(t) = s { Some(t.clone()) } else { None });
    part("MISSING", &|s| if let State::Missing(t) = s { Some(format!("not found: {}", t)) } else { None });
    sanitize::clean(out.trim_end())
}

/// For `/setup`: no program is called.
pub fn overview() -> String {
    let mut s = table(&rows(&Places::here(false)));
    s += "\n\nThis list only looks for the files. kestrel setup in a terminal tries them and turns them on.";
    // last: the screen shows the end of a long list
    if let Some(e) = super::problem() {
        s += &format!("\n\n{}", sanitize::clean(&e));
    }
    s
}

/// Broken between words, if it goes to a terminal.
fn on_screen(text: &str) -> String {
    match crossterm::terminal::size() {
        Ok((w, _)) if io::stdout().is_terminal() => fitted(text, w),
        _ => text.into(),
    }
}

fn fitted(text: &str, width: u16) -> String {
    crate::markdown::wrap_list(text, "", Default::default(), width).iter().map(|l| l.to_string()).collect::<Vec<_>>().join("\n")
}

/// Which of `n` things: "y" or "all", or numbers. None: not understood.
fn chosen(answer: &str, n: usize) -> Option<Vec<usize>> {
    // here Esc is only a letter of the line, but whoever presses it wants to leave
    if answer.contains('\x1b') {
        return Some(Vec::new());
    }
    match answer.trim().to_lowercase().as_str() {
        "" | "q" | "n" | "no" | "none" => Some(Vec::new()),
        "y" | "yes" | "a" | "all" => Some((0..n).collect()),
        s => {
            let words = s.split([',', ' ']).filter(|w| !w.is_empty());
            words.map(|w| w.parse::<usize>().ok().filter(|k| (1..=n).contains(k)).map(|k| k - 1)).collect()
        }
    }
}

/// The settings of the chosen rows, in the order of the numbers in the table. Two rows can share one.
fn wanted(rows: &[Row], which: &[usize]) -> Set {
    let broken = rows.iter().filter(|r| matches!(r.state, State::Broken(..)));
    let all: Vec<&Set> = broken.chain(rows.iter().filter(|r| matches!(r.state, State::Off(..)))).filter_map(Row::set).collect();
    let mut set = Set::new();
    for one in which.iter().flat_map(|i| all[*i]) {
        if !set.contains(one) {
            set.push(one.clone());
        }
    }
    set
}

/// The old file stays whole until the new one is.
fn write(path: &Path, set: &Set) -> Result<(), String> {
    let bad = |e: io::Error| format!("{}: {}", path.display(), e);
    let old = match std::fs::read_to_string(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        t => t.map_err(bad)?,
    };
    let text = file::with(&old, set).map_err(|e| format!("{}: {}", path.display(), e))?;
    if let Some(dir) = path.parent() {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).map_err(bad)?;
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp).map_err(bad)?;
    f.write_all(text.as_bytes()).and_then(|()| f.sync_all()).and_then(|()| std::fs::rename(&tmp, path)).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        bad(e)
    })
}

/// `kestrel setup [--check]`. Returns the exit code.
pub fn run(args: &[String]) -> i32 {
    let check = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => false,
        ["--check"] => true,
        ["-h" | "--help"] => {
            println!("{}", HELP);
            return 0;
        }
        _ => {
            eprintln!("kestrel: use kestrel setup or kestrel setup --check. For a prompt that starts with setup: kestrel -- setup ...");
            return 1;
        }
    };
    let Some(path) = data_dir().map(|d| d.join(file::NAME)) else {
        eprintln!("kestrel: there is no data folder: HOME is not set");
        return 1;
    };
    let problem = super::problem();
    if let Some(e) = &problem {
        eprintln!("kestrel: {}", sanitize::clean(e));
    }
    let rows = rows(&Places::here(true));
    println!("{}", on_screen(&table(&rows)));
    let bad = problem.is_some() || rows.iter().any(|r| matches!(r.state, State::Broken(..)));
    let n = rows.iter().filter(|r| r.set().is_some()).count();
    if check || problem.is_some() || n == 0 {
        return i32::from(bad);
    }
    if agent::inside::is_inside() || !io::stdin().is_terminal() {
        println!("\nTo turn something on, run kestrel setup in a terminal of your own.");
        return i32::from(bad);
    }
    ask(&rows, n, path)
}

fn ask(rows: &[Row], n: usize, path: PathBuf) -> i32 {
    let which = loop {
        print!("\nTurn on: y for all, numbers such as {}, Enter for none: ", if n > 1 { "1 2" } else { "1" });
        let _ = io::stdout().flush();
        let mut line = String::new();
        match io::stdin().read_line(&mut line) {
            Ok(0) | Err(_) => break Vec::new(),
            Ok(_) => {}
        }
        match chosen(&line, n) {
            Some(w) => break w,
            None => println!("I did not understand that. The numbers go from 1 to {}.", n),
        }
    };
    if which.is_empty() {
        println!("Nothing was changed.");
        return 0;
    }
    let set = wanted(rows, &which);
    if let Err(e) = write(&path, &set) {
        eprintln!("kestrel: nothing was changed: {}", sanitize::clean(&e));
        return 1;
    }
    println!("\nWritten to {}:", path.display());
    set.iter().for_each(|(k, v)| println!("  {} = \"{}\"", k, v));
    println!("It counts from the next start of kestrel on. To turn something off, take out its line.");
    0
}

#[cfg(test)]
#[path = "setup_tests.rs"]
mod tests;
