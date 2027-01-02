//! The command line: help text, commands (`gui`, `deep`, `dark`, `abl`, `models`, `watch`, `schedule`) and options (`setup` is in `settings/setup.rs`), read into a `Config`.

use crate::engine::Model;
use crate::turn::{self, Config, ToolScope};
use crate::{engine, model, think};
use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn find_repo_root() -> PathBuf {
    if let Ok(exe) = env::current_exe() {
        for anc in exe.ancestors() {
            if anc.join("bin").join("cachy-research").is_file() {
                return anc.to_path_buf();
            }
        }
    }
    env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

const HELP: &str = "\
kestrel: local Qwen on this laptop, or in a VM for the dark web

Usage: kestrel [COMMAND] [OPTIONS] [PROMPT...]

Every day:
  kestrel                Laptop mode: full access to this laptop and the web
  kestrel gui            Laptop mode in a browser page, with a panel for what Qwen makes
  kestrel deep           The same, with deep web research
  kestrel dark           Dark web research in the VM, abliterated Qwen, no laptop access
  kestrel abl            Abliterated Qwen in laptop mode; the dark web from there: /mode dark
  kestrel abl gui        That in the browser page; also: kestrel dark gui, kestrel deep gui
  kestrel models         List the models (also --models)
  kestrel watch          Digest of what is new in your feeds (kestrel watch --help)
  kestrel schedule       Tasks that Qwen runs by itself at set times (kestrel schedule --help)
  kestrel engine         Only the engine, for other programs (--model NAME, --abliterated)
  kestrel stop           Stop an engine that kestrel engine started, or that --keep has kept
  kestrel setup          Finds the optional parts, and turns on what you say yes to
  kestrel trust <file>   Trusts a repo-local .kestrel/hooks.json or .modulator/pack.json (--list, --remove)
  kestrel talk           Global-hotkey native mic: speaks to the running kestrel gui from any window
A command counts only as the first word. For a prompt that starts with one: kestrel -- dark matter?

Options:
  --model NAME                      Another model, in every mode it fits; in a chat: /model NAME
                                    (the usual one: default = \"NAME\" in models.toml)
  --profile plain|short|deep        How deep research goes
  --think auto|off|low|normal|high  How much Qwen thinks in laptop mode (default: auto)
  --no-computer-use                 Laptop mode without desktop windows (they are on by default)
  --tools full|readonly|web|none    Limit laptop mode; readonly = web and reading files
  --no-open                         With kestrel gui: only print the address of the page
  --low-ram                         Start Qwen with less RAM (no effect on llama-server models)
  --keep 30m                        The model stays loaded for so long after you leave, and holds
                                    15 GB of RAM; not on battery or if RAM is low (default: off)
  --restart                         When another model runs already: stop it first
  --abliterated                     Abliterated Qwen in the VM; with --chat in laptop mode
  --net tor                         Dark web research in the VM with the chosen model

The dark web runs only in the VM, never in laptop mode.
Qwen starts by itself and stops when you leave (but see --keep). Test options: README.md";

/// `kestrel watch ARGS...` and `kestrel schedule ARGS...`: the script with these arguments, which it reads itself.
pub fn script_command(root: &Path, args: &[String]) -> Option<Command> {
    let (first, rest) = args.split_first()?;
    let script = match first.as_str() {
        "watch" => "scripts/kestrel-watch",
        "schedule" => "scripts/kestrel-schedule",
        _ => return None,
    };
    let mut c = Command::new(root.join(script));
    c.args(rest);
    Some(c)
}

/// The value of --tools. Anything unknown is an error, never a wider scope.
fn parse_tools(v: Option<&str>) -> Result<ToolScope, String> {
    match v {
        Some("full") => Ok(ToolScope::Full),
        Some("readonly") => Ok(ToolScope::Readonly),
        Some("web") => Ok(ToolScope::Web),
        Some("none") => Ok(ToolScope::None),
        _ => Err("--tools needs full|readonly|web|none".into()),
    }
}

/// Of two --tools the one that allows less, so a later one cannot lift a limit.
fn stricter(a: ToolScope, b: ToolScope) -> ToolScope {
    let allows = |t| match t {
        ToolScope::None => 0,
        ToolScope::Web => 1,
        ToolScope::Readonly => 2,
        ToolScope::Full => 3,
    };
    if allows(b) < allows(a) { b } else { a }
}

/// What the options asked for, to check it against the command.
#[derive(Default)]
struct Asked {
    chat: bool,
    auto: bool,
    other_net: bool,
    abliterated: bool,
    model: Option<String>,
    mode: Option<bool>, // Some(true)=--chat, Some(false)=--auto
    gui: Option<bool>,  // --computer-use, --no-computer-use
    tools: Option<ToolScope>,
}

/// Is computer use on without being asked for? Only where it can work.
fn gui_available() -> bool {
    let set = |k: &str| env::var_os(k).is_some_and(|v| !v.is_empty());
    !cfg!(test) && (set("WAYLAND_DISPLAY") || set("DISPLAY")) && crate::mcp::gui_installed()
}

fn default_config() -> Config {
    Config {
        abliterated: false,
        chat: false,
        restart: false,
        strict_confirm: false,
        dry_route: false,
        plain: false,
        use_minicheck: true,
        check_engine: false,
        list_models: false,
        profile: None,
        think: Default::default(),
        project: String::new(),
        skills: Default::default(),
        force_net: None,
        prompt: Vec::new(),
        port: engine::DEFAULT_PORT,
        engine: Model::default(),
        no_model: false,
        model: String::new(),
        repo_root: find_repo_root(),
        memory: None,
        compact_at: 0,
        asked_compact_at: 0,
        computer_use: false,
        gui_in_chat: false,
        low_ram: false,
        keep: None,
        tools: Default::default(),
        cwd: None,
        past: Default::default(),
        gui: false,
        no_open: false,
        goal: None,
        sure: None,
        terminals: None,
        trial: None,
    }
}

/// Presets of a command; returns the mode it runs in.
fn apply_command(command: Option<&str>, cfg: &mut Config, asked: &mut Asked) {
    asked.mode = match command {
        Some("deep") => {
            cfg.profile = Some("deep".into());
            Some(true)
        }
        Some("abl") => {
            asked.abliterated = true;
            Some(true)
        }
        Some("models") => {
            cfg.list_models = true;
            None
        }
        Some(_) => {
            asked.abliterated = true;
            cfg.force_net = Some("tor".into());
            Some(false)
        }
        None => None,
    };
}

/// Options and prompt words from `args[i]` on.
fn read_options(args: &[String], mut i: usize, cfg: &mut Config, asked: &mut Asked) -> Result<(), String> {
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!("{}", HELP);
                std::process::exit(0);
            }
            "--abliterated" => asked.abliterated = true,
            "--models" => cfg.list_models = true,
            s if s == "--model" || s.starts_with("--model=") => {
                let v = s.strip_prefix("--model=").or_else(|| {
                    i += 1;
                    args.get(i).map(String::as_str)
                });
                asked.model = Some(v.filter(|v| !v.is_empty() && !v.starts_with('-')).ok_or("--model needs a name; kestrel models lists them")?.to_string());
            }
            "--" => {
                cfg.prompt.extend_from_slice(&args[i + 1..]);
                break;
            }
            "--chat" => {
                asked.mode = Some(true);
                asked.chat = true;
            }
            "--auto" => {
                asked.mode = Some(false);
                asked.auto = true;
            }
            "--low-ram" => cfg.low_ram = true,
            s if s == "--keep" || s.starts_with("--keep=") => {
                let v = s.strip_prefix("--keep=").or_else(|| {
                    i += 1;
                    args.get(i).map(String::as_str)
                });
                cfg.keep = Some(engine::keep_time(v.ok_or("--keep needs a time such as 30m, or off")?)?);
            }
            "--computer-use" => asked.gui = Some(true),
            "--no-computer-use" => asked.gui = Some(false),
            "--start" => {} // old name: Qwen now always starts by itself
            "--restart" => cfg.restart = true,
            "--strict-confirm" => cfg.strict_confirm = true,
            "--dry-route" => cfg.dry_route = true,
            "--plain" => cfg.plain = true,
            "--no-open" => cfg.no_open = true,
            "--no-minicheck" => cfg.use_minicheck = false,
            "--check-engine" => {
                cfg.check_engine = true;
                if let Some(next) = args.get(i + 1) {
                    if let Ok(p) = next.parse::<u16>() {
                        cfg.port = p;
                        i += 1;
                    }
                }
            }
            s if s.starts_with("--check-engine=") => {
                cfg.check_engine = true;
                let v = &s["--check-engine=".len()..];
                cfg.port = v
                    .parse::<u16>()
                    .map_err(|_| format!("invalid --check-engine port: {}", v))?;
            }
            "--profile" => {
                i += 1;
                let v = args.get(i).ok_or("--profile needs plain|short|deep")?;
                if !matches!(v.as_str(), "plain" | "short" | "deep") {
                    return Err(format!("invalid --profile: {}", v));
                }
                cfg.profile = Some(v.clone());
            }
            s if s == "--think" || s.starts_with("--think=") => {
                let v = s.strip_prefix("--think=").or_else(|| {
                    i += 1;
                    args.get(i).map(String::as_str)
                });
                cfg.think = v.and_then(think::Think::parse).ok_or("--think needs auto|off|low|normal|high")?;
            }
            s if s == "--tools" || s.starts_with("--tools=") => {
                let v = s.strip_prefix("--tools=").or_else(|| {
                    i += 1;
                    args.get(i).map(String::as_str)
                });
                let t = parse_tools(v)?;
                asked.tools = Some(asked.tools.map_or(t, |old| stricter(old, t)));
            }
            "--compact-at" => {
                i += 1;
                cfg.asked_compact_at = args.get(i).and_then(|v| v.parse().ok()).ok_or("--compact-at needs a number of tokens")?;
            }
            s if s.starts_with("--profile=") => {
                let v = &s["--profile=".len()..];
                if !matches!(v, "plain" | "short" | "deep") {
                    return Err(format!("invalid --profile: {}", v));
                }
                cfg.profile = Some(v.to_string());
            }
            "--net" | "--force-net" => {
                i += 1;
                let v = args.get(i).ok_or("--net needs tor|internet|none")?;
                if !matches!(v.as_str(), "tor" | "internet" | "none") {
                    return Err(format!("invalid --net: {} (use tor, internet or none)", v));
                }
                asked.other_net |= v != "tor";
                cfg.force_net = Some(v.clone());
            }
            s if s.starts_with("--net=") || s.starts_with("--force-net=") => {
                let v = s.split_once('=').unwrap().1;
                if !matches!(v, "tor" | "internet" | "none") {
                    return Err(format!("invalid --net: {} (use tor, internet or none)", v));
                }
                asked.other_net |= v != "tor";
                cfg.force_net = Some(v.to_string());
            }
            s if s.starts_with('-') => return Err(format!("unknown option: {}", s)),
            s => cfg.prompt.push(s.to_string()),
        }
        i += 1;
    }
    Ok(())
}

