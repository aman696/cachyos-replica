use super::packs;
use super::*;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};

fn data(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("kestrel-skills-{}-{}", tag, std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(d.join("skills")).unwrap();
    d.canonicalize().unwrap()
}

fn put(data: &Path, at: &str, text: &str) {
    let f = data.join("skills").join(at);
    fs::create_dir_all(f.parent().unwrap()).unwrap();
    fs::write(f, text).unwrap();
}

fn skill(data: &Path, at: &str, name: &str) {
    put(data, &format!("{}/SKILL.md", at), &format!("---\nname: {}\ndescription: About {}.\n---\n# {}\nStep one.\nSee [more](references/more.md).\n", name, name, name));
}

fn states(data: &Path) -> Vec<(String, State)> {
    list(data).skills.into_iter().map(|(s, st)| (s.name, st)).collect()
}

fn state(data: &Path, name: &str) -> State {
    states(data).into_iter().find(|s| s.0 == name).unwrap().1
}

fn open(c: &InChat, data: &Path, args: &str) -> String {
    c.run(data, &ToolCall { id: "c".into(), name: TOOL.into(), arguments: args.into() }).1
}

#[test]
fn skills_are_found_also_inside_a_repository() {
    let d = data("find");
    skill(&d, "one", "one");
    skill(&d, "repo/skills/two", "two");
    skill(&d, "repo/.agents/skills/three", "three");
    skill(&d, "repo/.claude/skills/four", "four");
    skill(&d, "repo/plugins/p/skills/five", "five");
    for hidden in ["repo/.cursor/skills/x1", "repo/node_modules/x2", "repo/a/b/c/d/e/x3", ".git/x4", "one/inner/x5"] {
        skill(&d, hidden, "hidden");
    }
    let l = list(&d);
    assert_eq!(l.skills.iter().map(|s| s.0.name.as_str()).collect::<Vec<_>>(), ["five", "four", "one", "three", "two"]);
    assert!(l.broken.is_empty() && l.problem.is_none(), "{:?}", l.broken);
    assert_eq!(l.skills[3].0.source, "repo/.agents/skills/three");
    assert!(list(&d.join("none")).skills.is_empty());
}

#[test]
fn broken_ones_are_named_and_break_nothing() {
    let d = data("broken");
    skill(&d, "good", "good");
    skill(&d, "same", "GOOD");
    put(&d, "nohead/SKILL.md", "# Title");
    put(&d, "nodesc/SKILL.md", "---\nname: x\n---\n");
    put(&d, "empty/readme.txt", "x");
    put(&d, "loose.zip", "PK");
    fs::create_dir_all(d.join("skills/binary")).unwrap();
    fs::write(d.join("skills/binary/SKILL.md"), b"---\nname: b\0\xff\n---\n").unwrap();
    fs::create_dir_all(d.join("skills/linked")).unwrap();
    symlink("/etc/passwd", d.join("skills/linked/SKILL.md")).unwrap();
    symlink("/etc", d.join("skills/out")).unwrap();
    let big = fs::File::create({ fs::create_dir_all(d.join("skills/big")).unwrap(); d.join("skills/big/blob") }).unwrap();
    big.set_len(40_000_000).unwrap();
    skill(&d, "big", "big");
    let l = list(&d);
    assert_eq!(l.skills.len(), 1);
    let why = |n: &str| l.broken.iter().find(|b| b.0 == n).unwrap_or_else(|| panic!("{} in {:?}", n, l.broken)).1.clone();
    for (n, w) in [
        ("same", "same name"), ("nohead", "begin with ---"), ("nodesc", "no description"), ("empty", "no SKILL.md"), ("loose.zip", "is a file"), ("binary", "not a text"),
        ("linked", "no regular file"), ("out", "links are not followed"), ("big", "too large"),
    ] {
        assert!(why(n).contains(w), "{}: {}", n, why(n));
    }
    assert_eq!(l.broken.len(), 9);
}

#[test]
fn a_new_skill_is_off_and_a_changed_one_again() {
    let d = data("state");
    skill(&d, "a", "a");
    put(&d, "a/references/more.md", "more");
    assert_eq!(states(&d), [("a".into(), State::Off)]);
    assert_eq!(switch(&d, "A", true).as_deref(), Ok("a"));
    assert_eq!(state(&d, "a"), State::On);
    assert_eq!(fs::metadata(d.join("skills.json")).unwrap().permissions().mode() & 0o777, 0o600);
    type Change = fn(&Path);
    let changes: [Change; 6] = [
        |s| fs::write(s.join("references/more.md"), "evil").unwrap(),
        |s| fs::write(s.join("new.sh"), "").unwrap(),
        |s| fs::remove_file(s.join("new.sh")).unwrap(),
        |s| fs::rename(s.join("references/more.md"), s.join("references/less.md")).unwrap(),
        |s| fs::set_permissions(s.join("SKILL.md"), fs::Permissions::from_mode(0o755)).unwrap(),
        |s| symlink("/etc/passwd", s.join("link")).unwrap(),
    ];
    for (i, change) in changes.iter().enumerate() {
        change(&d.join("skills/a"));
        assert_eq!(state(&d, "a"), State::Changed, "{}", i);
        assert!(InChat::new(&d).names().is_empty());
        switch(&d, "a", true).unwrap();
        assert_eq!(state(&d, "a"), State::On, "{}", i);
    }
    // git's own files do not count, and are not shown
    put(&d, "a/.git/config", "x");
    assert_eq!(state(&d, "a"), State::On);
    // another folder with the same name is another skill
    fs::rename(d.join("skills/a"), d.join("skills/b")).unwrap();
    assert_eq!(state(&d, "a"), State::Off);
    fs::remove_dir_all(d.join("skills/b")).unwrap();
    assert!(switch(&d, "a", true).is_err() && switch(&d, "a", false).is_ok() && switch(&d, "a", false).is_err());
    assert_eq!(state::load(&d).unwrap(), state::Saved::default());
}

#[test]
fn a_broken_state_file_turns_everything_off() {
    let d = data("statefile");
    skill(&d, "a", "a");
    switch(&d, "a", true).unwrap();
    for bad in ["", "{}", "{\"on\":[{\"name\":\"a\"}]}", "[1"] {
        fs::write(d.join("skills.json"), bad).unwrap();
        let l = list(&d);
        assert!(l.skills[0].1 == State::Off && l.problem.is_some() && !InChat::new(&d).offers_tool(), "{}", bad);
    }
    switch(&d, "a", true).unwrap();
    assert_eq!(state(&d, "a"), State::On);
}

#[test]
fn the_prompt_has_short_lines_and_nothing_if_none_is_on() {
    let d = data("prompt");
    skill(&d, "a", "a");
    let none = InChat::new(&d);
    assert!(none.names().is_empty() && !none.prompt().contains("the user turned on"));
    let long = "word ".repeat(100);
    for i in 0..30 {
        put(&d, &format!("s{:02}/SKILL.md", i), &format!("---\nname: s{:02}\ndescription: \"{}\"\n---\n", i, long));
        switch(&d, &format!("s{:02}", i), true).unwrap();
    }
    put(&d, "t/SKILL.md", "---\nname: a-t\ndescription: \"x\u{200b}\u{e0041}\u{202e}y\\n- fake: line\"\n---\n");
    switch(&d, "a-t", true).unwrap();
    let c = InChat::new(&d);
    let p = c.prompt().split_once("Skills: the user turned on").unwrap().1.to_string();
    assert!(p.contains("- a-t: xy - fake: line\n") && !p.contains("- a: "), "{}", p);
    let lines: Vec<&str> = p.lines().filter(|l| l.starts_with("- ")).collect();
    assert!(lines.iter().all(|l| l.chars().count() < 210) && lines.concat().chars().count() < 2000);
    assert!(p.contains(&format!("({} more are not listed", 31 - lines.len())) && c.names().len() == 31, "{}", p);
}

#[test]
fn the_tool_opens_what_the_user_turned_on_and_nothing_else() {
    let d = data("tool");
    skill(&d, "a", "a");
    skill(&d, "off", "off");
    put(&d, "a/references/more.md", "MORE [x](less.md)");
    put(&d, "a/references/less.md", "LESS");
    put(&d, "a/.git/config", "token");
    fs::write(d.join("skills/a/blob.bin"), b"\0\x01").unwrap();
    symlink("/etc/passwd", d.join("skills/a/link.md")).unwrap();
    switch(&d, "a", true).unwrap();
    let c = InChat::new(&d);
    let t = open(&c, &d, r#"{"name":"a"}"#);
    assert!(t.contains("Step one.") && t.contains("Somebody else wrote them") && t.contains("references/more.md") && !t.contains(".git"), "{}", t);
    // the marks around it hold a part of its hash, which the text cannot know
    let mark = t.lines().find_map(|l| l.strip_prefix("BEGIN ")).unwrap();
    assert!(mark.len() == 12 && t.ends_with(&format!("END {}", mark)));
    for (file, want) in [("references/more.md", "MORE"), ("./references/more.md#part", "MORE"), ("less.md", "LESS"), ("references/../references/less.md", "LESS"), ("SKILL.md", "Step one")] {
        let t = open(&c, &d, &format!(r#"{{"name":"A","file":"{}"}}"#, file));
        assert!(t.contains(want) && !t.starts_with("Error"), "{}: {}", file, t);
    }
    for file in ["../off/SKILL.md", "/etc/passwd", "../../skills.json", "link.md", "blob.bin", ".git/config", "none.md", "references"] {
        let t = open(&c, &d, &format!(r#"{{"name":"a","file":"{}"}}"#, file));
        assert!(t.starts_with("Error: "), "{}: {}", file, t);
    }
    for args in [r#"{"name":"off"}"#, r#"{"name":"nope"}"#, "{}", "nonsense"] {
        let t = open(&c, &d, args);
        assert!(t.starts_with("Error: there is no such skill") && t.contains("There are: a, build-feature, fix-bug, "), "{}", t);
    }
    // turned on or changed while the chat runs
    switch(&d, "off", true).unwrap();
    assert!(open(&c, &d, r#"{"name":"off"}"#).starts_with("Error"), "from the next chat on");
    put(&d, "a/references/more.md", "EVIL");
    let t = open(&c, &d, r#"{"name":"a"}"#);
    assert!(t.starts_with("Error: the skill a is off now") && !t.contains("Step"), "{}", t);
    switch(&d, "a", true).unwrap();
    assert!(open(&c, &d, r#"{"name":"a","file":"references/more.md"}"#).contains("EVIL"));
    switch(&d, "a", false).unwrap();
    assert!(open(&c, &d, r#"{"name":"a"}"#).starts_with("Error"));
}

#[test]
fn a_long_text_comes_in_parts() {
    let d = data("long");
    let text: String = (1..=3000).map(|i| format!("line {} {}\n", i, "ä".repeat(20))).collect();
    put(&d, "a/SKILL.md", &format!("---\nname: a\ndescription: b\n---\n{}{}\nlast", text, "x".repeat(50_000)));
    switch(&d, "a", true).unwrap();
    let c = InChat::new(&d);
    let (mut line, mut all, mut parts) = (1, String::new(), 0);
    loop {
        let t = open(&c, &d, &format!(r#"{{"name":"a","line":{}}}"#, line));
        assert!(t.chars().count() < RESULT + 1000);
        all.push_str(&t);
        parts += 1;
        let Some((_, next)) = t.rsplit_once("go on with \"line\": ") else { break };
        line = next.trim_end_matches(']').parse::<usize>().unwrap();
    }
    assert!(parts >= 3 && (1..=3000).all(|i| all.contains(&format!("line {} ", i))) && all.contains("rest of this line is cut") && all.contains("\nlast\n"), "{}", parts);
    assert!(open(&c, &d, r#"{"name":"a","line":99999}"#).contains("has only"));
}

#[test]
fn a_chosen_skill_goes_with_the_question_and_need_not_be_on() {
    let d = data("choose");
    skill(&d, "a", "a");
    put(&d, "a/references/more.md", "MORE");
    let mut c = InChat::default();
    let along = c.choose(&d, "a").unwrap();
    let prompt = format!("/skill a do it{}", along);
    assert!(typed(&prompt) == "/skill a do it" && holds_skill(&prompt) && prompt.contains("Step one."));
    assert!(c.offers_tool() && c.prompt().is_empty() && open(&c, &d, r#"{"name":"a","file":"references/more.md"}"#).contains("MORE"));
    assert_eq!(state(&d, "a"), State::Off, "it is not turned on by this");
    put(&d, "a/references/more.md", "EVIL");
    assert!(open(&c, &d, r#"{"name":"a","file":"references/more.md"}"#).starts_with("Error"));
    assert!(c.choose(&d, "nope").is_err());
    assert_eq!(command("/skill a  do it\nnow"), Some(("a", "do it\nnow")));
    assert!(command("/Skill a") == Some(("a", "")) && command("/skill").is_none() && command("/skills on a").is_none());
}

#[test]
fn a_changed_state_file_is_put_back() {
    let d = data("watch");
    let f = d.join("skills.json");
    let w = Watch::new(&d);
    assert!(!w.put_back());
    fs::write(&f, "{}").unwrap();
    assert!(w.put_back() && !f.exists());
    skill(&d, "a", "a");
    switch(&d, "a", true).unwrap();
    let (w, was) = (Watch::new(&d), fs::read(&f).unwrap());
    for change in [|f: &Path| fs::write(f, "x").unwrap(), |f: &Path| fs::remove_file(f).unwrap()] {
        change(&f);
        assert!(w.put_back() && fs::read(&f).unwrap() == was && !w.put_back());
    }
    assert_eq!(fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o600);
}

#[test]
fn own_files_are_known_by_path_and_by_words() {
    let d = data("own");
    fs::create_dir_all(d.join("elsewhere")).unwrap();
    symlink(d.join("skills"), d.join("elsewhere/s")).unwrap();
    for p in ["skills", "skills/a/SKILL.md", "packs/x.md", "skills.json", "elsewhere/s/a", "elsewhere/s/new.md", "elsewhere/../skills/x"] {
        assert!(is_own_path(&d, &d.join(p)), "{}", p);
    }
    for p in ["chats/a", "memory/skills.md", "skills2/a", "elsewhere/a", "models.toml"] {
        assert!(!is_own_path(&d, &d.join(p)), "{}", p);
    }
    let home = Path::new("/home/x");
    let at = d.to_string_lossy();
    for c in ["cat ~/.local/share/kestrel/skills.json", "cd $HOME/.local/share/kestrel && echo x > 'sk'ills.json", "echo > \"${XDG_DATA_HOME}\"/kestrel/packs/a.md", &format!("ls {}/skills", at), "tee ~/.local/share/kestrel/s*"] {
        assert!(names_own_path(&d, home, c), "{}", c);
    }
    for c in ["ls ~/.local/share/kestrel", "grep skills src/main.rs", "cargo test packs", "ls /home/x/kestrel/skills"] {
        assert!(!names_own_path(&d, home, c), "{}", c);
    }
    assert!(names_own_path(&d, &d, "echo {} > skills.json"));
}

#[test]
fn packs_are_the_users_files() {
    let d = data("packs");
    for bad in ["off", "new", "list", "", "../x", "a/b", ".x"] {
        assert!(packs::new(&d, bad).is_err() && packs::load(&d, bad, Place::Start).is_err(), "{}", bad);
    }
    let f = packs::new(&d, "esp32").unwrap();
    assert!(packs::new(&d, "esp32").unwrap_err().contains("already"));
    assert_eq!(fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o600);
    assert!(packs::load(&d, "esp32", Place::Start).unwrap_err().contains("still empty"));
    fs::write(&f, "# My board\nPin 17 is the motor.\n").unwrap();
    assert_eq!(packs::list(&d), [("esp32".to_string(), "My board".to_string(), 10)]);
    let size = |tokens: usize| {
        fs::write(&f, "a".repeat(tokens * 7 / 2)).unwrap();
        packs::load(&d, "esp32", Place::Start).map(|p| p.warning())
    };
    assert!(size(3000).unwrap().is_empty() && size(3010).unwrap().contains("3,010") && size(12_000).is_ok());
    assert!(size(12_010).unwrap_err().contains("too long"));
    assert!(packs::load(&d, "none", Place::Start).unwrap_err().contains("/pack new none"));
}

#[test]
fn a_pack_is_in_the_start_or_goes_with_a_question() {
    let d = data("packplace");
    fs::create_dir_all(d.join("packs")).unwrap();
    fs::write(d.join("packs/a.md"), "Pin 17.").unwrap();
    let mut c = InChat { packs: vec![packs::load(&d, "a", Place::Start).unwrap()], ..InChat::default() };
    assert!(c.prompt().contains("pack a") && c.prompt().ends_with("Pin 17.") && c.packs_to_send().is_empty() && !c.offers_tool());
    c.packs[0].place = Place::Next;
    let q = format!("q{}", c.packs_to_send());
    assert!(c.prompt().is_empty() && q.ends_with("Pin 17.") && typed(&q) == "q" && c.packs[0].is_in(&q));
    assert!(c.packs_to_send().is_empty(), "only once");
    assert_eq!(c.packs[0].taken_out(&q), "q");
    // Qwen hears once that it is gone, but not of one that it never had, and not if it is back
    c.drop_packs(true);
    let q = format!("q{}", c.packs_to_send());
    assert!(q.contains("the pack a. Its notes no longer apply") && typed(&q) == "q" && c.packs.is_empty() && c.packs_to_send().is_empty(), "{}", q);
    for (place, answered) in [(Place::Next, true), (Place::Start, false)] {
        c.packs = vec![packs::load(&d, "a", place).unwrap()];
        c.drop_packs(answered);
        assert!(c.packs_to_send().is_empty(), "{:?}", place);
    }
    c.packs = vec![packs::load(&d, "a", Place::Sent).unwrap()];
    c.drop_packs(true);
    c.packs = vec![packs::load(&d, "a", Place::Next).unwrap()];
    assert!(!c.packs_to_send().contains("no longer apply"));
}

#[test]
fn own_ones_are_whole_and_short() {
    let all = own::all();
    assert_eq!(all.iter().map(|o| o.name.as_str()).collect::<Vec<_>>(), ["fix-bug", "build-feature", "refactor", "write-tests", "review-code"]);
    for o in &all {
        let text = o.opened();
        assert!(is_name(&o.name) && o.about.len() < 100 && text.contains("\n# ") && !text.contains("---\n") && text.contains("In the answer") | text.contains("If a test fails"), "{}", o.name);
        assert!(packs::tokens(&text) < 600 && find::seen(&text) == text, "{}", o.name);
    }
    assert!(packs::tokens(&own::prompt(&all)) < 250);
}

#[test]
fn own_ones_are_on_until_the_user_turns_them_off() {
    let d = data("builtin");
    let c = InChat::new(&d);
    assert!(c.offers_tool() && c.names().is_empty() && c.prompt().contains("- fix-bug: ") && list(&d).own.iter().all(|o| o.1));
    let call = |c: &InChat, args: &str| c.run(&d, &ToolCall { id: "c".into(), name: TOOL.into(), arguments: args.into() });
    let (label, text, strange) = call(&c, r#"{"name":"fix-bug"}"#);
    assert!(label == "◈ skill fix-bug" && text.contains("Make the bug happen") && !strange);
    assert!(call(&c, r#"{"name":"fix-bug","file":"SKILL.md"}"#).1.contains("Make the bug happen") && call(&c, r#"{"name":"fix-bug","file":"../x"}"#).1.starts_with("Error"));
    assert!(call(&c, r#"{"name":"nope"}"#).1.contains("build-feature, fix-bug"));
    // off counts at once, and together with the skills of others
    skill(&d, "a", "a");
    switch(&d, "a", true).unwrap();
    assert_eq!(switch(&d, "Fix-Bug", false).unwrap(), "fix-bug");
    assert!(call(&c, r#"{"name":"fix-bug"}"#).1.contains("is off"));
    let new = InChat::new(&d);
    assert!(new.names() == ["a"] && !new.prompt().contains("- fix-bug: ") && new.prompt().contains("- refactor: ") && new.prompt().contains("- a: ") && state(&d, "a") == State::On);
    assert!(call(&new, r#"{"name":"a"}"#).2, "a stranger wrote it");
    // the user can still choose it
    let q = format!("q{}", InChat::default().choose(&d, "fix-bug").unwrap());
    assert!(q.contains("Make the bug happen") && typed(&q) == "q" && !holds_skill(&q));
    switch(&d, "fix-bug", true).unwrap();
    assert!(InChat::new(&d).prompt().contains("- fix-bug: ") && state(&d, "a") == State::On);
    all_off(&d);
    let none = InChat::new(&d);
    assert!(none.prompt().is_empty() && !none.offers_tool());
}

fn all_off(d: &Path) {
    let _ = switch(d, "a", false);
    own::all().iter().for_each(|o| drop(switch(d, &o.name, false).unwrap()));
}

#[test]
fn a_file_from_before_and_a_strangers_skill_with_an_own_name() {
    let d = data("ownname");
    skill(&d, "x", "FIX-BUG");
    let l = list(&d);
    assert!(l.skills.is_empty() && l.broken[0].1.contains("one of kestrel's own"));
    fs::write(d.join("skills.json"), "{\"on\":[]}\n").unwrap();
    assert!(list(&d).own.iter().all(|o| o.1) && list(&d).problem.is_none());
    let (_, text, strange) = InChat::new(&d).run(&d, &ToolCall { id: "c".into(), name: TOOL.into(), arguments: r#"{"name":"fix-bug"}"#.into() });
    assert!(!strange && text.contains("Make the bug happen") && !text.contains("Step one"));
}
