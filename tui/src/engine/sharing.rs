//! Sharing one model server between several kestrels: the locks, the note of who started it, and `EngineUse`, which
//! starts it for the first and stops it after the last.

use super::gate::{find_listener_pid, verify_port_for};
use super::launch::{spawn, wait_started, Readiness};
use super::models::Model;
use super::running::Running;
use super::stop::{alive, start_time, stop_own, stop_running, Proc};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

const LOCK_SH: i32 = 1;
pub(super) const LOCK_EX: i32 = 2;
const LOCK_UN: i32 = 8;

/// Never waits. When a held lock cannot be changed to `kind`, it is lost.
pub(super) fn try_lock(f: &fs::File, kind: i32) -> bool {
    match kind {
        LOCK_UN => {
            crate::sys::unlock(f);
            true
        }
        LOCK_EX => crate::sys::try_lock(f, true),
        _ => crate::sys::try_lock(f, false),
    }
}

/// This kestrel's share in the Qwen on `port`. The last kestrel to leave stops Qwen, if a kestrel started it.
/// Two files in $XDG_RUNTIME_DIR, never deleted (the locks go with the process, also when it is killed):
/// - `.users`: locked shared by every kestrel that uses Qwen, exclusive by the one that stops it. Its text is
///   "PID START" of the launcher that a kestrel started: Strata's, the process `run-qwen4.sh --stop` ends, or the
///   script of a llama-server model.
/// - `.start`: locked while a kestrel looks for Qwen and starts it, so that only one does.
///
/// Without that folder each kestrel only stops what it started itself.
pub struct EngineUse {
    pub(super) port: u16,
    pub(super) dir: PathBuf,
    /// The folder of the files below, if there is one.
    pub(super) runtime: Option<PathBuf>,
    /// (.start, .users)
    files: Option<(fs::File, fs::File)>,
    started: Option<Proc>,
    /// What this kestrel uses, and whether with low RAM.
    pub(super) current: Option<(Model, bool)>,
}

