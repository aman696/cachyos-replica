//! The models kestrel can run: the built-in ones, Strata run configs found in Qwen's folder, and the user's own list
//! (`models_file.rs`).

use super::launch::qwen_dir;
use super::models_file::{self, Entry, File};
use super::strata_cfg::{same_file, StrataCfg};
use super::DEFAULT_MODEL;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

/// The most that fits on the 8 GB GPU: 65,536 runs out of memory. With 41,600 tokens in it 618 MiB stay free.
const MIRO_CTX: u32 = 49_152;
const DEFAULT_MODELS_DIR: &str = "/mnt/shared/AI/models";
const MIROTHINKER_SCRIPT: &str = "run-mirothinker.sh";
const MIROTHINKER_FILE: &str = "mirothinker-v1.5-30b/MiroThinker-v1.5-30B.i1-IQ4_XS.gguf";

/// The run config of the launcher without --runcfg. This and other paths of run configs may be relative to `qwen_dir()`.
pub(super) const DEFAULT_CFG: &str = "results/bench/runcfg.json";
const ABLITERATED_CFG: &str = "strata-linux/install/strata-qwen4-35b-a3b-abliterated-huihui.json";
const FOUND_IN: &str = "strata-linux/install";

/// The most context that run-qwen4.sh gives a server; compact::COMPACT_AT fits it.
pub(super) const STRATA_CTX: u32 = 131_072;
pub(super) const BUILT_IN: [&str; 3] = ["qwen", "abliterated", "mirothinker"];

/// How to start a model.
#[derive(Clone, Debug, PartialEq)]
pub enum Start {
    /// Strata through run-qwen4.sh. Without a run config: the launcher's own default.
    Strata { runcfg: Option<PathBuf> },
    /// A bash script that runs llama-server: the context size is its first argument, PORT is in its environment, and
    /// the server's --alias is the model's id. `file`: the model file it uses, if known.
    LlamaServer { script: PathBuf, file: Option<PathBuf> },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    /// What the user types.
    pub name: String,
    pub description: String,
    /// `model` in API requests.
    pub id: String,
    pub abliterated: bool,
    pub start: Start,
    /// Context size in tokens.
    pub ctx: u32,
    /// Tokens in use that start compacting; 0 = compact::COMPACT_AT.
    pub compact_at: usize,
}

impl Default for Model {
    /// Normal Qwen.
    fn default() -> Self {
        Model {
            name: "qwen".into(),
            description: "Qwen4 35B, the normal model".into(),
            id: DEFAULT_MODEL.into(),
            abliterated: false,
            start: Start::Strata { runcfg: None },
            ctx: STRATA_CTX,
            compact_at: 0,
        }
    }
}

impl Model {
    /// The built-in abliterated Qwen (`--abliterated`).
    pub fn abliterated_qwen() -> Self {
        Model {
            name: "abliterated".into(),
            description: "Qwen4 35B without refusals (abliterated)".into(),
            abliterated: true,
            start: Start::Strata { runcfg: Some(ABLITERATED_CFG.into()) },
            ..Model::default()
        }
    }

    fn mirothinker(models_dir: &Path) -> Self {
        Model {
            name: "mirothinker".into(),
            description: "MiroThinker 1.5 30B, trained for web research (llama-server)".into(),
            id: "mirothinker-v1.5-30b".into(),
            abliterated: false,
            start: Start::LlamaServer { script: models_dir.join(MIROTHINKER_SCRIPT), file: Some(models_dir.join(MIROTHINKER_FILE)) },
            ctx: MIRO_CTX,
            compact_at: compact_at(MIRO_CTX),
        }
    }

    pub fn is_llama_server(&self) -> bool {
        matches!(self.start, Start::LlamaServer { .. })
    }

    /// Its run config, for a Strata model.
    pub(super) fn strata_cfg(&self, qwen: &Path) -> Option<PathBuf> {
        match &self.start {
            Start::Strata { runcfg } => Some(qwen.join(runcfg.as_deref().unwrap_or(Path::new(DEFAULT_CFG)))),
            Start::LlamaServer { .. } => None,
        }
    }

