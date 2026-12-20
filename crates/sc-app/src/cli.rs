//! Command-line options, opening a file for `--open`, and the capture backend.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use sc_capture::CaptureBackend;
#[cfg(not(windows))]
use sc_capture::PxRect;

use crate::output;

/// Reads a `.scln` document or an image for `--open`. A relative `path` is made absolute
/// first, so it matches the library's paths (the filmstrip, the trash, saves).
pub(super) fn open_file(path: &Path) -> Result<output::Opened> {
    let path = &std::path::absolute(path)
        .with_context(|| format!("finding the full path of {}", path.display()))?;
    let name = output::stem_of(path);
    let is_scln = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(sc_format::EXTENSION));
    if is_scln {
        let (contents, version) = sc_format::read_versioned(path)
            .with_context(|| format!("opening {}", path.display()))?;
        return Ok(output::Opened {
            contents,
            path: Some(path.clone()),
            version: Some(version),
            name,
            save_failed: false,
        });
    }
    let image = image::open(path)
        .with_context(|| format!("opening {}", path.display()))?
        .to_rgba8();
    let doc = sc_core::Document::new(sc_core::Size::new(image.width(), image.height()));
    let contents = sc_format::Contents::new(doc, image).context("reading the image")?;
    Ok(output::Opened {
        contents,
        path: None,
        version: None,
        name,
        save_failed: false,
    })
}

/// Command-line options.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Args {
    /// `--capture`: start a capture straight away.
    pub(super) capture: bool,
    /// `--open <image>`: open an image in the editor.
    pub(super) open: Option<PathBuf>,
}

impl Args {
    pub(super) fn parse(mut args: impl Iterator<Item = String>) -> Result<Self> {
        let mut out = Self::default();
        while let Some(a) = args.next() {
            match a.as_str() {
                "--capture" => out.capture = true,
                "--open" => {
                    out.open = Some(args.next().context("--open needs an image path")?.into());
                }
                other => anyhow::bail!(
                    "unknown argument {other:?}; usage: screen-clone [--capture] [--open <image>]"
                ),
            }
        }
        Ok(out)
    }
}

#[cfg(windows)]
pub(super) fn backend() -> Box<dyn CaptureBackend> {
    Box::new(sc_capture::WindowsBackend::new())
}

/// Off Windows there is no real backend yet; a grey fake keeps the app runnable for UI work.
#[cfg(not(windows))]
pub(super) fn backend() -> Box<dyn CaptureBackend> {
    Box::new(sc_capture::FakeBackend::new().with_monitor(
        PxRect::new(0, 0, 1280, 800),
        1.0,
        [96, 96, 96, 255],
    ))
}
