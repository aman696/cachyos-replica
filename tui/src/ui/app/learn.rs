//! `/learn`: the lists, saving a test, and starting the comparison, which runs beside the screen (`crate::learn::cycle`).
//! Also what the screen itself notices: `/undo` right after an answer, and failed rounds of a goal.

use super::{rules, saved, Action, App, Block};
use crate::learn::{self, cases, failures, rules as kept, Failure, Kind};
use crate::sanitize;
use std::path::Path;

const USAGE: &str = "Usage: /learn, /learn forget, /learn test NAME FILE... -- CHECK COMMAND, /learn forget NAME, /learn try NAME or NUMBER, /learn rules, /learn drop NUMBER";
/// Groups of failures in the list.
const SHOWN: usize = 15;

impl App {
    pub(super) fn learn_command(&mut self, arg: &str) -> Action {
        match self.learn_order(arg) {
            Ok((text, action)) => {
                if !text.is_empty() {
                    self.meta(sanitize::clean(&text));
                }
                action
            }
            Err(e) => {
                self.push(Block::Error(sanitize::clean(&e)));
                Action::None
            }
        }
    }

    fn learn_order(&mut self, arg: &str) -> Result<(String, Action), String> {
        let data = rules::learn(&self.cfg)?;
        let (cmd, rest) = arg.split_once(char::is_whitespace).map_or((arg, ""), |(c, r)| (c, r.trim()));
        let text = match (cmd, rest) {
            ("" | "list", "") => overview(&data),
            ("forget", "") => failures::forget(&data).map(|()| "The list of failures is empty now. Tests and rules stay.".to_string())?,
            ("forget", name) => cases::delete(&data, name).map(|()| format!("The test {} is deleted.", name))?,
            ("test", line) => self.save_test(&data, line)?,
            ("rules", "") => rule_list(&data)?,
            ("drop", n) => {
                let gone = kept::drop(&data, n.parse().map_err(|_| USAGE)?)?;
                self.rules_changed();
                format!("Out: {}\n{}", gone.text, if self.history.is_empty() { "Qwen does not see it any more." } else { "New chats do not have it any more. This chat keeps it until /clear." })
            }
            ("try", word) => {
                if self.cfg.no_model {
                    return Err("No model is running. /model NAME starts one.".into());
                }
                return Ok((String::new(), Action::Learn(word.into())));
            }
            _ => return Err(USAGE.into()),
        };
        Ok((text, Action::None))
    }

    /// An empty chat gets the rules as they are now; another one keeps the start of its prompt.
    pub(super) fn rules_changed(&mut self) {
        if self.history.is_empty() {
            self.cfg.load_rules();
        }
    }

    fn save_test(&mut self, data: &Path, line: &str) -> Result<String, String> {
        if line.is_empty() {
            return Err(cases::USAGE.into());
        }
        let question = self.last_question().ok_or("There is no question in this chat that can become a test. (One of a goal or about an image cannot.)")?.1;
        if crate::skills::command(&question).is_some() {
            return Err("The last question uses a skill, and tests run without skills. Ask it without one first.".into());
        }
        let chat = self.cfg.mem().map(|m| m.chat_name()).unwrap_or_default();
        let about = failures::load(data).into_iter().rfind(|f| f.chat == chat);
        // files as they were for this question, not as the answer left them
        let last = self.undo.last().filter(|_| self.fresh_changes);
        cases::save(data, &saved::cwd(), line, &question, about, &|p| last.and_then(|s| s.before(p)))
    }

    /// Something that only the screen knows of.
    pub(super) fn note_failure(&mut self, kind: Kind, error: &str) {
        if let Some((data, m)) = self.cfg.learn_data().zip(self.cfg.mem()) {
            let _ = failures::add(data, vec![Failure::new(kind, "", error, &m.chat_name())]);
        }
    }
}

fn numbered(n: usize) -> String {
    if n == 1 { "1 time".into() } else { format!("{} times", n) }
}

