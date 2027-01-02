//! Where `kestrel setup` looks, and how it tries what it finds. A program that is tried runs like every helper of kestrel:
//! without network, with limits, and without a sight of the NVIDIA card (`vision/service.rs`).

use super::setup::State;
use crate::vision::service::{run_with, Job};
use crate::vision::{mem_available, reason, Vulkan, GIB};
use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::net::TcpStream;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

const TOOLS: &str = "/mnt/shared/AI/tools";
const MODELS: &str = "/mnt/shared/AI/models";
const SEARXNG: &str = "/mnt/shared/AI/searxng-host";
const VMS: &str = "/mnt/shared/AI/vm/cachy-m3";
/// Cloudflare WARP's proxy, the only way to the web.
const WARP: u16 = 40_000;
/// A program may lie this deep in the folder of tools.
const DEPTH: usize = 3;
/// Enough for a cold start from a slow drive.
const LIMIT: Duration = Duration::from_secs(20);

pub(super) struct Places {
    /// Folders with programs, the ones of PATH first.
    pub bin: Vec<PathBuf>,
    pub tools: PathBuf,
    pub models: PathBuf,
    /// Settings as kestrel reads them, and whether one is a variable.
    pub get: fn(&str) -> Option<OsString>,
    pub is_var: fn(&str) -> bool,
    pub icd: Option<Vulkan>,
    /// Call the programs, not only look for them.
    pub run: bool,
}

/// One file or folder that a feature needs.
pub(super) struct Part {
    pub key: &'static str,
    /// For the user, when there is none.
    pub what: &'static str,
    /// What can be used; None: nothing was found.
    pub pick: Option<PathBuf>,
    /// kestrel uses it already.
    pub used: bool,
    /// Why the one that is set now does not work.
    pub wrong: Option<String>,
    /// A variable says something else than `pick`, and it wins over the file.
    pub fixed: bool,
}

