//! What a run that nobody watches may not read: keys, passwords, browser and mail profiles, shell histories and the like.
//! A web page could carry hidden orders, and what the run has read could end up in its answer or in a web address.
//!
//! `read` is checked by its path. `glob` and `grep` are refused as a whole when they would reach a private place:
//! - they start in one, or in a folder above one (home, `/`, `~/.config`);
//! - `grep` only: ripgrep, asked for its file list with the same options, names a private file (`.env`, `*.pem`).
//!   So a file that git ignores, or that the `glob` argument leaves out, does not stop the search.
//!
//! `glob` shows names only, so a `.env` somewhere below the folder does not matter there.
//! `symbols` is checked like `read` for a file and like `grep` for a folder, with the source files as its `glob` argument.

use super::file_tools::{glob_start, rg_file_args};
use super::{is_agent_tool, is_readonly_tool, resolve, symbols};
use crate::engine::ToolCall;
use crate::json::{self, Val};
use std::ffi::OsStr;
use std::io::{BufRead, BufReader};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

/// Seconds to list the files of one `grep`; a bigger folder is refused, because nobody knows what is in it.
const LIST_SECS: &str = "20";

const SYSTEM: &[&str] = &[
    "/proc", "/dev", "/root", "/run/user", "/run/credentials", "/run/secrets", "/etc/shadow", "/etc/shadow-", "/etc/gshadow", "/etc/gshadow-",
    "/etc/sudoers", "/etc/sudoers.d", "/etc/ssl/private", "/etc/wireguard", "/etc/NetworkManager/system-connections",
    "/var/lib/cloudflare-warp", "/var/spool/mail",
];

/// Below the home folder; a `*` at the end stands for any rest of the name.
const HOME: &[&str] = &[
    // keys, passwords, sign-ins of tools
    ".ssh", ".gnupg", ".pki", ".aws", ".azure", ".kube", ".docker", ".oci", ".terraform.d", ".password-store", ".netrc", ".pgpass", ".my.cnf",
    ".git-credentials", ".npmrc", ".yarnrc*", ".pypirc", ".vault-token", ".huggingface", ".cargo/credentials*", ".gem/credentials",
    ".m2/settings*", ".gradle/gradle.properties", ".cache/huggingface/token", ".cache/huggingface/stored_tokens",
    ".local/share/keyrings", ".local/share/kwalletd", ".local/share/gopass", ".local/share/password-store", ".local/share/pki",
    ".config/1Password", ".config/op", ".config/Bitwarden*", ".config/keepassxc", ".config/gopass", ".config/git/credentials", ".config/gh",
    ".config/glab-cli", ".config/hub", ".config/gcloud", ".config/rclone", ".config/sops", ".config/age", ".config/doctl", ".config/helm",
    ".config/containers", ".config/kwalletrc",
    // other agents and editors with an AI: sign-ins and whole chats
    ".claude*", ".codex*", ".gemini*", ".cursor*", ".aider*", ".copilot*", ".pi", ".config/claude*", ".config/Claude*", ".config/anthropic*",
    ".config/openai*", ".config/github-copilot", ".config/opencode", ".config/Cursor*", ".config/Code*", ".config/VSCodium*",
    ".local/share/claude*", ".local/share/opencode", ".cache/claude*",
    // browsers
    ".mozilla", ".librewolf", ".waterfox", ".floorp", ".zen", ".tor-browser*", ".config/mozilla", ".config/librewolf", ".config/zen",
    ".config/google-chrome*", ".config/chromium*", ".config/BraveSoftware", ".config/microsoft-edge*", ".config/vivaldi*", ".config/opera*",
    ".config/net.imput.helium", ".config/thorium*", ".config/falkon", ".local/share/falkon", ".local/share/epiphany", ".local/share/qutebrowser",
    ".local/share/torbrowser", ".cache/mozilla", ".cache/librewolf", ".cache/zen", ".cache/google-chrome*", ".cache/chromium*",
    ".cache/kestrel", ".cache/BraveSoftware", ".cache/microsoft-edge*", ".cache/vivaldi*", ".cache/thumbnails",
    // mail and chat; programs from flatpak and snap
    ".thunderbird", ".cache/thunderbird", "Mail", "mail", "Maildir", ".mail", ".maildir", ".mutt", ".muttrc", ".config/mutt", ".config/neomutt",
    ".config/aerc", ".mbsyncrc", ".offlineimaprc", ".msmtprc", ".config/msmtp", ".config/evolution", ".local/share/evolution",
    ".cache/evolution", ".local/share/geary", ".config/geary", ".local/share/kmail2", ".local/share/local-mail", ".local/share/akonadi*",
    ".config/akonadi*", ".config/discord*", ".config/vesktop", ".config/Slack", ".config/Signal*", ".config/Element*",
    ".local/share/TelegramDesktop", ".var/app", "snap",
    // what was typed, copied or indexed
    ".local/share/fish", ".local/share/atuin", ".local/state/nvim/shada", ".local/share/klipper", ".cache/cliphist", ".local/share/baloo",
    // other programs with a sign-in
    ".config/Todoist", ".config/obsidian", ".config/antigravity*",
];

