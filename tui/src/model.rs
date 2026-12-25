//! Choosing the model: the list for the user, which model may run in which mode, and switching while kestrel runs.
//! `engine/` starts and stops the servers.

use crate::engine::{EngineUse, Model, Start, SwitchFailed};
use crate::harness::Turn;
use crate::turn::Config;
use crate::{compact, sanitize};
use std::sync::atomic::AtomicBool;
use std::sync::{Mutex, PoisonError};

/// What changes the model: `EngineUse`, or a stand-in in tests.
pub trait Switcher: Send {
    /// `stop`: see EngineUse::switch.
    fn switch(&mut self, want: &Model, low_ram: bool, stop: &AtomicBool, status: &mut dyn FnMut(&str)) -> Result<bool, SwitchFailed>;
    /// The first model of this kestrel: use the one that runs, or start it. Ok(true): started.
    fn first(&mut self, want: &Model, low_ram: bool, restart: bool, stop: &AtomicBool, status: &mut dyn FnMut(&str)) -> Result<bool, String>;
    fn current(&self) -> Option<&Model>;
}

impl Switcher for EngineUse {
    fn switch(&mut self, want: &Model, low_ram: bool, stop: &AtomicBool, status: &mut dyn FnMut(&str)) -> Result<bool, SwitchFailed> {
        EngineUse::switch(self, want, low_ram, stop, status)
    }
    fn first(&mut self, want: &Model, low_ram: bool, restart: bool, stop: &AtomicBool, status: &mut dyn FnMut(&str)) -> Result<bool, String> {
        self.attach(want, low_ram, restart, start_limit(want), stop, status)
    }
    fn current(&self) -> Option<&Model> {
        EngineUse::current(self)
    }
}

/// Seconds that a model gets for its start. The llama-server models are read from a slow drive.
pub fn start_limit(m: &Model) -> u64 {
    if m.is_llama_server() { 300 } else { 150 }
}

/// How a switch ended.
#[derive(Debug)]
pub struct Switched {
    pub want: Model,
    pub res: Result<bool, SwitchFailed>,
    /// What runs now.
    pub now: Option<Model>,
}

/// Takes minutes: not for the thread that draws the screen.
pub fn switch<S: Switcher>(engine: &Mutex<S>, want: Model, low_ram: bool, stop: &AtomicBool, status: &mut dyn FnMut(&str)) -> Switched {
    let mut e = engine.lock().unwrap_or_else(PoisonError::into_inner);
    let res = e.switch(&want, low_ram, stop, status);
    Switched { res, now: e.current().cloned(), want }
}

/// The start of kestrel's first model, for a screen or a page that is open already.
pub fn first<S: Switcher>(engine: &Mutex<S>, want: Model, (low_ram, restart): (bool, bool), stop: &AtomicBool, status: &mut dyn FnMut(&str)) -> Switched {
    let mut e = engine.lock().unwrap_or_else(PoisonError::into_inner);
    let res = e.first(&want, low_ram, restart, stop, status).map_err(|why| SwitchFailed { why, running: None });
    Switched { res, now: e.current().cloned(), want }
}

/// After a switch: `cfg` gets the model that runs now, also when another one was wanted. Returns what to tell the user.
pub fn take_over(cfg: &mut Config, history: &[Turn], done: &Switched) -> Result<String, String> {
    use_model(cfg, done.now.as_ref());
    match &done.res {
        Err(e) if cfg.no_model => Err(format!("{} /model NAME starts one.", e)),
        Err(e) => Err(e.to_string()),
        Ok(false) => Ok(format!("The model {} runs already.", done.want.name)),
        Ok(true) => {
            let mut s = format!("The model is now {}. The chat goes on.", done.want.name);
            let limit = if cfg.compact_at == 0 { compact::COMPACT_AT } else { cfg.compact_at };
            if history.iter().map(|t| t.user.len() + t.assistant.len()).sum::<usize>() * 2 / 7 > limit {
                s.push_str(" The chat is longer than this model can use, so its older part is summarised before the next answer.");
            }
            if cfg.low_ram && done.want.is_llama_server() {
                s.push_str(" --low-ram has no effect on it.");
            }
            Ok(s)
        }
    }
}

