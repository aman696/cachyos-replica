//! The other way to edit (KESTREL_EDIT_FORMAT=hashline, off by default): `read` puts a tag before each line, its number and two
//! hex digits of its text, and `edit` names the lines to replace by their tags. A line that changed since it was read is noticed.
//! Two digits are the same for 1 in 256 changed lines, and only the first and the last line of a range are checked.

use super::file_tools::write_file;
use super::OUT_CAP;
use crate::json::Val;
use crate::sanitize;
use std::path::Path;

const READ_LINES: usize = 2000;
const LINE_CAP: usize = 4000;
/// Larger files are read the usual way, without tags.
const FILE_CAP: u64 = 8 * 1024 * 1024;

pub(super) const READ: &str = "Read a text file or a PDF. Each line of a text file starts with its tag, <line>:<2 hex digits>|, which edit needs. \
    Optional offset (first line, 1-based) and limit (number of lines).";
pub(super) const EDIT: &str = r#"{"type":"function","function":{"name":"edit","description":"Replace whole lines of a file that you have read. Give all changes to one file in one call; the tags stay those of your last read. The lines from start_tag to end_tag (both included) become the replacement; an empty replacement deletes them. To insert, replace one line with itself and the new lines. Read the file again before the next edit: tags change.","parameters":{"type":"object","properties":{"path":{"type":"string"},"edits":{"type":"array","items":{"type":"object","properties":{"start_tag":{"type":"string","description":"For example 12:a3"},"end_tag":{"type":"string","description":"The same as start_tag for one line"},"replacement":{"type":"string","description":"The new lines, without tags"}},"required":["start_tag","end_tag","replacement"]}}},"required":["path","edits"]}}}"#;

pub(super) fn wanted(var: Option<&str>) -> bool {
    var.is_some_and(|v| v.trim().eq_ignore_ascii_case("hashline"))
}

/// A line without its end.
fn body(line: &str) -> &str {
    let l = line.strip_suffix('\n').unwrap_or(line);
    l.strip_suffix('\r').unwrap_or(l)
}

/// Two hex digits of a line's text (FNV-1a), the same in every version of kestrel.
fn hash(line: &str) -> String {
    let h = body(line).bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
    format!("{:02x}", (h ^ (h >> 32)) & 0xff)
}

/// The lines with their tags; None: not a text file of a usual size, so it is read the usual way.
pub(super) fn read(p: &Path, offset: Option<u64>, limit: Option<u64>) -> Option<String> {
    let m = std::fs::metadata(p).ok().filter(|m| m.is_file() && m.len() <= FILE_CAP)?;
    let text = std::fs::read_to_string(p).ok().filter(|t| m.len() > 0 && !t.as_bytes().starts_with(crate::pdf::MAGIC))?;
    let from = offset.unwrap_or(1).max(1) as usize;
    let n = limit.unwrap_or(READ_LINES as u64).min(READ_LINES as u64) as usize;
    let total = text.split_inclusive('\n').count();
    let mut out = String::new();
    let mut last = from - 1;
    for (i, line) in text.split_inclusive('\n').enumerate().skip(from - 1).take(n) {
        let l = body(line);
        let shown: String = l.chars().take(LINE_CAP).collect();
        let cut = if shown.len() < l.len() { format!(" [... line cut, {} bytes in total ...]", l.len()) } else { String::new() };
        out.push_str(&format!("{}:{}|{}{}\n", i + 1, hash(line), shown, cut));
        last = i + 1;
        if out.len() > OUT_CAP {
            out.push_str("[... cut; use offset/limit ...]\n");
            break;
        }
    }
    if out.is_empty() {
        return Some(format!("(no lines; file has {} lines)", total));
    }
    if last < total {
        out.push_str(&format!("[file has {} lines]\n", total));
    }
    Some(sanitize::clean(&out))
}

/// The line a tag means, from 0, if the file still has this text there.
fn find(tag: &str, lines: &[&str]) -> Result<usize, String> {
    let tag = tag.trim().split('|').next().unwrap_or("");
    let (no, want) = tag.split_once(':').and_then(|(n, h)| Some((n.trim().parse::<usize>().ok().filter(|n| *n > 0)?, h.trim().to_lowercase()))).ok_or_else(|| format!("\"{}\" is no tag such as 12:a3", tag.chars().take(40).collect::<String>()))?;
    let line = lines.get(no - 1).ok_or_else(|| format!("stale tag {}: the file has only {} lines now. Read it again", tag, lines.len()))?;
    let now = hash(line);
    if now != want {
        return Err(format!("stale tag {}: line {} is {}:{} now, so it changed since you read it. Read the file again", tag, no, no, now));
    }
    Ok(no - 1)
}

