//! `memory.db`: a full-text index (SQLite FTS5) of the notes and saved chats. The files stay the only truth: the index is
//! compared with them before every search, and made again if it is missing, broken or from another version. If it cannot
//! be used at all (locked, read-only folder), one in memory does the same for that search. The table `embeddings` belongs to
//! vectors.rs.

use super::chats::title;
use super::secrets::redact;
use super::{vectors, Memory};
use crate::harness::{iso_utc, Turn};
use crate::json;
use crate::sanitize;
use rusqlite::{params, Connection, ErrorCode, Result, TransactionBehavior};
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, OpenOptions, Permissions};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

/// Raise it when the tables or what is written into them change: older files are then made again.
const VERSION: i64 = 2;
const TABLES: &str = "
    CREATE VIRTUAL TABLE notes USING fts5(name, text, updated_ts UNINDEXED, tokenize='porter unicode61');
    CREATE VIRTUAL TABLE turns USING fts5(chat_id UNINDEXED, turn_idx UNINDEXED, ts UNINDEXED, user_text, assistant_text, tools_text, tokenize='porter unicode61');
    CREATE VIRTUAL TABLE turn_words USING fts5vocab(turns, 'row');
    CREATE VIRTUAL TABLE turn_places USING fts5vocab(turns, 'instance');
    CREATE VIRTUAL TABLE note_words USING fts5vocab(notes, 'row');
    CREATE VIRTUAL TABLE note_places USING fts5vocab(notes, 'instance');
    CREATE TABLE chat_digests(chat_id TEXT PRIMARY KEY, updated_ts INTEGER, title TEXT, summary TEXT, turn_count INTEGER);
    CREATE TABLE files(path TEXT PRIMARY KEY, size INTEGER, mtime INTEGER, first_row INTEGER, last_row INTEGER);
    CREATE TABLE embeddings(id INTEGER PRIMARY KEY, path TEXT, turn INTEGER, mark TEXT, model TEXT, size INTEGER, start INTEGER, vector BLOB);
    CREATE INDEX embeddings_key ON embeddings(path, turn, mark, model, size);
    INSERT INTO notes(notes, rank) VALUES('secure-delete', 1);
    INSERT INTO turns(turns, rank) VALUES('secure-delete', 1);";
/// The row of a chat that holds its summary: found by `/resume`, not by `recall`.
pub(super) const SUMMARY_ROW: i64 = -1;

/// Clones of a `Memory` share one connection. None: not open yet, or given up.
pub(super) type Shared = Arc<Mutex<Option<Connection>>>;

/// One text that has a search word.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Hit {
    pub(super) note: bool,
    pub(super) row: i64,
    /// By word: how well it fits, rare words count more. Empty: found by its meaning only.
    pub(super) words: BTreeMap<usize, f64>,
    /// Where the part with the near meaning begins, in characters.
    pub(super) start: usize,
}

impl Hit {
    pub(super) fn score(&self) -> f64 {
        self.words.values().sum()
    }
}

impl Memory {
    /// Run a query on an index that is up to date with the files.
    pub(super) fn indexed<T>(&self, f: impl Fn(&Connection) -> Result<T>) -> Result<T> {
        if let Some(v) = self.on_file(&f) {
            return Ok(v);
        }
        let mut c = Connection::open_in_memory()?;
        c.execute_batch(TABLES)?;
        sync(&mut c, &self.root)?;
        f(&c)
    }

    /// The same, but only with the index that is kept. None: it cannot be used now.
    pub(super) fn on_file<T>(&self, f: impl Fn(&Connection) -> Result<T>) -> Option<T> {
        let file = self.root.join("memory.db");
        let mut shared = self.db.lock().unwrap_or_else(|e| e.into_inner());
        for _ in 0..2 {
            if shared.is_none() {
                *shared = open_file(&file).ok();
            }
            let Some(c) = shared.as_mut() else { break };
            match sync(c, &self.root).and_then(|_| f(c)) {
                Ok(v) => return Some(v),
                Err(e) if matches!(e.sqlite_error_code(), Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase | ErrorCode::Unknown)) => {
                    *shared = None;
                    let _ = fs::remove_file(&file);
                }
                Err(_) => break, // another kestrel writes, or the disk is full
            }
        }
        None
    }

    /// After a file was changed. If it fails, the next search does it.
    pub(super) fn reindex(&self) {
        let _ = self.indexed(|_| Ok(()));
    }
}

