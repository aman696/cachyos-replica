//! `/skills`, `/skill` and `/pack`: the commands, what goes along with a question, and the packs in the chat file. The
//! skills and packs themselves are in `crate::skills`.

use super::{rules, Action, App, Block};
use crate::json::{escape_str, Val};
use crate::sanitize;
use crate::skills::packs::{self, Pack, Place};
use crate::skills::{self, State};
use std::path::Path;

const SKILLS: &str = "Usage: /skills, /skills on NAME, /skills off NAME, /skills add URL_OR_FOLDER";
const SKILL: &str = "Usage: /skill NAME QUESTION, or /skill NAME for the next question. /skills lists them.";
const PACK: &str = "Usage: /pack, /pack NAME, /pack new NAME, /pack off";

/// "12 KB"
pub(crate) fn size(bytes: u64) -> String {
    if bytes < 1_000_000 { format!("{} KB", bytes.div_ceil(1000)) } else { format!("{:.1} MB", bytes as f64 / 1e6) }
}

impl App {
    fn tell(&mut self, res: Result<String, String>) {
        match res {
            Ok(t) => self.meta(sanitize::clean(&t)),
            Err(e) => self.push(Block::Error(sanitize::clean(&e))),
        }
    }

    pub(super) fn skills_command(&mut self, arg: &str) {
        let trimmed = arg.trim();
        let res = if let Some(src) = trimmed.strip_prefix("add ").map(str::trim) {
            rules::skills(&self.cfg, "skills").and_then(|data| skills::add(&data, src))
        } else {
            match trimmed.split_whitespace().collect::<Vec<_>>()[..] {
                [] | ["list"] => rules::skills(&self.cfg, "skills").map(|data| skill_list(&data)),
                [on @ ("on" | "off"), name] => self.switch_skill(name, on == "on"),
                _ => Err(SKILLS.into()),
            }
        };
        self.tell(res);
    }

    /// Only from here is a skill turned on. The caller has checked that nothing runs.
    pub fn switch_skill(&mut self, name: &str, on: bool) -> Result<String, String> {
        let data = rules::skills(&self.cfg, "skills")?;
        let name = skills::switch(&data, name, on)?;
        // later the start of the prompt stays as it is; a skill that is off is not opened all the same
        let now = self.history.is_empty();
        let own = skills::is_own(&name);
        if now {
            self.cfg.skills.list_again(&data);
        }
        if !on {
            return Ok(format!("The skill {} is off.", name));
        }
        let when = if now { "Qwen opens it by itself when a question fits".to_string() } else { format!("Qwen opens it by itself from the next chat on (/clear); in this one, use /skill {}", name) };
        let who = if own { "It is one of kestrel's own" } else { "Somebody else wrote it, so kestrel asks more often once it is open" };
        Ok(format!("The skill {} is on. {}. {}.", name, when, who))
    }

    /// `/skill NAME QUESTION`: the line itself is the question of the turn, and `along` adds the skill to it.
    pub(super) fn skill_command(&mut self, line: &str) -> Action {
        let res = match skills::command(line) {
            None => match self.cfg.skills.next.take() {
                Some(name) => Ok(Err(format!("The skill {} is not used for the next question.", name))),
                None => Err(SKILL.into()),
            },
            Some((name, question)) => self.may_choose(name).map(|()| match question {
                "" => {
                    self.cfg.skills.next = Some(name.into());
                    Err(format!("The skill {} goes along with your next question. /skill alone takes it back.", name))
                }
                q => Ok(format!("/skill {} {}", name, q)),
            }),
        };
        match res {
            Ok(Ok(question)) => return Action::Submit(question),
            Ok(Err(remark)) => self.meta(remark),
            Err(e) => self.push(Block::Error(sanitize::clean(&e))),
        }
        Action::None
    }

    /// Can this skill be used for a question? It need not be on.
    pub(super) fn may_choose(&self, name: &str) -> Result<(), String> {
        let data = rules::skills(&self.cfg, "skill")?;
        skills::InChat::default().choose(&data, name).map(drop)
    }

