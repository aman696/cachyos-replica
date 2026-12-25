//! The time limit of one `/sure`, and the events on their way to the user.

use super::super::TurnEvent;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_millis(20);

#[derive(Clone, Debug)]
pub struct Clock(Arc<Inner>);

#[derive(Debug)]
struct Inner {
    start: Instant,
    limit: Duration,
    /// Time in which a question to the user was open.
    paused: Mutex<Duration>,
    /// The user stopped it.
    esc: AtomicBool,
    /// The work is done: only the user can still stop what comes.
    finished: AtomicBool,
}

impl Clock {
    pub(super) fn new(limit: Duration) -> Self {
        Clock(Arc::new(Inner { start: Instant::now(), limit, paused: Mutex::default(), esc: AtomicBool::new(false), finished: AtomicBool::new(false) }))
    }

    pub(super) fn left(&self) -> Duration {
        let paused = *self.0.paused.lock().unwrap_or_else(PoisonError::into_inner);
        (self.0.limit + paused).saturating_sub(self.0.start.elapsed())
    }

    fn pause(&self, how_long: Duration) {
        *self.0.paused.lock().unwrap_or_else(PoisonError::into_inner) += how_long;
    }

    pub(super) fn esc(&self) -> bool {
        self.0.esc.load(Ordering::SeqCst)
    }

    /// No time limit any more. `stop` is taken back if it came from the limit.
    pub(super) fn finish(&self, stop: &AtomicBool) {
        self.0.finished.store(true, Ordering::SeqCst);
        stop.store(self.esc(), Ordering::SeqCst);
    }
}

/// Passes the events on until the turn is over, and sets `stop` on Esc or at the time limit. The clock stands still while a
/// question is open. The text of the rounds is left out: only the final answer is one.
pub(super) fn relay(events: Receiver<TurnEvent>, tx: &Sender<TurnEvent>, cancel: &AtomicBool, stop: &AtomicBool, clock: &Clock) {
    let mut open: Option<(Receiver<bool>, Sender<bool>, Instant)> = None;
    loop {
        match events.recv_timeout(TICK) {
            Ok(TurnEvent::Token(_) | TurnEvent::Retract) | Err(RecvTimeoutError::Timeout) => {}
            Ok(TurnEvent::Confirm(question, reply)) => {
                let (mine, answer) = mpsc::channel();
                open = Some((answer, reply, Instant::now()));
                let _ = tx.send(TurnEvent::Confirm(question, mine));
            }
            Ok(e) => drop(tx.send(e)),
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if let Some((answer, reply, since)) = &open {
            let got = answer.try_recv();
            if got != Err(TryRecvError::Empty) {
                clock.pause(since.elapsed()); // before the answer: the work goes on with it
                let _ = reply.send(got.unwrap_or(false));
                open = None;
            }
        }
        if cancel.load(Ordering::SeqCst) {
            clock.0.esc.store(true, Ordering::SeqCst);
            stop.store(true, Ordering::SeqCst);
        } else if open.is_none() && clock.left().is_zero() && !clock.0.finished.load(Ordering::SeqCst) {
            stop.store(true, Ordering::SeqCst);
            if clock.0.finished.load(Ordering::SeqCst) {
                stop.store(false, Ordering::SeqCst); // it was finished in this very moment
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::confirmed;
    use super::*;

    #[test]
    fn the_clock_stands_still_while_a_question_is_open() {
        let clock = Clock::new(Duration::from_millis(400));
        let (cancel, stop) = (AtomicBool::new(false), AtomicBool::new(false));
        let ((inner, events), (tx, rx)) = (mpsc::channel(), mpsc::channel());
        std::thread::scope(|sc| {
            let (cancel, stop, clock) = (&cancel, &stop, &clock);
            sc.spawn(move || relay(events, &tx, cancel, stop, clock));
            sc.spawn(move || {
                let Ok(TurnEvent::Confirm(_, reply)) = rx.recv() else { panic!() };
                std::thread::sleep(Duration::from_millis(700));
                reply.send(true).unwrap();
            });
            assert!(confirmed(&inner, "go?".into(), stop) && !stop.load(Ordering::SeqCst), "waiting for the user costs no time");
            std::thread::sleep(Duration::from_millis(700));
            assert!(stop.load(Ordering::SeqCst) && !clock.esc(), "the limit");
            clock.finish(stop);
            std::thread::sleep(Duration::from_millis(60));
            assert!(!stop.load(Ordering::SeqCst), "what comes after the work has no limit");
            cancel.store(true, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(60));
            assert!(stop.load(Ordering::SeqCst) && clock.esc(), "but Esc still counts");
            drop(inner);
        });
    }

    #[test]
    fn the_text_of_the_rounds_is_not_shown() {
        let ((inner, events), (tx, rx)) = (mpsc::channel(), mpsc::channel());
        for e in [TurnEvent::Token("draft".into()), TurnEvent::Retract, TurnEvent::Activity("$ ls".into())] {
            inner.send(e).unwrap();
        }
        drop(inner);
        relay(events, &tx, &AtomicBool::new(false), &AtomicBool::new(false), &Clock::new(Duration::from_secs(9)));
        drop(tx);
        let shown: Vec<TurnEvent> = rx.into_iter().collect();
        assert!(matches!(&shown[..], [TurnEvent::Activity(a)] if a == "$ ls"), "{:?}", shown);
    }
}
