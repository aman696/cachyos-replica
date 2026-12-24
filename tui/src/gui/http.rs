//! The two servers of `kestrel gui`, both on 127.0.0.1: the app (key needed) and the preview of what Qwen made (its own origin).
//!
//! Whoever passes the checks here can run commands, so everything unusual is refused. One request per connection.
//! No panics: a release build would end kestrel.

mod events;
mod keys;
pub use keys::random;
mod read;
#[cfg(test)]
mod tests;
mod write;

use crate::json::{self, Val};
use crate::voice::wav;
use read::{Fail, Head, Wire};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const JSON_MAX: usize = 1 << 20;
const UPLOAD_MAX: usize = 20 << 20;
/// At the same time, for the memory.
const UPLOADS: usize = 2;
/// Nobody without the key gets to send more than this.
const LOGIN_MAX: usize = 4 << 10;
/// Only address space: a thread uses the few KB that it touches. Room for the handlers (Markdown, SQLite).
const REQUEST_STACK: usize = 512 << 10;
const ACCEPT_STACK: usize = 128 << 10;

#[derive(Debug, Default)]
pub struct Request {
    pub method: String,
    /// Without the query, still percent-encoded only where decoding failed.
    pub path: String,
    pub query: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// The connection, for what takes long.
    pub client: Option<TcpStream>,
}

impl Request {
    /// The page does not wait for the answer any more.
    pub fn gone(&self) -> bool {
        self.client.as_ref().is_some_and(closed)
    }

    pub fn arg(&self, key: &str) -> &str {
        self.query.iter().find(|(k, _)| k == key).map_or("", |(_, v)| v)
    }
}

#[derive(Debug, Default)]
pub struct Response {
    pub status: u16,
    pub kind: String,
    /// More headers, besides those that every answer has.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// Writes the rest of a long answer itself, piece by piece, instead of `body`.
    pub stream: Option<Stream>,
}

pub struct Stream(pub Box<dyn FnOnce(&Pipe) + Send>);

impl std::fmt::Debug for Stream {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Stream")
    }
}

/// The connection of a `Stream`.
pub struct Pipe<'a> {
    stream: &'a TcpStream,
    time: Duration,
}

impl Pipe<'_> {
    pub fn send(&self, bytes: &[u8]) -> std::io::Result<()> {
        write::send(self.stream, bytes, self.time)
    }

    /// The page has closed it. A browser sends nothing more on it.
    pub fn gone(&self) -> bool {
        closed(self.stream)
    }

    /// To end it from another thread.
    pub fn other_end(&self) -> std::io::Result<TcpStream> {
        self.stream.try_clone()
    }
}

fn closed(stream: &TcpStream) -> bool {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1)));
    match stream.peek(&mut [0]) {
        Ok(n) => n == 0,
        Err(e) => !matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted),
    }
}

/// Runs on the thread of the connection, after all checks.
pub type Handler = Arc<dyn Fn(Request) -> Response + Send + Sync>;
/// Makes the first message of an event stream.
type First = Arc<dyn Fn() -> String + Send + Sync>;

/// Times and counts; the tests use smaller ones.
#[derive(Clone, Copy)]
struct Limits {
    /// For the whole request, however slowly it comes.
    request: Duration,
    /// For each 64 KB of an answer.
    send: Duration,
    /// Between two signs of life on an event stream.
    hi: Duration,
    code: Duration,
    /// Per server, so that a preview cannot use up those of the app.
    connections: usize,
    /// Event streams among them. One more ends the oldest.
    streams: usize,
    /// Messages that wait for one reader, and their bytes.
    queue: usize,
    queue_bytes: usize,
}

const LIMITS: Limits = Limits {
    request: Duration::from_secs(10),
    send: Duration::from_secs(30),
    hi: Duration::from_secs(15),
    code: Duration::from_secs(120),
    connections: 64,
    streams: 16,
    queue: 256,
    queue_bytes: 4 << 20,
};

pub struct Server {
    pub app: u16,
    pub preview: u16,
    #[cfg(test)]
    pub key: String,
    shared: Arc<Shared>,
    _stop: Stop,
}

struct Shared {
    limits: Limits,
    key: String,
    codes: Mutex<keys::Codes>,
    hub: events::Hub,
    uploads: Arc<AtomicUsize>,
    stop: AtomicBool,
}

