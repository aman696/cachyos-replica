//! `/footprint`: what the public can find about the user, or about somebody who agreed. A fixed pipeline in code, not an agent
//! with tools: searches, pages, rules, a dossier.
//!
//! `query.rs` what was typed, `plan.rs` the searches, `clear.rs` the clear web, `rate.rs` whether a page is about the person,
//! `handles.rs` usernames for a second pass, `token.rs` the one word that may go to the dark web, `sensitive.rs` and `places.rs`
//! what is masked, `says.rs` Qwen's line, `dossier.rs` the text, `store.rs` the files.
//!
//! Nothing of a run goes into the chat, the memory or the history of the input: it is on the screen and in its own folder.

mod clear;
mod dossier;
mod handles;
mod places;
mod plan;
mod query;
mod rate;
mod says;
mod sensitive;
pub mod store;
#[cfg(all(test, unix))]
mod tests;
mod token;

pub use query::{Query, USAGE};
pub use token::single;

use crate::turn::{self, confirmed, Config, StageState, TurnEvent};
use crate::ui::app::rules;
use crate::web::Web;
use dossier::{Dossier, Finding};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;

/// The start of the line above a dossier. The export leaves out what follows it.
pub const RESULT: &str = "Footprint";
/// Findings that Qwen writes a line about.
const LINES: usize = 12;

#[derive(Debug, PartialEq)]
pub enum Ask {
    Check(Query),
    /// The name of a dossier of this mode, and its number in the list.
    Delete(String, usize),
}

/// `/footprint …`, or its other name: what follows it.
pub fn command(text: &str) -> Option<&str> {
    let rest = text.trim().strip_prefix('/')?;
    let (cmd, arg) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    ["footprint", "osint"].iter().any(|c| cmd.eq_ignore_ascii_case(c)).then_some(arg.trim())
}

/// The line above a dossier on the screen.
pub fn above(what: &str) -> String {
    format!("{} {}. Qwen does not see it, and it is not part of this chat.", RESULT, what)
}

fn question(q: &Query) -> String {
    let dark = if q.dark { format!("\nThe dark web: these also go to onion search engines, each alone and never with the name: {}\n", q.tokens().join(", ")) } else { String::new() };
    format!(
        "Search the public web for this person?\n\n  {}\n\nThese words go to search engines, and the pages found are opened.{}\nThe result is saved only in kestrel's own folder on this laptop.\n\nIs this you, or an adult who agreed, or your own child?\nWithout your OK nothing is sent.",
        q.who(),
        dark
    )
}

/// The worker. Ends with `Idle` or an error.
pub fn run(cfg: &Config, ask: Ask, cancel: &AtomicBool, tx: &Sender<TurnEvent>) {
    let mut web = Web { repo_root: Some(cfg.repo_root.clone()), pictures: true, ..Default::default() };
    run_with(cfg, &mut web, ask, cancel, tx);
}

pub(crate) fn run_with(cfg: &Config, web: &mut Web, ask: Ask, cancel: &AtomicBool, tx: &Sender<TurnEvent>) {
    let end = match rules::footprint(cfg, matches!(&ask, Ask::Check(q) if q.dark)) {
        Err(e) => Err(e),
        Ok(data) => match ask {
            Ask::Delete(id, n) => delete(cfg, &data, &id, n, cancel, tx),
            // asked before every run; nothing can answer it but the user
            Ask::Check(q) if !confirmed(tx, question(&q), cancel) => {
                let _ = tx.send(TurnEvent::Note("Not searched. Nothing was sent.".into()));
                Ok(())
            }
            Ask::Check(q) => check(cfg, &data, web, q, cancel, tx),
        },
    };
    let _ = tx.send(match end {
        Err(e) if e == "stopped" || cancel.load(Ordering::SeqCst) => {
            let _ = tx.send(TurnEvent::Stage { id: "fp-end", label: "Stopped, nothing was saved".into(), state: StageState::Stopped });
            TurnEvent::Idle
        }
        Err(e) => TurnEvent::Error(e),
        Ok(()) => TurnEvent::Idle,
    });
}

fn delete(cfg: &Config, data: &Path, id: &str, n: usize, cancel: &AtomicBool, tx: &Sender<TurnEvent>) -> Result<(), String> {
    let told = if confirmed(tx, format!("Delete dossier {} of {} for good? Both of its files go; they are not put in the trash.", n, when(id)), cancel) {
        store::delete(data, !cfg.chat, id)?;
        format!("Deleted dossier {}.", n)
    } else {
        "Not deleted.".into()
    };
    let _ = tx.send(TurnEvent::Note(told));
    Ok(())
}

