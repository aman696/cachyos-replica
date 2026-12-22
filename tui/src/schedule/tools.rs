//! What Qwen can do with schedules in a chat. Only the full laptop mode has these tools: a scheduled run never does, so
//! no run can plan further runs. Every mistake is an error with the right form in it, so Qwen can try again; a wrong
//! `tools` value never falls back to one that allows more.

use super::{config, runs, times, Notify, Task};
use crate::engine::ToolCall;
use crate::json::{self, Val};
use crate::sanitize;
use crate::turn::ToolScope;
use std::path::{Path, PathBuf};

const FORMS: &str = "daily HH:MM, weekly mon HH:MM (mon tue wed thu fri sat sun), interval Nh (1 to 168 hours), once YYYY-MM-DD HH:MM";
/// The prompts in `list_schedules` share this many characters: few tasks are shown whole, so Qwen can change one.
const LIST_CAP: usize = 8000;

/// schedule_task, list_schedules, remove_schedule
pub fn tool_defs() -> Vec<Val> {
    let v = json::parse(
        r#"[
 {"type":"function","function":{"name":"schedule_task","description":"Save a prompt that runs by itself at set times, only when the user asks for that. Scheduled runs are read-only (no bash, no writing) and nobody watches, so they cannot ask anything. An existing name is replaced.","parameters":{"type":"object","properties":{"name":{"type":"string","description":"1 to 40 of a-z 0-9 _ -"},"schedule":{"type":"string","description":"Exactly one of: daily HH:MM | weekly mon HH:MM (mon tue wed thu fri sat sun) | interval Nh (N 1 to 168) | once YYYY-MM-DD HH:MM. Local time, 24 hours. A time that passed while the laptop was off is made up for when kestrel starts, so \"every morning when I start you\" is daily 05:00."},"prompt":{"type":"string","description":"The whole task with all searches, names, addresses and paths: the run does not see this chat."},"tools":{"type":"string","enum":["none","web","readonly"],"description":"web (default); readonly = web and reading local files; none"},"profile":{"type":"string","enum":["plain","short","deep"],"description":"default short"},"notify":{"type":"string","enum":["always","on_change","never"],"description":"on_change (default): only when something is new; always: the user wants the answer every time, as with a list of searches to do"},"cwd":{"type":"string","description":"Only with readonly: absolute path of the folder to read in"}},"required":["name","schedule","prompt"]}}},
 {"type":"function","function":{"name":"list_schedules","description":"List the scheduled tasks with their next run.","parameters":{"type":"object","properties":{}}}},
 {"type":"function","function":{"name":"remove_schedule","description":"Delete one scheduled task by its name, only when the user asks for that.","parameters":{"type":"object","properties":{"name":{"type":"string"}},"required":["name"]}}}
]"#,
    )
    .expect("static tool defs");
    v.as_arr().unwrap().to_vec()
}

pub fn is_schedule_tool(name: &str) -> bool {
    matches!(name, "schedule_task" | "list_schedules" | "remove_schedule")
}

/// Does the tool change the schedules? After web text the caller asks the user first.
pub fn changes(name: &str) -> bool {
    matches!(name, "schedule_task" | "remove_schedule")
}

/// (line for the screen, result for Qwen).
pub fn run(root: &Path, call: &ToolCall) -> (String, String) {
    let args = json::parse(&call.arguments).unwrap_or(Val::Null);
    let shown = |k: &str, n: usize| cut(&sanitize::clean(args.get_str(k).unwrap_or("")).replace('\n', " "), n);
    // The time is on the screen too: the user should see what was planned without asking.
    let label = match call.name.as_str() {
        "schedule_task" => format!("◆ schedule_task {} · {}", shown("name", 40), shown("schedule", 40)),
        "remove_schedule" => format!("◆ remove_schedule {}", shown("name", 40)),
        _ => format!("◆ {}", call.name),
    };
    let res = match call.name.as_str() {
        "list_schedules" => list(root),
        "schedule_task" => schedule(root, &args),
        "remove_schedule" => remove(root, &args),
        _ => Err("no such schedule tool".into()),
    };
    match res {
        Ok(r) => (label, r),
        Err(e) => (format!("{} ✗", label), format!("Error: {}", e)),
    }
}

