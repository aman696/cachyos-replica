//! The servers to start, from `mcp.toml` in kestrel's data folder: what is known of one, and the parser of that file.

use super::tools::clip;
use std::path::PathBuf;

/// How to start one server.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Spec {
    pub(super) name: String,
    pub(super) command: String,
    pub(super) args: Vec<String>,
    pub(super) env: Vec<(String, String)>,
    /// Only these tools, by the server's own names.
    pub(super) tools: Option<Vec<String>>,
    /// The built-in one: tools keep their names.
    pub(super) preset: bool,
}

pub(super) fn config_path() -> Option<PathBuf> {
    let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).or(std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
    Some(data?.join("kestrel/mcp.toml"))
}

/// The small part of TOML that mcp.toml may use, each entry on one line:
///   [server.NAME]
///   command = "program"          # a name on PATH or an absolute path
///   args = ["a", "b"]
///   env = {KEY = "value"}        # or a table [server.NAME.env]
///   tools = ["only", "these"]
pub(super) fn parse_config(src: &str) -> Result<Vec<Spec>, String> {
    let mut specs: Vec<(usize, Spec)> = Vec::new();
    let mut seen: Vec<String> = Vec::new(); // keys and tables of the current server
    let mut in_env = false;
    for (i, raw) in src.lines().enumerate() {
        let n = i + 1;
        let mut c = Cur(raw.trim_start_matches('\u{feff}').trim());
        let at = |e: String| format!("line {}: {}", n, e);
        if c.end() {
            continue;
        }
        if c.eat('[') {
            const HEAD: &str = "expected [server.NAME] or [server.NAME.env]";
            let head = c.0.split_once(']').filter(|(_, rest)| Cur(rest).end()).ok_or_else(|| at(HEAD.into()))?.0;
            let mut parts = head.trim().split('.');
            let (Some("server"), Some(name), sub, None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
                return Err(at(HEAD.into()));
            };
            if !is_key(name) || name.len() > 32 {
                return Err(at("a server's name has 1 to 32 letters, digits, _ or -".into()));
            }
            in_env = match sub {
                None => {
                    if specs.iter().any(|(_, s)| s.name == name) {
                        return Err(at(format!("server {} is there twice", name)));
                    }
                    specs.push((n, Spec { name: name.into(), ..Spec::default() }));
                    seen.clear();
                    false
                }
                Some("env") if specs.last().is_some_and(|(_, s)| s.name == name) => {
                    if seen.iter().any(|k| k == "env") {
                        return Err(at("env is there twice".into()));
                    }
                    seen.push("env".into());
                    true
                }
                Some("env") => return Err(at(format!("[server.{}.env] must follow [server.{}]", name, name))),
                Some(_) => return Err(at(HEAD.into())),
            };
            continue;
        }
        let key = c.key().map_err(at)?;
        let Some((_, spec)) = specs.last_mut() else {
            return Err(at("a [server.NAME] line must come first".into()));
        };
        if in_env {
            if spec.env.iter().any(|(k, _)| *k == key) {
                return Err(at(format!("{} is there twice", key)));
            }
            spec.env.push((key, c.string().map_err(at)?));
        } else {
            if seen.contains(&key) {
                return Err(at(format!("{} is there twice", key)));
            }
            match key.as_str() {
                "command" => {
                    spec.command = c.string().map_err(at)?;
                    // a relative path would run whatever the current project has there
                    if spec.command.is_empty() || (spec.command.contains('/') && !spec.command.starts_with('/')) {
                        return Err(at("command must be a program's name or an absolute path".into()));
                    }
                }
                "args" => spec.args = c.strings().map_err(at)?,
                "tools" => spec.tools = Some(c.strings().map_err(at)?),
                "env" => spec.env = c.table().map_err(at)?,
                "url" | "type" | "transport" | "headers" => return Err(at(format!("{}: only local servers with a command are supported", key))),
                _ => return Err(at(format!("unknown key {} (known: command, args, env, tools)", key))),
            }
            seen.push(key);
        }
        if !c.end() {
            return Err(at(format!("unexpected text after the value: {}", clip(c.0, 40))));
        }
    }
    if let Some((n, s)) = specs.iter().find(|(_, s)| s.command.is_empty()) {
        return Err(format!("line {}: server {} has no command", n, s.name));
    }
    Ok(specs.into_iter().map(|(_, s)| s).collect())
}

fn is_key(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// The rest of one line of the config file.
struct Cur<'a>(&'a str);

