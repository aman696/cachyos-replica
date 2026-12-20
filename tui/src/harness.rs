//! Native Rust CaMeL TaskLedger, Qwen router, dossier loader, and synthesis orchestrator.
//! Replaces `m5/ask.py` + `m5/harness.py` runtime inside the native binary; invokes
//! `bin/cachy-research` only when a quarantined web/dark search VM is actually needed.

use crate::json::{self, Val};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

pub const DEFAULT_JOBS_ROOT: &str = "/mnt/shared/AI/vm/cachy-research-jobs";
pub const MAX_HISTORY_TURNS: usize = 6;

const ROUTER_SYSTEM: &str = "You are the routing controller for a local AI harness.\n\
Decide how to handle the user's message. Reply with ONE JSON object and nothing else:\n\
{\"route\": \"direct\"|\"web\"|\"dark\"|\"code\", \"profile\": \"plain\"|\"short\"|\"deep\", \"query\": \"<short search query if web/dark>\", \"needs_research\": \"none\"|\"web\"|\"dark\", \"reason\": \"<one short sentence>\"}\n\n\
Rules:\n\
- \"direct\": general knowledge, math, explanation, brainstorming, rewriting, local concepts needing no live search.\n\
- \"web\": needs fresh/recent info, current releases, docs, news, or surface-web verification.\n\
- \"dark\": mentions .onion, Tor, dark web/darknet, not on surface web, whistleblower/SecureDrop directories, censored/blocked resources, or leak-site research.\n\
- \"code\": writing, debugging, or refactoring code/scripts/configs (set needs_research to \"web\" or \"dark\" only if external docs/info are needed first).\n\
- profile: \"plain\" (simple web lookup), \"short\" (normal lookup), \"deep\" (thorough multi-source research).\n\
Never answer the user's question here; only output the routing JSON.";

const SYNTH_SYSTEM: &str = "You are a careful local assistant. Answer the user's question using ONLY the verified notes provided below.\n\
Cite supporting notes inline as [n1], [n2], etc.\n\
If a note is marked [verifier-flag], treat it cautiously and mention the caveat.\n\
If the notes do not answer part of the question, say so plainly instead of guessing. Do not invent URLs or facts.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouteDecision {
    pub route: String,
    pub profile: String,
    pub query: String,
    pub needs_research: String,
    pub reason: String,
}

#[derive(Clone, Debug)]
pub struct Turn {
    pub user: String,
    pub assistant: String,
}

#[derive(Clone, Debug)]
pub struct Note {
    pub id: u64,
    pub kind: String,
    pub claim: String,
    pub quote: String,
    pub url: String,
    pub flagged: bool,
    pub mc_score: Option<f64>,
}

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn slug(prefix: &str) -> String {
    let ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    // Short deterministic base-16 mix for unique job names matching [a-z0-9][a-z0-9-]{0,15}.
    let mixed = ns.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (ns >> 17);
    let s = format!("{}-{:06x}", prefix, (mixed & 0xFF_FFFF) as u32);
    s.chars().take(16).collect()
}

pub fn format_history(history: &[Turn]) -> String {
    if history.is_empty() {
        return String::new();
    }
    let start = history.len().saturating_sub(MAX_HISTORY_TURNS);
    history[start..]
        .iter()
        .map(|h| {
            let u: String = h.user.chars().take(400).collect();
            let a: String = h.assistant.chars().take(600).collect();
            format!("User: {}\nAssistant: {}", u, a)
        })
        .collect::<Vec<_>>()
        .join("\n---\n")
}

