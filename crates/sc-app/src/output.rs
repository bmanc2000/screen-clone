//! Where a finished capture goes: the clipboard and a PNG in the library folder.
//! (`.scln` files replace the PNG in milestone M3.)

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use sc_capture::RgbaImage;

/// The library folder, `Documents\Screen Clone`, created if missing.
pub fn library_dir() -> Result<PathBuf> {
    let docs = directories::UserDirs::new()
        .and_then(|d| d.document_dir().map(Path::to_path_buf))
        .context("finding the Documents folder")?;
    let dir = docs.join("Screen Clone");
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    Ok(dir)
}

/// `YYYY-MM-DD_HH-MM-SS`, the file stem for a capture taken at local time `t`.
pub fn file_stem(t: &jiff::civil::DateTime) -> String {
    t.strftime("%Y-%m-%d_%H-%M-%S").to_string()
}

/// The local wall-clock time of `t`, falling back to UTC if the time zone cannot be read.
pub fn local_time(t: std::time::SystemTime) -> jiff::civil::DateTime {
    let ts = jiff::Timestamp::try_from(t).unwrap_or_else(|_| jiff::Timestamp::now());
    let tz = jiff::tz::TimeZone::try_system().unwrap_or(jiff::tz::TimeZone::UTC);
    tz.to_datetime(ts)
}

/// `dir/stem.png`, or `dir/stem_2.png`, `_3`… when that name is taken.
pub fn unique_path(dir: &Path, stem: &str) -> PathBuf {
    let first = dir.join(format!("{stem}.png"));
    if !first.exists() {
        return first;
    }
    (2..=u32::MAX)
        .map(|n| dir.join(format!("{stem}_{n}.png")))
        .find(|p| !p.exists())
        .unwrap_or(first)
}

/// Writes `img` as a PNG into `dir`, named after `t`. The file appears atomically: it is written
/// under a temporary name in the same folder, then renamed.
pub fn save_png(img: &RgbaImage, dir: &Path, t: &jiff::civil::DateTime) -> Result<PathBuf> {
    let path = unique_path(dir, &file_stem(t));
    let tmp = path.with_extension("png.part");
    img.save_with_format(&tmp, image::ImageFormat::Png)
        .with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, &path).with_context(|| format!("renaming to {}", path.display()))?;
    Ok(path)
}

/// Puts `img` on the clipboard as a bitmap.
pub fn copy_to_clipboard(img: &RgbaImage) -> Result<()> {
    let mut cb = arboard::Clipboard::new().context("opening the clipboard")?;
    cb.set_image(arboard::ImageData {
        width: img.width() as usize,
        height: img.height() as usize,
        bytes: std::borrow::Cow::Borrowed(img.as_raw()),
    })
    .context("copying the image to the clipboard")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh folder under the system temp dir, removed on drop.
    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let p = std::env::temp_dir()
                .join(format!("sc-app-test-{tag}-{}-{nanos}", std::process::id()));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn t() -> jiff::civil::DateTime {
        jiff::civil::date(2026, 3, 7).at(9, 5, 2, 0)
    }

    #[test]
    fn local_time_is_close_to_now() {
        let now = std::time::SystemTime::now();
        let local = local_time(now);
        let utc = jiff::Timestamp::try_from(now).unwrap();
        // Every real time zone is within ±14 h of UTC.
        let diff = local.duration_since(jiff::tz::TimeZone::UTC.to_datetime(utc));
        assert!(diff.as_secs().abs() <= 14 * 3600);
    }

    #[test]
    fn stem_is_zero_padded_date_and_time() {
        assert_eq!(file_stem(&t()), "2026-03-07_09-05-02");
    }

    #[test]
    fn save_png_round_trips_and_never_overwrites() {
        let dir = TempDir::new("save");
        let mut img = RgbaImage::new(3, 2);
        img.put_pixel(2, 1, image::Rgba([1, 2, 3, 255]));
        let a = save_png(&img, &dir.0, &t()).unwrap();
        let b = save_png(&img, &dir.0, &t()).unwrap();
        let c = save_png(&img, &dir.0, &t()).unwrap();
        assert_eq!(a.file_name().unwrap(), "2026-03-07_09-05-02.png");
        assert_eq!(b.file_name().unwrap(), "2026-03-07_09-05-02_2.png");
        assert_eq!(c.file_name().unwrap(), "2026-03-07_09-05-02_3.png");
        let back = image::open(&a).unwrap().to_rgba8();
        assert_eq!(back, img);
        let leftovers = std::fs::read_dir(&dir.0)
            .unwrap()
            .filter(|e| e.as_ref().unwrap().path().extension().unwrap() == "part")
            .count();
        assert_eq!(leftovers, 0);
    }
}
