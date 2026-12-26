//! `look_at`: draws a page or drawing that Qwen made in a hidden browser, so that Qwen can see it before the user does.
//!
//! The browser runs through `draw.py` as a service without network and without device files, so the page can reach nobody
//! and no graphics card (Mesa draws WebGL on the processor), and with a profile of its own, never the user's. What can be
//! measured is told in words: errors of the page, an empty picture, text that is cut off or lies on other text. The
//! pictures themselves are for `turn/look.rs`.

use super::service::{run_drawing, Job};
use super::{at_most, is_picture_file, mem_available, Temp, GIB, KEEP_FREE};
use crate::json::{self, Val};
use crate::sanitize;
use ::image::{DynamicImage, ImageFormat};
use std::ffi::OsString;
use std::fmt::Write as _;
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

const SCRIPT: &str = include_str!("draw.py");
/// Only Firefox and its relatives understand Marionette.
const BROWSERS: [&str; 4] = ["firefox", "zen-browser", "librewolf", "waterfox"];
const WIDTH: u32 = 1000;
const HEIGHT: u32 = 750;
/// Pictures of one look, and seconds until the last one.
const PICTURES: usize = 3;
const LATEST: f64 = 30.0;
const STEPS: usize = 30;
const MEMORY: u64 = 3 * GIB;
/// For the start of the browser and a page that is slow to draw, beside the seconds that Qwen asks for.
const LIMIT: Duration = Duration::from_secs(60);
const TEXT: usize = 200;
const STATE: usize = 1500;
const PAGE_MAX: u64 = 4 << 20;
/// More of one colour than this: there is nothing in the picture.
const EMPTY: f64 = 0.998;

/// The programs for it.
#[derive(Clone, Debug)]
pub struct Drawer {
    python: PathBuf,
    browser: PathBuf,
    free: fn() -> u64,
}

/// What Qwen wants to see.
#[derive(Debug, PartialEq)]
pub struct Order {
    at: Vec<f64>,
    steps: Vec<String>,
    state: String,
}

/// The pictures as PNG files, with the second of each, and what kestrel measured.
#[derive(Debug, Default)]
pub struct Drawn {
    pub pictures: Vec<Vec<u8>>,
    pub at: Vec<f64>,
    pub facts: String,
}

impl Drawer {
    pub fn find() -> Option<Drawer> {
        // a test must not depend on what is installed here
        let there = |n: &str| (!cfg!(test)).then(|| crate::web::on_path(n)).flatten();
        Some(Drawer { python: there("python3")?, browser: BROWSERS.iter().find_map(|n| there(n))?, free: mem_available })
    }

    #[cfg(test)]
    pub(crate) fn fake(python: PathBuf) -> Drawer {
        Drawer { python, browser: "/usr/bin/firefox".into(), free: || 16 * GIB }
    }

    pub fn look(&self, file: &Path, order: &Order, cancel: &AtomicBool) -> Result<Drawn, String> {
        if !file.is_file() {
            return Err(format!("there is no file {}. look_at needs a page (.html), a drawing (.svg) or a picture", file.display()));
        }
        if is_picture_file(file) {
            let img = ::image::ImageReader::open(file).map_err(|e| e.to_string())?.with_guessed_format().map_err(|e| e.to_string())?.decode().map_err(|e| format!("the picture cannot be opened: {}", e))?;
            let size = format!("The picture is {} x {} pixels.\n", img.width(), img.height());
            let facts = size + if is_empty(&img) { "It is empty: it has only one colour.\n" } else { "" };
            return Ok(Drawn { pictures: vec![png(at_most(img, WIDTH))?], at: vec![0.0], facts });
        }
        let page = std::fs::File::open(file).map(|f| std::io::Read::take(f, PAGE_MAX)).and_then(|mut f| {
            let mut v = Vec::new();
            std::io::Read::read_to_end(&mut f, &mut v).map(|_| String::from_utf8_lossy(&v).to_lowercase())
        }).map_err(|e| e.to_string())?;
        if !["<html", "<svg", "<!doctype", "<body", "<canvas", "<script", "<div", "<style"].iter().any(|t| page.contains(t)) {
            return Err("this is no page and no drawing. look_at needs an .html or .svg file or a picture".into());
        }
        if (self.free)() < KEEP_FREE + 3 * GIB / 2 {
            return Err("too little RAM is free for a hidden browser now. Say that nobody has looked at it".into());
        }
        self.draw(file, order, page.contains("webgl") || page.contains("three"), cancel)
    }