/// The page is for a chat, so it takes no question here.
fn check_gui(cfg: &Config) -> Result<(), String> {
    match (cfg.gui, cfg.prompt.first()) {
        (true, Some(_)) => Err("kestrel gui takes no other words; ask in the page. For a prompt that starts with gui: kestrel -- gui ...".into()),
        (true, _) if cfg.plain => Err("--plain is for the terminal; leave it out with kestrel gui".into()),
        (false, _) if cfg.no_open => Err("--no-open works with kestrel gui only".into()),
        _ => Ok(()),
    }
}

/// Options that contradict the command.
fn check_command(command: Option<&str>, cfg: &Config, asked: &Asked) -> Result<(), String> {
    match command {
        Some("dark") => {
            let bad = [(asked.chat, "--chat"), (asked.other_net, "--net internet or none"), (asked.gui == Some(true), "--computer-use"), (asked.tools.is_some(), "--tools")];
            if let Some((_, o)) = bad.iter().find(|b| b.0) {
                return Err(format!("kestrel dark is dark web research in the VM, without laptop access; leave out {}", o));
            }
        }
        Some(c) if asked.auto => return Err(format!("kestrel {} runs in laptop mode; leave out --auto", c)),
        Some("deep") if cfg.profile.as_deref() != Some("deep") => return Err("kestrel deep always uses the profile deep; leave out --profile".into()),
        _ => {}
    }
    Ok(())
}

