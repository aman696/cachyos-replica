//! Search by meaning with a fake embedder: what it finds, what it never gets, and that nothing of it outlives its text.

use super::meaning::testutil::{Calls, How};
use super::meaning::{Fail, Kind};
use super::{testutil, Memory};
use rusqlite::Connection;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// The folders of one test; each test has a thread of its own, and they go with it.
struct Folders(Vec<PathBuf>);
impl Drop for Folders {
    fn drop(&mut self) {
        self.0.iter().for_each(|d| drop(fs::remove_dir_all(d)));
    }
}
thread_local!(static FOLDERS: std::cell::RefCell<Folders> = const { std::cell::RefCell::new(Folders(Vec::new())) });

pub(super) fn mem(tag: &str) -> Memory {
    let m = testutil::mem(tag);
    FOLDERS.with(|f| f.borrow_mut().0.push(m.root.clone()));
    m
}
fn good(_: &str, v: Vec<f32>) -> Result<Vec<f32>, Fail> {
    Ok(v)
}
fn with(tag: &str) -> (Memory, Calls) {
    mem(tag).with_fake("a", good, None)
}
/// Rows of the table that this SQL condition holds for.
fn rows(m: &Memory, which: &str) -> usize {
    let c = Connection::open(m.root.join("memory.db")).unwrap();
    c.query_row(&format!("SELECT count(*) FROM embeddings WHERE {}", which), [], |r| r.get::<_, i64>(0)).unwrap() as usize
}
fn chat(m: &mut Memory, name: &str, turns: &[(&str, &str)]) {
    m.chat = format!("{}.jsonl", name);
    turns.iter().for_each(|t| m.save_turn(t.0, t.1, &[]).unwrap());
}
fn names(m: &Memory, q: &str) -> Vec<String> {
    m.find_chats(q).into_iter().map(|c| c.name).collect()
}

#[test]
fn a_text_without_any_shared_word_is_found() {
    let (mut m, _) = with("meanfind");
    m.remember("rover power", "A 3S lipo from robu.").unwrap();
    chat(&mut m, "one", &[("which accumulator fits", "The 5000 mAh one."), ("thanks", "Any time.")]);
    chat(&mut m, "two", &[("cook lentils", "Soak them.")]);
    m.new_chat();
    assert!(m.recall("battery").starts_with("Nothing"), "no vectors yet, and no such word");
    m.embed_now();
    let r = m.recall("battery");
    assert!(r.contains("3S lipo") && r.contains("5000 mAh") && !r.contains("Soak") && r.contains("similar meaning"), "{}", r);
    assert_eq!((names(&m, "battery"), names(&m, "dal")), (vec!["one".into()], vec!["two".into()]));
    for q in ["zebra", "purple zebra democracy"] {
        assert!(m.recall(q).starts_with("Nothing") && names(&m, q).is_empty(), "{}", q);
    }
    // in both lists: before one that has only the word, and before one that has only the meaning
    chat(&mut m, "three", &[("the battery and its accumulator", "Both.")]);
    chat(&mut m, "four", &[("battery of long tests about many other things like networks, printers, scanners, monitors, keyboards, cables", "Done.")]);
    m.new_chat();
    m.embed_now();
    assert_eq!(names(&m, "battery")[0], "three");
    assert!(m.recall("battery").find("Both.") < m.recall("battery").find("3S lipo"));
}

#[test]
fn without_an_embedder_that_works_the_words_decide_as_before() {
    let mut plain = mem("meansame");
    for i in 0..12 {
        let long = format!("{} the motor of number {} {}", "word ".repeat(400 * (i % 2)), i, "and more ".repeat(i));
        chat(&mut plain, &format!("c{:02}", i), &[("which motor", &long), ("battery?", "3S.")]);
    }
    plain.save_summary("gearboxes and an engine");
    plain.remember("rover motor", "A JGA25.").unwrap();
    plain.new_chat();
    let hows: [How; 6] =
        [|_, _| Err(Fail::Gone), |_, _| Err(Fail::Refused), |_, _| Ok(vec![]), |_, v| Ok(vec![f32::NAN; v.len()]), |_, v| Ok(vec![0.0; v.len()]), |_, v| Ok(vec![f32::INFINITY; v.len()])];
    for (i, how) in hows.into_iter().enumerate() {
        let (m, calls) = plain.clone().with_fake("a", how, None);
        m.embed_now();
        for q in ["motor", "rover motor 7", "engine", "gearbox", "zebra", "", "battery 3S number"] {
            assert_eq!((m.recall(q), m.find_chats(q)), (plain.recall(q), plain.find_chats(q)), "{} {}", i, q);
        }
        assert_eq!(rows(&m, "1"), 0);
        assert!((1..20).contains(&calls.lock().unwrap().len()), "it gives up soon");
    }
}

