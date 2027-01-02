//! What is in a window, by name: turns the accessibility tree of `computer-use-linux` into a short list for the model and
//! finds an element by the name it has there. The element numbers change whenever the window does, so the model never
//! sees them. Elements with the same title are told apart by a count at the end of their lines, which is a name, too.

mod short;

use super::tools::clip;
use crate::json::Val;
use nucleo_matcher::{Config, Matcher, Utf32Str};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

const NAME_CAP: usize = 80;
const TEXT_CAP: usize = 2000;
/// Of the text before an element without a name.
const NEAR_CAP: usize = 40;
/// Lines of a list, and of a change after an action.
const LIST_MAX: usize = 250;
const NEW_MAX: usize = 20;
const GONE_MAX: usize = 8;
/// Elements named when there is none with the wanted name, and the words of that name that are compared.
const CLOSE_MAX: usize = 5;
/// The same for one that is there but does not fit.
const BESIDE_MAX: usize = 3;
const WORDS_MAX: usize = 8;

/// Actions that do what a click does, the best first. Anything else ("clipboard.copy", "selection.delete", "close") is
/// never run in place of a click.
const CLICKS: [&str; 13] = ["click", "press", "toggle", "activate", "jump", "open", "select", "check", "uncheck", "switch", "expand", "collapse", "expand or contract"];
/// Browsers offer this on all text; it only says something about an element that is made to be clicked.
const ANCESTOR: &str = "clickancestor";
/// Elements that are made to be clicked, whatever actions the program reports.
const CLICKABLE: [&str; 12] =
    ["button", "push button", "link", "tab", "page tab", "menu item", "check box", "radio button", "combo box", "list item", "tree item", "toggle button"];
/// Elements that often are only the frame of the link or button that does the work.
const AROUND_LINK: [&str; 5] = ["tab", "page tab", "menu item", "list item", "tree item"];
/// What does that work in a web page. (A check box or a toggle button does something else than the entry around it.)
const WORKERS: [&str; 4] = ["button", "push button", "static", "section"];
/// Elements that are on or off.
const BOXES: [&str; 5] = ["check box", "radio button", "switch", "check menu item", "radio menu item"];
/// Elements with a value that is set and not typed.
const SLIDES: [&str; 4] = ["slider", "spin button", "spinbutton", "dial"];
/// The states a line can show in parentheses.
const MARKS: [&str; 10] = ["read-only", "several lines", "focused", "content hidden", "disabled", "not checked", "checked", "pressed", "selected", "expanded"];

/// Is this the name of the developer tools of a browser?
pub(super) fn is_developer_tools(name: &str) -> bool {
    let low = name.to_lowercase();
    ["developer tools", "devtools", "web console", "browser console", "browser toolbox"].iter().any(|w| low.starts_with(w))
}

/// One line without characters nobody can see (the model could not repeat them) and without the marks browsers put where
/// another element stands.
fn plain(s: &str, n: usize) -> String {
    let hidden = |c: char| matches!(c as u32, 0xad | 0x61c | 0x180e | 0x200b..=0x200f | 0x202a..=0x202e | 0x2060..=0x206f | 0xfe00..=0xfe0f | 0xfeff | 0xfffc);
    clip(&s.replace(hidden, ""), n)
}

/// Fields that take no text as they are: `desktop/fill.rs` knows how to set them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum Kind {
    #[default]
    Other,
    /// A drop-down list without a text field.
    Choice,
    Number,
    Date,
    /// `half`: with AM and PM.
    Time { half: bool },
    /// A small empty piece of a web page that takes keys: mostly what is dragged on a slider that a page made itself.
    Handle,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Range {
    pub(super) now: f64,
    pub(super) min: f64,
    pub(super) max: f64,
    pub(super) step: f64,
}

/// The entries of a list, as programs call them.
const ENTRIES: [&str; 5] = ["menu item", "list item", "option", "check menu item", "radio menu item"];

