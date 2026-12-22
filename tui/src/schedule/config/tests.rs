use super::*;
use crate::json::{self, Val};
use std::os::unix::fs::{symlink, PermissionsExt};

const NOON: Minute = (2026, 12, 22, 12, 0);

fn dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("kestrel-schedcfg-{}-{}", tag, std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}
fn put(d: &Path, s: &str) {
    fs::write(d.join(FILE), s).unwrap();
}
fn got(d: &Path) -> String {
    fs::read_to_string(d.join(FILE)).unwrap()
}
fn new(name: &str) -> Task {
    Task {
        name: name.into(),
        when: When::Daily { hour: 9, minute: 0 },
        prompt: "p".into(),
        tools: ToolScope::Web,
        profile: "short".into(),
        low_ram: true,
        notify: Notify::OnChange,
        paused: false,
        cwd: None,
        created: None,
    }
}
fn tasks(src: &str) -> Result<Vec<Task>, String> {
    parse(src).map(|d| d.tasks.into_iter().map(|(t, _)| t).collect())
}
fn err(src: &str) -> String {
    tasks(src).expect_err(src)
}
/// A task with one line more.
fn with(line: &str) -> String {
    format!("[[task]]\nname = \"a\"\nschedule = \"daily 09:00\"\nprompt = \"p\"\n{}\n", line)
}

const TWO: &str = "# my tasks\n[settings]\nmin_battery = 40 # low\ncatch_up_on_start = false\n\n# about a\n[[task]] # first\nname = 'a'\n  \
    schedule=\"daily 09:00\"   # early\nprompt = \"look # here\" # why\n# inside\ntools = \"none\"\n# after a\n\n\n[[ task ]]\nname = \"b\"\n\
    schedule = \"weekly sun 23:59\"\nprompt = 'C:\\new'\ntools = \"readonly\"\ncwd = \"/srv/x\"\nprofile = \"deep\"\nlow_ram = false\n\
    notify = \"never\"\npaused = true\ncreated = 1_766_400_000\n# end";

#[test]
fn reads_all_keys_and_defaults() {
    let t = tasks(TWO).unwrap();
    assert_eq!(t[0], Task { prompt: "look # here".into(), tools: ToolScope::None, ..new("a") });
    let b = Task {
        when: When::Weekly { day: 6, hour: 23, minute: 59 },
        prompt: "C:\\new".into(),
        tools: ToolScope::Readonly,
        profile: "deep".into(),
        low_ram: false,
        notify: Notify::Never,
        paused: true,
        cwd: Some("/srv/x".into()),
        created: Some(1_766_400_000),
        ..new("b")
    };
    assert_eq!(t[1], b);
    assert_eq!(parse(TWO).unwrap().settings, Settings { min_battery: 40, catch_up_on_start: false });
    assert_eq!(tasks(&with("")).unwrap(), [new("a")]);
}

#[test]
fn missing_file_is_empty() {
    let d = dir("missing");
    assert_eq!(list(&d).unwrap(), []);
    assert_eq!(load_settings(&d).unwrap(), Settings::default());
    assert!(set_paused(&d, "a", true).unwrap_err().contains("no scheduled task"));
    assert!(remove(&d, "a").is_err());
    assert!(!d.join(FILE).exists());
}

#[test]
fn scopes_are_an_allowlist() {
    for bad in ["full", "bash", "", "Web", "web ", "web,bash", "write"] {
        let e = err(&with(&format!("tools = \"{}\"", bad)));
        assert!(e.starts_with("line 5, task \"a\": tools = ") && e.contains("readonly"), "{}", e);
    }
    assert!(err(&with("tools = true")).contains("line 5, task \"a\": tools must be"));
    let d = dir("scope");
    assert!(add_at(&d, Task { tools: ToolScope::Full, ..new("a") }, 1, NOON).unwrap_err().contains("only read"));
    assert!(!d.join(FILE).exists());
}

