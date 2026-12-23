//! The two servers of `kestrel gui`, both on 127.0.0.1: the app (key needed) and the preview of what Qwen made (its own origin).

use std::sync::Arc;

#[derive(Debug, Default)]
pub struct Request {
    pub method: String,
    /// Without the query, still percent-encoded only where decoding failed.
    pub path: String,
    pub query: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn arg(&self, key: &str) -> &str {
        self.query.iter().find(|(k, _)| k == key).map_or("", |(_, v)| v)
    }
}

#[derive(Debug, Default)]
pub struct Response {
    pub status: u16,
    pub kind: String,
    /// More headers, besides those that every answer has.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Runs on the thread of the connection, after all checks.
pub type Handler = Arc<dyn Fn(Request) -> Response + Send + Sync>;

pub struct Server {
    pub app: u16,
    pub preview: u16,
    /// For the terminal.
    pub key: String,
}

impl Server {
    /// `api` gets the `/api/*` requests except login and events, `preview` those of the preview server. `first` makes the
    /// first message of a new event stream; it must be called and the stream be registered without a push in between.
    pub fn start(_api: Handler, _preview: Handler, _first: Arc<dyn Fn() -> String + Send + Sync>) -> std::io::Result<Server> {
        Err(std::io::Error::other("not written yet"))
    }
    /// The address with a new one-time code.
    pub fn login_url(&self) -> String {
        String::new()
    }
    /// One JSON message to all event streams. A slow or dead reader is dropped and never blocks this.
    pub fn push(&self, _json: &str) {}
    /// How many pages listen now.
    pub fn readers(&self) -> usize {
        0
    }
}