fn kind_of(kind: &str, editable: bool, node: &Val, range: Option<Range>) -> Kind {
    // each part of such a field is an object of its own in the text
    let raw = node.get("text").and_then(|t| t.get_str("content")).unwrap_or("");
    let (parts, colons) = (raw.matches('\u{fffc}').count(), raw.matches(':').count());
    match kind {
        "combo box" if !editable => Kind::Choice,
        "slider" | "dial" | "spin button" | "spinbutton" if range.is_some() || (kind.starts_with("spin") && (editable || !raw.is_empty())) => Kind::Number,
        "date editor" if parts >= 3 => Kind::Date,
        "time editor" | "panel" if editable && parts >= 2 && colons == 1 && !raw.contains(char::is_alphanumeric) => Kind::Time { half: parts > 2 },
        _ => Kind::Other,
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct Item {
    /// The number of the element around it.
    pub(super) parent: Option<u64>,
    /// The web page it is in, by the number of its outermost document; for a document itself, too.
    pub(super) page: Option<u64>,
    /// Is a web page somewhere in it?
    pub(super) holds_page: bool,
    /// The program says that it can be seen now.
    pub(super) showing: bool,
    /// Its place in the window.
    pub(super) bounds: Option<[f64; 4]>,
    pub(super) kind: Kind,
    pub(super) range: Option<Range>,
    /// What is written in it, if that is no secret.
    content: String,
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
    /// As `page`, for plain text, too.
    text_page: Option<u64>,
    /// The names of its own actions.
    pub(super) offers: Vec<String>,
    place: short::Place,
}

impl Item {
    /// Would Page Down change this instead of scrolling?
    pub(super) fn turns_with_keys(&self) -> bool {
        matches!(self.kind, Kind::Choice | Kind::Number | Kind::Date | Kind::Time { .. } | Kind::Handle)
            || SLIDES.iter().chain(&["radio button", "combo box"]).any(|r| self.role.eq_ignore_ascii_case(r))
    }

    /// The developer tools of a browser, or a button that opens them.
    pub(super) fn is_developer_tools(&self) -> bool {
        // (what a page itself calls so is only text; the tools of Chromium are a document of their own)
        (self.page.is_none() || self.page == Some(self.index)) && is_developer_tools(&self.name)
    }

    /// Can it take a click that is meant for something else?
    pub(super) fn acts(&self) -> bool {
        self.acts || self.editable
    }

    /// Is it in the same page as this one, and another element?
    pub(super) fn is_beside(&self, other: &Item) -> bool {
        self.index != other.index && self.text_page.or(self.place.page) == other.page
    }

    /// Can `set_value` do something with it?
    fn takes_value(&self) -> bool {
        self.editable || self.kind != Kind::Other
    }

    pub(super) fn is_entry(&self) -> bool {
        ENTRIES.contains(&self.role.to_lowercase().as_str()) && !self.name.is_empty()
    }

    /// `low`: in small letters.
    pub(super) fn is_called(&self, low: &str) -> bool {
        self.name.trim().to_lowercase() == low
    }

    pub(super) fn starts_like(&self, low: &str) -> bool {
        self.name.trim().to_lowercase().starts_with(low)
    }

    /// A number that is typed and not moved.
    pub(super) fn is_typed(&self) -> bool {
        self.kind == Kind::Number && (self.editable || self.range.is_none())
    }

    pub(super) fn written(&self) -> &str {
        self.content.trim()
    }

    /// The number in it: what is written counts, because that is what a page sees.
    pub(super) fn number(&self) -> Option<f64> {
        if self.is_typed() { self.content.trim().parse().ok() } else { self.range.map(|r| r.now) }
    }

    /// How the model and the user see it: `button "3"`.
    pub(super) fn title(&self) -> String {
        format!("{} {}", self.role, self.label)
    }

    /// Its name and tooltip, without what is written in it: a button with only a picture says there what it does.
    pub(super) fn meaning(&self) -> String {
        format!("{} {}", self.title(), self.about)
    }

    pub(super) fn line(&self) -> String {
        format!("{}{}", self.title(), self.detail)
    }

    /// Is this its name or title? `low`: in small letters, as `want` is then.
    fn is_named(&self, want: &str, low: bool) -> bool {
        fn small(s: &str, low: bool) -> Cow<'_, str> {
            if low { s.to_lowercase().into() } else { s.into() }
        }
        let bare = want.strip_prefix('"').and_then(|w| w.strip_suffix('"')).unwrap_or(want);
        let name = small(&self.name, low);
        let titled = || want.strip_prefix(&*small(&self.role, low)).and_then(|w| w.strip_prefix(' ')).is_some_and(|w| w == small(&self.label, low));
        (!name.is_empty() && (name == bare || name == want)) || titled()
    }
}

/// Only those the action can be meant for, if there are any: a caption with the same name as a button is not meant.
fn keep_usable(found: &mut Vec<&Item>, edit: bool) {
    let fits = |i: &&Item| if edit { i.editable } else { i.acts };
    if found.iter().any(fits) {
        found.retain(fits);
    } else if edit && found.iter().any(|i| i.takes_value()) {
        found.retain(|i| i.takes_value());
    }
}

/// What `pick` finds with the title of this element: for writing if one can write in it, else for clicking.
fn same_title<'a>(items: &'a [Item], item: &Item) -> Vec<&'a Item> {
    let title = item.title();
    let mut same: Vec<&Item> = items.iter().filter(|i| i.is_named(&title, false)).collect();
    keep_usable(&mut same, item.editable);
    same
}

