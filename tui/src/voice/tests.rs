use super::mic::{Phase, Session};
use super::testutil::*;
use super::*;
use crate::vision::testutil::Fakes;
use std::fs;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;

static GO: AtomicBool = AtomicBool::new(false);

fn wait(what: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(10);
    while !what() {
        assert!(Instant::now() < until, "waited too long");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn whisper_gets_the_sound_and_no_graphics_card() {
    let f = installed("cpu", "\n Switch on\x1b[2J the lamp.\n [BLANK_AUDIO]\n Then wait.\n");
    assert_eq!(tools(&f).transcribe(&speech(), &GO).unwrap(), "Switch on the lamp. Then wait.");
    let args: Vec<String> = f.read("args").lines().map(str::to_string).collect();
    let model = f.0.join("model");
    assert_eq!((args[0].as_str(), args[1].as_str(), args[2].as_str()), ("-m", model.to_str().unwrap(), "-f"));
    assert_eq!(args[4..9], ["-l", "auto", "-nt", "-np", "-t"]);
    assert!((1..=8).contains(&args[9].parse::<u32>().unwrap()) && args[10..] == ["-ng"], "{:?}", args);
    assert_eq!(wav::read(&fs::read(f.0.join("sound")).unwrap()).unwrap(), speech());
    assert_eq!(f.read("rights"), "600\n700\n");
    assert!(gone(&f));
    let env = f.read("env");
    for v in ["CUDA_VISIBLE_DEVICES=", "HIP_VISIBLE_DEVICES=", "GGML_VK_VISIBLE_DEVICES=", "VK_DRIVER_FILES=/nonexistent", "VK_ICD_FILENAMES=/nonexistent", "HOME=/nonexistent"] {
        assert!(env.lines().any(|l| l == v), "{} in {}", v, env);
    }
    assert!(!env.to_lowercase().contains("nvidia") && !env.contains("XDG_RUNTIME_DIR"), "{}", env);
}

#[test]
fn on_request_the_graphics_chip_of_the_processor_and_only_that() {
    let f = installed("vulkan", "Hello.");
    let icd = |name: &str, driver: &str| {
        let p = f.0.join(name);
        fs::write(&p, format!(r#"{{"ICD":{{"library_path":"{}"}}}}"#, driver)).unwrap();
        Some(p)
    };
    let amd = icd("radeon.json", "libvulkan_radeon.so");
    let mut t = tools(&f);
    t.vulkan = Vulkan::wanted("vulkan", amd.clone());
    assert_eq!(t.transcribe(&speech(), &GO).unwrap(), "Hello.");
    let env = f.read("env");
    let args = f.read("args").replace('\n', " ");
    assert!(!args.contains("-ng") && !args.contains("-dev"), "{}", args);
    for v in ["VK_DRIVER_FILES=", "VK_ICD_FILENAMES="] {
        assert!(env.contains(&format!("{}{}\n", v, amd.as_ref().unwrap().display())), "{}", env);
    }
    assert!(env.contains("CUDA_VISIBLE_DEVICES=\n") && !env.to_lowercase().contains("nvidia"), "{}", env);
    t.vulkan = Vulkan::wanted("vulkan1", amd);
    t.transcribe(&speech(), &GO).unwrap();
    assert!(f.read("args").ends_with("-dev\n1\n"));
    // it takes RAM, and that is watched
    t.free = || GIB;
    assert!(matches!(t.transcribe(&speech(), &GO), Err(Fail::Broken(w)) if w.contains("free RAM")));
    // the driver of another card: an error, and no other device takes its place
    fs::remove_file(f.0.join("runs")).unwrap();
    t = Tools { vulkan: Vulkan::wanted("vulkan", icd("nvidia.json", "libGLX_nvidia.so.0")), ..tools(&f) };
    assert!(matches!(t.transcribe(&speech(), &GO), Err(Fail::Broken(w)) if w.contains("NVIDIA")));
    assert!(f.read("runs").is_empty());
}

#[test]
fn what_is_missing_is_said_before_anything_runs() {
    let f = installed("missing", "x");
    let both = |t: Tools| {
        let e = t.transcribe(&speech(), &GO).unwrap_err();
        assert!(matches!(&e, Fail::Missing(w) if w.contains("KESTREL_WHISPER_CLI") && w.contains("KESTREL_WHISPER_MODEL")), "{:?}", e);
        e.to_string()
    };
    assert!(both(Tools { cli: None, ..tools(&f) }).contains("whisper-cli was not found"));
    assert!(both(Tools { model: None, ..tools(&f) }).contains("the model was not found"));
    assert!(both(Tools { model: Some(f.0.join("nothing.bin")), ..tools(&f) }).contains("the model was not found"));
    assert!(both(Tools { model: Some(f.0.clone()), ..tools(&f) }).contains("the model was not found"), "a folder");
    assert!(both(no_tools()).contains("and its model were not found"));
    assert!(matches!(Tools { free: || GIB, ..tools(&f) }.transcribe(&speech(), &GO), Err(Fail::Broken(w)) if w.contains("not enough free RAM for the speech model")));
    assert!(f.read("runs").is_empty());
}

#[test]
fn silence_and_wrong_lengths_do_not_start_it() {
    let f = installed("silence", " you");
    let t = tools(&f);
    let silent = |s: &[i16]| matches!(t.transcribe(s, &GO), Err(Fail::Nothing(w)) if w.contains("silent"));
    assert!(silent(&[0; 16_000]) && silent(&[-39; 16_000]));
    // the click of the key that ends it
    let mut click = [5; 16_000];
    click[14_000..14_800].fill(20_000);
    assert!(silent(&click));
    assert!(matches!(t.transcribe(&[900; 1000], &GO), Err(Fail::Nothing(w)) if w.contains("too short")));
    assert_eq!(t.transcribe(&vec![900; 121 * 16_000], &GO), Err(Fail::TooLong));
    assert!(f.read("runs").is_empty());
    // hardly anything to be heard: it runs, but "you" is what models invent. Said aloud it is a word
    assert!(matches!(t.transcribe(&[200; 16_000], &GO), Err(Fail::Nothing(w)) if w.contains("no words")));
    assert_eq!(f.read("runs"), "x\n");
    assert_eq!(t.transcribe(&speech(), &GO).unwrap(), "you");
}

#[test]
fn the_sound_goes_away_after_an_error_a_stop_and_a_panic() {
    let f = installed("error", "x").add(CLI, &format!("{}; echo 'error: failed to read the model' >&2; exit 3", HEARS));
    assert_eq!(tools(&f).transcribe(&speech(), &GO), Err(Fail::Broken("whisper-cli failed: error: failed to read the model".into())));
    assert!(gone(&f));

    let f = Fakes::new("voice-stop").add(CLI, HANGS);
    let stop = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            wait(|| !f.read("dir").is_empty());
            assert!(!gone(&f), "it is still being read");
            stop.store(true, Ordering::SeqCst);
        });
        assert_eq!(tools(&f).transcribe(&speech(), &stop), Err(Fail::Stopped));
    });
    assert!(gone(&f));

    let mut path = PathBuf::new();
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let s = Sound::new(&speech()).unwrap();
        path = s.path();
        assert!(path.is_file());
        panic!("expected in this test");
    }));
    let listed = |p: &Path| OPEN.lock().unwrap_or_else(PoisonError::into_inner).iter().any(|d| p.starts_with(d));
    assert!(res.is_err() && path.is_absolute() && !path.parent().unwrap().exists() && !listed(&path));
    // a release build drops nothing: there the hook does this with the list
    let s = Sound::new(&speech()).unwrap();
    assert!(listed(&s.path()));
    remove(&Mutex::new(vec![s.0 .0.clone()]));
    assert!(!s.path().exists());
}

