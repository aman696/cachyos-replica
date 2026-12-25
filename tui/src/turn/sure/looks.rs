//! Rounds that only answer are repeated, so a command of theirs must not change anything. This catches the usual ways by
//! the text of the command. It is no sandbox: a script, `python3 -c` or a command inside of quotes can still write, which
//! only the instruction to Qwen forbids.

use crate::agent;

pub(super) const RULE: &str = "No command may change files, settings, packages, services or anything on the internet; only new files in /tmp are fine.";
pub(super) const REFUSED: &str = "Error: not run. This is /sure, which answers the question several times to compare, so a command may only look or compute. Only files in /tmp may be written. If the user wants a change, say in \
    your answer what they could do.";

/// Change files that are named in their arguments. In /tmp they may.
const FILES: &[&str] = &["rm", "rmdir", "mv", "cp", "mkdir", "touch", "ln", "chmod", "chown", "truncate", "dd", "tee", "shred", "install", "patch", "unlink", "rsync"];
const ALWAYS: &[&str] = &["systemctl", "kill", "pkill", "killall", "reboot", "shutdown", "poweroff", "gsettings", "dconf", "at", "batch", "pacman", "apt", "apt-get", "dnf", "flatpak", "snap", "trash", "gio"];
/// Programs that change something with one of these words only.
const WITH: &[(&str, &[&str])] = &[
    ("git", &["add", "commit", "push", "pull", "reset", "checkout", "switch", "merge", "rebase", "stash", "clean", "restore", "apply", "am", "cherry-pick", "revert", "rm", "mv", "clone", "init", "config"]),
    ("gh", &["create", "merge", "close", "delete", "edit", "comment", "review", "upload"]),
    ("pip", &["install", "uninstall"]), ("pip3", &["install", "uninstall"]), ("uv", &["add", "install", "remove", "sync"]), ("pipx", &["install", "uninstall"]),
    ("npm", &["install", "i", "ci", "update", "uninstall", "publish", "link"]), ("pnpm", &["install", "i", "add", "remove"]), ("yarn", &["install", "add", "remove"]),
    ("cargo", &["install", "uninstall", "add", "remove", "update", "publish", "fix", "fmt", "clean"]),
    ("sed", &["-i", "--in-place"]), ("perl", &["-i", "-pi"]), ("find", &["-delete", "rm", "mv"]),
    ("curl", &["-d", "--data", "--data-raw", "--data-binary", "--json", "-F", "--form", "-T", "--upload-file", "-X", "--request"]),
];

/// Which paths are in /tmp: also those from its folder after `cd /tmp`, and those from `D=$(mktemp -d)`.
struct Temp<'a> {
    here: bool,
    made: Vec<&'a str>,
}

impl Temp<'_> {
    fn of(cmd: &str) -> Temp<'_> {
        let to: Vec<&str> = cmd.split(['&', ';', '\n', '(']).filter_map(|p| p.trim().strip_prefix("cd ")).map(str::trim).collect();
        let made = cmd.match_indices("=$(mktemp").filter_map(|(i, _)| cmd[..i].rsplit(|c: char| !c.is_alphanumeric() && c != '_').next()).filter(|n| !n.is_empty()).collect();
        let first = cmd.trim_start().starts_with("cd ") || cmd.trim_start().split_once(['&', ';', '\n']).is_some_and(|(a, rest)| a.contains("=$(mktemp") && rest.trim_start_matches(['&', ' ', '\n', ';']).starts_with("cd "));
        let mut t = Temp { here: false, made };
        t.here = first && !to.is_empty() && to.iter().all(|d| *d == "/tmp" || t.holds(d));
        t
    }

    fn holds(&self, path: &str) -> bool {
        let made = path.strip_prefix('$').is_some_and(|p| self.made.contains(&p.split('/').next().unwrap_or("")));
        !path.contains("..") && (path.starts_with("/tmp/") || made || (self.here && !path.is_empty() && !path.starts_with(['/', '~', '$', '_'])))
    }
}

/// The command without the lines of here-documents and without quoted text, unless that is a plain word or path.
fn bare(cmd: &str) -> String {
    let (mut kept, mut until) = (String::new(), None::<String>);
    for l in cmd.lines() {
        if let Some(end) = &until {
            if l.trim() == end {
                until = None;
            }
            continue;
        }
        until = l.split_once("<<").filter(|(_, r)| !r.starts_with('<')).map(|(_, r)| r.trim_start_matches(['-', ' ']).split([' ', ';', '|', '>', ')', '&']).next().unwrap_or("").replace(['\'', '"', '\\'], ""));
        kept.push_str(l);
        kept.push('\n');
    }
    let (mut out, mut quoted, mut open) = (String::new(), String::new(), None);
    let mut chars = kept.chars();
    while let Some(c) = chars.next() {
        match open {
            Some(q) if c == q => {
                out.push_str(if quoted.chars().all(|c| c.is_alphanumeric() || "_./-$".contains(c)) { &quoted } else { "_" });
                quoted.clear();
                open = None;
            }
            Some(_) => {
                quoted.push(c);
                quoted.extend(if c == '\\' && open == Some('"') { chars.next() } else { None });
            }
            None if c == '\\' => drop(chars.next()),
            None if c == '\'' || c == '"' => open = Some(c),
            None => out.push(c),
        }
    }
    out
}

