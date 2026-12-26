//! Turns a text into a vector with a small model: llama.cpp's `llama-server` (`KESTREL_EMBED_SERVER`) and a GGUF file
//! (`KESTREL_EMBED_MODEL`). It starts at the first request and ends after a minute without one. It runs as a helper of
//! vision/service.rs: on the CPU, without network and without any graphics card; kestrel asks it over a socket in a folder
//! that only the user can open. It gets the user's own texts, so nothing of it is logged.

use super::meaning::{Embedder, Fail, Kind};
use crate::json::{self, escape_str};
use crate::vision::service::{stay, Job, Stays};
use crate::vision::{mem_available, Temp, GIB, KEEP_FREE};
#[cfg(unix)]
use std::io::{ErrorKind, Read, Write};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Without a request for this long it ends.
#[cfg(any(unix, test))]
const IDLE: Duration = Duration::from_secs(60);
/// After a failed start no search waits for another one so soon.
const PAUSE: Duration = Duration::from_secs(300);
/// Reading the model from a slow drive.
const START: Duration = Duration::from_secs(60);
/// The service ends after this time whatever happens; the next request starts it again.
const LONGEST: Duration = Duration::from_secs(3600);
const TICK: Duration = Duration::from_millis(50);
/// Most bytes of an answer: one vector as JSON has about 10,000.
#[cfg(any(unix, test))]
const ANSWER_CAP: usize = 1 << 20;

/// What a model wants to see before a question and a text, and how alike the two must be to count as related.
#[derive(Debug, PartialEq)]
struct Style {
    question: &'static str,
    text: &'static str,
    floor: f32,
}

/// By the name of the model's file. EmbeddingGemma 300M, tried with 30 made-up notes and 448 paragraphs: the right text got
/// 0.29 to 0.56 in 21 of 22 questions, questions about something else at most 0.26, random letters up to 0.37. Of a model
/// that is not known here, unrelated texts can be much more alike.
#[cfg(any(unix, test))]
fn style(file: &str) -> Style {
    let name: String = file.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect();
    match name.contains("embeddinggemma") {
        true => Style { question: "task: search result | query: ", text: "title: none | text: ", floor: 0.28 },
        false => Style { question: "", text: "", floor: 0.6 },
    }
}

pub(super) struct Server(Arc<Inner>);

struct Inner {
    prog: PathBuf,
    model: PathBuf,
    /// Name and length of the file: another one makes other vectors.
    name: String,
    style: Style,
    /// False in tests: a plain child.
    service: bool,
    idle: Duration,
    free: fn() -> u64,
    state: Mutex<State>,
    changed: Condvar,
}

struct State {
    phase: Phase,
    used: Instant,
    /// Asked to end.
    stop: bool,
}

enum Phase {
    Off,
    Starting,
    /// It answers on this socket.
    Ready(PathBuf),
    Failed(Instant),
}

impl Server {
    /// None: not set up.
    pub(super) fn find() -> Option<Server> {
        #[cfg(not(unix))]
        return None;
        #[cfg(unix)]
        {
            let file = |k| crate::settings::get(k).map(PathBuf::from).filter(|p| p.is_absolute() && p.is_file());
            Some(Self::new(file("KESTREL_EMBED_SERVER")?, file("KESTREL_EMBED_MODEL")?))
        }
    }

    #[cfg(any(unix, test))]
    fn new(prog: PathBuf, model: PathBuf) -> Server {
        let file = model.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let (name, style) = (format!("{} {}", file, size(&model)), style(&file));
        let state = Mutex::new(State { phase: Phase::Off, used: Instant::now(), stop: false });
        Server(Arc::new(Inner { prog, model, name, style, service: true, idle: IDLE, free: mem_available, state, changed: Condvar::new() }))
    }

