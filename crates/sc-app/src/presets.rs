//! Style presets per tool, saved in `%APPDATA%\ScreenClone\presets.json`.
//!
//! Each style slot (arrow, shape, text, callout…) has a short list of saved styles shown at the
//! top of the properties panel. "Save preset" adds the current style; a preset's context menu
//! deletes it. The file is read once at start-up and written on a background thread after each
//! change. A missing or unreadable file gives the defaults; a slot missing from the file keeps
//! its defaults; invalid styles in it are dropped.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use sc_core::{Color, Object, ObjectKind, Rect, Style, StyleSlot};
use serde::{Deserialize, Serialize};

/// Most presets kept per slot.
pub const MAX_PER_SLOT: usize = 12;
/// Version of `presets.json`.
const VERSION: u32 = 1;
/// Largest `presets.json` read, in bytes.
const MAX_FILE_BYTES: u64 = 1 << 20;

/// The saved presets of every slot.
#[derive(Debug, Clone, PartialEq)]
pub struct Presets(BTreeMap<StyleSlot, Vec<Style>>);

#[derive(Serialize, Deserialize)]
struct File {
    version: u32,
    #[serde(default)]
    slots: BTreeMap<String, Vec<serde_json::Value>>,
}

impl Default for Presets {
    fn default() -> Self {
        Self(
            StyleSlot::ALL
                .iter()
                .map(|s| (*s, defaults(*s)))
                .filter(|(_, v)| !v.is_empty())
                .collect(),
        )
    }
}

/// The presets a slot starts with: its default style and a few variations.
fn defaults(slot: StyleSlot) -> Vec<Style> {
    let base = slot.default_style();
    let with = |stroke: Color, width: f32| Style {
        stroke,
        stroke_width: width,
        ..base.clone()
    };
    let blue = Color::rgb(0x3B, 0x82, 0xF6);
    match slot {
        StyleSlot::Arrow | StyleSlot::Shape => vec![
            with(Color::ANNOTATION_RED, 4.0),
            with(Color::HIGHLIGHT_YELLOW, 6.0),
            with(blue, 3.0),
            with(Color::WHITE, 5.0),
        ],
        StyleSlot::Pen => vec![
            with(Color::ANNOTATION_RED, 4.0),
            with(blue, 3.0),
            with(Color::HIGHLIGHT_YELLOW, 8.0),
        ],
        StyleSlot::Text => vec![
            base.clone(),
            Style {
                stroke: Color::WHITE,
                fill: Color::rgb(0x62, 0x46, 0xEA),
                ..base.clone()
            },
            Style {
                stroke: Color::rgb(0x11, 0x11, 0x11),
                fill: Color::HIGHLIGHT_YELLOW,
                ..base
            },
        ],
        StyleSlot::Callout => vec![
            base.clone(),
            Style {
                fill: Color::HIGHLIGHT_YELLOW,
                outline: None,
                ..base.clone()
            },
            Style {
                stroke: Color::WHITE,
                fill: Color::ANNOTATION_RED,
                outline: None,
                ..base
            },
        ],
        StyleSlot::Step => vec![
            base.clone(),
            with(blue, base.stroke_width),
            with(Color::rgb(0x11, 0x11, 0x11), base.stroke_width),
        ],
        StyleSlot::Highlight => vec![
            base.clone(),
            with(Color::rgb(0x7E, 0xE0, 0x81), 0.0),
            with(Color::rgb(0xFF, 0x9E, 0xCD), 0.0),
        ],
        StyleSlot::Magnify => vec![base.clone(), with(Color::ANNOTATION_RED, 3.0)],
        StyleSlot::Blur | StyleSlot::Spotlight => Vec::new(),
    }
}

/// True when `s` would be accepted on an object read from a file and its font name is short.
fn valid(s: &Style) -> bool {
    let probe = Object {
        style: s.clone(),
        ..Object::new(ObjectKind::Highlight {
            rect: Rect::default(),
        })
    };
    probe.is_valid() && s.font_family.chars().count() <= 64
}

impl Presets {
    /// The presets of `slot` (none for blur and spotlight, whose look has no style).
    pub fn of(&self, slot: StyleSlot) -> &[Style] {
        self.0.get(&slot).map_or(&[], Vec::as_slice)
    }

    /// Adds `style` to `slot` unless it is already there or the slot is full. Returns whether
    /// it was added.
    pub fn add(&mut self, slot: StyleSlot, style: Style) -> bool {
        let list = self.0.entry(slot).or_default();
        if list.len() >= MAX_PER_SLOT || list.contains(&style) || !valid(&style) {
            return false;
        }
        list.push(style);
        true
    }

    /// Removes the `index`th preset of `slot`.
    pub fn remove(&mut self, slot: StyleSlot, index: usize) {
        if let Some(list) = self.0.get_mut(&slot)
            && index < list.len()
        {
            list.remove(index);
        }
    }

