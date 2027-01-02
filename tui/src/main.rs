//! kestrel: local Qwen agent TUI for cachyos-replica.
//!
//! - `cli.rs`: commands and options; `plain.rs`: plain and pipe mode
//! - `engine/`: `/proc` engine gate (`vm/relay/engine_gate.py` rules), loopback streaming Qwen client, model servers
//! - `model.rs`: the list of models, which one fits which mode, switching
//! - `turn/`: one turn (route → optional research VM + gate → streamed answer) reported as `TurnEvent`s
//! - `harness/`: router prompt, dossier loader, citation synthesis, `cachy-research` runner
//! - `goal/`: `/goal`, an objective that Qwen works on in rounds
//! - `gui/`: `kestrel gui`, the same chat in a browser page
//! - `skills/`: skills (instructions for special tasks) and packs (the user's notes for a subject)
//! - `learn/`: `/learn`, rules from failures that pass a test
//! - `voice/`: speech to text with whisper.cpp
//! - `ui/`: ratatui screen (`app/` state, `view.rs` layout); `markdown.rs`; `sanitize.rs`
//!
//! Invokes `bin/cachy-research` ONLY when a quarantined web/dark search VM actually needs to boot.

mod cli;
mod clipboard;
mod engine;
mod handoff;
mod harness;
mod highlight;
mod syntax;
mod json;
mod learn;
mod markdown;
mod opener;
mod mcp;
mod memory;
mod model;
mod compact;
mod sanitize;
mod skills;
mod cite;
mod files;
mod goal;
mod footprint;
mod pdf;
mod plain;
mod project;
mod schedule;
mod settings;
mod think;
mod trash;
mod undo;
mod vision;
mod voice;
mod turn;
mod agent;
mod attach;
mod web;
mod ui;
mod gui;
#[cfg(test)]
mod probe;

use std::env;
use std::io::{self, IsTerminal, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::Duration;
use turn::Config;

static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);
const SIGTERM: i32 = 15;
const SIGHUP: i32 = 1;
const SIGINT: i32 = 2;

extern "C" fn on_stop_signal(_sig: i32) {
    STOP_REQUESTED.store(true, Ordering::SeqCst);
}

extern "C" {
    fn signal(signum: i32, handler: extern "C" fn(i32)) -> usize;
}

/// Like eprintln!, which panics when the terminal window is closed; the clean-up must go on then.
fn note(text: &str) {
    let _ = writeln!(io::stderr(), "kestrel: {}", text);
}

/// `--check-engine`: only say whether the engine on `port` is safe to use. A llama-server only counts when --model names
/// one, or with CACHY_ALLOW_LLAMA_SERVER=1 and no --model.
fn check_engine(port: u16, model: &engine::Model) -> ! {
    let res = if *model == engine::Model::default() { engine::verify_port(port) } else { engine::verify_port_for(port, model) };
    match res {
        Ok(()) => {
            println!("OK 127.0.0.1:{}", port);
            std::process::exit(0);
        }
        Err(why) => {
            eprintln!("FAIL 127.0.0.1:{}: {}", port, why);
            std::process::exit(1);
        }
    }
}

/// This kestrel's share in the engine. Without a screen or page it uses the running Qwen or starts it now, and ends kestrel
/// when there is none to use.
fn attach_engine(cfg: &Config) -> engine::EngineUse {
    let mut qwen = engine::EngineUse::new(cfg.port, engine::qwen_dir(), env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from));
    if cfg.gui || is_screen(cfg) {
        return qwen; // the screen is there at once, and the model starts behind it (ui/work.rs)
    }
    let init_res = qwen.attach(&cfg.engine, cfg.low_ram, cfg.restart, model::start_limit(&cfg.engine), &STOP_REQUESTED, &mut |s| {
        note(s);
    });
    if let Err(why) = init_res {
        note(&format!("model on 127.0.0.1:{} not usable ({})", cfg.port, why));
        qwen.finish(None, &mut note);
        std::process::exit(1);
    }
    qwen
}

