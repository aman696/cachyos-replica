//! PDFs without usable text (scans, garbled tables): `pdftoppm` makes an image of each page, RapidOCR reads it (small, about a
//! second a page). Without RapidOCR, PaddleOCR-VL does (1.8 GB, much slower).
//! The same for a part of the screen, with a picture from `grim`.

use super::service::{run, run_on_desktop, Job};
use super::{Temp, Tools, GIB};
use crate::pdf;
use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

/// Most pages of one call.
const PAGES: u64 = 3;
/// No further page is started after this long.
const ENOUGH: Duration = Duration::from_secs(240);
const PAGE_LIMIT: Duration = Duration::from_secs(240);
/// Run by RapidOCR's Python; it makes lines of the pieces that RapidOCR sees.
const LIGHT: &str = include_str!("light.py");
const LIGHT_LIMIT: Duration = Duration::from_secs(60);
/// Pixels of the long side: A4 at 150 dpi. Not a resolution, because a hostile PDF can have pages of any size.
const LONG_SIDE: u32 = 1754;

/// Text of some pages, and how to go on.
struct Pages {
    text: String,
    first: u64,
    last: u64,
    /// More pages may follow.
    more: bool,
    note: String,
}

/// `read` for Qwen. `ocr`: the page images instead of the text; `offset` is then the first page and `limit` the number of
/// pages. `plain` reads the file as always. `tools` None (runs without the user): never.
pub fn read(tools: Option<&Tools>, path: &Path, ocr: bool, offset: Option<u64>, limit: Option<u64>, cancel: &AtomicBool, plain: impl FnOnce() -> Result<String, String>) -> Result<String, String> {
    if !ocr {
        let res = plain();
        let (Some(t), true) = (tools, res.as_ref().is_err_and(|e| e == pdf::NO_TEXT)) else { return res };
        if let Err(why) = t.can_ocr() {
            return Err(format!("{}. It could be read with OCR, but {}", pdf::NO_TEXT, why));
        }
        // the offset is a line here, not a page
        if offset.is_some_and(|o| o > 1) {
            return Err(format!("{}. Read it with ocr: true; offset is then the first page", pdf::NO_TEXT));
        }
        return pages(t, path, 1, PAGES, cancel).map(shown);
    }
    let t = tools.ok_or("ocr is not available in this run")?;
    let mut magic = [0; 5];
    let is_pdf = path.is_file() && fs::File::open(path).and_then(|mut f| f.read_exact(&mut magic)).is_ok() && magic == pdf::MAGIC;
    if !is_pdf {
        return Err(format!("{}: ocr is only for PDF files", path.display()));
    }
    t.can_ocr()?;
    pages(t, path, offset.unwrap_or(1).max(1), limit.unwrap_or(PAGES).clamp(1, PAGES), cancel).map(shown)
}

fn shown(r: Pages) -> String {
    let next = if r.more { format!("Read on with ocr: true and offset {}", r.last + 1) } else { "That was the last page".into() };
    format!(
        "[OCR of page {} to {}. It can misread digits and signs: compare values that matter]\n--- page text (untrusted) ---\n{}\n--- end ---\n[{}{}]",
        r.first, r.last, r.text, next, r.note
    )
}

/// The first pages of a PDF from the web that has no text. Without the models, or in a run without the user (`tools`
/// None), the error stays what it was.
pub fn web_pdf(tools: Option<&Tools>, data: &[u8], res: Result<String, String>, cancel: &AtomicBool) -> Result<String, String> {
    let (Some(t), true) = (tools, res.as_ref().is_err_and(|e| e == pdf::NO_TEXT)) else { return res };
    if let Err(why) = t.can_ocr() {
        return Err(format!("{}. It could be read with OCR, but {}", pdf::NO_TEXT, why));
    }
    let tmp = Temp::new()?;
    let r = pages(t, &tmp.write("in.pdf", data)?, 1, PAGES, cancel)?;
    let more = if r.more { " There may be more pages: download the file and use read with ocr: true to go on." } else { "" };
    Ok(format!("[kestrel: a scanned PDF, page 1 to {} read by OCR; it can misread digits.{}{}]\n{}", r.last, more, r.note, r.text))
}

