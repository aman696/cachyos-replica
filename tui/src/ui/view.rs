//! kestrel screen layout (ratatui): header, transcript, waiting messages, input box, hint line, confirm popup.

use super::app::{App, Block};
use crate::highlight::{diff, Kind, Row};
use crate::markdown::{self, Theme};
use crate::turn::StageState;
use crate::voice::mic::Phase;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block as Frame_, BorderType, Clear, Paragraph, Wrap};
use ratatui::Frame;
use unicode_width::UnicodeWidthStr;

const SPIN: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// Columns of a tab.
const TAB: usize = 4;

fn spinner(app: &App) -> &'static str {
    SPIN[(app.busy_t0.elapsed().as_millis() / 100) as usize % SPIN.len()]
}

fn dim() -> Style {
    Style::default().add_modifier(Modifier::DIM)
}

fn col(theme: &Theme, c: Color) -> Style {
    if theme.color { Style::default().fg(c) } else { Style::default() }
}

pub(super) fn truncate(s: &str, w: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for ch in s.chars() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + cw > w {
            break;
        }
        used += cw;
        out.push(ch);
    }
    out
}

/// What is seen of a line of the draft in `w` columns, after the first `skip` ones. Tabs are drawn as spaces.
fn part_of(line: &str, skip: usize, w: usize) -> String {
    let (mut out, mut at) = (String::new(), 0);
    for ch in line.chars().flat_map(|c| std::iter::repeat_n(if c == '\t' { ' ' } else { c }, if c == '\t' { TAB } else { 1 })) {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if at + cw > skip + w {
            break;
        }
        if at >= skip {
            out.push(ch);
        } else if at + cw > skip {
            out.push(' '); // half of a wide one
        }
        at += cw;
    }
    out
}

/// All transcript lines for the current width.
fn transcript(app: &App, width: u16) -> Vec<Line<'static>> {
    let th = app.theme;
    let mut out: Vec<Line<'static>> = Vec::new();
    let n = app.blocks.len();
    for (i, b) in app.blocks.iter().enumerate() {
        match b {
            Block::User(t) => {
                if !out.is_empty() {
                    out.push(Line::default());
                }
                let st = th.accent().add_modifier(Modifier::BOLD);
                out.extend(markdown::wrap_plain(t, "› ", "  ", Style::default().add_modifier(Modifier::BOLD), st, width));
                out.push(Line::default());
            }
            Block::Stage { label, state, .. } => {
                let (mark, ms) = match state {
                    StageState::Running => (spinner(app), th.accent()),
                    StageState::Done => ("✓", col(&th, Color::Green)),
                    StageState::Failed => ("✗", col(&th, Color::Red)),
                    StageState::Stopped => ("■", th.warn()),
                };
                let first = format!("  {} ", mark);
                let mut ls = markdown::wrap_plain(label, &first, "    ", Style::default(), ms, width);
                if *state == StageState::Done {
                    for l in &mut ls {
                        for sp in l.spans.iter_mut().skip(1) {
                            sp.style = sp.style.add_modifier(Modifier::DIM);
                        }
                    }
                }
                out.extend(ls);
            }
            Block::Activity(t) => {
                let clean = crate::sanitize::clean(t).replace('\n', " ");
                let room = (width as usize).saturating_sub(5);
                let st = if clean.ends_with('✗') { Style::default().fg(ratatui::style::Color::Red) } else { th.accent() };
                out.push(Line::from(vec![Span::styled("  ⎿ ".to_string(), dim()), Span::styled(truncate(&clean, room), st)]));
            }
            Block::Log(t) => {
                let clean = crate::sanitize::clean(t).replace('\n', " ");
                let room = (width as usize).saturating_sub(7);
                out.push(Line::from(vec![Span::styled("    ⎿ ".to_string(), dim()), Span::styled(truncate(&clean, room), dim())]));
            }
            Block::Thinking { text, secs, .. } => {
                let st = th.accent().add_modifier(Modifier::ITALIC);
                let head = match secs {
                    None => "  ✻ Thinking…".to_string(), // the running time is under the input box
                    Some(s) => format!("  ✻ Thought for {:.0}s", s.max(1.0)),
                };
                let hint = if app.show_thinking { "  [ctrl-t to hide]" } else { "  [ctrl-t to show]" };
                out.push(Line::from(vec![Span::styled(head, st), Span::styled(hint.to_string(), dim())]));
                if app.show_thinking {
                    out.extend(markdown::wrap_plain(text.trim(), "    │ ", "    │ ", dim(), dim(), width));
                }
            }
            Block::Answer(t) => {
                if !matches!(out.last(), Some(l) if l.spans.is_empty()) && !out.is_empty() {
                    out.push(Line::default());
                }
                let mut ls = markdown::render(t, width.saturating_sub(2), &th);
                if ls.is_empty() {
                    ls.push(Line::default());
                }
                for (j, l) in ls.iter_mut().enumerate() {
                    let pre = if j == 0 { Span::styled("● ".to_string(), col(&th, Color::Green)) } else { Span::raw("  ".to_string()) };
                    l.spans.insert(0, pre);
                }
                if app.busy && i + 1 == n {
                    if let Some(last) = ls.last_mut() {
                        last.spans.push(Span::styled("▌".to_string(), th.accent()));
                    }
                }
                out.extend(ls);
            }
            Block::Diff(t) => {
                for l in diff(&crate::sanitize::clean(t)) {
                    let st = match l.row {
                        Row::Name => Style::default().add_modifier(Modifier::BOLD),
                        Row::Added => col(&th, Color::Green),
                        Row::Removed => col(&th, Color::Red),
                        Row::Hunk => th.accent(),
                        Row::Context => dim(),
                    };
                    let mut spans = vec![Span::raw("  ")];
                    let mut room = (width as usize).saturating_sub(3);
                    // a green string in a red line would look like an added one: strings keep the colour of the line
                    let pieces = l.pieces.into_iter().flatten().filter(|p| p.1 != Kind::Text);
                    for mut s in markdown::code_spans(l.text, pieces, st, &th) {
                        s.content = truncate(&s.content.replace('\t', "    "), room).into();
                        room -= s.content.width();
                        spans.push(s);
                    }
                    out.push(Line::from(spans));
                }
            }
            Block::Error(t) => out.extend(markdown::wrap_plain(t, "  ✗ ", "    ", col(&th, Color::Red), col(&th, Color::Red), width)),
            Block::Meta(t) => out.extend(markdown::wrap_list(t, "  ", dim(), width)),
        }
    }
    out
}