impl Places {
    pub fn here(run: bool) -> Places {
        let mut bin: Vec<PathBuf> = std::env::var_os("PATH").iter().flat_map(std::env::split_paths).filter(|p| p.is_absolute()).collect();
        bin.extend(std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/bin")));
        Places {
            bin,
            tools: TOOLS.into(),
            models: super::get("KESTREL_MODELS_DIR").map_or_else(|| MODELS.into(), PathBuf::from),
            get: super::get,
            is_var: |k| std::env::var_os(k).is_some(),
            icd: Vulkan::wanted("vulkan", super::get("KESTREL_VISION_VK_ICD").map(PathBuf::from)).ok().flatten(),
            run,
        }
    }

    /// The first that passes `test`: what is set, what kestrel takes without a setting (`usual`), or something of `found`.
    fn part(&self, key: &'static str, what: &'static str, usual: Option<PathBuf>, found: Vec<PathBuf>, test: &dyn Fn(&Path) -> Result<(), String>) -> Part {
        let set = (self.get)(key).map(PathBuf::from);
        let asked = set.is_some();
        let now = set.or(usual.filter(|p| p.exists()));
        let wrong = now.as_ref().and_then(|p| test(p).err().map(|e| format!("{}: {}", p.display(), e)));
        let used = now.is_some() && wrong.is_none();
        let pick = if used { now } else { found.into_iter().find(|p| test(p).is_ok()) };
        // what nobody asked for is not "on", so it cannot be broken
        Part { key, what, used, wrong: wrong.filter(|_| asked), fixed: !used && (self.is_var)(key), pick }
    }

    /// Programs with this name; builds for the NVIDIA card last.
    fn programs(&self, name: &str) -> Vec<PathBuf> {
        let mut all: Vec<PathBuf> = self.bin.iter().map(|d| d.join(name)).filter(|p| p.is_file()).collect();
        let mut found = Vec::new();
        below(&self.tools, DEPTH, &mut |p| {
            if p.file_name().is_some_and(|n| n == name) && p.is_file() {
                found.push(p.to_path_buf());
            }
        });
        found.sort_by_key(|p| (p.with_file_name("libggml-cuda.so").exists(), p.clone()));
        all.extend(found);
        all
    }

    fn usual(&self, name: &str) -> Option<PathBuf> {
        crate::mcp::on_path_in(&std::env::join_paths(&self.bin).ok()?, name)
    }

    /// Does this program answer? Its words, if it does.
    fn call(&self, prog: &Path, args: &[&str], icd: Option<&Vulkan>) -> Result<String, String> {
        is_ours(prog)?;
        if !self.run {
            return Ok(String::new());
        }
        let job = Job { prog, args: args.iter().map(OsString::from).collect(), limit: LIMIT, mem: 2 * GIB };
        let out = run_with(&job, icd.map(|v| (v.icd.as_path(), mem_available as fn() -> u64)), &AtomicBool::new(false))?;
        match out.ok {
            true => Ok(out.out + &out.err),
            false => Err(format!("it does not start: {}", reason(&(out.out + &out.err)))),
        }
    }

    pub fn program(&self, key: &'static str, name: &'static str, arg: &str) -> Part {
        self.part(key, name, self.usual(name), self.programs(name), &|p| self.call(p, &[arg], None).map(drop))
    }

    pub fn vision_cli(&self) -> Part {
        self.program("KESTREL_VISION_CLI", "llama-mtmd-cli", "--version")
    }

    pub fn embed_server(&self) -> Part {
        let mut p = self.program("KESTREL_EMBED_SERVER", "llama-server", "--version");
        // the one on PATH is not taken by itself: finding by meaning has no usual program
        p.used &= (self.get)(p.key).is_some();
        p
    }

    /// A model file whose name has all of `words`. `mmproj`: the one with the image part.
    pub fn model(&self, key: &'static str, what: &'static str, words: &[&str], mmproj: bool) -> Part {
        let mut found: Vec<PathBuf> = fs::read_dir(&self.models).into_iter().flatten().flatten().map(|e| e.path()).collect();
        found.retain(|p| {
            let n = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
            (n.ends_with(".gguf") || n.ends_with(".bin")) && words.iter().all(|w| n.contains(w)) && n.contains("mmproj") == mmproj
        });
        found.sort();
        let usual = crate::vision::usual_file(key).map(|f| self.models.join(f));
        self.part(key, what, usual, found, &is_model)
    }

    pub fn rapidocr(&self) -> Part {
        let test = |d: &Path| self.call(&d.join("bin/python"), &["-I", "-c", "import rapidocr, onnxruntime"], None).map(drop);
        let has_it = |d: &Path| subdirs(&d.join("lib")).iter().any(|l| l.join("site-packages/rapidocr").is_dir());
        let found = subdirs(&self.tools).into_iter().filter(|d| has_it(d)).collect();
        self.part("KESTREL_RAPIDOCR_DIR", "a Python folder with RapidOCR", Some(self.tools.join("rapidocr")), found, &test)
    }

    /// Does the build know the graphics chip?
    fn sees(&self, cli: &Path, v: &Vulkan) -> Result<(), String> {
        if !self.run {
            is_ours(cli)?;
            return if cli.with_file_name("libggml-vulkan.so").exists() { Ok(()) } else { Err("a build without Vulkan".into()) };
        }
        let list = self.call(cli, &["--list-devices"], Some(v))?;
        match list.lines().any(|l| l.trim_start().starts_with(&format!("{}:", v.device))) {
            true => Ok(()),
            false => Err(format!("{} shows no {}", cli.display(), v.device)),
        }
    }

    pub fn chip(&self) -> State {
        const KEY: &str = "KESTREL_VISION_DEVICE";
        let asked = (self.get)(KEY).map(|v| v.to_string_lossy().into_owned());
        let icd = (self.get)("KESTREL_VISION_VK_ICD").map(PathBuf::from);
        let on = match Vulkan::wanted(asked.as_deref().unwrap_or_default(), icd) {
            Ok(v) => v,
            Err(e) => return State::Broken(e, Vec::new()),
        };
        let cli = self.vision_cli();
        if let Some(v) = &on {
            return match cli.pick.as_ref().filter(|_| cli.used) {
                None => State::Broken("there is no llama-mtmd-cli that works".into(), Vec::new()),
                Some(p) => self.sees(p, v).map_or_else(|e| State::Broken(e, Vec::new()), |()| State::On(format!("{} of {}", v.device, p.display()))),
            };
        }
        let Some(v) = &self.icd else { return State::Missing("Mesa's Vulkan driver for AMD (vulkan-radeon)".into()) };
        let now = cli.pick.clone().filter(|_| cli.used);
        let Some(p) = now.iter().chain(&self.programs("llama-mtmd-cli")).find(|p| self.sees(p, v).is_ok()).cloned() else {
            return State::Missing("a llama-mtmd-cli with Vulkan".into());
        };
        let mut set = vec![("vision_device".to_string(), "vulkan".to_string())];
        if now.as_ref() != Some(&p) {
            set.push(("vision_cli".into(), p.display().to_string()));
        }
        let what = format!("{}; needs 1 GiB more free RAM than the CPU", p.display());
        match [KEY, "KESTREL_VISION_CLI"].iter().find(|k| (self.is_var)(k) && set.iter().any(|s| super::file::name_of(k).as_ref() == Some(&s.0))) {
            Some(k) => State::ByHand(format!("{}; the variable {} is set where you started kestrel, and it wins over settings.toml", what, k)),
            None => State::Off(what, set),
        }
    }

    /// Something that is on as soon as it is on PATH.
    pub fn on_path(&self, name: &str, arg: &str) -> State {
        let Some(p) = self.usual(name) else { return State::Missing(format!("{} on PATH", name)) };
        self.call(&p, &[arg], None).map_or_else(|e| State::Broken(format!("{}: {}", p.display(), e), Vec::new()), |_| State::On(p.display().to_string()))
    }

    /// Type errors after edits. Off until it is turned on, also when a server is there: it takes much memory.
    pub fn language_servers(&self) -> State {
        const KEY: &str = "KESTREL_LSP";
        let set = (self.get)(KEY).map(|v| v.to_string_lossy().into_owned());
        let on = set.as_deref().is_some_and(crate::agent::lsp::is_on);
        let found = crate::agent::lsp::installed(&std::env::join_paths(&self.bin).unwrap_or_default());
        // pyright-langserver has no call that only answers; a server that fails is dropped with a line for the user
        let names = found.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("; ");
        match (found.is_empty(), on) {
            (true, false) => State::Missing("rust-analyzer or pyright-langserver on PATH".into()),
            (true, true) => State::Broken("neither rust-analyzer nor pyright-langserver is on PATH".into(), Vec::new()),
            (false, true) => State::On(names),
            (false, false) if (self.is_var)(KEY) => State::ByHand(format!("{}; the variable {} is set where you started kestrel, and it wins over settings.toml", names, KEY)),
            (false, false) => State::Off(format!("{}; takes up to 2 GiB of RAM for Rust, 1 GiB for Python", names), vec![("lsp".to_string(), "on".to_string())]),
        }
    }

    pub fn computer_use(&self) -> State {
        const NAME: &str = "computer-use-linux";
        match self.on_path(NAME, "--help") {
            State::Missing(what) => {
                let mut there = None;
                below(&self.tools.join(NAME), DEPTH, &mut |p| there = there.take().or(p.is_file().then(|| p.to_path_buf())));
                there.map_or(State::Missing(what), |p| State::ByHand(format!("in {}, but not on PATH as {}; see docs/usage/computer-use.md", p.parent().unwrap_or(&p).display(), NAME)))
            }
            s => s,
        }
    }

    pub fn mouse(&self) -> State {
        if crate::mcp::pointer_there() {
            return State::On("kestrel's own pointer on this desktop".into());
        }
        let dev = Path::new("/dev/uinput");
        match fs::OpenOptions::new().write(true).open(dev) {
            Ok(_) => State::On(dev.display().to_string()),
            Err(_) => State::Missing("a desktop that lets kestrel have a pointer, such as Hyprland. Buttons by name work without it".into()),
        }
    }

    pub fn search(&self) -> State {
        let dir = std::env::var_os("SEARXNG_HOST_DIR").map_or_else(|| PathBuf::from(SEARXNG), PathBuf::from);
        let there = ["venv/bin/python", "settings.yml"].iter().all(|f| dir.join(f).exists());
        let warp = TcpStream::connect_timeout(&([127, 0, 0, 1], WARP).into(), Duration::from_millis(500)).is_ok();
        match (there, warp) {
            (false, _) => State::Missing(format!("SearXNG in {} (scripts/install-searxng-host.sh)", dir.display())),
            (_, false) => State::Broken(format!("Cloudflare WARP does not answer on 127.0.0.1:{}, and without it there is no web. Try: warp-cli connect", WARP), Vec::new()),
            _ => State::On("SearXNG and Cloudflare WARP".into()),
        }
    }

    pub fn vm(&self) -> State {
        let kvm = fs::OpenOptions::new().read(true).write(true).open("/dev/kvm").is_ok();
        let tor = subdirs(Path::new(VMS)).iter().any(|d| d.file_name().is_some_and(|n| n.to_string_lossy().starts_with("base-tor-")));
        let parts = [(kvm, "/dev/kvm"), (self.usual("qemu-system-x86_64").is_some(), "qemu-system-x86_64"), (self.usual("tor").is_some(), "tor"), (tor, "the images in /mnt/shared/AI/vm/cachy-m3")];
        let missing: Vec<&str> = parts.iter().filter(|p| !p.0).map(|p| p.1).collect();
        if missing.is_empty() { State::On("KVM, QEMU, Tor and the images (their hashes are checked at each start)".into()) } else { State::Missing(missing.join("; ")) }
    }
}

/// The folders in `dir`, sorted. Links are not followed.
fn subdirs(dir: &Path) -> Vec<PathBuf> {
    let all = fs::read_dir(dir).into_iter().flatten().flatten();
    let mut v: Vec<PathBuf> = all.filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()).collect();
    v.sort();
    v
}

