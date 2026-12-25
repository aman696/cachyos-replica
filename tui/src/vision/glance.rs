//! Two pictures of the same window compared: did an action show an effect, and is a text still where it was read? The
//! pictures stay in memory and nobody reads them; all that comes out is how much changed, and where.

use ::image::imageops::{thumbnail, FilterType};
use ::image::{DynamicImage, GrayImage, RgbImage};

/// Long side of the pictures that are compared for an effect: a check box of 16 pixels is still 4 wide.
const SIDE: u32 = 480;
/// A pixel changed if it is lighter or darker by more than this, of 255.
const STEP: u8 = 10;
/// Fewer changed pixels are a blinking cursor.
const LEAST: usize = 12;

/// A small grey picture.
#[derive(Clone, Debug, PartialEq)]
pub struct Glance(GrayImage);

/// How much of a window changed, from 0 to 1, and which part.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub share: f64,
    pub place: String,
}

impl std::fmt::Display for Change {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let percent = (self.share * 100.0).round();
        if percent < 1.0 { write!(f, "changed <1% ({})", self.place) } else { write!(f, "changed {}% ({})", percent, self.place) }
    }
}

impl Glance {
    /// From `grim -t ppm`: "P6", width, height, 255, then the pixels.
    pub(super) fn from_ppm(data: &[u8]) -> Option<Glance> {
        let mut at = 0;
        let mut word = || {
            let start = at + data[at..].iter().take(100).position(|b| !b.is_ascii_whitespace())?;
            let end = start + data[start..].iter().take(20).position(u8::is_ascii_whitespace)?;
            at = end;
            std::str::from_utf8(&data[start..end]).ok()
        };
        if word()? != "P6" {
            return None;
        }
        let (w, h) = (word()?.parse().ok()?, word()?.parse().ok()?);
        if word()? != "255" {
            return None;
        }
        let size = usize::try_from(u64::from(w) * u64::from(h)).ok()?.checked_mul(3)?;
        // (`from_raw` takes a picture without pixels)
        let img = RgbImage::from_raw(w, h, data.get(at + 1..)?.get(..size)?.to_vec()).filter(|_| w > 0 && h > 0)?;
        let by = (f64::from(SIDE) / f64::from(w.max(h))).min(1.0);
        let to = |v: u32| ((f64::from(v) * by).round() as u32).max(1);
        Some(Glance(DynamicImage::from(thumbnail(&img, to(w), to(h))).into_luma8()))
    }

    /// None: nothing that can be seen. Pictures of another size have changed as a whole.
    pub fn change(&self, now: &Glance) -> Option<Change> {
        let (w, h) = self.0.dimensions();
        if now.0.dimensions() != (w, h) {
            return Some(Change { share: 1.0, place: "the window has another size".into() });
        }
        let places = self.0.enumerate_pixels().zip(now.0.pixels()).filter(|((_, _, a), b)| a.0[0].abs_diff(b.0[0]) > STEP).map(|((x, y, _), _)| (x, y));
        let (mut n, mut sum, mut from, mut to) = (0, (0u64, 0u64), (w, h), (0, 0));
        for (x, y) in places {
            n += 1;
            sum = (sum.0 + u64::from(x), sum.1 + u64::from(y));
            (from, to) = ((from.0.min(x), from.1.min(y)), (to.0.max(x), to.1.max(y)));
        }
        if n < LEAST {
            return None;
        }
        let wide = |from: u32, to: u32, of: u32| (to - from) * 3 > of * 2;
        let third = |sum: u64, of: u32| (sum * 3 / (n as u64 * u64::from(of))).min(2) as usize;
        let place = match (["top", "center", "bottom"][third(sum.1, h)], ["left", "center", "right"][third(sum.0, w)]) {
            _ if wide(from.0, to.0, w) && wide(from.1, to.1, h) => "all over".to_string(),
            ("center", "center") => "center".into(),
            (y, x) => format!("{}-{}", y, x),
        };
        Some(Change { share: n as f64 / (f64::from(w) * f64::from(h)), place })
    }
}

/// A piece of text in a picture: left, top, right, bottom in its pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub place: [f64; 4],
    pub text: String,
}

/// More of the picture than this is something else by now.
const OTHER: f64 = 0.25;
/// Pixels around a text that belong to it: the edge of its button.
const AROUND: f64 = 6.0;