    /// `three_d`: Firefox gives WebGL only if there is a display that it can ask, although it opens no window.
    fn draw(&self, file: &Path, order: &Order, three_d: bool, cancel: &AtomicBool) -> Result<Drawn, String> {
        let tmp = Temp::new()?;
        let script = tmp.write("draw.py", SCRIPT.as_bytes())?;
        let file = file.canonicalize().map_err(|e| e.to_string())?;
        let texts = |v: &[String]| Val::Arr(v.iter().cloned().map(Val::Str).collect());
        let wish = [
            ("page", Val::Str(address(&file))),
            ("width", Val::Num(WIDTH.into())),
            ("height", Val::Num(HEIGHT.into())),
            ("at", Val::Arr(order.at.iter().copied().map(Val::Num).collect())),
            ("do", texts(&order.steps)),
            ("state", Val::Str(order.state.clone())),
        ];
        tmp.write("order.json", Val::Obj(wish.into_iter().map(|(k, v)| (k.to_string(), v)).collect()).to_json().as_bytes())?;
        let args = [OsString::from("-I"), script.into(), self.browser.clone().into(), tmp.path().into()];
        let last = order.at.last().copied().unwrap_or(0.0);
        let job = Job { prog: &self.python, args: args.to_vec(), limit: LIMIT + Duration::from_secs_f64(last), mem: MEMORY };
        let out = run_drawing(&job, three_d, cancel).map_err(|e| if e == "stopped" { e } else { format!("the page could not be drawn: {}. It may be too heavy to draw without a graphics card", e) })?;
        let told = std::fs::read_to_string(tmp.path().join("told.json")).ok().and_then(|t| json::parse(&t).ok());
        let told = told.ok_or_else(|| format!("the hidden browser did not work: {}", short(&out.err, TEXT)))?;
        let images: Vec<DynamicImage> = (0..order.at.len()).map_while(|i| ::image::open(tmp.path().join(format!("{}.png", i))).ok()).collect();
        let facts = facts(&told, &images, order);
        if images.is_empty() {
            return Err(format!("the page could not be drawn.\n{}", facts));
        }
        let pictures = images.into_iter().map(|i| png(at_most(i, WIDTH))).collect::<Result<Vec<_>, _>>()?;
        Ok(Drawn { at: order.at[..pictures.len()].to_vec(), pictures, facts })
    }
}

impl Order {
    pub fn from_args(args: &Val) -> Result<Order, String> {
        let at: Vec<f64> = match args.get("at") {
            None | Some(Val::Null) => vec![1.0],
            Some(v) => v.as_arr().map_or_else(|| vec![v.as_f64()], |a| a.iter().map(Val::as_f64).collect()).into_iter().collect::<Option<_>>().ok_or("at must be a list of seconds, like [1, 5]")?,
        };
        if at.is_empty() || at.len() > PICTURES || at.iter().any(|s| !(0.0..=LATEST).contains(s)) || at.windows(2).any(|w| w[1] <= w[0]) {
            return Err(format!("at must be 1 to {} rising numbers of seconds up to {}, like [1, 5]", PICTURES, LATEST));
        }
        let steps: Vec<String> = args.get("do").and_then(Val::as_arr).unwrap_or(&[]).iter().filter_map(Val::as_str).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        if steps.len() > STEPS {
            return Err(format!("do can have at most {} steps", STEPS));
        }
        Ok(Order { at, steps, state: args.get_str("state").unwrap_or("").to_string() })
    }
}

/// The address of a file, with every special character written as a code.
fn address(file: &Path) -> String {
    #[cfg(unix)]
    let bytes = file.as_os_str().as_bytes();
    #[cfg(not(unix))]
    let norm = {
        let s = file.to_string_lossy().replace('\\', "/");
        if s.starts_with('/') { s } else { format!("/{s}") }
    };
    #[cfg(not(unix))]
    let bytes = norm.as_bytes();
    bytes.iter().fold("file://".to_string(), |mut s, b| {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'.' | b'-' | b'_' | b'~' => s.push(*b as char),
            b':' if cfg!(windows) => s.push(':'),
            _ => s += &format!("%{:02X}", b),
        }
        s
    })
}

