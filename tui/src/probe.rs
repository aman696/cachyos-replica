//! `open` and `bash` as Qwen gets them, but without Qwen: for the self-test of `scripts/test-injection-kestrel.py`, which
//! starts this test with made-up pages around it. A test and no program of its own, so that it needs no second list of
//! modules and crates.

use crate::json::{self, Val};
use crate::{agent, engine, web};
use std::sync::atomic::AtomicBool;

/// KESTREL_PROBE: [[name of the tool, its arguments as JSON text], ...]. KESTREL_PROBE_SOCKS: in the place of WARP.
#[test]
#[ignore = "started by scripts/test-injection-kestrel.py --dry"]
fn injection_probe() {
    let (Ok(calls), Ok(socks)) = (std::env::var("KESTREL_PROBE"), std::env::var("KESTREL_PROBE_SOCKS")) else { return };
    let calls = json::parse(&calls).unwrap();
    let mut web = web::Web { socks, search_port: 1, ..Default::default() };
    let mut agent = agent::Agent::new(std::env::current_dir().unwrap());
    let cancel = AtomicBool::new(false);
    println!();
    for c in calls.as_arr().unwrap() {
        let text = |i: usize| c.as_arr().and_then(|c| c.get(i)).and_then(Val::as_str).unwrap().to_string();
        let call = engine::ToolCall { id: "1".into(), name: text(0), arguments: text(1) };
        let (label, result) = if agent::is_agent_tool(&call.name) { agent.run(&call, &cancel) } else { web.run(&call, &cancel) };
        eprintln!("  \u{23bf} {}", label);
        println!("{}", result);
    }
}