    /// Reads `path`. Anything unreadable falls back to the defaults, slot by slot.
    pub fn load(path: &Path) -> Self {
        let mut out = Self::default();
        let Ok(meta) = std::fs::metadata(path) else {
            return out;
        };
        if meta.len() > MAX_FILE_BYTES {
            tracing::warn!(path = %path.display(), "presets file too large; using defaults");
            return out;
        }
        let parsed = std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice::<File>(&b).ok());
        let Some(file) = parsed.filter(|f| f.version == VERSION) else {
            tracing::warn!(path = %path.display(), "unreadable presets file; using defaults");
            return out;
        };
        for slot in StyleSlot::ALL {
            if let Some(values) = file.slots.get(slot.name()) {
                let styles: Vec<Style> = values
                    .iter()
                    .filter_map(|v| serde_json::from_value::<Style>(v.clone()).ok())
                    .filter(valid)
                    .take(MAX_PER_SLOT)
                    .collect();
                out.0.insert(slot, styles);
            }
        }
        out
    }

    /// The JSON written to `presets.json`.
    pub fn to_json(&self) -> String {
        let file = File {
            version: VERSION,
            slots: self
                .0
                .iter()
                .map(|(k, v)| {
                    (
                        k.name().to_owned(),
                        v.iter()
                            .filter_map(|s| serde_json::to_value(s).ok())
                            .collect(),
                    )
                })
                .collect(),
        };
        serde_json::to_string_pretty(&file).unwrap_or_default()
    }

    /// Writes the presets to `path` on a background thread. Saves are serialised and only the
    /// newest JSON for a path is written, so overlapping changes cannot truncate or reorder the file.
    pub fn save(&self, path: PathBuf) {
        queue_latest(path.clone(), self.to_json());
        let spawned = std::thread::Builder::new()
            .name("save-presets".into())
            .spawn(move || write_latest(&path));
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "could not save presets");
        }
    }
}

/// The newest unwritten JSON per path.
static PENDING: Mutex<BTreeMap<PathBuf, String>> = Mutex::new(BTreeMap::new());
/// Held while writing, so two saves never touch the file at once.
static WRITING: Mutex<()> = Mutex::new(());

fn queue_latest(path: PathBuf, json: String) {
    PENDING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(path, json);
}

/// Writes the newest queued JSON for `path` (nothing if a later save already wrote it).
fn write_latest(path: &Path) {
    let _writing = WRITING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(json) = PENDING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(path)
    else {
        return;
    };
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| {
            sc_format::atomic::write_replace(path, |w| {
                std::io::Write::write_all(w, json.as_bytes())
            })
        });
    if let Err(e) = written {
        tracing::warn!(path = %path.display(), error = %e, "could not save presets");
    }
}

/// `%APPDATA%\ScreenClone\presets.json`.
pub fn default_path() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|d| d.config_dir().join("ScreenClone").join("presets.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_keeps_defaults_for_missing_slots() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("presets.json");
        let mut p = Presets::default();
        let mine = Style {
            stroke: Color::rgb(1, 2, 3),
            ..StyleSlot::Arrow.default_style()
        };
        assert!(p.add(StyleSlot::Arrow, mine.clone()));
        assert!(!p.add(StyleSlot::Arrow, mine.clone()), "no duplicates");
        p.remove(StyleSlot::Shape, 0);
        std::fs::write(&path, p.to_json()).unwrap();
        let back = Presets::load(&path);
        assert_eq!(back, p);
        assert_eq!(back.of(StyleSlot::Arrow).last(), Some(&mine));
        // A file naming only one slot keeps the others' defaults.
        std::fs::write(&path, r#"{"version":1,"slots":{"pen":[]}}"#).unwrap();
        let partial = Presets::load(&path);
        assert_eq!(partial.of(StyleSlot::Pen), []);
        assert_eq!(
            partial.of(StyleSlot::Arrow),
            Presets::default().of(StyleSlot::Arrow)
        );
    }

    #[test]
    fn overlapping_saves_write_only_the_newest_and_leave_no_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("presets.json");
        let mut p = Presets::default();
        queue_latest(path.clone(), p.to_json());
        p.remove(StyleSlot::Shape, 0);
        queue_latest(path.clone(), p.to_json());
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| write_latest(&path));
            }
        });
        assert_eq!(Presets::load(&path), p);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn bad_files_and_bad_styles_fall_back_safely() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("presets.json");
        for junk in ["", "not json", r#"{"version":99,"slots":{}}"#] {
            std::fs::write(&path, junk).unwrap();
            assert_eq!(Presets::load(&path), Presets::default(), "{junk:?}");
        }
        // Out-of-range styles are dropped; too many are cut to the cap.
        let good = serde_json::to_value(StyleSlot::Arrow.default_style()).unwrap();
        let mut list = vec![
            serde_json::json!({"strokeWidth": 1e9}),
            serde_json::json!({"opacity": 7}),
            serde_json::json!({"fontFamily": "x".repeat(500)}),
        ];
        for i in 0..20 {
            let mut v = good.clone();
            v["strokeWidth"] = serde_json::json!(i + 1);
            list.push(v);
        }
        let file = serde_json::json!({"version": 1, "slots": {"arrow": list}});
        std::fs::write(&path, file.to_string()).unwrap();
        let p = Presets::load(&path);
        assert_eq!(p.of(StyleSlot::Arrow).len(), MAX_PER_SLOT);
        assert!((p.of(StyleSlot::Arrow)[0].stroke_width - 1.0).abs() < f32::EPSILON);
        assert_eq!(
            Presets::load(&dir.path().join("missing.json")),
            Presets::default()
        );
    }

    #[test]
    fn the_slot_is_capped() {
        let mut p = Presets::default();
        let mut added = 0;
        for i in 0..40 {
            #[allow(clippy::cast_precision_loss)]
            let s = Style {
                stroke_width: i as f32 + 1.0,
                ..StyleSlot::Pen.default_style()
            };
            added += usize::from(p.add(StyleSlot::Pen, s));
        }
        assert_eq!(p.of(StyleSlot::Pen).len(), MAX_PER_SLOT);
        assert!(added < 40);
    }
}
