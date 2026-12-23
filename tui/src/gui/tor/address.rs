//! Which addresses the Tor window opens.

const MAX: usize = 2048;
const HOST_MAX: usize = 253;

/// `name.onion`, perhaps with a port and a path, and nothing in front of it.
fn bare_onion(url: &str) -> bool {
    let host = url.split(['/', '?', '#', ':']).next().unwrap_or("");
    host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase().ends_with(".onion")
}

/// The address as the browser in the VM gets it: ASCII only. Err: why not, for the user.
pub fn check(url: &str) -> Result<String, String> {
    let no = |why: &str| Err(why.to_string());
    if url.len() > MAX {
        return no("This address is too long (at most 2048 characters).");
    }
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return no("This address has a space or a control character in it.");
    }
    // Pages and answers often give an onion address without its scheme, and the chat marks it as an address.
    let full = if bare_onion(url) { format!("http://{}", url) } else { url.to_string() };
    let Some((scheme, rest)) = full.split_once("://") else { return no("Only http and https addresses can be opened.") };
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return no("Only http and https addresses can be opened.");
    }
    let (authority, rest) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    // A browser reads a backslash as a slash, so the host would be another one than it looks.
    if authority.contains(['@', '\\', '%']) {
        return no("This address has a user name or a sign in its host that does not belong there.");
    }
    let (host, port) = authority.split_once(':').map_or((authority, None), |(h, p)| (h, Some(p)));
    if port.is_some_and(|p| p != "80" && p != "443") {
        return no("Only the ports 80 and 443 can be opened.");
    }
    if !host.is_ascii() {
        // letters of other alphabets can look like Latin ones
        return no("The host of this address has letters outside a to z. Use its xn-- form.");
    }
    let label = |l: &str| !l.is_empty() && l.len() <= 63 && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if host.len() > HOST_MAX || !host.strip_suffix('.').unwrap_or(host).split('.').all(label) {
        return no("The host of this address is not valid.");
    }
    let mut out = format!("{}://{}", scheme, authority.to_ascii_lowercase());
    for b in rest.bytes() {
        match b {
            b'"' | b'<' | b'>' | b'\\' | b'^' | b'`' | b'{' | b'|' | b'}' | 128.. => out.push_str(&format!("%{:02X}", b)),
            _ => out.push(b as char),
        }
    }
    if out.len() > MAX {
        return no("This address is too long (at most 2048 characters).");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_web_addresses() {
        for same in [
            "http://a.onion", "https://example.org/", "http://example.org:80/x", "https://example.org:443?q=1#top", "http://a_b.example.org./a%20b?x=http://b/",
            "http://xn--bcher-kva.example/", "http://example.org/@me:8080", "http://192.0.2.1/",
        ] {
            assert_eq!(check(same).as_deref(), Ok(same));
        }
        assert_eq!(check("HTTP://Example.ORG/Path").as_deref(), Ok("http://example.org/Path"));
        assert_eq!(check("http://a.b/bücher\\\"{x}").as_deref(), Ok("http://a.b/b%C3%BCcher%5C%22%7Bx%7D"));
        assert!(check(&format!("http://a.b/{}", "x".repeat(MAX - 11))).is_ok());
        for (bare, full) in [("a.onion", "http://a.onion"), ("Www.A.ONION/Path?u=http://b/", "http://www.a.onion/Path?u=http://b/"), ("a.onion:80/x", "http://a.onion:80/x"), ("a.onion#t", "http://a.onion#t")] {
            assert_eq!(check(bare).as_deref(), Ok(full));
        }
    }

    #[test]
    fn refuses_everything_else() {
        let long = format!("http://a.b/{}", "x".repeat(MAX - 10));
        let grows = format!("http://a.b/{}", "ü".repeat(1000));
        let label = format!("http://{}.org/", "a".repeat(64));
        let host = format!("http://{}org/", "a.".repeat(130));
        for bad in [
            "", "a.b", "onion", ".onion", "http:a.onion", "javascript:a.onion", "mailto:x@a.onion", "x@a.onion", "a.onion:8080", "a.onion\\x", "a.onion.b", "b/a.onion", "javascript:alert(1)", "javascript://a.b/%0aalert(1)", "data:text/html,x", "file:///etc/passwd", "about:config", "ftp://a.b/",
            "view-source:http://a.b/", " http://a.b/", "http:a.b", "http:/a.b", "http://", "http:///x", "http://user@a.b/", "http://user:pw@a.b/", "http://a.b:80@evil.org/",
            "http://a.b\\@evil.org/", "http://a.b%2f@evil.org", "http://a.b:8080/", "http://a.b:/", "http://a.b:080/", "http://a.b:80:80/", "http://a.b:+80/", "http://[::1]/",
            "http://a.b/a b", "http://a.b/\n", "http://a.b/\0", "http://a.b/\u{7f}", "http://a.b/\u{85}", "http://a.b/\u{a0}", "http://a.b/\u{2028}", "http://a.b/\tx",
            "http://bücher.example/", "http://аpple.com/", "http://a..b/", "http://.a.b/", "http://a.b../", "http://a,b/", "http://$(id)/", "--help", &long, &grows, &label, &host,
        ] {
            assert!(check(bad).is_err(), "{bad:?}");
        }
    }
}
