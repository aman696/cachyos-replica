//! `/footprint`: starting a check, and the list of the kept results. The line is never put into the history of the input, and
//! what is shown never into the chat.

use super::{rules, Action, App, Block};
use crate::footprint::{above, store, when, Ask, Query, USAGE};
use crate::json;
use std::path::Path;

impl App {
    /// A line that is refused stays in the input line, so that it can be changed.
    pub(super) fn footprint(&mut self, arg: &str) -> Action {
        self.hidx = None;
        self.draft.clear();
        match self.footprint_command(arg) {
            Ok(action) => {
                self.set_input(String::new());
                action
            }
            Err(e) => {
                self.push(Block::Error(crate::sanitize::clean(&e)));
                Action::None
            }
        }
    }

    fn footprint_command(&mut self, arg: &str) -> Result<Action, String> {
        let vm = !self.cfg.chat;
        let (cmd, rest) = arg.split_once(char::is_whitespace).map_or((arg, ""), |(c, r)| (c, r.trim()));
        let number = |n: &str| n.parse::<usize>().map_err(|_| USAGE.to_string());
        match cmd {
            "list" if rest.is_empty() => {
                let data = rules::footprint(&self.cfg, false)?;
                self.footprints = store::list(&data, vm);
                let rows: Vec<String> = self.footprints.iter().enumerate().map(|(i, id)| row(&data, vm, i + 1, id)).collect();
                self.meta(match rows.is_empty() {
                    true => format!("No footprint results are kept{}.", if vm { " from the VM modes" } else { "" }),
                    false => format!("Footprint results, newest first:\n{}\n/footprint show N, /footprint delete N", rows.join("\n")),
                });
                Ok(Action::None)
            }
            "show" | "delete" if !rest.contains(' ') && !rest.is_empty() => {
                let data = rules::footprint(&self.cfg, false)?;
                let n = number(rest)?;
                let id = self.kept(&data, vm, n)?;
                if cmd == "delete" {
                    self.footprints.clear(); // the numbers change
                    return Ok(Action::Footprint(Box::new(Ask::Delete(id, n))));
                }
                let md = store::read(&data, vm, &id, "md")?;
                self.meta(above(&format!("result {} of {}", n, when(&id))));
                self.push(Block::Answer(crate::sanitize::clean(&md)));
                Ok(Action::None)
            }
            _ => {
                let q = Query::parse(arg)?;
                rules::footprint(&self.cfg, q.dark)?;
                Ok(Action::Footprint(Box::new(Ask::Check(q))))
            }
        }
    }

    /// The name behind a number of the last list, or of the list as it is now. A list of another mode does not count.
    fn kept(&mut self, data: &Path, vm: bool, n: usize) -> Result<String, String> {
        let now = store::list(data, vm);
        if self.footprints.is_empty() {
            self.footprints = now.clone();
        }
        let id = n.checked_sub(1).and_then(|i| self.footprints.get(i)).filter(|id| now.contains(id));
        id.cloned().ok_or(format!("There is no footprint result number {}. /footprint list shows them.", n))
    }
}

fn row(data: &Path, vm: bool, n: usize, id: &str) -> String {
    let who = store::read(data, vm, id, "json").ok().and_then(|t| Some(json::parse(&t).ok()?.get_str("searched")?.to_string()));
    format!("{}  {}  {}", n, when(id), crate::sanitize::clean(&who.unwrap_or_else(|| "(cannot be read)".into())))
}

#[cfg(test)]
mod tests {
    use super::super::testutil::{app, enter, is_error, last};
    use super::*;

    #[test]
    fn the_line_is_not_kept_and_a_wrong_one_can_be_changed() {
        let mut a = app(false, true, "footline");
        a.input_hist = vec!["old".into()];
        assert!(matches!(enter(&mut a, "/footprint janex about: Pune"), Action::Footprint(q) if matches!(&*q, Ask::Check(q) if q.handles == ["janex"])));
        assert!(a.input.is_empty() && a.input_hist == ["old"]);
        for bad in ["/footprint Jane Example", "/osint janex --dark", "/footprint", "/footprint show 7", "/footprint delete x"] {
            assert_eq!(enter(&mut a, bad), Action::None);
            assert!(is_error(&a) && a.input == bad && a.input_hist == ["old"], "{}: {}", bad, last(&a));
        }
        assert!(a.send_line("/footprint Jane Example").unwrap_err().contains("in quotes"), "the page keeps the text");
    }

    #[test]
    fn only_a_line_that_the_user_sends_starts_it() {
        let mut a = app(false, true, "footqueue");
        a.queue("/footprint janex").unwrap(); // Enter would not have queued it
        let text = a.next_queued().unwrap();
        assert_eq!(a.send_queued(text), Action::None);
        assert!(is_error(&a) && last(&a).contains("yourself") && a.input_hist.is_empty());
        a.start_turn("q");
        assert!(a.queue_from_page("/osint janex").is_err() && enter(&mut a, "/footprint janex") == Action::None && a.queued().is_empty());
        assert!(a.input == "/footprint janex" && a.input_hist.is_empty());
        // Qwen has no tool for it
        let own = json::Val::Arr([crate::agent::tool_defs(), crate::memory::tool_defs()].concat());
        let tools = format!("{}{}", crate::web::tool_defs().to_json(), own.to_json());
        assert!(!tools.contains("footprint") && !tools.contains("osint"));
    }
}
