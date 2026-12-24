//! `crop_image`: one part of a picture or of a PDF page, enlarged, so that Qwen can look closer at a dense schematic or a
//! small cell. The part is a PNG in kestrel's own folder, for `read`, `/see` and further crops, until the chat is cleared.
//! What stands in it is untrusted, like the picture that it comes from.

use super::ocr::{first_bytes, image, pdf_file, Reader, Seen, BOTH, LONG_SIDE};
use super::{check_image, mem_available, read_file, Temp, Tools, KEEP_FREE};
use crate::json::{self, Val};
use crate::{pdf, sanitize};
use ::image::imageops::FilterType;
use ::image::metadata::Orientation;
use ::image::{DynamicImage, GenericImageView, ImageDecoder, ImageError, ImageFormat, ImageReader, Limits};
use std::fs::{self, DirBuilder, OpenOptions};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{Cursor, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

/// Name of the folder with the crops.
pub const CROPS: &str = "crops";
/// Most crops that are kept; then the oldest goes.
const KEEP: usize = 20;
/// Longest side and size in memory of a picture that is opened: a file of a few KB can claim to have millions of pixels.
const SIDE: u32 = 20_000;
const MEM: u64 = 256 << 20;
/// Longest side of a crop. RapidOCR makes larger pictures smaller again, and `/see` takes about 1000 x 1000 pixels.
const OUT_SIDE: u32 = 2000;
/// A box must have so many pixels on each side: less is no letter.
const LEAST: u32 = 8;
const SCALE: f64 = 2.0;
const SCALE_MAX: f64 = 4.0;

const BOX: &str = "box needs four numbers [x1, y1, x2, y2]: fractions from 0.0 to 1.0 of the width and height, counted from the top left, with x1 < x2 and y1 < y2";

/// A page as `Seen` counts it: file with the time of its last change (Qwen may draw a picture again), and number.
pub(super) type Page = (u64, u64);

fn hash(x: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    x.hash(&mut h);
    h.finish()
}

/// A crop counts as the page that it was cut from: else each crop of a page would get a slow reading of its own.
pub(super) fn page_of(path: &Path, n: u64) -> Page {
    let path = path.canonicalize().unwrap_or_else(|_| path.into());
    cut_from(&path).unwrap_or_else(|| (hash((&path, path.metadata().and_then(|m| m.modified()).ok(), n)), n))
}

/// By its name, see `save`.
fn cut_from(crop: &Path) -> Option<Page> {
    if crop.parent()?.file_name()? != CROPS {
        return None;
    }
    let mut parts = crop.file_name()?.to_str()?.split('-');
    let page = (parts.next().filter(|p| p.len() == 16)?, parts.next()?);
    Some((u64::from_str_radix(page.0, 16).ok()?, page.1.parse().ok()?))
}

/// What Qwen asked for.
struct Ask {
    page: u64,
    /// x1, y1, x2, y2 as fractions.
    part: [f64; 4],
    scale: f64,
    ocr: bool,
}

impl Ask {
    fn new(args: &Val) -> Result<Ask, String> {
        let part = fractions(args.get("box"))?;
        let scale = match args.get("scale") {
            None | Some(Val::Null) => SCALE,
            Some(v) => v.as_f64().filter(|s| *s > 0.0).ok_or("scale must be a number from 1 to 4")?.clamp(1.0, SCALE_MAX),
        };
        let page = match args.get("page") {
            None | Some(Val::Null) => 1,
            Some(v) => v.as_u64().filter(|p| *p > 0).ok_or("page must be the number of a page, from 1")?,
        };
        let ocr = !matches!(args.get("ocr"), Some(v) if v.as_bool() == Some(false) || matches!(v.as_str(), Some("false" | "none")));
        Ok(Ask { page, part, scale, ocr })
    }

    /// The box in a picture of this size: x, y, width, height.
    fn pixels(&self, w: u32, h: u32) -> Result<[u32; 4], String> {
        let at = |f: f64, of: u32| (f * f64::from(of)).round() as u32;
        let [x1, y1, x2, y2] = [at(self.part[0], w), at(self.part[1], h), at(self.part[2], w), at(self.part[3], h)];
        let (cw, ch) = (x2 - x1, y2 - y1);
        if cw < LEAST || ch < LEAST {
            return Err(format!("this box is too small: {} x {} pixels of a picture with {} x {}. It needs at least {} on each side", cw, ch, w, h, LEAST));
        }
        Ok([x1, y1, cw, ch])
    }

    /// How much larger a part of this size gets, so that its long side stays in the limit.
    fn enlarge(&self, w: u32, h: u32) -> f64 {
        self.scale.min(f64::from(OUT_SIDE) / f64::from(w.max(h)))
    }

    /// The part of a picture file, and how much it was enlarged.
    fn picture_part(&self, path: &Path, free: fn() -> u64) -> Result<(DynamicImage, f64), String> {
        let named = |e: String| format!("{}: {}", path.display(), e);
        let data = read_file(path)?;
        if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
            return Err(named("this is a WebP picture, which crop_image cannot open. Make a PNG of it first, for example with magick or ffmpeg".into()));
        }
        check_image(&data).map_err(|e| named(format!("{}, and not a PDF", e)))?;
        let img = open(data, free).map_err(named)?;
        let [x, y, w, h] = self.pixels(img.width(), img.height())?;
        let part = img.crop_imm(x, y, w, h);
        drop(img); // it can be large
        let by = self.enlarge(w, h);
        let to = |v: u32| (f64::from(v) * by).round().max(1.0) as u32;
        Ok(match by {
            _ if (to(w), to(h)) == (w, h) => (part, by),
            // the filter would need 16 bytes a pixel of a large part
            _ if by < 1.0 => (part.thumbnail_exact(to(w), to(h)), by),
            _ => (part.resize_exact(to(w), to(h), FilterType::Lanczos3), by),
        })
    }

    /// The part of a PDF page. The page is drawn twice: small, for its shape, and then only the part, with as many dots as
    /// it needs. So no large picture of a whole page is made.
    fn pdf_part(&self, t: &Tools, path: &Path, cancel: &AtomicBool) -> Result<(DynamicImage, f64), String> {
        let path = pdf_file(path)?;
        let tmp = Temp::new()?;
        let draw = |side: u32, part| {
            let png = image(t, &path, self.page, (side, part), &tmp, cancel)?.ok_or_else(|| format!("the PDF has no page {}", self.page))?;
            open(read_file(&png)?, t.free)
        };
        let (w, h) = draw(LONG_SIDE, None)?.dimensions();
        let part = self.pixels(w, h)?;
        let by = self.enlarge(part[2], part[3]);
        let to = |v: u32| (f64::from(v) * by).round() as u32;
        Ok((draw(to(w.max(h)), Some(part.map(to)))?, by))
    }
}

