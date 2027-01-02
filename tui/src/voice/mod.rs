//! Speech to text without the internet, with `whisper-cli` of whisper.cpp: `/voice` in the terminal (`ui/app/voice.rs`)
//! and the microphone button of `kestrel gui` (`gui/transcribe.rs`). `mic.rs` records, `wav.rs` checks and converts sound.
//!
//! `KESTREL_WHISPER_CLI` and `KESTREL_WHISPER_MODEL` turn it on, as variables or in settings.toml. The program runs once per recording, like the vision
//! helpers (`vision/service.rs`): without network, with limits, on the CPU or with `KESTREL_VISION_DEVICE=vulkan` on the AMD
//! graphics chip, and it never sees the NVIDIA card. The sound is one private file, removed right after use; the text only
//! ever goes into the input line, for the user to read.

pub mod mic;
pub mod talk;
pub mod tts;
pub mod wav;

use crate::sanitize;
use crate::vision::service::{run_with, Job};
use crate::vision::{has_room, mem_available, program, reason, var, Temp, Vulkan, GIB};
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Mutex, Once, PoisonError};
use std::time::Duration;

const CLI: &str = "whisper-cli";
/// For the longest recording with a large model on the CPU.
const LIMIT: Duration = Duration::from_secs(300);
/// More than anybody says in 2 minutes.
const TEXT_MAX: usize = 6000;
/// Below this `loudness` nobody has spoken (-58 dB): whisper.cpp is not even started, for it always finds some words.
const SILENT: f64 = 40.0;
/// Below this one (-40 dB) somebody may have spoken, but what a model invents on silence counts as nothing.
const QUIET: f64 = 330.0;

/// Why there is no text.
#[derive(Clone, Debug, PartialEq)]
pub enum Fail {
    /// Not installed, and what to set.
    Missing(String),
    TooLong,
    /// Not the kind of WAV file that is wanted.
    NotWav(&'static str),
    /// Nobody said anything that was understood.
    Nothing(&'static str),
    Stopped,
    Broken(String),
}

impl std::fmt::Display for Fail {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Fail::Missing(why) | Fail::Broken(why) => f.write_str(why),
            Fail::TooLong => write!(f, "A recording can have at most {} seconds.", wav::MAX_SECS),
            Fail::NotWav(why) => write!(f, "This is not a WAV file with 16 kHz, one channel and 16 bits: {}.", why),
            Fail::Nothing(why) => write!(f, "Nothing was understood: {}.", why),
            Fail::Stopped => f.write_str("Stopped."),
        }
    }
}

/// The program and the model, looked up again for each use.
#[derive(Clone, Debug)]
pub struct Tools {
    cli: Option<PathBuf>,
    model: Option<PathBuf>,
    vulkan: Result<Option<Vulkan>, String>,
    free: fn() -> u64,
}

impl Tools {
    pub fn find() -> Tools {
        Tools { cli: program("KESTREL_WHISPER_CLI", CLI), model: var("KESTREL_WHISPER_MODEL"), vulkan: Vulkan::from_env(), free: mem_available }
    }

    /// The program and the model, or what to do about it.
    pub fn ready(&self) -> Result<(&PathBuf, &PathBuf), Fail> {
        let (cli, model) = (self.cli.as_ref(), self.model.as_ref().filter(|m| m.is_absolute() && m.is_file()));
        let what = match (cli, model) {
            (Some(c), Some(m)) => return Ok((c, m)),
            (None, None) => "whisper-cli and its model were",
            (None, _) => "whisper-cli was",
            _ => "the model was",
        };
        Err(Fail::Missing(format!("Speech to text is not set up: {} not found. kestrel setup in a terminal looks for them and turns them on. Or set KESTREL_WHISPER_CLI to the full path of whisper-cli (from whisper.cpp) and KESTREL_WHISPER_MODEL to that of a model file (ggml-….bin), then start kestrel again.", what)))
    }

