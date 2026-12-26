//! Changing the model while kestrel runs.

use super::models::Model;
use super::running::Running;
use super::sharing::EngineUse;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};

/// Seconds a model gets to start. MiroThinker is 16 GB on a slow drive.
const WAIT_S: u64 = 300;

/// Why the wanted model does not run, and which one runs now.
#[derive(Clone, Debug, PartialEq)]
pub struct SwitchFailed {
    pub why: String,
    pub running: Option<Box<Model>>,
}

impl fmt::Display for SwitchFailed {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match &self.running {
            Some(m) => write!(f, "{}. The model {} is running.", self.why, m.name),
            None => write!(f, "{}. No model is running for kestrel now.", self.why),
        }
    }
}

impl EngineUse {
    /// Stop the present model and start `want`. Ok(false): it ran already, nothing was done. An engine that was started by
    /// hand is stopped too; what runs afterwards is kestrel's own and stops with the last kestrel.
    ///
    /// When `want` does not start, or `stop` is set meanwhile, the previous model is started again. For that `stop` is
    /// set back to false; setting it once more ends this second start, too. So give it a flag of its own, not the one that
    /// ends kestrel, and to quit set it until this returns.
    pub fn switch(&mut self, want: &Model, low_ram: bool, stop: &AtomicBool, status: &mut dyn FnMut(&str)) -> Result<bool, SwitchFailed> {
        let res = match self.lock(WAIT_S, stop, status) {
            Ok(()) => self.switch_locked(want, low_ram, stop, status),
            Err(why) => Err(why),
        };
        self.share();
        self.unlock_start();
        res.map_err(|why| SwitchFailed { why, running: self.current().cloned().map(Box::new) })
    }

    /// On an error `self.current` is what runs now.
    fn switch_locked(&mut self, want: &Model, low_ram: bool, stop: &AtomicBool, status: &mut dyn FnMut(&str)) -> Result<bool, String> {
        let same_ctx = || Running::on(self.port).and_then(|r| r.ctx()).is_none_or(|c| c == want.ctx);
        if self.usable(want, low_ram).is_ok() && same_ctx() {
            self.current = Some((want.clone(), low_ram));
            return Ok(false);
        }
        // Better to find out now than after a minute without a model.
        want.check_files(&self.dir).map_err(|e| format!("the model {} cannot start: {}", want.name, e))?;
        if stop.load(Ordering::SeqCst) {
            return Err("switching was stopped".into());
        }
        if !self.only_user() {
            self.share();
            let why = "another kestrel is using the model (a window or a watch run); close that one first".to_string();
            // It may have left at this very moment and stopped the server.
            return Err(self.go_back(why, stop, status));
        }
        status("Stopping the running model...");
        let res = self.stop_server().and_then(|()| self.start(want, low_ram, WAIT_S, stop, status));
        match res {
            Ok(()) => {
                self.current = Some((want.clone(), low_ram));
                Ok(true)
            }
            Err(why) => Err(self.go_back(why, stop, status)),
        }
    }

