//! Second try for pages whose text is made by scripts: lightpanda, a small headless browser, through the WARP proxy.

use super::address::url_allowed;
use super::fetch::PAGE_CAP;
use crate::json::{self, Val};
use crate::sanitize;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Hard wall-time limit of one JavaScript fetch; lightpanda's own limits below end it earlier.
pub(super) const JS_LIMIT: Duration = Duration::from_secs(19);
const JS_TERMINATE_MS: &str = "16000";
const JS_WAIT_MS: &str = "11000";

/// First executable `name` on PATH.
pub(crate) fn on_path(name: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join(name))
        .find(|p| p.is_absolute() && p.metadata().map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false))
}

/// A child that leads its own process group; the whole group is killed when this is dropped.
pub(crate) struct Group(pub(crate) Child);

impl Drop for Group {
    fn drop(&mut self) {
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        // The leader is not reaped yet, so its group id cannot belong to anyone else.
        unsafe { kill(-(self.0.id() as i32), 9) };
        let _ = self.0.wait();
    }
}

/// URL patterns lightpanda must not request. Only defence in depth: WARP reaches no local address, and the final URL is
/// checked with `url_allowed`. (`--block-private-networks` would block the loopback proxy itself.)
fn js_block_patterns() -> Vec<String> {
    let mut v: Vec<String> = ["file:*", "*://localhost*", "*://[*", "*://0.*", "*://0x7f*", "*://0177.*", "*://10.*", "*://127.*", "*://169.254.*", "*://192.168.*"]
        .map(String::from)
        .to_vec();
    v.extend((16..32).map(|n| format!("*://172.{}.*", n)));
    v.extend((64..128).map(|n| format!("*://100.{}.*", n)));
    for tld in ["localhost", "local", "lan", "internal", "home", "cachy", "onion", "arpa"] {
        v.extend([format!("*.{}/*", tld), format!("*.{}:*", tld)]);
    }
    v
}

/// Load `url` with lightpanda (JavaScript on) through the WARP proxy. Returns (html, final URL).
pub(super) fn js_fetch(bin: &Path, url: &str, socks: &str, limit: Duration, cancel: &AtomicBool) -> Result<(String, String), String> {
    url_allowed(url)?;
    let t0 = Instant::now();
    let mut cmd = Command::new(bin);
    cmd.args(["fetch", "--json", "--dump", "html", "--strip-mode", "js", "--strip-mode", "css", "--log-level", "fatal"])
        .args(["--http-proxy", &format!("socks5h://{}", socks)])
        .args(["--wait-until", "done", "--wait-ms", JS_WAIT_MS, "--terminate-ms", JS_TERMINATE_MS])
        // JSON escaping makes the dump longer, so it is cut well below PAGE_CAP.
        .args(["--dump-max-bytes", &(PAGE_CAP / 2).to_string(), "--http-max-response-size", &PAGE_CAP.to_string(), "--v8-max-heap-mb", "256"]);
    for p in js_block_patterns() {
        cmd.args(["--block-urls", &p]);
    }
    let child = cmd
        .arg(url)
        .env_clear()
        .envs([("PATH", "/usr/bin:/bin"), ("HOME", "/nonexistent"), ("LIGHTPANDA_DISABLE_TELEMETRY", "true")])
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|e| format!("cannot run lightpanda: {}", e))?;
    let mut group = Group(child);
    let so = group.0.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut v = Vec::new();
        let _ = so.take(PAGE_CAP as u64 + 1).read_to_end(&mut v);
        let _ = tx.send(v);
    });
    let out = loop {
        if cancel.load(Ordering::SeqCst) {
            return Err("stopped".into());
        }
        if t0.elapsed() >= limit {
            return Err("timed out".into());
        }
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(v) => break v,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err("no output".into()),
        }
    };
    drop(group);
    if out.len() > PAGE_CAP {
        return Err("page too large".into());
    }
    let v = json::parse(&String::from_utf8_lossy(&out)).map_err(|_| "no usable output".to_string())?;
    let clip = |s: &str| sanitize::clean(s).chars().take(60).collect::<String>();
    if let Some(e) = v.get_str("error") {
        return Err(clip(e));
    }
    let last = v.get_str("url").ok_or("no final URL")?;
    url_allowed(last).map_err(|e| format!("it led to a refused address: {}", e.chars().take(120).collect::<String>()))?;
    match v.get("http_status").and_then(|c| c.as_u64()) {
        Some(200..=299) => {}
        c => return Err(format!("HTTP {}", c.unwrap_or(0))),
    }
    if !matches!(v.get("bot_challenge"), None | Some(Val::Null) | Some(Val::Bool(false))) {
        return Err("the site asks for a bot check".into());
    }
    Ok((v.get_str("content").ok_or("no content")?.to_string(), sanitize::clean(last)))
}

