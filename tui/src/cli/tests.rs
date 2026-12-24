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
        &["--plain", "dark"], &["what", "is", "deep"], &["--think", "low", "abl"], &["--plain", "watch"], &["schedule my week"], &["--", "schedule"],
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
fn scripts_get_their_arguments_untouched() {
    let s = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let root = Path::new("/repo");
    for word in ["watch", "schedule"] {
        let c = script_command(root, &s(&[word, "--dry-run", "--help", "--", "a b", "--net"])).unwrap();
        assert_eq!(c.get_program().to_str().unwrap(), format!("/repo/scripts/kestrel-{}", word));
        assert!(c.get_args().eq(["--dry-run", "--help", "--", "a b", "--net"]));
        assert_eq!(script_command(root, &s(&[word])).unwrap().get_args().count(), 0);
        for v in [&["--plain", word][..], &["--", word], &[&format!("{} the news", word)]] {
            assert!(script_command(root, &s(v)).is_none(), "{:?}", v);
        }
    }
    assert!(script_command(root, &[]).is_none());
    assert!(find_repo_root().join("scripts/kestrel-watch").is_file());
}

#[test]
fn tools_option() {
    assert_eq!(parse(&[]).unwrap().tools, ToolScope::Full);
    for (name, want) in [("full", ToolScope::Full), ("readonly", ToolScope::Readonly), ("web", ToolScope::Web), ("none", ToolScope::None)] {
        let joined = format!("--tools={}", name);
        for v in [&["--tools", name, "q"][..], &[&joined, "q"], &["q", "--chat", &joined], &["deep", "q", &joined], &["abl", &joined, "q"], &["--abliterated", "--chat", &joined, "q"], &["--net=internet", &joined, "q"]] {
            let c = parse(v).unwrap();
            assert!(c.chat && c.tools == want && !c.computer_use && !c.gui_in_chat && c.prompt == ["q"], "{:?}", v);
        }
    }
    for v in [&["--tools"][..], &["--tools="], &["--tools", "all"], &["--tools=Web"], &["--tools", "--plain"], &["--tools=web,none"], &["--tools=none", "--tools=x"]] {
        assert!(parse(v).err().unwrap().contains("full|readonly|web|none"), "{:?}", v);
    }
    assert_eq!(parse(&["--", "--tools", "none"]).unwrap().tools, ToolScope::Full, "part of the prompt");
}

#[test]
fn the_stricter_of_two_tools_options_wins() {
    let order = [("none", ToolScope::None), ("web", ToolScope::Web), ("readonly", ToolScope::Readonly), ("full", ToolScope::Full)];
    for (i, (a, _)) in order.iter().enumerate() {
        for (j, (b, _)) in order.iter().enumerate() {
            assert_eq!(parse(&["--tools", a, "--tools", b]).unwrap().tools, order[i.min(j)].1, "{} {}", a, b);
        }
    }
}

#[test]
fn tools_option_is_for_laptop_mode_only() {
    for scope in ["--tools=readonly", "--tools=web", "--tools=none", "--tools=full"] {
        for v in [
            &["--auto"][..], &["--auto", "--chat"], &["--net", "tor"], &["--net=none"], &["--net=none", "--chat"], &["--dry-route"], &["--dry-route", "--chat"],
            &["--abliterated"], &["--chat", "--net", "tor"], &["--auto", "--net=internet"],
        ] {
            for v in [[&[scope], v].concat(), [v, &[scope]].concat()] {
                assert!(parse(&v).is_err(), "{:?}", v);
            }
        }
        assert!(parse(&["dark", scope]).err().unwrap().contains("leave out --tools"));
        assert!(parse(&["abl", "--auto", scope]).is_err());
        let both = parse(&["--computer-use", scope]);
        assert_eq!(both.is_ok(), scope == "--tools=full", "{}", scope);
    }
    assert!(parse(&["--computer-use", "--tools=full", "--tools=web"]).is_err());
}