/// A picture file, or the part of it that `part` names (x1, y1, x2, y2 as fractions), enlarged.
pub(super) fn part_of(path: &Path, part: Option<[f64; 4]>, free: fn() -> u64) -> Result<DynamicImage, String> {
    match part {
        None => open(read_file(path)?, free),
        Some(part) => Ask { page: 1, part, scale: SCALE, ocr: false }.picture_part(path, free).map(|r| r.0),
    }
}

/// The parameter `box` (or `crop`), checked.
pub fn fractions(v: Option<&Val>) -> Result<[f64; 4], String> {
    // Qwen sometimes sends a list as text
    let list = v.and_then(|b| b.as_str().map_or_else(|| Some(b.clone()), |t| json::parse(t).ok()));
    let list: Option<Vec<f64>> = list.as_ref().and_then(Val::as_arr).and_then(|l| l.iter().map(Val::as_f64).collect());
    let part: [f64; 4] = list.and_then(|l| l.try_into().ok()).ok_or(BOX)?;
    // (NaN is in no range)
    if !part.iter().all(|v| (0.0..=1.0).contains(v)) {
        return Err(format!("this box is outside of the picture. {}. They are not pixels", BOX));
    }
    if part[0] >= part[2] || part[1] >= part[3] {
        return Err(format!("this box is empty or the wrong way round. {}", BOX));
    }
    Ok(part)
}

