//! When a task is due, and whether the battery allows a run. scripts/kestrel_schedule has the same rules in Python;
//! scripts/fixtures/schedule_cases.json tests both.

use super::runs::Entry;
use super::{Task, When};
#[cfg(unix)]
use std::ffi::c_char;
use std::fs;
use std::ops::RangeInclusive;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const DAY: i64 = 86_400;
/// Wait after a try that did not work.
const RETRY_AFTER: i64 = 900;
/// Then the slot is given up.
const MAX_TRIES: u32 = 3;

/// `struct tm` of glibc and musl on 64-bit Linux: nine ints, 4 bytes of padding, then the two fields for the zone.
#[cfg(unix)]
#[repr(C)]
#[derive(Clone, Copy)]
struct Tm {
    sec: i32,
    min: i32,
    hour: i32,
    mday: i32,
    mon: i32,
    year: i32,
    wday: i32,
    yday: i32,
    isdst: i32,
    gmtoff: i64,
    zone: *const c_char,
}

/// `struct tm` of the Windows CRT: nine ints.
#[cfg(windows)]
#[repr(C)]
#[derive(Clone, Copy)]
struct Tm {
    sec: i32,
    min: i32,
    hour: i32,
    mday: i32,
    mon: i32,
    year: i32,
    wday: i32,
    yday: i32,
    isdst: i32,
}

impl Tm {
    /// `day` may be past the end of the month or below 1: mktime and timegm put that right. isdst -1: libc finds out.
    fn new(year: i32, month: i32, day: i32, hour: u8, minute: u8) -> Tm {
        Tm {
            sec: 0,
            min: minute.into(),
            hour: hour.into(),
            mday: day,
            mon: month - 1,
            year: year - 1900,
            wday: 0,
            yday: 0,
            isdst: -1,
            #[cfg(unix)]
            gmtoff: 0,
            #[cfg(unix)]
            zone: std::ptr::null(),
        }
    }
}

#[cfg(unix)]
extern "C" {
    fn tzset();
    fn localtime_r(t: *const i64, out: *mut Tm) -> *mut Tm;
    fn mktime(tm: *mut Tm) -> i64;
    fn timegm(tm: *mut Tm) -> i64;
}

#[cfg(windows)]
extern "C" {
    fn _tzset();
    fn _localtime64_s(out: *mut Tm, t: *const i64) -> i32;
    fn _mktime64(tm: *mut Tm) -> i64;
    fn _mkgmtime64(tm: *mut Tm) -> i64;
}

/// Unix seconds.
pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

fn broken_down(t: i64) -> Tm {
    let mut tm = Tm::new(1970, 1, 1, 0, 0);
    // localtime_r alone need not notice that the user changed the time zone; tzset does. It only fails (and leaves tm
    // as it is) for years that do not fit an int.
    unsafe {
        #[cfg(unix)]
        {
            tzset();
            localtime_r(&t, &mut tm);
        }
        #[cfg(windows)]
        {
            _tzset();
            _localtime64_s(&mut tm, &t);
        }
    }
    tm
}

fn gmt_offset(t: i64) -> i64 {
    let tm = broken_down(t);
    #[cfg(unix)]
    {
        tm.gmtoff
    }
    #[cfg(windows)]
    {
        let mut copy = tm;
        unsafe { _mkgmtime64(&mut copy) - t }
    }
}

/// (year, month, day, hour, minute, weekday 0 = Monday) in local time.
pub(super) fn local(t: i64) -> (i32, u8, u8, u8, u8, u8) {
    let tm = broken_down(t);
    (tm.year + 1900, tm.mon as u8 + 1, tm.mday as u8, tm.hour as u8, tm.min as u8, ((tm.wday + 6) % 7) as u8)
}

/// The clock on the wall in seconds, as if it showed UTC.
fn wall(tm: Tm) -> i64 {
    let mut tm = tm;
    #[cfg(unix)]
    unsafe {
        timegm(&mut tm)
    }
    #[cfg(windows)]
    unsafe {
        _mkgmtime64(&mut tm)
    }
}

/// Unix seconds of a local time. For a time that comes twice (end of summer time) or never (its start), the answer of
/// glibc's mktime depends on earlier calls. Here it is always the first of the two, and the one after the gap (02:30
/// becomes 03:30): the offset from before the change, as Python's datetime.timestamp() does it.
fn unix(tm: Tm) -> i64 {
    let wanted = wall(tm);
    let mut copy = tm;
    #[cfg(unix)]
    let guess = unsafe { mktime(&mut copy) };
    #[cfg(windows)]
    let guess = unsafe { _mktime64(&mut copy) };
    let shows = |t: i64| t + gmt_offset(t);
    let by_old_offset = wanted - gmt_offset(guess - DAY);
    if shows(by_old_offset) != wanted && shows(guess) == wanted {
        guess
    } else {
        by_old_offset
    }
}

