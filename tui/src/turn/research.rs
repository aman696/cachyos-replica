//! A turn in VM mode: route the prompt, research in the scout VM if needed, pass the gate, then write the answer.

use super::context::{compact_limit, shorten};
use super::prompt::chat_msgs;
use super::{stage, Config, Page, StageState, TurnEvent};
use crate::engine::{self, StreamEvent};
use crate::harness::{self, RouteDecision, Turn};
use crate::think::Think;
use crate::{compact, json};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};

const CODE_NOTE: &str =
    "\n\n_Note: answered inline (no files edited). Use `cachy` to run/edit inside an offline VM._";

/// Map a well-known `cachy-research` stderr line to a scout stage label.
fn parse_research_line(line: &str) -> Option<(&'static str, String)> {
    let rest = line.strip_prefix("cachy-research [")?;
    let (_, after) = rest.split_once("]: ")?;
    let label = match after.split_whitespace().next()? {
        "create" => "Preparing scout VM",
        "import" => "Staging scout files",
        "start" => "Scout VM searching",
        "export" => "Exporting notes",
        _ => return None,
    };
    Some(("scout", label.to_string()))
}

pub fn answer_inline(
    prompt: &str,
    history: &[Turn],
    is_code: bool,
    chat: &mut harness::Chat,
) -> Result<String, String> {
    let mut msgs = Vec::new();
    for (u, a) in harness::recent(history, 2000, 2000) {
        msgs.push(("user".into(), u));
        msgs.push(("assistant".into(), a));
    }
    msgs.push(("user".into(), prompt.to_string()));
    if is_code {
        let mut ans = chat(&msgs, 2000, 0.2, "low")?;
        ans.push_str(CODE_NOTE);
        Ok(ans)
    } else {
        chat(&msgs, 1500, 0.3, "low")
    }
}

pub(super) fn run(cfg: &Config, prompt: &str, history: &[Turn], cancel: &AtomicBool, tx: &Sender<TurnEvent>) -> Result<(RouteDecision, String), String> {
    // Streaming chat: forwards thinking/tokens/usage to the UI as they arrive.
    let mut chat = |msgs: &[(String, String)], mt: u64, temp: f64, eff: &str| {
        engine::chat_stream(cfg.port, &cfg.model, msgs, mt, temp, eff, cancel, &mut |ev| {
            let _ = tx.send(match ev {
                StreamEvent::Thinking(t) => TurnEvent::Thinking(t),
                StreamEvent::Token(t) => TurnEvent::Token(t),
                StreamEvent::Done { prompt_tokens, completion_tokens, secs } => {
                    TurnEvent::Usage { prompt_tokens, completion_tokens, secs }
                }
            });
        })
    };
    // Router and answer see only the newest turns, so older ones are summarised before they would be lost.
    let limit = compact_limit(cfg);
    let long = history.len() > harness::MAX_HISTORY_TURNS
        || (history.len() > compact::KEEP_TURNS && compact::est_tokens(&chat_msgs(cfg, history)) > limit);
    let shorter = if long && !cfg.dry_route { shorten(cfg, Think::Low, history, &[], cancel, tx).ok() } else { None };
    if cancel.load(Ordering::SeqCst) {
        return Err("stopped".into());
    }
    let history = shorter.as_deref().unwrap_or(history);
    let dec = route(cfg, prompt, history, cancel, tx)?;
    if cfg.dry_route {
        let out = dry_route(&dec);
        let _ = tx.send(TurnEvent::Token(out.clone()));
        return Ok((dec, out));
    }
    let research_mode = if dec.route == "web" || dec.route == "dark" { dec.route.clone() } else { dec.needs_research.clone() };
    if dec.route == "direct" || (dec.route == "code" && research_mode == "none") {
        let is_code = dec.route == "code";
        stage(tx, "answer", "Answering", StageState::Running);
        let ans = answer_inline(prompt, history, is_code, &mut chat)?;
        if is_code {
            let _ = tx.send(TurnEvent::Token(CODE_NOTE.to_string()));
        }
        stage(tx, "answer", "Answered", StageState::Done);
        return Ok((dec, ans));
    }
    let net = if research_mode == "dark" { "tor" } else { "internet" };
    let name = harness::slug(if net == "tor" { "dark" } else { "web" });
    let net_label = if net == "tor" { "Tor" } else { "WARP" };
    stage(tx, "scout", format!("Starting research job {} ({})", name, net_label), StageState::Running);
    let res = researched(cfg, prompt, &dec, net, &name, net_label, history, &mut chat, cancel, tx);
    // However it ended: nothing of it stays on the disk.
    if let Err(e) = harness::delete_job(&name) {
        let _ = tx.send(TurnEvent::Activity(format!("The files of the research {} could not be deleted: {}", name, e)));
    }
    res.map(|answer| (dec, answer))
}

