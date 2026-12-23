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

/// Actions that do what a click does, the best first. Anything else ("clipboard.copy", "selection.delete", "close") is
/// never run in place of a click.
const CLICKS: [&str; 13] = ["click", "press", "toggle", "activate", "jump", "open", "select", "check", "uncheck", "switch", "expand", "collapse", "expand or contract"];
/// Browsers offer this on all text; it only says something about an element that is made to be clicked.
const ANCESTOR: &str = "clickancestor";
/// Elements that are made to be clicked, whatever actions the program reports.
const CLICKABLE: [&str; 12] =
    ["button", "push button", "link", "tab", "page tab", "menu item", "check box", "radio button", "combo box", "list item", "tree item", "toggle button"];
/// The states a line can show in parentheses.
const MARKS: [&str; 8] = ["read-only", "focused", "content hidden", "disabled", "checked", "pressed", "selected", "expanded"];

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
    /// What the program says about it (its tooltip); part of `detail`.
    about: String,
    acts: bool,
    /// Something to write in, or a read-only text box.
    field: bool,
    pub(super) editable: bool,
    /// Keys sent to the window go here.
    pub(super) focused: bool,
    /// The action that stands for a click, by its name in the program; None: only the mouse can do it.
    pub(super) primary: Option<String>,
    /// Plain text of a page: the element around it. Pieces with the same one are joined.
    text_in: Option<u64>,
}

impl Item {
    /// How the model and the user see it: `button "3"`.
    pub(super) fn title(&self) -> String {
        format!("{} {}", self.role, self.label)
    }

    /// Its name and tooltip, without what is written in it: a button with only a picture says there what it does.
    pub(super) fn meaning(&self) -> String {
        format!("{} {}", self.title(), self.about)
    }

    fn line(&self) -> String {
        format!("{}{}", self.title(), self.detail)
    }
}

/// The name of the action that stands for a click, and whether the element does anything itself.
fn actions(node: &Val, clickable: bool) -> (Option<String>, bool) {
    let all = node.get("actions").and_then(Val::as_arr).unwrap_or(&[]);
    // not something this element does: "win.close" and the like are shortcuts of the whole window
    let names: Vec<&str> = all.iter().filter_map(|x| x.as_str().or_else(|| x.get_str("name"))).filter(|x| !x.is_empty() && !x.contains('.')).collect();
    let named = |want: &str| names.iter().find(|x| x.eq_ignore_ascii_case(want)).map(|x| x.to_string());
    let primary = CLICKS.iter().find_map(|c| named(c)).or_else(|| named(ANCESTOR).filter(|_| clickable));
    (primary, names.iter().any(|x| !x.eq_ignore_ascii_case(ANCESTOR)))
}