impl Cur<'_> {
    fn eat(&mut self, c: char) -> bool {
        self.0 = self.0.trim_start();
        let rest = self.0.strip_prefix(c);
        self.0 = rest.unwrap_or(self.0);
        rest.is_some()
    }

    /// Nothing more but a comment.
    fn end(&self) -> bool {
        let r = self.0.trim_start();
        r.is_empty() || r.starts_with('#')
    }

    /// `KEY =`
    fn key(&mut self) -> Result<String, String> {
        self.0 = self.0.trim_start();
        let len = self.0.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-')).unwrap_or(self.0.len());
        let key = self.0[..len].to_string();
        self.0 = &self.0[len..];
        if key.is_empty() || !self.eat('=') {
            return Err("expected key = value".into());
        }
        Ok(key)
    }

    fn string(&mut self) -> Result<String, String> {
        if self.eat('\'') {
            let (s, rest) = self.0.split_once('\'').ok_or("the text has no closing '")?;
            self.0 = rest;
            return Ok(s.into());
        }
        if !self.eat('"') {
            return Err("expected a text in \"quotes\"".into());
        }
        let mut out = String::new();
        let mut it = self.0.char_indices();
        while let Some((i, c)) = it.next() {
            match c {
                '"' => {
                    self.0 = &self.0[i + 1..];
                    return Ok(out);
                }
                '\\' => out.push(match it.next().map(|(_, e)| e) {
                    Some(e @ ('"' | '\\')) => e,
                    Some('n') => '\n',
                    Some('t') => '\t',
                    _ => return Err("only \\\" \\\\ \\n \\t are known after a backslash; or use 'single quotes'".into()),
                }),
                c => out.push(c),
            }
        }
        Err("the text has no closing \"".into())
    }

    /// Items up to `close`, with commas between them.
    fn items<T>(&mut self, close: char, mut item: impl FnMut(&mut Self) -> Result<T, String>) -> Result<Vec<T>, String> {
        let mut out = Vec::new();
        while !self.eat(close) {
            if self.end() {
                return Err(format!("no closing {} on this line", close));
            }
            out.push(item(self)?);
            if !self.eat(',') && !self.0.starts_with(close) {
                return Err(format!("expected , or {} on this line", close));
            }
        }
        Ok(out)
    }

    fn strings(&mut self) -> Result<Vec<String>, String> {
        if !self.eat('[') {
            return Err("expected a list: [\"a\", \"b\"]".into());
        }
        self.items(']', Self::string)
    }

    fn table(&mut self) -> Result<Vec<(String, String)>, String> {
        if !self.eat('{') {
            return Err("expected {KEY = \"value\"}".into());
        }
        let v = self.items('}', |c| Ok((c.key()?, c.string()?)))?;
        match v.iter().enumerate().find(|(i, (k, _))| v[..*i].iter().any(|(o, _)| o == k)) {
            Some((_, (k, _))) => Err(format!("{} is there twice", k)),
            None => Ok(v),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_good() {
        let src = "# servers\n[server.files]\ncommand = \"/usr/bin/files\" # here\nargs = [\"--dir\", 'C:\\x', \"a \\\"b\\\" # c\",]\nenv = { A = \"1\", B-2 = \"\" }\ntools = []\n\n[server.db_1]\n  command='db'\n[server.db_1.env]\nKEY = \"v=1\"\n";
        let v = parse_config(src).unwrap();
        let s = |x: &str| x.to_string();
        let files = Spec {
            name: s("files"),
            command: s("/usr/bin/files"),
            args: vec![s("--dir"), s("C:\\x"), s("a \"b\" # c")],
            env: vec![(s("A"), s("1")), (s("B-2"), s(""))],
            tools: Some(vec![]),
            preset: false,
        };
        let db = Spec { name: s("db_1"), command: s("db"), env: vec![(s("KEY"), s("v=1"))], ..Spec::default() };
        assert_eq!(v, [files, db]);
        assert_eq!(parse_config("\n# nothing\n"), Ok(vec![]));
    }

    #[test]
    fn config_bad() {
        for (src, line, why) in [
            ("command = \"x\"", 1, "must come first"),
            ("[other]", 1, "expected [server.NAME]"),
            ("[server.a b]\ncommand = \"x\"", 1, "name"),
            ("[server.a] x", 1, "expected [server.NAME]"),
            ("[server.a]\nurl = \"https://x\"", 2, "only local servers"),
            ("[server.a]\nfoo = \"x\"", 2, "unknown key foo"),
            ("[server.a]\ncommand = x", 2, "quotes"),
            ("[server.a]\ncommand = \"x", 2, "no closing \""),
            ("[server.a]\ncommand = \"./x\"", 2, "absolute path"),
            ("[server.a]\ncommand = \"x\" y", 2, "unexpected text"),
            ("[server.a]\ncommand = \"x\"\ncommand = \"y\"", 3, "twice"),
            ("[server.a]\ncommand = \"x\"\nargs = [\"a\"", 3, "expected , or ]"),
            ("[server.a]\ncommand = \"x\"\nargs = [", 3, "no closing ]"),
            ("[server.a]\ncommand = \"x\"\nargs = [1]", 3, "quotes"),
            ("[server.a]\ncommand = \"x\"\nenv = {A = \"1\", A = \"2\"}", 3, "twice"),
            ("[server.a]\ncommand = \"\\q\"", 2, "backslash"),
            ("\n[server.a]\nargs = []", 2, "has no command"),
            ("[server.a]\ncommand = \"x\"\n[server.a]", 3, "twice"),
            ("[server.a]\ncommand = \"x\"\n[server.b.env]", 3, "must follow"),
        ] {
            let e = parse_config(src).unwrap_err();
            assert!(e.starts_with(&format!("line {}: ", line)) && e.contains(why), "{:?} gave {}", src, e);
        }
    }
}