/// The research itself and the answer from it.
#[allow(clippy::too_many_arguments)]
fn researched(cfg: &Config, prompt: &str, dec: &RouteDecision, net: &str, name: &str, net_label: &'static str, history: &[Turn], chat: &mut harness::Chat, cancel: &AtomicBool, tx: &Sender<TurnEvent>) -> Result<String, String> {
    let (job, last_err) = scout(cfg, dec, net, name.to_string(), net_label, cancel, tx)?;
    let gate_ok = job.gate.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
    if !gate_ok {
        let msg = gate_problem(&job, last_err, tx)?;
        let _ = tx.send(TurnEvent::Token(msg.clone()));
        return Ok(msg);
    }
    let notes_n = report_gate(&job, tx);
    if let Err(msg) = approve(cfg, dec, &job, tx) {
        let _ = tx.send(TurnEvent::Token(msg.clone()));
        return Ok(msg);
    }
    write_answer(prompt, dec, &job, notes_n, history, chat, tx)
}

/// A research job in the scout VM that has ended.
struct Job {
    name: String,
    dir: PathBuf,
    gate: json::Val,
    net_label: &'static str,
}

fn route(cfg: &Config, prompt: &str, history: &[Turn], cancel: &AtomicBool, tx: &Sender<TurnEvent>) -> Result<RouteDecision, String> {
    let mut route_chat = |msgs: &[(String, String)], mt: u64, temp: f64, eff: &str| {
        engine::chat_completions(cfg.port, &cfg.model, msgs, mt, temp, eff)
    };
    stage(tx, "route", "Routing", StageState::Running);
    let dec = match harness::route_prompt(prompt, cfg.force_net.as_deref(), cfg.profile.as_deref(), history, &mut route_chat) {
        Ok(d) => d,
        Err(e) => {
            stage(tx, "route", "Routing failed", StageState::Failed);
            return Err(e);
        }
    };
    let mut label = format!("Routing → {} · {}", dec.route, dec.profile);
    if !dec.query.is_empty() && matches!(dec.route.as_str(), "web" | "dark") {
        label.push_str(&format!(" · \"{}\"", dec.query));
    }
    stage(tx, "route", label, StageState::Done);
    if cancel.load(Ordering::SeqCst) {
        return Err("stopped".into());
    }
    if !dec.reason.is_empty() {
        let _ = tx.send(TurnEvent::Log(dec.reason.clone()));
    }
    Ok(dec)
}

fn dry_route(dec: &RouteDecision) -> String {
    format!(
        "{{\"route\":{},\"profile\":{},\"query\":{},\"needs_research\":{},\"reason\":{}}}",
        json::escape_str(&dec.route),
        json::escape_str(&dec.profile),
        json::escape_str(&dec.query),
        json::escape_str(&dec.needs_research),
        json::escape_str(&dec.reason),
    )
}

/// Run the research; also returns the last error line.
fn scout(cfg: &Config, dec: &RouteDecision, net: &str, name: String, net_label: &'static str, cancel: &AtomicBool, tx: &Sender<TurnEvent>) -> Result<(Job, Option<String>), String> {
    let res = harness::run_cachy_research(
        &cfg.repo_root,
        &name,
        &dec.query,
        net,
        &dec.profile,
        cfg.use_minicheck,
        cancel,
        &mut |line: &str| match parse_research_line(line) {
            Some((id, label)) => stage(tx, id, format!("{} ({})", label, net_label), StageState::Running),
            None => {
                let _ = tx.send(TurnEvent::Log(line.to_string()));
            }
        },
    );
    ended(res, name, net_label, cancel, tx)
}

fn ended((dir, gate, last_err): (PathBuf, json::Val, Option<String>), name: String, net_label: &'static str, cancel: &AtomicBool, tx: &Sender<TurnEvent>) -> Result<(Job, Option<String>), String> {
    if cancel.load(Ordering::SeqCst) {
        stage(tx, "scout", "Research stopped (scout VM stopped and removed)", StageState::Stopped);
        return Err("stopped".into());
    }
    Ok((Job { name, dir, gate, net_label }, last_err))
}

/// What a run for one word of `/footprint` found, after the gate.
pub(crate) struct Mentions {
    pub notes: Vec<harness::Note>,
    pub pages: Vec<harness::PageText>,
    /// Addresses where an engine showed the word, but which the scout did not read.
    pub unread: Vec<String>,
}

/// One word of `/footprint`, alone in a VM of its own and over Tor.
pub(crate) fn footprint(cfg: &Config, token: &str, cancel: &AtomicBool, tx: &Sender<TurnEvent>) -> Result<Mentions, String> {
    if cfg.chat {
        return Err("The dark web is searched in the VM modes only (/mode dark).".into());
    }
    let name = harness::slug("dark");
    stage(tx, "scout", "Starting a dark web search (Tor)", StageState::Running);
    let res = mentions(cfg, token, &name, cancel, tx);
    // The folder holds the word, also after a run that was refused or stopped.
    if let Err(e) = harness::delete_job(&name) {
        let _ = tx.send(TurnEvent::Note(format!("The files of the dark web search {} could not be deleted: {}", name, e)));
    }
    res
}

