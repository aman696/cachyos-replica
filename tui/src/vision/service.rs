//! Runs a helper on an untrusted file (an image, a PDF) or on a recording (`voice/`): as a systemd service of its own without network, with a memory
//! and a time limit, or as a plain child where systemd gives no such service. It never sees the NVIDIA card: no CUDA device,
//! and no Vulkan device, or with `run_with` those of Mesa's driver for AMD only.
//! MemoryMax does not count what the graphics chip takes from the RAM, so `run_with` also watches the free memory.
//! `stay` starts one that stays and is asked over a socket (memory/embedder.rs).

use super::KEEP_FREE;
use crate::web::Group;
use std::ffi::OsString;
use std::io::Read;
use std::path::Path;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(50);
/// Most bytes kept of what a helper prints.
const OUT_CAP: u64 = 256 * 1024;

pub(crate) struct Job<'a> {
    pub prog: &'a Path,
    pub args: Vec<OsString>,
    pub limit: Duration,
    /// Memory limit in bytes.
    pub mem: u64,
}

#[derive(Debug)]
pub(crate) struct Out {
    pub ok: bool,
    pub out: String,
    pub err: String,
}

/// Options that every service here has; without the last one systemd would replace $X in the arguments.
const SERVICE: [&str; 11] =
    ["--user", "--quiet", "--wait", "--pipe", "--collect", "--working-directory=/", "-p", "PrivateNetwork=yes", "-p", "NoNewPrivileges=yes", "--expand-environment=no"];

/// More options for a helper that stays: no device files of any graphics card, and the CPU only when nobody else wants it
/// (`nice` counts only inside of a service).
const STAYS: [&str; 4] = ["-p", "PrivateDevices=yes", "-p", "CPUWeight=10"];

/// Starts the program behind the folder $1 and ends it when the input ends: the other end of that pipe is in kestrel, so the
/// program goes with it, also after a crash. Then nobody else is there to remove the folder with the socket.
const TIED: &str = r#"d=$1; shift; exec 3<&0; "$@" </dev/null 3<&- & p=$!; { cat <&3 >/dev/null; kill -9 $p; } & wait $p; rm -f -- "$d"/*.sock; rmdir -- "$d""#;

/// Can such a service run here? Asked once.
fn service_works() -> bool {
    static WORKS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *WORKS.get_or_init(|| gives(&[]))
}

/// The same for a helper that stays: some systems give a service without network, but none without device files.
fn staying_works() -> bool {
    static WORKS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *WORKS.get_or_init(|| service_works() && gives(&STAYS))
}

/// Does systemd give a service with these options too?
fn gives(more: &[&str]) -> bool {
    quick(Command::new("systemd-run").args(SERVICE).args(more).args(["--", "true"]))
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
    run_with(job, None, cancel)
}

/// The file of the only Vulkan driver that the helper may load (the caller has checked that it is Mesa's for AMD), and
/// what tells the free RAM.
pub(crate) type Chip<'a> = (&'a Path, fn() -> u64);

pub(crate) fn run_with(job: &Job, icd: Option<Chip>, cancel: &AtomicBool) -> Result<Out, String> {
    run_in(job, cancel, !cfg!(test) && service_works(), &[], &[], icd)
}

/// A browser that draws a page which Qwen made: only as a service, because the page may reach nobody, and without device
/// files, so that no graphics card is used. `display`: it may ask the desktop what can be drawn.
pub(super) fn run_drawing(job: &Job, display: bool, cancel: &AtomicBool) -> Result<Out, String> {
    if !cfg!(test) && !staying_works() {
        return Err("systemd gives no service without network and devices here".into());
    }
    run_in(job, cancel, !cfg!(test), &STAYS, if display { &["DISPLAY"] } else { &[] }, None)
}

/// A program of the desktop itself (`grim`, `hyprctl`), which gets no untrusted file: a plain child that can reach the
/// desktop. The memory limit does not count for it.
pub(crate) fn run_on_desktop(job: &Job, cancel: &AtomicBool) -> Result<Out, String> {
    run_in(job, cancel, false, &[], &["WAYLAND_DISPLAY", "XDG_RUNTIME_DIR", "HYPRLAND_INSTANCE_SIGNATURE"], None)
}

