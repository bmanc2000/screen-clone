//! Fonts and simple text layout: greedy word wrap, kerning, no complex shaping.
//!
//! Glyphs are turned into vector paths and filled by tiny-skia like every other shape, so text
//! anti-aliases the same way and needs no glyph cache.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use ab_glyph::{Font as _, FontArc, GlyphId, OutlineCurve};
use tiny_skia::{Path, PathBuilder};

/// Family names the bundled fallback answers to.
pub const BUNDLED_FAMILY: &str = "Ubuntu";

/// Font files for common Windows families: (lower-case family, regular file, bold file).
const SYSTEM_FONTS: &[(&str, &str, &str)] = &[
    ("segoe ui", "segoeui.ttf", "segoeuib.ttf"),
    ("arial", "arial.ttf", "arialbd.ttf"),
    ("calibri", "calibri.ttf", "calibrib.ttf"),
    ("consolas", "consola.ttf", "consolab.ttf"),
    ("courier new", "cour.ttf", "courbd.ttf"),
    ("georgia", "georgia.ttf", "georgiab.ttf"),
    ("tahoma", "tahoma.ttf", "tahomabd.ttf"),
    ("times new roman", "times.ttf", "timesbd.ttf"),
    ("verdana", "verdana.ttf", "verdanab.ttf"),
];

/// Resolves a style's font family to a font, falling back to a bundled font so text always
/// renders. Loaded fonts are cached; clones share the cache, and it is safe to use from any
/// thread.
#[derive(Clone)]
pub struct FontBook {
    fallback: FontArc,
    /// Where to look for font files, in order; empty uses only the bundled font (for
    /// reproducible tests).
    system_dirs: Vec<PathBuf>,
    cache: Arc<Mutex<FontCache>>,
}

/// Loaded fonts by (lower-case family, bold); `None` when the family has no font file.
type FontCache = HashMap<(String, bool), Option<FontArc>>;

impl std::fmt::Debug for FontBook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FontBook")
            .field("system_dirs", &self.system_dirs)
            .finish_non_exhaustive()
    }
}

impl FontBook {
    /// Only the bundled font, whatever family is asked for: identical output on every machine.
    ///
    /// # Panics
    /// Never: the bundled font is a valid TrueType file.
    pub fn bundled() -> Self {
        Self {
            fallback: FontArc::try_from_slice(epaint_default_fonts::UBUNTU_LIGHT)
                .expect("the bundled font parses"),
            system_dirs: Vec::new(),
            cache: Arc::default(),
        }
    }

    /// Windows fonts from `%WINDIR%\Fonts` and the per-user `%LOCALAPPDATA%\Microsoft\Windows\Fonts`
    /// when the family is known, else the bundled font.
    pub fn system() -> Self {
        let mut dirs = Vec::new();
        if let Some(w) = std::env::var_os("WINDIR") {
            dirs.push(PathBuf::from(w).join("Fonts"));
        }
        if let Some(l) = std::env::var_os("LOCALAPPDATA") {
            dirs.push(
                PathBuf::from(l)
                    .join("Microsoft")
                    .join("Windows")
                    .join("Fonts"),
            );
        }
        Self {
            system_dirs: dirs,
            ..Self::bundled()
        }
    }

    /// The font file used for `family`/`bold` and a stable name for it, so a UI toolkit can
    /// load the very same font (the editor's inline text box does).
    pub fn font_file(&self, family: &str, bold: bool) -> (String, Vec<u8>) {
        let (font, real_bold) = self.resolve(family, bold);
        (
            self.name_of(&font, family, real_bold),
            font.font_data().to_vec(),
        )
    }

    /// The name [`font_file`](Self::font_file) gives, without copying the font.
    pub fn font_name(&self, family: &str, bold: bool) -> String {
        let (font, real_bold) = self.resolve(family, bold);
        self.name_of(&font, family, real_bold)
    }

    fn name_of(&self, font: &FontArc, family: &str, real_bold: bool) -> String {
        if std::ptr::eq(
            font.font_data().as_ptr(),
            self.fallback.font_data().as_ptr(),
        ) {
            "sc-bundled".to_owned()
        } else {
            format!(
                "sc-{}-{}",
                family.trim().to_lowercase(),
                if real_bold { "bold" } else { "regular" }
            )
        }
    }

    /// Loads `family` now, so the first render that needs it does not read the disk.
    pub fn preload(&self, family: &str) {
        let _ = self.resolve(family, false);
        let _ = self.resolve(family, true);
    }