    /// Can it start at all? Asked before the running model is stopped for it.
    pub(super) fn check_files(&self, qwen: &Path) -> Result<(), String> {
        match &self.start {
            Start::Strata { .. } => StrataCfg::read(qwen, &self.strata_cfg(qwen).unwrap_or_default())?.check_files(),
            Start::LlamaServer { script, file } => match std::iter::once(script).chain(file).find(|p| !p.is_file()) {
                Some(p) => Err(format!("{} is missing", p.display())),
                None => Ok(()),
            },
        }
    }
}

/// Does a name, id, path or argument say that the model's refusals were removed?
pub(super) fn says_abliterated(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    ["abliterated", "uncensored", "obliterated"].iter().any(|w| t.contains(w))
}

/// The same for a path, also when it is a link to such a file.
pub(super) fn path_says_abliterated(p: &Path) -> bool {
    says_abliterated(&p.to_string_lossy()) || p.canonicalize().is_ok_and(|c| says_abliterated(&c.to_string_lossy()))
}

/// About 70% of the context, in whole thousands, but never more than usual; the usual limit when the context is the usual one.
fn compact_at(ctx: u32) -> usize {
    if ctx >= STRATA_CTX { 0 } else { (ctx as usize * 7 / 10 / 1000 * 1000).clamp(1000, crate::compact::COMPACT_AT) }
}

/// Every model that can be used now, normal Qwen first.
pub fn models() -> Vec<Model> {
    Places::from_env().catalog().models
}

/// Models that were found but cannot be used: name (or file) and why.
pub fn skipped_models() -> Vec<(String, String)> {
    Places::from_env().catalog().skipped
}

/// By its name, or by the beginning of it when only one model fits.
pub fn find_model(name: &str) -> Result<Model, String> {
    Places::from_env().catalog().find(name)
}

/// The model to start with when no option names one: `default` of models.toml, else normal Qwen.
pub fn default_model() -> Result<Model, String> {
    Places::from_env().catalog().default_model()
}

/// Where to look.
struct Places {
    qwen: PathBuf,
    models: PathBuf,
    user_file: Option<PathBuf>,
}

struct Catalog {
    models: Vec<Model>,
    skipped: Vec<(String, String)>,
    default: Option<String>,
}

impl Places {
    fn from_env() -> Self {
        let dir = |k: &str| env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        let data = dir("XDG_DATA_HOME").or(dir("HOME").map(|h| h.join(".local/share")));
        Places {
            qwen: qwen_dir(),
            models: crate::settings::get("KESTREL_MODELS_DIR").map(PathBuf::from).unwrap_or_else(|| DEFAULT_MODELS_DIR.into()),
            user_file: data.map(|d| d.join("kestrel/models.toml")),
        }
    }

    fn catalog(&self) -> Catalog {
        let mut c = Catalog { models: vec![Model::default(), Model::abliterated_qwen()], skipped: Vec::new(), default: None };
        let miro = Model::mirothinker(&self.models);
        c.add("mirothinker", miro.check_files(&self.qwen).map(|()| miro));
        let file = self.user_models(&mut c.skipped);
        c.default = file.default;
        for e in file.entries {
            c.add(&e.name, self.user_model(&e));
        }
        self.add_found(&mut c);
        c
    }

    fn user_models(&self, skipped: &mut Vec<(String, String)>) -> File {
        let Some(path) = &self.user_file else { return File::default() };
        let read = match fs::read_to_string(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return File::default(),
            Err(e) => Err(e.to_string()),
            Ok(text) => models_file::parse(&text),
        };
        read.unwrap_or_else(|why| {
            skipped.push((path.display().to_string(), why));
            File::default()
        })
    }

    /// `abliterated = false` in the file does not count when a name, path or id says otherwise.
    fn user_model(&self, e: &Entry) -> Result<Model, String> {
        let mut m = Model { name: e.name.clone(), description: e.description.clone(), ..Model::default() };
        let mut abliterated = e.abliterated || says_abliterated(&e.name) || e.id.as_deref().is_some_and(says_abliterated);
        if let Some(script) = &e.script {
            let text = fs::read(script).map_err(|err| format!("{}: {}", script.display(), err))?;
            abliterated |= path_says_abliterated(script) || says_abliterated(&String::from_utf8_lossy(&text));
            m.id = e.id.clone().unwrap_or_default();
            m.ctx = e.ctx.unwrap_or(65_536);
            m.start = Start::LlamaServer { script: script.clone(), file: None };
        } else {
            let runcfg = e.runcfg.clone().unwrap_or_default();
            let cfg = StrataCfg::read(&self.qwen, &self.qwen.join(&runcfg))?;
            cfg.check_files()?;
            abliterated |= path_says_abliterated(&self.qwen.join(&runcfg)) || cfg.says_abliterated();
            m.id = e.id.clone().or(cfg.model_name).unwrap_or(m.id);
            m.ctx = e.ctx.unwrap_or(STRATA_CTX);
            m.start = Start::Strata { runcfg: Some(runcfg) };
        }
        m.abliterated = abliterated;
        m.compact_at = compact_at(m.ctx);
        Ok(m)
    }

