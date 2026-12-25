//! The parser of `models.toml` in kestrel's data folder, the user's own models.

use super::models::{BUILT_IN, STRATA_CTX};
use std::path::PathBuf;

/// Less leaves no room for kestrel's own instructions.
const MIN_CTX: u32 = 8192;
const MAX_CTX: u32 = 1 << 20;

/// One model as written there. It has either `runcfg` or `script`.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Entry {
    pub(super) name: String,
    pub(super) description: String,
    pub(super) runcfg: Option<PathBuf>,
    pub(super) script: Option<PathBuf>,
    pub(super) id: Option<String>,
    pub(super) ctx: Option<u32>,
    pub(super) abliterated: bool,
}

/// The whole file.
#[derive(Debug, Default, PartialEq)]
pub(super) struct File {
    /// The model kestrel starts with; None: normal Qwen.
    pub(super) default: Option<String>,
    pub(super) entries: Vec<Entry>,
}

pub(crate) enum Value {
    Text(String),
    Number(u32),
    Flag(bool),
}

/// The small part of TOML that models.toml may use, each entry on one line:
///   default = "NAME"             # first, before the models: the one kestrel starts with, also a built-in or found one
///   [model.NAME]
///   runcfg = "file.json"         # a Strata run config; a relative path starts in Qwen's folder
///   script = "/abs/path.sh"      # or: a bash script that runs llama-server (context as $1, port as $PORT)
///   id = "alias"                 # `model` in requests; with a script: needed, the server's --alias
///   ctx = 65536
///   abliterated = true
///   description = "text"
pub(super) fn parse(src: &str) -> Result<File, String> {
    let mut default = None;
    let mut entries: Vec<(usize, Entry)> = Vec::new();
    let mut seen: Vec<String> = Vec::new(); // keys of the current model
    for (i, raw) in src.lines().enumerate() {
        let line = raw.trim_start_matches('\u{feff}').trim();
        if is_end(line) {
            continue;
        }
        let at = |e: String| format!("line {}: {}", i + 1, e);
        if line.starts_with('[') {
            let name = head(line).map_err(at)?;
            if entries.iter().any(|(_, e)| e.name == name) {
                return Err(at(format!("model {} is there twice", name)));
            }
            entries.push((i + 1, Entry { name, ..Entry::default() }));
            seen.clear();
            continue;
        }
        let (key, value) = line.split_once('=').ok_or_else(|| at("expected key = value".into()))?;
        let key = key.trim().to_string();
        if key == "default" && entries.is_empty() {
            match parse_value(value).map_err(at)? {
                _ if default.is_some() => return Err(at("default is there twice".into())),
                Value::Text(s) if !s.trim().is_empty() => default = Some(s),
                _ => return Err(at("default must be a model's name in \"quotes\"".into())),
            }
            continue;
        }
        let (_, entry) = entries.last_mut().ok_or_else(|| at("a [model.NAME] line must come first".into()))?;
        if seen.contains(&key) {
            return Err(at(format!("{} is there twice", key)));
        }
        parse_value(value).and_then(|v| set(entry, &key, v)).map_err(at)?;
        seen.push(key);
    }
    for (n, e) in &entries {
        check(e).map_err(|why| format!("line {}: model {} {}", n, e.name, why))?;
    }
    Ok(File { default, entries: entries.into_iter().map(|(_, e)| e).collect() })
}

fn head(line: &str) -> Result<String, String> {
    let name = line
        .strip_prefix("[model.")
        .and_then(|r| r.split_once(']'))
        .filter(|(_, rest)| is_end(rest))
        .ok_or("expected [model.NAME]")?
        .0;
    if name.is_empty() || name.len() > 32 || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
        return Err("a model's name has 1 to 32 letters, digits, _ or -".into());
    }
    if BUILT_IN.contains(&name.to_ascii_lowercase().as_str()) {
        return Err(format!("{} is a built-in model; take another name", name));
    }
    Ok(name.into())
}

fn set(e: &mut Entry, key: &str, value: Value) -> Result<(), String> {
    match (key, value) {
        ("runcfg", Value::Text(s)) if !s.is_empty() => e.runcfg = Some(s.into()),
        ("script", Value::Text(s)) if s.starts_with('/') => e.script = Some(s.into()),
        ("script", _) => return Err("script must be an absolute path in \"quotes\"".into()),
        ("id", Value::Text(s)) if !s.is_empty() => e.id = Some(s),
        ("description", Value::Text(s)) => e.description = s,
        ("runcfg" | "id" | "description", _) => return Err(format!("{} must be a text in \"quotes\"", key)),
        ("ctx", Value::Number(n)) if (MIN_CTX..=MAX_CTX).contains(&n) => e.ctx = Some(n),
        ("ctx", _) => return Err(format!("ctx must be a number from {} to {}", MIN_CTX, MAX_CTX)),
        ("abliterated", Value::Flag(b)) => e.abliterated = b,
        ("abliterated", _) => return Err("abliterated must be true or false".into()),
        _ => return Err(format!("unknown key {} (known: runcfg, script, id, ctx, abliterated, description)", key)),
    }
    Ok(())
}