impl EngineUse {
    pub fn new(port: u16, dir: PathBuf, runtime: Option<PathBuf>) -> Self {
        let runtime = runtime.filter(|d| d.is_absolute());
        let open = |path: fn(&Path, u16) -> PathBuf| {
            let path = path(runtime.as_ref()?, port);
            fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path).ok()
        };
        let files = open(|d, p| d.join(format!("kestrel-engine-{}.start", p))).zip(open(users_file));
        EngineUse { port, dir, runtime: runtime.filter(|_| files.is_some()), files, started: None, current: None }
    }

    /// The model this kestrel uses; None before `attach` and when no model runs after a failed switch.
    pub fn current(&self) -> Option<&Model> {
        self.current.as_ref().map(|(m, _)| m)
    }

    /// Use the running server if it has the model `want`, or start it. Ok(true): started. Call `finish` at the end,
    /// also after an error.
    pub fn attach(
        &mut self,
        want: &Model,
        low_ram: bool,
        restart: bool,
        wait_s: u64,
        stop: &AtomicBool,
        status: &mut dyn FnMut(&str),
    ) -> Result<bool, String> {
        let res = self.lock(wait_s, stop, status).and_then(|()| {
            // a model that is only kept is in nobody's way
            let restart = restart || self.take_kept();
            self.ensure(want, low_ram, restart, wait_s, stop, status)
        });
        if res.is_ok() {
            self.current = Some((want.clone(), low_ram));
            self.share(); // --restart made it exclusive; nobody can come between while we hold .start
        }
        if let (None, Some((_, users))) = (&self.current, &self.files) {
            try_lock(users, LOCK_UN); // refused: a kestrel that stays open without a model is in nobody's way
        }
        self.unlock_start();
        res
    }

    /// Stop the server if this is the last kestrel that uses it and a kestrel started it. With `keep` it stays for so long.
    pub fn finish(self, keep: Option<Duration>, status: &mut dyn FnMut(&str)) {
        if self.must_stop() {
            match keep.map(|t| (t, self.hand_over(t))) {
                Some((t, Ok(()))) => {
                    return status(&format!("the model stays loaded for {} minutes and holds about 15 GB of RAM. kestrel stop ends that", t.as_secs().div_ceil(60)));
                }
                Some((_, Err(why))) => status(&format!("the model does not stay loaded: {}", why)),
                None => {}
            }
            status("stopping the model server that kestrel started...");
            self.stop_own_engine();
        }
        // Only now the lock goes: a kestrel that starts meanwhile waits until the server is gone.
    }

    /// `.start`, and a share in `.users`.
    pub(super) fn lock(&self, wait_s: u64, stop: &AtomicBool, status: &mut dyn FnMut(&str)) -> Result<(), String> {
        let Some((start, users)) = &self.files else { return Ok(()) };
        // Another one may be starting the server (wait_s) or stopping it (15 s).
        let end = Instant::now() + Duration::from_secs(wait_s + 30);
        wait_lock(start, LOCK_EX, end, stop, status)?;
        wait_lock(users, LOCK_SH, end, stop, status)
    }

    pub(super) fn unlock_start(&self) {
        if let Some((start, _)) = &self.files {
            try_lock(start, LOCK_UN);
        }
    }

    /// Take a share in `.users` again after `only_user`, which gives it up when the answer is no. It can only fail while
    /// the last other kestrel stops the server; then this waits for it.
    pub(super) fn share(&self) {
        if let Some((_, users)) = &self.files {
            let end = Instant::now() + Duration::from_secs(30);
            let _ = wait_lock(users, LOCK_SH, end, &AtomicBool::new(false), &mut |_| {});
        }
    }

    pub(super) fn start_file(&self) -> Option<&fs::File> {
        self.files.as_ref().map(|f| &f.0)
    }

    pub(super) fn stop_own_engine(&self) {
        self.own().into_iter().for_each(|p| stop_own(&self.dir, p));
    }

    pub(super) fn only_user(&self) -> bool {
        self.files.as_ref().is_none_or(|(_, users)| try_lock(users, LOCK_EX))
    }

    fn must_stop(&self) -> bool {
        // When two leave at once, each gives up its shared lock before it asks, so the later one gets the lock.
        self.only_user() && !self.own().is_empty()
    }

    /// The launchers that kestrels started and that still run.
    pub(super) fn own(&self) -> Vec<Proc> {
        let mut v: Vec<Proc> = self.started.into_iter().chain(self.marker()).filter(|&p| alive(p)).collect();
        v.dedup();
        v
    }

    fn marker(&self) -> Option<Proc> {
        marker_in(&self.files.as_ref()?.1)
    }

    fn mark_started(&mut self, pid: u32) {
        self.started = start_time(pid).map(|t| (pid, t));
        if let (Some((_, users)), Some((pid, t))) = (&self.files, self.started) {
            let _ = users.set_len(0).and_then(|()| crate::sys::write_all_at(users, format!("{} {}\n", pid, t).as_bytes(), 0));
        }
    }

    /// Does the running server pass the gate, and does it have the wanted model? With low RAM asked for, a server that
    /// runs without it must not be used; the reverse is fine, it only is slower.
    pub(super) fn usable(&self, want: &Model, low_ram: bool) -> Result<(), String> {
        verify_port_for(self.port, want)?;
        let running = Running::on(self.port).ok_or("the model server is gone")?;
        running.check(want, &self.dir)?;
        if low_ram && !want.is_llama_server() && !running.low_ram() {
            return Err("Qwen is running without the low-RAM profile, but it was asked for".into());
        }
        Ok(())
    }

    fn ensure(
        &mut self,
        want: &Model,
        low_ram: bool,
        restart: bool,
        wait_s: u64,
        stop: &AtomicBool,
        status: &mut dyn FnMut(&str),
    ) -> Result<bool, String> {
        if let Some(running) = Running::on(self.port) {
            // Which model it is says more than what the gate finds wrong with it.
            let Err(why) = running.check(want, &self.dir).and_then(|()| self.usable(want, low_ram)) else {
                if want.is_llama_server() {
                    self.wait_loaded(want, wait_s, stop)?;
                }
                return Ok(false);
            };
            if !restart {
                return Err(format!("running server refused ({}); add --restart to switch", why));
            }
            if !self.only_user() {
                return Err(format!(
                    "running server refused ({}), and --restart is not possible: another kestrel is using it (a window or a watch run); close that one first",
                    why
                ));
            }
            status("Stopping the running model server...");
            self.stop_server()?;
        }
        self.start(want, low_ram, wait_s, stop, status)?;
        Ok(true)
    }

    pub(super) fn stop_server(&self) -> Result<(), String> {
        stop_running(&self.dir, self.port, &self.own())
    }

    /// The port must be free.
    pub(super) fn start(&mut self, want: &Model, low_ram: bool, wait_s: u64, stop: &AtomicBool, status: &mut dyn FnMut(&str)) -> Result<(), String> {
        if low_ram && want.is_llama_server() {
            status(&format!("Low RAM has no effect on the model {}.", want.name));
        }
        status(&format!("Starting the model {} offline...", want.name));
        let child = spawn(&self.dir, self.port, want, low_ram)?;
        self.mark_started(child.id());
        let mut ready = Readiness::new(self.port, &self.dir, want);
        wait_started(child, want, wait_s, stop, &mut || ready.ask())?;
        status(&format!("The model {} is ready (offline, verified by engine gate).", want.name));
        Ok(())
    }

    /// llama-server listens while it still loads its model.
    fn wait_loaded(&self, want: &Model, wait_s: u64, stop: &AtomicBool) -> Result<(), String> {
        let end = Instant::now() + Duration::from_secs(wait_s);
        let mut ready = Readiness::new(self.port, &self.dir, want);
        while !ready.ask()? {
            if stop.load(Ordering::SeqCst) || Instant::now() >= end || find_listener_pid(self.port).is_none() {
                return Err(format!("the running model {} does not answer yet", want.name));
            }
            thread::sleep(Duration::from_millis(300));
        }
        Ok(())
    }
}

