//! What a file is, by its ending or else by its first bytes, and how the preview sends it.

use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Html,
    Svg,
    Image,
    Pdf,
    Markdown,
    Code,
    Text,
    Csv,
    Audio,
    Video,
    Server,
    /// A page that the VM read. Only ever text.
    Webpage,
}

impl Kind {
    /// The name in the wire contract.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Html => "html",
            Kind::Svg => "svg",
            Kind::Image => "image",
            Kind::Pdf => "pdf",
            Kind::Markdown => "markdown",
            Kind::Code => "code",
            Kind::Text => "text",
            Kind::Csv => "csv",
            Kind::Audio => "audio",
            Kind::Video => "video",
            Kind::Server => "server",
            Kind::Webpage => "webpage",
        }
    }
    /// Files of these kinds keep earlier versions and have a code view.
    pub fn is_text(self) -> bool {
        matches!(self, Kind::Html | Kind::Svg | Kind::Markdown | Kind::Code | Kind::Text | Kind::Csv)
    }
    /// A coding session writes many of these, so writing one makes no card.
    pub fn is_source(self) -> bool {
        matches!(self, Kind::Code | Kind::Text)
    }
    /// Opens the panel by itself.
    pub fn is_page(self) -> bool {
        matches!(self, Kind::Html | Kind::Svg)
    }
}

/// Ending, kind, language of the code view.
const TEXTS: [(&str, Kind, &str); 62] = [
    ("html", Kind::Html, "html"), ("htm", Kind::Html, "html"), ("xhtml", Kind::Html, "html"), ("svg", Kind::Svg, "xml"),
    ("md", Kind::Markdown, "markdown"), ("markdown", Kind::Markdown, "markdown"), ("csv", Kind::Csv, "csv"), ("tsv", Kind::Csv, "csv"),
    ("txt", Kind::Text, "text"), ("log", Kind::Text, "text"), ("rst", Kind::Text, "text"), ("org", Kind::Text, "text"), ("srt", Kind::Text, "text"),
    ("css", Kind::Code, "css"), ("scss", Kind::Code, "css"), ("js", Kind::Code, "javascript"), ("mjs", Kind::Code, "javascript"),
    ("cjs", Kind::Code, "javascript"), ("jsx", Kind::Code, "javascript"), ("ts", Kind::Code, "typescript"), ("tsx", Kind::Code, "typescript"),
    ("vue", Kind::Code, "html"), ("json", Kind::Code, "json"), ("jsonl", Kind::Code, "json"), ("xml", Kind::Code, "xml"),
    ("yaml", Kind::Code, "yaml"), ("yml", Kind::Code, "yaml"), ("toml", Kind::Code, "toml"), ("ini", Kind::Code, "ini"), ("conf", Kind::Code, "ini"),
    ("py", Kind::Code, "python"), ("ipynb", Kind::Code, "json"), ("rs", Kind::Code, "rust"), ("c", Kind::Code, "c"), ("h", Kind::Code, "c"),
    ("cpp", Kind::Code, "cpp"), ("cc", Kind::Code, "cpp"), ("hpp", Kind::Code, "cpp"), ("ino", Kind::Code, "cpp"), ("cs", Kind::Code, "csharp"),
    ("java", Kind::Code, "java"), ("kt", Kind::Code, "kotlin"), ("go", Kind::Code, "go"), ("rb", Kind::Code, "ruby"), ("php", Kind::Code, "php"),
    ("swift", Kind::Code, "swift"), ("lua", Kind::Code, "lua"), ("r", Kind::Code, "r"), ("jl", Kind::Code, "julia"), ("m", Kind::Code, "matlab"),
    ("pl", Kind::Code, "perl"), ("sh", Kind::Code, "bash"), ("bash", Kind::Code, "bash"), ("zsh", Kind::Code, "bash"), ("fish", Kind::Code, "bash"),
    ("sql", Kind::Code, "sql"), ("tex", Kind::Code, "tex"), ("v", Kind::Code, "verilog"), ("sv", Kind::Code, "verilog"), ("vhd", Kind::Code, "vhdl"),
    ("diff", Kind::Code, "diff"), ("patch", Kind::Code, "diff"),
];

