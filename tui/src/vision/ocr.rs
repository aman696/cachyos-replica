//! PDFs without usable text (scans, garbled tables): `pdftoppm` makes an image of each page, RapidOCR reads it (small, about a
//! second a page). Without RapidOCR, PaddleOCR-VL does (1.8 GB, much slower).
//! The same for a part of the screen, with a picture from `grim`.

use super::crop::{page_of, part_of, Page};
use super::glance::{at_most, still_there, Glance, Piece};
use super::service::{run, run_on_desktop, Job};
use super::{copy_image, is_image, Temp, Tools, GIB};
use crate::json::{self, Val};
use crate::pdf;
use ::image::{DynamicImage, GrayImage, ImageFormat};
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
pub(super) const LONG_SIDE: u32 = 1754;

/// Below this RapidOCR has probably met something it cannot read. Measured: clear print 0.98 and more, formulas 0.94,
/// Hindi 0.75.
const SURE: f64 = 0.95;

pub(super) const BOTH: &str = "this page has now had its fast and its slow reading. A cell or value that is still blank or obscured is unreadable: report it to the user as unreadable. Do not read, crop or render this page again for it, and do not work it out from other values. If only the slow reading has it, say that it is unconfirmed";
const FORMULAS: &str = "formulas lose their fractions, roots and small numbers in this reading: never write one from it, and not from memory. If the user needs a formula, read this page once with ocr: \"careful\"";
const BLANK: &str = "the columns of a table are right, count the cells. A (blank) cell can be empty in the original, or not readable. If the user needs that value, read this page once with ocr: \"careful\"; if it is still blank then, report it as unreadable";
const FAST_FIRST: &str = "kestrel used the fast reader first. If this answers the question, stop here. If not (a formula, handwriting, another script, what a drawing shows), ask again for the slow reader";

/// The pages read in this turn. The fast reader comes first and a slow one runs once a page: Qwen would try again and again
/// for a number under a stamp.
#[derive(Default)]
pub struct Seen {
    pub(super) fast: Vec<Page>,
    pub(super) slow: Vec<Page>,
    /// Time that the slow readers took: parts cut out of a page are new files, and would go on for ever.
    pub(super) spent: Duration,
}

/// So long may the slow readers work in one turn; the one that runs then still ends.
pub(super) const SLOW_LIMIT: Duration = Duration::from_secs(120);

impl Seen {
    fn pages(path: &Path, reader: Reader, offset: Option<u64>, limit: Option<u64>) -> Vec<Page> {
        if is_picture_file(path) {
            return vec![page_of(path, 1)];
        }
        let (first, count) = (offset.unwrap_or(1).max(1), limit.unwrap_or(reader.usual()).clamp(1, PAGES));
        (first..first.saturating_add(count)).map(|n| page_of(path, n)).collect()
    }

    /// Err: one of these pages has had its slow reading.
    pub(super) fn not_again(&self, pages: &[Page]) -> Result<(), String> {
        pages.iter().find(|p| self.slow.contains(p)).map_or(Ok(()), |p| Err(format!("page {} was not read again: {}", p.1, BOTH)))
    }

    /// Let a slow reader work, if there is time left, and count that.
    pub(super) fn slowly<T>(&mut self, pages: Vec<Page>, read: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        if self.spent >= SLOW_LIMIT {
            return Err("the slow readers have used their 2 minutes for this answer. Answer now with what you have, name what is unreadable or unsure, and offer to go on. Text from ocr: \"text\" is still possible".into());
        }
        let t0 = Instant::now();
        let res = read();
        self.spent += t0.elapsed();
        self.slow.extend(res.is_ok().then_some(pages).into_iter().flatten());
        res
    }

    /// `read`, with the reader that this page gets now.
    #[allow(clippy::too_many_arguments)]
    pub fn read(&mut self, tools: Option<&Tools>, path: &Path, ocr: Option<Reader>, offset: Option<u64>, limit: Option<u64>, cancel: &AtomicBool, plain: impl FnOnce() -> Result<String, String>) -> Result<String, String> {
        let Some(asked) = ocr.filter(|r| *r != Reader::Text) else {
            let res = read(tools, path, ocr, offset, limit, cancel, plain);
            if res.as_ref().is_ok_and(|t| t.starts_with("[OCR of page ")) {
                self.fast.extend(Seen::pages(path, Reader::Text, offset, limit));
            }
            return res;
        };
        let pages = Seen::pages(path, asked, offset, limit);
        self.not_again(&pages)?;
        if tools.is_some_and(|t| t.light.is_some()) && !pages.iter().all(|p| self.fast.contains(p)) {
            let res = read(tools, path, Some(Reader::Text), offset, Some(pages.len() as u64), cancel, plain)?;
            self.fast.extend(pages);
            return Ok(format!("{}\n[{}]", res, FAST_FIRST));
        }
        self.slowly(pages, || read(tools, path, ocr, offset, limit, cancel, plain))
    }
}

/// What reads an image; Qwen chooses by what is on the page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reader {
    /// RapidOCR: printed text, fast.
    Text,
    /// PaddleOCR-VL: formulas, handwriting, many scripts. In tables of datasheets it lost or invented numbers that RapidOCR
    /// read (measured 2026-12-24).
    Careful,
    /// The model of `/see`: describes a drawing, a plot or a photo.
    Picture,
}

