//! Deterministic lifecycle hooks and SHA-256-trusted rule packs (compatible with Claude Code / OpenHands
//! `hooks.json` semantics and `.modulator/pack.json`).
//!
//! - User-global config: `$XDG_DATA_HOME/kestrel/hooks.json` (always trusted).
//! - Repo-local configs: `<cwd>/.kestrel/hooks.json` and `<cwd>/.modulator/pack.json` (fail-closed: ignored
//!   unless canonical path + SHA-256 match `$XDG_DATA_HOME/kestrel/trusted-packs.json`, approved via `kestrel trust <file>`).
//! - Exit codes: `0` allow, `2` block (stderr fed back to Qwen for `PreToolUse` and `Stop`), other non-zero warns only.
//! - Protected ceiling: `STOP_MAX_RETRIES` bounds how many times `Stop` gates can hold completion in one turn.

use crate::engine::ToolCall;
use crate::json::{self, Val};
use crate::sanitize;
use crate::settings::data_dir;
use crate::skills::sha256::Sha256;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Protected ceiling so a failing check/hook can never trap Qwen in an infinite `Stop` loop.
pub(super) const STOP_MAX_RETRIES: u32 = 3;
/// Per-hook timeout.
const HOOK_TIMEOUT: Duration = Duration::from_secs(30);
/// Cap captured stderr/stdout fed back to Qwen.
const OUTPUT_CAP: usize = 8 * 1024;
const TRUST_FILE: &str = "trusted-packs.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Event {
    PreToolUse,
    PostToolUse,
    Stop,
}

impl Event {
    fn as_str(self) -> &'static str {
        match self {
            Event::PreToolUse => "PreToolUse",
            Event::PostToolUse => "PostToolUse",
            Event::Stop => "Stop",
        }
    }
}

#[derive(Clone, Debug)]
struct Rule {
    id: Option<String>,
    event: Event,
    matcher: String,
    command: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    Allow { note: Option<String> },
    /// Exit code `2`: block the tool call (`PreToolUse`) or hold completion (`Stop`) and return `reason` to Qwen.
    Block { reason: String },
}

#[derive(Default)]
pub(super) struct Hooks {
    cwd: PathBuf,
    rules: Vec<Rule>,
    pub(super) notices: Vec<String>,
    pub(super) stop_retries: u32,
}

pub(super) fn sha256_bytes(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.add(bytes);
    h.hex()
}

fn trust_path() -> Option<PathBuf> {
    data_dir().map(|d| d.join(TRUST_FILE))
}

fn load_trust() -> BTreeMap<String, String> {
    let Some(p) = trust_path() else { return BTreeMap::new() };
    load_trust_from(&p)
}

fn load_trust_from(path: &Path) -> BTreeMap<String, String> {
    let Ok(text) = fs::read_to_string(path) else { return BTreeMap::new() };
    let Ok(Val::Obj(map)) = json::parse(&text) else { return BTreeMap::new() };
    map.into_iter().filter_map(|(k, v)| Some((k, v.as_str()?.to_string()))).collect()
}

fn save_trust(path: &Path, map: &BTreeMap<String, String>) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {}", parent.display(), e))?;
    }
    let obj = Val::Obj(map.iter().map(|(k, v)| (k.clone(), Val::Str(v.clone()))).collect());
    fs::write(path, obj.to_json() + "\n").map_err(|e| format!("cannot write {}: {}", path.display(), e))
}

/// Returns true if `matcher` matches `tool_name` (empty/`"*"` matches all; pipe-separated exact names).
fn matches(matcher: &str, tool_name: &str) -> bool {
    let m = matcher.trim();
    if m.is_empty() || m == "*" {
        return true;
    }
    m.split('|').map(str::trim).filter(|p| !p.is_empty()).any(|p| p == tool_name || (p.ends_with('*') && tool_name.starts_with(&p[..p.len() - 1])))
}