/// Which one of how many with its title it is, if it can be used and there are several.
fn count(items: &[Item], item: &Item) -> Option<(usize, usize)> {
    if !item.acts && !item.editable {
        return None;
    }
    let same = same_title(items, item);
    let at = same.iter().position(|i| std::ptr::eq(*i, item))?;
    (same.len() > 1).then_some((at + 1, same.len()))
}

/// What the list shows after a line to tell elements with one title apart: ` in "Left" [1/2]`.
fn mark(items: &[Item], item: &Item) -> String {
    let around = if item.inside.is_empty() { String::new() } else { format!(" in \"{}\"", item.inside) };
    count(items, item).map_or(String::new(), |(k, n)| format!("{} [{}/{}]", around, k, n))
}

/// The name of the action that stands for a click, and those of the element itself.
fn actions(node: &Val, clickable: bool) -> (Option<String>, Vec<String>) {
    let all = node.get("actions").and_then(Val::as_arr).unwrap_or(&[]);
    // not something this element does: "win.close" and the like are shortcuts of the whole window
    let names: Vec<&str> = all.iter().filter_map(|x| x.as_str().or_else(|| x.get_str("name"))).filter(|x| !x.is_empty() && !x.contains('.')).collect();
    let named = |want: &str| names.iter().find(|x| x.eq_ignore_ascii_case(want)).map(|x| x.to_string());
    let primary = CLICKS.iter().find_map(|c| named(c)).or_else(|| named(ANCESTOR).filter(|_| clickable));
    (primary, names.iter().filter(|x| !x.eq_ignore_ascii_case(ANCESTOR)).map(|x| x.to_string()).collect())
}

/// How well an element can be clicked: decides which of two nested ones with the same name is meant.
fn worth(acts: bool, primary: Option<&str>) -> u8 {
    match primary {
        Some(p) if !p.eq_ignore_ascii_case(ANCESTOR) => 3,
        Some(_) => 2,
        None => acts.into(),
    }
}

/// `[x, y, width, height]` from the corner of the window, if it can be seen.
fn bounds(node: &Val) -> Option<[f64; 4]> {
    let b = node.get("bounds")?;
    let f = |k: &str| b.get(k).and_then(Val::as_f64);
    Some([f("x")?, f("y")?, f("width")?, f("height")?]).filter(|b| b[2] >= 1.0 && b[3] >= 1.0)
}

/// None if the window does not say where it begins: then no place in it is known.
pub(super) fn window_size(tree: &[Val]) -> Option<(f64, f64)> {
    let is_window = |n: &&Val| n.get_str("role").is_some_and(|r| matches!(r.to_lowercase().as_str(), "frame" | "window" | "dialog"));
    bounds(tree.iter().find(is_window)?).filter(|b| b[0] == 0.0 && b[1] == 0.0).map(|b| (b[2], b[3]))
}

/// The program lists all elements of one level before the next one. As a person reads: what is in an element comes right
/// after it, and only so an icon stands next to the entry it belongs to.
fn in_reading_order(tree: &[Val]) -> Vec<&Val> {
    let num = |v: &Val, k: &str| v.get(k).and_then(Val::as_u64);
    let at: BTreeMap<u64, usize> = tree.iter().enumerate().filter_map(|(k, n)| Some((num(n, "index")?, k))).collect();
    let mut inner: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let mut todo = Vec::new();
    for (k, n) in tree.iter().enumerate().rev() {
        match num(n, "parent_index").and_then(|p| at.get(&p)).filter(|p| **p != k) {
            Some(p) => inner.entry(*p).or_default().push(k),
            None => todo.push(k),
        }
    }
    let mut out = Vec::with_capacity(tree.len());
    let mut left = vec![true; tree.len()];
    while let Some(k) = todo.pop() {
        if std::mem::take(&mut left[k]) {
            out.push(&tree[k]);
            todo.extend(inner.remove(&k).unwrap_or_default());
        }
    }
    // those in a circle, which no program should have
    out.extend(left.iter().zip(tree).filter(|(l, _)| **l).map(|(_, n)| n));
    out
}

