//! What Qwen made in this chat, for the side panel, and the answers of the preview server.

use super::http::{Request, Response};
use crate::json::Val;
use std::path::Path;

/// Shared by the loop, the tools (over `opener`) and the preview server; clones are the same list.
#[derive(Clone, Default)]
pub struct Artifacts {}

/// What changed since the last look.
#[derive(Default)]
pub struct News {
    /// The list is different.
    pub changed: bool,
    /// Show this one in the panel now.
    pub open: Option<String>,
}

impl Artifacts {
    /// Also makes `opener` and the file tools report to it instead of the desktop.
    pub fn start() -> Self {
        Artifacts {}
    }
    /// The port of the preview server, for its Content-Security-Policy.
    pub fn set_port(&self, _port: u16) {}
    /// A code block of an answer.
    pub fn snippet(&self, _lang: &str, _text: &str) -> Result<String, String> {
        Err("not written yet".into())
    }
    /// The final answer of a turn: previewable files of this session that it names.
    pub fn look_into(&self, _answer: &str, _cwd: &Path) {}
    /// The artifact that this tool step (its line in the chat) made or showed.
    pub fn of_step(&self, _line: &str) -> Option<String> {
        None
    }
    pub fn news(&self) -> News {
        News::default()
    }
    /// The ARTIFACT list of the contract.
    pub fn list(&self) -> Val {
        Val::Arr(Vec::new())
    }
    /// Text and language, for the code view.
    pub fn source(&self, _id: &str, _version: usize) -> Result<(String, String), String> {
        Err("not written yet".into())
    }
    /// With the user's own app.
    pub fn open_outside(&self, _id: &str) -> Result<(), String> {
        Err("not written yet".into())
    }
    /// A new chat, or another mode.
    pub fn clear(&self) {}
    /// Whole answer of the preview server, with its headers.
    pub fn serve(&self, _r: &Request) -> Response {
        Response { status: 404, ..Response::default() }
    }
}
