//! Notices what goes wrong in a turn, for `/learn`. Only clear signs, and only in the user's own chat in laptop mode.

use super::edits::{is_code, ran};
use super::guard::is_refusal;
use super::Config;
use crate::engine::ToolCall;
use crate::json;
use crate::learn::{failures, Failure, Kind};
use std::collections::HashMap;

/// The same kind of error this often in a turn.
const OFTEN: u32 = 3;
/// Errors that are an answer of the user or of kestrel, and no mistake.
const NO_MISTAKE: [&str; 3] = ["Error: the user declined", "Error: not run", "Error: not done"];
/// Programs that check code or run it.
const CHECKS: [&str; 24] = [
    "cargo", "rustc", "make", "cmake", "ninja", "gcc", "g++", "cc", "clang", "clang++", "python", "python3", "pytest", "ruff", "mypy", "node", "npm", "npx", "tsc", "go", "java", "javac", "bash", "sh",
];

#[derive(Default)]
pub(super) struct Notice {
    found: Vec<(Kind, String, String)>,
    errors: HashMap<(String, String), u32>,
    /// Code was changed.
    edited: bool,
    /// The last check after that failed, with this result.
    failing: Option<(String, String)>,
}

/// Does this command check or run code, by the first word of its parts?
fn is_check(command: &str) -> bool {
    command.split(['&', '|', ';', '\n']).any(|part| {
        let word = part.split_whitespace().find(|w| !w.contains('=') && !["time", "timeout", "env", "nice"].contains(w) && w.parse::<f64>().is_err());
        word.is_some_and(|w| w.starts_with("./") || CHECKS.contains(&w.rsplit('/').next().unwrap_or(w)))
    })
}

impl Notice {
    pub(super) fn note(&mut self, c: &ToolCall, result: &str) {
        let failed = result.starts_with("Error");
        if is_refusal(result) {
            // after 3 equal errors it is the same story
            if !self.found.iter().any(|f| f.1 == c.name && matches!(f.0, Kind::Error | Kind::Repeat)) {
                self.found.push((Kind::Repeat, c.name.clone(), String::new()));
            }
            return;
        }
        match c.name.as_str() {
            "write" | "edit" if !failed && is_code(c) => (self.edited, self.failing) = (true, None),
            "bash" if self.edited && ran(result) => {
                let command = json::parse(&c.arguments).ok().and_then(|a| a.get_str("command").map(str::to_string)).unwrap_or_default();
                if is_check(&command) {
                    self.failing = failed.then(|| (c.name.clone(), result.to_string()));
                }
            }
            _ => {}
        }
        // a search that finds nothing ends with an error, too
        if !failed || NO_MISTAKE.iter().any(|n| result.starts_with(n)) || result.starts_with("Error: (no output)") {
            return;
        }
        // what windows, pages and servers say can be a stranger's text: only that there was an error
        let own = crate::agent::is_agent_tool(&c.name);
        let error = if own { Failure::new(Kind::Error, &c.name, result, "").error } else { String::new() };
        let n = self.errors.entry((c.name.clone(), failures::shape(&error))).or_default();
        *n += 1;
        if *n == OFTEN {
            self.found.push((Kind::Error, c.name.clone(), error));
        }
    }

    pub(super) fn step_limit(&mut self) {
        self.found.push((Kind::Steps, String::new(), String::new()));
    }

