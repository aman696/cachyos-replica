//! Which model a running server has, by the command lines of its processes, and whether it is the wanted one.

use super::gate::{find_listener_pid, is_llama_server, is_strata_server, process_tree, read_cmdline};
use super::launch::LOW_RAM_FLAG;
use super::models::{path_says_abliterated, says_abliterated, Model, Start};
use super::strata_cfg::StrataCfg;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Kind {
    Strata,
    LlamaServer,
    Unknown,
}

pub(super) struct Running {
    pub(super) kind: Kind,
    pub(super) listener: u32,
    cmds: Vec<Vec<String>>,
    /// Strata's run config, for when its engine process is not there (unloaded, or being started again).
    cfg: Option<StrataCfg>,
}

/// The value of `key` in a command line: `key value` or `key=value`.
fn value_of<'a>(cmd: &'a [String], key: &str) -> Option<&'a str> {
    cmd.iter().enumerate().find_map(|(i, a)| match a.strip_prefix(key)? {
        "" => cmd.get(i + 1).map(String::as_str),
        rest => rest.strip_prefix('='),
    })
}

impl Running {
    /// The server on `port`; None when nothing of this user listens there.
    pub(super) fn on(port: u16) -> Option<Self> {
        let listener = find_listener_pid(port)?;
        let cmds: Vec<Vec<String>> = process_tree(listener).into_iter().filter_map(|p| read_cmdline(p).ok()).collect();
        Some(Self::from_cmds(listener, cmds))
    }

    fn from_cmds(listener: u32, cmds: Vec<Vec<String>>) -> Self {
        let server = cmds.iter().find(|c| is_strata_server(c));
        let kind = match server {
            Some(_) => Kind::Strata,
            None if cmds.iter().any(|c| is_llama_server(c)) => Kind::LlamaServer,
            None => Kind::Unknown,
        };
        let cfg = server.and_then(|c| value_of(c, "--config")).and_then(|p| StrataCfg::read(Path::new("."), Path::new(p)).ok());
        Running { kind, listener, cmds, cfg }
    }

    /// The process that has the model: Strata's engine or llama-server.
    fn engine(&self) -> Option<&Vec<String>> {
        self.cmds.iter().find(|c| match self.kind {
            Kind::Strata => value_of(c, "--native").is_some(),
            Kind::LlamaServer => is_llama_server(c),
            Kind::Unknown => false,
        })
    }

    fn value(&self, key: &str) -> Option<&str> {
        match (self.engine(), &self.cfg) {
            (Some(c), _) => value_of(c, key),
            (None, Some(cfg)) => cfg.value(key),
            (None, None) => None,
        }
    }

    /// Only the names tell this, so every argument of every process counts, also where a link leads.
    fn abliterated(&self) -> bool {
        let named = |a: &String| says_abliterated(a) || (Path::new(a).is_absolute() && path_says_abliterated(Path::new(a)));
        self.cmds.iter().flatten().any(named) || self.cfg.as_ref().is_some_and(StrataCfg::says_abliterated)
    }

    pub(super) fn ctx(&self) -> Option<u32> {
        let keys: &[&str] = if self.kind == Kind::LlamaServer { &["-c", "--ctx-size"] } else { &["--max-context"] };
        keys.iter().find_map(|k| self.value(k))?.parse().ok()
    }

    pub(super) fn low_ram(&self) -> bool {
        self.cmds.iter().flatten().any(|a| a.split('=').next() == Some(LOW_RAM_FLAG))
    }

    fn alias(&self) -> Option<&str> {
        ["--alias", "-a"].iter().find_map(|k| self.value(k))
    }

    /// For messages.
    fn describe(&self) -> String {
        let file = |k: &str| self.value(k).map_or("unknown model", |p| p.rsplit(['/', '\\']).next().unwrap_or(p)).to_string();
        match self.kind {
            Kind::Strata if self.abliterated() => format!("an abliterated model ({})", file("--native")),
            Kind::Strata => format!("Strata with {}", file("--native")),
            Kind::LlamaServer => format!("llama-server with {}", self.alias().map_or_else(|| file("-m"), str::to_string)),
            Kind::Unknown => "another program".into(),
        }
    }

