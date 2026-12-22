//! `/schedule`: the scheduled tasks and their results, and the line at the start that says that results are waiting.

use super::{Action, App, Block};
use crate::sanitize;
use crate::schedule::{self, Task};
use crate::turn::ToolScope;
use std::path::{Path, PathBuf};

const USAGE: &str = "Usage: /schedule, /schedule inbox, /schedule open NUMBER, /schedule pause|resume|delete|run NAME";

impl App {
    /// The data folder, if this session may use schedules: a session with fewer tools must not start or change tasks.
    fn schedule_root(&self) -> Result<PathBuf, String> {
        if !self.cfg.chat {
            return Err("/schedule works in laptop mode only (/mode chat).".into());
        }
        if self.cfg.tools != ToolScope::Full {
            return Err("/schedule does not work with --tools web, readonly or none. Start kestrel without --tools.".into());
        }
        self.cfg.mem().map(|m| m.folder().to_path_buf()).ok_or("There is no data folder for scheduled tasks.".into())
    }

    /// For App::new: one line when results of scheduled tasks are waiting.
    pub(super) fn with_schedule_banner(mut self) -> Self {
        let n = self.schedule_root().map_or(0, |root| schedule::inbox_unread(&root).len());
        if n > 0 {
            self.meta(format!("{} scheduled task update{} waiting — view with /schedule inbox", n, if n == 1 { "" } else { "s" }));
        }
        self
    }

    pub(super) fn schedule(&mut self, arg: &str) -> Action {
        match self.schedule_root().and_then(|root| self.schedule_command(&root, arg)) {
            Ok(action) => action,
            Err(e) => {
                self.push(Block::Error(sanitize::clean(&e)));
                Action::None
            }
        }
    }

    fn schedule_command(&mut self, root: &Path, arg: &str) -> Result<Action, String> {
        let (cmd, name) = arg.split_once(char::is_whitespace).map_or((arg, ""), |(c, n)| (c, n.trim()));
        let text = match (cmd.to_ascii_lowercase().as_str(), name) {
            ("" | "list", "") => task_list(root)?,
            ("inbox", "") => self.inbox(root),
            ("open", which) if !which.is_empty() => {
                let file = self.inbox_file(root, which)?;
                self.put_run(root, &file)?;
                return Ok(Action::None);
            }
            ("pause", n) if !n.is_empty() => {
                find(root, n)?;
                schedule::set_paused(root, n, true)?;
                format!("Paused {}. Go on: /schedule resume {}", n, n)
            }
            ("resume", n) if !n.is_empty() => {
                find(root, n)?;
                schedule::set_paused(root, n, false)?;
                format!("{} is on again: {}.", n, state(root, &find(root, n)?))
            }
            ("delete", n) if !n.is_empty() => {
                find(root, n)?;
                schedule::remove(root, n)?;
                format!("Deleted the task {}. Its saved results stay.", n)
            }
            ("run", n) if !n.is_empty() => {
                let task = find(root, n)?;
                if self.cfg.no_model {
                    return Err("No model is running. /model NAME starts one.".into());
                }
                return Ok(Action::RunTask(task.name));
            }
            _ => return Err(USAGE.into()),
        };
        self.meta(sanitize::clean(&text));
        Ok(Action::None)
    }

    /// A result that has just come in.
    pub(crate) fn show_run(&mut self, file: &str) {
        if let Err(e) = self.schedule_root().and_then(|root| self.put_run(&root, file)) {
            self.push(Block::Error(sanitize::clean(&e)));
        }
    }

    /// Web text: it goes on the screen only, never into `history`, so Qwen does not get it and no mark is needed.
    fn put_run(&mut self, root: &Path, file: &str) -> Result<(), String> {
        let text = schedule::show_run(root, file)?;
        self.meta(format!("Result of a scheduled task ({}). Qwen does not see it here; to talk about it, ask Qwen to read the last result of the task.", sanitize::clean(file)));
        self.push(Block::Answer(sanitize::clean(&text)));
        Ok(())
    }

    fn inbox(&mut self, root: &Path) -> String {
        let runs = schedule::inbox_unread(root);
        self.listed = runs.iter().map(|r| r.file.clone()).collect();
        if runs.is_empty() {
            return "No new results of scheduled tasks.".into();
        }
        let list: String = runs.iter().enumerate().map(|(i, r)| format!("{}  {}  {}\n", i + 1, schedule::time_text(r.time), r.name)).collect();
        format!("New results of scheduled tasks, newest first:\n{}Read one: /schedule open NUMBER", list)
    }