fn png(img: DynamicImage) -> Result<Vec<u8>, String> {
    let mut out = std::io::Cursor::new(Vec::new());
    DynamicImage::from(img.into_rgb8()).write_to(&mut out, ImageFormat::Png).map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

/// Has the picture only one colour, but for a few pixels?
fn is_empty(img: &DynamicImage) -> bool {
    let small = img.thumbnail(300, 300).into_rgb8();
    let mut count = std::collections::HashMap::new();
    small.pixels().for_each(|p| *count.entry(p.0.map(|c| c / 4)).or_insert(0u32) += 1);
    let most = count.values().max().copied().unwrap_or(0);
    f64::from(most) >= EMPTY * f64::from(small.width() * small.height())
}

/// One line of what a page says.
fn short(s: &str, n: usize) -> String {
    let s = sanitize::clean(s).split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= n { s } else { s.chars().take(n).chain(['…']).collect() }
}

fn facts(told: &Val, images: &[DynamicImage], order: &Order) -> String {
    let texts = |v: Option<&Val>| -> Vec<String> { v.and_then(Val::as_arr).unwrap_or(&[]).iter().filter_map(Val::as_str).map(|s| short(s, TEXT)).collect() };
    let mut out = String::new();
    for e in texts(told.get("errors")) {
        let _ = writeln!(out, "- The page reported an error: {}", e);
    }
    for e in texts(told.get("failed")) {
        let _ = writeln!(out, "- Did not work: {}", e);
    }
    for (img, at) in images.iter().zip(&order.at).filter(|(i, _)| is_empty(i)) {
        let _ = writeln!(out, "- After {} s the picture is empty: it has only one colour ({} x {} pixels).", at, img.width(), img.height());
    }
    if images.len() > 1 && images.windows(2).all(|w| w[0] == w[1]) {
        let _ = writeln!(out, "- All {} pictures are exactly the same: nothing moved.", images.len());
    }
    // what is wrong in several pictures is told once
    let looks = told.get("looks").and_then(Val::as_arr).unwrap_or(&[]);
    let mut lines = Vec::new();
    for l in looks {
        let n = |k: &str| l.get(k).and_then(Val::as_f64).unwrap_or(0.0);
        if n("wide") > 2.0 {
            lines.push(format!("- The page is {} pixels wider than the window ({}), so a part of it is hidden at the right.", n("wide"), WIDTH));
        }
        if n("high") > 2.0 {
            lines.push(format!("- The page goes on for {} pixels below the picture; that part was not looked at.", n("high")));
        }
        lines.extend(texts(l.get("cut")).iter().map(|t| format!("- Text is cut off by its own box: \"{}\"", t)));
        lines.extend(texts(l.get("outside")).iter().map(|t| format!("- Text goes over the edge of the picture: \"{}\"", t)));
        for pair in l.get("over").and_then(Val::as_arr).unwrap_or(&[]) {
            if let [a, b] = &texts(Some(pair))[..] {
                lines.push(format!("- Two texts lie on each other: \"{}\" and \"{}\"", a, b));
            }
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    lines.iter().filter(|l| seen.insert(l.as_str())).take(20).for_each(|l| out += &format!("{}\n", l));
    if let Some(s) = told.get_str("state") {
        let _ = writeln!(out, "- state: {}", short(s, STATE));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::testutil::Fakes;
    use super::*;

    fn order(args: &str) -> Result<Order, String> {
        Order::from_args(&json::parse(args).unwrap())
    }

    #[test]
    fn wishes_have_limits() {
        assert_eq!(order("{}"), Ok(Order { at: vec![1.0], steps: vec![], state: String::new() }));
        assert_eq!(order(r#"{"at":2,"do":["ArrowLeft"," ","click #go"],"state":"board"}"#), Ok(Order { at: vec![2.0], steps: vec!["ArrowLeft".into(), "click #go".into()], state: "board".into() }));
        for bad in [r#"{"at":[]}"#, r#"{"at":[5,1]}"#, r#"{"at":[1,2,3,4]}"#, r#"{"at":[90]}"#, r#"{"at":["x"]}"#, r#"{"at":[-1]}"#, r#"{"at":[1,1]}"#] {
            assert!(order(bad).is_err(), "{}", bad);
        }
    }

    #[test]
    fn addresses_have_no_special_characters() {
        assert_eq!(address(Path::new("/tmp/a b/ü#?%.html")), "file:///tmp/a%20b/%C3%BC%23%3F%25.html");
    }

    #[test]
    fn an_empty_picture_is_noticed() {
        let mut img = ::image::RgbImage::from_pixel(400, 300, ::image::Rgb([20, 60, 30]));
        assert!(is_empty(&img.clone().into()));
        for x in 0..60 {
            (0..40).for_each(|y| img.put_pixel(100 + x, 100 + y, ::image::Rgb([200, 0, 0])));
        }
        assert!(!is_empty(&img.into()));
    }

    /// A fake Python that is asked like the real one: it leaves pictures and a report in the folder.
    #[test]
    fn a_page_comes_back_as_pictures_and_facts() {
        let told = r##"{"failed":["click #x: no such element"],"errors":["ReferenceError: \u001b[31mfoo is not defined (line 3 of a.html)"],"state":"[1,2]","looks":[
            {"wide":300,"high":0,"cut":["long text"],"outside":[],"over":[["one","two"]]},{"wide":300,"high":0,"cut":["long text"],"outside":["far"],"over":[]}]}"##;
        let f = Fakes::new("draw").add("python", "cp \"$4/order.json\" \"$D/asked\"; cp \"$D/told.json\" \"$4\"; for i in 0 1; do cp \"$D/p.png\" \"$4/$i.png\"; done; echo \"$1 $3\" > \"$D/args\"");
        ::image::RgbImage::new(1200, 600).save(f.0.join("p.png")).unwrap();
        std::fs::write(f.0.join("told.json"), told).unwrap();
        std::fs::write(f.0.join("a b.html"), "<!doctype html><p>hi").unwrap();
        let d = Drawer::fake(f.0.join("python"));
        let (no, page) = (AtomicBool::new(false), f.0.join("a b.html"));
        let got = d.look(&page, &order(r#"{"at":[1,4],"do":["a"],"state":"board"}"#).unwrap(), &no).unwrap();
        assert_eq!((got.pictures.len(), &got.at[..], f.read("args").trim()), (2, &[1.0, 4.0][..], "-I /usr/bin/firefox"));
        assert_eq!(::image::load_from_memory(&got.pictures[0]).unwrap().width(), WIDTH);
        for line in ["reported an error: ReferenceError: foo is not", "Did not work: click #x", "After 1 s the picture is empty", "exactly the same: nothing moved", "300 pixels wider", "cut off by its own box: \"long text\"", "edge of the picture: \"far\"", "\"one\" and \"two\"", "state: [1,2]"] {
            assert_eq!(got.facts.matches(line).count(), 1, "{}: {}", line, got.facts);
        }
        assert!(f.read("asked").contains("a%20b.html") && f.read("asked").contains(r#""do":["a"]"#), "{}", f.read("asked"));
        // no page, no file, no RAM
        std::fs::write(f.0.join("a.txt"), "hello").unwrap();
        let one = order("{}").unwrap();
        assert!(d.look(&f.0.join("a.txt"), &one, &no).unwrap_err().contains("no page") && d.look(&f.0.join("none.html"), &one, &no).unwrap_err().contains("there is no file"));
        assert!(Drawer { free: || GIB, ..d.clone() }.look(&page, &one, &no).unwrap_err().contains("too little RAM"));
        // a picture needs no browser
        let got = d.look(&f.0.join("p.png"), &one, &no).unwrap();
        assert!(got.pictures.len() == 1 && got.facts.contains("1200 x 600") && got.facts.contains("empty"), "{}", got.facts);
        std::fs::remove_file(f.0.join("told.json")).unwrap();
        assert!(d.look(&page, &one, &no).unwrap_err().contains("did not work"));
    }
}
