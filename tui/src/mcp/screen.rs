//! What is in a window, by name: turns the accessibility tree of `computer-use-linux` into a short list for the model and
//! finds an element by the name it has there. The element numbers change whenever the window does, so the model never
//! sees them.

use super::tools::clip;
use crate::json::Val;
use std::collections::{BTreeMap, BTreeSet};

const NAME_CAP: usize = 80;
const TEXT_CAP: usize = 2000;
/// Lines of a list, and of a change after an action.
const LIST_MAX: usize = 250;
const NEW_MAX: usize = 20;
const GONE_MAX: usize = 8;

/// One line without characters nobody can see (the model could not repeat them) and without the marks browsers put where
/// another element stands.
fn plain(s: &str, n: usize) -> String {
    let hidden = |c: char| matches!(c as u32, 0xad | 0x61c | 0x180e | 0x200b..=0x200f | 0x202a..=0x202e | 0x2060..=0x206f | 0xfe00..=0xfe0f | 0xfeff | 0xfffc);
    clip(&s.replace(hidden, ""), n)
}

#[derive(Clone, Debug, Default)]
pub(super) struct Item {
    /// Number in the snapshot this list was made from; only good together with that snapshot.
    pub(super) index: u64,
    role: String,
    /// `"3"`, or `#2` for the second element of its role without a name.
    label: String,
    name: String,
    /// The nearest named element around it.
    inside: String,
    detail: String,
    acts: bool,
    pub(super) editable: bool,
    /// Plain text of a page: the element around it. Pieces with the same one are joined.
    text_in: Option<u64>,
}

impl Item {
    /// How the model and the user see it: `button "3"`.
    pub(super) fn title(&self) -> String {
        format!("{} {}", self.role, self.label)
    }

    fn line(&self) -> String {
        format!("{}{}", self.title(), self.detail)
    }
}