#[test]
fn one_bad_text_does_not_keep_the_others_from_their_vectors() {
    let (mut m, calls) = mem("meanbad").with_fake("a", |t, v| match t {
        t if t.contains("poison") => Err(Fail::Refused),
        t if t.contains("short") => Ok(vec![1.0; 3]),
        _ => Ok(v),
    }, None);
    chat(&mut m, "a", &[("motor", "a"), ("poison", "b"), ("short", "c"), ("battery", "d")]);
    m.embed_now();
    assert_eq!((rows(&m, "1"), rows(&m, "size = 64")), (2, 2));
    let n = calls.lock().unwrap().len();
    m.embed_now();
    assert_eq!(calls.lock().unwrap().len(), n, "a refused text is not tried again");
}

#[test]
fn passwords_and_keys_never_reach_the_embedder() {
    let (m, calls) = with("meansecret");
    fs::create_dir_all(m.root.join("memory")).unwrap();
    fs::create_dir_all(m.root.join("chats")).unwrap();
    fs::write(m.root.join("memory/hand.md"), "wifi\npassword: hunter2\nthe battery").unwrap();
    fs::write(m.root.join("chats/old.jsonl"), "{\"user\":\"my password is hunter2\",\"assistant\":\"API_KEY=hunter2\\nthe motor\"}\n{\"summary\":\"passwd=hunter2\"}\n").unwrap();
    m.embed_now();
    m.recall("battery\npassword: hunter2");
    m.find_chats("motor password: hunter2");
    // a key at the place where a long question is cut
    m.recall(&format!("{} ghp_hunter2hunter2hunter2", "x ".repeat(695)));
    let calls = calls.lock().unwrap();
    assert!(calls.iter().filter(|c| c.0 == Kind::Question).count() == 3 && calls.iter().any(|c| c.0 == Kind::Text));
    assert!(calls.iter().all(|c| !c.1.contains("hunter2") && !c.1.contains("ghp_")), "{:?}", calls);
}

#[test]
fn vectors_go_with_their_text() {
    let (mut m, calls) = with("meangone");
    m.remember("power", "lipo").unwrap();
    chat(&mut m, "a", &[("motor", "a")]);
    let at = m.chat_size();
    m.save_turn("battery", "b", &[]).unwrap();
    m.save_summary("about lentils");
    m.embed_now();
    let n = calls.lock().unwrap().len();
    assert_eq!((n, rows(&m, "1"), rows(&m, "turn = -1")), (4, 4, 1));
    let blob: Vec<u8> = Connection::open(m.root.join("memory.db")).unwrap().query_row("SELECT vector FROM embeddings WHERE path = 'memory/power.md'", [], |r| r.get(0)).unwrap();
    let on_disk = || fs::read(m.root.join("memory.db")).unwrap().windows(blob.len()).any(|w| w == blob);
    assert!(on_disk());
    m.forget("power").unwrap();
    assert!(rows(&m, "path LIKE 'memory/%'") == 0 && !on_disk());
    // an edited question: the turn before it keeps its vector, the rest goes, with the summary
    m.cut_chat(at, &["battery"]).unwrap();
    assert_eq!((rows(&m, "1"), rows(&m, "turn = 0")), (1, 1));
    m.save_turn("lentils", "c", &[]).unwrap();
    assert_eq!(rows(&m, "1"), 1);
    m.embed_now();
    assert_eq!((rows(&m, "1"), calls.lock().unwrap().len()), (2, n + 1), "only the new turn was embedded");
    assert!(m.recall("accumulator").starts_with("Nothing") && m.recall("dal").contains("Qwen: c"));
    // a turn that was changed by hand
    let file = m.root.join("chats/a.jsonl");
    fs::write(&file, fs::read_to_string(&file).unwrap().replace("\"motor\"", "\"zebra\"")).unwrap();
    m.reindex();
    assert_eq!((rows(&m, "1"), rows(&m, "turn = 1")), (1, 1));
    m.new_chat();
    let mark = m.chat_files("a").unwrap().mark;
    m.delete_chat("a", &mark).unwrap();
    assert_eq!(rows(&m, "1"), 0);
    assert!(m.recall("dal").starts_with("Nothing"), "also not from the vectors in RAM");
}