/// Elements without a name say which text stands before them, and which one of several they are.
fn name_neighbours(out: &mut [Item]) {
    let mut text = String::new();
    let mut k = 0;
    while k < out.len() {
        let bare = |i: &Item| i.name.is_empty() && i.about.is_empty() && (i.acts || i.field || i.kind == Kind::Handle);
        if !bare(&out[k]) {
            let said = if out[k].text_in.is_some() { out[k].label.trim_matches('"') } else { &out[k].name };
            if !said.is_empty() {
                // a page must not write what looks like the rest of a line
                text = clip(&said.replace(['"', '(', ')', '[', ']'], " "), NEAR_CAP);
            }
            k += 1;
            continue;
        }
        let role = out[k].role.clone();
        let many = out[k..].iter().take_while(|i| bare(i) && i.role == role && i.parent == out[k].parent).count();
        for n in 0..many {
            let i = &mut out[k + n];
            if !text.is_empty() {
                let which = if many > 1 { format!(", {} of {}", n + 1, many) } else { String::new() };
                i.detail = format!(" (after \"{}\"{}){}", text, which, i.detail);
            }
        }
        k += many;
    }
}

/// What the list says about a handle.
const HANDLE: &str = " (perhaps of a slider: set_value with a number moves it)";

/// Does it take keys, has it nothing in it, and is it as small as something to drag?
fn is_handle(kind: &str, node: &Val) -> bool {
    let has = |s: &str| node.get("states").and_then(Val::as_arr).is_some_and(|a| a.iter().any(|x| x.as_str() == Some(s)));
    let empty = node.get("child_count").and_then(Val::as_u64).unwrap_or(0) == 0;
    matches!(kind, "section" | "static" | "panel") && has("focusable") && empty && bounds(node).is_some_and(|b| b[2..].iter().all(|x| (6.0..=100.0).contains(x)))
}