/// Folders that are private wherever they are, e.g. in a backup.
const FOLDERS: &[&str] = &[".ssh", ".gnupg", ".aws", ".kube", ".password-store", "keyrings", "kwalletd", ".mozilla", ".thunderbird",
    // what programs built like a browser keep: sign-ins too
    "local storage", "session storage", "indexeddb", "webstorage", "leveldb"];

/// Files that are private wherever they are, in small letters.
const FILES: &[&str] = &[
    ".netrc", "_netrc", ".pgpass", ".my.cnf", ".git-credentials", ".htpasswd", ".vault-token", ".envrc", ".lesshst", ".viminfo", "main.shada",
    "credentials", "credentials.json", ".credentials.json", "auth.json", "secrets.json", "secrets.toml", "secrets.yaml", "secrets.yml",
    "cookies", "cookies.sqlite", "login data", "web data", "logins.json", "key3.db", "key4.db", "places.sqlite", "formhistory.sqlite",
];
const ENDINGS: &[&str] = &[".pem", ".key", ".p12", ".pfx", ".ppk", ".jks", ".keystore", ".kdbx", ".kdb", ".agekey", "_history"];

/// Must this call of `read`, `glob`, `grep` or `symbols` be refused in a run without the user? `cwd` is the agent's working folder.
/// The other laptop tools are always refused; tools that are not the agent's are not judged here.
pub fn is_private_call(call: &ToolCall, cwd: &Path) -> bool {
    let (home, data) = own_folders();
    refused(call, cwd, home.as_deref(), data.as_deref())
}

/// The home folder and kestrel's own.
fn own_folders() -> (Option<PathBuf>, Option<PathBuf>) {
    let dir = |k: &str| std::env::var_os(k).map(PathBuf::from);
    let home = dir("HOME");
    let data = dir("XDG_DATA_HOME").or(home.as_ref().map(|h| h.join(".local/share"))).map(|d| d.join("kestrel"));
    (home, data)
}

/// For a walk through `base`, a real path that was asked for: is this file or folder below it private?
pub(super) fn below(base: &Path) -> impl Fn(&Path, bool) -> bool + Send + Sync + 'static {
    let (home, data) = own_folders();
    below_in(base, home.as_deref(), data.as_deref())
}

fn below_in(base: &Path, home: Option<&Path>, data: Option<&Path>) -> impl Fn(&Path, bool) -> bool + Send + Sync + 'static {
    let base = base.to_path_buf();
    let places: Vec<PathBuf> = places(home, data).into_iter().filter(|p| *p != base && p.starts_with(&base)).collect();
    move |p, folder| places.iter().any(|x| p.starts_with(x)) || (!folder && private_name(p.strip_prefix(&base).unwrap_or(p)))
}