    /// The question, with the skill that was chosen for it before.
    pub(super) fn with_next_skill(&mut self, text: String) -> String {
        match self.cfg.skills.next.take() {
            Some(name) => format!("/skill {} {}", name, text),
            None => text,
        }
    }

    /// A message that waits takes the chosen skill at once: it is the next question, also when others wait before it.
    pub(super) fn queue_with_skill(&mut self, text: &str) -> Result<(), String> {
        let next = self.cfg.skills.next.clone();
        let text = self.with_next_skill(text.trim().into());
        self.queue(&text).inspect_err(|_| self.cfg.skills.next = next)
    }

    /// What goes along with this question of the user: the skill that it names, and packs that were loaded since the last one.
    pub fn along(&mut self, prompt: &str) -> Result<String, String> {
        let Some(data) = self.cfg.skills_data().map(Path::to_path_buf) else { return Ok(String::new()) };
        let skill = match skills::command(prompt) {
            Some((name, _)) => self.cfg.skills.choose(&data, name)?,
            None => String::new(),
        };
        Ok(self.cfg.skills.packs_to_send() + &skill)
    }

    pub(super) fn pack_command(&mut self, arg: &str) {
        let res = rules::skills(&self.cfg, "pack").and_then(|data| match arg.split_whitespace().collect::<Vec<_>>()[..] {
            [] | ["list"] => Ok(self.pack_list(&data)),
            ["off"] => Ok(self.drop_packs()),
            ["new"] => Err(PACK.into()),
            ["new", name] => packs::new(&data, name).map(|f| format!("Fill in this file, then load it with /pack {}: {}\nGood packs are short: versions, pins, your rules, one or two good examples.", name, f.display())),
            [name] => self.load_pack(&data, name),
            _ => Err(PACK.into()),
        });
        self.tell(res);
    }

    fn load_pack(&mut self, data: &Path, name: &str) -> Result<String, String> {
        let start = self.history.is_empty();
        let pack = packs::load(data, name, if start { Place::Start } else { Place::Next })?;
        if self.cfg.skills.packs.iter().any(|p| p.name == name) {
            return Err(format!("The pack {} is loaded already. After a change of its file, use /pack off first.", name));
        }
        let when = if start { "for this chat" } else { "and goes along with your next question" };
        let text = format!("The pack {} is loaded {} (about {} tokens).{}", name, when, pack.tokens(), pack.warning());
        self.cfg.skills.packs.push(pack);
        self.save_packs();
        Ok(text)
    }

    /// Out of the chat, also out of the questions that they came with.
    fn drop_packs(&mut self) -> String {
        let gone: Vec<Pack> = self.cfg.skills.drop_packs(!self.history.is_empty());
        if gone.is_empty() {
            return "No pack is loaded.".into();
        }
        for t in &mut self.history {
            gone.iter().for_each(|p| t.user = p.taken_out(&t.user));
        }
        self.save_packs();
        "The packs are out of this chat. Qwen reads it again once, which takes a moment.".into()
    }

    /// The names of the loaded packs, as JSON.
    fn packs_json(&self) -> String {
        format!("[{}]", self.cfg.skills.packs.iter().map(|p| escape_str(&p.name)).collect::<Vec<_>>().join(","))
    }

    /// Into the chat file, once it is there, so that `/resume` loads them again.
    pub(super) fn save_packs(&mut self) {
        let now = self.packs_json();
        if self.packs_saved != now && self.cfg.mem().is_some_and(|m| m.save_packs(&now)) {
            self.packs_saved = now;
        }
    }