/// The elements worth showing, in the order of the window.
pub(super) fn items(tree: &[Val]) -> Vec<Item> {
    let num = |v: &Val, k: &str| v.get(k).and_then(Val::as_u64);
    let nodes: BTreeMap<u64, &Val> = tree.iter().filter_map(|n| Some((num(n, "index")?, n))).collect();
    // the bullet of a list is no part of a name
    let name_of = |n: &Val| {
        let name = plain(n.get_str("name").unwrap_or(""), NAME_CAP);
        name.strip_prefix("• ").map_or(name.clone(), |n| n.trim_start().to_string())
    };
    let mut out: Vec<Item> = Vec::new();
    let mut shown: BTreeMap<u64, usize> = BTreeMap::new();
    let mut unnamed: BTreeMap<String, usize> = BTreeMap::new();
    let is_page = |n: &Val| n.get_str("role").is_some_and(|r| r.eq_ignore_ascii_case("document web"));
    let mut around_pages = BTreeSet::new();
    for page in tree.iter().filter(|n| is_page(n)) {
        let mut up = num(page, "parent_index");
        while let Some(p) = up.filter(|p| around_pages.insert(*p)) {
            up = nodes.get(&p).and_then(|n| num(n, "parent_index"));
        }
    }
    let window = short::Window::new(tree);
    for node in in_reading_order(tree) {
        let Some(index) = num(node, "index") else { continue };
        let (mut role, mut name) = (clip(node.get_str("role").unwrap_or("element"), 40), name_of(node));
        let has = |s: &str| node.get("states").and_then(Val::as_arr).is_some_and(|a| a.iter().any(|x| x.as_str() == Some(s)));
        let kind = role.to_lowercase();
        let clickable = CLICKABLE.contains(&kind.as_str());
        let (primary, offers) = actions(node, clickable);
        let own = !offers.is_empty();
        // a bullet of a page is a list item without a name: that is text
        let bullet = name.is_empty() && matches!(kind.as_str(), "list item" | "tree item");
        let range = node.get("value").and_then(|v| {
            let f = |k: &str| v.get(k).and_then(Val::as_f64);
            Some(Range { now: f("current").or(v.as_f64())?, min: f("minimum").unwrap_or(0.0), max: f("maximum").unwrap_or(0.0), step: f("minimum_increment").unwrap_or(0.0) })
        });
        // often without a name and without an action: `set_value` moves it
        let slides = SLIDES.contains(&kind.as_str()) && node.get("value").is_some_and(|v| !matches!(v, Val::Null));
        let acts = own || (clickable && !bullet) || slides;
        let primary = primary.filter(|_| acts);
        let editable = has("editable") && !has("read-only");
        let mut around = Vec::new();
        let mut up = num(node, "parent_index");
        while let Some(p) = up.filter(|_| around.len() < 64) {
            around.push(p);
            up = nodes.get(&p).and_then(|n| num(n, "parent_index"));
        }
        let page = around.iter().rev().chain([&index]).copied().find(|p| nodes.get(p).is_some_and(|n| is_page(n)));
        let is_secret = |n: &Val| n.get_str("role").is_some_and(|r| r.to_lowercase().contains("password"));
        let in_secret = around.iter().filter_map(|p| nodes.get(p)).any(|n| is_secret(n));
        let secret = is_secret(node) || in_secret;
        let content = node.get("text").and_then(|t| t.get_str("content")).filter(|_| !secret).map(|t| plain(t, TEXT_CAP)).unwrap_or_default();
        // (browsers say of all text that it supports editing)
        let field = editable || matches!(kind.as_str(), "text box" | "entry");
        let mut special = if secret { Kind::Other } else { kind_of(&kind, editable, node, range) };
        // text of a page that can be clicked is called what it says, if that is all of it and no value
        let valued = field || range.is_some() || special != Kind::Other;
        let whole = node.get("text").and_then(|t| t.get_str("content")).is_some_and(|t| !t.contains('\u{fffc}') && t.trim().chars().count() <= NAME_CAP);
        if name.is_empty() && own && whole && !valued && !secret {
            name = content.clone();
        }
        // a button's own caption, or the button inside a menu button: one thing for the user, and the better one to click
        // counts; but a field is never lost to a button of the same name or the other way round
        let mut instead = None;
        if let Some(&at) = around.iter().filter_map(|p| shown.get(p)).find(|&&at| !name.is_empty() && out[at].name == name) {
            // the label of a web page around its check box can be clicked as well, but only the box knows whether it is on
            let boxed = out[at].role.eq_ignore_ascii_case("label") && (BOXES.contains(&kind.as_str()) || kind == "toggle button");
            let better = boxed || worth(acts, primary.as_deref()) > worth(out[at].acts, out[at].primary.as_deref());
            if editable == out[at].editable || better == editable {
                if !better {
                    // the page listens on the link or button in a tab or an entry, and a click on it reaches what is around it, too
                    let works = (kind == "link" && primary.is_some()) || (WORKERS.contains(&kind.as_str()) && worth(acts, primary.as_deref()) == 3 && page.is_some());
                    if works && AROUND_LINK.contains(&out[at].role.to_lowercase().as_str()) {
                        (out[at].index, out[at].primary) = (index, primary);
                        shown.insert(index, at);
                    }
                    continue;
                }
                instead = Some(at);
            }
        }
        // the text in a password field can be the password; only a button in it (show, clear) is of use
        if in_secret && !clickable && !editable {
            continue;
        }
        let place = window.place(node, index, &around, page, &out, &shown, if name.is_empty() { &content } else { &name });
        if page.is_some() && !acts && !field && !secret && name.is_empty() && content.is_empty() && is_handle(&kind, node) {
            (special, role) = (Kind::Handle, "handle".into());
        }
        if matches!(kind.as_str(), "application" | "window") || (special != Kind::Handle && name.is_empty() && content.is_empty() && !field && !acts) {
            continue;
        }
        if name.is_empty() && !field && !acts && !secret && special != Kind::Handle {
            let parent = num(node, "parent_index");
            match out.last_mut().filter(|i| i.text_in.is_some() && i.text_in == parent && i.label.len() < TEXT_CAP) {
                Some(i) => i.label = format!("{} {}\"", &i.label[..i.label.len() - 1], content),
                None => out.push(Item { index, role: "text".into(), label: format!("\"{}\"", content), text_in: parent, text_page: page, place, ..Item::default() }),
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
        let mut detail = if special == Kind::Handle { HANDLE.to_string() } else { String::new() };
        let about = plain(node.get_str("description").unwrap_or(""), 60);
        let marks: Vec<&str> = [
            (field && !editable).then_some("read-only"),
            (editable && has("multi-line")).then_some("several lines"),
            (field && has("focused")).then_some("focused"),
            (secret && !clickable).then_some("content hidden"),
            (!has("sensitive") && !has("enabled") && acts).then_some("disabled"),
            // without this Qwen could not tell a box that is off from one whose state is not known
            (BOXES.contains(&kind.as_str()) && !has("checked") && !has("indeterminate")).then_some("not checked"),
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
            // (what a field for a number says is its text already)
            match range {
                Some(r) if r.min < r.max => detail += &format!(" value {} ({} to {})", r.now, r.min, r.max),
                _ => detail += &format!(" value {}", clip(&v.to_json(), 80)),
            }
        }
        let inside = around.iter().filter_map(|p| nodes.get(p)).map(|n| name_of(n)).find(|n| !n.is_empty()).unwrap_or_default();
        let mut item = Item { parent: num(node, "parent_index"), page, holds_page: around_pages.contains(&index), showing: has("showing"), bounds: bounds(node), kind: special, range, content, index, role, label, name, inside, detail, about, acts, field, editable, focused: has("focused"), primary, text_in: None, text_page: page, offers, place };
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
    name_neighbours(&mut out);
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
    /// Without what a first look does not need, see `short`. It does not count together with `find`.
    pub(super) short: bool,
}

/// The list for the model. The counts are those of the whole window, and `find` does not search in them.
pub(super) fn listing(items: &[Item], view: &View) -> String {
    let find = view.find.trim().to_lowercase();
    let usable = |i: &Item| !view.interactive_only || i.acts || i.takes_value() || i.field;
    if view.short && find.is_empty() {
        if let Some(out) = short::listing(items, usable, view.offset) {
            return out;
        }
    }
    let lines: Vec<(&Item, String)> = items.iter().filter(|i| usable(i)).map(|i| (i, i.line())).filter(|l| l.1.to_lowercase().contains(&find)).collect();
    let page = lines.get(view.offset..).unwrap_or(&[]);
    let left = page.len().saturating_sub(LIST_MAX);
    let shown = || page.iter().take(LIST_MAX).map(|(i, l)| format!("{}{}", l, mark(items, i))).collect::<Vec<_>>().join("\n");
    match (lines.len(), page.len()) {
        (0, _) if view.interactive_only && find.is_empty() => "(nothing in this window can be clicked or written in; call again without interactive_only to see its text)".into(),
        (0, _) if view.interactive_only => "(nothing that can be clicked or written in contains that text; call again without interactive_only to search all text)".into(),
        (0, _) if find.is_empty() => "(this window shows no text or buttons to programs)".into(),
        (0, _) => format!("(nothing in this window contains that text{})", like(items, &find)),
        (n, 0) => past_end(view.offset, n),
        _ if left > 0 => format!("{}\n{}", shown(), more(left, view.offset + LIST_MAX)),
        _ => shown(),
    }
}

fn past_end(offset: usize, lines: usize) -> String {
    format!("(offset {} is past the end: there are only {} lines)", offset, lines)
}

fn more(left: usize, next: usize) -> String {
    format!("[... {} more not shown: call again with offset = {}, or with find = a word from the element you need ...]", left, next)
}

/// For a search without a result: what has a similar name.
fn like(items: &[Item], want: &str) -> String {
    let usable: Vec<&Item> = items.iter().filter(|i| i.acts || i.takes_value()).collect();
    let near: Vec<String> = closest(&usable, want).into_iter().map(|i| shown_as(items, i)).collect();
    if near.is_empty() { String::new() } else { format!(". Similar names: {}", near.join(", ")) }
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

/// A target that ends in the count of a line, `button "Close" in "Left" [1/2]`: what is before it, and the count.
fn counted(want: &str) -> Option<(&str, (usize, usize))> {
    let (line, count) = want.strip_suffix(']')?.rsplit_once(" [")?;
    let (k, n) = count.split_once('/')?;
    let number = |s: &str| s.parse::<usize>().ok().filter(|x| x.to_string() == s);
    let (k, n) = (number(k)?, number(n)?);
    (1 <= k && k <= n).then_some((line, (k, n)))
}

/// The elements a line (in small letters, its count taken off) can stand for, the longest name first as in `from_line`.
fn from_counted<'a>(items: &'a [Item], line: &str) -> Vec<&'a Item> {
    let left = |i: &Item| {
        let own = if i.inside.is_empty() { None } else { line.strip_suffix(&format!(" in \"{}\"", i.inside.to_lowercase())) };
        let short = own.unwrap_or(line);
        if i.is_named(short, true) || i.is_named(line, true) {
            return Some(0);
        }
        // the element around it could pass for content, and another one than its own means another element
        let elsewhere = own.is_none() && !i.inside.is_empty() && line.ends_with('"') && line.contains(" in \"");
        copied(i, short).filter(|_| !elsewhere)
    };
    let fits: Vec<(usize, &Item)> = items.iter().filter_map(|i| Some((left(i)?, i))).collect();
    let least = fits.iter().map(|f| f.0).min();
    fits.into_iter().filter(|f| Some(f.0) == least).map(|f| f.1).collect()
}

/// The equal elements, with what tells them apart.
fn several(found: &[&Item]) -> String {
    let which: Vec<String> = found.iter().take(20).enumerate().map(|(k, i)| format!("{}: {} in \"{}\"{}", k + 1, i.title(), i.inside, clip(&i.detail, 100))).collect();
    which.join("\n")
}

/// The element of a target with a count. It must be shown with exactly this count now: if one came or went, nobody knows
/// which one is meant. None: no element has the name before the count.
fn pick_counted<'a>(items: &'a [Item], line: &str, (k, n): (usize, usize), nth: Option<u64>, edit: bool) -> Option<Result<&'a Item, String>> {
    let all = from_counted(items, line);
    if all.is_empty() {
        return None;
    }
    if let Some(other) = nth.filter(|x| *x != k as u64) {
        return Some(Err(format!("target says [{}/{}] but nth is {}, so nothing was done. Give only one of them", k, n, other)));
    }
    // those with one title have the same list, so it is made once
    let mut seen = BTreeSet::new();
    let mut found: Vec<&Item> = Vec::new();
    for i in all.iter().filter(|i| (i.acts || i.editable) && seen.insert((i.title(), i.editable))) {
        let same = same_title(items, i);
        let kth = same.get(k - 1).copied().filter(|x| same.len() == n && n > 1 && x.title() == i.title() && x.editable == i.editable);
        // it must also be where the line says
        found.extend(kth.filter(|x| all.iter().any(|a| std::ptr::eq(*a, *x))));
    }
    keep_usable(&mut found, edit);
    Some(match found.len() {
        1 => Ok(found[0]),
        0 => {
            let now: Vec<String> = all.iter().take(20).map(|i| format!("{}{}", i.title(), mark(items, i))).collect();
            Err(format!("no element with this name is [{}/{}] now, so nothing was done. There is:\n{}", k, n, now.join("\n")))
        }
        m => Err(format!("{} elements are shown like this, so nothing was done. Call again with nth and without [{}/{}]:\n{}", m, k, n, several(&found))),
    })
}

