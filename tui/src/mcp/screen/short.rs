//! The first look at a window, without what costs room and helps nobody: the bars of the browser around a page, its other
//! tabs, closed menus, frames without a name, and captions that only repeat the element next to them. Nothing is lost: the
//! last line counts what was left out, `find` still searches all of it, and names, numbers and counts are those of the whole
//! window. What lies above the rest, such as a dialog, comes first.

use super::{bounds, mark, more, past_end, same_title, Item, LIST_MAX};
use crate::json::Val;
use std::collections::BTreeMap;

/// Characters of one list. A page with long texts goes on with `offset`.
const TEXT_MAX: usize = 24_000;
/// Less than this of an element over the page is its border.
const EDGE: f64 = 4.0;
/// So much of a page is all of it.
const ALL: f64 = 0.9;
/// So much of a text tells that another one is the same.
const START: usize = 30;
const FRAMES: [&str; 8] = ["section", "panel", "filler", "layered pane", "split pane", "scroll pane", "notification", "internal frame"];
const DIALOGS: [&str; 2] = ["dialog", "alert dialog"];
const ABOVE: &str = "[This lies above the rest of the window:]";
const BELOW: &str = "[The rest of the window, below it:]";

type Box4 = [f64; 4];

/// Where an element is, as far as it matters here.
#[derive(Clone, Debug, Default)]
pub(super) struct Place {
    /// The outermost dialog or message it is in.
    over: Option<Over>,
    /// Part of the browser and beside the page.
    bar: bool,
    /// In a page that is not the one on the screen.
    other_tab: bool,
    /// The program does not show it now: an entry of a closed menu, or a part that is folded away.
    closed: bool,
    /// The frame around a whole page.
    whole_page: bool,
    /// It only says what an element around it is called.
    repeats: bool,
    /// Something can be ticked in it.
    checkable: bool,
    /// Its page, for plain text, too.
    pub(super) page: Option<u64>,
}

#[derive(Clone, Copy, Debug)]
struct Over {
    index: u64,
    dialog: bool,
    bounds: Option<Box4>,
}

fn has(n: &Val, state: &str) -> bool {
    n.get("states").and_then(Val::as_arr).is_some_and(|a| a.iter().any(|x| x.as_str() == Some(state)))
}

fn role(n: &Val) -> String {
    n.get_str("role").unwrap_or("").to_lowercase()
}

fn overlap(a: &Box4, b: &Box4) -> bool {
    let shared = |k: usize| (a[k] + a[k + 2]).min(b[k] + b[k + 2]) - a[k].max(b[k]);
    shared(0) >= EDGE && shared(1) >= EDGE
}

/// What has to be known about the whole window to place one element.
pub(super) struct Window<'a> {
    nodes: BTreeMap<u64, &'a Val>,
    /// The pages on the screen; more than one if the browser shows two side by side.
    pages: Vec<(u64, Option<Box4>)>,
    /// The program tells what is on the screen now.
    tells: bool,
}

impl<'a> Window<'a> {
    pub(super) fn new(tree: &'a [Val]) -> Window<'a> {
        let num = |v: &Val, k: &str| v.get(k).and_then(Val::as_u64);
        let shown = |n: &&Val| role(n) == "document web" && has(n, "showing");
        Window {
            nodes: tree.iter().filter_map(|n| Some((num(n, "index")?, n))).collect(),
            pages: tree.iter().filter(shown).filter_map(|n| Some((num(n, "index")?, bounds(n)))).collect(),
            tells: tree.iter().any(|n| matches!(role(n).as_str(), "frame" | "window" | "dialog") && has(n, "showing")),
        }
    }

    /// `around`: the numbers of the elements around it, the nearest first. `says`: its name or text.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn place(&self, node: &Val, index: u64, around: &[u64], page: Option<u64>, out: &[Item], shown: &BTreeMap<u64, usize>, says: &str) -> Place {
        let at = bounds(node);
        let over = around.iter().rev().chain([&index]).find_map(|p| {
            let n = self.nodes.get(p)?;
            let dialog = DIALOGS.contains(&role(n).as_str());
            // a dialog with a window of its own is the window
            let inner = n.get("parent_index").and_then(Val::as_u64).and_then(|p| self.nodes.get(&p)).is_some_and(|p| role(p) != "application");
            (inner && has(n, "showing") && (dialog || role(n) == "alert")).then(|| Over { index: *p, dialog, bounds: bounds(n) })
        });
        let beside = |a: &Box4| self.pages.iter().all(|(_, p)| p.is_some_and(|p| !overlap(a, &p)));
        Place {
            over,
            bar: page.is_none() && !self.pages.is_empty() && at.map_or(!has(node, "showing"), |a| beside(&a)),
            other_tab: page.is_some_and(|p| !self.pages.is_empty() && !self.pages.iter().any(|(i, _)| *i == p)),
            closed: self.tells && page.is_none() && !has(node, "showing") && (role(node).contains("menu item") || !has(node, "visible")),
            whole_page: page.and_then(|p| bounds(self.nodes.get(&p)?)).zip(at).is_some_and(|(p, a)| a[2] >= ALL * p[2] && a[3] >= ALL * p[3]),
            repeats: !says.is_empty() && around.iter().filter_map(|p| out.get(*shown.get(p)?)).any(|i| i.acts && i.name.contains(says)),
            checkable: has(node, "checkable"),
            page,
        }
    }
}

/// Why an element is not in the short list.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Left {
    Bar,
    OtherTab,
    Closed,
    Frame,
    Repeat,
}

