//! The conversation with Qwen in laptop mode: ask, run the tools it calls, check the answer, until it is done.

use super::edits::{Edits, CHECK_FAILED, RUN_A_CHECK};
use super::context::{compact_limit, drop_oldest, max_chars, note_to_self, notes_on_old, summarise, trim_msgs};
use super::consent::acts_on_window;
use super::gate::own_words;
use super::guard::{fresh_start, is_refusal, LoopGuard, LOOP_ENDED, NOTE_ASK, NO_NOTE};
use super::notice::Notice;
use super::old_output::{self, How};
use super::steps::{self, LOOK, WAIT};
use super::prompt::{chat_msgs, chat_tool_defs, tool_name, user_text};
use super::verify::{self, Did};
use super::{deep, Config, TurnEvent};
use crate::agent::Errors;
use crate::engine::{self, StreamEvent};
use crate::harness::{RouteDecision, Turn};
use crate::think::{about_code, LongChat, Think};
use crate::{compact, json, mcp, sanitize};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::Duration;

/// Fresh starts per turn when Qwen goes round in circles. After the last one it must answer.
const FRESH_MAX: u32 = 3;
/// Most reminders per turn after an empty reply.
const EMPTY_MAX: u32 = 2;
/// Tokens per reply after the thinking: a whole file of about 60 KB fits in one tool call.
const ANSWER_MAX: u64 = 18_432;
/// The longest wait for one reply.
const REPLY_SECS: u64 = 600;

/// Runs a tool call and returns the line for the UI and the result for Qwen. The flag: the next call acts on the same
/// window, so this one need not look yet at what changed.
pub(super) type Tools<'a> = dyn FnMut(&engine::ToolCall, bool, &AtomicBool) -> (String, String) + 'a;

const ROW_ENDED: &str = "Error: not run, because an earlier action of this message in the same window failed or was refused; the ones before that were done. Look at the window with get_app_state, then go on from there.";

/// True when an `optional` step failed only because the element/text was absent (not declined, refused, or stopped).
fn is_optional_miss(result: &str) -> bool {
    if !result.starts_with("Error") || result == super::laptop::DECLINED || is_refusal(result) {
        return false;
    }
    if ["Error: not done", "Error: the user declined", "Error: too many plans", "There is no window", "stopped by user"].iter().any(|s| result.contains(s)) {
        return false;
    }
    let low = result.to_lowercase();
    ["nothing in the window", "not found", "no line with", "no element", "could not find", "did not appear", "no match"].iter().any(|s| low.contains(s))
}

/// Are these two calls, one right after the other, about the same window?
fn in_a_row(a: &engine::ToolCall, b: &engine::ToolCall) -> bool {
    // Qwen sometimes sends the number as text
    let window = |c: &engine::ToolCall| {
        let args = json::parse(&c.arguments).ok().filter(|_| acts_on_window(&c.name) || [LOOK, WAIT, steps::NAME].contains(&c.name.as_str()) || c.name == mcp::WAIT_CHANGE)?;
        let id = args.get("window_id")?;
        id.as_u64().or_else(|| id.as_str()?.trim().parse().ok())
    };
    window(a).is_some_and(|w| window(b) == Some(w))
}

fn chat_request(cfg: &Config, think: Think, msgs: &[json::Val], tools: Option<&json::Val>, logprobs: bool) -> String {
    let budget = think.budget();
    let sampling = engine::chat_sampling(cfg.port, think != Think::Off);
    // no budget with off: the engine reads 0 as no limit
    engine::chat_body_msgs(&cfg.model, msgs, tools, ANSWER_MAX + budget, sampling, think.effort(), Some(budget).filter(|b| *b > 0), logprobs)
}

/// One prompt on its way to the answer: the messages so far and what was counted on the way.
struct ChatTurn<'a> {
    cfg: &'a Config,
    prompt: &'a str,
    think: Think,
    /// Tokens that start compacting.
    limit: usize,
    mcp: &'a [json::Val],
    mcp_tokens: usize,
    cancel: &'a AtomicBool,
    tx: &'a Sender<TurnEvent>,
    msgs: Vec<json::Val>,
    /// Where the current prompt is.
    turn_start: usize,
    /// Tokens the engine counted, for this many messages.
    counted: (usize, usize),
    may_compact: bool,
    guard: LoopGuard,
    /// Fresh starts so far, the messages up to the last news, and the last call.
    fresh: u32,
    good: usize,
    last_call: String,
    errors: Errors,
    /// The last message, if it was one call that failed.
    failed: Option<Failed>,
    /// The tools that Qwen was given.
    tool_names: Vec<String>,
    rewrites: u32,
    empty: u32,
    edits: Edits,
    did: Did,
    notice: Notice,
    /// After compacting, the lists of windows are gone from the chat: these windows have been read in full since. None: not
    /// compacted.
    read_since: Option<BTreeSet<String>>,
    /// Deterministic lifecycle hooks (Claude Code `hooks.json` + trusted `.modulator/pack.json`).
    hooks: super::hooks::Hooks,
}

/// A call that failed, and where the messages after it begin.
struct Failed {
    key: (String, String),
    result: String,
    end: usize,
    times: u32,
}

