//! A window that is read again: Qwen gets what is different instead of the whole list. That saves room in its context, which
//! is the scarcest thing in a long task.

use similar::{capture_diff_slices, Algorithm, ChangeTag};
use std::hash::{DefaultHasher, Hash, Hasher};

/// The first lines of such results. They are kestrel's own words, so they stand in front of the screen text (`fence`).
pub(super) const UNCHANGED: &str = "[unchanged since last read]";
const BELOW: &str = "[unchanged since last read in the lines you were shown, but something further down or left out changed: use find, offset or full]";
const DELTA: &str = "[changes since last read: + is new, - is gone, everything else is as before. full: true shows all]";

/// Windows that are remembered.
const WINDOWS: usize = 8;
/// So much must be the same for a list of changes.
const SAME: f32 = 0.7;

/// Which list of a window it was. Two of a different kind are not compared: what one leaves out is not gone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Kind {
    /// Only what can be used.
    pub(super) only: bool,
    /// Without what a first look does not need.
    pub(super) short: bool,
}

/// The list of a window as Qwen was given it.
struct Shown {
    window: u64,
    kind: Kind,
    lines: Vec<String>,
    /// Of the whole window, also what did not fit into the list.
    all: u64,
}

/// The newest is the last.
#[derive(Default)]
pub(super) struct Lists(Vec<Shown>);

/// Is this first line of a result kestrel's own?
pub(super) fn is_own(line: &str) -> bool {
    [UNCHANGED, BELOW, DELTA].contains(&line)
}

/// A repeated reading without news, for the guard against loops.
pub fn is_unchanged(result: &str) -> bool {
    result == UNCHANGED
}

pub(super) fn hash_of(x: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    x.hash(&mut h);
    h.finish()
}

impl Lists {
    pub(super) fn clear(&mut self) {
        self.0.clear();
    }

    pub(super) fn knows(&self, window: u64, interactive_only: bool) -> bool {
        self.0.iter().any(|s| s.window == window && s.kind.only == interactive_only)
    }

    /// Was the last list of this window one with everything?
    pub(super) fn is_full(&self, window: u64, only: bool) -> bool {
        self.0.iter().any(|s| s.window == window && s.kind == Kind { only, short: false })
    }

    /// What Qwen gets for this list, and remember it. `full`: all of it, whatever Qwen had before.
    pub(super) fn show(&mut self, window: u64, kind: Kind, list: String, all: u64, full: bool) -> String {
        let now = Shown { window, kind, lines: list.lines().map(str::to_string).collect(), all };
        let old = self.0.iter().position(|s| s.window == window).map(|i| self.0.remove(i));
        let short = old.filter(|o| !full && o.kind == kind).and_then(|o| news(&o, &now, list.len()));
        self.0.push(now);
        if self.0.len() > WINDOWS {
            self.0.remove(0);
        }
        short.unwrap_or(list)
    }
}

/// None: too much is different, or telling it would save nothing.
fn news(old: &Shown, now: &Shown, len: usize) -> Option<String> {
    if old.lines == now.lines {
        return Some(if old.all == now.all { UNCHANGED } else { BELOW }.into());
    }
    let ops = capture_diff_slices(Algorithm::Myers, &old.lines, &now.lines);
    if similar::diff_ratio(&ops, old.lines.len(), now.lines.len()) <= SAME {
        return None;
    }
    let mut out = DELTA.to_string();
    for c in ops.iter().flat_map(|op| op.iter_changes(&old.lines, &now.lines)) {
        let sign = match c.tag() {
            ChangeTag::Equal => continue,
            ChangeTag::Delete => '-',
            ChangeTag::Insert => '+',
        };
        out += &format!("\n{} {}", sign, c.value());
    }
    // a small window is as quickly read as its changes
    (out.len() * 2 < len).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Kind = Kind { only: false, short: false };

    fn list(from: usize, to: usize) -> String {
        (from..to).map(|i| format!("button \"Number {}\"", i)).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn a_second_reading_gives_only_the_news() {
        let mut l = Lists::default();
        let mut show = |window, only, list: &str, full| l.show(window, Kind { only, short: true }, list.into(), hash_of(list), full);
        assert_eq!(show(1, false, &list(0, 100), false), list(0, 100));
        assert_eq!(show(1, false, &list(0, 100), false), UNCHANGED);
        assert_eq!(show(1, false, &list(1, 102), false), format!("{}\n- button \"Number 0\"\n+ button \"Number 100\"\n+ button \"Number 101\"", DELTA));
        // against what was shown last, not first
        assert_eq!(show(1, false, &list(1, 102), false), UNCHANGED);
        assert_eq!(show(1, false, &list(1, 102), true), list(1, 102));
        // another view, another window, or mostly new: all of it
        assert_eq!(show(1, true, &list(1, 102), false), list(1, 102));
        assert_eq!(show(2, true, &list(1, 102), false), list(1, 102));
        assert_eq!(show(2, true, &list(60, 160), false), list(60, 160));
        // a small window
        assert_eq!(show(3, false, &list(0, 4), false), list(0, 4));
        assert_eq!(show(3, false, &list(0, 5), false), list(0, 5));
        assert_eq!(show(3, false, &list(0, 5), false), UNCHANGED);
    }

    #[test]
    fn what_is_below_the_list_is_not_called_unchanged() {
        let mut l = Lists::default();
        l.show(1, ALL, list(0, 9), 1, false);
        let out = l.show(1, ALL, list(0, 9), 2, false);
        assert!(out == BELOW && is_own(&out) && !is_unchanged(&out));
    }

    #[test]
    fn only_some_windows_are_remembered() {
        let mut l = Lists::default();
        (0..=WINDOWS as u64).for_each(|w| drop(l.show(w, ALL, list(0, 9), 0, false)));
        assert!(!l.knows(0, false) && l.knows(1, false) && !l.knows(1, true) && l.0.len() == WINDOWS);
        // one that is used stays
        l.show(1, ALL, list(0, 9), 0, false);
        l.show(99, ALL, list(0, 9), 0, false);
        assert!(l.knows(1, false) && !l.knows(2, false));
        l.clear();
        assert_eq!(l.show(1, ALL, list(0, 9), 0, false), list(0, 9));
    }
}