/// Ending, kind, MIME type; only what browsers can show.
const BINARIES: [(&str, Kind, &str); 23] = [
    ("png", Kind::Image, "image/png"), ("jpg", Kind::Image, "image/jpeg"), ("jpeg", Kind::Image, "image/jpeg"), ("gif", Kind::Image, "image/gif"),
    ("webp", Kind::Image, "image/webp"), ("avif", Kind::Image, "image/avif"), ("bmp", Kind::Image, "image/bmp"), ("ico", Kind::Image, "image/x-icon"),
    ("apng", Kind::Image, "image/apng"), ("pdf", Kind::Pdf, "application/pdf"),
    ("mp3", Kind::Audio, "audio/mpeg"), ("wav", Kind::Audio, "audio/wav"), ("ogg", Kind::Audio, "audio/ogg"), ("oga", Kind::Audio, "audio/ogg"),
    ("opus", Kind::Audio, "audio/ogg"), ("flac", Kind::Audio, "audio/flac"), ("m4a", Kind::Audio, "audio/mp4"), ("aac", Kind::Audio, "audio/aac"),
    ("mp4", Kind::Video, "video/mp4"), ("m4v", Kind::Video, "video/mp4"), ("webm", Kind::Video, "video/webm"), ("ogv", Kind::Video, "video/ogg"),
    ("mov", Kind::Video, "video/quicktime"),
];

const FONTS: [(&str, &str); 4] = [("woff2", "font/woff2"), ("woff", "font/woff"), ("ttf", "font/ttf"), ("otf", "font/otf")];

pub const HTML: &str = "text/html; charset=utf-8";
pub const PLAIN: &str = "text/plain; charset=utf-8";
pub const SVG: &str = "image/svg+xml; charset=utf-8";
pub const PDF: &str = "application/pdf";

pub fn ending(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

/// By the name alone.
pub fn by_name(p: &Path) -> Option<Kind> {
    let e = ending(p);
    if e.is_empty() {
        let name = p.file_name()?.to_str()?;
        return matches!(name, "Makefile" | "Dockerfile" | "Justfile").then_some(Kind::Code);
    }
    TEXTS.iter().find(|t| t.0 == e).map(|t| t.1).or_else(|| BINARIES.iter().find(|t| t.0 == e).map(|t| t.1))
}

/// By the first bytes, for a name that says nothing. None: something that the panel cannot show.
pub fn by_content(head: &[u8]) -> Option<Kind> {
    if let Some(m) = binary_type(head) {
        return Some(if m == PDF { Kind::Pdf } else { Kind::Image });
    }
    let text = match std::str::from_utf8(head) {
        Ok(t) => t,
        // the head can end inside a character
        Err(e) if e.error_len().is_none() => std::str::from_utf8(&head[..e.valid_up_to()]).unwrap_or(""),
        Err(_) => return None,
    };
    if text.contains('\0') {
        return None;
    }
    let low = text.trim_start_matches('\u{feff}').trim_start().to_ascii_lowercase();
    Some(if low.starts_with("<!doctype html") || low.starts_with("<html") {
        Kind::Html
    } else if low.starts_with("<svg") || (low.starts_with("<?xml") && low.contains("<svg")) {
        Kind::Svg
    } else {
        Kind::Text
    })
}

fn binary_type(head: &[u8]) -> Option<&'static str> {
    let webp = head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP".as_slice());
    [(&b"%PDF-"[..], PDF), (b"\x89PNG\r\n", "image/png"), (b"\xff\xd8\xff", "image/jpeg"), (b"GIF8", "image/gif")]
        .iter()
        .find(|(m, _)| head.starts_with(m))
        .map(|(_, t)| *t)
        .or(webp.then_some("image/webp"))
}

/// The language of the code view.
pub fn language(p: &Path, kind: Kind) -> &'static str {
    let e = ending(p);
    match (TEXTS.iter().find(|t| t.0 == e), kind) {
        (Some(t), _) => t.2,
        (None, Kind::Html) => "html",
        (None, Kind::Svg) => "xml",
        (None, _) => "text",
    }
}

/// The type of an artifact itself. Source code comes as text to read.
pub fn main_type(p: &Path, kind: Kind, data: &[u8]) -> &'static str {
    match kind {
        Kind::Html => HTML,
        Kind::Svg => SVG,
        Kind::Pdf => PDF,
        Kind::Image | Kind::Audio | Kind::Video => {
            let e = ending(p);
            BINARIES.iter().find(|t| t.0 == e).map(|t| t.2).or(binary_type(data)).unwrap_or("application/octet-stream")
        }
        _ => PLAIN,
    }
}