fn mentions(cfg: &Config, token: &str, name: &str, cancel: &AtomicBool, tx: &Sender<TurnEvent>) -> Result<Mentions, String> {
    let res = harness::run_footprint(&cfg.repo_root, name, token, cancel, &mut |line: &str| {
        if let Some((id, label)) = parse_research_line(line) {
            stage(tx, id, format!("{} (Tor)", label), StageState::Running);
        }
    })?;
    let (job, last_err) = ended(res, name.to_string(), "Tor", cancel, tx)?;
    if !job.gate.get("ok").and_then(|x| x.as_bool()).unwrap_or(false) {
        return Err(gate_problem(&job, last_err, tx)?);
    }
    report_gate(&job, tx);
    let summary = harness::format_gate_summary(&job.name, &job.dir, &job.gate);
    if cfg.strict_confirm {
        ask_approval(cfg, &job, summary, tx)?;
    }
    Ok(Mentions {
        notes: harness::load_dossier_notes(&job.dir.join("clean"), &job.gate),
        pages: harness::load_page_texts(&job.dir),
        unread: harness::load_unread(&job.gate).into_iter().map(|u| u.0.url).collect(),
    })
}

/// The gate did not pass: report it and say what the user can do.
fn gate_problem(job: &Job, last_err: Option<String>, tx: &Sender<TurnEvent>) -> Result<String, String> {
    let gate_md = job.dir.join("gate.md");
    if gate_md.is_file() {
        stage(tx, "scout", "Scout finished", StageState::Done);
        stage(tx, "gate", "Gate reported PROBLEMS", StageState::Failed);
        let _ = tx.send(TurnEvent::Log(harness::format_gate_summary(&job.name, &job.dir, &job.gate)));
        return Ok("The check of the results found problems, so they are not used. They are deleted. Ask again, perhaps in other words.".into());
    }
    let reason = last_err.unwrap_or_else(|| "cachy-research failed before writing gate.json".into());
    stage(tx, "scout", "Research failed", StageState::Failed);
    // an error and no answer: there is nothing to go on with or to save
    if reason.contains("needs the tor service") {
        return Err("Tor did not answer, so nothing was sent. Ask again in a moment. If it stays so: systemctl status tor".into());
    }
    if reason.contains("needs Cloudflare WARP") {
        return Err("WARP is not connected, so nothing was sent. Turn it on with: warp-cli connect".into());
    }
    Err(format!("The research failed: {}", reason))
}

/// The gate passed. Returns the number of notes it kept.
fn report_gate(job: &Job, tx: &Sender<TurnEvent>) -> u64 {
    let notes_n = job.gate.get("notes").and_then(|x| x.as_u64()).unwrap_or(0);
    let refused = job.gate.get("refused_notes").and_then(|x| x.as_u64()).unwrap_or(0);
    stage(tx, "scout", format!("Scout finished ({})", job.net_label), StageState::Done);
    let mc = match job.gate.get("minicheck") {
        Some(m) if m.get_str("status") == Some("ok") => {
            format!(" · MiniCheck {} flagged", m.get("flagged").and_then(|a| a.as_arr()).map(|a| a.len()).unwrap_or(0))
        }
        Some(m) => format!(" · MiniCheck {}", m.get_str("status").unwrap_or("?")),
        None => String::new(),
    };
    stage(tx, "gate", format!("Gate OK · {} kept · {} refused{}", notes_n, refused, mc), StageState::Done);
    notes_n
}

/// Ask the user where it is needed. Err: what to tell them if the notes are not used.
fn approve(cfg: &Config, dec: &RouteDecision, job: &Job, tx: &Sender<TurnEvent>) -> Result<(), String> {
    let summary = harness::format_gate_summary(&job.name, &job.dir, &job.gate);
    let seamless_ok = !cfg.strict_confirm && (dec.route == "web" || dec.route == "dark");
    if seamless_ok { Ok(()) } else { ask_approval(cfg, job, summary, tx) }
}

fn ask_approval(cfg: &Config, job: &Job, summary: String, tx: &Sender<TurnEvent>) -> Result<(), String> {
    let (ctx, crx) = mpsc::channel();
    let _ = tx.send(TurnEvent::Confirm(summary, ctx));
    if !crx.recv().unwrap_or(false) {
        return Err("Stopped before approval. The results are deleted.".into());
    }
    if !harness::run_research_subcmd(&cfg.repo_root, "approve", &job.name) {
        return Err(format!("Approval failed for {}.", job.name));
    }
    Ok(())
}

