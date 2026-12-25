use super::*;
use crate::vision::testutil::Fakes;
use std::ffi::OsString;
use std::fs;
use std::sync::Mutex;

/// The settings that the present test plays. Tests of this file hold ALONE.
static SAVED: Mutex<Vec<(&str, String, bool)>> = Mutex::new(Vec::new());
static ALONE: Mutex<()> = Mutex::new(());

fn saved(k: &str) -> Option<OsString> {
    SAVED.lock().unwrap().iter().find(|s| s.0 == k).map(|s| s.1.clone().into())
}
fn is_var(k: &str) -> bool {
    SAVED.lock().unwrap().iter().any(|s| s.0 == k && s.2)
}
fn set(all: &[(&'static str, String, bool)]) {
    *SAVED.lock().unwrap() = all.to_vec();
}

/// Tools and models as they lie on a laptop, and nothing on PATH.
fn laptop(tag: &str) -> (Fakes, Places) {
    let f = Fakes::new(&format!("setup-{}", tag));
    for d in ["bin", "tools/llama/x", "tools/other", "tools/whisper", "tools/rapidocr/bin", "tools/rapidocr/lib/python3.12/site-packages/rapidocr", "models"] {
        fs::create_dir_all(f.0.join(d)).unwrap();
    }
    let f = f
        .add("tools/llama/x/llama-mtmd-cli", "[ \"$1\" = --list-devices ] && { echo '  Vulkan0: AMD Radeon'; exit; }; [ \"$1\" = --version ]")
        .add("tools/llama/x/llama-server", "echo x >> $D/served; [ \"$1\" = --version ]")
        .add("tools/whisper/whisper-cli", "[ \"$1\" = --help ]")
        .add("tools/other/run-me", "echo x > $D/ran")
        .add("tools/rapidocr/bin/python", "[ \"$1\" = -I ]");
    for m in ["Qwen3VL-4B-Instruct-Q4_K_M.gguf", "mmproj-Qwen3VL-4B-Instruct-F16.gguf", "embeddinggemma.gguf"] {
        fs::write(f.0.join("models").join(m), "GGUF and more").unwrap();
    }
    fs::write(f.0.join("models/ggml-small.bin"), "lmgg and more").unwrap();
    let p = Places { bin: vec![f.0.join("bin")], tools: f.0.join("tools"), models: f.0.join("models"), get: saved, is_var, icd: None, run: true };
    set(&[]);
    (f, p)
}

fn state(p: &Places, name: &str) -> State {
    rows(p).into_iter().find(|r| r.name == name).unwrap().state
}

#[test]
fn what_is_found_is_off_until_it_is_set() {
    let _one = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let (f, p) = laptop("off");
    let path = |s: &str| f.0.join(s).display().to_string();
    let State::Off(what, s) = state(&p, "Voice") else { panic!() };
    assert_eq!(s, [("whisper_cli".to_string(), path("tools/whisper/whisper-cli")), ("whisper_model".into(), path("models/ggml-small.bin"))]);
    assert!(what.contains("whisper-cli") && what.contains("ggml-small.bin"));
    // the usual model files need no setting
    let State::Off(_, s) = state(&p, "Pictures") else { panic!() };
    assert_eq!(s, [("vision_cli".to_string(), path("tools/llama/x/llama-mtmd-cli"))]);
    assert!(matches!(state(&p, "Finding by meaning"), State::Off(_, s) if s.len() == 2));
    assert_eq!(state(&p, "Careful reader"), State::Missing("PaddleOCR-VL model; its mmproj file".into()));
    // it lies where kestrel takes it from anyway
    assert_eq!(state(&p, "Scans"), State::On("rapidocr".into()));
    assert!(matches!(state(&p, "Radeon for pictures"), State::Missing(w) if w.contains("vulkan-radeon")));
    assert!(!f.0.join("ran").exists(), "no other program is started");

    set(&[("KESTREL_WHISPER_CLI", path("tools/whisper/whisper-cli"), false), ("KESTREL_WHISPER_MODEL", path("models/ggml-small.bin"), false)]);
    assert_eq!(state(&p, "Voice"), State::On("whisper-cli; ggml-small.bin".into()));
}

#[test]
fn what_is_on_but_broken_is_said_and_can_be_repaired() {
    let _one = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let (f, p) = laptop("broken");
    let f = f.add("bad-cli", "echo 'error: no such library' >&2; exit 1");
    let good = ("KESTREL_WHISPER_MODEL", f.0.join("models/ggml-small.bin").display().to_string(), false);
    for (cli, why) in [("bad-cli", "no such library"), ("gone", "not there"), ("models/ggml-small.bin", "not a program")] {
        set(&[("KESTREL_WHISPER_CLI", f.0.join(cli).display().to_string(), false), good.clone()]);
        let State::Broken(w, s) = state(&p, "Voice") else { panic!("{}", cli) };
        assert!(w.contains(why) && s.len() == 1 && s[0].1.ends_with("whisper/whisper-cli"), "{} {:?}", w, s);
    }
    // a variable wins over the file, so the file cannot repair it
    set(&[("KESTREL_WHISPER_CLI", f.0.join("gone").display().to_string(), true), good]);
    assert!(matches!(state(&p, "Voice"), State::Broken(w, s) if s.is_empty() && w.contains("KESTREL_WHISPER_CLI is set")));
    // a file that is no model
    fs::write(f.0.join("models/ggml-small.bin"), "<html>").unwrap();
    set(&[]);
    assert!(matches!(state(&p, "Voice"), State::Missing(w) if w.contains("whisper model")));
}

#[test]
fn a_program_that_others_can_change_is_not_started() {
    use std::os::unix::fs::PermissionsExt;
    let _one = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let (f, p) = laptop("others");
    let server = f.0.join("tools/llama/x/llama-server");
    fs::set_permissions(&server, fs::Permissions::from_mode(0o777)).unwrap();
    assert!(matches!(state(&p, "Finding by meaning"), State::Missing(_)) && !f.0.join("served").exists());
}

#[test]
fn without_a_run_no_program_is_called() {
    let _one = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let (f, mut p) = laptop("look");
    p.run = false;
    assert!(matches!(state(&p, "Finding by meaning"), State::Off(..)) && !f.0.join("served").exists());
}

#[test]
fn the_nvidia_build_comes_last() {
    let _one = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let (f, p) = laptop("cuda");
    fs::create_dir_all(f.0.join("tools/a")).unwrap();
    fs::write(f.0.join("tools/a/libggml-cuda.so"), "").unwrap();
    let f = f.add("tools/a/llama-server", "exit 0");
    assert!(matches!(state(&p, "Finding by meaning"), State::Off(_, s) if s[0].1.ends_with("llama/x/llama-server")));
    drop(f);
}

fn some_rows() -> Vec<Row> {
    let s = |k: &str, v: &str| (k.to_string(), v.to_string());
    let r = |name, state| Row { name, gives: "gives", state };
    vec![
        r("one", State::Off("a".into(), vec![s("vision_cli", "/a")])),
        r("two", State::On("b".into())),
        r("three", State::Broken("c".into(), vec![s("ocr_model", "/c")])),
        r("four", State::Missing("d \x1b[2J".into())),
        r("five", State::Off("e".into(), vec![s("vision_cli", "/a"), s("vision_device", "vulkan")])),
        r("six", State::Broken("f".into(), Vec::new())),
    ]
}

#[test]
fn the_numbers_of_the_list_are_those_of_the_answer() {
    let rows = some_rows();
    let t = table(&rows);
    let at = |s: &str| t.find(s).unwrap_or_else(|| panic!("{} in {}", s, t));
    assert!(at("ON\n") < at("ON, BUT") && at("1. three") < at("FOUND, BUT OFF") && at("2. one") < at("3. five") && at("3. five") < at("MISSING"), "{}", t);
    assert!(!t.contains('\x1b') && t.contains("Found instead: /c"));
    let keys = |answer: &str| wanted(&rows, &chosen(answer, 3).unwrap()).into_iter().map(|s| s.0).collect::<Vec<_>>();
    assert_eq!(keys("1"), ["ocr_model"]);
    assert_eq!(keys("2, 3"), ["vision_cli", "vision_device"], "a shared one once");
    assert_eq!(keys("y"), ["ocr_model", "vision_cli", "vision_device"]);
    assert!(["", "no", "q", "\x1b\n"].iter().all(|a| keys(a).is_empty()));
    for bad in ["4", "0", "1 x", "yes please", "-1"] {
        assert_eq!(chosen(bad, 3), None, "{}", bad);
    }
}

#[test]
fn the_table_fits_a_small_terminal() {
    let rows = [Row { name: "Radeon for pictures", gives: "pictures are read on the AMD graphics chip, not on the CPU", state: State::Off("a.gguf; needs 1 GiB more free RAM than the CPU has".into(), vec![("a".into(), "b".into())]) }];
    let t = fitted(&table(&rows), 60);
    assert!(t.lines().all(|l| l.chars().count() <= 60), "{}", t);
    let t = fitted(&table(&rows), 80);
    assert!(t.lines().skip(2).all(|l| l.starts_with(&" ".repeat(25))), "all under the second column: {}", t);
}

#[test]
fn the_file_is_private_and_keeps_its_other_lines() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fakes::new("setup-write");
    let path = f.0.join("new/kestrel/settings.toml");
    let one = |k: &str, v: &str| vec![(k.to_string(), v.to_string())];
    write(&path, &one("ocr_model", "/m")).unwrap();
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(&path), mode(path.parent().unwrap())), (0o600, 0o700));
    write(&path, &one("embed_model", "/e")).unwrap();
    let t = fs::read_to_string(&path).unwrap();
    assert!(t.contains("ocr_model = \"/m\"\nembed_model = \"/e\"\n"), "{}", t);
    // a wrong file is not touched
    fs::write(&path, "nonsense").unwrap();
    assert!(write(&path, &one("ocr_model", "/m")).is_err() && fs::read_to_string(&path).unwrap() == "nonsense");
    assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1, "nothing left behind");
}
