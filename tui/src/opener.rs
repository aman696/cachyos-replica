//! Opens finished work on the user's screen (`open_result` and `/open`). Normal Qwen only.
//! Only files made since kestrel started and addresses on this laptop. Everything started here stops with kestrel.

use crate::sanitize;
use std::fs::File;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

/// One for the whole session, so servers and `/open` outlive a turn. Set up at start: it remembers when kestrel started.
pub static OPENER: LazyLock<Mutex<Opener>> = LazyLock::new(|| Mutex::new(Opener::new()));
/// Set on exit, so a server still starting up is given up at once.
static CLOSING: AtomicBool = AtomicBool::new(false);

/// The window of `kestrel gui`, which shows results instead of the desktop. Called while an `Opener` is locked, so it must
/// not use OPENER.
pub trait Panel: Send + Sync {
    /// A file, or the index.html of a folder. `label` is the line in the chat. Returns what the model should also know;
    /// None: it cannot show this one.
    fn show_file(&self, file: &Path, folder: bool, label: &str) -> Option<&'static str>;
    fn show_server(&self, url: &str, label: &str);
    /// `write` or `edit` changed this file. `new`: it was not there before.
    fn wrote(&self, file: &Path, new: bool, label: &str);
    /// kestrel ends.
    fn close(&self);
}

static PANEL: Mutex<Option<Arc<dyn Panel>>> = Mutex::new(None);

pub fn set_panel(p: Arc<dyn Panel>) {
    *PANEL.lock().unwrap_or_else(PoisonError::into_inner) = Some(p.clone());
    OPENER.lock().unwrap_or_else(PoisonError::into_inner).panel = Some(p);
}

/// None without `kestrel gui`.
pub fn panel() -> Option<Arc<dyn Panel>> {
    PANEL.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

/// When kestrel started.
pub fn started() -> SystemTime {
    OPENER.lock().unwrap_or_else(PoisonError::into_inner).started
}

/// ctime: last written on this disk, also for copied files. File clocks run a little behind.
pub fn made_since(m: &std::fs::Metadata, started: SystemTime) -> bool {
    SystemTime::UNIX_EPOCH + Duration::from_secs(crate::sys::ctime_secs(m)) + Duration::from_secs(2) >= started
}

const POLL: Duration = Duration::from_millis(50);
const OUT_TAIL: u64 = 3000;

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// A file, or a folder with index.html (served on 127.0.0.1).
    Path(PathBuf),
    /// A program or a server; `url` is opened once its port answers.
    Command { command: String, url: Option<String>, cwd: PathBuf },
}

struct Running {
    /// Folder, address or command: opening the same thing again replaces or reuses this one.
    key: String,
    url: Option<String>,
    child: Child,
    out: File,
    #[cfg(windows)]
    out_path: Option<PathBuf>,
}

impl Running {
    /// The end of what the program printed.
    fn output(&self) -> String {
        let len = self.out.metadata().map(|m| m.len()).unwrap_or(0);
        let mut buf = vec![0; len.min(OUT_TAIL) as usize];
        let n = crate::sys::read_at(&self.out, &mut buf, len.saturating_sub(OUT_TAIL)).unwrap_or(0);
        sanitize::clean(String::from_utf8_lossy(&buf[..n]).trim())
    }

    /// Stop the program and everything it started.
    fn kill(mut self) {
        let pid = self.child.id();
        crate::sys::kill_group_term(pid);
        let t0 = Instant::now();
        while matches!(self.child.try_wait(), Ok(None)) && t0.elapsed() < Duration::from_secs(1) {
            std::thread::sleep(POLL);
        }
        crate::sys::kill_group_hard(pid);
        let _ = self.child.wait();
        #[cfg(windows)]
        if let Some(p) = self.out_path {
            let _ = std::fs::remove_file(p);
        }
    }
}

pub struct Opener {
    started: SystemTime,
    /// Program and first arguments; the file or address is added last.
    launcher: Vec<String>,
    /// How long a server may take to answer.
    wait: Duration,
    running: Vec<Running>,
    last: Option<Target>,
    panel: Option<Arc<dyn Panel>>,
}

