//! Slash commands: which one runs, and those that change the mode or the settings of the session.

use super::saved::{cwd, NO_CHANGES};
use super::{rules, App, Block};
use crate::think::Think;
use crate::turn::ToolScope;

const HELP: &str = "Two modes, for every model that fits them:\n  laptop (chat)   full access to this laptop, web and deep research; never the dark web\n  VM (auto, direct, web, dark)   dark web (and web) research in a throwaway VM; no laptop access; nothing is kept but answers you save\nCommands:\n  /mode chat|auto|direct|web|dark   switch mode; dark only from a VM mode\n  /model    list the models; /model NAME switches, and the chat, notes and mode stay (llama-server models: laptop mode only)\n  /profile auto|plain|short|deep   how deep research goes, in both modes\n  /think auto|off|low|normal|high   how much Qwen thinks; auto picks by question (laptop mode)\n  /goal     /goal OBJECTIVE: Qwen makes a checklist and works on it in rounds until the goal is reached, and asks you as always; /goal status|pause|resume|cancel, also while it works. Esc pauses it (laptop mode)\n  /sure     /sure QUESTION: the most reliable answer. kestrel checks it with your tests, a second calculation or quotes, and says what was checked, what agreed and what is unsure; up to 4 minutes, Esc keeps the best answer so far (laptop mode)\n  /compact  summarise the older part of this chat now\n  /open     open the last result again (laptop mode)\n  /copy     copy the last answer to the clipboard; /copy code only its last code block (laptop mode)\n  /handoff  this chat as one text for a cloud AI, copied and saved, without what looks like a password; /handoff QUESTION sets what to ask (laptop mode)\n  /see      show Qwen the image on the clipboard; /see FILE QUESTION, /see QUESTION. A small model on the CPU describes it (laptop mode)\n  /voice    speak instead of typing (or Ctrl-R): Enter or Space ends the recording, Esc throws it away. The words go into the input line, for you to check and send; nothing leaves this laptop\n  /diff     what the last turn changed in files (laptop mode)\n  /undo     take back the file changes of the last turn, up to 10 turns; not those of shell commands (laptop mode)\n  /resume   list saved chats; /resume WORDS searches all, /resume NUMBER goes on with one (laptop mode)\n  /memory   saved notes; /memory show NAME, /memory forget NAME (laptop mode)\n  /dossier  kept answers with their sources; /dossier save NAME keeps the last answer, /dossier show NAME. VM modes have a list of their own, and there \"save this as NAME\" does the same\n  /skills   instructions for special tasks that others wrote; /skills on|off NAME. /skill NAME QUESTION uses one now (laptop mode)\n  /pack     your own notes for a subject; /pack NAME loads one for this chat, /pack new NAME makes one, /pack off (laptop mode)\n  /learn    what went wrong lately; /learn test makes a test of the last question (and says how), /learn try NAME lets Qwen propose a rule and tests it, /learn rules (laptop mode)\n  /terminals  what Qwen keeps open, such as a debugger; /terminals close NUMBER ends one (laptop mode)\n  /footprint  what the public can find about you, or about somebody who agreed: /footprint \"FULL NAME\" USERNAME EMAIL PHONE about: CITY, SCHOOL. It asks before each run; --dark also looks on the dark web (VM modes)\n  /footprint list   its results; /footprint show N, /footprint delete N. Qwen never sees them\n  /schedule  tasks that run by themselves, read-only; /schedule pause|resume|delete|run NAME (laptop mode)\n  /schedule inbox   their new results; /schedule open NUMBER shows one\n  /clear    start a new chat (saved memory stays)\n  /setup    what is installed for kestrel, and what of it is on; kestrel setup in a terminal changes it\n  /status   flags & free RAM\n  /stop     stop Qwen, like Esc\n  /quit     exit (stops the model if started here)\nStart options: --no-computer-use (Qwen may not see or use desktop windows) · --low-ram (start Qwen with less RAM) · --keep 30m (the model stays loaded after you leave) · --model NAME\nFiles: @path puts a file into the question (choose with Up/Down, insert with Tab or Enter), @path:10-20 only these lines (laptop mode)\nWhile the model loads you can write already, and commands that need no model work. What you send starts when it is ready\nWhile Qwen works, Enter puts a message into a queue of at most 5. They start by themselves after an answer that ended well; a stop or an error gives them back to you. During a goal they steer its next round\nKeys: Enter send · Alt-Enter newline · Esc stop · Ctrl-T thinking · Ctrl-R speak · Ctrl-G steps of the goal · mouse wheel or PgUp/PgDn scroll · Shift-drag selects text · Up/Down line, then history · Ctrl-A/Ctrl-E start/end of the line · Ctrl-Left/Ctrl-Right by word · Ctrl-W delete a word · Ctrl-U clear · Ctrl-D quit";