    /// The font for `family` (case-insensitive) and weight, or `None` for the fallback.
    /// The second value is true when the font really is bold.
    fn resolve(&self, family: &str, bold: bool) -> (FontArc, bool) {
        if self.system_dirs.is_empty() {
            return (self.fallback.clone(), false);
        }
        let key = (family.trim().to_lowercase(), bold);
        let mut cache = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let font = cache
            .entry(key.clone())
            .or_insert_with(|| {
                let (_, regular, bold_file) =
                    SYSTEM_FONTS.iter().find(|(name, ..)| *name == key.0)?;
                let file = if bold { bold_file } else { regular };
                let bytes = self
                    .system_dirs
                    .iter()
                    .find_map(|d| std::fs::read(d.join(file)).ok())?;
                FontArc::try_from_vec(bytes).ok()
            })
            .clone();
        match font {
            Some(f) => (f, bold),
            None => (self.fallback.clone(), false),
        }
    }
}

/// One placed glyph: which font, which glyph, and its pen position on the baseline.
struct Placed {
    font: FontArc,
    id: GlyphId,
    x: f32,
}

/// Text laid out in lines.
pub struct Layout {
    lines: Vec<(Vec<Placed>, f32)>,
    font_size: f32,
    ascent: f32,
    line_height: f32,
    /// Whether glyphs need a thin stroke to look bold (no bold font file was found).
    fake_bold: bool,
}

impl Layout {
    /// Lays out `text` at `font_size` px, wrapping at `max_width` px (never below one glyph per
    /// line). Explicit newlines always break.
    pub fn new(
        fonts: &FontBook,
        family: &str,
        bold: bool,
        font_size: f32,
        text: &str,
        max_width: f32,
    ) -> Self {
        let (font, real_bold) = fonts.resolve(family, bold);
        let upem = font.units_per_em().unwrap_or(1000.0);
        let scale = font_size / upem;
        let ascent = font.ascent_unscaled() * scale;
        let line_height =
            (font.ascent_unscaled() - font.descent_unscaled() + font.line_gap_unscaled()) * scale;
        let pick = |c: char| -> (FontArc, GlyphId, f32) {
            let id = font.glyph_id(c);
            if id.0 != 0 || c.is_whitespace() {
                return (font.clone(), id, scale);
            }
            let fb = &fonts.fallback;
            let fb_scale = font_size / fb.units_per_em().unwrap_or(1000.0);
            (fb.clone(), fb.glyph_id(c), fb_scale)
        };

        let mut lines = Vec::new();
        for para in text.split('\n') {
            let mut line: Vec<Placed> = Vec::new();
            let mut pen = 0.0_f32;
            let mut prev: Option<(GlyphId, FontArc)> = None;
            // Index in `line` just after the last space, where a wrap may happen.
            let mut break_at: Option<(usize, f32)> = None;
            for c in para.chars().filter(|c| *c != '\r') {
                let (f, id, s) = pick(c);
                if let Some((p, pf)) = &prev
                    && same_font(pf, &f)
                {
                    pen += f.kern_unscaled(*p, id) * s;
                }
                let advance = f.h_advance_unscaled(id) * s;
                if pen + advance > max_width && !line.is_empty() && !c.is_whitespace() {
                    // Wrap: at the last space if there is one, else before this glyph.
                    let (cut, cut_x) = break_at.take().unwrap_or((line.len(), pen));
                    let rest: Vec<Placed> = line.split_off(cut);
                    let width = trimmed_width(&line, cut_x);
                    lines.push((std::mem::take(&mut line), width));
                    let shift = rest.first().map_or(0.0, |g| g.x);
                    line = rest
                        .into_iter()
                        .map(|g| Placed {
                            x: g.x - shift,
                            ..g
                        })
                        .collect();
                    pen -= shift;
                }
                line.push(Placed {
                    font: f.clone(),
                    id,
                    x: pen,
                });
                pen += advance;
                if c.is_whitespace() {
                    break_at = Some((line.len(), pen));
                }
                prev = Some((id, f));
            }
            let width = trimmed_width(&line, pen);
            lines.push((line, width));
        }
        Self {
            lines,
            font_size,
            ascent,
            line_height,
            fake_bold: bold && !real_bold,
        }
    }

    /// Width of the widest line and total height, in px.
    pub fn size(&self) -> (f32, f32) {
        let w = self.lines.iter().map(|(_, w)| *w).fold(0.0, f32::max);
        #[allow(clippy::cast_precision_loss)] // line counts are tiny
        let h = self.line_height * self.lines.len() as f32;
        (w, h)
    }

    pub fn fake_bold(&self) -> bool {
        self.fake_bold
    }

