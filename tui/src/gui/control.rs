//! Private Unix-domain control socket for `kestrel gui`, so a global hotkey (`kestrel talk`) can talk to the
//! running GUI from any window without switching tabs or exposing API keys over TCP.
//!
//! Socket path: `$XDG_RUNTIME_DIR/kestrel-gui.sock` (fallback `$XDG_CACHE_HOME/kestrel/gui.sock`), mode `0600`.

use super::api::{Ask, Call, Told};
use super::Desk;
use crate::json::{self, Val};
use crate::voice::talk;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

pub fn socket_path() -> Option<PathBuf> {
    if let Some(rt) = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(rt).join("kestrel-gui.sock"));
    }
    if let Some(cache) = std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(cache).join("kestrel/gui.sock"));
    }
    std::env::var_os("HOME").filter(|v| !v.is_empty()).map(|h| PathBuf::from(h).join(".cache/kestrel/gui.sock"))
}

pub(super) struct Control {
    path: PathBuf,
}

impl Drop for Control {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Control {
    pub(super) fn start(tx: Sender<Call>, desk: Arc<Mutex<Desk>>, stop: Arc<AtomicBool>) -> Option<Self> {
        if cfg!(test) {
            return None;
        }
        let path = socket_path()?;
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).ok()?;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        let _ = listener.set_nonblocking(true);
        let p = path.clone();
        let _ = thread::Builder::new().name("gui-control".into()).spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                        handle(stream, &tx, &desk);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(50)),
                    Err(_) => break,
                }
            }
            let _ = std::fs::remove_file(&p);
        });
        Some(Control { path })
    }
}

fn reply_json(stream: &mut UnixStream, ok: bool, status: &str, message: &str) {
    let mut m = BTreeMap::new();
    m.insert("ok".into(), Val::Bool(ok));
    m.insert("status".into(), Val::Str(status.into()));
    m.insert("message".into(), Val::Str(message.into()));
    let _ = writeln!(stream, "{}", Val::Obj(m).to_json());
}

fn send_ask(tx: &Sender<Call>, ask: Ask) -> Result<Told, String> {
    let (rtx, rrx) = mpsc::channel();
    tx.send(Call { ask, reply: rtx, until: Instant::now() + Duration::from_secs(5) }).map_err(|_| "kestrel gui is closing".to_string())?;
    rrx.recv_timeout(Duration::from_secs(5)).map_err(|_| "kestrel gui did not answer".to_string())?.map_err(|e| e.1)
}

fn handle(mut stream: UnixStream, tx: &Sender<Call>, desk: &Arc<Mutex<Desk>>) {
    let mut line = String::new();
    if BufReader::new(&stream).read_line(&mut line).is_err() {
        return;
    }
    let Ok(val) = json::parse(line.trim()) else {
        return reply_json(&mut stream, false, "bad_json", "Invalid JSON command.");
    };
    let cmd = val.get_str("cmd").unwrap_or("");
    let text = val.get_str("text").unwrap_or("").trim().to_string();
    let window_ctx = val.get_str("window").map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);

    match cmd {
        "status" => {
            let (busy, has_confirm) = {
                let d = super::lock(desk);
                (d.app.busy, d.app.question().is_some())
            };
            let msg = format!("busy={},confirm={}", busy, has_confirm);
            reply_json(&mut stream, true, "ok", &msg);
        }
        "stop" => match send_ask(tx, Ask::Stop) {
            Ok(_) => {
                crate::voice::tts::speak_async("Stopped.");
                reply_json(&mut stream, true, "stopped", "Stopped.");
            }
            Err(e) => reply_json(&mut stream, false, "error", &e),
        },
        "voice" => {
            if text.is_empty() {
                return reply_json(&mut stream, false, "empty", "Nothing was said.");
            }
            let (busy, confirm) = {
                let d = super::lock(desk);
                (d.app.busy, d.app.question().map(|(id, q)| (id, q.to_string())))
            };
            if let Some((id, q)) = confirm {
                let handoff = q.starts_with("Action paused:");
                if talk::matches_no(&text) {
                    return match send_ask(tx, Ask::Confirm { id, yes: false }) {
                        Ok(_) => {
                            crate::voice::tts::speak_async("Denied.");
                            reply_json(&mut stream, true, "denied", "Denied.");
                        }
                        Err(e) => reply_json(&mut stream, false, "error", &e),
                    };
                }
                if talk::matches_yes(&text) || (handoff && talk::matches_done(&text)) {
                    if !handoff && talk::is_risky_confirm(&q) {
                        crate::voice::tts::speak_async("Risky action — please confirm on screen.");
                        return reply_json(&mut stream, false, "refused_risky", "This action looks risky — please confirm it on screen.");
                    }
                    return match send_ask(tx, Ask::Confirm { id, yes: true }) {
                        Ok(_) => {
                            crate::voice::tts::speak_async(if handoff { "Resuming." } else { "Approved." });
                            reply_json(&mut stream, true, "approved", if handoff { "Resuming." } else { "Approved." });
                        }
                        Err(e) => reply_json(&mut stream, false, "error", &e),
                    };
                }
            }
            if busy && talk::matches_stop(&text) {
                return match send_ask(tx, Ask::Stop) {
                    Ok(_) => {
                        crate::voice::tts::speak_async("Stopped.");
                        reply_json(&mut stream, true, "stopped", "Stopped.");
                    }
                    Err(e) => reply_json(&mut stream, false, "error", &e),
                };
            }
            let full = match window_ctx {
                Some(w) => format!("{}\n\n[Active window when user spoke: {}]", text, w),
                None => text.clone(),
            };
            match send_ask(tx, Ask::Send(full)) {
                Ok(_) => {
                    let st = if busy { "queued" } else { "sent" };
                    let msg = if busy { format!("Queued: {}", text) } else { format!("Sent: {}", text) };
                    crate::voice::tts::speak_async(if busy { "Queued." } else { "Sent." });
                    reply_json(&mut stream, true, st, &msg);
                }
                Err(e) => reply_json(&mut stream, false, "error", &e),
            }
        }
        _ => reply_json(&mut stream, false, "unknown_cmd", "Unknown control command."),
    }
}
