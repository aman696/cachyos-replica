//! Which addresses the web tools may open: public http(s) hosts only.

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
            !(v.is_loopback() || v.is_unspecified() || (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfe80 || v.to_ipv4_mapped().is_some())
        }
    }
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
}
