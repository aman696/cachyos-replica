//! Answers may only cite pages that were opened. Asking Qwen for this is not enough, so the answer is checked.

/// Heads the note under an answer that still cites unopened pages.
pub const CAREFUL: &str = "**Careful:** Qwen has not opened these pages it cites:";

/// Links in `answer` that were not read and are not in `known` (the user's prompt, earlier turns). Links to this
/// computer and links under a "Not read" heading are fine.
pub fn unread(answer: &str, read: &[String], known: &str) -> Vec<String> {
    let mut fine: Vec<String> = read.iter().map(|u| key(u)).collect();
    fine.extend(urls(known).iter().map(|u| key(u)));
    let (mut out, mut marked) = (Vec::new(), false);
    for line in answer.lines() {
        let head = line.trim_start_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
        let label = head.strip_prefix("not read").map(|r| r.trim_start_matches(['*', '_', ' ']));
        if label.is_some_and(|r| r.is_empty() || r.starts_with(':')) {
            marked = true;
        } else if head.starts_with("sources") || line.starts_with('#') || bold_label(line) {
            marked = false;
        }
        if !marked {
            for u in urls(line) {
                let k = key(&u);
                if !fine.contains(&k) && !local(&k) {
                    fine.push(k); // each one once
                    out.push(u);
                }
            }
        }
    }
    out
}

/// http(s) links in Markdown or plain text.
pub fn urls(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find("http") {
        rest = &rest[i..];
        let Some(host) = rest.strip_prefix("https://").or(rest.strip_prefix("http://")) else {
            rest = &rest[4..];
            continue;
        };
        let stop = |c: char| c.is_whitespace() || "<>\"'`|\\".contains(c);
        let mut u = &rest[..rest.len() - host.len() + host.find(stop).unwrap_or(host.len())];
        rest = &rest[u.len()..];
        loop {
            let open = |a: char, b: char| u.ends_with(b) && u.matches(b).count() > u.matches(a).count();
            if u.ends_with(['.', ',', ';', ':', '!', '?', '*', '_', '…']) || open('(', ')') || open('[', ']') {
                u = &u[..u.len() - u.chars().next_back().map_or(1, char::len_utf8)];
            } else {
                break;
            }
        }
        if u.split_once("://").is_some_and(|(_, h)| h.starts_with(|c: char| c.is_alphanumeric() || c == '[')) {
            out.push(u.to_string());
        }
    }
    out
}

/// `**Conclusion:** ...` or `**Conclusion**` alone on its line, but not a link in bold.
fn bold_label(line: &str) -> bool {
    let Some((label, rest)) = line.strip_prefix("**").and_then(|l| l.split_once("**")) else { return false };
    !label.contains("http") && (label.ends_with(':') || rest.starts_with(':') || rest.trim().is_empty())
}

/// `k` (from `key`) is on this computer: the whole host counts, so not localhost.evil.com or localhost:80@evil.com.
fn local(k: &str) -> bool {
    let host = k.split(['/', '?']).next().unwrap_or(k);
    let host = host.rsplit_once(':').filter(|(_, port)| port.chars().all(|c| c.is_ascii_digit())).map_or(host, |x| x.0);
    ["localhost", "127.0.0.1", "[::1]", "0.0.0.0"].contains(&host)
}

/// The same page, written differently: http or https, www., a #part and a last slash make no difference.
fn key(url: &str) -> String {
    let u = url.split_once("://").map_or(url, |x| x.1);
    let u = u.split('#').next().unwrap_or(u).trim_end_matches('/');
    let (host, path) = u.split_at(u.find('/').unwrap_or(u.len()));
    let host = host.to_lowercase();
    format!("{}{}", host.strip_prefix("www.").unwrap_or(&host), path)
}