fn open_file(file: &Path) -> Result<Connection> {
    let io = |e: std::io::Error| rusqlite::Error::ToSqlConversionFailure(Box::new(e));
    // no data yet: nothing to index, and no reason to make the folder
    if !file.parent().is_some_and(Path::is_dir) {
        return Err(io(std::io::ErrorKind::NotFound.into()));
    }
    let make = || -> Result<Connection> {
        // SQLite gives its journal the mode of the file
        OpenOptions::new().append(true).create(true).mode(0o600).open(file).and_then(|f| f.set_permissions(Permissions::from_mode(0o600))).map_err(io)?;
        let mut c = Connection::open(file)?;
        c.busy_timeout(Duration::from_millis(300))?;
        // what is deleted is overwritten, and no text stays behind in a log
        c.execute_batch("PRAGMA journal_mode=DELETE; PRAGMA secure_delete=ON; PRAGMA synchronous=NORMAL;")?;
        let version = |c: &Connection| c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0));
        if version(&c)? != VERSION {
            let t = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            // a second kestrel may have made the tables meanwhile
            if version(&t)? != VERSION {
                if t.query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get::<_, i64>(0))? > 0 {
                    return Err(rusqlite::Error::InvalidQuery);
                }
                t.execute_batch(TABLES)?;
                t.pragma_update(None, "user_version", VERSION)?;
            }
            t.commit()?;
        }
        Ok(c)
    };
    make().or_else(|e| {
        if matches!(e.sqlite_error_code(), Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)) {
            return Err(e);
        }
        fs::remove_file(file).map_err(io)?;
        make()
    })
}

/// Files with size and time of change, as in the table `files`.
fn on_disk(root: &Path) -> BTreeMap<String, (i64, i64)> {
    let mut v = BTreeMap::new();
    for (dir, end) in [("memory", ".md"), ("chats", ".jsonl")] {
        for e in fs::read_dir(root.join(dir)).into_iter().flatten().flatten() {
            let (Some(name), Ok(m)) = (e.file_name().to_str().map(str::to_string), fs::metadata(e.path())) else { continue };
            if m.is_file() && name.ends_with(end) {
                let t = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).unwrap_or_default();
                v.insert(format!("{}/{}", dir, name), (m.len() as i64, t.as_nanos() as i64));
            }
        }
    }
    v
}