impl Opener {
    fn new() -> Self {
        #[cfg(not(windows))]
        let launcher = vec!["xdg-open".into()];
        #[cfg(windows)]
        let launcher = vec!["cmd".into(), "/C".into(), "start".into(), String::new()];
        Opener { started: SystemTime::now(), launcher, wait: Duration::from_secs(20), running: Vec::new(), last: None, panel: None }
    }

    /// Open it and remember it for `/open`. Returns a line for the model.
    pub fn open(&mut self, t: &Target, cancel: &AtomicBool) -> Result<String, String> {
        let msg = match t {
            Target::Path(p) => self.open_path(p, cancel),
            Target::Command { command, url, cwd } => self.run(command, url.as_deref(), cwd, cancel),
        }?;
        self.last = Some(t.clone());
        Ok(msg)
    }

    /// Programs or servers are still running.
    pub fn is_running(&mut self) -> bool {
        self.running.iter_mut().any(|r| matches!(r.child.try_wait(), Ok(None)))
    }

    pub fn stop(&mut self) {
        self.running.drain(..).for_each(Running::kill);
    }

    fn open_path(&mut self, p: &Path, cancel: &AtomicBool) -> Result<String, String> {
        let full = p.canonicalize().map_err(|e| format!("{}: {}", p.display(), e))?;
        let index = full.join("index.html");
        let is_dir = full.is_dir();
        if is_dir && !index.is_file() {
            return Err(format!("{} has no index.html; give the file to open", full.display()));
        }
        let meta = std::fs::metadata(if is_dir { &index } else { &full }).map_err(|e| format!("{}: {}", full.display(), e))?;
        if !made_since(&meta, self.started) {
            return Err(format!("{} was not made in this session", full.display()));
        }
        let line = label(&Target::Path(p.to_path_buf()));
        if let Some(more) = self.panel.as_ref().and_then(|w| w.show_file(if is_dir { &index } else { &full }, is_dir, &line)) {
            return Ok(format!("{} is shown in the kestrel window.{}", full.display(), more));
        }
        if !is_dir {
            self.show(&full.to_string_lossy())?;
            return Ok(format!("Opened {} on the user's screen.", full.display()));
        }
        let url = self.serve_folder(&full, cancel)?;
        self.show(&url)?;
        Ok(format!("Opened {} in the user's browser, served from {}. The server stops when kestrel exits.", url, full.display()))
    }

    /// The address of a server for this folder, the running one if there is one.
    fn serve_folder(&mut self, full: &Path, cancel: &AtomicBool) -> Result<String, String> {
        serve_allowed(full)?;
        let key = full.to_string_lossy().into_owned();
        let alive = self.running.iter_mut().find_map(|r| (r.key == key && matches!(r.child.try_wait(), Ok(None))).then(|| r.url.clone()));
        match alive.flatten() {
            Some(url) => Ok(url),
            None => {
                let port = TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map_err(|e| format!("no free port: {}", e))?.port();
                let url = format!("http://127.0.0.1:{}/", port);
                #[cfg(not(windows))]
                let mut server = Command::new("python3");
                #[cfg(windows)]
                let mut server = Command::new("python");
                server.args(["-I", "-m", "http.server", "--bind", "127.0.0.1", "--directory", &key, &port.to_string()]);
                self.start(server, key, Some(&url), cancel)?;
                Ok(url)
            }
        }
    }

    fn run(&mut self, command: &str, url: Option<&str>, cwd: &Path, cancel: &AtomicBool) -> Result<String, String> {
        if url.is_some_and(|u| local_port(u).is_none()) {
            return Err("the url must be on this laptop with a port, like http://127.0.0.1:8000/".into());
        }
        #[cfg(not(windows))]
        let bash = {
            let mut c = Command::new("bash");
            c.arg("-c").arg(command).current_dir(cwd);
            c
        };
        #[cfg(windows)]
        let bash = {
            let mut c = Command::new("powershell");
            c.args(["-NoProfile", "-Command", command]).current_dir(cwd);
            c
        };
        self.start(bash, url.unwrap_or(command).to_string(), url, cancel)?;
        match url {
            Some(u) => {
                if let Some(w) = &self.panel {
                    w.show_server(u, &label(&Target::Command { command: command.into(), url: Some(u.into()), cwd: cwd.into() }));
                    return Ok(format!("The server is running and {} is shown in the kestrel window. It stops when kestrel exits.", u));
                }
                self.show(u)?;
                Ok(format!("The server is running and {} is open in the user's browser. It stops when kestrel exits.", u))
            }
            None => Ok("The program is running on the user's screen. It stops when kestrel exits.".into()),
        }
    }