    /// For the chat file that is open now. The packs are read again, so they are as the user has them today.
    pub(super) fn load_packs(&mut self) {
        let Some(data) = self.cfg.skills_data().map(Path::to_path_buf) else { return };
        let saved = self.cfg.mem().and_then(|m| m.saved_packs());
        let names: Vec<String> = saved.iter().filter_map(Val::as_arr).flatten().filter_map(|n| Some(n.as_str()?.to_string())).collect();
        for n in names {
            match packs::load(&data, &n, Place::Start) {
                Ok(p) => self.cfg.skills.packs.push(p),
                Err(e) => self.meta(sanitize::clean(&format!("This chat had the pack {}. {}", n, e))),
            }
        }
        self.packs_saved = self.packs_json();
        if !self.cfg.skills.packs.is_empty() {
            let names: Vec<&str> = self.cfg.skills.packs.iter().map(|p| p.name.as_str()).collect();
            let line = format!("Packs of this chat: {}.", names.join(", "));
            self.meta(line);
        }
    }

    /// Questions of the chat are gone: they became a summary or were cut off. Packs that went with them come with the next
    /// question; at the start of the prompt they would make Qwen read the whole chat again.
    pub(super) fn packs_after_cut(&mut self) {
        let there = |p: &Pack| p.is_in(&self.current_prompt) || self.history.iter().any(|t| p.is_in(&t.user));
        let gone: Vec<bool> = self.cfg.skills.packs.iter().map(|p| p.place == Place::Sent && !there(p)).collect();
        for (p, gone) in self.cfg.skills.packs.iter_mut().zip(gone) {
            if gone {
                p.place = Place::Next;
            }
        }
    }

    /// For `/status`.
    pub(super) fn skills_label(&self) -> String {
        let packs: Vec<&str> = self.cfg.skills.packs.iter().map(|p| p.name.as_str()).collect();
        [("skills", self.cfg.skills.names().join(",")), ("packs", packs.join(","))].iter().filter(|x| !x.1.is_empty()).map(|(k, v)| format!(" | {}={}", k, v)).collect()
    }

    pub(super) fn with_skills_banner(mut self) -> Self {
        let line = self.skills_line();
        if !line.is_empty() {
            self.meta(line);
        }
        self
    }

    /// Says at the start of a chat which skills are on, so that none is on without the user knowing. One line.
    pub(super) fn skills_line(&self) -> String {
        match self.cfg.skills.names() {
            [] => String::new(),
            on => format!("Skills on: {} (/skills).", on.join(", ")),
        }
    }

    fn pack_list(&self, data: &Path) -> String {
        let all = packs::list(data);
        if all.is_empty() {
            return "No packs yet. A pack is a short file with your own notes for a subject: /pack new NAME makes one.".into();
        }
        let loaded = |n: &str| self.cfg.skills.packs.iter().any(|p| p.name == n);
        let w = all.iter().map(|p| p.0.len()).max().unwrap_or(0);
        let lines: Vec<String> = all.iter().map(|(n, about, t)| format!("  {:w$}  {:6}  about {} tokens  {}", n, if loaded(n) { "loaded" } else { "" }, t, about)).collect();
        format!("Your packs:\n{}\n/pack NAME loads one for this chat, /pack off takes all out. Files: {}", lines.join("\n"), data.join("packs").display())
    }
}

fn skill_list(data: &Path) -> String {
    let l = skills::list(data);
    let folder = skills::folder(data);
    let mut s = String::new();
    if let Some(p) = &l.problem {
        s.push_str(&format!("{}.\n", p));
    }
    s.push_str("kestrel's own, for work on code:\n");
    for (k, on) in &l.own {
        s.push_str(&format!("  {:7}  {}\n           {}\n", if *on { "on" } else { "off" }, k.name, k.about));
    }
    if l.skills.is_empty() && l.broken.is_empty() {
        s.push_str("No others yet. Copy the folder of a skill (with its SKILL.md), or a whole repository of them, into the folder below.\n");
    }
    if !l.skills.is_empty() {
        s.push_str("Others, from your folder:\n");
    }
    for (k, state) in &l.skills {
        s.push_str(&format!("  {:7}  {} · {} · {}\n           {}\n", state.name(), k.name, size(k.bytes), k.source, k.description));
    }
    if l.skills.iter().any(|k| k.1 == State::Changed) {
        s.push_str("changed: its files are others than when you turned it on, so it is off. /skills on NAME turns it on as it is now.\n");
    }
    if !l.broken.is_empty() {
        s.push_str("Cannot be used:\n");
        l.broken.iter().for_each(|(at, why)| s.push_str(&format!("  {}: {}\n", at, why)));
    }
    s + &format!("/skills on|off NAME · /skill NAME QUESTION uses one now, also one that is off · Folder: {}", folder.display())
}