/// --tools limits laptop mode. With an option of the other modes it is refused, also when a later --chat would win: who
/// asks for a limit must not get another mode than expected.
fn check_tools(cfg: &Config, asked: &Asked) -> Result<(), String> {
    let Some(tools) = asked.tools else { return Ok(()) };
    let web = matches!(cfg.force_net.as_deref(), None | Some("internet"));
    if !cfg.chat || asked.auto || !web || cfg.dry_route {
        return Err("--tools works in laptop mode only; leave out --auto, --dry-route and --net tor or none, and use --abliterated only with --chat".into());
    }
    if tools != ToolScope::Full && asked.gui == Some(true) {
        return Err("--computer-use needs all tools; leave it out, or leave out --tools".into());
    }
    Ok(())
}

/// The model of the options; `cfg` has its mode already.
fn choose_model(command: Option<&str>, cfg: &mut Config, asked: &Asked, find: &dyn Fn(&str) -> Result<Model, String>, default: &dyn Fn() -> Result<Model, String>) -> Result<(), String> {
    let m = match &asked.model {
        Some(name) => find(name)?,
        None if asked.abliterated => Model::abliterated_qwen(),
        // --check-engine without --model takes any safe Strata, whatever the user's default is.
        None if cfg.check_engine => Model::default(),
        // A default that does not fit the VM must not close its modes.
        None => Some(default()?).filter(|m| cfg.chat || !m.is_llama_server()).unwrap_or_default(),
    };
    if asked.abliterated && !m.abliterated {
        let who = command.map_or("--abliterated".into(), |c| format!("kestrel {}", c));
        return Err(format!("{} always uses an abliterated model, and {} is not one. Leave out --model, or take one that kestrel models marks as abliterated", who, m.name));
    }
    if m.is_llama_server() && !cfg.chat {
        let vm = command.map_or("--abliterated, --auto, --net and --dry-route".into(), |c| format!("the command {}", c));
        let other = if asked.abliterated { "abliterated" } else { model::vm_model(cfg) };
        return Err(format!("{}. Leave out {}, or use --model {}", model::laptop_only(&m), vm, other));
    }
    cfg.model = env::var("ASK_MODEL").unwrap_or_else(|_| m.id.clone());
    cfg.abliterated = m.abliterated;
    cfg.compact_at = model::compact_at(&m, cfg.asked_compact_at);
    cfg.engine = m;
    Ok(())
}

