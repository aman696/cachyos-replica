//! Raw clients against real servers on free ports.

use super::*;
use std::io::{Read, Write};
use std::sync::mpsc;

const SHORT: Limits = Limits { request: Duration::from_millis(400), ..LIMITS };

/// The handlers say what they got.
fn server(limits: Limits) -> Server {
    let api: Handler = Arc::new(|r| Response {
        status: 200,
        kind: "application/json".into(),
        body: format!("{} {} q={} {}", r.method, r.path, r.arg("q"), r.body.len()).into(),
        ..Response::default()
    });
    let preview: Handler = Arc::new(|r| {
        let csp = "sandbox; default-src 'none'; style-src 'unsafe-inline'";
        match r.path.as_str() {
            "/id/1/" => Response { status: 200, kind: "text/html".into(), headers: vec![("Content-Security-Policy".into(), csp.into())], body: b"<p>hi".to_vec(), ..Response::default() },
            "/id/1/a.mp4" => Response { status: 200, kind: "video/mp4".into(), body: b"0123456789".to_vec(), ..Response::default() },
            _ => Response { status: 404, ..Response::default() },
        }
    });
    Server::start_with(api, preview, Arc::new(|| "{\"t\":\"state\"}".into()), limits).unwrap()
}

fn connect(port: u16) -> TcpStream {
    let s = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    s
}

/// Everything until the server closes.
fn rest(mut s: &TcpStream) -> String {
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out);
    String::from_utf8_lossy(&out).into_owned()
}

fn raw(port: u16, bytes: &[u8]) -> String {
    let mut s = connect(port);
    let _ = s.write_all(bytes);
    rest(&s)
}

fn status(answer: &str) -> u16 {
    answer.split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap_or(0)
}

fn body(answer: &str) -> &str {
    answer.split_once("\r\n\r\n").map_or("", |(_, b)| b)
}

/// A request to the app with the right Host and these further header lines.
fn ask(s: &Server, line: &str, headers: &[&str], body: &str) -> String {
    let mut text = format!("{line} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n", s.app);
    headers.iter().for_each(|h| text += &format!("{h}\r\n"));
    raw(s.app, format!("{text}\r\n{body}").as_bytes())
}

fn key(s: &Server) -> String {
    format!("X-Kestrel-Key: {}", s.key)
}

fn origin(s: &Server) -> String {
    format!("Origin: http://127.0.0.1:{}", s.app)
}

fn post(s: &Server, path: &str, kind: &str, body: &str) -> String {
    let (key, origin) = (key(s), origin(s));
    ask(s, &format!("POST {path}"), &[&key, &origin, &format!("Content-Type: {kind}"), &format!("Content-Length: {}", body.len())], body)
}

fn login(s: &Server, code: &str) -> String {
    let (origin, body) = (origin(s), format!("{{\"code\":\"{code}\"}}"));
    ask(s, "POST /api/login", &[&origin, "Content-Type: application/json", &format!("Content-Length: {}", body.len())], &body)
}