/// The user's own text and the links that earlier answers cited.
pub fn known(prompt: &str, history: &[crate::harness::Turn]) -> String {
    let mut s = prompt.to_string();
    for h in history {
        s = s + "\n" + crate::attach::typed(&h.user);
        // the steps of a turn without an answer are no citations: a link can stand there in a curl command
        if !h.assistant.contains(CAREFUL) && !h.assistant.starts_with(crate::turn::UNFINISHED) {
            s = s + "\n" + &unread(&h.assistant, &[], "").join("\n"); // without those under "Not read"
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unread_links_of_earlier_answers_stay_unread() {
        let t = |a: &str| crate::harness::Turn { user: "mine https://u.com/1".into(), assistant: a.into() };
        let k = known("https://p.com/1", &[t("Sources:\n- https://ok.com/1\nNot read:\n- https://no.com/1"), t(&format!("https://bad.com/1\n\n{}\n- https://bad.com/1", CAREFUL))]);
        let all = "https://p.com/1 https://u.com/1 https://ok.com/1 https://no.com/1 https://bad.com/1";
        assert_eq!(unread(all, &[], &k), ["https://no.com/1", "https://bad.com/1"]);
    }

    fn un(answer: &str, read: &[&str]) -> Vec<String> {
        unread(answer, &read.iter().map(|s| s.to_string()).collect::<Vec<_>>(), "see https://known.org/x and")
    }

    #[test]
    fn finds_what_was_not_opened() {
        let read = ["https://www.lwn.net/Articles/1/", "https://en.wikipedia.org/wiki/Lake_(cpu)"];
        let ok = "A [1], (http://lwn.net/Articles/1#top), [x](https://lwn.net/Articles/1). **https://en.wikipedia.org/wiki/Lake_(cpu)**\n\
                  Yours: https://known.org/x, my server http://127.0.0.1:8000/ and http://localhost:3000.";
        assert_eq!(un(ok, &read), Vec::<String>::new());
        let bad = "Sources:\n1. https://a.com/one ; https://b.org/two?id=3.\n2. <https://a.com/one>\n3. https://lwn.net/Articles/2 | x";
        assert_eq!(un(bad, &read), ["https://a.com/one", "https://b.org/two?id=3", "https://lwn.net/Articles/2"]);
        assert_eq!(un("https://a.com/x?id=1", &["https://a.com/x?id=2"]).len(), 1);
        assert_eq!(un("http:// https://. é https://é.com/ü", &[]), ["https://é.com/ü"]);
    }

    #[test]
    fn only_this_computer_is_local() {
        assert!(un("http://localhost http://LOCALHOST:3000/a http://127.0.0.1?x=1 http://127.0.0.1:80 http://[::1]:80/ http://[::1]/a http://0.0.0.0:1", &[]).is_empty());
        for bad in ["http://localhost.evil.com/", "http://127.0.0.1.nip.io/x", "http://localhost:80@evil.com/", "http://localhost@evil.com", "http://127.0.0.11/"] {
            assert_eq!(un(bad, &[]).len(), 1, "{}", bad);
        }
    }

    #[test]
    fn only_a_heading_marks_links_as_not_read() {
        for l in ["Not ready for production.", "Not reading from disk:", "Not read yet by many people", "- not readable: x"] {
            assert_eq!(un(&format!("{}\nhttps://a.com/1", l), &[]).len(), 1, "{}", l);
        }
        for l in ["Not read", "Not read:", "## Not read", "**Not read:**", "**Not read**:", "_Not read_", "- Not read: https://b.com/2"] {
            assert!(un(&format!("{}\nhttps://a.com/1", l), &[]).is_empty(), "{}", l);
        }
        for h in ["## Conclusion", "**Conclusion:**", "**Conclusion**", "**Conclusion**: so", "**Conclusion:** so"] {
            assert_eq!(un(&format!("**Not read:**\n- https://a.com/1\n\n{}\nhttps://c.com/3", h), &[]), ["https://c.com/3"], "{}", h);
        }
        let list = "Not read:\n**[A](https://a.com/1)**\n**https://b.com/2**\n**B** is a shop\nhttps://c.com/3\n- **C:** https://d.com/4";
        assert!(un(list, &[]).is_empty(), "bold entries of the list");
    }

    #[test]
    fn links_marked_as_not_read_are_fine() {
        let t = "Text https://a.com/1\n\n**Not read:**\n- https://b.com/2\n\nSources:\n1. https://c.com/3";
        assert_eq!(un(t, &["https://a.com/1"]), ["https://c.com/3"]);
        assert_eq!(un("I have not read https://a.com/1", &[]), ["https://a.com/1"]);
    }
}
