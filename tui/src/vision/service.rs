//! Runs a helper on an untrusted file (an image, a PDF): as a systemd service of its own without network, with a memory
//! and a time limit, or as a plain child where systemd gives no such service. It never sees the GPU.

use crate::web::Group;
use std::ffi::OsString;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(50);
/// Most bytes kept of what a helper prints.
const OUT_CAP: u64 = 256 * 1024;

pub(super) struct Job<'a> {
    pub prog: &'a Path,
    pub args: Vec<OsString>,
    pub limit: Duration,
    /// Memory limit in bytes.
    pub mem: u64,
}

#[derive(Debug)]
pub(super) struct Out {
    pub ok: bool,
    pub out: String,
    pub err: String,
}

/// Options that every service here has; without the last one systemd would replace $X in the arguments.
const SERVICE: [&str; 11] =
    ["--user", "--quiet", "--wait", "--pipe", "--collect", "--working-directory=/", "-p", "PrivateNetwork=yes", "-p", "NoNewPrivileges=yes", "--expand-environment=no"];

/// Can such a service run here? Asked once.
fn service_works() -> bool {
    static WORKS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *WORKS.get_or_init(|| quick(Command::new("systemd-run").args(SERVICE).args(["--", "true"])))
}

/// Did a short command end well within 2 s?
fn quick(cmd: &mut Command) -> bool {
    let Ok(mut c) = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else { return false };
    let t0 = Instant::now();
    loop {
        match c.try_wait() {
            Ok(Some(s)) => return s.success(),
            Ok(None) if t0.elapsed() < Duration::from_secs(2) => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                let _ = c.kill();
                let _ = c.wait();
                return false;
            }
        }
    }
}

/// The running helper. A service does not end with the client that started it, so it is killed by its name.
struct Running {
    client: Option<Group>,
    unit: Option<String>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.client = None; // first: from here on it cannot start the service any more
        let Some(unit) = &self.unit else { return };
        // it may be just starting, so once is not enough
        for _ in 0..10 {
            if quick(Command::new("systemctl").args(["--user", "kill", "--signal=KILL", unit])) {
                return;
            }
            std::thread::sleep(POLL);
        }
    }
}

pub(super) fn run(job: &Job, cancel: &AtomicBool) -> Result<Out, String> {
    run_in(job, cancel, !cfg!(test) && service_works(), &[])
}

/// A program of the desktop itself (`grim`, `hyprctl`), which gets no untrusted file: a plain child that can reach the
/// desktop. The memory limit does not count for it.
pub(super) fn run_on_desktop(job: &Job, cancel: &AtomicBool) -> Result<Out, String> {
    run_in(job, cancel, false, &["WAYLAND_DISPLAY", "XDG_RUNTIME_DIR", "HYPRLAND_INSTANCE_SIGNATURE"])
}

/// `pass`: variables of our own environment that the helper gets too.
fn run_in(job: &Job, cancel: &AtomicBool, service: bool, pass: &[&str]) -> Result<Out, String> {
    let name = job.prog.file_name().unwrap_or_default().to_string_lossy().into_owned();
    static N: AtomicUsize = AtomicUsize::new(0);
    let unit = service.then(|| format!("kestrel-helper-{}-{}-{}.service", std::process::id(), nanos(), N.fetch_add(1, Ordering::SeqCst)));
    let mut cmd = Command::new(if service { "systemd-run" } else { "env" });
    if let Some(u) = &unit {
        // RuntimeMaxSec: it ends also if kestrel is killed
        cmd.args(SERVICE).arg(format!("--unit={}", u)).arg("-p").arg(format!("MemoryMax={}", job.mem)).args(["-p", "MemorySwapMax=0", "-p"]);
        cmd.arg(format!("RuntimeMaxSec={}", job.limit.as_secs() + 10)).args(["--", "env"]);
    }
    // -ngl 0 alone still lets the engine reserve memory on a GPU that it can see
    cmd.args(["-i", "PATH=/usr/bin:/bin", "HOME=/nonexistent", "LC_ALL=C.UTF-8", "CUDA_VISIBLE_DEVICES=", "HIP_VISIBLE_DEVICES=", "GGML_VK_VISIBLE_DEVICES="]);
    for k in pass {
        if let Some(v) = std::env::var_os(k) {
            let mut var = OsString::from(format!("{}=", k));
            var.push(v);
            cmd.arg(var);
        }
    }
    cmd.args(["nice", "-n", "10"]).arg(job.prog).args(&job.args);
    cmd.current_dir("/").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0);
    let t0 = Instant::now();
    let mut group = Group(cmd.spawn().map_err(|e| format!("cannot run {}: {}", name, e))?);
    let (out, err) = (collect(group.0.stdout.take()), collect(group.0.stderr.take()));
    let mut running = Running { client: Some(group), unit };
    let ok = loop {
        if cancel.load(Ordering::SeqCst) {
            return Err("stopped".into());
        }
        if t0.elapsed() >= job.limit {
            return Err(format!("{} was stopped after {} s", name, job.limit.as_secs()));
        }
        if let Some(ok) = running.client.as_ref().and_then(crate::pdf::exited) {
            break ok;
        }
        std::thread::sleep(POLL);
    };
    running.unit = None; // it has ended
    drop(running);
    let text = |r: Receiver<Vec<u8>>| String::from_utf8_lossy(&r.recv_timeout(Duration::from_secs(1)).unwrap_or_default()).into_owned();
    Ok(Out { ok, out: text(out), err: text(err) })
}