/// The pages for the user's panel. The gate has let them through, and the answer is written from the same texts.
fn with_quotes(pages: &[harness::PageText], notes: &[harness::Note]) -> Vec<Page> {
    let same = |a: &str, b: &str| a.trim_end_matches('/') == b.trim_end_matches('/');
    let quotes = |url: &str| notes.iter().filter(|n| same(&n.url, url) && !n.quote.trim().is_empty()).map(|n| n.quote.clone()).collect();
    pages.iter().map(|p| (p.url.clone(), p.text.clone(), quotes(&p.url), p.title.clone())).collect()
}

/// Only after the gate has passed and the user has agreed.
fn write_answer(prompt: &str, dec: &RouteDecision, job: &Job, notes_n: u64, history: &[Turn], chat: &mut harness::Chat, tx: &Sender<TurnEvent>) -> Result<String, String> {
    let pages = harness::load_page_texts(&job.dir);
    let unread = harness::load_unread(&job.gate);
    stage(tx, "answer", format!("Reading {} full pages and {} notes", pages.len(), notes_n), StageState::Running);
    let notes = harness::load_dossier_notes(&job.dir.join("clean"), &job.gate);
    if !pages.is_empty() {
        let _ = tx.send(TurnEvent::Pages(with_quotes(&pages, &notes)));
    }
    let (mut answer, sources) = harness::synthesize_answer(prompt, &dec.query, &notes, &pages, &unread, history, chat)?;
    if notes.is_empty() && pages.is_empty() && unread.is_empty() {
        let _ = tx.send(TurnEvent::Token(answer.clone()));
    }
    if !sources.is_empty() {
        let _ = tx.send(TurnEvent::Token(sources.clone()));
        answer.push_str(&sources);
    }
    stage(tx, "answer", "Answered", StageState::Done);
    Ok(answer)
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::context::summary_request;
    use super::super::testutil::*;
    use super::super::{compact_now, execute_turn};
    use super::*;
    use crate::engine::testutil::{mock_server, sse_delta};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    #[test]
    fn research_line_mapping() {
        assert_eq!(
            parse_research_line("cachy-research [0.1s]: create /x/scout.toml"),
            Some(("scout", "Preparing scout VM".to_string()))
        );
        assert_eq!(
            parse_research_line("cachy-research [2.0s]: import scout-web-1 /x/stage"),
            Some(("scout", "Staging scout files".to_string()))
        );
        assert_eq!(
            parse_research_line("cachy-research [3.5s]: start scout-web-1"),
            Some(("scout", "Scout VM searching".to_string()))
        );
        assert_eq!(
            parse_research_line("cachy-research [900.0s]: export scout-web-1"),
            Some(("scout", "Exporting notes".to_string()))
        );
        assert_eq!(parse_research_line("cachy-research: extras on"), None);
    }

    #[test]
    fn direct_turn_streams_tokens() {
        let route = r#"{"route":"direct","profile":"plain","query":"","needs_research":"none","reason":"chat"}"#;
        let port = mock_server(vec![
            vec![(sse_delta(None, Some(route)), 0), ("data: [DONE]\n\n".into(), 0)],
            vec![
                (sse_delta(Some("hmm"), None), 0),
                (sse_delta(None, Some("A")), 0),
                (sse_delta(None, Some("B")), 0),
                ("data: [DONE]\n\n".into(), 0),
            ],
        ]);
        let cfg = Config { port, model: "m".into(), ..Default::default() };
        let (tx, rx) = mpsc::channel();
        let cancel = AtomicBool::new(false);
        execute_turn(&cfg, "hi", &[], &cancel, &tx);
        drop(tx);
        let evs: Vec<TurnEvent> = rx.into_iter().collect();
        let pos = |f: &dyn Fn(&TurnEvent) -> bool| evs.iter().position(f).unwrap_or(usize::MAX);
        let route_done = pos(&|e| matches!(e, TurnEvent::Stage { id: "route", state: StageState::Done, .. }));
        let think = pos(&|e| matches!(e, TurnEvent::Thinking(t) if t == "hmm"));
        let a = pos(&|e| matches!(e, TurnEvent::Token(t) if t == "A"));
        let b = pos(&|e| matches!(e, TurnEvent::Token(t) if t == "B"));
        let fin = pos(&|e| matches!(e, TurnEvent::Finished { answer, .. } if answer == "AB"));
        assert!(route_done < think && think < a && a < b && b < fin && fin < usize::MAX, "{:?}", evs);
    }

    #[test]
    fn a_summary_reaches_the_router_and_the_answer_whole() {
        let mut h = long_history(9);
        let long = format!("{} the pin is 17", "x".repeat(5000));
        compact::apply(&mut h, 1, &long);
        assert!(harness::format_history(&h).contains("the pin is 17"));
        let mut seen = String::new();
        answer_inline("q", &h, false, &mut |m, _, _, _| {
            seen = m.iter().map(|x| x.1.as_str()).collect();
            Ok("a".into())
        })
        .unwrap();
        assert!(seen.contains("the pin is 17") && seen.contains("q8") && !seen.contains("q2"));
    }

    #[test]
    fn vm_mode_saves_nothing_and_offers_no_laptop_tools() {
        for abliterated in [false, true] {
            let port = mock_server(vec![done(DIRECT, 0), done("Paris.", 0)]);
            let mut cfg = Config { abliterated, chat: false, ..mem_cfg("vm", port) };
            cfg.memory.as_ref().unwrap().remember("secret-plan", "Laptop only.").unwrap();
            let (m, embedded) = cfg.memory.take().unwrap().with_fake("a", |_, v| Ok(v), Some(Duration::ZERO));
            cfg.memory = Some(m);
            let evs = events(&cfg, "capital of France?", &[]);
            assert!(matches!(evs.last(), Some(TurnEvent::Finished { answer, .. }) if answer == "Paris."), "{:?}", evs);
            std::thread::sleep(Duration::from_millis(100));
            assert!(embedded.lock().unwrap().is_empty(), "the embedder gets nothing of a VM mode");
            assert!(!cfg.memory.as_ref().unwrap().recall("Paris").contains("France"), "nothing saved");
            let req = summary_request(&cfg, Think::Low, &chat_msgs(&cfg, &long_history(3)), &[], 3);
            assert!(!req.contains("secret-plan") && !req.contains("\"tools\"") && !req.contains("bash"), "{}", &req[..300]);
        }
    }

    #[test]
    fn vm_mode_compacts_by_itself_and_by_hand() {
        let port = mock_server(vec![done(SUMMARY, 0), done(DIRECT, 0), done("Pin 17.", 0), done(SUMMARY, 0)]);
        let cfg = Config { port, model: "m".into(), abliterated: true, ..Default::default() };
        let evs = events(&cfg, "which pin?", &long_history(7));
        assert!(evs.iter().any(|e| matches!(e, TurnEvent::Compacted { turns: 5, summary } if summary == SUMMARY)), "{:?}", evs);
        assert!(matches!(evs.last(), Some(TurnEvent::Finished { answer, .. }) if answer == "Pin 17."), "{:?}", evs);
        let (tx, rx) = mpsc::channel();
        compact_now(&cfg, &long_history(3), &AtomicBool::new(false), &tx);
        drop(tx);
        assert!(rx.into_iter().any(|e| matches!(e, TurnEvent::Compacted { turns: 1, .. })));
    }

    #[test]
    fn cancel_during_routing_skips_research() {
        let route = r#"{"route":"web","profile":"short","query":"q","needs_research":"none","reason":"fresh"}"#;
        let port = mock_server(vec![vec![(sse_delta(None, Some(route)), 0), ("data: [DONE]\n\n".into(), 0)]]);
        // in its own process: jobs go to a test folder, and other tests compare the environment
        let Some(root) = isolated("research", "cancel_during_routing_skips_research") else { return };
        let script = root.join("bin/cachy-research");
        let marker = root.join("ran");
        fs::write(&script, format!("#!/usr/bin/bash\ntouch {}\n", marker.display())).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let cfg = Config { port, model: "m".into(), repo_root: root.clone(), ..Default::default() };
        let (tx, rx) = mpsc::channel();
        let cancel = AtomicBool::new(true); // Esc pressed while the router was thinking
        execute_turn(&cfg, "news?", &[], &cancel, &tx);
        drop(tx);
        let evs: Vec<TurnEvent> = rx.into_iter().collect();
        assert!(matches!(evs.last(), Some(TurnEvent::Error(e)) if e == "stopped"), "{:?}", evs);
        assert!(!marker.exists(), "research ran after cancel");
        assert!(!evs.iter().any(|e| matches!(e, TurnEvent::Stage { id: "scout", .. })), "{:?}", evs);
        assert!(!root.join("jobs").exists(), "job created after cancel");
    }

    #[test]
    fn the_search_vm_is_stopped_only_if_kestrel_started_it() {
        for (before, after, stops) in [("running", "running", 0), ("stopped", "running", 1), ("stopped", "stopped", 0), ("stopped", "", 0)] {
            let root = std::env::temp_dir().join(format!("kestrel-searchvm-{}-{}-{}", before, after, std::process::id()));
            fs::create_dir_all(root.join("bin")).unwrap();
            let script = root.join("bin/cachy-research");
            fs::write(&script, format!("#!/usr/bin/bash\ncd {}\necho \"$1 $2\" >> log\n[ $1 = run ] && echo '{}' > state\n[ $1 = searxng ] && echo searxng: $(cat state)\nexit 0\n", root.display(), after)).unwrap();
            fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
            fs::write(root.join("state"), before).unwrap();
            // another test that starts a program just now can hold the new file open for a moment ("Text file busy")
            while std::process::Command::new(&script).arg("try").status().is_err_and(|e| e.raw_os_error() == Some(26)) {
                std::thread::sleep(Duration::from_millis(5));
            }
            fs::remove_file(root.join("log")).unwrap();
            harness::stop_search_vm(&root);
            assert!(!root.join("log").exists(), "nothing ran yet");
            harness::run_cachy_research(&root, "t", "q", "tor", "short", false, &AtomicBool::new(false), &mut |_| {});
            harness::stop_search_vm(&root);
            harness::stop_search_vm(&root);
            let log = fs::read_to_string(root.join("log")).unwrap();
            assert!(log.contains("run t") && log.matches("searxng stop").count() == stops, "{} {}: {}", before, after, log);
            let _ = fs::remove_dir_all(root);
        }
    }

    #[test]
    fn cancel_kills_research_child() {
        let root = std::env::temp_dir().join(format!("kestrel-cancel-{}", harness::slug("t")));
        fs::create_dir_all(root.join("bin")).unwrap();
        let script = root.join("bin/cachy-research");
        fs::write(
            &script,
            "#!/usr/bin/bash\n[ $1 = searxng ] && exit\ntrap 'echo stopped >&2; exit 130' TERM\necho \"cachy-research [0.1s]: start x\" >&2\nsleep 30 2>/dev/null &\nwait\n",
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let cancel = AtomicBool::new(false);
        let mut lines = Vec::new();
        let t0 = Instant::now();
        harness::run_cachy_research(&root, "t", "q", "internet", "short", false, &cancel, &mut |l| {
            lines.push(l.to_string());
            cancel.store(true, Ordering::SeqCst);
        });
        assert!(t0.elapsed() < Duration::from_secs(3), "took {:?}", t0.elapsed());
        assert!(lines.iter().any(|l| l == "stopped"), "{:?}", lines);
        let _ = fs::remove_dir_all(root);
        let _ = json::escape_str("");
    }

    #[test]
    fn research_for_code_is_approved_by_the_user() {
        let Some(d) = isolated("research", "research_for_code_is_approved_by_the_user") else { return };
        script(
            &d.join("bin/cachy-research"),
            "#!/usr/bin/bash\ncd \"$KESTREL_TEST_DIR\"; echo \"$1 $2\" >> log\n[ $1 = run ] || exit 0\nmkdir -p jobs/$2/clean\necho '{\"ok\":true,\"notes\":1}' > jobs/$2/gate.json\n\
             echo '{\"id\":1,\"kind\":\"fact\",\"claim\":\"c\",\"quote\":\"q\",\"url\":\"https://a.com\"}' > jobs/$2/clean/dossier.jsonl\n",
        );
        let route = r#"{"route":"code","profile":"short","query":"q","needs_research":"web","reason":""}"#;
        let run = |yes| {
            let port = mock_server(vec![done(route, 0), done("Use it so.", 0)]);
            let r = talk(&Config { port, model: "m".into(), repo_root: d.clone(), ..Default::default() }, "write x", &[], Some(yes));
            (r, fs::read_to_string(d.join("log")).unwrap())
        };
        let ((evs, asked), log) = run(false);
        assert!(asked.len() == 1 && !log.contains("approve"), "approved by the user only: {}", log);
        assert!(matches!(evs.last(), Some(TurnEvent::Finished { answer, .. }) if answer.starts_with("Stopped before approval")), "{:?}", evs);
        let ((evs, _), log) = run(true);
        assert!(log.lines().any(|l| l.starts_with("approve ")), "{}", log);
        assert!(!log.contains("build"), "{}", log);
        assert!(!evs.iter().any(|e| matches!(e, TurnEvent::Stage { id: "builder", .. })));
        assert!(matches!(evs.last(), Some(TurnEvent::Finished { answer, .. }) if answer.starts_with("Use it so.")), "{:?}", evs);
    }

    #[test]
    fn a_failed_search_is_an_error_and_no_answer() {
        let Some(d) = isolated("research", "a_failed_search_is_an_error_and_no_answer") else { return };
        let route = r#"{"route":"dark","profile":"short","query":"q","needs_research":"dark","reason":""}"#;
        for (says, want) in [("network = \"tor\" needs the tor service with its SOCKS port", "Tor did not answer"), ("needs Cloudflare WARP in proxy mode", "WARP is not connected"), ("no disk", "The research failed: no disk")] {
            script(&d.join("bin/cachy-research"), &format!("#!/usr/bin/bash\n[ $1 = run ] || exit 0\nmkdir -p \"$KESTREL_TEST_DIR/jobs/$2\"\necho '{}' >&2\nexit 1\n", says));
            let port = mock_server(vec![done(route, 0)]);
            let (evs, _) = talk(&Config { port, model: "m".into(), repo_root: d.clone(), ..Default::default() }, "x", &[], None);
            assert!(matches!(evs.last(), Some(TurnEvent::Error(e)) if e.starts_with(want)), "{:?}", evs);
            assert_eq!(fs::read_dir(d.join("jobs")).unwrap().count(), 0);
        }
    }

    #[test]
    fn pages_come_only_after_the_gate_and_the_yes() {
        let Some(d) = isolated("research", "pages_come_only_after_the_gate_and_the_yes") else { return };
        let gate = |ok: bool| {
            let job = [
                ("gate.json", format!(r#"{{"ok":{},"notes":1}}"#, ok)),
                ("clean/dossier.jsonl", r#"{"id":1,"claim":"c","quote":"the pin is 17","url":"https://a.com"}"#.into()),
                ("page_texts.jsonl", "{\"url\":\"https://a.com/\",\"text\":\"So the pin is 17.\",\"title\":\"The pin\"}\n{\"url\":\"https://b.com/\",\"text\":\"Other.\"}".into()),
                ("gate.md", "x".into()),
            ];
            let files: String = job.iter().map(|(f, t)| format!("cat > jobs/$2/{} <<'EOF'\n{}\nEOF\n", f, t)).collect();
            script(&d.join("bin/cachy-research"), &format!("#!/usr/bin/bash\ncd \"$KESTREL_TEST_DIR\"\n[ $1 = run ] || exit 0\nmkdir -p jobs/$2/clean\n{}", files));
        };
        let route = r#"{"route":"web","profile":"short","query":"q","needs_research":"web","reason":""}"#;
        // a kestrel that was killed left the first; the others are of somebody else or of a run that still goes on
        let jobs = d.join("jobs");
        let others = ["dark-0a1b2d", "dark-mine", "web-0a1b2c", "dark-0a1b2c3"];
        for n in ["dark-0a1b2c"].iter().chain(&others) {
            fs::create_dir_all(jobs.join(n)).unwrap();
            let days = if *n == "dark-0a1b2d" { 0 } else { 2 };
            fs::File::open(jobs.join(n)).unwrap().set_modified(std::time::SystemTime::now() - Duration::from_secs(days * 86_400)).unwrap();
        }
        for (ok, yes, want) in [(true, true, true), (true, false, false), (false, true, false)] {
            gate(ok);
            let port = mock_server(vec![done(route, 0), done("It is 17.", 0)]);
            let cfg = Config { port, model: "m".into(), repo_root: d.clone(), strict_confirm: true, ..Default::default() };
            let (evs, _) = talk(&cfg, "which pin?", &[], Some(yes));
            let at = evs.iter().position(|e| matches!(e, TurnEvent::Pages(_)));
            assert_eq!(at.is_some(), want, "gate {} yes {}: {:?}", ok, yes, evs);
            let mut left: Vec<String> = fs::read_dir(&jobs).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).collect();
            left.sort();
            assert_eq!(left, ["dark-0a1b2c3", "dark-0a1b2d", "dark-mine", "web-0a1b2c"], "nothing of the run stays");
            if let Some(TurnEvent::Pages(p)) = at.map(|i| &evs[i]) {
                assert_eq!(p[..], [("https://a.com/".to_string(), "So the pin is 17.".to_string(), vec!["the pin is 17".to_string()], "The pin".to_string()), ("https://b.com/".into(), "Other.".into(), vec![], String::new())]);
                assert!(at < evs.iter().position(|e| matches!(e, TurnEvent::Token(_))));
            }
        }
    }

    /// The whole of `/footprint --dark` with a fake cachy-research: one word in each VM, and nothing of it stays.
    #[test]
    fn a_footprint_sends_one_word_at_a_time_to_the_dark_web() {
        let Some(d) = isolated("research", "a_footprint_sends_one_word_at_a_time_to_the_dark_web") else { return };
        script(
            &d.join("bin/cachy-research"),
            r#"#!/usr/bin/bash
cd "$KESTREL_TEST_DIR"; printf '%s|' "$@" >> log; echo >> log
[ "$1" = run ] || exit 0
mkdir -p "jobs/$2/clean"; echo "$4" > "jobs/$2/token"
case "$4" in
janex) echo 'cachy-research: --footprint janex is refused here' >&2; exit 1;;
+91*) echo '{"ok":true,"notes":0,"unread":[{"url":"http://c.onion/list","title":"t","why":"w"}]}' > "jobs/$2/gate.json"; exit 0;;
esac
echo '{"ok":true,"notes":2}' > "jobs/$2/gate.json"
echo '{"url":"http://b.onion/d","text":"Seen: jane@example.com:hunter2 and bob@example.org","title":"Dump"}' > "jobs/$2/page_texts.jsonl"
echo '{"id":1,"claim":"jane@example.com is mentioned on this page","quote":"Seen: jane@example.com:hunter2 and bob@example.org","url":"http://b.onion/d"}' > "jobs/$2/clean/dossier.jsonl"
echo '{"id":2,"claim":"x","quote":"jane@example.com lives in Pune","url":"http://b.onion/d"}' >> "jobs/$2/clean/dossier.jsonl"
"#,
        );
        let (port, _) = crate::web::testutil::fake_searx(|_| "[]".into());
        let mut web = crate::web::Web { search_port: port, socks: "127.0.0.1:1".into(), ..Default::default() };
        let cfg = Config { repo_root: d.clone(), no_model: true, force_net: Some("tor".into()), ..mem_cfg("footdark", 1) };
        let cfg = Config { chat: false, ..cfg };
        let data = cfg.memory.as_ref().unwrap().folder().to_path_buf();
        let ask = || crate::footprint::Ask::Check(crate::footprint::Query::parse("\"Jane Example\" janex jane@example.com +919876543210 about: Pune --dark").unwrap());
        let mut run = |yes: bool| {
            let ((tx, rx), mut asked) = (mpsc::channel(), String::new());
            let cancel = AtomicBool::new(false);
            let evs = std::thread::scope(|sc| {
                let (cfg, web, cancel, ask) = (&cfg, &mut web, &cancel, ask());
                sc.spawn(move || crate::footprint::run_with(cfg, web, ask, cancel, &tx));
                rx.into_iter().filter_map(|e| match e {
                    TurnEvent::Confirm(q, reply) => {
                        asked.push_str(&q);
                        reply.send(yes).unwrap();
                        None
                    }
                    e => Some(e),
                }).collect::<Vec<_>>()
            });
            (evs, asked)
        };
        run(false);
        assert!(!d.join("log").exists(), "no is no");
        let (evs, asked) = run(true);
        assert!(asked.contains("onion search engines, each alone") && asked.contains("jane@example.com, janex, +919876543210"), "{}", asked);
        let log = fs::read_to_string(d.join("log")).unwrap();
        let calls: Vec<Vec<&str>> = log.lines().map(|l| l.split('|').collect()).collect();
        assert_eq!(calls.len(), 3, "{}", log);
        for (c, t) in calls.iter().zip(["jane@example.com", "janex", "+919876543210"]) {
            assert!(c[0] == "run" && c[1].starts_with("dark-") && c[2..] == ["--footprint", t, "--net", "tor", ""], "{:?}", c);
        }
        assert!(!log.contains("Jane") && !log.contains("Pune"));
        assert_eq!(fs::read_dir(d.join("jobs")).unwrap().count(), 0, "the word is in the job folder, also after an error");
        let md: String = evs.iter().filter_map(|e| if let TurnEvent::Token(t) = e { Some(t.as_str()) } else { None }).collect();
        let dark = md.split("## 4.").nth(1).unwrap().split("## 5.").next().unwrap();
        assert!(dark.contains("`Seen: jane@example.com:[removed] and b•••@example.org`") && !md.contains("hunter2") && !dark.contains("lives in Pune"), "{}", md);
        assert!(dark.contains("1 mentions, 1 refused") && dark.contains("janex: not searched. The research failed: cachy-research: --footprint janex is refused here"), "{}", dark);
        assert!(dark.contains("Not checked") && dark.contains("`http://c.onion/list`") && dark.contains("does not find the number without one"), "{}", dark);
        assert!(data.join("footprints/vm").is_dir() && crate::footprint::store::list(&data, false).is_empty(), "not in the list of laptop mode");
        // a wrong word never gets as far as the program, and laptop mode has no way to it
        fs::remove_file(d.join("log")).unwrap();
        for bad in ["Jane Example", "janex,jane2", "janex jane@example.com", "jane+x@example.com", "-janex", "janex\njane"] {
            assert!(harness::run_footprint(&d, "dark-000000", bad, &AtomicBool::new(false), &mut |_| {}).is_err(), "{}", bad);
        }
        let (tx, _rx) = mpsc::channel();
        assert!(footprint(&Config { chat: true, ..cfg.clone() }, "janex", &AtomicBool::new(false), &tx).is_err());
        assert!(!d.join("log").exists());
        // stopped: the run ends, and its folder goes
        script(&d.join("bin/cachy-research"), "#!/usr/bin/bash\ncd \"$KESTREL_TEST_DIR\"; mkdir -p jobs/$2; trap 'exit 130' TERM\necho 'cachy-research [0.1s]: start x' >&2\nsleep 30 2>/dev/null &\nwait\n");
        let ((tx, rx), cancel) = (mpsc::channel(), AtomicBool::new(false));
        std::thread::scope(|sc| {
            let h = sc.spawn(|| footprint(&cfg, "janex", &cancel, &tx).err());
            while !matches!(rx.recv().unwrap(), TurnEvent::Stage { label, .. } if label.starts_with("Scout VM searching")) {}
            cancel.store(true, Ordering::SeqCst);
            assert_eq!(h.join().unwrap().as_deref(), Some("stopped"));
        });
        assert_eq!(fs::read_dir(d.join("jobs")).unwrap().count(), 0);
        fs::remove_dir_all(data).unwrap();
    }
}