    /// Start a program in its own process group. With `url`: wait until its port answers. Without: check that it
    /// survives the first moments. On any error nothing is left running.
    fn start(&mut self, mut cmd: Command, key: String, url: Option<&str>, cancel: &AtomicBool) -> Result<(), String> {
        if let Some(i) = self.running.iter().position(|r| r.key == key) {
            self.running.remove(i).kill();
        }
        let port = url.and_then(local_port);
        let answers = |p: u16| TcpStream::connect(("localhost", p)).is_ok();
        if port.is_some_and(answers) {
            return Err(format!("port {} is already in use; pick another one", port.unwrap_or(0)));
        }
        let (out, out_path) = output_file().map_err(|e| format!("cannot write to the temp folder: {}", e))?;
        let clone = || out.try_clone().map(Stdio::from).map_err(|e| e.to_string());
        let child = crate::sys::own_group(cmd.stdin(Stdio::null()).stdout(clone()?).stderr(clone()?)).spawn().map_err(|e| format!("cannot start: {}", e))?;
        let mut r = Running {
            key,
            url: url.map(str::to_string),
            child,
            out,
            #[cfg(windows)]
            out_path,
        };
        #[cfg(not(windows))]
        let _ = out_path;
        let t0 = Instant::now();
        let wait = if port.is_some() { self.wait } else { Duration::from_millis(1500) };
        let problem = loop {
            if let Ok(Some(st)) = r.child.try_wait() {
                break format!("it ended at once ({}). Fix it, or run it in the foreground without &", st);
            }
            if cancel.load(Ordering::SeqCst) || CLOSING.load(Ordering::SeqCst) {
                break "stopped by user".into();
            }
            if port.is_some_and(answers) || (port.is_none() && t0.elapsed() >= wait) {
                self.running.push(r);
                return Ok(());
            }
            if t0.elapsed() >= wait {
                break format!("port {} did not answer within {} s", port.unwrap_or(0), wait.as_secs());
            }
            std::thread::sleep(POLL);
        };
        let printed = r.output();
        r.kill();
        Err(format!("{}\nOutput:\n{}", problem, if printed.is_empty() { "(none)" } else { &printed }))
    }

    /// Hand a file or address to the desktop. The app it opens is the user's and stays open.
    fn show(&self, what: &str) -> Result<(), String> {
        let mut child = crate::sys::own_group(Command::new(&self.launcher[0])
            .args(&self.launcher[1..])
            .arg(what)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null()))
            .spawn()
            .map_err(|e| format!("could not open {}: {}: {}", what, self.launcher[0], e))?;
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(1) {
            match child.try_wait() {
                Ok(Some(st)) if st.success() => return Ok(()),
                Ok(Some(_)) => return Err(format!("could not open {}: no app for it, or no screen", what)),
                _ => std::thread::sleep(POLL),
            }
        }
        // Some setups keep the launcher running as long as the app: collect it whenever it ends.
        std::thread::spawn(move || child.wait());
        Ok(())
    }
}

/// `/open`: show the last result again. Returns the line for the chat.
pub fn open_last() -> String {
    let mut o = OPENER.lock().unwrap();
    let Some(t) = o.last.clone() else { return "▶ nothing to open yet ✗".into() };
    match o.open(&t, &CLOSING) {
        Ok(_) => label(&t),
        Err(e) => format!("{}: {} ✗", label(&t), e.lines().next().unwrap_or("")),
    }
}

