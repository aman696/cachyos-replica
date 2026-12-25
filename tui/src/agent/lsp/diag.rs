//! The errors a language server finds: which of them are new, and how Qwen is told.

use crate::json::Val;
use crate::sanitize;

/// Most errors that are shown for one step.
const SHOWN: usize = 3;
const MESSAGE_CHARS: usize = 300;
const LINE_CHARS: usize = 120;

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Diag {
    /// From 0.
    pub row: usize,
    pub message: String,
    pub code: String,
    /// The line it is about.
    pub piece: String,
}

/// The errors in a server's list; warnings and hints are left out.
pub(super) fn errors(list: &[Val], text: &str) -> Vec<Diag> {
    let one = |d: &Val| {
        // without a severity the client decides; nobody says that it is an error
        if d.get("severity").and_then(Val::as_u64) != Some(1) {
            return None;
        }
        let row = d.get("range")?.get("start")?.get("line")?.as_u64()? as usize;
        let code = match d.get("code") {
            Some(Val::Str(s)) => s.clone(),
            Some(Val::Num(n)) => n.to_string(),
            _ => String::new(),
        };
        let piece = text.lines().nth(row).unwrap_or("").trim().to_string();
        Some(Diag { row, message: d.get_str("message")?.trim().to_string(), code, piece })
    };
    list.iter().filter_map(one).collect()
}

/// Those of `now` that were not there in `old`. An edit moves lines, so a line number says nothing: first the same message
/// at the same text is taken as the old one, then the same message elsewhere.
pub(super) fn new_since(old: &[Diag], now: &[Diag]) -> Vec<Diag> {
    let mut old: Vec<&Diag> = old.iter().collect();
    let mut new: Vec<&Diag> = now.iter().collect();
    let same: [fn(&Diag, &Diag) -> bool; 2] = [|a, b| a.message == b.message && a.piece == b.piece, |a, b| a.message == b.message];
    for same in same {
        new.retain(|n| match old.iter().position(|o| same(o, n)) {
            Some(i) => {
                old.swap_remove(i);
                false
            }
            None => true,
        });
    }
    new.into_iter().cloned().collect()
}

fn cut(s: &str, n: usize) -> String {
    let s = sanitize::clean(s).split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() > n { s.chars().take(n).collect::<String>() + "…" } else { s }
}

/// For Qwen. `found`: the name of each file and its new errors.
pub(super) fn note(server: &str, found: &[(String, Vec<Diag>)]) -> String {
    let count: usize = found.iter().map(|f| f.1.len()).sum();
    let mut out = format!("[kestrel: {} finds {} that {} not there before your change:\n", server, if count == 1 { "1 error".into() } else { format!("{} errors", count) }, if count == 1 { "was" } else { "were" });
    for (file, d) in found.iter().flat_map(|(f, all)| all.iter().map(move |d| (f, d))).take(SHOWN) {
        out += &format!("{} line {}: {}\n    {}\n", sanitize::clean(file), d.row + 1, cut(&d.message, MESSAGE_CHARS), cut(&d.piece, LINE_CHARS));
    }
    if count > SHOWN {
        out += &format!("and {} more\n", count - SHOWN);
    }
    out + "It only reads the code and does not run it, so it can be wrong. Fix what your change caused.]"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json;

    fn d(row: usize, message: &str, piece: &str) -> Diag {
        Diag { row, message: message.into(), code: String::new(), piece: piece.into() }
    }

    #[test]
    fn only_errors_count() {
        let list = json::parse(
            r#"[{"range":{"start":{"line":1}},"severity":1,"code":"E1","message":" bad "},{"range":{"start":{"line":0}},"severity":2,"message":"w"},
            {"range":{"start":{"line":0}},"message":"none"},{"severity":1,"message":"no place"},{"range":{"start":{"line":99}},"severity":1,"code":7,"message":"far"},5]"#,
        );
        let got = errors(list.unwrap().as_arr().unwrap(), "a\n  b()\n");
        assert_eq!(got, [Diag { code: "E1".into(), ..d(1, "bad", "b()") }, Diag { code: "7".into(), ..d(99, "far", "") }]);
    }

    #[test]
    fn old_errors_are_not_new_when_they_move() {
        let old = [d(3, "x", "x()"), d(5, "y", "y()")];
        // moved, and its line was changed
        assert!(new_since(&old, &[d(9, "x", "x()"), d(5, "y", "y(1)")]).is_empty());
        // the same message a second time: the other line is the new one, wherever it stands
        assert_eq!(new_since(&old, &[d(0, "x", "a = x()"), d(4, "x", "x()")]), [d(0, "x", "a = x()")]);
        assert_eq!(new_since(&[], &old), old);
    }

    #[test]
    fn a_note_is_short_and_clean() {
        let many: Vec<Diag> = (0..5).map(|i| d(i, &format!("no\x1b[2J \n such {}{}", i, "é".repeat(400)), "f(x)")).collect();
        let n = note("pyright", &[("a.py".into(), many)]);
        assert!(n.starts_with("[kestrel: pyright finds 5 errors that were not there") && n.contains("a.py line 1: no such 0é") && n.contains("\n    f(x)\n"), "{}", n);
        assert!(n.contains("and 2 more\n") && !n.contains("such 3") && !n.contains('\x1b') && n.chars().count() < 1500, "{}", n);
        assert!(note("x", &[("a.py".into(), vec![d(0, "m", "")])]).contains("finds 1 error that was not"));
    }
}