#[test]
fn errors_name_line_and_task() {
    for (src, want) in [
        ("x = 1", "line 1: a [settings]"),
        ("\n[other]", "line 2: expected [settings]"),
        ("[task]", "line 1: expected"),
        ("[[settings]]", "line 1: expected"),
        ("[settings]\n[settings]", "line 2: [settings] is there twice"),
        ("[settings]\nfoo = 1", "line 2: unknown key foo"),
        ("[settings]\nmin_battery = 101", "line 2: min_battery must"),
        ("[settings]\nmin_battery = -1", "line 2: min_battery must"),
        ("[settings]\nmin_battery = \"35\"", "line 2: min_battery must"),
        ("[settings]\nmin_battery = 35%", "line 2: expected a text"),
        ("[settings]\nmin_battery = 035", "line 2: expected a text"),
        ("[settings]\ncatch_up_on_start = 1", "line 2: catch_up_on_start must"),
        ("[[task]]\nfoo = 1", "line 2, task number 1: unknown key foo"),
        ("[[task]]\nname = \"a\"\nprompt = \"p\"", "line 1, task \"a\": schedule is missing"),
        ("[[task]]\nschedule = \"daily 09:00\"\nprompt = \"p\"", "line 1, task number 1: name is missing"),
        ("[[task]]\nname = \"A b\"\nschedule = \"daily 09:00\"\nprompt = \"p\"", "line 2, task \"A b\": name must"),
        ("[[task]]\nname = \"a\"\nschedule = \"daily 09:00\"\nprompt = \" \"", "line 4, task \"a\": prompt must"),
        ("[[task]]\nname = \"a\"\nschedule = \"hourly\"\nprompt = \"p\"", "line 3, task \"a\": schedule \"hourly\": expected"),
        ("\u{feff}[settings]", "line 1: there is an invisible mark"),
    ] {
        let e = err(src);
        assert!(e.starts_with(want), "{:?}: {}", src, e);
    }
    for (line, want) in [
        ("name = \"b\"", "name is there twice"),
        ("url = \"x\"", "unknown key url"),
        ("paused = yes", "expected a text"),
        ("paused = \"no\"", "paused must be true or false"),
        ("profile = \"best\"", "profile must"),
        ("notify = \"no\"", "notify must"),
        ("cwd = \"/srv\"", "cwd is only for"),
        ("tools = \"readonly\"\ncwd = \"srv\"", "cwd must be an absolute path"),
        ("created = -5", "created must"),
        ("created = 99999999999999999999", "expected a text"),
        ("tools = \"web", "no closing \""),
        ("tools = 'web", "no closing '"),
        ("tools = \"web\" x", "unexpected text"),
        ("tools = \"\"\"", "on one line"),
        ("tools = \"\\x\"", "after a backslash"),
        ("tools = \"\\ud800\"", "not a character"),
        ("tools = \"\\u+123\"", "after a backslash"),
        ("tools = \"\\u12é\"", "after a backslash"),
        ("tools =", "expected a text"),
        ("tools", "expected key = value"),
        ("# \u{7}", "control character"),
        ("tools = \"web\"\rx", "control character"),
        ("\u{a0}tools = \"web\"", "expected key = value"),
    ] {
        let e = err(&with(line));
        assert!(e.starts_with("line ") && e.contains(", task \"a\": ") && e.contains(want), "{:?}: {}", line, e);
    }
    assert!(err(&(with("") + &with(""))).starts_with("line 6, task \"a\": this name is there twice"));
    let d = dir("errors");
    fs::write(d.join(FILE), b"# ok\n\xff\n").unwrap();
    assert_eq!(list(&d).unwrap_err(), "schedules.toml line 2: not UTF-8 text");
}

