//! The command line: help text, commands (`deep`, `dark`, `abl`, `models`, `watch`) and options, read into a `Config`.

use crate::engine::Model;
use crate::turn::{self, Config};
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
  kestrel deep           The same, with deep web research
  kestrel dark           Dark web research in the VM, abliterated Qwen, no laptop access
  kestrel abl            Abliterated Qwen in laptop mode
  kestrel models         List the models (also --models)
  kestrel watch          Digest of what is new in your feeds (kestrel watch --help)
A command counts only as the first word. For a prompt that starts with one: kestrel -- dark matter?

Options:
  --model NAME                      Another model, in every mode it fits; in a chat: /model NAME
  --profile plain|short|deep        How deep research goes
  --think auto|off|low|normal|high  How much Qwen thinks in laptop mode (default: auto)
  --no-computer-use                 Laptop mode without desktop windows (they are on by default)
  --low-ram                         Start Qwen with less RAM (no effect on llama-server models)
  --restart                         When another model runs already: stop it first
  --abliterated                     Abliterated Qwen in the VM; with --chat in laptop mode
  --net tor                         Dark web research in the VM with the chosen model

The dark web runs only in the VM, never in laptop mode.
Qwen starts by itself and stops when you leave. Test options: README.md";

/// `kestrel watch ARGS...`: the arguments for scripts/kestrel-watch, which reads them itself.
pub fn watch_args(args: &[String]) -> Option<&[String]> {
    args.split_first().filter(|(first, _)| *first == "watch").map(|(_, rest)| rest)
}

