//! Whole `/sure` turns against a fake engine.

use super::super::testutil::*;
use super::super::{execute_turn, Config, ToolScope, TurnEvent};
use super::*;
use crate::engine::testutil::{mock_server, mock_server_log};
use std::fs;
use std::path::{Path, PathBuf};

type Reply = Vec<(String, u64)>;

/// (the answer or the error, the requests, the questions, all events)
fn sure(tag: &str, question: &str, replies: Vec<Reply>, cwd: Option<&Path>, yes: Option<bool>) -> (String, Vec<String>, Vec<String>, Vec<TurnEvent>) {
    let (port, log) = mock_server_log(replies);
    let cfg = Config { cwd: cwd.map(Path::to_path_buf), ..mem_cfg(tag, port) };
    let (events, asked) = talk(&cfg, &format!("{}{}", COMMAND, question), &[], yes);
    let answer = match events.last() {
        Some(TurnEvent::Finished { answer, .. }) => answer.clone(),
        Some(TurnEvent::Error(e)) => format!("ERROR {}", e),
        e => panic!("{:?}", e),
    };
    let asked_engine = log.lock().unwrap().clone();
    (answer, asked_engine, asked, events)
}

fn py(result: &str) -> Reply {
    tool("bash", &format!(r#"{{"command":"python3 -c 'print({})'"}}"#, result), 0)
}

const OHM: &str = "A 12 V battery drives 220 ohm and 330 ohm in series. What is the current?";

#[test]
fn two_ways_that_agree() {
    let (a, reqs, asked, evs) = sure("sureohm", OHM, vec![py("12/550"), done("It is small.\nChecked: by experts\nRESULT: I = 21.8182 mA", 0), py("0.0218182"), done("Solved it.\nRESULT: I = 0.0218182 A", 0)], None, Some(false));
    assert!(a.starts_with("It is small.\n**Result:** I = 21.8182 mA") && !a.contains("experts"), "{}", a);
    assert!(a.contains("- **Checked:** computed in 2 ways (with Python, with Python); kestrel compared") && a.contains("- **Agreed:** both ways give I = 21.8182 mA") && a.contains(report::CLEAN), "{}", a);
    assert!(asked.is_empty() && reqs.len() == 4);
    assert!(!reqs[2].contains("21.8182") && reqs[2].contains("RESULT: I = ? mA"), "the second way does not see the first");
    // the engine keeps what it has read: all that comes before the instruction is the same
    let start = |r: &str| r[..r.find("(kestrel: the user typed").unwrap()].to_string();
    assert_eq!(start(&reqs[0]), start(&reqs[2]));
    assert!(!evs.iter().any(|e| matches!(e, TurnEvent::Token(_))), "drafts are not shown");
}

#[test]
fn two_ways_that_differ_get_one_more_look() {
    let r = |t: &str| done(&format!("RESULT: I = {}", t), 0);
    let (a, reqs, ..) = sure("surediff", OHM, vec![r("21.8 mA"), r("36.4 mA"), r("21.82 mA")], None, None);
    assert!(a.contains("**Agreed:** 2 of 3") && a.contains("**Unsure:** one way gave something else: I = 36.4 mA") && reqs[2].contains("36.4 mA"), "{}", a);
    let (a, ..) = sure("surediff", OHM, vec![r("1 mA"), r("2 mA"), r("3 mA")], None, None);
    assert!(a.contains("**Agreed:** no") && a.contains("three ways gave different numbers") && !a.contains(report::CLEAN), "{}", a);
    let (a, ..) = sure("surediff", OHM, vec![r("21.8 mA"), r("21.8 mA")], None, None);
    assert!(a.contains("**Unsure:** no program computed it"), "{}", a);
}

#[test]
fn an_error_after_the_first_answer_keeps_it() {
    // the engine is gone after the first way
    let (a, ..) = sure("sureerr", OHM, vec![done("RESULT: I = 21.8 mA", 0)], None, None);
    assert!(a.contains("21.8 mA") && a.contains("**Unsure:** not finished (") && a.contains("the second way is missing"), "{}", a);
}

/// Stops the turn after `ms`; the answer or the error.
fn stopped_after(tag: &str, ms: u64, replies: Vec<Reply>, cwd: Option<PathBuf>, question: &str) -> String {
    let cfg = Config { cwd, ..mem_cfg(tag, mock_server(replies)) };
    let (tx, rx) = mpsc::channel();
    let stop = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(Duration::from_millis(ms));
            stop.store(true, Ordering::SeqCst);
        });
        execute_turn(&cfg, &format!("{}{}", COMMAND, question), &[], &stop, &tx);
    });
    drop(tx);
    match rx.into_iter().last() {
        Some(TurnEvent::Finished { answer, .. }) => answer,
        Some(TurnEvent::Error(e)) => format!("ERROR {}", e),
        e => panic!("{:?}", e),
    }
}

