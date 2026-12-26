//! Add a skill from a local folder or a public GitHub URL into `<data>/skills/`.
//!
//! Hard rules (AGENTS.md):
//! - Never run scripts, git hooks, LFS filters, or submodules.
//! - Reject symlinks and special files; copy regular files as non-executable (`0o644`).
//! - Never overwrite an existing skill folder, and never touch `skills.json` (new skills always start OFF).
//! - Validate through `find::find` before moving into place (rejects missing SKILL.md, missing description, or names
//!   that collide with kestrel's own built-in skills).

use super::find::{self, is_name, one_line, FILE};
use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const CLONE_TIMEOUT: Duration = Duration::from_secs(60);
const COPY_FILES_MAX: usize = 5000;
const COPY_BYTES_MAX: u64 = 100_000_000;
const COPY_DEPTH_MAX: usize = 12;

/// Parsed public GitHub repository reference.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct GitHubRef {
    pub(super) clone_url: String,
    pub(super) repo: String,
    pub(super) branch: Option<String>,
    pub(super) subpath: Option<PathBuf>,
}

fn safe_segment(s: &str) -> bool {
    !s.is_empty() && s.len() <= 100 && !s.starts_with(['.', '-']) && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

/// Strictly parse `https://github.com/<owner>/<repo>[.git][/tree/<branch>[/<subpath>]]`.
pub(super) fn parse_github(raw: &str) -> Result<GitHubRef, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let rest = trimmed.strip_prefix("https://github.com/").ok_or("Not a https://github.com/ link.")?;
    // Reject queries, fragments, credentials, whitespace or control chars.
    if rest.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '?' | '#' | '@' | '\\' | ':' | ';')) {
        return Err("GitHub link has unexpected characters.".into());
    }
    let parts: Vec<&str> = rest.split('/').collect();
    if parts.len() < 2 {
        return Err("GitHub link must be https://github.com/OWNER/REPO.".into());
    }
    let owner = parts[0];
    let repo = parts[1].strip_suffix(".git").unwrap_or(parts[1]);
    if !safe_segment(owner) || !safe_segment(repo) {
        return Err("GitHub owner or repository name is not valid.".into());
    }
    let (branch, subpath) = if parts.len() == 2 {
        (None, None)
    } else if parts[2] == "tree" && parts.len() >= 4 {
        let br = parts[3];
        if !safe_segment(br) {
            return Err("GitHub branch name is not valid.".into());
        }
        let sub = if parts.len() > 4 {
            let mut p = PathBuf::new();
            for seg in &parts[4..] {
                if !safe_segment(seg) {
                    return Err("GitHub subpath is not valid.".into());
                }
                p.push(seg);
            }
            Some(p)
        } else {
            None
        };
        (Some(br.to_string()), sub)
    } else {
        return Err("Use https://github.com/OWNER/REPO or .../tree/BRANCH[/SUBPATH].".into());
    };
    Ok(GitHubRef { clone_url: format!("https://github.com/{}/{}.git", owner, repo), repo: repo.to_string(), branch, subpath })
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(parent: &Path, tag: &str) -> Result<TempDir, String> {
        fs::create_dir_all(parent).map_err(|e| format!("Could not create folder {}: {}", parent.display(), e))?;
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
        let path = parent.join(format!(".tmp-{}-{}-{}", tag, std::process::id(), stamp));
        fs::create_dir(&path).map_err(|e| format!("Could not create temp folder: {}", e))?;
        Ok(TempDir(path))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn clone_github(gh: &GitHubRef, dest: &Path) -> Result<(), String> {
    let mut cmd = Command::new("git");
    cmd.args([
        "-c", "core.hooksPath=/dev/null",
        "-c", "core.fsmonitor=false",
        "-c", "filter.lfs.smudge=",
        "-c", "filter.lfs.process=",
        "-c", "filter.lfs.required=false",
        "clone",
        "--depth", "1",
        "--single-branch",
        "--no-recurse-submodules",
    ]);
    if let Some(br) = &gh.branch {
        cmd.args(["--branch", br]);
    }
    cmd.arg("--").arg(&gh.clone_url).arg(dest);
    cmd.env("GIT_TERMINAL_PROMPT", "0").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("Could not start git: {}", e))?;
    let start = Instant::now();
    let status = loop {
        match child.try_wait().map_err(|e| format!("git failed: {}", e))? {
            Some(st) => break st,
            None if start.elapsed() >= CLONE_TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Cloning from GitHub timed out after 60 s.".into());
            }
            None => std::thread::sleep(Duration::from_millis(100)),
        }
    };
    if !status.success() {
        let mut err = String::new();
        if let Some(s) = child.stderr.take() {
            let _ = s.take(400).read_to_string(&mut err);
        }
        let msg = one_line(&err);
        return Err(if msg.is_empty() { "git clone failed.".into() } else { format!("git clone failed: {}", msg) });
    }
    Ok(())
}