pub fn route_prompt(
    prompt: &str,
    force_net: Option<&str>,
    profile_override: Option<&str>,
    history: &[Turn],
    chat: &mut dyn FnMut(&[(String, String)], u64, f64, &str) -> Result<String, String>,
) -> Result<RouteDecision, String> {
    if force_net == Some("tor") {
        return Ok(RouteDecision {
            route: "dark".into(),
            profile: profile_override.unwrap_or("short").into(),
            query: prompt.chars().take(200).collect(),
            needs_research: "none".into(),
            reason: "forced --force-net tor".into(),
        });
    }
    if force_net == Some("internet") {
        return Ok(RouteDecision {
            route: "web".into(),
            profile: profile_override.unwrap_or("short").into(),
            query: prompt.chars().take(200).collect(),
            needs_research: "none".into(),
            reason: "forced --force-net internet".into(),
        });
    }
    if force_net == Some("none") {
        return Ok(RouteDecision {
            route: "direct".into(),
            profile: "plain".into(),
            query: String::new(),
            needs_research: "none".into(),
            reason: "forced --force-net none".into(),
        });
    }
    let hist_txt = format_history(history);
    let user_msg = if hist_txt.is_empty() {
        prompt.to_string()
    } else {
        format!(
            "Recent conversation:\n{}\n\nLatest user message:\n{}",
            hist_txt, prompt
        )
    };
    let msgs = vec![
        ("system".into(), ROUTER_SYSTEM.into()),
        ("user".into(), user_msg),
    ];
    let raw = chat(&msgs, 220, 0.0, "off")?;
    let obj = json::parse_first_object(&raw);
    let mut route = obj
        .as_ref()
        .and_then(|v| v.get_str("route"))
        .unwrap_or("direct")
        .trim()
        .to_ascii_lowercase();
    if !matches!(route.as_str(), "direct" | "web" | "dark" | "code") {
        route = "direct".into();
    }
    let mut profile = profile_override
        .map(str::to_string)
        .or_else(|| {
            obj.as_ref()
                .and_then(|v| v.get_str("profile"))
                .map(|s| s.trim().to_ascii_lowercase())
        })
        .unwrap_or_else(|| "short".into());
    if !matches!(profile.as_str(), "plain" | "short" | "deep") {
        profile = "short".into();
    }
    if route == "dark" && profile == "plain" {
        profile = "short".into(); // plain has 0 onion queries
    }
    let mut needs_research = obj
        .as_ref()
        .and_then(|v| v.get_str("needs_research"))
        .unwrap_or("none")
        .trim()
        .to_ascii_lowercase();
    if !matches!(needs_research.as_str(), "none" | "web" | "dark") {
        needs_research = "none".into();
    }
    let mut query: String = obj
        .as_ref()
        .and_then(|v| v.get_str("query"))
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(200)
        .collect();
    if matches!(route.as_str(), "web" | "dark") && query.is_empty() {
        query = prompt
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(200)
            .collect();
    }
    let reason: String = obj
        .as_ref()
        .and_then(|v| v.get_str("reason"))
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(160)
        .collect();
    Ok(RouteDecision {
        route,
        profile,
        query,
        needs_research,
        reason,
    })
}

pub fn load_dossier_notes(clean_dir: &Path, gate_val: &Val) -> Vec<Note> {
    let p = clean_dir.join("dossier.jsonl");
    let Ok(txt) = fs::read_to_string(p) else {
        return Vec::new();
    };
    let mc = gate_val.get("minicheck");
    let mut flagged = HashSet::new();
    if let Some(arr) = mc.and_then(|m| m.get("flagged")).and_then(|f| f.as_arr()) {
        for x in arr {
            if let Some(s) = x.as_str() {
                flagged.insert(s.to_string());
            }
        }
    }
    let scores = mc.and_then(|m| m.get("scores")).and_then(|s| s.as_obj());
    let mut out = Vec::new();
    for line in txt.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(v) = json::parse(line) else { continue };
        let id = v.get("id").and_then(|x| x.as_u64()).unwrap_or(0);
        let nid = format!("n{}", id);
        let mc_score = scores
            .and_then(|m| m.get(&nid))
            .and_then(|x| x.as_f64());
        out.push(Note {
            id,
            kind: v.get_str("kind").unwrap_or("?").into(),
            claim: v.get_str("claim").unwrap_or("").into(),
            quote: v.get_str("quote").unwrap_or("").into(),
            url: v.get_str("url").unwrap_or("").into(),
            flagged: flagged.contains(&nid),
            mc_score,
        });
    }
    out
}

