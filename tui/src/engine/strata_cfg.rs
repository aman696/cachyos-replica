//! Reading Strata's run configs, by the rules of the launcher (`linux_config` in qwen4_linux.py).

use super::models::path_says_abliterated;
use crate::json::{self, Val};
use std::fs;
use std::path::{Path, PathBuf};

/// The arguments that tell one model from another.
const MODEL_KEYS: [&str; 3] = ["--pack", "--native", "--ple-gguf"];

#[derive(Debug)]
pub(super) struct StrataCfg {
    path: PathBuf,
    pub(super) model_name: Option<String>,
    /// The engine's arguments, always pairs.
    args: Vec<(String, String)>,
    /// More files that the launcher wants.
    others: Vec<PathBuf>,
}

impl StrataCfg {
    pub(super) fn read(qwen: &Path, path: &Path) -> Result<Self, String> {
        let bad = |why: String| format!("{}: {}", path.display(), why);
        let text = fs::read_to_string(path).map_err(|e| bad(e.to_string()))?;
        let v = json::parse(text.trim_start_matches('\u{feff}')).map_err(bad)?;
        let list: Vec<&str> = v.get("args").and_then(Val::as_arr).unwrap_or_default().iter().filter_map(Val::as_str).collect();
        let args: Vec<(String, String)> = list.as_chunks().0.iter().map(|[k, v]| (k.to_string(), localize(qwen, v))).collect();
        if !args.iter().any(|(k, _)| k == "--native") {
            return Err(bad("names no model file (--native)".into()));
        }
        let mut others: Vec<PathBuf> = v.get_str("qwen4_mtp").into_iter().map(|p| localize(qwen, p).into()).collect();
        others.extend(v.get_str("tokenizer").map(|p| Path::new(&localize(qwen, p)).join("vocab.json")));
        Ok(StrataCfg { path: path.into(), model_name: v.get_str("model_name").map(str::to_string), args, others })
    }

    fn arg(&self, key: &str) -> Option<&str> {
        self.args.iter().rfind(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    pub(super) fn ctx(&self) -> Option<u32> {
        self.arg("--max-context")?.parse().ok()
    }

    /// Everything it refers to must exist, as the launcher demands.
    pub(super) fn check_files(&self) -> Result<(), String> {
        let named = self.args.iter().map(|(_, v)| Path::new(v)).filter(|p| p.is_absolute());
        match named.chain(self.others.iter().map(PathBuf::as_path)).find(|p| !p.exists()) {
            Some(p) => Err(format!("{} is missing (named in {})", p.display(), self.path.display())),
            None => Ok(()),
        }
    }

    pub(super) fn says_abliterated(&self) -> bool {
        self.args.iter().any(|(_, v)| path_says_abliterated(Path::new(v)))
    }

    /// Are these the model files of `other`, a function from an argument to its value?
    pub(super) fn same_model<'a>(&self, other: impl Fn(&str) -> Option<&'a str>) -> bool {
        MODEL_KEYS.iter().all(|k| match (self.arg(k), other(k)) {
            (Some(a), Some(b)) => same_file(Path::new(a), Path::new(b)),
            (a, b) => a == b,
        })
    }

    /// For the check above.
    pub(super) fn value(&self, key: &str) -> Option<&str> {
        self.arg(key)
    }
}

pub(super) fn same_file(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y)
}

/// Paths from Windows: on Linux its drive F: is mounted two folders above Qwen's.
fn localize(qwen: &Path, value: &str) -> String {
    if cfg!(windows) {
        return value.into();
    }
    match (value.strip_prefix("F:\\"), qwen.parent().and_then(Path::parent)) {
        (Some(rest), Some(root)) => root.join(rest.replace('\\', "/")).to_string_lossy().into_owned(),
        _ => value.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_paths() {
        let q = Path::new("/mnt/shared/AI/qwen4");
        assert_eq!(localize(q, "F:\\AI\\qwen4\\packs\\x"), "/mnt/shared/AI/qwen4/packs/x");
        for same in ["/a/b", "auto", "2,4", "C:\\x"] {
            assert_eq!(localize(q, same), same);
        }
    }
}
