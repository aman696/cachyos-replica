//! Commands that `bash` and `open_result` refuse by their text: the dark web, and servers that `bash` would wait for.

/// The dark web is for the VM only. This catches the usual ways to it from a shell; a script Qwen writes could still
/// open the Tor port, so the system prompt forbids it too.
pub(super) fn uses_tor(cmd: &str) -> bool {
    let low = cmd.to_lowercase();
    let words: Vec<&str> = low.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let fetches = ["curl", "wget", "http", "https"].iter().any(|w| words.contains(w));
    words.iter().any(|w| matches!(*w, "9050" | "9150" | "torsocks" | "torify" | "torbrowser"))
        || words.windows(2).any(|w| w == ["net", "tor"] || (w[1] == "onion" && matches!(w[0].len(), 16 | 56)))
        || (fetches && low.contains(".onion"))
        || starts_dark_kestrel(&low)
}

/// `kestrel dark`, or a VM mode whose router may pick the dark web by itself.
fn starts_dark_kestrel(low: &str) -> bool {
    low.split(['&', ';', '|', '\n', '(', ')']).any(|part| {
        let mut words = part.split_whitespace().map(|w| w.trim_matches(['"', '\'', '`']));
        if !words.any(|w| w == "kestrel" || w.ends_with("/kestrel")) {
            return false;
        }
        let rest: Vec<&str> = words.collect();
        // with one of these the router has no choice
        let fixed = rest.iter().any(|w| matches!(*w, "--net=none" | "--net=internet" | "--force-net=none" | "--force-net=internet"))
            || rest.windows(2).any(|w| matches!(w[0], "--net" | "--force-net") && matches!(w[1], "none" | "internet"));
        rest.first() == Some(&"dark") || (rest.contains(&"--abliterated") && !rest.contains(&"--chat")) || (rest.contains(&"--auto") && !fixed)
    })
}

/// The usual local web servers. In bash they would block until the time limit, or be left running after kestrel.
pub(super) fn starts_server(cmd: &str) -> bool {
    cmd.split(['&', ';', '|', '\n', '(', ')', '{', '}']).any(|part| {
        // VAR=value and wrappers in front
        let mut words = part.split_whitespace().skip_while(|w| w.contains('=') || matches!(*w, "nohup" | "setsid" | "exec" | "env"));
        let prog = words.next().unwrap_or("");
        let rest = words.collect::<Vec<_>>().join(" ");
        match prog.rsplit('/').next().unwrap_or("") {
            p if p.starts_with("python") => rest.contains("-m http.server"),
            "npm" | "pnpm" | "yarn" => matches!(rest.as_str(), "start" | "dev" | "run dev" | "run start"),
            "flask" => rest.starts_with("run"),
            _ => false,
        }
    })
}

#[cfg(test)]
mod tests {
    use crate::agent::tests::{call, tmpdir};
    use super::super::Agent;
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};

    #[test]
    fn servers_are_sent_to_open_result() {
        for c in ["python3 -m http.server 8123", "cd x && python -m http.server &", "PORT=3000 npm run dev", "flask run", "cd x && (python3 -m http.server 8471 >/dev/null 2>&1 &) && sleep 1", "nohup python3 -m http.server &", "{ npm start; }"] {
            assert!(starts_server(c), "{}", c);
        }
        for c in ["grep -rn http.server .", "npm run build", "pkill -f 'http.server'", "echo flask run"] {
            assert!(!starts_server(c), "{}", c);
        }
        let t = Instant::now();
        let (label, out) = Agent::new(tmpdir("server")).run(&call("bash", r#"{"command":"python3 -m http.server 0"}"#), &AtomicBool::new(false));
        assert!(t.elapsed() < Duration::from_secs(1) && label.ends_with('✗') && out.contains("open_result"), "{}", out);
    }

    #[test]
    fn laptop_commands_never_use_tor() {
        let onion = "a2".repeat(28);
        let bad = [
            "curl --socks5-hostname 127.0.0.1:9050 https://example.org".to_string(),
            "torsocks wget x".into(),
            "cachy-research run x 'q' --net tor".into(),
            "~/cachyos-replica/bin/kestrel --net=tor hi".into(),
            "kestrel --force-net  tor hi".into(),
            format!("echo {}.onion", onion),
            "curl http://short.onion/".into(),
            "kestrel dark 'who runs x'".into(),
            "cd /tmp && ~/cachyos-replica/bin/kestrel dark --plain hi".into(),
            "bash -c \"kestrel dark hi\"".into(),
            "kestrel --plain --abliterated hi".into(),
            "kestrel --auto --model abliterated hi".into(),
            "kestrel --plain --auto hi".into(),
        ];
        for c in &bad {
            assert!(uses_tor(c), "{}", c);
        }
        for c in ["git log --oneline | grep factor", "grep -rn '.onion' src", "cachy-research run x 'q' --net internet", "ls 19050",
            "kestrel abl --plain hi", "kestrel --abliterated --chat hi", "kestrel --plain --auto --net none hi", "kestrel --model abliterated hi", "cd kestrel && grep -rn dark src", "ls ~/kestrel; echo dark"] {
            assert!(!uses_tor(c), "{}", c);
        }
        for tool in ["bash", "open_result"] {
            let args = format!(r#"{{"command":"{}"}}"#, bad[0]);
            let (label, out) = Agent::new(tmpdir("tor")).run(&call(tool, &args), &AtomicBool::new(false));
            assert!(label.ends_with('✗') && out.contains("dark web"), "{} {}", label, out);
        }
    }
}