/// How well an element can be clicked: decides which of two nested ones with the same name is meant.
fn worth(acts: bool, primary: Option<&str>) -> u8 {
    match primary {
        Some(p) if !p.eq_ignore_ascii_case(ANCESTOR) => 3,
        Some(_) => 2,
        None => acts.into(),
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
        let kind = role.to_lowercase();
        let clickable = CLICKABLE.contains(&kind.as_str());
        let (primary, own) = actions(node, clickable);
        // a bullet of a page is a list item without a name: that is text
        let bullet = name.is_empty() && matches!(kind.as_str(), "list item" | "tree item");
        let acts = own || (clickable && !bullet);
        let primary = primary.filter(|_| acts);
        let editable = has("editable") && !has("read-only");
        let mut around = Vec::new();
        let mut up = num(node, "parent_index");
        while let Some(p) = up.filter(|_| around.len() < 64) {
            around.push(p);
            up = nodes.get(&p).and_then(|n| num(n, "parent_index"));
        }
        // a button's own caption, or the button inside a menu button: one thing for the user, and the better one to click
        // counts; but a field is never lost to a button of the same name or the other way round
        let mut instead = None;
        if let Some(&at) = around.iter().filter_map(|p| shown.get(p)).find(|&&at| !name.is_empty() && out[at].name == name) {
            let better = worth(acts, primary.as_deref()) > worth(out[at].acts, out[at].primary.as_deref());
            if editable == out[at].editable || better == editable {
                if !better {
                    continue;
                }
                instead = Some(at);
            }
        }
        let is_secret = |n: &Val| n.get_str("role").is_some_and(|r| r.to_lowercase().contains("password"));
        let in_secret = around.iter().filter_map(|p| nodes.get(p)).any(|n| is_secret(n));
        let secret = is_secret(node) || in_secret;
        // the text in a password field can be the password; only a button in it (show, clear) is of use
        if in_secret && !clickable && !editable {
            continue;
        }
        let content = node.get("text").and_then(|t| t.get_str("content")).filter(|_| !secret).map(|t| plain(t, TEXT_CAP)).unwrap_or_default();
        // (browsers say of all text that it supports editing)
        let field = editable || matches!(kind.as_str(), "text box" | "entry");
        if matches!(kind.as_str(), "application" | "window") || (name.is_empty() && content.is_empty() && !field && !acts) {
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
        let about = plain(node.get_str("description").unwrap_or(""), 60);
        let marks: Vec<&str> = [
            (field && !editable).then_some("read-only"),
            (field && has("focused")).then_some("focused"),
            (secret && !clickable).then_some("content hidden"),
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
        if let Some(v) = node.get("value").filter(|v| !secret && !matches!(v, Val::Null)) {
            detail += &format!(" value {}", clip(&v.to_json(), 80));
        }
        let inside = around.iter().filter_map(|p| nodes.get(p)).map(|n| name_of(n)).find(|n| !n.is_empty()).unwrap_or_default();
        let mut item = Item { index, role, label, name, inside, detail, about, acts, field, editable, focused: has("focused"), primary, text_in: None };
        shown.insert(index, instead.unwrap_or(out.len()));
        match instead {
            Some(at) => {
                let old = std::mem::take(&mut out[at]);
                item.inside = old.inside;
                // "selected" of the row around a button; whether it is disabled only the button itself knows
                if item.detail.is_empty() && !old.detail.contains("disabled") {
                    (item.detail, item.about) = (old.detail, old.about);
                }
                out[at] = item;
            }
            None => out.push(item),
        }
    }
    out
}

/// Which part of a window the model wants to see.
#[derive(Default)]
pub(super) struct View<'a> {
    /// Only lines with this text.
    pub(super) find: &'a str,
    pub(super) interactive_only: bool,
    /// Lines to skip.
    pub(super) offset: usize,
}

/// The list for the model.
pub(super) fn listing(items: &[Item], view: &View) -> String {
    let find = view.find.trim().to_lowercase();
    let usable = |i: &&Item| !view.interactive_only || i.acts || i.editable || i.field;
    let lines: Vec<String> = items.iter().filter(usable).map(Item::line).filter(|l| l.to_lowercase().contains(&find)).collect();
    let page = lines.get(view.offset..).unwrap_or(&[]);
    let left = page.len().saturating_sub(LIST_MAX);
    match (lines.len(), page.len()) {
        (0, _) if view.interactive_only && find.is_empty() => "(nothing in this window can be clicked or written in; call again without interactive_only to see its text)".into(),
        (0, _) if view.interactive_only => "(nothing that can be clicked or written in contains that text; call again without interactive_only to search all text)".into(),
        (0, _) if find.is_empty() => "(this window shows no text or buttons to programs)".into(),
        (0, _) => "(nothing in this window contains that text)".into(),
        (n, 0) => format!("(offset {} is past the end: there are only {} lines)", view.offset, n),
        _ if left > 0 => {
            let next = view.offset + LIST_MAX;
            format!("{}\n[... {} more not shown: call again with offset = {}, or with find = a word from the element you need ...]", page[..LIST_MAX].join("\n"), left, next)
        }
        _ => page.join("\n"),
    }
}

/// The lines with this text, for `wait_for`. No text is in no line: waiting for nothing must not look like a success.
pub(super) fn matching<'a>(items: impl IntoIterator<Item = &'a Item>, text: &str) -> Vec<String> {
    let text = text.trim().to_lowercase();
    items.into_iter().filter(|_| !text.is_empty()).map(Item::line).filter(|l| l.to_lowercase().contains(&text)).collect()
}

/// Is this the field with the text that was just typed?
pub(super) fn is_echo(item: &Item, typed: &str) -> bool {
    let start: String = typed.trim().to_lowercase().chars().take(30).collect(); // a long line is cut
    item.editable && !start.is_empty() && item.line().to_lowercase().contains(&start)
}

