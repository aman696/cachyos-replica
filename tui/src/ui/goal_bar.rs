//! The goal right above the input line: one line, and with Ctrl-G or `/goal status` its steps.

use super::app::App;
use crate::goal::StepState;
use crate::sanitize::clean;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

/// `s` in at most `w` columns, with an ellipsis if something is missing.
fn cut(s: &str, w: usize) -> String {
    if s.width() <= w {
        return s.to_string();
    }
    super::view::truncate(s, w.saturating_sub(1)) + "…"
}

/// In at most `room` lines. The bar comes last, next to the input line; nothing without a goal.
pub(super) fn lines(app: &App, width: u16, room: usize) -> Vec<Line<'static>> {
    let Some(g) = app.goal().filter(|_| room > 0) else { return Vec::new() };
    let (w, dim) = (width as usize, Style::default().add_modifier(Modifier::DIM));
    let mut out = Vec::new();
    if app.goal_open {
        let steps = g.steps();
        let rows = (room - 1).min(12);
        // the step that is worked on is always in sight
        let now = steps.iter().position(|s| s.state == StepState::InProgress).unwrap_or(steps.len());
        let from = (now + 2).saturating_sub(rows).min(steps.len().saturating_sub(rows));
        for (i, s) in steps.iter().enumerate().skip(from).take(rows) {
            let note = if s.note.is_empty() { format!(" (check: {})", s.check) } else { format!(" — {}", s.note) };
            let style = match s.state {
                StepState::InProgress => app.theme.accent(),
                StepState::Blocked => app.theme.warn(),
                _ => dim,
            };
            out.push(Line::from(Span::styled(cut(&clean(&format!("  {} {}. {}{}", s.state.mark(), i + 1, s.text, note)), w), style)));
        }
    }
    let keys = match (g.active(), app.goal_open) {
        (true, false) => " · Esc pauses · Ctrl-G steps",
        (true, true) => " · Esc pauses · Ctrl-G closes",
        (false, true) => " · Ctrl-G closes",
        (false, false) => " · Ctrl-G steps",
    };
    // the keys go first when it is narrow
    let bar = format!("  {}", clean(&g.bar()).replace('\n', " "));
    let keys = if bar.width() + keys.width() <= w { keys } else { "" };
    let style = if g.active() { app.theme.accent() } else { dim };
    out.push(Line::from(vec![Span::styled(cut(&bar, w), style), Span::styled(keys, dim)]));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::goal::{Goal, Shared};
    use crate::turn::Config;

    #[test]
    fn the_bar_fits_and_the_list_shows_the_present_step() {
        let mut g = Goal::new("make it work", 25).unwrap();
        g.begin_round(false);
        let steps: Vec<String> = (1..=15).map(|i| format!(r#"{{"text":"part {}","check":"run \\u001b[2Jit"}}"#, i)).collect();
        let mut app = App::new(Config { chat: true, ..Default::default() });
        assert!(lines(&app, 80, 9).is_empty(), "no goal, no line");
        app.cfg.goal = Some(Shared::new(g));
        let text = |app: &App, w, room| lines(app, w, room).iter().map(|l| l.to_string()).collect::<Vec<_>>();
        assert_eq!(text(&app, 80, 9), ["  Goal: making a plan (round 1 of 25) · Esc pauses · Ctrl-G steps"]);
        app.goal().unwrap().update(&format!(r#"{{"action":"plan","steps":[{}]}}"#, steps.join(","))).unwrap();
        assert_eq!(text(&app, 80, 9), ["  Goal 1/15: part 1 (round 1 of 25) · Esc pauses · Ctrl-G steps"]);
        app.goal_open = true;
        for n in 1..=9 {
            app.goal().unwrap().note(n, crate::goal::Outcome::Worked(n));
            app.goal().unwrap().update(&format!(r#"{{"action":"step","step":{},"state":"done","note":"saw {}"}}"#, n, n)).unwrap();
        }
        for (w, room) in [(80, 9), (30, 4), (12, 3), (5, 2), (80, 40)] {
            let t = text(&app, w, room);
            assert!(t.len() <= room.min(13) && t.iter().all(|l| l.width() <= w as usize), "{} {} {:?}", w, room, t);
            assert!(room < 3 || w < 30 || t.iter().any(|l| l.starts_with("  ▸ 10. part 10")), "{:?}", t);
            assert!(!t.concat().contains('\u{1b}'));
        }
        assert!(lines(&app, 80, 0).is_empty());
        app.goal().unwrap().pause("You stopped it.");
        assert_eq!(text(&app, 80, 1), ["  Goal 10/15 paused: You stopped it. · Ctrl-G closes"]);
    }
}