    /// The socket of the running server. If there is none, one is started, and this waits for it until `end`; it goes on
    /// starting after that, for the next request.
    fn socket(&self, end: Instant) -> Option<PathBuf> {
        let mut s = self.0.lock();
        s.used = Instant::now();
        loop {
            match &s.phase {
                Phase::Ready(p) if !s.stop => return Some(p.clone()),
                Phase::Failed(t) if t.elapsed() < PAUSE => return None,
                Phase::Off | Phase::Failed(_) => {
                    (s.phase, s.stop) = (Phase::Starting, false);
                    let inner = self.0.clone();
                    if std::thread::Builder::new().name("embedder".into()).spawn(move || inner.run()).is_err() {
                        s.phase = Phase::Failed(Instant::now());
                    }
                }
                _ => {}
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            s = self.0.changed.wait_timeout(s, left).unwrap_or_else(|e| e.into_inner()).0;
        }
    }
}

impl Embedder for Server {
    fn model(&self) -> &str {
        &self.0.name
    }

    fn floor(&self) -> f32 {
        self.0.style.floor
    }

    fn embed(&self, kind: Kind, text: &str, end: Instant) -> Result<Vec<f32>, Fail> {
        let sock = self.socket(end).ok_or(Fail::Gone)?;
        let before = if kind == Kind::Question { self.0.style.question } else { self.0.style.text };
        let body = format!(r#"{{"input":{},"encoding_format":"float"}}"#, escape_str(&format!("{}{}", before, text)));
        let answer = request(&sock, "POST /v1/embeddings", &body, end);
        let mut s = self.0.lock();
        s.used = Instant::now();
        let Some((code, answer)) = answer else {
            // a text has much time: a server that needs longer hangs. A question only gives up
            if kind == Kind::Text && matches!(s.phase, Phase::Ready(_)) {
                s.phase = Phase::Failed(Instant::now());
            }
            return Err(Fail::Gone);
        };
        drop(s);
        if code == 200 { vector(&answer) } else { None }.ok_or(Fail::Refused)
    }

    fn stop(&self) {
        let mut s = self.0.lock();
        if matches!(s.phase, Phase::Starting | Phase::Ready(_)) {
            s.stop = true;
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The thread that the server belongs to, from its start to its end.
    fn run(&self) {
        let started = self.start();
        let mut s = self.lock();
        let Some((mut helper, dir, sock)) = started else {
            s.phase = if s.stop { Phase::Off } else { Phase::Failed(Instant::now()) };
            return self.changed.notify_all();
        };
        (s.phase, s.used) = (Phase::Ready(sock), Instant::now());
        self.changed.notify_all();
        while matches!(s.phase, Phase::Ready(_)) {
            if helper.ended() || (self.free)() < KEEP_FREE {
                s.phase = Phase::Failed(Instant::now());
            } else if s.stop || s.used.elapsed() >= self.idle {
                s.phase = Phase::Off;
            } else {
                drop(s);
                std::thread::sleep(TICK * 5);
                s = self.lock();
            }
        }
        self.changed.notify_all();
        drop(s);
        drop((helper, dir));
    }

    fn start(&self) -> Option<(Stays, Temp, PathBuf)> {
        let need = size(&self.model) + GIB / 2;
        if (self.free)() < need + KEEP_FREE {
            return None;
        }
        // its mode, 0700, is what protects the socket: the server gives that one 0755
        let dir = Temp::new().ok()?;
        let sock = dir.path().join("embed.sock");
        let mut args = vec!["-m".into(), self.model.clone().into(), "--host".into(), sock.clone().into()];
        // one text at a time, which has to fit into one batch
        let more = "--embedding -ngl 0 --device none --no-op-offload -fit off -c 2048 -b 2048 -ub 2048 -np 1 -t 4 --threads-http 2 --no-warmup --cache-ram 0 --offline --no-ui --no-slots --log-disable";
        args.extend(more.split(' ').map(Into::into));
        let mut helper = stay(&Job { prog: &self.prog, args, limit: LONGEST, mem: need + GIB }, dir.path(), self.service).ok()?;
        let end = Instant::now() + START;
        while Instant::now() < end && !self.lock().stop && !helper.ended() {
            if let Some((200, _)) = request(&sock, "GET /health", "", Instant::now() + Duration::from_secs(1)) {
                return Some((helper, dir, sock));
            }
            std::thread::sleep(TICK);
        }
        None
    }
}

fn size(file: &Path) -> u64 {
    file.metadata().map_or(0, |m| m.len())
}

/// One HTTP request. The status and the body, or None if there is no whole answer until `end`.
#[cfg(unix)]
fn request(sock: &Path, what: &str, body: &str, end: Instant) -> Option<(u16, Vec<u8>)> {
    let left = || Some(end.saturating_duration_since(Instant::now())).filter(|d| !d.is_zero());
    let mut s = UnixStream::connect(sock).ok()?;
    s.set_write_timeout(Some(left()?)).ok()?;
    let head = format!("{} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n", what, body.len());
    s.write_all((head + body).as_bytes()).ok()?;
    let (mut all, mut buf) = (Vec::new(), [0; 16 * 1024]);
    loop {
        s.set_read_timeout(Some(left()?)).ok()?;
        match s.read(&mut buf) {
            Ok(0) => return answer(&all, true),
            Ok(n) => all.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
        if let Some(a) = answer(&all, false) {
            return Some(a);
        }
        if all.len() > ANSWER_CAP {
            return None;
        }
    }
}

#[cfg(not(unix))]
fn request(_sock: &Path, _what: &str, _body: &str, _end: Instant) -> Option<(u16, Vec<u8>)> {
    None
}

/// `ended`: nothing more comes. Before that only an answer that names its length can be whole. llama-server names it here.
#[cfg(any(unix, test))]
fn answer(all: &[u8], ended: bool) -> Option<(u16, Vec<u8>)> {
    let at = all.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&all[..at]).ok()?.to_lowercase();
    let code = head.strip_prefix("http/1.")?.split(' ').nth(1)?.parse().ok()?;
    let body = &all[at + 4..];
    match head.lines().find_map(|l| l.strip_prefix("content-length:")) {
        Some(n) => Some((code, body.get(..n.trim().parse().ok()?)?.to_vec())),
        None => ended.then(|| (code, body.to_vec())),
    }
}

/// The first vector in an answer of /v1/embeddings. A number that is none (llama.cpp writes null) spoils all.
fn vector(answer: &[u8]) -> Option<Vec<f32>> {
    let v = json::parse(std::str::from_utf8(answer).ok()?).ok()?;
    let list = v.get("data")?.as_arr()?.first()?.get("embedding")?.as_arr()?;
    list.iter().map(|x| x.as_f64().map(|n| n as f32)).collect()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::vision::testutil::Fakes;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;

    fn soon(ms: u64) -> Instant {
        Instant::now() + Duration::from_millis(ms)
    }
    fn until(what: &str, f: impl Fn() -> bool) {
        let end = soon(10_000);
        while !f() {
            assert!(Instant::now() < end, "{}", what);
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    /// Answers each connection with what `reply` makes of the request; None: with nothing, and the line stays open.
    fn serve(sock: &Path, reply: impl Fn(&str) -> Option<String> + Send + 'static) {
        let l = UnixListener::bind(sock).unwrap();
        std::thread::spawn(move || {
            let mut open = Vec::new();
            for c in l.incoming().flatten() {
                let mut c = c;
                let (mut all, mut b) = (Vec::new(), [0; 4096]);
                // a request ends where its length says
                while answer(&[b"HTTP/1.1 200 X\r\n", &all[..]].concat(), false).is_none() {
                    match c.read(&mut b) {
                        Ok(n) if n > 0 => all.extend_from_slice(&b[..n]),
                        _ => break,
                    }
                }
                match reply(&String::from_utf8_lossy(&all)) {
                    Some(r) => drop(c.write_all(r.as_bytes())),
                    None => open.push(c),
                }
            }
        });
    }
    fn ok(body: &str) -> Option<String> {
        Some(format!("HTTP/1.1 200 OK\r\nServer: x\r\nContent-Length: {}\r\n\r\n{}", body.len(), body))
    }
    /// The program only notes its arguments and that it runs; the test answers on its socket.
    fn fake(tag: &str, script: &str) -> (Fakes, Server) {
        let f = Fakes::new(tag).add("llama-server", &format!("echo $$ >> $D/runs; printf '%s\\n' \"$@\" > $D/new; mv $D/new $D/args; {}", script));
        std::fs::write(f.0.join("embeddinggemma-300M-Q8_0.gguf"), "model").unwrap();
        let mut s = Server::new(f.0.join("llama-server"), f.0.join("embeddinggemma-300M-Q8_0.gguf"));
        let i = Arc::get_mut(&mut s.0).unwrap();
        (i.service, i.free) = (false, || 8 * GIB);
        (f, s)
    }
    fn socket_of(f: &Fakes) -> PathBuf {
        until("it starts", || f.0.join("args").exists());
        f.read("args").lines().skip_while(|l| *l != "--host").nth(1).unwrap().into()
    }
    fn runs(f: &Fakes) -> usize {
        f.read("runs").lines().count()
    }
    fn gone(pid: &str) -> bool {
        std::fs::read_to_string(format!("/proc/{}/stat", pid)).map_or(true, |s| s.contains(") Z "))
    }

    #[test]
    fn the_words_before_a_text_depend_on_the_model() {
        for name in ["embeddinggemma-300M-Q8_0.gguf", "EmbeddingGemma_300m.gguf", "embedding-gemma-300m-qat.gguf"] {
            assert!(style(name).question == "task: search result | query: " && style(name).text == "title: none | text: ", "{}", name);
        }
        for name in ["bge-m3-Q8_0.gguf", "gemma-3-1b.gguf", ""] {
            assert!(style(name).question.is_empty() && style(name).text.is_empty() && style(name).floor > 0.5, "{}", name);
        }
    }

    #[test]
    fn the_client_reads_whole_answers_only() {
        let dir = Temp::new().unwrap();
        let ask = |name: &str, end: u64, reply: fn(&str) -> Option<String>| {
            let sock = dir.path().join(name);
            serve(&sock, reply);
            request(&sock, "POST /v1/embeddings", "{\"input\":\"ü\"}", soon(end))
        };
        let echo = ask("a.sock", 5000, ok).unwrap();
        let sent = String::from_utf8(echo.1).unwrap();
        assert!(echo.0 == 200 && sent.starts_with("POST /v1/embeddings HTTP/1.1\r\n") && sent.contains("Content-Length: 14\r\n") && sent.ends_with("\r\n\r\n{\"input\":\"ü\"}"), "{}", sent);
        assert_eq!(ask("b.sock", 5000, |_| Some("HTTP/1.1 503 Loading\r\n\r\nwait".into())), Some((503, b"wait".to_vec())), "without a length up to the end");
        assert_eq!(ask("c.sock", 5000, |_| Some("HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\nhalf".into())), None);
        assert_eq!(ask("d.sock", 5000, |_| Some("nonsense".into())), None);
        assert_eq!(ask("e.sock", 5000, |_| Some(format!("HTTP/1.1 200 OK\r\n\r\n{}", "x".repeat(ANSWER_CAP + 100_000)))), None);
        let t = Instant::now();
        assert!(ask("f.sock", 200, |_| None).is_none() && t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
        assert_eq!(request(&dir.path().join("none.sock"), "GET /health", "", soon(500)), None);
    }

    #[test]
    fn only_a_list_of_numbers_is_a_vector() {
        let v = |s: &str| vector(format!(r#"{{"data":[{{"embedding":{},"index":0}}]}}"#, s).as_bytes());
        assert_eq!(v("[1,-0.5,2e-3]"), Some(vec![1.0, -0.5, 0.002]));
        for bad in ["[1,null]", "[1,\"2\"]", "[1,NaN]", "7", "[[1,2]]"] {
            assert_eq!(v(bad), None, "{}", bad);
        }
        for bad in ["", "{}", "{\"data\":[]}", "\u{1}"] {
            assert_eq!(vector(bad.as_bytes()), None);
        }
    }

    #[test]
    fn it_starts_when_asked_and_ends_when_idle() {
        let (f, mut s) = fake("embed-life", "sleep 60");
        Arc::get_mut(&mut s.0).unwrap().idle = Duration::from_millis(400);
        assert_eq!(runs(&f), 0, "not before the first question");
        // no waiting for a slow start: the search goes on without it, and it is there for the next one
        assert_eq!(s.embed(Kind::Question, "q", soon(50)), Err(Fail::Gone));
        let sock = socket_of(&f);
        let dir = sock.parent().unwrap().to_path_buf();
        assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        let args = f.read("args").replace('\n', " ");
        for a in ["--embedding ", "-ngl 0 ", "--device none ", "--no-op-offload ", "--offline ", "--log-disable", "--no-ui "] {
            assert!(args.contains(a), "{} in {}", a, args);
        }
        assert!(!args.contains("--port") && !args.contains("127.0.0.1"), "{}", args);
        serve(&sock, |r| match r.starts_with("GET /health") {
            true => ok("{}"),
            false if r.contains("bad") => Some("HTTP/1.1 500 X\r\nContent-Length: 0\r\n\r\n".into()),
            false => ok(&format!(r#"{{"data":[{{"embedding":[{},1]}}]}}"#, u8::from(r.contains("task: search result | query: the \\\"motor\\\"")) + 2 * u8::from(r.contains("title: none | text: the")))),
        });
        assert_eq!(s.embed(Kind::Question, "the \"motor\"", soon(10_000)), Ok(vec![1.0, 1.0]));
        assert_eq!(s.embed(Kind::Text, "the", soon(10_000)), Ok(vec![2.0, 1.0]));
        assert_eq!(s.embed(Kind::Text, "bad", soon(10_000)), Err(Fail::Refused));
        let pid = f.read("runs").trim().to_string();
        assert!(runs(&f) == 1 && !gone(&pid));
        until("it ends when idle", || gone(&pid) && !dir.exists());
        assert_eq!(s.embed(Kind::Question, "q", soon(50)), Err(Fail::Gone));
        until("it starts again", || runs(&f) == 2);
        let pid = f.read("runs").lines().last().unwrap().to_string();
        s.stop();
        until("it ends when told to, also while it starts", || gone(&pid));
    }

    #[test]
    fn a_failed_start_is_not_tried_again_and_again() {
        let (f, s) = fake("embed-fail", "exit 1");
        let t = Instant::now();
        assert_eq!(s.embed(Kind::Question, "q", soon(20_000)), Err(Fail::Gone));
        for _ in 0..5 {
            assert_eq!(s.embed(Kind::Text, "q", soon(20_000)), Err(Fail::Gone));
        }
        assert!(runs(&f) == 1 && t.elapsed() < Duration::from_secs(10), "{} {:?}", runs(&f), t.elapsed());
        // too little free memory: it is not even started
        let (f, mut s) = fake("embed-ram", "sleep 60");
        Arc::get_mut(&mut s.0).unwrap().free = || 2 * GIB;
        assert!(s.embed(Kind::Question, "q", soon(20_000)) == Err(Fail::Gone) && runs(&f) == 0);
    }

    #[test]
    fn a_server_that_hangs_is_ended() {
        let (f, s) = fake("embed-hang", "sleep 60");
        assert_eq!(s.embed(Kind::Question, "q", soon(50)), Err(Fail::Gone));
        serve(&socket_of(&f), |r| if r.starts_with("GET /health") { ok("{}") } else { None });
        until("it is ready", || s.socket(soon(50)).is_some());
        assert_eq!(s.embed(Kind::Question, "q", soon(100)), Err(Fail::Gone));
        assert!(s.socket(soon(50)).is_some(), "a question has little time, so this says nothing");
        assert_eq!(s.embed(Kind::Text, "q", soon(100)), Err(Fail::Gone));
        let pid = f.read("runs").trim().to_string();
        until("it is ended", || gone(&pid));
        assert!(s.socket(soon(50)).is_none() && runs(&f) == 1);
    }
}