fn schedule(root: &Path, args: &Val) -> Result<String, String> {
    let mut task = task_from(args)?;
    let now = times::now();
    let next = times::next_slot(&task.when, now)
        .ok_or_else(|| format!("that time is over; it is now {} local time", time_text(now)))?;
    let old = config::list(root)?.into_iter().find(|t| t.name == task.name);
    if let Some(o) = &old {
        // Not an argument of the tool, so Qwen cannot know that the user set it by hand.
        task.low_ram = o.low_ram;
    }
    let replaced = config::add_or_update(root, task.clone())?;
    let mut out = match (&old, replaced) {
        (Some(o), _) => format!(
            "Replaced the existing task \"{}\" (it was: {}, {}). Tell the user that it was replaced.",
            task.name,
            settings(o),
            cut(&one_line(&o.prompt), 300)
        ),
        (None, true) => format!("Replaced the existing task \"{}\". Tell the user that it was replaced.", task.name),
        (None, false) => format!("Scheduled \"{}\".", task.name),
    };
    out += &format!(
        "\nNow: {}.\nNext run: {} local time. It runs when kestrel is open then, else at the next start of kestrel; without kestrel only when the timer is set up (docs/usage/schedules.md). Its result appears in the chat window; also: /schedule inbox.",
        settings(&task),
        time_text(next)
    );
    Ok(out)
}

fn remove(root: &Path, args: &Val) -> Result<String, String> {
    let name = need(args, "name")?;
    config::remove(root, &name)?;
    Ok(format!("Removed the scheduled task \"{}\".", name))
}

fn list(root: &Path) -> Result<String, String> {
    let tasks = config::list(root)?;
    if tasks.is_empty() {
        return Ok("No scheduled tasks.".into());
    }
    let now = times::now();
    let state = runs::load_state(root);
    let each = LIST_CAP / tasks.len();
    let mut out = format!("Local time: {}\n", time_text(now));
    for t in &tasks {
        let entry = state.get(&t.name);
        let next = if t.paused {
            "paused".to_string()
        } else if times::due_slot(t, entry, now).is_some() {
            "due now".to_string()
        } else {
            times::next_slot(&t.when, now).map_or("over".to_string(), |s| format!("next run {}", time_text(s)))
        };
        let last = entry.and_then(|e| e.last_run).map_or(String::new(), |s| format!(", last run {}", time_text(s)));
        out += &format!("- {}: {}; {}{}\n  {}\n", t.name, settings(t), next, last, cut(&one_line(&t.prompt), each));
        // So that the user can ask about it; reading it marks the chat as one with web text.
        if let Some(f) = entry.and_then(|e| e.last_file.as_ref()) {
            out += &format!("  last result, text from the web: {}\n", root.join("schedules/runs").join(f).display());
        }
    }
    Ok(out)
}

/// The task as Qwen described it. Name and lengths are checked by `config::add_or_update`.
fn task_from(args: &Val) -> Result<Task, String> {
    let name = need(args, "name")?;
    let when = config::parse_when(&need(args, "schedule")?).map_err(|e| format!("{}. Use one of: {}", e.trim_end_matches('.'), FORMS))?;
    let prompt = need(args, "prompt")?;
    let tools = match text(args, "tools")?.as_deref() {
        None | Some("web") => ToolScope::Web,
        Some("none") => ToolScope::None,
        Some("readonly") => ToolScope::Readonly,
        Some(_) => return Err("\"tools\" must be none, web or readonly; scheduled runs are always read-only".into()),
    };
    let profile = match text(args, "profile")? {
        None => "short".to_string(),
        Some(p) if matches!(p.as_str(), "plain" | "short" | "deep") => p,
        Some(_) => return Err("\"profile\" must be plain, short or deep".into()),
    };
    let notify = match text(args, "notify")?.as_deref() {
        None | Some("on_change") => Notify::OnChange,
        Some("always") => Notify::Always,
        Some("never") => Notify::Never,
        Some(_) => return Err("\"notify\" must be always, on_change or never".into()),
    };
    // Small models often send "" for a value they do not want to give.
    let cwd = text(args, "cwd")?.filter(|c| !c.is_empty()).map(PathBuf::from);
    if let Some(c) = &cwd {
        if tools != ToolScope::Readonly {
            return Err("\"cwd\" is only for tools = readonly".into());
        }
        if !c.is_absolute() || !c.is_dir() {
            return Err("\"cwd\" must be the absolute path of a folder that exists".into());
        }
    }
    Ok(Task { name, when, prompt, tools, profile, low_ram: true, notify, paused: false, cwd, created: None })
}

/// None: not given. Another type than text is an error, so that `"tools": ["bash"]` is not taken for "not given".
fn text(args: &Val, key: &str) -> Result<Option<String>, String> {
    match args.get(key) {
        None | Some(Val::Null) => Ok(None),
        Some(v) => v.as_str().map(|s| Some(sanitize::clean(s).trim().to_string())).ok_or_else(|| format!("\"{}\" must be text", key)),
    }
}

