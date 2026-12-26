//! Starting a model server and waiting until it can answer.

use super::gate::verify_port_for;
use super::http::answers_ok;
use super::models::{Model, Start};
use super::running::Running;
use super::stop::{kill_group, stop_child, LAUNCHER_GRACE};
use super::DEFAULT_PORT;
use std::env;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// Has run-qwen4.sh (or run-qwen4.ps1 on Windows); another folder: KESTREL_QWEN_DIR.
#[cfg(not(windows))]
const DEFAULT_QWEN_DIR: &str = "/mnt/shared/AI/qwen4";
#[cfg(windows)]
const DEFAULT_QWEN_DIR: &str = r"F:\AI\qwen4";

/// GiB of memory for the experts in the launcher's low-RAM profile.
const LOW_RAM_GIB: &str = "6";
/// What the launcher makes of --lowram for the engine.
pub(super) const LOW_RAM_FLAG: &str = "--resident-budget-gib";

const POLL: Duration = Duration::from_millis(300);

pub fn qwen_dir() -> PathBuf {
    qwen_dir_from(env::var_os("KESTREL_QWEN_DIR"))
}

fn qwen_dir_from(set: Option<std::ffi::OsString>) -> PathBuf {
    set.filter(|s| !s.is_empty()).map_or_else(|| DEFAULT_QWEN_DIR.into(), PathBuf::from)
}

#[cfg(not(windows))]
fn strata_args(runcfg: Option<&Path>, ctx: u32, port: u16, low_ram: bool) -> Vec<String> {
    let mut args = vec!["run-qwen4.sh".to_string(), "--ctx".into(), ctx.to_string()];
    if let Some(cfg) = runcfg {
        args.extend(["--runcfg".into(), cfg.to_string_lossy().into_owned()]);
    }
    if low_ram {
        args.extend(["--lowram".into(), LOW_RAM_GIB.into()]);
    }
    if port != DEFAULT_PORT {
        args.extend(["--port".into(), port.to_string()]);
    }
    args
}

#[cfg(windows)]
fn strata_args(runcfg: Option<&Path>, ctx: u32, port: u16, low_ram: bool) -> Vec<String> {
    let mut args = vec![
        "-NoProfile".to_string(),
        "-ExecutionPolicy".into(),
        "Bypass".into(),
        "-File".into(),
        "run-qwen4.ps1".into(),
        "-Ctx".into(),
        ctx.to_string(),
    ];
    if let Some(cfg) = runcfg {
        args.extend(["-RunCfg".into(), cfg.to_string_lossy().into_owned()]);
        if cfg.to_string_lossy().to_ascii_lowercase().contains("abliterated") {
            args.push("-Abliterated".into());
        }
    }
    if low_ram {
        args.extend(["-LowRam".into(), "-ResidentGiB".into(), LOW_RAM_GIB.into()]);
    }
    if port != DEFAULT_PORT {
        args.extend(["-Port".into(), port.to_string()]);
    }
    args
}

/// Variables that would change llama-server or that the gate refuses, such as those of a surrounding agent.
fn not_for_llama(name: &str) -> bool {
    let n = name.to_ascii_uppercase();
    n.starts_with("LLAMA_") || n.contains("MCP")
}

#[cfg(not(windows))]
const SUPPLIES: &str = "/sys/class/power_supply";

/// The warning for a chat on battery power: once, and again after the charger was in between.
pub fn battery_note() -> Option<&'static str> {
    static TOLD: AtomicBool = AtomicBool::new(false);
    note_once(on_battery_now(), &TOLD)
}

fn note_once(battery: bool, told: &AtomicBool) -> Option<&'static str> {
    (!told.swap(battery, Ordering::SeqCst) && battery).then_some("⚠ On battery: slower, and it drains fast. Plug in for full speed.")
}

pub(super) fn on_battery_now() -> bool {
    #[cfg(windows)]
    {
        crate::sys::on_battery()
    }
    #[cfg(not(windows))]
    {
        on_battery(Path::new(SUPPLIES))
    }
}

/// Like `on_ac` in qwen4_linux.py, but a computer without a mains device in the list is not "on battery".
#[cfg(any(not(windows), test))]
fn on_battery(supplies: &Path) -> bool {
    let read = |p: PathBuf| std::fs::read_to_string(p).unwrap_or_default().trim().to_string();
    let mains: Vec<PathBuf> = std::fs::read_dir(supplies).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| read(p.join("type")) == "Mains").collect();
    !mains.is_empty() && mains.iter().all(|p| read(p.join("online")) != "1")
}