/// Does `now` still show this piece as `before` did, in a window that looks much the same?
pub(super) fn still_there(before: &GrayImage, now: &GrayImage, piece: &Piece) -> bool {
    if before.dimensions() != now.dimensions() {
        return false;
    }
    let [x1, y1, x2, y2] = piece.place;
    let near = |x: u32, y: u32| (x1 - AROUND..=x2 + AROUND).contains(&f64::from(x)) && (y1 - AROUND..=y2 + AROUND).contains(&f64::from(y));
    let (mut other, mut here) = (0u64, 0u64);
    for ((x, y, a), b) in before.enumerate_pixels().zip(now.pixels()) {
        if a.0[0].abs_diff(b.0[0]) > STEP {
            other += 1;
            here += u64::from(near(x, y));
        }
    }
    // a button that is lit up under the pointer has the same letters, but nobody can tell that from another text
    here == 0 && (other as f64) < OTHER * f64::from(before.width()) * f64::from(before.height())
}

/// Make a picture smaller, so that its long side is at most `side`.
pub(super) fn at_most(img: DynamicImage, side: u32) -> DynamicImage {
    if img.width().max(img.height()) <= side { img } else { img.resize(side, side, FilterType::Triangle) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A grey window of 960 x 600 with white rectangles: x, y, width, height.
    fn shot(rects: &[[u32; 4]]) -> Glance {
        let mut data = b"P6\n960 600\n255\n".to_vec();
        for y in 0..600 {
            for x in 0..960 {
                let lit = rects.iter().any(|r| (r[0]..r[0] + r[2]).contains(&x) && (r[1]..r[1] + r[3]).contains(&y));
                data.extend([if lit { 255 } else { 60 }; 3]);
            }
        }
        Glance::from_ppm(&data).unwrap()
    }

    #[test]
    fn a_change_is_found_with_its_place() {
        let empty = shot(&[]);
        assert_eq!(empty.0.dimensions(), (480, 300));
        assert_eq!(empty.change(&shot(&[])), None);
        // a cursor that blinks is no effect, a check box is one
        assert_eq!(empty.change(&shot(&[[100, 100, 1, 16]])), None);
        assert_eq!(empty.change(&shot(&[[10, 10, 16, 16]])).unwrap().to_string(), "changed <1% (top-left)");
        for (rect, want) in [
            ([720, 240, 192, 120], "changed 4% (center-right)"),
            ([400, 250, 160, 100], "changed 3% (center)"),
            ([400, 550, 160, 40], "changed 1% (bottom-center)"),
            ([0, 0, 960, 600], "changed 100% (all over)"),
        ] {
            assert_eq!(empty.change(&shot(&[rect])).unwrap().to_string(), want);
        }
        let small = Glance(GrayImage::new(10, 10));
        assert!(empty.change(&small).unwrap().place.contains("another size"));
    }

    #[test]
    fn what_is_no_picture_is_refused() {
        for bad in [&b""[..], b"P6", b"P6 2 2 255", b"P6 2 2 255\n12345678901", b"P5 1 1 255\n123", b"P6 0 0 255\n", b"P6 99999999 99999999 255\nx", b"P6 1 1 65535\n123456", b"\x89PNG\r\n\x1a\n"] {
            assert_eq!(Glance::from_ppm(bad), None, "{:?}", bad);
        }
        assert!(Glance::from_ppm(b"P6 1 1 255\n123").is_some());
    }

    #[test]
    fn a_piece_is_still_there_only_if_its_place_looks_the_same() {
        let img = |dots: &[(u32, u32, u32)]| GrayImage::from_fn(200, 100, |x, y| ::image::Luma([if dots.iter().any(|d| x >= d.0 && x < d.0 + d.2 && y >= d.1 && y < d.1 + d.2) { 200 } else { 0 }]));
        let piece = Piece { place: [50.0, 40.0, 90.0, 55.0], text: "OK".into() };
        let before = img(&[(60, 45, 5)]);
        assert!(still_there(&before, &before, &piece));
        assert!(still_there(&before, &img(&[(60, 45, 5), (150, 10, 8)]), &piece), "something else changed far away");
        assert!(!still_there(&before, &img(&[(61, 45, 5)]), &piece), "moved by one pixel");
        assert!(!still_there(&before, &img(&[(60, 45, 5), (95, 40, 1)]), &piece), "the edge of its button");
        assert!(!still_there(&before, &img(&[(60, 45, 5), (100, 0, 100)]), &piece), "a dialog beside it");
        assert!(!still_there(&before, &GrayImage::new(199, 100), &piece));
    }
}