fn header(app: &App, area: Rect, f: &mut Frame) {
    let th = app.theme;
    let engine = if app.starting {
        Span::styled("not ready yet".to_string(), th.warn())
    } else if app.cfg.no_model {
        Span::styled("/model starts one".to_string(), th.warn())
    } else if app.engine_ok {
        Span::styled("offline ✓".to_string(), col(&th, Color::Green))
    } else {
        Span::styled("engine ?".to_string(), th.warn())
    };
    // also in a window that is too small for the input box
    let mic = matches!(app.voice(), Some(Phase::On { .. })).then(|| Span::styled(" ● mic on".to_string(), col(&th, Color::Red).add_modifier(Modifier::BOLD)));
    let left = Line::from_iter(mic.into_iter().chain([
        Span::styled(" kestrel ".to_string(), th.accent().add_modifier(Modifier::BOLD)),
        Span::styled(format!(" {} · ", app.model_label()), dim()),
        engine,
        Span::styled(format!(" · {}", app.mode_label()), dim()),
    ]));
    f.render_widget(Paragraph::new(left), area);
    let context = Some(app.context_label()).filter(|t| !t.is_empty()).map(|t| format!("ctx {}", t));
    let speed = app.last_usage.filter(|u| u.2 > 0.0).map(|(_, ct, secs)| format!("{:.0} tok/s", ct as f64 / secs));
    let right: Vec<_> = app.terminals_label().into_iter().chain(context).chain(speed).collect();
    if !right.is_empty() {
        let right = Line::from(Span::styled(format!("{} ", right.join(" · ")), dim()));
        f.render_widget(Paragraph::new(right).alignment(Alignment::Right), area);
    }
}

/// On the edge of the input box: what `/voice` is doing.
fn voice_title(app: &App) -> Option<(String, Style)> {
    const BARS: usize = 8;
    let on = col(&app.theme, Color::Red).add_modifier(Modifier::BOLD);
    Some(match app.voice()? {
        Phase::Opening => (" turning the microphone on… (esc to stop) ".into(), on),
        Phase::On { secs, level } => {
            let n = (level * BARS as f32).ceil() as usize;
            let bars = "▮".repeat(n.min(BARS)) + &"▯".repeat(BARS.saturating_sub(n));
            (format!(" ● microphone on {}s {} enter done · esc throw away ", secs as u32, bars), on)
        }
        Phase::Reading { secs } => (format!(" reading your words… {}s (esc to stop) ", secs as u32), app.theme.accent()),
        Phase::Closing => (" closing the recording… ".into(), dim()),
    })
}

