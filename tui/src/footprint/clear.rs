//! The clear web part: the fixed searches, the best pages one after the other, and one more hop for the usernames that likely
//! pages gave.

use super::dossier::{self, Dossier, Finding};
use super::handles::{self, host, is_profile};
use super::plan::{self, Search};
use super::rate::{grounded, handle_at, in_path, mentions, quote, rate, Rated};
use super::sensitive::{self, Kind};
use crate::turn::{StageState, TurnEvent};
use crate::web::Web;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;

const PAGES_FIRST: usize = 17;
pub const PAGES: usize = 25;
/// Pages of one site.
const PER_SITE: usize = 5;
const ARCHIVED: usize = 3;
/// Contact details noted of one page, and how far from the person they may stand on a page that is no profile.
const PER_PAGE: usize = 6;
const CLOSE: usize = 400;

pub struct Run<'a> {
    pub web: &'a mut Web,
    pub cancel: &'a AtomicBool,
    pub tx: &'a Sender<TurnEvent>,
    pub d: Dossier,
    found: Vec<Found>,
}

/// A search result, and what became of it.
struct Found {
    url: String,
    title: String,
    snippet: String,
    /// How many searches gave it.
    times: usize,
    /// The username of the second pass that led here, and the page it is from.
    via: Option<(String, String)>,
    page: Option<Page>,
    tried: bool,
}

struct Page {
    text: String,
    links: Vec<(String, String)>,
    pictures: Vec<String>,
}

/// The same page, however it is written.
fn same(a: &str, b: &str) -> bool {
    fn bare(u: &str) -> &str {
        let u = u.split_once("://").map_or(u, |x| x.1);
        u.strip_prefix("www.").unwrap_or(u).split('#').next().unwrap_or("").trim_end_matches('/')
    }
    bare(a).eq_ignore_ascii_case(bare(b))
}

/// Without https:// and the question part, for the reason.
fn short(url: &str) -> &str {
    url.split_once("://").map_or(url, |x| x.1).split('?').next().unwrap_or("")
}

/// Pages that ask for a login; nothing is tried there.
fn is_login(url: &str) -> bool {
    let path = url.split("://").nth(1).and_then(|r| r.split_once('/')).map_or("", |x| x.1).to_ascii_lowercase();
    path.split(['/', '?', '&', '=', '.']).any(|p| ["login", "signin", "sign_in", "sign-in", "authwall", "checkpoint", "signup", "register", "oauth"].contains(&p))
}

impl Found {
    /// The text that a finding is cut from: the page, or what the search engine showed of it.
    fn text(&self) -> &str {
        self.page.as_ref().map_or(&self.snippet, |p| &p.text)
    }
}

impl<'a> Run<'a> {
    pub fn new(web: &'a mut Web, d: Dossier, cancel: &'a AtomicBool, tx: &'a Sender<TurnEvent>) -> Self {
        Run { web, cancel, tx, d, found: Vec::new() }
    }

    fn stage(&self, id: &'static str, label: String, state: StageState) {
        let _ = self.tx.send(TurnEvent::Stage { id, label, state });
    }

    fn go_on(&self) -> Result<(), String> {
        if self.cancel.load(Ordering::SeqCst) { Err("stopped".into()) } else { Ok(()) }
    }

    pub fn all(mut self) -> Result<Dossier, String> {
        let pack = plan::first(&self.d.q);
        self.search(&pack, None, "fp-search", "Searching")?;
        self.read(PAGES_FIRST, "fp-read", "Reading pages")?;
        let names = self.pivots();
        for (n, (name, from)) in names.iter().enumerate() {
            let label = format!("Looking for {}, {} of {}", name, n + 1, names.len());
            self.search(&plan::second(name), Some((name, from)), "fp-pivot", &label)?;
        }
        if !names.is_empty() {
            self.read(PAGES, "fp-more", "Reading more pages")?;
        }
        self.d.followed = names.into_iter().map(|x| x.0).collect();
        self.findings();
        self.archive()?;
        Ok(self.d)
    }

