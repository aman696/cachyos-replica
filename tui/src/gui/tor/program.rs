//! `bin/cachy-tor`: it makes the VM, runs the browser in it and deletes the VM when its input ends. JSON lines both ways.

use super::{address, lock, thread, Inner, Phase, State};
use crate::json::{self, Val};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

const LINE_MAX: u64 = 16 << 10;
const TICK: Duration = Duration::from_millis(50);
const TEXT_MAX: usize = 400;

extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}
const SIGKILL: i32 = 9;
const SIGTERM: i32 = 15;

/// The lines of the program. It ends with the program or with the receiver.
fn lines(out: impl Read + Send + 'static) -> std::io::Result<Receiver<String>> {
    let (tx, rx) = sync_channel(16);
    thread("gui-tor-out", move || {
        let mut out = BufReader::with_capacity(4096, out);
        loop {
            let mut line = Vec::new();
            match (&mut out).take(LINE_MAX).read_until(b'\n', &mut line) {
                Ok(n) if n > 0 && line.ends_with(b"\n") => {}
                _ => return, // the end, or a line that is too long
            }
            if tx.send(String::from_utf8_lossy(&line).into_owned()).is_err() {
                return;
            }
        }
    })?;
    Ok(rx)
}

/// True when it ended in time. It is no zombie then.
fn ended(child: &mut Child, time: Duration) -> bool {
    let until = Instant::now() + time;
    loop {
        match child.try_wait() {
            Ok(None) if Instant::now() < until => std::thread::sleep(TICK),
            Ok(None) => return false,
            _ => return true,
        }
    }
}

/// Its input has ended already. It needs the time to delete its VM.
fn finish(mut child: Child, time: Duration) {
    if ended(&mut child, time) {
        return;
    }
    let pid = child.id() as i32;
    unsafe { kill(pid, SIGTERM) };
    if !ended(&mut child, time) {
        // with all that it started in its group; what is left of the VM goes at its next start
        unsafe { kill(-pid, SIGKILL) };
        let _ = child.wait();
    }
}

fn command(inner: &Inner) -> Command {
    let mut c = Command::new(&inner.bin);
    // a group of its own: Ctrl-C in the terminal goes to kestrel, which then ends the VM in order
    c.stdout(Stdio::piped()).stderr(Stdio::null()).process_group(0);
    c
}

/// `cachy-tor check`. Returns why the window cannot be used, if the program says it.
pub fn check(inner: &Inner) -> Option<String> {
    {
        let mut s = lock(&inner.state);
        if s.checking || s.shut {
            return None;
        }
        s.checking = true;
    }
    let (ready, why) = ask(inner).unwrap_or((false, None));
    let mut s = lock(&inner.state);
    s.checking = false;
    s.changed |= s.ready != ready;
    s.ready = ready;
    inner.turned.notify_all();
    why
}

fn ask(inner: &Inner) -> Option<(bool, Option<String>)> {
    let mut child = command(inner).arg("check").stdin(Stdio::null()).spawn().ok()?;
    let out = child.stdout.take().and_then(|o| lines(o).ok());
    let until = Instant::now() + inner.times.check;
    while !ended(&mut child, TICK) {
        if Instant::now() >= until || lock(&inner.state).shut {
            finish(child, Duration::ZERO);
            return None;
        }
    }
    let passed = child.wait().is_ok_and(|s| s.success());
    let said = json::parse(&out?.recv_timeout(Duration::from_secs(1)).ok()?).ok()?;
    Some((passed && said.get("ready").and_then(Val::as_bool) == Some(true), said.get_str("why").map(short)))
}

fn short(text: &str) -> String {
    text.chars().take(TEXT_MAX).collect()
}

/// Gives the place of the one program free, however this ends.
struct Place<'a>(&'a Inner);

impl Drop for Place<'_> {
    fn drop(&mut self) {
        lock(&self.0.state).running = false;
        self.0.turned.notify_all();
    }
}

fn take_place(inner: &Inner, id: u64) -> Option<Place<'_>> {
    let mut s = lock(&inner.state);
    while s.running {
        s.of(id)?;
        s = inner.turned.wait(s).unwrap_or_else(|e| e.into_inner());
    }
    s.of(id)?;
    s.running = true;
    Some(Place(inner))
}