pub fn watch_command(root: &Path, args: &[String]) -> Command {
    let mut c = Command::new(root.join("scripts/kestrel-watch"));
    c.args(args);
    c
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
            "--computer-use" => asked.gui = Some(true),
            "--no-computer-use" => asked.gui = Some(false),
            "--start" => {} // old name: Qwen now always starts by itself
            "--restart" => cfg.restart = true,
            "--strict-confirm" => cfg.strict_confirm = true,
            "--dry-route" => cfg.dry_route = true,
            "--plain" => cfg.plain = true,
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

/// Options that contradict the command.
fn check_command(command: Option<&str>, cfg: &Config, asked: &Asked) -> Result<(), String> {
    match command {
        Some("dark") => {
            let bad = [(asked.chat, "--chat"), (asked.other_net, "--net internet or none"), (asked.gui == Some(true), "--computer-use")];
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

/// The model of the options; `cfg` has its mode already.
fn choose_model(command: Option<&str>, cfg: &mut Config, asked: &Asked, find: &dyn Fn(&str) -> Result<Model, String>) -> Result<(), String> {
    let m = match &asked.model {
        Some(name) => find(name)?,
        None if asked.abliterated => Model::abliterated_qwen(),
        None => Model::default(),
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
    parse_with(args, &engine::find_model)
}

fn parse_with(args: &[String], find: &dyn Fn(&str) -> Result<Model, String>) -> Result<Config, String> {
    // Only the very first argument can be a command; later the same word is part of the prompt.
    let command = args.first().map(String::as_str).filter(|a| matches!(*a, "deep" | "dark" | "abl" | "models"));
    let mut cfg = default_config();
    let mut asked = Asked::default();
    apply_command(command, &mut cfg, &mut asked);
    read_options(args, usize::from(command.is_some()), &mut cfg, &mut asked)?;
    if cfg.list_models {
        return match cfg.prompt.first() {
            Some(_) => Err("the list of models takes no other words. For a prompt that starts with models: kestrel -- models ...".into()),
            None => Ok(cfg),
        };
    }
    check_command(command, &cfg, &asked)?;
    // Laptop mode (bash, files, memory) and VM research never mix, whichever model runs.
    if asked.mode == Some(true) && cfg.force_net.as_deref() == Some("tor") {
        return Err(format!("{}; {}", turn::NO_DARK, if command.is_some() { "for the dark web use: kestrel dark" } else { "leave out --chat" }));
    }
    // The normal web needs no VM, however deep the research goes.
    let web = matches!(cfg.force_net.as_deref(), None | Some("internet"));
    cfg.chat = asked.mode.unwrap_or(!asked.abliterated && web && !cfg.dry_route);
    if cfg.chat {
        cfg.force_net = None;
    } else if asked.gui == Some(true) {
        return Err("--computer-use works in laptop mode only; leave out --net, --auto and --dry-route, and use --abliterated only with --chat".into());
    }
    cfg.gui_in_chat = asked.gui.unwrap_or_else(gui_available);
    cfg.computer_use = cfg.chat && cfg.gui_in_chat;
    choose_model(command, &mut cfg, &asked, find)?;
    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness;

    #[test]
    fn default_mode_by_model() {
        let a = |v: &[&str]| parse_args(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap();
        assert!(a(&[]).chat);
        assert!(!a(&["--abliterated"]).chat);
        assert!(!a(&["--auto"]).chat);
        assert!(!a(&["--force-net", "tor"]).chat && !a(&["--net", "tor"]).chat && !a(&["--net=none"]).chat);
        assert!(a(&["--net=internet"]).chat, "the normal web needs no VM");
        assert!(!a(&["--auto", "--net=internet"]).chat);
    }

    #[test]
    fn laptop_mode_is_a_choice_for_both_models_but_never_with_tor() {
        let p = |v: &[&str]| parse_args(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let c = p(&["--abliterated", "--chat"]).unwrap();
        assert!(c.chat && c.abliterated);
        for v in [["--chat", "--net", "tor"], ["--net", "tor", "--chat"], ["--chat", "--force-net", "tor"]] {
            assert!(p(&v).err().unwrap().contains("dark web"), "{:?}", v);
            assert!(p(&[&["--abliterated"], &v[..]].concat()).is_err(), "{:?}", v);
        }
    }

    fn parse(v: &[&str]) -> Result<Config, String> {
        parse_args(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn command_deep() {
        for v in [&["deep"][..], &["deep", "--profile", "deep"], &["deep", "--chat"], &["deep", "--net=internet"]] {
            let c = parse(v).unwrap();
            assert!(c.chat && !c.abliterated && c.profile.as_deref() == Some("deep") && c.force_net.is_none() && c.prompt.is_empty(), "{:?}", v);
        }
        let c = parse(&["deep", "--plain", "why", "--think", "high", "so"]).unwrap();
        assert!(c.plain && c.think.name() == "high" && c.prompt == ["why", "so"]);
        assert!(parse(&["deep", "--net", "tor"]).err().unwrap().contains("dark web"));
        for v in [&["deep", "--auto"][..], &["deep", "--auto", "--chat"], &["deep", "--profile=short"]] {
            assert!(parse(v).is_err(), "{:?}", v);
        }
    }

    #[test]
    fn command_dark_is_always_abliterated_in_the_vm() {
        for v in [&["dark", "q"][..], &["dark", "--net", "tor", "q"], &["dark", "q", "--auto"], &["dark", "--abliterated", "q"], &["dark", "--profile", "deep", "--low-ram", "q"]] {
            let c = parse(v).unwrap();
            assert!(c.abliterated && !c.chat && !c.computer_use && c.force_net.as_deref() == Some("tor") && c.prompt == ["q"], "{:?}", v);
        }
        for v in [
            &["--chat"][..], &["--chat", "--auto"], &["--auto", "--chat"], &["--net", "internet"], &["--net=none"], &["--force-net", "none"],
            &["--net", "none", "--net", "tor"], &["--computer-use"], &["q", "--computer-use"], &["--chat", "--computer-use"],
        ] {
            let e = parse(&[&["dark"], v].concat()).err().unwrap_or_else(|| panic!("{:?}", v));
            assert!(e.contains("kestrel dark"), "{}", e);
        }
    }

    #[test]
    fn command_abl_is_laptop_mode() {
        for v in [&["abl", "q"][..], &["abl", "--chat", "q"], &["--abliterated", "--chat", "q"], &["--chat", "q", "--abliterated"]] {
            let c = parse(v).unwrap();
            assert!(c.abliterated && c.chat && c.force_net.is_none() && c.profile.is_none() && c.prompt == ["q"], "{:?}", v);
        }
        assert!(parse(&["abl", "--net", "tor"]).err().unwrap().contains(turn::NO_DARK));
        assert!(parse(&["abl", "--auto"]).is_err());
    }

    #[test]
    fn commands_count_only_as_the_first_argument() {
        for v in [
            &["deep learning explained"][..], &["dark matter?"], &["watch this"], &["Dark"], &["--", "dark"], &["--", "watch"],
            &["--plain", "dark"], &["what", "is", "deep"], &["--think", "low", "abl"], &["--plain", "watch"],
        ] {
            let c = parse(v).unwrap();
            assert!(c.chat && !c.abliterated && c.profile.is_none() && !c.prompt.is_empty(), "{:?}", v);
        }
        assert_eq!(parse(&["--", "dark", "matter?", "--chat", "--"]).unwrap().prompt, ["dark", "matter?", "--chat", "--"]);
        let c = parse(&["dark", "--", "--chat"]).unwrap();
        assert!(!c.chat && c.prompt == ["--chat"]);
        assert!(parse(&["--"]).unwrap().prompt.is_empty() && parse(&["--unknown"]).is_err());
    }

    #[test]
    fn command_watch_gets_its_arguments_untouched() {
        let s = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let args = s(&["watch", "--dry-run", "--help", "--", "a b", "--net"]);
        let c = watch_command(Path::new("/repo"), watch_args(&args).unwrap());
        assert_eq!(c.get_program(), "/repo/scripts/kestrel-watch");
        assert!(c.get_args().eq(["--dry-run", "--help", "--", "a b", "--net"]));
        assert!(watch_args(&s(&["watch"])).unwrap().is_empty());
        for v in [&[][..], &["--plain", "watch"], &["--", "watch"], &["watch the news"]] {
            assert!(watch_args(&s(v)).is_none(), "{:?}", v);
        }
        assert!(find_repo_root().join("scripts/kestrel-watch").is_file());
    }

    /// scripts/kestrel-watch passes text from feeds this way, with nobody watching.
    #[test]
    fn the_call_of_kestrel_watch_has_no_tools_and_no_laptop() {
        for p in ["Summarise these items", "dark", "watch", "deep"] {
            let c = parse(&["--plain", "--auto", "--net", "none", p]).unwrap();
            assert!(c.plain && !c.chat && !c.abliterated && !c.computer_use && c.force_net.as_deref() == Some("none") && c.prompt == [p], "{}", p);
            let dec = harness::route_prompt(p, c.force_net.as_deref(), c.profile.as_deref(), &[], &mut |_, _, _, _| Ok(r#"{"route":"dark","needs_research":"tor"}"#.into())).unwrap();
            assert_eq!(dec.route, "direct");
        }
    }

    #[test]
    fn low_ram_and_computer_use() {
        assert!(!parse(&[]).unwrap().low_ram && !parse(&[]).unwrap().computer_use);
        for v in [&["--low-ram"][..], &["dark", "--low-ram"], &["--net", "tor", "--low-ram"], &["abl", "q", "--low-ram"]] {
            assert!(parse(v).unwrap().low_ram, "{:?}", v);
        }
        for v in [&["--computer-use"][..], &["deep", "--computer-use"], &["abl", "--computer-use"], &["--computer-use", "--abliterated", "--chat"], &["--chat", "--computer-use", "--abliterated"]] {
            let c = parse(v).unwrap();
            assert!(c.computer_use && c.chat, "{:?}", v);
        }
        for v in [&["--no-computer-use"][..], &["dark", "--no-computer-use"], &["--auto", "--no-computer-use"], &["--computer-use", "--no-computer-use"]] {
            let c = parse(v).unwrap();
            assert!(!c.computer_use && !c.gui_in_chat, "{:?}", v);
        }
        for v in [&["--net", "tor"][..], &["--net=none"], &["--auto"], &["--dry-route"], &["--abliterated"]] {
            for v in [[&["--computer-use"], v].concat(), [v, &["--computer-use"]].concat()] {
                assert!(parse(&v).err().unwrap().contains("laptop mode only"), "{:?}", v);
            }
        }
    }

    fn with_models(v: &[&str]) -> Result<Config, String> {
        let find = |n: &str| match n {
            "miro-abl" => Ok(Model { abliterated: true, ..model::testutil::llama(n) }),
            "tuned" => Ok(Model { name: n.into(), id: "id-tuned".into(), abliterated: true, ..Model::default() }),
            _ => model::testutil::find(n),
        };
        parse_with(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &find)
    }

    #[test]
    fn model_option() {
        let c = with_models(&[]).unwrap();
        assert!(c.engine == Model::default() && c.model == engine::DEFAULT_MODEL && c.compact_at == 0 && !c.no_model);
        for v in [&["--model", "miro", "q"][..], &["--model=miro", "q"], &["q", "--model", "miro"], &["deep", "q", "--model=miro"], &["--chat", "--model", "miro", "q"], &["--net=internet", "--model=miro", "q"], &["--computer-use", "--model=miro", "q"]] {
            let c = with_models(v).unwrap();
            assert!(c.chat && !c.abliterated && c.prompt == ["q"], "{:?}", v);
            assert_eq!((c.engine.name.as_str(), c.model.as_str(), c.compact_at), ("miro", "id-miro", 45_000));
        }
        assert_eq!(with_models(&["--model=miro", "--compact-at", "9000"]).unwrap().compact_at, 9000);
        assert_eq!(with_models(&["--compact-at", "9000"]).unwrap().compact_at, 9000);
        for v in [&["--model"][..], &["--model="], &["--model", "--plain"]] {
            assert!(with_models(v).err().unwrap().contains("kestrel models"), "{:?}", v);
        }
        assert!(with_models(&["--model", "nope"]).err().unwrap().contains("no model"));
        assert_eq!(with_models(&["--", "--model", "miro"]).unwrap().engine.name, "qwen");
    }

    #[test]
    fn model_and_mode() {
        // The option alone changes the model, not the mode.
        let c = with_models(&["--model", "abliterated"]).unwrap();
        assert!(c.chat && c.abliterated);
        for (v, name, chat) in [
            (&["abl"][..], "abliterated", true), (&["--abliterated"], "abliterated", false), (&["dark"], "abliterated", false),
            (&["abl", "--model=tuned"], "tuned", true), (&["dark", "--model", "tuned"], "tuned", false), (&["--abliterated", "--model=tuned"], "tuned", false),
            (&["dark", "--model", "abliterated"], "abliterated", false), (&["--net", "tor", "--model", "custom"], "custom", false), (&["--auto", "--model=custom"], "custom", false),
            (&["abl", "--model=miro-abl"], "miro-abl", true),
        ] {
            let c = with_models(v).unwrap();
            assert_eq!((c.engine.name.as_str(), c.chat, c.abliterated), (name, chat, name != "custom"), "{:?}", v);
        }
        for (v, why) in [
            (&["dark", "--model", "qwen"][..], "kestrel dark always uses an abliterated model"), (&["dark", "--model=miro"], "kestrel dark always"),
            (&["abl", "--model=qwen"], "kestrel abl always"), (&["--abliterated", "--chat", "--model=qwen"], "--abliterated always"), (&["--abliterated", "--model=miro"], "--abliterated always"),
            (&["--auto", "--model=miro"], "--model qwen"), (&["--net=none", "--model=miro"], "--model qwen"), (&["--dry-route", "--model=miro"], "laptop mode only"),
            (&["--auto", "--net=internet", "--model=miro"], "--model qwen"), (&["--net", "tor", "--model=miro"], "--model abliterated"),
            (&["dark", "--model=miro-abl"], "--model abliterated"), (&["--abliterated", "--model=miro-abl"], "--model abliterated"),
        ] {
            let e = with_models(v).err().unwrap_or_else(|| panic!("{:?}", v));
            assert!(e.contains(why), "{:?}: {}", v, e);
        }
    }

    #[test]
    fn models_are_listed() {
        for v in [&["models"][..], &["--models"], &["--plain", "--models"], &["dark", "--models"]] {
            assert!(parse(v).unwrap().list_models, "{:?}", v);
        }
        for v in [&["models", "of", "the", "atom"][..], &["--models", "x"]] {
            assert!(parse(v).err().unwrap().contains("kestrel -- models"), "{:?}", v);
        }
        for v in [&["--", "models"][..], &["--plain", "models"], &["models of the atom"]] {
            let c = parse(v).unwrap();
            assert!(!c.list_models && c.prompt.len() == 1, "{:?}", v);
        }
    }

    #[test]
    fn help_names_every_command_first() {
        let options = HELP.find("Options:").unwrap();
        for c in ["deep", "dark", "abl", "models", "watch"] {
            assert!(HELP.find(&format!("\n  kestrel {} ", c)).unwrap() < options, "{}", c);
        }
        assert!(HELP.contains("--low-ram") && HELP.contains("--no-computer-use") && HELP.lines().all(|l| l.chars().count() <= 100));
    }

    #[test]
    fn think_option() {
        let p = |v: &[&str]| parse_args(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        for v in [&["--think", "high"][..], &["--abliterated", "--chat", "--think=high"]] {
            assert_eq!(p(v).unwrap().think.name(), "high");
        }
        assert!(p(&["--think"]).is_err() && p(&["--think", "max"]).is_err() && p(&["--think="]).is_err());
    }

    #[test]
    fn deep_research_for_both_models() {
        let p = |v: &[&str]| parse_args(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        for v in [&["--profile", "deep"][..], &["--chat", "--profile=deep"], &["--abliterated", "--chat", "--profile=deep"]] {
            let c = p(v).unwrap();
            assert!(c.chat && c.profile.as_deref() == Some("deep"), "on the laptop: {:?}", v);
        }
        for v in [&["--net", "tor", "--profile", "deep"][..], &["--abliterated", "--profile=deep"]] {
            let c = p(v).unwrap();
            assert!(!c.chat && c.profile.as_deref() == Some("deep"), "in the VM: {:?}", v);
        }
    }
}