    /// The file behind a number of the last list, so that a result that came later does not shift the numbers; or the
    /// name of a file.
    fn inbox_file(&mut self, root: &Path, which: &str) -> Result<String, String> {
        let Ok(n) = which.parse::<usize>() else {
            // show_run looks at the name, too; a path has no business here.
            return if is_run(which) { Ok(which.into()) } else { Err(format!("{:?} is not a number of /schedule inbox.", which)) };
        };
        if self.listed.is_empty() {
            self.listed = schedule::inbox_unread(root).into_iter().map(|r| r.file).collect();
        }
        if self.listed.iter().any(|f| !is_run(f)) {
            return Err("The last list was the one of /resume. Show the results first: /schedule inbox".into());
        }
        let file = n.checked_sub(1).and_then(|i| self.listed.get(i)).cloned();
        file.ok_or(format!("There is no result number {}. /schedule inbox lists the new ones.", n))
    }

    /// `/resume` and `/schedule inbox` share `listed`: a number must not mean a line of the other list.
    pub(super) fn drop_listed_runs(&mut self) {
        if self.listed.iter().any(|f| is_run(f)) {
            self.listed.clear();
        }
    }
}

/// Is it the name of a file in schedules/runs? Names of chats have no ending.
fn is_run(name: &str) -> bool {
    name.ends_with(".md") && !name.contains('/')
}

fn find(root: &Path, name: &str) -> Result<Task, String> {
    let tasks = schedule::list(root)?;
    let names = tasks.iter().map(|t| t.name.as_str()).collect::<Vec<_>>().join(", ");
    let known = if names.is_empty() { "There are no tasks yet.".into() } else { format!("Tasks: {}", names) };
    tasks.into_iter().find(|t| t.name == name).ok_or(format!("There is no task named {:?}. {}", name, known))
}

fn state(root: &Path, task: &Task) -> String {
    let now = schedule::now();
    if task.paused {
        return "paused".into();
    }
    if schedule::due_tasks(root, now).is_ok_and(|due| due.iter().any(|(t, _)| t.name == task.name)) {
        return "due now".into();
    }
    schedule::next_time(&task.when, now).map_or("its time is over".into(), |t| format!("next {}", schedule::time_text(t)))
}

fn task_list(root: &Path) -> Result<String, String> {
    let tasks = schedule::list(root)?;
    if tasks.is_empty() {
        return Ok(format!("No scheduled tasks yet. Ask Qwen for one, or write it into {}", root.join("schedules.toml").display()));
    }
    let w = tasks.iter().map(|t| t.name.len()).max().unwrap_or(0);
    let mut s = String::from("Scheduled tasks:\n");
    for t in &tasks {
        s.push_str(&format!("  {:w$}  {} · {} · tools: {}\n", t.name, schedule::when_text(&t.when), state(root, t), scope(t.tools)));
    }
    s.push_str(&format!("New results: {} (/schedule inbox) · Change: /schedule pause|resume|delete|run NAME", schedule::inbox_unread(root).len()));
    Ok(s)
}