#[test]
fn only_words_are_left() {
    let ok = |t: &str| words(t, true).unwrap_or_else(|| panic!("{:?}", t));
    assert_eq!(ok(" Hello there.\n\n How are\tyou?\n"), "Hello there. How are you?");
    assert_eq!(ok("read_audio_data: reading audio data from '/tmp/x' ...\n[Music]\n Open the file [BLANK_AUDIO] now. ♪\n (coughing)\n *sighs*"), "Open the file now.");
    // not everything in brackets is a note
    for text in ["Call main() and read list[i] twice.", "Set x (the first one) to 3.", "5 * 3 * 2 is 30.", "Ping 1.1.1.1 and 8.8.8.8 again.", "No. No. Do not.", "Ja, bitte schön.", "你好。请打开文件。"] {
        assert_eq!(ok(text), text);
    }
    for nothing in ["", " \n", "[BLANK_AUDIO]", " [ Silence ]\n (music)", "(upbeat music) (applause)", "*coughs*", "♪♪", ". . .", "..."] {
        assert_eq!((words(nothing, true), words(nothing, false)), (None, None), "{:?}", nothing);
    }
    // invented, unless somebody spoke
    for (text, said) in [
        (" you", "you"), ("Thank you.", "Thank you."), ("Thanks for watching!", "Thanks for watching!"), ("Thank you. Thank you. Thank you.", "Thank you."),
        ("no no no no", "no no no no"), ("ლლლლლ", "ლლლლლ"), ("谢谢。谢谢。谢谢。", "谢谢。"),
    ] {
        assert_eq!((words(text, true), words(text, false).as_deref()), (None, Some(said)));
    }
    assert_eq!(ok("Start it. Thank you. Thank you. Thank you. Thank you."), "Start it. Thank you.");
    assert_eq!(ok("\u{202e}abc\x07\x1b]0;title\x07 def"), "abc def");
    assert_eq!(ok(&(0..9000).map(|n| format!("w{} ", n)).collect::<String>()).chars().count(), TEXT_MAX);
}