/// Does this command clearly change something outside of /tmp?
pub(super) fn changes(cmd: &str) -> bool {
    let text = bare(cmd).replace("2>&1", " ").replace("1>&2", " ").replace(">&2", " ").replace("&>", ">").replace(">|", ">").replace(">>", ">");
    let temp = Temp::of(&text);
    // (`$((x > 1))` and `[[ a > b ]]` are refused as well: rare, and Python does it)
    let writes = text.split('>').skip(1).any(|r| {
        let to = r.split_whitespace().next().unwrap_or("").trim_end_matches([';', ')', '|', '&']);
        !to.starts_with("/dev/") && !temp.holds(to)
    });
    writes || agent::names_root(&text) || text.split(['&', ';', '|', '\n', '(', ')', '{', '}', '`']).any(|p| part_changes(p, &temp))
}

fn part_changes(part: &str, temp: &Temp) -> bool {
    let words: Vec<&str> = part.split_whitespace().take_while(|w| !w.contains('>')).collect();
    let before = |w: &str| (w.contains('=') && !w.starts_with('-')) || w == "!" || ["env", "nohup", "time", "xargs", "command", "exec", "nice", "timeout", "then", "do", "else", "if", "while"].contains(&w) || w.starts_with(|c: char| c.is_ascii_digit()) || w.starts_with('-');
    let mut rest = words.into_iter().skip_while(|w| before(w));
    let Some(program) = rest.next().map(|p| p.rsplit('/').next().unwrap_or(p)) else { return false };
    let args: Vec<&str> = rest.collect();
    let named = |p: &str| args.windows(2).any(|w| w[0] == "-m" && w[1] == p); // python3 -m pip install
    let program = if program.starts_with("python") && named("pip") { "pip" } else { program };
    if FILES.contains(&program) {
        let mut files = args.iter().filter(|a| !a.starts_with('-')).peekable();
        return files.peek().is_none() && program != "tee" || files.any(|f| !temp.holds(f) && !f.starts_with("/dev/"));
    }
    ALWAYS.contains(&program) || WITH.iter().any(|(p, with)| *p == program && args.iter().any(|a| with.contains(a) || (*p == "sed" && a.starts_with("-i"))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_that_clearly_change_something() {
        for c in [
            "rm a.txt", "cd x && rm -rf build", "/bin/rm x", "mv a b", "cp /tmp/a b", "find . -name x -delete", "find . | xargs rm", "echo x > notes.txt", "echo x >> ~/.bashrc", "python3 a.py > \"out.csv\"", "ls &> log", "cat <<EOF > a.py\nx\nEOF",
            "git commit -m 'x y'", "git -C /p push", "sudo true", "systemctl --user restart x", "pacman -S x", "paru -S x", "pip install x", "python3 -m pip install x", "npm i", "sed -i s/a/b/ f", "sed -i.bak s/a/b/ f", "X=1 rm a", "if true; then rm a; fi",
            "curl -X POST https://a.org", "ls | tee list.txt", "echo $(touch a)", "rm /tmp/../home/x", "crontab -r", "cd /tmp && rm ~/x", "cd /tmp && rm /home/x", "cd /tmp && cd /home/x && rm a", "rm a; cd /tmp", "D=$(date) && rm $D/x", "cd /tmp && rm $HOME/x",
        ] {
            assert!(changes(c), "{}", c);
        }
    }

    #[test]
    fn looking_and_computing_stay_free() {
        for c in [
            "python3 -c \"print(3 > 2, 'rm x')\"", "python3 - <<'EOF'\nimport os\nif a > b:\n    rm = 1\nEOF", "python3 << EOF\nx > y\nEOF\necho done", "ls -la 2>/dev/null", "cat a.txt 2>&1 | head", "grep -rn 'git push' .", "git log --oneline", "git status && git diff",
            "cat > /tmp/s.py <<'EOF'\nprint(1)\nEOF\npython3 /tmp/s.py", "mkdir -p /tmp/k && cp /tmp/a /tmp/k/", "rm -f /tmp/s.py", "gcc /tmp/a.c -o /tmp/a && /tmp/a", "echo 'a > b'", "curl -s https://a.org", "cargo tree", "find . -name '*.rs' | wc -l", "bc <<< '2*3'", "echo x | tee /tmp/a",
            "date -d '2028-02-29' +%A", "sed -n 1,5p f", "echo err >&2", "cd /tmp && cat > a.c <<'EOF'\nint main(){}\nEOF\ngcc a.c -o a && ./a && rm a.c", "D=$(mktemp -d) && echo x > \"$D/a.c\" && rm -r $D", "D=$(mktemp -d); cd $D; echo x > a.c",
        ] {
            assert!(!changes(c), "{}", c);
        }
    }
}