impl App {
    pub(super) fn run_slash(&mut self, cmd: &str, arg: &str) {
        match cmd.to_ascii_lowercase().as_str() {
            "quit" | "exit" | "q" => self.quit = true,
            "help" => self.meta(HELP),
            "open" => self.push(Block::Error("/open works in laptop mode only (/mode chat).".into())),
            "compact" => self.meta("This chat is too short to compact."),
            "memory" => self.memory(arg),
            "diff" | "undo" | "resume" | "copy" if !self.cfg.chat => self.push(Block::Error(rules::laptop_only(cmd))),
            "diff" => match self.undo.last().map(|s| s.diff(&cwd())) {
                None => self.meta(NO_CHANGES),
                Some(d) if d.is_empty() => self.meta("The files are as they were before the last change."),
                Some(d) => self.push(Block::Diff(d)),
            },
            "undo" => self.undo(arg),
            // An old chat can hold private text that a session with fewer tools was not meant to have.
            "resume" | "copy" if self.cfg.tools != ToolScope::Full => self.push(Block::Error(rules::all_tools_only(cmd))),
            "resume" => {
                self.drop_listed_runs();
                self.resume(arg);
            }
            "dossier" => self.dossier(arg),
            "copy" => self.copy(arg),
            "clear" => {
                self.new_chat();
                self.clear_blocks();
                self.meta(format!("Started a new chat. Saved notes and old chats are kept (/memory). {}", self.skills_line()).trim_end());
            }
            "mode" => self.set_mode(arg),
            "profile" => self.set_profile(arg),
            "think" => self.set_think(arg),
            "status" => self.show_status(),
            "skills" => self.skills_command(arg),
            "pack" => self.pack_command(arg),
            "setup" => self.meta(crate::settings::setup::overview()),
            "terminals" => self.show_terminals(arg),
            other => self.push(Block::Error(format!("Unknown command \"/{}\". Try /help.", other))),
        }
    }

    fn set_mode(&mut self, arg: &str) {
        self.give_back();
        // --tools holds for the whole session: the VM modes do not know it, and /mode chat must not bring more back.
        let limited = self.cfg.tools != ToolScope::Full;
        if limited && matches!(arg, "auto" | "direct" | "web" | "dark") {
            return self.push(Block::Error("This session was started with --tools, which works in laptop mode only. Start kestrel without it for the other modes.".into()));
        }
        if arg == "chat" {
            // Text from VM research must not reach a model that can run commands here.
            let fresh = !self.cfg.chat && !self.history.is_empty();
            let was_chat = std::mem::replace(&mut self.cfg.chat, true);
            self.cfg.force_net = None;
            self.cfg.computer_use = self.cfg.gui_in_chat && !limited;
            if !was_chat {
                self.new_chat();
            }
            let note = if fresh { ". New chat: research from the VM does not come along" } else { "" };
            let what = if limited { "still with the limits of --tools" } else { "full access to this laptop, web, no dark web" };
            self.meta(format!("Mode set to: chat ({}){}", what, note));
            return;
        }
        if self.cfg.engine.is_llama_server() && !self.cfg.no_model && matches!(arg, "auto" | "direct" | "dark") {
            let other = if arg == "dark" { "abliterated" } else { "qwen" };
            return self.push(Block::Error(format!("{}. Switch the model first: /model {}, then /mode {}.", crate::model::laptop_only(&self.cfg.engine), other, arg)));
        }
        if arg == "web" && self.cfg.chat {
            self.meta("Laptop mode already searches the web; /profile deep makes it thorough.");
            return;
        }
        let v = match arg {
            "auto" => Some(None),
            "direct" => Some(Some("none")),
            "web" => Some(Some("internet")),
            "dark" => Some(Some("tor")),
            _ => None,
        };
        match v {
            Some(n) => {
                // What was read on the laptop must not end up in a search query or in the VM.
                let was_chat = std::mem::replace(&mut self.cfg.chat, false);
                // The desktop never goes along into the VM modes.
                if std::mem::replace(&mut self.cfg.computer_use, false) {
                    crate::turn::stop_mcp();
                }
                let note = if was_chat && !self.history.is_empty() { ". New chat: what was said in laptop mode does not come along" } else { "" };
                if was_chat {
                    if let Some(m) = &self.cfg.memory {
                        m.stop_embedding();
                    }
                    self.new_chat();
                }
                self.cfg.force_net = n.map(str::to_string);
                self.meta(format!("Mode set to: {}{}", arg, note));
            }
            None => self.push(Block::Error("Usage: /mode chat|auto|direct|web|dark".into())),
        }
    }