fn need(args: &Val, key: &str) -> Result<String, String> {
    text(args, key)?.filter(|s| !s.is_empty()).ok_or_else(|| format!("\"{}\" is missing", key))
}

fn settings(t: &Task) -> String {
    let tools = match t.tools {
        ToolScope::None => "none",
        ToolScope::Web => "web",
        ToolScope::Readonly => "readonly",
        ToolScope::Full => "full", // never in a task
    };
    let notify = match t.notify {
        Notify::Always => "always",
        Notify::OnChange => "on_change",
        Notify::Never => "never",
    };
    let cwd = t.cwd.as_ref().map_or(String::new(), |c| format!(", cwd {}", sanitize::clean(&c.to_string_lossy())));
    format!("{}, tools {}, profile {}, notify {}{}", config::when_text(&t.when), tools, t.profile, notify, cwd)
}

/// `Mon 2026-12-21 09:00`: with the day, because small models get weekdays wrong.
fn time_text(t: i64) -> String {
    let (y, mo, d, h, mi, wd) = times::local(t);
    let day = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"].get(wd as usize).unwrap_or(&"");
    format!("{} {:04}-{:02}-{:02} {:02}:{:02}", day, y, mo, d, h, mi)
}

/// Tasks can be written by hand, so the text is cleaned here too.
fn one_line(s: &str) -> String {
    sanitize::clean(s).split_whitespace().collect::<Vec<_>>().join(" ")
}

