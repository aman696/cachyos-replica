//! The preview server: `/ID/VERSION/` is the artifact, `/ID/VERSION/x/y.css` a file of its folder.

use super::super::http::{Request, Response};
use super::disk::{self, Why};
use super::kinds::{self, Kind};
use super::store::Version;
use super::{lock, reader, Inner};
use std::path::Path;

/// The whole body is held in memory.
const MAX_FILE: u64 = 32 * 1024 * 1024;
/// For pages that the VM read: no script, nothing loaded.
const READER: &str = "sandbox; default-src 'none'; style-src 'unsafe-inline'; form-action 'none'; base-uri 'none'";

fn policy(port: u16, pdf: bool) -> String {
    // `webrtc`: a connection past default-src; only some browsers know the word
    // PDF viewers do not run in a sandbox
    let sandbox = if pdf { "" } else { "sandbox allow-scripts allow-forms allow-modals allow-pointer-lock allow-downloads; " };
    format!("{}default-src http://127.0.0.1:{} 'unsafe-inline' 'unsafe-eval' data: blob:; form-action 'none'; base-uri 'none'; webrtc 'block'", sandbox, port)
}

fn answer(status: u16, kind: &str, policy: String, body: Vec<u8>) -> Response {
    Response { status, kind: kind.into(), headers: vec![("Content-Security-Policy".into(), policy)], body, ..Response::default() }
}

pub fn serve(a: &Inner, r: &Request) -> Response {
    let port = lock(&a.state).port;
    let no = |status, text: &str| answer(status, kinds::PLAIN, policy(port, false), text.into());
    if !matches!(r.method.as_str(), "GET" | "HEAD") {
        return no(405, "only GET");
    }
    match find(a, &r.path) {
        Ok((kind, _, body, true)) => answer(200, kind, READER.into(), body),
        Ok((kind, pdf, body, false)) => answer(200, kind, policy(port, pdf), body),
        // without a reason or a path: a page can read this
        Err(Why::Gone) => no(404, "not found"),
        Err(Why::TooLarge) => no(413, "This file is too large for the preview (more than 32 MB). Open it outside."),
    }
}

/// Type, is it a PDF, content, is it a page from the VM.
type Found = (&'static str, bool, Vec<u8>, bool);

fn find(a: &Inner, path: &str) -> Result<Found, Why> {
    let mut parts = path.strip_prefix('/').ok_or(Why::Gone)?.splitn(3, '/');
    let (id, version, rel) = (parts.next(), parts.next(), parts.next());
    // without the last slash the links of the page would go wrong
    let (Some(id), Some(version), Some(rel)) = (id, version, rel) else { return Err(Why::Gone) };
    let version = version.parse().ok().filter(|_| version.bytes().all(|b| b.is_ascii_digit())).ok_or(Why::Gone)?;
    let v = lock(&a.state).version(id, version).ok_or(Why::Gone)?;
    if rel.is_empty() {
        return main(&v);
    }
    let file = v.file.as_deref().ok_or(Why::Gone)?;
    let rel = if rel.ends_with('/') { format!("{}index.html", rel) } else { rel.to_string() };
    let made = |m: &std::fs::Metadata| crate::opener::made_since(m, a.started);
    let part = disk::below(file.parent().ok_or(Why::Gone)?, &rel, a.home.as_deref(), &made).ok_or(Why::Gone)?;
    if part == file {
        return main(&v); // the page by its name, in this version
    }
    let (data, _) = disk::read(&part, MAX_FILE)?;
    if kinds::by_name(&part) == Some(Kind::Markdown) {
        return Ok(markdown(&part.file_name().unwrap_or_default().to_string_lossy(), &data));
    }
    let kind = kinds::part_type(&part);
    Ok((kind, kind == kinds::PDF, data, false))
}

fn markdown(name: &str, data: &[u8]) -> Found {
    (kinds::HTML, false, reader::markdown(name, &String::from_utf8_lossy(data)).into_bytes(), false)
}

fn main(v: &Version) -> Result<Found, Why> {
    let kept = v.kept.as_deref();
    if v.kind == Kind::Webpage {
        return Ok((kinds::HTML, false, reader::webpage(&v.name, &v.address, kept.unwrap_or(""), &v.quotes).into_bytes(), true));
    }
    let data = match v.path.as_deref().map(|p| disk::read(p, MAX_FILE)) {
        Some(Ok((data, _))) => data,
        Some(Err(Why::TooLarge)) => return Err(Why::TooLarge),
        // a server has nothing here either
        _ => kept.ok_or(Why::Gone)?.as_bytes().to_vec(),
    };
    if v.kind == Kind::Markdown {
        return Ok(markdown(&v.name, &data));
    }
    let kind = kinds::main_type(v.file.as_deref().unwrap_or(Path::new("")), v.kind, &data);
    Ok((kind, kind == kinds::PDF, data, false))
}