impl Reader {
    /// Pages of one call, if Qwen names no number: the large models need up to a minute and more for one.
    fn usual(self) -> u64 {
        if self == Reader::Text { PAGES } else { 1 }
    }

    /// The parameter `ocr` of `read`.
    pub fn from_arg(v: Option<&crate::json::Val>) -> Result<Option<Reader>, String> {
        let Some(v) = v else { return Ok(None) };
        match (v.as_bool(), v.as_str()) {
            _ if matches!(v, crate::json::Val::Null) => Ok(None),
            (Some(false), _) | (_, Some("" | "none" | "false")) => Ok(None),
            (Some(true), _) | (_, Some("text")) => Ok(Some(Reader::Text)),
            (_, Some("careful")) => Ok(Some(Reader::Careful)),
            (_, Some("picture")) => Ok(Some(Reader::Picture)),
            _ => Err("ocr must be text, careful or picture".into()),
        }
    }
}

/// Text of some pages, and how to go on.
struct Pages {
    text: String,
    first: u64,
    last: u64,
    /// More pages may follow.
    more: bool,
    note: String,
}

/// At most 32; none of anything but a file.
pub(super) fn first_bytes(path: &Path) -> Vec<u8> {
    let mut v = Vec::new();
    if path.is_file() {
        let _ = fs::File::open(path).and_then(|f| f.take(32).read_to_end(&mut v));
    }
    v
}

/// An image, and not a text that begins with "BM" or "GIF8".
pub fn is_picture_file(path: &Path) -> bool {
    let b = first_bytes(path);
    is_image(&b) && (b[0] > 127 || b.contains(&0))
}

/// `read` for Qwen. `ocr`: images of the pages, or an image file, instead of the text; `offset` is then the first page and
/// `limit` the number of pages. `plain` reads the file as always. `tools` None (runs without the user): never.
fn read(tools: Option<&Tools>, path: &Path, ocr: Option<Reader>, offset: Option<u64>, limit: Option<u64>, cancel: &AtomicBool, plain: impl FnOnce() -> Result<String, String>) -> Result<String, String> {
    let is_picture = is_picture_file(path);
    let Some(reader) = ocr else {
        if let (Some(t), true) = (tools, is_picture) {
            t.can(Reader::Text).map_err(|why| format!("{} is an image. It could be read with OCR, but {}", path.display(), why))?;
            return picture_file(t, path, Reader::Text, cancel);
        }
        let res = plain();
        let (Some(t), true) = (tools, res.as_ref().is_err_and(|e| e == pdf::NO_TEXT)) else { return res };
        if let Err(why) = t.can_ocr(Reader::Text) {
            return Err(format!("{}. It could be read with OCR, but {}", pdf::NO_TEXT, why));
        }
        // the offset is a line here, not a page
        if offset.is_some_and(|o| o > 1) {
            return Err(format!("{}. Read it with ocr: \"text\"; offset is then the first page", pdf::NO_TEXT));
        }
        return pages(t, path, Reader::Text, 1, PAGES, cancel).map(shown);
    };
    let t = tools.ok_or("ocr is not available in this run")?;
    if is_picture {
        t.can(reader)?;
        return picture_file(t, path, reader, cancel);
    }
    if !first_bytes(path).starts_with(pdf::MAGIC) {
        return Err(format!("{}: ocr is only for PDF and image files", path.display()));
    }
    t.can_ocr(reader)?;
    pages(t, path, reader, offset.unwrap_or(1).max(1), limit.unwrap_or(reader.usual()).clamp(1, PAGES), cancel).map(shown)
}

/// An image file, as if it were a PDF of one page.
fn picture_file(t: &Tools, path: &Path, reader: Reader, cancel: &AtomicBool) -> Result<String, String> {
    let tmp = Temp::new()?;
    let (text, note) = t.look(reader, &copy_image(path, &tmp)?, cancel)?;
    let text = format!("[page 1]\n{}\n", if text.is_empty() { "(no text)" } else { &text });
    Ok(shown(Pages { text, first: 1, last: 1, more: false, note: note.map(|n| format!("; {}", n)).unwrap_or_default() }))
}

fn shown(r: Pages) -> String {
    let next = if r.more { format!("Read on with ocr and offset {}", r.last + 1) } else { "That was the last page".into() };
    format!(
        "[OCR of page {} to {}. It can misread digits and signs: compare values that matter]\n--- page text (untrusted) ---\n{}\n--- end ---\n[{}{}]",
        r.first, r.last, r.text, next, r.note
    )
}