#[cfg(test)]
mod tests {
    use super::super::testutil::{app, enter, is_error, last};
    use super::super::{Action, App};
    use super::*;
    use crate::harness::Turn;
    use crate::turn::{ToolScope, TurnEvent};
    use std::fs;
    use std::path::PathBuf;

    fn with_skill(tag: &str) -> (App, PathBuf) {
        let mut a = app(false, true, tag);
        a.history.clear();
        let data = a.cfg.memory.as_ref().unwrap().folder().to_path_buf();
        for (at, text) in [("skills/helper/SKILL.md", "---\nname: helper\ndescription: Helps.\n---\nSKILLTEXT\n"), ("packs/board.md", "Pin 17.")] {
            fs::create_dir_all(data.join(at).parent().unwrap()).unwrap();
            fs::write(data.join(at), text).unwrap();
        }
        (a, data)
    }

    /// One turn that Qwen answers, saved as the worker does it. Returns what Qwen got.
    fn turn(a: &mut App, q: &str) -> String {
        a.start_turn(q);
        let full = format!("{}{}", q, a.along(q).unwrap());
        a.apply(TurnEvent::Attached(full.clone()));
        a.cfg.mem().unwrap().save_turn(q, "yes", &[]).unwrap();
        let route = crate::harness::RouteDecision { route: "chat".into(), profile: "plain".into(), query: String::new(), needs_research: "none".into(), reason: String::new() };
        a.apply(TurnEvent::Finished { route, answer: "yes".into() });
        full
    }

    #[test]
    fn skills_are_listed_and_switched() {
        let (mut a, data) = with_skill("skills");
        enter(&mut a, "/skills");
        assert!(last(&a).contains("off      helper") && last(&a).contains("Helps."), "{}", last(&a));
        assert!(last(&a).contains("on       fix-bug"), "{}", last(&a));
        enter(&mut a, "/skills off fix-bug");
        assert!(last(&a).contains("The skill fix-bug is off.") && !a.cfg.skills.prompt().contains("fix-bug"));
        enter(&mut a, "/skills on fix-bug");
        assert!(last(&a).contains("one of kestrel's own") && a.cfg.skills.prompt().contains("fix-bug"));
        enter(&mut a, "/skills on helper");
        assert!(!is_error(&a) && last(&a).contains("is on") && a.cfg.skills.names() == ["helper"], "an empty chat has it at once");
        fs::write(data.join("skills/helper/x"), "").unwrap();
        enter(&mut a, "/skills");
        assert!(last(&a).contains("changed") && last(&a).contains("than when you turned it on"));
        enter(&mut a, "/skills on helper");
        a.history.push(Turn { user: "q".into(), assistant: "a".into() });
        enter(&mut a, "/skills off helper");
        assert!(last(&a).contains("is off") && a.cfg.skills.names() == ["helper"], "the start of the prompt stays");
        enter(&mut a, "/skills on helper");
        assert!(last(&a).contains("next chat"));
        enter(&mut a, "/clear");
        assert!(last(&a).contains("Skills on: helper"), "{}", last(&a));
        enter(&mut a, "/status");
        assert!(last(&a).contains("skills=helper"));
        assert!(format!("{:?}", App::new(a.cfg.clone()).blocks).contains("Skills on: helper"));
        for wrong in ["/skills on", "/skills on nope", "/skills x y", "/skills on a b"] {
            enter(&mut a, wrong);
            assert!(is_error(&a), "{}", wrong);
        }
    }