/// The type of a file that a page loads.
pub fn part_type(p: &Path) -> &'static str {
    let e = ending(p);
    match e.as_str() {
        "css" => return "text/css; charset=utf-8",
        "js" | "mjs" | "cjs" | "jsx" => return "text/javascript; charset=utf-8",
        "json" | "ipynb" => return "application/json",
        "wasm" => return "application/wasm",
        "xhtml" => return "application/xhtml+xml",
        "xml" => return "text/xml; charset=utf-8",
        _ => {}
    }
    if let Some(f) = FONTS.iter().find(|f| f.0 == e) {
        return f.1;
    }
    by_name(p).map_or("application/octet-stream", |k| main_type(p, k, b""))
}

/// Endings that a page may load from its folder, although the file is older than the session.
pub fn is_page_part(p: &Path) -> bool {
    let e = ending(p);
    matches!(e.as_str(), "css" | "js" | "mjs" | "cjs")
        || FONTS.iter().any(|f| f.0 == e)
        || matches!(by_name(p), Some(Kind::Image | Kind::Svg | Kind::Audio | Kind::Video))
}

/// Kind, ending and language for a code block of an answer.
pub fn snippet(lang: &str) -> (Kind, &'static str, String) {
    let low = lang.trim().to_ascii_lowercase();
    let clean: String = low.chars().take_while(|c| c.is_ascii_alphanumeric() || "+#-_".contains(*c)).take(20).collect();
    match clean.as_str() {
        "html" | "htm" | "xhtml" => (Kind::Html, "html", "html".into()),
        "svg" => (Kind::Svg, "svg", "xml".into()),
        "markdown" | "md" => (Kind::Markdown, "md", "markdown".into()),
        "csv" | "tsv" => (Kind::Csv, if clean == "tsv" { "tsv" } else { "csv" }, "csv".into()),
        l => match TEXTS.iter().find(|t| t.1 == Kind::Code && (t.0 == l || t.2 == l)) {
            Some(t) => (Kind::Code, t.0, t.2.into()),
            None => (Kind::Code, "txt", if clean.is_empty() { "text".into() } else { clean }),
        },
    }
}

/// Does this page load something from the internet? A look at what stands before each address, not a parser.
/// A link that the user would have to click does not count.
pub fn uses_net(text: &str) -> bool {
    let low = text.to_ascii_lowercase();
    let import_map = low.contains("importmap");
    low.match_indices("//").any(|(i, _)| {
        let before = &low[..i];
        let before = before.strip_suffix("https:").or(before.strip_suffix("http:")).or(before.strip_suffix("wss:")).or(before.strip_suffix("ws:")).unwrap_or(before);
        let host = low.as_bytes().get(i + 2).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'[');
        host && loads(before, import_map)
    })
}

/// Does the text before an address load it?
fn loads(before: &str, import_map: bool) -> bool {
    let open = before.trim_end();
    let bare = open.trim_end_matches(['"', '\'', '`']);
    let quoted = bare.len() < open.len();
    let bare = bare.trim_end();
    if bare.ends_with("url(") {
        return true;
    }
    if quoted && (["import", "from", "fetch(", "import(", "importscripts(", "worker(", "websocket(", "eventsource("].iter().any(|w| bare.ends_with(w)) || (import_map && bare.ends_with(':'))) {
        return true;
    }
    // XMLHttpRequest: .open("GET", "https://
    if quoted && bare.ends_with(',') && tail(bare, 30).contains(".open(") {
        return true;
    }
    let Some(attribute) = bare.strip_suffix('=').map(str::trim_end) else { return false };
    let start = attribute.trim_end_matches(|c: char| c.is_ascii_alphanumeric() || c == '-' || c == ':').len();
    // the text of the tag up to here; empty in a script
    let tag = tail(&attribute[..start], 1000).rsplit_once('<').map_or("", |t| t.1);
    let name = tag.split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("");
    match &attribute[start..] {
        "src" | "srcset" | "poster" => true,
        "data" => name == "object",
        "href" | "xlink:href" => match name {
            "link" => !["canonical", "alternate", "author", "license"].iter().any(|r| tag.contains(r)),
            "image" | "use" | "script" | "feimage" => true,
            _ => false,
        },
        _ => false,
    }
}

