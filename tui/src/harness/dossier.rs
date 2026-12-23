//! What a research run left behind after the gate: verified notes, page texts, unread results, and the gate summary.

use crate::json::{self, Val};
use std::collections::HashSet;
use std::fs;
use std::path::Path;

#[derive(Clone, Debug)]
pub struct Note {
    pub id: u64,
    pub kind: String,
    pub claim: String,
    pub quote: String,
    pub url: String,
    pub flagged: bool,
    pub mc_score: Option<f64>,
}

/// One web page that passed the gate.
#[derive(Clone, Debug)]
pub struct PageText {
    pub url: String,
    pub text: String,
    /// The page's own title, or empty.
    pub title: String,
}

pub fn load_dossier_notes(clean_dir: &Path, gate_val: &Val) -> Vec<Note> {
    let p = clean_dir.join("dossier.jsonl");
    let Ok(txt) = fs::read_to_string(p) else {
        return Vec::new();
    };
    let mc = gate_val.get("minicheck");
    let mut flagged = HashSet::new();
    if let Some(arr) = mc.and_then(|m| m.get("flagged")).and_then(|f| f.as_arr()) {
        for x in arr {
            if let Some(s) = x.as_str() {
                flagged.insert(s.to_string());
            }
        }
    }
    let scores = mc.and_then(|m| m.get("scores")).and_then(|s| s.as_obj());
    let mut out = Vec::new();
    for line in txt.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(v) = json::parse(line) else { continue };
        let id = v.get("id").and_then(|x| x.as_u64()).unwrap_or(0);
        let nid = format!("n{}", id);
        let mc_score = scores
            .and_then(|m| m.get(&nid))
            .and_then(|x| x.as_f64());
        out.push(Note {
            id,
            kind: v.get_str("kind").unwrap_or("?").into(),
            claim: v.get_str("claim").unwrap_or("").into(),
            quote: v.get_str("quote").unwrap_or("").into(),
            url: v.get_str("url").unwrap_or("").into(),
            flagged: flagged.contains(&nid),
            mc_score,
        });
    }
    out
}

pub fn format_gate_summary(name: &str, job_dir: &Path, gate_val: &Val) -> String {
    let ok = gate_val.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
    let notes = gate_val.get("notes").and_then(|x| x.as_u64()).unwrap_or(0);
    let refused = gate_val
        .get("refused_notes")
        .and_then(|x| x.as_u64())
        .unwrap_or(0);
    let kinds = gate_val
        .get("kinds")
        .map(|k| k.to_json())
        .unwrap_or_else(|| "{}".into());
    let mc_part = if let Some(mc) = gate_val.get("minicheck") {
        if mc.get_str("status") == Some("ok") {
            let nf = mc
                .get("flagged")
                .and_then(|a| a.as_arr())
                .map(|a| a.len())
                .unwrap_or(0);
            format!(" | MiniCheck flagged: {}", nf)
        } else {
            format!(" | MiniCheck: {}", mc.get_str("status").unwrap_or("?"))
        }
    } else {
        String::new()
    };
    let sites = gate_val
        .get("sites")
        .and_then(|s| s.as_obj())
        .map(|m| {
            let keys: Vec<&str> = m.keys().take(6).map(String::as_str).collect();
            if keys.is_empty() {
                "(none)".into()
            } else {
                keys.join(", ")
            }
        })
        .unwrap_or_else(|| "(none)".into());
    format!(
        "--- Gate summary for {}: {} ---\nNotes kept: {} (kinds {}) | Refused: {}{}\nTop sites: {}\nFull review: {}",
        name,
        if ok { "OK" } else { "PROBLEMS" },
        notes,
        kinds,
        refused,
        mc_part,
        sites,
        job_dir.join("gate.md").display()
    )
}

/// Page texts written by the gate; empty when the file is missing.
pub fn load_page_texts(job_dir: &Path) -> Vec<PageText> {
    let Ok(raw) = fs::read(job_dir.join("page_texts.jsonl")) else { return Vec::new() };
    String::from_utf8_lossy(&raw)
        .lines()
        .filter_map(|l| json::parse(l).ok())
        .map(|v| PageText { url: v.get_str("url").unwrap_or("").into(), text: v.get_str("text").unwrap_or("").into(), title: v.get_str("title").unwrap_or("").into() })
        .filter(|p| !p.url.is_empty() && !p.text.trim().is_empty())
        .collect()
}

/// Matching search results the scout did not read (checked by the gate).
pub fn load_unread(gate_val: &Val) -> Vec<(PageText, String)> {
    let Some(rows) = gate_val.get("unread").and_then(|v| v.as_arr()) else { return Vec::new() };
    let field = |v: &Val, k: &str| v.get_str(k).unwrap_or("").to_string();
    rows.iter().map(|v| (PageText { url: field(v, "url"), text: field(v, "title"), title: String::new() }, field(v, "why"))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::slug;
    use crate::turn;
    use std::env;

    #[test]
    fn gate_summary_shows_minicheck_flags() {
        let g = json::parse(
            r#"{"ok":true,"notes":2,"refused_notes":0,"kinds":{"onion":2},"sites":{"a.onion":2},"minicheck":{"status":"ok","flagged":["n1"]}}"#,
        )
        .unwrap();
        let s = format_gate_summary("job1", Path::new("/tmp/job1"), &g);
        assert!(s.contains("MiniCheck flagged: 1"));
        assert!(s.contains("a.onion"));
    }

    #[test]
    fn inline_code_appends_cachy_dev_note_and_dossier_flags() {
        let mut fake = |m: &[(String, String)], mt: u64, _t: f64, _e: &str| {
            assert_eq!(mt, 2000);
            assert_eq!(m.last().unwrap().1, "write add");
            Ok("def add(a, b): return a + b".into())
        };
        let ans = turn::answer_inline("write add", &[], true, &mut fake).unwrap();
        assert!(ans.contains("def add"));
        assert!(ans.contains("`cachy`"));

        let tmp = env::temp_dir().join(format!("cachy_rs_dos_{}", slug("d")));
        fs::create_dir_all(&tmp).unwrap();
        fs::write(
            tmp.join("dossier.jsonl"),
            "{\"id\":1,\"kind\":\"onion\",\"claim\":\"c1\",\"quote\":\"q1\",\"url\":\"http://a.onion\"}\n",
        )
        .unwrap();
        let g = json::parse(r#"{"minicheck":{"flagged":["n1"],"scores":{"n1":0.12}}}"#).unwrap();
        let notes = load_dossier_notes(&tmp, &g);
        assert_eq!(notes.len(), 1);
        assert!(notes[0].flagged);
        assert_eq!(notes[0].mc_score, Some(0.12));
        let _ = fs::remove_dir_all(tmp);
    }
}