    /// Run configs in Strata's folder that no other model uses.
    fn add_found(&self, c: &mut Catalog) {
        let Ok(rd) = fs::read_dir(self.qwen.join(FOUND_IN)) else { return };
        let mut files: Vec<String> = rd.flatten().filter_map(|e| e.file_name().into_string().ok()).collect();
        files.sort();
        for f in files {
            let Some(stem) = f.strip_prefix("strata-").and_then(|s| s.strip_suffix(".json")) else { continue };
            let path = self.qwen.join(FOUND_IN).join(&f);
            if c.models.iter().filter_map(|m| m.strata_cfg(&self.qwen)).any(|p| same_file(&p, &path)) {
                continue;
            }
            let name = stem.strip_prefix("qwen4-35b-a3b-").filter(|n| !n.is_empty()).unwrap_or(stem);
            c.add(name, self.found_model(name, &path));
        }
    }

    fn found_model(&self, name: &str, path: &Path) -> Result<Model, String> {
        let cfg = StrataCfg::read(&self.qwen, path)?;
        cfg.check_files()?;
        let ctx = cfg.ctx().unwrap_or(STRATA_CTX).min(STRATA_CTX);
        Ok(Model {
            name: name.into(),
            description: format!("Strata run config {}", path.file_name().unwrap_or_default().to_string_lossy()),
            abliterated: path_says_abliterated(path) || cfg.says_abliterated(),
            id: cfg.model_name.unwrap_or_else(|| DEFAULT_MODEL.into()),
            start: Start::Strata { runcfg: Some(path.into()) },
            ctx,
            compact_at: compact_at(ctx),
        })
    }
}

impl Catalog {
    fn add(&mut self, name: &str, model: Result<Model, String>) {
        let ok = model.and_then(|m| {
            if self.models.iter().any(|o| o.name == m.name) {
                return Err("another model has this name".into());
            }
            // The alias is how a running llama-server is recognised.
            match self.models.iter().find(|o| o.is_llama_server() && m.is_llama_server() && o.id == m.id) {
                Some(o) => Err(format!("its id {} is that of {}", m.id, o.name)),
                None => Ok(m),
            }
        });
        match ok {
            Ok(m) => self.models.push(m),
            Err(why) => self.skipped.push((name.into(), why)),
        }
    }

    fn default_model(&self) -> Result<Model, String> {
        let Some(name) = &self.default else { return Ok(Model::default()) };
        self.find(name).map_err(|e| format!("the default model of models.toml: {}. Start another one with --model, for example --model qwen", e))
    }

    fn find(&self, name: &str) -> Result<Model, String> {
        let want = name.trim().to_lowercase();
        if let Some(m) = self.models.iter().find(|m| m.name.to_lowercase() == want) {
            return Ok(m.clone());
        }
        if let Some((n, why)) = self.skipped.iter().find(|(n, _)| n.to_lowercase() == want) {
            return Err(format!("the model {} cannot be used: {}", n, why));
        }
        let fits: Vec<&Model> = self.models.iter().filter(|m| !want.is_empty() && m.name.to_lowercase().starts_with(&want)).collect();
        if let [one] = fits[..] {
            return Ok(one.clone());
        }
        let names = |v: Vec<&Model>| v.iter().map(|m| m.name.as_str()).collect::<Vec<_>>().join(", ");
        if !fits.is_empty() {
            return Err(format!("{:?} fits more than one model: {}", name, names(fits)));
        }
        let broken: String = self.skipped.iter().filter(|(n, _)| n.ends_with(".toml")).map(|(n, why)| format!(" ({}: {})", n, why)).collect();
        Err(format!("no model {:?}; there are: {}{}", name, names(self.models.iter().collect()), broken))
    }
}

