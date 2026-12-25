//! Keeping the model loaded for a while after the last kestrel has left: `--keep 30m`, or `keep = "30m"` in settings.toml.
//! Off by default, because the model holds about 15 GB of RAM.
//!
//! The last kestrel writes a mark into the file `.keep` beside the locks of `sharing.rs` and starts a keeper, a kestrel
//! without a screen (`KEEPER`). It stops the engine when the time is over, when memory gets low, on battery, and when it gets
//! SIGTERM. A kestrel that starts takes the mark out, always while it holds `.start`; then the keeper only ends. The
//! keeper has no share in `.users`: a kestrel that uses the model finds nobody else there.

use super::launch::on_battery_now;
use super::models::Model;
use super::sharing::{try_lock, EngineUse, LOCK_EX};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The hidden first word of the keeper: KEEPER PORT SECONDS MARK.
const KEEPER: &str = "--engine-keeper";
const MAX_HOURS: u64 = 12;
/// With less free RAM the model goes at once: nobody uses it, and something else needs the memory.
const MIN_FREE: u64 = 4 << 30;
const TICK: Duration = Duration::from_secs(2);

/// The time of `--keep`: 30m, 2h, or off (None).
pub fn keep_time(s: &str) -> Result<Option<Duration>, String> {
    let bad = || format!("{:?} is no time to keep the model; use for example 30m or 2h (at most {}h), or off", s, MAX_HOURS);
    let s = s.trim();
    if matches!(s, "off" | "0") {
        return Ok(None);
    }
    let (n, unit) = match (s.strip_suffix('m'), s.strip_suffix('h')) {
        (Some(n), _) => (n, 60),
        (_, Some(n)) => (n, 3600),
        _ => return Err(bad()),
    };
    let n: u64 = n.parse().map_err(|_| bad())?;
    let secs = n.checked_mul(unit).filter(|s| (1..=MAX_HOURS * 3600).contains(s)).ok_or_else(bad)?;
    Ok(Some(Duration::from_secs(secs)))
}

/// Why the model must not stay loaded now.
fn in_the_way(battery: bool, free: u64) -> Option<&'static str> {
    match (battery, free < MIN_FREE) {
        (true, _) => Some("the laptop runs on battery"),
        (_, true) => Some("memory is low"),
        _ => None,
    }
}

fn in_the_way_now() -> Option<&'static str> {
    in_the_way(on_battery_now(), crate::vision::mem_available())
}

fn file(runtime: &Path, port: u16) -> PathBuf {
    runtime.join(format!("kestrel-engine-{}.keep", port))
}

fn mark_in(runtime: &Path, port: u16) -> Option<String> {
    std::fs::read_to_string(file(runtime, port)).ok().filter(|m| !m.is_empty())
}

impl EngineUse {
    /// The last kestrel is gone and its model is kept. Take that over: the keeper ends. Only while `.start` is held.
    pub(super) fn take_kept(&self) -> bool {
        let Some(dir) = &self.runtime else { return false };
        let kept = mark_in(dir, self.port).is_some();
        if kept {
            let _ = std::fs::remove_file(file(dir, self.port));
        }
        kept && !self.own().is_empty()
    }

    /// Instead of stopping the model: hand it to a keeper. Only for the last kestrel. Err: why it does not stay.
    pub(super) fn hand_over(&self, time: Duration) -> Result<(), String> {
        if self.current().is_some_and(Model::is_llama_server) {
            return Err("only models on Strata can stay loaded".into());
        }
        if let Some(why) = in_the_way_now() {
            return Err(why.into());
        }
        self.start_keeper(time, &mut |c| c.spawn().map(drop))
    }

    fn start_keeper(&self, time: Duration, spawn: &mut dyn FnMut(&mut Command) -> std::io::Result<()>) -> Result<(), String> {
        let dir = self.runtime.as_ref().ok_or("there is no XDG_RUNTIME_DIR")?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        let mark = format!("{}-{}", std::process::id(), now.as_nanos());
        let path = file(dir, self.port);
        std::fs::write(&path, &mark).map_err(|e| format!("{}: {}", path.display(), e))?;
        // a new build may have replaced the file of this program
        let me = std::env::current_exe().ok().filter(|p| p.is_file()).unwrap_or_else(|| "/proc/self/exe".into());
        let mut c = Command::new(me);
        c.args([KEEPER, &self.port.to_string(), &time.as_secs().to_string(), &mark]);
        c.current_dir("/").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        extern "C" {
            fn setsid() -> i32;
        }
        // a session of its own: closing the terminal does not end it
        unsafe {
            c.pre_exec(|| {
                setsid();
                Ok(())
            })
        };
        spawn(&mut c).map_err(|e| {
            let _ = std::fs::remove_file(&path);
            format!("the keeper does not start: {}", e)
        })
    }

    /// The keeper's work, until the engine is stopped or somebody else has it. `over`: why it must stop now.
    fn keep(&self, mark: &str, stop: &AtomicBool, tick: Duration, over: &dyn Fn() -> bool) {
        let Some((start, dir)) = self.start_file().zip(self.runtime.as_ref()) else { return };
        let mine = || mark_in(dir, self.port).as_deref() == Some(mark);
        while mine() {
            let end = stop.load(Ordering::SeqCst) || over() || self.own().is_empty(); // the last: `kestrel stop`
            // `.start` is held by a kestrel that comes, for as long as it needs to take the mark; or by one that leaves
            if end && try_lock(start, LOCK_EX) {
                if mine() && self.only_user() {
                    self.stop_own_engine();
                    let _ = std::fs::remove_file(file(dir, self.port));
                }
                return;
            }
            std::thread::sleep(tick);
        }
    }
}

