use super::*;
use crate::agent::Agent;
use crate::engine::ToolCall;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::sync::atomic::AtomicBool;

type Asked = Arc<Mutex<Vec<(String, bool)>>>;

/// A folder, a list for it that looks at the disk every time, and what the "desktop" was asked to open.
fn setup(tag: &str) -> (PathBuf, Artifacts, Asked) {
    let d = std::env::temp_dir().join(format!("kestrel-artifacts-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let asked = Asked::default();
    let to = asked.clone();
    let mut a = Artifacts::with(
        SystemTime::now(),
        Box::new(move |w, folder| {
            lock(&to).push((w.into(), folder));
            Ok(())
        }),
    );
    let i = Arc::get_mut(&mut a.0).unwrap();
    (i.pause, i.home) = (Duration::ZERO, Some("/nowhere/home".into()));
    a.set_port(4321);
    (d.canonicalize().unwrap(), a, asked)
}

/// `write`, as the tool does it.
fn write(a: &Artifacts, p: &Path, text: &str) -> Option<String> {
    let new = !p.exists();
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
    let label = format!("✎ write {}", p.display());
    a.wrote(p, new, &label);
    a.of_step(&label)
}

fn show(a: &Artifacts, p: &Path) -> String {
    let label = format!("▶ open {}", p.display());
    a.show_file(p, false, &label).unwrap();
    a.of_step(&label).unwrap()
}

fn get(a: &Artifacts, path: String) -> Response {
    a.serve(&Request { method: "GET".into(), path, ..Default::default() })
}

fn body(a: &Artifacts, path: String) -> String {
    let r = get(a, path);
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    String::from_utf8(r.body).unwrap()
}

fn field(a: &Artifacts, id: &str, key: &str) -> Val {
    let l = a.list();
    l.as_arr().unwrap().iter().find(|v| v.get_str("id") == Some(id)).unwrap().get(key).unwrap().clone()
}

fn names(a: &Artifacts) -> Vec<String> {
    a.list().as_arr().unwrap().iter().map(|v| v.get_str("name").unwrap().to_string()).collect()
}

fn n(x: usize) -> Val {
    Val::Num(x as f64)
}

/// An older session file: made before this session.
fn later(a: &mut Artifacts) {
    Arc::get_mut(&mut a.0).unwrap().started = SystemTime::now() + Duration::from_secs(60);
}

#[test]
fn a_page_opens_once_and_keeps_its_versions() {
    let (d, a, _) = setup("versions");
    let p = d.join("clock.html");
    let id = write(&a, &p, "one").unwrap();
    assert!(id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()));
    let news = a.news();
    assert!(news.changed && news.open == Some(id.clone()));
    for t in ["two", "two", "three"] {
        assert_eq!(write(&a, &p, t), Some(id.clone()), "one artifact per file");
    }
    let news = a.news();
    assert!(news.changed && news.open.is_none(), "it does not pop up again");
    assert!(!a.news().changed);
    assert_eq!((field(&a, &id, "versions"), field(&a, &id, "size")), (n(3), n(5)));
    let all: Vec<String> = (1..=3).map(|v| body(&a, format!("/{}/{}/", id, v))).collect();
    assert_eq!(all, ["one", "two", "three"]);
    assert_eq!(body(&a, format!("/{}/1/clock.html", id)), "one", "by its name, too");
    assert_eq!(a.source(&id, 2), Ok(("two".into(), "html".into())));
    for bad in ["0", "4", "x", "+1", "", "99999999999999999999999"] {
        assert_eq!(get(&a, format!("/{}/{}/", id, bad)).status, 404, "{}", bad);
    }
    assert!(a.source(&id, 0).is_err() && a.source(&id, 4).is_err() && a.source("no", 1).is_err());
}

#[test]
fn changes_by_others_are_noticed() {
    let (d, a, _) = setup("others");
    let p = d.join("a.svg");
    let id = write(&a, &p, "<svg/>").unwrap();
    let pic = d.join("a.png");
    let pic_id = write(&a, &pic, "\u{89}one").unwrap();
    a.news();
    std::fs::write(&p, "<svg>2</svg>").unwrap();
    std::fs::write(&pic, "\u{89}other").unwrap();
    assert!(a.news().changed);
    assert_eq!((field(&a, &id, "versions"), field(&a, &id, "rev")), (n(2), n(2)));
    assert_eq!((field(&a, &pic_id, "versions"), field(&a, &pic_id, "rev")), (n(1), n(2)), "a picture has one version");
    assert!(a.source(&pic_id, 1).is_err());
    // gone: the last text is still there, a picture is not
    std::fs::remove_file(&p).unwrap();
    std::fs::remove_file(&pic).unwrap();
    assert!(!a.news().changed);
    assert_eq!(body(&a, format!("/{}/2/", id)), "<svg>2</svg>");
    assert_eq!(get(&a, format!("/{}/1/", pic_id)).status, 404);
}

#[test]
fn looks_at_the_disk_only_now_and_then() {
    let (d, mut a, _) = setup("pause");
    Arc::get_mut(&mut a.0).unwrap().pause = Duration::from_secs(1000);
    let p = d.join("a.html");
    write(&a, &p, "one");
    a.news();
    std::fs::write(&p, "other").unwrap();
    assert!(!a.news().changed);
}

#[test]
fn old_versions_are_dropped() {
    let (d, a, _) = setup("many");
    let p = d.join("a.md");
    let ids: Vec<String> = (0..30).map(|i| write(&a, &p, &format!("v{}", i)).unwrap()).collect();
    let id = ids[29].clone();
    assert_eq!(field(&a, &id, "versions"), n(20));
    assert_eq!((a.source(&id, 1).unwrap().0, a.source(&id, 20).unwrap().0), ("v10".into(), "v29".into()));
    // too large to keep: the small ones before it stay, and it is served from the disk
    write(&a, &p, &"x".repeat(MAX_TEXT + 1));
    assert_eq!(field(&a, &id, "size"), n(MAX_TEXT + 1));
    assert_eq!(a.source(&id, 19).unwrap().0, "v29");
    assert!(a.source(&id, 20).unwrap_err().contains("too long"));
}

#[test]
fn memory_has_a_limit() {
    let (d, a, _) = setup("memory");
    lock(&a.0.state).max_bytes = 100;
    let page = |u: &str| vec![(u.to_string(), "p".repeat(30), Vec::new(), String::new())];
    let p = d.join("a.html");
    let id = write(&a, &p, &"1".repeat(20)).unwrap();
    write(&a, &p, &"2".repeat(20));
    a.pages(page("http://a.onion/"));
    assert_eq!(field(&a, &id, "versions"), n(2));
    a.pages(page("http://b.onion/"));
    assert_eq!((field(&a, &id, "versions"), names(&a).len()), (n(2), 3));
    a.pages(page("http://c.onion/")); // 130: the old version, then the oldest page
    assert_eq!(field(&a, &id, "versions"), n(1));
    let paths: Vec<_> = a.list().as_arr().unwrap().iter().map(|v| v.get_str("path").unwrap().to_string()).collect();
    assert_eq!(paths[1..], ["http://b.onion/", "http://c.onion/"]);
    // snippets are nowhere else: they stay, and one more is refused
    let s = a.snippet("html", &"s".repeat(60)).unwrap();
    assert!(a.snippet("html", &"t".repeat(60)).is_err());
    assert_eq!(a.source(&s, 1).unwrap().0.len(), 60);
    assert_eq!(body(&a, format!("/{}/1/", id)), "2".repeat(20), "the file is on the disk");
    assert!(lock(&a.0.state).bytes() <= 100);
    // a dropped copy is no change of the file
    let rev = field(&a, &id, "rev");
    a.news();
    show(&a, &p);
    assert_eq!(field(&a, &id, "rev"), rev);
}

#[test]
fn source_code_makes_no_flood_of_cards() {
    let (d, a, _) = setup("code");
    for f in ["main.rs", "lib.py", "notes.txt", "Makefile"] {
        assert!(write(&a, &d.join(f), "x").is_none(), "{}", f);
    }
    assert!(names(&a).is_empty() && !a.news().changed);
    a.look_into("Changed `main.rs` and `lib.py`.", &d);
    assert!(names(&a).is_empty(), "several: a coding session");
    a.look_into("The script is `lib.py`. Run python lib.py", &d);
    assert_eq!(names(&a), ["lib.py"]);
    let id = a.of_step(&format!("✎ write {}", d.join("lib.py").display())).unwrap();
    assert_eq!(a.source(&id, 1), Ok(("x".into(), "python".into())));
    assert!(a.news().open.is_none());
    // one that was there before was only changed
    std::fs::write(d.join("old.py"), "x").unwrap();
    a.wrote(&d.join("old.py"), false, "✎ edit old.py");
    a.look_into("Fixed old.py.", &d);
    assert_eq!(names(&a).len(), 1);
    // but shown on request, always
    let id = show(&a, &d.join("main.rs"));
    assert_eq!(a.news().open, Some(id.clone()));
    let r = get(&a, format!("/{}/1/", id));
    assert_eq!((r.status, r.kind.as_str()), (200, "text/plain; charset=utf-8"));
}

#[test]
fn files_named_in_the_answer() {
    let (d, mut a, _) = setup("answer");
    std::fs::create_dir(d.join("site")).unwrap();
    for f in ["my plot.png", "report.pdf", "page.html", "site/index.html", "two.html", ".hidden", "x.docx"] {
        std::fs::write(d.join(f), "x").unwrap();
    }
    let text = format!("I made \"my plot.png\", [report](report.pdf), {}/page.html, the folder `site/`, two.html, nope.png and x.docx.", d.display());
    a.look_into(&text, &d);
    let mut got = names(&a);
    got.sort();
    assert_eq!(got, ["my plot.png", "page.html", "report.pdf", "site/index.html", "two.html"]);
    let open = a.news().open.unwrap();
    assert!(field(&a, &open, "kind") == Val::Str("html".into()));
    a.look_into(&text, &d);
    assert!(a.news().open.is_none() && names(&a).len() == 5, "known already");
    a.clear();
    later(&mut a);
    a.look_into(&text, &d);
    assert!(names(&a).is_empty(), "older than this session");
}

#[test]
fn only_files_of_the_folder_are_served() {
    let (d, mut a, _) = setup("folder");
    let site = d.join("site");
    let id = write(&a, &site.join("index.html"), "page").unwrap();
    assert_eq!(names(&a), ["site/index.html"]);
    for (f, t) in [("app.js", "js"), ("sub/index.html", "sub"), ("data.json", "{}"), (".env", "secret"), (".git/a.js", "secret"), ("README.md", "x"), ("a b.css", "css")] {
        std::fs::create_dir_all(site.join(f).parent().unwrap()).unwrap();
        std::fs::write(site.join(f), t).unwrap();
    }
    std::fs::write(d.join("secret.js"), "secret").unwrap();
    symlink(d.join("secret.js"), site.join("out.js")).unwrap();
    symlink(&d, site.join("up")).unwrap();
    symlink(site.join(".env"), site.join("env.js")).unwrap();
    symlink(site.join("app.js"), site.join("same.js")).unwrap();
    assert!(std::process::Command::new("mkfifo").arg(site.join("pipe.js")).status().unwrap().success());
    symlink("/dev/zero", site.join("zero.js")).unwrap();
    let at = |rel: &str| format!("/{}/1/{}", id, rel);
    for (rel, want) in [("app.js", "js"), ("sub/", "sub"), ("sub/index.html", "sub"), ("data.json", "{}"), ("a b.css", "css"), ("same.js", "js"), ("index.html", "page")] {
        assert_eq!(body(&a, at(rel)), want, "{}", rel);
    }
    assert_eq!(get(&a, at("app.js")).kind, "text/javascript; charset=utf-8");
    let bad = [
        "../secret.js", "sub/../../secret.js", "..", "out.js", "up/secret.js", ".env", ".git/a.js", "env.js", "pipe.js", "zero.js", "sub", "nope.js",
        "//etc/passwd", "/etc/passwd", "a\0b", "sub//index.html", "./app.js",
    ];
    for rel in bad {
        let r = get(&a, at(rel));
        assert_eq!((r.status, r.body.as_slice()), (404, &b"not found"[..]), "{}", rel);
    }
    for bad in ["", "/", "x", "//", "/x/1/"] {
        assert_eq!(get(&a, bad.into()).status, 404, "{}", bad);
    }
    assert_eq!(get(&a, format!("/{}/1", id)).status, 404);
    assert_eq!(a.serve(&Request { method: "POST".into(), path: at(""), ..Default::default() }).status, 405);

    // older files: only what a page is built of
    later(&mut a);
    for (rel, status) in [("app.js", 200), ("a b.css", 200), ("data.json", 404), ("sub/", 404), ("", 200)] {
        assert_eq!(get(&a, at(rel)).status, status, "{}", rel);
    }
    // and nothing of the home folder or above it
    for home in [&site, &site.join("sub")] {
        Arc::get_mut(&mut a.0).unwrap().home = Some(home.clone());
        assert_eq!((get(&a, at("app.js")).status, get(&a, at("")).status), (404, 200));
    }
    Arc::get_mut(&mut a.0).unwrap().started = SystemTime::now() - Duration::from_secs(60);
    assert_eq!(get(&a, at("app.js")).status, 200, "made in this session");
    // the page itself was replaced by a link
    std::fs::remove_file(site.join("index.html")).unwrap();
    symlink(d.join("secret.js"), site.join("index.html")).unwrap();
    assert_eq!(body(&a, at("")), "page", "the kept text, not the target of the link");
}

#[test]
fn headers_and_types() {
    let (d, a, _) = setup("types");
    let csp = |r: &Response| r.headers.iter().find(|h| h.0 == "Content-Security-Policy").unwrap().1.clone();
    let rest = "default-src http://127.0.0.1:4321 'unsafe-inline' 'unsafe-eval' data: blob:; form-action 'none'; base-uri 'none'; webrtc 'block'";
    let boxed = format!("sandbox allow-scripts allow-forms allow-modals allow-pointer-lock allow-downloads; {}", rest);
    for (f, text, kind) in [
        ("a.html", "x", "text/html; charset=utf-8"), ("a.svg", "<svg/>", "image/svg+xml; charset=utf-8"), ("a.csv", "a,b", "text/plain; charset=utf-8"),
        ("a.png", "x", "image/png"), ("a.mp3", "x", "audio/mpeg"), ("a.pdf", "%PDF-1", "application/pdf"), ("a.md", "# hi", "text/html; charset=utf-8"),
    ] {
        let id = write(&a, &d.join(f), text).unwrap();
        let r = get(&a, format!("/{}/1/", id));
        assert_eq!((r.status, r.kind.as_str()), (200, kind), "{}", f);
        assert_eq!(csp(&r), if f == "a.pdf" { rest } else { &boxed }, "{}", f);
    }
    assert_eq!(csp(&get(&a, "/x/1/".into())), boxed);
    let big = d.join("big.mp4");
    std::fs::File::create(&big).unwrap().set_len(33 * 1024 * 1024).unwrap();
    let id = show(&a, &big);
    let r = get(&a, format!("/{}/1/", id));
    assert!(r.status == 413 && !String::from_utf8(r.body).unwrap().contains(d.to_str().unwrap()));
}

#[test]
fn a_new_style_loads_the_page_again() {
    let (d, a, _) = setup("style");
    let id = write(&a, &d.join("s/index.html"), "x").unwrap();
    write(&a, &d.join("s/css/a.css"), "x");
    write(&a, &d.join("other.css"), "x");
    write(&a, &d.join("s/tool.py"), "x");
    assert_eq!((field(&a, &id, "rev"), field(&a, &id, "versions")), (n(2), n(1)));
}

#[test]
fn the_model_is_told_about_missing_internet() {
    let (d, a, _) = setup("net");
    let id = write(&a, &d.join("a.html"), r#"<script src="https://x.org/a.js"></script>"#).unwrap();
    assert_eq!(field(&a, &id, "net"), Val::Bool(true));
    assert!(a.show_file(&d.join("a.html"), false, "l").unwrap().contains("no internet"));
    write(&a, &d.join("a.html"), "plain");
    assert_eq!((field(&a, &id, "net"), a.show_file(&d.join("a.html"), false, "l")), (Val::Bool(false), Some("")));
    std::fs::write(d.join("a.zip"), "PK\x03\x04\0").unwrap();
    assert!(a.show_file(&d.join("a.zip"), false, "l").is_none(), "for the desktop");
    assert!(a.show_file(&d.join("nope.html"), false, "l").is_none() && a.show_file(&d, true, "l").is_none());
}

#[test]
fn servers() {
    let (_, a, asked) = setup("server");
    let u = "http://127.0.0.1:8000/";
    a.show_server(u, "▶ open x");
    let id = a.of_step("▶ open x").unwrap();
    assert_eq!(a.news().open, Some(id.clone()));
    a.show_server(u, "▶ open x");
    assert_eq!((a.news().open, names(&a)), (Some(id.clone()), vec!["127.0.0.1:8000".to_string()]));
    assert_eq!((field(&a, &id, "url"), field(&a, &id, "path"), field(&a, &id, "rev")), (Val::Str(u.into()), Val::Null, n(2)));
    assert_eq!(get(&a, format!("/{}/1/", id)).status, 404);
    assert!(a.source(&id, 1).is_err());
    a.open_outside(&id).unwrap();
    assert_eq!(*lock(&asked), [(u.to_string(), false)]);
}

#[test]
fn snippets() {
    let (_, a, asked) = setup("snippet");
    let id = a.snippet("html", "<h1>x</h1>").unwrap();
    assert_eq!(a.snippet("html", "<h1>x</h1>"), Ok(id.clone()));
    let py = a.snippet("python", "<h1>x</h1>").unwrap();
    assert_eq!(names(&a), ["snippet-1.html", "snippet-2.py"]);
    assert_eq!((field(&a, &id, "path"), a.source(&py, 1).unwrap().1), (Val::Null, "python".into()));
    assert!(a.news().open.is_none(), "the page opens it with the answer");
    assert_eq!(body(&a, format!("/{}/1/", id)), "<h1>x</h1>");
    assert_eq!(get(&a, format!("/{}/1/etc/passwd", id)).status, 404);
    assert!(a.snippet("html", &"x".repeat(MAX_TEXT + 1)).is_err());

    a.open_outside(&id).unwrap();
    a.open_outside(&id).unwrap();
    let file = PathBuf::from(&lock(&asked)[1].0);
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(&file), mode(file.parent().unwrap())), (0o600, 0o700));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "<h1>x</h1>");
    a.close();
    assert!(!file.parent().unwrap().exists());
}

