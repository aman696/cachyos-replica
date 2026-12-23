//! Which addresses the web tools may open (public http(s) hosts only), and links made absolute.

use super::html::decode_entities;
use std::net::IpAddr;

/// http/https only; no local, private or onion hosts.
pub(super) fn url_allowed(url: &str) -> Result<(), String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .ok_or("only http:// and https:// URLs can be opened")?;
    if url.len() > 2000 || url.chars().any(|c| c.is_control() || c == ' ') {
        return Err("malformed URL".into());
    }
    let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
    if auth.contains('@') {
        return Err("URLs with user info are not allowed".into());
    }
    let host = if let Some(h) = auth.strip_prefix('[') {
        h.split(']').next().unwrap_or("").to_string()
    } else {
        auth.rsplit_once(':').map(|(h, p)| if p.chars().all(|c| c.is_ascii_digit()) { h } else { auth }).unwrap_or(auth).to_string()
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return Err("URL has no host".into());
    }
    // curl turns look-alike signs into plain ones: 127。0。0。1 would be this laptop
    if !host.is_ascii() {
        return Err("the host name has non-ASCII letters; use its xn-- form".into());
    }
    if host == "localhost" || [".localhost", ".local", ".lan", ".internal", ".home", ".cachy", ".onion", ".arpa"].iter().any(|s| host.ends_with(s)) {
        return Err(format!("{} is a local or onion host (not allowed in chat mode)", host));
    }
    // curl also reads 127.1, 0x7f.0.0.1 and 0177.0.0.1 as IPv4: a host whose last label is a number must be plain a.b.c.d.
    let last = host.rsplit('.').next().unwrap_or("");
    let numeric = last.starts_with("0x") || (!last.is_empty() && last.chars().all(|c| c.is_ascii_digit()));
    if numeric && host.parse::<IpAddr>().is_err() {
        return Err(format!("{} is not a plain public address", host));
    }
    if host.contains(['{', '}', '*', '\\', '%']) {
        return Err("malformed host name".into());
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        if !ip_public(&ip) {
            return Err(format!("{} is not a public address", host));
        }
    } else if !host.contains('.') {
        return Err(format!("{} is not a public host name", host));
    }
    Ok(())
}

fn ip_public(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let o = v.octets();
            !(v.is_private() || v.is_loopback() || v.is_link_local() || v.is_unspecified() || v.is_broadcast() || v.is_documentation()
                || o[0] == 0 || (o[0] == 100 && (o[1] & 0xc0) == 64) || o[0] >= 224)
        }
        IpAddr::V6(v) => {
            let s = v.segments();
            // Only 2000::/3 is given out for the internet. Outside are ::1, fc00::/7, fe80::/10, ff00::/8 (multicast),
            // ::ffff:0:0/96 and 64:ff9b::/96 (NAT64). Inside, not: Teredo, 6to4 (both can hold a local IPv4 address), documentation.
            (s[0] & 0xe000) == 0x2000 && !(s[..2] == [0x2001, 0] || s[0] == 0x2002 || s[..2] == [0x2001, 0xdb8] || (s[0] == 0x3fff && s[1] < 0x1000))
        }
    }
}

/// `href` as an absolute http(s) address without its #part, the way browsers read it. None: it leads to no other page.
pub(super) fn resolve(base: &str, href: &str) -> Option<String> {
    if href.len() > 2000 {
        return None;
    }
    let h: String = decode_entities(href).trim_matches(|c: char| c <= ' ').chars().filter(|c| !matches!(c, '\t' | '\n' | '\r')).collect();
    let h = h.split('#').next().unwrap_or("");
    if h.is_empty() || h.chars().any(|c| c.is_control() || c == '\u{fffd}') {
        return None;
    }
    let (path, query) = h.split_once('?').map_or((h, None), |(p, q)| (p, Some(q)));
    let path = path.replace('\\', "/");
    let (base_scheme, base_rest) = base.split_once("://")?;
    let base_rest = base_rest.split('#').next().unwrap_or("");
    let (base_rest, base_query) = base_rest.split_once('?').map_or((base_rest, None), |(p, q)| (p, Some(q)));
    let (base_auth, base_path) = base_rest.split_at(base_rest.find('/').unwrap_or(base_rest.len()));

    let scheme = path.split_once(':').filter(|(s, _)| {
        s.starts_with(|c: char| c.is_ascii_alphabetic()) && s.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    });
    let (scheme, rest) = match scheme {
        Some((s, r)) if s.eq_ignore_ascii_case("http") || s.eq_ignore_ascii_case("https") => (s.to_ascii_lowercase(), r),
        Some(_) => return None, // javascript:, mailto:, data: ...
        None => (base_scheme.to_string(), path.as_str()),
    };
    let (auth, full, query) = if rest.starts_with("//") {
        let r = rest.trim_start_matches('/');
        let (a, p) = r.split_at(r.find('/').unwrap_or(r.len()));
        (a, p.to_string(), query)
    } else if rest.len() != path.len() {
        return None; // "https:page": too odd to guess
    } else if rest.is_empty() {
        (base_auth, base_path.to_string(), query.or(base_query))
    } else if rest.starts_with('/') {
        (base_auth, rest.to_string(), query)
    } else {
        (base_auth, format!("{}/{}", base_path.rsplit_once('/').map_or("", |x| x.0), rest), query)
    };
    let mut out = format!("{}://{}{}", scheme, authority(auth, &scheme)?, encode(&no_dots(&full)));
    if let Some(q) = query {
        out.push('?');
        out.push_str(&encode(q));
    }
    Some(out)
}