/// The times of a daily or weekly task on the days around `now` (0 = today).
fn slots_near(day: Option<u8>, hour: u8, minute: u8, now: i64, days: RangeInclusive<i32>) -> impl Iterator<Item = i64> {
    let today = broken_down(now);
    days.map(move |d| Tm::new(today.year + 1900, today.mon + 1, today.mday + d, hour, minute))
        // 1 January 1970 was a Thursday (3)
        .filter(move |tm| day.is_none_or(|day| (wall(*tm).div_euclid(DAY) + 3).rem_euclid(7) == i64::from(day)))
        .map(unix)
}

fn once(when: &When) -> Option<i64> {
    match *when {
        When::Once { year, month, day, hour, minute } => Some(unix(Tm::new(year, month.into(), day.into(), hour, minute))),
        _ => None,
    }
}

/// The latest scheduled time <= now; None for `Once` in the future.
pub(super) fn last_slot(when: &When, now: i64) -> Option<i64> {
    match *when {
        When::Daily { hour, minute } => slots_near(None, hour, minute, now, -2..=0).filter(|s| *s <= now).max(),
        When::Weekly { day, hour, minute } => slots_near(Some(day), hour, minute, now, -8..=0).filter(|s| *s <= now).max(),
        When::Interval { hours } => {
            let step = i64::from(hours.max(1)) * 3600;
            Some(now.div_euclid(step) * step)
        }
        When::Once { .. } => once(when).filter(|s| *s <= now),
    }
}

/// The first scheduled time > now; None for a `Once` that is over.
pub(super) fn next_slot(when: &When, now: i64) -> Option<i64> {
    match *when {
        When::Daily { hour, minute } => slots_near(None, hour, minute, now, 0..=2).filter(|s| *s > now).min(),
        When::Weekly { day, hour, minute } => slots_near(Some(day), hour, minute, now, 0..=8).filter(|s| *s > now).min(),
        When::Interval { hours } => last_slot(when, now).map(|s| s + i64::from(hours.max(1)) * 3600),
        When::Once { .. } => once(when).filter(|s| *s > now),
    }
}

/// The slot to run now, if any. The rules are in the briefing; the same as in scripts/kestrel_schedule/times.py.
pub(super) fn due_slot(task: &Task, entry: Option<&Entry>, now: i64) -> Option<i64> {
    if task.paused {
        return None;
    }
    let slot = last_slot(&task.when, now)?;
    // Far in the future: the clock was wrong then. Else the task would be silent until that day.
    let last_run = entry.and_then(|e| e.last_run).filter(|r| *r <= now + 86_400);
    if matches!(task.when, When::Once { .. }) {
        // also when it was written after its time: the user asked for exactly this run
        if last_run.is_some_and(|r| r >= slot) {
            return None;
        }
    } else {
        // Times before the task existed are not missed. None at all: a new task written by hand, not seen before.
        let since = task.created.or(entry.and_then(|e| e.first_seen));
        if slot <= last_run.max(since)? {
            return None;
        }
    }
    if let Some(e) = entry.filter(|e| e.last_slot == Some(slot)) {
        let failed = matches!(e.status.as_str(), "failed" | "deferred");
        // a last try in the future means the clock was set back: do not wait for it
        let recent = e.last_attempt.is_some_and(|a| a <= now && now - a < RETRY_AFTER);
        if e.attempts_for_slot >= MAX_TRIES || (failed && recent) {
            return None;
        }
    }
    Some(slot)
}

/// Tasks to run now, each with its slot, oldest slot first.
pub fn due_tasks(root: &Path, now: i64) -> Result<Vec<(Task, i64)>, String> {
    let tasks = super::config::list(root)?;
    if tasks.is_empty() {
        return Ok(Vec::new());
    }
    let state = super::runs::load_state(root);
    let mut due: Vec<(Task, i64)> =
        tasks.into_iter().filter_map(|t| due_slot(&t, state.get(&t.name), now).map(|slot| (t, slot))).collect();
    due.sort_by_key(|(_, slot)| *slot);
    Ok(due)
}

