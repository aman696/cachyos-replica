//! Window focus on Hyprland for computer use:
//! - When computer use opens or acts on a browser window, make it fullscreen (internal fullscreen `2`, client `0`, so the
//!   browser fills the screen while keeping its tabs and address bar visible).
//! - When a permission prompt is shown, bring kestrel's window on top of everything (exit fullscreen on any covering window
//!   sharing kestrel's workspace, focus kestrel, and raise it if floating).
//! - When a turn that used a browser ends (or fails / is stopped), navigate back to kestrel's window.
//!
//! Only validated hex addresses (`0x...`) and fixed constants are passed to `hyprctl dispatch`: window titles and app ids
//! never reach the dispatcher. Never touches kestrel's own window (even when `kestrel gui` runs inside a browser).

use crate::json::{self, Val};
use crate::vision::service::{run_on_desktop, Job};
use crate::vision::GIB;
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(5);

/// Matches actual web browsers by Hyprland class / AT-SPI app id (not mail/chat apps, not `zenity`, not empty).
pub fn is_browser(id: &str) -> bool {
    const PARTS: [&str; 9] = ["firefox", "chrom", "brave", "librewolf", "vivaldi", "epiphany", "waterfox", "floorp", "thorium"];
    const WORDS: [&str; 16] = [
        "zen", "edge", "opera", "falkon", "qutebrowser", "konqueror", "midori", "palemoon", "icecat", "seamonkey", "netsurf", "nyxt", "luakit", "ladybird",
        "helium", "browser",
    ];
    let low = id.to_lowercase();
    low.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).any(|w| WORDS.contains(&w) || PARTS.iter().any(|p| w.contains(p)))
}

pub(super) fn parse_addr(s: &str) -> Option<u64> {
    let hex = s.trim().strip_prefix("0x").or_else(|| s.trim().strip_prefix("0X"))?;
    u64::from_str_radix(hex, 16).ok().filter(|n| *n != 0)
}

fn fmt_addr(addr: u64) -> String {
    format!("0x{:x}", addr)
}

pub(super) fn num_i64(v: &Val, k: &str) -> Option<i64> {
    v.get(k).and_then(Val::as_f64).filter(|n| n.is_finite()).map(|n| n.round() as i64)
}

pub(super) fn matches_owner(c: &Val, app: &str, pid: Option<u64>) -> bool {
    let class_ok = app.is_empty() || ["class", "initialClass"].iter().any(|k| crate::mcp::tools::clip(c.get_str(k).unwrap_or(""), 80) == app);
    class_ok && pid.is_none_or(|p| c.get("pid").and_then(Val::as_u64) == Some(p))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Client {
    addr: u64,
    class: String,
    initial_class: String,
    pid: Option<u64>,
    workspace: i64,
    floating: bool,
    fullscreen: i64,
}

impl Client {
    fn from_val(v: &Val) -> Option<Client> {
        let addr = parse_addr(v.get_str("address")?)?;
        let workspace = v.get("workspace").and_then(|w| num_i64(w, "id"))?;
        Some(Client {
            addr,
            class: v.get_str("class").unwrap_or("").to_string(),
            initial_class: v.get_str("initialClass").unwrap_or("").to_string(),
            pid: v.get("pid").and_then(Val::as_u64),
            workspace,
            floating: v.get("floating").and_then(Val::as_bool).unwrap_or(false),
            fullscreen: num_i64(v, "fullscreen").unwrap_or(0),
        })
    }

    fn matches_owner(&self, app: &str, pid: Option<u64>) -> bool {
        let class_ok = app.is_empty() || self.class == app || self.initial_class == app;
        class_ok && pid.is_none_or(|p| self.pid == Some(p))
    }
}

#[derive(Clone)]
pub(super) struct Hypr {
    prog: PathBuf,
}

impl Hypr {
    /// None unless running under Hyprland with `hyprctl` available. In tests, only looks inside `KESTREL_TEST_DIR/bin`.
    pub(super) fn find() -> Option<Hypr> {
        std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").filter(|v| !v.is_empty())?;
        let path: OsString = if cfg!(test) {
            PathBuf::from(std::env::var_os("KESTREL_TEST_DIR")?).join("bin").into()
        } else {
            std::env::var_os("PATH")?
        };
        let prog = crate::mcp::on_path_in(&path, "hyprctl")?;
        Some(Hypr { prog })
    }

    fn json(&self, what: &str, cancel: &AtomicBool) -> Option<Val> {
        let job = Job { prog: &self.prog, args: vec!["-j".into(), what.into()], limit: TIMEOUT, mem: GIB };
        let out = run_on_desktop(&job, cancel).ok().filter(|o| o.ok)?;
        json::parse(&out.out).ok()
    }

    fn dispatch(&self, args: &[&str], cancel: &AtomicBool) -> bool {
        let mut full = Vec::with_capacity(args.len() + 1);
        full.push(OsString::from("dispatch"));
        full.extend(args.iter().map(OsString::from));
        let job = Job { prog: &self.prog, args: full, limit: TIMEOUT, mem: GIB };
        run_on_desktop(&job, cancel).is_ok_and(|o| o.ok)
    }

    fn active_addr(&self, cancel: &AtomicBool) -> Option<u64> {
        let v = self.json("activewindow", cancel)?;
        parse_addr(v.get_str("address")?)
    }

    fn clients(&self, cancel: &AtomicBool) -> Option<Vec<Client>> {
        let v = self.json("clients", cancel)?;
        Some(v.as_arr()?.iter().filter_map(Client::from_val).collect())
    }

    fn focus_addr(&self, addr: u64, cancel: &AtomicBool) -> bool {
        let target = format!("address:{}", fmt_addr(addr));
        self.dispatch(&["focuswindow", &target], cancel)
    }

    fn set_fullscreen(&self, addr: u64, internal: i64, client: i64, cancel: &AtomicBool) -> bool {
        let (i, c) = (internal.to_string(), client.to_string());
        self.focus_addr(addr, cancel) && self.dispatch(&["fullscreenstate", &i, &c], cancel)
    }

    fn raise_floating(&self, addr: u64, cancel: &AtomicBool) -> bool {
        let target = format!("top,address:{}", fmt_addr(addr));
        self.dispatch(&["alterzorder", &target], cancel)
    }
}

fn find_client<'a>(clients: &'a [Client], id: u64, app: &str, pid: Option<u64>) -> Option<&'a Client> {
    if let Some(c) = clients.iter().find(|c| c.addr == id && c.matches_owner(app, pid)) {
        return Some(c);
    }
    // Fallback if window_id does not equal the Hyprland address, only when owner uniquely identifies one window.
    if pid.is_some() {
        let mut matches = clients.iter().filter(|c| c.matches_owner(app, pid));
        let first = matches.next()?;
        if matches.next().is_none() {
            return Some(first);
        }
    }
    None
}