    /// The end of the turn. `answered`: with an answer.
    pub(super) fn finish(mut self, cfg: &Config, answered: bool) {
        let Some((data, m)) = cfg.learn_data().zip(cfg.mem()) else { return };
        if let Some((tool, result)) = self.failing.take().filter(|_| answered) {
            self.found.push((Kind::Check, tool, result));
        }
        let new = self.found.iter().map(|(kind, tool, error)| Failure::new(*kind, tool, error, &m.chat_name())).collect();
        let _ = failures::add(data, new); // a list that cannot be written is no reason to disturb the answer
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::super::ToolScope;
    use super::*;
    use crate::engine::testutil::mock_server;

    /// The kinds that one turn with these calls leaves in the list, and the errors.
    fn noticed(tag: &str, calls: &[(&str, &str)], change: impl Fn(Config) -> Config) -> Vec<(Kind, String, String)> {
        let cfg = change(mem_cfg(tag, mock_server(calls.iter().map(|(n, a)| tool(n, a, 0)).chain([done("ok", 0), done("ok", 0)]).collect())));
        talk(&cfg, "go", &[], Some(false));
        let all = failures::load(cfg.memory.as_ref().unwrap().folder());
        assert!(all.iter().all(|f| f.chat == cfg.memory.as_ref().unwrap().chat_name()));
        all.into_iter().map(|f| (f.kind, f.tool, f.error)).collect()
    }

    fn bash(cmd: &str) -> String {
        format!(r#"{{"command":{}}}"#, json::escape_str(cmd))
    }

    #[test]
    fn repeated_errors_and_calls_are_noticed_once() {
        let miss = |i: usize| bash(&format!("echo \"No module named 'm{}'\"; exit 1", i));
        let calls: Vec<String> = (0..4).map(miss).collect();
        let calls: Vec<(&str, &str)> = calls.iter().map(|c| ("bash", c.as_str())).collect();
        assert_eq!(noticed("notice", &calls, |c| c), [(Kind::Error, "bash".into(), "No module named 'm2'".into())]);
        assert!(noticed("notice", &calls[..2], |c| c).is_empty());
        let same = bash("echo same");
        assert_eq!(noticed("notice", &[("bash", same.as_str()); 6], |c| c), [(Kind::Repeat, "bash".into(), String::new())]);
        // the same error every time is one story, not two
        assert_eq!(noticed("notice", &[calls[0]; 5], |c| c).len(), 1);
        // a search without a hit, and a no of the user
        assert!(noticed("notice", &[("bash", bash("exit 1").as_str()), ("bash", bash("false").as_str()), ("bash", bash("true && false").as_str())], |c| c).is_empty());
        // text of a page or a window stays out of the list
        assert_eq!(noticed("notice", &[("open", r#"{"url":"file:///a"}"#), ("open", r#"{"url":"file:///b"}"#), ("open", r#"{"url":"file:///c"}"#)], |c| c), [(Kind::Error, "open".into(), String::new())]);
    }

    #[test]
    fn a_failed_check_after_an_edit_is_noticed() {
        let d = std::env::temp_dir().join(format!("kestrel-notice-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let write = format!(r#"{{"path":"{}/a.py","content":"x"}}"#, d.display());
        let (bad, good, look) = (bash("python3 -c 'raise ValueError(7)'"), bash("python3 -c 1"), bash("ls /none"));
        let run = |calls: &[&str]| noticed("noticecheck", &calls.iter().map(|c| (if c.contains("content") { "write" } else { "bash" }, *c)).collect::<Vec<_>>(), |c| c);
        assert_eq!(run(&[&write, &bad]), [(Kind::Check, "bash".into(), "ValueError: 7".into())]);
        for fine in [&[write.as_str(), &bad, &good][..], &[&bad], &[&write, &look], &[&write, &good]] {
            assert!(run(fine).is_empty(), "{:?}", fine);
        }
        std::fs::remove_dir_all(d).unwrap();
        assert!(is_check("cd x && RUST_LOG=1 timeout 60 cargo test") && is_check("./run") && !is_check("grep -r test .") && !is_check("cat a | head"));
    }

    #[test]
    fn the_step_limit_is_noticed() {
        let calls: Vec<String> = (0..=super::super::chat::CHAT_MAX_STEPS).map(|i| bash(&format!("echo {}", i))).collect();
        let calls: Vec<(&str, &str)> = calls.iter().map(|c| ("bash", c.as_str())).collect();
        assert_eq!(noticed("noticesteps", &calls, |c| c), [(Kind::Steps, String::new(), String::new())]);
    }

    #[test]
    fn other_modes_leave_nothing() {
        let same = bash("echo same");
        for change in [|c| Config { tools: ToolScope::Readonly, ..c }, |c| Config { plain: true, ..c }, |c| Config { chat: false, force_net: Some("none".into()), ..c }] {
            assert!(noticed("noticemodes", &[("bash", same.as_str()); 6], change).is_empty());
        }
    }
}