pub fn format_gate_summary(name: &str, job_dir: &Path, gate_val: &Val) -> String {
    let ok = gate_val.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
    let notes = gate_val.get("notes").and_then(|x| x.as_u64()).unwrap_or(0);
    let refused = gate_val
        .get("refused_notes")
        .and_then(|x| x.as_u64())
        .unwrap_or(0);
    let kinds = gate_val
        .get("kinds")
        .map(|k| k.to_json())
        .unwrap_or_else(|| "{}".into());
    let mc_part = if let Some(mc) = gate_val.get("minicheck") {
        if mc.get_str("status") == Some("ok") {
            let nf = mc
                .get("flagged")
                .and_then(|a| a.as_arr())
                .map(|a| a.len())
                .unwrap_or(0);
            format!(" | MiniCheck flagged: {}", nf)
        } else {
            format!(" | MiniCheck: {}", mc.get_str("status").unwrap_or("?"))
        }
    } else {
        String::new()
    };
    let sites = gate_val
        .get("sites")
        .and_then(|s| s.as_obj())
        .map(|m| {
            let keys: Vec<&str> = m.keys().take(6).map(String::as_str).collect();
            if keys.is_empty() {
                "(none)".into()
            } else {
                keys.join(", ")
            }
        })
        .unwrap_or_else(|| "(none)".into());
    format!(
        "--- Gate summary for {}: {} ---\nNotes kept: {} (kinds {}) | Refused: {}{}\nTop sites: {}\nFull review: {}",
        name,
        if ok { "OK" } else { "PROBLEMS" },
        notes,
        kinds,
        refused,
        mc_part,
        sites,
        job_dir.join("gate.md").display()
    )
}

pub fn synthesize_answer(
    prompt: &str,
    notes: &[Note],
    history: &[Turn],
    chat: &mut dyn FnMut(&[(String, String)], u64, f64, &str) -> Result<String, String>,
) -> Result<String, String> {
    if notes.is_empty() {
        return Ok("No verified notes passed the gate for this query.".into());
    }
    let mut ctx = String::new();
    for n in notes.iter().take(40) {
        let flag = match (n.flagged, n.mc_score) {
            (true, Some(sc)) => format!(" [verifier-flag: {:.2}]", sc),
            _ => String::new(),
        };
        let q: String = n.quote.chars().take(350).collect();
        ctx.push_str(&format!(
            "[n{}]{} ({}) {}\n  Quote: \"{}\"\n  Source: {}\n",
            n.id, flag, n.kind, n.claim, q, n.url
        ));
    }
    let hist_txt = format_history(history);
    let hist_blk = if hist_txt.is_empty() {
        String::new()
    } else {
        format!("Recent conversation:\n{}\n\n", hist_txt)
    };
    let msgs = vec![
        ("system".into(), SYNTH_SYSTEM.into()),
        (
            "user".into(),
            format!(
                "{}User question:\n{}\n\nVerified notes:\n{}\n\nWrite a concise, well-cited answer.",
                hist_blk, prompt, ctx
            ),
        ),
    ];
    chat(&msgs, 1400, 0.2, "off")
}

/// CaMeL TaskLedger persisted on host Linux disk.
pub struct TaskLedger {
    path: PathBuf,
    state: String,
    name: String,
    goal: String,
    gate_ok: bool,
    notes_count: u64,
    builder_net: String,
    approved_by: Option<String>,
    history: Vec<Val>,
}