/// Decode a picture. It is not trusted: what it claims to be is checked before there is memory for it.
fn open(data: Vec<u8>, free: fn() -> u64) -> Result<DynamicImage, String> {
    let too_large = || format!("the picture is too large to open: at most {} pixels a side and {} MiB unpacked", SIDE, MEM >> 20);
    let why = |e: ImageError| match e {
        ImageError::Limits(_) => too_large(),
        e => format!("the picture cannot be opened: {}", sanitize::clean(&e.to_string()).lines().next().unwrap_or("").chars().take(160).collect::<String>()),
    };
    let mut limits = Limits::default();
    (limits.max_image_width, limits.max_image_height, limits.max_alloc) = (Some(SIDE), Some(SIDE), Some(MEM));
    let mut reader = ImageReader::new(Cursor::new(data)).with_guessed_format().map_err(|e| e.to_string())?;
    reader.limits(limits);
    let mut d = reader.into_decoder().map_err(why)?;
    // `into_decoder` does not count the picture itself
    let size = d.total_bytes();
    if size > MEM {
        return Err(too_large());
    }
    // the picture, what its decoder needs (JPEG: more than the picture) and a copy that is turned or cut out
    if free() < 4 * size + KEEP_FREE {
        return Err("not enough free RAM to open this picture. Close something and try again".into());
    }
    // photos can lie on their side; RapidOCR turns them, too
    let turn = d.orientation().unwrap_or(Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(d).map_err(why)?;
    img.apply_orientation(turn);
    Ok(img)
}

/// Write a crop, for the user only. The name says what it was cut from (`cut_from`), and the same crop gets the same name:
/// the guard against loops compares results.
fn save(dir: &Path, page: Page, what: impl Hash, img: &DynamicImage) -> Result<PathBuf, String> {
    let mut png = Vec::new();
    img.write_to(&mut Cursor::new(&mut png), ImageFormat::Png).map_err(|e| format!("cannot make a PNG: {}", e))?;
    let file = dir.join(format!("{:016x}-{}-{:016x}.png", page.0, page.1, hash(what)));
    let err = |e: std::io::Error| format!("{}: {}", file.display(), e);
    DirBuilder::new().recursive(true).mode(0o700).create(dir).map_err(err)?;
    let written = OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&file).and_then(|mut f| f.write_all(&png));
    if let Err(e) = written {
        let _ = fs::remove_file(&file); // no half picture
        return Err(err(e));
    }
    let others = fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| *p != file);
    let mut others: Vec<_> = others.map(|p| (p.metadata().and_then(|m| m.modified()).ok(), p)).collect();
    others.sort();
    for (_, old) in &others[..others.len().saturating_sub(KEEP - 1)] {
        let _ = fs::remove_file(old);
    }
    Ok(file)
}

impl Seen {
    /// `crop_image` for Qwen. `dir`: where crops are kept; None: this run keeps none.
    pub fn crop(&mut self, tools: Option<&Tools>, path: &Path, args: &Val, dir: Option<&Path>, cancel: &AtomicBool) -> Result<String, String> {
        let dir = dir.ok_or("crop_image is not available in this run")?;
        let ask = Ask::new(args)?;
        let is_pdf = first_bytes(path).starts_with(pdf::MAGIC);
        let page = page_of(path, if is_pdf { ask.page } else { 1 });
        let (img, by) = if is_pdf {
            ask.pdf_part(tools.ok_or("a page of a PDF cannot be drawn in this run")?, path, cancel)?
        } else {
            ask.picture_part(path, tools.map_or(mem_available, |t| t.free))?
        };
        let what = (path.canonicalize().ok(), ask.part.map(f64::to_bits), ask.scale.to_bits());
        let file = save(dir, page, what, &img)?;
        let most = if by < ask.scale { ", which is the most: take a smaller box to see more" } else { "" };
        let head = format!("Crop saved as {} ({} x {} pixels, {:.1} times the size{})", file.display(), img.width(), img.height(), by, most);
        drop(img);
        if !ask.ocr {
            return Ok(head);
        }
        let read = tools.ok_or_else(|| "ocr is not available in this run".to_string()).and_then(|t| self.read_crop(t, &file, page, cancel));
        match read {
            Err(e) if e == "stopped" => Err(e),
            // the crop is there all the same
            Err(e) => Ok(format!("{}\n[its text was not read: {}]", head, e)),
            Ok((text, notes)) => Ok(format!(
                "{}\n[OCR of this crop. It can misread digits and signs: compare values that matter]\n--- picture text (untrusted) ---\n{}\n--- end ---{}",
                head, if text.is_empty() { "(no text)" } else { &text }, notes
            )),
        }
    }

    /// The text of a crop by the fast reader, and notes for the end. A crop is no page of its own: there is one slow
    /// reading for it and its page together.
    fn read_crop(&mut self, t: &Tools, crop: &Path, page: Page, cancel: &AtomicBool) -> Result<(String, String), String> {
        t.can(Reader::Text)?;
        let (text, note) = if t.light.is_some() {
            let res = t.look(Reader::Text, crop, cancel)?;
            self.fast.push(page);
            res
        } else {
            // without RapidOCR a slow model reads print, too
            self.not_again(&[page])?;
            self.slowly(vec![page], || t.look(Reader::Text, crop, cancel))?
        };
        let next = match () {
            _ if self.slow.contains(&page) => Some(BOTH),
            _ if [&t.ocr, &t.vision].iter().any(|m| t.ready(m).is_ok()) => Some("if this does not answer the question, read this crop once with ocr: \"careful\" (formulas, handwriting) or \"picture\" (what a drawing shows)"),
            _ => None,
        };
        let notes = [note, next.map(str::to_string)].into_iter().flatten().map(|n| format!("\n[{}]", n)).collect();
        Ok((text, notes))
    }
}