/// With the user's own app, also when there is a panel. A folder gets its server first.
pub fn desktop(what: &str, folder: bool) -> Result<(), String> {
    // not lock(): it can be taken for as long as a server needs to start
    let mut o = OPENER.try_lock().map_err(|_| "something else is being opened; try again in a moment")?;
    let url = if folder { Some(o.serve_folder(Path::new(what), &CLOSING)?) } else { None };
    o.show(url.as_deref().unwrap_or(what))
}

/// Stop everything started here; for kestrel's exit.
pub fn close() {
    CLOSING.store(true, Ordering::SeqCst);
    if let Some(p) = panel() {
        p.close();
    }
    OPENER.lock().unwrap().stop();
}

pub fn label(t: &Target) -> String {
    let what = match t {
        Target::Path(p) => p.display().to_string(),
        Target::Command { command, url, .. } => url.clone().unwrap_or_else(|| command.clone()),
    };
    format!("▶ open {}", sanitize::clean(&what).replace('\n', " "))
}

/// The port of a plain http address on this laptop; None for anything else.
fn local_port(url: &str) -> Option<u16> {
    let rest = url.strip_prefix("http://127.0.0.1:").or_else(|| url.strip_prefix("http://localhost:"))?;
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let port = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    port.parse().ok().filter(|p| *p > 0 && port.bytes().all(|b| b.is_ascii_digit()))
}

/// Never put the home folder, or a folder above it, on a port: other programs could read everything in it.
fn serve_allowed(d: &Path) -> Result<(), String> {
    match crate::sys::home_dir() {
        Some(h) if h.starts_with(d) => Err("put the page in a folder of its own; the home folder is not served".into()),
        _ => Ok(()),
    }
}

