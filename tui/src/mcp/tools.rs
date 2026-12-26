//! The servers' tools as the model sees them: names, descriptions, parameters and results, all cleaned and capped.

use super::config::Spec;
use super::{desktop, Mcp, Tool, PRESET_ACTS, PRESET_READS};
use crate::json::Val;
use crate::sanitize;
use std::collections::BTreeMap;

/// Characters of one result for the model.
const RESULT_CAP: usize = 30_000;
const DESC_CAP: usize = 1000;
/// Bytes of JSON: one tool's parameters, and all tools together (they are in every prompt).
const SCHEMA_CAP: usize = 8 * 1024;
const DEFS_CAP: usize = 100 * 1024;
const MAX_TOOLS: usize = 64;

impl Mcp {
    /// Offer the tools of the newest server. Returns what was left out, except tools that are not on the allowlist.
    pub(super) fn add_tools(&mut self, spec: &Spec, list: &[Val], size: &mut usize) -> Vec<String> {
        let mut problems = Vec::new();
        let own = own_tools();
        let mut full = 0;
        // kestrel's own tools for windows need only this one; the server's of the same name are never used
        let reads = spec.preset && list.iter().any(|t| t.get_str("name") == Some("get_app_state"));
        let clicks = list.iter().any(|t| t.get_str("name") == Some("click"));
        let made = desktop::MADE_HERE.iter().filter(|n| reads && self.desk.can(n, clicks));
        let made: Vec<Val> = made.map(|n| obj([("name", text(n))])).collect();
        let is_made = |n: &str| spec.preset && desktop::MADE_HERE.contains(&n);
        let theirs = list.iter().filter(|t| !t.get_str("name").is_some_and(is_made));
        for t in theirs.chain(&made) {
            let Some(remote) = t.get_str("name").filter(|n| !n.is_empty()) else { continue };
            if spec.tools.as_ref().is_some_and(|l| !l.iter().any(|n| n == remote)) {
                continue;
            }
            let name = if spec.preset { remote.to_string() } else { offered_name(&spec.name, remote) };
            let mut skip = |why: &str| problems.push(format!("tool {} left out: {}", clip(remote, 80), why));
            if name.len() > 64 {
                skip("its name is too long");
                continue;
            }
            let gui = PRESET_READS.contains(&name.as_str()) || PRESET_ACTS.contains(&name.as_str());
            if own.contains(&name) || (gui && !spec.preset) || self.is_tool(&name) {
                skip(&format!("the name {} is already used", name));
                continue;
            }
            // the built-in server's own descriptions are long and offer elements by number
            let (desc, params) = match desktop::definition(remote).filter(|_| spec.preset) {
                Some((d, p)) => (d.to_string(), Some(p)),
                None => (clip(t.get_str("description").unwrap_or(""), DESC_CAP), parameters(t.get("inputSchema"))),
            };
            let Some(params) = params else {
                skip("the description of its parameters is too large");
                continue;
            };
            let func = obj([("name", text(&name)), ("description", text(&desc)), ("parameters", params)]);
            let def = obj([("type", text("function")), ("function", func)]);
            let len = def.to_json().len();
            if self.tools.len() >= MAX_TOOLS || *size + len > DEFS_CAP {
                full += 1;
                continue;
            }
            *size += len;
            self.tools.push(Tool { name, remote: remote.to_string(), server: self.servers.len() - 1, def });
        }
        if full > 0 {
            problems.push(format!("{} tools left out: too many tools in total. Choose some with tools = [...]", full));
        }
        let has = |n: &&String| list.iter().any(|t| t.get_str("name") == Some(n.as_str()));
        let missing: Vec<&str> = spec.tools.iter().flatten().filter(|n| !has(n) && !is_made(n)).map(String::as_str).collect();
        if !missing.is_empty() {
            problems.push(format!("it has no tool {}", missing.join(", ")));
        }
        problems
    }
}

/// The text of a tools/call result.
pub(super) fn result_text(res: &Val) -> String {
    let mut parts: Vec<String> = Vec::new();
    for c in res.get("content").and_then(Val::as_arr).unwrap_or(&[]) {
        parts.push(match (c.get_str("type"), c.get_str("text")) {
            (Some("text"), Some(t)) => sanitize::clean(t),
            (kind, _) => format!("[{} left out: only text is passed on]", clip(kind.unwrap_or("content"), 20)),
        });
    }
    if let (true, Some(v)) = (parts.is_empty(), res.get("structuredContent")) {
        parts.push(sanitize::clean(&v.to_json()));
    }
    let all = parts.join("\n");
    let total = all.chars().count();
    if all.trim().is_empty() {
        "(no output)".into()
    } else if total > RESULT_CAP {
        format!("{}\n[... cut: the first {} of {} characters ...]", all.chars().take(RESULT_CAP).collect::<String>(), RESULT_CAP, total)
    } else {
        all
    }
}

/// One line of at most `n` characters.
pub(super) fn clip(s: &str, n: usize) -> String {
    let line = sanitize::clean(s).split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() > n { format!("{}…", line.chars().take(n.saturating_sub(1)).collect::<String>()) } else { line }
}