fn overview(data: &Path) -> String {
    let groups = failures::groups(&failures::load(data));
    let mut s = if groups.is_empty() { "Nothing went wrong since the list was made (or it was cleared).\n".to_string() } else { "What went wrong, the most frequent first:\n".into() };
    for (i, g) in groups.iter().take(SHOWN).enumerate() {
        s += &format!("  {}  {}, last on {}: {}\n", i + 1, numbered(g.count), g.newest.day, g.newest.text());
    }
    if groups.len() > SHOWN {
        s += &format!("  and {} other kinds\n", groups.len() - SHOWN);
    }
    let names = cases::names(data);
    s += &format!("Tests: {}\n", if names.is_empty() { "none. /learn test NAME FILE... -- CHECK COMMAND makes one of the last question".into() } else { names.join(", ") });
    let rules = kept::load(data).map_or_else(|e| e, |r| r.len().to_string());
    s + &format!("Rules: {}\n/learn try NAME or NUMBER looks for a rule that helps · /learn rules · /learn forget clears the list · Files: {}", rules, learn::folder(data).display())
}

fn rule_list(data: &Path) -> Result<String, String> {
    let all = kept::load(data)?;
    if all.is_empty() {
        return Ok("No rules yet. /learn try looks for one, and keeps it only if a test passes more often with it and you say yes.".into());
    }
    let one = |(i, r): (usize, &kept::Rule)| format!("  {}  {}\n     {}: test {} passed {} of {} times without it, {} with it\n", i + 1, r.text, r.day, r.test, r.before, r.runs, r.after);
    Ok(format!("Rules that Qwen sees in every new chat in laptop mode:\n{}/learn drop NUMBER takes one out.", all.iter().enumerate().map(one).collect::<String>()))
}

#[cfg(test)]
mod tests {
    use super::super::testutil::{app, enter, is_error, last};
    use super::super::Action;
    use super::*;
    use crate::harness::{RouteDecision, Turn};
    use crate::turn::{ToolScope, TurnEvent};
    use crate::undo::Snapshot;
    use std::path::PathBuf;

    fn new(tag: &str) -> (App, PathBuf) {
        let mut a = app(false, true, tag);
        a.history.clear();
        let data = a.cfg.memory.as_ref().unwrap().folder().to_path_buf();
        (a, data)
    }

    fn turn(a: &mut App, q: &str, files: Option<Snapshot>) {
        a.start_turn(q);
        if let Some(f) = files {
            a.apply(TurnEvent::Files(f));
        }
        let route = RouteDecision { route: "chat".into(), profile: "plain".into(), query: String::new(), needs_research: "none".into(), reason: String::new() };
        a.apply(TurnEvent::Finished { route, answer: "yes".into() });
    }

    #[test]
    fn the_last_question_becomes_a_test() {
        let (mut a, data) = new("learntest");
        enter(&mut a, "/learn test one -- true");
        assert!(is_error(&a) && last(&a).contains("no question"));
        turn(&mut a, "make it so", None);
        enter(&mut a, "/learn test");
        assert!(is_error(&a) && last(&a).contains("Usage"));
        assert_eq!(enter(&mut a, "/learn test one -- grep -q x out"), Action::None);
        assert!(!is_error(&a) && last(&a).contains("make it so") && last(&a).contains("grep -q x out"), "{}", last(&a));
        assert_eq!(cases::load(&data, "one").unwrap().question, "make it so");
        enter(&mut a, "/learn");
        assert!(last(&a).contains("Tests: one") && last(&a).contains("Rules: 0") && last(&a).contains("Nothing went wrong"), "{}", last(&a));
        assert_eq!(enter(&mut a, "/learn try one"), Action::Learn("one".into()));
        enter(&mut a, "/learn forget one");
        assert!(cases::names(&data).is_empty());
        turn(&mut a, "/skill helper do it", None);
        enter(&mut a, "/learn test two -- true");
        assert!(is_error(&a));
        for wrong in ["/learn x", "/learn rules 1", "/learn drop", "/learn drop 1", "/learn drop x", "/learn forget nope"] {
            assert!(enter(&mut a, wrong) == Action::None && is_error(&a), "{}", wrong);
        }
    }

