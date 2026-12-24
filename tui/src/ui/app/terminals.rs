//! `/terminals`: the terminals that Qwen keeps open (`agent/pty/`). They belong to the chat and end with it.

use super::{rules, App, Block};
use crate::agent::Terminals;
use std::time::Instant;

fn listed(t: &Terminals) -> String {
    let lines: Vec<_> = t.list().iter().map(|l| format!("  {}  {}{}", l.id, l.command.replace('\n', " "), if l.alive { "" } else { "  (ended)" })).collect();
    match lines.is_empty() {
        true => "No terminals are open.".into(),
        false => format!("Terminals of Qwen:\n{}\n/terminals close NUMBER ends one.", lines.join("\n")),
    }
}

impl App {
    fn terminals(&self, arg: &str) -> Result<String, String> {
        let t = rules::terminals(&self.cfg)?;
        match arg.split_whitespace().collect::<Vec<_>>()[..] {
            [] => Ok(listed(t)),
            ["close", n] => {
                let id = n.parse().map_err(|_| "Usage: /terminals close NUMBER".to_string())?;
                t.close(id).map(|()| format!("Terminal {} is closed.", id))
            }
            _ => Err("Usage: /terminals, /terminals close NUMBER".into()),
        }
    }

    /// Also while Qwen works. Then it is no block, which would cut the running answer in two.
    pub(super) fn show_terminals(&mut self, arg: &str) {
        match self.terminals(arg) {
            Ok(t) | Err(t) if self.busy => self.notice = Some(t.replace('\n', " ")),
            Ok(t) => self.meta(t),
            Err(e) => self.push(Block::Error(e)),
        }
    }

    /// Closes what was not used for long. True: there is something new to show.
    pub fn tick_terminals(&self, now: Instant) -> bool {
        self.cfg.terminals.as_ref().is_some_and(|t| t.tick(now))
    }

    /// kestrel ends. It leaves without dropping anything, so this has to be called.
    pub fn end_terminals(&self) {
        if let Some(t) = &self.cfg.terminals {
            t.end();
        }
    }

    /// For the header.
    pub fn terminals_label(&self) -> Option<String> {
        match self.cfg.terminals.as_ref().map_or(0, Terminals::open) {
            0 => None,
            1 => Some("1 terminal".into()),
            n => Some(format!("{} terminals", n)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::{app, enter, is_error, last};
    use super::super::Action;
    use crate::agent::{Agent, Terminals};
    use crate::engine::ToolCall;
    use std::sync::atomic::AtomicBool;
    use std::time::Instant;

    fn open(t: &Terminals) {
        let mut a = Agent::new(std::env::temp_dir());
        (a.terminals, a.mem) = (Some(t.clone()), None);
        a.run(&ToolCall { id: "c".into(), name: "pty_open".into(), arguments: r#"{"command":"cat"}"#.into() }, &AtomicBool::new(false));
    }

    #[test]
    fn they_are_listed_closed_and_end_with_the_chat() {
        let mut a = app(false, true, "terminals");
        let t = a.cfg.terminals.clone().unwrap();
        enter(&mut a, "/terminals");
        assert!(last(&a).contains("No terminals are open") && a.terminals_label().is_none());
        open(&t);
        assert!(a.terminals_label().unwrap() == "1 terminal" && a.tick_terminals(Instant::now()));
        enter(&mut a, "/terminals");
        assert!(last(&a).contains("1  cat"), "{}", last(&a));
        for wrong in ["/terminals close x", "/terminals close 7", "/terminals x"] {
            enter(&mut a, wrong);
            assert!(is_error(&a), "{}", wrong);
        }
        // also while Qwen works, and without a block in its answer
        a.start_turn("q");
        let n = a.blocks.len();
        assert_eq!(enter(&mut a, "/terminals close 1"), Action::None);
        assert!(a.blocks.len() == n && a.notice.as_ref().unwrap().contains("is closed") && t.open() == 0 && a.queued().is_empty());
        a.busy = false;
        for end in ["/clear", "/mode auto"] {
            open(&t);
            assert_eq!(t.open(), 1);
            enter(&mut a, end);
            assert!(t.list().is_empty(), "{}", end);
        }
        enter(&mut a, "/terminals");
        assert!(is_error(&a), "a VM mode");
    }
}