#[test]
fn schedule_texts() {
    for s in ["daily 00:00", "daily 23:59", "weekly mon 09:05", "weekly sun 00:00", "interval 1h", "interval 168h", "once 2028-02-29 18:00", "once 2000-02-29 00:00", "once 2027-12-31 23:59"] {
        assert_eq!(when_text(&parse_when(s).unwrap()), s);
    }
    assert_eq!(parse_when("weekly wed 07:30").unwrap(), When::Weekly { day: 2, hour: 7, minute: 30 });
    for s in [
        "", "daily", "daily 9:00", "daily 24:00", "daily 09:60", "daily  09:00", " daily 09:00", "daily 09:00 ", "Daily 09:00", "daily +9:00", "daily 09:00:00",
        "weekly 09:00", "weekly monday 09:00", "interval 0h", "interval 169h", "interval 6", "interval h", "interval 06h", "interval +6h", "interval 6 h",
        "interval 99999999999h", "once 2027-02-29 10:00", "once 2100-02-29 10:00", "once 2027-04-31 10:00", "once 2027-13-01 10:00", "once 2027-00-01 10:00",
        "once 2027-01-00 10:00", "once 2027-1-1 10:00", "once 1969-01-01 10:00", "once 2027-01-01", "once 2027-01-01-01 10:00", "cron * * * * *",
    ] {
        assert!(parse_when(s).unwrap_err().starts_with("schedule "), "{}", s);
    }
}

#[test]
fn edits_leave_the_rest_alone() {
    let d = dir("edits");
    for src in [TWO.to_string(), TWO.replace('\n', "\r\n")] {
        let nl = if src.contains('\r') { "\r\n" } else { "\n" };
        put(&d, &src);
        set_paused(&d, "b", true).unwrap(); // as it is
        assert_eq!(got(&d), src);
        set_paused(&d, "b", false).unwrap();
        assert_eq!(got(&d), src.replace("paused = true", "paused = false"));
        put(&d, &src);
        set_paused(&d, "a", true).unwrap();
        assert_eq!(got(&d), src.replace("tools = \"none\"", &format!("tools = \"none\"{}paused = true", nl)));

        put(&d, &src);
        let changed = Task { prompt: "new".into(), tools: ToolScope::None, ..new("a") };
        assert!(add_at(&d, changed, 5, NOON).unwrap());
        assert_eq!(got(&d), src.replace("\"look # here\" # why", "\"new\" # why"));

        put(&d, &src);
        remove(&d, "b").unwrap();
        let end = src.find("[[ task ]]").unwrap();
        assert_eq!(got(&d), format!("{}# end", &src[..end]));
        put(&d, &src);
        remove(&d, "a").unwrap();
        let (from, to) = (src.find("[[task]]").unwrap(), src.find("# after a").unwrap());
        assert_eq!(got(&d), format!("{}{}", &src[..from], &src[to..]));

        put(&d, &src);
        assert!(!add_at(&d, new("c"), 5, NOON).unwrap());
        assert!(got(&d).starts_with(&format!("{}{}{}[[task]]{}name = \"c\"", src, nl, nl, nl)));
        assert_eq!(got(&d).contains("\r\n"), src.contains('\r'));
        assert_eq!(list(&d).unwrap()[2], Task { created: Some(5), ..new("c") });
        remove(&d, "c").unwrap();
        assert_eq!(got(&d), format!("{}{}", src, nl));
    }
}

#[test]
fn update_without_newline_at_the_end_and_dropped_cwd() {
    let d = dir("update");
    put(&d, "[[task]]\nname='a'\nschedule='daily 09:00'\nprompt='p'\ntools='readonly'\ncwd='/x'");
    set_paused(&d, "a", true).unwrap();
    assert!(got(&d).ends_with("cwd='/x'\npaused = true\n"));
    assert!(add_at(&d, Task { when: When::Interval { hours: 6 }, ..new("a") }, 7, NOON).unwrap());
    assert_eq!(got(&d), "[[task]]\nname='a'\nschedule=\"interval 6h\"\nprompt='p'\ntools=\"web\"\npaused = false\ncreated = 7\n");
}