fn expand_home(raw: &str) -> PathBuf {
    let s = raw.trim();
    if let Some(rest) = s.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(s)
}

fn copy_clean(src: &Path, dst: &Path, depth: usize, files: &mut usize, bytes: &mut u64) -> Result<(), String> {
    if depth > COPY_DEPTH_MAX {
        return Err("Folder is nested too deeply.".into());
    }
    fs::create_dir_all(dst).map_err(|e| format!("Could not create {}: {}", dst.display(), e))?;
    let mut entries: Vec<_> = fs::read_dir(src).map_err(|e| format!("Could not read {}: {}", src.display(), e))?.collect::<Result<_, _>>().map_err(|e| e.to_string())?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if matches!(name_str.as_ref(), ".git" | "node_modules" | "target") {
            continue;
        }
        let from = entry.path();
        let to = dst.join(&name);
        let meta = fs::symlink_metadata(&from).map_err(|e| format!("Could not read {}: {}", from.display(), e))?;
        if meta.is_symlink() {
            // Do not copy or follow symlinks.
            continue;
        }
        if meta.is_dir() {
            copy_clean(&from, &to, depth + 1, files, bytes)?;
        } else if meta.is_file() {
            *files += 1;
            *bytes += meta.len();
            if *files > COPY_FILES_MAX || *bytes > COPY_BYTES_MAX {
                return Err(format!("Folder is too large (at most {} files and {} MB).", COPY_FILES_MAX, COPY_BYTES_MAX / 1_000_000));
            }
            fs::copy(&from, &to).map_err(|e| format!("Could not copy {}: {}", from.display(), e))?;
            // Strip executable bits so dropped files never become runnable by accident.
            let _ = fs::set_permissions(&to, fs::Permissions::from_mode(0o644));
        } else {
            return Err(format!("Unsupported special file: {}", one_line(&name_str)));
        }
    }
    Ok(())
}

fn clean_folder_name(raw: &str) -> Option<String> {
    let s: String = raw
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c } else { '-' })
        .collect::<String>()
        .trim_matches(['.', '-', '_'])
        .to_string();
    let cut: String = s.chars().take(64).collect();
    is_name(&cut).then_some(cut)
}

fn safe_subpath(root: &Path, sub: &Path) -> Result<PathBuf, String> {
    if sub.components().any(|c| !matches!(c, Component::Normal(_))) {
        return Err("Subpath must stay inside the repository.".into());
    }
    let candidate = root.join(sub);
    let meta = fs::symlink_metadata(&candidate).map_err(|_| format!("Path {} does not exist in the repository.", sub.display()))?;
    if meta.is_symlink() || !meta.is_dir() {
        return Err(format!("Path {} is not a regular folder in the repository.", sub.display()));
    }
    let root_c = root.canonicalize().map_err(|e| e.to_string())?;
    let cand_c = candidate.canonicalize().map_err(|e| e.to_string())?;
    if !cand_c.starts_with(&root_c) {
        return Err("Subpath escapes the repository.".into());
    }
    Ok(cand_c)
}