    fn search(&mut self, pack: &[Search], via: Option<(&String, &String)>, id: &'static str, label: &str) -> Result<(), String> {
        let mut failed = 0;
        for (n, s) in pack.iter().enumerate() {
            self.go_on()?;
            self.stage(id, format!("{} ({} of {})", label, n + 1, pack.len()), StageState::Running);
            self.d.searches += 1;
            match self.web.hits(&s.q, s.news, self.cancel) {
                Ok(hits) => {
                    for h in hits {
                        match self.found.iter_mut().find(|f| same(&f.url, &h.url)) {
                            Some(f) => f.times += 1,
                            None => self.found.push(Found { url: h.url, title: h.title, snippet: h.snippet, times: 1, via: via.map(|v| (v.0.clone(), v.1.clone())), page: None, tried: false }),
                        }
                    }
                }
                Err(e) => {
                    self.go_on()?;
                    (failed, self.d.searches_failed) = (failed + 1, self.d.searches_failed + 1);
                    // it is down: the others would fail as well
                    if via.is_none() && failed == 2 && n == 1 {
                        self.stage(id, "Search failed".into(), StageState::Failed);
                        return Err(format!("The search does not work, so nothing was saved: {}", e));
                    }
                }
            }
        }
        self.stage(id, format!("{}: {} searches, {} results", label, pack.len() - failed, self.found.len()), StageState::Done);
        Ok(())
    }

    /// Opens the best results that were not tried yet, until `most` pages were tried in all.
    fn read(&mut self, most: usize, id: &'static str, label: &str) -> Result<(), String> {
        let q = &self.d.q;
        let score = |f: &Found| {
            let r = rate(&f.snippet, &f.title, &f.url, q);
            f.times + r.map_or(0, |r| if r.likely { 20 } else { 10 }) + if f.via.as_ref().is_some_and(|v| in_path(&f.url, &v.0)) { 15 } else { 0 }
        };
        let mut order: Vec<(usize, usize)> = self.found.iter().enumerate().filter(|(_, f)| !f.tried && !is_login(&f.url) && Web::may_open(&f.url)).map(|(i, f)| (score(f), i)).collect();
        order.sort_by_key(|(s, i)| (std::cmp::Reverse(*s), *i));
        let mut down = 0;
        for (_, i) in order {
            let tried = self.d.read + self.d.failed;
            if tried >= most {
                break;
            }
            let url = self.found[i].url.clone();
            if self.found.iter().filter(|f| f.tried && host(&f.url) == host(&url)).count() >= PER_SITE {
                continue;
            }
            self.go_on()?;
            self.stage(id, format!("{} ({} of at most {})", label, tried + 1, most), StageState::Running);
            self.found[i].tried = true;
            match self.web.page(&url, self.cancel) {
                Ok(p) => {
                    down = 0;
                    self.d.read += 1;
                    // it can lead to a login page, too
                    if is_login(&p.url) {
                        continue;
                    }
                    let page = Page { text: p.text.clone(), links: p.links.clone(), pictures: p.pictures.clone() };
                    let (title, url) = (p.title.clone(), p.url.clone());
                    let f = &mut self.found[i];
                    if !title.trim().is_empty() {
                        f.title = title;
                    }
                    (f.page, f.url) = (Some(page), url);
                }
                Err(e) => {
                    self.go_on()?;
                    self.d.failed += 1;
                    down += e.contains("WARP is ") as usize;
                    if down == 2 {
                        self.stage(id, "Pages cannot be read".into(), StageState::Failed);
                        return Err(format!("No page can be read, so nothing was saved: {}", e));
                    }
                }
            }
        }
        self.stage(id, format!("Read {} pages, {} failed", self.d.read, self.d.failed), StageState::Done);
        Ok(())
    }

    /// Rated by the rules, and by a link from a likely profile.
    fn rated(&self) -> Vec<Option<Rated>> {
        let q = &self.d.q;
        let mut all: Vec<Option<Rated>> = self.found.iter().map(|f| rate(f.text(), &f.title, &f.url, q)).collect();
        let likely = |r: &Option<Rated>| r.as_ref().is_some_and(|r| r.likely);
        let profiles: Vec<usize> = (0..all.len()).filter(|i| likely(&all[*i]) && self.found[*i].page.is_some() && is_profile(&self.found[*i].url, q)).collect();
        for (i, f) in self.found.iter().enumerate() {
            if likely(&all[i]) {
                continue;
            }
            // links inside the same site go to anybody: followers, others of the same name
            let from = profiles.iter().map(|p| &self.found[*p]).find(|p| host(&p.url) != host(&f.url) && p.page.as_ref().is_some_and(|x| x.links.iter().any(|l| same(&l.1, &f.url))));
            let second = f.via.as_ref().and_then(|(h, page)| Some((handle_at(f.text(), h).into_iter().next().or(in_path(&f.url, h).then_some(0..0))?, h, page)));
            all[i] = match (from, all[i].take(), second) {
                (Some(p), Some(r), _) => Some(Rated { likely: true, reason: format!("a likely profile links to it, {}", short(&p.url)), ..r }),
                (Some(p), None, Some((at, h, _))) => Some(Rated { likely: true, reason: format!("the username {} stands there, and a likely profile links to it, {}", h, short(&p.url)), at }),
                (None, Some(r), _) => Some(r),
                (None, None, Some((at, h, page))) => Some(Rated { likely: false, reason: format!("only the name {} from {}: this can be somebody else", h, short(page)), at }),
                (_, None, None) => None,
            };
        }
        all
    }