#[test]
fn created_changes_only_with_the_time() {
    let d = dir("created");
    add_at(&d, new("a"), 100, NOON).unwrap();
    add_at(&d, Task { prompt: "q".into(), created: Some(1), ..new("a") }, 200, NOON).unwrap();
    assert_eq!(list(&d).unwrap()[0].created, Some(100));
    add_at(&d, Task { when: When::Daily { hour: 10, minute: 0 }, ..new("a") }, 300, NOON).unwrap();
    assert_eq!(list(&d).unwrap()[0].created, Some(300));
}

#[test]
fn once_in_the_past_is_refused() {
    let d = dir("once");
    let once = |day, hour, minute| Task { when: When::Once { year: 2026, month: 12, day, hour, minute }, ..new("a") };
    for t in [once(22, 11, 59), once(21, 23, 0)] {
        assert!(add_at(&d, t, 1, NOON).unwrap_err().contains("in the past"));
    }
    assert!(!d.join(FILE).exists());
    add_at(&d, once(22, 12, 1), 1, NOON).unwrap();
    // later its prompt may still be changed, but not its time to another one that is over
    let later = (2027, 1, 1, 0, 0);
    assert!(add_at(&d, Task { prompt: "q".into(), ..once(22, 12, 1) }, 2, later).unwrap());
    assert!(add_at(&d, once(23, 0, 0), 2, later).is_err());
}

#[test]
fn new_file_is_private_and_has_settings() {
    let d = dir("fresh").join("sub");
    add_at(&d, new("a"), 9, NOON).unwrap();
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(&d), mode(&d.join(FILE))), (0o700, 0o600));
    assert!(got(&d).contains("[settings]\nmin_battery = 35 "));
    assert_eq!(load_settings(&d).unwrap(), Settings::default());
    fs::set_permissions(d.join(FILE), fs::Permissions::from_mode(0o644)).unwrap();
    set_paused(&d, "a", true).unwrap();
    assert_eq!(mode(&d.join(FILE)), 0o600);
    assert_eq!(fs::read_dir(&d).unwrap().count(), 1); // no temp file left
}

#[test]
fn links_stay_links() {
    let d = dir("link");
    let real = d.join("real.toml");
    symlink("real.toml", d.join(FILE)).unwrap();
    assert!(list(&d).is_err() && add_at(&d, new("a"), 1, NOON).is_err());
    fs::write(&real, TWO).unwrap();
    set_paused(&d, "b", false).unwrap();
    assert!(fs::symlink_metadata(d.join(FILE)).unwrap().is_symlink());
    assert_eq!(fs::read_to_string(&real).unwrap(), TWO.replace("paused = true", "paused = false"));
    fs::remove_file(d.join(FILE)).unwrap();
    fs::create_dir(d.join(FILE)).unwrap();
    assert!(list(&d).unwrap_err().contains("not a file"));
}

#[test]
fn limits_and_broken_files() {
    let d = dir("limits");
    put(&d, "[[task]]\nname = 1\n");
    assert!(add_at(&d, new("a"), 1, NOON).unwrap_err().contains("line 2"));
    assert_eq!(got(&d), "[[task]]\nname = 1\n");
    let one = |i: usize| with("").replace("\"a\"", &format!("\"a{}\"", i));
    put(&d, &(0..50).map(one).collect::<String>());
    assert!(add_at(&d, new("b"), 1, NOON).unwrap_err().contains("50 tasks"));
    assert!(add_at(&d, new("a7"), 1, NOON).unwrap());
    assert!(err(&(0..51).map(one).collect::<String>()).contains("more than 50"));
    for (t, want) in [
        (Task { prompt: "é".repeat(4001), ..new("x") }, "prompt must"),
        (Task { prompt: "a\0b".into(), ..new("x") }, "control character"),
        (Task { when: When::Daily { hour: 24, minute: 0 }, ..new("x") }, "schedule"),
        (Task { when: When::Weekly { day: 7, hour: 1, minute: 0 }, ..new("x") }, "schedule"),
        (new(&"x".repeat(41)), "name must"),
        (Task { profile: "x".into(), ..new("x") }, "profile must"),
    ] {
        assert!(add_at(&d, t, 1, NOON).unwrap_err().contains(want), "{}", want);
    }
    let long = Task { prompt: "é".repeat(4000), ..new(&"x".repeat(40)) };
    fs::remove_file(d.join(FILE)).unwrap();
    add_at(&d, long, 1, NOON).unwrap();
}