pub(super) fn users_file(runtime: &Path, port: u16) -> PathBuf {
    runtime.join(format!("kestrel-engine-{}.users", port))
}

/// The launcher that a kestrel started, from the text of `.users`.
pub(super) fn marker_in(users: &fs::File) -> Option<Proc> {
    let mut buf = [0u8; 64];
    let n = crate::sys::read_at(users, &mut buf, 0).ok()?;
    let (pid, t) = std::str::from_utf8(&buf[..n]).ok()?.trim_end().split_once(' ')?;
    Some((pid.parse().ok()?, t.parse().ok()?))
}

fn wait_lock(f: &fs::File, kind: i32, end: Instant, stop: &AtomicBool, status: &mut dyn FnMut(&str)) -> Result<(), String> {
    let mut told = false;
    while !try_lock(f, kind) {
        if stop.load(Ordering::SeqCst) {
            return Err("stopped while waiting for another kestrel".into());
        }
        if Instant::now() >= end {
            return Err("another kestrel is still starting or stopping the model; try again later".into());
        }
        if !told {
            status("Waiting: another kestrel is starting or stopping the model...");
            told = true;
        }
        thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::fakes::{fake_engine, fake_qwen, stop_fake, temp_dir, up};
    use super::*;
    use std::os::unix::process::CommandExt;
    use std::process::Command;

    #[test]
    fn low_ram_passes_the_gate_and_is_checked_on_a_running_server() {
        let dir = temp_dir("lowram");
        let never = AtomicBool::new(false);
        let ensure = |port, low_ram| EngineUse::new(port, dir.clone(), None).attach(&Model::default(), low_ram, false, 1, &never, &mut |_| {});

        let (mut c, port) = fake_engine(&dir, "--resident-budget-gib 6");
        let got = (verify_port_for(port, &Model::default()), ensure(port, true), ensure(port, false));
        stop_fake(&mut c);
        assert_eq!(got, (Ok(()), Ok(false), Ok(false)));

        let (mut c, port) = fake_engine(&dir, "");
        let got = (ensure(port, false), ensure(port, true));
        stop_fake(&mut c);
        assert_eq!(got.0, Ok(false));
        let e = got.1.unwrap_err();
        assert!(e.contains("low-RAM") && e.contains("--restart"), "{}", e);

        let (mut c, port) = fake_engine(&dir, "--resident-budget-gib 6 --mcp-config x");
        let got = ensure(port, true);
        stop_fake(&mut c);
        assert!(got.unwrap_err().contains("forbidden args"), "the gate is as strict as before");
        let _ = fs::remove_dir_all(dir);
    }

    fn attach(u: &mut EngineUse, abliterated: bool, restart: bool) -> Result<bool, String> {
        let want = if abliterated { Model::abliterated_qwen() } else { Model::default() };
        u.attach(&want, false, restart, 20, &AtomicBool::new(false), &mut |_| {})
    }

    #[test]
    fn the_last_kestrel_stops_the_engine() {
        let (dir, port) = fake_qwen("last");
        let new = || EngineUse::new(port, dir.clone(), Some(dir.clone()));
        let quiet = &mut |_: &str| {};

        // Both start at once: one starts Qwen, the other waits and uses it.
        let (mut a, mut b) = (new(), new());
        let (ra, rb) = thread::scope(|s| {
            let t = s.spawn(|| attach(&mut a, false, false));
            (attach(&mut b, false, false), t.join().unwrap())
        });
        assert_eq!(ra.unwrap() as u8 + rb.unwrap() as u8, 1);
        assert_eq!(fs::read_to_string(dir.join("starts")).unwrap(), "x\n");
        let (starter, other) = if a.started.is_some() { (a, b) } else { (b, a) };
        // No other model under the feet of the second one, and a refused kestrel stops nothing.
        let mut c = new();
        let e = attach(&mut c, true, true).unwrap_err();
        assert!(e.contains("another kestrel is using it"), "{}", e);
        c.finish(None, quiet);
        starter.finish(None, quiet);
        assert!(up(port), "still used");
        other.finish(None, quiet);
        assert!(!up(port), "the last one stops it");

        // The starter is killed (its locks go, nothing is stopped): the next one stops Qwen.
        let mut a = new();
        assert_eq!(attach(&mut a, false, false), Ok(true));
        drop(a);
        let mut b = new();
        assert_eq!(attach(&mut b, false, false), Ok(false));
        // Alone it may switch models. Others can then use the new one.
        let mut b2 = new();
        b.finish(None, quiet);
        assert!(!up(port));
        assert_eq!(attach(&mut b2, false, false), Ok(true));
        assert!(attach(&mut b2, true, false).unwrap_err().contains("add --restart"));
        // one that was refused stays open without a model: it does not count as a user
        let mut refused = new();
        assert!(attach(&mut refused, true, false).is_err());
        assert!(b2.only_user(), "the refused one still counts");
        b2.share();
        assert_eq!(attach(&mut b2, true, true), Ok(true));
        let mut c = new();
        assert_eq!(attach(&mut c, true, false), Ok(false));
        b2.finish(None, quiet);
        assert!(up(port));
        c.finish(None, quiet);
        assert!(!up(port));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn an_engine_started_by_hand_is_not_stopped() {
        let (dir, port) = fake_qwen("hand");
        let mut hand = Command::new("bash").arg("run-qwen4.sh").current_dir(&dir).process_group(0).spawn().unwrap();
        let end = Instant::now() + Duration::from_secs(10);
        while verify_port_for(port, &Model::default()).is_err() && Instant::now() < end {
            thread::sleep(Duration::from_millis(50));
        }
        let pid = hand.id();
        let stale = format!("{} {}\n", pid, start_time(pid).unwrap() + 1); // the PID was reused
        let mut got = Vec::new();
        for marker in ["", "x", "1\n", &stale] {
            fs::write(dir.join(format!("kestrel-engine-{}.users", port)), marker).unwrap();
            let mut u = EngineUse::new(port, dir.clone(), Some(dir.clone()));
            got.push((attach(&mut u, false, false), u.must_stop()));
        }
        // No runtime folder: only the kestrel that started Qwen stops it.
        let mut u = EngineUse::new(port, dir.clone(), None);
        got.push((attach(&mut u, false, false), u.must_stop()));
        stop_fake(&mut hand);
        assert_eq!(got, vec![(Ok(false), false); 5]);
        assert_eq!(attach(&mut u, false, false), Ok(true));
        assert!(u.must_stop());
        u.finish(None, &mut |_| {});
        assert!(!up(port));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_new_kestrel_waits_while_qwen_is_being_stopped() {
        let (dir, port) = fake_qwen("wait");
        let new = || EngineUse::new(port, dir.clone(), Some(dir.clone()));
        let leaving = new();
        assert!(leaving.only_user());
        let (stop, mut said) = (AtomicBool::new(false), Vec::new());
        let e = new().attach(&Model::default(), false, false, 20, &stop, &mut |s| {
            said.push(s.to_string());
            stop.store(true, Ordering::SeqCst);
        });
        assert!(e.unwrap_err().contains("stopped while waiting"));
        assert!(said.len() == 1 && said[0].starts_with("Waiting"));
        assert!(!dir.join("starts").exists());
        drop(leaving);
        // a program that another test starts right now holds a copy of the lock until its exec
        let free = |_| new().only_user() || { std::thread::sleep(Duration::from_millis(10)); false };
        assert!((0..200).any(free));
        let _ = fs::remove_dir_all(dir);
    }
}