fn sync(c: &mut Connection, root: &Path) -> Result<()> {
    let known = |c: &Connection| -> Result<BTreeMap<String, (i64, i64)>> { c.prepare_cached("SELECT path, size, mtime FROM files")?.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?.collect() };
    if known(c)? == on_disk(root) {
        return Ok(());
    }
    let t = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // looked up again: only now no other kestrel can change it
    let (old, new) = (known(&t)?, on_disk(root));
    for path in old.keys().filter(|p| old.get(*p) != new.get(*p)) {
        let (first, last): (i64, i64) = t.query_row("SELECT first_row, last_row FROM files WHERE path = ?", [path], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let table = if path.starts_with("memory/") { "notes" } else { "turns" };
        t.execute(&format!("DELETE FROM {} WHERE rowid BETWEEN ? AND ?", table), [first, last])?;
        t.execute("DELETE FROM chat_digests WHERE chat_id = ?", [chat_id(path)])?;
        t.execute("DELETE FROM files WHERE path = ?", [path])?;
        if !new.contains_key(path) {
            t.execute("DELETE FROM embeddings WHERE path = ?", [path])?;
        }
    }
    for (path, (size, mtime)) in new.iter().filter(|(p, v)| old.get(*p) != Some(v)) {
        let text = String::from_utf8_lossy(&fs::read(root.join(path)).unwrap_or_default()).into_owned();
        let (first, last) = if let Some(name) = path.strip_prefix("memory/") { add_note(&t, name.trim_end_matches(".md"), &text, *mtime)? } else { add_chat(&t, chat_id(path), &text, *mtime)? };
        t.execute("INSERT INTO files VALUES(?, ?, ?, ?, ?)", params![path, size, mtime, first, last])?;
        vectors::keep_same(&t, path)?;
    }
    t.commit()
}

pub(super) fn chat_id(path: &str) -> &str {
    path.trim_start_matches("chats/").trim_end_matches(".jsonl")
}

/// Written by hand or by an older version, a file can still hold a password.
fn clean(s: &str) -> String {
    redact(&sanitize::clean(s)).0
}

fn add_note(c: &Connection, name: &str, text: &str, mtime: i64) -> Result<(i64, i64)> {
    let date = iso_utc(UNIX_EPOCH + Duration::from_nanos(mtime.max(0) as u64));
    c.execute("INSERT INTO notes(name, text, updated_ts) VALUES(?, ?, ?)", params![name, clean(text), &date[..10]])?;
    Ok((c.last_insert_rowid(), c.last_insert_rowid()))
}

/// The turns get rows in their order, so that those next to a hit are the rows next to it.
fn add_chat(c: &Connection, chat: &str, text: &str, mtime: i64) -> Result<(i64, i64)> {
    let first = c.query_row("SELECT ifnull(max(rowid), 0) + 2 FROM turns", [], |r| r.get::<_, i64>(0))?; // a gap between chats
    let (mut turns, mut summary) = (Vec::new(), String::new());
    let mut add = c.prepare_cached("INSERT INTO turns(rowid, chat_id, turn_idx, ts, user_text, assistant_text, tools_text) VALUES(?, ?, ?, ?, ?, ?, ?)")?;
    for v in text.lines().filter_map(|l| json::parse(l).ok()) {
        let get = |k: &str| clean(v.get_str(k).unwrap_or(""));
        if let (Some(_), Some(_)) = (v.get_str("user"), v.get_str("assistant")) {
            let (user, assistant) = (get("user"), get("assistant"));
            let i = turns.len() as i64;
            add.execute(params![first + i, chat, i, get("time"), user, assistant, get("tools")])?;
            turns.push(Turn { user, assistant: String::new() });
        } else if v.get_str("summary").is_some() {
            summary = get("summary"); // it carries over what the one before said
        }
    }
    let mut last = first + turns.len() as i64 - 1;
    if !turns.is_empty() {
        c.execute("INSERT INTO chat_digests VALUES(?, ?, ?, ?, ?)", params![chat, mtime, title(&turns), summary, turns.len() as i64])?;
        if !summary.is_empty() {
            last += 1;
            add.execute(params![last, chat, SUMMARY_ROW, "", "", summary, ""])?;
        }
    }
    Ok((first, last))
}

/// What FTS5 looks for: the word in all its forms, and from four letters on also longer names that begin with it.
fn whole(w: &str) -> String {
    format!("\"{}\"", w)
}

fn begins(w: &str) -> Option<String> {
    (w.chars().count() >= 4).then(|| format!("\"{}\" *", w))
}

/// For `highlight`: any of the words.
pub(super) fn any_of(words: &[String]) -> String {
    words.iter().map(|w| begins(w).map_or(whole(w), |b| format!("{} OR {}", whole(w), b))).collect::<Vec<_>>().join(" OR ")
}

/// All notes and turns with at least one of the words, in no order.
pub(super) fn find(c: &Connection, words: &[String]) -> Result<Vec<Hit>> {
    let count = |t: &str| c.query_row(&format!("SELECT count(*) FROM {}_docsize", t), [], |r| r.get::<_, i64>(0));
    let size = [count("turns")? as f64, count("notes")? as f64];
    let mut hits: HashMap<(bool, i64), Hit> = HashMap::new();
    for (i, w) in words.iter().enumerate() {
        let mut found: HashMap<(bool, i64), f64> = HashMap::new();
        for note in [false, true] {
            let n = size[note as usize];
            // a longer word counts half; one that stands there itself keeps its full weight
            if let Some(q) = begins(w) {
                found.extend(matches(c, note, &q, n)?.into_iter().map(|(r, f)| ((note, r), f / 2.0)));
            }
        }
        let mut alone = false;
        for note in [false, true] {
            for (r, f) in matches(c, note, &whole(w), size[note as usize])? {
                alone = true;
                found.insert((note, r), f);
            }
        }
        // "snake" is also looked for in "snakegame", but only if it stands nowhere by itself: else "port" finds "important"
        if !alone {
            for note in [false, true] {
                for (r, f) in inside(c, note, w)? {
                    let e = found.entry((note, r)).or_default();
                    *e = e.max(f / 2.0);
                }
            }
        }
        let n = found.len() as f64;
        let rare = (1.0 + (size[0] + size[1] - n + 0.5) / (n + 0.5)).ln();
        for ((note, row), f) in found {
            hits.entry((note, row)).or_insert_with(|| Hit { note, row, words: BTreeMap::new(), start: 0 }).words.insert(i, rare * f);
        }
    }
    Ok(hits.into_values().collect())
}

/// The rows that match, and how much the words fill them (0 to 2.2). FTS5's own factor for rare words is taken out again:
/// it is 0 for a word that is in half of the texts, which is common with a few chats, and it knows one table only.
fn matches(c: &Connection, note: bool, q: &str, size: f64) -> Result<Vec<(i64, f64)>> {
    let sql = if note { "SELECT rowid, -bm25(notes, 2.0, 1.0) FROM notes WHERE notes MATCH ?" } else { "SELECT rowid, -bm25(turns, 0, 0, 0, 2.0, 1.0, 0.7) FROM turns WHERE turns MATCH ?" };
    let v: Vec<(i64, f64)> = c.prepare_cached(sql)?.query_map([q], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_>>()?;
    let n = v.len() as f64;
    let idf = Some(((size - n + 0.5) / (n + 0.5)).ln()).filter(|i| *i > 0.0).unwrap_or(1e-6);
    Ok(v.into_iter().map(|(r, s)| (r, s / idf)).collect())
}

/// Rows with a longer word that has `w` in it. Three letters are looked for in names with digits only: "usb" is in
/// "ttyusb0", but "pin" is not wanted in "opinion".
fn inside(c: &Connection, note: bool, w: &str) -> Result<Vec<(i64, f64)>> {
    let n = w.chars().count();
    if n < 3 {
        return Ok(Vec::new());
    }
    let t = if note { "note" } else { "turn" };
    // the words in the index have lost their endings
    let core = w.strip_suffix(['s', 'e']).filter(|_| n >= 4).unwrap_or(w);
    let digit = if n == 3 { "AND term GLOB '*[0-9]*'" } else { "" };
    let sql = format!("SELECT p.doc, count(*) FROM {t}_words AS w CROSS JOIN {t}_places AS p ON p.term = w.term WHERE instr(w.term, ?) > 0 {} GROUP BY p.doc", digit.replace("term", "w.term"));
    let v = c.prepare_cached(&sql)?.query_map([core], |r| Ok((r.get(0)?, r.get::<_, f64>(1)?)))?.collect::<Result<Vec<_>>>()?;
    Ok(v.into_iter().map(|(r, n)| (r, n * 2.2 / (n + 1.2))).collect())
}

/// How many of the words each note has.
pub(super) fn notes_with(c: &Connection, words: &[String]) -> Result<HashMap<String, usize>> {
    let mut v = HashMap::new();
    for w in words {
        for name in c.prepare_cached("SELECT name FROM notes WHERE notes MATCH ?")?.query_map([whole(w)], |r| r.get(0))? {
            *v.entry(name?).or_default() += 1;
        }
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    fn holds(m: &Memory, word: &str) -> bool {
        fs::read(m.root.join("memory.db")).unwrap().windows(word.len()).any(|w| w.eq_ignore_ascii_case(word.as_bytes()))
    }

    #[test]
    fn the_index_is_private_and_forgets() {
        let m = mem("dbprivate");
        m.remember("alpha", "Zanzibar is the place.").unwrap();
        m.remember("beta", "Something else.").unwrap();
        fs::write(m.root.join("memory/hand.md"), "password: hunter2\nmore").unwrap();
        assert!(!m.recall("hunter2 more").contains("password: hunter2") && !holds(&m, "hunter2"));
        assert!(holds(&m, "zanzibar"));
        m.forget("alpha").unwrap();
        assert!(!holds(&m, "zanzibar"));
        for f in files(m.root.clone()).into_iter().filter(|f| f.is_file()) {
            assert_eq!(fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o600, "{:?}", f);
        }
        assert_eq!(files(m.root.clone()).iter().filter(|f| f.is_file()).count(), 1, "no journal is left");
    }

    #[test]
    fn a_missing_broken_or_old_index_is_made_again() {
        let m = mem("dbrebuild");
        m.save_turn("the rover", "Motor pin 17.", &[]).unwrap();
        let db = m.root.join("memory.db");
        let works = |why: &str| {
            let n = Memory::open(m.root.clone());
            assert!(n.recall("rovers").contains("pin 17") && n.recent.contains("the rover"), "{}", why);
            assert!(holds(&m, "rover"), "{}: in the file again", why);
        };
        fs::remove_file(&db).unwrap();
        works("missing");
        fs::write(&db, "this is no database, only text that somebody wrote into it by mistake ".repeat(100)).unwrap();
        works("not a database");
        let mut b = fs::read({ works("again"); &db }).unwrap();
        let n = b.len();
        b[4096..n].fill(0xee);
        fs::write(&db, &b).unwrap();
        works("broken inside");
        Connection::open(&db).unwrap().pragma_update(None, "user_version", 999).unwrap();
        works("another version");
        fs::write(&db, "").unwrap();
        works("empty");
    }

    #[test]
    fn a_running_kestrel_survives_a_broken_index() {
        let m = mem("dbrunning");
        m.save_turn("the rover", "Motor pin 17.", &[]).unwrap();
        fs::write(m.root.join("memory.db"), "x".repeat(20_000)).unwrap();
        m.save_turn("the battery", "3S.", &[]).unwrap();
        assert!(m.recall("rover").contains("pin 17") && m.recall("battery").contains("3S"));
    }

    #[test]
    fn changes_by_hand_and_by_another_kestrel_are_seen() {
        let (a, mut b) = (mem("dbtwo"), mem("dbtwo"));
        b.chat = "b.jsonl".into();
        a.save_turn("the rover", "Motor pin 17.", &[]).unwrap();
        b.save_turn("the drone", "Four blades.", &[]).unwrap();
        a.remember("editor", "Uses nano.").unwrap();
        assert!(a.recall("drone").contains("blades") && b.recall("rover").contains("17") && b.recall("editor").contains("nano"));
        fs::write(a.root.join("memory/editor.md"), "Uses helix now.\n").unwrap();
        assert!(b.recall("editor").contains("helix") && !b.recall("nano").contains("[note"));
        fs::remove_file(a.root.join("chats/b.jsonl")).unwrap();
        assert!(a.recall("drone").starts_with("Nothing") && a.chats().is_empty());
    }

    #[test]
    fn a_locked_or_unusable_index_loses_nothing() {
        let m = mem("dblocked");
        m.save_turn("the rover", "Motor pin 17.", &[]).unwrap();
        let other = Connection::open(m.root.join("memory.db")).unwrap();
        other.execute_batch("BEGIN EXCLUSIVE").unwrap();
        m.save_turn("the battery", "3S.", &[]).unwrap();
        let n = Memory::open(m.root.clone());
        assert!(n.recall("battery").contains("3S") && n.recent.contains("rover"), "{}", n.recent);
        other.execute_batch("ROLLBACK").unwrap();
        assert!(n.recall("battery").contains("3S"));
        // a folder in its place
        let m = mem("dbfolder");
        fs::create_dir_all(m.root.join("memory.db/x")).unwrap();
        m.save_turn("the rover", "Motor pin 17.", &[]).unwrap();
        assert!(m.recall("rover").contains("pin 17") && Memory::open(m.root.clone()).recent.contains("rover"));
        // nothing saved yet: no folder is made
        let m = mem("dbnone");
        assert!(m.recall("x").starts_with("Nothing") && !m.root.exists());
    }
}
