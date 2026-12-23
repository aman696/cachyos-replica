//! A script instead of `bin/cachy-tor`, a thread instead of the screen in the VM, and the real server for the page.

use super::super::http::{Response, Server};
use super::*;
use crate::json;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

const SHORT: Times = Times {
    start: Duration::from_secs(20), stop: Duration::from_secs(10), check: Duration::from_secs(10), idle: Duration::from_millis(300), guest: Duration::from_millis(500),
    frame: Duration::from_millis(5),
};

pub struct Rig {
    pub dir: PathBuf,
    pub tor: Tor,
    server: Server,
}

/// A folder with the fake program in it.
pub fn folder(tag: &str, kind: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    // short, because the path of a socket is
    let d = std::env::temp_dir().join(format!("ktor-{}-{}-{}", tag, std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("bin")).unwrap();
    // a link, not a copy: another test that starts a program just now could hold a new file open
    std::os::unix::fs::symlink(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/gui/tor/fake-cachy-tor.sh"), d.join("bin/cachy-tor")).unwrap();
    std::fs::write(d.join("kind"), kind).unwrap();
    std::fs::write(d.join("check"), "{\"ready\":true}\n").unwrap();
    d
}

pub fn until<T>(what: &str, f: impl Fn() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(t) = f() {
            return t;
        }
        assert!(Instant::now() < end, "waited too long: {}", what);
        std::thread::sleep(Duration::from_millis(5));
    }
}

impl Rig {
    fn new(kind: &str, times: Times) -> Rig {
        let dir = folder(kind, kind);
        let tor = Tor::with(&dir, times);
        let t = tor.clone();
        let api = move |r: super::super::http::Request| match r.path.as_str() {
            "/api/tor" => t.stream().unwrap_or_else(|e| Response { status: e.0, ..Response::default() }),
            _ => Response { status: 404, ..Response::default() },
        };
        let none = |_| Response::default();
        let server = Server::start(Arc::new(api), Arc::new(none), Arc::new(String::new)).unwrap();
        Rig { dir, tor, server }
    }
    fn open(&self, url: &str) -> Result<(), Refused> {
        self.tor.handle(TorAsk::Open { url: url.into(), pictures: false, scripts: false, size: (1280, 800) }, &Config::default())
    }
    fn log(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.join("log")).unwrap_or_default().lines().map(str::to_string).collect()
    }
    fn state(&self) -> Val {
        json::parse(&self.tor.json().0).unwrap()
    }
    fn wait(&self, state: &str) -> Val {
        until(state, || Some(self.state()).filter(|s| s.get_str("state") == Some(state)))
    }
    fn logged(&self, line: &str) {
        until(line, || self.log().iter().any(|l| l.contains(line)).then_some(()));
    }
    fn pid(&self) -> String {
        std::fs::read_to_string(self.dir.join("pid")).unwrap().trim().into()
    }
    /// Not even as a zombie.
    fn gone(&self) -> bool {
        !Path::new("/proc").join(self.pid()).exists()
    }
    fn idle(&self) {
        until("the program to end", || (!lock(&self.tor.0.state).running).then_some(()));
    }
    fn page(&self) -> TcpStream {
        let mut s = TcpStream::connect(("127.0.0.1", self.server.app)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
        write!(s, "GET /api/tor HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nX-Kestrel-Key: {}\r\n\r\n", self.server.app, self.server.key).unwrap();
        s
    }
    /// After the head of the answer.
    fn stream(&self) -> TcpStream {
        let mut s = self.page();
        let head = head(&mut s);
        assert!(head.starts_with("HTTP/1.1 200") && head.contains("application/octet-stream") && head.contains("no-store") && !head.contains("Content-Length"), "{head}");
        s
    }
    fn input(&self, events: &str) -> u16 {
        self.tor.input(&json::parse(events).unwrap()).map_or_else(|e| e.0, |()| 200)
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.tor.end();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn head(s: &mut TcpStream) -> String {
    let (mut out, mut b) = (Vec::new(), [0]);
    while !out.ends_with(b"\r\n\r\n") {
        s.read_exact(&mut b).unwrap();
        out.push(b[0]);
    }
    String::from_utf8(out).unwrap()
}

/// The next message, None at the end.
fn next(s: &mut TcpStream) -> Option<(u8, Vec<u8>)> {
    let mut head = [0; 5];
    s.read_exact(&mut head).ok()?;
    let mut body = vec![0; u32::from_be_bytes(head[1..].try_into().unwrap()) as usize];
    s.read_exact(&mut body).ok()?;
    Some((head[0], body))
}

/// The next one that is not "nothing".
fn message(s: &mut TcpStream) -> Option<(u8, Vec<u8>)> {
    std::iter::from_fn(|| next(s)).find(|m| m.0 != 0)
}

fn nums(n: &[u16]) -> Vec<u8> {
    n.iter().flat_map(|n| n.to_be_bytes()).collect()
}

/// The server side of the greeting. Returns the kinds of rectangles that the client takes.
fn try_greet(s: &mut UnixStream, w: u16, h: u16) -> std::io::Result<Vec<i32>> {
    s.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
    let mut b = [0; 64];
    s.write_all(b"RFB 003.008\n")?;
    s.read_exact(&mut b[..12])?;
    assert_eq!(&b[..12], b"RFB 003.008\n");
    s.write_all(&[2, 2, 1])?;
    s.read_exact(&mut b[..1])?;
    assert_eq!(b[0], 1);
    s.write_all(&[0; 4])?;
    s.read_exact(&mut b[..1])?;
    s.write_all(&[&nums(&[w, h])[..], &[32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0], &4u32.to_be_bytes(), b"name"].concat())?;
    s.read_exact(&mut b[..24])?;
    assert_eq!((b[0], &b[4..17]), (0, &[16, 16, 0, 1, 0, 31, 0, 63, 0, 31, 11, 5, 0][..]));
    let n = usize::from(b[23]) * 4;
    s.read_exact(&mut b[..n])?;
    Ok(b[..n].chunks(4).map(|c| i32::from_be_bytes(c.try_into().unwrap())).collect())
}

fn greet(s: &mut UnixStream, w: u16, h: u16) -> Vec<i32> {
    try_greet(s, w, h).unwrap()
}

fn update(rects: &[(&[u16], i32, &[u8])]) -> Vec<u8> {
    let mut out = vec![0, 0];
    out.extend(nums(&[rects.len() as u16]));
    for (place, kind, data) in rects {
        out.extend(nums(place));
        out.extend(kind.to_be_bytes());
        out.extend(*data);
    }
    out
}

/// One message of the client.
fn from_client(s: &mut UnixStream) -> Option<Vec<u8>> {
    let mut b = vec![0; 1];
    s.read_exact(&mut b).ok()?;
    b.resize(match b[0] { 3 => 10, 4 => 8, 5 => 6, k => panic!("message {k}") }, 0);
    s.read_exact(&mut b[1..]).ok()?;
    Some(b)
}

fn listen(rig: &Rig) -> UnixListener {
    UnixListener::bind(rig.dir.join("s.sock")).unwrap()
}

/// Greets each client and sends it these bytes after its first request. Then it reads until the client goes.
fn sends(rig: &Rig, bytes: Vec<u8>) {
    let l = listen(rig);
    std::thread::spawn(move || {
        while let Ok((mut s, _)) = l.accept() {
            greet(&mut s, 8, 4);
            from_client(&mut s);
            let _ = s.write_all(&bytes);
            while from_client(&mut s).is_some() {}
        }
    });
}

#[test]
fn the_life_of_a_window() {
    let r = Rig::new("slow", SHORT);
    assert!(!r.tor.json().1 && r.tor.json().0 == "null" && !r.tor.news());
    r.tor.check();
    until("the check", || r.tor.json().1.then_some(()));
    assert!(r.tor.news() && !r.tor.news());
    assert_eq!((r.tor.set(true, true).unwrap_err().0, r.input("[]"), r.tor.stream().unwrap_err().0), (409, 409, 409));

    let ask = TorAsk::Open { url: "http://a.onion/?q=\"x\"".into(), pictures: true, scripts: false, size: (1000, 700) };
    r.tor.handle(ask, &Config::default()).unwrap();
    assert_eq!(r.state().get_str("state"), Some("starting"));
    r.logged("start");
    r.tor.set(true, true).unwrap(); // sent when it is ready
    let s = r.wait("ready");
    assert_eq!((s.get_str("url"), s.get("pictures"), s.get("scripts")), (Some("http://a.onion/?q=%22x%22"), Some(&Val::Bool(true)), Some(&Val::Bool(true))));
    r.logged("open");
    assert_eq!(r.log(), ["check", "start run --size 1000x700 --pictures", "{\"scripts\":true}", "{\"open\":\"http://a.onion/?q=%22x%22\"}"], "the address is in no argument");
    let pid = r.pid();
    r.tor.set(false, true).unwrap();
    r.tor.set(false, true).unwrap();
    r.open("https://b.org/").unwrap();
    r.logged("b.org");
    assert_eq!(r.log()[4..], ["{\"pictures\":false}", "{\"scripts\":false}", "{\"open\":\"https://b.org/\"}"], "only what changes, in the same VM");
    assert!(r.open("http://a.b:81/").is_err_and(|e| e.0 == 400) && r.state().get_str("url") == Some("https://b.org/"));
    assert_eq!(pid, r.pid());
    r.tor.close();
    assert_eq!(r.tor.json().0, "null");
    r.idle();
    assert!(r.gone() && r.log().last().unwrap() == "end");
}

#[test]
fn only_one_vm_at_a_time() {
    let r = Rig::new("good", SHORT);
    for n in 0..5 {
        r.open(&format!("http://{n}.org/")).unwrap();
        r.wait("ready");
        r.tor.close();
        r.open("http://never.org/").unwrap(); // closed before its turn has come
        r.tor.close();
    }
    r.open("http://last.org/").unwrap();
    r.wait("ready");
    r.tor.end();
    let marks: String = r.log().iter().filter_map(|l| Some(if l.starts_with("start") { 's' } else if l == "end" { 'e' } else { return None })).collect();
    assert!(marks.len() >= 12 && marks.replace("se", "").is_empty(), "{marks}");
    assert!(r.gone());
    assert_eq!(r.open("http://a.org/").unwrap_err().0, 409, "after the end");
}

#[test]
fn a_program_that_does_not_end_is_ended() {
    let quick = Times { stop: Duration::from_millis(300), ..SHORT };
    for (kind, times) in [("sleepy", Times { stop: Duration::from_secs(1), ..SHORT }), ("stubborn", quick), ("silent", quick)] {
        let r = Rig::new(kind, times);
        r.open("http://a.org/").unwrap();
        r.logged("start");
        if kind != "silent" {
            r.wait("ready");
        }
        r.tor.end();
        assert!(r.gone(), "{kind}");
        assert_eq!(r.log().iter().any(|l| l == "term"), kind == "sleepy");
    }
}

#[test]
fn failures_are_told() {
    let text = |s: &Val| s.get_str("text").unwrap().to_string();
    for (kind, want) in [("dead", "The Tor service is off"), ("error", "No room for the VM"), ("crash", "has ended"), ("long", "has ended")] {
        let r = Rig::new(kind, SHORT);
        std::fs::write(r.dir.join("check"), "{\"ready\":false,\"why\":\"The Tor service is off\"}\n").unwrap();
        r.open("http://a.org/").unwrap();
        let s = until(kind, || Some(r.wait("error")).filter(|s| text(s).contains(want)));
        assert_eq!(s.get_str("url"), Some("http://a.org/"));
        r.idle();
        assert!(r.gone(), "{kind}");
        until("the check", || (!lock(&r.tor.0.state).checking).then_some(()));
        assert_eq!(r.log().iter().filter(|l| *l == "check").count(), usize::from(kind == "dead" || kind == "error"), "{kind}");
        assert_eq!((r.tor.set(true, true).unwrap_err().0, r.tor.stream().unwrap_err().0), (409, 409));
        // the next try is a new one
        std::fs::write(r.dir.join("kind"), "good").unwrap();
        r.open("http://b.org/").unwrap();
        assert_eq!(r.wait("ready").get_str("url"), Some("http://b.org/"));
    }
    let r = Rig::new("silent", Times { start: Duration::from_millis(200), ..SHORT });
    r.open("http://a.org/").unwrap();
    assert!(text(&r.wait("error")).contains("too long"));
    for kind in ["noisy", "odd"] {
        let r = Rig::new(kind, SHORT);
        r.open("http://a.org/").unwrap();
        r.wait("ready");
        r.logged("open");
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!((r.state().get_str("url"), r.state().get_str("state")), (Some("http://a.org/"), Some("ready")), "{kind}");
    }
    // no program at all
    let r = Rig::new("good", SHORT);
    std::fs::remove_file(r.dir.join("bin/cachy-tor")).unwrap();
    r.open("http://a.org/").unwrap();
    assert!(text(&r.wait("error")).contains("did not start") && !r.tor.json().1);
}

#[test]
fn laptop_mode_has_no_tor_window() {
    let r = Rig::new("good", SHORT);
    let laptop = Config { chat: true, ..Default::default() };
    let open = TorAsk::Open { url: "http://a.org/".into(), pictures: false, scripts: false, size: (1280, 800) };
    assert_eq!(r.tor.handle(open, &laptop).unwrap_err().0, 403);
    assert_eq!(r.tor.handle(TorAsk::Set { pictures: true, scripts: true }, &laptop).unwrap_err().0, 403);
    assert!(r.tor.handle(TorAsk::Close, &laptop).is_ok() && r.log().is_empty());
}

#[test]
fn asks_are_checked() {
    let read = |s: &str| TorAsk::read(&json::parse(s).unwrap());
    assert!(matches!(read(r#"{"do":"tor_open","url":"u","scripts":true}"#), Some(Ok(TorAsk::Open { pictures: false, scripts: true, size: (1280, 800), .. }))));
    assert!(matches!(read(r#"{"do":"tor_open","url":"u","width":1,"height":999999}"#), Some(Ok(TorAsk::Open { size: (640, 1600), .. }))));
    for bad in [r#"{"do":"tor_open"}"#, r#"{"do":"tor_open","url":"u","width":"9"}"#, r#"{"do":"tor_open","url":"u","width":900.5}"#, r#"{"do":"tor_set","pictures":1}"#] {
        assert!(matches!(read(bad), Some(Err(Refused(400, _)))), "{bad}");
    }
    assert!(read(r#"{"do":"tor_fly"}"#).is_none() && read("{}").is_none());
}

#[test]
fn the_screen_reaches_the_page() {
    let r = Rig::new("good", SHORT);
    let l = listen(&r);
    let vm = std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        assert_eq!(greet(&mut s, 300, 200), [1, 0, -223]);
        assert_eq!(from_client(&mut s).unwrap(), [3, 0, 0, 0, 0, 0, 1, 44, 0, 200], "all of it first");
        let pixels: Vec<u8> = (0..300 * 200 * 2).map(|i| (i % 251) as u8).collect();
        let text = [&[3, 0, 0, 0][..], &100_000u32.to_be_bytes(), &vec![b'x'; 100_000]].concat();
        let colours = [&[1, 0, 0, 0, 0, 2][..], &[9; 12]].concat();
        s.write_all(&[text, vec![2], colours, update(&[(&[0, 0, 300, 200], 0, &pixels), (&[0, 0, 0, 5], 0, &[])])].concat()).unwrap();
        assert_eq!(from_client(&mut s).unwrap()[..2], [3, 1], "then what changes");
        s.write_all(&update(&[(&[10, 20, 30, 40], 1, &nums(&[1, 2])), (&[0, 0, 20, 10], -223, &[]), (&[19, 9, 1, 1], 0, &[7, 8])])).unwrap();
        assert_eq!(from_client(&mut s).unwrap(), [3, 0, 0, 0, 0, 0, 0, 20, 0, 10], "a new size: all of it again");
        pixels
    });
    r.open("http://a.org/").unwrap();
    let mut s = r.stream(); // may come before the VM is ready
    assert_eq!(message(&mut s), Some((1, nums(&[300, 200]))));
    let (mut rows, mut pixels) = (0, Vec::<u8>::new());
    while rows < 200 {
        let (kind, b) = message(&mut s).unwrap();
        let h = u16::from_be_bytes([b[6], b[7]]);
        assert_eq!((kind, &b[..6], b.len()), (2, &nums(&[0, rows, 300])[..], 8 + 600 * h as usize));
        pixels.extend(&b[8..]);
        rows += h;
    }
    assert_eq!(message(&mut s), Some((3, nums(&[10, 20, 30, 40, 1, 2]))));
    assert_eq!(message(&mut s), Some((1, nums(&[20, 10]))));
    assert_eq!(message(&mut s), Some((2, [&nums(&[19, 9, 1, 1])[..], &[7, 8]].concat())));
    assert!(pixels == vm.join().unwrap());
    assert_eq!(message(&mut s), None, "the VM hung up");
}

#[test]
fn a_hostile_screen_only_ends_the_stream() {
    let mut after = vec![
        ("unknown message", vec![9]),
        ("outside", update(&[(&[1, 0, 8, 1], 0, &[0; 16])])),
        ("far outside", update(&[(&[65535, 65535, 65535, 65535], 0, &[])])),
        ("copy from outside", update(&[(&[0, 0, 8, 4], 1, &nums(&[1, 0]))])),
        ("unknown encoding", update(&[(&[0, 0, 1, 1], 16, &[0; 8])])),
        ("too large", update(&[(&[0, 0, 2561, 100], -223, &[])])),
        ("too high", update(&[(&[0, 0, 100, 1601], -223, &[])])),
        ("no size", update(&[(&[0, 0, 0, 0], -223, &[])])),
        ("smaller, then as before", update(&[(&[0, 0, 4, 4], -223, &[]), (&[0, 0, 8, 4], 0, &[0; 64])])),
        ("endless text", [&[3, 0, 0, 0][..], &[255; 4]].concat()),
        ("text that never comes", [&[3, 0, 0, 0][..], &1000u32.to_be_bytes()].concat()),
        ("bells", vec![2; 5000]),
        ("half a picture", update(&[(&[0, 0, 8, 4], 0, &[1; 10])])),
        ("half a head", vec![0, 0]),
    ];
    let whole: Vec<(&[u16], i32, &[u8])> = [vec![(&[0u16, 0, 2560, 1600][..], -223, &[][..])], vec![(&[0, 0, 2560, 1600][..], 1, &[0; 4][..]); 5]].concat();
    after.push(("copies without end", update(&whole)));
    for (what, bytes) in after {
        let r = Rig::new("good", SHORT);
        sends(&r, bytes);
        r.open("http://a.org/").unwrap();
        let mut s = r.stream();
        let t0 = Instant::now();
        while next(&mut s).is_some() {}
        assert!(t0.elapsed() < Duration::from_secs(5), "{what}: {:?}", t0.elapsed());
        assert_eq!(r.state().get_str("state"), Some("ready"), "{what}: the VM stays, and the page may try again");
        assert!(next(&mut r.stream()).is_some(), "{what}");
    }
    let hello = b"RFB 003.008\n";
    let init = |w, h, name: u32| [&hello[..], &[1, 1, 0, 0, 0, 0], &nums(&[w, h]), &[0; 16], &name.to_be_bytes()].concat();
    for bytes in [
        b"RFB 003.003\n".to_vec(), b"HTTP/1.1 200".to_vec(), hello[..5].to_vec(), Vec::new(), [&hello[..], &[0, 255, 255, 255, 255]].concat(), [&hello[..], &[1, 2]].concat(),
        [&hello[..], &[255]].concat(), [&hello[..], &[1, 1, 0, 0, 0, 1]].concat(), init(0, 10, 0), init(3000, 10, 0), init(10, 10, u32::MAX), init(10, 10, 5000),
    ] {
        let r = Rig::new("good", SHORT);
        let (l, b) = (listen(&r), bytes.clone());
        let vm = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let _ = s.write_all(&b);
            let _ = s.read_to_end(&mut Vec::new()); // until the client gives up
        });
        r.open("http://a.org/").unwrap();
        let mut s = r.stream();
        assert_eq!(message(&mut s), None, "{bytes:?}");
        drop(s);
        vm.join().unwrap();
    }
}

#[test]
fn a_page_that_waits_gets_signs_of_life() {
    let r = Rig::new("silent", Times { stop: Duration::from_millis(200), ..SHORT });
    r.open("http://a.org/").unwrap();
    let mut s = r.stream();
    assert_eq!((next(&mut s), next(&mut s)), (Some((0, vec![])), Some((0, vec![]))), "while the VM starts");
    r.tor.close();
    assert_eq!(message(&mut s), None);
    let r = Rig::new("good", SHORT);
    sends(&r, Vec::new());
    r.open("http://a.org/").unwrap();
    let mut s = r.stream();
    assert_eq!((next(&mut s).unwrap().0, next(&mut s)), (1, Some((0, vec![]))), "while nothing changes");
}

/// Writes down what the page types, as "key down?" and "x y buttons".
fn keyboard(r: &Rig) -> std::sync::mpsc::Receiver<String> {
    let (l, (tx, rx)) = (listen(r), std::sync::mpsc::channel());
    std::thread::spawn(move || {
        while let Ok((mut s, _)) = l.accept() {
            if try_greet(&mut s, 100, 50).is_err() {
                continue; // a newer page took over in the middle
            }
            let _ = tx.send("new".into());
            while let Some(m) = from_client(&mut s) {
                let _ = match m[0] {
                    4 => tx.send(format!("{:x} {}", u32::from_be_bytes(m[4..8].try_into().unwrap()), m[1])),
                    5 => tx.send(format!("{} {} {}", u16::from_be_bytes([m[2], m[3]]), u16::from_be_bytes([m[4], m[5]]), m[1])),
                    _ => Ok(()),
                };
            }
            let _ = tx.send("end".into());
        }
    });
    rx
}

#[test]
fn input_goes_in_and_nothing_stays_pressed() {
    let r = Rig::new("good", SHORT);
    let typed = keyboard(&r);
    let next_is = |want: &[&str]| want.iter().for_each(|w| assert_eq!(typed.recv_timeout(Duration::from_secs(10)).as_deref(), Ok(*w)));
    r.open("http://a.org/").unwrap();
    let mut s = r.stream();
    message(&mut s).unwrap();
    until("the input", || (r.input("[]") == 200).then_some(()));
    assert_eq!(r.input(r#"[["m",999,20,1],["k",65505,true],["k",65,true],["k",65,false],["k",66,false]]"#), 200);
    next_is(&["new", "99 20 1", "ffe1 1", "41 1", "41 0"]);
    assert_eq!((r.input(r#"[["k",67,true],["k",1,true]]"#), r.input("7")), (400, 400), "all or nothing");
    drop(s); // the tab is closed
    next_is(&["ffe1 0", "99 20 0", "end"]);
    assert_eq!(r.input("[]"), 409);
    // the same with a new page in place of the old one, and at the end of the VM
    let mut old = r.stream();
    message(&mut old).unwrap();
    until("the input", || (r.input(r#"[["k",97,true]]"#) == 200).then_some(()));
    let mut new = r.stream();
    assert_eq!(message(&mut old), None, "one stream only");
    message(&mut new).unwrap();
    next_is(&["new", "61 1", "61 0", "end", "new"]);
    until("the input", || (r.input(r#"[["k",98,true]]"#) == 200).then_some(()));
    r.tor.close();
    next_is(&["62 1", "62 0", "end"]);
    assert_eq!(message(&mut new), None);
}

#[test]
fn many_pages_at_once_leave_one() {
    let r = Rig::new("good", SHORT);
    let _typed = keyboard(&r);
    r.open("http://a.org/").unwrap();
    let mut pages: Vec<_> = (0..12).map(|_| r.page()).collect();
    until("one stream", || {
        let s = lock(&r.tor.0.state);
        (s.ticket == 12 && s.reader.is_some()).then_some(())
    });
    std::thread::sleep(Duration::from_millis(500));
    let alive = pages.iter_mut().map(|s| {
        s.set_read_timeout(Some(Duration::from_millis(700))).unwrap();
        head(s);
        let mut b = [0; 1 << 10];
        let until = Instant::now() + Duration::from_millis(700);
        while Instant::now() < until {
            match s.read(&mut b) {
                Ok(0) | Err(_) => return false,
                _ => {}
            }
        }
        true
    }).filter(|a| *a).count();
    assert_eq!(alive, 1);
}

/// A VM whose whole screen changes all the time. Counts the updates that were asked for.
pub fn film(l: UnixListener, w: u16, h: u16) -> Arc<AtomicUsize> {
    let asked = Arc::new(AtomicUsize::new(0));
    let n = asked.clone();
    std::thread::spawn(move || {
        while let Ok((mut s, _)) = l.accept() {
            greet(&mut s, w, h);
            let mut pixels = vec![0u8; usize::from(w) * usize::from(h) * 2];
            while let Some(m) = from_client(&mut s) {
                if m[0] == 3 {
                    let at = n.fetch_add(1, Ordering::SeqCst);
                    for (i, p) in pixels.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                        let (x, y) = (i % usize::from(w), i / usize::from(w));
                        let c = if (x / 80 + y / 80 + at / 8).is_multiple_of(2) { ((x * 31 / usize::from(w)) << 11 | (y * 63 / usize::from(h)) << 5) as u16 } else { (at % 32) as u16 | 0x8410 };
                        *p = c.to_le_bytes();
                    }
                    if s.write_all(&update(&[(&[0, 0, w, h], 0, &pixels)])).is_err() {
                        break;
                    }
                }
            }
        }
    });
    asked
}

#[test]
fn a_page_that_does_not_read_stops_the_updates() {
    let r = Rig::new("good", SHORT);
    let asked = film(listen(&r), 1280, 800);
    r.open("http://a.org/").unwrap();
    let mut s = r.stream();
    std::thread::sleep(Duration::from_millis(1500));
    let stuck = asked.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(asked.load(Ordering::SeqCst), stuck);
    assert!((1..8).contains(&stuck), "what the two sockets hold: {stuck}");
    for _ in 0..400 {
        assert!(message(&mut s).is_some());
    }
    assert!(asked.load(Ordering::SeqCst) > stuck, "it goes on when the page reads again");
}

/// How fast and how large: cargo test --release --offline full_screen_speed -- --ignored --nocapture
#[test]
#[ignore]
fn full_screen_speed() {
    let own = || std::fs::read_to_string("/proc/self/status").unwrap().lines().find(|l| l.starts_with("VmRSS")).unwrap().to_string();
    for frame in [TIMES.frame, Duration::ZERO] {
        let r = Rig::new("good", Times { frame, ..TIMES });
        let before = own();
        let asked = film(listen(&r), 1280, 800);
        r.open("http://a.org/").unwrap();
        let mut s = r.stream();
        let mut buf = vec![0; 256 << 10];
        let (mut bytes, t0) = (0, Instant::now());
        while t0.elapsed() < Duration::from_secs(5) {
            bytes += s.read(&mut buf).unwrap();
        }
        println!("pause {:?}: {:.1} frames/s, {:.0} MB/s; before {} now {} (with the fake VM)", frame, asked.load(Ordering::SeqCst) as f64 / 5.0, bytes as f64 / 5e6, before, own());
    }
}

/// The picture for `look_at_the_page`: still, and the pointer and the last key leave marks.
pub fn picture(l: UnixListener, w: u16, h: u16) {
    let rect = |x: u16, y: u16, w: u16, h: u16, c: &dyn Fn(usize, usize) -> u16| {
        let data: Vec<u8> = (0..usize::from(h)).flat_map(|y| (0..usize::from(w)).map(move |x| (x, y))).flat_map(|(x, y)| c(x, y).to_le_bytes()).collect();
        update(&[(&[x, y, w, h], 0, &data)])
    };
    std::thread::spawn(move || {
        while let Ok((mut s, _)) = l.accept() {
            greet(&mut s, w, h);
            let mut keys = 0;
            while let Some(m) = from_client(&mut s) {
                let sent = match m[0] {
                    3 if m[1] == 0 => rect(0, 0, w, h, &|x, y| match (x % 100 == 0 || y % 100 == 0, y < 100) {
                        (true, _) => 0xffff,
                        (_, true) => [0xf800, 0x07e0, 0x001f, 0xffe0, 0x7bef][x / 100 % 5],
                        _ => ((x * 31 / 1280) << 11 | (y * 63 / 1600) << 5 | 12) as u16,
                    }),
                    4 if m[1] == 1 => {
                        keys += 1;
                        rect((20 * keys) % (w - 20), 300, 14, 40, &|_, _| 0xffe0)
                    }
                    5 => rect(u16::from_be_bytes([m[2], m[3]]).min(w - 6), u16::from_be_bytes([m[4], m[5]]).min(h - 6), 6, 6, &|_, _| if m[1] == 0 { 0xffff } else { 0xf800 }),
                    _ => continue,
                };
                if s.write_all(&sent).is_err() {
                    break;
                }
            }
        }
    });
}