    /// Is it the wanted model? Normal models get full laptop access in chat mode, so an abliterated model that happens
    /// to be running must never take the place of one (and the reverse).
    pub(super) fn check(&self, want: &Model, qwen: &Path) -> Result<(), String> {
        let other = |hint: &str| Err(format!("{} is running, but the model {} was asked for{}", self.describe(), want.name, hint));
        let same = match &want.start {
            Start::Strata { .. } if self.kind == Kind::Strata => {
                if self.value("--native").is_none() {
                    return Err("cannot tell which model is running".into());
                }
                StrataCfg::read(qwen, &want.strata_cfg(qwen).unwrap_or_default())?.same_model(|k| self.value(k))
            }
            Start::LlamaServer { file, .. } if self.kind == Kind::LlamaServer => {
                let name = |p: &Path| p.file_name().map(|n| n.to_os_string());
                let running = self.value("-m").or(self.value("--model")).map(Path::new);
                self.alias() == Some(want.id.as_str()) && file.as_deref().is_none_or(|f| running.is_some_and(|r| name(r) == name(f)))
            }
            _ => false,
        };
        match (same, self.abliterated() && !want.abliterated) {
            (_, true) => other("; use --abliterated to work with an abliterated model"),
            (false, _) => other(""),
            _ => Ok(()),
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::fakes::{temp_dir, write_cfg};
    use super::super::models::DEFAULT_CFG;
    use super::*;

    fn run(cmds: &[&str]) -> Running {
        Running::from_cmds(1, cmds.iter().map(|c| c.split(' ').map(str::to_string).collect()).collect())
    }

    #[test]
    fn strata_by_its_model_files() {
        let d = temp_dir("running");
        write_cfg(&d, DEFAULT_CFG, "normal");
        write_cfg(&d, "own.json", "removed");
        let marked = Model { abliterated: true, start: Start::Strata { runcfg: Some("own.json".into()) }, ..Model::default() };
        let engine = |tag: &str| format!("/x/strata --serve --pack {0}/files/{1}/pack --native {0}/files/{1}/trunk.gguf --max-context 131072", d.display(), tag);
        let server = "python3 /x/serve/server.py --offline";
        let normal = run(&["launcher", server, &engine("normal")]);
        assert_eq!((normal.kind, normal.ctx(), normal.low_ram()), (Kind::Strata, Some(131_072), false));
        assert_eq!(normal.check(&Model::default(), &d), Ok(()));
        assert!(normal.check(&marked, &d).unwrap_err().contains("trunk.gguf is running, but"));
        // No name in it says so; only its files tell it from the normal model.
        let other = run(&[server, &engine("removed")]);
        assert_eq!(other.check(&marked, &d), Ok(()));
        assert!(other.check(&Model::default(), &d).is_err());
        // The files fit, but something says abliterated.
        let e = run(&[&format!("{} --runcfg x-Abliterated.json", server), &engine("normal")]).check(&Model::default(), &d).unwrap_err();
        assert!(e.contains("an abliterated model") && e.contains("--abliterated"), "{}", e);
        std::os::unix::fs::symlink(d.join("files/normal"), d.join("files/link")).unwrap();
        assert_eq!(run(&[server, &engine("link")]).check(&Model::default(), &d), Ok(()), "the same files by another path");

        // Without the engine process the server's run config tells it; without both nothing is assumed.
        let by_cfg = |f: &str| run(&[&format!("{} --config {}/{}", server, d.display(), f)]).check(&Model::default(), &d);
        assert_eq!(by_cfg(DEFAULT_CFG), Ok(()));
        assert!(by_cfg("own.json").is_err());
        assert!(run(&[server]).check(&Model::default(), &d).unwrap_err().contains("cannot tell"));
        assert!(run(&["nc -l"]).check(&Model::default(), &d).unwrap_err().contains("another program is running"));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn llama_server_by_alias_and_file() {
        let want = Model { id: "miro".into(), start: Start::LlamaServer { script: "/s.sh".into(), file: Some("/a/M.gguf".into()) }, ..Model::default() };
        let check = |cmd: &str| run(&[cmd]).check(&want, Path::new("/q"));
        assert_eq!(check("/l/llama-server -m /b/M.gguf -c 4096 --alias miro"), Ok(()));
        assert_eq!(run(&["/l/llama-server -m /b/M.gguf -c 4096"]).ctx(), Some(4096));
        assert!(check("/l/llama-server -m /b/N.gguf --alias miro").is_err());
        assert!(check("/l/llama-server -m /b/M.gguf --alias other").unwrap_err().contains("llama-server with other is running"));
        assert!(check("/l/llama-server -m /uncensored/M.gguf --alias miro").unwrap_err().contains("--abliterated"));
        assert!(check("python3 /x/serve/server.py --alias miro").is_err());
        assert!(run(&["/l/llama-server -m /b/M.gguf --alias miro"]).check(&Model::default(), Path::new("/q")).is_err());
    }
}
