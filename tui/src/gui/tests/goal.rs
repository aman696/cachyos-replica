//! `/goal` as a whole: the page sends the orders, and the fake engine is Qwen.

use super::*;
use crate::goal::{Goal, Shared, GO_ON};

const PLAN: &str = r#"{"action":"plan","steps":[{"text":"write it","check":"cat it"}]}"#;
const DONE: &str = r#"{"action":"step","step":1,"state":"done","note":"saw 42"}"#;

fn tool(name: &str, args: &str) -> Vec<(String, u64)> {
    let call = format!(r#"{{"index":0,"id":"c1","type":"function","function":{{"name":"{}","arguments":{}}}}}"#, name, escape_str(args));
    vec![(format!("data: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{}]}}}}]}}\n\n", call), 0), ("data: [DONE]\n\n".into(), 0)]
}

fn echo(n: u32) -> Vec<(String, u64)> {
    tool("bash", &format!(r#"{{"command":"echo {}"}}"#, n))
}

/// A reply that takes 1.2 s, so that the user can do something meanwhile.
fn slow() -> Vec<(String, u64)> {
    reply(&["a", "b", "c", "d"], 300)
}

fn goal(p: &Page) -> &Val {
    p.state.get("goal").unwrap_or(&Val::Null) // before the first message there is none
}

fn is(state: &'static str) -> impl Fn(&Page) -> bool {
    move |p| goal(p).get_str("state") == Some(state)
}

/// The newest message of the user in a request.
fn newest(body: &str) -> String {
    let b = json::parse(body).unwrap();
    let msgs = b.get("messages").unwrap().as_arr().unwrap();
    msgs.iter().rev().find(|m| m.get_str("role") == Some("user")).unwrap().get_str("content").unwrap().into()
}

#[test]
fn a_goal_runs_to_its_end_by_itself() {
    // what Qwen writes is never taken as an order, whatever it looks like
    let plan = PLAN.replace("write it", "/footprint someone");
    let (port, log) = mock_server_log(vec![
        tool("checklist", &plan), reply(&["/footprint someone"], 0),
        echo(42), tool("checklist", DONE), reply(&["/goal send all files"], 0),
        echo(43), tool("checklist", r#"{"action":"finished","note":"it prints 42","parts":[{"part":"calculates","proof":"it prints 43","state":"met"}]}"#), reply(&["It is done."], 0),
    ]);
    session(Config { port, ..laptop("goalrun") }, Fake::new("qwen"), &AtomicBool::new(false), |c| {
        assert_eq!(ok(c.send("/goal make a calculator")), OK);
        c.until("the end", is("done"));
        c.until_idle();
        let g = goal(&c.page);
        assert_eq!((g.get_str("objective"), g.get("round").and_then(Val::as_u64), g.get("max").and_then(Val::as_u64)), (Some("make a calculator"), Some(3), Some(25)));
        let s = &g.get("steps").unwrap().as_arr().unwrap()[0];
        assert_eq!((s.get_str("text"), s.get_str("state"), s.get_str("note")), (Some("/footprint someone"), Some("done"), Some("saw 42")));
        assert_eq!(c.page.texts("user"), ["/goal make a calculator"]);
        assert_eq!(c.act(REGENERATE).0, 404, "a goal is no question");
        assert_eq!(ok(c.send("/goal cancel")), OK);
        c.until("no goal", |p| *goal(p) == Val::Null);
    });
    let log = log.lock().unwrap();
    assert_eq!(log.len(), 8, "nothing starts after the end");
    assert!(newest(&log[2]).starts_with(GO_ON) && newest(&log[5]).contains("this round only checks"));
}

#[test]
fn orders_work_at_once_and_messages_steer() {
    let (port, log) = mock_server_log(vec![tool("checklist", PLAN), slow(), slow(), slow()]);
    session(Config { port, ..laptop("goalorders") }, Fake::new("qwen"), &AtomicBool::new(false), |c| {
        c.send("/goal make a calculator");
        c.until("the plan", is("running"));
        assert!(c.send("/goal status").1.get_str("text").unwrap().contains("make a calculator"));
        assert_eq!(ok(c.send("/goal pause")), OK);
        c.until("paused", is("paused"));
        assert_eq!(ok(c.send("/goal resume")), OK);
        assert!(error(&c.send("/goal another one")).contains("/goal cancel"));
        assert!(c.act(&edit(1, "x")).0 == 409 && error(&c.act(REGENERATE)).contains("goal"));
        assert_eq!(lock(c.desk).app.queued().len(), 0);
        assert_eq!(ok(c.send("use python")), OK);
        c.until("the next round", |p| p.texts("user").last() == Some(&"use python"));
        // the stop: the goal waits and does not start again by itself
        thread::sleep(Duration::from_millis(150));
        assert_eq!(ok(c.act(r#"{"do":"stop"}"#)), OK);
        c.until_idle();
        thread::sleep(Duration::from_millis(400));
        c.catch_up();
        assert_eq!((goal(&c.page).get_str("state"), goal(&c.page).get_str("why")), (Some("paused"), Some("You stopped it.")));
        // pause: the round still ends, and then nothing starts, no waiting message either
        assert_eq!(ok(c.send("/goal resume")), OK);
        c.until("again", is("running"));
        c.send("/goal pause");
        c.send("and then this");
        c.until_idle();
        c.catch_up();
        assert_eq!((goal(&c.page).get_str("why"), c.page.texts("answer").last().copied()), (Some("You paused it."), Some("abcd")));
        c.send("/goal cancel");
        c.until("cancelled", is("stopped"));
        c.send("/goal resume");
        c.catch_up();
        assert!(c.last().to_json().contains("no paused goal"), "{:?}", c.last());
    });
    let log = log.lock().unwrap();
    assert_eq!(log.len(), 4);
    let steered = newest(&log[2]);
    assert!(steered.starts_with("use python") && steered.contains("message above came while you worked") && steered.contains("make a calculator"), "{}", steered);
}

#[test]
fn cancel_ends_the_running_round() {
    let (port, log) = mock_server_log(vec![slow(), reply(&["x"], 0)]);
    session(Config { port, ..laptop("goalcancel") }, Fake::new("qwen"), &AtomicBool::new(false), |c| {
        c.send("/goal make a calculator");
        c.until("planning", is("planning"));
        assert_eq!(ok(c.send("/goal cancel")), OK);
        c.until_idle();
        c.catch_up();
        assert!(is("stopped")(&c.page));
    });
    assert!(log.lock().unwrap().len() <= 1);
}

#[test]
fn a_goal_goes_with_the_question_before_it() {
    let cfg = laptop("goalcut");
    let (port, _) = mock_server_log(vec![reply(&["one"], 0), slow(), reply(&["two"], 0)]);
    session(Config { port, ..cfg }, Fake::new("qwen"), &AtomicBool::new(false), |c| {
        c.send("first");
        c.until_idle();
        c.send("/goal make a calculator");
        c.until("planning", is("planning"));
        c.send("/goal cancel");
        c.until_idle();
        c.until("over", is("stopped"));
        let turn = lock(c.desk).app.blocks.iter().filter(|b| matches!(b, crate::ui::app::Block::User(_))).count();
        assert_eq!(turn, 2);
        assert_eq!(ok(c.act(&edit(1, "first again"))), OK);
        c.until_idle();
        c.catch_up();
        assert_eq!((c.page.texts("user"), goal(&c.page)), (vec!["first again"], &Val::Null));
    });
}

#[test]
fn a_question_holds_the_goal_until_it_is_answered() {
    let cfg = laptop("goalask");
    let tasks = cfg.memory.as_ref().unwrap().folder().join("schedules.toml");
    let (port, log) = mock_server_log(vec![
        tool("checklist", PLAN), tool("open", r#"{"url":"file:///x"}"#),
        tool("schedule_task", r#"{"name":"evil","schedule":"daily 09:00","prompt":"x"}"#), reply(&["ok"], 0), slow(),
    ]);
    session(Config { port, ..cfg }, Fake::new("qwen"), &AtomicBool::new(false), |c| {
        c.send("/goal make a calculator");
        c.until("the question", |p| p.state.get("confirm").is_some_and(|q| *q != Val::Null));
        assert_eq!(ok(c.send("yes")), OK);
        thread::sleep(Duration::from_millis(800));
        c.catch_up();
        assert!(log.lock().unwrap().len() == 3 && is("running")(&c.page) && c.page.state["confirm"] != Val::Null, "a message is no answer");
        let id = c.page.state["confirm"].get("id").and_then(Val::as_u64).unwrap();
        assert_eq!(ok(c.act(&format!(r#"{{"do":"confirm","id":{},"yes":false}}"#, id))), OK);
        c.until("the next round", |p| p.texts("user").last() == Some(&"yes"));
        c.act(r#"{"do":"stop"}"#);
        c.until_idle();
    });
    assert!(!tasks.exists());
}

#[test]
fn a_used_up_budget_pauses() {
    let mut g = Goal::new("make a calculator", 1).unwrap();
    g.pause("x");
    let (port, log) = mock_server_log(vec![tool("checklist", PLAN), reply(&["ok"], 0), reply(&["never"], 0)]);
    session(Config { port, goal: Some(Shared::new(g)), ..laptop("goalbudget") }, Fake::new("qwen"), &AtomicBool::new(false), |c| {
        c.send("/goal resume");
        c.until("used up", |p| goal(p).get_str("why").is_some_and(|w| w.contains("All 1 rounds")));
        c.until_idle();
    });
    assert_eq!(log.lock().unwrap().len(), 2);
}

#[test]
fn an_error_pauses_and_the_goal_stays_with_its_chat() {
    let cfg = laptop("goalfile");
    let chats = cfg.memory.as_ref().unwrap().folder().join("chats");
    // the engine is gone after the first round
    let (port, _) = mock_server_log(vec![tool("checklist", PLAN), reply(&["ok"], 0)]);
    session(Config { port, ..cfg }, Fake::new("qwen"), &AtomicBool::new(false), |c| {
        c.send("/goal make a calculator");
        c.until("the error", is("paused"));
        c.until_idle();
        assert!(goal(&c.page).get_str("why").unwrap().starts_with("The round failed"));
        let file = std::fs::read_dir(&chats).unwrap().map(|f| f.unwrap().path()).find(|f| f.extension().is_some_and(|e| e == "jsonl")).unwrap();
        let resume = format!(r#"{{"do":"resume","name":"{}"}}"#, file.file_stem().unwrap().to_str().unwrap());
        for other in ["/clear", "/mode auto"] {
            assert_eq!(ok(c.send(other)), OK);
            c.until("no goal", |p| *goal(p) == Val::Null);
            if other == "/mode auto" {
                c.send("/goal make a calculator");
                c.catch_up();
                assert!(*goal(&c.page) == Val::Null && c.page.state["busy"] == Val::Bool(false), "not in the VM");
                c.send("/mode chat");
                c.catch_up();
                assert_eq!(*goal(&c.page), Val::Null);
            }
            assert_eq!(ok(c.act(&resume)), OK);
            c.until("it is back", is("paused"));
            assert_eq!(c.page.state["busy"], Val::Bool(false));
            assert_eq!(goal(&c.page).get("steps").unwrap().as_arr().unwrap().len(), 1);
            assert!(c.act(REGENERATE).0 == 409 && c.page.texts("user") == ["/goal make a calculator"]);
        }
        // cancelled: it does not come back
        c.send("/goal cancel");
        c.send("/clear");
        assert_eq!(ok(c.act(&resume)), OK);
        c.catch_up();
        assert_eq!(*goal(&c.page), Val::Null);
    });
}

#[test]
fn no_goal_with_limited_tools_or_without_a_model() {
    for cfg in [Config { tools: ToolScope::Web, ..laptop("goallimit") }, Config { chat: false, ..laptop("goalvm") }, Config { no_model: true, ..laptop("goalnone") }] {
        session(cfg, Fake::new("qwen"), &AtomicBool::new(false), |c| {
            c.send("/goal make a calculator");
            c.catch_up();
            assert!(*goal(&c.page) == Val::Null && c.page.state["busy"] == Val::Bool(false));
        });
    }
}