/// For an edit that was refused: the lines at the first tag that does not fit, with their tags of now.
pub(super) fn changed(p: &Path, edits: &Val) -> Option<String> {
    let parsed = edits.as_str().and_then(|s| crate::json::parse(s).ok());
    let text = std::fs::read_to_string(p).ok()?;
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let tags = parsed.as_ref().unwrap_or(edits).as_arr()?.iter().flat_map(|e| ["start_tag", "end_tag"].map(|k| e.get_str(k))).flatten();
    let bad = tags.into_iter().find(|t| find(t, &lines).is_err())?.trim();
    let (no, want) = bad.split_once(':')?;
    let no = no.trim().parse::<usize>().ok()?.clamp(1, lines.len().max(1));
    let want = want.split('|').next().unwrap_or("").trim().to_lowercase();
    // moved, if only one line near it has this text
    let near: Vec<usize> = (0..lines.len()).filter(|i| i.abs_diff(no - 1) <= 40 && hash(lines[*i]) == want).collect();
    let moved = if let [i] = near[..] { format!("Perhaps you mean line {} now: {}:{}.\n", i + 1, i + 1, want) } else { String::new() };
    Some(format!("{}The lines there are now:\n{}", moved, read(p, Some(no.saturating_sub(2).max(1) as u64), Some(5))?.trim_end()))
}

/// All changes or none.
pub(super) fn edit(p: &Path, edits: &Val) -> Result<String, String> {
    let nothing = |e: String| format!("{}; nothing was changed", e);
    // models sometimes send a list as text
    let parsed = edits.as_str().and_then(|s| crate::json::parse(s).ok());
    let list = parsed.as_ref().unwrap_or(edits).as_arr().filter(|l| !l.is_empty()).ok_or("\"edits\" must be a list of {start_tag, end_tag, replacement}")?;
    let text = std::fs::read_to_string(p).map_err(|e| format!("{}: {}", p.display(), e))?;
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut hunks = Vec::new();
    for e in list {
        let s = |k: &str| e.get_str(k).ok_or_else(|| nothing(format!("an edit has no \"{}\"", k)));
        let (from, to) = (find(s("start_tag")?, &lines).map_err(nothing)?, find(s("end_tag")?, &lines).map_err(nothing)?);
        if from > to {
            return Err(nothing(format!("start_tag (line {}) comes after end_tag (line {})", from + 1, to + 1)));
        }
        hunks.push((from, to, s("replacement")?));
    }
    hunks.sort_by_key(|h| h.0);
    if let Some(w) = hunks.windows(2).find(|w| w[1].0 <= w[0].1) {
        return Err(nothing(format!("two edits overlap at line {}", w[1].0 + 1)));
    }
    let mut out: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
    // from the bottom up, so that the line numbers above stay right
    for (from, to, new) in hunks.iter().rev() {
        let end = if lines[*from].ends_with("\r\n") { "\r\n" } else { "\n" };
        let mut new: Vec<String> = new.lines().map(|l| format!("{}{}", l, end)).collect();
        if !lines[*to].ends_with('\n') {
            // the file ended without a line break: keep it so
            if let Some(l) = new.last_mut() {
                l.truncate(l.len() - end.len());
            }
        }
        out.splice(*from..=*to, new);
    }
    write_file(p, &out.concat())?;
    Ok(format!("Edited {} ({} place{}). Its tags changed: read it again before the next edit", p.display(), hunks.len(), if hunks.len() == 1 { "" } else { "s" }))
}

#[cfg(test)]
mod tests {
    use super::super::tests::{call, tmpdir};
    use super::super::Agent;
    use super::*;
    use crate::json;
    use std::sync::atomic::AtomicBool;

    fn tag(n: usize, line: &str) -> String {
        format!("{}:{}", n, hash(line))
    }

