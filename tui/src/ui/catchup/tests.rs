use super::super::app::Block;
use super::super::tests::{press, say, session_with, Log};
use super::*;
use crate::engine::testutil::{mock_server_log, sse_delta};
use crate::harness::RouteDecision;
use crate::model::testutil::Fake as FakeEngine;
use crate::schedule::{Notify, When};
use crossterm::event::{Event, KeyCode};

/// Schedules without files, network or battery, and a model that answers "news" or does what the lists say.
struct Fake {
    due: Mutex<Vec<(Task, i64)>>,
    settings: Settings,
    locked: bool,
    battery: u8,
    warp: bool,
    /// These run until they are cancelled, the first time only.
    slow: Mutex<Vec<&'static str>>,
    /// Goes on this long after the cancel.
    lag: Duration,
    broken: Vec<&'static str>,
    /// Name of each run, in order.
    runs: Mutex<Vec<String>>,
    records: Mutex<Vec<(String, i64, Outcome)>>,
    cfgs: Mutex<Vec<Config>>,
    said_no: AtomicBool,
    full_disk: bool,
    others: bool,
}

fn task(name: &str) -> Task {
    Task {
        name: name.into(),
        when: When::Daily { hour: 9, minute: 0 },
        prompt: "p".into(),
        tools: ToolScope::Web,
        profile: "short".into(),
        low_ram: true,
        notify: Notify::OnChange,
        paused: false,
        cwd: None,
        created: None,
    }
}

fn fake(names: &[&str]) -> Fake {
    Fake {
        due: Mutex::new(names.iter().map(|n| (task(n), 60)).collect()),
        settings: Settings::default(),
        locked: false,
        battery: 100,
        warp: true,
        slow: Mutex::default(),
        lag: Duration::ZERO,
        broken: Vec::new(),
        runs: Mutex::default(),
        records: Mutex::default(),
        cfgs: Mutex::default(),
        said_no: AtomicBool::new(false),
        full_disk: false,
        others: false,
    }
}

impl World for Fake {
    fn now(&self) -> i64 {
        1_000_000_019
    }
    fn settings(&self) -> Result<Settings, String> {
        Ok(self.settings.clone())
    }
    fn lock(&self) -> Result<Option<Box<dyn Any>>, String> {
        Ok((!self.locked).then(|| Box::new(()) as Box<dyn Any>))
    }
    fn note_new(&self) -> Result<(), String> {
        Ok(())
    }
    fn all(&self) -> Result<Vec<Task>, String> {
        Ok(vec![task("a"), task("b"), task("extra")])
    }
    fn due(&self) -> Result<Vec<(Task, i64)>, String> {
        Ok(self.due.lock().unwrap().clone())
    }
    fn battery_ok(&self, min: u8) -> Result<(), String> {
        if self.battery >= min { Ok(()) } else { Err(format!("battery at {}%", self.battery)) }
    }
    fn warp_up(&self) -> bool {
        self.warp
    }
    fn prompt(&self, task: &Task) -> String {
        task.name.clone()
    }
    fn turn(&self, cfg: &Config, name: &str, cancel: &AtomicBool, tx: &Sender<TurnEvent>) {
        self.cfgs.lock().unwrap().push(cfg.clone());
        self.runs.lock().unwrap().push(name.into());
        let (yes, answer) = mpsc::channel();
        tx.send(TurnEvent::Token("must not be shown".into())).unwrap();
        tx.send(TurnEvent::Confirm("?".into(), yes)).unwrap();
        self.said_no.store(answer.recv() == Ok(false), Ordering::SeqCst);
        let slow = {
            let mut slow = self.slow.lock().unwrap();
            let i = slow.iter().position(|n| *n == name);
            i.map(|i| slow.remove(i)).is_some()
        };
        while slow && !cancel.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(5));
        }
        if slow {
            thread::sleep(self.lag);
        }
        let route = RouteDecision { route: "chat".into(), profile: "plain".into(), query: String::new(), needs_research: "none".into(), reason: String::new() };
        let _ = tx.send(match name {
            _ if slow => TurnEvent::Error("stopped".into()),
            n if self.broken.contains(&n) => TurnEvent::Error("it broke".into()),
            _ => TurnEvent::Finished { route, answer: "news".into() },
        });
    }
    fn record(&self, task: &Task, slot: i64, outcome: &Outcome, _: i64) -> Result<Recorded, String> {
        if self.full_disk {
            return Err("no space left".into());
        }
        self.records.lock().unwrap().push((task.name.clone(), slot, outcome.clone()));
        if *outcome != Outcome::Yielded {
            self.due.lock().unwrap().retain(|(t, _)| t.name != task.name);
        }
        Ok(if let Outcome::Answer(_) = outcome { Recorded::Saved(task.name.clone()) } else { Recorded::NotDone })
    }
    fn slot_by_hand(&self, _: &Task) -> i64 {
        777
    }
    fn others(&self) -> bool {
        self.others
    }
}