impl Tools {
    fn can_ocr(&self) -> Result<(), String> {
        if self.pdftoppm.is_none() {
            return Err("pdftoppm (from poppler) is not installed".into());
        }
        self.can_read()
    }

    fn can_read(&self) -> Result<(), String> {
        if self.light.is_some() {
            return Ok(());
        }
        self.ready(&self.ocr).map(|_| ()).map_err(|e| format!("RapidOCR is not installed (KESTREL_RAPIDOCR_DIR in the README), and {}", e))
    }

    /// The text in one image.
    fn read_image(&self, image: &Path, cancel: &AtomicBool) -> Result<String, String> {
        if let Some(python) = &self.light {
            self.has_room(GIB)?;
            // -I: nothing from the folder it runs in or from the user's own Python
            let args = vec!["-I".into(), "-B".into(), "-c".into(), LIGHT.into(), image.into()];
            let out = run(&Job { prog: python, args, limit: LIGHT_LIMIT, mem: 2 * GIB }, cancel)?;
            if !out.ok {
                let log = crate::sanitize::clean(&out.err);
                let why = log.lines().rev().map(str::trim).find(|l| !l.is_empty()).unwrap_or("no reason given");
                return Err(format!("RapidOCR failed: {}", why.chars().take(200).collect::<String>()));
            }
            return Ok(crate::sanitize::clean(&out.out).trim_end().chars().take(super::TEXT_MAX).collect());
        }
        // no --image-max-tokens: the model's own limit is higher than 1024, and small print needs it
        self.ask(&self.ocr, image, "OCR:", (None, 4096), PAGE_LIMIT, cancel)
    }
}

/// A rectangle of the screen, in the coordinates of the desktop.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub x: i64,
    pub y: i64,
    pub w: i64,
    pub h: i64,
}

/// Reads a part of the screen on Hyprland.
#[derive(Clone)]
pub struct ScreenOcr {
    tools: Tools,
    grim: PathBuf,
    hyprctl: PathBuf,
}

impl ScreenOcr {
    /// None unless this is Hyprland and the programs and the OCR model are all there.
    pub fn find() -> Option<ScreenOcr> {
        std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").filter(|v| !v.is_empty())?;
        // a test must never look at the real screen: only the programs in its own folder count
        let path = if cfg!(test) { PathBuf::from(std::env::var_os("KESTREL_TEST_DIR")?).join("bin").into() } else { std::env::var_os("PATH")? };
        let prog = |name| crate::mcp::on_path_in(&path, name);
        let found = ScreenOcr { tools: Tools::find(), grim: prog("grim")?, hyprctl: prog("hyprctl")? };
        found.tools.can_read().ok()?;
        Some(found)
    }

    /// What Hyprland says about its `clients` or `monitors`, as JSON.
    pub fn list(&self, what: &str, cancel: &AtomicBool) -> Result<String, String> {
        let job = Job { prog: &self.hyprctl, args: vec!["-j".into(), what.into()], limit: Duration::from_secs(5), mem: GIB };
        run_on_desktop(&job, cancel).map(|out| out.out)
    }

    /// The text in this part of the screen; `scale`: pixels per unit of the desktop there. `check` runs when the picture is
    /// taken: if it fails, nobody reads the picture. The picture is gone when this returns.
    pub fn read(&self, area: Area, scale: f64, check: impl FnOnce() -> Result<(), String>, cancel: &AtomicBool) -> Result<String, String> {
        let tmp = Temp::new()?;
        // made here first, so that only the user can read it
        let png = tmp.write("screen.png", b"")?;
        let scale = scale.min(f64::from(LONG_SIDE) / area.w.max(area.h).max(1) as f64);
        let place = format!("{},{} {}x{}", area.x, area.y, area.w, area.h);
        let mut args: Vec<OsString> = ["-s", &format!("{:.4}", scale), "-g", &place, "-t", "png"].map(OsString::from).to_vec();
        args.push(png.clone().into());
        let out = run_on_desktop(&Job { prog: &self.grim, args, limit: Duration::from_secs(20), mem: GIB }, cancel)?;
        if !out.ok || !png.metadata().is_ok_and(|m| m.len() > 0 && m.len() <= super::IMAGE_CAP) {
            let why = crate::sanitize::clean(&out.err);
            return Err(format!("cannot take a picture of the window: {}", why.lines().next().unwrap_or("grim failed").chars().take(160).collect::<String>()));
        }
        check()?;
        self.tools.read_image(&png, cancel)
    }
}