/// Memory folder and project notes.
fn load_session_data(cfg: &mut Config) {
    // Only laptop mode uses it (Config::mem).
    let data = env::var_os("XDG_DATA_HOME").map(PathBuf::from).or(env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
    if let Some(d) = data {
        cfg.memory = Some(memory::Memory::open(d.join("kestrel")));
    }
    cfg.load_project();
}

/// How long the model stays loaded afterwards. The setting counts for a chat; a single question or a scheduled run keeps the
/// model only with --keep.
fn keep(cfg: &Config) -> Option<Duration> {
    let saved = || settings::text("KESTREL_KEEP").filter(|_| cfg.gui || is_screen(cfg));
    cfg.keep.unwrap_or_else(|| {
        engine::keep_time(&saved()?).unwrap_or_else(|e| {
            note(&format!("KESTREL_KEEP: {}", e));
            None
        })
    })
}

/// Does this start show the full screen?
fn is_screen(cfg: &Config) -> bool {
    !cfg.gui && cfg.prompt.is_empty() && !cfg.plain && io::stdin().is_terminal() && io::stdout().is_terminal()
}

/// The browser page, one prompt, the full screen, or plain mode. Returns the exit code.
fn run(cfg: Config, qwen: &Mutex<engine::EngineUse>) -> i32 {
    if cfg.gui {
        let open = !cfg.no_open;
        return match gui::run(cfg, qwen, &STOP_REQUESTED, open) {
            Ok(()) => 0,
            Err(e) => {
                note(&format!("the page could not start: {}", e));
                1
            }
        };
    }
    if !cfg.prompt.is_empty() {
        plain::run_prompt(&cfg, &STOP_REQUESTED)
    } else if is_screen(&cfg) {
        match ui::run(cfg, qwen, &STOP_REQUESTED) {
            Ok(()) => 0,
            Err(e) => {
                note(&format!("TUI error: {}", e));
                1
            }
        }
    } else {
        plain::run_lines(cfg, qwen, &STOP_REQUESTED)
    }
}

/// Stop all that this kestrel started. process::exit in main skips Drop. The order matters: Qwen goes last.
fn clean_up(qwen: engine::EngineUse, keep: Option<Duration>) {
    turn::stop_mcp();
    agent::lsp::stop();
    opener::close();
    if web::SEARX_STARTED.load(Ordering::SeqCst) {
        note("stopping the search engine we started...");
        web::searxng_host(&cli::find_repo_root(), "stop");
    }
    harness::stop_search_vm(&cli::find_repo_root());
    qwen.finish(keep, &mut note);
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    // before the signals are caught: Ctrl-C must end its question
    if args.first().is_some_and(|a| a == "setup") {
        std::process::exit(settings::setup::run(&args[1..]));
    }
    if args.first().is_some_and(|a| a == "trust") {
        std::process::exit(turn::trust_cli(&args[1..]));
    }
    if args.first().is_some_and(|a| a == "talk") {
        std::process::exit(voice::talk::run(&args[1..]));
    }
    unsafe {
        signal(SIGTERM, on_stop_signal);
        signal(SIGHUP, on_stop_signal);
        signal(SIGINT, on_stop_signal);
    }
    if engine::keeper(&args, &STOP_REQUESTED).is_some() {
        return;
    }
    if let Some(mut c) = cli::script_command(&cli::find_repo_root(), &args) {
        let e = c.exec(); // comes back only when it failed
        note(&format!("cannot run {}: {}", c.get_program().to_string_lossy(), e));
        std::process::exit(1);
    }
    if let Some(by_hand) = engine::by_hand(&args, &|n| n.map_or_else(engine::default_model, engine::find_model)) {
        let e = by_hand.map_or_else(|e| e, |mut c| format!("cannot start the launcher of the engine: {}", c.exec()));
        note(&sanitize::clean(&e));
        std::process::exit(1);
    }
    let mut cfg = match cli::parse_args(&args) {
        Ok(c) => c,
        Err(e) => {
            note(&sanitize::clean(&e));
            std::process::exit(1);
        }
    };
    if cfg.check_engine {
        check_engine(cfg.port, &cfg.engine);
    }
    if cfg.list_models {
        let default = engine::default_model().map_or_else(|e| format!("Problem with {}", e), |m| format!("Default: {}", m.name));
        println!("{}\n{}\nUse one: kestrel --model NAME, or /model NAME in a chat.", model::list(&engine::models(), &engine::skipped_models(), None), sanitize::clean(&default));
        std::process::exit(0);
    }
    if (cfg.gui || is_screen(&cfg)) && agent::inside::is_inside() {
        note(agent::inside::WHY);
        std::process::exit(1);
    }
    let qwen = Mutex::new(attach_engine(&cfg)); // /model switches it on another thread
    load_session_data(&mut cfg);
    let keep = keep(&cfg);
    LazyLock::force(&opener::OPENER); // the session starts now
    let exit_code = run(cfg, &qwen);
    agent::clean_up();
    clean_up(qwen.into_inner().unwrap_or_else(PoisonError::into_inner), keep);
    std::process::exit(if STOP_REQUESTED.load(Ordering::SeqCst) { 130 } else { exit_code });
}

// The parts of json.rs and engine/ that every mode relies on.
#[cfg(test)]
mod tests {
    use super::turn::ToolScope;
    use super::*;

    #[test]
    fn project_notes_only_for_runs_that_may_read_files() {
        for (tools, want) in [(ToolScope::Full, true), (ToolScope::Readonly, true), (ToolScope::Web, false), (ToolScope::None, false)] {
            assert_eq!(Config { chat: true, tools, ..Default::default() }.wants_project(), want, "{:?}", tools);
            assert!(!Config { tools, ..Default::default() }.wants_project());
        }
    }

    #[test]
    fn json_nested_and_unicode() {
        let v = json::parse(r#"{"a":1,"b":true,"c":"hi \u2713","d":[null,{"x":"y\"z"}]}"#).unwrap();
        assert_eq!(v.get("a").and_then(|x| x.as_u64()), Some(1));
        assert_eq!(v.get("b").and_then(|x| x.as_bool()), Some(true));
        assert_eq!(v.get_str("c"), Some("hi \u{2713}"));
        let d = v.get("d").unwrap().as_arr().unwrap();
        assert_eq!(d[1].get_str("x"), Some("y\"z"));
        let embedded = json::parse_first_object("prose {\"route\":\"dark\"} trailing").unwrap();
        assert_eq!(embedded.get_str("route"), Some("dark"));
    }

    #[test]
    fn chunked_http_decode() {
        let body = "5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        assert_eq!(engine::decode_chunked(body), "hello world");
    }

    #[test]
    fn json_surrogate_and_strict_numbers() {
        assert!(json::parse(r#""\uD800\u0041""#).is_ok());
        assert!(json::parse("01").is_err());
        assert!(json::parse("1e999").is_err());
        assert!(json::parse(r#""bad\x""#).is_err());
        assert_eq!(json::parse("1.9").unwrap().as_u64(), None);
        assert_eq!(json::parse("42").unwrap().as_u64(), Some(42));
    }

    #[test]
    fn chunked_utf8_split_across_chunks() {
        let cjk = "a\u{2713}".as_bytes();
        let mut raw = Vec::new();
        raw.extend_from_slice(b"2\r\n");
        raw.extend_from_slice(&cjk[..2]);
        raw.extend_from_slice(b"\r\n2\r\n");
        raw.extend_from_slice(&cjk[2..]);
        raw.extend_from_slice(b"\r\n0\r\n\r\n");
        assert_eq!(engine::decode_chunked_bytes(&raw).unwrap(), cjk);
    }

    #[test]
    fn engine_gate_fails_cleanly_on_unused_port() {
        let err = engine::verify_port(59997).unwrap_err();
        assert!(err.contains("nothing"));
    }
}
