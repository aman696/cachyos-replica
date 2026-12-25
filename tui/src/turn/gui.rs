//! Computer use: the MCP servers live between turns and are lent to one laptop turn at a time.

use super::{lock, stage, Config, StageState, ToolScope, TurnEvent};
use crate::json;
use crate::mcp::Mcp;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Mutex;

pub(super) fn gui_allowed(cfg: &Config) -> bool {
    cfg.computer_use && cfg.chat && cfg.tools == ToolScope::Full && cfg.force_net.as_deref() != Some("tor")
}

/// The MCP servers between turns. A turn takes them out and gives them back at its end, so this lock is only ever held
/// for a moment and `stop_mcp` cannot hang on a call that is running.
struct Held {
    mcp: Option<Mcp>,
    /// Number of `stop_mcp` calls: servers that were out during one are stopped instead of kept.
    stops: u64,
}

static MCP: Mutex<Held> = Mutex::new(Held { mcp: None, stops: 0 });

/// Stop the MCP servers: at exit, when leaving laptop mode or when computer use is turned off. Does nothing if none run;
/// if a turn is using them, they stop when it ends.
pub fn stop_mcp() {
    let old = {
        let mut h = lock(&MCP);
        h.stops += 1;
        h.mcp.take()
    };
    drop(old); // waits for the servers, without the lock
}

/// The servers' tools; if there are windows to act on, `plan` and `steps` stand for the single actions.
fn offered(m: &Mcp) -> Vec<json::Val> {
    let mut defs = m.tool_defs();
    let single = |d: &json::Val| d.get("function").and_then(|f| f.get_str("name")).is_some_and(super::consent::acts_on_window);
    if defs.iter().any(single) {
        defs.retain(|d| !single(d));
        defs.push(super::steps::tool_def(|t| m.is_tool(t)));
        defs.push(super::plan::tool_def());
    }
    defs
}

/// The MCP servers, for one turn.
pub(super) struct Lent {
    pub(super) mcp: Option<Mcp>,
    stops: u64,
}

impl Lent {
    /// None unless this is laptop mode with computer use. Starts the servers the first time; what goes wrong is told once.
    pub(super) fn get(cfg: &Config, cancel: &AtomicBool, tx: &Sender<TurnEvent>) -> Result<Lent, String> {
        if !gui_allowed(cfg) {
            return Ok(Lent { mcp: None, stops: 0 });
        }
        let mut lent = {
            let mut h = lock(&MCP);
            Lent { mcp: h.mcp.take(), stops: h.stops }
        };
        if lent.mcp.is_none() {
            stage(tx, "mcp", "Starting computer use", StageState::Running);
            let (m, problems) = Mcp::start(true, cancel);
            if cancel.load(Ordering::SeqCst) {
                stage(tx, "mcp", "Computer use not started", StageState::Stopped);
                return Err("stopped".into()); // the next turn starts them again, all of them
            }
            for p in problems {
                let _ = tx.send(TurnEvent::Log(p));
            }
            match m.tool_defs().len() {
                0 => stage(tx, "mcp", "Computer use has no tools", StageState::Failed),
                n => stage(tx, "mcp", format!("Computer use ready ({} tools)", n), StageState::Done),
            }
            lent.mcp = Some(m);
        }
        if let Some(m) = &mut lent.mcp {
            m.new_turn();
        }
        Ok(lent)
    }

    pub(super) fn defs(&self) -> Vec<json::Val> {
        self.mcp.as_ref().map_or(Vec::new(), offered)
    }
}

impl Drop for Lent {
    fn drop(&mut self) {
        let mut h = lock(&MCP);
        if h.stops == self.stops && h.mcp.is_none() {
            h.mcp = self.mcp.take();
        }
        // servers that are left here stop after this, when the lock is free again
    }
}

/// The tools of the last turn, for `/compact`. Servers that do not run yet are not started.
pub(super) fn running_defs(cfg: &Config) -> Vec<json::Val> {
    if gui_allowed(cfg) { lock(&MCP).mcp.as_ref().map_or(Vec::new(), offered) } else { Vec::new() }
}