#[test]
fn pages_from_the_vm_stay_text() {
    let (_, a, asked) = setup("pages");
    let u = "http://abc.onion/x";
    a.pages(vec![(u.into(), "Market\n\n<script>x</script> good price".into(), vec!["good  price".into()], String::new()), ("http://b.onion/".into(), " ".into(), vec![], String::new())]);
    assert_eq!(names(&a), ["Market", "b.onion"]);
    let news = a.news();
    assert!(news.changed && news.open.is_none());
    let id = a.list().as_arr().unwrap()[0].get_str("id").unwrap().to_string();
    assert_eq!((field(&a, &id, "kind"), field(&a, &id, "path"), field(&a, &id, "net")), (Val::Str("webpage".into()), Val::Str(u.into()), Val::Bool(false)));
    let r = get(&a, format!("/{}/1/", id));
    assert_eq!(r.headers, [("Content-Security-Policy".to_string(), "sandbox; default-src 'none'; style-src 'unsafe-inline'; form-action 'none'; base-uri 'none'".to_string())]);
    let html = String::from_utf8(r.body).unwrap();
    assert!(html.contains("&lt;script&gt;x&lt;/script&gt; <mark>good price</mark>") && !html.contains("<script") && !html.contains("<a "), "{}", html);
    assert_eq!(get(&a, format!("/{}/1/x", id)).status, 404);
    assert_eq!(a.source(&id, 1).unwrap().1, "text");
    assert!(a.open_outside(&id).is_err() && lock(&asked).is_empty() && lock(&a.0.temp).is_none(), "never on the disk");
    a.pages(vec![(u.into(), "Skip to content\nNew".into(), vec![], " New ".into())]);
    assert_eq!((names(&a).len(), field(&a, &id, "name"), field(&a, &id, "versions")), (2, Val::Str("New".into()), n(1)));
}

