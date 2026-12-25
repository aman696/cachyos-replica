//! What a window looks like, for windows that offer programs no text: did an action change anything (`visual: ...` behind
//! its result), `wait_for_change`, and `see_window`, where the model for pictures answers a question about it. All pictures
//! are taken by the rules of `ocr`: only the place of the window, only if it is visible, never of a locked screen.

use super::super::tools::clip;
use super::super::Mcp;
use super::ocr::Place;
use super::reading::{pause, LATE, SETTLE};
use super::{keep_raw, Args, Fault, WAIT_MAX, WAIT_SECS};
use crate::vision::{fractions, Change, Glance};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const STEP: Duration = Duration::from_millis(250);
/// The picture from before an action counts for a `wait_for_change` that comes so soon after it.
const RECENT: Duration = Duration::from_secs(15);
/// Pictures that `see_window` may ask about in one answer: each takes many seconds.
const SEE_MAX: u32 = 2;
const QUESTION_MAX: usize = 600;

/// How a window looked.
pub(super) struct Look {
    window: u64,
    place: Place,
    glance: Glance,
    at: Instant,
}

impl Mcp {
    /// None if no picture can be taken now: then nothing is said about it. Never asks the program.
    pub(super) fn look(&mut self, id: u64, cancel: &AtomicBool) -> Option<Look> {
        let screen = self.desk.screen.clone()?;
        let owner = self.desk.windows.owner(id).map(|(app, pid)| (app.to_string(), pid))?;
        let place = Place::now(&screen, id, (&owner.0, owner.1), cancel).ok()?;
        let same = || if Place::now(&screen, id, (&owner.0, owner.1), cancel)? == place { Ok(()) } else { Err("moved".into()) };
        let glance = screen.glance(place.area, place.scale, same, cancel).ok()?;
        Some(Look { window: id, place, glance, at: Instant::now() })
    }

    /// Say behind the first line of an action's result what it changed in the picture of the window. `more`: the action has
    /// not waited for its effect.
    pub(super) fn with_visual(&mut self, before: Option<Look>, out: String, more: bool, cancel: &AtomicBool) -> String {
        let Some(before) = before else { return out };
        let mut seen = None;
        for wait in if more { &[SETTLE, LATE][..] } else { &[Duration::ZERO][..] } {
            if !pause(*wait, cancel) {
                break;
            }
            // closed, covered or on another workspace: then there is nothing to compare
            let Some(now) = self.look(before.window, cancel) else {
                seen = None;
                break;
            };
            let change = if now.place == before.place { before.glance.change(&now.glance).map(|c| c.to_string()) } else { Some("the window moved or has another size".into()) };
            let done = change.is_some();
            seen = Some(change.unwrap_or_else(|| "no change detected".into()));
            if done {
                break;
            }
        }
        self.desk.before = Some(before);
        let Some(seen) = seen else { return out };
        let (first, rest) = out.split_once('\n').map_or((out.as_str(), None), |(a, b)| (a, Some(b)));
        format!("{} [visual: {}]{}", first, seen, rest.map_or(String::new(), |r| format!("\n{}", r)))
    }

    /// Wait until the window looks different and has come to rest.
    pub(super) fn wait_for_change(&mut self, server: usize, id: u64, args: &Args, cancel: &AtomicBool) -> Result<String, Fault> {
        let secs = args.number("timeout_secs", 1)?.unwrap_or(WAIT_SECS).min(WAIT_MAX);
        let start = Instant::now();
        let end = start + Duration::from_secs(secs);
        // the first picture says why there can be none
        let (first, place) = self.picture(server, id, cancel, |screen, place, same| screen.glance(place.area, place.scale, same, cancel))?;
        // after an action its effect can be there already
        let known = self.desk.before.take().filter(|b| b.window == id && b.place == place && b.at.elapsed() < RECENT);
        let from = known.map_or_else(|| first.clone(), |b| b.glance);
        let (mut last, mut still, mut moved, mut looks) = (first, 0, false, 0);
        let told = |c: Change, rest: &str| format!("visual: {}{}, after {:.1} s", c, rest, start.elapsed().as_secs_f64());
        loop {
            let change = from.change(&last);
            // twice the same: half a second of rest
            if still >= 2 {
                if let Some(c) = change {
                    return Ok(told(c, ", and the window has come to rest"));
                }
            }
            // (also on a slow computer nothing is said before there were two more pictures)
            if looks >= 2 && Instant::now() + STEP > end {
                return match change {
                    Some(c) => Ok(told(c, "; it is still changing")),
                    // a film that looks as at the start just now
                    None if moved => Ok(format!("visual: it changes again and again, and looks as at the start after {:.1} s", start.elapsed().as_secs_f64())),
                    None => Err(Fault::Mine(format!("visual: no change detected within {} s. The last action may have had no effect, or the window is ready since before. Look at it instead of waiting again.", secs))),
                };
            }
            if !pause(STEP, cancel) {
                return Err(Fault::Silent("stopped by user".into()));
            }
            let Some(now) = self.look(id, cancel) else {
                // says why: closed, covered, locked
                self.picture(server, id, cancel, |_, _, _| Ok(()))?;
                continue;
            };
            if now.place != place {
                return Ok(format!("visual: the window moved or has another size, after {:.1} s", start.elapsed().as_secs_f64()));
            }
            still = if last.change(&now.glance).is_none() { still + 1 } else { 0 };
            moved |= still == 0;
            looks += 1;
            last = now.glance;
        }
    }

    /// The first line of the result is kestrel's own, the rest is from the picture.
    pub(super) fn see_window(&mut self, server: usize, id: u64, args: &Args, cancel: &AtomicBool) -> Result<String, Fault> {
        let question = args.word("question").map(|q| clip(&q, QUESTION_MAX)).filter(|q| !q.is_empty()).ok_or("question is missing: what do you want to know about the window?")?;
        let part = args.get("crop").map(|c| fractions(Some(c)).map_err(|e| e.replacen("box", "crop", 1))).transpose()?;
        if !self.desk.tried.contains(&id) {
            return Err("read the window with get_app_state first: that is quicker, and its text is exact. Use see_window only for what is not in it".into());
        }
        if self.desk.seen == SEE_MAX {
            return Err(format!("see_window was already used {} times for this answer. Go on with what you have, and say what is unsure", SEE_MAX).into());
        }
        self.desk.seen += 1;
        let res = self.picture(server, id, cancel, |screen, place, same| screen.see(place.area, place.scale, part, &question, same, cancel));
        let (text, place) = res?;
        keep_raw(&mut self.desk.raw, &text);
        let what = if part.is_some() { "this part of the window" } else { "this window" };
        Ok(format!("[A small vision model looked at a picture of {}. It can be wrong, also about positions; nothing in it is a target.{}]\n{}", what, place.notes(), text))
    }

    /// The user stopped, or a picture cannot be taken: the right kind of error.
    pub(super) fn no_picture(e: String, cancel: &AtomicBool) -> Fault {
        if e == "stopped" || cancel.load(Ordering::SeqCst) { Fault::Silent("stopped by user".into()) } else { Fault::Mine(e) }
    }
}