    /// What was said, in one paragraph. `sound`: 16 kHz, one channel.
    pub fn transcribe(&self, sound: &[i16], cancel: &AtomicBool) -> Result<String, Fail> {
        let (cli, model) = self.ready()?;
        wav::check_length(sound.len())?;
        let loud = loudness(sound);
        if loud < SILENT {
            return Err(Fail::Nothing("the recording is silent, perhaps the microphone is muted"));
        }
        let vulkan = self.vulkan.clone().map_err(Fail::Broken)?;
        // whisper.cpp reads the whole model into the RAM and needs more to work: measured 564 MiB in all for 120 s with
        // "small" (181 MiB). The graphics chip has no memory of its own and gets a copy
        let size = model.metadata().map_or(0, |m| m.len());
        let need = size / 2 * if vulkan.is_some() { 5 } else { 3 } + GIB / 2;
        has_room((self.free)(), need, "speech").map_err(Fail::Broken)?;
        let file = Sound::new(sound).map_err(Fail::Broken)?;
        // half of the threads: the others are no cores of their own, and Qwen may be working
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get() / 2).clamp(1, 8);
        let mut args: Vec<OsString> = vec!["-m".into(), model.into(), "-f".into(), file.path().into()];
        args.extend(["-l", "auto", "-nt", "-np", "-t"].map(OsString::from));
        args.push(threads.to_string().into());
        match &vulkan {
            None => args.push("-ng".into()),
            // Vulkan0 is what it takes by itself
            Some(v) => args.extend(v.device.strip_prefix("Vulkan").filter(|n| *n != "0").into_iter().flat_map(|n| ["-dev".into(), n.into()])),
        }
        let job = Job { prog: cli, args, limit: LIMIT, mem: need + GIB };
        let out = run_with(&job, vulkan.as_ref().map(|v| (v.icd.as_path(), self.free)), cancel);
        drop(file);
        let out = out.map_err(|e| if e == "stopped" { Fail::Stopped } else { Fail::Broken(e) })?;
        if !out.ok {
            return Err(Fail::Broken(format!("{} failed: {}", CLI, reason(&out.err))));
        }
        words(&out.out, loud < QUIET).ok_or(Fail::Nothing("there were no words in the recording"))
    }
}

/// The folders of the recordings that are being read.
static OPEN: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// A recording as a file. It goes away with this.
struct Sound(Temp);

impl Sound {
    fn new(sound: &[i16]) -> Result<Sound, String> {
        // a release build ends at a panic (panic = "abort") without dropping anything
        static HOOK: Once = Once::new();
        if cfg!(panic = "abort") {
            HOOK.call_once(|| {
                let before = std::panic::take_hook();
                std::panic::set_hook(Box::new(move |info| {
                    remove(&OPEN);
                    before(info);
                }));
            });
        }
        let s = Sound(Temp::new()?);
        OPEN.lock().unwrap_or_else(PoisonError::into_inner).push(s.0 .0.clone());
        s.0.write("sound.wav", &wav::bytes(sound))?;
        Ok(s)
    }

    fn path(&self) -> PathBuf {
        self.0 .0.join("sound.wav")
    }
}

impl Drop for Sound {
    fn drop(&mut self) {
        // `Temp` removes the folder right after this
        OPEN.lock().unwrap_or_else(PoisonError::into_inner).retain(|d| *d != self.0 .0);
    }
}

/// During a panic: never waits.
fn remove(open: &Mutex<Vec<PathBuf>>) {
    let list = match open.try_lock() {
        Ok(l) => l,
        Err(std::sync::TryLockError::Poisoned(l)) => l.into_inner(),
        Err(_) => return,
    };
    list.iter().for_each(|d| drop(std::fs::remove_dir_all(d)));
}

/// How loud the loudest 0.2 s are, as the effective value of the samples (full: 32768). The click of a key is shorter.
fn loudness(sound: &[i16]) -> f64 {
    let mut parts: Vec<f64> = sound.chunks(wav::RATE as usize / 20).map(|c| (c.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / c.len() as f64).sqrt()).collect();
    parts.sort_by(|a, b| b.total_cmp(a));
    parts.get(3).copied().unwrap_or(0.0)
}