/// How much two words (in small letters) are alike, 0 for not at all: one has the letters of the other in its order.
fn alike(m: &mut Matcher, a: &str, b: &str) -> u32 {
    let (la, lb) = (a.chars().count() as u32, b.chars().count() as u32);
    // a part of a longer word is close, if it is not a single letter; a much shorter word inside of the wanted one is not
    if a != b && (la < 2 || lb < 2 || 3 * lb < 2 * la) {
        return 0;
    }
    let (mut x, mut y) = (Vec::new(), Vec::new());
    let (long, short) = if la > lb { (a, b) } else { (b, a) };
    let score = m.fuzzy_match(Utf32Str::new(long, &mut x), Utf32Str::new(short, &mut y)).unwrap_or(0);
    100 * u32::from(score) / la.max(lb)
}

/// The usable elements whose names are most like the wanted one, the best first.
fn closest<'a>(usable: &[&'a Item], want: &str) -> Vec<&'a Item> {
    fn words(s: &str) -> impl Iterator<Item = &str> {
        s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty())
    }
    let want = want.to_lowercase();
    // the kind of element in front of the name is no word of the name
    let role = |i: &Item| want.strip_prefix(&i.role.to_lowercase()).and_then(|w| w.strip_prefix(' ')).filter(|w| w.starts_with(['"', '#']));
    let name = usable.iter().find_map(|i| role(i)).unwrap_or(&want);
    let mut config = Config::DEFAULT;
    config.normalize = false; // it would change only one of the two words
    let mut m = Matcher::new(config);
    let mut scored: Vec<(u32, &Item)> = Vec::new();
    for i in usable {
        let has = if i.name.is_empty() { &i.about } else { &i.name }.to_lowercase();
        let near: u32 = words(name).take(WORDS_MAX).map(|w| words(&has).map(|h| alike(&mut m, w, h)).max().unwrap_or(0)).sum();
        scored.push((near + u32::from(role(i).is_some()), i));
    }
    scored.retain(|s| s.0 > 0);
    scored.sort_by_key(|s| std::cmp::Reverse(s.0)); // equal ones stay in the order of the window
    scored.into_iter().take(CLOSE_MAX).map(|s| s.1).collect()
}

