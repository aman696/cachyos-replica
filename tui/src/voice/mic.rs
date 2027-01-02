//! Records from the microphone for `/voice` and has the words read, on a thread of its own: opening a device and reading
//! can take seconds, and the screen must go on.
//!
//! The microphone is on only while its `Open` exists, and that lives on this one thread: it is dropped at the end of the
//! recording, before anything is read, and in every other case with the thread. Tests have their own microphone.

use super::{wav, Fail, Tools};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, SampleFormat, SizedSample};
use std::ffi::{c_char, c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(20);
/// A device that is open and sends nothing for this long is not there.
const DEAF: Duration = Duration::from_secs(3);
/// At the end of kestrel: how long the thread may take to close everything.
const PATIENCE: Duration = Duration::from_secs(3);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the microphone has heard up to now, in one channel.
#[derive(Default)]
pub struct Heard {
    sound: Mutex<Vec<f32>>,
    /// The bits of an f32: the loudest sample of the last piece, 1 being full.
    peak: AtomicU32,
    failed: Mutex<Option<String>>,
}

impl Heard {
    pub fn add(&self, piece: impl Iterator<Item = f32>) {
        let mut sound = lock(&self.sound);
        let from = sound.len();
        sound.extend(piece);
        let peak = sound[from..].iter().fold(0.0, |m: f32, x| m.max(x.abs()));
        self.peak.store(peak.to_bits(), Ordering::SeqCst);
    }

    pub fn fail(&self, why: String) {
        lock(&self.failed).get_or_insert(why);
    }

    pub fn peak(&self) -> f32 {
        f32::from_bits(self.peak.load(Ordering::SeqCst))
    }

    pub fn take_error(&self) -> Option<String> {
        lock(&self.failed).take()
    }

    pub fn take_sound(&self) -> Vec<f32> {
        std::mem::take(&mut *lock(&self.sound))
    }
}

/// An open microphone: dropping it closes it.
pub struct Open {
    pub rate: u32,
    pub stream: Box<dyn std::any::Any>,
}

pub trait Microphone: Send + Sync {
    fn open(&self, to: &Arc<Heard>) -> Result<Open, String>;
}

/// The default input of the sound system.
pub struct DefaultInput;

impl Microphone for DefaultInput {
    fn open(&self, to: &Arc<Heard>) -> Result<Open, String> {
        if cfg!(test) {
            return Err("a test does not open the real microphone".into());
        }
        // SAFETY: only sets the handler of this thread, and that one touches nothing of what it gets.
        unsafe { snd_lib_error_set_local(Some(quiet)) };
        // not default_host(), which panics without a sound system
        let host = cpal::available_hosts().first().ok_or(ErrorKind::HostUnavailable.into()).and_then(|id| cpal::host_from_id(*id)).map_err(explain)?;
        let device = host.default_input_device().ok_or("There is no microphone.")?;
        let kind = device.default_input_config().map_err(explain)?;
        let (rate, config) = (kind.sample_rate(), kind.config());
        let stream = match kind.sample_format() {
            SampleFormat::F32 => listen::<f32>(&device, config, to),
            SampleFormat::F64 => listen::<f64>(&device, config, to),
            SampleFormat::I8 => listen::<i8>(&device, config, to),
            SampleFormat::I16 => listen::<i16>(&device, config, to),
            SampleFormat::I24 => listen::<cpal::I24>(&device, config, to),
            SampleFormat::I32 => listen::<i32>(&device, config, to),
            SampleFormat::U8 => listen::<u8>(&device, config, to),
            SampleFormat::U16 => listen::<u16>(&device, config, to),
            other => return Err(format!("The microphone sends sound in a format that kestrel does not know ({}).", other)),
        };
        let stream = stream.and_then(|s| s.play().map(|()| s)).map_err(explain)?;
        Ok(Open { rate, stream: Box::new(stream) })
    }
}

fn listen<T: SizedSample + 'static>(device: &cpal::Device, config: cpal::StreamConfig, to: &Arc<Heard>) -> Result<cpal::Stream, cpal::Error>
where
    f32: FromSample<T>,
{
    let (heard, errors, channels) = (to.clone(), to.clone(), usize::from(config.channels).max(1));
    let mix = move |frame: &[T]| frame.iter().map(|s| f32::from_sample_(*s)).sum::<f32>() / channels as f32;
    device.build_input_stream(
        config,
        move |data: &[T], _: &_| heard.add(data.chunks_exact(channels).map(&mix)),
        move |e| {
            if !matches!(e.kind(), ErrorKind::Xrun | ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied) {
                errors.fail(explain(e));
            }
        },
        None,
    )
}

fn explain(e: cpal::Error) -> String {
    match e.kind() {
        ErrorKind::DeviceBusy => "The microphone is busy: another program is using it.".into(),
        ErrorKind::PermissionDenied => "kestrel may not use the microphone (permission denied).".into(),
        ErrorKind::HostUnavailable => "There is no sound system on this computer, so there is no microphone.".into(),
        _ => format!("The microphone cannot be used. Is one connected, and is the sound system running? ({})", crate::sanitize::clean(&e.to_string())),
    }
}

/// alsa-lib writes its errors to the terminal, right across the screen of kestrel. cpal returns them as well.
extern "C" fn quiet(_: *const c_char, _: c_int, _: *const c_char, _: c_int, _: *const c_char, _: *mut c_void) {}

type Handler = extern "C" fn(*const c_char, c_int, *const c_char, c_int, *const c_char, *mut c_void);

extern "C" {
    fn snd_lib_error_set_local(handler: Option<Handler>) -> Option<Handler>;
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    Opening,
    /// The microphone is on. `level`: 0 to 1.
    On { secs: f32, level: f32 },
    /// It is off, and whisper-cli works.
    Reading { secs: f32 },
    /// Thrown away, but the thread has not ended yet.
    Closing,
}

struct Shared {
    phase: Mutex<(Phase, Instant)>,
    heard: Arc<Heard>,
    done: AtomicBool,
    cancel: AtomicBool,
}

/// One recording, from opening the microphone to the text.
pub struct Session {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<Result<String, Fail>>>,
}

impl Session {
    pub fn start(mic: Arc<dyn Microphone>, tools: Tools) -> Result<Session, Fail> {
        tools.ready()?; // before anybody speaks for nothing
        let shared = Arc::new(Shared {
            phase: Mutex::new((Phase::Opening, Instant::now())),
            heard: Arc::default(),
            done: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
        });
        let s = shared.clone();
        let thread = std::thread::Builder::new().name("voice".into()).spawn(move || run(&*mic, &tools, &s)).map_err(|e| Fail::Broken(e.to_string()))?;
        Ok(Session { shared, thread: Some(thread) })
    }

    pub fn phase(&self) -> Phase {
        let (phase, since) = *lock(&self.shared.phase);
        let secs = since.elapsed().as_secs_f32();
        match phase {
            _ if self.shared.cancel.load(Ordering::SeqCst) => Phase::Closing,
            Phase::On { .. } => {
                // from -50 dB on, as loudness is heard
                let peak = f32::from_bits(self.shared.heard.peak.load(Ordering::SeqCst));
                Phase::On { secs, level: ((20.0 * peak.max(1e-6).log10() + 50.0) / 50.0).clamp(0.0, 1.0) }
            }
            Phase::Reading { .. } => Phase::Reading { secs },
            p => p,
        }
    }

    /// The user has said everything.
    pub fn finish(&self) {
        self.shared.done.store(true, Ordering::SeqCst);
    }

    /// Throw it away, also while it is being read.
    pub fn cancel(&self) {
        self.shared.cancel.store(true, Ordering::SeqCst);
    }

    /// The result, once.
    pub fn result(&mut self) -> Option<Result<String, Fail>> {
        let t = self.thread.take_if(|t| t.is_finished())?;
        let res = t.join().unwrap_or_else(|_| Err(Fail::Broken("the recording ended with an error".into())));
        Some(if self.shared.cancel.load(Ordering::SeqCst) { Err(Fail::Stopped) } else { res })
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.cancel();
        let until = Instant::now() + PATIENCE;
        while self.thread.as_ref().is_some_and(|t| !t.is_finished()) && Instant::now() < until {
            std::thread::sleep(POLL / 4);
        }
    }
}

fn run(mic: &dyn Microphone, tools: &Tools, s: &Shared) -> Result<String, Fail> {
    let Open { rate, stream } = mic.open(&s.heard).map_err(Fail::Broken)?;
    let t0 = Instant::now();
    *lock(&s.phase) = (Phase::On { secs: 0.0, level: 0.0 }, t0);
    let max = wav::MAX_SECS as usize * rate as usize;
    loop {
        if s.cancel.load(Ordering::SeqCst) {
            return Err(Fail::Stopped);
        }
        let (len, failed) = (lock(&s.heard.sound).len(), lock(&s.heard.failed).clone());
        match failed {
            Some(why) if len == 0 => return Err(Fail::Broken(why)),
            // unplugged: what was said before is still good
            Some(_) => break,
            None => {}
        }
        if s.done.load(Ordering::SeqCst) || len >= max || t0.elapsed().as_secs() >= u64::from(wav::MAX_SECS) {
            break;
        }
        if len == 0 && t0.elapsed() >= DEAF {
            return Err(Fail::Broken("No sound comes from the microphone. Is one connected and chosen in the sound settings?".into()));
        }
        std::thread::sleep(POLL);
    }
    drop(stream); // off, before anything else
    *lock(&s.phase) = (Phase::Reading { secs: 0.0 }, Instant::now());
    let mut sound = std::mem::take(&mut *lock(&s.heard.sound));
    sound.truncate(max);
    tools.transcribe(&wav::from_rate(&sound, rate), &s.cancel)
}