    #[test]
    fn undo_right_after_an_answer_is_noticed() {
        let (mut a, data) = new("learnundo");
        std::fs::create_dir_all(&data).unwrap();
        let f = data.join("a.txt");
        let changed = || {
            std::fs::write(&f, "old").unwrap();
            let mut s = Snapshot::default();
            s.record(&f);
            std::fs::write(&f, "new").unwrap();
            s.finish()
        };
        turn(&mut a, "q", changed());
        turn(&mut a, "thanks", None);
        enter(&mut a, "/undo");
        assert!(!is_error(&a) && failures::load(&data).is_empty(), "not right after it");
        turn(&mut a, "q", changed());
        enter(&mut a, "/undo");
        let all = failures::load(&data);
        assert!(all.len() == 1 && all[0].kind == Kind::Undo && all[0].chat == a.cfg.mem().unwrap().chat_name());
        enter(&mut a, "/learn");
        assert!(last(&a).contains("1  1 time, last on") && last(&a).contains("/undo"), "{}", last(&a));
        // the test of this chat knows it
        enter(&mut a, "/learn test one -- true");
        assert_eq!(cases::load(&data, "one").unwrap().about, Some(all[0].clone()));
        enter(&mut a, "/learn forget");
        assert!(failures::load(&data).is_empty() && cases::names(&data) == ["one"]);
    }

    #[test]
    fn a_failed_round_is_noticed_and_a_stop_is_not() {
        let (mut a, data) = new("learngoal");
        for (error, n) in [("stopped", 0), ("Qwen reply timed out after 600s", 1)] {
            let Action::Submit(p) = enter(&mut a, "/goal build it") else { panic!("{}", last(&a)) };
            a.start_turn(&p);
            a.apply(TurnEvent::Error(error.into()));
            let all = failures::load(&data);
            assert!(all.len() == n && all.iter().all(|f| f.kind == Kind::Goal && f.error.contains("timed out")), "{:?}", all);
            enter(&mut a, "/goal cancel");
            enter(&mut a, "/goal cancel");
        }
    }

    #[test]
    fn rules_are_in_new_chats_and_can_be_dropped() {
        use crate::learn::cycle::{judge, Row, Score};
        let (mut a, data) = new("learnrules");
        let row = Row { test: "one".into(), before: Score { passed: 1, secs: 1.0 }, after: Score { passed: 3, secs: 1.0 } };
        let rule = "Before you finish, run the code with an empty input.";
        kept::keep(&data, judge(rule, &[row]).unwrap()).unwrap();
        // the worker of `/learn try` ends
        a.start_job();
        a.apply(TurnEvent::Idle);
        assert!(a.cfg.skills.prompt().contains(rule));
        enter(&mut a, "/learn rules");
        assert!(last(&a).contains(rule) && last(&a).contains("passed 1 of 3 times without it, 3 with it"), "{}", last(&a));
        // a chat that goes on keeps the start of its prompt
        a.history.push(Turn { user: "q".into(), assistant: "a".into() });
        enter(&mut a, "/learn drop 1");
        assert!(!is_error(&a) && a.cfg.skills.prompt().contains(rule) && last(&a).contains("until /clear"));
        enter(&mut a, "/clear");
        assert!(!a.cfg.skills.prompt().contains(rule));
    }

    #[test]
    fn other_modes_have_none_and_it_never_waits_in_the_queue() {
        let commands = ["/learn", "/learn try one", "/learn test one -- true", "/learn rules", "/learn drop 1", "/learn forget"];
        let refused = |a: &mut App| commands.iter().for_each(|c| assert!(enter(a, c) == Action::None && is_error(a), "{}", c));
        let (mut a, _) = new("learnmodes");
        for mode in ["dark", "auto", "direct", "web"] {
            enter(&mut a, &format!("/mode {}", mode));
            refused(&mut a);
        }
        for tools in [ToolScope::Readonly, ToolScope::Web, ToolScope::None] {
            let (mut a, _) = new("learnmodes");
            a.cfg.tools = tools;
            refused(&mut a);
        }
        let (mut a, _) = new("learnmodes");
        a.cfg.plain = true;
        refused(&mut a);
        let (mut a, _) = new("learnmodes");
        a.start_turn("q");
        assert!(enter(&mut a, "/learn try one") == Action::None && a.queued().is_empty() && a.queue_from_page("/learn try one").is_err());
        // Qwen has no tool for it
        let tools = crate::json::Val::Arr([crate::agent::tool_defs(), crate::memory::tool_defs(), crate::schedule::tool_defs()].concat()).to_json();
        assert!(!tools.contains("learn"));
    }
}