/// Parse a `hooks.json` or `.modulator/pack.json` text into `(rules, disabled_rule_ids)`.
fn parse_pack(text: &str) -> Result<(Vec<Rule>, BTreeSet<String>), String> {
    let root = json::parse(text).map_err(|_| "not valid JSON".to_string())?;
    let Val::Obj(obj) = root else { return Err("expected a JSON object".into()) };
    let mut rules = Vec::new();
    let mut disabled = BTreeSet::new();
    if let Some(Val::Arr(arr)) = obj.get("disabled_rules") {
        for v in arr {
            if let Some(id) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                disabled.insert(id.to_string());
            }
        }
    }
    // Modulator pack style: { "rules": [ { "id": "...", "event": "Stop", "matcher": "...", "command": "...", "enabled": true } ] }
    if let Some(Val::Arr(arr)) = obj.get("rules") {
        for item in arr {
            let Val::Obj(ro) = item else { continue };
            if ro.get("enabled").and_then(Val::as_bool) == Some(false) {
                if let Some(id) = ro.get("id").and_then(Val::as_str).filter(|s| !s.is_empty()) {
                    disabled.insert(id.to_string());
                }
                continue;
            }
            let event = match ro.get("event").and_then(Val::as_str).unwrap_or("") {
                "PreToolUse" => Event::PreToolUse,
                "PostToolUse" => Event::PostToolUse,
                "Stop" | "agent_before_settle" => Event::Stop,
                _ => continue,
            };
            let Some(cmd) = ro.get("command").and_then(Val::as_str).map(str::trim).filter(|s| !s.is_empty()) else { continue };
            rules.push(Rule {
                id: ro.get("id").and_then(Val::as_str).map(str::to_string),
                event,
                matcher: ro.get("matcher").and_then(Val::as_str).unwrap_or("").to_string(),
                command: cmd.to_string(),
            });
        }
    }
    // Claude Code / OpenHands style: { "hooks": { "PreToolUse": [ { "matcher": "...", "hooks": [ { "command": "..." } ] } ] } }
    if let Some(Val::Obj(events)) = obj.get("hooks") {
        for (ev_name, ev_val) in events {
            let event = match ev_name.as_str() {
                "PreToolUse" => Event::PreToolUse,
                "PostToolUse" => Event::PostToolUse,
                "Stop" => Event::Stop,
                _ => continue,
            };
            let Some(groups) = ev_val.as_arr() else { continue };
            for g in groups {
                let Val::Obj(go) = g else { continue };
                let matcher = go.get("matcher").and_then(Val::as_str).unwrap_or("").to_string();
                let Some(hs) = go.get("hooks").and_then(Val::as_arr) else { continue };
                for h in hs {
                    let Val::Obj(ho) = h else { continue };
                    let kind = ho.get("type").and_then(Val::as_str).unwrap_or("command");
                    if kind != "command" {
                        continue;
                    }
                    let Some(cmd) = ho.get("command").and_then(Val::as_str).map(str::trim).filter(|s| !s.is_empty()) else { continue };
                    rules.push(Rule {
                        id: ho.get("id").and_then(Val::as_str).map(str::to_string),
                        event,
                        matcher: matcher.clone(),
                        command: cmd.to_string(),
                    });
                }
            }
        }
    }
    Ok((rules, disabled))
}

/// Merge higher-precedence rules on top of lower-precedence ones (whole-rule override by `id`, plus `disabled_rules`).
fn layer(mut base: Vec<Rule>, more: Vec<Rule>, disabled: &BTreeSet<String>) -> Vec<Rule> {
    let override_ids: BTreeSet<&str> = more.iter().filter_map(|r| r.id.as_deref()).collect();
    base.retain(|r| r.id.as_deref().is_none_or(|id| !disabled.contains(id) && !override_ids.contains(id)));
    for r in more {
        if r.id.as_deref().is_none_or(|id| !disabled.contains(id)) {
            base.push(r);
        }
    }
    base
}

impl Hooks {
    /// Load user-global hooks + trusted repo-local `.kestrel/hooks.json` and `.modulator/pack.json`.
    pub(super) fn load(cwd: &Path) -> Self {
        let off = std::env::var("KESTREL_HOOKS").is_ok_and(|v| ["off", "0", "no", "false"].contains(&v.trim().to_lowercase().as_str()));
        if off {
            return Hooks { cwd: cwd.to_path_buf(), ..Default::default() };
        }
        let global = data_dir().map(|d| d.join("hooks.json"));
        let trust = load_trust();
        Self::load_with(cwd, global.as_deref(), &trust)
    }

