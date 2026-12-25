//! `/sure` as a whole: the page asks, answers the question and takes the change back.

use super::*;
use crate::engine::testutil::mock_server;

fn call(name: &str, args: &str) -> Vec<(String, u64)> {
    let call = format!(r#"{{"index":0,"id":"c1","type":"function","function":{{"name":"{}","arguments":{}}}}}"#, name, escape_str(args));
    vec![(format!("data: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{}]}}}}]}}\n\n", call), 0), ("data: [DONE]\n\n".into(), 0)]
}

#[test]
fn a_checked_change_asks_and_can_be_undone() {
    let d = std::env::temp_dir().join(format!("kestrel-gui-sure-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("a.txt"), "bad\n").unwrap();
    std::fs::write(d.join("check.sh"), "grep -q good a.txt\n").unwrap();
    let edit = r#"{"path":"a.txt","old":"bad","new":"good"}"#;
    let port = mock_server(vec![call("edit", edit), reply(&["It said bad."], 0), reply(&["It said bad."], 0)]);
    let file = || std::fs::read_to_string(d.join("a.txt")).unwrap();
    session(Config { port, cwd: Some(d.clone()), ..laptop("sure") }, Fake::new("qwen"), &AtomicBool::new(false), |c| {
        c.send("/sure fix the text in a.txt, it is in the code of this project. tests: sh check.sh");
        c.until("the question", |p| p.state.get("confirm").is_some_and(|q| q.get("id").is_some()));
        let q = c.page.state.get("confirm").unwrap().clone();
        assert!(q.get_str("text").unwrap().contains("Your files are still as they were") && file() == "bad\n", "{:?}", q);
        thread::sleep(Duration::from_millis(1100));
        assert_eq!(ok(c.act(&format!(r#"{{"do":"confirm","id":{},"yes":true}}"#, q.get("id").unwrap().to_json()))), OK);
        c.until_idle();
        c.catch_up();
        let answer = c.page.texts("answer").last().unwrap().to_string();
        assert!(file() == "good\n" && answer.starts_with("It said bad.") && answer.contains("**Checked:**") && !answer.contains("RESULT"), "{}", answer);
        c.send("/undo");
        c.catch_up();
        assert_eq!(file(), "bad\n");
    });
    let _ = std::fs::remove_dir_all(d);
}