impl Server {
    /// `api` gets the `/api/*` requests except login and events, `preview` those of the preview server (HEAD comes as GET).
    /// `first` makes the first message of a new event stream. The stream is registered just before, so every push from then
    /// on follows the first message. No lock is held meanwhile: `first` may wait for a thread that pushes.
    pub fn start(api: Handler, preview: Handler, first: Arc<dyn Fn() -> String + Send + Sync>) -> std::io::Result<Server> {
        Self::start_with(api, preview, first, LIMITS)
    }

    fn start_with(api: Handler, preview: Handler, first: First, limits: Limits) -> std::io::Result<Server> {
        let key = random()?;
        let any = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
        let (app_socket, preview_socket) = (TcpListener::bind(any)?, TcpListener::bind(any)?);
        let (app, view) = (app_socket.local_addr()?.port(), preview_socket.local_addr()?.port());
        let shared = Arc::new(Shared {
            limits,
            key: key.clone(),
            codes: Mutex::new(keys::Codes::new(limits.code)),
            hub: events::Hub::default(),
            uploads: Arc::default(),
            stop: AtomicBool::new(false),
        });
        // Made first: if the second thread does not start, it ends the first.
        let stop = Stop { shared: shared.clone(), ports: [app, view] };
        let app_side = write::Side::app(app, view);
        let s = shared.clone();
        listen("gui-app", app_socket, shared.clone(), move |stream, guest| serve_app(&s, &app_side, stream, guest, &api, &first))?;
        let view_side = write::Side::preview(view);
        listen("gui-preview", preview_socket, shared.clone(), move |stream, guest| serve_preview(&view_side, stream, guest, &preview, &limits))?;
        Ok(Server {
            app,
            preview: view,
            #[cfg(test)]
            key,
            shared,
            _stop: stop,
        })
    }

    /// The address with a new one-time code. The key itself is never shown: an opened address stays in the browser's history.
    pub fn login_url(&self) -> std::io::Result<String> {
        let code = lock(&self.shared.codes).create(Instant::now())?;
        Ok(format!("http://127.0.0.1:{}/#c={code}", self.app))
    }

    /// One JSON message to all event streams. A slow or dead reader is dropped and never blocks this.
    pub fn push(&self, json: &str) {
        self.shared.hub.push(json, self.shared.limits.queue_bytes);
    }

    /// How many pages listen now. A closed page can count for up to 30 s more.
    #[cfg(test)]
    pub fn readers(&self) -> usize {
        self.shared.hub.len()
    }
}

/// Ends the threads with the `Server`. Waits a moment, so that the last message still gets out.
struct Stop {
    shared: Arc<Shared>,
    ports: [u16; 2],
}

impl Drop for Stop {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.hub.close(Duration::from_millis(500));
        for port in self.ports {
            // Wakes `accept`.
            let _ = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), Duration::from_millis(200));
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One of a limited number of places, free again when dropped.
struct Slot(Arc<AtomicUsize>);