pub fn parse_args(args: &[String]) -> Result<Config, String> {
    parse_with(args, &engine::find_model, &engine::default_model)
}

fn parse_with(args: &[String], find: &dyn Fn(&str) -> Result<Model, String>, default: &dyn Fn() -> Result<Model, String>) -> Result<Config, String> {
    // Only the very first argument can be a command; later the same word is part of the prompt.
    let word = |i: usize| args.get(i).map(String::as_str);
    let mode = |i: usize| word(i).filter(|a| matches!(*a, "deep" | "dark" | "abl"));
    // `gui` is no mode: the page takes every option that the screen takes, and stands before or after a mode.
    let (command, gui) = match (word(0), word(1)) {
        (Some("models"), _) => (Some("models"), false),
        (Some("gui"), _) => (mode(1), true),
        (_, second) => (mode(0), mode(0).is_some() && second == Some("gui")),
    };
    let mut cfg = Config { gui, ..default_config() };
    let mut asked = Asked::default();
    apply_command(command, &mut cfg, &mut asked);
    read_options(args, usize::from(command.is_some()) + usize::from(gui), &mut cfg, &mut asked)?;
    if cfg.list_models {
        return match cfg.prompt.first() {
            Some(_) => Err("the list of models takes no other words. For a prompt that starts with models: kestrel -- models ...".into()),
            None => Ok(cfg),
        };
    }
    check_gui(&cfg)?;
    check_command(command, &cfg, &asked)?;
    // Laptop mode (bash, files, memory) and VM research never mix, whichever model runs.
    if asked.mode == Some(true) && cfg.force_net.as_deref() == Some("tor") {
        return Err(format!("{}; {}", turn::NO_DARK, if command.is_some() { "for the dark web use: kestrel dark" } else { "leave out --chat" }));
    }
    // The normal web needs no VM, however deep the research goes.
    let web = matches!(cfg.force_net.as_deref(), None | Some("internet"));
    cfg.chat = asked.mode.unwrap_or(!asked.abliterated && web && !cfg.dry_route);
    check_tools(&cfg, &asked)?;
    cfg.tools = asked.tools.unwrap_or_default();
    if cfg.chat {
        cfg.force_net = None;
    } else if asked.gui == Some(true) {
        return Err("--computer-use works in laptop mode only; leave out --net, --auto and --dry-route, and use --abliterated only with --chat".into());
    }
    // gui_in_chat too: /mode chat turns computer use on again from it.
    cfg.gui_in_chat = cfg.tools == ToolScope::Full && asked.gui.unwrap_or_else(gui_available);
    cfg.computer_use = cfg.chat && cfg.gui_in_chat;
    choose_model(command, &mut cfg, &asked, find, default)?;
    Ok(cfg)
}

#[cfg(test)]
mod tests;