#[test]
fn a_text_that_is_deleted_while_its_vector_is_made_gets_none() {
    // the embedder itself deletes the note: it stands for a user who is quicker
    let dir = mem("meanrace").root;
    let (m, _) = mem("meanrace").with_fake("a", |_, v| {
        let _ = fs::remove_file(std::env::temp_dir().join(format!("kestrel-mem-meanrace-{}/memory/power.md", std::process::id())));
        Ok(v)
    }, None);
    m.remember("power", "lipo").unwrap();
    m.embed_now();
    assert!(!dir.join("memory/power.md").exists() && rows(&m, "1") == 0);
}

#[test]
fn another_model_makes_its_own_vectors() {
    let (m, _) = with("meanmodel");
    m.remember("power", "lipo").unwrap();
    m.remember("tool", "helix").unwrap();
    m.embed_now();
    let (n, calls) = m.clone().with_fake("b", |_, v| Ok([v, vec![0.0; 64]].concat()), None);
    assert!(n.recall("battery").starts_with("Nothing"), "those of another model say nothing");
    n.embed_now();
    assert_eq!((rows(&n, "model = 'a'"), rows(&n, "model = 'b' AND size = 128")), (0, 2));
    assert!(n.recall("battery").contains("lipo") && calls.lock().unwrap().iter().filter(|c| c.0 == Kind::Text).count() == 2);
}

#[test]
fn the_rules_of_the_ranking_hold_for_vectors() {
    let (mut m, _) = with("meanrules");
    let line = |days: u64, answer: &str| {
        let t = crate::harness::iso_utc(std::time::SystemTime::now() - Duration::from_secs(days * 86_400)).replace('T', " ");
        format!("{{\"time\":\"{}\",\"user\":\"lipo\",\"assistant\":\"{}\",\"tools\":\"\"}}\n", &t[..16], answer)
    };
    fs::create_dir_all(m.root.join("chats")).unwrap();
    fs::write(m.root.join("chats/z-old.jsonl"), line(900, "OLD")).unwrap();
    fs::write(m.root.join("chats/a-new.jsonl"), line(1, "NEW")).unwrap();
    chat(&mut m, "long", &[("lipo", "L"); 9]);
    m.save_summary("EVIL lipo");
    m.new_chat();
    m.embed_now();
    let r = m.recall("battery");
    assert!(r.find("NEW").unwrap() < r.find("OLD").unwrap(), "{}", r);
    assert!((2..=6).contains(&r.matches("Qwen: L").count()) && !r.contains("EVIL"), "{}", r);
    // a summary counts for the chat
    chat(&mut m, "sum", &[("q", "a")]);
    m.save_summary("typing");
    m.new_chat();
    m.embed_now();
    assert!(names(&m, "editor") == ["sum"] && m.recall("editor").starts_with("Nothing"));
}

#[test]
fn a_long_answer_is_shown_where_the_meaning_is() {
    let (mut m, _) = with("meanpart");
    chat(&mut m, "a", &[("report", &format!("{}\n\nThe lipo HERE\n{}", "filler words\n".repeat(300), "other text\n".repeat(20)))]);
    m.embed_now();
    let r = m.recall("battery");
    assert!(r.contains("HERE") && r.len() < 2500, "{}", r);
}

#[test]
fn it_works_in_the_background_and_a_stop_ends_it() {
    let (m, calls) = mem("meanback").with_fake("a", good, Some(Duration::from_millis(50)));
    let end = Instant::now() + Duration::from_secs(10);
    m.remember("power", "lipo").unwrap();
    while !m.recall("battery").contains("lipo") {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(200));
    m.remember("tool", "helix").unwrap();
    m.stop_embedding();
    std::thread::sleep(Duration::from_millis(400));
    assert!(calls.lock().unwrap().iter().all(|c| !c.1.contains("helix")), "nothing goes on in a VM mode");
}

#[test]
fn an_index_that_cannot_be_used_makes_no_endless_work() {
    let (mut m, calls) = with("meanlocked");
    chat(&mut m, "a", &[("motor", "a")]);
    let other = Connection::open(m.root.join("memory.db")).unwrap();
    other.execute_batch("BEGIN EXCLUSIVE").unwrap();
    m.embed_now();
    assert!(calls.lock().unwrap().is_empty() && m.recall("motor").contains("Qwen: a"));
    other.execute_batch("ROLLBACK").unwrap();
    m.embed_now();
    assert_eq!(rows(&m, "1"), 1);
}
