//! The results of runs: `runs/*.md`, and `inbox.json`, which knows what the user has not read yet.

use super::runs::{folder, lock_file, read, read_to_change, rename, replace, stamp, temp_beside, time_of};
use super::RunSummary;
use crate::json::{self, Val};
use crate::sanitize;
use std::fs::{self, OpenOptions};
use std::io::ErrorKind;
use std::path::Path;

/// Entries kept in inbox.json. The files of older ones stay.
const MAX: usize = 200;

pub(super) fn obj<const N: usize>(fields: [(&str, Val); N]) -> Val {
    Val::Obj(fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

pub(super) fn valid_name(n: &str) -> bool {
    (1..=40).contains(&n.len()) && n.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
}

/// `YYYY-MM-DD_HHMM_NAME.md` as `save_run` makes it. No slash and no other dot, so it never leaves `runs/`.
pub(super) fn valid_file(f: &str) -> bool {
    let Some((date, name)) = f.strip_suffix(".md").and_then(|s| s.split_at_checked(16)) else { return false };
    let date_ok = date.bytes().zip(*b"0000-00-00_0000_").all(|(b, want)| if want == b'0' { b.is_ascii_digit() } else { b == want });
    // longer than a task name: `_2` and so on may follow it
    date_ok && name.len() <= 50 && name.bytes().all(|b| valid_name((b as char).encode_utf8(&mut [0; 4])))
}

/// Writes the result under a name that is still free, and returns the name.
pub(super) fn save_run(root: &Path, name: &str, slot: i64, answer: &str, now: i64) -> Result<String, String> {
    let runs = folder(root)?.join("runs");
    let when = stamp(now);
    let base = format!("{}_{}", when.replace(' ', "_").replace(':', ""), name);
    let tmp = temp_beside(&runs.join("x"), &format!("# {}\n\nRun: {} · planned: {}\n\n{}\n", name, when, stamp(slot), answer))?;
    for n in 1..1000 {
        let file = if n == 1 { format!("{}.md", base) } else { format!("{}_{}.md", base, n) };
        let to = runs.join(&file);
        // takes the name first, as a rename would replace an older result; a link counts as taken
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        match crate::sys::set_mode(&mut opts, 0o600).open(&to) {
            Ok(_) => {
                return rename(&tmp, &to).map(|()| file).inspect_err(|_| {
                    let _ = fs::remove_file(&to);
                })
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => {
                let _ = fs::remove_file(&tmp);
                return Err(format!("{}: {}", to.display(), e));
            }
        }
    }
    let _ = fs::remove_file(&tmp);
    Err(format!("too many results named {}", base))
}

/// The text as it is in the file.
pub(super) fn read_run(root: &Path, file: &str) -> Result<String, String> {
    if !valid_file(file) {
        return Err("not a number of the inbox or the file name of a result".into());
    }
    let runs = root.join("schedules/runs");
    // the last part of the path is checked by `read`
    if !fs::symlink_metadata(&runs).is_ok_and(|m| m.is_dir()) {
        return Err(format!("no result named {}", file));
    }
    read(&runs.join(file)).map_err(|e| format!("{}: {}", file, e))?.ok_or_else(|| format!("no result named {}", file))
}

/// None: damaged. Entries with a wrong value are left out: a changed file name must never make kestrel read another file.
fn parse(text: &str) -> Option<Vec<(RunSummary, bool)>> {
    let v = json::parse(text).ok()?;
    if v.get("version")?.as_u64() != Some(1) {
        return None;
    }
    let one = |r: &Val| {
        let file = r.get_str("file").filter(|f| valid_file(f))?.to_string();
        let name = r.get_str("name").filter(|n| valid_name(n))?.to_string();
        Some((RunSummary { file, name, time: time_of(r.get("time"))? }, r.get("read")?.as_bool()?))
    };
    let mut runs: Vec<_> = v.get("runs")?.as_arr()?.iter().filter_map(one).collect();
    runs.drain(..runs.len().saturating_sub(MAX));
    Some(runs)
}

/// Reads, changes and writes under a lock of its own: the screen marks results as read while a run may be going on.
fn change(root: &Path, f: impl FnOnce(&mut Vec<(RunSummary, bool)>)) -> Result<(), String> {
    let dir = folder(root)?;
    let _lock = lock_file(&dir.join("inbox.lock"), true)?;
    let path = dir.join("inbox.json");
    let mut runs = read_to_change(&path, parse)?;
    f(&mut runs);
    let one = |(r, read): &(RunSummary, bool)| {
        obj([("file", Val::Str(r.file.clone())), ("name", Val::Str(r.name.clone())), ("time", Val::Num(r.time as f64)), ("read", Val::Bool(*read))])
    };
    let from = runs.len().saturating_sub(MAX);
    let v = obj([("version", Val::Num(1.0)), ("runs", Val::Arr(runs[from..].iter().map(one).collect()))]);
    replace(&path, &(v.to_json() + "\n"))
}

pub(super) fn add(root: &Path, file: &str, name: &str, time: i64) -> Result<(), String> {
    change(root, |runs| runs.push((RunSummary { file: file.into(), name: name.into(), time }, false)))
}

/// Newest first. Results whose file the user deleted are left out.
pub fn inbox_unread(root: &Path) -> Vec<RunSummary> {
    let runs = read(&root.join("schedules/inbox.json")).ok().flatten().and_then(|t| parse(&t)).unwrap_or_default();
    let there = |f: &str| fs::symlink_metadata(root.join("schedules/runs").join(f)).is_ok_and(|m| m.is_file());
    runs.into_iter().rev().filter(|(r, read)| !read && there(&r.file)).map(|(r, _)| r).collect()
}

/// `which`: number in `inbox_unread` from 1, or a file name. Marks it as read.
pub fn show_run(root: &Path, which: &str) -> Result<String, String> {
    let which = which.trim();
    let unread = inbox_unread(root);
    let file = if !which.is_empty() && which.bytes().all(|b| b.is_ascii_digit()) {
        let found = which.parse::<usize>().ok().and_then(|n| unread.get(n.checked_sub(1)?));
        found.ok_or_else(|| format!("no unread result {}; there are {}", which, unread.len()))?.file.clone()
    } else {
        which.to_string()
    };
    let text = sanitize::clean(&read_run(root, &file)?);
    if unread.iter().any(|r| r.file == file) {
        // if this fails it only stays unread; the user still gets the text
        let _ = change(root, |runs| runs.iter_mut().filter(|(r, _)| r.file == file).for_each(|(_, read)| *read = true));
    }
    Ok(text)
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::runs::tests::{answer, root, state_text, task};
    use super::super::{record_run, Recorded};
    use super::*;
    use std::os::unix::fs::symlink;

    fn inbox(root: &Path) -> String {
        fs::read_to_string(root.join("schedules/inbox.json")).unwrap()
    }
    fn write_inbox(root: &Path, text: &str) {
        fs::write(folder(root).unwrap().join("inbox.json"), text).unwrap();
    }

    #[test]
    fn unread_until_shown() {
        let r = root("unread");
        assert!(inbox_unread(&r).is_empty() && !r.exists(), "looking makes no files");
        for (i, name) in ["a", "b", "c"].iter().enumerate() {
            record_run(&r, &task(name), 50, &answer(&format!("text {}\x1b[2J", name)), 100 + i as i64).unwrap();
        }
        let names = || inbox_unread(&r).into_iter().map(|x| x.name).collect::<Vec<_>>();
        assert_eq!(names(), ["c", "b", "a"]);
        let t = show_run(&r, " 2 ").unwrap();
        assert!(t.starts_with("# b\n\nRun: ") && t.ends_with("text b\n") && !t.contains('\x1b'), "{:?}", t);
        assert_eq!(names(), ["c", "a"]);
        let c = inbox_unread(&r)[0].file.clone();
        show_run(&r, &c).unwrap();
        assert!(show_run(&r, &c).is_ok(), "also when it was read before");
        assert_eq!(names(), ["a"]);
        for bad in ["0", "2", "99999999999999999999999", "", "-1", "x.md"] {
            assert!(show_run(&r, bad).is_err(), "{}", bad);
        }
        fs::remove_file(r.join("schedules/runs").join(&inbox_unread(&r)[0].file)).unwrap();
        assert!(inbox_unread(&r).is_empty());
    }

    #[test]
    fn results_of_removed_tasks_stay_readable() {
        let r = root("removed");
        let Recorded::Saved(f) = record_run(&r, &task("gone"), 50, &answer("still here"), 100).unwrap() else { panic!() };
        fs::write(r.join("schedules.toml"), "").unwrap();
        super::super::note_new_tasks(&r, 200).unwrap();
        assert_eq!(inbox_unread(&r).len(), 1);
        assert!(show_run(&r, &f).unwrap().contains("still here") && state_text(&r).contains("gone"));
        fs::remove_file(r.join("schedules/inbox.json")).unwrap();
        assert!(show_run(&r, &f).is_ok(), "the file is enough");
    }

    #[test]
    fn keeps_the_newest_200() {
        let r = root("limit");
        let one = |i: usize| format!(r#"{{"file":"2026-01-01_{:04}_a.md","name":"a","time":{},"read":false}}"#, i, i);
        write_inbox(&r, &format!(r#"{{"version":1,"runs":[{}]}}"#, (0..250).map(one).collect::<Vec<_>>().join(",")));
        add(&r, "2026-01-02_0000_b.md", "b", 999).unwrap();
        let runs = parse(&inbox(&r)).unwrap();
        assert_eq!((runs.len(), runs[0].0.time, runs[199].0.time), (200, 51, 999));
    }

    #[test]
    fn file_names_cannot_leave_the_folder() {
        let r = root("names");
        folder(&r).unwrap();
        fs::write(r.join("secret.md"), "SECRET").unwrap();
        let abs = r.join("secret.md").display().to_string();
        let long = format!("2026-01-01_0900_{}.md", "a".repeat(60));
        for f in ["../../secret.md", &abs, "2026-01-01_0900_/../../../secret.md", "2026-01-01_0900_..md", "2026-01-01_0900_a\0.md", "secret.md", "é026-01-01_0900_a.md", &long] {
            write_inbox(&r, &obj([("version", Val::Num(1.0)), ("runs", Val::Arr(vec![obj([("file", Val::Str(f.to_string())), ("name", Val::Str("a".into())), ("time", Val::Num(5.0)), ("read", Val::Bool(false))])]))]).to_json());
            assert!(inbox_unread(&r).is_empty() && show_run(&r, "1").is_err() && show_run(&r, f).is_err(), "{}", f);
        }
        let link = "2026-01-01_0900_a.md";
        symlink(r.join("secret.md"), r.join("schedules/runs").join(link)).unwrap();
        write_inbox(&r, &format!(r#"{{"version":1,"runs":[{{"file":"{}","name":"a","time":5,"read":false}}]}}"#, link));
        assert!(inbox_unread(&r).is_empty() && show_run(&r, link).is_err(), "a link is not followed");
        assert!(valid_file(link) && valid_file("2026-01-01_0900_a_12.md"));
    }

    #[test]
    fn damaged_inbox() {
        let r = root("bad-inbox");
        let f = "2026-01-01_0900_a.md";
        folder(&r).unwrap();
        fs::write(r.join("schedules/runs").join(f), "x").unwrap();
        for bad in ["", "{", "[]", r#"{"version":1}"#, r#"{"version":2,"runs":[]}"#, r#"{"version":1,"runs":{}}"#] {
            write_inbox(&r, bad);
            assert!(inbox_unread(&r).is_empty());
            add(&r, f, "a", 5).unwrap();
            assert_eq!(inbox_unread(&r).len(), 1, "{}", bad);
            assert_eq!(fs::read_to_string(r.join("schedules/inbox.json.bad")).unwrap(), bad);
        }
        let good = format!(r#"{{"file":"{}","name":"a","time":5,"read":false}}"#, f);
        let wrong = ["1", "null", r#"{"file":7}"#, &good.replace(":5", ":1e300"), &good.replace(":5", ":-1"), &good.replace("false", "0"), &good.replace("\"a\"", "\"A b\"")].join(",");
        write_inbox(&r, &format!(r#"{{"version":1,"runs":[{},{}]}}"#, wrong, good));
        assert_eq!(inbox_unread(&r).len(), 1, "only the good entry");
    }

    #[test]
    fn adding_and_reading_at_the_same_time_loses_nothing() {
        let r = root("threads");
        std::thread::scope(|s| {
            for t in 0..4 {
                let r = &r;
                s.spawn(move || (0..10).for_each(|i| add(r, &format!("2026-01-0{}_00{:02}_a.md", t + 1, i), "a", 5).unwrap()));
            }
        });
        assert_eq!(parse(&inbox(&r)).unwrap().len(), 40);
    }
}