fn input_box(app: &App, area: Rect, f: &mut Frame) {
    let th = app.theme;
    let mut blk = Frame_::bordered().border_type(BorderType::Rounded).border_style(if app.busy { dim() } else { th.accent() });
    if let Some((title, style)) = voice_title(app) {
        blk = blk.title(Span::styled(title, style)).border_style(style);
    }
    let inner = blk.inner(area);
    f.render_widget(blk, area);
    let iw = inner.width as usize;
    if app.input.is_empty() {
        let ph = if app.starting && app.queued().is_empty() {
            "the model is loading… write already, enter queues it (esc to cancel)"
        } else if app.starting {
            "waits for the model… (↑ takes the last message back, esc to cancel)"
        } else if app.switching.is_some() {
            "switching the model… type on, send it afterwards (esc to go back)"
        } else if app.busy && !app.queued().is_empty() {
            "working… (↑ takes the last message back, esc to stop)"
        } else if app.busy { "working… enter queues a message (esc to stop)" } else { "ask anything…" };
        f.render_widget(Paragraph::new(Line::from(vec![Span::styled("> ".to_string(), th.accent()), Span::styled(ph.to_string(), dim())])), inner);
        if app.confirm.is_none() && inner.width > 2 {
            f.set_cursor_position((inner.x + 2, inner.y));
        }
        return;
    }
    let before = &app.input[..app.cursor];
    let crow = before.matches('\n').count();
    let line = before.rsplit('\n').next().unwrap_or("");
    let tabs = line.matches('\t').count();
    let ccol = 2 + line.width() - tabs * "\t".width() + tabs * TAB;
    let first = crow.saturating_sub(inner.height.saturating_sub(1) as usize);
    let hshift = ccol.saturating_sub(iw.saturating_sub(1));
    let mut lines = Vec::new();
    for (r, txt) in app.input.split('\n').enumerate().skip(first).take(inner.height as usize) {
        let pre = if r == 0 { "> " } else { "  " };
        let full = format!("{}{}", pre, crate::sanitize::clean(txt));
        lines.push(Line::from(Span::raw(part_of(&full, if r == crow { hshift } else { 0 }, iw))));
    }
    f.render_widget(Paragraph::new(lines), inner);
    if app.confirm.is_none() {
        let x = inner.x + (ccol - hshift).min(iw.saturating_sub(1)) as u16;
        let y = inner.y + (crow - first) as u16;
        f.set_cursor_position((x, y));
    }
}

/// Right above the input box, in at most `room` lines: why Enter did not take the line, and the messages that wait.
fn waiting(app: &App, width: u16, room: usize) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    if let Some(why) = app.notice.as_ref().filter(|_| app.busy) {
        out.extend(markdown::wrap_plain(why, "  ", "  ", app.theme.warn(), app.theme.warn(), width));
    }
    if let Some(oldest) = app.queued().first() {
        let first = oldest.text.lines().next().unwrap_or("");
        let text = format!("  Queued ({}): {}", app.queued().len(), crate::sanitize::clean(first).replace('\t', " "));
        let w = width as usize;
        let shown = if text.width() > w { truncate(&text, w.saturating_sub(1)) + "…" } else { text };
        out.push(Line::from(Span::styled(shown, app.theme.accent())));
    }
    out.truncate(room);
    out
}

/// The files for `@path`, right above the input box.
fn file_list(app: &App, input: Rect, f: &mut Frame) {
    let p = &app.picker;
    let h = (p.hits.len() as u16 + 2).min(input.y.saturating_sub(1));
    if app.confirm.is_some() || !p.open() || h < 3 {
        return;
    }
    let w = input.width as usize;
    let rows = h as usize - 2;
    let from = (p.chosen + 1).saturating_sub(rows);
    let lines: Vec<Line> = p.hits.iter().enumerate().skip(from).take(rows).map(|(i, path)| {
        let (mark, st) = if i == p.chosen { ("› ", app.theme.accent().add_modifier(Modifier::BOLD)) } else { ("  ", Style::default()) };
        // the end of a long path says more than its start
        let room = w.saturating_sub(5);
        let over = path.width().saturating_sub(room);
        let shown = if over > 0 { format!("…{}", part_of(path, over + 1, room)) } else { path.clone() };
        Line::from(vec![Span::styled(mark, st), Span::styled(shown, st)])
    }).collect();
    let title = if p.partial() { " files (not all) · Tab insert · Esc close " } else { " files · Tab insert · Esc close " };
    let r = Rect { y: input.y - h, height: h, ..input };
    f.render_widget(Clear, r);
    f.render_widget(Paragraph::new(lines).block(Frame_::bordered().border_type(BorderType::Rounded).title(title).border_style(dim())), r);
}