    /// Make sure that the previous model runs. Returns `why` with what went wrong here added.
    fn go_back(&mut self, why: String, stop: &AtomicBool, status: &mut dyn FnMut(&str)) -> String {
        let Some((model, low_ram)) = self.current.clone() else { return why };
        if self.usable(&model, low_ram).is_ok() {
            return why;
        }
        stop.store(false, Ordering::SeqCst);
        status(&format!("{}. Going back to the model {}...", why, model.name));
        let started = match Running::on(self.port) {
            Some(_) => Err("the port is still in use".into()),
            None => self.start(&model, low_ram, WAIT_S, stop, status),
        };
        match started {
            Ok(()) => why,
            Err(e) => {
                self.current = None;
                format!("{}; going back to the model {} failed too: {}", why, model.name, e)
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::fakes::{fake_llama, fake_qwen, stop_fake, up};
    use super::super::gate::{verify_port, verify_port_for};
    use super::super::models::Start;
    use super::*;
    use std::fs;
    use std::os::unix::process::CommandExt;
    use std::path::Path;
    use std::process::Command;
    use std::thread;
    use std::time::{Duration, Instant};

    fn attached(dir: &Path, port: u16, m: &Model) -> EngineUse {
        let mut u = EngineUse::new(port, dir.into(), Some(dir.into()));
        u.attach(m, false, false, 20, &AtomicBool::new(false), &mut |_| {}).unwrap();
        u
    }
    fn switch(u: &mut EngineUse, m: &Model) -> Result<bool, SwitchFailed> {
        u.switch(m, false, &AtomicBool::new(false), &mut |_| {})
    }
    fn starts(dir: &Path) -> usize {
        fs::read_to_string(dir.join("starts")).unwrap().lines().count()
    }

    #[test]
    fn there_and_back() {
        let (dir, port) = fake_qwen("switch");
        let (a, b) = (Model::default(), Model::abliterated_qwen());
        let mut u = attached(&dir, port, &a);
        assert_eq!(switch(&mut u, &a), Ok(false));
        assert_eq!(starts(&dir), 1, "nothing to do");
        assert_eq!(switch(&mut u, &b), Ok(true));
        assert!(u.usable(&b, false).is_ok() && u.usable(&a, false).is_err());
        assert_eq!(u.current(), Some(&b));
        // Others can join, and then nobody switches; the refused one still counts as a user.
        let mut v = attached(&dir, port, &b);
        let e = switch(&mut u, &a).unwrap_err();
        assert!(e.why.contains("another kestrel is using"), "{}", e);
        assert_eq!(e.running.as_deref(), Some(&b));
        assert_eq!(switch(&mut u, &b), Ok(false));
        assert_eq!(starts(&dir), 2);
        v.finish(None, &mut |_| {});
        assert!(up(port), "u still uses it");
        assert_eq!(switch(&mut u, &a), Ok(true));
        v = attached(&dir, port, &a);
        u.finish(None, &mut |_| {});
        assert!(up(port));
        v.finish(None, &mut |_| {});
        assert!(!up(port), "the last one stops what the switch started");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_failed_switch_goes_back() {
        let (dir, port) = fake_qwen("back");
        let (a, b) = (Model::default(), Model::abliterated_qwen());
        let mut u = attached(&dir, port, &a);
        fs::write(dir.join("files/abliterated/broken"), "").unwrap();
        let e = switch(&mut u, &b).unwrap_err();
        assert!(e.why.contains("ended early") && e.to_string().ends_with("The model qwen is running."), "{}", e);
        assert_eq!((e.running.as_deref(), u.current()), (Some(&a), Some(&a)));
        assert!(u.usable(&a, false).is_ok());

        // Missing files are noticed before anything is stopped.
        let n = starts(&dir);
        fs::remove_file(dir.join("files/abliterated/trunk.gguf")).unwrap();
        let e = switch(&mut u, &b).unwrap_err();
        assert!(e.why.contains("trunk.gguf is missing") && e.running.as_deref() == Some(&a));
        assert_eq!(starts(&dir), n);

        // The previous one does not start either: no model, and another try works.
        fs::write(dir.join("files/abliterated/trunk.gguf"), "").unwrap();
        fs::write(dir.join("files/normal/broken"), "").unwrap();
        let e = switch(&mut u, &b).unwrap_err();
        assert!(e.why.contains("failed too") && e.running.is_none() && e.to_string().contains("No model"), "{}", e);
        assert!(!up(port) && u.current().is_none());
        fs::remove_file(dir.join("files/normal/broken")).unwrap();
        assert_eq!(switch(&mut u, &a), Ok(true));
        u.finish(None, &mut |_| {});
        assert!(!up(port));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_cancelled_switch_goes_back() {
        let (dir, port) = fake_qwen("cancel");
        let (a, b) = (Model::default(), Model::abliterated_qwen());
        let mut u = attached(&dir, port, &a);
        fs::write(dir.join("files/abliterated/slow"), "").unwrap();
        let stop = AtomicBool::new(false);
        let e = u.switch(&b, false, &stop, &mut |s| stop.store(s.contains("Starting the model abliterated"), Ordering::SeqCst)).unwrap_err();
        assert!(e.why.contains("stopped while"), "{}", e);
        assert_eq!(e.running.as_deref(), Some(&a));
        assert!(u.usable(&a, false).is_ok());
        // Cancelled twice: no model.
        let e = u.switch(&b, false, &stop, &mut |s| stop.store(s.starts_with("Starting"), Ordering::SeqCst)).unwrap_err();
        assert!(e.running.is_none() && !up(port), "{}", e);
        // Before it begins: nothing is touched.
        let n = starts(&dir);
        assert!(u.switch(&b, false, &AtomicBool::new(true), &mut |_| {}).unwrap_err().why.contains("stopped"));
        assert_eq!(starts(&dir), n);
        u.finish(None, &mut |_| {});
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn an_engine_started_by_hand_becomes_kestrels_own() {
        let (dir, port) = fake_qwen("hand-switch");
        let (a, b) = (Model::default(), Model::abliterated_qwen());
        let mut hand = Command::new("bash").arg("run-qwen4.sh").current_dir(&dir).process_group(0).spawn().unwrap();
        let end = Instant::now() + Duration::from_secs(10);
        while verify_port_for(port, &a).is_err() && Instant::now() < end {
            thread::sleep(Duration::from_millis(50));
        }
        let mut u = attached(&dir, port, &a);
        assert!(u.own().is_empty());
        assert_eq!(switch(&mut u, &b), Ok(true));
        assert!(hand.try_wait().unwrap().is_some(), "stopped");
        u.finish(None, &mut |_| {});
        assert!(!up(port));
        stop_fake(&mut hand);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn llama_server_models() {
        let (dir, port) = fake_qwen("llama");
        let qwen = Model::default();
        let miro = fake_llama(&dir, "miro", "");
        let mut u = attached(&dir, port, &qwen);
        let mut said = String::new();
        let quiet = AtomicBool::new(false);
        assert_eq!(u.switch(&miro, true, &quiet, &mut |s| said += s), Ok(true));
        assert!(said.contains("no effect"), "{}", said);
        assert_eq!((verify_port_for(port, &miro), u.usable(&miro, true)), (Ok(()), Ok(())));
        assert!(verify_port_for(port, &qwen).unwrap_err().contains("Strata"), "never in place of Strata");
        assert!(verify_port(port).is_err());
        assert_eq!(switch(&mut u, &miro), Ok(false));
        let longer = Model { ctx: 32_768, ..miro.clone() };
        assert_eq!(switch(&mut u, &longer), Ok(true), "another context size needs a new start");

        // Refused: a server with a forbidden flag, one with another alias, one that says what it is.
        for (name, more, why) in [("web", "--tools all", "forbidden args"), ("alias", "", "was asked for"), ("odd", "--x Uncensored", "abliterated")] {
            let mut bad = fake_llama(&dir, name, more);
            if name == "alias" {
                bad.id = "other".into();
            }
            let e = switch(&mut u, &bad).unwrap_err();
            assert!(e.why.contains(why), "{}", e);
            assert_eq!(e.running.as_deref(), Some(&longer));
        }
        assert_eq!(switch(&mut u, &qwen), Ok(true));
        assert!(verify_port_for(port, &miro).is_err());
        assert_eq!(switch(&mut u, &miro), Ok(true));
        u.finish(None, &mut |_| {});
        assert!(!up(port), "the last kestrel stops llama-server");

        // Started by hand: an attached kestrel leaves it alone, a switch stops it.
        let Start::LlamaServer { script, .. } = &miro.start else { unreachable!() };
        let mut hand = Command::new("bash").arg(script).arg("16384").env("PORT", port.to_string()).env_remove("MCP").process_group(0).spawn().unwrap();
        let end = Instant::now() + Duration::from_secs(10);
        while !up(port) && Instant::now() < end {
            thread::sleep(Duration::from_millis(50));
        }
        attached(&dir, port, &miro).finish(None, &mut |_| {});
        assert!(up(port));
        let mut u = attached(&dir, port, &miro);
        assert_eq!(switch(&mut u, &qwen), Ok(true));
        assert!(hand.try_wait().unwrap().is_some());
        u.finish(None, &mut |_| {});
        assert!(!up(port));
        let _ = fs::remove_dir_all(dir);
    }
}
