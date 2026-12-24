//! The table `embeddings` of the index: vectors that stand for the meaning of notes and turns. A row belongs to one part of
//! one text and one model. It goes in the same moment in which the text goes or changes; a new one is made later
//! (meaning.rs), so a text can be without for a while.

use super::index::{chat_id, SUMMARY_ROW};
use super::made::{hash, mark_of};
use super::meaning::Meaning;
use rusqlite::{params, Connection, OptionalExtension, Result, Transaction, TransactionBehavior};
use std::collections::{HashMap, HashSet};

/// Characters of one part. The model reads up to 2,048 tokens at once, but one vector for much text says little about it.
pub(super) const PART: usize = 1400;
/// Parts of one note or answer; words still find what stands behind them.
const PARTS: usize = 6;
/// Characters of a question that stand before each part of its answer: alone, "yes, pin 17" says nothing.
const HEAD: usize = 200;
/// Vectors in all, about 80 MB on the disk; the oldest chats get none.
const MOST: usize = 20_000;
/// Texts that a question can be near to, and how much less near than the best one they may be.
const NEAREST: usize = 24;
const SPREAD: f32 = 0.15;

/// A piece of a text, and the character at which it begins there.
#[derive(Debug, PartialEq)]
pub(super) struct Part {
    pub(super) start: usize,
    pub(super) text: String,
}

/// A note or a turn that has no vectors yet.
#[derive(Debug)]
pub(super) struct Todo {
    path: String,
    /// Its place in the chat, or SUMMARY_ROW; 0 for a note.
    turn: i64,
    /// Of the text that the vectors are for.
    mark: String,
    pub(super) parts: Vec<Part>,
}

impl Todo {
    pub(super) fn key(&self) -> String {
        format!("{}\0{}\0{}", self.path, self.turn, self.mark)
    }
}

/// A text whose meaning is near to the question.
#[derive(Debug, PartialEq)]
pub(super) struct Near {
    pub(super) note: bool,
    pub(super) row: i64,
    /// For a turn.
    pub(super) chat: String,
    pub(super) start: usize,
    /// 0: just near enough, 1: the same.
    pub(super) fit: f64,
}

/// `head` is the name of a note or the question of a turn, `text` what belongs to it.
fn parts(head: &str, text: &str) -> Vec<Part> {
    let (head, text) = (head.trim(), text.trim_end());
    let first = |s: &str, n: usize| s.chars().take(n).collect::<String>();
    let mut v = Vec::new();
    if head.chars().count() > HEAD || (text.trim().is_empty() && !head.is_empty()) {
        v.push(Part { start: 0, text: first(head, PART) });
    }
    let head = first(head, HEAD);
    let (mut rest, mut start) = (text, 0);
    while !rest.trim().is_empty() && v.len() < PARTS {
        let end = rest.char_indices().nth(PART).map_or(rest.len(), |x| x.0);
        // better between two paragraphs or lines than inside of one, if that does not make it short
        let border = |b: &str| rest[..end].rfind(b).filter(|p| *p > end / 2).map(|p| p + b.len());
        let end = if end == rest.len() { end } else { border("\n\n").or_else(|| border("\n")).or_else(|| border(" ")).unwrap_or(end) };
        v.push(Part { start, text: format!("{}\n{}", head, rest[..end].trim()).trim_start().to_string() });
        start += rest[..end].chars().count();
        rest = &rest[end..];
    }
    v
}

