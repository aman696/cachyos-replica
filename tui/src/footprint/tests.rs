//! Whole runs against a fake search engine and fake pages; everybody in them is made up.

use super::*;
use crate::engine::testutil::{mock_server_log, sse_delta};
use crate::json;
use crate::memory::Memory;
use crate::web::testutil::{fake_searx, fake_site};
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

const Q: &str = "\"Jane Example\" janex about: Pune";

type Log = Arc<Mutex<Vec<String>>>;

struct World {
    web: Web,
    searched: Log,
    opened: Log,
    cfg: Config,
    data: PathBuf,
}

/// Results by site, for every search that names Jane or one of her usernames.
fn world(tag: &str) -> World {
    let data = std::env::temp_dir().join(format!("kestrel-foot-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    let hit = |u: &str, t: &str, s: &str| format!(r#"{{"url":"http://{}","title":"{}","content":"{}"}}"#, u, t, s);
    let (port, searched) = fake_searx(move |q| {
        let mut r = Vec::new();
        if q.contains("Jane Example") || q.contains("\"janex\"") {
            r.push(hit("github.com/janex", "janex", "janex has 3 repositories"));
            r.push(hit("school.example.org/results", "Results of friend@example.org", "Jane Example, Pune"));
            r.push(hit("other.example.org/jane", "Jane Example, dentist", "Jane Example is a dentist"));
            r.push(hit("linked.example.org/me", "Robots", "Jane Example builds robots"));
            r.push(hit("gone.example.org/x", "Gone", "Jane Example of Pune, call +91 98765 43210"));
            r.push(hit("www.linkedin.com/authwall?x=1", "Jane Example", "Jane Example"));
        }
        if q.contains("jx_paints") {
            r.push(hit("forum.example.org/u/jx_paints", "jx_paints", ""));
            r.push(hit("nothing.example.org/", "Nothing", ""));
        }
        if q.contains("dentist_jane") || q.contains("third_name") {
            r.push(hit("wrong.example.org/", "WRONG", ""));
        }
        format!("[{}]", r.join(","))
    });
    let opened: Log = Default::default();
    let log = opened.clone();
    let socks = fake_site(move |req| {
        let path = req.split_whitespace().nth(1).unwrap_or("");
        let host = req.lines().find_map(|l| l.strip_prefix("Host: ")).unwrap_or("").trim();
        log.lock().unwrap().push(format!("{}{}", host, path));
        let body = match host {
            "github.com" => "<title>janex</title><p>janex</p><p>Jane Example. Mail jane.private@example.com or 12 Rose Street, Pune 411001</p><p>password: hunter2</p><img alt='Jane Example' src='/me.png'><a href='http://x.com/jx_paints'>x</a><a href='http://linked.example.org/me'>mine</a>",
            "school.example.org" => "<title>Results of friend@example.org</title><p>First: Jane Example, Pune, born 12 May 1999, phone +91 98765 43210</p><p>third@example.org:hunter3</p>",
            "other.example.org" => "<title>Jane Example, dentist</title><p>Jane Example is a dentist in Mumbai, call 98111 22333</p><a href='http://x.com/dentist_jane'>x</a>",
            "forum.example.org" => "<title>jx_paints</title><p>jx_paints likes robots</p><a href='http://github.com/third_name'>me</a>",
            "nothing.example.org" => "<p>nothing about anybody</p>",
            _ => return ("404 Not Found\r\nContent-Type: text/html".into(), "no".into()),
        };
        ("200 OK\r\nContent-Type: text/html".into(), body.into())
    });
    let web = Web { search_port: port, socks, js_bin: None, pdf_bin: None, pictures: true, ..Default::default() };
    let cfg = Config { chat: true, no_model: true, memory: Some(Memory::open(data.clone())), ..Default::default() };
    World { web, searched, opened, cfg, data }
}

/// Runs it; `answer` replies to the question (None: Esc). `stop_at`: Esc when this stage appears.
fn go(w: &mut World, ask: Ask, answer: Option<bool>, stop_at: &str) -> (Vec<TurnEvent>, Vec<String>) {
    let cancel = AtomicBool::new(false);
    let (tx, rx) = mpsc::channel();
    let (mut evs, mut asked, mut open) = (Vec::new(), Vec::new(), Vec::new());
    let (cfg, web) = (&w.cfg, &mut w.web);
    std::thread::scope(|sc| {
        let cancel = &cancel;
        sc.spawn(move || run_with(cfg, web, ask, cancel, &tx));
        for e in rx {
            match e {
                TurnEvent::Confirm(q, reply) => {
                    asked.push(q);
                    match answer {
                        Some(yes) => reply.send(yes).unwrap(),
                        None => cancel.store(true, Ordering::SeqCst),
                    }
                    open.push(reply);
                }
                e => {
                    if matches!(&e, TurnEvent::Stage { id, .. } if *id == stop_at) {
                        cancel.store(true, Ordering::SeqCst);
                    }
                    evs.push(e);
                }
            }
        }
    });
    (evs, asked)
}

fn check(q: &str) -> Ask {
    Ask::Check(Query::parse(q).unwrap())
}

fn text(evs: &[TurnEvent]) -> String {
    evs.iter().filter_map(|e| if let TurnEvent::Token(t) = e { Some(t.as_str()) } else { None }).collect()
}

/// All files below, with their bytes.
fn files(d: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() { out.extend(files(&p)) } else { out.push((p.clone(), std::fs::read(&p).unwrap())) }
    }
    out
}

fn holds(bytes: &[u8], word: &str) -> bool {
    bytes.windows(word.len()).any(|w| w.eq_ignore_ascii_case(word.as_bytes()))
}

#[test]
fn a_whole_run_groups_masks_and_follows_one_hop() {
    let mut w = world("run");
    let (evs, asked) = go(&mut w, check(Q), Some(true), "");
    assert!(matches!(evs.last(), Some(TurnEvent::Idle)), "{:?}", evs);
    assert!(asked.len() == 1 && asked[0].contains("\"Jane Example\", janex (about: Pune)") && asked[0].contains("adult who agreed") && !asked[0].contains("onion"), "{:?}", asked);
    let md = text(&evs);
    let part = |a: &str, b: &str| md.split(a).nth(1).unwrap().split(b).next().unwrap().to_string();
    let (profiles, mentions, contact, namesakes) = (part("## 1.", "## 2."), part("## 2.", "## 3."), part("## 3.", "## 4."), part("## 5.", "## What"));
    assert!(profiles.contains("<http://github.com/janex>") && profiles.contains("the username janex") && !profiles.contains("dentist"), "{}", md);
    assert!(mentions.contains("school.example.org/results") && mentions.contains("together with \"Pune\"") && mentions.contains("the page was not read"), "{}", md);
    assert!(mentions.contains("linked.example.org/me") && mentions.contains("a likely profile links to it, github.com/janex"), "{}", md);
    assert!(contact.contains("j•••@example.com") && contact.contains("[address: street and number hidden], Pune") && contact.contains("+91 ••••• ••210") && contact.contains("[birth date hidden]") && contact.contains("photo on this page"), "{}", md);
    assert!(namesakes.contains("dentist") && namesakes.contains("forum.example.org/u/jx_paints") && namesakes.contains("only the name jx_paints from github.com/janex"), "{}", md);
    assert!(md.contains("Not searched. In a VM mode") && md.contains("does not mean that nothing is there") && md.contains("## What you can do"));
    // masked in the text, the titles and the JSON; the dentist's number is nobody's business
    let json = String::from_utf8(files(&w.data.join("footprints")).into_iter().find(|f| f.0.extension().unwrap() == "json").unwrap().1).unwrap();
    assert_eq!(json::parse(&json).unwrap().get("groups").unwrap().as_arr().unwrap().len(), 5);
    for t in [&md, &json] {
        for hidden in ["jane.private", "Rose Street", "411001", "98765 43210", "friend@", "12 May", "hunter", "third@", "98111", "me.png"] {
            assert!(!t.contains(hidden), "{} in {}", hidden, t);
        }
    }
    // one hop, and only from a likely page
    let (searched, opened) = (w.searched.lock().unwrap().join("\n"), w.opened.lock().unwrap().join("\n"));
    assert!(searched.matches("\"jx_paints\"").count() == plan::MAX_SECOND && !searched.contains("dentist_jane") && !searched.contains("third_name"), "{}", searched);
    assert!(!opened.contains("wrong") && !opened.contains("authwall") && opened.matches("github.com").count() == 1, "{}", opened);
    assert!(w.searched.lock().unwrap().len() <= plan::MAX_FIRST + plan::MAX_SECOND * handles::MAX);
    std::fs::remove_dir_all(&w.data).unwrap();
}

#[test]
fn many_results_are_capped() {
    let mut w = world("cap");
    let (port, _) = fake_searx(|q| {
        let h = q.len();
        format!("[{}]", (0..8).map(|i| format!(r#"{{"url":"http://github.com/janex{}{}","title":"t","content":"janex"}},{{"url":"http://s{}-{}.example.org/janex","title":"t","content":"janex"}}"#, h, i, h, i)).collect::<Vec<_>>().join(","))
    });
    w.web.search_port = port;
    go(&mut w, check(Q), Some(true), "");
    let opened: Vec<String> = w.opened.lock().unwrap().iter().filter(|o| o.contains("/janex")).cloned().collect(); // not the archive
    assert!((10..=clear::PAGES).contains(&opened.len()) && opened.iter().filter(|o| o.starts_with("github.com")).count() <= 5, "{:?}", opened);
    std::fs::remove_dir_all(&w.data).unwrap();
}

/// The words are on the screen and in footprints/, and nowhere else.
#[test]
fn nothing_of_a_run_is_left_in_the_memory_the_chats_or_the_history() {
    use crate::ui::app::{Action, App, Block};
    let mut w = world("trace");
    let m = w.cfg.memory.as_mut().unwrap();
    m.save_turn("an old question", "an old answer", &[]).unwrap();
    m.remember("old-note", "An old note.").unwrap();
    m.recall("old");
    let mut app = App::for_tests(w.cfg.clone());
    let action = app.send_line(&format!("/footprint {}", Q)).unwrap();
    let Action::Footprint(ask) = action else { panic!("{:?}", action) };
    app.start_job();
    let (evs, _) = go(&mut w, *ask, Some(true), "");
    evs.into_iter().for_each(|e| app.apply(e));
    assert!(!app.busy && app.blocks.iter().any(|b| matches!(b, Block::Answer(t) if t.contains("Jane Example"))), "{:?}", app.blocks);
    assert!(app.history.is_empty() && app.input_hist.is_empty() && app.input.is_empty());
    assert!(!app.blocks.iter().any(|b| matches!(b, Block::User(_))), "no question of this chat");
    // the next turn is saved as always, and what Qwen gets of the chat is empty of it
    let m = w.cfg.memory.as_ref().unwrap();
    m.save_turn("what is next?", "This.", &[]).unwrap();
    assert!(crate::harness::format_history(&app.history).is_empty() && !m.recall("Jane Example").contains("janex"));
    app.history.push(crate::harness::Turn { user: "what is next?".into(), assistant: "This.".into() });
    app.blocks.push(Block::User("what is next?".into()));
    app.blocks.push(Block::Answer("This.".into()));
    let mut looked = Vec::new();
    for (p, bytes) in files(&w.data) {
        let name = p.strip_prefix(&w.data).unwrap().to_string_lossy().to_string();
        if name.starts_with("footprints/") {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
            assert!(!name.contains("jane") && holds(&bytes, "Jane Example"));
            continue;
        }
        for word in ["Jane Example", "janex", "Pune", "jx_paints", "github", "footprint"] {
            assert!(!holds(&bytes, word), "{} in {}", word, name);
        }
        looked.push(name);
    }
    assert!(looked.iter().any(|f| f.starts_with("memory.db")) && looked.iter().any(|f| f.starts_with("chats/")), "{:?}", looked);

    // the list, one of them again, and deleting for good
    app.send_line("/footprint list").unwrap();
    assert!(matches!(app.blocks.last(), Some(Block::Meta(t)) if t.contains("1  ") && t.contains("janex")), "{:?}", app.blocks.last());
    app.send_line("/OSINT show 1").unwrap();
    assert!(matches!(&app.blocks[app.blocks.len() - 2..], [Block::Meta(a), Block::Answer(b)] if a.starts_with(RESULT) && b.starts_with("# Public footprint")));
    let export = crate::gui::export::export(&app).unwrap().text;
    assert!(export.contains("what is next?") && !export.contains("Example"), "{}", export);
    for (yes, left) in [(false, 2), (true, 0)] {
        let Ok(Action::Footprint(ask)) = app.send_line("/footprint delete 1") else { panic!() };
        let (_, asked) = go(&mut w, *ask, Some(yes), "");
        assert!(asked.len() == 1 && files(&w.data.join("footprints")).len() == left, "{:?}", asked);
    }
    assert!(app.send_line("/footprint delete 1").is_ok_and(|a| a == Action::None) || app.input.is_empty());
    assert!(app.input_hist.is_empty() && app.history.len() == 1);
    std::fs::remove_dir_all(&w.data).unwrap();
}

#[test]
fn every_run_asks_and_no_ends_it_without_a_request() {
    let mut w = world("ask");
    for answer in [Some(false), None, Some(false)] {
        let (evs, asked) = go(&mut w, check(Q), answer, "");
        assert!(asked.len() == 1 && matches!(evs.last(), Some(TurnEvent::Idle)), "{:?}", evs);
    }
    // a window that is gone is no yes
    let (tx, rx) = mpsc::channel();
    drop(rx);
    run_with(&w.cfg, &mut w.web, check(Q), &AtomicBool::new(false), &tx);
    assert!(w.searched.lock().unwrap().is_empty() && w.opened.lock().unwrap().is_empty() && files(&w.data).is_empty());
    for _ in 0..2 {
        assert_eq!(go(&mut w, check(Q), Some(true), "fp-search").1.len(), 1, "a yes is not remembered");
    }
    let _ = std::fs::remove_dir_all(&w.data);
}

#[test]
fn a_stop_in_the_middle_saves_nothing() {
    for (at, most) in [("fp-search", 0), ("fp-read", 1)] {
        let mut w = world(&format!("stop{}", at));
        let (evs, _) = go(&mut w, check(Q), Some(true), at);
        assert!(matches!(evs.last(), Some(TurnEvent::Idle)) && evs.iter().any(|e| matches!(e, TurnEvent::Stage { state: StageState::Stopped, .. })) && text(&evs).is_empty(), "{:?}", evs);
        assert!(w.opened.lock().unwrap().len() <= most && files(&w.data).is_empty(), "{:?}", w.opened);
        let _ = std::fs::remove_dir_all(&w.data);
    }
}

#[test]
fn a_dead_search_or_a_dead_way_out_is_an_error() {
    let mut w = world("dead");
    w.web.socks = "127.0.0.1:1".into();
    let (evs, _) = go(&mut w, check(Q), Some(true), "");
    assert!(matches!(evs.last(), Some(TurnEvent::Error(e)) if e.contains("WARP is not running")), "{:?}", evs);
    w.web.search_port = 1;
    let (evs, _) = go(&mut w, check(Q), Some(true), "");
    assert!(matches!(evs.last(), Some(TurnEvent::Error(e)) if e.contains("search does not work")), "{:?}", evs);
    assert!(files(&w.data).is_empty());
    let _ = std::fs::remove_dir_all(&w.data);
}

#[test]
fn qwen_sees_masked_quotes_only_and_an_invented_line_is_dropped() {
    let mut w = world("lines");
    let said = |t: &str| vec![(sse_delta(None, Some(t)), 0), ("data: [DONE]\n\n".into(), 0)];
    let (port, log) = mock_server_log(vec![said("Says that Jane Example lives in Mumbai."), said("Mentions Jane Example and Pune.")]);
    w.cfg = Config { port, model: "m".into(), no_model: false, ..w.cfg.clone() };
    let md = text(&go(&mut w, check(Q), Some(true), "").0);
    assert!(md.contains("Qwen: Mentions Jane Example and Pune.") && !md.contains("lives in Mumbai"), "{}", md);
    let asked = log.lock().unwrap().join("\n");
    assert!(asked.contains("quote from a public web page") && !asked.contains("\"tools\""), "{}", asked);
    for hidden in ["jane.private", "Rose Street", "98765 43210", "hunter", "12 May"] {
        assert!(!asked.contains(hidden), "{}", hidden);
    }
    std::fs::remove_dir_all(&w.data).unwrap();
}

#[test]
fn a_dark_quote_must_stand_on_its_page_and_hold_the_word() {
    use crate::harness::{Note, PageText};
    let q = Query::parse("janex --dark").unwrap();
    let page = [PageText { url: "http://a.onion/x/".into(), text: "List: janex was  here, call +91 98765 43210".into(), title: "Dump of bob@example.org".into() }];
    let f = |quote: &str, url: &str| dark_finding(&Note { id: 1, kind: String::new(), claim: "janex lives in Pune".into(), quote: quote.into(), url: url.into(), flagged: false, mc_score: None }, &page, "janex", &q);
    let good = f("janex was here, call +91 98765 43210", "http://a.onion/x").unwrap();
    assert!(good.quote.ends_with("+91 ••••• ••210") && good.title == "Dump of b•••@example.org" && good.says.is_none() && good.group == dossier::DARK);
    assert!(f("janex was not here", "http://a.onion/x").is_none(), "invented");
    assert!(f("janex was here", "http://b.onion/").is_none(), "another page");
    assert!(f("was here", "http://a.onion/x").is_none(), "without the word");
}

#[test]
fn modes_that_may_not_start_it_are_refused_before_the_question() {
    use crate::turn::ToolScope;
    let mut w = world("modes");
    let ok = w.cfg.clone();
    let vm = |net: Option<&str>| Config { chat: false, force_net: net.map(str::to_string), ..ok.clone() };
    for (cfg, q, why) in [
        (Config { plain: true, ..ok.clone() }, Q, "not in plain mode"),
        (Config { tools: ToolScope::Web, ..ok.clone() }, Q, "not with --tools"),
        (Config { tools: ToolScope::Readonly, ..ok.clone() }, Q, "not with --tools"),
        (Config { tools: ToolScope::None, ..ok.clone() }, Q, "not with --tools"),
        (ok.clone(), "janex --dark", "/mode dark first"),
        (vm(Some("internet")), "janex --dark", "/mode dark first"),
        (vm(Some("none")), Q, "searches nothing"),
        (Config { memory: None, ..ok.clone() }, Q, "no data folder"),
    ] {
        w.cfg = cfg;
        let (evs, asked) = go(&mut w, check(q), Some(true), "");
        assert!(asked.is_empty() && matches!(&evs[..], [TurnEvent::Error(e)] if e.contains(why)), "{}: {:?}", why, evs);
    }
    std::fs::create_dir_all(w.data.join(".git")).unwrap();
    w.cfg = ok;
    assert!(matches!(&go(&mut w, check(Q), Some(true), "").0[..], [TurnEvent::Error(e)] if e.contains("git repository")));
    assert!(w.searched.lock().unwrap().is_empty());
    std::fs::remove_dir_all(&w.data).unwrap();
}