fn scope(t: ToolScope) -> &'static str {
    match t {
        ToolScope::Full => "full",
        ToolScope::Readonly => "readonly",
        ToolScope::Web => "web",
        ToolScope::None => "none",
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::{app, enter, is_error, last};
    use super::*;
    use crate::memory::Memory;
    use crate::turn::Config;
    use std::fs;

    const TASKS: &str = "# mine\n[[task]]\nname = \"news\"\nschedule = \"daily 09:00\"\nprompt = \"What is new?\"\n\n[[task]]\nname = \"todo\"\nschedule = \"interval 6h\"\nprompt = \"Look.\"\ntools = \"readonly\"\npaused = true\n\n[[task]]\nname = \"later\"\nschedule = \"once 2099-01-02 03:04\"\nprompt = \"Hi.\"\ntools = \"none\"\n";

    fn root(a: &App) -> PathBuf {
        a.cfg.memory.as_ref().unwrap().folder().to_path_buf()
    }
    fn with_tasks(tag: &str) -> App {
        let a = app(false, true, tag);
        fs::create_dir_all(root(&a)).unwrap();
        fs::write(root(&a).join("schedules.toml"), TASKS).unwrap();
        a
    }
    /// Results of the hours in `hours`, oldest first, all unread.
    fn results(root: &Path, hours: &[u32]) {
        fs::create_dir_all(root.join("schedules/runs")).unwrap();
        let mut runs = Vec::new();
        for h in hours {
            let file = format!("2026-12-21_{:02}00_news.md", h);
            fs::write(root.join("schedules/runs").join(&file), format!("# news\n\nRun: 2026-12-21 {:02}:00 · planned: 2026-12-21 {:02}:00\n\nresult of hour {}\n", h, h, h)).unwrap();
            runs.push(format!(r#"{{"file":"{}","name":"news","time":{},"read":false}}"#, file, 1_797_811_200 + h * 3600));
        }
        fs::write(root.join("schedules/inbox.json"), format!(r#"{{"version":1,"runs":[{}]}}"#, runs.join(","))).unwrap();
    }
    fn answers(a: &App) -> Vec<&str> {
        a.blocks.iter().filter_map(|b| if let Block::Answer(t) = b { Some(t.as_str()) } else { None }).collect()
    }

    #[test]
    fn the_list_shows_every_task() {
        let mut a = app(false, true, "schedempty");
        enter(&mut a, "/schedule");
        assert!(last(&a).contains("No scheduled tasks yet") && !is_error(&a), "{}", last(&a));
        let mut a = with_tasks("schedlist");
        for c in ["/schedule", "/schedule list", "/SCHEDULE List"] {
            assert_eq!(enter(&mut a, c), Action::None);
            let Some(Block::Meta(t)) = a.blocks.last() else { panic!("{}", last(&a)) };
            let line = |n: &str| t.lines().find(|l| l.trim_start().starts_with(n)).unwrap_or_else(|| panic!("{}", t));
            assert!(line("news").contains("daily 09:00 · ") && line("news").ends_with("tools: web") && !line("news").contains("paused"), "{}", t);
            assert!(line("todo").contains("interval 6h · paused · tools: readonly"), "{}", t);
            assert!(line("later").contains("once 2099-01-02 03:04 · next 2099-01-02 03:04 · tools: none"), "{}", t);
        }
    }

    #[test]
    fn a_broken_file_shows_its_error() {
        let mut a = with_tasks("schedbroken");
        fs::write(root(&a).join("schedules.toml"), TASKS.replace("\"readonly\"", "\"full\"")).unwrap();
        for c in ["/schedule", "/schedule run news", "/schedule pause news", "/schedule resume news", "/schedule delete news"] {
            assert_eq!(enter(&mut a, c), Action::None);
            assert!(is_error(&a) && last(&a).contains("full"), "{}: {}", c, last(&a));
        }
    }

    #[test]
    fn tasks_are_paused_resumed_deleted_and_run() {
        let mut a = with_tasks("schedchange");
        let paused = |a: &App, n: &str| schedule::list(&root(a)).unwrap().into_iter().find(|t| t.name == n).map(|t| t.paused);
        enter(&mut a, "/schedule pause news");
        assert!(!is_error(&a) && paused(&a, "news") == Some(true), "{}", last(&a));
        assert_eq!(enter(&mut a, "/schedule run news"), Action::RunTask("news".into()), "by hand also when paused");
        enter(&mut a, "/schedule resume  todo ");
        assert!(!is_error(&a) && paused(&a, "todo") == Some(false) && last(&a).contains("todo is on again"), "{}", last(&a));
        enter(&mut a, "/schedule delete later");
        assert!(!is_error(&a) && paused(&a, "later").is_none() && paused(&a, "news").is_some(), "{}", last(&a));
        for c in ["pause", "resume", "delete", "run"] {
            assert_eq!(enter(&mut a, &format!("/schedule {} later", c)), Action::None);
            assert!(is_error(&a) && last(&a).contains("no task named") && last(&a).contains("news, todo"), "{}", last(&a));
            assert_eq!(enter(&mut a, &format!("/schedule {}", c)), Action::None);
            assert!(is_error(&a) && last(&a).contains("Usage"), "{}", last(&a));
        }
        for c in ["/schedule list x", "/schedule inbox x", "/schedule open", "/schedule add x"] {
            enter(&mut a, c);
            assert!(is_error(&a) && last(&a).contains("Usage"), "{}", last(&a));
        }
        a.cfg.no_model = true;
        assert_eq!(enter(&mut a, "/schedule run news"), Action::None);
        assert!(is_error(&a) && last(&a).contains("/model NAME"));
    }

    #[test]
    fn numbers_belong_to_the_list_that_was_shown() {
        let mut a = with_tasks("schedopen");
        enter(&mut a, "/schedule inbox");
        assert!(last(&a).contains("No new results"), "{}", last(&a));
        results(&root(&a), &[1, 2]);
        enter(&mut a, "/schedule inbox");
        assert!(last(&a).contains("1  2026-12-2") && last(&a).contains("2  2026-12-2"), "{}", last(&a));
        results(&root(&a), &[1, 2, 3]);
        let history = a.history.len();
        for (n, hour) in [("1", 2), ("2", 1), ("1", 2)] {
            enter(&mut a, &format!("/schedule open {}", n));
            assert!(answers(&a).last().unwrap().contains(&format!("result of hour {}", hour)), "{}: {:?}", n, answers(&a));
        }
        assert_eq!(a.history.len(), history, "Qwen does not get it");
        assert_eq!(schedule::inbox_unread(&root(&a)).len(), 1, "the others are read");
        for c in ["0", "3", "nope", "../../x.md", "2026-01-01_0000_no.md"] {
            enter(&mut a, &format!("/schedule open {}", c));
            assert!(is_error(&a), "{}: {}", c, last(&a));
        }
    }

    #[test]
    fn a_result_that_comes_in_is_shown_and_read() {
        let mut a = with_tasks("schednew");
        results(&root(&a), &[1]);
        let file = schedule::inbox_unread(&root(&a))[0].file.clone();
        let history = a.history.len();
        a.show_run(&file);
        assert!(answers(&a).last().unwrap().contains("result of hour 1") && a.history.len() == history, "{:?}", answers(&a));
        assert!(schedule::inbox_unread(&root(&a)).is_empty());
        a.show_run("../x.md");
        assert!(is_error(&a));
    }

    #[test]
    fn open_without_a_list_keeps_its_numbers() {
        let mut a = with_tasks("schednolist");
        results(&root(&a), &[1, 2]);
        for (n, hour) in [("1", 2), ("2", 1)] {
            enter(&mut a, &format!("/schedule open {}", n));
            assert!(answers(&a).last().is_some_and(|t| t.contains(&format!("result of hour {}", hour))), "{}", last(&a));
        }
    }

    #[test]
    fn numbers_of_resume_and_inbox_do_not_mix() {
        let mut a = with_tasks("schedmix");
        a.cfg.memory.as_ref().unwrap().save_turn("build the rover", "Motor pin 17.", &[]).unwrap();
        results(&root(&a), &[1]);
        enter(&mut a, "/clear"); // only finished chats are listed
        enter(&mut a, "/resume");
        enter(&mut a, "/schedule open 1");
        assert!(is_error(&a) && last(&a).contains("/schedule inbox"), "{}", last(&a));
        enter(&mut a, "/schedule inbox");
        enter(&mut a, "/resume 1");
        assert_eq!(a.history[0].assistant, "Motor pin 17.");
    }

    #[test]
    fn not_in_the_vm_and_not_with_fewer_tools() {
        for (chat, tools) in [(false, ToolScope::Full), (true, ToolScope::Web), (true, ToolScope::Readonly), (true, ToolScope::None)] {
            let mut a = with_tasks("schedscope");
            (a.cfg.chat, a.cfg.tools) = (chat, tools);
            for c in ["", " inbox", " open 1", " run news", " delete news"] {
                assert_eq!(enter(&mut a, &format!("/schedule{}", c)), Action::None);
                assert!(is_error(&a) && last(&a).contains("/schedule "), "{}", last(&a));
            }
            assert!(fs::read_to_string(root(&a).join("schedules.toml")).unwrap() == TASKS);
        }
        let mut a = App::new(Config { chat: true, ..Default::default() });
        enter(&mut a, "/schedule");
        assert!(is_error(&a), "no data folder");
    }

    #[test]
    fn waiting_results_are_announced_once_at_the_start() {
        let a = app(false, true, "schedbanner");
        assert!(a.blocks.is_empty(), "nothing waits");
        let new = |chat, tools| App::new(Config { chat, tools, memory: Some(Memory::open(root(&a))), ..Default::default() });
        results(&root(&a), &[1]);
        assert!(last(&new(true, ToolScope::Full)).contains("1 scheduled task update waiting — view with /schedule inbox"));
        results(&root(&a), &[1, 2]);
        let b = new(true, ToolScope::Full);
        assert!(b.blocks.len() == 1 && last(&b).contains("2 scheduled task updates waiting"), "{:?}", b.blocks);
        assert!(new(false, ToolScope::Full).blocks.is_empty() && new(true, ToolScope::Web).blocks.is_empty());
    }
}