/// What an action changed; None if nothing that can be seen.
pub(super) fn changes(before: &[Item], after: &[Item]) -> Option<String> {
    // several elements can have the same line, so they are counted
    fn count(lines: &[String]) -> BTreeMap<String, usize> {
        let mut n = BTreeMap::new();
        for l in lines {
            *n.entry(l.clone()).or_default() += 1;
        }
        n
    }
    let lines = |i: &[Item]| i.iter().map(Item::line).collect::<Vec<_>>();
    let (old, now) = (lines(before), lines(after));
    let (had, has) = (count(&old), count(&now));
    let only = |all: &[String], mine: &BTreeMap<String, usize>, other: &BTreeMap<String, usize>, word: &str, max: usize| -> Vec<String> {
        let mut told = BTreeSet::new();
        let mut out = Vec::new();
        for l in all {
            let (n, rest) = (mine.get(l).copied().unwrap_or(0), other.get(l).copied().unwrap_or(0));
            if n <= rest || !told.insert(l) {
                continue;
            }
            out.push(match (n - rest, rest) {
                (1, 0) => l.clone(),
                (d, 0) => format!("{} ({} times)", l, d),
                (d, _) => format!("{} ({} {}, now {})", l, d, word, has.get(l).copied().unwrap_or(0)),
            });
        }
        let more = out.len().saturating_sub(max);
        out.truncate(max);
        out.extend((more > 0).then(|| format!("[... {} more ...]", more)));
        out
    };
    let (new, gone) = (only(&now, &has, &had, "more", NEW_MAX), only(&old, &had, &has, "fewer", GONE_MAX));
    let mut out = Vec::new();
    if !new.is_empty() {
        out.push(format!("New or changed in the window:\n{}", new.join("\n")));
    }
    if !gone.is_empty() {
        out.push(format!("No longer there:\n{}", gone.join("\n")));
    }
    (!out.is_empty()).then(|| out.join("\n"))
}

/// Is this (in small letters) what stands in the parentheses of a line: states, then what the program says about it?
fn is_note(mut note: &str, about: &str) -> bool {
    loop {
        if note == about {
            return !note.is_empty();
        }
        let Some(rest) = MARKS.iter().find_map(|m| note.strip_prefix(m)) else { return false };
        if rest.is_empty() {
            return true;
        }
        let Some(rest) = rest.strip_prefix(", ") else { return false };
        note = rest;
    }
}

/// What is left of `want` (in small letters) after the name of this element, if that is only what a line shows after a
/// name: ` (focused): "text"`. The states may have changed since the model saw the line, so they are not compared.
fn copied(i: &Item, want: &str) -> Option<usize> {
    let content = |s: &str| s.len() > 3 && s.starts_with(": \"") && s.ends_with('"');
    // after `button "Save"` the name is over, and anything in parentheses is a note
    let quoted = |name: &str| {
        let rest = want.strip_prefix(&name.to_lowercase())?;
        let short = rest.rfind(" value ").map_or(rest, |at| &rest[..at]);
        let fits = |r: &str| content(r) || (r.starts_with(" (") && (r.ends_with(')') || (r.contains("): \"") && r.ends_with('"'))));
        (fits(rest) || (short.len() < rest.len() && (short.is_empty() || fits(short)))).then_some(rest.len())
    };
    // a bare `Save (As)` could be the name of another button that is gone: only what this element can show is taken off
    let bare = || {
        let rest = want.strip_prefix(&i.name.to_lowercase())?;
        let (note, text) = match rest.strip_prefix(" (") {
            Some(r) => r.find("): \"").map(|at| (&r[..at], &r[at + 1..])).or_else(|| Some((r.strip_suffix(')')?, "")))?,
            None => ("", rest),
        };
        let fits = (note.is_empty() && !rest.starts_with(" (")) || is_note(note, &i.about.to_lowercase());
        (fits && !rest.is_empty() && (text.is_empty() || (content(text) && i.detail.contains(": \"")))).then_some(rest.len())
    };
    let title = quoted(&i.title());
    if i.name.is_empty() {
        return title;
    }
    title.or_else(|| quoted(&i.label)).or_else(bare)
}

/// The elements meant by a line that was copied with its states or content. The longest name that fits counts, so
/// `Save (As) (disabled)` is never taken for `Save`.
fn from_line<'a>(items: &'a [Item], target: &str) -> Vec<&'a Item> {
    let want = plain(target, 2 * TEXT_CAP).to_lowercase();
    let fits: Vec<(usize, &Item)> = items.iter().filter_map(|i| Some((copied(i, &want)?, i))).collect();
    let least = fits.iter().map(|f| f.0).min();
    fits.into_iter().filter(|f| Some(f.0) == least).map(|f| f.1).collect()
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
    if found.is_empty() {
        found = from_line(items, target);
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
mod tests;