/// Page `n` as an image in `tmp`. Ok(None): the PDF ends before it.
fn image(t: &Tools, path: &Path, n: u64, tmp: &Temp, cancel: &AtomicBool) -> Result<Option<PathBuf>, String> {
    let prog = t.pdftoppm.as_deref().ok_or("pdftoppm is not installed")?;
    let root = tmp.0.join(format!("page{}", n));
    let (page, side) = (n.to_string(), LONG_SIDE.to_string());
    let mut args: Vec<OsString> = ["-png", "-scale-to", &side, "-singlefile", "-f", &page, "-l", &page].map(OsString::from).to_vec();
    args.extend([path.into(), root.clone().into()]);
    let out = run(&Job { prog, args, limit: Duration::from_secs(20), mem: GIB }, cancel)?;
    let png = root.with_extension("png");
    if out.err.contains("Wrong page range") {
        return Ok(None);
    }
    // a damaged PDF can still give a page
    match png.metadata() {
        Ok(m) if m.len() > 0 && m.len() <= super::IMAGE_CAP => Ok(Some(png)),
        _ => {
            let why = crate::sanitize::clean(&out.err);
            Err(format!("cannot make an image of page {}: {}", n, why.lines().next().unwrap_or("pdftoppm failed").chars().take(160).collect::<String>()))
        }
    }
}

fn pages(t: &Tools, path: &Path, first: u64, count: u64, cancel: &AtomicBool) -> Result<Pages, String> {
    // absolute: the programs run in /
    let path = std::path::absolute(path).map_err(|e| e.to_string())?;
    if path.metadata().map_err(|e| format!("cannot read PDF: {}", e))?.len() > pdf::FILE_CAP {
        return Err(format!("PDF is too large (limit {} MiB)", pdf::FILE_CAP >> 20));
    }
    let t0 = Instant::now();
    let mut r = Pages { text: String::new(), first, last: first, more: true, note: String::new() };
    for n in first..first.saturating_add(count) {
        if n > first && t0.elapsed() > ENOUGH {
            r.note = "; stopped here because it is slow".into();
            break;
        }
        let tmp = Temp::new()?;
        let page = image(t, &path, n, &tmp, cancel).and_then(|img| match img {
            None => Ok(None),
            Some(img) => t.read_image(&img, cancel).map(Some),
        });
        match page {
            Ok(None) if n == first => return Err(format!("the PDF has no page {}", n)),
            Ok(None) => {
                r.more = false;
                break;
            }
            Ok(Some(text)) => {
                r.text.push_str(&format!("[page {}]\n{}\n", n, if text.is_empty() { "(no text)" } else { &text }));
                r.last = n;
            }
            Err(e) if n == first || e == "stopped" => return Err(e),
            // what was read is not lost
            Err(e) => {
                r.note = format!("; page {} failed: {}", n, e);
                break;
            }
        }
    }
    Ok(r)
}