/// Is this file in a private place, by its path or its name? `data`: kestrel's own folder.
pub fn is_private_path(p: &Path, data: &Path) -> bool {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let places = places(home.as_deref(), Some(data));
    [plain(p), real(p)].iter().any(|p| private_name(p) || places.iter().any(|x| p.starts_with(x)))
}

/// Does this call reach a private place? For all laptop tools; a command is judged by its words, so it can be hidden in one.
pub fn reaches_private(call: &ToolCall, cwd: &Path) -> bool {
    let args = json::parse(&call.arguments).unwrap_or(Val::Null);
    if is_readonly_tool(&call.name) {
        return is_private_call(call, cwd);
    }
    args.get_str("path").is_some_and(|p| private_word(p, cwd, true)) || args.get_str("command").is_some_and(|c| command_reaches_private(c, cwd))
}

pub fn command_reaches_private(command: &str, cwd: &Path) -> bool {
    let plain: String = command.chars().filter(|c| !"\"'\\".contains(*c)).collect();
    plain.split(|c: char| c.is_whitespace() || ";|&<>()`=,@{}".contains(c)).filter(|w| !w.is_empty()).any(|w| private_word(w, cwd, false))
}

/// `sure`: this is a path. Else a word without a slash counts only if there is such a file.
fn private_word(word: &str, cwd: &Path, sure: bool) -> bool {
    let (home, data) = own_folders();
    let word = word.strip_prefix("$HOME").map_or(word.to_string(), |rest| format!("~{}", rest));
    let p = resolve(&word, cwd, home.as_deref());
    let harmless = ["/dev/null", "/dev/stdin", "/dev/stdout", "/dev/stderr", "/dev/tty"].iter().any(|d| p == Path::new(d)) || p.starts_with("/dev/null");
    !harmless && (sure || word.contains('/') || p.exists()) && is_private_path(&p, &data.unwrap_or_default())
}

fn refused(call: &ToolCall, cwd: &Path, home: Option<&Path>, data: Option<&Path>) -> bool {
    if !is_readonly_tool(&call.name) {
        return is_agent_tool(&call.name);
    }
    // read the arguments as Agent::run does
    let args = json::parse(&call.arguments).unwrap_or(Val::Null);
    let s = |k: &str| args.get_str(k).filter(|v| !v.trim().is_empty()).unwrap_or("");
    let mut path = s("path").to_string();
    if call.name == "glob" {
        path = glob_start(s("pattern"), &path).map_or(path, |(dir, _)| dir);
    }
    if matches!(call.name.as_str(), "grep" | "symbols") && !path.trim_end_matches('/').is_empty() {
        path.truncate(path.trim_end_matches('/').len()); // as Agent::grep does: "link/" to a file would be opened
    }
    let base = resolve(&path, cwd, home);
    // as written, and where the links lead: either can be the private one
    let both = [plain(&base), real(&base)];
    let places = places(home, data);
    if both.iter().any(|p| private_name(p) || places.iter().any(|x| p.starts_with(x))) {
        return true;
    }
    if call.name == "read" {
        return false;
    }
    both.iter().any(|p| places.iter().any(|x| x.starts_with(p)))
        || (call.name == "grep" && base.is_dir() && grep_reaches_private(&base, cwd, args.get_str("glob")))
        || (call.name == "symbols" && base.is_dir() && grep_reaches_private(&base, cwd, Some(&symbols::pattern())))
}