/// `kestrel engine [--model NAME | --abliterated]` and `kestrel stop`: the engine by hand, without a chat and with its output shown.
/// None: the words are something else, such as a prompt.
pub fn by_hand(args: &[String], find: &dyn Fn(Option<&str>) -> Result<Model, String>) -> Option<Result<Command, String>> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let model = match words[..] {
        ["stop"] => {
            #[cfg(not(windows))]
            let mut c = {
                let mut c = Command::new("sh");
                c.args(["run-qwen4.sh", "--stop"]);
                c
            };
            #[cfg(windows)]
            let mut c = {
                let mut c = Command::new("powershell");
                c.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "run-qwen4.ps1", "-Stop"]);
                c
            };
            c.current_dir(qwen_dir());
            return Some(Ok(c));
        }
        ["engine"] => find(None),
        ["engine", "--model", name] => find(Some(name)),
        ["engine", "--abliterated"] => find(Some("abliterated")),
        ["engine", ..] => Err("use kestrel engine, kestrel engine --model NAME or kestrel engine --abliterated. For a prompt that starts with engine: kestrel -- engine ...".into()),
        _ => return None,
    };
    Some(model.and_then(|m| match &m.start {
        Start::Strata { runcfg } => {
            #[cfg(not(windows))]
            let mut c = Command::new("sh");
            #[cfg(windows)]
            let mut c = Command::new("powershell");
            c.args(strata_args(runcfg.as_deref(), m.ctx, DEFAULT_PORT, false)).current_dir(qwen_dir());
            Ok(c)
        }
        Start::LlamaServer { .. } => Err(format!("{} runs on llama-server; kestrel engine starts Strata models only", m.name)),
    }))
}

/// Start the launcher of `model`. Its output is dropped.
pub(super) fn spawn(qwen: &Path, port: u16, model: &Model, low_ram: bool) -> Result<Child, String> {
    #[cfg(not(windows))]
    let mut cmd = Command::new("bash");
    #[cfg(windows)]
    let mut cmd = Command::new("powershell");
    match &model.start {
        Start::Strata { runcfg } => {
            cmd.args(strata_args(runcfg.as_deref(), model.ctx, port, low_ram)).current_dir(qwen);
        }
        Start::LlamaServer { script, .. } => {
            env::vars_os().filter(|(k, _)| not_for_llama(&k.to_string_lossy())).for_each(|(k, _)| {
                cmd.env_remove(k);
            });
            cmd.arg(script).arg(model.ctx.to_string()).env("PORT", port.to_string()).current_dir(script.parent().unwrap_or(qwen));
        }
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Own group: Ctrl-C must not reach the launcher as well, a second signal would interrupt its cleanup.
    crate::sys::own_group(&mut cmd)
        .spawn()
        .map_err(|e| format!("failed to start the model {}: {}", model.name, e))
}

/// Asks again and again whether the server that is starting can be used.
pub(super) struct Readiness<'a> {
    port: u16,
    qwen: &'a Path,
    model: &'a Model,
    refused: u8,
}

impl<'a> Readiness<'a> {
    pub(super) fn new(port: u16, qwen: &'a Path, model: &'a Model) -> Self {
        Readiness { port, qwen, model, refused: 0 }
    }

    /// Err: it answers, but it must not be used.
    pub(super) fn ask(&mut self) -> Result<bool, String> {
        if !answers_ok(self.port, "/health") {
            return Ok(false);
        }
        let Some(running) = Running::on(self.port) else { return Ok(false) };
        match verify_port_for(self.port, self.model).and_then(|()| running.check(self.model, self.qwen)) {
            Ok(()) => Ok(true),
            // A short-lived helper process that ends during the check looks like a refusal.
            Err(_) if self.refused < 2 => {
                self.refused += 1;
                Ok(false)
            }
            Err(why) => Err(format!("the started server is refused: {}", why)),
        }
    }
}