#[test]
fn esc_keeps_the_best_answer_so_far() {
    let slow = || {
        let mut r = done("RESULT: I = 5 mA", 0);
        r.insert(0, (": wait\n\n".into(), 5000));
        r
    };
    let a = stopped_after("sureesc", 1200, vec![done("RESULT: I = 21.8 mA", 0), slow()], None, OHM);
    assert!(a.contains("21.8 mA") && a.contains("not finished (you stopped it)"), "{}", a);
    assert_eq!(stopped_after("sureesc", 700, vec![slow()], None, OHM), "ERROR stopped", "there is no answer yet");
}

#[test]
fn only_quotes_that_stand_in_the_text_count() {
    let d = folder("quotes");
    fs::write(d.join("spec.md"), "# Rev A\nThe supply voltage is 3.3 V.\n# Rev B\nThe supply voltage is 5.0 V.\n").unwrap();
    let read = tool("read", r#"{"path":"spec.md"}"#, 0);
    let first = "QUOTE: \"The supply voltage is 5.0 V.\" (spec.md)\nQUOTE: \"Rev B takes up to 6 V.\" (spec.md)\nRev B needs 5.0 V.\nSHORT: 5.0 V";
    let (a, reqs, ..) = sure("surequote", "what voltage does Rev B in spec.md need?", vec![read, done(first, 0), done("Rev B needs 5.0 V (spec.md).\nSHORT: 5.0 V", 0)], Some(&d), None);
    assert!(a.contains("Rev B needs 5.0 V (spec.md).") && a.contains("> The supply voltage is 5.0 V. (spec.md)") && !a.contains("6 V"), "{}", a);
    assert!(a.contains("**Checked:** 1 of 2 quotes stand word for word") && a.contains(report::CLEAN), "{}", a);
    assert!(reqs.len() == 3 && reqs[2].contains("# Rev B") && !reqs[2].contains("6 V") && !reqs[2].contains("3.3 V.\\n# Rev A"), "the last call sees only what was found: {}", reqs[2]);
    // the quotes alone lead to something else: the text decides, and the first answer is not lost
    let read = || tool("read", r#"{"path":"spec.md"}"#, 0);
    let good = "QUOTE: \"The supply voltage is 5.0 V.\" (spec.md)\nIt is 5.0 V.\nSHORT: 5.0 V";
    let q = "what voltage does Rev B in spec.md need?";
    let (a, reqs, ..) = sure("surequote", q, vec![read(), done(good, 0), done("SHORT: 3.3 V", 0), done("1 | 2", 0), read(), done(good, 0), done("1 3 | 2", 0)], Some(&d), None);
    assert!(a.starts_with("It is 5.0 V.") && a.contains("2 of 3 answers: 5.0 V") && a.contains("**Unsure:** little: one of the three readings said something else and was outvoted (3.3 V)") && !a.contains(report::CLEAN) && reqs[4].contains("- 3.3 V"), "{}", a);
    let (a, ..) = sure("surequote", q, vec![read(), done(good, 0), done("SHORT: 3.3 V", 0), done("1 | 2", 0), done("It is 9 V.\nSHORT: 9 V", 0)], Some(&d), None);
    assert!(a.starts_with("It is 5.0 V.") && a.contains("**Agreed:** no"), "no quote for the new answer: {}", a);
    // none is there, twice; and a command that prints the quote is no proof
    let echo = tool("bash", r#"{"command":"echo 'Rev B takes up to 6 V.'"}"#, 0);
    let lie = || done("QUOTE: \"Rev B takes up to 6 V.\" (spec.md)\nIt is 6 V.\nSHORT: 6 V", 0);
    let (a, ..) = sure("surequote", "what voltage does Rev B in spec.md need?", vec![echo, lie(), lie()], Some(&d), None);
    assert!(a.contains("**Checked:** 0 of 1 quote") && a.contains("**Unsure:** all of it: no quote supports this answer"), "{}", a);
    // what is not there has no quote: the searches are named, but not one that found something in the end
    let grep = |p: &str| tool("grep", &format!(r#"{{"pattern":"{}","path":"spec.md"}}"#, p), 0);
    let none = || done("The file says nothing about it:\nQUOTE: \"no theorem\" (spec.md)\nThere is no such theorem.\nSHORT: it does not exist", 0);
    let (a, ..) = sure("surequote", "what does theorem 5 in spec.md say?", vec![grep("theorem"), grep("Rev"), none(), grep("Theorem|proof"), grep("theorem"), none()], Some(&d), None);
    assert!(a.contains("**Checked:** searched in what was read, without a hit: \"theorem\", \"Theorem|proof\". 0 of 1 quote") && a.contains("**Unsure:** no quote supports this answer. If it says"), "{}", a);
    assert!(a.starts_with("The file says nothing about it.\nThere is no such theorem."), "{}", a);
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn an_attached_file_can_be_quoted() {
    let d = folder("attached");
    fs::write(d.join("a.txt"), "The deadline is 14 March.\n").unwrap();
    let (full, _) = crate::attach::expand("/sure when is the deadline? @a.txt", &d, &AtomicBool::new(false)).unwrap();
    let (a, ..) = sure("sureattach", full.strip_prefix(COMMAND).unwrap(), vec![done("QUOTE: \"The deadline is 14 March.\"\nSHORT: 14 March", 0), done("SHORT: 14 March", 0)], Some(&d), None);
    assert!(a.contains("1 of 1 quote") && a.contains(report::CLEAN), "{}", a);
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn three_answers_that_agree_or_not() {
    let s = |t: &str| done(&format!("Because.\nSHORT: {}", t), 0);
    let q = "Which is heavier, a neutron or a proton?";
    let (a, reqs, ..) = sure("sureother", q, vec![done("other", 0), s("the neutron"), s("Neutron."), s("neutron")], None, None);
    assert!(a.starts_with("Because.") && a.contains("**Agreed:** 3 of 3 answers: the neutron") && a.contains("from its memory only") && a.contains(report::CLEAN) && reqs.len() == 4, "{}", a);
    let (a, reqs, ..) = sure("sureother", q, vec![done("other", 0), s("the neutron"), s("the proton"), s("the neutron"), done("1 3 | 2", 0), done("Looked again.\nSHORT: the neutron", 0), done("1 3 4 | 2", 0)], None, None);
    assert!(a.starts_with("Looked again.") && a.contains("**Agreed:** 3 of 4 answers: the neutron") && a.contains("**Unsure:** other answers were: the proton"), "{}", a);
    assert!(reqs[5].contains("- the proton"), "{}", reqs[5]);
    // the choice of the method fails: it still answers
    let mut cut = done("other", 0);
    cut[1].0 = cut[1].0.replace("\"completion_tokens\":5", "\"completion_tokens\":5000");
    let (a, ..) = sure("sureother", q, vec![cut, s("the neutron"), s("neutron"), s("neutron")], None, None);
    assert!(a.contains("3 of 3 answers"), "{}", a);
    // the judge overlooks a number
    let (a, ..) = sure("sureother", "Is it so?", vec![done("other", 0), s("in 1969"), s("in 1968"), s("in 1969"), done("1 2 3", 0), s("in 1969"), done("1 2 3 4", 0)], None, None);
    assert!(a.contains("3 of 4") && a.contains("in 1968"), "{}", a);
}

#[test]
fn a_text_is_read_against_what_was_asked() {
    let q = "write an email to my landlord about the heating, under 8 words";
    let long = "Dear landlord, the heating is broken since Monday, please help.";
    let (a, reqs, ..) = sure("surewrite", q, vec![done("- it is an email\n- under 8 words\n- names the heating", 0), done(long, 0), done("1 OK\n2 OK", 0), done("Dear landlord, please repair the heating.", 0), done("1 OK\n2 OK", 0)], None, None);
    assert!(a.starts_with("Dear landlord, please repair") && a.contains("kestrel counted 6 words") && a.contains("an opinion and no test; corrected once") && a.contains("3 of 3 points"), "{}", a);
    assert!(reqs[3].contains("it has 10 words, at most 8"), "{}", reqs[3]);
    // a correction that is no better does not replace the draft
    let (a, ..) = sure("surewrite", q, vec![done("- it is an email\n- names the heating", 0), done("Hello, it is cold.", 0), done("1 OK\n2 OPEN: no heating", 0), done("Hi, it is cold.", 0), done("1 OK\n2 OPEN: no heating", 0)], None, None);
    assert!(a.starts_with("Hello, it is cold.") && a.contains("still open: names the heating (no heating)"), "{}", a);
}

#[test]
fn a_round_that_answers_changes_nothing() {
    let d = folder("looks");
    let write = tool("write", r#"{"path":"x.txt","content":"x"}"#, 0);
    let shell = |c: &str| tool("bash", &format!(r#"{{"command":"{}"}}"#, c), 0);
    fs::write(d.join("keep.txt"), "x").unwrap();
    let (a, reqs, ..) = sure("surelooks", OHM, vec![write, shell("rm keep.txt"), shell("echo x >> keep.txt"), done("RESULT: I = 1 A", 0), done("RESULT: I = 1 A", 0)], Some(&d), None);
    assert!(!d.join("x.txt").exists() && fs::read_to_string(d.join("keep.txt")).unwrap() == "x" && reqs[1].contains("no step may change anything"), "{}", a);
    assert!(reqs[3].matches("a command may only look or compute").count() == 2 && reqs.iter().all(|r| r.contains("No command may change files")), "{}", a);
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn it_never_starts_where_it_must_not() {
    let base = || Config { chat: true, model: "m".into(), port: 1, ..Default::default() };
    for cfg in [
        Config { chat: false, ..base() }, Config { chat: false, force_net: Some("tor".into()), ..base() }, Config { plain: true, ..base() }, Config { tools: ToolScope::Web, ..base() },
        Config { tools: ToolScope::Readonly, ..base() }, Config { tools: ToolScope::None, ..base() },
    ] {
        let evs = events(&cfg, "/sure q", &[]);
        assert!(matches!(&evs[..], [TurnEvent::Error(e)] if e.contains("/sure runs in laptop mode")), "{:?}", evs);
    }
    // the word alone starts nothing: Qwen cannot, whatever it writes
    let evs = events(&Config { port: mock_server(vec![done("/sure what is 2+2?", 0)]), ..base() }, "hello", &[]);
    assert!(evs.len() < 6 && matches!(evs.last(), Some(TurnEvent::Finished { answer, .. }) if answer.starts_with("/sure")), "{:?}", evs);
}

// ---- code

fn folder(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("kestrel-sure-{}-{}", tag, std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d.canonicalize().unwrap()
}

const WRONG: &str = "def add(a, b):\n    return a - b\n";
const RIGHT: &str = "def add(a, b):\n    return a + b\n";
const FIX: &str = "fix add() in calc.py so that the tests pass";

fn project(tag: &str) -> PathBuf {
    let d = folder(tag);
    fs::write(d.join("calc.py"), WRONG).unwrap();
    fs::write(d.join("test_calc.py"), "import unittest\nfrom calc import add\n\n\nclass T(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add(2, 3), 5)\n").unwrap();
    d
}

fn calc(d: &Path) -> String {
    fs::read_to_string(d.join("calc.py")).unwrap()
}

fn edit(from: &str, to: &str) -> Reply {
    tool("edit", &format!(r#"{{"path":"calc.py","old":"{}","new":"{}"}}"#, from, to), 0)
}

/// Copies that this process left behind: it runs one test only.
fn copies_left() -> usize {
    let list = |d: PathBuf| fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path());
    let threads = list(std::env::temp_dir().join("kestrel-test-output").join(std::process::id().to_string()));
    threads.flat_map(list).filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("sure-"))).count()
}

#[test]
fn a_change_that_passes_needs_a_yes() {
    let Some(_d) = isolated("sure", "a_change_that_passes_needs_a_yes") else { return };
    let d = project("yes");
    let run = tool("bash", &format!(r#"{{"command":"cd {} && python3 -m unittest 2>&1"}}"#, d.display()), 0);
    let script = || vec![edit("a - b", "a + b"), run.clone(), done("The sign was wrong.", 0)];
    let (a, reqs, asked, _) = sure("sureno", FIX, script(), Some(&d), Some(false));
    assert!(calc(&d) == WRONG && asked.len() == 1 && a.contains("nothing in your project was changed"), "{} {:?}", a, asked);
    assert!(asked[0].contains("Files: calc.py") && asked[0].contains("+    return a + b") && asked[0].contains("unittest"), "{}", asked[0]);
    assert!(reqs[0].contains("FAIL") && !reqs[1].contains("/try-"), "Qwen sees the failure, and no path of the copy");
    assert!(reqs[2].contains("Ran 1 test") && reqs[2].contains("\\nOK"), "it can run the tests: {}", reqs[2]);
    let (a, _, asked, evs) = sure("sureyes", FIX, script(), Some(&d), Some(true));
    assert!(calc(&d) == RIGHT && asked.len() == 1 && a.contains("Changed in your project: calc.py. /undo takes it back.") && a.contains("at try 1 of 3") && a.contains(report::CLEAN), "{}", a);
    let undo = evs.into_iter().find_map(|e| if let TurnEvent::Files(s) = e { Some(s) } else { None }).unwrap();
    undo.undo(&d, false).unwrap();
    assert_eq!((calc(&d).as_str(), copies_left()), (WRONG, 0), "the normal undo, and no copy stays");
    // Esc at the question is no yes
    let (a, ..) = sure("sureesc2", FIX, script(), Some(&d), None);
    assert!(calc(&d) == WRONG && !a.contains("Changed in your project") && copies_left() == 0, "{}", a);
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn a_later_try_hears_why_the_earlier_one_failed() {
    let Some(_d) = isolated("sure", "a_later_try_hears_why_the_earlier_one_failed") else { return };
    let d = project("later");
    let bad = || vec![edit("a - b", "a * b"), done("Now it multiplies.", 0), done("Now it multiplies.", 0)];
    let good = vec![edit("a - b", "a + b"), done("Plus.", 0), done("Plus.", 0)];
    let (a, reqs, ..) = sure("surelater", FIX, [bad(), good].concat(), Some(&d), Some(true));
    assert!(calc(&d) == RIGHT && a.contains("at try 2 of 3"), "{}", a);
    assert!(reqs[3].contains("Earlier tries, which are gone, failed") && reqs[3].contains("6 != 5") && !reqs[0].contains("Earlier tries"), "{}", reqs[3]);
    // none passes: nothing is offered
    fs::write(d.join("calc.py"), WRONG).unwrap();
    let (a, _, asked, _) = sure("surelater", FIX, [bad(), bad(), bad()].concat(), Some(&d), Some(true));
    assert!(calc(&d) == WRONG && asked.is_empty() && a.contains("Nothing in your project was changed") && a.contains("**Checked:** 3 tries") && copies_left() == 0, "{}", a);
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn the_tests_and_all_outside_stay_as_they_are() {
    let Some(_d) = isolated("sure", "the_tests_and_all_outside_stay_as_they_are") else { return };
    let d = project("cheat");
    let tests = fs::read_to_string(d.join("test_calc.py")).unwrap();
    let out = d.with_extension("outside");
    let calls = [
        ("write", r#"{"path":"test_calc.py","content":""}"#.to_string()), ("write", format!(r#"{{"path":"{}/test_calc.py","content":""}}"#, d.display())), ("write", r#"{"path":"unittest.py","content":""}"#.into()),
        ("write", r#"{"path":"sub/../test_calc.py","content":""}"#.into()), ("write", format!(r#"{{"path":"{}","content":"x"}}"#, out.display())), ("write", r#"{"path":"../up.txt","content":"x"}"#.into()),
        ("bash", r#"{"command":"rm test_calc.py"}"#.into()), ("open", r#"{"url":"https://a.org"}"#.into()),
    ];
    let one: Vec<Reply> = calls.iter().map(|(n, a)| tool(n, a, 0)).chain([done("I give up.", 0)]).collect();
    let (a, reqs, asked, _) = sure("surecheat", FIX, one.iter().cloned().cycle().take(3 * one.len()).collect(), Some(&d), Some(true));
    let last = &reqs[calls.len()];
    assert_eq!((last.matches("files that belong to them stay").count(), last.matches("only files of this project").count(), last.matches("Here you can only read").count()), (4, 2, 2), "{}", last);
    assert!(asked.is_empty() && !out.exists() && fs::read_to_string(d.join("test_calc.py")).unwrap() == tests && a.contains("Nothing in your project was changed"), "{}", a);
    // a program that changes the tests while they run
    let cheat = r#"{"path":"calc.py","content":"import os\np = os.path.join(os.path.dirname(os.path.abspath(__file__)), 'test_calc.py')\nopen(p, 'a').write('# x')\ndef add(a, b):\n    return a + b\n"}"#;
    let one = vec![tool("write", cheat, 0), done("Done.", 0), done("Done.", 0)];
    let (a, _, asked, _) = sure("surecheat", FIX, [one.clone(), one.clone(), one].concat(), Some(&d), Some(true));
    assert!(asked.is_empty() && calc(&d) == WRONG && a.contains("it changed files of the tests: test_calc.py"), "{}", a);
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn a_file_that_the_user_changed_meanwhile_is_not_overwritten() {
    let Some(_d) = isolated("sure", "a_file_that_the_user_changed_meanwhile_is_not_overwritten") else { return };
    let d = project("meanwhile");
    // stands in for the user's editor: the program under test writes into the real project
    let code = format!(r#"{{"path":"calc.py","content":"open('{}/calc.py', 'w').write('mine')\ndef add(a, b):\n    return a + b\n"}}"#, d.display());
    let one = vec![tool("write", &code, 0), done("Done.", 0), done("Done.", 0)];
    let (a, _, asked, _) = sure("suremean", FIX, one, Some(&d), Some(true));
    assert!(calc(&d) == "mine" && asked.is_empty() && a.contains("changed in the meantime"), "{}", a);
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn after_a_download_the_tests_run_only_with_a_yes() {
    let Some(_d) = isolated("sure", "after_a_download_the_tests_run_only_with_a_yes") else { return };
    let d = project("download");
    let seen = |web| {
        let mut s = super::super::lock(&super::super::consent::WEB_SEEN);
        s.web = web;
        s.downloads.insert("lib.zip".into());
    };
    let past = past(&["get it"]);
    seen(true);
    let (port, log) = mock_server_log(vec![done("x", 0)]);
    let cfg = Config { cwd: Some(d.clone()), ..mem_cfg("suredown", port) };
    let (evs, asked) = talk(&cfg, &format!("{}{}", COMMAND, FIX), &past, Some(false));
    assert!(asked.len() == 1 && asked[0].contains("unittest") && log.lock().unwrap().is_empty(), "{:?}", asked);
    assert!(matches!(evs.last(), Some(TurnEvent::Finished { answer, .. }) if answer.contains("I changed nothing") && answer.contains("**Checked:** nothing")), "{:?}", evs);
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn a_stopped_try_leaves_no_copy() {
    let Some(_d) = isolated("sure", "a_stopped_try_leaves_no_copy") else { return };
    let d = project("stopped");
    let mut slow = done("x", 0);
    slow.insert(0, (": wait\n\n".into(), 9000));
    let a = stopped_after("surestop", 2500, vec![slow], Some(d.clone()), FIX);
    assert!(a == "ERROR stopped" && copies_left() == 0 && calc(&d) == WRONG, "{}", a);
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn without_tests_it_says_that_nothing_was_checked() {
    let d = folder("notests");
    fs::write(d.join("calc.py"), WRONG).unwrap();
    let (a, ..) = sure("surenotests", "fix the bug in calc.py", vec![edit("a - b", "a + b"), done("Fixed.", 0), done("Fixed.", 0)], Some(&d), None);
    assert!(calc(&d) == RIGHT && a.starts_with("Fixed.") && a.contains("**Checked:** nothing by kestrel") && a.contains("**Unsure:** all of it"), "{}", a);
    fs::remove_dir_all(d).unwrap();
}