/// About the last `n` bytes.
fn tail(s: &str, n: usize) -> &str {
    let mut from = s.len().saturating_sub(n);
    while !s.is_char_boundary(from) {
        from += 1;
    }
    &s[from..]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_by_ending_and_content() {
        let k = |n: &str| by_name(Path::new(n));
        for (n, want) in [
            ("a.HTML", Kind::Html), ("a.svg", Kind::Svg), ("a.jpeg", Kind::Image), ("a.pdf", Kind::Pdf), ("a.md", Kind::Markdown), ("a.rs", Kind::Code),
            ("a.txt", Kind::Text), ("a.csv", Kind::Csv), ("a.mp3", Kind::Audio), ("a.webm", Kind::Video), ("a.ts", Kind::Code), ("Makefile", Kind::Code),
        ] {
            assert_eq!(k(n), Some(want), "{}", n);
        }
        assert!(k("a.docx").is_none() && k("noending").is_none() && k("..").is_none());
        for (head, want) in [
            (&b"%PDF-1.7"[..], Some(Kind::Pdf)), (b"\x89PNG\r\n\x1a\n", Some(Kind::Image)), (b"\n<!DOCTYPE HTML><p>", Some(Kind::Html)),
            (b"<?xml version='1.0'?><svg/>", Some(Kind::Svg)), (b"hello \xe2\x82", Some(Kind::Text)), (b"PK\x03\x04\0\0", None), (b"\xff\xfe\x01", None),
        ] {
            assert_eq!(by_content(head), want, "{:?}", head);
        }
    }

    #[test]
    fn types_for_the_browser() {
        let p = Path::new("app.js");
        assert_eq!((main_type(p, Kind::Code, b""), part_type(p)), (PLAIN, "text/javascript; charset=utf-8"));
        assert_eq!(main_type(Path::new("noending"), Kind::Image, b"GIF89a"), "image/gif");
        assert_eq!(part_type(Path::new("x.woff2")), "font/woff2");
        assert!(is_page_part(p) && is_page_part(Path::new("a.png")) && is_page_part(Path::new("a.ttf")));
        for no in ["a.html", "a.json", "a.txt", "a.pdf", "a.py", "key", "a.csv"] {
            assert!(!is_page_part(Path::new(no)), "{}", no);
        }
    }

    #[test]
    fn snippet_languages() {
        assert_eq!(snippet("HTML"), (Kind::Html, "html", "html".into()));
        assert_eq!(snippet("python title=x"), (Kind::Code, "py", "python".into()));
        assert_eq!(snippet("rs").1, "rs");
        assert_eq!(snippet(""), (Kind::Code, "txt", "text".into()));
        assert_eq!(snippet("../../x"), (Kind::Code, "txt", "text".into()));
    }

    #[test]
    fn what_loads_from_the_internet() {
        for yes in [
            r#"<script src="https://cdn.x/a.js">"#, "<img alt=x src=//x.org/a.png>", r#"<link rel="stylesheet" href="https://fonts.x/css">"#,
            "body{background:url( 'http://x.org/a.png')}", r#"@import "https://x.org/a.css";"#, "@import url(//x.org/a.css)",
            r#"import * as T from 'https://x.org/t.js'"#, r#"const r = await fetch("https://api.x.org")"#, r#"img.src = "https://x.org/a.png""#,
            r#"<script type="importmap">{"imports":{"three":"https://x.org/t.js"}}</script>"#, r#"<image xlink:href="http://x.org/a.png"/>"#,
            r#"r.open("GET", "https://x.org")"#,
        ] {
            assert!(uses_net(yes), "{}", yes);
        }
        for no in [
            r#"<a class="b" href="https://x.org">x</a>"#, r#"<svg xmlns="http://www.w3.org/2000/svg">"#, "see https://x.org/ // comment", "", "//",
            r#"<link rel="canonical" href="https://x.org">"#, "downloaded from https://x.org", r#"<script src="app.js"></script>"#, "x = //todo",
            r#"document.createElementNS("http://www.w3.org/2000/svg", "g")"#,
        ] {
            assert!(!uses_net(no), "{}", no);
        }
        assert!(!uses_net(&"é=//é".repeat(2000)));
        // letters that are longer than one byte, right before an address
        for odd in ["é=//a", "größe=\"https://x.org\"", "<p title=“src=http://x.org”>", "日本='//x'"] {
            uses_net(odd);
        }
        assert!(uses_net("„src=http://x.org/a.js"));
    }
}