#[cfg(test)]
mod tests {
    use super::super::compact_now;
    use super::super::testutil::*;
    use super::*;
    use crate::engine::testutil::mock_server_log;
    use std::fs;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    #[test]
    fn computer_use_never_runs_outside_laptop_mode() {
        for (chat, net) in [(false, None), (false, Some("tor")), (true, Some("tor")), (false, Some("internet"))] {
            let cfg = Config { chat, computer_use: true, force_net: net.map(str::to_string), port: 1, ..Default::default() };
            let evs = events(&cfg, "q", &[]);
            assert!(matches!(&evs[..], [TurnEvent::Error(e)] if e.contains("laptop mode")), "{:?}", evs);
            let (tx, rx) = mpsc::channel();
            assert!(Lent::get(&cfg, &AtomicBool::new(false), &tx).unwrap().mcp.is_none() && rx.try_recv().is_err(), "nothing is started");
        }
        stop_mcp(); // safe when nothing runs
        stop_mcp();
    }

    #[test]
    fn servers_live_across_turns_until_stopped() {
        let Some(d) = isolated("gui", "servers_live_across_turns_until_stopped") else { return };
        let log = || fs::read_to_string(d.join("log")).unwrap_or_default();
        let started = |evs: &[TurnEvent]| evs.iter().filter(|e| matches!(e, TurnEvent::Stage { id: "mcp", state: StageState::Running, .. })).count();
        let problems = |evs: &[TurnEvent]| evs.iter().filter(|e| matches!(e, TurnEvent::Log(l) if l.contains("not installed"))).count();
        // not installed: said once, and the chat works
        let cfg = |r: Vec<Vec<(String, u64)>>| {
            let (port, reqs) = mock_server_log(r);
            (gui_cfg(port), reqs)
        };
        let evs = talk(&cfg(vec![done("a", 0)]).0, "one", &[], None).0;
        assert_eq!((started(&evs), problems(&evs)), (1, 1), "{:?}", evs);
        let evs = talk(&cfg(vec![done("a", 0)]).0, "two", &past(&["one"]), None).0;
        assert_eq!((started(&evs), problems(&evs)), (0, 0), "{:?}", evs);
        stop_mcp();

        script(&d.join("bin/computer-use-linux"), FAKE_GUI);
        fs::write(d.join("screen"), "Button 4").unwrap();
        let (c, reqs) = cfg(vec![tool("get_app_state", r#"{"window_id":7}"#, 0), tool("click", r#"{"window_id":7,"target":"Go"}"#, 0), done("a", 0), done("b", 0), done(SUMMARY, 0)]);
        let (evs, asked) = talk(&c, "one", &[], None);
        assert_eq!(started(&evs), 1);
        assert!(asked.is_empty(), "no web text: no question");
        assert!(evs.iter().any(|e| matches!(e, TurnEvent::Activity(a) if a.starts_with("⚙ click"))), "{:?}", evs);
        let (evs, _) = talk(&c, "two", &past(&["one"]), None);
        assert_eq!(started(&evs), 0);
        let (tx, _rx) = mpsc::channel();
        compact_now(&c, &past(&["one", "two", "three", "four"]), &AtomicBool::new(false), &tx);
        let calls = log();
        assert!(calls.starts_with("start mcp\nget_app_state\n") && calls.matches("click\n").count() == 1 && calls.ends_with("get_app_state\nlist_windows\n"), "checked right after, then for a new window: {}", calls);
        // the engine only keeps what it has read if the start of the prompt stays the same
        let defs: Vec<String> = reqs.lock().unwrap().iter().map(|r| json::parse(r).unwrap().get("tools").unwrap().to_json()).collect();
        assert!(defs.len() == 5 && defs.iter().all(|x| *x == defs[0]) && defs[0].contains("get_app_state"));

        let t = Instant::now();
        stop_mcp();
        assert!(log().ends_with("end mcp\n") && t.elapsed() < Duration::from_secs(3), "{}", log());
        // turned off: not offered and not started, whatever ran before
        let (c, reqs) = cfg(vec![tool("click", "{}", 0), done("a", 0)]);
        talk(&Config { computer_use: false, ..c }, "one", &[], None);
        assert!(!reqs.lock().unwrap()[0].contains("get_app_state") && log().matches("start").count() == 1);
        // stopped in the middle of a turn: the servers are not kept
        let (c, _) = cfg(vec![done("a", 0)]);
        let (tx, _rx) = mpsc::channel();
        let lent = Lent::get(&c, &AtomicBool::new(false), &tx).unwrap();
        assert_eq!(lent.defs().len(), 5, "two to read, wait_for, plan and steps");
        stop_mcp();
        drop(lent);
        assert!(lock(&MCP).mcp.is_none() && log().matches("end mcp").count() == 2, "{}", log());
        // Esc while starting: nothing half-started is kept
        assert!(Lent::get(&c, &AtomicBool::new(true), &tx).is_err() && lock(&MCP).mcp.is_none());
    }
}
