//! The parser of `settings.toml`, one setting on each line, and changing single lines of it.

use super::PREFIX;
use crate::engine::toml::{is_end, parse_value, Value};
use std::collections::BTreeMap;

pub(super) const NAME: &str = "settings.toml";

/// The full path of a file or folder.
const PATHS: [&str; 10] =
    ["vision_cli", "vision_model", "vision_mmproj", "ocr_model", "ocr_mmproj", "rapidocr_dir", "whisper_cli", "whisper_model", "embed_server", "embed_model"];
const DEVICE: &str = "vision_device";
const KEEP: &str = "keep";
const LSP: &str = "lsp";

const TOP: &str = "\
# Settings of kestrel, one on each line. kestrel setup writes them; you can change them by hand.
# An environment variable with the same name wins: KESTREL_WHISPER_CLI for whisper_cli.
";

/// Name and value.
pub(super) type File = BTreeMap<String, String>;

/// The name in the file for a variable; None: it can only be set as a variable.
pub(super) fn name_of(key: &str) -> Option<String> {
    let name = key.strip_prefix(PREFIX)?.to_ascii_lowercase();
    (PATHS.contains(&name.as_str()) || name == DEVICE || name == KEEP || name == LSP).then_some(name)
}

pub(super) fn parse(src: &str) -> Result<File, String> {
    let mut all = File::new();
    for (i, line) in src.lines().enumerate() {
        let at = |e: String| format!("line {}: {}", i + 1, e);
        let Some((name, value)) = split(line).map_err(at)? else { continue };
        check(&name, &value).map_err(at)?;
        if all.contains_key(&name) {
            return Err(at(format!("{} is there twice", name)));
        }
        all.insert(name, value);
    }
    Ok(all)
}

/// Name and value of a line; None: it has none.
fn split(line: &str) -> Result<Option<(String, String)>, String> {
    let line = line.trim_start_matches('\u{feff}').trim();
    if is_end(line) {
        return Ok(None);
    }
    let (name, value) = line.split_once('=').ok_or("expected name = \"value\"")?;
    match parse_value(value)? {
        Value::Text(v) => Ok(Some((name.trim().into(), v))),
        _ => Err(format!("{} must be a text in \"quotes\"", name.trim())),
    }
}

fn check(name: &str, value: &str) -> Result<(), String> {
    match name {
        n if PATHS.contains(&n) && value.starts_with('/') => Ok(()),
        n if PATHS.contains(&n) => Err(format!("{} must be a full path, starting with /", n)),
        DEVICE => crate::vision::Vulkan::number(value).map(|_| ()),
        KEEP => crate::engine::keep_time(value).map(|_| ()),
        LSP if ["on", "off"].contains(&value) => Ok(()),
        LSP => Err(format!("{} can be on or off", LSP)),
        _ => Err(format!("unknown setting {} (known: {}, {}, {}, {})", name, PATHS.join(", "), DEVICE, KEEP, LSP)),
    }
}

/// `src` with these settings: a line that is there is changed, the others come at the end. All else stays as it is.
pub(super) fn with(src: &str, new: &[(String, String)]) -> Result<String, String> {
    let mut lines: Vec<String> = if src.trim().is_empty() { TOP } else { src }.lines().map(str::to_string).collect();
    for (name, value) in new {
        check(name, value)?;
        let quote = if value.contains(['"', '\\']) { '\'' } else { '"' };
        let line = format!("{} = {}{}{}", name, quote, value, quote);
        match lines.iter_mut().find(|l| split(l).is_ok_and(|s| s.is_some_and(|(n, _)| n == *name))) {
            Some(old) => *old = line,
            None => lines.push(line),
        }
    }
    let text = lines.join("\n") + "\n";
    let read = parse(&text)?;
    // such as a path with a line end or both kinds of quotes in it
    match new.iter().find(|(n, v)| read.get(n) != Some(v)) {
        Some((n, _)) => Err(format!("{} cannot be written into {}", n, NAME)),
        None => Ok(text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_and_their_errors() {
        let f = parse("\u{feff}# x\n\nwhisper_cli = \"/a b/w\" # mine\nvision_device='vulkan'\nkeep = \"30m\"\n").unwrap();
        assert_eq!((f["whisper_cli"].as_str(), f["vision_device"].as_str(), f["keep"].as_str(), f.len()), ("/a b/w", "vulkan", "30m", 3));
        for (src, why) in [
            ("whisper_cli", "line 1: expected"),
            ("\nwhisper_cli = 5", "line 2: whisper_cli must be a text"),
            ("whisper_cli = \"w\"", "full path"),
            ("whisper_cli = \"/a", "closing"),
            ("vision_device = \"CUDA0\"", "line 1: "),
            ("keep = \"soon\"", "line 1: "),
            ("lsp = \"maybe\"", "line 1: lsp can be on or off"),
            ("bash_mem = \"4G\"", "unknown setting bash_mem"),
            ("ocr_model = \"/a\"\nocr_model = \"/b\"", "line 2: ocr_model is there twice"),
        ] {
            let e = parse(src).unwrap_err();
            assert!(e.contains(why), "{:?}: {}", src, e);
        }
    }

    #[test]
    fn only_these_variables_can_be_in_the_file() {
        assert_eq!(name_of("KESTREL_WHISPER_CLI").as_deref(), Some("whisper_cli"));
        for other in ["KESTREL_BASH_MEM", "KESTREL_INSIDE", "KESTREL_VISION_VK_ICD", "KESTREL_QWEN_DIR", "WHISPER_CLI"] {
            assert_eq!(name_of(other), None, "{}", other);
        }
    }

    #[test]
    fn a_change_keeps_the_rest() {
        let new = |n: &str, v: &str| (n.to_string(), v.to_string());
        let s = with("", &[new("ocr_model", "/m")]).unwrap();
        assert!(s.starts_with("# Settings of kestrel") && s.ends_with("\nocr_model = \"/m\"\n"));
        let s = with("# mine\nocr_model = \"/old\" # x\nkeep = \"5m\"", &[new("ocr_model", "/q\"q"), new("embed_model", "/e")]).unwrap();
        assert_eq!(s, "# mine\nocr_model = '/q\"q'\nkeep = \"5m\"\nembed_model = \"/e\"\n");
        for bad in ["/a\nkeep = \"5m\"", "/a'\"b", "relative"] {
            assert!(with("", &[new("ocr_model", bad)]).is_err(), "{:?}", bad);
        }
        assert!(with("nonsense", &[new("ocr_model", "/m")]).unwrap_err().contains("line 1"), "a wrong file is not written over");
    }
}