/// An element in an error: its title, what it does if it has no name, and its count.
fn shown_as(items: &[Item], i: &Item) -> String {
    let about = if i.name.is_empty() && !i.about.is_empty() { format!(" ({})", i.about) } else { String::new() };
    format!("{}{}{}", i.title(), about, mark(items, i))
}

/// The error for a name that is not there: elements with this name but of another kind, else the closest ones that can be
/// used, or else the first ones.
fn missing(items: &[Item], want: &str, edit: bool) -> String {
    let usable: Vec<&Item> = items.iter().filter(|i| if edit { i.takes_value() } else { i.acts }).collect();
    let none = format!("nothing in the window is named {}, so nothing was done.", want);
    if usable.is_empty() {
        return format!("{} There is: nothing usable", none);
    }
    let (_, name) = want.strip_suffix('"').and_then(|w| w.split_once('"')).unwrap_or(("", want));
    let low = name.to_lowercase();
    let same: Vec<&Item> = usable.iter().filter(|i| !low.is_empty() && i.is_called(&low)).copied().take(CLOSE_MAX).collect();
    let near = if same.is_empty() { closest(&usable, want) } else { Vec::new() };
    let (word, named) = match (same.is_empty(), near.is_empty()) {
        (false, _) => ("With this name there is", same),
        (_, false) => ("Closest", near),
        _ => ("There is", usable.iter().take(CLOSE_MAX).copied().collect()),
    };
    let named: Vec<String> = named.into_iter().map(|i| shown_as(items, i)).collect();
    let can = if edit { "written in" } else { "clicked" };
    format!("{} {}: {}. In total {} can be {}: to see others, call get_app_state with find = a word from the element you need", none, word, named.join(", "), usable.len(), can)
}