    fn set_profile(&mut self, arg: &str) {
        match arg {
            "auto" | "" => {
                self.cfg.profile = None;
                self.meta("Profile set to: auto");
            }
            "plain" | "short" | "deep" => {
                self.cfg.profile = Some(arg.into());
                self.meta(format!("Profile set to: {}", arg));
            }
            _ => self.push(Block::Error("Usage: /profile auto|plain|short|deep".into())),
        }
    }

    fn set_think(&mut self, arg: &str) {
        if let Some(t) = Think::parse(arg) {
            self.cfg.think = t;
        } else if !arg.is_empty() {
            return self.push(Block::Error("Usage: /think auto|off|low|normal|high".into()));
        }
        let t = self.cfg.think;
        let vm = if self.cfg.chat { "" } else { ". Used in laptop mode only; VM modes have their own setting" };
        let what = match t {
            Think::Auto => "off, low, normal or high, picked for each question".to_string(),
            Think::Off => "no thinking".to_string(),
            t => format!("up to {} tokens per reply", t.budget()),
        };
        self.meta(format!("Thinking: {} ({}){}", t.name(), what, vm));
    }

    fn show_status(&mut self) {
        self.meta(self.status());
    }

    /// The line of `/status`.
    pub fn status(&self) -> String {
        let mut s = format!(
            "model={} (id {}) | mode={} | profile={} | think={} | minicheck={} | turns={} | MemAvailable={} MiB",
            self.model_label(),
            self.cfg.model,
            self.mode_label(),
            self.cfg.profile.as_deref().unwrap_or("auto"),
            self.cfg.think.name(),
            if self.cfg.use_minicheck { "on" } else { "off" },
            self.history.len(),
            mem_available_mib()
        );
        if let Some((used, limit)) = self.context() {
            s.push_str(&format!(" | context={} of {} tokens before compacting", used, limit));
        }
        s.push_str(&format!(" | compacted={}", self.compacted));
        for (on, name) in [(self.cfg.computer_use, "computer-use"), (self.cfg.low_ram, "low-ram")] {
            if on {
                s.push_str(&format!(" | {}=on", name));
            }
        }
        s.push_str(&self.skills_label());
        if let Some(t) = match self.cfg.tools {
            ToolScope::Full => None,
            ToolScope::Readonly => Some("readonly"),
            ToolScope::Web => Some("web"),
            ToolScope::None => Some("none"),
        } {
            s.push_str(&format!(" | tools={}", t));
        }
        if self.cfg.low_ram && self.cfg.engine.is_llama_server() {
            s.push_str(" (no effect on this model)");
        }
        s
    }

    /// Empty history, a new chat file, and the notes and the project as they are now.
    fn new_chat(&mut self) {
        self.give_back();
        self.history.clear();
        self.vm_pages.clear();
        self.undo.clear();
        self.begin_chat();
        if let Some(m) = &mut self.cfg.memory {
            m.new_chat();
        }
        self.cfg.load_project();
    }
}

