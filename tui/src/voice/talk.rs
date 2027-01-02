//! `kestrel talk`: global-hotkey native microphone command for Hyprland (`bind = SUPER, V, exec, kestrel talk`).
//!
//! 1. Captures the currently focused window (`hyprctl activewindow -j`) as context before listening.
//! 2. Records from the default native mic (`cpal`), auto-stopping after ~1.4 s of silence following speech.
//! 3. Transcribes locally with the configured engine (`tinyasr-cli` or `whisper-cli`).
//! 4. Sends the command/prompt to the running `kestrel gui` over its private `0600` Unix socket.

use super::mic::{DefaultInput, Heard, Microphone};
use super::{wav, Tools};
use crate::json::{self, Val};
use crate::sanitize;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

const SPEECH_PEAK: f32 = 0.04;
const QUIET_END: Duration = Duration::from_millis(1400);
const WAIT_SPEECH: Duration = Duration::from_secs(8);
const MAX_RECORD: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(50);

const STOP_CMDS: &[&str] = &["stop", "cancel", "hold on", "wait", "abort", "never mind", "nevermind", "stop that", "stop it", "quit"];
const YES_CMDS: &[&str] = &["yes", "yeah", "yep", "approve", "allow", "go ahead", "okay", "ok", "confirm", "do it", "yes do it", "yeah do it", "yep do it", "proceed"];
const DONE_CMDS: &[&str] = &["done", "finished", "ready", "solved", "continue", "resume"];
const NO_CMDS: &[&str] = &["no", "nope", "deny", "decline", "reject", "cancel", "stop", "don't", "do not", "no cancel", "no stop"];

const LEAD_FILLERS: &[&str] = &["hold on", "can you", "could you", "okay", "ok", "hey", "hi", "yo", "please", "pls", "um", "uh", "ah", "well", "just", "actually", "wait", "kestrel"];
const TAIL_FILLERS: &[&str] = &["right now", "for now", "thank you", "please", "pls", "now", "that", "this", "everything", "thanks", "it"];

fn normalize(t: &str) -> String {
    let mut s = String::with_capacity(t.len());
    for c in t.chars() {
        if c.is_ascii_alphanumeric() || c == '\'' {
            s.push(c.to_ascii_lowercase());
        } else {
            s.push(' ');
        }
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn core(t: &str) -> String {
    let mut c = normalize(t);
    if c.split_whitespace().count() > 5 {
        return c;
    }
    loop {
        let before = c.clone();
        for f in LEAD_FILLERS {
            let p = format!("{} ", f);
            if let Some(rest) = c.strip_prefix(&p) {
                c = rest.to_string();
                break;
            }
        }
        if c == before {
            break;
        }
    }
    loop {
        let before = c.clone();
        let do_it = c.ends_with(" do it");
        for f in TAIL_FILLERS {
            if *f == "it" && do_it {
                continue;
            }
            let p = format!(" {}", f);
            if let Some(rest) = c.strip_suffix(&p) {
                c = rest.to_string();
                break;
            }
        }
        if c == before {
            break;
        }
    }
    c
}

fn matches_any(set: &[&str], text: &str) -> bool {
    let raw = normalize(text);
    if set.contains(&raw.as_str()) {
        return true;
    }
    raw.split_whitespace().count() <= 5 && set.contains(&core(text).as_str())
}

pub fn matches_stop(text: &str) -> bool {
    matches_any(STOP_CMDS, text)
}

pub fn matches_yes(text: &str) -> bool {
    matches_any(YES_CMDS, text)
}

pub fn matches_done(text: &str) -> bool {
    matches_any(DONE_CMDS, text)
}

pub fn matches_no(text: &str) -> bool {
    matches_any(NO_CMDS, text)
}

/// Mirror of `gui/page/app.js`'s `isRiskyConfirm`: voice `"yes"` is blocked on risky actions.
pub fn is_risky_confirm(text: &str) -> bool {
    let low = text.to_lowercase();
    const HEADERS: &[&str] = &[
        "may pay, delete, send or install",
        "goes into a terminal",
        "developer tools of the browser",
        "program from the internet",
        "send something from your laptop",
        "kestrel's own files",
        "passwords, keys or other private data",
        "scheduled tasks",
        "this terminal has reached the internet",
        "cannot show for sure what enter runs",
    ];
    if HEADERS.iter().any(|h| low.contains(h)) {
        return true;
    }
    const WORDS: &[&str] = &[
        "buy", "pay", "purchase", "order", "checkout", "delete", "erase", "remove", "uninstall", "install", "send", "publish", "transfer", "authorize", "donate", "subscribe", "f12", "bash", "pty_open", "pty_write", "pty_send",
    ];
    if low.contains("shift+del") || low.contains("shift + del") || low.contains("javascript:") || low.contains("about:config") {
        return true;
    }
    low.split(|c: char| !c.is_alphanumeric() && c != '_').any(|w| WORDS.contains(&w))
}

fn notify(body: &str) {
    let clean = sanitize::clean(body);
    let _ = Command::new("notify-send").args(["-t", "3500", "-a", "kestrel", "Kestrel", &clean]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
}

/// Capture the currently focused Hyprland window (ignoring Kestrel itself).
fn active_window_context() -> Option<String> {
    let out = Command::new("hyprctl").args(["activewindow", "-j"]).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let v = json::parse(std::str::from_utf8(&out.stdout).ok()?).ok()?;
    let class = sanitize::clean(v.get_str("class").unwrap_or(""));
    let title = sanitize::clean(v.get_str("title").unwrap_or(""));
    if class.is_empty() && title.is_empty() {
        return None;
    }
    let low_title = title.to_lowercase();
    if low_title.contains("kestrel") && !low_title.contains("cachyos-replica") {
        return None;
    }
    Some(format!("{} — \"{}\"", class, title.chars().take(120).collect::<String>()))
}

fn send_to_gui(text: &str, window: Option<&str>) -> Result<(bool, String, String), String> {
    let Some(sock) = crate::gui::control::socket_path() else {
        return Err("Cannot determine kestrel gui socket path.".into());
    };
    let mut stream = UnixStream::connect(&sock).map_err(|_| "kestrel gui is not running. Start it with: kestrel gui".to_string())?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(6)));
    let mut obj = BTreeMap::new();
    obj.insert("cmd".into(), Val::Str("voice".into()));
    obj.insert("text".into(), Val::Str(text.into()));
    if let Some(w) = window {
        obj.insert("window".into(), Val::Str(w.into()));
    }
    writeln!(stream, "{}", Val::Obj(obj).to_json()).map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).map_err(|e| e.to_string())?;
    let v = json::parse(line.trim()).map_err(|_| "Invalid reply from kestrel gui".to_string())?;
    Ok((v.get("ok").and_then(Val::as_bool).unwrap_or(false), v.get_str("status").unwrap_or("").to_string(), v.get_str("message").unwrap_or("").to_string()))
}