/// The elements worth showing, in the order of the window.
pub(super) fn items(tree: &[Val]) -> Vec<Item> {
    let num = |v: &Val, k: &str| v.get(k).and_then(Val::as_u64);
    let nodes: BTreeMap<u64, &Val> = tree.iter().filter_map(|n| Some((num(n, "index")?, n))).collect();
    let name_of = |n: &Val| plain(n.get_str("name").unwrap_or(""), NAME_CAP);
    let mut out: Vec<Item> = Vec::new();
    let mut shown: BTreeMap<u64, usize> = BTreeMap::new();
    let mut unnamed: BTreeMap<String, usize> = BTreeMap::new();
    for node in tree {
        let Some(index) = num(node, "index") else { continue };
        let (role, name) = (clip(node.get_str("role").unwrap_or("element"), 40), name_of(node));
        let has = |s: &str| node.get("states").and_then(Val::as_arr).is_some_and(|a| a.iter().any(|x| x.as_str() == Some(s)));
        // not something this element does: "win.close" and the like are shortcuts of the whole window, and browsers offer
        // "clickAncestor" on all text
        let acts = node.get("actions").and_then(Val::as_arr).is_some_and(|a| {
            a.iter().filter_map(|x| x.as_str().or_else(|| x.get_str("name"))).any(|x| !x.contains('.') && x != "clickAncestor")
        });
        let editable = has("editable") && !has("read-only");
        let mut around = Vec::new();
        let mut up = num(node, "parent_index");
        while let Some(p) = up.filter(|_| around.len() < 64) {
            around.push(p);
            up = nodes.get(&p).and_then(|n| num(n, "parent_index"));
        }
        // a button's own caption, or the button inside a menu button: one thing for the user
        if let Some(&at) = around.iter().filter_map(|p| shown.get(p)).find(|&&at| !name.is_empty() && out[at].name == name) {
            if acts && !out[at].acts {
                (out[at].index, out[at].role, out[at].acts) = (index, role, true);
            }
            continue;
        }
        let secret = role.contains("password");
        let content = node.get("text").and_then(|t| t.get_str("content")).filter(|_| !secret).map(|t| plain(t, TEXT_CAP)).unwrap_or_default();
        // (browsers say of all text that it supports editing)
        let field = editable || matches!(role.as_str(), "text box" | "entry");
        if matches!(role.as_str(), "application" | "window") || (name.is_empty() && content.is_empty() && !field && !acts) {
            continue;
        }
        if name.is_empty() && !field && !acts && !secret {
            let parent = num(node, "parent_index");
            match out.last_mut().filter(|i| i.text_in.is_some() && i.text_in == parent && i.label.len() < TEXT_CAP) {
                Some(i) => i.label = format!("{} {}\"", &i.label[..i.label.len() - 1], content),
                None => out.push(Item { index, role: "text".into(), label: format!("\"{}\"", content), text_in: parent, ..Item::default() }),
            }
            continue;
        }
        let label = if name.is_empty() {
            let n = unnamed.entry(role.clone()).or_default();
            *n += 1;
            format!("#{}", n)
        } else {
            format!("\"{}\"", name)
        };
        let mut detail = String::new();
        let about = clip(node.get_str("description").unwrap_or(""), 60);
        let marks: Vec<&str> = [
            (field && !editable).then_some("read-only"),
            (field && has("focused")).then_some("focused"),
            secret.then_some("content hidden"),
            (!has("sensitive") && !has("enabled") && acts).then_some("disabled"),
            has("checked").then_some("checked"),
            has("pressed").then_some("pressed"),
            has("selected").then_some("selected"),
            has("expanded").then_some("expanded"),
            (!about.is_empty() && about != name).then_some(about.as_str()),
        ]
        .into_iter()
        .flatten()
        .collect();
        if !marks.is_empty() {
            detail = format!(" ({})", marks.join(", "));
        }
        if (field && !secret) || (!content.is_empty() && content != name) {
            detail += &format!(": \"{}\"", content);
        }
        if let Some(v) = node.get("value").filter(|v| !matches!(v, Val::Null)) {
            detail += &format!(" value {}", clip(&v.to_json(), 80));
        }
        let inside = around.iter().filter_map(|p| nodes.get(p)).map(|n| name_of(n)).find(|n| !n.is_empty()).unwrap_or_default();
        shown.insert(index, out.len());
        out.push(Item { index, role, label, name, inside, detail, acts, editable, text_in: None });
    }
    out
}

/// The list for the model; with `find`, only lines with that text.
pub(super) fn listing(items: &[Item], find: &str) -> String {
    let find = find.trim().to_lowercase();
    let lines: Vec<String> = items.iter().map(Item::line).filter(|l| l.to_lowercase().contains(&find)).collect();
    match lines.len() {
        0 if find.is_empty() => "(this window shows no text or buttons to programs)".into(),
        0 => "(nothing in this window contains that text)".into(),
        n if n > LIST_MAX => format!("{}\n[... {} more not shown: call again with find = a word from the element you need ...]", lines[..LIST_MAX].join("\n"), n - LIST_MAX),
        _ => lines.join("\n"),
    }
}

/// What an action changed.
pub(super) fn changes(before: &[Item], after: &[Item]) -> String {
    let only = |a: &[Item], b: &[Item], max: usize| -> Vec<String> {
        let known: BTreeSet<String> = b.iter().map(Item::line).collect();
        let new: Vec<String> = a.iter().map(Item::line).filter(|l| !known.contains(l)).collect();
        let more = new.len().saturating_sub(max);
        new.into_iter().take(max).chain((more > 0).then(|| format!("[... {} more ...]", more))).collect()
    };
    let (new, gone) = (only(after, before, NEW_MAX), only(before, after, GONE_MAX));
    let mut out = Vec::new();
    if !new.is_empty() {
        out.push(format!("New or changed in the window:\n{}", new.join("\n")));
    }
    if !gone.is_empty() {
        out.push(format!("No longer there:\n{}", gone.join("\n")));
    }
    if out.is_empty() { "Nothing visible changed in the window.".into() } else { out.join("\n") }
}

