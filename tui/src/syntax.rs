//! Which tree-sitter grammar reads a file or a named language, and the limits for every parse.
//!
//! A broken text can cost the parser gigabytes: at the end of `x => x => …` read as C it copies its whole stack once for each
//! way through it, 300 MB for 5 KB and more with the square of the length. That is one step, in which it asks nobody whether
//! to go on, and it ends the process when it gets no memory. So `limited` counts what the parser takes.

use std::cell::RefCell;
use std::collections::HashSet;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};
use tree_sitter::Language;

/// Memory for one parse: this much, and for each byte of the text so much more, but never above the last.
const MEM_BASE: usize = 24 << 20;
const MEM_EACH: usize = 100;
const MEM_MAX: usize = 160 << 20;
/// A parse that does not stop when it is told to gets this long.
const GRACE: Duration = Duration::from_millis(500);
/// A stopped parse gives the parser's memory back, but its thread stays, with its text and its stack. So much may stay all
/// together; after that nothing is parsed until kestrel starts again.
const LOST_MAX: usize = 64 << 20;
const LOST_EACH: usize = 256 << 10;
static LOST: AtomicUsize = AtomicUsize::new(0);

/// What the parser of this thread has, and when that is too much.
struct Count {
    used: usize,
    most: usize,
    max: usize,
    /// Bytes of the text.
    text: usize,
    /// Its blocks of memory, to free them when the parse is stopped.
    blocks: HashSet<usize>,
    over: Arc<AtomicBool>,
}

thread_local!(static COUNT: RefCell<Option<Count>> = const { RefCell::new(None) });

extern "C" {
    fn malloc(size: usize) -> *mut c_void;
    fn calloc(n: usize, size: usize) -> *mut c_void;
    fn realloc(p: *mut c_void, size: usize) -> *mut c_void;
    fn free(p: *mut c_void);
    #[cfg(unix)]
    fn malloc_usable_size(p: *mut c_void) -> usize;
    #[cfg(unix)]
    fn malloc_trim(keep: usize) -> i32;
    #[cfg(windows)]
    fn _msize(p: *mut c_void) -> usize;
    #[cfg(windows)]
    fn _heapmin() -> i32;
}

unsafe fn usable_size(p: *mut c_void) -> usize {
    if p.is_null() {
        return 0;
    }
    #[cfg(unix)]
    {
        malloc_usable_size(p)
    }
    #[cfg(windows)]
    {
        _msize(p)
    }
}

/// None in a thread that does not count, or that is just ending.
fn count<R>(f: impl FnOnce(&mut Count) -> R) -> Option<R> {
    COUNT.try_with(|c| c.borrow_mut().as_mut().map(f)).ok().flatten()
}

/// Is there room for `new` more bytes when `old` go? If not, the thread stays here for good: the parser can neither be told
/// that there is no memory nor be left from inside. What it had is freed; it never wakes up to use it.
fn room(new: usize, old: usize) {
    let stopped = count(|c| {
        let used = c.used.saturating_sub(old).saturating_add(new);
        let stop = used > c.max || c.over.load(Ordering::SeqCst);
        if !stop {
            (c.used, c.most) = (used, c.most.max(used));
        }
        stop.then(|| (std::mem::take(&mut c.blocks), c.over.clone(), c.text))
    });
    if let Some(Some((blocks, over, text))) = stopped {
        // SAFETY: these are blocks that only this thread knows (see `limited`), and it runs no code of the parser any more
        blocks.into_iter().for_each(|p| unsafe { free(p as *mut c_void) });
        give_back();
        LOST.fetch_add(text + LOST_EACH, Ordering::SeqCst);
        over.store(true, Ordering::SeqCst);
        loop {
            std::thread::park();
        }
    }
}

/// malloc keeps what was freed for later, for each thread.
fn give_back() {
    // SAFETY: may be called at any time
    #[cfg(unix)]
    unsafe {
        malloc_trim(0);
    }
    #[cfg(windows)]
    unsafe {
        _heapmin();
    }
}

fn got(p: *mut c_void, size: usize) -> *mut c_void {
    if p.is_null() && size > 0 {
        std::process::abort(); // as the parser does by itself: there really is no memory
    }
    p
}

