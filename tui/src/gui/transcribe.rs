//! `POST /api/transcribe`: a recording of the page as text. The page puts it into its input; it is never sent by itself.
//! It takes seconds, so it runs on the thread of the connection, one at a time, and ends when the page no longer waits for
//! it or when kestrel ends.

use super::api::{refuse, Refused};
use super::http::Request;
use crate::json::escape_str;
use crate::voice::{wav, Fail, Tools};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(50);

pub struct Transcriber {
    tools: Box<dyn Fn() -> Tools + Send + Sync>,
    running: AtomicBool,
    ending: AtomicBool,
}

impl Default for Transcriber {
    fn default() -> Self {
        Transcriber { tools: Box::new(Tools::find), running: AtomicBool::new(false), ending: AtomicBool::new(false) }
    }
}

/// The place of the only one that runs; free again when dropped.
struct Place<'a>(&'a AtomicBool);

impl Drop for Place<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

fn refused(why: Fail) -> Refused {
    let status = match why {
        Fail::Missing(_) => 409,
        Fail::TooLong => 413,
        Fail::NotWav(_) => 415,
        Fail::Nothing(_) => 422,
        Fail::Stopped => 503,
        Fail::Broken(_) => 500,
    };
    Refused(status, why.to_string())
}

impl Transcriber {
    /// `{"text": …}`
    pub fn answer(&self, r: &Request) -> Result<String, Refused> {
        let tools = (self.tools)();
        tools.ready().map_err(refused)?;
        let sound = wav::read(&r.body).map_err(refused)?;
        if self.running.swap(true, Ordering::SeqCst) {
            return refuse(409, "Another recording is still being read. Wait a moment.");
        }
        let place = Place(&self.running);
        let (cancel, done) = (AtomicBool::new(false), AtomicBool::new(false));
        let res = std::thread::scope(|s| {
            // no thread::spawn, which panics when there is no room
            let watch = std::thread::Builder::new().spawn_scoped(s, || {
                while !done.load(Ordering::SeqCst) {
                    if self.ending.load(Ordering::SeqCst) || r.gone() {
                        return cancel.store(true, Ordering::SeqCst);
                    }
                    std::thread::sleep(POLL);
                }
            });
            // what nobody can stop does not start
            let res = watch.map_err(|e| Fail::Broken(e.to_string())).and_then(|_| tools.transcribe(&sound, &cancel));
            done.store(true, Ordering::SeqCst);
            res
        });
        drop(place);
        res.map(|t| format!(r#"{{"text":{}}}"#, escape_str(&t))).map_err(refused)
    }

    /// kestrel ends: stops what runs and waits until the sound is removed.
    pub fn end(&self) {
        self.ending.store(true, Ordering::SeqCst);
        let until = Instant::now() + Duration::from_secs(5);
        while self.running.load(Ordering::SeqCst) && Instant::now() < until {
            std::thread::sleep(POLL);
        }
    }

    #[cfg(test)]
    pub fn with(tools: Tools) -> Self {
        Transcriber { tools: Box::new(move || tools.clone()), ..Self::default() }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::api::Api;
    use super::super::http::{Response, Server};
    use super::*;
    use crate::json::{self, Val};
    use crate::vision::testutil::Fakes;
    use crate::voice::testutil::{gone, installed, no_tools, speech, tools, HANGS};
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::sync::{mpsc, Arc};

    fn api(t: Tools) -> Api {
        let mut a = Api::new(mpsc::channel().0, Default::default());
        a.voice = Transcriber::with(t);
        a
    }
    fn post(a: &Api, body: Vec<u8>) -> (u16, Val) {
        read(&a.answer(&Request { method: "POST".into(), path: "/api/transcribe".into(), body, ..Request::default() }))
    }
    fn read(r: &Response) -> (u16, Val) {
        (r.status, json::parse(std::str::from_utf8(&r.body).unwrap()).unwrap())
    }
    fn wait(what: impl Fn() -> bool) {
        let until = Instant::now() + Duration::from_secs(10);
        while !what() {
            assert!(Instant::now() < until, "waited too long");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_recording_comes_back_as_text() {
        // nothing answers the calls of this Api: the loop is not needed, and is not held up
        let f = installed("gui", " Say \"hi\"\n to <b>Sam</b>.");
        let (status, v) = post(&api(tools(&f)), wav::bytes(&speech()));
        assert_eq!((status, v.get_str("text")), (200, Some("Say \"hi\" to <b>Sam</b>.")));
        assert!(gone(&f));
    }

    #[test]
    fn each_refusal_has_its_code() {
        let f = installed("gui-codes", "[BLANK_AUDIO]");
        let refusal = |a: &Api, body: Vec<u8>, status: u16, word: &str| {
            let (s, v) = post(a, body);
            assert!(s == status && v.get_str("error").unwrap().contains(word), "{} {:?}", s, v);
        };
        let good = wav::bytes(&speech());
        // the page sends silence to get this text, so it comes before any look at the sound
        for sound in [good.clone(), wav::bytes(&[0; 16_000])] {
            refusal(&api(no_tools()), sound.clone(), 409, "KESTREL_WHISPER_CLI");
            refusal(&api(no_tools()), sound, 409, "KESTREL_WHISPER_MODEL");
        }
        let a = api(tools(&f));
        refusal(&a, wav::bytes(&vec![900; 121 * 16_000]), 413, "120 seconds");
        refusal(&a, b"\x1a\x45\xdf\xa3 webm".to_vec(), 415, "WAV");
        refusal(&a, good[..good.len() - 2].to_vec(), 415, "header");
        refusal(&a, wav::bytes(&[0; 16_000]), 422, "Nothing was understood");
        refusal(&a, wav::bytes(&[900; 100]), 422, "too short");
        assert!(f.read("runs").is_empty());
        refusal(&a, good.clone(), 422, "Nothing was understood");
        refusal(&api(tools(&f.add("whisper-cli", "echo 'error: bad model' >&2; exit 1"))), good, 500, "bad model");
        let r = a.answer(&Request { method: "GET".into(), path: "/api/transcribe".into(), ..Request::default() });
        assert_eq!(r.status, 405);
    }

    #[test]
    fn one_at_a_time_and_the_end_of_kestrel_stops_it() {
        let f = Fakes::new("voice-gui-one").add("whisper-cli", HANGS);
        let a = api(tools(&f));
        std::thread::scope(|s| {
            let first = s.spawn(|| post(&a, wav::bytes(&speech())));
            wait(|| !f.read("dir").is_empty());
            let (status, v) = post(&a, wav::bytes(&speech()));
            assert!(status == 409 && v.get_str("error").unwrap().contains("Another recording"), "{:?}", v);
            assert!(!gone(&f));
            a.voice.end();
            assert!(gone(&f), "removed before kestrel goes on to end");
            assert_eq!(first.join().unwrap().0, 503);
        });
        assert!(!a.voice.running.load(Ordering::SeqCst));
    }

    /// The headers of a request, and a body behind them.
    fn send(s: &Server, kind: &str, more: &str, body: &[u8]) -> TcpStream {
        let mut c = TcpStream::connect(("127.0.0.1", s.app)).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        write!(c, "POST /api/transcribe HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: {}\r\nContent-Length: {}\r\n{}\r\n", s.app, kind, body.len(), more).unwrap();
        let _ = c.write_all(body); // it may be refused before
        c
    }
    fn answer(mut c: TcpStream) -> String {
        let mut t = Vec::new();
        let _ = c.read_to_end(&mut t);
        String::from_utf8_lossy(&t).into_owned()
    }

    #[test]
    fn over_tcp_only_with_all_checks_and_only_as_long_as_somebody_waits() {
        let f = installed("gui-tcp", "Hello.");
        let a = Arc::new(api(tools(&f)));
        let handler = a.clone();
        let s = Server::start(Arc::new(move |r| handler.answer(&r)), Arc::new(|_| Response::default()), Arc::new(String::new)).unwrap();
        let origin = format!("Origin: http://127.0.0.1:{}\r\n", s.app);
        let key = format!("X-Kestrel-Key: {}\r\n", s.key);
        let all = format!("{}{}Sec-Fetch-Site: same-origin\r\n", origin, key);
        let good = wav::bytes(&speech());
        let status = |kind: &str, more: &str, body: &[u8]| answer(send(&s, kind, more, body)).split(' ').nth(1).unwrap().to_string();
        for (more, code) in [
            (origin.clone(), "401"), (format!("{}X-Kestrel-Key: {}\r\n", origin, "0".repeat(64)), "401"), (key.clone(), "403"),
            (format!("{}Origin: http://evil.example\r\n", key), "403"), (format!("{}{}Sec-Fetch-Site: cross-site\r\n", origin, key), "403"),
        ] {
            assert_eq!(status("audio/wav", &more, &good), code, "{}", more);
        }
        for kind in ["application/octet-stream", "application/json", "audio/webm", "text/plain"] {
            assert_eq!(status(kind, &all, &good), "415", "{}", kind);
        }
        // told by the header alone
        assert_eq!(status("audio/wav", &all, &vec![0; wav::FILE_MAX + 1]), "413");
        assert!(f.read("runs").is_empty());
        let t = answer(send(&s, "audio/wav", &all, &good));
        assert!(t.starts_with("HTTP/1.1 200 ") && t.ends_with(r#"{"text":"Hello."}"#), "{}", t);
        assert_eq!(f.read("runs"), "x\n");
        // the page goes away
        let f = f.add("whisper-cli", HANGS);
        std::fs::remove_file(f.0.join("dir")).unwrap();
        let c = send(&s, "audio/wav", &all, &good);
        wait(|| !f.read("dir").is_empty());
        std::thread::sleep(POLL * 4);
        assert!(!gone(&f), "it goes on while the page waits");
        drop(c);
        wait(|| gone(&f) && !a.voice.running.load(Ordering::SeqCst));
    }
}