/// A row of the index as (turn, head, text). The index has them without passwords and keys.
fn text_at(c: &Connection, note: bool, row: i64) -> Result<Option<(i64, String, String)>> {
    let sql = if note { "SELECT 0, name, text FROM notes WHERE rowid = ?" } else { "SELECT turn_idx, user_text, assistant_text FROM turns WHERE rowid = ?" };
    c.prepare_cached(sql)?.query_row([row], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()
}

fn mark(head: &str, text: &str) -> String {
    mark_of(format!("{}\0{}", head, text).as_bytes())
}

/// The rows of a turn follow each other; the summary is the last one.
fn row_of(turn: i64, first: i64, last: i64) -> i64 {
    if turn == SUMMARY_ROW { last } else { first + turn }
}

/// The mark of a text as it is now. None: it is not there any more.
fn mark_now(c: &Connection, path: &str, turn: i64) -> Result<Option<String>> {
    let rows = c.prepare_cached("SELECT first_row, last_row FROM files WHERE path = ?")?.query_row([path], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let Some((first, last)) = rows else { return Ok(None) };
    let t = text_at(c, path.starts_with("memory/"), row_of(turn, first, last))?;
    Ok(t.filter(|t| t.0 == turn).map(|t| mark(&t.1, &t.2)))
}

/// After a file was read again: only the texts that are still the same keep their vectors.
pub(super) fn keep_same(c: &Connection, path: &str) -> Result<()> {
    let own: Vec<(i64, String)> = c.prepare_cached("SELECT DISTINCT turn, mark FROM embeddings WHERE path = ?")?.query_map([path], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_>>()?;
    for (turn, mark) in own {
        if mark_now(c, path, turn)?.as_ref() != Some(&mark) {
            c.execute("DELETE FROM embeddings WHERE path = ? AND turn = ? AND mark = ?", params![path, turn, mark])?;
        }
    }
    Ok(())
}

/// Up to `n` texts without vectors of this model: notes first, then the newest turns. Those of `skip` are left out.
pub(super) fn missing(c: &Connection, model: &str, skip: &HashSet<String>, n: usize) -> Result<Vec<Todo>> {
    missing_of(c, model, skip, n, MOST)
}

fn missing_of(c: &Connection, model: &str, skip: &HashSet<String>, n: usize, most: usize) -> Result<Vec<Todo>> {
    let mut have: HashMap<String, (usize, HashSet<i64>)> = HashMap::new();
    let mut all = c.prepare_cached("SELECT path, turn FROM embeddings INDEXED BY embeddings_key WHERE model = ?")?;
    for r in all.query_map([model], |r| Ok((r.get(0)?, r.get(1)?)))? {
        let (path, turn): (String, i64) = r?;
        let own = have.entry(path).or_default();
        own.0 += 1;
        own.1.insert(turn);
    }
    let sql = "SELECT path, first_row, last_row FROM files ORDER BY path LIKE 'memory/%' DESC, mtime DESC, path DESC";
    let files: Vec<(String, i64, i64)> = c.prepare_cached(sql)?.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<_>>()?;
    let (mut total, mut todo) = (0, Vec::new());
    for (path, first, last) in files {
        let (count, own) = have.remove(&path).unwrap_or_default();
        if total >= most {
            if count > 0 {
                c.execute("DELETE FROM embeddings WHERE path = ?", [&path])?;
            }
            continue;
        }
        total += count;
        for row in (first..=last).rev() {
            if todo.len() == n || total >= most {
                break;
            }
            if own.contains(&(row - first)) {
                continue;
            }
            let Some((turn, head, text)) = text_at(c, path.starts_with("memory/"), row)? else { continue };
            let t = Todo { path: path.clone(), turn, mark: mark(&head, &text), parts: parts(&head, &text) };
            if !own.contains(&turn) && !t.parts.is_empty() && !skip.contains(&t.key()) {
                total += t.parts.len();
                todo.push(t);
            }
        }
    }
    Ok(todo)
}

/// Keep the vectors of a text, one for each part, unless it was deleted or changed while they were made.
pub(super) fn store(c: &Connection, model: &str, t: &Todo, vectors: &[Vec<f32>]) -> Result<()> {
    let tx = Transaction::new_unchecked(c, TransactionBehavior::Immediate)?;
    if mark_now(&tx, &t.path, t.turn)?.as_ref() == Some(&t.mark) {
        tx.execute("DELETE FROM embeddings WHERE path = ? AND turn = ? AND model = ?", params![t.path, t.turn, model])?;
        for (i, (p, v)) in t.parts.iter().zip(vectors).enumerate() {
            // made of all that the vector depends on: the same id always means the same vector (see `near`)
            let id = hash(format!("{}\0{}\0{}\0{}", model, v.len(), t.key(), i).as_bytes()) as i64;
            let bytes: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
            tx.execute("INSERT OR REPLACE INTO embeddings(id, path, turn, mark, model, size, start, vector) VALUES(?, ?, ?, ?, ?, ?, ?, ?)", params![id, t.path, t.turn, t.mark, model, v.len() as i64, p.start as i64, bytes])?;
        }
    }
    tx.commit()
}

/// The vectors of other models are of no use to this one.
pub(super) fn drop_others(c: &Connection, model: &str, size: usize) -> Result<()> {
    c.execute("DELETE FROM embeddings WHERE model <> ? OR size <> ?", params![model, size as i64]).map(|_| ())
}

/// The texts nearest to the question `q`, the best first; none if nothing is near enough.
pub(super) fn near(c: &Connection, e: &Meaning, q: &[f32]) -> Result<Vec<Near>> {
    let mut known = e.known();
    let mut ids = c.prepare_cached("SELECT id FROM embeddings INDEXED BY embeddings_key WHERE model = ? AND size = ?")?;
    let now: HashSet<i64> = ids.query_map(params![e.model(), q.len() as i64], |r| r.get(0))?.collect::<Result<_>>()?;
    // reading all of them for every question would take longer than comparing them
    known.retain(|id, _| now.contains(id));
    let mut get = c.prepare_cached("SELECT vector FROM embeddings WHERE id = ?")?;
    for id in now {
        if let std::collections::hash_map::Entry::Vacant(x) = known.entry(id) {
            let bytes: Vec<u8> = get.query_row([id], |r| r.get(0))?;
            x.insert(bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect());
        }
    }
    let mut best: Vec<(f32, i64)> = known.iter().filter(|(_, v)| v.len() == q.len()).map(|(id, v)| (dot(v, q), *id)).filter(|x| x.0 >= e.floor()).collect();
    best.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    let least = best.first().map_or(0.0, |b| b.0 - SPREAD);
    let mut place = c.prepare_cached("SELECT e.path, e.turn, e.start, f.first_row, f.last_row FROM embeddings e JOIN files f ON f.path = e.path WHERE e.id = ?")?;
    let mut v: Vec<Near> = Vec::new();
    for (alike, id) in best.into_iter().take_while(|b| b.0 >= least) {
        let (path, turn, start, first, last): (String, i64, i64, i64, i64) = place.query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?;
        let (note, row) = (path.starts_with("memory/"), row_of(turn, first, last));
        // of several parts the best one stands for the text
        if !v.iter().any(|n| (n.note, n.row) == (note, row)) {
            v.push(Near { note, row, chat: chat_id(&path).into(), start: start as usize, fit: f64::from((alike - e.floor()) / (1.0 - e.floor())).clamp(0.0, 1.0) });
            if v.len() == NEAREST {
                break;
            }
        }
    }
    Ok(v)
}

/// How alike two vectors of length 1 are. Eight sums side by side, which the compiler can turn into vector instructions.
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut sums = [0f32; 8];
    let ((x, more_x), (y, more_y)) = (a.as_chunks::<8>(), b.as_chunks::<8>());
    let rest: f32 = more_x.iter().zip(more_y).map(|(p, q)| p * q).sum();
    for (p, q) in x.iter().zip(y) {
        for i in 0..8 {
            sums[i] += p[i] * q[i];
        }
    }
    sums.iter().sum::<f32>() + rest
}

/// Reciprocal Rank Fusion: the place in a list counts, not the score, because scores of words and of vectors cannot be
/// compared. What stands in both lists comes before what is as high in one.
pub(super) fn fused<K: std::hash::Hash + Eq + Clone>(lists: [Vec<K>; 2]) -> HashMap<K, f64> {
    let mut v = HashMap::new();
    for list in lists {
        for (i, k) in list.into_iter().enumerate() {
            *v.entry(k).or_default() += 1.0 / (61.0 + i as f64);
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::super::meaning_tests::mem;
    use super::*;

    #[test]
    fn long_texts_are_cut_between_lines() {
        let all = |head: &str, text: &str| parts(head, text).into_iter().map(|p| (p.start, p.text)).collect::<Vec<_>>();
        assert_eq!(all("which pin?", "17.\n"), [(0, "which pin?\n17.".into())]);
        assert_eq!((all("only", " "), all("", "text"), all(" ", "\n").len()), (vec![(0, "only".into())], vec![(0, "text".into())], 0));
        let text = format!("{}\n\n{}", "ü".repeat(1000), "b".repeat(1000));
        assert_eq!(all("q", &text), [(0, format!("q\n{}", "ü".repeat(1000))), (1002, format!("q\n{}", "b".repeat(1000)))]);
        // a long question has a part of its own, and no part is too long for the model, nor are there too many
        let v = parts(&"q".repeat(9000), &"x".repeat(100_000));
        assert!(v.len() == PARTS && v.iter().all(|p| p.text.chars().count() <= PART + HEAD + 1) && v[0].text.len() == PART);
        assert!(v[1].text.starts_with(&"q".repeat(HEAD)) && v[2].start == PART);
    }

    #[test]
    fn the_oldest_chats_go_without_when_there_are_too_many() {
        let mut m = mem("vectormost");
        for i in 0..6 {
            m.new_chat();
            m.save_turn(&format!("q{}", i), "a", &[]).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        let fill = |most| {
            m.on_file(|c| {
                for t in missing_of(c, "m", &HashSet::new(), 100, most)? {
                    store(c, "m", &t, &vec![vec![1.0; 4]; t.parts.len()])?;
                }
                c.query_row("SELECT count(*) FROM embeddings", [], |r| r.get::<_, i64>(0))
            })
        };
        assert_eq!((fill(4), fill(100), fill(3)), (Some(4), Some(6), Some(3)));
        m.save_turn("newest", "a", &[]).unwrap();
        let kept = m.on_file(|c| {
            missing_of(c, "m", &HashSet::new(), 100, 3).map(|t| t.len()).and_then(|n| c.query_row("SELECT count(*) FROM embeddings", [], |r| Ok((n, r.get::<_, i64>(0)?))))
        });
        assert_eq!(kept, Some((1, 2)), "the oldest one made room for the new turn");
    }

    #[test]
    fn fused_ranks_what_both_lists_have_first() {
        let r = fused([vec!["a", "b", "c"], vec!["d", "b"]]);
        assert!(r["b"] > r["a"] && r["a"] == r["d"] && r["a"] > r["c"]);
    }

    #[test]
    fn all_vectors_are_compared_quickly() {
        let all: Vec<Vec<f32>> = (0..MOST).map(|i| (0..768).map(|j| ((i * 31 + j * 17) % 101) as f32 / 1000.0).collect()).collect();
        let t = std::time::Instant::now();
        let best = all.iter().map(|v| dot(v, &all[7])).fold(f32::MIN, f32::max);
        eprintln!("{} vectors: {:?}", MOST, t.elapsed());
        assert!(best > 0.0 && t.elapsed().as_secs() < 10);
        let (a, b): (Vec<f32>, Vec<f32>) = ((0..19).map(|x| x as f32).collect(), vec![2.0; 19]);
        assert_eq!(dot(&a, &b), 342.0);
    }
}