/// The life of one VM, on its own thread.
pub fn run(inner: &Inner, id: u64) {
    let Some(place) = take_place(inner, id) else { return };
    let was_ready = start(inner, id).is_some_and(|(child, out)| {
        let ready = follow(inner, id, &out);
        if let Some(s) = lock(&inner.state).of(id) {
            s.commands = None; // ends its input, if the user has not closed the window already
        }
        drop(out);
        finish(child, inner.times.stop);
        ready
    });
    // what is left on the screen of the page
    let mut told = true;
    {
        let mut s = lock(&inner.state);
        if let Some(now) = s.of(id) {
            now.over = true;
            now.socket = None;
            if now.phase != Phase::Error {
                told = false;
                now.phase = Phase::Error;
                now.text = if was_ready { "The Tor VM has ended." } else { "The Tor VM did not start." }.into();
            }
            s.changed = true;
        }
    }
    drop(place);
    if was_ready || lock(&inner.state).of(id).is_none() {
        return;
    }
    let why = check(inner);
    let mut s = lock(&inner.state);
    if let (false, Some(why), Some(now)) = (told, why, s.of(id)) {
        now.text = why;
        s.changed = true;
    }
}

fn start(inner: &Inner, id: u64) -> Option<(Child, Receiver<String>)> {
    let mut s = lock(&inner.state);
    let now = s.of(id)?;
    let mut c = command(inner);
    c.arg("run").args(["--size", &format!("{}x{}", now.size.0, now.size.1)]);
    // the settings can change until it is ready
    let first = (now.pictures, now.scripts);
    drop(s);
    c.args(first.0.then_some("--pictures")).args(first.1.then_some("--scripts"));
    let mut child = c.stdin(Stdio::piped()).spawn().ok()?;
    let (stdin, out) = (child.stdin.take(), child.stdout.take().and_then(|o| lines(o).ok()));
    let (tx, rx) = sync_channel::<String>(32);
    let write = move |mut stdin: ChildStdin| rx.into_iter().take_while(|l| stdin.write_all(l.as_bytes()).is_ok()).for_each(drop);
    let writes = stdin.is_some_and(|i| thread("gui-tor-in", move || write(i)).is_ok());
    let mut s = lock(&inner.state);
    match (out, s.of(id)) {
        (Some(out), Some(now)) if writes => {
            (now.commands, now.started_with) = (Some(tx), first);
            Some((child, out))
        }
        _ => {
            drop(s);
            drop(tx);
            finish(child, inner.times.stop);
            None
        }
    }
}

/// Until the user closes the window or the program ends. True: the browser was there.
fn follow(inner: &Inner, id: u64, out: &Receiver<String>) -> bool {
    let until = Instant::now() + inner.times.start;
    let mut ready = false;
    loop {
        let line = out.recv_timeout(TICK);
        let mut s = lock(&inner.state);
        let Some(now) = s.of(id) else { return ready };
        match line {
            Ok(line) => {
                let Ok(v) = json::parse(&line) else { continue };
                let ends = v.get_str("state") == Some("ended");
                ready |= take(&mut s, id, &v);
                inner.turned.notify_all();
                if ends {
                    return ready;
                }
            }
            Err(RecvTimeoutError::Disconnected) => return ready,
            Err(RecvTimeoutError::Timeout) if !ready && Instant::now() >= until => {
                (now.phase, now.text) = (Phase::Error, "The Tor VM took too long to start.".into());
                return false;
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

/// One line of the program. True: the VM is ready.
fn take(s: &mut State, id: u64, v: &Val) -> bool {
    let Some(now) = s.of(id) else { return false };
    let text = v.get_str("text").map(short);
    let mut ready = false;
    match v.get_str("state") {
        Some("starting") if now.socket.is_none() => now.text = text.unwrap_or_default(),
        Some("ready") => {
            let Some(socket) = v.get_str("socket").map(PathBuf::from).filter(|p| p.is_absolute()) else { return false };
            (now.phase, now.text, now.socket) = (Phase::Ready, String::new(), Some(socket));
            let (p, c) = now.started_with;
            let changed = ((p != now.pictures).then_some(now.pictures), (c != now.scripts).then_some(now.scripts));
            if let Err(e) = now.tell_all(changed.0, changed.1, true) {
                (now.phase, now.text) = (Phase::Error, e);
            }
            ready = true;
        }
        Some("open") if now.socket.is_some() => {
            // the address on the screen is always one that could be opened
            if let Some(url) = v.get_str("url").and_then(|u| address::check(u).ok()) {
                now.url = url;
            }
            (now.phase, now.text) = (Phase::Ready, String::new());
        }
        Some("error") => (now.phase, now.text) = (Phase::Error, text.filter(|t| !t.is_empty()).unwrap_or("The Tor VM has a problem.".into())),
        _ => return false,
    }
    s.changed = true;
    ready
}