/// The private places that exist, each also as the place its links lead to.
fn places(home: Option<&Path>, data: Option<&Path>) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = SYSTEM.iter().map(PathBuf::from).chain(data.map(plain)).collect();
    let home = home.filter(|h| h.is_absolute()).map(plain);
    for (h, name) in home.iter().flat_map(|h| HOME.iter().map(move |n| (h, n))) {
        let p = h.join(name);
        let Some(start) = name.strip_suffix('*').and_then(|n| n.rsplit('/').next()) else {
            all.push(p);
            continue;
        };
        let found = p.parent().and_then(|d| std::fs::read_dir(d).ok()).into_iter().flatten().flatten();
        all.extend(found.map(|e| e.path()).filter(|f| f.file_name().is_some_and(|n| n.as_bytes().starts_with(start.as_bytes()))));
    }
    all.retain(|p| p.symlink_metadata().is_ok());
    let targets: Vec<PathBuf> = all.iter().filter_map(|p| p.canonicalize().ok()).collect();
    all.extend(targets);
    all
}

/// By name alone, wherever it is.
fn private_name(p: &Path) -> bool {
    let names: Vec<String> = p.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect();
    let Some(file) = names.last() else { return false };
    names.iter().any(|n| FOLDERS.contains(&n.as_str()))
        || FILES.contains(&file.as_str())
        || ENDINGS.iter().any(|e| file.ends_with(e))
        || env_file(file)
        || ssh_key(file)
        || (file.starts_with('.') && file.contains("hist"))
        || (file.contains("credential") && !file.contains('.')) // credential-user-scope and the like, not credentials.rs
        || (file == "config" && names.iter().any(|n| n == ".git")) // can hold a token in the address of a remote
}

fn env_file(n: &str) -> bool {
    let example = [".example", ".sample", ".template", ".dist"].iter().any(|e| n.ends_with(e));
    (n == ".env" || n.starts_with(".env.") || n.ends_with(".env")) && !example
}

/// `id_ed25519`, `id_work`, `id_rsa.old`; not `id_rsa.pub` or source code like `id_map.py`.
fn ssh_key(n: &str) -> bool {
    let known = ["id_rsa", "id_dsa", "id_ecdsa", "id_ed25519", "id_xmss"].iter().any(|k| n.starts_with(k));
    n.starts_with("id_") && !n.ends_with(".pub") && (known || !n.contains('.'))
}

/// Would ripgrep open a private file below this folder? Yes also when the list cannot be made in time.
fn grep_reaches_private(base: &Path, cwd: &Path, filter: Option<&str>) -> bool {
    let child = Command::new("timeout")
        .args([LIST_SECS, "rg", "--files", "--null"])
        .args(rg_file_args(filter))
        .arg("--")
        .arg(base)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = child else { return true };
    let Some(out) = child.stdout.take() else { return true };
    // links are not followed below `base`, so the names below it are enough
    let found = BufReader::new(out).split(0).any(|f| match f {
        Ok(f) => {
            let f = Path::new(OsStr::from_bytes(&f));
            private_name(f.strip_prefix(base).unwrap_or(f))
        }
        Err(_) => true,
    });
    if found {
        let _ = child.kill(); // rg itself ends at the closed pipe
    }
    // 0: files, 1: none, 2: some folder was not readable, for the search too. Else: too slow, or no ripgrep
    let code = child.wait().ok().and_then(|s| s.code());
    found || !matches!(code, Some(0..=2))
}