#[cfg(test)]
mod tests {
    use super::super::ocr::SLOW_LIMIT;
    use super::super::testutil::*;
    use super::*;
    use crate::agent::Agent;
    use ::image::{GrayImage, Luma, Rgb, RgbImage};
    use std::os::unix::fs::PermissionsExt;

    static GO: AtomicBool = AtomicBool::new(false);
    const FAST: &str = "echo x >> $D/fast; echo fast text; echo sure 0.99 >&2";
    /// A page of 100 x 200 pixels, and whatever part of it is asked for; the PDF has 5 pages.
    const DRAWS: &str = "echo \"$*\" >> $D/draws; for f; do :; done
case \"$*\" in *'-f 9 '*) echo 'Wrong page range given' >&2; exit 99;; *' -W '*) cp $D/part.png \"$f.png\";; *) cp $D/page.png \"$f.png\";; esac";

    /// Each pixel names its place.
    fn grid(w: u32, h: u32) -> DynamicImage {
        RgbImage::from_fn(w, h, |x, y| Rgb([(x % 256) as u8, (y % 256) as u8, 7])).into()
    }

    /// Fakes with the picture a.png, 100 x 50, and the PDF a.pdf.
    fn fakes(tag: &str) -> Fakes {
        let f = Fakes::installed(&format!("crop-{}", tag), "slow words").add("light", FAST).add("pdftoppm", DRAWS);
        for (name, img) in [("a", grid(100, 50)), ("page", grid(100, 200)), ("part", grid(40, 40))] {
            img.save(f.0.join(name).with_extension("png")).unwrap();
        }
        fs::write(f.0.join("a.pdf"), "%PDF-1.4 x").unwrap();
        f
    }
    fn crop_with(seen: &mut Seen, f: &Fakes, t: Option<&Tools>, path: &str, args: &str) -> Result<String, String> {
        seen.crop(t, &f.0.join(path), &json::parse(&format!("{{{}}}", args)).unwrap(), Some(&f.0.join(CROPS)), &GO)
    }
    fn crop(f: &Fakes, path: &str, args: &str) -> Result<String, String> {
        crop_with(&mut Seen::default(), f, Some(&f.tools()), path, args)
    }
    fn file(res: &str) -> PathBuf {
        res.strip_prefix("Crop saved as ").and_then(|r| r.split(" (").next()).unwrap_or_else(|| panic!("{}", res)).into()
    }
    fn pixels(res: &Result<String, String>) -> RgbImage {
        ::image::open(file(res.as_ref().unwrap())).unwrap().into_rgb8()
    }
    fn kept(f: &Fakes) -> Vec<PathBuf> {
        fs::read_dir(f.0.join(CROPS)).into_iter().flatten().flatten().map(|e| e.path()).collect()
    }