fn use_model(cfg: &mut Config, now: Option<&Model>) {
    cfg.no_model = now.is_none();
    // The same model as before keeps its id: ASK_MODEL is meant for the model kestrel started with.
    let Some(m) = now.filter(|m| **m != cfg.engine) else { return };
    cfg.engine = m.clone();
    cfg.model = m.id.clone();
    cfg.abliterated = m.abliterated;
    cfg.compact_at = compact_at(m, cfg.asked_compact_at);
}

/// The smaller one of the model's limit and the one of --compact-at; 0: not set.
pub fn compact_at(m: &Model, asked: usize) -> usize {
    match (m.compact_at, asked) {
        (0, n) | (n, 0) => n,
        (a, b) => a.min(b),
    }
}

/// May the user switch to `m` in the present mode? The mode sets the limits, the model has to fit it.
pub fn check_mode(cfg: &Config, m: &Model) -> Result<(), String> {
    let tor = !cfg.chat && cfg.force_net.as_deref() == Some("tor");
    if m.is_llama_server() && !cfg.chat {
        return Err(format!("{}. Use /model {} here, or go to laptop mode first: /mode chat", laptop_only(m), vm_model(cfg)));
    }
    if tor && !m.abliterated {
        return Err(format!("Dark web mode needs an abliterated model, and {} is not one. Use /model abliterated, or leave the mode first: /mode auto", m.name));
    }
    Ok(())
}

/// The relay of the research VM and its gate take Strata only.
pub fn laptop_only(m: &Model) -> String {
    format!("The model {} works in laptop mode only", m.name)
}

/// A model for the VM mode of `cfg`.
pub fn vm_model(cfg: &Config) -> &'static str {
    if cfg.force_net.as_deref() == Some("tor") { "abliterated" } else { "qwen" }
}

/// `running` gets a mark.
pub fn list(models: &[Model], skipped: &[(String, String)], running: Option<&Model>) -> String {
    let w = models.iter().map(|m| m.name.chars().count()).chain(skipped.iter().map(|s| s.0.chars().count()).filter(|n| *n < 30)).max().unwrap_or(0);
    let mut s = String::from("Models:\n");
    for m in models {
        let runs = running.is_some_and(|r| r.name == m.name);
        let server = match m.start {
            Start::Strata { .. } => "Strata",
            Start::LlamaServer { .. } => "llama-server, laptop mode only",
        };
        let marks = [runs.then_some("running"), m.abliterated.then_some("abliterated"), Some(server)];
        let marks = marks.into_iter().flatten().collect::<Vec<_>>().join(", ");
        s.push_str(&format!("{} {:w$}  {} [{}, {}K context]\n", if runs { '*' } else { ' ' }, m.name, m.description, marks, m.ctx / 1024));
    }
    if !skipped.is_empty() {
        s.push_str("Not usable now:\n");
        skipped.iter().for_each(|(name, why)| s.push_str(&format!("  {:w$}  {}\n", name, why)));
    }
    sanitize::clean(s.trim_end())
}

/// Stand-ins for the tests of all modules.
#[cfg(test)]
pub mod testutil {
    use super::*;
    use std::sync::atomic::Ordering;
    use std::sync::Arc;
    use std::time::Duration;

    pub fn llama(name: &str) -> Model {
        let start = Start::LlamaServer { script: "/x/run.sh".into(), file: None };
        Model { name: name.into(), id: format!("id-{}", name), start, ctx: 65_536, compact_at: 45_000, ..Model::default() }
    }

    /// Knows qwen, abliterated, miro (llama-server) and custom (Strata, small context).
    pub fn find(name: &str) -> Result<Model, String> {
        match name {
            "qwen" => Ok(Model::default()),
            "abliterated" => Ok(Model::abliterated_qwen()),
            "miro" => Ok(llama("miro")),
            "custom" => Ok(Model { name: "custom".into(), id: "id-custom".into(), ctx: 32_768, compact_at: 22_000, ..Model::default() }),
            _ => Err(format!("no model {:?}", name)),
        }
    }

    /// Switches like EngineUse, without servers. `slow` models start only until `stop` is set, `broken` ones never.
    pub struct Fake {
        pub now: Option<Model>,
        pub slow: Vec<&'static str>,
        pub broken: Vec<&'static str>,
        /// Set: the slow ones get ready.
        pub go: Arc<AtomicBool>,
        /// The models that were started, for a test that watches.
        pub log: Arc<Mutex<Vec<String>>>,
    }