#[derive(Default)]
struct State {
    hypr: Option<Hypr>,
    kestrel: Option<u64>,
    browser_used: bool,
}

static ACTIVE: Mutex<Option<State>> = Mutex::new(None);

fn lock_active() -> MutexGuard<'static, Option<State>> {
    ACTIVE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Keeps track of kestrel's window for the current turn. Dropping it returns focus to kestrel if computer use touched a
/// browser during the turn.
pub struct TurnFocus {
    active: bool,
}

impl Drop for TurnFocus {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let Some(state) = lock_active().take() else { return };
        if state.browser_used {
            if let (Some(hypr), Some(kestrel)) = (state.hypr, state.kestrel) {
                return_to_kestrel(&hypr, kestrel, &AtomicBool::new(false));
            }
        }
    }
}

/// Start tracking focus for a laptop turn. Captures the currently active window (kestrel) before any tool runs.
pub fn begin_turn(cancel: &AtomicBool) -> TurnFocus {
    let Some(hypr) = Hypr::find() else { return TurnFocus { active: false } };
    let kestrel = hypr.active_addr(cancel);
    *lock_active() = Some(State { hypr: Some(hypr), kestrel, browser_used: false });
    TurnFocus { active: true }
}

/// Ensure the given browser window is fullscreen (internal `2`, client `0` so tabs/address bar stay visible). Never touches
/// kestrel's own window. Marks the turn as having used a browser so focus returns to kestrel when the turn ends.
pub fn ensure_browser_fullscreen(id: u64, app: &str, pid: Option<u64>, cancel: &AtomicBool) {
    if !is_browser(app) {
        return;
    }
    let Some((hypr, kestrel)) = lock_active().as_ref().and_then(|s| Some((s.hypr.clone()?, s.kestrel))) else { return };
    if ensure_browser_fs(&hypr, kestrel, id, app, pid, cancel) {
        if let Some(s) = lock_active().as_mut() {
            s.browser_used = true;
        }
    }
}

/// Does this shell command explicitly launch a browser (or `xdg-open`/`gio open`)?
pub fn launches_browser(cmd: &str) -> bool {
    let mut parts = cmd.split_whitespace();
    let Some(first) = parts.next() else { return false };
    let prog = first.rsplit('/').next().unwrap_or(first);
    if is_browser(prog) || prog == "xdg-open" {
        return true;
    }
    prog == "gio" && parts.next() == Some("open")
}

/// Snapshot of currently open non-kestrel browser window addresses.
pub fn browser_addrs(cancel: &AtomicBool) -> BTreeSet<u64> {
    let Some((hypr, kestrel)) = lock_active().as_ref().and_then(|s| Some((s.hypr.clone()?, s.kestrel))) else {
        return BTreeSet::new();
    };
    let Some(clients) = hypr.clients(cancel) else { return BTreeSet::new() };
    clients.into_iter().filter(|c| Some(c.addr) != kestrel && is_browser(&c.class)).map(|c| c.addr).collect()
}