impl TaskLedger {
    pub fn init(path: PathBuf, name: &str, goal: &str) -> Result<Self, String> {
        let mut h0 = BTreeMap::new();
        h0.insert("state".into(), Val::Str("init".into()));
        h0.insert("t".into(), Val::Num(now_unix() as f64));
        let led = Self {
            path,
            state: "init".into(),
            name: name.into(),
            goal: goal.into(),
            gate_ok: false,
            notes_count: 0,
            builder_net: "none".into(),
            approved_by: None,
            history: vec![Val::Obj(h0)],
        };
        led.save()?;
        Ok(led)
    }
    #[allow(dead_code)]
    pub fn state(&self) -> &str {
        &self.state
    }
    fn transition(&mut self, st: &str, note: &str) -> Result<(), String> {
        self.state = st.into();
        let mut entry = BTreeMap::new();
        entry.insert("state".into(), Val::Str(st.into()));
        entry.insert("t".into(), Val::Num(now_unix() as f64));
        entry.insert("note".into(), Val::Str(note.chars().take(200).collect()));
        self.history.push(Val::Obj(entry));
        self.save()
    }
    pub fn start_research(&mut self, net: &str) -> Result<(), String> {
        if !matches!(net, "tor" | "internet") {
            return Err(format!("invalid scout network mode: {}", net));
        }
        self.transition("researching", &format!("scout network={}", net))
    }
    pub fn record_gate(&mut self, gate: &Val) -> Result<(), String> {
        self.gate_ok = gate.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
        self.notes_count = gate.get("notes").and_then(|x| x.as_u64()).unwrap_or(0);
        self.transition(
            "awaiting_approval",
            &format!("gate ok={} notes={}", self.gate_ok, self.notes_count),
        )
    }
    pub fn approve(&mut self, who: &str) -> Result<(), String> {
        let low = who.trim().to_ascii_lowercase();
        if low.is_empty() || matches!(low.as_str(), "agent" | "model" | "auto" | "qwen" | "scout") {
            return Err("approval requires a human reviewer, never the agent or model".into());
        }
        if self.state != "awaiting_approval" {
            return Err(format!("cannot approve from state {}", self.state));
        }
        self.approved_by = Some(who.trim().into());
        self.transition("approved", &format!("approved by {}", who.trim()))
    }
    pub fn start_build(&mut self, network: &str) -> Result<(), String> {
        if network != "none" {
            return Err("CaMeL invariant violated: builder VM must run with network=\"none\"".into());
        }
        if self.state != "approved" {
            return Err(format!("cannot start build without approval (state={})", self.state));
        }
        self.builder_net = "none".into();
        self.transition("building", "offline builder started")
    }
    fn save(&self) -> Result<(), String> {
        if let Some(par) = self.path.parent() {
            fs::create_dir_all(par).map_err(|e| format!("mkdir ledger: {}", e))?;
        }
        let mut m = BTreeMap::new();
        m.insert("version".into(), Val::Num(1.0));
        m.insert("name".into(), Val::Str(self.name.clone()));
        m.insert("goal".into(), Val::Str(self.goal.clone()));
        m.insert("state".into(), Val::Str(self.state.clone()));
        m.insert("gate_ok".into(), Val::Bool(self.gate_ok));
        m.insert("notes_count".into(), Val::Num(self.notes_count as f64));
        m.insert("builder_network".into(), Val::Str(self.builder_net.clone()));
        m.insert(
            "approved_by".into(),
            match &self.approved_by {
                Some(s) => Val::Str(s.clone()),
                None => Val::Null,
            },
        );
        m.insert("history".into(), Val::Arr(self.history.clone()));
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, Val::Obj(m).to_json()).map_err(|e| format!("write ledger: {}", e))?;
        fs::rename(&tmp, &self.path).map_err(|e| format!("rename ledger: {}", e))
    }
}

pub fn run_cachy_research(
    repo_root: &Path,
    name: &str,
    query: &str,
    net: &str,
    profile: &str,
    use_minicheck: bool,
    js_fallback: bool,
    status: &mut dyn FnMut(&str),
) -> (PathBuf, Val) {
    let bin = repo_root.join("bin").join("cachy-research");
    let mut cmd = Command::new(bin);
    cmd.args(["run", name, query, "--net", net, "--profile", profile, "--driver", "hybrid"]);
    if use_minicheck {
        cmd.arg("--minicheck");
    }
    if js_fallback {
        cmd.args(["--js-fallback", "on"]);
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Ok(mut child) = cmd.spawn() {
        if let Some(err) = child.stderr.take() {
            for ln in BufReader::new(err).lines().flatten() {
                if !ln.trim().is_empty() {
                    status(&ln);
                }
            }
        }
        let _ = child.wait();
    }
    let job_dir = PathBuf::from(DEFAULT_JOBS_ROOT).join(name);
    let gp = job_dir.join("gate.json");
    let gate = fs::read_to_string(&gp)
        .ok()
        .and_then(|s| json::parse(&s).ok())
        .unwrap_or_else(|| {
            let mut m = BTreeMap::new();
            m.insert("ok".into(), Val::Bool(false));
            m.insert("notes".into(), Val::Num(0.0));
            m.insert("refused_notes".into(), Val::Num(0.0));
            Val::Obj(m)
        });
    (job_dir, gate)
}

pub fn run_research_subcmd(repo_root: &Path, sub: &str, name: &str) -> bool {
    Command::new(repo_root.join("bin").join("cachy-research"))
        .args([sub, name])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}