impl Left {
    fn text(self, n: usize) -> String {
        let s = if n == 1 { "" } else { "s" };
        match self {
            Left::Bar => format!("{} of the browser's own bars", n),
            Left::OtherTab => format!("{} of other tabs", n),
            Left::Closed => format!("{} in closed menus and folded parts (click works on them without opening the menu)", n),
            Left::Frame => format!("{} frame{} or cell{} without a name", n, s, s),
            Left::Repeat => format!("{} repeated caption{}", n, s),
        }
    }
}

fn why_left(i: &Item, next: Option<&Item>) -> Option<Left> {
    let (role, p) = (i.role.to_lowercase(), &i.place);
    if i.focused && (i.acts || i.takes_value()) {
        return None;
    }
    if p.other_tab {
        return Some(Left::OtherTab);
    }
    // where to type an address and which tabs there are stays
    if p.bar && p.over.is_none() && !i.holds_page && !i.editable && !role.contains("tab") {
        return Some(Left::Bar);
    }
    if p.closed {
        return Some(Left::Closed);
    }
    let bare = i.name.is_empty() && i.about.is_empty() && i.content.is_empty() && i.text_in.is_none() && !i.takes_value() && !i.field && i.range.is_none();
    let frame = FRAMES.contains(&role.as_str()) && (i.page.is_none() || p.whole_page || (role == "internal frame" && i.holds_page));
    // a cell can be a box to tick
    if bare && (frame || (role == "table cell" && !p.checkable && !i.detail.contains("checked"))) {
        return Some(Left::Frame);
    }
    let fixed = !i.acts && !i.takes_value() && !i.field;
    let caption = if i.content.is_empty() { &i.name } else { &i.content };
    let of_next = role == "label" && next.is_some_and(|n| !n.name.is_empty() && n.name == caption.trim() && (n.acts || n.takes_value()));
    ((fixed && p.repeats) || of_next).then_some(Left::Repeat)
}

/// Its line; what only repeats is left out. Name, number and tooltip of an element that can be used are never touched.
fn line(i: &Item) -> String {
    if i.field || i.takes_value() || i.range.is_some() || i.text_in.is_some() {
        return i.line();
    }
    let start = |s: &str| s.chars().take(START).collect::<String>();
    let mut out = i.line();
    if !i.content.contains(char::is_alphanumeric) {
        out = out.replacen(&format!(": \"{}\"", i.content), "", usize::from(!i.content.is_empty()));
    }
    if !i.acts && i.name.chars().count() > START {
        if i.content.len() > i.name.len() && i.content.starts_with(&start(&i.name)) {
            return format!("{} \"{}\"", i.role, i.content);
        }
        if i.about.starts_with(&start(&i.name)) {
            return i.title();
        }
    }
    out
}

/// The count; the element around it only where that tells the equal ones apart.
fn short_mark(items: &[Item], i: &Item) -> String {
    let all = mark(items, i);
    let apart = || same_title(items, i).iter().any(|s| s.inside != i.inside);
    match all.rfind(" [") {
        Some(at) if at > 0 && !apart() => all[at..].to_string(),
        _ => all,
    }
}

/// What lies above the rest: a dialog, or a message with something else behind it.
fn is_above(items: &[Item], over: &Over) -> bool {
    let mut rest = items.iter().filter(|i| i.place.over.is_none_or(|o| o.index != over.index) && i.showing && i.acts && !i.holds_page && !i.place.whole_page);
    if over.dialog {
        return rest.next().is_some();
    }
    let Some(at) = over.bounds else { return false };
    let page = items.iter().filter(|i| i.role == "document web" && i.showing && i.place.over.is_none());
    rest.chain(page).any(|i| i.bounds.is_some_and(|b| overlap(&at, &b)))
}

/// None: nothing would be left, or nothing to leave out and to put first.
pub(super) fn listing(items: &[Item], usable: impl Fn(&Item) -> bool, offset: usize) -> Option<String> {
    let mut left: BTreeMap<Left, usize> = BTreeMap::new();
    let mut above: BTreeMap<u64, bool> = BTreeMap::new();
    let (mut first, mut rest) = (Vec::new(), Vec::new());
    for (k, i) in items.iter().enumerate().filter(|(_, i)| usable(i)) {
        if let Some(why) = why_left(i, items.get(k + 1)) {
            *left.entry(why).or_default() += 1;
            continue;
        }
        let up = i.place.over.is_some_and(|o| *above.entry(o.index).or_insert_with(|| is_above(items, &o)));
        if up { &mut first } else { &mut rest }.push((Some(i), line(i)));
    }
    if first.is_empty() && rest.is_empty() {
        return None;
    }
    let mut lines: Vec<(Option<&Item>, String)> = Vec::new();
    if !first.is_empty() && !rest.is_empty() {
        lines.push((None, ABOVE.into()));
        lines.append(&mut first);
        lines.push((None, BELOW.into()));
    }
    lines.append(&mut first);
    lines.append(&mut rest);
    let page = lines.get(offset..).unwrap_or(&[]);
    if page.is_empty() {
        return Some(past_end(offset, lines.len()));
    }
    let mut out: Vec<String> = Vec::new();
    let mut size = 0;
    for (i, l) in page.iter().take(LIST_MAX) {
        let l = format!("{}{}", l, i.map_or(String::new(), |i| short_mark(items, i)));
        size += l.len() + 1;
        if size > TEXT_MAX && !out.is_empty() {
            break;
        }
        out.push(l);
    }
    if out.len() < page.len() {
        out.push(more(page.len() - out.len(), offset + out.len()));
    }
    if !left.is_empty() {
        let what: Vec<String> = left.into_iter().map(|(w, n)| w.text(n)).collect();
        out.push(format!("[left out: {}. find = a word searches them too, full: true shows all]", what.join(", ")));
    }
    Some(out.join("\n"))
}