/// After a command that launches a browser, wait briefly for a new browser window to appear and fullscreen it.
pub fn fullscreen_new_browsers(before: &BTreeSet<u64>, cancel: &AtomicBool) {
    let Some((hypr, kestrel)) = lock_active().as_ref().and_then(|s| Some((s.hypr.clone()?, s.kestrel))) else { return };
    for _ in 0..10 {
        if cancel.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        if let Some(clients) = hypr.clients(cancel) {
            let new_addrs: Vec<u64> = clients
                .into_iter()
                .filter(|c| Some(c.addr) != kestrel && is_browser(&c.class) && !before.contains(&c.addr))
                .map(|c| c.addr)
                .collect();
            if !new_addrs.is_empty() {
                for addr in new_addrs {
                    if ensure_browser_fs(&hypr, kestrel, addr, "", None, cancel) {
                        if let Some(s) = lock_active().as_mut() {
                            s.browser_used = true;
                        }
                    }
                }
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Returns `true` if `target` is a non-kestrel browser window (put into fullscreen if it wasn't already).
fn ensure_browser_fs(hypr: &Hypr, kestrel: Option<u64>, id: u64, app: &str, pid: Option<u64>, cancel: &AtomicBool) -> bool {
    let Some(clients) = hypr.clients(cancel) else { return false };
    let Some(target) = find_client(&clients, id, app, pid) else { return false };
    if Some(target.addr) == kestrel {
        return false;
    }
    if target.fullscreen == 0 {
        hypr.set_fullscreen(target.addr, 2, 0, cancel);
    }
    true
}

/// Bring kestrel's window on top of everything when asking the user for permission.
pub fn raise_kestrel(cancel: &AtomicBool) {
    let Some((hypr, kestrel)) = lock_active().as_ref().and_then(|s| Some((s.hypr.clone()?, s.kestrel?))) else { return };
    bring_kestrel_top(&hypr, kestrel, cancel);
}

fn return_to_kestrel(hypr: &Hypr, kestrel: u64, cancel: &AtomicBool) {
    bring_kestrel_top(hypr, kestrel, cancel);
}

/// Focus kestrel's window. If any other window on kestrel's workspace is fullscreen (covering it), exit fullscreen on it
/// first so kestrel is actually visible; if kestrel is floating, raise it above all other floating windows.
fn bring_kestrel_top(hypr: &Hypr, kestrel: u64, cancel: &AtomicBool) {
    let Some(clients) = hypr.clients(cancel) else {
        hypr.focus_addr(kestrel, cancel);
        return;
    };
    let Some(mine) = clients.iter().find(|c| c.addr == kestrel) else { return };
    for other in clients.iter().filter(|c| c.addr != kestrel && c.workspace == mine.workspace && c.fullscreen != 0) {
        hypr.set_fullscreen(other.addr, 0, 0, cancel);
    }
    hypr.focus_addr(kestrel, cancel);
    if mine.floating {
        hypr.raise_floating(kestrel, cancel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn fake_hypr(name: &str, active: &str, clients: &str) -> (PathBuf, Hypr, PathBuf) {
        let dir = std::env::temp_dir().join(format!("kestrel-focus-{}-{}", name, std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("bin")).unwrap();
        let log = dir.join("log");
        let prog = dir.join("bin/hyprctl");
        let script = format!(
            "#!/bin/sh\necho \"$*\" >> '{}'\nif [ \"$1\" = -j ] && [ \"$2\" = activewindow ]; then\n  cat '{}'\nelif [ \"$1\" = -j ] && [ \"$2\" = clients ]; then\n  cat '{}'\nfi\n",
            log.display(),
            dir.join("active").display(),
            dir.join("clients").display(),
        );
        fs::write(dir.join("active"), active).unwrap();
        fs::write(dir.join("clients"), clients).unwrap();
        fs::write(&prog, script).unwrap();
        fs::set_permissions(&prog, fs::Permissions::from_mode(0o755)).unwrap();
        (dir, Hypr { prog }, log)
    }

    fn calls(log: &PathBuf) -> Vec<String> {
        fs::read_to_string(log).unwrap_or_default().lines().filter(|l| l.starts_with("dispatch ")).map(str::to_string).collect()
    }

    #[test]
    fn browser_matching_excludes_non_browsers() {
        for b in [
            "org.mozilla.firefox",
            "firefoxdeveloperedition",
            "zen",
            "zen-beta",
            "app.zen_browser.zen",
            "google-chrome",
            "chrome-abc-Default",
            "Brave-browser",
            "microsoft-edge",
            "chromium",
            "librewolf",
            "vivaldi-stable",
            "opera",
            "falkon",
            "qutebrowser",
            "helium",
        ] {
            assert!(is_browser(b), "expected browser: {}", b);
        }
        for not in ["", "zenity", "org.gnome.Calculator", "foot", "org.kde.kate", "discord", "thunderbird", "org.telegram.desktop", "slack", "steam", "code"] {
            assert!(!is_browser(not), "expected non-browser: {}", not);
        }
        assert!(launches_browser("xdg-open https://example.com"));
        assert!(launches_browser("gio open https://example.com"));
        assert!(launches_browser("/usr/bin/zen https://example.com"));
        assert!(launches_browser("firefox"));
        assert!(!launches_browser("grep firefox README.md"));
        assert!(!launches_browser("gio info foo"));
    }

    #[test]
    fn browser_fullscreen_uses_internal_mode_and_skips_kestrel_or_already_fs() {
        let clients = r#"[
            {"address":"0x10","class":"foot","initialClass":"foot","pid":100,"workspace":{"id":1},"floating":false,"fullscreen":0},
            {"address":"0x20","class":"zen","initialClass":"zen","pid":200,"workspace":{"id":1},"floating":false,"fullscreen":0},
            {"address":"0x30","class":"zen","initialClass":"zen","pid":200,"workspace":{"id":2},"floating":false,"fullscreen":2}
        ]"#;
        let (dir, hypr, log) = fake_hypr("fs", r#"{"address":"0x10"}"#, clients);
        let no = AtomicBool::new(false);

        // Normal browser window gets focused and set to fullscreenstate 2 0.
        assert!(ensure_browser_fs(&hypr, Some(0x10), 0x20, "zen", Some(200), &no));
        assert_eq!(calls(&log), ["dispatch focuswindow address:0x20", "dispatch fullscreenstate 2 0"]);

        // Already fullscreen browser does not toggle anything, still counts as browser used.
        fs::write(&log, "").unwrap();
        assert!(ensure_browser_fs(&hypr, Some(0x10), 0x30, "zen", Some(200), &no));
        assert!(calls(&log).is_empty());

        // Never fullscreen kestrel's own window even if it is a browser (`kestrel gui`).
        fs::write(&log, "").unwrap();
        assert!(!ensure_browser_fs(&hypr, Some(0x20), 0x20, "zen", Some(200), &no));
        assert!(calls(&log).is_empty());

        // Fallback match by unique pid + class when window_id != Hyprland address.
        fs::write(&log, "").unwrap();
        let one_zen = r#"[{"address":"0xabc","class":"firefox","initialClass":"firefox","pid":777,"workspace":{"id":1},"floating":false,"fullscreen":0}]"#;
        fs::write(dir.join("clients"), one_zen).unwrap();
        assert!(ensure_browser_fs(&hypr, Some(0x10), 99999, "firefox", Some(777), &no));
        assert_eq!(calls(&log), ["dispatch focuswindow address:0xabc", "dispatch fullscreenstate 2 0"]);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bring_kestrel_top_unfullscreens_covering_window_and_raises_floating() {
        let clients = r#"[
            {"address":"0x10","class":"foot","initialClass":"foot","pid":100,"workspace":{"id":1},"floating":true,"fullscreen":0},
            {"address":"0x20","class":"zen","initialClass":"zen","pid":200,"workspace":{"id":1},"floating":false,"fullscreen":2},
            {"address":"0x30","class":"mpv","initialClass":"mpv","pid":300,"workspace":{"id":2},"floating":false,"fullscreen":2}
        ]"#;
        let (dir, hypr, log) = fake_hypr("top", r#"{"address":"0x20"}"#, clients);
        let no = AtomicBool::new(false);

        bring_kestrel_top(&hypr, 0x10, &no);
        assert_eq!(
            calls(&log),
            [
                "dispatch focuswindow address:0x20",
                "dispatch fullscreenstate 0 0",
                "dispatch focuswindow address:0x10",
                "dispatch alterzorder top,address:0x10",
            ]
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn return_to_kestrel_keeps_browser_fullscreen_on_other_workspace() {
        let clients = r#"[
            {"address":"0x10","class":"foot","initialClass":"foot","pid":100,"workspace":{"id":1},"floating":false,"fullscreen":0},
            {"address":"0x20","class":"zen","initialClass":"zen","pid":200,"workspace":{"id":2},"floating":false,"fullscreen":2}
        ]"#;
        let (dir, hypr, log) = fake_hypr("otherws", r#"{"address":"0x20"}"#, clients);
        let no = AtomicBool::new(false);
        return_to_kestrel(&hypr, 0x10, &no);
        assert_eq!(calls(&log), ["dispatch focuswindow address:0x10"]);

        let _ = fs::remove_dir_all(&dir);
    }
}