#[cfg(test)]
mod tests {
    use super::super::fakes::{temp_dir, write_cfg};
    use super::*;

    fn places(tag: &str) -> Places {
        let d = temp_dir(tag);
        write_cfg(&d, DEFAULT_CFG, "normal");
        write_cfg(&d, ABLITERATED_CFG, "plain-name");
        Places { qwen: d.clone(), models: d.join("models"), user_file: Some(d.join("models.toml")) }
    }
    fn names(c: &Catalog) -> Vec<&str> {
        c.models.iter().map(|m| m.name.as_str()).collect()
    }
    fn why<'a>(c: &'a Catalog, name: &str) -> &'a str {
        &c.skipped.iter().find(|(n, _)| n.ends_with(name)).unwrap_or_else(|| panic!("{} not in {:?}", name, c.skipped)).1
    }

    #[test]
    fn built_in_models() {
        let p = places("builtin");
        let c = p.catalog();
        assert_eq!(names(&c), ["qwen", "abliterated"]);
        assert!(why(&c, "mirothinker").contains("run-mirothinker.sh is missing"));
        assert!(c.find("miro").unwrap_err().contains("there are: qwen, abliterated"));
        assert!(c.find("mirothinker").unwrap_err().contains("is missing"));

        fs::create_dir_all(p.models.join(MIROTHINKER_FILE).parent().unwrap()).unwrap();
        fs::write(p.models.join(MIROTHINKER_SCRIPT), "").unwrap();
        assert!(why(&p.catalog(), "mirothinker").contains("gguf is missing"));
        fs::write(p.models.join(MIROTHINKER_FILE), "").unwrap();
        let c = p.catalog();
        assert!(c.skipped.is_empty(), "{:?}", c.skipped);
        let m = c.find("Miro").unwrap();
        assert!(m.is_llama_server() && !m.abliterated && m.compact_at == compact_at(MIRO_CTX) && m.ctx == MIRO_CTX);
        assert_eq!(c.find("qwen"), Ok(Model::default()));
        assert_eq!(c.find("ab"), Ok(Model::abliterated_qwen()));
        assert!(Model::abliterated_qwen().abliterated && !Model::default().abliterated && Model::default().compact_at == 0);
        assert!(c.find("").is_err());
        let _ = fs::remove_dir_all(&p.qwen);
    }

    #[test]
    fn found_run_configs() {
        let p = places("found");
        write_cfg(&p.qwen, "strata-linux/install/strata-qwen4-35b-a3b-custom-iq5.json", "iq5");
        write_cfg(&p.qwen, "strata-linux/install/strata-other.json", "Other-UNCENSORED");
        write_cfg(&p.qwen, "strata-linux/install/strata-gone.json", "gone");
        fs::remove_file(p.qwen.join("files/gone/trunk.gguf")).unwrap();
        fs::write(p.qwen.join("strata-linux/install/strata-bad.json"), "{").unwrap();
        fs::write(p.qwen.join("strata-linux/install/notes.json"), "{").unwrap();
        write_cfg(&p.qwen, "strata-linux/install/strata-qwen.json", "iq5");
        let c = p.catalog();
        assert_eq!(names(&c), ["qwen", "abliterated", "other", "custom-iq5"]);
        assert!(why(&c, "gone").contains("trunk.gguf is missing"));
        assert!(why(&c, "bad").contains("strata-bad.json"));
        assert_eq!(why(&c, "qwen"), "another model has this name");
        let m = c.find("custom").unwrap();
        assert!(!m.abliterated && m.id == "id-iq5" && m.ctx == 32_768 && m.compact_at == 22_000);
        assert!(c.find("other").unwrap().abliterated, "the model file says so");
        let _ = fs::remove_dir_all(&p.qwen);
    }

    #[test]
    fn the_default_model() {
        let p = places("default");
        write_cfg(&p.qwen, "strata-linux/install/strata-x.json", "x");
        assert_eq!(p.catalog().default_model(), Ok(Model::default()), "no file");
        for (text, name) in [("", "qwen"), ("default = \"x\"", "x"), ("default = \"abl\"", "abliterated"), ("default = \"own\"\n[model.own]\nruncfg = \"strata-linux/install/strata-x.json\"", "own")] {
            fs::write(p.user_file.as_ref().unwrap(), text).unwrap();
            assert_eq!(p.catalog().default_model().unwrap().name, name, "{}", text);
        }
        fs::write(p.user_file.as_ref().unwrap(), "default = \"gone\"").unwrap();
        let e = p.catalog().default_model().unwrap_err();
        assert!(e.contains("models.toml") && e.contains("no model \"gone\"") && e.contains("--model qwen"), "{}", e);
        let _ = fs::remove_dir_all(&p.qwen);
    }

    #[test]
    fn the_users_own_models() {
        let p = places("user");
        write_cfg(&p.qwen, "strata-linux/install/strata-x.json", "x");
        write_cfg(&p.qwen, "own/tuned.json", "tuned");
        for (f, text) in [("a.sh", "exec llama-server"), ("Foo-Obliterated.sh", ""), ("b.sh", "llama-server -m Foo-Uncensored.gguf")] {
            fs::write(p.qwen.join(f), text).unwrap();
        }
        std::os::unix::fs::symlink(p.qwen.join("Foo-Obliterated.sh"), p.qwen.join("link.sh")).unwrap();
        let d = p.qwen.display();
        let toml = format!(
            "[model.renamed]\nruncfg = \"strata-linux/install/strata-x.json\"\n[model.tuned]\nruncfg = \"{d}/own/tuned.json\"\nctx = 32768\nid = \"t\"\n\
             [model.a]\nscript = \"{d}/a.sh\"\nid = \"a\"\nctx = 40_000\ndescription = \"mine\"\n[model.a2]\nscript = \"{d}/a.sh\"\nid = \"a\"\n\
             [model.marked]\nscript = \"{d}/a.sh\"\nid = \"m\"\nabliterated = true\n\
             [model.by-path]\nscript = \"{d}/Foo-Obliterated.sh\"\nid = \"b\"\nabliterated = false\n\
             [model.by-link]\nscript = \"{d}/link.sh\"\nid = \"c\"\nabliterated = false\n\
             [model.by-text]\nscript = \"{d}/b.sh\"\nid = \"d\"\nabliterated = false\n\
             [model.by-id]\nscript = \"{d}/a.sh\"\nid = \"x-UnCensored\"\nabliterated = false\n\
             [model.abliterated-x]\nscript = \"{d}/a.sh\"\nid = \"e\"\nabliterated = false\n\
             [model.gone]\nscript = \"{d}/gone.sh\"\nid = \"g\"\n"
        );
        fs::write(p.user_file.as_ref().unwrap(), toml).unwrap();
        let c = p.catalog();
        assert_eq!(names(&c), ["qwen", "abliterated", "renamed", "tuned", "a", "marked", "by-path", "by-link", "by-text", "by-id", "abliterated-x"]);
        let of = |n: &str| c.find(n).unwrap();
        for n in ["marked", "by-path", "by-link", "by-text", "by-id", "abliterated-x"] {
            assert!(of(n).abliterated, "{}", n);
        }
        assert!(!of("a").abliterated && !of("renamed").abliterated && !of("tuned").abliterated);
        assert_eq!((of("a").ctx, of("a").compact_at, of("a").description.as_str()), (40_000, 28_000, "mine"));
        assert_eq!((of("tuned").ctx, of("tuned").id.as_str(), of("renamed").id.as_str()), (32_768, "t", "id-x"));
        assert_eq!(why(&c, "a2"), "its id a is that of a");
        assert!(why(&c, "gone").contains("gone.sh"));
        assert!(c.find("by").unwrap_err().contains("by-path, by-link, by-text, by-id"));

        fs::write(p.user_file.as_ref().unwrap(), "[model.a]\nfoo = 1\n").unwrap();
        let c = p.catalog();
        assert_eq!(names(&c), ["qwen", "abliterated", "x"], "the others still work");
        assert_eq!(c.default_model(), Ok(Model::default()));
        assert!(why(&c, "models.toml").starts_with("line 2: "));
        assert!(c.find("nope").unwrap_err().contains("line 2: "));
        let _ = fs::remove_dir_all(&p.qwen);
    }
}