/// What Python's tomllib makes of each text: null for an error. None: no python3 with tomllib here.
fn python(d: &Path, texts: &[String]) -> Option<Vec<Val>> {
    const CODE: &str = "import json, sys, tomllib\nout = []\nfor p in sys.argv[1:]:\n    try:\n        out.append(tomllib.load(open(p, 'rb')))\n    \
        except ValueError:\n        out.append(None)\nprint(json.dumps(out))";
    let files: Vec<PathBuf> = (0..texts.len()).map(|i| d.join(format!("{}.toml", i))).collect();
    for (f, t) in files.iter().zip(texts) {
        fs::write(f, t).unwrap();
    }
    if !std::process::Command::new("python3").args(["-I", "-c", "import tomllib"]).output().is_ok_and(|o| o.status.success()) {
        return None;
    }
    let out = std::process::Command::new("python3").args(["-I", "-c", CODE]).args(&files).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    Some(json::parse(&String::from_utf8(out.stdout).unwrap()).unwrap().as_arr().unwrap().to_vec())
}

#[test]
fn prompts_survive_and_python_reads_the_same() {
    let d = dir("python");
    let prompts = [
        "two\nlines\tand \"quotes\" 'x' \\n \\ # no comment", "日本 é 🦅 \u{202e}rev\u{2028}\u{feff}", "[[task]]\nname = \"evil\"\ntools = \"full\"", "\"\"\"", "ends with \\", " x ",
    ];
    for (i, p) in prompts.iter().enumerate() {
        add_at(&d, Task { prompt: p.to_string(), tools: ToolScope::Readonly, cwd: Some("/a \"b\"\\é".into()), ..new(&format!("t{}", i)) }, 5, NOON).unwrap();
    }
    add_at(&d, Task { prompt: "a\r\nb".into(), ..new("crlf") }, 5, NOON).unwrap();
    let back = list(&d).unwrap();
    assert_eq!(back.iter().map(|t| t.prompt.as_str()).collect::<Vec<_>>(), [&prompts[..], &["a\nb"]].concat());

    // also files by hand: what is accepted here must be the same there
    let mut texts = vec![got(&d), TWO.into(), TWO.replace('\n', "\r\n")];
    texts.extend(["low_ram = true#x", "\ttools\t=\t'web'\t", "created = +1_0", "created = -0", "tools = \"\\u0077eb\"", "tools = \"readonly\"\ncwd = '/a\\b'"].map(with));
    let Some(seen) = python(&d, &texts) else { return };
    for (text, py) in texts.iter().zip(&seen) {
        let mine = tasks(text).expect(text);
        let theirs = py.get("task").and_then(Val::as_arr).expect(text);
        assert_eq!(mine.len(), theirs.len());
        for (t, p) in mine.iter().zip(theirs) {
            let entries = fields(t);
            for (key, v) in p.as_obj().unwrap() {
                let mine = entries.iter().find(|(k, _)| k == key).and_then(|(_, v)| v.clone()).unwrap();
                let v = match v {
                    Val::Str(s) => quote(s),
                    Val::Bool(b) => b.to_string(),
                    v => v.as_f64().unwrap().to_string(),
                };
                assert_eq!(mine, v, "{} in {}", key, text);
            }
        }
    }
}