/// For an element that does not fit: the ones beside it that do, first those after it, as a field follows its caption.
pub(super) fn beside(items: &[Item], index: u64, edit: bool) -> String {
    let at = items.iter().position(|i| i.index == index).unwrap_or(0);
    let mut fits: Vec<(usize, &Item)> = items.iter().enumerate().filter(|(k, i)| *k != at && if edit { i.takes_value() } else { i.acts }).collect();
    fits.sort_by_key(|(k, _)| if *k > at { 2 * (k - at) } else { 4 * (at - k) + 1 });
    let named: Vec<String> = fits.into_iter().take(BESIDE_MAX).map(|(_, i)| shown_as(items, i)).collect();
    let can = if edit { "written in" } else { "clicked" };
    if named.is_empty() { format!(" Nothing in the window can be {}.", can) } else { format!(" Next to it can be {}: {}.", can, named.join(", ")) }
}

/// The element with this name. Never a guess: no match, or more than one without `nth`, is an error that says what there is.
/// The count at the end of a line stands for `nth`. A button that has only a tooltip is found by that, if no name fits.
pub(super) fn pick<'a>(items: &'a [Item], target: &str, nth: Option<u64>, edit: bool) -> Result<&'a Item, String> {
    let want = plain(target, NAME_CAP + 50);
    let bare = want.strip_prefix('"').and_then(|w| w.strip_suffix('"')).unwrap_or(&want);
    if bare.is_empty() {
        return Err("target is empty: give the name of the element as get_app_state shows it".into());
    }
    let low = want.to_lowercase();
    let either = |is: &dyn Fn(&Item, bool) -> bool| -> Vec<&'a Item> {
        let exact: Vec<&Item> = items.iter().filter(|i| is(i, false)).collect();
        if exact.is_empty() { items.iter().filter(|i| is(i, true)).collect() } else { exact }
    };
    let whole = plain(target, 2 * TEXT_CAP).to_lowercase();
    let mut found;
    if let Some((line, count)) = counted(&whole) {
        // the whole name of an element can end like this, too, and then it is meant
        found = either(&|i, small| i.is_named(if small { &low } else { &want }, small));
        let by_count = pick_counted(items, line, count, nth, edit);
        if found.is_empty() {
            if let Some(picked) = by_count {
                return picked;
            }
        } else if let Some(Ok(i)) = by_count.filter(|p| p.as_ref().is_ok_and(|i| whole.starts_with(&i.title().to_lowercase()))) {
            // but a page must not name something like the line of another element
            if !found.iter().any(|f| std::ptr::eq(*f, i)) {
                found.push(i);
                let titles: Vec<String> = found.iter().take(20).map(|f| format!("{}{}", f.title(), mark(items, f))).collect();
                return Err(format!("{} is the name of one element and the line of another, so nothing was done. Use only the title, with nth if needed:\n{}", want, titles.join("\n")));
            }
        }
    } else {
        found = either(&|i, small| {
            let line = plain(&i.line(), NAME_CAP + 50);
            if small { i.is_named(&low, true) || line.to_lowercase() == low } else { i.is_named(&want, false) || line == want }
        });
        if found.is_empty() {
            found = from_line(items, target);
        }
    }
    if found.is_empty() {
        let about = |i: &Item, small: bool| if small { i.about.to_lowercase() == bare.to_lowercase() } else { i.about == bare };
        found = either(&|i, small| i.name.is_empty() && !i.about.is_empty() && about(i, small));
    }
    keep_usable(&mut found, edit);
    match (found.len(), nth) {
        (0, _) => Err(missing(items, &want, edit)),
        (1, None | Some(1)) => Ok(found[0]),
        (n, Some(k)) => found.get((k as usize).wrapping_sub(1)).copied().ok_or_else(|| match n {
            1 => format!("only one element has this name, so nothing was done: {}. Leave nth out", shown_as(items, found[0])),
            _ => format!("there are only {} elements with this name, so nothing was done. Call again with one of these as nth:\n{}", n, several(&found)),
        }),
        (n, None) => Err(format!("{} elements have this name, so nothing was done. Call again with nth:\n{}", n, several(&found))),
    }
}

#[cfg(test)]
mod tests;
