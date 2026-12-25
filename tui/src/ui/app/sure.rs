//! `/sure QUESTION`: checks what it needs and starts it as a turn. The work itself is in `turn/sure/`.

use super::{rules, Action, App, Block};
use crate::turn::SURE;

const USAGE: &str = "/sure QUESTION: kestrel checks the answer with your tests, with calculations or with quotes, and says at the end what was checked. It takes up to 4 minutes, Esc stops it. For code, \"tests: COMMAND\" names your tests.";

impl App {
    /// `/sure` while nothing runs. `line`: as the user typed it.
    pub(super) fn sure(&mut self, line: &str, question: &str) -> Action {
        if question.is_empty() {
            self.meta(USAGE);
            return Action::None;
        }
        let refused = match rules::sure(&self.cfg) {
            Ok(()) if self.cfg.no_model => Some("No model is running. /model NAME starts one.".into()),
            Ok(()) => self.names_a_file(question),
            Err(e) => Some(e),
        };
        if let Some(why) = refused {
            self.push(Block::Error(why));
            self.input_hist.pop();
            self.set_input(line.to_string());
            return Action::None;
        }
        Action::Submit(format!("{}{}", SURE, question))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn::{Config, ToolScope};

    fn enter(cfg: Config, line: &str) -> (Action, App) {
        let mut app = App::new(cfg);
        app.set_input(line.into());
        let action = app.submit();
        (action, app)
    }

    fn laptop() -> Config {
        Config { chat: true, ..Default::default() }
    }

    #[test]
    fn it_starts_a_turn_with_the_question() {
        let (a, _) = enter(laptop(), "/SURE  what is 2+2?");
        assert!(matches!(&a, Action::Submit(p) if p == "/sure what is 2+2?"), "{:?}", a);
        let (a, app) = enter(laptop(), "/sure");
        assert!(matches!(a, Action::None) && matches!(app.blocks.last(), Some(Block::Meta(t)) if t.contains("Esc stops it")));
    }

    #[test]
    fn it_is_refused_where_it_cannot_ask_or_act() {
        let refused = [
            Config { chat: false, ..laptop() }, Config { chat: false, force_net: Some("tor".into()), ..laptop() }, Config { tools: ToolScope::Web, ..laptop() }, Config { tools: ToolScope::Readonly, ..laptop() },
            Config { tools: ToolScope::None, ..laptop() }, Config { plain: true, ..laptop() }, Config { no_model: true, ..laptop() },
        ];
        for cfg in refused {
            let (a, app) = enter(cfg, "/sure q");
            assert!(matches!(a, Action::None) && matches!(app.blocks.last(), Some(Block::Error(_))) && app.input == "/sure q", "{:?}", a);
        }
    }
}