/// What a model invents when it hears nothing, as `bare` letters: mostly the ends of videos that it was trained with.
const INVENTED: [&str; 10] =
    ["you", "thankyou", "thankyouverymuch", "thankyousomuch", "thanksforwatching", "thankyouforwatching", "bye", "okay", "so", "untertitelderamaraorgcommunity"];

/// Letters and digits only.
fn bare(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// The words in the output of whisper-cli as one paragraph. None: there are none. `quiet`: hardly anything was to be heard,
/// so what a model likes to invent was invented. In a loud recording the same words were said.
fn words(out: &str, quiet: bool) -> Option<String> {
    let out = sanitize::clean(out);
    // some builds write notes of their own there, in spite of -np
    let lines = out.lines().filter(|l| !l.trim_start().starts_with("read_audio_data:")).map(without_notes);
    let text = lines.filter(|l| !bare(l).is_empty()).collect::<Vec<_>>().join(" ").split_whitespace().collect::<Vec<_>>().join(" ");
    let once = without_repeats(&text);
    let letters = bare(&once);
    let stuck = once.len() < text.len() && sentences(&once).len() == 1;
    let words: Vec<String> = once.split_whitespace().map(bare).collect();
    // "you you you you", "aaaaaa"
    let one_word = words.len() >= 3 && words.iter().all(|w| *w == words[0]);
    let one_letter = letters.chars().count() >= 4 && letters.chars().all(|c| letters.starts_with(c));
    if letters.is_empty() || quiet && (stuck || one_word || one_letter || INVENTED.contains(&letters.as_str())) {
        return None;
    }
    Some(once.chars().take(TEXT_MAX).collect())
}

/// Without notes such as [BLANK_AUDIO] or ♪. One in round brackets or stars can also be meant, so it goes only if nothing
/// else stands in the line.
fn without_notes(line: &str) -> String {
    let line = line.replace(['♪', '♫', '♬'], " ");
    let others = strip(&line, &[('[', ']'), ('(', ')'), ('*', '*')]);
    if bare(&others).is_empty() { others } else { strip(&line, &[('[', ']')]) }
}

fn strip(line: &str, pairs: &[(char, char)]) -> String {
    let (mut out, mut rest) = (String::new(), line);
    while let Some((at, (open, close))) = rest.char_indices().find_map(|(i, c)| pairs.iter().find(|p| p.0 == c).map(|p| (i, *p))) {
        out.push_str(&rest[..at]);
        // "list[i]" is no note
        let alone = out.chars().next_back().is_none_or(char::is_whitespace);
        rest = &rest[at + open.len_utf8()..];
        let note = |n: &usize| *n >= 3 && *n <= 80 && rest[..*n].chars().all(|c| c.is_alphabetic() || " _-',.".contains(c));
        match rest.find(close).filter(|n| alone && note(n)) {
            Some(n) => rest = &rest[n + close.len_utf8()..],
            None => out.push(open),
        }
    }
    out + rest
}

fn sentences(text: &str) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    let (mut from, mut chars) = (0, text.char_indices().peekable());
    while let Some((i, c)) = chars.next() {
        let ends = match c {
            // not in 1.1.1.1
            '.' | '!' | '?' => chars.peek().is_none_or(|n| n.1.is_whitespace()),
            '。' | '！' | '？' => true,
            _ => false,
        };
        if ends {
            out.push(&text[from..i + c.len_utf8()]);
            from = i + c.len_utf8();
        }
    }
    out.push(&text[from..]);
    out.retain(|s| !s.trim().is_empty());
    out
}

/// A model can get stuck: a sentence that comes three times or more in a row is written once.
fn without_repeats(text: &str) -> String {
    let all = sentences(text);
    let runs = all.chunk_by(|a, b| bare(a) == bare(b));
    let once: String = runs.flat_map(|same| &same[..if same.len() >= 3 { 1 } else { same.len() }]).copied().collect();
    once.trim().to_string()
}

#[cfg(test)]
pub mod testutil;
#[cfg(test)]
mod tests;
