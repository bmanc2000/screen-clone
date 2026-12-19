//! The mouse cursor as its own image.
//!
//! M1 records the cursor *position* from the OS and pairs it with a built-in arrow, because reading
//! the real cursor bitmap (`GetCursorInfo` + `GetIconInfo` + DIB conversion, with monochrome and
//! animated cursors) needs a sizeable block of unsafe Win32. See `docs/PLAN.md` for the follow-up.

use image::{Rgba, RgbaImage, imageops};

use crate::geometry::{PxPoint, PxRect};

/// A cursor image and the pixel inside it that sits at the pointer position.
#[derive(Debug, Clone, PartialEq)]
pub struct CursorImage {
    pub image: RgbaImage,
    /// Offset of the hotspot from the image's top-left corner.
    pub hotspot: (u32, u32),
}

const ARROW_W: u32 = 12;
const ARROW_H: u32 = 19;
const ARROW: [&str; ARROW_H as usize] = [
    "B...........",
    "BB..........",
    "BWB.........",
    "BWWB........",
    "BWWWB.......",
    "BWWWWB......",
    "BWWWWWB.....",
    "BWWWWWWB....",
    "BWWWWWWWB...",
    "BWWWWWWWWB..",
    "BWWWWWWWWWB.",
    "BWWWWWWBBBBB",
    "BWWWBWWB....",
    "BWWBBWWB....",
    "BWB..BWWB...",
    "BB...BWWB...",
    "B.....BWWB..",
    "......BWWB..",
    ".......BB...",
];

/// The standard arrow at a DPI scale (1.0 = 12×19 px), hotspot at its tip.
pub fn arrow(scale: f32) -> CursorImage {
    let (w, h) = (ARROW_W, ARROW_H);
    let mut img = RgbaImage::new(w, h);
    for (y, row) in (0..h).zip(ARROW) {
        for (x, c) in (0..w).zip(row.bytes()) {
            let px = match c {
                b'B' => Rgba([0, 0, 0, 255]),
                b'W' => Rgba([255, 255, 255, 255]),
                _ => Rgba([0, 0, 0, 0]),
            };
            img.put_pixel(x, y, px);
        }
    }
    let scale = scale.clamp(1.0, 4.0);
    if scale > 1.0 {
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss
        )]
        let (sw, sh) = (
            (w as f32 * scale).round() as u32,
            (h as f32 * scale).round() as u32,
        );
        img = imageops::resize(&img, sw, sh, imageops::FilterType::Nearest);
    }
    CursorImage {
        image: img,
        hotspot: (0, 0),
    }
}

/// Draws `cursor` onto `image`, which shows the desktop region `region`, with the hotspot at the
/// virtual-desktop point `at`. Parts outside the image are clipped. Returns whether any of the
/// cursor landed inside.
pub fn composite(
    image: &mut RgbaImage,
    region: &PxRect,
    cursor: &CursorImage,
    at: PxPoint,
) -> bool {
    let left = i64::from(at.x) - i64::from(region.x) - i64::from(cursor.hotspot.0);
    let top = i64::from(at.y) - i64::from(region.y) - i64::from(cursor.hotspot.1);
    let cw = i64::from(cursor.image.width());
    let ch = i64::from(cursor.image.height());
    if left >= i64::from(image.width()) || top >= i64::from(image.height()) {
        return false;
    }
    if left + cw <= 0 || top + ch <= 0 {
        return false;
    }
    imageops::overlay(image, &cursor.image, left, top);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrow_has_tip_at_hotspot_and_scales() {
        let a = arrow(1.0);
        assert_eq!(a.image.dimensions(), (12, 19));
        assert_eq!(a.image.get_pixel(0, 0).0, [0, 0, 0, 255]);
        assert_eq!(a.image.get_pixel(11, 0).0[3], 0, "transparent background");
        assert_eq!(a.image.get_pixel(1, 2).0, [255, 255, 255, 255]);
        assert_eq!(arrow(2.0).image.dimensions(), (24, 38));
        assert_eq!(arrow(0.1).image.dimensions(), (12, 19), "never below 1x");
    }

    #[test]
    fn composite_places_hotspot_at_cursor() {
        let mut img = RgbaImage::from_pixel(40, 40, Rgba([10, 20, 30, 255]));
        let region = PxRect::new(100, 100, 40, 40);
        assert!(composite(
            &mut img,
            &region,
            &arrow(1.0),
            PxPoint::new(110, 105)
        ));
        assert_eq!(img.get_pixel(10, 5).0, [0, 0, 0, 255], "tip");
        assert_eq!(img.get_pixel(11, 7).0, [255, 255, 255, 255], "body");
        assert_eq!(
            img.get_pixel(21, 5).0,
            [10, 20, 30, 255],
            "transparent part"
        );
    }

    #[test]
    fn composite_clips_and_skips_outside() {
        let mut img = RgbaImage::from_pixel(10, 10, Rgba([1, 1, 1, 255]));
        let region = PxRect::new(0, 0, 10, 10);
        assert!(!composite(
            &mut img,
            &region,
            &arrow(1.0),
            PxPoint::new(50, 50)
        ));
        assert!(!composite(
            &mut img,
            &region,
            &arrow(1.0),
            PxPoint::new(-30, -30)
        ));
        assert!(img.pixels().all(|p| p.0 == [1, 1, 1, 255]));
        // Partly outside: the visible part is drawn.
        assert!(composite(
            &mut img,
            &region,
            &arrow(1.0),
            PxPoint::new(9, 9)
        ));
        assert_eq!(img.get_pixel(9, 9).0, [0, 0, 0, 255]);
    }
}