/// Every file in `dir` and up to `depth` folders below it, without those of Python environments.
fn below(dir: &Path, depth: usize, f: &mut dyn FnMut(&Path)) {
    if dir.join("pyvenv.cfg").exists() {
        return;
    }
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        match e.file_type() {
            Ok(t) if t.is_dir() && depth > 1 => below(&e.path(), depth - 1, f),
            Ok(t) if !t.is_dir() => f(&e.path()),
            _ => {}
        }
    }
}

/// May this program be started? Only one that belongs to the user or the system, and that nobody else can change.
pub(crate) fn is_ours(p: &Path) -> Result<(), String> {
    if !p.is_absolute() {
        return Err("not a full path".into());
    }
    let m = fs::metadata(p).map_err(|_| "it is not there".to_string())?;
    if !m.is_file() || m.permissions().mode() & 0o111 == 0 {
        return Err("it is not a program".into());
    }
    let me = fs::metadata("/proc/self").map(|m| m.uid()).unwrap_or(0);
    let real = fs::canonicalize(p).map_err(|e| e.to_string())?;
    let safe = |p: &Path| fs::metadata(p).is_ok_and(|m| (m.uid() == me || m.uid() == 0) && m.permissions().mode() & 0o002 == 0);
    match safe(&real) && real.parent().is_none_or(safe) {
        true => Ok(()),
        false => Err("somebody else could change it, so it is not started".into()),
    }
}

/// By its first bytes: a model of llama.cpp or whisper.cpp.
fn is_model(p: &Path) -> Result<(), String> {
    let mut head = [0; 4];
    match fs::File::open(p).and_then(|mut f| f.read_exact(&mut head)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err("it is not there".into()),
        Err(e) => Err(e.to_string()),
        Ok(()) if [*b"GGUF", *b"lmgg", *b"TZF3"].contains(&head) => Ok(()),
        Ok(()) => Err("it is not a model file".into()),
    }
}