/// The element with this name. Never a guess: no match, or more than one without `nth`, is an error that says what there is.
pub(super) fn pick<'a>(items: &'a [Item], target: &str, nth: Option<u64>, edit: bool) -> Result<&'a Item, String> {
    let want = plain(target, NAME_CAP + 50);
    let bare = want.strip_prefix('"').and_then(|w| w.strip_suffix('"')).unwrap_or(&want);
    if bare.is_empty() {
        return Err("target is empty: give the name of the element as get_app_state shows it".into());
    }
    let is = |i: &Item, low: bool| {
        let same = |a: &str, b: &str| if low { a.to_lowercase() == b.to_lowercase() } else { a == b };
        (!i.name.is_empty() && (same(&i.name, bare) || same(&i.name, &want))) || same(&i.title(), &want) || same(&plain(&i.line(), NAME_CAP + 50), &want)
    };
    let mut found: Vec<&Item> = items.iter().filter(|i| is(i, false)).collect();
    if found.is_empty() {
        found = items.iter().filter(|i| is(i, true)).collect();
    }
    // a caption with the same name as a button is not meant
    let fits = |i: &&Item| if edit { i.editable } else { i.acts };
    if found.iter().any(fits) {
        found.retain(fits);
    }
    let list = |v: &[&Item]| v.iter().take(40).map(|i| i.title()).collect::<Vec<_>>().join(", ");
    match (found.len(), nth) {
        (0, _) => {
            let all: Vec<&Item> = items.iter().filter(fits).collect();
            Err(format!("nothing in the window is named {}, so nothing was done. There is: {}", want, if all.is_empty() { "nothing usable".into() } else { list(&all) }))
        }
        (1, None | Some(1)) => Ok(found[0]),
        (n, Some(k)) => found.get((k as usize).wrapping_sub(1)).copied().ok_or(format!("there are only {} elements with this name; nothing was done", n)),
        (n, None) => {
            let which: Vec<String> = found.iter().take(20).enumerate().map(|(k, i)| format!("{}: {} in \"{}\"{}", k + 1, i.title(), i.inside, clip(&i.detail, 100))).collect();
            Err(format!("{} elements have this name, so nothing was done. Call again with nth:\n{}", n, which.join("\n")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json;

    fn tree(s: &str) -> Vec<Item> {
        items(json::parse(s).unwrap().as_arr().unwrap())
    }

    /// Shortened from the real gnome-calculator.
    const CALC: &str = r#"[
        {"index":0,"role":"application","name":"gnome-calculator"},
        {"index":1,"parent_index":0,"role":"window","name":"Calculator","actions":["win.close"],"states":["sensitive"]},
        {"index":4,"parent_index":1,"role":"text box","actions":["menu.popup"],"states":["read-only","sensitive"],"supports_editable_text":true,"text":{"character_count":0}},
        {"index":5,"parent_index":1,"role":"text box","actions":["text.clear"],"states":["editable","focused","sensitive"],"supports_editable_text":true,"text":{"content":"43"}},
        {"index":6,"parent_index":1,"role":"button","name":"C","description":"Clear Display","actions":["click"],"states":["sensitive"]},
        {"index":7,"parent_index":1,"role":"button","name":"3","actions":["click"],"states":["sensitive"]},
        {"index":8,"parent_index":1,"role":"button","name":"x","states":["sensitive"]},
        {"index":9,"parent_index":6,"role":"label","name":"C","text":{"content":"C"}},
        {"index":10,"parent_index":7,"role":"label","name":"3","text":{"content":"3"}},
        {"index":11,"parent_index":8,"role":"toggle button","name":"x","actions":["click"],"states":["sensitive"]},
        {"index":12,"parent_index":1,"role":"button","name":"\u200e( )","actions":["click"],"states":[]}]"#;

    #[test]
    fn the_list_is_short_and_has_no_numbers() {
        assert_eq!(
            listing(&tree(CALC), ""),
            "text box #1 (read-only): \"\"\ntext box #2 (focused): \"43\"\nbutton \"C\" (Clear Display)\nbutton \"3\"\ntoggle button \"x\"\nbutton \"( )\" (disabled)"
        );
        assert_eq!(listing(&tree(CALC), "CLEAR"), "button \"C\" (Clear Display)");
        assert!(listing(&tree(CALC), "nope").contains("nothing") && listing(&[], "").contains("no text"));
        let many: Vec<String> = (0..300).map(|i| format!(r#"{{"index":{},"role":"button","name":"b{}"}}"#, i, i)).collect();
        assert!(listing(&tree(&format!("[{}]", many.join(","))), "").contains("50 more not shown"));
    }

    #[test]
    fn elements_are_found_by_name_only() {
        let t = tree(CALC);
        for (target, index) in [("3", 7), ("\"3\"", 7), ("button \"3\"", 7), ("C", 6), ("c", 6), ("x", 11), ("( )", 12), ("Button \"c\"", 6), ("button \"C\" (Clear Display)", 6)] {
            assert_eq!(pick(&t, target, None, false).unwrap().index, index, "{}", target);
        }
        assert_eq!(pick(&t, "text box #2", None, true).unwrap().index, 5);
        // a number that is not a name is never taken for the place in the tree
        for wrong in ["7", "4", "Clear", "", "\"\""] {
            assert!(pick(&t, wrong, None, false).is_err(), "{}", wrong);
        }
        assert!(pick(&t, "4", None, false).unwrap_err().contains("There is: button \"C\", button \"3\""));
    }

    #[test]
    fn the_same_name_twice_is_never_guessed() {
        let t = tree(r#"[{"index":1,"role":"panel","name":"Left"},{"index":2,"role":"panel","name":"Right"},
            {"index":3,"parent_index":1,"role":"button","name":"Close","actions":["click"]},
            {"index":4,"parent_index":2,"role":"button","name":"Close","actions":["click"]},
            {"index":5,"role":"label","name":"Close"}]"#);
        let e = pick(&t, "Close", None, false).unwrap_err();
        assert!(e.contains("1: button \"Close\" in \"Left\"") && e.contains("2: button \"Close\" in \"Right\"") && !e.contains("3:"), "{}", e);
        assert_eq!(pick(&t, "Close", Some(2), false).unwrap().index, 4);
        assert!(pick(&t, "Close", Some(0), false).is_err() && pick(&t, "Close", Some(3), false).is_err());
    }

    #[test]
    fn the_words_of_a_web_page_are_one_line() {
        let word = |i: u32, w: &str| format!(r#"{{"index":{},"parent_index":2,"role":"section","actions":["clickAncestor"],"supports_editable_text":true,"text":{{"content":"{}"}}}}"#, i, w);
        let t = tree(&format!(
            r#"[{{"index":2,"role":"section","supports_editable_text":true,"text":{{"content":"\ufffc \ufffc"}}}},{},{},
            {{"index":5,"role":"entry","name":"type here","states":["editable","enabled"],"actions":["activate"]}},
            {{"index":6,"parent_index":5,"role":"section","text":{{"content":"Time left:"}}}}]"#,
            word(3, "check"), word(4, "farm")
        ));
        assert_eq!(listing(&t, ""), "text \"check farm\"\nentry \"type here\": \"\"\ntext \"Time left:\"");
        assert!(pick(&t, "type here", None, false).unwrap().editable && pick(&t, "check", None, false).is_err());
    }

    #[test]
    fn changes_and_passwords() {
        let a = tree(CALC);
        let b = tree(&CALC.replace("\"43\"", "\"433\""));
        assert_eq!(changes(&a, &b), "New or changed in the window:\ntext box #2 (focused): \"433\"\nNo longer there:\ntext box #2 (focused): \"43\"");
        assert!(changes(&a, &a).starts_with("Nothing visible"));
        let p = listing(&tree(r#"[{"index":1,"role":"password text","name":"Key","states":["editable"],"text":{"content":"hunter2"}}]"#), "");
        assert_eq!(p, "password text \"Key\" (content hidden)");
    }
}