/// Lowercase host, with the port if it is not the usual one. Only plain ASCII hosts: others can turn into a local
/// address or look like another site. User info is refused, not removed.
fn authority(auth: &str, scheme: &str) -> Option<String> {
    let a = auth.to_ascii_lowercase();
    if a.is_empty() || !a.chars().all(|c| c.is_ascii_alphanumeric() || ".-_:[]".contains(c)) {
        return None;
    }
    let (h, port) = match a.rsplit_once(':') {
        Some((h, p)) if !p.contains(']') => (h, p),
        _ => return Some(a),
    };
    if port.is_empty() {
        return Some(h.to_string());
    }
    match port.parse::<u16>().ok()? {
        80 if scheme == "http" => Some(h.to_string()),
        443 if scheme == "https" => Some(h.to_string()),
        n => Some(format!("{}:{}", h, n)),
    }
}

/// Path without `.` and `..`; it always starts with a slash.
fn no_dots(path: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut parts = path.strip_prefix('/').unwrap_or(path).split('/').peekable();
    while let Some(p) = parts.next() {
        let plain = p.to_ascii_lowercase().replace("%2e", ".");
        if plain == ".." {
            out.pop();
        }
        if plain != "." && plain != ".." {
            out.push(p);
        } else if parts.peek().is_none() {
            out.push(""); // "a/.." is the folder: keep its last slash
        }
    }
    format!("/{}", out.join("/"))
}

/// Percent-encode what may not stand in an address.
fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_graphic() && !b"\"<>`{}|^\\".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_rules() {
        assert!(url_allowed("https://en.wikipedia.org/wiki/Ohm").is_ok());
        assert!(url_allowed("http://example.com:8080/x").is_ok());
        for bad in [
            "file:///etc/passwd", "ftp://x.org", "http://localhost/", "http://127.0.0.1:8095/v1", "http://[::1]/", "http://10.0.0.5/",
            "http://192.168.1.1/", "http://169.254.169.254/latest", "http://router.lan/", "http://x.onion/", "http://searxng.cachy/",
            "http://user@evil.com@127.0.0.1/", "http://intranet/", "http://100.64.0.1/", "http://[::ffff:127.0.0.1]/",
            "http://127.1:8890/", "http://0x7f.0.0.1/", "http://0177.0.0.1/", "http://1.2.3.0x4/", "https://{example.com,127.0.0.1}/",
        ] {
            assert!(url_allowed(bad).is_err(), "{} should be refused", bad);
        }
    }

    #[test]
    fn ipv6_only_from_the_internet() {
        for ok in ["2606:4700:4700::1111", "2001:4860:4860::8888", "2a00:1450:4001::1", "2001:db9::1", "2003::1"] {
            assert!(url_allowed(&format!("http://[{}]/", ok)).is_ok(), "{}", ok);
        }
        for bad in [
            "ff02::1", "ff0e::1", "2001:db8::1", "3fff::1", "2002:7f00:1::", "2002:c0a8:101::1", "2001::1", "2001:0:7f00:1::", "64:ff9b::7f00:1", "64:ff9b::10.0.0.1",
            "64:ff9b:1::1", "::", "::1", "::127.0.0.1", "::ffff:10.0.0.1", "fd00::1", "fe80::1", "fec0::1", "100::1", "4000::1",
        ] {
            assert!(url_allowed(&format!("http://[{}]/", bad)).is_err(), "{} should be refused", bad);
        }
    }

    #[test]
    fn look_alike_hosts_are_refused() {
        for u in ["http://127。0。0。1/", "http://１２７.0.0.1/", "https://ⓛocalhost.local/", "https://münchen.de/"] {
            assert!(url_allowed(u).is_err(), "{}", u);
        }
        assert!(url_allowed("https://xn--mnchen-3ya.de/").is_ok());
    }
}