fn session(mic: FakeMic, f: &Fakes) -> (Session, Arc<AtomicBool>) {
    let on = mic.on.clone();
    (Session::start(Arc::new(mic), tools(f)).unwrap(), on)
}
fn result(s: &mut Session) -> Result<String, Fail> {
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(r) = s.result() {
            return r;
        }
        assert!(Instant::now() < until, "no result in time");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_recording_becomes_text_and_the_microphone_is_off_before_that() {
    let f = installed("session", "Good morning.").add(CLI, &format!("while [ ! -e $D/go ]; do sleep 0.01; done; {}", HEARS));
    let (mut s, on) = session(FakeMic::hearing(1.0), &f);
    wait(|| matches!(s.phase(), Phase::On { .. }));
    assert!(on.load(Ordering::SeqCst) && matches!(s.phase(), Phase::On { level, .. } if level > 0.8 && level < 1.0), "{:?}", s.phase());
    std::thread::sleep(Duration::from_millis(100));
    assert!(s.result().is_none(), "it goes on until the user ends it");
    s.finish();
    wait(|| matches!(s.phase(), Phase::Reading { .. }));
    assert!(!on.load(Ordering::SeqCst));
    fs::write(f.0.join("go"), "").unwrap();
    assert_eq!(result(&mut s).unwrap(), "Good morning.");
    // 48 kHz became 16 kHz
    assert_eq!(wav::read(&fs::read(f.0.join("sound")).unwrap()).unwrap().len(), 16_000);
    assert!(gone(&f));
}

#[test]
fn it_ends_by_itself_after_two_minutes_of_sound() {
    let f = installed("long", "All of it.");
    let (mut s, on) = session(FakeMic::hearing(121.0), &f);
    assert_eq!(result(&mut s).unwrap(), "All of it.");
    assert!(!on.load(Ordering::SeqCst));
    assert_eq!(wav::read(&fs::read(f.0.join("sound")).unwrap()).unwrap().len(), 120 * 16_000);
}

#[test]
fn the_microphone_is_closed_in_every_case() {
    // thrown away
    let f = installed("closed", "Words.");
    let (mut s, on) = session(FakeMic::hearing(1.0), &f);
    wait(|| on.load(Ordering::SeqCst));
    s.cancel();
    assert_eq!((s.phase(), result(&mut s)), (Phase::Closing, Err(Fail::Stopped)));
    assert!(!on.load(Ordering::SeqCst) && f.read("runs").is_empty());
    // kestrel ends
    let (s, on) = session(FakeMic::hearing(1.0), &f);
    wait(|| on.load(Ordering::SeqCst));
    drop(s);
    assert!(!on.load(Ordering::SeqCst) && f.read("runs").is_empty());
    // unplugged: with something said before, and without
    let (mut s, on) = session(FakeMic { breaks: true, ..FakeMic::hearing(1.0) }, &f);
    assert_eq!(result(&mut s), Ok("Words.".into()));
    assert!(!on.load(Ordering::SeqCst));
    let (mut s, on) = session(FakeMic { breaks: true, sound: vec![], ..FakeMic::hearing(1.0) }, &f);
    assert_eq!(result(&mut s), Err(Fail::Broken("unplugged".into())));
    assert!(!on.load(Ordering::SeqCst));
    // open, but nothing comes
    let (mut s, on) = session(FakeMic { sound: vec![], ..FakeMic::hearing(1.0) }, &f);
    assert!(matches!(result(&mut s), Err(Fail::Broken(w)) if w.contains("No sound comes")));
    assert!(!on.load(Ordering::SeqCst));
    // busy
    let (mut s, _) = session(FakeMic { refuses: Some("The microphone is busy"), ..FakeMic::hearing(1.0) }, &f);
    assert_eq!(result(&mut s), Err(Fail::Broken("The microphone is busy".into())));
}

#[test]
fn leaving_while_it_is_read_stops_whisper_and_removes_the_sound() {
    let f = Fakes::new("voice-leave").add(CLI, HANGS);
    let (s, _) = session(FakeMic::hearing(1.0), &f);
    s.finish();
    wait(|| !f.read("dir").is_empty());
    assert!(!gone(&f));
    drop(s);
    assert!(gone(&f));
}

#[test]
fn nothing_is_recorded_when_it_cannot_be_read() {
    let mic = FakeMic::hearing(1.0);
    let opened = mic.opened.clone();
    assert!(matches!(Session::start(Arc::new(mic), no_tools()), Err(Fail::Missing(_))));
    assert_eq!(opened.load(Ordering::SeqCst), 0);
    // and no test ever gets the real one
    assert!(mic::Microphone::open(&mic::DefaultInput, &Arc::default()).is_err_and(|e| e.contains("test")));
}