pub(super) fn text(s: &str) -> Val {
    Val::Str(s.to_string())
}

pub(super) fn obj<const N: usize>(fields: [(&str, Val); N]) -> Val {
    Val::Obj(fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

/// Names of kestrel's own tools.
fn own_tools() -> Vec<String> {
    let web = crate::web::tool_defs();
    let mut defs = crate::agent::tool_defs();
    defs.extend(crate::agent::terminal_defs());
    defs.extend(crate::memory::tool_defs());
    defs.extend_from_slice(web.as_arr().unwrap_or(&[]));
    defs.iter().filter_map(|d| Some(d.get("function")?.get_str("name")?.to_string())).collect()
}

/// SERVER_TOOL, with only the characters the model's API allows.
fn offered_name(server: &str, tool: &str) -> String {
    let tool: String = tool.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
    format!("{}_{}", server, tool)
}

/// A tool's parameters for the model; None if they are too large even without descriptions.
fn parameters(schema: Option<&Val>) -> Option<Val> {
    let mut v = schema.map_or(Val::Null, |s| tidy(s, true));
    let Val::Obj(m) = &mut v else {
        return Some(obj([("type", text("object")), ("properties", Val::Obj(BTreeMap::new()))]));
    };
    m.remove("$schema");
    m.insert("type".into(), text("object"));
    if !matches!(m.get("properties"), Some(Val::Obj(_))) {
        m.insert("properties".into(), Val::Obj(BTreeMap::new()));
    }
    if v.to_json().len() > SCHEMA_CAP {
        v = tidy(&v, false);
    }
    (v.to_json().len() <= SCHEMA_CAP).then_some(v)
}

/// Clean all text in a schema; optionally without its descriptions.
fn tidy(v: &Val, describe: bool) -> Val {
    match v {
        Val::Str(s) => Val::Str(sanitize::clean(s)),
        Val::Arr(a) => Val::Arr(a.iter().map(|v| tidy(v, describe)).collect()),
        // a parameter may itself be named "description": then the value is an object
        Val::Obj(m) => Val::Obj(
            m.iter()
                .filter(|(k, v)| describe || *k != "description" || v.as_str().is_none())
                .map(|(k, v)| (sanitize::clean(k), if k == "description" && v.as_str().is_some() { text(&clip(v.as_str().unwrap_or(""), 400)) } else { tidy(v, describe) }))
                .collect(),
        ),
        v => v.clone(),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::fake_server::names;
    use super::super::server::Server;
    use super::super::LIMITS;
    use super::*;

    /// Offer tools without a running program behind them.
    fn add(name: &str, list: Vec<Val>) -> (Mcp, Vec<String>) {
        let mut m = Mcp { servers: Vec::new(), tools: Vec::new(), limits: LIMITS, desk: Default::default() };
        m.servers.push(Server::idle());
        let p = m.add_tools(&Spec { name: name.into(), ..Spec::default() }, &list, &mut 0);
        (m, p)
    }
    fn tool(name: &str) -> Val {
        obj([("name", text(name))])
    }

    #[test]
    fn names_never_collide() {
        // a server named "list" must not get the harmless name list_windows
        let (m, p) = add("list", vec![tool("windows"), tool("a.b"), tool("a/b"), tool(&"n".repeat(80))]);
        assert_eq!(names(&m), ["list_a_b"]);
        assert_eq!(p.len(), 3, "{:?}", p);
        let (m, p) = add("read", vec![tool("screen_ocr")]);
        assert!(names(&m).is_empty() && p[0].contains("read_screen_ocr is already used"), "{:?}", p);
        let (m, p) = add("open", vec![tool("result")]);
        assert!(names(&m).is_empty() && p[0].contains("open_result is already used"), "{:?}", p);
        assert!(["bash", "pty_open", "pty_send", "read", "search", "open", "find", "remember", "forget"].iter().all(|n| own_tools().iter().any(|o| o == n)));
    }

    #[test]
    fn many_or_huge_tools_are_capped() {
        let (m, p) = add("s", (0..100).map(|i| tool(&format!("t{}", i))).collect());
        assert!(m.tool_defs().len() == MAX_TOOLS && p[0].starts_with("36 tools left out"), "{:?}", p);
        let with = |n: usize, field: Val| {
            let props = Val::Obj((0..n).map(|i| (format!("parameter{}", i), field.clone())).collect());
            obj([("name", text("t")), ("description", text(&"d".repeat(5000))), ("inputSchema", obj([("properties", props)]))])
        };
        // too large only with its descriptions: they go
        let (m, p) = add("s", vec![with(50, obj([("type", text("string")), ("description", text(&"e".repeat(300)))]))]);
        let f = m.tool_defs()[0].get("function").unwrap().clone();
        assert!(p.is_empty() && f.get_str("description").unwrap().chars().count() == DESC_CAP);
        assert!(!f.get("parameters").unwrap().to_json().contains("eee"));
        let (m, p) = add("s", vec![with(2000, obj([("type", text("string"))]))]);
        assert!(m.tool_defs().is_empty() && p[0].contains("too large"), "{:?}", p);
    }
}