fn wait_until(what: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(10);
    while !what() {
        assert!(Instant::now() < until, "waited too long");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn page_files_need_no_key_and_have_all_headers() {
    let s = server(LIMITS);
    for (path, kind) in [("/", "text/html"), ("/app.js", "text/javascript"), ("/screen.js", "text/javascript"), ("/voice.js", "text/javascript"), ("/terminal.js", "text/javascript"), ("/style.css", "text/css"), ("/icon.svg", "image/svg+xml")] {
        let a = ask(&s, &format!("GET {path}"), &["Sec-Fetch-Site: none"], "");
        assert_eq!(status(&a), 200, "{a}");
        assert!(a.contains(&format!("Content-Type: {kind}")), "{a}");
    }
    assert_eq!(status(&ask(&s, "GET /favicon.ico", &[], "")), 204);
    // Errors have them too, also those of requests that cannot be read.
    for a in [ask(&s, "GET /", &[], ""), ask(&s, "GET /nothing", &[], ""), raw(s.app, b"garbage\r\n\r\n")] {
        assert!(a.contains(&format!("img-src 'self' blob: data: http://127.0.0.1:{};", s.preview)), "{a}");
        for h in [
            "Content-Security-Policy: default-src 'none'; script-src 'self';", "frame-ancestors 'none'", "X-Content-Type-Options: nosniff\r\n",
            "Referrer-Policy: no-referrer\r\n", "Cross-Origin-Resource-Policy: same-origin\r\n", "Cache-Control: no-store\r\n", "Connection: close\r\n", "X-DNS-Prefetch-Control: off\r\n",
        ] {
            assert!(a.contains(h), "{h} in {a}");
        }
        assert!(!a.contains("Access-Control"), "{a}");
    }
}

#[test]
fn api_needs_the_key() {
    let s = server(LIMITS);
    let a = ask(&s, "GET /api/get?what=a&q=x%20y", &[&key(&s)], "");
    assert_eq!((status(&a), body(&a)), (200, "GET /api/get q=x y 0"));
    let wrong = format!("X-Kestrel-Key: {}", "0".repeat(64));
    let short = key(&s)[..40].to_string();
    for path in ["/api/get", "/api/events", "/api/nothing", "/%61pi/get"] {
        for h in [&[][..], &[wrong.as_str()], &[short.as_str()], &["X-Kestrel-Key:"]] {
            let a = ask(&s, &format!("GET {path}"), h, "");
            assert_eq!(status(&a), 401, "{path} {a}");
            assert!(body(&a).starts_with("{\"error\":\""), "{a}");
        }
    }
    let k = key(&s);
    assert_eq!(status(&ask(&s, "GET /api/get", &[&k, &k], "")), 400);
    // Refused before the body is read.
    let o = origin(&s);
    let a = ask(&s, "POST /api/upload", &[&o, "Content-Type: application/octet-stream", "Content-Length: 9000000"], "");
    assert_eq!(status(&a), 401);
}

#[test]
fn refuses_other_hosts_and_sites() {
    let s = server(LIMITS);
    let k = key(&s);
    for host in ["evil.example", "localhost:PORT", "127.0.0.1", "127.0.0.1:PORT.evil.example", "127.0.0.1:1", "127.0.0.1:PORT, a", ""] {
        let host = host.replace("PORT", &s.app.to_string());
        for port in [s.app, s.preview] {
            let host = host.replace(&s.app.to_string(), &port.to_string());
            assert_eq!(status(&raw(port, format!("GET / HTTP/1.1\r\nHost: {host}\r\n{k}\r\n\r\n").as_bytes())), 421, "{host}");
        }
    }
    assert_eq!(status(&raw(s.app, b"GET / HTTP/1.1\r\n\r\n")), 421);
    // The servers do not stand in for each other.
    assert_eq!(status(&raw(s.app, format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n", s.preview).as_bytes())), 421);
    let host = format!("Host: 127.0.0.1:{}", s.app);
    assert_eq!(status(&ask(&s, "GET /", &[&host], "")), 400);

    let preview = format!("Origin: http://127.0.0.1:{}", s.preview);
    let https = origin(&s).replace("http", "https");
    for o in ["Origin: http://evil.example", "Origin: null", "Origin:", &preview, &https] {
        assert_eq!(status(&ask(&s, "GET /api/get", &[&k, o], "")), 403, "{o}");
        assert_eq!(status(&ask(&s, "GET /", &[o], "")), 403, "{o}");
    }
    for site in ["cross-site", "same-site", "Same-Origin", ""] {
        assert_eq!(status(&ask(&s, "GET /api/get", &[&k, &format!("Sec-Fetch-Site: {site}")], "")), 403, "{site}");
    }
    assert_eq!(status(&ask(&s, "GET /api/get", &[&k, &origin(&s), "Sec-Fetch-Site: same-origin"], "")), 200);
}

#[test]
fn post_needs_origin_type_and_length() {
    let s = server(LIMITS);
    let (k, o) = (key(&s), origin(&s));
    assert_eq!(body(&post(&s, "/api/do", "application/json; charset=utf-8", "{}")), "POST /api/do q= 2");
    assert_eq!(body(&post(&s, "/api/upload", "application/octet-stream", "abc")), "POST /api/upload q= 3");
    let json = "Content-Type: application/json";
    let cases: [(&[&str], u16); 10] = [
        (&[&k, json, "Content-Length: 2"], 403),
        (&[&k, &o, "Content-Length: 2"], 415),
        (&[&k, &o, "Content-Type: text/plain", "Content-Length: 2"], 415),
        (&[&k, &o, "Content-Type: application/x-www-form-urlencoded", "Content-Length: 2"], 415),
        (&[&k, &o, json], 411),
        (&[&k, &o, json, "Content-Length: 2", "Content-Length: 2"], 400),
        (&[&k, &o, json, "Content-Length: +2"], 400),
        (&[&k, &o, json, "Content-Length: 2, 2"], 400),
        (&[&k, &o, json, "Transfer-Encoding: chunked"], 400),
        (&[&k, &o, json, "Content-Length: 2", "Transfer-Encoding: identity"], 400),
    ];
    for (headers, want) in cases {
        assert_eq!(status(&ask(&s, "POST /api/do", headers, "{}")), want, "{headers:?}");
    }
    assert_eq!(status(&ask(&s, "GET /api/get", &[&k, "Content-Length: 2"], "{}")), 400);
}

#[test]
fn refuses_other_methods() {
    let s = server(LIMITS);
    let k = key(&s);
    for method in ["HEAD", "OPTIONS", "PUT", "DELETE", "TRACE", "CONNECT"] {
        for path in ["/", "/api/get"] {
            let a = ask(&s, &format!("{method} {path}"), &[&k], "");
            assert_eq!(status(&a), 405, "{method}");
            assert!(a.contains("Allow: GET, POST\r\n") && !a.contains("Access-Control"), "{a}");
            assert_eq!(body(&a).is_empty(), method == "HEAD", "{a}");
        }
    }
    assert_eq!(status(&post(&s, "/", "application/json", "{}")), 405);
    assert_eq!(status(&post(&s, "/api/events", "application/json", "{}")), 405);
    assert_eq!(status(&ask(&s, "GET /api/login", &[], "")), 405);
}

#[test]
fn only_the_page_itself_opens_from_elsewhere() {
    let s = server(LIMITS);
    let from = |line: &str, dest: &str| status(&ask(&s, line, &["Sec-Fetch-Site: cross-site", "Sec-Fetch-Mode: navigate", &format!("Sec-Fetch-Dest: {dest}")], ""));
    assert_eq!(from("GET /", "document"), 200);
    for (line, dest) in [("GET /", "iframe"), ("GET /app.js", "document"), ("GET /api/events", "document"), ("POST /api/login", "document"), ("POST /", "document")] {
        assert_eq!(from(line, dest), 403, "{line} {dest}");
    }
}

#[test]
fn a_code_gives_the_key_once() {
    let s = server(LIMITS);
    let url = s.login_url().unwrap();
    let code = url.strip_prefix(&format!("http://127.0.0.1:{}/#c=", s.app)).unwrap();
    for wrong in ["", "x", &"0".repeat(64), &s.key] {
        assert_eq!(status(&login(&s, wrong)), 403);
    }
    let a = login(&s, code);
    assert_eq!((status(&a), body(&a)), (200, format!("{{\"key\":\"{}\"}}", s.key).as_str()));
    let again = login(&s, code);
    assert_eq!(status(&again), 403);
    assert!(!again.contains(&s.key));
    for (text, want) in [("", 400), ("[]", 400), ("{\"code\":1}", 400), ("\u{1}", 400), (&"[".repeat(4000), 400), (&" ".repeat(5000), 413)] {
        assert_eq!(status(&post(&s, "/api/login", "application/json", text)), want);
    }
}

#[test]
fn a_code_gets_too_old() {
    let s = server(Limits { code: Duration::from_millis(30), ..LIMITS });
    let url = s.login_url().unwrap();
    std::thread::sleep(Duration::from_millis(60));
    assert_eq!(status(&login(&s, url.split_once("#c=").unwrap().1)), 403);
}

#[test]
fn refuses_what_is_too_large() {
    let s = server(LIMITS);
    let line = format!("X-Long: {}", "a".repeat(17 << 10));
    assert_eq!(status(&ask(&s, "GET /", &[&line], "")), 431);
    assert_eq!(status(&ask(&s, "GET /", &[&line[..15 << 10]], "")), 200);
    // Without an end, too.
    assert_eq!(status(&raw(s.app, &[b'a'; 40 << 10])), 431);
    let large = "a".repeat((1 << 20) + 1);
    assert_eq!(body(&post(&s, "/api/do", "application/json", &large[1..])), format!("POST /api/do q= {}", 1 << 20));
    // The whole body was sent before anybody reads the answer, and the answer still comes.
    for (path, kind) in [("/api/do", "application/json"), ("/api/do", "application/octet-stream"), ("/api/upload", "application/json")] {
        let a = post(&s, path, kind, &large);
        assert_eq!(status(&a), 413, "{path} {kind}");
        assert!(body(&a).contains("too large"));
    }
    assert_eq!(body(&post(&s, "/api/upload", "application/octet-stream", &large)), format!("POST /api/upload q= {}", large.len()));
    let (k, o) = (key(&s), origin(&s));
    for n in ["20971521", "99999999999999999999999999"] {
        let a = ask(&s, "POST /api/upload", &[&k, &o, "Content-Type: application/octet-stream", &format!("Content-Length: {n}")], "");
        assert_eq!(status(&a), 413);
    }
}

#[test]
fn only_two_uploads_at_a_time() {
    let s = server(LIMITS);
    let start = || {
        let mut c = connect(s.app);
        write!(c, "POST /api/upload HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{}\r\n{}\r\nContent-Type: application/octet-stream\r\nContent-Length: 4\r\n\r\nab", s.app, key(&s), origin(&s)).unwrap();
        c
    };
    let mut open = [start(), start()];
    wait_until(|| s.shared.uploads.load(Ordering::SeqCst) == 2);
    assert_eq!(status(&post(&s, "/api/upload", "application/octet-stream", "abcd")), 503);
    assert_eq!(status(&post(&s, "/api/do", "application/json", "{}")), 200);
    for c in &mut open {
        c.write_all(b"cd").unwrap();
        assert_eq!(status(&rest(c)), 200);
    }
    wait_until(|| s.shared.uploads.load(Ordering::SeqCst) == 0);
    assert_eq!(status(&post(&s, "/api/upload", "application/octet-stream", "abcd")), 200);
}

#[test]
fn slow_senders_get_one_limit_for_the_whole_request() {
    let s = server(SHORT);
    let head = format!("POST /api/do HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{}\r\n{}\r\nContent-Type: application/json\r\nContent-Length: 99\r\n\r\n", s.app, key(&s), origin(&s));
    for sent in ["GET / HTTP/1.1\r\nX: ", &head] {
        let mut c = connect(s.app);
        c.write_all(sent.as_bytes()).unwrap();
        let start = Instant::now();
        // A byte now and then does not buy more time. The server stops reading later than it answers, so writing goes on.
        let mut writer = c.try_clone().unwrap();
        let feed = std::thread::spawn(move || while start.elapsed() < Duration::from_secs(1) && writer.write_all(b"a").is_ok() {
            std::thread::sleep(Duration::from_millis(50));
        });
        let mut first = [0u8; 12];
        c.read_exact(&mut first).unwrap();
        assert_eq!(&first, b"HTTP/1.1 408");
        assert!(start.elapsed() >= Duration::from_millis(350) && start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
        feed.join().unwrap();
    }
    // Opened in advance and never used: closed without a word.
    assert_eq!(rest(&connect(s.app)), "");
}

#[test]
fn split_packets_and_early_ends() {
    let s = server(LIMITS);
    let text = format!("POST /api/do HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{}\r\n{}\r\nContent-Type: application/json\r\nContent-Length: 5\r\n\r\nhello", s.app, key(&s), origin(&s));
    let mut c = connect(s.app);
    c.set_nodelay(true).unwrap();
    for b in text.as_bytes() {
        c.write_all(&[*b]).unwrap();
    }
    assert_eq!(body(&rest(&c)), "POST /api/do q= 5");
    for cut in [10, text.len() - 5, text.len() - 2] {
        let mut c = connect(s.app);
        c.write_all(&text.as_bytes()[..cut]).unwrap();
        c.shutdown(std::net::Shutdown::Write).unwrap();
        assert_eq!(status(&rest(&c)), 400, "{cut}");
    }
}

#[test]
fn garbage_is_a_bad_request_at_once() {
    let s = server(LIMITS);
    let host = format!("Host: 127.0.0.1:{}", s.app);
    let start = Instant::now();
    let mut all: Vec<Vec<u8>> = [
        "\r\n\r\n", "GET\r\n\r\n", "GET /\r\n\r\n", "GET  / HTTP/1.1\r\n\r\n", "get / HTTP/1.1\r\nHOST\r\n\r\n", "GET / HTTP/1.1 x\r\nHOST\r\n\r\n", "GET / FTP/1.1\r\n\r\n",
        "GET / HTTP/1.1\nHOST\n\n", "GET http://127.0.0.1/ HTTP/1.1\r\nHOST\r\n\r\n", "GET / HTTP/1.1\r\nHOST\r\nno colon\r\n\r\n", "GET / HTTP/1.1\r\nHOST\r\nA : b\r\n\r\n",
        "GET / HTTP/1.1\r\nHOST\r\nA: b\r\n folded\r\n\r\n", "GET / HTTP/1.1\r\nHOST\r\nA: b\rX: c\r\n\r\n", "GET /%00 HTTP/1.1\r\nHOST\r\n\r\n",
        "GET /api/../app.js HTTP/1.1\r\nHOST\r\n\r\n", "GET /%2e%2e/a HTTP/1.1\r\nHOST\r\n\r\n", "GET /é HTTP/1.1\r\nHOST\r\n\r\n",
    ].iter().map(|t| t.replace("HOST", &host).into_bytes()).collect();
    all.push(b"\x16\x03\x01\x02\x00\x01\x00".to_vec());
    all.push((0..=255).collect());
    all.push(b"GET / HTTP/1.1\r\nA: \xff\xfe\r\n\r\n".to_vec());
    for bytes in all {
        for port in [s.app, s.preview] {
            assert_eq!(status(&raw(port, &bytes)), 400, "{:?}", String::from_utf8_lossy(&bytes));
        }
    }
    assert_eq!(status(&raw(s.app, b"GET / HTTP/1.0\r\n\r\n")), 505);
    assert!(start.elapsed() < Duration::from_secs(8));
    assert_eq!(status(&ask(&s, "GET /", &[], "")), 200);
}

#[test]
fn too_many_connections() {
    let s = server(Limits { connections: 8, ..LIMITS });
    // With the key, and the body does not come.
    let head = format!("POST /api/do HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{}\r\n{}\r\nContent-Type: application/json\r\nContent-Length: 9\r\n\r\n", s.app, key(&s), origin(&s));
    let idle: Vec<_> = (0..8).map(|_| connect(s.app)).collect();
    idle.iter().for_each(|mut c| c.write_all(head.as_bytes()).unwrap());
    // They count as soon as the key is read; a connection opened before that would only take the place of one of them.
    std::thread::sleep(Duration::from_millis(300));
    // It must not have sent anything, or closing would reset it.
    assert_eq!(status(&rest(&connect(s.app))), 503);
    // The preview has its own places.
    assert_eq!(status(&raw(s.preview, format!("GET /id/1/ HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n", s.preview).as_bytes())), 200);
    drop(idle);
    wait_until(|| status(&ask(&s, "GET /", &[], "")) == 200);
}

/// Any website can open connections to 127.0.0.1 and say nothing.
#[test]
fn silent_connections_do_not_lock_the_user_out() {
    let s = server(Limits { connections: 8, ..LIMITS });
    for port in [s.app, s.preview] {
        let silent: Vec<_> = (0..40).map(|_| connect(port)).collect();
        for _ in 0..20 {
            assert_eq!(status(&post(&s, "/api/do", "application/json", "{}")), 200);
            assert_eq!(status(&raw(s.preview, format!("GET /id/1/ HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n", s.preview).as_bytes())), 200);
        }
        // the oldest went first
        assert_eq!(rest(&silent[0]), "");
    }
}

#[test]
fn many_requests_at_once() {
    let s = server(LIMITS);
    std::thread::scope(|t| {
        for _ in 0..16 {
            t.spawn(|| (0..20).for_each(|_| assert_eq!(status(&ask(&s, "GET /api/get", &[&key(&s)], "")), 200)));
        }
    });
}

#[test]
fn preview_answers() {
    let s = server(LIMITS);
    let get = |line: &str, more: &str| raw(s.preview, format!("{line} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{more}\r\n", s.preview).as_bytes());
    // A frame without an origin loads from here, so Origin and Sec-Fetch-Site do not count.
    let a = get("GET /id/1/", "Origin: null\r\nSec-Fetch-Site: cross-site\r\n");
    assert_eq!((status(&a), body(&a)), (200, "<p>hi"));
    assert!(a.contains("Content-Security-Policy: sandbox; default-src 'none'; style-src 'unsafe-inline'\r\n"), "{a}");
    assert_eq!(a.matches("Content-Security-Policy").count(), 1);
    for a in [a.as_str(), &get("GET /none", ""), &get("GET /a//b", ""), &raw(s.preview, b"garbage\r\n\r\n")] {
        for h in ["X-Content-Type-Options: nosniff\r\n", "Referrer-Policy: no-referrer\r\n", "Cache-Control: no-store\r\n", "Access-Control-Allow-Origin: null\r\n", "X-DNS-Prefetch-Control: off\r\n"] {
            assert!(a.contains(h), "{h} in {a}");
        }
    }
    assert!(get("GET /none", "").contains("Content-Security-Policy: default-src 'none'; sandbox\r\n"));
    let head = get("HEAD /id/1/", "");
    assert_eq!((status(&head), body(&head)), (200, ""));
    assert!(head.contains("Content-Length: 5\r\n"));
    for method in ["POST", "OPTIONS", "PUT"] {
        assert_eq!(status(&get(&format!("{method} /id/1/"), "")), 405);
    }
    let part = get("GET /id/1/a.mp4", "Range: bytes=2-4\r\n");
    assert_eq!((status(&part), body(&part)), (206, "234"));
    assert!(part.contains("Content-Range: bytes 2-4/10\r\n") && part.contains("Accept-Ranges: bytes\r\n"));
    // Not as a tab of its own.
    assert_eq!(status(&get("GET /id/1/", "Sec-Fetch-Dest: document\r\nSec-Fetch-Mode: navigate\r\n")), 403);
    for dest in ["iframe", "image", "video", "style", "empty"] {
        assert_eq!(status(&get("GET /id/1/", &format!("Sec-Fetch-Dest: {dest}\r\n"))), 200, "{dest}");
    }
    // Nothing of the app is here.
    assert_eq!(status(&get("GET /app.js", "")), 404);
}

/// A page that listens.
struct Page(std::io::BufReader<TcpStream>);

impl Page {
    fn open(s: &Server) -> Page {
        // a page that was just dropped keeps its place until its thread has ended, which takes a moment on a slow computer
        let end = Instant::now() + Duration::from_secs(5);
        let (page, head) = loop {
            let mut c = connect(s.app);
            write!(c, "GET /api/events HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{}\r\n\r\n", s.app, key(s)).unwrap();
            let mut page = Page(std::io::BufReader::new(c));
            let head = page.part().unwrap();
            if !head.starts_with("HTTP/1.1 503 ") || Instant::now() > end {
                break (page, head);
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(head.starts_with("HTTP/1.1 200 ") && head.contains("Content-Type: text/event-stream\r\n") && !head.contains("Content-Length"), "{head}");
        page
    }
    /// Up to the next empty line; `None` at the end.
    fn part(&mut self) -> Option<String> {
        use std::io::BufRead;
        let mut out = String::new();
        loop {
            let n = self.0.read_line(&mut out).ok()?;
            if n == 0 {
                return None;
            }
            if out.ends_with("\r\n\r\n") || out.ends_with("\n\n") {
                return Some(out.trim_end().to_string());
            }
        }
    }
}

#[test]
fn events_in_order_after_the_first() {
    let s = server(LIMITS);
    s.push("{\"lost\":1}");
    assert_eq!(s.readers(), 0);
    let mut pages = [Page::open(&s), Page::open(&s)];
    for p in &mut pages {
        assert_eq!(p.part().unwrap(), "data: {\"t\":\"state\"}");
    }
    assert_eq!(s.readers(), 2);
    for i in 0..100 {
        s.push(&format!("{{\"n\":\n{i}}}"));
    }
    for p in &mut pages {
        for i in 0..100 {
            assert_eq!(p.part().unwrap(), format!("data: {{\"n\": {i}}}"));
        }
    }
}

/// Pushes go on while pages connect: each page sees every number after the one in its first message, without a gap.
#[test]
fn nothing_is_lost_while_a_page_connects() {
    let count = Arc::new(AtomicUsize::new(0));
    let none: Handler = Arc::new(|_| Response::default());
    let c = count.clone();
    let first: First = Arc::new(move || {
        std::thread::sleep(Duration::from_millis(5));
        c.load(Ordering::SeqCst).to_string()
    });
    let s = Server::start_with(none.clone(), none, first, Limits { queue: 100_000, ..LIMITS }).unwrap();
    let stop = AtomicBool::new(false);
    std::thread::scope(|t| {
        t.spawn(|| while !stop.load(Ordering::SeqCst) {
            let n = count.fetch_add(1, Ordering::SeqCst) + 1;
            s.push(&n.to_string());
            std::thread::sleep(Duration::from_micros(200));
        });
        let number = |p: &mut Page| p.part().unwrap().strip_prefix("data: ").unwrap().parse::<usize>().unwrap();
        for _ in 0..10 {
            let mut page = Page::open(&s);
            let mut last = number(&mut page);
            let mut fresh = 0;
            while fresh < 20 {
                let n = number(&mut page);
                // Those that the first message already has may come again, before the new ones.
                assert!(n <= last + 1, "{n} after {last}");
                assert!(fresh == 0 || n == last + 1);
                if n == last + 1 {
                    last = n;
                    fresh += 1;
                }
            }
        }
        stop.store(true, Ordering::SeqCst);
    });
}

/// The state may be locked by the thread that pushes.
#[test]
fn push_goes_on_while_first_waits() {
    let (go, wait) = mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    let none: Handler = Arc::new(|_| Response::default());
    let first: First = Arc::new(move || {
        let _ = lock(&wait).recv();
        "first".into()
    });
    let s = Server::start_with(none.clone(), none, first, LIMITS).unwrap();
    let mut page = Page::open(&s);
    s.push("second");
    go.send(()).unwrap();
    assert_eq!(page.part().unwrap(), "data: first");
    assert_eq!(page.part().unwrap(), "data: second");
}

#[test]
fn a_slow_reader_is_dropped_and_the_others_stay() {
    // Once by the number of messages, once by their bytes.
    for (limits, size) in [(Limits { queue: 8, ..LIMITS }, 200_000), (Limits { queue: 100_000, queue_bytes: 1 << 20, ..LIMITS }, 50_000)] {
        let s = server(limits);
        let mut slow = Page::open(&s);
        let mut good = Page::open(&s);
        good.part().unwrap();
        wait_until(|| s.readers() == 2);
        let text = format!("\"{}\"", "a".repeat(size));
        let mut pushes = 0;
        while s.readers() == 2 {
            let start = Instant::now();
            s.push(&text);
            assert!(start.elapsed() < Duration::from_secs(2));
            assert_eq!(good.part().unwrap().len(), text.len() + 6);
            pushes += 1;
            assert!(pushes < 2000);
        }
        s.push("1");
        assert_eq!(good.part().unwrap(), "data: 1");
        // The slow one gets what was on its way, then the end.
        while slow.part().is_some() {}
        wait_until(|| s.shared.hub.writing() == 1);
    }
}

#[test]
fn dead_pages_are_found_and_do_not_use_up_the_places() {
    let s = server(Limits { hi: Duration::from_millis(40), ..LIMITS });
    let mut page = Page::open(&s);
    page.part().unwrap();
    assert_eq!(page.part().unwrap(), ": hi");
    drop(page);
    wait_until(|| s.readers() == 0);

    let s = server(Limits { streams: 3, connections: 6, ..LIMITS });
    let mut pages: Vec<_> = (0..10).map(|_| Page::open(&s)).collect();
    assert_eq!(s.readers(), 3);
    let last = pages.last_mut().unwrap();
    last.part().unwrap();
    s.push("1");
    assert_eq!(last.part().unwrap(), "data: 1");
    wait_until(|| status(&ask(&s, "GET /", &[], "")) == 200);
}

#[test]
fn the_end_sends_the_last_message_and_closes_the_ports() {
    let s = server(LIMITS);
    let mut page = Page::open(&s);
    page.part().unwrap();
    let ports = [s.app, s.preview];
    s.push("{\"t\":\"bye\"}");
    drop(s);
    assert_eq!(page.part().unwrap(), "data: {\"t\":\"bye\"}");
    assert_eq!(page.part(), None);
    wait_until(|| ports.iter().all(|p| TcpStream::connect((Ipv4Addr::LOCALHOST, *p)).is_err()));
}

#[test]
fn a_long_answer_needs_the_key_and_keeps_its_place() {
    let api: Handler = Arc::new(|_| Response {
        status: 200,
        kind: "application/octet-stream".into(),
        stream: Some(Stream(Box::new(|p| while !p.gone() && p.send(b"x").is_ok() { std::thread::sleep(Duration::from_millis(5)) }))),
        ..Response::default()
    });
    let none: Handler = Arc::new(|_| Response::default());
    let s = Server::start_with(api, none, Arc::new(String::new), Limits { connections: 3, ..LIMITS }).unwrap();
    assert_eq!(status(&ask(&s, "GET /api/tor", &[], "")), 401);
    assert_eq!(status(&ask(&s, "GET /api/tor", &[&key(&s), "Sec-Fetch-Site: cross-site"], "")), 403);
    let mut long = connect(s.app);
    write!(long, "GET /api/tor HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{}\r\n\r\n", s.app, key(&s)).unwrap();
    let mut b = [0; 2048];
    assert!(long.read(&mut b).unwrap() > 0);
    // strangers fill the server, but only end each other
    let _silent: Vec<_> = (0..12).map(|_| connect(s.app)).collect();
    assert_eq!(status(&ask(&s, "GET /", &[], "")), 200);
    for _ in 0..20 {
        assert!(long.read(&mut b).unwrap() > 0);
    }
}