/// Add a skill (or a repository of skills) from a public `https://github.com/...` URL or a local folder path.
/// New skills are ALWAYS left off; this never modifies `skills.json`.
pub fn add(data: &Path, source: &str) -> Result<String, String> {
    let raw = source.trim();
    if raw.is_empty() {
        return Err("Give a GitHub link (https://github.com/OWNER/REPO) or a local folder path.".into());
    }
    let skills_root = super::folder(data);
    fs::create_dir_all(&skills_root).map_err(|e| format!("Could not create skills folder: {}", e))?;

    let _clone_tmp;
    let (src_dir, fallback_name) = if raw.starts_with("http://") || raw.starts_with("https://") {
        let gh = parse_github(raw)?;
        let tmp = TempDir::new(&skills_root, "clone")?;
        let repo_dir = tmp.0.join("repo");
        clone_github(&gh, &repo_dir)?;
        let picked = match &gh.subpath {
            Some(sub) => safe_subpath(&repo_dir, sub)?,
            None => repo_dir,
        };
        let name = gh.subpath.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| gh.repo.clone());
        _clone_tmp = Some(tmp);
        (picked, name)
    } else {
        _clone_tmp = None;
        let path = expand_home(raw);
        let meta = fs::symlink_metadata(&path).map_err(|_| format!("Folder not found: {}", path.display()))?;
        if meta.is_symlink() {
            return Err("Links are not followed. Give the real folder path.".into());
        }
        if !meta.is_dir() {
            return Err(format!("Not a folder: {}", path.display()));
        }
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "skill".into());
        (path, name)
    };

    // Stage cleanly (no .git, no symlinks, no exec bits) and validate using `find::find`.
    let stage = TempDir::new(&skills_root, "stage")?;
    let single = fs::symlink_metadata(src_dir.join(FILE)).is_ok();
    let probe_name = clean_folder_name(&fallback_name).unwrap_or_else(|| "skill".into());
    let staged_folder = stage.0.join(&probe_name);
    let (mut files, mut bytes) = (0usize, 0u64);
    copy_clean(&src_dir, &staged_folder, 0, &mut files, &mut bytes)?;

    let found = find::find(&stage.0);
    if found.skills.is_empty() {
        let why = found.broken.into_iter().map(|(n, w)| format!("{}: {}", n, w)).collect::<Vec<_>>().join("; ");
        return Err(if why.is_empty() {
            "No valid skill (folder with SKILL.md and description) was found.".into()
        } else {
            format!("No valid skill was added ({}).", why)
        });
    }

    let dest_name = if single {
        clean_folder_name(&found.skills[0].name).unwrap_or(probe_name)
    } else {
        clean_folder_name(&fallback_name).ok_or("Folder name is not valid.")?
    };
    let dest = skills_root.join(&dest_name);
    if fs::symlink_metadata(&dest).is_ok() {
        return Err(format!("A skill or folder named {} already exists in {}. Remove or rename it first.", dest_name, skills_root.display()));
    }
    fs::rename(&staged_folder, &dest).map_err(|e| format!("Could not move skill into {}: {}", dest.display(), e))?;

    let names: Vec<String> = found.skills.iter().map(|s| s.name.clone()).collect();
    let mut msg = format!("Added {} ({}). It is OFF until you read it and turn it on (/skills on NAME or click it in Skills).", names.join(", "), dest_name);
    if !found.broken.is_empty() {
        msg.push_str(&format!(" Skipped {}: {}.", found.broken.len(), found.broken.iter().map(|(n, w)| format!("{} ({})", n, w)).collect::<Vec<_>>().join("; ")));
    }
    Ok(msg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kestrel-skill-add-{}-{}", name, std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn parses_valid_and_rejects_bad_github_urls() {
        let a = parse_github("https://github.com/org/my-skill").unwrap();
        assert_eq!((a.clone_url.as_str(), a.repo.as_str(), a.branch.as_deref(), a.subpath.as_deref()), ("https://github.com/org/my-skill.git", "my-skill", None, None));
        let b = parse_github("https://github.com/org/skills.git/").unwrap();
        assert_eq!(b.repo, "skills");
        let c = parse_github("https://github.com/org/monorepo/tree/main/skills/foo").unwrap();
        assert_eq!((c.branch.as_deref(), c.subpath.as_deref()), (Some("main"), Some(Path::new("skills/foo"))));

        for bad in [
            "http://github.com/org/repo",
            "https://evil.com/org/repo",
            "git@github.com:org/repo.git",
            "https://github.com/org",
            "https://github.com/-org/repo",
            "https://github.com/org/repo/tree/main/../etc",
            "https://github.com/org/repo?x=1",
            "https://github.com/org/repo/blob/main/SKILL.md",
        ] {
            assert!(parse_github(bad).is_err(), "expected err for {}", bad);
        }
    }

    #[test]
    fn adds_local_skill_off_and_rejects_collisions_duplicates_and_links() {
        let base = temp("local");
        let data = base.join("data");
        let src = base.join("demo-skill");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("SKILL.md"), "---\nname: demo-skill\ndescription: A test skill\n---\nInstructions.\n").unwrap();
        fs::write(src.join("run.sh"), "#!/bin/sh\necho hi\n").unwrap();
        fs::set_permissions(src.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
        symlink("/etc/passwd", src.join("evil-link")).unwrap();

        let msg = add(&data, &src.to_string_lossy()).unwrap();
        assert!(msg.contains("demo-skill") && msg.contains("OFF"), "{}", msg);
        // Added skill is OFF, symlink was skipped, script lost exec bit.
        let listed = super::super::list(&data);
        assert_eq!(listed.skills.len(), 1);
        assert_eq!(listed.skills[0].1, super::super::State::Off);
        assert!(!data.join("skills/demo-skill/evil-link").exists());
        assert_eq!(fs::metadata(data.join("skills/demo-skill/run.sh")).unwrap().permissions().mode() & 0o111, 0);

        // Duplicate refused.
        assert!(add(&data, &src.to_string_lossy()).unwrap_err().contains("already exists"));

        // Built-in skill name collision refused.
        let clash = base.join("fix-bug");
        fs::create_dir_all(&clash).unwrap();
        fs::write(clash.join("SKILL.md"), "---\nname: fix-bug\ndescription: Clash\n---\nBody\n").unwrap();
        assert!(add(&data, &clash.to_string_lossy()).is_err());
        assert!(!data.join("skills/fix-bug").exists());

        // Symlink as root source refused.
        let link_src = base.join("link-src");
        symlink(&src, &link_src).unwrap();
        assert!(add(&data, &link_src.to_string_lossy()).unwrap_err().contains("Links"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn adds_repo_folder_with_multiple_skills() {
        let base = temp("repo");
        let data = base.join("data");
        let repo = base.join("cool-repo");
        fs::create_dir_all(repo.join("skills/one")).unwrap();
        fs::create_dir_all(repo.join(".agents/skills/two")).unwrap();
        fs::write(repo.join("skills/one/SKILL.md"), "---\nname: one\ndescription: First\n---\n1\n").unwrap();
        fs::write(repo.join(".agents/skills/two/SKILL.md"), "---\nname: two\ndescription: Second\n---\n2\n").unwrap();

        let msg = add(&data, &repo.to_string_lossy()).unwrap();
        assert!(msg.contains("one") && msg.contains("two") && msg.contains("cool-repo"), "{}", msg);
        let listed = super::super::list(&data);
        assert_eq!(listed.skills.len(), 2);
        assert!(listed.skills.iter().all(|(_, st)| *st == super::super::State::Off));

        let _ = fs::remove_dir_all(&base);
    }
}