    impl Fake {
        pub fn new(now: &str) -> Self {
            Fake { now: Some(find(now).unwrap()), slow: Vec::new(), broken: Vec::new(), go: Default::default(), log: Default::default() }
        }
        /// No model yet, and qwen starts only when `stop` is set or `go` is.
        pub fn loading() -> (Self, Arc<AtomicBool>) {
            let go = Arc::new(AtomicBool::new(false));
            (Fake { now: None, slow: vec!["qwen"], go: go.clone(), ..Fake::new("qwen") }, go)
        }
        fn start(&mut self, m: &Model, stop: &AtomicBool, status: &mut dyn FnMut(&str)) -> Result<(), String> {
            self.log.lock().unwrap().push(m.name.clone());
            status(&format!("Starting the model {} offline...", m.name));
            if self.broken.contains(&m.name.as_str()) {
                return Err(format!("{} ended early", m.name));
            }
            while self.slow.contains(&m.name.as_str()) && !self.go.load(Ordering::SeqCst) {
                if stop.load(Ordering::SeqCst) {
                    return Err(format!("stopped while {} was starting", m.name));
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(())
        }
    }

    impl Switcher for Fake {
        fn switch(&mut self, want: &Model, _: bool, stop: &AtomicBool, status: &mut dyn FnMut(&str)) -> Result<bool, SwitchFailed> {
            if self.now.as_ref() == Some(want) {
                return Ok(false);
            }
            let old = self.now.take();
            let Err(mut why) = self.start(want, stop, status) else {
                self.now = Some(want.clone());
                return Ok(true);
            };
            if let Some(old) = old {
                stop.store(false, Ordering::SeqCst);
                status(&format!("{}. Going back to the model {}...", why, old.name));
                match self.start(&old, stop, status) {
                    Ok(()) => self.now = Some(old),
                    Err(e) => why = format!("{}; going back failed too: {}", why, e),
                }
            }
            Err(SwitchFailed { why, running: self.now.clone().map(Box::new) })
        }
        fn first(&mut self, want: &Model, _: bool, _: bool, stop: &AtomicBool, status: &mut dyn FnMut(&str)) -> Result<bool, String> {
            self.start(want, stop, status)?;
            self.now = Some(want.clone());
            Ok(true)
        }
        fn current(&self) -> Option<&Model> {
            self.now.as_ref()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::{find, llama, Fake};
    use super::*;

    #[test]
    fn list_marks_and_reasons() {
        let models = [Model::default(), Model { name: "tuned".into(), description: "mine \x1b[31m".into(), abliterated: true, ..Model::default() }, llama("miro")];
        let skipped = [("gone".to_string(), "gone.sh is missing".to_string()), ("/home/u/a/very/long/path/to/models.toml".into(), "line 2".into())];
        let s = list(&models, &skipped, Some(&Model::default()));
        let l: Vec<&str> = s.lines().collect();
        assert_eq!(l[1], "* qwen   Qwen4 35B, the normal model [running, Strata, 128K context]");
        assert!(l[2].starts_with("  tuned  mine") && l[2].ends_with("[abliterated, Strata, 128K context]") && !s.contains('\x1b'), "{}", s);
        assert!(l[3].starts_with("  miro ") && l[3].contains("llama-server, laptop mode only, 64K"), "{}", s);
        assert_eq!((l[4], l[5]), ("Not usable now:", "  gone   gone.sh is missing"));
        assert!(l[6].ends_with("models.toml  line 2"));
        let s = list(&models[..1], &[], None);
        assert!(!s.contains("running") && !s.contains("Not usable") && !s.contains('*'), "{}", s);
    }

    #[test]
    fn modes_and_models() {
        let cfg = |chat, net: Option<&str>| Config { chat, force_net: net.map(str::to_string), ..Default::default() };
        let ok = |c: &Config, m: &str| check_mode(c, &find(m).unwrap());
        for m in ["qwen", "abliterated", "miro", "custom"] {
            assert_eq!(ok(&cfg(true, None), m), Ok(()));
        }
        for net in [None, Some("none"), Some("internet"), Some("tor")] {
            let c = cfg(false, net);
            let e = ok(&c, "miro").unwrap_err();
            assert!(e.contains("laptop mode only") && e.contains(if net == Some("tor") { "/model abliterated" } else { "/model qwen" }), "{}", e);
            assert_eq!(ok(&c, "abliterated"), Ok(()));
            for m in ["qwen", "custom"] {
                assert_eq!(ok(&c, m).is_err(), net == Some("tor"), "{} {:?}", m, net);
            }
        }
        assert!(ok(&cfg(false, Some("tor")), "qwen").unwrap_err().contains("/model abliterated"));
    }

    fn done(want: &str, res: Result<bool, SwitchFailed>, now: Option<&str>) -> Switched {
        Switched { want: find(want).unwrap(), res, now: now.map(|n| find(n).unwrap()) }
    }

    #[test]
    fn id_limit_and_flag_come_from_the_running_model() {
        // ASK_MODEL gave the id
        let mut c = Config { model: "asked".into(), low_ram: true, ..Default::default() };
        let failed = |now: Option<&str>| Err(SwitchFailed { why: "it broke".into(), running: now.map(|n| Box::new(find(n).unwrap())) });
        assert!(take_over(&mut c, &[], &done("qwen", Ok(false), Some("qwen"))).unwrap().contains("runs already"));
        assert_eq!(take_over(&mut c, &[], &done("miro", failed(Some("qwen")), Some("qwen"))).unwrap_err(), "it broke. The model qwen is running.");
        assert_eq!((c.model.as_str(), c.compact_at, c.no_model), ("asked", 0, false), "still the model it started with");

        let long = [Turn { user: "q".into(), assistant: "a".repeat(170_000) }];
        let t = take_over(&mut c, &long, &done("miro", Ok(true), Some("miro"))).unwrap();
        assert!(t.contains("now miro") && t.contains("summarised") && t.contains("--low-ram has no effect"), "{}", t);
        assert_eq!((c.model.as_str(), c.compact_at, c.abliterated, c.engine.name.as_str()), ("id-miro", 45_000, false, "miro"));
        let t = take_over(&mut c, &long, &done("abliterated", Ok(true), Some("abliterated"))).unwrap();
        assert!(!t.contains("summarised") && !t.contains("low-ram"), "{}", t);
        assert_eq!((c.model.as_str(), c.compact_at, c.abliterated), (crate::engine::DEFAULT_MODEL, 0, true));

        let e = take_over(&mut c, &[], &done("custom", failed(None), None)).unwrap_err();
        assert!(e.contains("No model is running") && e.ends_with("/model NAME starts one."), "{}", e);
        assert!(c.no_model);
        take_over(&mut c, &[], &done("qwen", Ok(true), Some("qwen"))).unwrap();
        assert!(!c.no_model && !c.abliterated && c.model == crate::engine::DEFAULT_MODEL, "ASK_MODEL is over after a switch");
    }

    #[test]
    fn compact_at_of_the_user_and_of_the_model() {
        let (big, small) = (Model::default(), llama("miro"));
        assert_eq!([compact_at(&big, 0), compact_at(&big, 100_000), compact_at(&small, 0), compact_at(&small, 100_000), compact_at(&small, 9000)], [0, 100_000, 45_000, 45_000, 9000]);
        let mut c = Config { asked_compact_at: 9000, compact_at: 9000, ..Default::default() };
        take_over(&mut c, &[], &done("miro", Ok(true), Some("miro"))).unwrap();
        assert_eq!(c.compact_at, 9000);
    }

    #[test]
    fn a_switch_reports_what_runs() {
        let engine = Mutex::new(Fake::new("qwen"));
        let never = AtomicBool::new(false);
        let mut said = String::new();
        let d = switch(&engine, find("miro").unwrap(), false, &never, &mut |s| said += s);
        assert!(d.res == Ok(true) && d.now == find("miro").ok() && said.contains("Starting"), "{:?}", d);
        engine.lock().unwrap().broken = vec!["custom", "miro"];
        let d = switch(&engine, find("custom").unwrap(), false, &never, &mut |_| {});
        assert!(d.res.is_err() && d.now.is_none(), "{:?}", d);
    }
}