unsafe extern "C" fn count_malloc(size: usize) -> *mut c_void {
    room(size, 0);
    counted(got(malloc(size), size), size)
}

unsafe extern "C" fn count_calloc(n: usize, size: usize) -> *mut c_void {
    let all = n.saturating_mul(size);
    room(all, 0);
    counted(got(calloc(n, size), all), all)
}

unsafe extern "C" fn count_realloc(p: *mut c_void, size: usize) -> *mut c_void {
    room(size, usable_size(p));
    let new = got(realloc(p, size), size);
    count(|c| c.blocks.remove(&(p as usize)));
    counted(new, size)
}

unsafe extern "C" fn count_free(p: *mut c_void) {
    let size = usable_size(p);
    count(|c| {
        if c.blocks.remove(&(p as usize)) {
            c.used = c.used.saturating_sub(size);
        }
    });
    free(p);
}

/// The block can be larger than what was asked for, and `count_free` takes off its real size.
unsafe fn counted(p: *mut c_void, asked: usize) -> *mut c_void {
    let more = usable_size(p).saturating_sub(asked);
    count(|c| {
        c.used += more;
        c.blocks.insert(p as usize)
    });
    p
}

/// The only way to parse: runs `work`, which reads a text of `bytes` bytes with tree-sitter (or its highlighter), in a thread
/// of its own with a limit for time and memory. None: a limit was reached, or `cancel` was set.
/// `work` gets a flag and should end soon when it is set (progress callback). It must return plain data, and nothing that it
/// makes with tree-sitter may live longer than itself: no tree, and no query in a static, for its memory can be freed.
pub fn limited<T: Send + 'static>(bytes: usize, until: Instant, cancel: &AtomicBool, work: impl FnOnce(&AtomicBool) -> T + Send + 'static) -> Option<T> {
    let max = bytes.saturating_mul(MEM_EACH).saturating_add(MEM_BASE).min(MEM_MAX);
    limited_to(max, bytes, until, cancel, work)
}

fn limited_to<T: Send + 'static>(max: usize, text: usize, until: Instant, cancel: &AtomicBool, work: impl FnOnce(&AtomicBool) -> T + Send + 'static) -> Option<T> {
    static COUNTING: Once = Once::new();
    // SAFETY: all four belong to malloc, as the parser's own do, so also blocks from before can be freed; `room` never
    // returns without memory. Every parse comes through here, so nothing runs in the parser during the change.
    COUNTING.call_once(|| unsafe {
        tree_sitter::set_allocator(Some(tree_sitter::Allocator { malloc: count_malloc, calloc: count_calloc, realloc: count_realloc, free: count_free }));
    });
    if LOST.load(Ordering::SeqCst) > LOST_MAX {
        return None;
    }
    let (stop, over) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let (tx, rx) = mpsc::channel();
    let (their_stop, their_over) = (stop.clone(), over.clone());
    let run = move || {
        COUNT.set(Some(Count { used: 0, most: 0, max, text, blocks: HashSet::new(), over: their_over }));
        let out = work(&their_stop);
        if COUNT.take().is_some_and(|c| c.most > MEM_BASE) {
            give_back();
        }
        let _ = tx.send(out);
    };
    std::thread::Builder::new().name("parser".into()).stack_size(8 << 20).spawn(run).ok()?;
    let mut told: Option<Instant> = None;
    loop {
        match rx.recv_timeout(Duration::from_millis(10)) {
            Ok(out) => return told.is_none().then_some(out),
            Err(RecvTimeoutError::Disconnected) => return None,
            Err(RecvTimeoutError::Timeout) => {}
        }
        if over.load(Ordering::SeqCst) {
            return None;
        }
        if told.is_none() && (cancel.load(Ordering::SeqCst) || Instant::now() > until) {
            stop.store(true, Ordering::SeqCst);
            told = Some(Instant::now());
        }
        if told.is_some_and(|t| t.elapsed() > GRACE) {
            over.store(true, Ordering::SeqCst); // it sleeps at its next allocation
            return None;
        }
    }
}

/// Endings of the files that `language` knows.
pub const ENDINGS: &[&str] = &[
    "rs", "py", "pyi", "pyw", "c", "h", "cc", "cpp", "cxx", "hh", "hpp", "hxx", "inl", "ino", "js", "jsx", "mjs", "cjs", "ts", "mts", "cts", "tsx",
];