/// `KEEPER PORT SECONDS MARK`. None: the arguments are something else.
pub fn keeper(args: &[String], stop: &AtomicBool) -> Option<()> {
    let [word, port, secs, mark] = args else { return None };
    let (port, secs) = (port.parse().ok()?, secs.parse().ok().filter(|_| word == KEEPER)?);
    let engine = EngineUse::new(port, super::qwen_dir(), std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from));
    // the time of the clock: it goes on while the laptop sleeps
    let end = SystemTime::now() + Duration::from_secs(secs);
    engine.keep(mark, stop, TICK, &|| SystemTime::now() >= end || in_the_way_now().is_some());
    Some(())
}

#[cfg(test)]
mod tests {
    use super::super::fakes::{fake_qwen, up};
    use super::*;
    use std::fs;
    use std::time::Instant;

    const FAST: Duration = Duration::from_millis(20);

    #[test]
    fn times() {
        assert_eq!(keep_time("30m"), Ok(Some(Duration::from_secs(1800))));
        assert_eq!(keep_time(" 2h "), Ok(Some(Duration::from_secs(7200))));
        assert_eq!((keep_time("off"), keep_time("0")), (Ok(None), Ok(None)));
        for bad in ["", "30", "m", "-5m", "13h", "0m", "1.5h", "99999999999999999999h", "always", "30 m"] {
            assert!(keep_time(bad).is_err(), "{:?}", bad);
        }
    }

    #[test]
    fn not_on_battery_and_not_with_little_memory() {
        assert_eq!(in_the_way(false, MIN_FREE), None);
        assert!(in_the_way(true, 20 << 30).unwrap().contains("battery") && in_the_way(false, MIN_FREE - 1).unwrap().contains("memory"));
    }

    fn attach(u: &mut EngineUse, m: &Model) -> Result<bool, String> {
        u.attach(m, false, false, 20, &AtomicBool::new(false), &mut |_| {})
    }
    /// The last kestrel leaves; returns the keeper's mark.
    fn left(u: EngineUse, dir: &Path) -> String {
        assert!(u.only_user() && !u.own().is_empty());
        let mut line = Vec::new();
        u.start_keeper(Duration::from_secs(60), &mut |c| {
            line = c.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
            Ok(())
        })
        .unwrap();
        assert_eq!((line[0].as_str(), line[2].as_str()), (KEEPER, "60"));
        assert_eq!(mark_in(dir, u.port).as_ref(), Some(&line[3]));
        line.remove(3)
    }

    #[test]
    fn the_keeper_stops_the_engine_or_gives_it_away() {
        let (dir, port) = fake_qwen("keep");
        let new = || EngineUse::new(port, dir.clone(), Some(dir.clone()));
        let (qwen, go) = (Model::default(), AtomicBool::new(false));
        let kept = || {
            let mut a = new();
            attach(&mut a, &qwen).unwrap();
            left(a, &dir)
        };
        let starts = || fs::read_to_string(dir.join("starts")).unwrap().lines().count();

        // the time is over
        let mark = kept();
        assert!(up(port));
        let t = Instant::now();
        new().keep(&mark, &go, FAST, &|| t.elapsed() > Duration::from_millis(200));
        assert!(!up(port) && t.elapsed() >= Duration::from_millis(200) && mark_in(&dir, port).is_none());
        // SIGTERM
        let mark = kept();
        new().keep(&mark, &AtomicBool::new(true), FAST, &|| false);
        assert!(!up(port));

        // a new kestrel uses it: no new start, and the keeper ends without touching it, also when its time is over
        let mark = kept();
        let n = starts();
        let mut b = new();
        assert_eq!(attach(&mut b, &qwen), Ok(false));
        new().keep(&mark, &go, FAST, &|| false);
        new().keep(&mark, &go, FAST, &|| true);
        assert!(up(port) && starts() == n);
        // that one leaves without --keep: the rule is as before
        b.finish(None, &mut |_| {});
        assert!(!up(port));

        // `kestrel stop`: nothing is left to keep
        let mark = kept();
        new().stop_own_engine();
        new().keep(&mark, &go, FAST, &|| false);
        assert!(!up(port) && mark_in(&dir, port).is_none());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_kept_model_gives_way_to_another_one() {
        let (dir, port) = fake_qwen("keepother");
        let new = || EngineUse::new(port, dir.clone(), Some(dir.clone()));
        let (a, b) = (Model::default(), Model::abliterated_qwen());
        let mut u = new();
        attach(&mut u, &a).unwrap();
        left(u, &dir);
        let mut v = new();
        assert_eq!(attach(&mut v, &b), Ok(true), "without --restart: nobody uses the old one");
        assert!(v.usable(&b, false).is_ok());
        // but not one that is in use
        assert!(attach(&mut new(), &a).unwrap_err().contains("--restart"));
        v.finish(None, &mut |_| {});
        assert!(!up(port));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn without_a_keeper_the_engine_is_stopped() {
        let (dir, port) = fake_qwen("keepfail");
        let mut u = EngineUse::new(port, dir.clone(), Some(dir.clone()));
        attach(&mut u, &Model::default()).unwrap();
        let no = &mut |_: &mut Command| Err(std::io::Error::other("no"));
        assert!(u.start_keeper(Duration::from_secs(60), no).is_err() && mark_in(&dir, port).is_none());
        u.finish(None, &mut |_| {});
        assert!(!up(port));
        // without a runtime folder nobody could take it over
        let mut u = EngineUse::new(port, dir.clone(), None);
        attach(&mut u, &Model::default()).unwrap();
        assert!(u.start_keeper(Duration::from_secs(60), &mut |_| Ok(())).unwrap_err().contains("XDG_RUNTIME_DIR"));
        u.finish(None, &mut |_| {});
        assert!(!up(port));
        let _ = fs::remove_dir_all(dir);
    }
}