fn cut(s: &str, n: usize) -> String {
    if s.chars().count() > n {
        format!("{}…", s.chars().take(n).collect::<String>())
    } else {
        s.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// An empty data folder that is deleted at the end.
    struct Root(PathBuf);

    impl Root {
        fn new(tag: &str) -> Self {
            let d = std::env::temp_dir().join(format!("kestrel-schedule-tools-{}-{}", tag, std::process::id()));
            let _ = fs::remove_dir_all(&d);
            fs::create_dir_all(&d).unwrap();
            Root(d)
        }

        fn call(&self, name: &str, args: &str) -> (String, String) {
            run(&self.0, &ToolCall { id: "1".into(), name: name.into(), arguments: args.into() })
        }

        fn add(&self, args: &str) -> String {
            self.call("schedule_task", args).1
        }

        fn tasks(&self) -> Vec<Task> {
            config::list(&self.0).unwrap()
        }
    }

    impl Drop for Root {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const NEWS: &str = r#"{"name":"news","schedule":"daily 09:00","prompt":"Read example.org and say what is new."}"#;

    #[test]
    fn definitions_are_short_and_say_what_matters() {
        let defs = tool_defs();
        let names: Vec<_> = defs.iter().map(|d| d.get("function").unwrap().get_str("name").unwrap()).collect();
        assert_eq!(names, ["schedule_task", "list_schedules", "remove_schedule"]);
        assert!(names.iter().all(|n| is_schedule_tool(n)) && !is_schedule_tool("bash"));
        let all: String = defs.iter().map(Val::to_json).collect();
        for s in ["daily HH:MM", "weekly mon HH:MM", "interval Nh", "once YYYY-MM-DD HH:MM", "read-only", "nobody watches", "does not see this chat"] {
            assert!(all.contains(s), "{}", s);
        }
        assert!(all.len() < 2500, "{}", all.len());
    }

    #[test]
    fn a_new_task_gets_safe_defaults_and_a_clear_answer() {
        let r = Root::new("new");
        let (line, out) = r.call("schedule_task", NEWS);
        assert_eq!(line, "◆ schedule_task news · daily 09:00");
        for s in ["Scheduled \"news\"", "09:00 local time", "next start of kestrel", "docs/usage/schedules.md", "/schedule inbox"] {
            assert!(out.contains(s), "{}", out);
        }
        assert!(!out.contains("Replaced"), "{}", out);
        let t = &r.tasks()[0];
        assert_eq!((t.tools, t.profile.as_str(), t.notify, t.low_ram, t.paused), (ToolScope::Web, "short", Notify::OnChange, true, false));
        assert_eq!(t.prompt, "Read example.org and say what is new.");
    }

    #[test]
    fn all_values_are_kept() {
        let r = Root::new("values");
        let args = format!(
            r#"{{"name":"todo","schedule":"once 2099-01-05 08:30","prompt":"List TODOs.","tools":"readonly","profile":"deep","notify":"always","cwd":"{}"}}"#,
            r.0.display()
        );
        let out = r.add(&args);
        assert!(out.contains("Next run: Mon 2099-01-05 08:30"), "{}", out);
        let t = &r.tasks()[0];
        assert_eq!((t.tools, t.profile.as_str(), t.notify), (ToolScope::Readonly, "deep", Notify::Always));
        assert_eq!(t.cwd.as_deref(), Some(r.0.as_path()));
    }

    #[test]
    fn an_existing_name_is_replaced_and_the_answer_says_so() {
        let r = Root::new("replace");
        r.add(NEWS);
        let out = r.add(r#"{"name":"news","schedule":"interval 6h","prompt":"Other task."}"#);
        assert!(out.starts_with("Replaced the existing task \"news\" (it was: daily 09:00"), "{}", out);
        assert!(out.contains("Read example.org") && out.contains("Tell the user"), "{}", out);
        let tasks = r.tasks();
        assert_eq!((tasks.len(), tasks[0].prompt.as_str()), (1, "Other task."));
    }

    #[test]
    fn wrong_values_are_errors_and_save_nothing() {
        let r = Root::new("wrong");
        let with = |extra: &str| format!(r#"{{"name":"a","schedule":"daily 09:00","prompt":"x",{}}}"#, extra);
        for (args, word) in [
            (with(r#""tools":"full""#), "none, web or readonly"),
            (with(r#""tools":"bash""#), "none, web or readonly"),
            (with(r#""tools":"""#), "none, web or readonly"),
            (with(r#""tools":["bash"]"#), "must be text"),
            (with(r#""profile":"max""#), "plain, short or deep"),
            (with(r#""notify":"email""#), "on_change"),
            (with(r#""cwd":"/""#), "readonly"),
            (with(r#""tools":"readonly","cwd":"src""#), "absolute"),
            (with(r#""tools":"readonly","cwd":"/no/such/folder""#), "exists"),
            (r#"{"name":"a","schedule":"every morning","prompt":"x"}"#.into(), "daily HH:MM"),
            (r#"{"name":"a","schedule":"once 2001-01-01 08:00","prompt":"x"}"#.into(), "is over"),
            (r#"{"name":"a","schedule":"daily 09:00","prompt":"  "}"#.into(), "\"prompt\" is missing"),
            (r#"{"schedule":"daily 09:00","prompt":"x"}"#.into(), "\"name\" is missing"),
            ("not json".into(), "missing"),
        ] {
            let (line, out) = r.call("schedule_task", &args);
            assert!(out.starts_with("Error: ") && out.contains(word) && line.ends_with('✗'), "{} -> {}", args, out);
        }
        assert!(r.tasks().is_empty());
    }

    #[test]
    fn list_shows_next_runs_and_pauses() {
        let r = Root::new("list");
        assert_eq!(r.call("list_schedules", ""), ("◆ list_schedules".into(), "No scheduled tasks.".into()));
        fs::write(
            r.0.join("schedules.toml"),
            "[[task]]\nname = \"late\"\nschedule = \"interval 1h\"\nprompt = \"p\"\ncreated = 1000\n\n[[task]]\nname = \"old\"\nschedule = \"daily 07:00\"\nprompt = \"p\"\n",
        )
        .unwrap();
        r.add(NEWS);
        config::set_paused(&r.0, "old", true).unwrap();
        let out = r.call("list_schedules", "{}").1;
        let line = |name: &str| out.lines().find(|l| l.starts_with(&format!("- {}:", name))).unwrap().to_string();
        assert!(line("late").ends_with("; due now"), "{}", out);
        assert!(line("old").ends_with("; paused"), "{}", out);
        assert!(line("news").contains("; next run ") && line("news").ends_with(" 09:00"), "{}", out);
        assert!(out.contains("Read example.org"), "{}", out);
    }

    #[test]
    fn list_stays_small_with_many_long_tasks() {
        let r = Root::new("small");
        for i in 0..20 {
            r.add(&format!(r#"{{"name":"t{}","schedule":"weekly fri 18:00","prompt":"{}"}}"#, i, "x".repeat(3000)));
        }
        assert_eq!(r.tasks().len(), 20);
        let out = r.call("list_schedules", "{}").1;
        assert!(out.contains("- t19:") && out.len() < 12_000, "{}", out.len());
    }

    #[test]
    fn remove_deletes_one_task() {
        let r = Root::new("remove");
        r.add(NEWS);
        assert!(r.call("remove_schedule", r#"{"name":"other"}"#).1.starts_with("Error: "));
        assert!(r.call("remove_schedule", "{}").1.contains("\"name\" is missing"));
        assert_eq!(r.call("remove_schedule", r#"{"name":"news"}"#).1, "Removed the scheduled task \"news\".");
        assert!(r.tasks().is_empty());
    }
}