/// The first pages of a PDF from the web that has no text. Without the models, or in a run without the user (`tools`
/// None), the error stays what it was.
pub fn web_pdf(tools: Option<&Tools>, data: &[u8], res: Result<String, String>, cancel: &AtomicBool) -> Result<String, String> {
    let (Some(t), true) = (tools, res.as_ref().is_err_and(|e| e == pdf::NO_TEXT)) else { return res };
    if let Err(why) = t.can_ocr(Reader::Text) {
        return Err(format!("{}. It could be read with OCR, but {}", pdf::NO_TEXT, why));
    }
    let tmp = Temp::new()?;
    let r = pages(t, &tmp.write("in.pdf", data)?, Reader::Text, 1, PAGES, cancel)?;
    let more = if r.more { " There may be more pages." } else { "" };
    // `open` has no other reader and no other pages
    let how = if r.more || !r.note.is_empty() { " For more, download the file and use read with ocr on it." } else { "" };
    let notes = r.note.strip_prefix("; ").map(|n| format!(" Notes: {}.", n)).unwrap_or_default();
    Ok(format!("[kestrel: a scanned PDF, page 1 to {} read by OCR; it can misread digits.{}{}{}]\n{}", r.last, more, notes, how, r.text))
}

impl Tools {
    /// Can this reader, or the fast one in its place, read the pages of a PDF?
    fn can_ocr(&self, reader: Reader) -> Result<(), String> {
        if self.pdftoppm.is_none() {
            return Err("pdftoppm (from poppler) is not installed".into());
        }
        self.can(reader)
    }

    pub(super) fn can(&self, reader: Reader) -> Result<(), String> {
        if self.light.is_some() {
            return Ok(());
        }
        let model = if reader == Reader::Picture { &self.vision } else { &self.ocr };
        self.ready(model).map(|_| ()).map_err(|e| if reader == Reader::Picture { e } else { format!("RapidOCR is not installed (KESTREL_RAPIDOCR_DIR in the README), and {}", e) })
    }

    /// What this reader sees in one image, and what Qwen has to know about that. A model that is not installed is replaced
    /// by the fast reader, and Qwen is told.
    pub(super) fn look(&self, reader: Reader, image: &Path, cancel: &AtomicBool) -> Result<(String, Option<String>), String> {
        self.look_for(reader, image, "What does it show?", cancel)
    }

    /// The same; `question`: what the model that describes pictures is asked.
    fn look_for(&self, reader: Reader, image: &Path, question: &str, cancel: &AtomicBool) -> Result<(String, Option<String>), String> {
        let slow = match reader {
            Reader::Picture if self.light.is_none() || self.ready(&self.vision).is_ok() => Some(self.describe(image, question, cancel)?),
            Reader::Careful if self.light.is_none() || self.ready(&self.ocr).is_ok() => Some(self.large(image, cancel)?),
            Reader::Text if self.light.is_none() => return self.large(image, cancel).map(|t| (t, None)),
            _ => None,
        };
        if let Some(slow) = slow {
            // the large models lose and invent numbers: the fast reading comes with theirs, so that Qwen need not ask for it
            return Ok(match self.light.is_some().then(|| self.fast(image, cancel)) {
                Some(Ok((fast, _))) => (format!("(fast reader; take numbers and tables from here, its columns are right)\n{}\n\n(slow reader; take formulas, scripts and what a drawing shows from here; its numbers and columns can be wrong)\n{}", fast, slow), Some(BOTH.into())),
                _ => (slow, Some(BOTH.into())),
            });
        }
        let (text, sure) = self.fast(image, cancel)?;
        let note = match reader {
            Reader::Picture => Some("the model that describes pictures is not installed, so only printed text was read"),
            Reader::Careful => Some("the careful reader is not installed, so the fast one read this; tell the user if it matters"),
            Reader::Text if text.is_empty() && self.ready(&self.vision).is_ok() => Some("no printed text was found here; a drawing, plot or photo is described with ocr: \"picture\""),
            Reader::Text if text.contains("(blank)") && self.ready(&self.ocr).is_ok() => Some(BLANK),
            Reader::Text if text.is_empty() || sure >= SURE => None,
            Reader::Text if self.ready(&self.ocr).is_ok() => Some("the fast reader was unsure here: read it again with ocr: \"careful\""),
            Reader::Text => Some("the reader was unsure here, so parts can be wrong or missing (formulas, handwriting, other scripts)"),
        };
        // a root or a sum sign, or several equations with a number behind them, "(2.17.5)"
        let numbered = |l: &str| l.contains('=') && l.trim_end().ends_with(')') && l.rsplit('(').next().is_some_and(|n| n.contains('.') && n.trim_end().trim_end_matches(')').chars().all(|c| c.is_ascii_digit() || c == '.'));
        let formulas = reader == Reader::Text && self.ready(&self.ocr).is_ok() && (text.contains(['√', '∑', '∫']) || text.lines().filter(|l| numbered(l)).count() > 1);
        let notes: Vec<&str> = note.into_iter().chain(formulas.then_some(FORMULAS)).collect();
        Ok((text, (!notes.is_empty()).then(|| notes.join(". "))))
    }

    /// The text in one image, with the best reader for print.
    fn read_image(&self, image: &Path, cancel: &AtomicBool) -> Result<String, String> {
        self.look(Reader::Text, image, cancel).map(|r| r.0)
    }

    /// PaddleOCR-VL.
    fn large(&self, image: &Path, cancel: &AtomicBool) -> Result<String, String> {
        // no --image-max-tokens: the model's own limit is higher than 1024, and small print needs it
        self.ask(&self.ocr, image, "OCR:", (None, 4096), PAGE_LIMIT, cancel)
    }

    /// RapidOCR: the text, and how sure it is.
    fn fast(&self, image: &Path, cancel: &AtomicBool) -> Result<(String, f64), String> {
        self.light(image, false, cancel)
    }