/// Err: why not.
pub fn battery_ok(min_battery: u8) -> Result<(), String> {
    battery_ok_in(Path::new("/sys/class/power_supply"), min_battery)
}

fn battery_ok_in(supplies: &Path, min_battery: u8) -> Result<(), String> {
    let (mut battery, mut best) = (false, None);
    // no such folder: a computer without a battery
    for dir in fs::read_dir(supplies).into_iter().flatten().flatten().map(|e| e.path()) {
        let read = |file: &str| fs::read_to_string(dir.join(file)).map(|s| s.trim().to_string()).unwrap_or_default();
        match read("type").as_str() {
            "Mains" | "USB" if read("online") == "1" => return Ok(()),
            // scope Device: the battery of a mouse or headset
            "Battery" if read("scope") != "Device" => {
                battery = true;
                best = best.max(read("capacity").parse::<u8>().ok());
            }
            _ => {}
        }
    }
    match best {
        _ if !battery => Ok(()),
        Some(p) if p >= min_battery => Ok(()),
        Some(p) => Err(format!("battery at {}%, needs {}% or AC power", p, min_battery)),
        None => Err("on battery, and its charge cannot be read".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::{self, Val};
    use crate::schedule::Notify;
    use crate::turn::ToolScope;

    const CASES: &str = include_str!("../../../scripts/fixtures/schedule_cases.json");
    const ZONES: [&str; 3] = ["Europe/Berlin", "Asia/Kolkata", "UTC"];

    /// Runs the test `name` again in a process of its own for each zone: libc reads TZ, which all threads share.
    /// Returns the zone there, and None in the first process.
    fn in_zones(name: &str, zones: &[&str]) -> Option<String> {
        if std::env::var_os("KESTREL_TEST_ZONE").is_some() {
            return std::env::var("TZ").ok();
        }
        for zone in zones {
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args([&format!("schedule::times::tests::{}", name), "--exact", "--nocapture"])
                .env("KESTREL_TEST_ZONE", "1")
                .env("TZ", zone)
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&out.stdout) + String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success() && text.contains("1 passed"), "{}: {}", zone, text);
        }
        None
    }

    /// Enough of config::parse_when for the texts in the shared file.
    fn when(s: &str) -> When {
        let w: Vec<&str> = s.split(' ').collect();
        let clock = |s: &str| (s[..2].parse().unwrap(), s[3..].parse().unwrap());
        match w[0] {
            "daily" => {
                let (hour, minute) = clock(w[1]);
                When::Daily { hour, minute }
            }
            "weekly" => {
                let day = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"].iter().position(|d| *d == w[1]).unwrap() as u8;
                let (hour, minute) = clock(w[2]);
                When::Weekly { day, hour, minute }
            }
            "interval" => When::Interval { hours: w[1].trim_end_matches('h').parse().unwrap() },
            "once" => {
                let (hour, minute) = clock(w[2]);
                let (year, month, day) = (w[1][..4].parse().unwrap(), w[1][5..7].parse().unwrap(), w[1][8..].parse().unwrap());
                When::Once { year, month, day, hour, minute }
            }
            other => panic!("{}", other),
        }
    }

    fn task(when: When, created: Option<i64>, paused: bool) -> Task {
        Task {
            name: "t".into(),
            when,
            prompt: "p".into(),
            tools: ToolScope::Web,
            profile: "short".into(),
            low_ram: true,
            notify: Notify::OnChange,
            paused,
            cwd: None,
            created,
        }
    }

    fn int(v: &Val, key: &str) -> Option<i64> {
        match v.get(key).unwrap_or_else(|| panic!("{} is missing", key)) {
            Val::Null => None,
            n => Some(n.as_f64().unwrap() as i64),
        }
    }

    #[test]
    fn shared_cases() {
        let all = json::parse(CASES).unwrap();
        let all = all.as_arr().unwrap();
        assert!(all.len() >= 40);
        assert!(all.iter().all(|c| ZONES.contains(&c.get_str("tz").unwrap())));
        let Some(zone) = in_zones("shared_cases", &ZONES) else { return };
        let mut wrong = Vec::new();
        for c in all.iter().filter(|c| c.get_str("tz") == Some(&zone)) {
            let t = c.get("task").unwrap();
            let t = task(when(t.get_str("schedule").unwrap()), int(t, "created"), t.get("paused").unwrap().as_bool().unwrap());
            let entry = c.get("entry").filter(|e| **e != Val::Null).map(|e| Entry {
                first_seen: int(e, "first_seen"),
                last_run: int(e, "last_run"),
                last_slot: int(e, "last_slot"),
                last_attempt: int(e, "last_attempt"),
                attempts_for_slot: int(e, "attempts_for_slot").unwrap() as u32,
                status: e.get_str("status").unwrap().into(),
                last_file: None,
            });
            let (now, want) = (int(c, "now").unwrap(), int(c, "due"));
            let got = due_slot(&t, entry.as_ref(), now);
            if got != want {
                wrong.push(format!("{}: {:?}, not {:?}", c.get_str("about").unwrap(), got, want));
            }
        }
        assert!(wrong.is_empty(), "{:#?}", wrong);
    }

    // The numbers in the next two tests come from Python's zoneinfo.
    #[test]
    fn next_and_last_slots() {
        let Some(_) = in_zones("next_and_last_slots", &["Europe/Berlin"]) else { return };
        let night = when("daily 02:30");
        // over the start of summer time (02:30 is 03:30 that day) and over its end (02:30 comes twice, runs once)
        for days in [[1774661400, 1774747800, 1774830600], [1792801800, 1792888200, 1792978200]] {
            for w in days.windows(2) {
                assert_eq!(next_slot(&night, w[0]), Some(w[1]));
                assert_eq!(next_slot(&night, w[1] - 1), Some(w[1]));
                assert_eq!(last_slot(&night, w[1] - 1), Some(w[0]));
                assert_eq!(last_slot(&night, w[1]), Some(w[1]));
            }
        }
        let monday = when("weekly mon 09:00");
        assert_eq!(next_slot(&monday, 1767600000), Some(1768204800));
        assert_eq!(next_slot(&monday, 1767599999), Some(1767600000));
        assert_eq!(next_slot(&when("interval 6h"), 21600), Some(43200));
        assert_eq!(next_slot(&when("interval 6h"), 21599), Some(21600));
        let o = when("once 2026-01-05 15:00");
        assert_eq!((next_slot(&o, 1767621599), last_slot(&o, 1767621599)), (Some(1767621600), None));
        assert_eq!((next_slot(&o, 1767621600), last_slot(&o, 1767621600)), (None, Some(1767621600)));
    }

    #[test]
    fn local_time() {
        let Some(zone) = in_zones("local_time", &ZONES) else { return };
        // Sunday, 29 March 2026, 01:30 UTC
        let (hour, minute) = [(3, 30), (7, 0), (1, 30)][ZONES.iter().position(|z| *z == zone).unwrap()];
        assert_eq!(local(1774747800), (2026, 3, 29, hour, minute, 6));
        assert!(now() > 1_760_000_000);
    }

    #[test]
    fn battery() {
        let root = std::env::temp_dir().join(format!("kestrel-battery-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let set = |supply: &str, files: &[(&str, &str)]| {
            fs::create_dir_all(root.join(supply)).unwrap();
            for (file, text) in files {
                fs::write(root.join(supply).join(file), format!("{}\n", text)).unwrap();
            }
        };
        assert_eq!(battery_ok_in(&root, 100), Ok(())); // no folder
        set("hidpp_battery_0", &[("type", "Battery"), ("scope", "Device"), ("capacity", "5")]);
        assert_eq!(battery_ok_in(&root, 100), Ok(())); // only a mouse
        set("AC", &[("type", "Mains"), ("online", "0")]);
        set("BAT0", &[("type", "Battery"), ("capacity", "30")]);
        assert!(battery_ok_in(&root, 35).unwrap_err().contains("30%"));
        assert_eq!(battery_ok_in(&root, 30), Ok(()));
        set("BAT0", &[("capacity", "40")]);
        assert_eq!(battery_ok_in(&root, 35), Ok(()));
        set("BAT0", &[("capacity", "3")]);
        set("BAT1", &[("type", "Battery"), ("scope", "System"), ("capacity", "36")]);
        assert_eq!(battery_ok_in(&root, 35), Ok(())); // the fuller one counts
        set("BAT1", &[("capacity", "?")]);
        assert!(battery_ok_in(&root, 35).is_err());
        set("BAT0", &[("capacity", "")]);
        assert!(battery_ok_in(&root, 0).unwrap_err().contains("cannot be read"));
        set("ucsi", &[("type", "USB"), ("online", "1")]);
        assert_eq!(battery_ok_in(&root, 100), Ok(()));
        set("ucsi", &[("online", "0")]);
        set("AC", &[("online", "1")]);
        assert_eq!(battery_ok_in(&root, 100), Ok(()));
        let _ = fs::remove_dir_all(&root);
    }
}