    #[test]
    fn a_skill_goes_with_one_question() {
        let (mut a, data) = with_skill("skilluse");
        assert_eq!(enter(&mut a, "/skill helper do it"), Action::Submit("/skill helper do it".into()));
        assert!(turn(&mut a, "/skill helper do it").contains("SKILLTEXT"));
        assert_eq!(enter(&mut a, "/skill helper"), Action::None);
        assert_eq!(enter(&mut a, "now this"), Action::Submit("/skill helper now this".into()));
        assert_eq!(enter(&mut a, "and this"), Action::Submit("and this".into()), "only one");
        enter(&mut a, "/skill helper");
        enter(&mut a, "/skill");
        assert!(!is_error(&a) && enter(&mut a, "q") == Action::Submit("q".into()), "taken back");
        for wrong in ["/skill", "/skill nope do it"] {
            assert!(enter(&mut a, wrong) == Action::None && is_error(&a), "{}", wrong);
        }
        // asked again
        assert_eq!(a.check_question("/skill helper do that").as_deref(), Ok("/skill helper do that"));
        assert!(a.check_question("/skill helper").is_err() && a.check_question("/skill nope q").is_err() && a.check_question("/skills").is_err());
        fs::remove_dir_all(data.join("skills")).unwrap();
        assert!(a.along("/skill helper q").is_err());
    }

    #[test]
    fn a_pack_stays_with_its_chat() {
        let (mut a, _) = with_skill("packs");
        enter(&mut a, "/pack board");
        assert!(a.cfg.skills.prompt().contains("Pin 17.") && turn(&mut a, "q1") == "q1");
        enter(&mut a, "/pack");
        assert!(last(&a).contains("loaded"), "{}", last(&a));
        enter(&mut a, "/pack board");
        assert!(is_error(&a), "already");
        let name = a.cfg.memory.as_ref().unwrap().chats();
        assert!(name.is_empty(), "the open chat");
        enter(&mut a, "/clear");
        assert!(a.cfg.skills.packs.is_empty());
        let old = a.cfg.memory.as_ref().unwrap().chats()[0].name.clone();
        enter(&mut a, &format!("/resume {}", old));
        assert!(a.cfg.skills.prompt().contains("Pin 17.") && last(&a).contains("Packs of this chat: board"), "{}", last(&a));
        enter(&mut a, "/pack off");
        assert!(a.cfg.skills.packs.is_empty());
        enter(&mut a, "/clear");
        enter(&mut a, &format!("/resume {}", old));
        assert!(a.cfg.skills.packs.is_empty(), "also in the file");
    }

    #[test]
    fn a_pack_in_the_middle_comes_with_the_next_question() {
        let (mut a, _) = with_skill("packmid");
        turn(&mut a, "q1");
        enter(&mut a, "/pack board");
        assert!(a.cfg.skills.prompt().is_empty(), "the start stays");
        // a turn that fails at once is not in the history, so the pack goes with the next one
        a.start_turn("q2");
        a.along("q2").unwrap();
        a.apply(TurnEvent::Error("gone".into()));
        assert!(turn(&mut a, "q2").contains("Pin 17.") && turn(&mut a, "q3") == "q3");
        // edited: again with the question
        let id = a.last_question().unwrap().0;
        a.rewind(id).unwrap();
        assert!(turn(&mut a, "q3") == "q3", "it is still in q2");
        let q2 = a.blocks.iter().position(|b| matches!(b, Block::User(t) if t == "q2")).unwrap();
        a.rewind(a.turn_at(q2 + a.blocks[q2 + 1..].iter().position(|b| matches!(b, Block::User(t) if t == "q2")).map_or(0, |n| n + 1)).unwrap()).unwrap();
        assert!(turn(&mut a, "new q2").contains("Pin 17."));
        // a summary takes it away: then it comes again, and the start still stays
        turn(&mut a, "q4");
        turn(&mut a, "q5");
        a.apply(TurnEvent::Compacted { turns: 2, summary: "SUM".into() });
        assert!(a.cfg.skills.prompt().is_empty());
        assert!(turn(&mut a, "q5b").contains("Pin 17.") && turn(&mut a, "q5c") == "q5c");
        enter(&mut a, "/pack off");
        // out of the questions, too
        enter(&mut a, "/pack board");
        assert!(turn(&mut a, "q6").contains("Pin 17."));
        enter(&mut a, "/pack off");
        assert!(a.history.iter().all(|t| !t.user.contains("Pin 17.")) && a.history.last().unwrap().user == "q6");
    }