/// scripts/kestrel-schedule calls kestrel this way.
#[test]
fn the_call_of_kestrel_schedule_is_restricted() {
    for (name, want) in [("web", ToolScope::Web), ("readonly", ToolScope::Readonly), ("none", ToolScope::None)] {
        for p in ["schedule", "--tools full", "dark"] {
            let c = parse(&["--plain", "--chat", "--tools", name, "--profile", "short", "--low-ram", "--", p]).unwrap();
            assert!(c.plain && c.chat && c.low_ram && c.tools == want && !c.computer_use && !c.gui_in_chat && c.prompt == [p], "{} {}", name, p);
        }
    }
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
    parse_with(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &find, &|| Ok(Model::default()))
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
fn default_model_of_the_user() {
    let with = |v: &[&str], name: &'static str| parse_with(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &model::testutil::find, &|| model::testutil::find(name));
    for (v, name, want) in [
        (&["q"][..], "custom", "custom"), (&["deep", "q"], "miro", "miro"), (&["--auto", "q"], "custom", "custom"), (&["--auto", "q"], "miro", "qwen"), (&["--net=none", "q"], "miro", "qwen"),
        (&["dark", "q"], "custom", "abliterated"), (&["abl", "q"], "custom", "abliterated"), (&["--model", "qwen", "q"], "custom", "qwen"), (&["--check-engine"], "custom", "qwen"),
    ] {
        let c = with(v, name).unwrap();
        assert_eq!((c.engine.name.as_str(), c.abliterated), (want, want == "abliterated"), "{:?} {}", v, name);
    }
    assert!(with(&["q"], "nope").err().unwrap().contains("no model"));
    assert!(with(&["--model=qwen", "q"], "nope").is_ok() && with(&["dark", "q"], "nope").is_ok());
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
    for c in ["gui", "deep", "dark", "abl", "models", "watch", "schedule", "engine", "stop"] {
        assert!(HELP.find(&format!("\n  kestrel {} ", c)).unwrap() < options, "{}", c);
    }
    assert!(HELP.contains("--low-ram") && HELP.contains("--tools ") && HELP.contains("--no-computer-use") && HELP.lines().all(|l| l.chars().count() <= 100));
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

#[test]
fn command_gui_takes_the_options_of_the_screen() {
    let c = parse(&["gui"]).unwrap();
    assert!(c.gui && c.chat && !c.no_open && c.prompt.is_empty() && !parse(&[]).unwrap().gui);
    let c = parse(&["gui", "--net", "tor", "--no-open", "--low-ram"]).unwrap();
    assert!(c.gui && c.no_open && !c.chat && c.low_ram && c.force_net.as_deref() == Some("tor"));
    assert!(!parse(&["gui", "--auto"]).unwrap().chat);
    let c = with_models(&["gui", "--model", "miro", "--tools=web", "--profile", "deep", "--think=high"]).unwrap();
    assert!(c.gui && c.engine.name == "miro" && c.tools == ToolScope::Web && c.profile.as_deref() == Some("deep") && c.think.name() == "high");
    for (v, why) in [
        (&["gui", "hello"][..], "ask in the page"), (&["abl", "gui", "hello"], "ask in the page"), (&["gui", "gui"], "ask in the page"), (&["abl", "gui", "--net=tor"], "dark web"), (&["gui", "--", "x"], "ask in the page"), (&["gui", "--plain"], "--plain"),
        (&["--no-open"], "kestrel gui only"), (&["deep", "--no-open", "q"], "kestrel gui only"), (&["gui", "--auto", "--tools=web"], "laptop mode only"), (&["gui", "--chat", "--net=tor"], "dark web"),
    ] {
        assert!(with_models(v).err().unwrap_or_else(|| panic!("{:?}", v)).contains(why), "{:?}", v);
    }
    for (a, b) in [(["abl", "gui"], ["gui", "abl"]), (["dark", "gui"], ["gui", "dark"]), (["deep", "gui"], ["gui", "deep"])] {
        let (one, two, alone) = (parse(&a).unwrap(), parse(&b).unwrap(), parse(&a[..1]).unwrap());
        assert!(one.gui && two.gui && !alone.gui && one.prompt.is_empty() && two.prompt.is_empty(), "{:?}", a);
        for c in [&one, &two] {
            assert_eq!((c.chat, &c.force_net, &c.engine.name, &c.profile), (alone.chat, &alone.force_net, &alone.engine.name, &alone.profile), "{:?}", a);
        }
    }
    for v in [&["--", "gui"][..], &["gui toolkits compared"], &["--think=low", "gui"]] {
        let c = parse(v).unwrap();
        assert!(!c.gui && c.prompt.len() == 1, "{:?}", v);
    }
}

#[test]
fn keep_takes_a_time_and_is_off_by_itself() {
    use std::time::Duration;
    assert_eq!(parse(&[]).unwrap().keep, None, "the setting decides");
    assert_eq!(parse(&["--keep", "30m"]).unwrap().keep, Some(Some(Duration::from_secs(1800))));
    assert_eq!(parse(&["gui", "--keep=2h"]).unwrap().keep, Some(Some(Duration::from_secs(7200))));
    assert_eq!(parse(&["--keep", "off"]).unwrap().keep, Some(None));
    for v in [&["--keep"][..], &["--keep", "for ever"], &["--keep", "13h"], &["--keep=0m"]] {
        assert!(parse(v).is_err(), "{:?}", v);
    }
}