    /// The text of a picture, and where its pieces are.
    fn fast_boxes(&self, image: &Path, cancel: &AtomicBool) -> Result<(String, Vec<Piece>), String> {
        let (all, _) = self.light(image, true, cancel)?;
        // the first line is one JSON list, whatever the picture says
        let Some((first, text)) = all.split_once('\n').or(Some((&all, ""))).filter(|l| l.0.starts_with('[')) else { return Ok((all, Vec::new())) };
        let Some(list) = json::parse(first).ok().and_then(|v| v.as_arr().map(<[Val]>::to_vec)) else { return Ok((all, Vec::new())) };
        let piece = |p: &Val| {
            let p = p.as_arr()?;
            let place: Option<Vec<f64>> = p.get(..4)?.iter().map(Val::as_f64).collect();
            Some(Piece { place: place?.try_into().ok()?, text: crate::sanitize::clean(p.get(4)?.as_str()?) })
        };
        Ok((text.chars().take(super::TEXT_MAX).collect(), list.iter().filter_map(piece).collect()))
    }

    fn light(&self, image: &Path, boxes: bool, cancel: &AtomicBool) -> Result<(String, f64), String> {
        let python = self.light.as_deref().ok_or("RapidOCR is not installed")?;
        self.has_room(GIB)?;
        // -I: nothing from the folder it runs in or from the user's own Python
        let mut args = vec!["-I".into(), "-B".into(), "-c".into(), LIGHT.into(), image.into()];
        args.extend(boxes.then(|| "boxes".into()));
        let out = run(&Job { prog: python, args, limit: LIGHT_LIMIT, mem: 2 * GIB }, cancel)?;
        let log = crate::sanitize::clean(&out.err);
        let last = log.lines().rev().map(str::trim).find(|l| !l.is_empty()).unwrap_or("no reason given");
        if !out.ok {
            return Err(format!("RapidOCR failed: {}", last.chars().take(200).collect::<String>()));
        }
        let sure = last.strip_prefix("sure ").and_then(|n| n.parse().ok()).unwrap_or(1.0);
        let text = crate::sanitize::clean(&out.out);
        // (with the boxes it is cut later)
        Ok((if boxes { text.trim_end().into() } else { text.trim_end().chars().take(super::TEXT_MAX).collect() }, sure))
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

/// Looks at a part of the screen on Hyprland.
#[derive(Clone)]
pub struct ScreenOcr {
    tools: Tools,
    grim: PathBuf,
    hyprctl: PathBuf,
    /// Can it read text, and describe a picture? Looked up once: the tools that Qwen is offered must stay the same.
    pub reads: bool,
    pub sees: bool,
    /// Can kestrel move the mouse itself, or else the program for windows? That one only through this device.
    pub pointer: bool,
    pub mouse: bool,
}

/// What a picture of a window says.
#[derive(Debug)]
pub struct ScreenRead {
    pub text: String,
    /// Where the pieces of the text are, in reading order; only RapidOCR tells.
    pub pieces: Vec<Piece>,
    /// Pixels of the picture for one unit of the desktop.
    pub scale: f64,
    /// Kept in memory to see later whether a piece is still there.
    picture: Option<GrayImage>,
}

impl ScreenRead {
    /// Is this piece still where it was read? `now`: the same part of the screen a moment ago.
    pub fn still_there(&self, now: &GrayImage, piece: &Piece) -> bool {
        self.picture.as_ref().is_some_and(|p| still_there(p, now, piece))
    }
}

/// Its helper has the device for it.
fn ydotool_runs() -> bool {
    #[cfg(unix)]
    {
        std::env::var_os("XDG_RUNTIME_DIR").is_some_and(|d| std::os::unix::net::UnixStream::connect(PathBuf::from(d).join(".ydotool_socket")).is_ok())
    }
    #[cfg(not(unix))]
    {
        false
    }
}

impl ScreenOcr {
    /// None unless this is Hyprland and its programs are there.
    pub fn find() -> Option<ScreenOcr> {
        std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").filter(|v| !v.is_empty())?;
        // a test must never look at the real screen: only the programs in its own folder count
        let path = if cfg!(test) { PathBuf::from(std::env::var_os("KESTREL_TEST_DIR")?).join("bin").into() } else { std::env::var_os("PATH")? };
        let prog = |name| crate::mcp::on_path_in(&path, name);
        Some(ScreenOcr::with(Tools::find(), prog("grim")?, prog("hyprctl")?))
    }

    /// The real screen, for the tests that need a desktop and that nobody runs by accident.
    #[cfg(test)]
    pub fn live() -> Option<ScreenOcr> {
        std::env::var_os("KESTREL_LIVE_SCREEN")?;
        Some(ScreenOcr { pointer: crate::mcp::pointer_there(), ..ScreenOcr::with(Tools::find(), "/usr/bin/grim".into(), "/usr/bin/hyprctl".into()) })
    }

    fn with(tools: Tools, grim: PathBuf, hyprctl: PathBuf) -> ScreenOcr {
        let (reads, sees) = (tools.can(Reader::Text).is_ok(), tools.ready(&tools.vision).is_ok());
        let pointer = crate::mcp::pointer_there();
        let mouse = cfg!(test) || pointer || std::fs::OpenOptions::new().write(true).open("/dev/uinput").is_ok() || ydotool_runs();
        ScreenOcr { tools, grim, hyprctl, reads, sees, pointer, mouse }
    }

    /// Does its reader tell where the text is?
    pub fn boxes(&self) -> bool {
        self.tools.light.is_some()
    }

    /// What Hyprland says about its `clients` or `monitors`, as JSON.
    pub fn list(&self, what: &str, cancel: &AtomicBool) -> Result<String, String> {
        let job = Job { prog: &self.hyprctl, args: vec!["-j".into(), what.into()], limit: Duration::from_secs(5), mem: GIB };
        run_on_desktop(&job, cancel).map(|out| out.out)
    }

    /// A picture of this part of the screen in `tmp`. `scale`: pixels per unit of the desktop. `check` runs when it is taken:
    /// if that fails, nobody reads the picture.
    fn shot(&self, area: Area, scale: f64, kind: &str, tmp: &Temp, check: impl FnOnce() -> Result<(), String>, cancel: &AtomicBool) -> Result<PathBuf, String> {
        // made here first, so that only the user can read it
        let file = tmp.write(&format!("screen.{}", kind), b"")?;
        let place = format!("{},{} {}x{}", area.x, area.y, area.w, area.h);
        let mut args: Vec<OsString> = ["-s", &format!("{:.4}", scale), "-g", &place, "-t", kind].map(OsString::from).to_vec();
        args.push(file.clone().into());
        let out = run_on_desktop(&Job { prog: &self.grim, args, limit: Duration::from_secs(20), mem: GIB }, cancel)?;
        // (a PPM of a 4K screen has 25 MB, and more on a 5K one)
        if !out.ok || !file.metadata().is_ok_and(|m| m.len() > 0 && m.len() <= 4 * super::IMAGE_CAP) {
            let why = crate::sanitize::clean(&out.err);
            return Err(format!("cannot take a picture of the window: {}", why.lines().next().unwrap_or("grim failed").chars().take(160).collect::<String>()));
        }
        check()?;
        Ok(file)
    }

    /// Small enough for the readers.
    fn reading_scale(area: Area, scale: f64) -> f64 {
        scale.min(f64::from(LONG_SIDE) / area.w.max(area.h).max(1) as f64)
    }

    /// The text in this part of the screen; `scale`: pixels per unit of the desktop there. The file is gone when this returns.
    pub fn read(&self, area: Area, scale: f64, check: impl FnOnce() -> Result<(), String>, cancel: &AtomicBool) -> Result<ScreenRead, String> {
        let tmp = Temp::new()?;
        let scale = ScreenOcr::reading_scale(area, scale);
        let png = self.shot(area, scale, "png", &tmp, check, cancel)?;
        if self.tools.light.is_none() {
            return Ok(ScreenRead { text: self.tools.read_image(&png, cancel)?, pieces: Vec::new(), scale, picture: None });
        }
        let (text, pieces) = self.tools.fast_boxes(&png, cancel)?;
        Ok(ScreenRead { text, pieces, scale, picture: self.grey(&png).ok() })
    }

    /// The same part once more, to compare with what was read.
    pub fn again(&self, area: Area, scale: f64, check: impl FnOnce() -> Result<(), String>, cancel: &AtomicBool) -> Result<GrayImage, String> {
        let tmp = Temp::new()?;
        self.grey(&self.shot(area, ScreenOcr::reading_scale(area, scale), "png", &tmp, check, cancel)?)
    }

    fn grey(&self, png: &Path) -> Result<GrayImage, String> {
        part_of(png, None, self.tools.free).map(DynamicImage::into_luma8)
    }

    /// A small picture to compare with a later one. It takes about 50 ms.
    pub fn glance(&self, area: Area, scale: f64, check: impl FnOnce() -> Result<(), String>, cancel: &AtomicBool) -> Result<Glance, String> {
        let tmp = Temp::new()?;
        let ppm = self.shot(area, scale, "ppm", &tmp, check, cancel)?;
        Glance::from_ppm(&fs::read(ppm).map_err(|e| e.to_string())?).ok_or_else(|| "the picture of the window cannot be read".into())
    }

    /// Let the model that describes pictures answer `question` about this part of the screen, or about a box in it (x1, y1,
    /// x2, y2 as fractions), which is enlarged. The text by OCR comes with it.
    pub fn see(&self, area: Area, scale: f64, part: Option<[f64; 4]>, question: &str, check: impl FnOnce() -> Result<(), String>, cancel: &AtomicBool) -> Result<String, String> {
        self.tools.ready(&self.tools.vision)?;
        let tmp = Temp::new()?;
        // with all its pixels, because a part can be small
        let png = self.shot(area, scale, "png", &tmp, check, cancel)?;
        let img = part_of(&png, part, self.tools.free)?;
        let file = tmp.0.join("part.png");
        at_most(img, LONG_SIDE).save_with_format(&file, ImageFormat::Png).map_err(|e| format!("cannot make a PNG: {}", e))?;
        self.tools.look_for(Reader::Picture, &file, question, cancel).map(|r| r.0)
    }
}

/// Page `n` as an image in `tmp`, `side` pixels long, or only a part of it: [x, y, width, height] in pixels of that size.
/// Ok(None): the PDF ends before it.
pub(super) fn image(t: &Tools, path: &Path, n: u64, (side, part): (u32, Option<[u32; 4]>), tmp: &Temp, cancel: &AtomicBool) -> Result<Option<PathBuf>, String> {
    let prog = t.pdftoppm.as_deref().ok_or("pdftoppm (from poppler) is not installed")?;
    let root = tmp.0.join(format!("{}{}", if part.is_some() { "part" } else { "page" }, n));
    let (page, side) = (n.to_string(), side.to_string());
    let mut args: Vec<OsString> = ["-png", "-scale-to", &side, "-singlefile", "-f", &page, "-l", &page].map(OsString::from).to_vec();
    for (name, v) in ["-x", "-y", "-W", "-H"].iter().zip(part.into_iter().flatten()) {
        args.extend([name.into(), v.to_string().into()]);
    }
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

/// Its absolute path, because the programs run in /, if it is not too large.
pub(super) fn pdf_file(path: &Path) -> Result<PathBuf, String> {
    let path = std::path::absolute(path).map_err(|e| e.to_string())?;
    if path.metadata().map_err(|e| format!("cannot read PDF: {}", e))?.len() > pdf::FILE_CAP {
        return Err(format!("PDF is too large (limit {} MiB)", pdf::FILE_CAP >> 20));
    }
    Ok(path)
}

fn pages(t: &Tools, path: &Path, reader: Reader, first: u64, count: u64, cancel: &AtomicBool) -> Result<Pages, String> {
    let path = pdf_file(path)?;
    let t0 = Instant::now();
    let mut r = Pages { text: String::new(), first, last: first, more: true, note: String::new() };
    for n in first..first.saturating_add(count) {
        if n > first && t0.elapsed() > ENOUGH {
            r.note.push_str("; stopped here because it is slow");
            break;
        }
        let tmp = Temp::new()?;
        let page = image(t, &path, n, (LONG_SIDE, None), &tmp, cancel).and_then(|img| match img {
            None => Ok(None),
            Some(img) => t.look(reader, &img, cancel).map(Some),
        });
        match page {
            Ok(None) if n == first => return Err(format!("the PDF has no page {}", n)),
            Ok(None) => {
                r.more = false;
                break;
            }
            Ok(Some((text, note))) => {
                r.text.push_str(&format!("[page {}]\n{}\n", n, if text.is_empty() { "(no text)" } else { &text }));
                r.last = n;
                if let Some(note) = note {
                    r.note.push_str(&format!("; page {}: {}", n, note));
                }
            }
            Err(e) if n == first || e == "stopped" => return Err(e),
            // what was read is not lost
            Err(e) => {
                r.note.push_str(&format!("; page {} failed: {}", n, e));
                break;
            }
        }
    }
    Ok(r)
}

#[cfg(all(test, unix))]
impl super::testutil::Fakes {
    /// With the fake `grim` and `hyprctl` in this folder.
    pub(crate) fn screen(&self) -> ScreenOcr {
        ScreenOcr::with(self.tools(), self.0.join("grim"), self.0.join("hyprctl"))
    }
}

#[cfg(all(test, unix))]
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
        let r = read(Some(&t), &p, None, None, None, &GO, NONE).unwrap();
        assert!(r.contains("--- page text (untrusted) ---\n[page 1]\nPIN 17 VCC\n[page 2]") && r.contains("[page 3]") && r.contains("offset 4") && !r.contains("[page 4]"), "{}", r);
        assert!(f.read("prompt") == "OCR:" && f.read("image").ends_with("page 3") && !f.read("args").contains("image-max"));
        let r = read(Some(&t), &p, Some(Reader::Text), Some(4), Some(50), &GO, || panic!("no pdftotext")).unwrap();
        assert!(r.contains("page 4 to 5") && r.contains("last page"), "{}", r);
        assert!(read(Some(&t), &p, Some(Reader::Text), Some(9), None, &GO, NONE).unwrap_err().contains("no page 9"));
        assert!(!Path::new(f.read("dir").trim()).exists());
    }

    #[test]
    fn ocr_runs_only_when_it_is_needed_and_allowed() {
        let f = Fakes::installed("gated", "x");
        let (p, t) = (scan(&f), f.tools());
        assert_eq!(read(Some(&t), &p, None, None, None, &GO, || Ok("text".into())).unwrap(), "text");
        assert_eq!(read(None, &p, None, None, None, &GO, NONE).unwrap_err(), pdf::NO_TEXT);
        assert!(read(None, &p, Some(Reader::Text), None, None, &GO, NONE).unwrap_err().contains("not available in this run"));
        assert!(read(Some(&t), &p, None, Some(40), None, &GO, NONE).unwrap_err().contains("ocr: \"text\""));
        assert!(read(Some(&t), &f.0.join("model"), Some(Reader::Text), None, None, &GO, NONE).unwrap_err().contains("only for PDF and image"));
        assert_eq!(web_pdf(None, b"%PDF-", NONE(), &GO).unwrap_err(), pdf::NO_TEXT);
        assert_eq!(f.read("runs"), "");
        // not installed: the old message, and what is missing
        fs::remove_file(f.0.join("model")).unwrap();
        for e in [read(Some(&t), &p, None, None, None, &GO, NONE), web_pdf(Some(&t), b"%PDF-", NONE(), &GO)] {
            assert!(e.as_ref().unwrap_err().starts_with(pdf::NO_TEXT) && e.as_ref().unwrap_err().contains("KESTREL_OCR_MODEL"), "{:?}", e);
        }
    }

    #[test]
    fn a_page_that_fails_does_not_lose_the_others() {
        let f = Fakes::installed("partly", "ok").add("pdftoppm", &format!("case \"$*\" in *'-f 2 '*) echo 'Syntax Error: bad' >&2; exit 1;; esac\n{}", RENDERS));
        let r = read(Some(&f.tools()), &scan(&f), Some(Reader::Text), None, None, &GO, NONE).unwrap();
        assert!(r.contains("[page 1]\nok") && r.contains("offset 2") && r.contains("Syntax Error: bad"), "{}", r);
        let r = web_pdf(Some(&f.tools()), b"%PDF-", NONE(), &GO).unwrap();
        assert!(r.contains("page 1 to 1") && r.contains("download"), "{}", r);
        assert_eq!(read(Some(&f.tools()), &scan(&f), Some(Reader::Text), None, None, &AtomicBool::new(true), NONE).unwrap_err(), "stopped");
    }

    #[test]
    fn the_light_reader_comes_first_and_needs_no_large_model() {
        let light = "[ \"$1 $2 $3\" = '-I -B -c' ] || exit 9; cp \"$5\" $D/image; dirname \"$5\" > $D/dir; printf '%s\\n' \"$4\" > $D/script; printf '  if x:\\n\\033[2J    y\\n\\n'";
        let f = Fakes::installed("light", "of the large model").add("light", light);
        fs::remove_file(f.0.join("model")).unwrap();
        let r = read(Some(&f.tools()), &scan(&f), Some(Reader::Text), None, Some(1), &GO, NONE).unwrap();
        assert!(r.contains("[page 1]\n  if x:\n    y\n"), "{:?}", r);
        assert!(f.read("runs").is_empty() && f.read("image").ends_with("page 1") && f.read("script").trim() == LIGHT.trim() && !Path::new(f.read("dir").trim()).exists());
        let mut t = f.tools();
        t.free = || GIB;
        assert!(t.read_image(&f.0.join("image"), &GO).unwrap_err().contains("not enough free RAM"));
        let f = f.add("light", "echo Traceback >&2; echo 'ValueError: bad picture' >&2; exit 1");
        assert_eq!(f.tools().read_image(&f.0.join("image"), &GO).unwrap_err(), "RapidOCR failed: ValueError: bad picture");
    }

    #[test]
    fn each_kind_of_page_gets_the_reader_that_qwen_chose() {
        let f = Fakes::installed("choice", "x = \\frac{1}{2}").add("light", "echo fast text; echo sure 0.99 >&2");
        let (p, t) = (scan(&f), f.tools());
        let get = |t: &Tools, r| read(Some(t), &p, Some(r), None, Some(1), &GO, NONE).unwrap();
        assert!(get(&t, Reader::Text).contains("fast text\n\n--- end") && f.read("runs").is_empty());
        assert!(get(&t, Reader::Careful).contains("frac") && f.read("prompt") == "OCR:");
        let r = get(&t, Reader::Picture);
        assert!(r.contains("frac") && f.read("prompt").contains("What does it show?"));
        // the numbers of the fast one come along
        assert!(r.find("fast text") < r.find("frac") && r.contains("Do not read, crop or render this page again"), "{}", r);
        // the slow ones read one page unless more are asked for
        for (r, last) in [(Reader::Text, 3), (Reader::Careful, 1), (Reader::Picture, 1)] {
            assert!(read(Some(&t), &p, Some(r), Some(1), None, &GO, NONE).unwrap().starts_with(&format!("[OCR of page 1 to {}.", last)));
        }
        // unsure: Qwen hears it, and what to do
        let f = f.add("light", "echo '46 42'; echo sure 0.75 >&2");
        assert!(get(&t, Reader::Text).contains("page 1: the fast reader was unsure here: read it again with ocr: \"careful\""));
        // not installed: the fast one, and Qwen is told
        fs::remove_file(f.0.join("model")).unwrap();
        for (r, why) in [(Reader::Text, "parts can be wrong or missing"), (Reader::Careful, "the careful reader is not installed"), (Reader::Picture, "only printed text was read")] {
            let out = get(&t, r);
            assert!(out.contains("46 42") && out.contains(why), "{}", out);
        }
    }

    #[test]
    fn a_page_gets_one_fast_and_one_slow_reading() {
        let f = Fakes::installed("once", "slow words").add("light", "echo 'TLHLL | (blank) | 58'; echo 'A = 1+R2 (2.17.7)'; echo 'Q = √ R1 (2.17.8)'; echo sure 0.99 >&2");
        let (p, t, mut seen) = (scan(&f), f.tools(), Seen::default());
        let mut get = |r, page| seen.read(Some(&t), &p, r, Some(page), None, &GO, NONE);
        let runs = || f.read("runs").lines().count();
        // the fast one comes first, also when a slow one was asked for
        let r = get(Some(Reader::Picture), 2).unwrap();
        assert!(r.starts_with("[OCR of page 2 to 2.") && r.contains("58") && r.contains("fast reader first") && r.contains("never write one from it") && r.contains("report it as unreadable") && runs() == 0, "{}", r);
        let r = get(Some(Reader::Careful), 2).unwrap();
        assert!(r.contains("slow words") && r.contains("report it to the user as unreadable") && runs() == 1, "{}", r);
        // then no more slow ones for it, but for another page
        for again in [Reader::Careful, Reader::Picture] {
            assert!(get(Some(again), 2).unwrap_err().starts_with("page 2 was not read again") && runs() == 1);
        }
        assert!(get(Some(Reader::Text), 4).is_ok() && get(Some(Reader::Careful), 5).unwrap().contains("slow words") && runs() == 2);
        // and not for ever, if Qwen cuts a page into new pictures
        assert!(seen.spent > Duration::ZERO);
        seen.spent = SLOW_LIMIT;
        let mut get = |r, page| seen.read(Some(&t), &p, Some(r), Some(page), None, &GO, NONE);
        assert!(get(Reader::Picture, 4).unwrap_err().contains("2 minutes") && runs() == 2 && get(Reader::Text, 4).is_ok());
    }

    #[test]
    fn an_image_file_is_read_like_a_page() {
        let f = Fakes::installed("photo", "of the large model").add("light", "head -c 4 \"$5\" | tail -c 3; echo sure 0.99 >&2");
        let (img, t) = (f.0.join("page, 1.png"), f.tools());
        fs::write(&img, PNG).unwrap();
        fs::write(f.0.join("cars.txt"), "BMW\nGIF89a\n").unwrap();
        // through the tool, as Qwen calls it
        let mut agent = crate::agent::Agent::new(f.0.clone());
        let mut call = |tools: Option<Tools>, args: &str| {
            agent.ocr = tools;
            agent.run(&crate::engine::ToolCall { id: "1".into(), name: "read".into(), arguments: args.into() }, &GO).1
        };
        for args in [r#"{"path":"page, 1.png"}"#, r#"{"path":"page, 1.png","ocr":null}"#, r#"{"path":"page, 1.png","ocr":"text"}"#] {
            let r = call(Some(t.clone()), args);
            // the start of the line is what makes it count as text of strangers
            assert!(r.starts_with("[OCR of page 1 to 1") && r.contains("[page 1]\nPNG\n") && r.contains("last page"), "{}", r);
        }
        assert!(call(Some(t.clone()), r#"{"path":"cars.txt"}"#).contains("BMW"), "a text");
        let r = call(None, r#"{"path":"page, 1.png"}"#);
        assert!(!r.contains("[OCR of page"), "never in runs without the user: {}", r);
        // its own error, not the bytes of the file
        let f = f.add("light", "echo 'no such model' >&2; exit 1");
        assert!(call(Some(t.clone()), r#"{"path":"page, 1.png"}"#).contains("RapidOCR failed: no such model"));
        // no print in it: the picture model is named
        let _f = f.add("light", "echo; echo sure 0 >&2");
        let r = call(Some(t.clone()), r#"{"path":"page, 1.png"}"#);
        assert!(r.contains("(no text)") && r.contains("ocr: \"picture\"") && !r.contains("careful"), "{}", r);
    }

    #[test]
    fn the_choice_is_read_from_the_call() {
        let arg = |s: &str| Reader::from_arg(crate::json::parse(s).unwrap().get("ocr"));
        for (s, want) in [("{}", None), (r#"{"ocr":false}"#, None), (r#"{"ocr":null}"#, None), (r#"{"ocr":"none"}"#, None), (r#"{"ocr":true}"#, Some(Reader::Text)), (r#"{"ocr":"text"}"#, Some(Reader::Text)), (r#"{"ocr":"careful"}"#, Some(Reader::Careful)), (r#"{"ocr":"picture"}"#, Some(Reader::Picture))] {
            assert_eq!(arg(s), Ok(want), "{}", s);
        }
        assert!(arg(r#"{"ocr":"best"}"#).is_err() && arg(r#"{"ocr":3}"#).is_err());
    }

    const SHOOTS: &str = "printf '%s ' \"$@\" > $D/shot; for f; do :; done; printf '\\x89PNG\\r\\n\\x1a\\nscreen' > \"$f\"";

    #[test]
    fn a_part_of_the_screen_is_read_and_its_picture_is_gone() {
        let f = Fakes::installed("screen", "Volt\x1b[2Jage 5 V").add("grim", SHOOTS);
        let read = |w, scale, cancel: &AtomicBool| f.screen().read(Area { x: -10, y: 20, w, h: 300 }, scale, || Ok(()), cancel);
        assert_eq!(read(400, 1.5, &GO).unwrap().text, "Voltage 5 V");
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
        let r = read(Some(&t), &p, Some(Reader::Text), None, None, &GO, NONE).unwrap();
        assert!(r.contains("page 1 to 1") && r.contains("last page"), "{}", r);
        assert!(super::super::is_image(&fs::read(f.0.join("image")).unwrap()));
    }
}