/// A helper that `stay` has started. It ends when this is dropped.
pub(crate) struct Stays {
    running: Running,
    /// Never written to; see TIED.
    _input: Option<ChildStdin>,
}

impl Stays {
    /// Has it ended by itself?
    pub(crate) fn ended(&mut self) -> bool {
        let ended = self.running.client.as_ref().and_then(crate::pdf::exited).is_some();
        if ended {
            self.running.unit = None;
        }
        ended
    }
}

/// Start a helper that makes a socket in the private folder `dir`. It runs on the CPU, and only as a service: it gets the
/// user's own texts, so without a way to take the network from it there is none. (`service` is false in tests only.)
pub(crate) fn stay(job: &Job, dir: &Path, service: bool) -> Result<Stays, String> {
    if service && !staying_works() {
        return Err("systemd gives no service without network and devices here".into());
    }
    let unit = service.then(unit_name);
    let mut cmd = command(unit.as_deref(), job.mem, job.limit, &STAYS, None);
    cmd.args(["sh", "-c", TIED, "sh"]).arg(dir).args(["nice", "-n", "10"]).arg(job.prog).args(&job.args);
    #[cfg(not(windows))]
    cmd.current_dir("/");
    cmd.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
    let mut group = Group(crate::sys::own_group(&mut cmd).spawn().map_err(|e| e.to_string())?);
    let input = group.0.stdin.take();
    Ok(Stays { running: Running { client: Some(group), unit }, _input: input })
}

fn unit_name() -> String {
    static N: AtomicUsize = AtomicUsize::new(0);
    format!("kestrel-helper-{}-{}-{}.service", std::process::id(), nanos(), N.fetch_add(1, Ordering::SeqCst))
}

/// All that stands before the program: the service, if there is one, with `more` options, and an environment that shows no
/// graphics card but the one of `icd`.
fn command(unit: Option<&str>, mem: u64, limit: Duration, more: &[&str], icd: Option<&Path>) -> Command {
    let mut cmd = Command::new(if unit.is_some() { "systemd-run" } else { "env" });
    if let Some(u) = unit {
        // RuntimeMaxSec: it ends also if kestrel is killed
        cmd.args(SERVICE).args(more).arg(format!("--unit={}", u)).arg("-p").arg(format!("MemoryMax={}", mem)).args(["-p", "MemorySwapMax=0", "-p"]);
        cmd.arg(format!("RuntimeMaxSec={}", limit.as_secs() + 10)).args(["--", "env"]);
    }
    // -ngl 0 alone still lets the engine reserve memory on a GPU that it can see
    cmd.args(["-i", "PATH=/usr/bin:/bin", "HOME=/nonexistent", "LC_ALL=C.UTF-8", "CUDA_VISIBLE_DEVICES=", "HIP_VISIBLE_DEVICES="]);
    match icd {
        // without a driver file the Vulkan loader starts every driver, NVIDIA's too, even if no device is wanted
        None => cmd.args(["GGML_VK_VISIBLE_DEVICES=", "VK_DRIVER_FILES=/nonexistent", "VK_ICD_FILENAMES=/nonexistent"]),
        Some(file) => {
            for k in ["VK_DRIVER_FILES=", "VK_ICD_FILENAMES="] {
                // the second is the name in older loaders
                let mut var = OsString::from(k);
                var.push(file);
                cmd.arg(var);
            }
            // there is no home for it
            cmd.arg("MESA_SHADER_CACHE_DISABLE=1")
        }
    };
    cmd
}