fn hint(app: &App, area: Rect, f: &mut Frame) {
    let mut parts = Vec::new();
    if app.busy {
        parts.push(format!("{} {}s", spinner(app), app.busy_t0.elapsed().as_secs()));
    }
    parts.extend(app.busy_hint().map(str::to_string));
    parts.push("esc stop · ctrl-t thinking · wheel/pgup/pgdn scroll · /help".to_string());
    if app.top.is_some() {
        parts.push("↓ more below".to_string());
    }
    f.render_widget(Paragraph::new(Line::from(Span::styled(format!("  {}", parts.join(" · ")), dim()))), area);
}

fn confirm_popup(app: &mut App, area: Rect, f: &mut Frame) {
    let Some((summary, _)) = &app.confirm else { return };
    let w = area.width.saturating_sub(4).min(76);
    let mut lines = markdown::wrap_plain(summary.trim_end(), "", "", Style::default(), Style::default(), w.saturating_sub(2));
    // The keys stay visible, and the user sees when a part of the question does not fit.
    let room = area.height.saturating_sub(6).max(1) as usize;
    if lines.len() > room {
        let (all, shown) = (lines.len(), room - 1);
        app.confirm_scroll = app.confirm_scroll.min(all - shown);
        let from = app.confirm_scroll;
        lines = lines.into_iter().skip(from).take(shown).collect();
        let more = format!("… too long to show at once: lines {}-{} of {} (↑ ↓)", from + 1, from + shown, all);
        lines.push(Line::from(Span::styled(more, app.theme.warn())));
    }
    let h = (lines.len() as u16 + 4).min(area.height.saturating_sub(2)).max(3);
    let r = Rect { x: area.x + (area.width.saturating_sub(w)) / 2, y: area.y + (area.height.saturating_sub(h)) / 2, width: w, height: h };
    lines.push(Line::default());
    lines.push(Line::from(vec![
        Span::styled("[y] approve".to_string(), app.theme.accent().add_modifier(Modifier::BOLD)),
        Span::raw("   "),
        Span::styled("[n] cancel".to_string(), dim()),
    ]));
    f.render_widget(Clear, r);
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(Frame_::bordered().border_type(BorderType::Rounded).title(" Approve? [y/N] ").border_style(app.theme.warn())),
        r,
    );
}