/// Entry point for `kestrel talk` (returns process exit code).
pub fn run(_args: &[String]) -> i32 {
    let tools = Tools::find();
    if let Err(e) = tools.ready() {
        eprintln!("kestrel talk: {}", e);
        notify(&e.to_string());
        return 1;
    }
    let window = active_window_context();
    let heard = Arc::new(Heard::default());
    let open = match DefaultInput.open(&heard) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("kestrel talk: {}", e);
            notify(&e);
            return 1;
        }
    };
    let rate = open.rate;
    notify("Listening… (pause to send)");
    let began = Instant::now();
    let mut speech_ticks = 0u32;
    let mut spoke = false;
    let mut quiet_at: Option<Instant> = None;

    loop {
        std::thread::sleep(POLL);
        if let Some(err) = heard.take_error() {
            drop(open);
            eprintln!("kestrel talk: {}", err);
            notify(&err);
            return 1;
        }
        let peak = heard.peak();
        if peak > SPEECH_PEAK {
            speech_ticks += 1;
            if speech_ticks >= 2 {
                spoke = true;
            }
            quiet_at = None;
        } else if spoke {
            let qa = *quiet_at.get_or_insert_with(Instant::now);
            if qa.elapsed() >= QUIET_END {
                break;
            }
        } else if began.elapsed() >= WAIT_SPEECH {
            drop(open);
            notify("Nothing was heard.");
            return 0;
        }
        if began.elapsed() >= MAX_RECORD {
            break;
        }
    }
    drop(open);
    let raw = heard.take_sound();
    let pcm = wav::from_rate(&raw, rate);
    let cancel = AtomicBool::new(false);
    let text = match tools.transcribe(&pcm, &cancel) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("kestrel talk: {}", e);
            notify(&e.to_string());
            return 1;
        }
    };
    println!("{}", text);
    match send_to_gui(&text, window.as_deref()) {
        Ok((ok, _st, msg)) => {
            notify(&msg);
            if ok { 0 } else { 1 }
        }
        Err(e) => {
            eprintln!("kestrel talk: {}", e);
            notify(&e);
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_commands_match_safely() {
        assert!(matches_stop("Okay, stop."));
        assert!(matches_stop("ok please stop now"));
        assert!(matches_stop("cancel that"));
        assert!(!matches_stop("stop the docker container"));
        assert!(matches_yes("yep do it"));
        assert!(matches_yes("okay go ahead"));
        assert!(!matches_yes("yes, do not"));
        assert!(matches_done("done!"));
        assert!(matches_done("okay finished"));
        assert!(matches_no("no cancel"));
        assert!(is_risky_confirm("This may pay, delete, send or install something."));
        assert!(!is_risky_confirm("Action paused: CAPTCHA / anti-bot check detected."));
    }
}