fn check(e: &Entry) -> Result<(), String> {
    match (&e.runcfg, &e.script) {
        (None, None) => Err("needs runcfg or script".into()),
        (Some(_), Some(_)) => Err("has runcfg and script; only one is possible".into()),
        (None, Some(_)) if e.id.is_none() => Err("needs an id: the --alias that its script gives llama-server".into()),
        (Some(_), None) if e.ctx.is_some_and(|c| c > STRATA_CTX) => Err(format!("has a ctx above {}, the most Strata gets", STRATA_CTX)),
        _ => Ok(()),
    }
}

/// Nothing more but a comment.
pub(crate) fn is_end(s: &str) -> bool {
    let s = s.trim_start();
    s.is_empty() || s.starts_with('#')
}

pub(crate) fn parse_value(s: &str) -> Result<Value, String> {
    let s = s.trim();
    let (value, rest) = match s.chars().next() {
        Some(q @ ('"' | '\'')) => {
            let (text, rest) = s[1..].split_once(q).ok_or_else(|| format!("the text has no closing {}", q))?;
            if q == '"' && text.contains('\\') {
                return Err("no backslash in \"quotes\"; use 'single quotes'".into());
            }
            (Value::Text(text.into()), rest)
        }
        _ => {
            let (word, rest) = s.split_at(s.find(|c: char| c.is_whitespace() || c == '#').unwrap_or(s.len()));
            let value = match word {
                "true" => Value::Flag(true),
                "false" => Value::Flag(false),
                w if w.starts_with(|c: char| c.is_ascii_digit()) => {
                    Value::Number(w.replace('_', "").parse().map_err(|_| format!("{} is not a number", w))?)
                }
                _ => return Err("expected a text in \"quotes\", a number, true or false".into()),
            };
            (value, rest)
        }
    };
    if !is_end(rest) {
        return Err(format!("unexpected text after the value: {}", rest.trim().chars().take(40).collect::<String>()));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn good() {
        let src = "\u{feff}# mine\n[model.fast] # x\nscript = \"/m/run # 1.sh\" # here\nid='fast'\nctx = 65_536\nabliterated = true\n\n  [model.b_2]\nruncfg = \"own.json\"\ndescription = \"\"\nabliterated=false";
        let fast = Entry { name: "fast".into(), script: Some("/m/run # 1.sh".into()), id: Some("fast".into()), ctx: Some(65_536), abliterated: true, ..Entry::default() };
        let b = Entry { name: "b_2".into(), runcfg: Some("own.json".into()), ..Entry::default() };
        assert_eq!(parse(src), Ok(File { default: None, entries: vec![fast, b.clone()] }));
        assert_eq!(parse("\n# nothing\n"), Ok(File::default()));
        assert_eq!(parse("default = \"b_2\" # mine\n[model.b_2]\nruncfg = \"own.json\""), Ok(File { default: Some("b_2".into()), entries: vec![b] }));
    }

    #[test]
    fn bad() {
        for (src, line, why) in [
            ("ctx = 1", 1, "must come first"),
            ("default = 5", 1, "in \"quotes\""),
            ("default = \" \"", 1, "in \"quotes\""),
            ("default = \"a\"\ndefault = \"b\"", 2, "twice"),
            ("[model.a]\ndefault = \"a\"", 2, "unknown key default"),
            ("[server.a]", 1, "expected [model.NAME]"),
            ("[model.a] x", 1, "expected [model.NAME]"),
            ("[model.a b]", 1, "letters, digits"),
            ("[model.Qwen]", 1, "built-in"),
            ("[model.a]\nfoo = 1", 2, "unknown key foo"),
            ("[model.a]\nfoo", 2, "key = value"),
            ("[model.a]\nscript = \"run.sh\"", 2, "absolute path"),
            ("[model.a]\nscript = /run.sh", 2, "quotes"),
            ("[model.a]\nscript = \"/run.sh", 2, "no closing \""),
            ("[model.a]\nscript = \"/a\\\"b\"", 2, "backslash"),
            ("[model.a]\nid = 5", 2, "id must be a text"),
            ("[model.a]\nctx = \"65536\"", 2, "ctx must be a number"),
            ("[model.a]\nctx = 100", 2, "ctx must be a number from"),
            ("[model.a]\nctx = 6k", 2, "6k is not a number"),
            ("[model.a]\nabliterated = 1", 2, "true or false"),
            ("[model.a]\nabliterated = true false", 2, "unexpected text"),
            ("[model.a]\nid = \"x\"\nid = \"y\"", 3, "twice"),
            ("[model.a]\nruncfg = \"x\"\n[model.a]", 3, "twice"),
            ("\n[model.a]\nid = \"x\"", 2, "needs runcfg or script"),
            ("[model.a]\nscript = \"/x\"", 1, "needs an id"),
            ("[model.a]\nscript = \"/x\"\nruncfg = \"y\"", 1, "only one"),
            ("[model.a]\nruncfg = \"y\"\nctx = 200000", 1, "above 131072"),
        ] {
            let e = parse(src).unwrap_err();
            assert!(e.starts_with(&format!("line {}: ", line)) && e.contains(why), "{:?} gave {}", src, e);
        }
    }
}