impl ChatTurn<'_> {
    /// Before a request: if the chat is too long, leave out old tool output, or compact it, or else leave out its
    /// oldest parts.
    fn make_room(&mut self) -> Result<(), String> {
        let uncounted = if self.counted.0 == 0 { self.mcp_tokens } else { 0 };
        let used = self.counted.0 + uncounted + compact::est_tokens(&self.msgs[self.counted.1..]);
        if used > self.limit && !self.leave_out(used)? {
            let before = compact::est_tokens(&self.msgs);
            let plan = if self.may_compact { compact::plan(&self.msgs, self.turn_start, self.limit) } else { None };
            match plan.map(|p| summarise(self.cfg, self.think, &self.msgs, self.mcp, &p, self.cancel, self.tx).map(|s| (p, s))) {
                Some(Ok((p, s))) => {
                    self.msgs = compact::rebuild(&self.msgs, self.turn_start, &p, &s);
                    self.turn_start = if p.cut > self.turn_start { 3 } else { self.turn_start - p.cut + 3 };
                }
                _ if self.cancel.load(Ordering::SeqCst) => return Err("stopped".into()),
                failed => {
                    self.may_compact &= failed.is_none();
                    let (max, target) = max_chars(self.cfg);
                    trim_msgs(&mut self.msgs, max, target);
                    self.turn_start = drop_oldest(&mut self.msgs, self.turn_start, max);
                }
            }
            if compact::est_tokens(&self.msgs) != before {
                self.counted = (0, 0); // the messages are others now
                self.read_since = Some(BTreeSet::new());
                self.failed = None;
                self.guard.reset(); // results are gone, so asking for them again is right
                if super::goal::round(self.cfg).is_some() {
                    // the checklist as it is now: the calls that changed it can be gone
                    self.msgs[self.turn_start] = engine::msg("user", &user_text(self.cfg, self.prompt));
                }
                self.good = self.msgs.len();
            }
        }
        Ok(())
    }

    /// Qwen goes round in circles, and more words in the same chat do not help: the chat goes back to the task, with a note
    /// that Qwen writes from what it had before the circle. False: it had its fresh starts.
    fn start_afresh(&mut self) -> Result<bool, String> {
        if self.fresh == FRESH_MAX {
            return Ok(false);
        }
        self.fresh += 1;
        let _ = self.tx.send(TurnEvent::Activity(format!("Qwen goes round in circles: fresh start {} of {} with a note of what is done", self.fresh, FRESH_MAX)));
        let ask = NOTE_ASK.replace("{}", &self.last_call);
        let note = match note_to_self(self.cfg, self.think, &self.msgs[..self.good], self.mcp, &ask, self.cancel) {
            Ok(note) => note,
            _ if self.cancel.load(Ordering::SeqCst) => return Err("stopped".into()),
            Err(_) => NO_NOTE.into(),
        };
        self.msgs.truncate(self.turn_start);
        self.msgs.push(engine::msg("user", &(user_text(self.cfg, self.prompt) + &fresh_start(self.fresh, FRESH_MAX, &note))));
        (self.good, self.counted, self.failed) = (self.msgs.len(), (0, 0), None);
        self.guard.reset();
        self.read_since = Some(BTreeSet::new());
        Ok(true)
    }

    /// Leave out old tool output, after Qwen has noted what matters in it. False: that frees too little.
    fn leave_out(&mut self, used: usize) -> Result<bool, String> {
        let how = old_output::how(std::env::var("KESTREL_DROP_OLD").ok().as_deref());
        let Some(old) = Some(how).filter(|h| *h != How::Off).and_then(|_| old_output::find(&self.msgs, self.turn_start, used, self.limit)) else { return Ok(false) };
        let ask = how == How::Notes && old.results() > 0;
        let notes = if ask { notes_on_old(self.cfg, self.think, &self.msgs, self.mcp, self.cancel, self.tx) } else { None };
        if self.cancel.load(Ordering::SeqCst) {
            return Err("stopped".into());
        }
        // files only for the user's own chat: it can read them
        let own = self.cfg.tools == super::ToolScope::Full && self.cfg.trial.is_none();
        let keep = |text: &str| own.then(|| crate::agent::keep_output(text)).flatten();
        old_output::leave_out(&mut self.msgs, &old, notes.as_deref(), &keep);
        let left = used.saturating_sub(old.tokens) + notes.map_or(0, |n| n.len() * 2 / 7);
        self.counted = (left, self.msgs.len());
        self.good = self.msgs.len();
        self.failed = None;
        self.read_since = Some(BTreeSet::new());
        self.guard.reset(); // asking for a result again is right
        let _ = self.tx.send(TurnEvent::Dropped { results: old.results(), tokens: used.saturating_sub(left) });
        Ok(true)
    }

    /// A reply without tool calls: the final answer, or None if Qwen was told what is wrong and has to go on.
    fn check_reply(&mut self, text: &str, last: bool, unread: &dyn Fn(&str) -> Vec<String>, tools: &mut Tools) -> Result<Option<String>, String> {
        let mut text = text.trim().to_string();
        if text.is_empty() {
            if self.cancel.load(Ordering::SeqCst) {
                return Err("stopped".into());
            }
            if self.empty == EMPTY_MAX || last || self.edits.gave_nothing() {
                return Err("Qwen's reply stayed empty. Ask again, or in other words".into());
            }
            self.empty += 1;
            let _ = self.tx.send(TurnEvent::Activity("empty reply; asking Qwen again".into()));
            self.msgs.push(engine::msg("user", "(kestrel: your reply was empty: call a tool or give the answer. Do not mention this remark.)"));
            return Ok(None);
        }
        let bad = unread(&text);
        let broken_call = text.ends_with("</tool_call>") || text.ends_with("</function>");
        if (broken_call || !bad.is_empty()) && self.rewrites < 2 && !last {
            self.rewrites += 1;
            let _ = self.tx.send(TurnEvent::Retract);
            self.msgs.push(engine::msg("assistant", &text));
            if broken_call {
                let _ = self.tx.send(TurnEvent::Activity("a tool call came as text ✗".into()));
                self.msgs.push(engine::msg("user", "(kestrel: your last tool call was written as text and did not run. Call one of the tools you were given, or answer.)"));
                return Ok(None);
            }
            let _ = self.tx.send(TurnEvent::Activity(format!("checking sources: {} not opened yet", bad.len())));
            self.msgs.push(engine::msg("user", &format!(
                "(kestrel: your answer was not shown, because it cites pages you never opened:\n{}\nA search result is not a source, and curl does not count. Use the open tool on the ones \
                 that matter and check what they say. Then write the complete answer again, citing only pages you opened. Leave out claims that no \
                 opened page supports. Other useful links may stand at the very end under the heading \"Not read:\", without claims about their \
                 content. Do not mention this check.)",
                bad.join("\n")
            )));
            return Ok(None);
        }
        if !bad.is_empty() {
            let note = format!("\n\n{}\n{}", crate::cite::CAREFUL, bad.iter().map(|u| format!("- {}\n", u)).collect::<String>());
            let _ = self.tx.send(TurnEvent::Token(note.clone()));
            text.push_str(note.trim_end());
        }
        if !last && !self.cancel.load(Ordering::SeqCst) {
            match self.own_check(&text, tools) {
                Some(true) => return Ok(Some(text)),
                Some(false) => return Ok(None),
                None => {}
            }
        }
        if !last && !self.cancel.load(Ordering::SeqCst) && self.edits.ask(&text) {
            let _ = self.tx.send(TurnEvent::Retract);
            let _ = self.tx.send(TurnEvent::Activity("code changed without a check; asking Qwen to run one".into()));
            self.msgs.push(engine::msg("assistant", &text));
            self.msgs.push(engine::msg("user", RUN_A_CHECK));
            return Ok(None);
        }
        if !last && !self.cancel.load(Ordering::SeqCst) && self.edits.ask_to_look(&text) {
            let _ = self.tx.send(TurnEvent::Retract);
            let _ = self.tx.send(TurnEvent::Activity("nobody has looked at the page yet; asking Qwen to do it".into()));
            self.msgs.push(engine::msg("assistant", &text));
            self.msgs.push(engine::msg("user", super::edits::LOOK_AT_IT));
            return Ok(None);
        }
        if !last && !self.cancel.load(Ordering::SeqCst) && self.cfg.sure.is_none() && self.hooks.has_stop_hooks() && !super::lock(&super::consent::WEB_SEEN).code_of_strangers() {
            match self.hooks.run_stop(&text, self.cancel) {
                super::hooks::Outcome::Block { reason } => {
                    let _ = self.tx.send(TurnEvent::Retract);
                    let _ = self.tx.send(TurnEvent::Activity(format!("Stop hook blocked finish ({}/{})", self.hooks.stop_retries, super::hooks::STOP_MAX_RETRIES)));
                    self.msgs.push(engine::msg("assistant", &text));
                    self.msgs.push(engine::msg("user", &format!("(kestrel: a Stop gate blocked completion:\n{}\nFix the issue and verify before giving your final answer.)", reason)));
                    return Ok(None);
                }
                super::hooks::Outcome::Allow { note: Some(n) } => {
                    let _ = self.tx.send(TurnEvent::Note(n));
                }
                super::hooks::Outcome::Allow { note: None } => {}
            }
        }
        Ok(Some(text))
    }

    /// Changed code that was not run: kestrel runs the project's usual check. Some(true): it passed, so the answer stands.
    /// Some(false): it failed, and Qwen has to go on. None: there is no such check, or it said nothing.
    fn own_check(&mut self, answer: &str, tools: &mut Tools) -> Option<bool> {
        // a check runs what is in the project. That can be a stranger's code, or code that a stranger's text asked for
        // (in /sure the user's tests decide, in a copy)
        if self.cfg.sure.is_some() || super::lock(&super::consent::WEB_SEEN).code_of_strangers() {
            return None;
        }
        let top = self.cfg.work_dir();
        let agent = crate::agent::Agent::new(top.clone());
        let command = self.edits.own_check(|p| agent.path(p), &top)?;
        let c = engine::ToolCall { id: format!("check{}", self.msgs.len()), name: "bash".into(), arguments: json::Val::Obj([("command".to_string(), json::Val::Str(command))].into()).to_json() };
        let _ = self.tx.send(TurnEvent::Activity(super::OWN_CHECK.into()));
        let result = self.run_call(&c, false, tools);
        if self.cancel.load(Ordering::SeqCst) || !super::own_check::says_something(&result) {
            return None;
        }
        if !result.starts_with("Error") {
            return Some(true);
        }
        let _ = self.tx.send(TurnEvent::Retract);
        self.msgs.push(crate::web::assistant_calls_msg(answer, std::slice::from_ref(&c)));
        self.msgs.push(crate::web::tool_result_msg(&c, &result));
        self.msgs.push(engine::msg("user", CHECK_FAILED));
        self.did.note(&c, &result);
        self.edits.keep(answer);
        Some(false)
    }

    /// Run the calls of one message. Each gets exactly one result, also those that are not run.
    fn run_calls(&mut self, calls: &[engine::ToolCall], tools: &mut Tools) -> Result<(), String> {
        let results = self.run_row(calls, tools)?;
        for (c, result) in calls.iter().zip(&results) {
            self.did.note(c, result);
            self.msgs.push(crate::web::tool_result_msg(c, result));
        }
        let news = self.guard.end_message();
        if self.errors == Errors::Rewrite {
            self.fold_repeat(calls, &results);
        }
        if news {
            self.good = self.msgs.len();
        }
        Ok(())
    }

    /// KESTREL_ERRORS=rewrite: a failed call that comes again right after itself leaves the chat, and one sentence says so.
    /// The first one stays with its result. Only what the engine has not read as part of a request changes, so nothing is
    /// read twice, and what a tool returned stays in the result of a tool.
    fn fold_repeat(&mut self, calls: &[engine::ToolCall], results: &[String]) {
        let before = self.failed.take();
        let ([c], [result]) = (calls, results) else { return };
        if !result.starts_with("Error") {
            return;
        }
        let key = LoopGuard::key(c);
        // where the message with this call is
        let at = self.msgs.len() - 2;
        let again = before.filter(|f| f.key == key && (f.result == *result || is_refusal(result)) && at == f.end + if f.times > 1 { 2 } else { 0 });
        let Some(mut f) = again else {
            self.failed = Some(Failed { key, result: result.clone(), end: self.msgs.len(), times: 1 });
            return;
        };
        f.times += 1;
        let told = result.strip_prefix("Error: ").filter(|_| is_refusal(result)).unwrap_or("Do not make it again: use what its error says, or take another way.");
        self.msgs.truncate(f.end);
        self.msgs.push(engine::msg("assistant", &format!("I made the same call of {} again.", sanitize::clean(&c.name))));
        self.msgs.push(engine::msg("user", &format!("(kestrel: that call has now been made {} times and failed in the same way each time; its error is above. {})", f.times, told)));
        self.counted.1 = self.counted.1.min(self.msgs.len());
        self.failed = Some(f);
    }

    /// A tool that does not exist: the names of those that do.
    fn no_such_tool(&self, name: &str) -> String {
        let names: Vec<&str> = self.tool_names.iter().map(String::as_str).collect();
        let near = crate::agent::close_names(name, &names);
        let near = if near.is_empty() { String::new() } else { format!(" Nearest: {}.", near.join(", ")) };
        format!("Error: there is no tool with this name.{} Your tools: {}.", near, names.join(", "))
    }

    /// Run calls one after the other and return their results.
    fn run_row(&mut self, calls: &[engine::ToolCall], tools: &mut Tools) -> Result<Vec<String>, String> {
        let mut results = Vec::new();
        let mut failed = false; // in this row of calls about one window
        for (i, c) in calls.iter().enumerate() {
            if self.cancel.load(Ordering::SeqCst) {
                return Err("stopped".into());
            }
            let next = calls.get(i + 1).filter(|next| in_a_row(c, next));
            // before a look or a wait, an action reports by itself
            let more = acts_on_window(&c.name) && next.is_some_and(|next| acts_on_window(&next.name));
            if failed && c.name != LOOK {
                // the later steps were meant for a window in which the earlier ones had worked
                let _ = self.tx.send(TurnEvent::Activity(format!("⚙ {}: not run, an earlier step failed ✗", sanitize::clean(&c.name))));
                results.push(ROW_ENDED.into());
            } else {
                let result = if c.name == steps::NAME { self.run_steps(c, tools)? } else { self.run_call(c, more, tools) };
                failed |= result.starts_with("Error");
                results.push(result);
            }
            failed &= next.is_some();
        }
        Ok(results)
    }

    /// A list of steps (supports `optional`, `wait_for_user`, shallow `expect`, and automatic blockade pause/resume).
    fn run_steps(&mut self, c: &engine::ToolCall, tools: &mut Tools) -> Result<String, String> {
        let list = match steps::parse(c) {
            Ok(list) => list,
            Err(why) => {
                let _ = self.tx.send(TurnEvent::Activity("⚙ steps ✗".into()));
                return Ok(why);
            }
        };
        let (label, no) = tools(c, false, self.cancel);
        if !label.is_empty() {
            let _ = self.tx.send(TurnEvent::Activity(label));
        }
        if no.starts_with("Error") {
            return Ok(no);
        }
        let mut paused_once = false;
        let (results, bad_call) = self.run_step_list(&list, tools, &mut paused_once)?;
        let lines: Vec<String> = results.iter().enumerate().map(|(i, r)| format!("{}. {}", i + 1, r)).collect();
        let Some(bad) = results.iter().position(|r| r.starts_with("Error")) else { return Ok(lines.join("\n")) };
        let left = results.iter().filter(|r| *r == ROW_ENDED).count();
        let bad_name = bad_call.as_ref().map_or("step", |c| c.name.as_str());
        let what = bad_call.as_ref().and_then(|c| json::parse(&c.arguments).ok()).and_then(|a| ["target", "text", "key"].iter().find_map(|k| Some(format!(" {}", a.get(k)?.to_json()))));
        let what: String = sanitize::clean(&what.unwrap_or_default()).chars().take(80).collect();
        let mut out = format!("Error in step {} of {} ({}{}): {} done before it, {} not run.\n{}", bad + 1, list.len(), bad_name, what, bad, left, lines.join("\n"));
        // so that Qwen need not ask in a message of its own what the window shows now
        if results.last().is_some_and(|r| r.starts_with("Error")) {
            if let Some(bc) = bad_call.as_ref() {
                if let Some(now) = self.look_after(bc, &results[bad], tools) {
                    out += &format!("\nThe window now:\n{}", now);
                }
            }
        }
        Ok(out)
    }

    /// Execute a parsed list of `Step`s sequentially, returning each step's result and the first failing `ToolCall` if any.
    fn run_step_list(&mut self, list: &[steps::Step], tools: &mut Tools, paused_once: &mut bool) -> Result<(Vec<String>, Option<engine::ToolCall>), String> {
        let mut results = Vec::new();
        let mut failed = false;
        let mut bad_call = None;
        let mut screen_checked = false;
        for (i, s) in list.iter().enumerate() {
            if self.cancel.load(Ordering::SeqCst) {
                return Err("stopped".into());
            }
            match s {
                steps::Step::Call { call: c, optional } => {
                    let next_call = list.get(i + 1).and_then(|n| match n {
                        steps::Step::Call { call, .. } => Some(call),
                        _ => None,
                    });
                    let next = next_call.filter(|next| in_a_row(c, next));
                    let more = acts_on_window(&c.name) && next.is_some_and(|next| acts_on_window(&next.name));
                    if failed && c.name != LOOK {
                        let _ = self.tx.send(TurnEvent::Activity(format!("⚙ {}: not run, an earlier step failed ✗", sanitize::clean(&c.name))));
                        results.push(ROW_ENDED.into());
                    } else {
                        // On a batched multi-action sequence where the screen was not read yet, check once for a
                        // human-only gate (CAPTCHA/2FA) before clicking anything.
                        if !screen_checked && acts_on_window(&c.name) && more && !*paused_once && !self.cancel.load(Ordering::SeqCst) {
                            if let Some(window) = json::parse(&c.arguments).ok().and_then(|a| a.get("window_id").cloned()) {
                                let look = engine::ToolCall { id: "gate-precheck".into(), name: LOOK.into(), arguments: format!(r#"{{"window_id":{},"full":true}}"#, window.to_json()) };
                                let (_, snap) = self.run_tool(&look, false, tools);
                                screen_checked = true;
                                if !snap.starts_with("Error") {
                                    if let Some(reason) = super::blockade::detect(&snap) {
                                        *paused_once = true;
                                        if let Err(err) = self.pause_and_recheck(reason, &c.arguments, None, tools)? {
                                            results.push(err);
                                            failed = true;
                                            if bad_call.is_none() {
                                                bad_call = Some(c.clone());
                                            }
                                            failed &= i + 1 < list.len();
                                            continue;
                                        }
                                    }
                                }
                            }
                        }
                        let mut result = self.run_call(c, more, tools);
                        if c.name == LOOK || !more {
                            screen_checked = true;
                        }
                        if *optional && is_optional_miss(&result) {
                            let _ = self.tx.send(TurnEvent::Activity(format!("⚙ {}: skipped (optional, not present)", sanitize::clean(&c.name))));
                            result = format!("skipped (optional, not present): {}", sanitize::clean(&c.name));
                        } else if !*paused_once && !self.cancel.load(Ordering::SeqCst) {
                            if let Some(reason) = super::blockade::detect(&result) {
                                *paused_once = true;
                                match self.pause_and_recheck(reason, &c.arguments, None, tools)? {
                                    Ok(_) if !result.starts_with("Error") => {
                                        result.push_str(&format!("\n[kestrel: paused for {}, user finished and gate cleared]", reason));
                                    }
                                    Ok(_) => {
                                        result = format!("paused for {}, user finished and gate cleared; retry the step if still needed", reason);
                                    }
                                    Err(err) => {
                                        result = err;
                                        failed = true;
                                        if bad_call.is_none() {
                                            bad_call = Some(c.clone());
                                        }
                                    }
                                }
                            } else if result.starts_with("Error") {
                                failed = true;
                                if bad_call.is_none() {
                                    bad_call = Some(c.clone());
                                }
                            }
                        } else if result.starts_with("Error") {
                            failed = true;
                            if bad_call.is_none() {
                                bad_call = Some(c.clone());
                            }
                        }
                        results.push(result);
                    }
                    failed &= i + 1 < list.len();
                }
                steps::Step::WaitUser { window, reason, until } => {
                    if failed {
                        let _ = self.tx.send(TurnEvent::Activity("⚙ wait_for_user: not run, an earlier step failed ✗".into()));
                        results.push(ROW_ENDED.into());
                    } else {
                        let args = format!(r#"{{"window_id":{}}}"#, window.to_json());
                        match self.pause_and_recheck(reason, &args, until.as_deref(), tools)? {
                            Ok(_) => results.push(format!("resumed after user finished ({})", sanitize::clean(reason))),
                            Err(err) => {
                                failed = true;
                                if bad_call.is_none() {
                                    bad_call = Some(engine::ToolCall { id: String::new(), name: steps::WAIT_USER.into(), arguments: args });
                                }
                                results.push(err);
                            }
                        }
                    }
                    failed &= i + 1 < list.len();
                }
                steps::Step::Expect { window, timeout_secs, cases, otherwise } => {
                    if failed {
                        let _ = self.tx.send(TurnEvent::Activity("⚙ expect: not run, an earlier step failed ✗".into()));
                        results.push(ROW_ENDED.into());
                    } else {
                        match self.run_expect(window, *timeout_secs, cases, otherwise, tools, paused_once)? {
                            Ok(txt) => results.push(txt),
                            Err((err, bc)) => {
                                failed = true;
                                if bad_call.is_none() {
                                    bad_call = bc;
                                }
                                results.push(err);
                            }
                        }
                    }
                    failed &= i + 1 < list.len();
                }
            }
        }
        Ok((results, bad_call))
    }

    /// Pause for the user to handle a human-only gate in the visible browser, then verify the gate cleared on resume.
    fn pause_and_recheck(&mut self, reason: &str, args: &str, until: Option<&str>, tools: &mut Tools) -> Result<Result<String, String>, String> {
        let prompt = super::blockade::handoff_prompt(reason, None, until);
        let _ = self.tx.send(TurnEvent::Activity(format!("⏸ Waiting for you: {}", sanitize::clean(reason))));
        if !super::consent::confirmed(self.tx, prompt, self.cancel) {
            if self.cancel.load(Ordering::SeqCst) {
                return Err("stopped".into());
            }
            return Ok(Err(super::laptop::DECLINED.into()));
        }
        let Some(window) = json::parse(args).ok().and_then(|a| a.get("window_id").cloned()) else {
            return Ok(Ok(String::new()));
        };
        let look = engine::ToolCall { id: "resume-check".into(), name: LOOK.into(), arguments: format!(r#"{{"window_id":{},"full":true}}"#, window.to_json()) };
        let (label, fresh) = self.run_tool(&look, false, tools);
        if !label.is_empty() {
            let _ = self.tx.send(TurnEvent::Activity(label));
        }
        if fresh.starts_with("Error") {
            return Ok(Err(format!("Error: could not verify the window after resuming: {}", fresh)));
        }
        if let Some(still) = super::blockade::detect(&fresh) {
            return Ok(Err(format!("Error: {} still appears after resuming; stopping so nothing clicks the wrong thing.\nThe window now:\n{}", still, fresh)));
        }
        if let Some(want) = until.filter(|u| !u.trim().is_empty()) {
            if !fresh.to_lowercase().contains(&want.trim().to_lowercase()) {
                return Ok(Err(format!("Error: expected \"{}\" after resuming, but it is not visible yet.\nThe window now:\n{}", sanitize::clean(want), fresh)));
            }
        }
        Ok(Ok(fresh))
    }

    /// Poll a window against up to 4 shallow `expect` cases (or run `else` on timeout). Zero LLM pause when a branch matches.
    fn run_expect(
        &mut self,
        window: &json::Val,
        timeout_secs: u64,
        cases: &[steps::ExpectCase],
        otherwise: &[steps::Step],
        tools: &mut Tools,
        paused_once: &mut bool,
    ) -> Result<Result<String, (String, Option<engine::ToolCall>)>, String> {
        let look_args = format!(r#"{{"window_id":{},"full":true}}"#, window.to_json());
        let look = engine::ToolCall { id: "expect-poll".into(), name: LOOK.into(), arguments: look_args.clone() };
        let deadline = std::time::Instant::now() + Duration::from_secs(timeout_secs);
        let mut last = String::new();
        let matched = loop {
            if self.cancel.load(Ordering::SeqCst) {
                return Err("stopped".into());
            }
            let (_label, text) = self.run_tool(&look, false, tools);
            if !text.starts_with("Error") {
                if !*paused_once {
                    if let Some(reason) = super::blockade::detect(&text) {
                        *paused_once = true;
                        match self.pause_and_recheck(reason, &look_args, None, tools)? {
                            Ok(fresh) => last = fresh,
                            Err(err) => return Ok(Err((err, Some(look)))),
                        }
                    } else {
                        last = text;
                    }
                } else {
                    last = text;
                }
                let low = last.to_lowercase();
                if let Some((ci, case)) = cases.iter().enumerate().find(|(_, c)| c.when.iter().any(|w| low.contains(&w.to_lowercase()))) {
                    break Some((ci, case));
                }
            }
            if std::time::Instant::now() >= deadline {
                break None;
            }
            std::thread::sleep(Duration::from_millis(400));
        };
        let (branch_name, sub): (String, &[steps::Step]) = match matched {
            Some((ci, case)) => (format!("expect matched case {} ({})", ci + 1, case.when.join(" | ")), &case.then),
            None if !otherwise.is_empty() => ("expect ran else branch (no case matched)".into(), otherwise),
            None => {
                let err = format!(
                    "Error: none of the expected states appeared within {} s.\nThe window now:\n{}",
                    timeout_secs,
                    if last.is_empty() { "(empty)".to_string() } else { last }
                );
                return Ok(Err((err, Some(look))));
            }
        };
        let _ = self.tx.send(TurnEvent::Activity(format!("⚙ {}", sanitize::clean(&branch_name))));
        let (sub_res, sub_bad) = self.run_step_list(sub, tools, paused_once)?;
        let summary = format!("{}\n{}", branch_name, sub_res.iter().enumerate().map(|(i, r)| format!("  {}. {}", i + 1, r)).collect::<Vec<_>>().join("\n"));
        if sub_res.iter().any(|r| r.starts_with("Error")) {
            Ok(Err((format!("Error: {}", summary), sub_bad)))
        } else {
            Ok(Ok(summary))
        }
    }

    /// What the window shows after a step failed, as short as possible. None: Qwen knows it already, or the step was
    /// refused and nothing was done.
    fn look_after(&mut self, step: &engine::ToolCall, error: &str, tools: &mut Tools) -> Option<String> {
        let refused = error == super::laptop::DECLINED || is_refusal(error) || ["Error: not done", "Error: the user declined", "Error: too many plans"].iter().any(|s| error.starts_with(s));
        let blind = error.contains(mcp::HINT);
        let told = error.contains("What changed so far: ") && !blind;
        // no such window, no answer from the program, or it was a reading that failed
        let gone = ["There is no window", "no answer within", "stopped by user"].iter().any(|s| error.contains(s)) || step.name == LOOK;
        if refused || told || gone || self.cancel.load(Ordering::SeqCst) {
            return None;
        }
        let window = json::parse(&step.arguments).ok()?.get("window_id")?.to_json();
        let mut look = |name: &str, more: &str| {
            let c = engine::ToolCall { id: step.id.clone(), name: name.into(), arguments: format!("{{{}\"window_id\":{}}}", more, window) };
            let (label, out) = self.run_tool(&c, false, tools);
            let _ = self.tx.send(TurnEvent::Activity(label));
            out
        };
        let now = if blind { String::new() } else { look(LOOK, &format!("\"{}\":true,\"full\":true,", mcp::BRIEF)) };
        if blind || now.contains(mcp::HINT) {
            return Some(look(mcp::READ_OCR, "")).filter(|o| !o.starts_with("Error"));
        }
        Some(now).filter(|n| !n.starts_with("Error"))
    }

    /// Run it. A window that is read again gives only what is different, and that is of no use when the list from before is
    /// gone from the chat.
    fn run_tool(&mut self, c: &engine::ToolCall, more: bool, tools: &mut Tools) -> (String, String) {
        let Some((window, args)) = self.read_since.as_ref().filter(|_| c.name == LOOK).and_then(|read| {
            let json::Val::Obj(mut args) = json::parse(&c.arguments).ok()? else { return None };
            let window = args.get("window_id")?.to_json().trim_matches('"').to_string();
            // a part of the window is always shown as it is
            let part = args.contains_key("find") || args.contains_key("offset");
            (!part && !read.contains(&window)).then(|| {
                args.insert("full".into(), json::Val::Bool(true));
                (window, json::Val::Obj(args).to_json())
            })
        }) else {
            return tools(c, more, self.cancel);
        };
        let brief = args.contains(mcp::BRIEF);
        let out = tools(&engine::ToolCall { arguments: args, ..c.clone() }, more, self.cancel);
        if let Some(read) = self.read_since.as_mut().filter(|_| !brief && !out.1.starts_with("Error")) {
            read.insert(window);
        }
        out
    }

    /// Run one call, unless it is a repetition or arrived incomplete, and return its result.
    fn run_call(&mut self, c: &engine::ToolCall, more: bool, tools: &mut Tools) -> String {
        self.last_call = sanitize::clean(&format!("{} {}", c.name, c.arguments)).chars().take(200).collect();
        let (label, result) = if let Some(no) = super::goal::refused(self.cfg, c) {
            no
        } else if self.guard.blocks(c) {
            let args: String = sanitize::clean(&c.arguments).split_whitespace().collect::<Vec<_>>().join(" ").chars().take(60).collect();
            (format!("↻ {} {}: the same result {} times, not run again ✗", sanitize::clean(&c.name), args, self.guard.limit(c)), self.guard.refuse(c))
        } else if c.arguments.trim().is_empty() || json::parse(&c.arguments).is_ok() {
            let pre = if !super::lock(&super::consent::WEB_SEEN).code_of_strangers() {
                self.hooks.run_tool(super::hooks::Event::PreToolUse, c, None, self.cancel)
            } else {
                super::hooks::Outcome::Allow { note: None }
            };
            if let super::hooks::Outcome::Block { reason } = pre {
                (format!("⛔ {}: blocked by hook ✗", sanitize::clean(&c.name)), format!("Error: {}", reason))
            } else {
                let mut out = self.run_tool(c, more, tools);
                if out.1.starts_with("Error: unknown tool") && self.errors != Errors::Short && !self.tool_names.contains(&c.name) {
                    out.1 = self.no_such_tool(&c.name);
                }
                if !super::lock(&super::consent::WEB_SEEN).code_of_strangers() {
                    match self.hooks.run_tool(super::hooks::Event::PostToolUse, c, Some(&out.1), self.cancel) {
                        super::hooks::Outcome::Allow { note: Some(n) } => out.1.push_str(&format!("\n[hook: {}]", n)),
                        super::hooks::Outcome::Block { reason } => out.1 = format!("Error: {}", reason),
                        super::hooks::Outcome::Allow { note: None } => {}
                    }
                }
                if more && !out.1.starts_with("Error") {
                    self.guard.note_step(c);
                } else {
                    self.guard.note(c, &out.1);
                }
                out
            }
        } else {
            let why = "Error: your reply reached its length limit, so this call arrived incomplete and was not run. Send less at once: for a long file, write the first part, then add the rest in further calls.";
            (format!("{}: the reply was cut off ✗", crate::sanitize::clean(&c.name)), why.into())
        };
        self.edits.note(c, &result);
        self.notice.note(c, &result);
        super::goal::note(self.cfg, c, &result);
        let _ = self.tx.send(TurnEvent::Activity(label));
        result
    }
}

/// Chat mode: Qwen answers directly and calls tools itself, for as many steps as it needs: Esc or the loop guard ends it. `mcp`: definitions of the
/// tools from MCP servers. `first`: calls that kestrel makes itself before Qwen is asked, because Qwen would begin with them.
#[allow(clippy::too_many_arguments)]
pub(super) fn run_chat(
    cfg: &Config,
    prompt: &str,
    history: &[Turn],
    cancel: &AtomicBool,
    tx: &Sender<TurnEvent>,
    tools: &mut Tools,
    unread: &dyn Fn(&str) -> Vec<String>,
    mcp: &[json::Val],
    first: &[engine::ToolCall],
) -> Result<(RouteDecision, String), String> {
    let mut msgs = chat_msgs(cfg, history);
    let turn_start = msgs.len(); // where the current prompt is
    msgs.push(engine::msg("user", &user_text(cfg, prompt)));
    let defs = chat_tool_defs(cfg, mcp);
    let mcp_tokens = compact::est_tokens(mcp); // can be many, and the engine has not counted them at first
    let wanted = super::goal::wanted(cfg, prompt);
    let (think, long_chat) = cfg.think.choose(&wanted, history, deep(cfg), cfg.abliterated && cfg.chat);
    let _ = match long_chat {
        Some(LongChat::Kept) => tx.send(TurnEvent::Activity(format!("thinking stays {}: a change makes Qwen read this long chat again; /think high raises it", think.name()))),
        Some(LongChat::ReadAgain) => tx.send(TurnEvent::Activity(format!("thinking: {}; Qwen reads this long chat again for it, once", think.name()))),
        None if cfg.think == Think::Auto && think != Think::Low => tx.send(TurnEvent::Log(format!("thinking: {}", think.name()))),
        None => Ok(()),
    };
    let limit = compact_limit(cfg);
    let errors = Errors::wanted();
    let may_check = verify::may_check(cfg, history);
    let (used, written) = (std::cell::Cell::new(0), std::cell::Cell::new(0));
    let mut forward = |ev: StreamEvent| {
        if let StreamEvent::Done { prompt_tokens: p, completion_tokens: c, .. } = &ev {
            used.set(if *p > 0 { (p + c) as usize } else { 0 });
            written.set(*c);
        }
        let _ = tx.send(match ev {
            StreamEvent::Thinking(t) => TurnEvent::Thinking(t),
            StreamEvent::Token(t) => TurnEvent::Token(t),
            StreamEvent::Done { prompt_tokens, completion_tokens, secs } => TurnEvent::Usage { prompt_tokens, completion_tokens, secs },
        });
    };
    let mut turn = ChatTurn {
        cfg,
        prompt,
        think,
        limit,
        mcp,
        mcp_tokens,
        cancel,
        tx,
        msgs,
        turn_start,
        counted: (0, 0),
        may_compact: true,
        guard: LoopGuard::new(errors != Errors::Short),
        fresh: 0,
        good: turn_start + 1,
        last_call: String::new(),
        errors,
        failed: None,
        tool_names: defs.iter().flat_map(|d| d.as_arr().unwrap_or(&[])).map(|d| tool_name(d).to_string()).collect(),
        rewrites: 0,
        empty: 0,
        edits: Edits::new(&wanted),
        did: Did::default(),
        notice: Notice::default(),
        read_since: None,
        hooks: if cfg.tools == super::ToolScope::Full && cfg.trial.is_none() { super::hooks::Hooks::load(&cfg.work_dir()) } else { super::hooks::Hooks::default() },
    };
    for n in std::mem::take(&mut turn.hooks.notices) {
        let _ = tx.send(TurnEvent::Note(n));
    }
    if !first.is_empty() {
        turn.msgs.push(crate::web::assistant_calls_msg("", first));
        turn.run_calls(first, tools)?;
    }
    let mut qwen = Asking { defs: defs.as_ref(), forward: &mut forward, used: &used, written: &written };
    let check = may_check.then_some(prompt);
    let text = ask_until_done(&mut turn, &mut qwen, tools, unread, check).or_else(|e| turn.edits.first_answer(tx).ok_or(e));
    turn.notice.finish(cfg, text.is_ok());
    let text = text?;
    let dec = RouteDecision { route: "chat".into(), profile: "plain".into(), query: String::new(), needs_research: "none".into(), reason: "chat".into() };
    Ok((dec, text))
}

/// What every request of a turn needs.
struct Asking<'a> {
    defs: Option<&'a json::Val>,
    forward: &'a mut dyn FnMut(StreamEvent),
    /// Tokens of the last request, and those of its reply.
    used: &'a std::cell::Cell<usize>,
    written: &'a std::cell::Cell<u64>,
}

/// Requests and tool steps until Qwen's answer passes the checks. `check`: the prompt, if the answer may get a second look.
fn ask_until_done(
    turn: &mut ChatTurn,
    qwen: &mut Asking,
    tools: &mut Tools,
    unread: &dyn Fn(&str) -> Vec<String>,
    check: Option<&str>,
) -> Result<String, String> {
    let (cfg, cancel, think) = (turn.cfg, turn.cancel, turn.think);
    loop {
        let last = turn.guard.ended() && !turn.start_afresh()?;
        if last {
            let _ = turn.tx.send(TurnEvent::Activity("Qwen kept repeating itself: no more tools, asking for the answer".into()));
            turn.msgs.push(engine::msg("user", LOOP_ENDED));
        }
        turn.make_room()?;
        // they cost speed (about a tenth), so only where they can decide something
        let code = verify::skips_code() && (turn.did.code || about_code(own_words(cfg, turn.prompt)));
        let logprobs = check.is_some() && think == Think::Normal && !turn.did.web && !last && !code;
        let defs = if last { None } else { qwen.defs };
        let body = |logprobs: bool| chat_request(cfg, think, &turn.msgs, defs, logprobs);
        let reply = engine::chat_stream_within(cfg.port, &body, logprobs, Duration::from_secs(REPLY_SECS), cancel, qwen.forward)
            .map_err(|e| if e == "timed out" { format!("Qwen reply timed out after {}s", REPLY_SECS) } else { e })?;
        let (text, calls) = (reply.answer, reply.calls);
        if calls.is_empty() {
            let Some(text) = turn.check_reply(&text, last, unread, tools)? else { continue };
            let whole = turn.rewrites == 0 && !last && qwen.written.get() < ANSWER_MAX + think.budget();
            let Some(prompt) = check.filter(|_| whole) else { return Ok(text) };
            let unsure = reply.confidence.is_some_and(|c| c.low_confidence());
            return Ok(verify::checked(&verify::Case { cfg, prompt, draft: &text, did: &turn.did, cancel, tx: turn.tx }, think, unsure));
        }
        if last {
            return Err("Qwen kept calling tools without answering".into());
        }
        turn.msgs.push(crate::web::assistant_calls_msg(&text, &calls));
        turn.counted = if qwen.used.get() > 0 { (qwen.used.get(), turn.msgs.len()) } else { (0, 0) };
        turn.run_calls(&calls, tools)?;
        if cancel.load(Ordering::SeqCst) {
            return Err("stopped".into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::super::execute_turn;
    use super::*;
    use crate::engine::testutil::{mock_server, mock_server_log, sse_delta};
    use std::sync::mpsc;

    #[test]
    fn a_loop_ends_the_tools_and_asks_for_the_answer() {
        let note = "Parts of the task: a not started. Next step: write b instead.";
        // three fresh starts, and each ends in the same circle
        let round = |end: &str| (0..7).map(|_| tool("read", r#"{"path":"a"}"#, 0)).chain([done(end, 0)]).collect::<Vec<_>>();
        let (port, log) = mock_server_log([round(note), round(note), round(note), round("Not solved.")].concat());
        let cfg = Config { port, model: "m".into(), chat: true, ..Default::default() };
        let (tx, rx) = mpsc::channel();
        let mut ran = 0;
        let res = run_chat(&cfg, "q", &[], &AtomicBool::new(false), &tx, &mut |_, _, _| {
            ran += 1;
            ("ran".into(), "1 x".into())
        }, &|_| Vec::new(), &[], &[]);
        drop(tx);
        let log = log.lock().unwrap().clone();
        assert_eq!((res.unwrap().1.as_str(), ran, log.len()), ("Not solved.", 12, 32));
        let told: Vec<String> = rx.into_iter().filter_map(|e| if let TurnEvent::Activity(a) = e { Some(a) } else { None }).collect();
        assert_eq!((told.iter().filter(|a| a.contains("fresh start")).count(), told.iter().filter(|a| a.contains("kept repeating itself")).count()), (3, 1));
        assert!(!log[30].contains("Answer now with what the results") && log[31].contains("Answer now with what the results"));
    }

    #[test]
    fn a_fresh_start_leaves_the_circle_behind_and_goes_on() {
        let search = |i: usize| tool("bash", &format!(r#"{{"command":"grep top -B{}"}}"#, i), 0);
        let mut replies = vec![tool("read", r#"{"path":"facts"}"#, 0)];
        replies.extend((0..21).map(search));
        replies.extend([done("Parts of the task: one done, two not started. Next step: edit b.", 0), tool("edit", r#"{"path":"b"}"#, 0), done("Both are done.", 0)]);
        let (port, log) = mock_server_log(replies);
        let cfg = Config { port, model: "m".into(), chat: true, ..Default::default() };
        let (tx, _rx) = mpsc::channel();
        let past = [Turn { user: "before".into(), assistant: "earlier answer".into() }];
        let res = run_chat(&cfg, "do one and two", &past, &AtomicBool::new(false), &tx, &mut |c, _, _| {
            ("ran".into(), if c.name == "read" { "1 the fact" } else if c.name == "edit" { "Edited b" } else { "785: type=" }.into())
        }, &|_| Vec::new(), &[], &[]);
        assert_eq!(res.unwrap().1, "Both are done.");
        let log = log.lock().unwrap();
        let (note, after) = (&log[22], &log[23]);
        assert!(note.contains("the fact") && note.contains("going round in circles") && note.contains("grep top -B20"), "{}", note);
        assert!(!note.contains("-B1\\\""), "the circle itself is not in the request for the note");
        for there in ["earlier answer", "do one and two", "fresh start 1 of 3", "two not started"] {
            assert!(after.contains(there), "{}", there);
        }
        assert!(!after.contains("grep top") && !after.contains("the fact"), "{}", after);
    }

    #[test]
    fn a_fresh_start_works_without_a_note() {
        let mut replies: Vec<_> = (0..8).map(|_| tool("read", r#"{"path":"a"}"#, 0)).collect(); // the last one is no note
        replies.push(done("Done.", 0));
        let (port, log) = mock_server_log(replies);
        let cfg = Config { port, model: "m".into(), chat: true, ..Default::default() };
        let (tx, _rx) = mpsc::channel();
        let res = run_chat(&cfg, "q", &[], &AtomicBool::new(false), &tx, &mut |_, _, _| ("ran".into(), "1 x".into()), &|_| Vec::new(), &[], &[]);
        assert_eq!(res.unwrap().1, "Done.");
        assert!(log.lock().unwrap()[8].contains("There is no note"));
    }

    #[test]
    fn chat_tool_loop_then_answer() {
        let port = mock_server(vec![
            vec![(sse_delta(Some("look it up"), None), 0), (tc_sse("c1", "search", r#"{"q":"rbi rate"}"#), 0), ("data: [DONE]\n\n".into(), 0)],
            vec![(sse_delta(None, Some("It is 5.25% [1].")), 0), ("data: [DONE]\n\n".into(), 0)],
        ]);
        let cfg = Config { port, model: "m".into(), chat: true, ..Default::default() };
        let (tx, rx) = mpsc::channel();
        let mut seen = Vec::new();
        let res = run_chat(&cfg, "rbi rate?", &[], &AtomicBool::new(false), &tx, &mut |c, _, _| {
            seen.push(c.name.clone());
            ("⌕ search \"rbi rate\"".into(), "1. RBI — https://rbi.org.in/".into())
        }, &|_| Vec::new(), &[], &[]);
        drop(tx);
        assert_eq!(res.unwrap().1, "It is 5.25% [1].");
        assert_eq!(seen, vec!["search"]);
        let evs: Vec<TurnEvent> = rx.into_iter().collect();
        assert!(evs.iter().any(|e| matches!(e, TurnEvent::Activity(a) if a.contains("rbi rate"))), "{:?}", evs);
        assert!(!evs.iter().any(|e| matches!(e, TurnEvent::Stage { .. })), "chat mode shows no stages: {:?}", evs);
    }

    /// The engine reads again from the first byte that differs from the last request.
    #[test]
    fn a_request_begins_like_the_one_before() {
        // up to the end of the messages, and what comes after them (the tools)
        let parts = |body: &str| {
            let end = body.find(r#"],"model""#).expect("messages come before model");
            (body[..end].to_string(), body[end..].to_string())
        };
        let (port, log) = mock_server_log(vec![
            done("one", 0),
            done("two", 0),
            tool("bash", r#"{"command":"echo a"}"#, 0),
            tool("remember", r#"{"name":"board","text":"STM32F411"}"#, 0),
            done("", 0),
            done("three", 0),
            done("four", 0),
        ]);
        let cfg = mem_cfg("prefix", port);
        let mut h = Vec::new();
        for (q, a) in [("q1", "one"), ("q2", "two"), ("remember the board", "three"), ("q4", "four")] {
            events(&cfg, q, &h);
            h.push(Turn { user: q.into(), assistant: a.into() });
        }
        let log: Vec<(String, String)> = log.lock().unwrap().iter().map(|b| parts(b)).collect();
        assert_eq!(log.len(), 7);
        assert!(log.iter().all(|l| l.1 == log[0].1), "same tools, same order");
        // each turn after a plain one, and each step of a turn, only adds to the end
        for i in 1..6 {
            assert!(log[i].0.starts_with(&log[i - 1].0), "request {}: {}", i, log[i].0);
        }
        // the tool steps of a finished turn are left out (they are long): the same up to its question
        let question = log[1].0.len() + r#",{"content":"two","role":"assistant"},{"content":"remember the board","role":"user"}"#.len();
        assert_eq!(log[6].0[..question], log[5].0[..question]);
        assert!(log[6].0[question..].starts_with(r#",{"content":"three""#) && log[6].0.contains("notes were saved in this chat"));
    }

    #[test]
    fn a_cut_off_tool_call_is_explained() {
        let port = mock_server(vec![tool("write", r#"{"content":"half a fi"#, 0), done("ok", 0)]);
        let cfg = Config { port, model: "m".into(), chat: true, ..Default::default() };
        let (tx, rx) = mpsc::channel();
        let mut ran = false;
        run_chat(&cfg, "go", &[], &AtomicBool::new(false), &tx, &mut |_, _, _| {
            ran = true;
            ("".into(), "".into())
        }, &|_| Vec::new(), &[], &[])
        .unwrap();
        drop(tx);
        assert!(!ran, "half a call is never run");
        assert!(rx.into_iter().any(|e| matches!(e, TurnEvent::Activity(a) if a == "write: the reply was cut off ✗")));
    }

    #[test]
    fn an_answer_with_unread_sources_is_written_again() {
        let bad = |t: &str| crate::cite::unread(t, &["https://read.org/1".into()], "");
        let run = |replies: Vec<&str>| {
            let port = mock_server(replies.into_iter().map(|r| done(r, 0)).collect());
            let (tx, rx) = mpsc::channel();
            let cfg = Config { port, model: "m".into(), chat: true, ..Default::default() };
            let res = run_chat(&cfg, "q", &[], &AtomicBool::new(false), &tx, &mut |_, _, _| ("".into(), "".into()), &bad, &[], &[]);
            drop(tx);
            (res.unwrap().1, rx.into_iter().filter(|e| matches!(e, TurnEvent::Retract)).count())
        };
        assert_eq!(run(vec!["Fine https://read.org/1"]), ("Fine https://read.org/1".into(), 0));
        assert_eq!(run(vec!["See https://no.org/2", "See https://read.org/1"]), ("See https://read.org/1".into(), 1));
        let (a, n) = run(vec!["See https://no.org/2", "See https://no.org/2", "Still https://no.org/2"]);
        assert!(n == 2 && a.starts_with("Still") && a.contains("not opened") && a.matches("https://no.org/2").count() == 2, "{}", a);
    }

    #[test]
    fn a_tool_call_written_as_text_is_not_an_answer() {
        let call = "<tool_call>\n<function=web>\n<parameter=url>\nhttps://a.com\n</parameter>\n</function>\n</tool_call>";
        let cfg = |port| Config { port, model: "m".into(), chat: true, ..Default::default() };
        let evs = events(&cfg(mock_server(vec![done(call, 0), done("Real answer.", 0)])), "q", &[]);
        assert!(evs.iter().any(|e| matches!(e, TurnEvent::Retract)));
        assert!(matches!(evs.last(), Some(TurnEvent::Finished { answer, .. }) if answer == "Real answer."), "{:?}", evs);
        let about = "Qwen writes calls as `<function=name>` in its template.";
        let evs = events(&cfg(mock_server(vec![done(about, 0)])), "q", &[]);
        assert!(matches!(evs.last(), Some(TurnEvent::Finished { answer, .. }) if answer == about), "talking about it is fine");
    }

    #[test]
    fn auto_shows_the_level_it_picked() {
        let cfg = mem_cfg("auto", mock_server(vec![done("QED.", 0), done("OK", 0), done("Fixed.", 0)]));
        let level = |evs: &[TurnEvent]| evs.iter().any(|e| matches!(e, TurnEvent::Log(l) if l == "thinking: high"));
        assert!(level(&events(&cfg, "prove the lemma", &[])));
        assert!(!level(&events(&cfg, "fix the bug", &[])));
    }

    #[test]
    fn a_level_that_a_long_chat_holds_back_is_not_silent() {
        let h = [Turn { user: "fix the bug".into(), assistant: "x ".repeat(20_000) }];
        // as activities: a log line is replaced by the next one
        let lines = |think, q| {
            let cfg = Config { think, ..mem_cfg("longthink", mock_server(vec![done("ok", 0)])) };
            let evs = events(&cfg, q, &h);
            evs.into_iter().filter_map(|e| if let TurnEvent::Activity(a) = e { Some(a) } else { None }).collect::<Vec<_>>()
        };
        let kept = lines(Think::Auto, "review the architecture");
        assert!(kept.len() == 1 && kept[0].contains("thinking stays low") && kept[0].contains("/think high"), "{:?}", kept);
        let again = lines(Think::Auto, "prove the lemma");
        assert!(again.len() == 1 && again[0].contains("thinking: high") && again[0].contains("again"), "{:?}", again);
        assert!(lines(Think::Auto, "now add a test").is_empty() && lines(Think::Low, "prove the lemma").is_empty());
    }

    #[test]
    fn long_files_fit_in_one_reply() {
        let cfg = Config::default();
        for name in ["off", "low", "normal", "high"] {
            let think = Think::parse(name).unwrap();
            let budget = think.budget() as usize;
            let b = json::parse(&chat_request(&cfg, think, &[], None, false)).unwrap();
            let n = |k: &str| b.get(k).and_then(|v| v.as_u64()).unwrap() as usize;
            if name == "off" {
                assert!(b.get("thinking_budget").is_none(), "the engine reads 0 as no limit");
            } else {
                assert_eq!(n("thinking_budget"), budget);
            }
            assert_eq!(b.get_str("reasoning_effort"), Some(think.effort()));
            let on = b.get("chat_template_kwargs").and_then(|k| k.get("enable_thinking")).and_then(|v| v.as_bool());
            assert_eq!(on, Some(name != "off"));
            assert!(n("max_tokens") - budget >= 16_000, "room for a file of about 50 KB");
            assert!(compact_limit(&cfg) + n("max_tokens") <= 115_000, "{}: fits next to a full chat, with room for tool output", name);
            assert!(n("max_tokens") / 60 < engine::STREAM_MAX_SECS as usize, "not timed out, even when slow");
        }
        // --compact-at 80000 with the most thinking still fits
        assert!(80_000 + ANSWER_MAX + Think::High.budget() <= 115_000);
        assert_eq!(compact_limit(&Config { compact_at: 60, ..Default::default() }), 60);
        let mut acc = engine::ToolAcc::default();
        acc.push(0, None, Some("write".into()), "x".repeat(200_000));
        acc.push(0, None, None, "END".into());
        assert!(acc.finish()[0].arguments.ends_with("END"), "long arguments are kept whole");
    }

    #[test]
    fn calls_on_one_window_are_a_row() {
        let run = |calls: &[(&str, &str)], bad: &str| {
            let (port, log) = mock_server_log(vec![tools(calls), done("ok", 0)]);
            let cfg = Config { port, model: "m".into(), chat: true, ..Default::default() };
            let (tx, _rx) = mpsc::channel();
            let mut ran = Vec::new();
            run_chat(&cfg, "q", &[], &AtomicBool::new(false), &tx, &mut |c, more, _| {
                ran.push((c.name.clone(), more));
                ("".into(), if c.arguments.contains(bad) { "Error: no".into() } else { "done".into() })
            }, &|_| Vec::new(), &[], &[])
            .unwrap();
            let sent = json::parse(&log.lock().unwrap()[1]).unwrap();
            let results: Vec<(String, String)> = sent.get("messages").unwrap().as_arr().unwrap().iter().filter(|m| m.get_str("role") == Some("tool"))
                .map(|m| (m.get_str("tool_call_id").unwrap().into(), m.get_str("content").unwrap().chars().take(14).collect()))
                .collect();
            assert!(results.iter().enumerate().all(|(i, r)| r.0 == format!("c{}", i)) && results.len() == calls.len(), "one result per call, in order: {:?}", results);
            (ran.iter().map(|r| if r.1 { '+' } else { '.' }).collect::<String>(), results.into_iter().map(|r| r.1).collect::<Vec<_>>())
        };
        let a = r#"{"window_id":7,"target":"1"}"#;
        let text = r#"{"window_id":" 7","text":"x"}"#;
        let bad = r#"{"window_id":7,"target":"bad"}"#;
        let other = r#"{"window_id":8,"target":"1"}"#;
        let flags = |calls: &[(&str, &str)]| run(calls, "bad").0;
        assert_eq!(flags(&[("click", a), ("type_text", text), ("scroll", a), ("press_key", a)]), "+++.");
        assert_eq!(flags(&[("click", a), ("get_app_state", a), ("click", a), ("click", other), ("click", other), ("bash", "{}")]), "...+..");
        assert_eq!(flags(&[("click", "{}"), ("click", "{}"), ("bash", a), ("bash", a)]), "....", "no window, no row");
        // the rest of the row is not run; what comes after it is
        let (ran, results) = run(&[("click", a), ("click", bad), ("click", a), ("press_key", a), ("list_windows", "{}"), ("click", a)], "bad");
        assert_eq!(ran, "++..");
        assert_eq!(results, ["done", "Error: no", "Error: not run", "Error: not run", "done", "done"]);
        let (ran, results) = run(&[("click", bad), ("click", other), ("click", other)], "bad");
        assert_eq!((ran.as_str(), results.join("|").as_str()), (".+.", "Error: no|done|done"), "another window is another row");
        // waiting and looking belong to it: what comes after a page that did not open was meant for that page
        let missing = r#"{"window_id":7,"text":"bad"}"#;
        let (ran, results) = run(&[("click", a), ("wait_for", missing), ("click", a), ("get_app_state", a), ("click", a), ("click", other)], "bad");
        assert_eq!((ran.as_str(), results.join("|").as_str()), ("....", "done|Error: no|Error: not run|done|Error: not run|done"), "a look after the failure still runs");
        let (_, results) = run(&[("click", bad), ("wait_for", a), ("click", a)], "bad");
        assert_eq!(results, ["Error: no", "Error: not run", "Error: not run"]);
    }

    #[test]
    fn a_long_task_has_no_step_limit() {
        let mut resps = Vec::new();
        for i in 0..120 {
            resps.push(vec![(tc_sse(&format!("c{}", i), "search", r#"{"q":"x"}"#), 0), ("data: [DONE]\n\n".into(), 0)]);
        }
        resps.push(done("All done.", 0));
        let port = mock_server(resps);
        let cfg = Config { port, model: "m".into(), chat: true, ..Default::default() };
        let (tx, _rx) = mpsc::channel();
        let mut n = 0;
        let res = run_chat(&cfg, "q", &[], &AtomicBool::new(false), &tx, &mut |_, _, _| {
            n += 1;
            ("a".into(), format!("r{}", n))
        }, &|_| Vec::new(), &[], &[]);
        assert_eq!((n, res.unwrap().1.as_str()), (120, "All done."));
    }

    #[test]
    fn chat_without_tools_is_plain_answer() {
        let port = mock_server(vec![vec![(sse_delta(None, Some("Hi!")), 0), ("data: [DONE]\n\n".into(), 0)]]);
        let cfg = Config { port, model: "m".into(), chat: true, ..Default::default() };
        let (tx, rx) = mpsc::channel();
        execute_turn(&cfg, "hello", &[], &AtomicBool::new(false), &tx);
        drop(tx);
        let evs: Vec<TurnEvent> = rx.into_iter().collect();
        assert!(matches!(evs.last(), Some(TurnEvent::Finished { answer, .. }) if answer == "Hi!"), "{:?}", evs);
    }

    #[test]
    fn the_same_call_with_the_same_result_is_not_run_again() {
        let args = [r#"{"command":"make x","n":1}"#, r#"{ "n": 1.0, "command": "make x" }"#];
        let mut replies: Vec<_> = (0..5).map(|i| tool("bash", args[i % 2], 0)).collect();
        replies.push(done("I am stuck.", 0));
        let (port, log) = mock_server_log(replies);
        let cfg = Config { port, model: "m".into(), chat: true, ..Default::default() };
        let (tx, rx) = mpsc::channel();
        let mut n = 0;
        let res = run_chat(&cfg, "q", &[], &AtomicBool::new(false), &tx, &mut |_, _, _| {
            n += 1;
            ("$ make x ✗".into(), format!("Error: no rule  in 0.{}s\n[exit code 2]", n))
        }, &|_| Vec::new(), &[], &[]);
        drop(tx);
        assert_eq!((n, res.unwrap().1.as_str()), (3, "I am stuck."));
        assert_eq!(rx.into_iter().filter(|e| matches!(e, TurnEvent::Activity(a) if a.starts_with("↻ bash") && a.contains("not run again"))).count(), 2);
        assert!(!log.lock().unwrap()[3].contains("repeating yourself") && log.lock().unwrap()[4].contains("repeating yourself"), "Qwen is told");
    }

    /// One turn with these replies; every call gives `result`. The answer, how many calls ran, the activities and the requests.
    fn looped(errors: Errors, replies: Vec<Vec<(String, u64)>>, result: &str) -> (Result<String, String>, usize, Vec<String>, Vec<String>) {
        crate::agent::FORCED.set(Some(errors));
        let (port, log) = mock_server_log(replies);
        let cfg = Config { port, model: "m".into(), chat: true, ..Default::default() };
        let (tx, rx) = mpsc::channel();
        let mut ran = 0;
        let res = run_chat(&cfg, "q", &[], &AtomicBool::new(false), &tx, &mut |_, _, _| {
            ran += 1;
            ("ran".into(), result.into())
        }, &|_| Vec::new(), &[], &[]);
        crate::agent::FORCED.set(None);
        drop(tx);
        let lines = rx.into_iter().filter_map(|e| if let TurnEvent::Activity(a) = e { Some(a) } else { None }).collect();
        let log = log.lock().unwrap().clone();
        (res.map(|r| r.1), ran, lines, log)
    }

    #[test]
    fn a_loop_respects_short_errors_mode() {
        let same = |n: usize| (0..n).map(|_| tool("read", r#"{"path":"a"}"#, 0)).chain([done("Not solved.", 0)]).collect::<Vec<_>>();
        // Errors::Short disables ending the loop early
        let (res, ran, lines, _) = looped(Errors::Short, same(12), "1 x");
        assert!(res.unwrap() == "Not solved." && ran == 3 && !lines.iter().any(|l| l.contains("kept repeating")));
    }

    #[test]
    fn a_repeated_failure_becomes_one_sentence() {
        let replies = || vec![
            tool("read", r#"{"path":"ok"}"#, 0), tool("edit", r#"{"path":"a"}"#, 900), tool("edit", r#"{"path":"a"}"#, 900), tool("edit", r#"{ "path": "a" }"#, 900),
            tool("edit", r#"{"path":"a"}"#, 900), tool("edit", r#"{"path":"b"}"#, 900), done("ok", 0),
        ];
        let messages = |body: &str| json::parse(body).unwrap().get("messages").unwrap().as_arr().unwrap().to_vec();
        let count = |m: &[json::Val], role: &str| m.iter().filter(|m| m.get_str("role") == Some(role)).count();
        let (res, ran, _, log) = looped(Errors::Rewrite, replies(), "Error: old text not found in file\nSECRET LINE");
        assert_eq!((res.unwrap().as_str(), ran), ("ok", 5));
        let sent: Vec<Vec<json::Val>> = log.iter().map(|b| messages(b)).collect();
        for m in &sent {
            let calls = m.iter().filter(|m| m.get("tool_calls").is_some()).count();
            assert_eq!(calls, count(m, "tool"), "each call has its result");
            assert!(m.iter().filter(|m| m.get_str("role") != Some("tool")).all(|m| !m.to_json().contains("SECRET LINE")), "what a tool returned stays there");
        }
        // up to the first failure nothing ever changes
        let start = sent[2].len();
        assert!((3..7).all(|i| sent[i][..start].iter().zip(&sent[2]).all(|(a, b)| a.to_json() == b.to_json())));
        let ends = |i: usize| (sent[i].len() - start, sent[i].last().unwrap().get_str("content").unwrap().to_string());
        assert!(ends(3).0 == 2 && ends(3).1.contains("made 2 times") && ends(4).0 == 2 && ends(4).1.contains("made 3 times"));
        assert!(ends(5).0 == 2 && ends(5).1.contains("made 4 times") && ends(5).1.contains("not run. You already made"), "{:?}", ends(5));
        assert!(ends(6).0 == 4 && sent[6].last().unwrap().get_str("role") == Some("tool"), "another call is kept");
        // off by default
        let (_, _, _, log) = looped(Errors::Hints, replies(), "Error: old text not found in file");
        assert_eq!(count(&messages(&log[6]), "tool"), 6);
    }

    #[test]
    fn a_tool_that_does_not_exist_gets_the_names_of_the_others() {
        let run = |errors| looped(errors, vec![tool("read_file", r#"{"path":"a"}"#, 0), done("ok", 0)], "Error: unknown tool. Use search, open, find or links.").3.remove(1);
        let body = run(Errors::Hints);
        assert!(body.contains("there is no tool with this name. Nearest: read") && body.contains("Your tools: search, open, find, links, bash, read, glob"), "{}", body);
        assert!(run(Errors::Short).contains("Use search, open, find or links."));
    }

    #[test]
    fn an_empty_reply_is_not_an_answer() {
        let think = || vec![(sse_delta(Some("hmm"), None), 0), ("data: [DONE]\n\n".to_string(), 0)];
        let cfg = |port| Config { port, model: "m".into(), chat: true, ..Default::default() };
        let (port, log) = mock_server_log(vec![think(), done(" \n", 0), done("Here.", 0)]);
        let evs = events(&cfg(port), "q", &[]);
        assert!(matches!(evs.last(), Some(TurnEvent::Finished { answer, .. }) if answer == "Here."), "{:?}", evs);
        assert_eq!(log.lock().unwrap()[2].matches("your reply was empty: call a tool or give the answer").count(), 2);
        let evs = events(&cfg(mock_server(vec![think(), think(), think(), done("too late", 0)])), "q", &[]);
        assert!(matches!(evs.last(), Some(TurnEvent::Error(e)) if e.contains("stayed empty")), "{:?}", evs);
        // it has its own count: two reminders of another kind do not use it up
        let broken = "<tool_call></tool_call>";
        let evs = events(&cfg(mock_server(vec![done(broken, 0), think(), done(broken, 0), think(), done("Here.", 0)])), "q", &[]);
        assert!(matches!(evs.last(), Some(TurnEvent::Finished { answer, .. }) if answer == "Here."), "{:?}", evs);
    }

    #[test]
    fn esc_at_an_empty_reply_is_a_stop() {
        let (port, log) = mock_server_log(vec![vec![(sse_delta(Some("hmm"), None), 300), ("data: [DONE]\n\n".into(), 0)], done("no", 0)]);
        let cfg = Config { port, model: "m".into(), chat: true, ..Default::default() };
        let cancel = AtomicBool::new(false);
        let (tx, rx) = mpsc::channel();
        std::thread::scope(|sc| {
            sc.spawn(|| {
                execute_turn(&cfg, "q", &[], &cancel, &tx);
                drop(tx);
            });
            for e in rx {
                match e {
                    TurnEvent::Thinking(_) => cancel.store(true, Ordering::SeqCst),
                    TurnEvent::Error(e) => assert_eq!(e, "stopped"),
                    e => assert!(!matches!(e, TurnEvent::Activity(_)), "{:?}", e),
                }
            }
        });
        assert_eq!(log.lock().unwrap().len(), 1, "Qwen is not asked again");
    }
}