    fn load_with(cwd: &Path, global: Option<&Path>, trust: &BTreeMap<String, String>) -> Self {
        let mut h = Hooks { cwd: cwd.to_path_buf(), ..Default::default() };
        if let Some(p) = global.filter(|p| p.is_file()) {
            match fs::read_to_string(p).map_err(|e| e.to_string()).and_then(|t| parse_pack(&t)) {
                Ok((rules, disabled)) => h.rules = layer(h.rules, rules, &disabled),
                Err(e) => h.notices.push(format!("Hook config ignored ({}): {}", p.display(), e)),
            }
        }
        for rel in [".kestrel/hooks.json", ".modulator/pack.json"] {
            let p = cwd.join(rel);
            if !p.is_file() {
                continue;
            }
            let Ok(real) = fs::canonicalize(&p) else { continue };
            let Ok(bytes) = fs::read(&real) else { continue };
            let digest = sha256_bytes(&bytes);
            let key = real.to_string_lossy();
            if trust.get(key.as_ref()).map(String::as_str) != Some(digest.as_str()) {
                h.notices.push(format!("Untrusted hook/pack skipped: {} (approve with: kestrel trust {})", real.display(), real.display()));
                continue;
            }
            match std::str::from_utf8(&bytes).map_err(|e| e.to_string()).and_then(parse_pack) {
                Ok((rules, disabled)) => h.rules = layer(h.rules, rules, &disabled),
                Err(e) => h.notices.push(format!("Hook/pack error ({}): {}", real.display(), e)),
            }
        }
        h
    }

    pub(super) fn has_stop_hooks(&self) -> bool {
        self.rules.iter().any(|r| r.event == Event::Stop)
    }

    pub(super) fn run_tool(&self, event: Event, call: &ToolCall, response: Option<&str>, cancel: &AtomicBool) -> Outcome {
        let matching: Vec<&Rule> = self.rules.iter().filter(|r| r.event == event && matches(&r.matcher, &call.name)).collect();
        if matching.is_empty() {
            return Outcome::Allow { note: None };
        }
        let mut payload = BTreeMap::new();
        payload.insert("hook_event_name".into(), Val::Str(event.as_str().into()));
        payload.insert("tool_name".into(), Val::Str(call.name.clone()));
        payload.insert("tool_input".into(), json::parse(&call.arguments).unwrap_or_else(|_| Val::Str(call.arguments.clone())));
        if let Some(r) = response {
            payload.insert("tool_response".into(), Val::Str(r.chars().take(OUTPUT_CAP).collect()));
        }
        payload.insert("cwd".into(), Val::Str(self.cwd.to_string_lossy().into_owned()));
        let stdin_json = Val::Obj(payload).to_json();
        self.exec_rules(&matching, &stdin_json, cancel)
    }

    pub(super) fn run_stop(&mut self, answer: &str, cancel: &AtomicBool) -> Outcome {
        if self.stop_retries >= STOP_MAX_RETRIES {
            return Outcome::Allow { note: None };
        }
        let matching: Vec<&Rule> = self.rules.iter().filter(|r| r.event == Event::Stop).collect();
        if matching.is_empty() {
            return Outcome::Allow { note: None };
        }
        let mut payload = BTreeMap::new();
        payload.insert("hook_event_name".into(), Val::Str("Stop".into()));
        payload.insert("last_assistant_message".into(), Val::Str(answer.chars().take(OUTPUT_CAP).collect()));
        payload.insert("cwd".into(), Val::Str(self.cwd.to_string_lossy().into_owned()));
        let out = self.exec_rules(&matching, &Val::Obj(payload).to_json(), cancel);
        if matches!(out, Outcome::Block { .. }) {
            self.stop_retries += 1;
        }
        out
    }

