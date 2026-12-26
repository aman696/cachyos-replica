//! How far a model is that is being loaded: what its engine has read from the disk so far, beside what it read in all the
//! last time. The engine itself tells only its log file.

#[cfg(not(windows))]
use super::gate::{descendants, read_cmdline};
#[cfg(not(windows))]
use super::sharing::{marker_in, users_file};
use std::path::Path;
#[cfg(not(windows))]
use std::path::PathBuf;
use std::time::Duration;

/// One line for each model: name, bytes read, seconds.
const FILE: &str = "engine-starts";

/// A start that went well.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Start {
    pub bytes: u64,
    pub secs: u64,
}

/// Bytes that the engine on `port` has read since a kestrel started it. None: there is no such engine (yet).
pub fn read_so_far(port: u16) -> Option<u64> {
    #[cfg(windows)]
    {
        let _ = port;
        return None;
    }
    #[cfg(not(windows))]
    {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|d| d.is_absolute())?;
    let (launcher, _) = marker_in(&std::fs::File::open(users_file(&runtime, port)).ok()?)?;
    let engine = descendants(launcher).into_iter().find(|p| read_cmdline(*p).is_ok_and(|c| c.iter().any(|a| a == "--native")))?;
    rchar(&std::fs::read_to_string(format!("/proc/{}/io", engine)).ok()?)
    }
}

#[cfg(any(not(windows), test))]
fn rchar(io: &str) -> Option<u64> {
    io.lines().find_map(|l| l.strip_prefix("rchar:"))?.trim().parse().ok()
}

fn starts(data: &Path) -> Vec<(String, Start)> {
    let text = std::fs::read_to_string(data.join(FILE)).unwrap_or_default();
    let line = |l: &str| {
        let [name, bytes, secs] = l.split(' ').collect::<Vec<_>>()[..] else { return None };
        Some((name.to_string(), Start { bytes: bytes.parse().ok().filter(|b| *b > 0)?, secs: secs.parse().ok()? }))
    };
    text.lines().filter_map(line).collect()
}

pub fn last_start(data: &Path, model: &str) -> Option<Start> {
    starts(data).into_iter().find(|s| s.0 == model).map(|s| s.1)
}

pub fn keep_start(data: &Path, model: &str, now: Start) {
    let mut all = starts(data);
    all.retain(|s| s.0 != model);
    all.push((model.into(), now));
    let text: String = all.iter().map(|(n, s)| format!("{} {} {}\n", n, s.bytes, s.secs)).collect();
    let _ = std::fs::write(data.join(FILE), text); // only the estimate is lost
}

/// For the user, such as "6.1 of 13.4 GB read, last time 35 s in all".
pub fn describe(read: Option<u64>, last: Option<Start>) -> String {
    let gb = |b: u64| format!("{:.1}", b as f64 / 1e9);
    let done = match (read, last) {
        (None, _) => "starting the engine".into(),
        (Some(r), Some(l)) if r < l.bytes => format!("{} of {} GB read", gb(r), gb(l.bytes)),
        (Some(_), Some(_)) => "all read, getting ready".into(),
        (Some(r), None) => format!("{} GB read", gb(r)),
    };
    last.map_or(done.clone(), |l| format!("{}; last time it took {} s", done, l.secs))
}

/// How often a new line comes.
pub const EVERY: Duration = Duration::from_secs(1);

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn the_line_says_only_what_is_known() {
        let last = Some(Start { bytes: 13_400_000_000, secs: 35 });
        assert_eq!(describe(None, None), "starting the engine");
        assert_eq!(describe(Some(6_120_000_000), None), "6.1 GB read");
        assert_eq!(describe(Some(6_120_000_000), last), "6.1 of 13.4 GB read; last time it took 35 s");
        assert_eq!(describe(Some(13_400_000_000), last), "all read, getting ready; last time it took 35 s");
    }

    #[test]
    fn the_last_start_of_each_model_is_kept() {
        let d = super::super::fakes::temp_dir("starts");
        assert_eq!(last_start(&d, "qwen"), None);
        for (name, secs) in [("qwen", 30), ("gsq", 40), ("qwen", 31)] {
            keep_start(&d, name, Start { bytes: 5, secs });
        }
        assert_eq!((last_start(&d, "qwen").unwrap().secs, last_start(&d, "gsq").unwrap().secs), (31, 40));
        std::fs::write(d.join(FILE), "nonsense\nqwen 0 5\ngsq x 1\nmiro 7 8\n").unwrap();
        assert!(last_start(&d, "qwen").is_none() && last_start(&d, "gsq").is_none() && last_start(&d, "miro").is_some());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn what_a_process_has_read() {
        let before = rchar(&std::fs::read_to_string("/proc/self/io").unwrap()).unwrap();
        std::fs::read("/proc/self/exe").unwrap();
        assert!(rchar(&std::fs::read_to_string("/proc/self/io").unwrap()).unwrap() > before);
        assert_eq!(rchar("wchar: 5\n"), None);
    }
}