/// `more`: options of the service. `pass`: variables of our own environment that the helper gets too.
fn run_in(job: &Job, cancel: &AtomicBool, service: bool, more: &[&str], pass: &[&str], icd: Option<Chip>) -> Result<Out, String> {
    let name = job.prog.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let unit = service.then(unit_name);
    let mut cmd = command(unit.as_deref(), job.mem, job.limit, more, icd.map(|i| i.0));
    for k in pass {
        if let Some(v) = std::env::var_os(k) {
            let mut var = OsString::from(format!("{}=", k));
            var.push(v);
            cmd.arg(var);
        }
    }
    cmd.args(["nice", "-n", "10"]).arg(job.prog).args(&job.args);
    #[cfg(not(windows))]
    cmd.current_dir("/");
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let t0 = Instant::now();
    let mut group = Group(crate::sys::own_group(&mut cmd).spawn().map_err(|e| format!("cannot run {}: {}", name, e))?);
    let (out, err) = (collect(group.0.stdout.take()), collect(group.0.stderr.take()));
    let mut running = Running { client: Some(group), unit };
    let ok = loop {
        if cancel.load(Ordering::SeqCst) {
            return Err("stopped".into());
        }
        if t0.elapsed() >= job.limit {
            return Err(format!("{} was stopped after {} s", name, job.limit.as_secs()));
        }
        if icd.is_some_and(|(_, free)| free() < KEEP_FREE) {
            return Err(format!("{} was stopped because the laptop was running out of RAM. Close something and try again", name));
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

#[cfg(all(test, unix))]
mod tests {
    use super::super::testutil::Fakes;
    use super::*;

    fn go(f: &Fakes, args: &[&str], limit: u64, cancel: &AtomicBool, service: bool) -> Result<Out, String> {
        run_in(&Job { prog: &f.0.join("helper"), args: args.iter().map(OsString::from).collect(), limit: Duration::from_secs(limit), mem: 64 << 20 }, cancel, service, &[], &[], None)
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
        if service_works() { vec![false, true] } else { vec![false] } // some CI machines have no user manager
    }

    fn ways_to_stay() -> Vec<bool> {
        if staying_works() { vec![false, true] } else { vec![false] }
    }

    #[test]
    fn a_service_that_cannot_be_is_noticed() {
        assert!(!gives(&["-p", "RootDirectory=/nonexistent"]));
    }

    #[test]
    fn a_helper_gets_no_network_no_gpu_and_none_of_our_environment() {
        for service in ways() {
            let f = Fakes::new(&format!("svc-env-{}", service)).add("helper", "printf '%s|' \"$@\"; env | sort; ls /sys/class/net; grep NoNewPrivs /proc/self/status; cd /sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup); cat memory.max memory.swap.max; echo oops >&2; exit 3");
            let o = go(&f, &["a b", "$HOME %n 100% ${X}"], 20, &AtomicBool::new(false), service).unwrap();
            assert!(!o.ok && o.err.contains("oops"), "{:?}", o);
            assert!(o.out.starts_with("a b|$HOME %n 100% ${X}|") && o.out.contains("CUDA_VISIBLE_DEVICES=\n") && !o.out.contains("XDG_RUNTIME_DIR"), "{:?}", o);
            if service {
                assert!(o.out.contains("\nlo\nNoNewPrivs:\t1\n67108864\n0\n"), "{}", o.out);
            }
            assert!(["HIP_VISIBLE_DEVICES=\n", "GGML_VK_VISIBLE_DEVICES=\n", "VK_DRIVER_FILES=/nonexistent\n", "VK_ICD_FILENAMES=/nonexistent\n"].iter().all(|v| o.out.contains(v)), "{}", o.out);
        }
    }

    #[test]
    fn with_vulkan_only_the_given_driver_is_there() {
        for service in ways() {
            let f = Fakes::new(&format!("svc-vk-{}", service)).add("helper", "env | sort; ls /sys/class/net; grep NoNewPrivs /proc/self/status; [ -n \"$1\" ] && sleep 60");
            let run = |args: &[&str], limit, cancel: &AtomicBool, free: fn() -> u64| {
                let job = Job { prog: &f.0.join("helper"), args: args.iter().map(OsString::from).collect(), limit: Duration::from_secs(limit), mem: 64 << 20 };
                run_in(&job, cancel, service, &[], &[], Some((Path::new("/x/radeon icd.json"), free)))
            };
            let vk = |args: &[&str], limit, cancel: &AtomicBool| run(args, limit, cancel, || KEEP_FREE);
            let o = vk(&[], 20, &AtomicBool::new(false)).unwrap().out;
            for line in ["CUDA_VISIBLE_DEVICES=", "HIP_VISIBLE_DEVICES=", "VK_DRIVER_FILES=/x/radeon icd.json", "VK_ICD_FILENAMES=/x/radeon icd.json", "MESA_SHADER_CACHE_DISABLE=1"] {
                assert!(o.lines().any(|l| l == line), "{} in {}", line, o);
            }
            assert!(!o.contains("GGML_VK_VISIBLE_DEVICES") && !o.contains("XDG_RUNTIME_DIR"), "{}", o);
            if service {
                assert!(o.contains("\nlo\nNoNewPrivs:\t1"), "{}", o);
            }
            assert!(vk(&["wait"], 1, &AtomicBool::new(false)).unwrap_err().contains("after 1 s"));
            assert_eq!(vk(&["wait"], 20, &AtomicBool::new(true)).unwrap_err(), "stopped");
            assert!(run(&["wait"], 20, &AtomicBool::new(false), || KEEP_FREE - 1).unwrap_err().contains("out of RAM"));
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

    /// Start the fake `helper` with a socket folder of its own.
    fn stays(f: &Fakes, service: bool) -> (Stays, std::path::PathBuf) {
        let dir = f.0.join("sock");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("x.sock"), "").unwrap();
        let job = Job { prog: &f.0.join("helper"), args: vec!["a b".into(), "$HOME".into()], limit: Duration::from_secs(50), mem: 64 << 20 };
        let s = stay(&job, &dir, service).unwrap();
        for _ in 0..100 {
            if !f.read("pid").trim().is_empty() {
                break;
            }
            std::thread::sleep(POLL);
        }
        (s, dir)
    }

    #[test]
    fn a_helper_that_stays_gets_no_network_and_no_graphics_card() {
        for service in ways_to_stay() {
            let f = Fakes::new(&format!("stay-env-{}", service))
                .add("helper", "{ printf '%s|' \"$@\"; env | sort; ls /sys/class/net; ls -d /dev/nvidia* /dev/dri; grep NoNewPrivs /proc/self/status; cd /sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup); cat memory.max memory.swap.max; } > $D/seen 2>/dev/null; echo $$ > $D/pid; sleep 60");
            let (s, _) = stays(&f, service);
            let seen = f.read("seen");
            for line in ["CUDA_VISIBLE_DEVICES=", "HIP_VISIBLE_DEVICES=", "GGML_VK_VISIBLE_DEVICES=", "VK_DRIVER_FILES=/nonexistent", "VK_ICD_FILENAMES=/nonexistent"] {
                assert!(seen.lines().any(|l| l.ends_with(line)), "{} in {}, service {}", line, seen, service);
            }
            assert!(seen.starts_with("a b|$HOME|") && !seen.contains("XDG_RUNTIME_DIR"), "{}", seen);
            if service {
                // only the loopback device, no file of a card
                assert!(seen.contains("\nlo\nNoNewPrivs:\t1\n67108864\n0\n") && !seen.contains("/dev/"), "{}", seen);
            }
            drop(s);
            assert!(dead(&f), "{}", service);
        }
    }

    #[test]
    fn a_helper_that_stays_ends_with_kestrel() {
        for service in ways_to_stay() {
            let f = Fakes::new(&format!("stay-end-{}", service)).add("helper", "echo $$ > $D/pid; exec sleep 60");
            let (mut s, dir) = stays(&f, service);
            assert!(!s.ended(), "{}", service);
            // all that is left of a kestrel that was killed: its end of the pipe is closed
            s._input = None;
            assert!(dead(&f) && !dir.exists(), "{}", service);
            assert!((0..60).any(|_| { std::thread::sleep(POLL); s.ended() }), "{}", service);
        }
    }
}