    #[test]
    fn skills_and_packs_work_while_the_model_loads() {
        let (mut a, _) = with_skill("skillload");
        a.start_first(&crate::engine::Model::default());
        for c in ["/skills", "/skills on helper", "/pack board", "/pack"] {
            enter(&mut a, c);
            assert!(!is_error(&a) && a.notice.is_none() && a.input.is_empty(), "{}: {}", c, last(&a));
        }
        assert!(a.cfg.skills.names() == ["helper"] && a.cfg.skills.prompt().contains("Pin 17."), "in the first question already");
        // a question waits; one with a skill, too, and the chosen skill goes with the next message, not with the oldest one
        for t in ["one", "/skill helper", "two", "/skill helper three"] {
            assert_eq!(enter(&mut a, t), Action::None);
            assert!(a.notice.is_none() && a.input.is_empty(), "{}", t);
        }
        let waits: Vec<_> = a.queued().iter().map(|q| q.text.as_str()).collect();
        assert_eq!(waits, ["one", "/skill helper two", "/skill helper three"]);
        enter(&mut a, "/skill nope four");
        assert!(a.notice.take().is_some_and(|n| n.contains("no skill named nope")) && a.queued().len() == 3);
        // a full queue takes neither the message nor the choice
        a.queue("four").unwrap();
        a.queue("five").unwrap();
        enter(&mut a, "/skill helper");
        enter(&mut a, "six");
        assert!(a.queued().len() == 5 && a.cfg.skills.next.as_deref() == Some("helper"));
        a.cfg.skills.next = None;
        a.end_switch(&crate::model::Switched { want: Default::default(), now: Some(Default::default()), res: Ok(true) });
        a.next_queued();
        let two = a.next_queued().unwrap();
        assert_eq!(a.send_queued(two.clone()), Action::Submit(two));
    }

    #[test]
    fn a_new_pack_is_a_file_to_fill_in() {
        let (mut a, data) = with_skill("packnew");
        enter(&mut a, "/pack new esp32");
        assert!(!is_error(&a) && data.join("packs/esp32.md").exists() && last(&a).contains("esp32.md"));
        for wrong in ["/pack new", "/pack new esp32", "/pack esp32", "/pack nope", "/pack a b", "/pack ../x"] {
            enter(&mut a, wrong);
            assert!(is_error(&a), "{}", wrong);
        }
    }

    #[test]
    fn other_modes_have_none() {
        let commands = ["/skills", "/skills on helper", "/skill helper q", "/skill helper", "/pack", "/pack board", "/pack new x"];
        let refused = |a: &mut App| {
            for c in commands {
                assert!(enter(a, c) == Action::None && is_error(a), "{}", c);
            }
            assert!(a.cfg.skills.packs.is_empty() && !a.cfg.skills.offers_tool() && a.cfg.skills.next.is_none());
            assert_eq!(a.along("/skill helper q"), Ok(String::new()));
        };
        let (mut a, _) = with_skill("skillvm");
        enter(&mut a, "/skills on helper");
        enter(&mut a, "/pack board");
        for mode in ["dark", "auto", "direct", "web"] {
            enter(&mut a, &format!("/mode {}", mode));
            refused(&mut a);
        }
        enter(&mut a, "/mode chat");
        assert!(a.cfg.skills.names() == ["helper"] && a.cfg.skills.packs.is_empty());
        for tools in [ToolScope::Readonly, ToolScope::Web, ToolScope::None] {
            let (mut a, _) = with_skill("skilltools");
            a.cfg.tools = tools;
            refused(&mut a);
        }
    }
}