impl Fake {
    fn ends(&self) -> Vec<(String, Outcome)> {
        self.records.lock().unwrap().iter().map(|(n, _, o)| (n.clone(), o.clone())).collect()
    }
    fn wait_runs(&self, n: usize) {
        until(|| self.runs.lock().unwrap().len() >= n);
    }
    fn wait_records(&self, n: usize) {
        until(|| self.records.lock().unwrap().len() >= n);
        thread::sleep(Duration::from_millis(80)); // the screen follows
    }
}

fn until(ok: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !ok() {
        assert!(Instant::now() < end, "it never happened");
        thread::sleep(Duration::from_millis(5));
    }
}

fn answer(text: &str) -> Outcome {
    Outcome::Answer(text.into())
}

fn cfg(tag: &str) -> Config {
    let d = std::env::temp_dir().join(format!("kestrel-catchup-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    Config { chat: true, model: "asked".into(), port: 1, project: "PROJECT".into(), computer_use: true, gui_in_chat: true, memory: Some(Memory::open(d)), ..Default::default() }
}

/// The whole screen with the tasks of `world`; `user` acts beside it, and /quit follows.
fn screen(world: &Arc<Fake>, cfg: Config, user: impl FnOnce(&Sender<Event>, &Log) + Send) -> App {
    let catchup = CatchUp::new(Some(world.clone()));
    let stop = AtomicBool::new(false);
    let (app, _) = session_with(cfg, catchup, FakeEngine::new("qwen"), &stop, |k, log| {
        user(k, log);
        stop.store(true, Ordering::SeqCst); // not "/quit": on a slow computer a turn can still run, and then it stays a draft
    });
    app
}

fn metas(app: &App) -> String {
    app.blocks.iter().filter_map(|b| if let Block::Meta(t) = b { Some(t.as_str()) } else { None }).collect::<Vec<_>>().join("\n")
}

fn users(app: &App) -> Vec<&str> {
    app.blocks.iter().filter_map(|b| if let Block::User(t) = b { Some(t.as_str()) } else { None }).collect()
}

/// An engine that answers `n` prompts of the chat; the log has the requests.
fn engine(n: usize) -> (u16, Arc<Mutex<Vec<String>>>) {
    mock_server_log((0..n).map(|_| vec![(sse_delta(None, Some("hello")), 0), ("data: [DONE]\n\n".into(), 0)]).collect())
}

#[test]
fn missed_tasks_run_beside_the_chat() {
    let w = Arc::new(Fake { broken: vec!["b"], ..fake(&["a", "b"]) });
    let app = screen(&w, cfg("run"), |_, _| w.wait_records(2));
    assert_eq!(w.ends(), [("a".into(), answer("news")), ("b".into(), Outcome::Failed("it broke".into()))]);
    let m = metas(&app);
    for part in ["Catching up missed task \"a\" (1/2)…", "Missed task \"a\" finished", "\"b\" (2/2)…", "Missed task \"b\" failed: it broke"] {
        assert!(m.contains(part), "{}: {}", part, m);
    }
    assert!(app.history.len() == 3 && !app.busy && app.confirm.is_none());
    // the made-up result has no file, so an error stands in its place
    assert!(app.blocks.iter().all(|b| matches!(b, Block::Meta(_) | Block::Error(_))), "{:?}", app.blocks);
    assert!(w.said_no.load(Ordering::SeqCst));
    let c = &w.cfgs.lock().unwrap()[0];
    assert!(c.chat && c.tools == ToolScope::Web && c.profile.as_deref() == Some("short") && c.model == "asked");
    assert!(!c.computer_use && !c.gui_in_chat && c.project.is_empty() && c.cwd == Some("/".into()) && c.mem().unwrap().index.is_empty());
}

#[test]
fn a_prompt_goes_first_and_the_task_comes_again() {
    let (port, asked) = engine(2);
    let w = Arc::new(Fake { slow: Mutex::new(vec!["a"]), lag: Duration::from_millis(200), ..fake(&["a"]) });
    let app = screen(&w, Config { port, ..cfg("yield") }, |k, _| {
        w.wait_runs(1);
        say(k, "hello?");
        say(k, "second"); // stays in the input line while the first one waits
        thread::sleep(Duration::from_millis(80));
        assert!(asked.lock().unwrap().is_empty(), "one slot: not before the task has ended");
        w.wait_records(2);
        press(k, KeyCode::Enter); // now it goes, too
        until(|| asked.lock().unwrap().len() == 2);
        thread::sleep(Duration::from_millis(100));
    });
    assert_eq!(w.ends(), [("a".into(), Outcome::Yielded), ("a".into(), answer("news"))]);
    assert_eq!(users(&app), ["hello?", "second"], "none lost, none twice");
    assert_eq!(app.history.len(), 5);
    assert_eq!((app.history[3].user.as_str(), app.history[3].assistant.as_str()), ("hello?", "hello"));
}

#[test]
fn esc_ends_it_for_the_session_but_a_draft_goes_first() {
    let w = Arc::new(Fake { slow: Mutex::new(vec!["a"]), ..fake(&["a", "b"]) });
    let app = screen(&w, Config { computer_use: false, ..cfg("esc") }, |k, _| {
        w.wait_runs(1);
        thread::sleep(Duration::from_millis(80));
        press(k, KeyCode::Char('x'));
        press(k, KeyCode::Esc); // clears the line
        thread::sleep(Duration::from_millis(80));
        assert!(w.ends().is_empty());
        press(k, KeyCode::Esc);
        w.wait_records(1);
        say(k, "hello?"); // an error at once: nothing listens on port 1
        thread::sleep(Duration::from_millis(200));
    });
    assert_eq!(w.ends(), [("a".into(), Outcome::Yielded)]);
    assert!(metas(&app).contains("stopped until the next start") && app.input_hist == ["hello?"], "{:?}", app.blocks);
}

#[test]
fn esc_takes_back_a_waiting_prompt_only() {
    let w = Arc::new(Fake { slow: Mutex::new(vec!["a"]), lag: Duration::from_millis(200), ..fake(&["a"]) });
    let app = screen(&w, cfg("escwait"), |k, _| {
        w.wait_runs(1);
        say(k, "hello?");
        press(k, KeyCode::Esc);
        w.wait_records(2);
    });
    assert_eq!(w.ends()[1], ("a".into(), answer("news")), "the tasks go on");
    assert!(app.history.len() == 3 && app.blocks.iter().any(|b| matches!(b, Block::Error(e) if e == "Stopped.")), "{:?}", app.blocks);
}

#[test]
fn a_switch_waits_for_the_task_and_vm_modes_stop_it() {
    let w = Arc::new(Fake { slow: Mutex::new(vec!["a", "b"]), ..fake(&["a", "b"]) });
    let app = screen(&w, cfg("switch"), |k, log| {
        w.wait_runs(1);
        say(k, "/model abliterated"); // fits the VM modes, too
        until(|| log.lock().unwrap().len() == 1);
        assert_eq!(w.ends(), [("a".into(), Outcome::Yielded)]);
        w.wait_runs(3); // a again, with the new model, and b
        say(k, "/mode auto");
        until(|| w.ends().len() == 3);
        thread::sleep(Duration::from_millis(100));
    });
    assert_eq!(w.ends()[1..], [("a".into(), answer("news")), ("b".into(), Outcome::Yielded)]);
    let models: Vec<String> = w.cfgs.lock().unwrap().iter().map(|c| c.model.clone()).collect();
    assert_eq!(models, ["asked", crate::engine::DEFAULT_MODEL, crate::engine::DEFAULT_MODEL], "and nothing in the VM mode");
    assert!(!app.busy && app.switching.is_none());
}

#[test]
fn leaving_stops_the_task_and_never_hangs() {
    for how in ["/quit", "signal", "stuck"] {
        let lag = if how == "stuck" { Duration::from_secs(2) } else { Duration::ZERO };
        let w = Arc::new(Fake { slow: Mutex::new(vec!["a"]), lag, ..fake(&["a", "b"]) });
        let mut catchup = CatchUp::new(Some(w.clone()));
        if how == "stuck" {
            catchup.grace = Duration::from_millis(100);
        }
        let (stop, t0) = (AtomicBool::new(false), Instant::now());
        session_with(cfg("leave"), catchup, FakeEngine::new("qwen"), &stop, |k, _| {
            w.wait_runs(1);
            if how == "signal" { stop.store(true, Ordering::SeqCst) } else { say(k, "/quit") }
        });
        assert!(t0.elapsed() < Duration::from_millis(1500), "{}", how);
        let want = if how == "stuck" { vec![] } else { vec![("a".to_string(), Outcome::Yielded)] };
        assert_eq!(w.ends(), want, "{}", how);
    }
}

#[test]
fn reasons_not_to_run() {
    let quiet = |w: Fake, tag: &str| {
        let w = Arc::new(w);
        let app = screen(&w, cfg(tag), |_, _| thread::sleep(Duration::from_millis(100)));
        assert!(w.runs.lock().unwrap().is_empty(), "{}", tag);
        (metas(&app), w.ends())
    };
    let (m, ends) = quiet(Fake { locked: true, ..fake(&["a"]) }, "locked");
    assert!(!m.contains("ask \"") && ends.is_empty(), "{}", m);
    let off = Settings { catch_up_on_start: false, ..Default::default() };
    assert!(quiet(Fake { settings: off, ..fake(&["a"]) }, "off").1.is_empty());
    // below 15 %: nothing is written, so it is no try
    let (m, ends) = quiet(Fake { battery: 14, ..fake(&["a"]) }, "battery");
    assert!(m.contains("Missed tasks wait: battery at 14%") && ends.is_empty(), "{}", m);
    let (m, ends) = quiet(Fake { warp: false, ..fake(&["a"]) }, "warp");
    assert!(m.contains("waits: WARP is not running") && matches!(&ends[..], [(_, Outcome::Deferred(_))]), "{}", m);
    // 20 % is enough here, although the timer wants 35
    let w = Arc::new(Fake { battery: 20, ..fake(&["a"]) });
    screen(&w, cfg("battery20"), |_, _| w.wait_records(1));
    assert_eq!(w.ends(), [("a".into(), answer("news"))]);
}

#[test]
fn only_in_a_full_laptop_chat() {
    let ok = cfg("modes");
    assert!(allowed(&ok));
    for bad in [
        Config { chat: false, ..ok.clone() },
        Config { tools: ToolScope::Web, ..ok.clone() },
        Config { no_model: true, ..ok.clone() },
        Config { memory: None, ..ok.clone() },
    ] {
        let w = Arc::new(fake(&["a"]));
        let (mut app, mut c) = (App::for_tests(bad), CatchUp::new(Some(w.clone())));
        c.tick(&mut app, true);
        assert!(!c.running());
        c.run_task(&mut app, "a".into());
        c.tick(&mut app, true);
        assert!(!c.running() && metas(&app).contains("need laptop mode"));
    }
}

/// Lets the worker run to its end.
fn finish(c: &mut CatchUp, app: &mut App) {
    c.tick(app, true);
    let end = Instant::now() + Duration::from_secs(10);
    while c.running() {
        assert!(Instant::now() < end);
        thread::sleep(Duration::from_millis(5));
        c.tick(app, false);
    }
}

#[test]
fn a_task_on_request_and_the_check_every_few_minutes() {
    let w = Arc::new(Fake { battery: 1, ..fake(&["a"]) });
    let (mut app, mut c) = (App::for_tests(cfg("ask")), CatchUp::new(Some(w.clone())));
    c.run_task(&mut app, "extra".into());
    c.run_task(&mut app, "extra".into());
    c.run_task(&mut app, "nope".into());
    finish(&mut c, &mut app);
    let m = metas(&app);
    assert!(m.contains("waiting already") && m.contains("no scheduled task \"nope\"") && m.contains("Task \"extra\" finished — /schedule open extra"), "{}", m);
    assert_eq!(*w.records.lock().unwrap(), [("extra".to_string(), 777, answer("news"))]);
    assert!(m.contains("Missed tasks wait"), "{}", m);

    c.tick(&mut app, true);
    assert!(!c.running(), "not before five minutes are over");
    c.next_check = Instant::now();
    finish(&mut c, &mut app);
    assert_eq!(metas(&app).matches("Missed tasks wait").count(), 1, "said once");
}

#[test]
fn a_task_that_takes_too_long_fails_and_the_next_one_runs() {
    let w = Arc::new(Fake { slow: Mutex::new(vec!["a"]), ..fake(&["a", "b"]) });
    let (mut app, mut c) = (App::for_tests(cfg("late")), CatchUp::new(Some(w.clone())));
    c.limit = Duration::from_millis(60);
    finish(&mut c, &mut app);
    let ends = w.ends();
    assert!(matches!(&ends[0].1, Outcome::Failed(e) if e.contains("not ready after")), "{:?}", ends);
    assert_eq!(ends[1], ("b".into(), answer("news")));
}

#[test]
fn full_tools_are_refused_and_warp_is_looked_up() {
    let w = Arc::new(fake(&["a"]));
    w.due.lock().unwrap()[0].0.tools = ToolScope::Full;
    let (mut app, mut c) = (App::for_tests(cfg("full")), CatchUp::new(Some(w.clone())));
    finish(&mut c, &mut app);
    assert!(w.runs.lock().unwrap().is_empty() && matches!(w.ends()[0].1, Outcome::Failed(_)));

    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut real = Real { root: "/nonexistent".into(), warp: l.local_addr().unwrap().to_string() };
    assert!(real.warp_up());
    real.warp = format!("127.0.0.1:{}", crate::engine::testutil::free_port());
    assert!(!real.warp_up());
}

#[test]
fn a_result_that_cannot_be_saved_ends_the_runs() {
    let w = Arc::new(Fake { full_disk: true, ..fake(&["a", "b"]) });
    let (mut app, mut c) = (App::for_tests(cfg("disk")), CatchUp::new(Some(w.clone())));
    finish(&mut c, &mut app);
    c.next_check = Instant::now();
    c.tick(&mut app, true);
    assert!(!c.running() && w.runs.lock().unwrap().len() == 1 && metas(&app).contains("could not be saved"), "{}", metas(&app));
    c.run_task(&mut app, "extra".into());
    finish(&mut c, &mut app);
    c.tick(&mut app, true);
    assert!(!c.running() && w.runs.lock().unwrap().len() == 2, "tried once, not for every frame");
}

#[test]
fn nothing_starts_by_itself_right_after_work_or_beside_another_kestrel() {
    let w = Arc::new(fake(&["a"]));
    let (mut app, mut c) = (App::for_tests(cfg("settle")), CatchUp::new(Some(w.clone())));
    c.settle = Duration::from_millis(150);
    c.tick(&mut app, false);
    c.tick(&mut app, true);
    assert!(!c.running());
    thread::sleep(Duration::from_millis(170));
    c.tick(&mut app, true);
    assert!(c.running());
    let w = Arc::new(Fake { others: true, ..fake(&["a"]) });
    let (mut app, mut c) = (App::for_tests(cfg("others")), CatchUp::new(Some(w.clone())));
    finish(&mut c, &mut app);
    assert!(w.runs.lock().unwrap().is_empty());
    c.run_task(&mut app, "extra".into());
    finish(&mut c, &mut app);
    assert_eq!(*w.runs.lock().unwrap(), ["extra"], "the user asked for it");
}