pub fn draw(f: &mut Frame, app: &mut App) {
    let area = f.area();
    if area.height == 0 || area.width == 0 {
        return;
    }
    let hdr = Rect { height: 1, ..area };
    if area.height < 5 || area.width < 12 {
        header(app, hdr, f);
        return;
    }
    let in_rows = app.input.split('\n').count().clamp(1, 5) as u16;
    // the chat keeps a line of its own
    let room = area.height.saturating_sub(in_rows + 5) as usize;
    let wait = waiting(app, area.width, room);
    let mut above = super::goal_bar::lines(app, area.width, room - wait.len());
    above.extend(wait);
    let [top, body, wait, inp, foot] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(above.len() as u16),
        Constraint::Length(in_rows + 2),
        Constraint::Length(1),
    ])
    .areas(area);
    header(app, top, f);
    let lines = transcript(app, body.width);
    let vh = body.height as usize;
    let max_top = lines.len().saturating_sub(vh);
    app.view_h = vh;
    app.max_top = max_top;
    let start = match app.top {
        Some(t) if t < max_top => t,
        _ => {
            app.top = None;
            max_top
        }
    };
    let shown: Vec<Line> = lines.into_iter().skip(start).take(vh).collect();
    f.render_widget(Paragraph::new(shown), body);
    f.render_widget(Paragraph::new(above), wait);
    input_box(app, inp, f);
    file_list(app, inp, f);
    hint(app, foot, f);
    confirm_popup(app, area, f);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn::{Config, TurnEvent};
    use crate::ui::app::{Action, Block};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn screen(term: &Terminal<TestBackend>) -> String {
        let buf = term.backend().buffer();
        let w = buf.area.width as usize;
        buf.content().chunks(w).map(|row| row.iter().map(|c| c.symbol()).collect::<String>()).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn view_header_and_hint() {
        let mut app = App::new(Config { model: "qwen4-35b".into(), ..Default::default() });
        let mut t = Terminal::new(TestBackend::new(80, 24)).unwrap();
        t.draw(|f| draw(f, &mut app)).unwrap();
        let s = screen(&t);
        assert!(s.contains("kestrel"), "{}", s);
        assert!(s.contains("offline ✓"));
        assert!(s.contains("esc stop"));
    }

    #[test]
    fn view_file_list() {
        let long = format!("{}/größe.rs", "ordner".repeat(20));
        let mut app = App::new(Config { chat: true, ..Default::default() }).with_files(&["src/main.rs", "日本/語.txt", &long]);
        app.on_key(KeyEvent::new(KeyCode::Char('@'), KeyModifiers::NONE));
        app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        for (w, h) in [(60, 20), (30, 8), (12, 5), (13, 6)] {
            let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
            t.draw(|f| draw(f, &mut app)).unwrap();
            let s = screen(&t);
            if w == 60 {
                assert!(s.contains("  src/main.rs") && s.contains("› 日") && s.contains("größe.rs") && s.contains('…') && s.contains("Tab insert"), "{}", s);
            }
        }
        let (tx, _rx) = std::sync::mpsc::channel();
        app.apply(TurnEvent::Confirm("really?".into(), tx));
        let mut t = Terminal::new(TestBackend::new(60, 20)).unwrap();
        t.draw(|f| draw(f, &mut app)).unwrap();
        assert!(!screen(&t).contains("Tab insert"), "the question comes first");
    }

    #[test]
    fn view_diff_is_readable_and_safe() {
        let mut app = App::new(Config::default());
        app.blocks.push(Block::Diff("--- a/x\n+++ b/x\n@@ -1 +1 @@\n-old\u{1b}]52;c;aGk=\u{7}\n+\u{1b}[2Jnew\n".into()));
        for color in [false, true] {
            app.theme.color = color;
            let mut t = Terminal::new(TestBackend::new(40, 12)).unwrap();
            t.draw(|f| draw(f, &mut app)).unwrap();
            let s = screen(&t);
            assert!(s.contains("  -old ") && s.contains("  +new") && s.contains("@@ -1 +1 @@") && !s.contains("aGk"), "{}", s);
            let green = t.backend().buffer().content().iter().any(|x| x.symbol() == "+" && x.fg == Color::Green);
            assert_eq!(green, color);
        }
    }

    #[test]
    fn view_diff_colours_hide_no_change() {
        let mut app = App::new(Config::default());
        app.theme.color = true;
        app.blocks.push(Block::Diff("--- a/x.py\n+++ b/x.py\n@@ -1 +1 @@\n-if \"old\":\t1\n+if \"new\": 日本日本日本日本日本日本\n".into()));
        let lines = transcript(&app, 30);
        let row = |sign: &str| lines.iter().find(|l| l.spans.iter().map(|s| &*s.content).collect::<String>().starts_with(&format!("  {}if", sign))).unwrap();
        for (sign, c) in [("-", Color::Red), ("+", Color::Green)] {
            let r = row(sign);
            assert!(r.width() <= 29, "{:?}", r);
            assert!(r.spans[1].content == sign && r.spans[1].style.fg == Some(c), "{:?}", r);
            assert!(r.spans.iter().any(|s| s.content == "if" && s.style.fg == Some(Color::Magenta)), "{:?}", r);
            assert!(r.spans.iter().any(|s| s.content.contains('"') && s.style.fg == Some(c)), "{:?}", r);
        }
    }

    #[test]
    fn view_one_timer_and_writing_speed() {
        let mut app = App::new(Config { chat: true, ..Default::default() });
        app.start_turn("question");
        app.busy_t0 = std::time::Instant::now().checked_sub(std::time::Duration::from_secs(7)).unwrap();
        app.apply(TurnEvent::Thinking("hm".into()));
        app.apply(TurnEvent::Usage { prompt_tokens: 1664, completion_tokens: 244, secs: 3.299 });
        let mut t = Terminal::new(TestBackend::new(80, 24)).unwrap();
        t.draw(|f| draw(f, &mut app)).unwrap();
        let s = screen(&t);
        assert!(s.contains("Thinking…") && !s.contains("Thinking… ("), "{}", s);
        assert_eq!(s.matches(" 7s").count(), 1, "{}", s);
        assert!(s.contains("ctx 96% left · 74 tok/s"), "{}", s);
        app.apply(TurnEvent::Compacted { turns: 0, summary: "SUM".into() });
        t.draw(|f| draw(f, &mut app)).unwrap();
        assert!(screen(&t).contains("ctx compacted 1× ") && !screen(&t).contains("% left"), "the old number is not that of the shorter chat");
        app.apply(TurnEvent::Usage { prompt_tokens: 60_000, completion_tokens: 1, secs: 0.0 });
        assert_eq!(app.context_label(), "0% left, compacted 1×");
        assert!(app.status().contains(" | context=60001 of 50000 tokens before compacting | compacted=1"), "{}", app.status());
        app.cfg.compact_at = 100_000;
        assert_eq!(app.context_label(), "39% left, compacted 1×", "the limit of the model that runs");
        // the tools of a turn fill the context only until its end
        app.apply(TurnEvent::Usage { prompt_tokens: 90_000, completion_tokens: 1000, secs: 1.0 });
        assert_eq!(app.context_label(), "9% left, compacted 1×");
        app.apply(TurnEvent::Idle);
        assert_eq!(app.context_label(), "39% left, compacted 1×");
        app.start_turn("next");
        assert_eq!(app.context_label(), "39% left, compacted 1×");
        app.apply(TurnEvent::Usage { prompt_tokens: 0, completion_tokens: 5, secs: 1.0 });
        assert_eq!(app.context_label(), "compacted 1×", "the engine did not count");
        app.apply(TurnEvent::Idle);
        app.cfg.chat = false;
        app.apply(TurnEvent::Usage { prompt_tokens: 9000, completion_tokens: 5, secs: 1.0 });
        assert!(app.context().is_none(), "research is not kept");
        app.cfg.chat = true;
        app.send_line("/clear").unwrap();
        assert_eq!(app.context_label(), "", "a new chat");
    }

    #[test]
    fn view_switching_the_model() {
        let mut app = App::for_tests(Config { chat: true, ..Default::default() });
        let mut t = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let mut show = |app: &mut App| {
            t.draw(|f| draw(f, app)).unwrap();
            screen(&t)
        };
        assert!(show(&mut app).contains(" qwen · offline ✓ · chat"));
        app.start_switch(&crate::model::testutil::find("miro").unwrap());
        app.busy_t0 = std::time::Instant::now().checked_sub(std::time::Duration::from_secs(7)).unwrap();
        app.apply(TurnEvent::Log("Starting the model miro offline...".into()));
        let s = show(&mut app);
        assert!(s.contains("Switching to miro") && s.contains("⎿ Starting the model miro") && s.contains(" 7s") && s.contains("type on"), "{}", s);
        app.begin_stop();
        app.input = "next".into();
        let s = show(&mut app);
        assert!(s.contains("cancelled, going back to qwen") && s.contains("send it when the model is ready"), "{}", s);
        (app.busy, app.switching, app.cfg.no_model) = (false, None, true);
        let s = show(&mut app);
        assert!(s.contains("no model · /model starts one") && !s.contains("offline ✓"), "{}", s);
    }

    fn drawn(app: &mut App, w: u16, h: u16) -> Vec<String> {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| draw(f, app)).unwrap();
        screen(&t).lines().map(|l| l.trim_end().to_string()).collect()
    }

    #[test]
    fn view_waiting_messages_stand_above_the_input() {
        let mut app = App::new(Config::default());
        for i in 0..60 {
            app.blocks.push(Block::Meta(format!("line {}", i)));
        }
        app.start_turn("q");
        let s = drawn(&mut app, 60, 20);
        assert!(!s.join("\n").contains("Queued") && s[17].contains("enter queues"), "{:?}", s);
        let (view_h, max_top) = (app.view_h, app.max_top);
        app.queue("first\u{1b}[2J one\tx\nits second line").unwrap();
        app.queue("another").unwrap();
        let s = drawn(&mut app, 60, 20);
        assert_eq!(s[15], "  Queued (2): first one x");
        assert!(s[16].starts_with('╭') && s[17].contains("↑ takes the last message back"), "{:?}", s);
        assert_eq!((app.view_h, app.max_top), (view_h - 1, max_top + 1), "the chat has a line less");
        assert!(s[13].contains("› q"), "its end is still seen: {:?}", s);
        app.clear_queue();
        drawn(&mut app, 60, 20);
        assert_eq!((app.view_h, app.max_top), (view_h, max_top));
    }

    #[test]
    fn view_waiting_messages_are_cut_to_the_width() {
        let mut app = App::new(Config::default());
        app.start_turn("q");
        app.queue(&"日本".repeat(50)).unwrap();
        for w in [12, 20, 21, 40, 41] {
            let mut t = Terminal::new(TestBackend::new(w, 12)).unwrap();
            t.draw(|f| draw(f, &mut app)).unwrap();
            let line = waiting(&app, w, 9).remove(0).to_string();
            assert!(line.ends_with('…') && (w as usize - 1..=w as usize).contains(&line.width()), "{} {:?}", w, line);
            assert!(screen(&t).contains('…'), "{}", screen(&t));
        }
        app.clear_queue();
        app.queue("123456").unwrap();
        assert_eq!(waiting(&app, 20, 9)[0].to_string(), "  Queued (1): 123456", "it just fits");
    }

    #[test]
    fn view_waiting_messages_in_a_small_terminal() {
        let mut app = App::new(Config::default());
        app.start_turn("q");
        app.queue("later").unwrap();
        app.input = "a\nb\nc\nd\ne\nf".into();
        app.notice = Some("why not ".repeat(20));
        for h in 1..16 {
            for w in [1, 11, 12, 30] {
                drawn(&mut app, w, h);
            }
        }
        (app.input, app.notice) = (String::new(), None);
        for (h, seen) in [(5, false), (6, false), (7, true)] {
            let s = drawn(&mut app, 30, h);
            assert_eq!(s.iter().any(|l| l.contains("Queued (1): later")), seen, "{} {:?}", h, s);
            assert!(s[h as usize - 3].contains("> ") && s[h as usize - 2].starts_with('╰'), "the input line is whole: {:?}", s);
        }
        assert_eq!(app.view_h, 1);
    }

    #[test]
    fn view_why_a_line_was_not_queued() {
        let mut app = App::new(Config::default());
        app.start_turn("q");
        app.queue("later").unwrap();
        app.input = "/clear".into();
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let s = drawn(&mut app, 80, 12);
        assert!(s[6].contains("Commands wait until Qwen is done") && s[7].contains("Queued (1): later") && s[9].contains("> /clear"), "{:?}", s);
        app.busy = false;
        assert!(!drawn(&mut app, 80, 12).join("\n").contains("Commands wait"));
    }

    #[cfg(unix)]
    #[test]
    fn view_the_microphone_is_seen_while_it_is_on() {
        use crate::voice::testutil::{installed, tools, FakeMic};
        let f = installed("view", "x");
        let mut app = App::new(Config { chat: true, ..Default::default() }).with_voice(FakeMic::hearing(1.0), tools(&f));
        app.input = "a draft".into();
        assert!(!drawn(&mut app, 80, 12).join("\n").contains("mic"));
        app.on_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL));
        while !matches!(app.voice(), Some(Phase::On { .. })) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let s = drawn(&mut app, 80, 12);
        assert!(s[8].starts_with("╭ ● microphone on 0s ▮▮▮▮▮▮▮▮ enter done · esc throw away ─") && s[9].contains("> a draft") && s[0].starts_with(" ● mic on kestrel"), "{:?}", s);
        assert!(drawn(&mut app, 30, 6).join("\n").contains("● microphone on"));
        assert!(drawn(&mut app, 11, 3)[0].contains("● mic on"), "no room for the input box");
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        while !app.tick_voice() {
            assert!(!drawn(&mut app, 80, 12).join("\n").contains("microphone on"));
        }
        assert!(!drawn(&mut app, 80, 12).join("\n").contains("recording"));
    }

    #[test]
    fn view_resize_no_panic() {
        let mut app = App::new(Config::default());
        app.start_turn("question");
        app.apply(TurnEvent::Token("some **answer** text that is long enough to wrap around".into()));
        for (w, h) in [(80, 24), (20, 5), (200, 60), (10, 3)] {
            let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
            t.draw(|f| draw(f, &mut app)).unwrap();
            if (w, h) == (20, 5) {
                assert!(screen(&t).contains("kestrel"));
            }
        }
    }

    #[test]
    fn view_confirm_fits_every_kind_of_question() {
        let mut t = Terminal::new(TestBackend::new(60, 16)).unwrap();
        let mut show = |q: &str| {
            let mut app = App::new(Config::default());
            app.start_turn("q");
            app.apply(TurnEvent::Confirm(q.into(), std::sync::mpsc::channel().0));
            t.draw(|f| draw(f, &mut app)).unwrap();
            screen(&t)
        };
        let s = show("Click \"Send\" in Thunderbird?");
        assert!(s.contains("Approve? [y/N]") && s.contains("Click \"Send\"") && s.contains("[y] approve") && !s.contains("research"), "{}", s);
        let s = show(&format!("Type: {}END", "word ".repeat(40)));
        assert!(s.contains("END") && s.contains("[y] approve") && !s.contains("too long"), "a long line is wrapped: {}", s);
        let s = show(&"word ".repeat(400));
        assert!(s.contains("too long to show") && s.contains("[y] approve"), "{}", s);

        let mut app = App::new(Config::default());
        app.start_turn("q");
        app.apply(TurnEvent::Confirm(format!("{}END", "word ".repeat(400)), std::sync::mpsc::channel().0));
        for _ in 0..20 {
            app.on_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE));
        }
        t.draw(|f| draw(f, &mut app)).unwrap();
        assert!(screen(&t).contains("END") && screen(&t).contains("[y] approve"), "the end can be reached: {}", screen(&t));
    }

    #[test]
    fn view_escape_inert() {
        let mut app = App::new(Config::default());
        app.blocks.push(Block::Answer("\x1b]0;pwned\x07ok".into()));
        app.blocks.push(Block::Log("log \x1b[2Jline".into()));
        let mut t = Terminal::new(TestBackend::new(80, 24)).unwrap();
        t.draw(|f| draw(f, &mut app)).unwrap();
        let s = screen(&t);
        assert!(s.contains("ok") && s.contains("log line"), "{}", s);
        assert!(!s.contains('\x1b') && !s.contains("pwned"));
    }

    #[test]
    fn a_long_draft_shows_the_cursor_and_draws_quickly() {
        let long_line = "x".repeat(300_000) + "END";
        let wide = "日".repeat(100) + "END";
        for (draft, last) in [("line\n".repeat(5000) + "END", "  END"), (long_line, "xEND"), (wide, "日 END"), ("\tif x:\n\t\tEND".into(), "          END")] {
            let mut app = App::new(Config::default());
            app.on_paste(&draft);
            let mut t = Terminal::new(TestBackend::new(80, 24)).unwrap();
            let t0 = std::time::Instant::now();
            for _ in 0..10 {
                t.draw(|f| draw(f, &mut app)).unwrap();
            }
            assert!(t0.elapsed().as_millis() < 1000, "{:?}", t0.elapsed());
            let s = screen(&t);
            let row = s.lines().find(|l| l.contains("END")).unwrap_or_else(|| panic!("{}", s));
            assert!(row.contains(last), "{}", row);
            // right behind the text
            let (x, y) = (t.get_cursor_position().unwrap().x as usize, t.get_cursor_position().unwrap().y as usize);
            let cells = &t.backend().buffer().content()[y * 80..][..80];
            assert_eq!(cells[x - 3..x].iter().map(|c| c.symbol()).collect::<String>(), "END", "{}", s);
        }
    }

    #[test]
    fn the_wheel_scrolls_the_chat_and_not_the_prompts() {
        let render = |app: &mut App| {
            let mut t = Terminal::new(TestBackend::new(60, 20)).unwrap();
            t.draw(|f| draw(f, app)).unwrap();
            screen(&t)
        };
        let mut app = App::new(Config::default());
        app.input_hist = vec!["old prompt".into()];
        app.input = "draft".into();
        for i in 0..60 {
            app.blocks.push(Block::Meta(format!("line {}", i)));
        }
        let bottom = render(&mut app);
        assert!(bottom.contains("line 59"));
        app.on_wheel(true);
        app.on_wheel(true);
        let up = render(&mut app);
        assert!(!up.contains("line 59") && app.input == "draft" && app.top == Some(app.max_top - 6), "{}", up);
        app.blocks.push(Block::Meta("line 60".into()));
        assert!(!render(&mut app).contains("line 60"), "new text does not pull the view down");
        for _ in 0..5 {
            app.on_wheel(false);
        }
        assert!(render(&mut app).contains("line 60") && app.top.is_none(), "at the end it follows again");
        for _ in 0..100 {
            app.on_wheel(true);
        }
        assert!(render(&mut app).contains("line 0"));
    }

    #[test]
    fn app_autoscroll_and_manual_scroll() {
        let mut app = App::new(Config::default());
        app.start_turn("q");
        for i in 0..5000 {
            app.apply(TurnEvent::Token(format!("line{}\n", i)));
        }
        let mut t = Terminal::new(TestBackend::new(80, 24)).unwrap();
        t.draw(|f| draw(f, &mut app)).unwrap();
        assert!(screen(&t).contains("line4999"));
        assert_eq!(app.on_key(KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE)), Action::None);
        t.draw(|f| draw(f, &mut app)).unwrap();
        let before = screen(&t);
        assert!(!before.contains("line4999"));
        for i in 0..10 {
            app.apply(TurnEvent::Token(format!("more{}\n", i)));
        }
        t.draw(|f| draw(f, &mut app)).unwrap();
        // The status line has a time-based spinner; compare everything above it.
        let body = |s: &str| s.lines().take(23).collect::<Vec<_>>().join("\n");
        assert_eq!(body(&screen(&t)), body(&before));
    }
}