    fn exec_rules(&self, rules: &[&Rule], stdin_json: &str, cancel: &AtomicBool) -> Outcome {
        let mut notes = Vec::new();
        for rule in rules {
            if cancel.load(Ordering::SeqCst) {
                return Outcome::Allow { note: None };
            }
            match run_command(&rule.command, &self.cwd, stdin_json, cancel) {
                Ok((0, stdout, _)) => {
                    let s = sanitize::clean(stdout.trim());
                    if !s.is_empty() {
                        notes.push(s.chars().take(500).collect::<String>());
                    }
                }
                Ok((2, stdout, stderr)) => {
                    let msg = if !stderr.trim().is_empty() { stderr } else { stdout };
                    let clean = sanitize::clean(msg.trim());
                    let label = rule.id.as_deref().unwrap_or(&rule.command);
                    let why = if clean.is_empty() { format!("Blocked by hook: {}", label) } else { format!("Hook {} blocked this:\n{}", label, clean.chars().take(OUTPUT_CAP).collect::<String>()) };
                    return Outcome::Block { reason: why };
                }
                Ok((code, _, stderr)) => {
                    let s = sanitize::clean(stderr.trim());
                    notes.push(format!("Hook '{}' exited {}{}", rule.id.as_deref().unwrap_or("hook"), code, if s.is_empty() { String::new() } else { format!(": {}", s.chars().take(200).collect::<String>()) }));
                }
                Err(e) => notes.push(format!("Hook failed to run: {}", e)),
            }
        }
        Outcome::Allow { note: (!notes.is_empty()).then(|| notes.join("\n")) }
    }
}

fn run_command(cmd: &str, cwd: &Path, stdin_json: &str, cancel: &AtomicBool) -> Result<(i32, String, String), String> {
    let mut child = Command::new("sh")
        .arg("-c")
        .arg(cmd)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(stdin_json.as_bytes());
    }
    let deadline = Instant::now() + HOOK_TIMEOUT;
    let status = loop {
        if cancel.load(Ordering::SeqCst) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("stopped".into());
        }
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(s) => break s,
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("timed out after {} s", HOOK_TIMEOUT.as_secs()));
            }
            None => std::thread::sleep(Duration::from_millis(25)),
        }
    };
    let mut stdout = String::new();
    let mut stderr = String::new();
    if let Some(mut s) = child.stdout.take() {
        let mut buf = Vec::new();
        let _ = s.read_to_end(&mut buf);
        stdout = String::from_utf8_lossy(&buf[..buf.len().min(OUTPUT_CAP)]).into_owned();
    }
    if let Some(mut s) = child.stderr.take() {
        let mut buf = Vec::new();
        let _ = s.read_to_end(&mut buf);
        stderr = String::from_utf8_lossy(&buf[..buf.len().min(OUTPUT_CAP)]).into_owned();
    }
    Ok((status.code().unwrap_or(1), stdout, stderr))
}