/// A file without a name for a program's output: it disappears by itself (on Windows, removed on kill).
fn output_file() -> std::io::Result<(File, Option<PathBuf>)> {
    static N: AtomicUsize = AtomicUsize::new(0);
    let p = std::env::temp_dir().join(format!("kestrel-out-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    let f = File::options().read(true).append(true).create_new(true).open(&p)?;
    #[cfg(not(windows))]
    {
        std::fs::remove_file(&p)?;
        Ok((f, None))
    }
    #[cfg(windows)]
    {
        Ok((f, Some(p)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::testutil::free_port;

    /// A folder and an opener whose "desktop" only writes down what it was asked to open.
    fn setup(tag: &str) -> (PathBuf, Opener) {
        let d = std::env::temp_dir().join(format!("kestrel-open-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let d = d.canonicalize().unwrap();
        let mut o = Opener::new();
        let sh = format!("printf '%s\\n' \"$1\" >> '{}'", d.join("opened.log").display());
        o.launcher = vec!["sh".into(), "-c".into(), sh, "x".into()];
        (d, o)
    }
    fn opened(d: &Path) -> Vec<String> {
        std::fs::read_to_string(d.join("opened.log")).unwrap_or_default().lines().map(str::to_string).collect()
    }
    fn go(o: &mut Opener, t: Target) -> Result<String, String> {
        o.open(&t, &AtomicBool::new(false))
    }
    fn cmd(d: &Path, command: String, url: Option<String>) -> Target {
        Target::Command { command, url, cwd: d.to_path_buf() }
    }

    #[test]
    fn new_file_opens_in_its_app() {
        let (d, mut o) = setup("file");
        let f = d.join("my page.html");
        std::fs::write(&f, "<h1>hi</h1>").unwrap();
        let msg = go(&mut o, Target::Path(f.clone())).unwrap();
        assert!(msg.contains(f.to_str().unwrap()), "{}", msg);
        assert_eq!(opened(&d), [f.to_str().unwrap()]);
        assert_eq!(o.last, Some(Target::Path(f)));
    }

    #[test]
    fn file_from_before_the_session_is_refused() {
        let (d, mut o) = setup("old");
        std::fs::write(d.join("old.pdf"), "x").unwrap();
        o.started = SystemTime::now() + Duration::from_secs(60);
        let e = go(&mut o, Target::Path(d.join("old.pdf"))).unwrap_err();
        assert!(e.contains("not made in this session"), "{}", e);
        assert!(opened(&d).is_empty() && o.last.is_none());
    }

    #[test]
    fn missing_file_and_failing_app_are_errors() {
        let (d, mut o) = setup("bad");
        assert!(go(&mut o, Target::Path(d.join("nope.png"))).unwrap_err().contains("nope.png"));
        std::fs::write(d.join("a.xyz"), "x").unwrap();
        o.launcher = vec!["sh".into(), "-c".into(), "exit 3".into()];
        assert!(go(&mut o, Target::Path(d.join("a.xyz"))).unwrap_err().contains("could not open"));
    }

    #[test]
    fn folder_is_served_locally_until_stop() {
        let (d, mut o) = setup("site");
        let site = d.join("site");
        std::fs::create_dir(&site).unwrap();
        assert!(go(&mut o, Target::Path(site.clone())).unwrap_err().contains("index.html"));
        std::fs::write(site.join("index.html"), "snake").unwrap();
        go(&mut o, Target::Path(site.clone())).unwrap();
        let url = opened(&d)[0].clone();
        assert!(url.starts_with("http://127.0.0.1:"), "{}", url);
        let port = local_port(&url).unwrap();
        assert!(TcpStream::connect(("127.0.0.1", port)).is_ok());
        go(&mut o, Target::Path(site)).unwrap();
        assert_eq!(opened(&d), [url.clone(), url], "the same server is used again");
        o.stop();
        assert!(TcpStream::connect(("127.0.0.1", port)).is_err(), "server must be gone");
    }

    /// Writes down what it is asked to show; cannot show .zip.
    struct FakePanel(Mutex<Vec<String>>);
    impl Panel for FakePanel {
        fn show_file(&self, file: &Path, folder: bool, label: &str) -> Option<&'static str> {
            let name = file.file_name()?.to_str()?;
            self.0.lock().unwrap().push(format!("{} {} {}", name, folder, label));
            (!name.ends_with(".zip")).then_some(" More.")
        }
        fn show_server(&self, url: &str, label: &str) {
            self.0.lock().unwrap().push(format!("{} {}", url, label));
        }
        fn wrote(&self, _: &Path, _: bool, _: &str) {}
        fn close(&self) {}
    }

    #[test]
    fn the_panel_gets_results_instead_of_the_desktop() {
        let (d, mut o) = setup("panel");
        let w = Arc::new(FakePanel(Mutex::new(Vec::new())));
        o.panel = Some(w.clone());
        let said = |w: &FakePanel| std::mem::take(&mut *w.0.lock().unwrap());
        std::fs::write(d.join("index.html"), "x").unwrap();
        let msg = go(&mut o, Target::Path(d.join("index.html"))).unwrap();
        assert!(msg.ends_with("index.html is shown in the kestrel window. More."), "{}", msg);
        go(&mut o, Target::Path(d.clone())).unwrap();
        assert_eq!(said(&w), [format!("index.html false ▶ open {}/index.html", d.display()), format!("index.html true ▶ open {}", d.display())]);
        assert!(o.running.is_empty() && opened(&d).is_empty(), "no server for a folder, no app");
        assert_eq!(o.last, Some(Target::Path(d.clone())));

        let url = format!("http://127.0.0.1:{}/", free_port());
        let port = local_port(&url).unwrap();
        let msg = go(&mut o, cmd(&d, format!("python3 -m http.server --bind 127.0.0.1 {}", port), Some(url.clone()))).unwrap();
        assert!(msg.contains("kestrel window") && TcpStream::connect(("127.0.0.1", port)).is_ok(), "{}", msg);
        assert_eq!(said(&w), [format!("{} ▶ open {}", url, url)]);
        assert!(opened(&d).is_empty());
        o.stop();

        // what it cannot show goes to the desktop as before
        std::fs::write(d.join("a.zip"), "x").unwrap();
        assert!(go(&mut o, Target::Path(d.join("a.zip"))).unwrap().starts_with("Opened "));
        assert_eq!(opened(&d).len(), 1);
        // the check for the session stays
        said(&w);
        o.started = SystemTime::now() + Duration::from_secs(60);
        assert!(go(&mut o, Target::Path(d.join("index.html"))).unwrap_err().contains("not made in this session"));
        assert!(said(&w).is_empty());
    }

    #[test]
    fn home_folder_is_never_served() {
        let home = PathBuf::from(std::env::var("HOME").unwrap());
        assert!(serve_allowed(&home).is_err() && serve_allowed(Path::new("/")).is_err());
        assert!(serve_allowed(&home.join("snake")).is_ok());
    }

    #[test]
    fn server_command_opens_when_ready_and_restarts() {
        let (d, mut o) = setup("server");
        let port = free_port();
        let url = format!("http://127.0.0.1:{}/play", port);
        let t = cmd(&d, format!("sleep 0.3; python3 -m http.server --bind 127.0.0.1 {}", port), Some(url.clone()));
        go(&mut o, t.clone()).unwrap();
        assert_eq!(opened(&d), [url]);
        go(&mut o, t).unwrap(); // after a code change: old one stopped, new one started
        assert_eq!(opened(&d).len(), 2);
        o.stop();
        assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
    }

    #[test]
    fn server_that_crashes_shows_its_output() {
        let (d, mut o) = setup("crash");
        let url = format!("http://127.0.0.1:{}", free_port());
        let e = go(&mut o, cmd(&d, "echo no module flask >&2; exit 1".into(), Some(url))).unwrap_err();
        assert!(e.contains("no module flask"), "{}", e);
        assert!(opened(&d).is_empty());
    }

    #[test]
    fn busy_port_and_silent_server_are_errors() {
        let (d, mut o) = setup("busy");
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
        assert!(go(&mut o, cmd(&d, "sleep 30".into(), Some(url))).unwrap_err().contains("already in use"));
        o.wait = Duration::from_millis(400);
        let url = format!("http://127.0.0.1:{}", free_port());
        assert!(go(&mut o, cmd(&d, "sleep 30".into(), Some(url))).unwrap_err().contains("did not answer"));
        assert!(o.running.is_empty(), "nothing left running");
    }

    #[test]
    fn program_runs_until_stop() {
        let (d, mut o) = setup("prog");
        let msg = go(&mut o, cmd(&d, "echo $$ > pid; sleep 60 & wait".into(), None)).unwrap();
        assert!(msg.contains("running"), "{}", msg);
        let pid = std::fs::read_to_string(d.join("pid")).unwrap();
        let alive = || Path::new("/proc").join(pid.trim()).exists();
        assert!(alive());
        o.stop();
        assert!(!alive());
        let e = go(&mut o, cmd(&d, "echo no pygame; exit 1".into(), None)).unwrap_err();
        assert!(e.contains("no pygame"), "{}", e);
    }

    #[test]
    fn cancel_stops_the_wait() {
        let (d, mut o) = setup("cancel");
        let t = Instant::now();
        let url = format!("http://127.0.0.1:{}", free_port());
        let e = o.open(&cmd(&d, "sleep 30".into(), Some(url)), &AtomicBool::new(true)).unwrap_err();
        assert!(e.contains("stopped") && t.elapsed() < Duration::from_secs(5), "{}", e);
        assert!(o.running.is_empty());
    }

    #[test]
    fn only_addresses_on_this_laptop() {
        assert_eq!(local_port("http://127.0.0.1:8000/a?b=1"), Some(8000));
        assert_eq!(local_port("http://localhost:5173"), Some(5173));
        for bad in [
            "https://example.com", "http://127.0.0.1:80@evil.com/", "http://127.0.0.1.evil.com:80/", "http://localhost", "file:///etc/passwd",
            "http://192.168.1.2:80/", "http://127.0.0.1:99999/", "http://127.0.0.1:/", "http://127.0.0.1:80\n/",
        ] {
            assert_eq!(local_port(bad), None, "{}", bad);
        }
        let (d, mut o) = setup("url");
        assert!(go(&mut o, cmd(&d, "touch ran".into(), Some("http://example.com:80/".into()))).is_err());
        assert!(!d.join("ran").exists(), "nothing starts for a refused address");
    }
}