/// For a path, by its ending, or for a name such as `rust` or `py`, as it stands behind the ``` of a code block.
pub fn language(path_or_name: &str) -> Option<Language> {
    let low = path_or_name.trim().to_lowercase();
    let file = low.rsplit('/').next().unwrap_or("");
    let ending = file.rsplit_once('.').map(|(_, e)| e);
    // a file without an ending has no language, whatever it is called
    let name = if low.contains('/') { ending? } else { ending.unwrap_or(file) };
    Some(match name {
        "rs" | "rust" => tree_sitter_rust::LANGUAGE.into(),
        "py" | "pyi" | "pyw" | "python" | "python3" => tree_sitter_python::LANGUAGE.into(),
        "c" => tree_sitter_c::LANGUAGE.into(),
        // a header can be either; the grammar of C++ reads nearly all of C, too
        "h" | "cc" | "cpp" | "cxx" | "c++" | "hh" | "hpp" | "hxx" | "inl" | "ino" | "arduino" => tree_sitter_cpp::LANGUAGE.into(),
        "js" | "jsx" | "mjs" | "cjs" | "javascript" | "node" => tree_sitter_javascript::LANGUAGE.into(),
        "ts" | "mts" | "cts" | "typescript" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        "tsx" => tree_sitter_typescript::LANGUAGE_TSX.into(),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_and_names_have_a_language() {
        for e in ENDINGS {
            assert!(language(&format!("/a.b/x.{}", e)).is_some() && language(e).is_some(), "{}", e);
        }
        for (a, b) in [("src/main.rs", "rust"), ("A.PY", "Python"), ("x.tsx", "tsx"), ("x.d.ts", "typescript"), ("x.h", "c++"), ("x.c", "c"), ("./m.mjs", "js")] {
            assert!(language(a).is_some() && language(a) == language(b), "{} {}", a, b);
        }
        assert!(language("x.ts") != language("x.tsx") && language("x.c") != language("x.cpp"));
        for no in ["", ".", "text", "a.txt", "dir/python", "dir.rs/file", "/bin/c", "Makefile"] {
            assert!(language(no).is_none(), "{}", no);
        }
    }

    fn parse(text: &str, name: &str, until: Duration, cancel: bool) -> Option<bool> {
        let (src, lang) = (text.to_string(), language(name).unwrap());
        limited(src.len(), Instant::now() + until, &AtomicBool::new(cancel), move |_| {
            let mut p = tree_sitter::Parser::new();
            p.set_language(&lang).unwrap();
            p.parse(&src, None).unwrap().root_node().has_error()
        })
    }

    #[test]
    fn a_parse_has_limits() {
        let minute = Duration::from_secs(60);
        assert_eq!((parse("int a;", "c", minute, false), parse("int a = ;", "c", minute, false)), (Some(false), Some(true)));
        // quadratic in one step of the parser: 5 GB without the limit
        let t = Instant::now();
        assert_eq!(parse(&"x => ".repeat(4000), "c", minute, false), None);
        // one that never looks at its flag is left behind, and the next one works
        let long = "int f(int a) { return a + 1; }\n".repeat(50_000);
        assert_eq!(parse(&long, "c", Duration::ZERO, false), None);
        assert_eq!(parse(&long, "c", minute, true), None);
        assert!(t.elapsed() < Duration::from_secs(20), "{:?}", t.elapsed());
        assert_eq!(parse(&long, "c", minute, false), Some(false));
        assert_eq!(limited(0, Instant::now() + minute, &AtomicBool::new(false), |_| 7), Some(7));
        // what is given back does not count
        let many = limited_to(1 << 20, 0, Instant::now() + minute, &AtomicBool::new(false), |_| unsafe {
            for _ in 0..100 {
                let p = count_realloc(count_malloc(1 << 18), 1 << 19);
                count_free(p);
                count_free(count_calloc(2, 1 << 18));
            }
        });
        assert_eq!(many, Some(()));
    }

    #[test]
    fn every_grammar_fits_the_parser() {
        for e in ENDINGS {
            tree_sitter::Parser::new().set_language(&language(e).unwrap()).unwrap();
        }
    }
}