#[test]
fn open_outside_and_clear() {
    let (d, a, asked) = setup("outside");
    let id = write(&a, &d.join("s/index.html"), "x").unwrap();
    a.open_outside(&id).unwrap();
    a.show_file(&d.join("s/index.html"), true, "▶ open s").unwrap();
    assert_eq!(a.of_step("▶ open s"), Some(id.clone()), "the folder and its page are one");
    a.open_outside(&id).unwrap();
    let s = |p: &str| d.join(p).to_str().unwrap().to_string();
    assert_eq!(*lock(&asked), [(s("s/index.html"), false), (s("s"), true)]);
    a.clear();
    let news = a.news();
    assert!(news.changed && news.open.is_none() && names(&a).is_empty() && a.of_step("▶ open s").is_none() && a.open_outside(&id).is_err());
    assert_eq!(get(&a, format!("/{}/1/", id)).status, 404);
    assert!(get(&a, "/".into()).headers[0].1.contains(":4321 "), "the port stays");
}

#[test]
fn nothing_is_written_after_the_end() {
    let (_, a, asked) = setup("closed");
    let id = a.snippet("html", "<b>private</b>").unwrap();
    a.close();
    assert!(a.open_outside(&id).is_err());
    assert!(lock(&asked).is_empty() && lock(&a.0.temp).is_none());
}