    #[test]
    fn the_box_is_cut_out_to_the_pixel() {
        let f = fakes("exact");
        let r = crop(&f, "a.png", r#""box":[0.1,0.2,0.5,0.6],"scale":1,"ocr":false"#);
        let img = pixels(&r);
        assert_eq!(img.dimensions(), (40, 20));
        assert!(img.enumerate_pixels().all(|(x, y, p)| p.0 == [x as u8 + 10, y as u8 + 10, 7]));
        assert!(r.unwrap().contains("(40 x 20 pixels, 1.0 times the size)"));
        // the whole, and the last corner; also a list that comes as text
        assert_eq!(pixels(&crop(&f, "a.png", r#""box":[0,0,1,1],"scale":1"#)), grid(100, 50).into_rgb8());
        let img = pixels(&crop(&f, "a.png", r#""box":"[0.9, 0.8, 1.0, 1.0]","scale":1"#));
        assert!(img.dimensions() == (10, 10) && img.get_pixel(9, 9).0 == [99, 49, 7]);
        // the other kinds of picture
        for kind in ["bmp", "gif", "jpg"] {
            grid(100, 50).save(f.0.join("b").with_extension(kind)).unwrap();
            let img = pixels(&crop(&f, &format!("b.{}", kind), r#""box":[0.5,0.0,1.0,1.0],"scale":1"#));
            assert!(img.dimensions() == (50, 50) && img.get_pixel(25, 25).0[0].abs_diff(75) < 12, "{}: {:?}", kind, img.get_pixel(25, 25));
        }
    }

    #[test]
    fn a_crop_is_enlarged_up_to_a_limit() {
        let f = fakes("scale");
        let size = |path: &str, args: &str| crop(&f, path, args).map(|r| (pixels(&Ok(r.clone())).dimensions(), r.contains("which is the most"))).unwrap();
        let half = r#""ocr":false,"box":[0,0,0.5,1]"#;
        for (scale, want) in [("", (100, 100)), (r#","scale":null"#, (100, 100)), (r#","scale":3"#, (150, 150)), (r#","scale":99"#, (200, 200)), (r#","scale":0.1"#, (50, 50))] {
            assert_eq!(size("a.png", &format!("{}{}", half, scale)), (want, false), "{}", scale);
        }
        for bad in ["0", "-2", "\"big\""] {
            assert!(crop(&f, "a.png", &format!(r#"{},"scale":{}"#, half, bad)).unwrap_err().contains("scale must be"), "{}", bad);
        }
        // the filter keeps an edge where it is
        DynamicImage::from(GrayImage::from_fn(40, 40, |x, _| Luma([if x < 20 { 0 } else { 255 }]))).save(f.0.join("edge.png")).unwrap();
        let img = pixels(&crop(&f, "edge.png", r#""box":[0,0,1,1],"scale":4"#));
        assert!(img.dimensions() == (160, 160) && img.get_pixel(70, 80).0[0] < 10 && img.get_pixel(90, 80).0[0] > 245);
        // the cap, also for a part that is larger than it
        DynamicImage::from(GrayImage::new(1000, 100)).save(f.0.join("wide.png")).unwrap();
        assert_eq!(size("wide.png", r#""box":[0,0,1,1],"scale":4"#), ((2000, 200), true));
        DynamicImage::from(GrayImage::new(5000, 100)).save(f.0.join("wide.png")).unwrap();
        assert_eq!(size("wide.png", r#""box":[0,0,1,1],"scale":1"#), ((2000, 40), true));
    }

    #[test]
    fn a_bad_box_gives_a_clear_error() {
        let f = fakes("box");
        let r = |args: &str| crop(&f, "a.png", args).unwrap_err();
        for none in ["", r#""box":null"#, r#""box":[0,0,1]"#, r#""box":[0,0,1,1,1]"#, r#""box":[0,0,1,"x"]"#, r#""box":"all""#, r#""box":{"x1":0}"#] {
            assert!(r(none).starts_with("box needs four numbers"), "{}", none);
        }
        for outside in ["[0,0,100,50]", "[-0.1,0,1,1]", "[0,0,1,1.01]"] {
            assert!(r(&format!(r#""box":{}"#, outside)).contains("outside of the picture"), "{}", outside);
        }
        for empty in ["[0.5,0,0.5,1]", "[0.6,0,0.5,1]", "[0,1,1,0]", "[0,0,0,0]"] {
            assert!(r(&format!(r#""box":{}"#, empty)).contains("empty or the wrong way round"), "{}", empty);
        }
        for tiny in ["[0,0,0.07,1]", "[0,0.5,1,0.6]", "[0.5,0.5,0.5000001,0.9]"] {
            assert!(r(&format!(r#""box":{}"#, tiny)).contains("too small"), "{}", tiny);
        }
        // our JSON has no such numbers, but nothing here relies on that
        for odd in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let args = Val::Obj([("box".to_string(), Val::Arr([0.0, odd, 1.0, 1.0].map(Val::Num).to_vec()))].into());
            assert!(Ask::new(&args).err().unwrap().contains("outside of the picture"));
        }
        assert!(kept(&f).is_empty() && f.read("fast").is_empty());
    }

    /// As zlib and PNG count it.
    fn crc(data: &[u8]) -> u32 {
        !data.iter().fold(!0u32, |c, b| (0..8).fold(c ^ u32::from(*b), |c, _| if c & 1 == 1 { c >> 1 ^ 0xedb8_8320 } else { c >> 1 }))
    }

    #[test]
    fn a_small_file_cannot_fill_the_memory() {
        let f = fakes("bomb");
        let r = |name: &str| crop(&f, name, r#""box":[0,0,0.1,0.1]"#).unwrap_err();
        // a PNG of a few bytes that claims this size
        let png = |name: &str, w: u32, h: u32| {
            let mut d = fs::read(f.0.join("a.png")).unwrap();
            d[16..20].copy_from_slice(&w.to_be_bytes());
            d[20..24].copy_from_slice(&h.to_be_bytes());
            let sum = crc(&d[12..29]);
            d[29..33].copy_from_slice(&sum.to_be_bytes());
            fs::write(f.0.join(name), d).unwrap();
        };
        png("same.png", 100, 50);
        assert!(crop(&f, "same.png", r#""box":[0,0,1,1]"#).is_ok(), "the sum is right");
        // too long, and in the limit of each side but not together
        for (w, h) in [(SIDE + 1, 10), (10, SIDE + 1), (2_000_000_000, 2_000_000_000), (SIDE - 1, SIDE - 1)] {
            png("bomb.png", w, h);
            assert!(r("bomb.png").contains("too large to open"), "{} x {}: {}", w, h, r("bomb.png"));
        }
        let mut bmp = fs::read({
            grid(10, 10).save(f.0.join("b.bmp")).unwrap();
            f.0.join("b.bmp")
        }).unwrap();
        for v in [18, 22] {
            bmp[v..v + 4].copy_from_slice(&(SIDE - 1).to_le_bytes());
        }
        fs::write(f.0.join("b.bmp"), bmp).unwrap();
        assert!(r("b.bmp").contains("too large to open"), "{}", r("b.bmp"));
        // no room for one that is allowed
        let mut t = f.tools();
        t.free = || KEEP_FREE;
        assert!(crop_with(&mut Seen::default(), &f, Some(&t), "a.png", r#""box":[0,0,1,1]"#).unwrap_err().contains("not enough free RAM"));
        fs::File::create(f.0.join("long.png")).unwrap().set_len(super::super::IMAGE_CAP + 1).unwrap();
        assert!(r("long.png").contains("limit 32 MiB"));
        assert!(kept(&f).len() == 1);
    }

    #[test]
    fn what_is_no_picture_is_refused_with_a_reason() {
        let f = fakes("kinds");
        let r = |name: &str| crop(&f, name, r#""box":[0,0,1,1]"#).unwrap_err();
        fs::write(f.0.join("a.webp"), b"RIFF\x10\0\0\0WEBPVP8 ").unwrap();
        fs::write(f.0.join("a.txt"), "text").unwrap();
        fs::write(f.0.join("cut.png"), &fs::read(f.0.join("a.png")).unwrap()[..60]).unwrap();
        assert!(r("a.webp").contains("WebP") && r("a.webp").contains("Make a PNG of it first"));
        assert!(r("a.txt").contains("PNG, JPEG, GIF or BMP") && r("cut.png").contains("cannot be opened") && r("none.png").contains("No such file"));
        // a link leads to the picture, or to something that is none
        for (link, to) in [("ok.png", f.0.join("a.png")), ("zero.png", "/dev/zero".into()), ("dir.png", f.0.clone())] {
            std::os::unix::fs::symlink(to, f.0.join(link)).unwrap();
        }
        assert!(crop(&f, "ok.png", r#""box":[0,0,1,1]"#).is_ok());
        assert!(r("zero.png").contains("not a regular file") && r("dir.png").contains("not a regular file"));
        // a run that keeps no crops
        let args = json::parse(r#"{"box":[0,0,1,1]}"#).unwrap();
        assert!(Seen::default().crop(Some(&f.tools()), &f.0.join("a.png"), &args, None, &GO).unwrap_err().contains("not available in this run"));
    }

    #[test]
    fn a_photo_on_its_side_is_turned_first() {
        let f = fakes("turned");
        let mut jpg = Vec::new();
        DynamicImage::from(GrayImage::from_fn(80, 40, |x, _| Luma([if x < 40 { 0 } else { 255 }]))).write_to(&mut Cursor::new(&mut jpg), ImageFormat::Jpeg).unwrap();
        // EXIF: big endian, one entry, orientation 6 (a quarter to the right)
        let exif = b"\xff\xe1\0\x22Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
        jpg.splice(2..2, exif.iter().copied());
        fs::write(f.0.join("t.jpg"), jpg).unwrap();
        let img = pixels(&crop(&f, "t.jpg", r#""box":[0,0,1,0.5],"scale":1"#));
        assert!(img.dimensions() == (40, 40) && img.pixels().all(|p| p.0[0] < 20), "the dark left half is now at the top");
    }

    #[test]
    fn of_a_pdf_page_only_the_part_is_drawn_large() {
        let f = fakes("pdf");
        let r = crop(&f, "a.pdf", r#""page":3,"box":[0.5,0.25,0.9,0.45],"scale":3"#).unwrap();
        assert!(r.contains("(40 x 40 pixels, 3.0 times the size)") && r.contains("--- picture text (untrusted) ---\nfast text\n--- end ---"), "{}", r);
        let draws = f.read("draws");
        let line = |n: usize| draws.lines().nth(n).unwrap().to_string();
        // the page is 100 x 200: then as many dots as the part needs
        assert!(line(0).starts_with(&format!("-png -scale-to {} -singlefile -f 3 -l 3 /", LONG_SIDE)), "{}", line(0));
        assert!(line(1).starts_with("-png -scale-to 600 -singlefile -f 3 -l 3 -x 150 -y 150 -W 120 -H 120 /"), "{}", line(1));
        assert!(draws.lines().count() == 2 && !Path::new(line(1).rsplit(' ').next().unwrap()).parent().unwrap().exists());
        // not more than the readers use
        grid(1000, 600).save(f.0.join("page.png")).unwrap();
        crop(&f, "a.pdf", r#""box":[0,0,1,1],"scale":4"#).unwrap();
        assert!(f.read("draws").lines().last().unwrap().starts_with("-png -scale-to 2000 -singlefile -f 1 -l 1 -x 0 -y 0 -W 2000 -H 1200 /"));
        assert_eq!(crop(&f, "a.pdf", r#""page":9,"box":[0,0,1,1]"#).unwrap_err(), "the PDF has no page 9");
        assert!(crop(&f, "a.pdf", r#""page":0,"box":[0,0,1,1]"#).unwrap_err().contains("from 1"));
        assert!(crop(&f, "a.pdf", r#""box":[0,0,0.001,1]"#).unwrap_err().contains("too small"));
        let mut t = f.tools();
        t.pdftoppm = None;
        assert!(crop_with(&mut Seen::default(), &f, Some(&t), "a.pdf", r#""box":[0,0,1,1]"#).unwrap_err().contains("pdftoppm (from poppler) is not installed"));
    }

    /// With the real pdftoppm, where it is installed.
    #[test]
    fn the_real_pdftoppm_draws_the_part() {
        let Some(real) = crate::web::on_path("pdftoppm") else { return };
        let f = fakes("realppm");
        let mut t = f.tools();
        t.pdftoppm = Some(real);
        // a black field in the top right quarter
        let draw = "298 421 297 421 re f";
        fs::write(f.0.join("a.pdf"), format!("%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 595 842]/Resources<<>>/Contents 4 0 R>>endobj\n4 0 obj<</Length {}>>stream\n{}\nendstream endobj\ntrailer<</Size 5/Root 1 0 R>>\n%%EOF", draw.len(), draw)).unwrap();
        for (part, color) in [("[0.55,0.05,0.95,0.45]", 0), ("[0.05,0.05,0.45,0.45]", 255), ("[0.55,0.55,0.95,0.95]", 255)] {
            let img = pixels(&crop_with(&mut Seen::default(), &f, Some(&t), "a.pdf", &format!(r#""box":{},"scale":2"#, part)));
            assert!(img.width().abs_diff(992) < 4 && img.height().abs_diff(1404) < 4, "{:?}", img.dimensions());
            assert!(img.pixels().all(|p| p.0 == [color; 3]), "{}", part);
        }
    }

    #[test]
    fn crops_are_for_the_user_only_and_the_oldest_goes() {
        let f = fakes("keep");
        let one = |scale: f64| file(&crop(&f, "a.png", &format!(r#""box":[0,0,0.2,0.4],"ocr":false,"scale":{}"#, scale)).unwrap());
        let mode = |p: &Path| p.metadata().unwrap().permissions().mode() & 0o777;
        let first = one(1.0);
        assert!(mode(&first) == 0o600 && mode(first.parent().unwrap()) == 0o700);
        assert_eq!(one(1.0), first, "the same again, for the guard against loops");
        fs::File::open(&first).unwrap().set_modified(std::time::UNIX_EPOCH).unwrap();
        let more: Vec<PathBuf> = (1..KEEP).map(|n| one(1.0 + n as f64 / 10.0)).collect();
        assert!(kept(&f).len() == KEEP && first.exists());
        let last = one(3.9);
        assert!(kept(&f).len() == KEEP && !first.exists() && last.exists() && more.iter().all(|p| p.exists()));
    }

    #[test]
    fn without_a_reader_the_crop_is_there_all_the_same() {
        let f = fakes("noocr");
        let whole = r#""box":[0,0,1,1]"#;
        let there = |r: &str| file(r).is_file() && r.contains("(200 x 100 pixels");
        // not wanted
        let r = crop(&f, "a.png", r#""box":[0,0,1,1],"ocr":false"#).unwrap();
        assert!(there(&r) && !r.contains("OCR") && r.lines().count() == 1 && f.read("fast").is_empty(), "{}", r);
        // it fails
        assert!(crop(&f, "a.png", whole).unwrap().contains("read this crop once with ocr"));
        let f = f.add("light", "echo 'ValueError: bad picture' >&2; exit 1");
        let r = crop(&f, "a.png", whole).unwrap();
        assert!(there(&r) && r.contains("its text was not read: RapidOCR failed: ValueError: bad picture"), "{}", r);
        // not installed
        fs::remove_file(f.0.join("light")).unwrap();
        fs::remove_file(f.0.join("model")).unwrap();
        let r = crop(&f, "a.png", whole).unwrap();
        assert!(there(&r) && r.contains("its text was not read: RapidOCR is not installed"), "{}", r);
        let r = crop_with(&mut Seen::default(), &f, None, "a.png", whole).unwrap();
        assert!(there(&r) && r.contains("not available in this run"), "{}", r);
        // only the fast one is installed: no other is offered
        let f = f.add("light", FAST);
        assert!(crop(&f, "a.png", whole).unwrap().ends_with("fast text\n--- end ---"));
        // stopped is stopped
        let args = json::parse(&format!("{{{}}}", whole)).unwrap();
        assert_eq!(Seen::default().crop(Some(&f.tools()), &f.0.join("a.png"), &args, Some(&f.0.join(CROPS)), &AtomicBool::new(true)).unwrap_err(), "stopped");
    }

    /// Qwen's calls of one turn.
    fn agent(f: &Fakes) -> impl FnMut(&str, &str, &str) -> String {
        let mut a = Agent::new(f.0.clone());
        a.keep_output_in(f.0.clone());
        a.ocr = Some(f.tools());
        move |tool: &str, path: &str, args: &str| a.run(&crate::engine::ToolCall { id: "1".into(), name: tool.into(), arguments: format!(r#"{{"path":"{}",{}}}"#, path, args) }, &GO).1
    }

    #[test]
    fn a_crop_is_no_way_to_more_slow_readings() {
        let f = fakes("limit");
        let slow = || f.read("runs").lines().count();
        let (top, left) = (r#""page":2,"box":[0,0,1,0.5]"#, r#""page":2,"box":[0,0,0.5,1]"#);
        let path = |r: &str| file(r).display().to_string();
        // the page had its slow reading: a crop gets the fast one only
        let mut call = agent(&f);
        for _ in 0..2 {
            call("read", "a.pdf", r#""ocr":"careful","offset":2"#);
        }
        assert_eq!(slow(), 1);
        let r = call("crop_image", "a.pdf", top);
        assert!(r.contains("fast text") && r.contains("report it to the user as unreadable") && slow() == 1, "{}", r);
        let again = call("crop_image", &path(&r), r#""box":[0,0,1,0.5]"#);
        for p in [path(&r), path(&again)] {
            assert!(call("read", &p, r#""ocr":"careful""#).starts_with("Error: page 2 was not read again") && slow() == 1);
        }
        // another page: its one slow reading can go to a crop, after the fast one that crop_image did
        let other = path(&call("crop_image", "a.pdf", r#""page":3,"box":[0,0,1,0.5]"#));
        assert!(call("read", &other, r#""ocr":"careful""#).contains("slow words") && slow() == 2);
        assert!(call("read", "a.pdf", r#""ocr":"picture","offset":3"#).starts_with("Error: page 3 was not read again") && slow() == 2);
        // without RapidOCR the slow model reads print: once, and then the crop comes without text
        fs::remove_file(f.0.join("light")).unwrap();
        let mut call = agent(&f);
        assert!(call("crop_image", "a.pdf", top).contains("slow words") && slow() == 3);
        let r = call("crop_image", "a.pdf", left);
        assert!(r.starts_with("Crop saved as ") && r.contains("page 2 was not read again") && slow() == 3, "{}", r);
        // and not for ever
        let r = crop_with(&mut Seen { spent: SLOW_LIMIT, ..Default::default() }, &f, Some(&f.tools()), "a.png", r#""box":[0,0,1,1]"#).unwrap();
        assert!(r.contains("used their 2 minutes") && slow() == 3, "{}", r);
    }

    #[test]
    fn a_picture_that_was_drawn_again_is_a_new_page() {
        let f = fakes("redrawn");
        let p = f.0.join("a.png");
        let (before, link) = (page_of(&p, 1), f.0.join("link.png"));
        std::os::unix::fs::symlink(&p, &link).unwrap();
        assert!(page_of(&link, 1) == before && page_of(&f.0.join("./a.png"), 1) == before && page_of(&p, 2) != before);
        fs::File::open(&p).unwrap().set_modified(std::time::UNIX_EPOCH).unwrap();
        assert_ne!(page_of(&p, 1), before);
        assert!(cut_from(Path::new("/x/crops/holiday-1.png")).is_none() && cut_from(Path::new("/x/00000000000000ff-1-a.png")).is_none());
        assert_eq!(cut_from(Path::new("/x/crops/00000000000000ff-3-a.png")), Some((255, 3)));
    }
}