/// The time in the name of a dossier: 20260102-030405.
pub fn when(id: &str) -> String {
    let p = |a: usize, b: usize| id.get(a..b).unwrap_or("?");
    format!("{}-{}-{} {}:{} UTC", p(0, 4), p(4, 6), p(6, 8), p(9, 11), p(11, 13))
}

fn check(cfg: &Config, data: &Path, web: &mut Web, q: Query, cancel: &AtomicBool, tx: &Sender<TurnEvent>) -> Result<(), String> {
    let now = crate::harness::now_iso_utc();
    let d = Dossier { q, date: now.chars().take(10).collect(), ..Default::default() };
    let mut d = clear::Run::new(web, d, cancel, tx).all()?;
    // the VM comes after the clear web, never at the same time
    if d.q.dark {
        dark(cfg, &mut d, cancel, tx)?;
    }
    lines(cfg, &mut d, cancel, tx);
    if cancel.load(Ordering::SeqCst) {
        return Err("stopped".into());
    }
    let id: String = now.chars().filter(|c| c.is_ascii_digit() || *c == 'T').map(|c| if c == 'T' { '-' } else { c }).collect();
    let md = d.markdown();
    let file = store::save(data, !cfg.chat, &id, &md, &d.json())?;
    let _ = tx.send(TurnEvent::Note(above(&format!("result, saved in {}", file.display()))));
    let _ = tx.send(TurnEvent::Token(md));
    Ok(())
}

/// One run in the VM for each word.
fn dark(cfg: &Config, d: &mut Dossier, cancel: &AtomicBool, tx: &Sender<TurnEvent>) -> Result<(), String> {
    for t in d.q.tokens() {
        let found = match turn::footprint(cfg, &t, cancel, tx) {
            Ok(f) => f,
            Err(e) if cancel.load(Ordering::SeqCst) => return Err(e),
            Err(e) => {
                d.dark.push(format!("{}: not searched. {}", t, e));
                continue;
            }
        };
        let (mut kept, mut refused) = (0, 0);
        for n in &found.notes {
            match dark_finding(n, &found.pages, &t, &d.q) {
                Some(f) => {
                    kept += 1;
                    d.findings.push(f);
                }
                None => refused += 1,
            }
        }
        d.unread.extend(found.unread.iter().map(|u| sensitive::safe_url(u, &d.q)));
        let phone = if token::is_phone(&t) { " Only this way to write the number was looked for: with a country code it does not find the number without one." } else { "" };
        d.dark.push(format!("{}: searched, {} mentions, {} refused.{}", t, kept, refused, phone));
    }
    Ok(())
}

/// None: the quote does not stand on the page that it names, or not the word that was searched.
fn dark_finding(n: &crate::harness::Note, pages: &[crate::harness::PageText], token: &str, q: &Query) -> Option<Finding> {
    let same = |a: &str, b: &str| a.trim_end_matches('/') == b.trim_end_matches('/');
    let page = pages.iter().find(|p| same(&p.url, &n.url) && rate::grounded(&n.quote, &p.text))?;
    let quote = crate::sanitize::clean(&n.quote);
    let one = Query { handles: vec![token.into()], ..Default::default() };
    let there = if token::is_phone(token) { sensitive::phones(&quote).into_iter().any(|r| sensitive::same_phone(&quote[r], token)) } else { quote.to_lowercase().contains(&one.handles[0].to_lowercase()) };
    there.then(|| Finding {
        group: dossier::DARK,
        title: sensitive::mask(&crate::sanitize::clean(&page.title), q),
        url: sensitive::safe_url(&n.url, q),
        quote: sensitive::mask(&quote, q),
        reason: format!("the exact {} stands in the text", if token.contains('@') { "email" } else if token::is_phone(token) { "phone number" } else { "username" }),
        ..Default::default()
    })
}

/// Qwen's lines, one request after the other. Without a model the quotes stay alone.
fn lines(cfg: &Config, d: &mut Dossier, cancel: &AtomicBool, tx: &Sender<TurnEvent>) {
    if cfg.no_model {
        return;
    }
    let stage = |label: String, state| drop(tx.send(TurnEvent::Stage { id: "fp-lines", label, state }));
    let mut asked = 0;
    for f in d.findings.iter_mut().filter(|f| f.group <= dossier::MENTIONS && !f.quote.is_empty()).take(LINES) {
        if cancel.load(Ordering::SeqCst) {
            return;
        }
        asked += 1;
        stage(format!("Qwen describes the findings ({})", asked), StageState::Running);
        match says::line(cfg, &f.quote, cancel) {
            Ok(l) => f.says = l,
            Err(_) => return stage("Qwen did not answer; the quotes stay as they are".into(), StageState::Done),
        }
    }
    if asked > 0 {
        stage("Qwen described the findings".into(), StageState::Done);
    }
}