/// CLI: `kestrel trust <file> | --list | --remove <file>`.
pub fn trust_cli(args: &[String]) -> i32 {
    let Some(tpath) = trust_path() else {
        eprintln!("kestrel trust: cannot determine data directory");
        return 1;
    };
    match args.first().map(String::as_str) {
        None | Some("--list") | Some("list") => {
            let map = load_trust_from(&tpath);
            if map.is_empty() {
                println!("No trusted hook/pack files yet. Approve one with: kestrel trust <path>");
                return 0;
            }
            for (k, want) in map {
                let status = match fs::read(&k) {
                    Ok(b) if sha256_bytes(&b) == want => "ok",
                    Ok(_) => "CHANGED (blocked until re-approved)",
                    Err(_) => "missing",
                };
                println!("{}  [{}]  {}", k, status, &want[..want.len().min(12)]);
            }
            0
        }
        Some("--remove") | Some("remove") => {
            let Some(raw) = args.get(1) else {
                eprintln!("usage: kestrel trust --remove <path>");
                return 2;
            };
            let key = fs::canonicalize(raw).unwrap_or_else(|_| PathBuf::from(raw)).to_string_lossy().into_owned();
            let mut map = load_trust_from(&tpath);
            if map.remove(&key).is_none() {
                eprintln!("Not trusted: {}", key);
                return 1;
            }
            if let Err(e) = save_trust(&tpath, &map) {
                eprintln!("{}", e);
                return 1;
            }
            println!("Removed trust: {}", key);
            0
        }
        Some(raw) => {
            let real = match fs::canonicalize(raw) {
                Ok(p) if p.is_file() => p,
                _ => {
                    eprintln!("kestrel trust: file not found: {}", raw);
                    return 1;
                }
            };
            let bytes = match fs::read(&real) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("kestrel trust: cannot read {}: {}", real.display(), e);
                    return 1;
                }
            };
            let text = match std::str::from_utf8(&bytes) {
                Ok(t) => t,
                Err(_) => {
                    eprintln!("kestrel trust: {} is not valid UTF-8", real.display());
                    return 1;
                }
            };
            let (rules, disabled) = match parse_pack(text) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("kestrel trust: invalid hook/pack {}: {}", real.display(), e);
                    return 1;
                }
            };
            let digest = sha256_bytes(&bytes);
            let mut map = load_trust_from(&tpath);
            map.insert(real.to_string_lossy().into_owned(), digest.clone());
            if let Err(e) = save_trust(&tpath, &map) {
                eprintln!("{}", e);
                return 1;
            }
            println!("Trusted: {}\nSHA-256: {}\nRules: {} active, {} disabled", real.display(), digest, rules.len(), disabled.len());
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kestrel-hooks-{}-{}-{}", tag, std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn untrusted_repo_pack_fails_closed_and_trusted_pack_overrides_rules() {
        let dir = tmp("trust");
        let global = dir.join("global.json");
        let repo = dir.join(".modulator");
        fs::create_dir_all(&repo).unwrap();
        let pack = repo.join("pack.json");
        fs::write(&global, r#"{"rules":[{"id":"r1","event":"Stop","command":"exit 2"},{"id":"r2","event":"Stop","command":"echo global"}]}"#).unwrap();
        let pack_text = r#"{"disabled_rules":["r2"],"rules":[{"id":"r1","event":"Stop","command":"echo overridden"}]}"#;
        fs::write(&pack, pack_text).unwrap();

        // Without trust: repo pack is skipped and global rules remain.
        let h = Hooks::load_with(&dir, Some(&global), &BTreeMap::new());
        assert_eq!(h.rules.len(), 2);
        assert!(h.notices.iter().any(|n| n.contains("Untrusted hook/pack skipped")));

        // With matching SHA-256: repo pack overrides r1 and disables r2.
        let mut trust = BTreeMap::new();
        trust.insert(fs::canonicalize(&pack).unwrap().to_string_lossy().into_owned(), sha256_bytes(pack_text.as_bytes()));
        let mut h = Hooks::load_with(&dir, Some(&global), &trust);
        assert_eq!(h.rules.len(), 1);
        assert!(h.notices.is_empty());
        assert_eq!(h.run_stop("done", &AtomicBool::new(false)), Outcome::Allow { note: Some("overridden".into()) });
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn pre_tool_use_and_stop_block_with_exit_2_and_respect_retry_cap() {
        let dir = tmp("block");
        let global = dir.join("hooks.json");
        fs::write(
            &global,
            r#"{"hooks":{
                "PreToolUse":[{"matcher":"bash","hooks":[{"type":"command","command":"echo 'nope from pre' >&2; exit 2"}]}],
                "Stop":[{"hooks":[{"type":"command","command":"echo 'tests failing' >&2; exit 2"}]}]
            }}"#,
        )
        .unwrap();
        let mut h = Hooks::load_with(&dir, Some(&global), &BTreeMap::new());
        let bash = ToolCall { id: "1".into(), name: "bash".into(), arguments: r#"{"command":"ls"}"#.into() };
        let read = ToolCall { id: "2".into(), name: "read".into(), arguments: r#"{"path":"a"}"#.into() };
        assert!(matches!(h.run_tool(Event::PreToolUse, &bash, None, &AtomicBool::new(false)), Outcome::Block { reason } if reason.contains("nope from pre")));
        assert!(matches!(h.run_tool(Event::PreToolUse, &read, None, &AtomicBool::new(false)), Outcome::Allow { .. }));
        for _ in 0..STOP_MAX_RETRIES {
            assert!(matches!(h.run_stop("done", &AtomicBool::new(false)), Outcome::Block { reason } if reason.contains("tests failing")));
        }
        // Protected ceiling stops holding completion after STOP_MAX_RETRIES.
        assert!(matches!(h.run_stop("done", &AtomicBool::new(false)), Outcome::Allow { .. }));
        let _ = fs::remove_dir_all(dir);
    }
}