/// Without `.` and `..`, links not looked at.
fn plain(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

/// Where the path leads; for a file that is not there, its folder counts.
fn real(p: &Path) -> PathBuf {
    match (p.canonicalize(), p.parent(), p.file_name()) {
        (Ok(r), _, _) => r,
        (_, Some(dir), Some(name)) => real(dir).join(name),
        _ => plain(p),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::tests::{call, tmpdir};
    use std::fs;
    use std::os::unix::fs::symlink;

    /// A home folder with these files, each with the text SECRET.
    fn home(tag: &str, files: &[&str]) -> PathBuf {
        let h = tmpdir(&format!("private-{}", tag)).canonicalize().unwrap();
        for f in files {
            let f = h.join(f);
            fs::create_dir_all(f.parent().unwrap()).unwrap();
            fs::write(f, "SECRET\n").unwrap();
        }
        h
    }

    fn check(h: &Path, cwd: &Path, tool: &str, args: &str) -> bool {
        refused(&call(tool, args), cwd, Some(h), Some(&h.join("data/kestrel")))
    }

    fn read(h: &Path, cwd: &Path, path: &str) -> bool {
        check(h, cwd, "read", &format!(r#"{{"path":"{}"}}"#, path))
    }

    #[test]
    fn the_way_that_keeps_no_bytecode_is_not_private() {
        assert!(!command_reaches_private("PYTHONPYCACHEPREFIX=/dev/null/none python3 -m unittest", Path::new("/")));
        assert!(command_reaches_private("cat /dev/nvme0n1", Path::new("/")));
    }

    #[test]
    fn private_files_are_not_read() {
        let private = [
            ".ssh/config", ".gnupg/x", ".aws/config", ".kube/config", ".docker/config.json", ".netrc", ".pgpass", ".password-store/a.gpg",
            ".local/share/keyrings/login.keyring", ".local/share/kwalletd/w.kwl", ".mozilla/firefox/p/prefs.js", ".config/google-chrome-beta/x",
            ".config/chromium/x", ".thunderbird/p/Inbox", ".var/app/org.x/data", ".claude/settings.json", ".claude.json", ".codex/config.toml",
            ".config/gh/hosts.yml", ".bash_history", ".zsh_history", ".python_history", ".local/share/fish/fish_history", "work/.env",
            "work/.env.local", "work/prod.env", "work/server.pem", "work/id_rsa", "work/id_work", "work/.ENV", "old/.ssh/known_hosts",
            "work/.git/config", "data/kestrel/chats/a.md", "data/kestrel/mcp.toml",
        ];
        let open = ["work/main.rs", "work/id_map.py", "work/id_rsa.pub", "work/.env.example", "work/environment.md", ".config/sway/config", ".bashrc"];
        let h = home("read", &[&private[..], &open[..]].concat());
        for f in private {
            assert!(read(&h, &h, f), "{}", f);
            assert!(read(&h, Path::new("/"), &format!("~/{}", f)), "~/{}", f);
            assert!(read(&h, &h.join("work"), &format!("../work/.././{}", f)), "../{}", f);
            assert!(read(&h, Path::new("/"), &h.join(f).display().to_string()), "absolute {}", f);
        }
        for f in open {
            assert!(!read(&h, &h, f), "{}", f);
            assert!(!read(&h, Path::new("/"), &format!("~/{}", f)), "~/{}", f);
        }
        assert!(read(&h, &h.join(".ssh"), "new") && read(&h, &h, ".ssh/not-there") && !read(&h, &h, "work/not-there"));
    }

    #[test]
    fn system_places() {
        let h = home("system", &["a"]);
        for f in ["/proc/self/environ", "/proc/self/root/etc/hostname", "/etc/shadow", "/etc/../etc/shadow", "/root/x", "/run/user/1000/x", "/dev/fd/0"] {
            assert!(read(&h, &h, f), "{}", f);
        }
        assert!(!read(&h, &h, "/etc/os-release"));
    }

    #[test]
    fn links_are_followed() {
        let h = home("links", &[".ssh/config", "vault/keys.txt", "work/a.txt", "work/plain.txt"]);
        symlink(h.join(".ssh"), h.join("work/link")).unwrap();
        symlink(h.join(".ssh/config"), h.join("work/notes.txt")).unwrap();
        symlink(h.join("vault"), h.join(".gnupg")).unwrap();
        symlink("plain.txt", h.join("work/.env")).unwrap();
        symlink(h.join(".ssh"), h.join("deep")).unwrap();
        let w = h.join("work");
        for f in ["link/config", "notes.txt", ".env", "../vault/keys.txt", "link/../.netrc"] {
            assert!(read(&h, &w, f), "{}", f);
        }
        assert!(!read(&h, &w, "a.txt"));
        assert!(check(&h, &w, "grep", r#"{"pattern":"S","path":"notes.txt//"}"#));
        assert!(check(&h, &w, "grep", r#"{"pattern":"S","path":"link"}"#) && check(&h, &w, "glob", r#"{"pattern":"*","path":"../deep"}"#));
        // the home folder itself can be a link
        let l = h.with_extension("link");
        let _ = fs::remove_file(&l);
        symlink(&h, &l).unwrap();
        let direct = read(&l, &h, "vault/keys.txt") && read(&l, &l, "~/.ssh/config") && check(&l, &h, "grep", r#"{"pattern":"S"}"#);
        fs::remove_file(&l).unwrap();
        assert!(direct);
    }

    #[test]
    fn private_pdfs_are_not_read() {
        let private = [".ssh/key.pdf", ".mozilla/x.pdf", "work/x.pem"];
        let h = home("pdf", &[&private[..], &["work/datasheet.pdf"]].concat());
        for f in private.iter().chain(&["work/datasheet.pdf"]) {
            fs::write(h.join(f), "%PDF-1.7\nSECRET\n").unwrap();
        }
        symlink(h.join(".ssh/key.pdf"), h.join("work/report.pdf")).unwrap();
        for f in private.iter().chain(&["work/report.pdf"]) {
            assert!(read(&h, &h, f), "{}", f);
        }
        assert!(!read(&h, &h, "work/datasheet.pdf"));
    }

    #[test]
    fn searches_above_a_private_place_are_refused() {
        let h = home("above", &[".config/chromium/x", ".config/sway/config", ".claude.json", "work/a.txt", "data/kestrel/x"]);
        let w = h.join("work");
        for t in ["glob", "grep"] {
            for path in ["~", "~/", "..", "/", "/etc", "~/.config", "../.config/", "~/data", "~/data/kestrel", "/proc", "/dev"] {
                assert!(check(&h, &w, t, &format!(r#"{{"pattern":"*","path":"{}"}}"#, path)), "{} {}", t, path);
            }
            assert!(check(&h, &h, t, r#"{"pattern":"x"}"#) && check(&h, &h, t, r#"{"pattern":"x","path":" "}"#), "{} at home", t);
            assert!(!check(&h, &w, t, r#"{"pattern":"x"}"#) && !check(&h, &w, t, r#"{"pattern":"x","path":"~/.config/sway"}"#), "{}", t);
        }
        // the folder can be in the pattern of glob
        for p in ["~/*", "~/.config/chromium/*", "/*", "/proc/*/environ", "~/.c{onfig,ache}/**"] {
            assert!(check(&h, &w, "glob", &format!(r#"{{"pattern":"{}"}}"#, p)), "{}", p);
        }
        assert!(!check(&h, &w, "glob", r#"{"pattern":"~/work/*.txt"}"#));
    }

    #[test]
    fn grep_is_refused_only_if_it_would_open_a_private_file() {
        let h = home("grep", &["p/a.rs", "p/.env", "p/sub/b.rs", "q/a.rs", "q/.env", "q/certs/c.pem", "q/.git/config"]);
        fs::write(h.join("q/.gitignore"), ".env\ncerts/\n").unwrap();
        let g = |cwd: &str, args: &str| check(&h, &h.join(cwd), "grep", args);
        assert!(g("p", r#"{"pattern":"S"}"#) && g("p", r#"{"pattern":"S","path":"./"}"#) && g("p/sub", r#"{"pattern":"S","path":".."}"#));
        assert!(!g("p", r#"{"pattern":"S","glob":"*.rs"}"#) && !g("p", r#"{"pattern":"S","path":"sub"}"#) && !g("p", r#"{"pattern":"S","path":"a.rs"}"#));
        assert!(g("p", r#"{"pattern":"S","path":".env"}"#) && g("p", r#"{"pattern":"S","glob":".e*"}"#));
        assert!(!g("q", r#"{"pattern":"S"}"#), "git ignores the private files");
        assert!(g("q", r#"{"pattern":"S","glob":".env"}"#), "the glob argument wins over .gitignore");
        // what is allowed shows no private text
        let mut a = crate::agent::Agent::new(h.join("q"));
        let out = a.run(&call("grep", r#"{"pattern":"SECRET"}"#), &std::sync::atomic::AtomicBool::new(false)).1;
        assert_eq!(out, "a.rs:1:SECRET");
        assert!(!check(&h, &h.join("p"), "glob", r#"{"pattern":"*"}"#), "names only");
    }

    #[test]
    fn symbols_is_checked_like_read_and_grep() {
        let h = home("symbols", &["p/a.py", "p/.env", "p/sub/b.py", "q/a.py", "q/.ssh/x.py", "r/id_rsa.py", ".config/chromium/x.py", ".ssh/x.py", ".claude/x.py", "vault/x.py"]);
        symlink(h.join(".ssh/x.py"), h.join("p/link.py")).unwrap();
        symlink(h.join(".ssh"), h.join("p/dir")).unwrap();
        symlink(h.join("vault"), h.join(".gnupg")).unwrap();
        let s = |cwd: &str, args: &str| check(&h, &h.join(cwd), "symbols", args);
        let at = |cwd: &str, path: &str| s(cwd, &format!(r#"{{"path":"{}","symbol":"x"}}"#, path));
        for path in ["link.py", "link.py/", "dir", "dir/x.py", "dir/", "~", "..", "/", "~/.config", "~/.ssh", "~/.ssh/x.py", "../vault/x.py", "../vault", "~/.claude/x.py", "/proc", "../q", "../q/.ssh/x.py", "../r", "../r/id_rsa.py"] {
            assert!(at("p", path), "{}", path);
        }
        assert!(s("", "{}") && s("", "no json") && s("q", "{}") && s("", r#"{"path":" "}"#), "the working folder counts");
        for path in ["a.py", ".", "sub/", "../p", "~/p/sub/b.py"] {
            assert!(!at("p", path), "{}", path);
        }
        assert!(!s("p", "{}"), "a .env is never opened by it");
    }

    #[test]
    fn a_walk_leaves_out_what_is_private() {
        let h = home("below", &[".config/chromium/x.py", ".config/a.py", "p/id_rsa.py", "p/.mozilla/x.py", "p/a.py", "vault/x.py", "data/kestrel/x.py"]);
        symlink(h.join("vault"), h.join(".gnupg")).unwrap();
        let below = below_in(&h, Some(&h), Some(&h.join("data/kestrel")));
        for (path, folder) in [(".config/chromium", true), ("vault", true), ("vault/x.py", false), ("data/kestrel", true), ("p/id_rsa.py", false), ("p/.mozilla/x.py", false)] {
            assert!(below(&h.join(path), folder), "{}", path);
        }
        assert!(!below(&h.join("p"), true) && !below(&h.join(".config/a.py"), false) && !below(&h.join("p/a.py"), false));
    }

    #[test]
    fn other_tools_and_bad_arguments() {
        let h = home("other", &[".ssh/config", "work/a"]);
        let w = h.join("work");
        for t in ["bash", "write", "edit", "open_result", "crop_image", "look_at"] {
            assert!(check(&h, &w, t, "{}"), "{}", t);
        }
        // a picture is no exception, whatever its path is
        symlink(h.join(".ssh/config"), w.join("link.png")).unwrap();
        for p in ["a", "link.png", "../.ssh/config"] {
            assert!(check(&h, &w, "crop_image", &format!(r#"{{"path":"{}","box":[0,0,1,1]}}"#, p)), "{}", p);
        }
        assert!(!check(&h, &w, "search", "{}") && !check(&h, &w, "recall", "{}"));
        assert!(!check(&h, &w, "read", "{}") && !check(&h, &w, "read", "no json") && check(&h, &h, "grep", "no json"));
        // without a known home folder the names still count
        let c = call("read", &format!(r#"{{"path":"{}/.ssh/config"}}"#, h.display()));
        assert!(refused(&c, &w, None, None));
    }
}
