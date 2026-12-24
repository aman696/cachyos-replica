//! Search by meaning, beside the words of FTS5: an embedder turns questions, notes and turns into vectors, and near ones
//! belong together. It is an extra that nobody waits long for: without an embedder, or if it fails, the words do it alone.
//! Laptop mode only, as all of the memory (`Config::mem`).

use super::embedder::Server;
use super::secrets::redact;
use super::vectors::{drop_others, missing, near, store, Near, PART};
use super::Memory;
use rusqlite::{Connection, Result};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// Most time that a search waits for the vector of its question.
const SEARCH: Duration = Duration::from_millis(1500);
/// For one text in the background.
const TEXT: Duration = Duration::from_secs(30);
/// Before the background work begins: a run with a single question has ended by then and starts no server.
const LATER: Duration = Duration::from_secs(3);
/// Texts looked up at once in the background; in between new ones can come first.
const BATCH: usize = 16;
/// So many refused texts in a row are the fault of the embedder.
const REFUSED: usize = 3;
/// Larger vectors come from no model for this.
const SIZE: usize = 8192;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Kind {
    Question,
    Text,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Fail {
    /// There is no embedder now, or it gave no answer in time.
    Gone,
    /// Its answer to this text is of no use.
    Refused,
}

pub(crate) trait Embedder: Send + Sync {
    /// Vectors of another model are made again.
    fn model(&self) -> &str;
    /// From which cosine on two texts are related.
    fn floor(&self) -> f32;
    fn embed(&self, kind: Kind, text: &str, end: Instant) -> std::result::Result<Vec<f32>, Fail>;
    /// End what runs; the next request starts it again.
    fn stop(&self) {}
}

pub(super) struct Meaning {
    by: Box<dyn Embedder>,
    /// Numbers of each vector, as the first one had them.
    size: OnceLock<usize>,
    /// Those of other models are gone.
    tidy: AtomicBool,
    /// The vectors of the index, by id.
    known: Mutex<HashMap<i64, Vec<f32>>>,
    /// Refused texts are not tried again before the next start of kestrel.
    skip: Mutex<HashSet<String>>,
    /// Somebody is at work in the background.
    busy: AtomicBool,
    /// Grows with each stop.
    stops: AtomicUsize,
    /// None: only when a test says so.
    later: Option<Duration>,
}

impl Meaning {
    fn new(by: Box<dyn Embedder>, later: Option<Duration>) -> Meaning {
        Meaning { by, size: OnceLock::new(), tidy: Default::default(), known: Default::default(), skip: Default::default(), busy: Default::default(), stops: Default::default(), later }
    }

    /// The one of this process. None: not set up. Tests have only their own.
    pub(super) fn real() -> Option<Arc<Meaning>> {
        static REAL: OnceLock<Option<Arc<Meaning>>> = OnceLock::new();
        if cfg!(test) {
            return None;
        }
        REAL.get_or_init(|| Server::find().map(|s| Arc::new(Meaning::new(Box::new(s), Some(LATER))))).clone()
    }

    pub(super) fn model(&self) -> &str {
        self.by.model()
    }

    pub(super) fn floor(&self) -> f32 {
        self.by.floor()
    }

    pub(super) fn known(&self) -> MutexGuard<'_, HashMap<i64, Vec<f32>>> {
        self.known.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The only way to the embedder: no password or key gets there, and nothing but a sound vector of length 1 comes back.
    fn vector(&self, kind: Kind, text: &str, end: Instant) -> std::result::Result<Vec<f32>, Fail> {
        let mut v = self.by.embed(kind, &redact(text).0, end)?;
        let length = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        // also false for NaN
        let sound = length > 1e-6 && length.is_finite() && v.len() <= SIZE;
        if !sound || *self.size.get_or_init(|| v.len()) != v.len() {
            return Err(Fail::Refused);
        }
        v.iter_mut().for_each(|x| *x /= length);
        Ok(v)
    }
}

/// The question of a search as a vector.
pub(super) struct Asked(Arc<Meaning>, Vec<f32>);

impl Asked {
    pub(super) fn near(&self, c: &Connection) -> Result<Vec<Near>> {
        near(c, &self.0, &self.1)
    }
}

impl Memory {
    /// None: search by words alone.
    pub(super) fn asked(&self, query: &str) -> Option<Asked> {
        let e = self.meaning.as_ref()?;
        // first: a password can be longer than what is left of it here
        let query: String = redact(query).0.chars().take(PART).collect();
        let v = e.vector(Kind::Question, &query, Instant::now() + SEARCH).ok()?;
        Some(Asked(e.clone(), v))
    }

    /// Make the vectors that are missing, a little later and on a thread of its own.
    pub(super) fn embed_later(&self) {
        let Some((e, wait)) = self.meaning.clone().and_then(|e| Some((e.clone(), e.later?))) else { return };
        if e.busy.swap(true, Ordering::SeqCst) {
            return;
        }
        let (m, own, stops) = (self.clone(), e.clone(), e.stops.load(Ordering::SeqCst));
        let work = move || {
            std::thread::sleep(wait);
            m.embed_missing(&own, stops);
            own.busy.store(false, Ordering::SeqCst);
        };
        if std::thread::Builder::new().name("vectors".into()).spawn(work).is_err() {
            e.busy.store(false, Ordering::SeqCst);
        }
    }

    fn embed_missing(&self, e: &Meaning, stops: usize) {
        let stopped = || e.stops.load(Ordering::SeqCst) != stops;
        let skip = || e.skip.lock().unwrap_or_else(|p| p.into_inner());
        let mut refused = 0;
        while !stopped() {
            if let Some(n) = e.size.get().filter(|_| !e.tidy.load(Ordering::SeqCst)) {
                e.tidy.store(self.on_file(|c| drop_others(c, e.model(), *n)).is_some(), Ordering::SeqCst);
            }
            // without the file they could not be kept
            let Some(todo) = self.on_file(|c| missing(c, e.model(), &skip(), BATCH)).filter(|t| !t.is_empty()) else { return };
            for t in todo {
                if stopped() {
                    return;
                }
                let made: std::result::Result<Vec<_>, _> = t.parts.iter().map(|p| e.vector(Kind::Text, &p.text, Instant::now() + TEXT)).collect();
                match made {
                    Ok(v) if self.on_file(|c| store(c, e.model(), &t, &v)).is_some() => refused = 0,
                    Err(Fail::Refused) => {
                        skip().insert(t.key());
                        refused += 1;
                        if refused == REFUSED {
                            return;
                        }
                    }
                    _ => return,
                }
            }
        }
    }

    /// The chat goes into a VM mode: nothing goes on here, and the memory of the embedder is free for the VM.
    pub fn stop_embedding(&self) {
        if let Some(e) = &self.meaning {
            e.stops.fetch_add(1, Ordering::SeqCst);
            e.by.stop();
        }
    }
}

/// An embedder without a model, for the tests of all parts.
#[cfg(test)]
pub(crate) mod testutil {
    use super::super::made::hash;
    use super::*;

    /// Words that mean the same.
    const SAME: [&[&str]; 4] = [&["battery", "accumulator", "lipo"], &["motor", "engine", "drive"], &["editor", "helix", "typing"], &["lentils", "dal", "recipe"]];

    pub(crate) type Calls = Arc<Mutex<Vec<(Kind, String)>>>;
    pub(crate) type How = fn(&str, Vec<f32>) -> std::result::Result<Vec<f32>, Fail>;

    pub(crate) struct Fake {
        pub(crate) name: &'static str,
        pub(crate) calls: Calls,
        /// What becomes of the vector for a text.
        pub(crate) how: How,
    }

    /// One place for each group of SAME; every other word counts little, at a place of its own.
    fn meaning(text: &str) -> Vec<f32> {
        let mut v = vec![0.0; 64];
        for w in text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 2) {
            match SAME.iter().position(|s| s.contains(&w)) {
                Some(i) => v[i] = 1.0,
                None => v[4 + (hash(w.as_bytes()) % 60) as usize] = 0.1,
            }
        }
        v
    }

    impl Embedder for Fake {
        fn model(&self) -> &str {
            self.name
        }
        fn floor(&self) -> f32 {
            0.5
        }
        fn embed(&self, kind: Kind, text: &str, _: Instant) -> std::result::Result<Vec<f32>, Fail> {
            self.calls.lock().unwrap().push((kind, text.into()));
            (self.how)(text, meaning(text))
        }
    }

    impl Memory {
        /// `later`: None: vectors are made by `embed_now` only.
        pub(crate) fn with_fake(mut self, name: &'static str, how: How, later: Option<Duration>) -> (Memory, Calls) {
            let calls = Calls::default();
            self.meaning = Some(Arc::new(Meaning::new(Box::new(Fake { name, calls: calls.clone(), how }), later)));
            (self, calls)
        }
        pub(crate) fn embed_now(&self) {
            let e = self.meaning.as_ref().unwrap();
            self.embed_missing(e, e.stops.load(Ordering::SeqCst));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::{Calls, Fake};
    use super::*;

    /// The index has no passwords, and a question loses them before it is cut; this holds also for a caller that forgets it.
    #[test]
    fn the_last_step_before_the_embedder_takes_out_passwords() {
        let calls = Calls::default();
        let e = Meaning::new(Box::new(Fake { name: "a", calls: calls.clone(), how: |_, _| Ok(vec![3.0, 4.0]) }), None);
        for kind in [Kind::Question, Kind::Text] {
            assert_eq!(e.vector(kind, "motor\npassword: hunter2", Instant::now()), Ok(vec![0.6, 0.8]));
        }
        assert!(calls.lock().unwrap().iter().all(|c| c.1.starts_with("motor\n[removed")), "{:?}", calls);
    }
}