fn mem_available_mib() -> usize {
    std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|t| t.lines().find(|l| l.starts_with("MemAvailable:")).and_then(|l| l.split_whitespace().nth(1)?.parse::<usize>().ok()))
        .map(|kb| kb / 1024)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::super::testutil::{app, enter, is_error, last};
    use super::super::Action;
    use super::*;
    use crate::harness::Turn;
    use crate::turn::Config;

    #[test]
    fn laptop_chat_does_not_go_into_the_vm() {
        for mode in ["auto", "direct", "dark"] {
            let mut a = app(false, true, &format!("leave{}", mode));
            a.history.push(Turn { user: "read my notes".into(), assistant: "PRIVATE".into() });
            enter(&mut a, &format!("/mode {}", mode));
            assert!(a.history.is_empty() && !a.cfg.chat, "{}", mode);
            // between VM modes the chat goes on
            a.history.push(Turn { user: "q".into(), assistant: "a".into() });
            enter(&mut a, "/mode dark");
            assert_eq!(a.history.len(), 1);
        }
    }

    #[test]
    fn the_embedder_ends_when_the_chat_goes_into_the_vm() {
        let mut a = app(false, true, "leaveembed");
        let (m, calls) = a.cfg.memory.take().unwrap().with_fake("a", |_, v| Ok(v), Some(std::time::Duration::from_millis(300)));
        a.cfg.memory = Some(m);
        a.cfg.mem().unwrap().remember("power", "Three cells.").unwrap();
        enter(&mut a, "/mode dark");
        std::thread::sleep(std::time::Duration::from_millis(600));
        assert!(!a.cfg.chat && calls.lock().unwrap().is_empty());
    }

    #[test]
    fn mode_chat_and_auto() {
        let mut a = App::new(Config { chat: true, ..Default::default() });
        assert_eq!(a.mode_label(), "chat");
        a.run_slash("mode", "auto");
        assert_eq!(a.mode_label(), "auto");
        assert!(!a.cfg.chat);
        a.run_slash("mode", "chat");
        assert!(a.cfg.chat && a.cfg.force_net.is_none());
    }

    #[test]
    fn laptop_mode_has_every_command_and_the_dark_web_is_in_the_vm() {
        for abliterated in [false, true] {
            let mut a = app(abliterated, true, "laptop");
            assert_eq!(enter(&mut a, "/open"), Action::OpenLast);
            assert_eq!(enter(&mut a, "/compact"), Action::Compact);
            enter(&mut a, "/memory");
            assert!(!is_error(&a), "{:?}", a.blocks.last());
            enter(&mut a, "/mode dark");
            assert!(!is_error(&a) && !a.cfg.chat && a.cfg.force_net.as_deref() == Some("tor") && a.history.is_empty(), "{:?}", a.blocks.last());
        }
    }

    #[test]
    fn vm_mode_has_compact_but_nothing_of_the_laptop() {
        for abliterated in [false, true] {
            let mut a = app(abliterated, false, "vm");
            enter(&mut a, "/mode dark");
            assert_eq!(a.mode_label(), "dark");
            assert_eq!(enter(&mut a, "/compact"), Action::Compact);
            for c in ["/open", "/memory", "/memory show x"] {
                assert_eq!(enter(&mut a, c), Action::None);
                assert!(is_error(&a), "{}", c);
            }
        }
    }

    #[test]
    fn research_text_does_not_follow_into_laptop_mode() {
        for abliterated in [false, true] {
            let mut a = app(abliterated, false, "cross");
            enter(&mut a, "/mode chat");
            assert!(a.cfg.chat && a.history.is_empty(), "the VM chat ends here");
            a.history = vec![Turn { user: "q".into(), assistant: "a".into() }];
            enter(&mut a, "/mode chat");
            assert_eq!(a.history.len(), 1, "already on the laptop: nothing is lost");
        }
    }

    #[test]
    fn computer_use_stays_on_the_laptop() {
        for wanted in [true, false] {
            let mut a = app(true, true, "gui");
            (a.cfg.computer_use, a.cfg.gui_in_chat) = (wanted, wanted);
            for m in ["dark", "auto", "direct", "web"] {
                enter(&mut a, &format!("/mode {}", m));
                assert!(!is_error(&a) && !a.cfg.chat && !a.cfg.computer_use, "{}", m);
            }
            enter(&mut a, "/mode chat");
            assert!(a.cfg.chat && a.cfg.computer_use == wanted, "back as it was");
        }
    }

    #[test]
    fn a_new_chat_removes_the_crops_of_the_old_one() {
        let mut a = app(false, true, "crops");
        let d = crate::agent::crops().unwrap();
        for c in ["/clear", "/mode auto"] {
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("a.png"), "x").unwrap();
            enter(&mut a, "/status");
            assert!(d.join("a.png").exists());
            enter(&mut a, c);
            assert!(!d.exists(), "{}", c);
        }
        let _ = std::fs::remove_dir(d.parent().unwrap());
    }

    #[test]
    fn no_command_lifts_the_limits_of_tools() {
        for tools in [ToolScope::Web, ToolScope::Readonly, ToolScope::None] {
            let mut a = App::for_tests(Config { tools, ..app(false, true, "limits").cfg });
            a.cfg.gui_in_chat = true;
            a.history = vec![Turn { user: "q".into(), assistant: "a".into() }];
            for c in ["/mode auto", "/mode direct", "/mode web", "/mode dark", "/resume", "/resume 1", "/schedule run x"] {
                assert_eq!(enter(&mut a, c), Action::None);
                assert!(is_error(&a) && a.history.len() == 1, "{}: {}", c, last(&a));
                assert!(a.cfg.chat && a.cfg.tools == tools && a.cfg.force_net.is_none(), "{}", c);
            }
            for c in ["/mode chat", "/profile deep", "/think high", "/status", "/clear"] {
                enter(&mut a, c);
                assert!(!is_error(&a) && a.cfg.chat && a.cfg.tools == tools && !a.cfg.computer_use, "{}: {}", c, last(&a));
            }
            let Action::Switch(m) = enter(&mut a, "/model miro") else { panic!("{}", last(&a)) };
            a.start_switch(&m);
            a.end_switch(&crate::model::Switched { now: Some((*m).clone()), want: *m, res: Ok(true) });
            assert!(a.cfg.engine.name == "miro" && a.cfg.tools == tools && !a.cfg.computer_use);
            enter(&mut a, "/status");
            assert!(last(&a).contains(" | tools="), "{}", last(&a));
        }
    }

    #[test]
    fn status_and_help_name_the_new_options() {
        let mut a = app(false, true, "status");
        enter(&mut a, "/status");
        assert!(!last(&a).contains("computer-use") && !last(&a).contains("low-ram"), "{}", last(&a));
        (a.cfg.computer_use, a.cfg.low_ram) = (true, true);
        enter(&mut a, "/status");
        assert!(last(&a).contains(" | computer-use=on | low-ram=on"), "{}", last(&a));
        enter(&mut a, "/help");
        let Some(Block::Meta(h)) = a.blocks.last() else { panic!() };
        for w in ["\n  /dossier ", "\n  /schedule  tasks", "\n  /schedule inbox ", "\n  /status ", "\nStart options: ", "--no-computer-use", "--low-ram", "\nKeys: "] {
            assert_eq!(h.matches(w).count(), 1, "{}", w);
        }
    }

    #[test]
    fn slash_think() {
        for abliterated in [false, true] {
            let mut a = app(abliterated, true, "think");
            enter(&mut a, "/think high");
            assert_eq!(a.cfg.think.name(), "high");
            enter(&mut a, "/think");
            assert!(format!("{:?}", a.blocks.last()).contains("high") && !is_error(&a), "says what is set");
            enter(&mut a, "/think auto");
            assert!(format!("{:?}", a.blocks.last()).contains("each question"));
            enter(&mut a, "/think high");
            enter(&mut a, "/think max");
            assert!(is_error(&a) && a.cfg.think.name() == "high");
            let mut a = app(abliterated, false, "thinkvm");
            enter(&mut a, "/think off");
            assert!(format!("{:?}", a.blocks.last()).contains("laptop mode"), "says that the VM does not use it");
        }
    }

    #[test]
    fn deep_research_and_web_stay_in_laptop_mode() {
        for abliterated in [false, true] {
            let mut a = app(abliterated, true, "deep");
            enter(&mut a, "/profile auto");
            assert!(a.cfg.chat);
            enter(&mut a, "/profile deep");
            assert!(a.cfg.chat && a.cfg.profile.as_deref() == Some("deep"));
            enter(&mut a, "/mode web");
            assert!(a.cfg.chat && a.cfg.force_net.is_none() && !is_error(&a), "the normal web needs no VM");
            let mut a = app(abliterated, false, "deepvm");
            enter(&mut a, "/mode web");
            enter(&mut a, "/profile deep");
            assert!(!a.cfg.chat && a.mode_label() == "web", "a VM session stays in the VM");
        }
    }
}
