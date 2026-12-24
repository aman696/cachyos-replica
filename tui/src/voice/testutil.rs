//! A pretend whisper-cli and a pretend microphone.

use super::mic::{Heard, Microphone, Open};
use super::*;
use crate::vision::testutil::Fakes;
use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// Keeps the arguments, the environment, the sound and the rights of its file; says $D/answer.
pub const HEARS: &str = "echo x >> $D/runs; printf '%s\\n' \"$@\" > $D/args; env > $D/env; echo 'read_audio_data: reading audio data' >&2
while [ $# -gt 0 ]; do case $1 in -f) cp \"$2\" $D/sound; stat -c %a \"$2\" \"$(dirname \"$2\")\" > $D/rights; dirname \"$2\" > $D/dir;; esac; shift; done
cat $D/answer";
/// Never ends; its folder of the sound is in $D/dir.
pub const HANGS: &str = "dirname \"$4\" > $D/dir.new; mv $D/dir.new $D/dir; exec sleep 60";

pub fn installed(tag: &str, answer: &str) -> Fakes {
    let f = Fakes::new(&format!("voice-{}", tag)).add(CLI, HEARS);
    fs::write(f.0.join("answer"), answer).unwrap();
    f
}

pub fn tools(f: &Fakes) -> Tools {
    let there = |n: &str| Some(f.0.join(n)).filter(|p| p.exists());
    Tools { cli: there(CLI), model: there("model"), vulkan: Ok(None), free: || 8 * GIB }
}

/// Nothing is installed.
pub fn no_tools() -> Tools {
    Tools { cli: None, model: None, vulkan: Ok(None), free: || 8 * GIB }
}

/// A sine in one channel.
pub fn tone(rate: u32, hz: f64, secs: f64, loud: f64) -> Vec<f32> {
    let n = (f64::from(rate) * secs) as usize;
    (0..n).map(|n| ((std::f64::consts::TAU * hz * n as f64 / f64::from(rate)).sin() * loud) as f32).collect()
}

/// 1 s at 16 kHz that is loud enough for words.
pub fn speech() -> Vec<i16> {
    wav::from_rate(&tone(wav::RATE, 300.0, 1.0, 0.5), wav::RATE)
}

/// The folder of the sound has gone.
pub fn gone(f: &Fakes) -> bool {
    let dir = f.read("dir");
    assert!(dir.trim().contains("kestrel-"), "whisper-cli has never run: {:?}", dir);
    !std::path::Path::new(dir.trim()).exists()
}

/// Hears `sound` at once, 48 kHz.
pub struct FakeMic {
    pub sound: Vec<f32>,
    pub refuses: Option<&'static str>,
    /// Fails after the sound.
    pub breaks: bool,
    pub on: Arc<AtomicBool>,
    pub opened: Arc<AtomicUsize>,
}

impl FakeMic {
    pub fn hearing(secs: f64) -> FakeMic {
        FakeMic { sound: tone(48_000, 440.0, secs, 0.5), refuses: None, breaks: false, on: Arc::default(), opened: Arc::default() }
    }
}

struct Closes(Arc<AtomicBool>);

impl Drop for Closes {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl Microphone for FakeMic {
    fn open(&self, to: &Arc<Heard>) -> Result<Open, String> {
        self.opened.fetch_add(1, Ordering::SeqCst);
        if let Some(why) = self.refuses {
            return Err(why.into());
        }
        self.on.store(true, Ordering::SeqCst);
        if !self.sound.is_empty() {
            to.add(self.sound.iter().copied());
        }
        if self.breaks {
            to.fail("unplugged".into());
        }
        Ok(Open { rate: 48_000, stream: Box::new(Closes(self.on.clone())) })
    }
}