    /// All glyph outlines as one path, with the first line's top at `(left, top)`.
    pub fn path(&self, left: f32, top: f32) -> Option<Path> {
        let mut pb = PathBuilder::new();
        for (row, (glyphs, _)) in self.lines.iter().enumerate() {
            #[allow(clippy::cast_precision_loss)]
            let baseline = top + self.ascent + self.line_height * row as f32;
            for glyph in glyphs {
                let Some(outline) = glyph.font.outline(glyph.id) else {
                    continue;
                };
                let scale = self.font_size / glyph.font.units_per_em().unwrap_or(1000.0);
                let origin = left + glyph.x;
                let map = |pt: ab_glyph::Point| (origin + pt.x * scale, baseline - pt.y * scale);
                let mut last: Option<ab_glyph::Point> = None;
                for curve in &outline.curves {
                    let (from, to) = match curve {
                        OutlineCurve::Line(a, b)
                        | OutlineCurve::Quad(a, _, b)
                        | OutlineCurve::Cubic(a, _, _, b) => (*a, *b),
                    };
                    if last != Some(from) {
                        if last.is_some() {
                            pb.close();
                        }
                        let (mx, my) = map(from);
                        pb.move_to(mx, my);
                    }
                    match curve {
                        OutlineCurve::Line(_, end) => {
                            let (ex, ey) = map(*end);
                            pb.line_to(ex, ey);
                        }
                        OutlineCurve::Quad(_, ctrl, end) => {
                            let ((cx, cy), (ex, ey)) = (map(*ctrl), map(*end));
                            pb.quad_to(cx, cy, ex, ey);
                        }
                        OutlineCurve::Cubic(_, c1, c2, end) => {
                            let ((ax, ay), (bx, by), (ex, ey)) = (map(*c1), map(*c2), map(*end));
                            pb.cubic_to(ax, ay, bx, by, ex, ey);
                        }
                    }
                    last = Some(to);
                }
                if last.is_some() {
                    pb.close();
                }
            }
        }
        pb.finish()
    }
}

/// The width of a line ending at pen position `pen`, not counting trailing spaces.
fn trimmed_width(line: &[Placed], pen: f32) -> f32 {
    // Spaces have no outline; the last glyph with one ends the visible text.
    let trailing = line
        .iter()
        .rev()
        .take_while(|g| g.font.outline(g.id).is_none())
        .count();
    if trailing == 0 {
        pen
    } else if trailing == line.len() {
        0.0
    } else {
        line[line.len() - trailing].x
    }
}

/// Whether two handles share one font's data (kerning only applies within a font).
fn same_font(a: &FontArc, b: &FontArc) -> bool {
    std::ptr::eq(a.font_data().as_ptr(), b.font_data().as_ptr())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(text: &str, max_width: f32) -> Layout {
        Layout::new(&FontBook::bundled(), "Any", false, 20.0, text, max_width)
    }

    #[test]
    fn explicit_newlines_make_lines() {
        let l = layout("one\ntwo\nthree", 1000.0);
        assert_eq!(l.lines.len(), 3);
        let (_, h) = l.size();
        assert!((h - l.line_height * 3.0).abs() < 0.01);
    }

    #[test]
    fn long_text_wraps_at_spaces() {
        let one = layout("hello world again", 10_000.0);
        let (w, _) = one.size();
        let wrapped = layout("hello world again", w * 0.6);
        assert!(wrapped.lines.len() >= 2);
        assert!(wrapped.size().0 <= w * 0.6 + 0.01);
        // The first wrapped line ends at a word boundary: "hello" or "hello world".
        let first = wrapped.lines[0].0.len();
        assert!(first == 6 || first == 12, "{first}");
    }

    #[test]
    fn a_word_wider_than_the_box_breaks_between_letters() {
        let l = layout("abcdefghijklmnop", 30.0);
        assert!(l.lines.len() > 1);
        assert!(l.lines.iter().all(|(g, _)| !g.is_empty()));
    }

    #[test]
    fn empty_text_has_one_empty_line_and_no_path() {
        let l = layout("", 100.0);
        assert_eq!(l.size().0, 0.0);
        assert!(l.path(0.0, 0.0).is_none());
    }

    #[test]
    fn font_files_are_named_by_what_was_loaded() {
        let (name, bytes) = FontBook::bundled().font_file("Segoe UI", true);
        assert_eq!(name, "sc-bundled");
        assert_eq!(FontBook::bundled().font_name("Segoe UI", true), name);
        assert_eq!(bytes, epaint_default_fonts::UBUNTU_LIGHT);
    }

    #[test]
    fn unknown_family_uses_the_fallback() {
        let fonts = FontBook::system();
        let l = Layout::new(&fonts, "No Such Font", true, 20.0, "Hi", 100.0);
        assert!(l.fake_bold());
        assert!(l.path(0.0, 0.0).is_some());
    }
}