    fn change(p: &Path, edits: &[(&str, &str, &str)]) -> Result<String, String> {
        let list: Vec<String> = edits
            .iter()
            .map(|(a, b, new)| format!(r#"{{"start_tag":{},"end_tag":{},"replacement":{}}}"#, json::escape_str(a), json::escape_str(b), json::escape_str(new)))
            .collect();
        edit(p, &json::parse(&format!("[{}]", list.join(","))).unwrap())
    }

    #[test]
    fn several_places_are_changed_from_the_bottom_up() {
        let p = tmpdir("hash-many").join("a.txt");
        std::fs::write(&p, "one\ntwo\nthree\nfour\nfive\n").unwrap();
        assert_eq!(read(&p, None, Some(2)).unwrap(), format!("{}|one\n{}|two\n[file has 5 lines]\n", tag(1, "one"), tag(2, "two")));
        // the first one adds lines, and the numbers of the others still fit; the order in the call does not matter
        let (t1, t3, t4, t5) = (tag(1, "one"), tag(3, "three"), tag(4, "four"), tag(5, "five"));
        change(&p, &[(&t5, &t5, "5"), (&t1, &t1, "one\n1a\n1b"), (&t3, &t4, "")]).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "one\n1a\n1b\ntwo\n5\n");
    }

    #[test]
    fn a_stale_tag_changes_nothing() {
        let p = tmpdir("hash-stale").join("a.txt");
        let text = "one\ntwo\nthree\n";
        std::fs::write(&p, text).unwrap();
        let (t1, t2, t3) = (tag(1, "one"), tag(2, "two"), tag(3, "three"));
        // the same text on another line does not count
        let moved = format!("1:{}", hash("two"));
        for (edits, why) in [
            (vec![(t1.as_str(), t1.as_str(), "1"), ("2:zz", "2:zz", "x")], "stale tag 2:zz"),
            (vec![(moved.as_str(), moved.as_str(), "x")], "stale tag"),
            (vec![("9:00", "9:00", "x")], "only 3 lines"),
            (vec![("two", "two", "x")], "is no tag"),
            (vec![("0:00", "0:00", "x")], "is no tag"),
            (vec![(t3.as_str(), t1.as_str(), "x")], "comes after"),
            (vec![(t1.as_str(), t2.as_str(), "x"), (t2.as_str(), t3.as_str(), "y")], "overlap at line 2"),
        ] {
            let e = change(&p, &edits).unwrap_err();
            assert!(e.contains(why) && e.contains("nothing was changed"), "{}: {}", why, e);
            assert_eq!(std::fs::read_to_string(&p).unwrap(), text);
        }
        assert!(edit(&p, &Val::Null).is_err() && edit(&p, &json::parse("[]").unwrap()).is_err() && edit(&p, &json::parse("[1]").unwrap()).is_err());
    }

    #[test]
    fn a_refused_edit_shows_the_tags_of_now() {
        let d = tmpdir("hash-hint");
        let p = d.join("a.txt");
        std::fs::write(&p, "new\none\ntwo\nthree\n").unwrap();
        let edits = |t: &str| json::parse(&format!(r#"[{{"start_tag":"{0}","end_tag":"{0}","replacement":"x"}}]"#, t)).unwrap();
        let out = changed(&p, &edits(&tag(1, "one"))).unwrap();
        assert!(out.contains(&format!("Perhaps you mean line 2 now: {}.", tag(2, "one"))) && out.contains(&format!("{}|new\n", tag(1, "new"))), "{}", out);
        assert!(changed(&p, &edits(&tag(2, "one"))).is_none() && changed(&p, &edits("two")).is_none());
        // through the tool; a private file shows nothing
        let mut a = Agent::new(d.clone());
        a.hashline = true;
        std::fs::write(d.join(".env"), "KEY=secretword\n").unwrap();
        let mut run = |f: &str| a.run(&call("edit", &format!(r#"{{"path":"{}","edits":[{{"start_tag":"1:zz","end_tag":"1:zz","replacement":"x"}}]}}"#, f)), &AtomicBool::new(false)).1;
        assert!(run("a.txt").contains("The lines there are now:") && !run(".env").contains("secretword"));
    }

    #[test]
    fn line_ends_and_the_end_of_the_file_stay() {
        let p = tmpdir("hash-ends").join("a.txt");
        std::fs::write(&p, "a\r\nb\r\nc").unwrap();
        assert!(!read(&p, None, None).unwrap().contains('\r'));
        let (a, c) = (tag(1, "a"), tag(3, "c"));
        change(&p, &[(&a, &a, "1\n2\n"), (&c, &c, "3")]).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "1\r\n2\r\nb\r\n3");
    }

    #[test]
    fn it_is_off_unless_asked_for() {
        assert!(!wanted(None) && !wanted(Some("")) && !wanted(Some("1")) && wanted(Some(" Hashline")));
        let d = tmpdir("hash-off");
        std::fs::write(d.join("a.txt"), "one\ntwo\n").unwrap();
        let no = AtomicBool::new(false);
        let mut a = Agent::new(d.clone());
        a.hashline = false;
        assert_eq!(a.run(&call("read", r#"{"path":"a.txt"}"#), &no).1, "1\tone\n2\ttwo\n");
        a.hashline = true;
        assert_eq!(a.run(&call("read", r#"{"path":"a.txt"}"#), &no).1, format!("{}|one\n{}|two\n", tag(1, "one"), tag(2, "two")));
        let args = format!(r#"{{"path":"a.txt","edits":[{{"start_tag":"{0}","end_tag":"{0}","replacement":"2"}}]}}"#, tag(2, "two"));
        assert!(a.run(&call("edit", &args), &no).1.contains("Edited"));
        assert_eq!(std::fs::read_to_string(d.join("a.txt")).unwrap(), "one\n2\n");
        // the usual way still works for a model that is used to it
        assert!(a.run(&call("edit", r#"{"path":"a.txt","old":"one","new":"1"}"#), &no).1.contains("Edited"));
        // what has no tags is read as always
        std::fs::write(d.join("b"), [0xff, b'\n']).unwrap();
        assert!(a.run(&call("read", r#"{"path":"b"}"#), &no).1.starts_with("1\t"));
        assert!(a.run(&call("read", r#"{"path":"none"}"#), &no).1.starts_with("Error"));
        // the definitions
        let plain = super::super::tool_defs_as(false, false);
        let tagged = super::super::tool_defs_as(true, false);
        assert_eq!(plain.len(), tagged.len());
        let changed: Vec<usize> = (0..plain.len()).filter(|i| plain[*i].to_json() != tagged[*i].to_json()).collect();
        assert_eq!(changed, [1, 5], "read and edit");
        assert!(tagged[5].to_json().contains("start_tag") && !plain[5].to_json().contains("start_tag"));
    }
}