impl Slot {
    fn take(used: &Arc<AtomicUsize>, max: usize) -> Option<Slot> {
        let slot = Slot(used.clone());
        // Too many: `slot` goes and gives the place back.
        (used.fetch_add(1, Ordering::SeqCst) < max).then_some(slot)
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Connections that have not passed the checks yet. Any website can open many to 127.0.0.1 and leave them silent; they must
/// not keep the user from pressing "Stop".
#[derive(Default)]
struct Waiting(Mutex<Vec<(u64, TcpStream)>>);

impl Waiting {
    /// None: out of file descriptors.
    fn join(self: &Arc<Self>, id: u64, stream: &TcpStream) -> Option<Guest> {
        lock(&self.0).push((id, stream.try_clone().ok()?));
        Some(Guest(self.clone(), id))
    }

    /// Makes room. False: all have passed.
    fn end_oldest(&self) -> bool {
        let mut w = lock(&self.0);
        if w.is_empty() {
            return false;
        }
        // Its thread wakes up and ends. An error means that the other side was quicker.
        let _ = w.remove(0).1.shutdown(std::net::Shutdown::Both);
        true
    }
}

/// One of them, until it is dropped or `passed`.
struct Guest(Arc<Waiting>, u64);

impl Guest {
    fn passed(&self) {
        lock(&self.0 .0).retain(|w| w.0 != self.1);
    }
}

impl Drop for Guest {
    fn drop(&mut self) {
        self.passed();
    }
}

/// `Builder`, because `thread::spawn` panics when no thread can be made.
fn thread(name: &str, stack: usize, run: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    std::thread::Builder::new().name(name.into()).stack_size(stack).spawn(run).map(|_| ())
}

fn listen(name: &str, socket: TcpListener, shared: Arc<Shared>, serve: impl Fn(&TcpStream, &Guest) + Send + Sync + 'static) -> std::io::Result<()> {
    let serve = Arc::new(serve);
    let used = Arc::new(AtomicUsize::new(0));
    let waiting = Arc::new(Waiting::default());
    let mut id = 0;
    thread(name, ACCEPT_STACK, move || loop {
        let next = socket.accept();
        if shared.stop.load(Ordering::SeqCst) {
            return;
        }
        let Ok((stream, _)) = next else {
            // Out of file descriptors, most likely.
            std::thread::sleep(Duration::from_millis(50));
            continue;
        };
        let place = || Slot::take(&used, shared.limits.connections);
        // The one that is ended needs a moment to give its place back.
        let soon = || (0..100).find_map(|_| {
            std::thread::sleep(Duration::from_millis(1));
            place()
        });
        let Some(slot) = place().or_else(|| if waiting.end_oldest() { soon() } else { None }) else {
            write::busy(&stream);
            continue;
        };
        id += 1;
        let Some(guest) = waiting.join(id, &stream) else { continue };
        let serve = serve.clone();
        // If no thread can be made, this closes the connection.
        let _ = thread("gui-request", REQUEST_STACK, move || {
            let _slot = slot;
            let _ = stream.set_nodelay(true);
            serve(&stream, &guest);
        });
    })
}

/// What a checked request of the app server gets.
enum Out {
    Answer(Response),
    Events,
}

fn serve_app(s: &Shared, side: &write::Side, stream: &TcpStream, guest: &Guest, api: &Handler, first: &First) {
    let mut wire = Wire::new(stream, s.limits.request);
    let mut response = match app_request(s, side, &mut wire, guest, api) {
        Ok(Out::Answer(r)) => r,
        Ok(Out::Events) => {
            if s.hub.serve(stream, side, &**first, &s.limits) {
                return;
            }
            side.refusal(503, "kestrel is ending")
        }
        Err(Fail::No(status, text)) => side.refusal(status, text),
        Err(Fail::Gone) => return,
    };
    if let Some(Stream(run)) = response.stream.take() {
        if write::send(stream, side.head(&response, None).as_bytes(), s.limits.send).is_ok() {
            run(&Pipe { stream, time: s.limits.send });
        }
        return;
    }
    side.answer(stream, &response, wire.head_only, s.limits.send);
    wire.drain();
}

fn app_request(s: &Shared, side: &write::Side, wire: &mut Wire, guest: &Guest, api: &Handler) -> Result<Out, Fail> {
    const METHOD: Fail = Fail::No(405, "method not allowed");
    let head = wire.head()?;
    check_host(&head, side)?;
    // Another website in the same browser can send requests here, but it cannot lie in these two headers.
    let origin = head.one("origin");
    if origin.is_some_and(|o| o != side.origin) {
        return Err(Fail::No(403, "wrong origin"));
    }
    // Going to the page itself is fine from anywhere (the browser starts at a file): it holds no secret and cannot be framed.
    let arrives = head.method == "GET" && head.path == "/" && head.one("sec-fetch-mode") == Some("navigate") && head.one("sec-fetch-dest") == Some("document");
    if !arrives && head.one("sec-fetch-site").is_some_and(|site| site != "same-origin" && site != "none") {
        return Err(Fail::No(403, "request from another site"));
    }
    let post = match head.method.as_str() {
        "GET" => false,
        "POST" => true,
        _ => return Err(METHOD),
    };
    if !head.path.starts_with("/api/") {
        return if post { Err(METHOD) } else { page(&head.path).map(Out::Answer) };
    }
    let mut upload = false;
    let sound = head.path == "/api/transcribe";
    if post {
        if origin.is_none() {
            return Err(Fail::No(403, "Origin is missing"));
        }
        let kind = head.one("content-type").unwrap_or("").split(';').next().unwrap_or("").trim();
        upload = kind.eq_ignore_ascii_case("application/octet-stream");
        if sound {
            if !kind.eq_ignore_ascii_case("audio/wav") {
                return Err(Fail::No(415, "Content-Type must be audio/wav"));
            }
        } else if !upload && !kind.eq_ignore_ascii_case("application/json") {
            return Err(Fail::No(415, "Content-Type must be application/json or application/octet-stream"));
        }
    }
    if head.path == "/api/login" {
        if !post {
            return Err(METHOD);
        }
        let body = wire.body(&head, LOGIN_MAX)?;
        return login(s, &body).map(Out::Answer);
    }
    // Before the body, so that strangers cannot fill the memory.
    if !head.one("x-kestrel-key").is_some_and(|k| keys::same(k, &s.key)) {
        return Err(Fail::No(401, "the key is missing or wrong: open the address that kestrel printed in the terminal"));
    }
    guest.passed();
    if head.path == "/api/events" {
        return if post { Err(METHOD) } else { Ok(Out::Events) };
    }
    let (mut max, mut _slot) = (JSON_MAX, None);
    if upload && head.path == "/api/upload" {
        max = UPLOAD_MAX;
        _slot = Some(Slot::take(&s.uploads, UPLOADS).ok_or(Fail::No(503, "other uploads are still running, try again in a moment"))?);
    }
    let mut client = None;
    if sound {
        max = wav::FILE_MAX;
        client = wire.stream.try_clone().ok();
    }
    let body = if post { wire.body(&head, max)? } else { Vec::new() };
    Ok(Out::Answer(api(Request { method: head.method, path: head.path, query: head.query, body, client })))
}

fn check_host(head: &Head, side: &write::Side) -> Result<(), Fail> {
    // DNS rebinding: the name of a website that points to 127.0.0.1.
    if head.one("host") == Some(side.host.as_str()) {
        Ok(())
    } else {
        Err(Fail::No(421, "wrong Host"))
    }
}

fn page(path: &str) -> Result<Response, Fail> {
    let (kind, text) = match path {
        "/" => ("text/html; charset=utf-8", include_str!("page/index.html")),
        "/app.js" => ("text/javascript; charset=utf-8", include_str!("page/app.js")),
        "/screen.js" => ("text/javascript; charset=utf-8", include_str!("page/screen.js")),
        "/voice.js" => ("text/javascript; charset=utf-8", include_str!("page/voice.js")),
        "/terminal.js" => ("text/javascript; charset=utf-8", include_str!("page/terminal.js")),
        "/style.css" => ("text/css; charset=utf-8", include_str!("page/style.css")),
        "/icon.svg" => ("image/svg+xml", include_str!("page/icon.svg")),
        "/favicon.ico" => return Ok(Response { status: 204, ..Response::default() }),
        _ => return Err(Fail::No(404, "not found")),
    };
    Ok(Response { status: 200, kind: kind.into(), body: text.into(), ..Response::default() })
}

/// The one-time code for the key.
fn login(s: &Shared, body: &[u8]) -> Result<Response, Fail> {
    let sent = std::str::from_utf8(body).ok().and_then(|t| json::parse(t).ok());
    let Some(code) = sent.as_ref().and_then(|v| v.get_str("code")) else {
        return Err(Fail::No(400, "no code in the request"));
    };
    if !lock(&s.codes).redeem(code, Instant::now()) {
        return Err(Fail::No(403, "this link was used before or is too old: open the address that kestrel printed in the terminal"));
    }
    let key = Val::Obj([("key".to_string(), Val::Str(s.key.clone()))].into());
    Ok(Response { status: 200, kind: "application/json".into(), body: key.to_json().into(), ..Response::default() })
}

fn serve_preview(side: &write::Side, stream: &TcpStream, guest: &Guest, preview: &Handler, limits: &Limits) {
    let mut wire = Wire::new(stream, limits.request);
    let response = match preview_request(side, &mut wire, guest, preview) {
        Ok(r) => r,
        Err(Fail::No(status, text)) => side.refusal(status, text),
        Err(Fail::Gone) => return,
    };
    side.answer(stream, &response, wire.head_only, limits.send);
    wire.drain();
}

fn preview_request(side: &write::Side, wire: &mut Wire, guest: &Guest, preview: &Handler) -> Result<Response, Fail> {
    let head = wire.head()?;
    check_host(&head, side)?;
    if head.method != "GET" && head.method != "HEAD" {
        return Err(Fail::No(405, "method not allowed"));
    }
    // As a tab of its own a preview could go to any address; the policy that prevents it belongs to the frame in the app.
    if head.one("sec-fetch-dest") == Some("document") {
        return Err(Fail::No(403, "this is shown in the kestrel window only"));
    }
    guest.passed();
    let range = head.one("range").map(str::to_string);
    let r = preview(Request { method: "GET".into(), path: head.path, query: head.query, ..Request::default() });
    Ok(write::part(r, range.as_deref()))
}