fn nanos() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos()
}

/// Reads a pipe to its end and keeps the first OUT_CAP bytes.
fn collect(pipe: Option<impl Read + Send + 'static>) -> Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    if let Some(mut p) = pipe {
        std::thread::spawn(move || {
            let mut v = Vec::new();
            let _ = p.by_ref().take(OUT_CAP).read_to_end(&mut v);
            let _ = std::io::copy(&mut p, &mut std::io::sink());
            let _ = tx.send(v);
        });
    }
    rx
}

#[cfg(test)]
mod tests {
    use super::super::testutil::Fakes;
    use super::*;

    fn go(f: &Fakes, args: &[&str], limit: u64, cancel: &AtomicBool, service: bool) -> Result<Out, String> {
        run_in(&Job { prog: &f.0.join("helper"), args: args.iter().map(OsString::from).collect(), limit: Duration::from_secs(limit), mem: 64 << 20 }, cancel, service, &[])
    }

    /// The process whose pid is in the file `pid` ends within 3 s.
    fn dead(f: &Fakes) -> bool {
        let pid = f.read("pid").trim().to_string();
        assert!(!pid.is_empty());
        (0..60).any(|_| {
            std::thread::sleep(POLL);
            std::fs::read_to_string(format!("/proc/{}/stat", pid)).map_or(true, |s| s.contains(") Z "))
        })
    }

    fn ways() -> Vec<bool> {
        if service_works() { vec![false, true] } else { vec![false] } // CI has no user manager
    }

    #[test]
    fn a_helper_gets_no_network_no_gpu_and_none_of_our_environment() {
        for service in ways() {
            let f = Fakes::new(&format!("svc-env-{}", service)).add("helper", "printf '%s|' \"$@\"; env | sort; ls /sys/class/net; grep NoNewPrivs /proc/self/status; echo oops >&2; exit 3");
            let o = go(&f, &["a b", "$HOME %n 100% ${X}"], 20, &AtomicBool::new(false), service).unwrap();
            assert!(!o.ok && o.err.contains("oops"), "{:?}", o);
            assert!(o.out.starts_with("a b|$HOME %n 100% ${X}|") && o.out.contains("CUDA_VISIBLE_DEVICES=\n") && !o.out.contains("XDG_RUNTIME_DIR"), "{:?}", o);
            if service {
                assert!(o.out.contains("\nlo\nNoNewPrivs:\t1"), "{}", o.out);
            }
        }
    }

    #[test]
    fn stopping_and_the_time_limit_really_end_the_helper() {
        for service in ways() {
            let f = Fakes::new(&format!("svc-end-{}", service)).add("helper", "echo $$ > $D/pid; sleep 60");
            assert!(go(&f, &[], 1, &AtomicBool::new(false), service).unwrap_err().contains("after 1 s"));
            assert!(dead(&f), "{}", service);
            std::fs::remove_file(f.0.join("pid")).unwrap();
            let stop = AtomicBool::new(false);
            std::thread::scope(|s| {
                s.spawn(|| {
                    while f.read("pid").trim().is_empty() {
                        std::thread::sleep(POLL);
                    }
                    stop.store(true, Ordering::SeqCst);
                });
                assert_eq!(go(&f, &[], 30, &stop, service).unwrap_err(), "stopped");
            });
            assert!(dead(&f), "{}", service);
        }
    }
}