#[test]
fn steps_of_the_tools_find_their_artifact() {
    let (d, a, _) = setup("steps");
    let mut agent = Agent::new(d.clone());
    agent.set_panel(Arc::new(a.clone()));
    let mut run = |name: &str, args: &str| agent.run(&ToolCall { id: "c".into(), name: name.into(), arguments: args.into() }, &AtomicBool::new(false)).0;
    let long = format!("{}/a.html", "long".repeat(30));
    let step = run("write", &format!(r#"{{"path":"{}","content":"one"}}"#, long));
    assert!(step.ends_with('…'), "shortened: {}", step);
    let id = a.of_step(&step).unwrap();
    let step = run("write", r#"{"path":"b.md","content":"one"}"#);
    assert_ne!(a.of_step(&step).unwrap(), id);
    let step = run("edit", r#"{"path":"b.md","old":"nope","new":"x"}"#);
    assert!(step.ends_with('✗') && a.of_step(&step).is_none() && a.of_step("$ ls").is_none());
    run("read", r#"{"path":"b.md"}"#);
    run("bash", r#"{"command":"echo x > c.html"}"#);
    assert_eq!(names(&a).len(), 2, "bash is seen when the answer names the file");
    // the list in a test hears of nothing by itself
    let quiet = Artifacts::start();
    assert!(opener::panel().is_none() && names(&quiet).is_empty());
}

#[test]
fn a_poisoned_lock_is_no_end() {
    let (d, a, _) = setup("poison");
    let b = a.clone();
    let _ = std::thread::spawn(move || {
        let (_x, _y) = (lock(&b.0.disk), lock(&b.0.state));
        panic!("on purpose");
    })
    .join();
    let id = write(&a, &d.join("a.html"), "x").unwrap();
    assert_eq!((a.news().open, body(&a, format!("/{}/1/", id))), (Some(id), "x".to_string()));
}
