//! Optional lightweight local TTS for short coworker updates (1 sentence max).
//!
//! Off unless `KESTREL_TTS=on` (or `KESTREL_TTS_CLI` is set). Uses `piper` or `espeak-ng` if installed, playing via
//! `pw-play` / `aplay`. Silently no-ops when disabled or when no TTS binary is installed.

use crate::sanitize;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;

const MAX_CHARS: usize = 140;

fn enabled() -> bool {
    if let Ok(v) = std::env::var("KESTREL_TTS") {
        return matches!(v.trim().to_lowercase().as_str(), "on" | "1" | "yes" | "true");
    }
    std::env::var_os("KESTREL_TTS_CLI").is_some_and(|v| !v.is_empty())
}

fn find_tts() -> Option<(PathBuf, &'static str)> {
    if let Some(p) = std::env::var_os("KESTREL_TTS_CLI").filter(|v| !v.is_empty()).map(PathBuf::from) {
        if p.is_file() {
            let kind = if p.file_name().is_some_and(|n| n.to_string_lossy().contains("piper")) { "piper" } else { "espeak" };
            return Some((p, kind));
        }
    }
    let path = std::env::var_os("PATH")?;
    for (bin, kind) in [("piper", "piper"), ("espeak-ng", "espeak"), ("espeak", "espeak")] {
        if let Some(p) = crate::mcp::on_path_in(&path, bin) {
            return Some((p, kind));
        }
    }
    None
}

fn short_summary(text: &str) -> String {
    let clean = sanitize::clean(text).replace(['`', '*', '#', '_'], " ");
    let first = clean.split(['\n', '\r']).next().unwrap_or("").trim();
    let trimmed = first.split_whitespace().collect::<Vec<_>>().join(" ");
    trimmed.chars().take(MAX_CHARS).collect()
}

/// Speak a short 1-sentence update in a background thread. Never blocks and never fails loudly.
pub fn speak_async(text: &str) {
    if cfg!(test) || !enabled() {
        return;
    }
    let Some((bin, kind)) = find_tts() else { return };
    let msg = short_summary(text);
    if msg.is_empty() {
        return;
    }
    let _ = thread::Builder::new().name("tts".into()).spawn(move || {
        match kind {
            "piper" => {
                let model = std::env::var("KESTREL_PIPER_MODEL").ok().filter(|s| !s.is_empty());
                let Some(model) = model else { return };
                let Ok(mut p) = Command::new(&bin)
                    .args(["--model", &model, "--output_raw"])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                else {
                    return;
                };
                if let Some(mut stdin) = p.stdin.take() {
                    let _ = stdin.write_all(msg.as_bytes());
                }
                if let Some(stdout) = p.stdout.take() {
                    let _ = Command::new("aplay")
                        .args(["-q", "-r", "22050", "-f", "S16_LE", "-t", "raw", "-"])
                        .stdin(stdout)
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                }
                let _ = p.wait();
            }
            _ => {
                let _ = Command::new(&bin).arg(&msg).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
            }
        }
    });
}