/// Wait until `ready`. On failure (time out, stop request, launcher exit, refusal) all that the launcher started is
/// stopped, nothing is left behind.
pub(super) fn wait_started(mut child: Child, model: &Model, wait_s: u64, stop: &AtomicBool, ready: &mut dyn FnMut() -> Result<bool, String>) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(wait_s);
    let mut next_check = Instant::now();
    let why = loop {
        if stop.load(Ordering::SeqCst) {
            break format!("stopped while the model {} was starting", model.name);
        }
        if Instant::now() >= next_check {
            match ready() {
                Ok(true) => {
                    // Reap the launcher in the background when it ends; it keeps running for now.
                    thread::spawn(move || {
                        let _ = child.wait();
                    });
                    return Ok(());
                }
                Ok(false) => next_check = Instant::now() + POLL,
                Err(why) => break why,
            }
        }
        if let Ok(Some(st)) = child.try_wait() {
            kill_group(child.id());
            let hint = if model.is_llama_server() { "" } else { "; is another Strata run active?" };
            return Err(format!("the launcher of the model {} ended early ({}){}", model.name, st, hint));
        }
        if Instant::now() >= deadline {
            break format!("timed out waiting {}s for the model {}; stopped it again{}", wait_s, model.name, if on_battery_now() { " (on battery, loading takes longer)" } else { "" });
        }
        thread::sleep(Duration::from_millis(50));
    };
    stop_child(&mut child, model.is_llama_server(), LAUNCHER_GRACE);
    Err(why)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn battery_is_noticed() {
        let d = env::temp_dir().join(format!("kestrel-power-{}", std::process::id()));
        let set = |name: &str, kind: &str, online: &str| {
            std::fs::create_dir_all(d.join(name)).unwrap();
            std::fs::write(d.join(name).join("type"), kind).unwrap();
            std::fs::write(d.join(name).join("online"), online).unwrap();
        };
        assert!(!on_battery(&d), "nothing is known");
        set("BAT0", "Battery\n", "0\n");
        assert!(!on_battery(&d), "no mains device");
        set("ACAD", "Mains\n", "0\n");
        assert!(on_battery(&d));
        set("ACAD", "Mains\n", "1\n");
        assert!(!on_battery(&d));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn the_battery_warning_comes_once_per_unplugging() {
        let told = AtomicBool::new(false);
        let said: Vec<bool> = [false, true, true, false, true].iter().map(|b| note_once(*b, &told).is_some()).collect();
        assert_eq!(said, [false, true, false, false, true]);
    }

    fn launcher(script: &str) -> Child {
        Command::new("bash").args(["-c", script]).process_group(0).spawn().unwrap()
    }
    fn alive(pid: u32) -> bool {
        Path::new(&format!("/proc/{}", pid)).exists()
    }
    fn wait(c: Child, wait_s: u64, stop: bool, ready: Result<bool, String>) -> Result<(), String> {
        wait_started(c, &Model::default(), wait_s, &AtomicBool::new(stop), &mut || ready.clone())
    }

    #[test]
    fn failed_start_stops_the_launcher() {
        let c = launcher("sleep 60 & trap 'kill $!; exit 0' TERM; wait");
        let pid = c.id();
        assert!(wait(c, 1, false, Ok(false)).unwrap_err().contains("timed out"));
        assert!(!alive(pid));
        for (stop, ready, why) in [(true, Ok(false), "stopped"), (false, Err("wrong model".to_string()), "wrong model")] {
            let c = launcher("exec sleep 60");
            let pid = c.id();
            let t = Instant::now();
            assert!(wait(c, 60, stop, ready).unwrap_err().contains(why));
            assert!(!alive(pid) && t.elapsed() < Duration::from_secs(5));
        }
        let t = Instant::now();
        assert!(wait(launcher("exit 1"), 60, false, Ok(false)).unwrap_err().contains("ended early"));
        assert!(t.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn good_start_keeps_the_launcher() {
        let c = launcher("exec sleep 60");
        let pid = c.id();
        wait(c, 5, false, Ok(true)).unwrap();
        assert!(alive(pid));
        let _ = Command::new("kill").arg(pid.to_string()).status();
    }

    #[test]
    fn the_engine_by_hand() {
        let find = |n: Option<&str>| match n {
            None => Ok(Model::default()),
            Some("abliterated") => Ok(Model::abliterated_qwen()),
            Some(n) => Err(format!("no model {n}")),
        };
        let run = |line: &str| {
            let args: Vec<String> = line.split(' ').map(str::to_string).collect();
            by_hand(&args, &find).map(|r| r.map(|c| c.get_args().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>().join(" ")))
        };
        assert_eq!(run("stop"), Some(Ok("run-qwen4.sh --stop".into())));
        assert_eq!(run("engine"), Some(Ok("run-qwen4.sh --ctx 131072".into())));
        assert!(run("engine --abliterated").unwrap().unwrap().contains("--runcfg") && run("engine --model abliterated").unwrap().unwrap().contains("abliterated"));
        assert!(run("engine --model x").unwrap().is_err() && run("engine room").unwrap().is_err());
        for prompt in ["stop the music", "-- stop", "gui", "hello engine"] {
            assert!(run(prompt).is_none(), "{prompt}");
        }
    }

    #[test]
    fn launcher_folder_and_arguments() {
        for unset in [None, Some("".into())] {
            assert_eq!(qwen_dir_from(unset), Path::new("/mnt/shared/AI/qwen4"));
        }
        assert_eq!(qwen_dir_from(Some("/x/qwen".into())), Path::new("/x/qwen"));
        assert_eq!(strata_args(None, 131_072, DEFAULT_PORT, false), ["run-qwen4.sh", "--ctx", "131072"]);
        assert_eq!(strata_args(None, 131_072, DEFAULT_PORT, true)[3..], ["--lowram", "6"]);
        assert_eq!(strata_args(Some(Path::new("a.json")), 32_768, 9000, true)[1..], ["--ctx", "32768", "--runcfg", "a.json", "--lowram", "6", "--port", "9000"]);
        assert!(["MCP_X", "claude_mcp", "LLAMA_ARG_HOST", "LLAMA_API_KEY"].iter().all(|n| not_for_llama(n)) && !not_for_llama("PATH"));
    }
}