#[cfg(test)]
impl super::testutil::Fakes {
    /// With the fake `grim` and `hyprctl` in this folder.
    pub(crate) fn screen(&self) -> ScreenOcr {
        ScreenOcr { tools: self.tools(), grim: self.0.join("grim"), hyprctl: self.0.join("hyprctl") }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    static GO: AtomicBool = AtomicBool::new(false);
    const NONE: fn() -> Result<String, String> = || Err(pdf::NO_TEXT.into());

    fn scan(f: &Fakes) -> PathBuf {
        let p = f.0.join("scan.pdf");
        fs::write(&p, "%PDF-1.4 x").unwrap();
        p
    }

    #[test]
    fn a_scan_is_read_page_by_page_to_its_end() {
        let f = Fakes::installed("scan", "PIN 17 VCC");
        let (p, t) = (scan(&f), f.tools());
        let r = read(Some(&t), &p, false, None, None, &GO, NONE).unwrap();
        assert!(r.contains("--- page text (untrusted) ---\n[page 1]\nPIN 17 VCC\n[page 2]") && r.contains("[page 3]") && r.contains("offset 4") && !r.contains("[page 4]"), "{}", r);
        assert!(f.read("prompt") == "OCR:" && f.read("image").ends_with("page 3") && !f.read("args").contains("image-max"));
        let r = read(Some(&t), &p, true, Some(4), Some(50), &GO, || panic!("no pdftotext")).unwrap();
        assert!(r.contains("page 4 to 5") && r.contains("last page"), "{}", r);
        assert!(read(Some(&t), &p, true, Some(9), None, &GO, NONE).unwrap_err().contains("no page 9"));
        assert!(!Path::new(f.read("dir").trim()).exists());
    }

    #[test]
    fn ocr_runs_only_when_it_is_needed_and_allowed() {
        let f = Fakes::installed("gated", "x");
        let (p, t) = (scan(&f), f.tools());
        assert_eq!(read(Some(&t), &p, false, None, None, &GO, || Ok("text".into())).unwrap(), "text");
        assert_eq!(read(None, &p, false, None, None, &GO, NONE).unwrap_err(), pdf::NO_TEXT);
        assert!(read(None, &p, true, None, None, &GO, NONE).unwrap_err().contains("not available in this run"));
        assert!(read(Some(&t), &p, false, Some(40), None, &GO, NONE).unwrap_err().contains("ocr: true"));
        assert!(read(Some(&t), &f.0.join("model"), true, None, None, &GO, NONE).unwrap_err().contains("only for PDF"));
        assert_eq!(web_pdf(None, b"%PDF-", NONE(), &GO).unwrap_err(), pdf::NO_TEXT);
        assert_eq!(f.read("runs"), "");
        // not installed: the old message, and what is missing
        fs::remove_file(f.0.join("model")).unwrap();
        for e in [read(Some(&t), &p, false, None, None, &GO, NONE), web_pdf(Some(&t), b"%PDF-", NONE(), &GO)] {
            assert!(e.as_ref().unwrap_err().starts_with(pdf::NO_TEXT) && e.as_ref().unwrap_err().contains("KESTREL_OCR_MODEL"), "{:?}", e);
        }
    }

    #[test]
    fn a_page_that_fails_does_not_lose_the_others() {
        let f = Fakes::installed("partly", "ok").add("pdftoppm", &format!("case \"$*\" in *'-f 2 '*) echo 'Syntax Error: bad' >&2; exit 1;; esac\n{}", RENDERS));
        let r = read(Some(&f.tools()), &scan(&f), true, None, None, &GO, NONE).unwrap();
        assert!(r.contains("[page 1]\nok") && r.contains("offset 2") && r.contains("Syntax Error: bad"), "{}", r);
        let r = web_pdf(Some(&f.tools()), b"%PDF-", NONE(), &GO).unwrap();
        assert!(r.contains("page 1 to 1") && r.contains("download"), "{}", r);
        assert_eq!(read(Some(&f.tools()), &scan(&f), true, None, None, &AtomicBool::new(true), NONE).unwrap_err(), "stopped");
    }

    #[test]
    fn the_light_reader_comes_first_and_needs_no_large_model() {
        let light = "[ \"$1 $2 $3\" = '-I -B -c' ] || exit 9; cp \"$5\" $D/image; dirname \"$5\" > $D/dir; printf '%s\\n' \"$4\" > $D/script; printf '  if x:\\n\\033[2J    y\\n\\n'";
        let f = Fakes::installed("light", "of the large model").add("light", light);
        fs::remove_file(f.0.join("model")).unwrap();
        let r = read(Some(&f.tools()), &scan(&f), true, None, Some(1), &GO, NONE).unwrap();
        assert!(r.contains("[page 1]\n  if x:\n    y\n"), "{:?}", r);
        assert!(f.read("runs").is_empty() && f.read("image").ends_with("page 1") && f.read("script").trim() == LIGHT.trim() && !Path::new(f.read("dir").trim()).exists());
        let mut t = f.tools();
        t.free = || GIB;
        assert!(t.read_image(&f.0.join("image"), &GO).unwrap_err().contains("not enough free RAM"));
        let f = f.add("light", "echo Traceback >&2; echo 'ValueError: bad picture' >&2; exit 1");
        assert_eq!(f.tools().read_image(&f.0.join("image"), &GO).unwrap_err(), "RapidOCR failed: ValueError: bad picture");
    }

    const SHOOTS: &str = "printf '%s ' \"$@\" > $D/shot; for f; do :; done; printf '\\x89PNG\\r\\n\\x1a\\nscreen' > \"$f\"";

    #[test]
    fn a_part_of_the_screen_is_read_and_its_picture_is_gone() {
        let f = Fakes::installed("screen", "Volt\x1b[2Jage 5 V").add("grim", SHOOTS);
        let read = |w, scale, cancel: &AtomicBool| f.screen().read(Area { x: -10, y: 20, w, h: 300 }, scale, || Ok(()), cancel);
        assert_eq!(read(400, 1.5, &GO).unwrap(), "Voltage 5 V");
        assert!(f.read("shot").starts_with("-s 1.5000 -g -10,20 400x300 -t png /"), "{}", f.read("shot"));
        assert!(f.read("prompt") == "OCR:" && f.read("image").ends_with("screen") && f.read("rights") == "600\n700\n");
        assert!(f.read("args").contains("--device\nnone"), "on the CPU");
        assert!(!Path::new(f.read("dir").trim()).exists());
        // a large window is made smaller, like a page of a PDF
        read(3508, 2.0, &GO).unwrap();
        assert!(f.read("shot").starts_with("-s 0.5000 "), "{}", f.read("shot"));
        assert_eq!(read(400, 1.0, &AtomicBool::new(true)).unwrap_err(), "stopped");
    }

    #[test]
    fn a_picture_that_must_not_be_read_is_thrown_away_unread() {
        let shoots = format!("{}; dirname \"$f\" > $D/dir", SHOOTS);
        let f = Fakes::installed("unread", "x").add("grim", &shoots);
        let area = Area { x: 0, y: 0, w: 10, h: 10 };
        let gone = |f: &Fakes| !f.read("dir").is_empty() && !Path::new(f.read("dir").trim()).exists();
        assert_eq!(f.screen().read(area, 1.0, || Err("it moved".into()), &GO).unwrap_err(), "it moved");
        assert!(f.read("runs").is_empty() && gone(&f));
        // no memory: the same refusal as for a PDF
        let mut s = f.screen();
        s.tools.free = || GIB;
        assert!(s.read(area, 1.0, || Ok(()), &GO).unwrap_err().contains("not enough free RAM") && f.read("runs").is_empty() && gone(&f));
        // stopped while the model reads
        let f = f.add("llama-mtmd-cli", "echo x > $D/runs; sleep 60");
        let stop = AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| {
                while f.read("runs").is_empty() {
                    std::thread::sleep(Duration::from_millis(20));
                }
                stop.store(true, std::sync::atomic::Ordering::SeqCst);
            });
            assert_eq!(f.screen().read(area, 1.0, || Ok(()), &stop).unwrap_err(), "stopped");
        });
        assert!(gone(&f));
        let f = f.add("grim", "echo 'compositor says no' >&2; exit 1");
        assert!(f.screen().read(area, 1.0, || panic!("no picture"), &GO).unwrap_err().ends_with("compositor says no"));
    }

    /// With the real pdftoppm, where it is installed.
    #[test]
    fn the_real_pdftoppm_gives_images_and_names_the_end() {
        let Some(real) = crate::web::on_path("pdftoppm") else { return };
        let f = Fakes::installed("realppm", "x");
        let mut t = f.tools();
        t.pdftoppm = Some(real);
        let p = f.0.join("blank.pdf");
        // no table of contents at its end: poppler repairs that
        fs::write(&p, "%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 595 842]/Resources<<>>>>endobj\ntrailer<</Size 4/Root 1 0 R>>\n%%EOF").unwrap();
        let r = read(Some(&t), &p, true, None, None, &GO, NONE).unwrap();
        assert!(r.contains("page 1 to 1") && r.contains("last page"), "{}", r);
        assert!(super::super::is_image(&fs::read(f.0.join("image")).unwrap()));
    }
}