    /// Names to follow, with the page they are from: only from likely pages that were read.
    fn pivots(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        for (f, r) in self.found.iter().zip(self.rated()) {
            let Some(p) = f.page.as_ref().filter(|_| r.is_some_and(|r| r.likely)) else { continue };
            for h in handles::on_page(&f.url, &p.links, &self.d.q) {
                if out.len() < handles::MAX && !out.iter().any(|x| x.0.eq_ignore_ascii_case(&h)) {
                    out.push((h, f.url.clone()));
                }
            }
        }
        out
    }

    fn findings(&mut self) {
        let mut out = Vec::new();
        for (f, r) in self.found.iter().zip(self.rated()) {
            if let Some(r) = r {
                out.extend(self.of_page(f, &r));
            }
        }
        self.d.findings = out;
    }

    fn of_page(&self, f: &Found, r: &Rated) -> Vec<Finding> {
        let (q, text) = (&self.d.q, f.text());
        let spans = sensitive::find(text, q);
        // cut from the text by its place, masked only after that
        let shown = |at: Range<usize>| {
            let part = quote(text, &spans, at);
            grounded(&text[part.clone()], text).then(|| sensitive::mask_part(text, &spans, part))
        };
        let group = match (r.likely, is_profile(&f.url, q)) {
            (false, _) => dossier::NAMESAKES,
            (_, true) => dossier::PROFILES,
            _ => dossier::MENTIONS,
        };
        let note = if f.page.is_none() { " (from the text of the search result; the page was not read)" } else { "" };
        let one = |group, what: &str, quote: String| Finding {
            group,
            what: what.into(),
            title: sensitive::mask(&f.title, q),
            url: sensitive::safe_url(&f.url, q),
            quote,
            reason: format!("{}{}", r.reason, note),
            ..Default::default()
        };
        let mut out: Vec<Finding> = vec![one(group, "", shown(r.at.clone()).unwrap_or_default())];
        if !r.likely {
            return out;
        }
        let places = mentions(text, &spans, q);
        let mine = is_profile(&f.url, q);
        let close = |at: &Range<usize>| places.iter().any(|p| p.start.abs_diff(at.start) <= CLOSE);
        for s in spans.iter().filter(|s| s.kind != Kind::Secret && (s.typed || mine || close(&s.at))) {
            let what = match s.kind {
                Kind::Email => "email address",
                Kind::Phone => "phone number",
                Kind::Birth => "birth date",
                _ => "postal address",
            };
            let Some(quote) = shown(s.at.clone()) else { continue };
            if out.len() <= PER_PAGE && !out[1..].iter().any(|x| x.what == what && x.quote == quote) {
                out.push(one(dossier::CONTACT, what, quote));
            }
        }
        let photo = |p: &String| !mentions(p, &[], q).is_empty();
        if f.page.as_ref().is_some_and(|p| p.pictures.iter().any(photo)) {
            out.push(one(dossier::CONTACT, "photo on this page", String::new()));
        }
        out
    }

    /// Old copies of the best few likely pages.
    fn archive(&mut self) -> Result<(), String> {
        let mut asked: Vec<String> = Vec::new();
        for i in 0..self.d.findings.len() {
            let f = &self.d.findings[i];
            let url = f.url.clone();
            if asked.len() >= ARCHIVED || f.group > dossier::MENTIONS || asked.contains(&url) {
                continue;
            }
            self.go_on()?;
            self.stage("fp-archive", format!("Asking the web archive ({} of at most {})", asked.len() + 1, ARCHIVED), StageState::Running);
            self.d.findings[i].archived = self.web.archived(&url, self.cancel).map(|u| sensitive::safe_url(&u, &self.d.q));
            asked.push(url);
        }
        self.go_on()?;
        if !asked.is_empty() {
            self.stage("fp-archive", "Asked the web archive".into(), StageState::Done);
        }
        Ok(())
    }
}