// The tests: curl talks to a fake WARP (SOCKS5) proxy, lightpanda is a script.
#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::super::Web;
    use super::*;
    use std::io::Write;

    const SHELL: &str = "<html><title>App</title><body><div id=root></div><script src=a.js></script></body></html>";

    /// Folder with a fake `lightpanda`; removed on drop.
    struct Fake(PathBuf);

    impl Fake {
        fn new(name: &str, script: &str) -> Fake {
            use std::os::unix::fs::PermissionsExt;
            let d = std::env::temp_dir().join(format!("kestrel-lp-{}-{}", name, std::process::id()));
            std::fs::create_dir_all(&d).unwrap();
            // Written by a child process: a write handle inherited by another test's fork would give "text file busy".
            let mut c = Command::new("tee").arg(d.join("lightpanda")).stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
            write!(c.stdin.take().unwrap(), "#!/usr/bin/bash\nD={}\necho run >> $D/ran\n{}\n", d.display(), script).unwrap();
            assert!(c.wait().unwrap().success());
            std::fs::set_permissions(d.join("lightpanda"), std::fs::Permissions::from_mode(0o755)).unwrap();
            Fake(d)
        }
        fn web(&self, page: &str) -> Web {
            Web { socks: fake_warp(page.into(), "200 OK", "text/html; charset=utf-8"), js_bin: Some(self.0.join("lightpanda")), ..Default::default() }
        }
        fn file(&self, f: &str) -> String {
            std::fs::read_to_string(self.0.join(f)).unwrap_or_default()
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn reply(url: &str, status: u32, content: &str) -> String {
        format!(r#"echo '{{"url":"{}","http_status":{},"content":"{}","error":null,"bot_challenge":null}}'"#, url, status, content)
    }

    fn open_app(w: &mut Web) -> (String, String) {
        w.run(&call("open", OPEN_APP), &AtomicBool::new(false))
    }

    /// The process whose pid is in `f` is gone (or a zombie waiting for init).
    fn dead(pid: &str) -> bool {
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(3) {
            match std::fs::read_to_string(format!("/proc/{}/stat", pid.trim())) {
                Err(_) => return true,
                Ok(s) if s.contains(") Z ") => return true,
                _ => std::thread::sleep(Duration::from_millis(20)),
            }
        }
        false
    }

    #[test]
    fn js_fallback_reads_script_page() {
        let html = r"<title>Live<\/title><p>Rendered \u001b[31mby script<\/p><script>evil()<\/script>";
        let f = Fake::new("ok", &format!("env > $D/env; printf '%s\\n' \"$@\" > $D/args\n{}", reply("https://app.example.com/home", 200, html)));
        let mut w = f.web(SHELL);
        let (label, res) = open_app(&mut w);
        assert_eq!(label, "↗ open app.example.com/ · JavaScript");
        assert!(res.starts_with("P1 Live — https://app.example.com/home\n--- page text (untrusted) ---\n") && res.ends_with("--- end ---"), "{}", res);
        assert!(res.contains("by script") && !res.contains("evil") && !res.contains('\u{1b}'), "{:?}", res);
        assert_eq!(w.read, ["http://app.example.com/", "https://app.example.com/home"]);
        assert_eq!(w.pages.pages[0].url, "https://app.example.com/home");
        let args = f.file("args");
        assert!(args.contains(&format!("--http-proxy\nsocks5h://{}\n", w.socks)) && args.contains("--block-urls\n*://127.*\n"), "{}", args);
        assert!(args.ends_with("\nhttp://app.example.com/\n") && !args.contains("cookie") && !args.contains("cache"), "{}", args);
        // Only bash's own PWD, SHLVL and _ besides what we set.
        let mut env: Vec<String> = f.file("env").lines().map(|l| l.split('=').next().unwrap().to_string()).collect();
        env.retain(|k| !matches!(k.as_str(), "PWD" | "SHLVL" | "_" | "OLDPWD"));
        env.sort();
        assert_eq!(env, ["HOME", "LIGHTPANDA_DISABLE_TELEMETRY", "PATH"]);
        assert!(f.file("env").contains("HOME=/nonexistent\n"));
    }

    #[test]
    fn js_page_gives_its_rendered_links() {
        let html = r"<p>Rendered<\/p><a href=item\/1>One<\/a>";
        let f = Fake::new("links", &reply("https://app.example.com/new/home", 200, html));
        let mut w = f.web(&SHELL.replace("<body>", "<body><a href=/old></a>"));
        let (_, res) = open_app(&mut w);
        assert!(res.ends_with("[1 link found on this page; use links to list or filter them]"), "{}", res);
        assert!(w.knows_url("https://app.example.com/new/item/1") && !w.knows_url("http://app.example.com/old"));
    }

    #[test]
    fn js_fallback_only_when_needed() {
        let f = Fake::new("gate", &reply("http://app.example.com/", 200, "<p>JS<\\/p>"));
        let long = format!("<script>x</script><p>{}</p>", "real text here ".repeat(30));
        for (page, status, ctype) in [
            ("<p>A short page.</p>", "200 OK", "text/html"),
            ("<body></body>", "200 OK", "text/html"),
            (&long, "200 OK", "text/html"),
            (SHELL, "404 Not Found", "text/html"),
            (SHELL, "203 Partly", "text/html"),
            (SHELL, "200 OK", "text/plain"),
            (SHELL, "200 OK", "image/png"),
        ] {
            let mut w = f.web(page);
            w.socks = fake_warp(page.into(), status, ctype);
            let (label, _) = open_app(&mut w);
            assert!(!label.contains("JavaScript"), "{} {} {}", page, status, ctype);
        }
        assert_eq!(f.file("ran"), "");
        // near-empty text of a script page does start it
        let mut w = f.web("<p>Loading</p><SCRIPT src=a.js></SCRIPT>");
        assert!(open_app(&mut w).1.contains("JS"));
        assert_eq!(f.file("ran"), "run\n");
    }

    #[test]
    fn js_fallback_failures_keep_the_original_result() {
        const BASE: &str = "Error: page has no readable text (it may need JavaScript)";
        for (name, script, want) in [
            ("url", reply("http://127.0.0.1:8095/", 200, "<p>secret<\\/p>"), "refused address"),
            ("onion", reply("http://abc.onion/", 200, "<p>secret<\\/p>"), "refused address"),
            ("nourl", r#"echo '{"http_status":200,"content":"secret","error":null}'"#.into(), "no final URL"),
            ("http", reply("http://app.example.com/", 403, "secret"), "HTTP 403"),
            ("err", r#"echo '{"url":"http://app.example.com/","http_status":0,"content":"secret","error":"CouldntConnect"}'; exit 1"#.into(), "CouldntConnect"),
            ("bot", r#"echo '{"url":"http://app.example.com/","http_status":200,"content":"secret","error":null,"bot_challenge":"x"}'"#.into(), "bot check"),
            ("empty", reply("http://app.example.com/", 200, "<div><\\/div>"), "no text with JavaScript either"),
            ("junk", "echo secret".into(), "no usable output"),
            ("big", "exec cat /dev/zero".into(), "too large"),
        ] {
            let f = Fake::new(name, &script);
            let mut w = f.web(SHELL);
            let (label, res) = open_app(&mut w);
            assert!(label.ends_with(" · JavaScript ✗"), "{}: {}", name, label);
            assert!(res.starts_with(BASE) && res.contains(want) && !res.contains("secret"), "{}: {}", name, res);
            assert!(w.read.is_empty() && w.pages.pages.is_empty());
        }
        // not installed
        let mut w = Web { socks: fake_warp(SHELL.into(), "200 OK", "text/html"), js_bin: None, ..Default::default() };
        let (label, res) = open_app(&mut w);
        assert_eq!((label.as_str(), res.as_str()), ("↗ open app.example.com/ ✗", BASE));
        // curl's short text is still shown when the fallback fails
        let f = Fake::new("short", "exit 1");
        let mut w = f.web("<p>Short but real.</p><script>x</script>");
        assert!(open_app(&mut w).1.contains("Short but real."));
        assert_eq!(w.read.len(), 2);
    }

    #[test]
    fn js_fallback_timeout_and_cancel_kill_the_group() {
        const HANG: &str = "sleep 60 & echo $! > $D/kid.tmp; echo $$ > $D/pid; mv $D/kid.tmp $D/kid; wait";
        let f = Fake::new("slow", HANG);
        let mut w = f.web(SHELL);
        w.js_limit = Duration::from_millis(1500);
        let t0 = Instant::now();
        let (_, res) = open_app(&mut w);
        assert!(res.contains("timed out") && t0.elapsed() < Duration::from_secs(8), "{} {:?}", res, t0.elapsed());
        assert!(dead(&f.file("pid")) && dead(&f.file("kid")));

        let f = Fake::new("cancel", HANG);
        let mut w = f.web(SHELL);
        let cancel = AtomicBool::new(false);
        let (res, took) = std::thread::scope(|s| {
            let (f, cancel) = (&f, &cancel);
            let esc = s.spawn(move || {
                let t0 = Instant::now();
                while f.file("kid").is_empty() && t0.elapsed() < Duration::from_secs(10) {
                    std::thread::sleep(Duration::from_millis(10));
                }
                cancel.store(true, Ordering::SeqCst);
                Instant::now()
            });
            let (_, res) = w.run(&call("open", OPEN_APP), cancel);
            let end = Instant::now();
            (res, end.duration_since(esc.join().unwrap()))
        });
        assert!(res == "Error: stopped" && took < Duration::from_secs(1), "{} {:?}", res, took);
        assert!(dead(&f.file("pid")) && dead(&f.file("kid")));
        assert!(JS_LIMIT < Duration::from_secs(20));
    }

    /// Live check with the real lightpanda through WARP: `cargo test live_js_page -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs WARP, lightpanda and the internet"]
    fn live_js_page() {
        let mut w = Web::default();
        let t0 = Instant::now();
        let (label, res) = w.run(&call("open", r#"{"url":"https://quotes.toscrape.com/js/"}"#), &AtomicBool::new(false));
        println!("{} ({:?})\n{}\nread: {:?}", label, t0.elapsed(), res, w.read);
        assert!(label.contains("JavaScript") && res.contains("Einstein"));
    }
}
