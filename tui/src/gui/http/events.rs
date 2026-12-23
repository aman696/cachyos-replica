//! The event streams: one queue for each page, written by the thread of its connection.

use super::write::{self, Side};
use super::{lock, Limits, Response};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

#[derive(Default)]
pub struct Hub {
    state: Mutex<State>,
    /// A stream ended.
    left: Condvar,
}

#[derive(Default)]
struct State {
    readers: Vec<Reader>,
    next: u64,
    /// Threads that still write, also for readers that are no longer in the list.
    writing: usize,
    closed: bool,
}

struct Reader {
    id: u64,
    /// All readers share the text of a message.
    queue: SyncSender<Arc<str>>,
    waiting: Arc<AtomicUsize>,
    stream: TcpStream,
}

impl Reader {
    fn drop_now(self) {
        // Its thread may be in the middle of a write.
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

/// Takes the reader out of the list, however its thread ends.
struct Leave<'a>(&'a Hub, u64);

impl Drop for Leave<'_> {
    fn drop(&mut self) {
        let mut s = lock(&self.0.state);
        s.readers.retain(|r| r.id != self.1);
        s.writing = s.writing.saturating_sub(1);
        self.0.left.notify_all();
    }
}

type Joined<'a> = (Leave<'a>, Receiver<Arc<str>>, Arc<AtomicUsize>);

fn message(json: &str) -> Arc<str> {
    // JSON has line breaks only between values; in the stream they would end the message.
    format!("data: {}\n\n", json.replace(['\n', '\r'], " ")).into()
}

impl Hub {
    #[cfg(test)]
    pub fn len(&self) -> usize {
        lock(&self.state).readers.len()
    }

    #[cfg(test)]
    pub fn writing(&self) -> usize {
        lock(&self.state).writing
    }

    /// `max`: bytes that may wait for one reader, unless a single message is larger.
    pub fn push(&self, json: &str, max: usize) {
        let mut s = lock(&self.state);
        if s.readers.is_empty() {
            return;
        }
        let message = message(json);
        let slow = |r: &mut Reader| {
            let before = r.waiting.fetch_add(message.len(), Ordering::SeqCst);
            (before > 0 && before + message.len() > max) || r.queue.try_send(message.clone()).is_err()
        };
        for r in s.readers.extract_if(.., slow) {
            r.drop_now();
        }
    }

    fn join(&self, stream: &TcpStream, limits: &Limits) -> Option<Joined<'_>> {
        let stream = stream.try_clone().ok()?;
        let (queue, messages) = sync_channel(limits.queue);
        let waiting = Arc::new(AtomicUsize::new(0));
        let mut s = lock(&self.state);
        if s.closed {
            return None;
        }
        // The oldest is most likely a page that is gone and not yet noticed.
        while s.readers.len() >= limits.streams.max(1) {
            s.readers.remove(0).drop_now();
        }
        let id = s.next;
        s.next += 1;
        s.writing += 1;
        s.readers.push(Reader { id, queue, waiting: waiting.clone(), stream });
        Some((Leave(self, id), messages, waiting))
    }

    /// Writes until the page is gone. False if there are no streams any more.
    ///
    /// The queue collects from the moment of joining, and `first` runs after that without a lock: what is pushed meanwhile
    /// follows the first message, nothing is lost, and `first` may wait for the thread that pushes.
    pub fn serve(&self, stream: &TcpStream, side: &Side, first: &dyn Fn() -> String, limits: &Limits) -> bool {
        let Some((_leave, messages, waiting)) = self.join(stream, limits) else { return false };
        let kind = Response { status: 200, kind: "text/event-stream".into(), ..Response::default() };
        if write::send(stream, side.head(&kind, None).as_bytes(), limits.send).is_err() {
            return true;
        }
        let mut next = message(&first());
        while write::send(stream, next.as_bytes(), limits.send).is_ok() {
            next = match messages.recv_timeout(limits.hi) {
                Ok(m) => {
                    waiting.fetch_sub(m.len(), Ordering::SeqCst);
                    m
                }
                // Finds dead pages: writing to them fails.
                Err(RecvTimeoutError::Timeout) => ": hi\n\n".into(),
                Err(RecvTimeoutError::Disconnected) => break,
            };
        }
        true
    }

    /// No more streams. Waits up to `time` for the messages that are on their way.
    pub fn close(&self, time: Duration) {
        let mut s = lock(&self.state);
        s.closed = true;
        // Without a sender the threads end after the last message.
        s.readers.clear();
        let _s = self.left.wait_timeout_while(s, time, |s| s.writing > 0).unwrap_or_else(PoisonError::into_inner);
    }
}
