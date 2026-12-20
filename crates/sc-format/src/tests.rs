use std::io::{Cursor, Read as _, Write as _};
use std::path::PathBuf;

use sc_core::{DocumentId, Object, Rect, Size};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use super::read::{Archive, Fit, decode_png, png_decoder, read_archive};
use super::write::write_archive;
use super::*;

fn base(w: u32, h: u32) -> RgbaImage {
    RgbaImage::from_fn(w, h, |x, y| {
        image::Rgba([
            u8::try_from(x % 256).unwrap(),
            u8::try_from(y % 256).unwrap(),
            u8::try_from((x * 7 + y * 3) % 256).unwrap(),
            255,
        ])
    })
}

fn tiny_png(color: [u8; 4]) -> Vec<u8> {
    encode_png(&RgbaImage::from_pixel(2, 2, image::Rgba(color))).unwrap()
}

fn contents() -> Contents {
    let mut doc = Document::new(Size::new(40, 30));
    doc.metadata.app_name = "Microsoft Edge".into();
    doc.metadata.window_title = "Invoices".into();
    doc.metadata.url = Some("https://example.com/billing".into());
    doc.metadata.scale_factor = 1.5;
    doc.metadata.tags = vec!["billing".into()];
    doc.objects.push(Object::new(ObjectKind::Highlight {
        rect: Rect::new(1.0, 2.0, 10.0, 5.0),
    }));
    let mut c = Contents::new(doc, base(40, 30)).unwrap();
    let cursor = c.add_asset(tiny_png([0, 0, 0, 255]));
    c.document.objects.push(Object::new(ObjectKind::Image {
        rect: Rect::new(5.0, 5.0, 2.0, 2.0),
        asset: cursor,
    }));
    c
}

fn archive(c: &Contents) -> Vec<u8> {
    write_to(Cursor::new(Vec::new()), c, &c.base)
        .unwrap()
        .into_inner()
}

/// Rebuilds `bytes` with `edit` applied to each entry: return `None` to drop it, or new bytes.
fn rewrite(bytes: &[u8], mut edit: impl FnMut(&str, Vec<u8>) -> Option<Vec<u8>>) -> Vec<u8> {
    let mut src = ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut out = ZipWriter::new(Cursor::new(Vec::new()));
    for i in 0..src.len() {
        let mut e = src.by_index(i).unwrap();
        let name = e.name().unwrap().into_owned();
        let mut data = Vec::new();
        e.read_to_end(&mut data).unwrap();
        if let Some(data) = edit(&name, data) {
            out.start_file(name, SimpleFileOptions::default()).unwrap();
            out.write_all(&data).unwrap();
        }
    }
    out.finish().unwrap().into_inner()
}

fn entry_names(bytes: &[u8]) -> Vec<String> {
    let a = ZipArchive::new(Cursor::new(bytes)).unwrap();
    a.file_names().map(|n| n.unwrap().into_owned()).collect()
}

#[test]
fn round_trip_keeps_everything() {
    let c = contents();
    let back = read_from(Cursor::new(archive(&c))).unwrap();
    assert_eq!(back.document, c.document);
    assert_eq!(back.document.metadata, c.document.metadata);
    assert_eq!(*back.base, *c.base);
    assert_eq!(back.base_png, c.base_png);
    assert_eq!(back.assets, c.assets);
}

#[test]
fn archive_has_the_documented_layout() {
    let c = contents();
    let bytes = archive(&c);
    let hash = c.assets.keys().next().unwrap();
    let mut names = entry_names(&bytes);
    names.sort();
    let mut want = vec![
        MANIFEST.to_owned(),
        DOCUMENT.to_owned(),
        METADATA.to_owned(),
        BASE.to_owned(),
        FLATTENED.to_owned(),
        THUMBNAIL.to_owned(),
        format!("assets/{hash}.png"),
    ];
    want.sort();
    assert_eq!(names, want);
    let mut a = ZipArchive::new(Cursor::new(&bytes)).unwrap();
    for (name, method) in [
        (DOCUMENT, CompressionMethod::Deflated),
        (METADATA, CompressionMethod::Deflated),
        (BASE, CompressionMethod::Stored),
        (THUMBNAIL, CompressionMethod::Stored),
    ] {
        assert_eq!(a.by_name(name).unwrap().compression(), method, "{name}");
    }
    let mut thumb = Vec::new();
    a.by_name(THUMBNAIL)
        .unwrap()
        .read_to_end(&mut thumb)
        .unwrap();
    let t = image::load_from_memory_with_format(&thumb, image::ImageFormat::WebP).unwrap();
    assert_eq!(
        (t.width(), t.height()),
        (40, 30),
        "small images keep their size"
    );
}

#[test]
fn thumbnails_are_320_wide_and_bounded() {
    let t = thumbnail(&base(1280, 720)).unwrap();
    let t = image::load_from_memory(&t).unwrap();
    assert_eq!((t.width(), t.height()), (320, 180));
    // A tall, narrow capture keeps its shape: the height is capped and the width follows.
    let t = image::load_from_memory(&thumbnail(&base(400, 20_000)).unwrap()).unwrap();
    assert_eq!((t.width(), t.height()), (40, THUMBNAIL_MAX_HEIGHT));
    let t = image::load_from_memory(&thumbnail(&base(2, 30_000)).unwrap()).unwrap();
    assert_eq!((t.width(), t.height()), (1, THUMBNAIL_MAX_HEIGHT));
}

#[test]
fn no_bitmap_bytes_inside_json() {
    let c = contents();
    let bytes = archive(&c);
    let mut a = ZipArchive::new(Cursor::new(&bytes)).unwrap();
    for name in [MANIFEST, DOCUMENT, METADATA] {
        let mut text = String::new();
        a.by_name(name).unwrap().read_to_string(&mut text).unwrap();
        assert!(text.len() < 4096, "{name} is {} bytes", text.len());
        assert!(!text.contains("iVBOR"), "{name} has Base64 PNG data");
        assert!(!text.contains("base64"), "{name} mentions base64");
        let _: serde_json::Value = serde_json::from_str(&text).unwrap();
    }
}

#[test]
fn assets_are_deduplicated_by_hash() {
    let mut c = contents();
    let first = c.assets.keys().next().unwrap().clone();
    let again = c.add_asset(tiny_png([0, 0, 0, 255]));
    assert_eq!(again, first);
    c.document.objects.push(Object::new(ObjectKind::Image {
        rect: Rect::new(20.0, 20.0, 2.0, 2.0),
        asset: again,
    }));
    let other = c.add_asset(tiny_png([255, 0, 0, 255]));
    assert_ne!(other, first);
    // Unreferenced assets are not written.
    let bytes = archive(&c);
    let assets: Vec<_> = entry_names(&bytes)
        .into_iter()
        .filter(|n| n.starts_with(ASSET_DIR))
        .collect();
    assert_eq!(assets, vec![format!("assets/{first}.png")]);
    let back = read_from(Cursor::new(bytes)).unwrap();
    assert_eq!(back.assets.len(), 1);
}

#[test]
fn missing_or_tampered_assets_are_errors() {
    let mut c = contents();
    let hash = c.assets.keys().next().unwrap().clone();
    // Writing: an Image object pointing at an asset that is not there.
    c.document.objects.push(Object::new(ObjectKind::Image {
        rect: Rect::new(0.0, 0.0, 1.0, 1.0),
        asset: "0".repeat(64),
    }));
    assert!(matches!(
        write_to(Cursor::new(Vec::new()), &c, &c.base),
        Err(FormatError::Missing(_))
    ));
    // Reading: the asset's bytes no longer match their name.
    let bytes = rewrite(&archive(&contents()), |n, d| {
        Some(if n.starts_with(ASSET_DIR) {
            tiny_png([1, 2, 3, 4])
        } else {
            d
        })
    });
    assert!(matches!(
        read_from(Cursor::new(bytes)),
        Err(FormatError::BadAsset(h)) if h == hash
    ));
    // Reading: the asset entry is gone.
    let bytes = rewrite(&archive(&contents()), |n, d| {
        (!n.starts_with(ASSET_DIR)).then_some(d)
    });
    assert!(matches!(
        read_from(Cursor::new(bytes)),
        Err(FormatError::Missing(_))
    ));
}

#[test]
fn missing_required_parts_are_reported_by_name() {
    let good = archive(&contents());
    for part in [MANIFEST, DOCUMENT, METADATA, BASE] {
        let bytes = rewrite(&good, |n, d| (n != part).then_some(d));
        match read_from(Cursor::new(bytes)) {
            Err(FormatError::Missing(name)) => assert_eq!(name, part),
            other => panic!("{part}: expected Missing, got {other:?}"),
        }
    }
    // The flattened image and thumbnail are caches: a full read does not need them.
    let bytes = rewrite(&good, |n, d| {
        (n != FLATTENED && n != THUMBNAIL).then_some(d)
    });
    read_from(Cursor::new(bytes)).unwrap();
}

#[test]
fn corrupt_and_truncated_archives_are_errors_not_panics() {
    let good = archive(&contents());
    assert!(matches!(
        read_from(Cursor::new(b"not a zip".to_vec())),
        Err(FormatError::Zip(_))
    ));
    assert!(read_from(Cursor::new(Vec::new())).is_err());
    for len in [10, good.len() / 3, good.len() / 2, good.len() - 10] {
        assert!(
            read_from(Cursor::new(good[..len].to_vec())).is_err(),
            "{len}"
        );
    }
    // Flip bytes inside the stored base image: a CRC or decode error.
    let start = {
        let mut a = ZipArchive::new(Cursor::new(&good)).unwrap();
        usize::try_from(a.by_name(BASE).unwrap().data_start().unwrap()).unwrap()
    };
    let mut bad = good.clone();
    for b in &mut bad[start + 40..start + 104] {
        *b ^= 0xA5;
    }
    assert!(read_from(Cursor::new(bad)).is_err());
    // Broken JSON.
    let bytes = rewrite(&good, |n, d| {
        Some(if n == DOCUMENT { b"{".to_vec() } else { d })
    });
    assert!(matches!(
        read_from(Cursor::new(bytes)),
        Err(FormatError::Document(_))
    ));
}

#[test]
fn newer_major_versions_are_rejected_and_unknown_fields_ignored() {
    let good = archive(&contents());
    let bytes = rewrite(&good, |n, d| {
        Some(if n == MANIFEST {
            br#"{"formatVersion":2,"appVersion":"9.0","parts":[]}"#.to_vec()
        } else {
            d
        })
    });
    assert!(matches!(
        read_from(Cursor::new(bytes)),
        Err(FormatError::UnsupportedVersion {
            found: 2,
            supported: 1
        })
    ));
    let bytes = rewrite(&good, |n, d| {
        Some(if n == DOCUMENT {
            let mut v: serde_json::Value = serde_json::from_slice(&d).unwrap();
            v["formatVersion"] = 2.into();
            serde_json::to_vec(&v).unwrap()
        } else {
            d
        })
    });
    assert!(matches!(
        read_from(Cursor::new(bytes)),
        Err(FormatError::Document(_))
    ));
    let bytes = rewrite(&good, |n, d| {
        Some(match n {
            MANIFEST => br#"{"formatVersion":1,"future":{"x":1},"parts":[]}"#.to_vec(),
            METADATA => {
                let mut v: serde_json::Value = serde_json::from_slice(&d).unwrap();
                v["somethingNew"] = "ok".into();
                serde_json::to_vec(&v).unwrap()
            }
            _ => d,
        })
    });
    let back = read_from(Cursor::new(bytes)).unwrap();
    assert_eq!(back.document.metadata.app_name, "Microsoft Edge");
}

#[test]
fn unknown_entries_are_ignored_but_unsafe_names_rejected() {
    let good = archive(&contents());
    let mut extra = good.clone();
    {
        let mut a = ZipWriter::new_append(Cursor::new(&mut extra)).unwrap();
        a.start_file("future/extra.bin", SimpleFileOptions::default())
            .unwrap();
        a.write_all(b"x").unwrap();
        a.finish().unwrap();
    }
    read_from(Cursor::new(extra)).unwrap();
    for name in ["../evil.png", "/abs.png", "C:/x.png", "a\\..\\b.png"] {
        let mut bad = good.clone();
        {
            let mut a = ZipWriter::new_append(Cursor::new(&mut bad)).unwrap();
            a.start_file(name, SimpleFileOptions::default()).unwrap();
            a.write_all(b"x").unwrap();
            a.finish().unwrap();
        }
        assert!(
            matches!(read_from(Cursor::new(bad)), Err(FormatError::UnsafeName(_))),
            "{name}"
        );
    }
}

#[test]
fn oversized_entries_are_rejected_without_trusting_headers() {
    // A highly compressible JSON entry over the limit: a zip bomb in miniature.
    let good = archive(&contents());
    let bytes = rewrite(&good, |n, d| {
        Some(if n == METADATA {
            let pad = usize::try_from(MAX_JSON_BYTES).unwrap() + 10;
            let mut v = b"{\"appName\":\"".to_vec();
            v.resize(pad, b'a');
            v.extend_from_slice(b"\"}");
            v
        } else {
            d
        })
    });
    // Stored uncompressed in the test helper, but the reader never looks at the header size.
    assert!(matches!(
        read_from(Cursor::new(bytes)),
        Err(FormatError::TooLarge { .. })
    ));
}

#[test]
fn base_must_match_the_canvas() {
    let mut c = contents();
    c.document.canvas = Size::new(41, 30);
    assert!(matches!(
        write_to(Cursor::new(Vec::new()), &c, &c.base),
        Err(FormatError::SizeMismatch { .. })
    ));
    let bytes = rewrite(&archive(&contents()), |n, d| {
        Some(if n == BASE {
            encode_png(&base(10, 10)).unwrap()
        } else {
            d
        })
    });
    assert!(matches!(
        read_from(Cursor::new(bytes)),
        Err(FormatError::SizeMismatch { .. })
    ));
}

#[test]
fn invalid_documents_are_not_saved() {
    let mut c = contents();
    c.document.metadata.scale_factor = 0.0;
    assert!(matches!(
        write_to(Cursor::new(Vec::new()), &c, &c.base),
        Err(FormatError::Document(_))
    ));
}

#[test]
fn files_save_atomically_and_partial_reads_work() {
    let dir = tempfile::tempdir().unwrap();
    let c = contents();
    let a = save_new(dir.path(), "cap", &c, &c.base).unwrap();
    let b = save_new(dir.path(), "cap", &c, &c.base).unwrap();
    assert_eq!(a.file_name().unwrap(), "cap.scln");
    assert_eq!(b.file_name().unwrap(), "cap_2.scln");

    let mut edited = read(&a).unwrap();
    edited.document.objects.clear();
    save(&a, &edited, &edited.base).unwrap();
    assert_eq!(read(&a).unwrap().document.objects, []);

    let s = read_summary(&a).unwrap();
    assert_eq!(s.manifest.format_version, FORMAT_VERSION);
    assert_eq!(s.document.metadata.window_title, "Invoices");
    assert!(read_thumbnail(&a).unwrap().is_some());
    assert_eq!(read_flattened(&a).unwrap().unwrap(), *c.base);
    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        2,
        "no temp files"
    );

    // A failed save leaves the old file alone.
    let mut bad = edited.clone();
    bad.document.metadata.scale_factor = f32::NAN;
    assert!(save(&a, &bad, &bad.base).is_err());
    read(&a).unwrap();
    assert!(matches!(
        read(&dir.path().join("missing.scln")),
        Err(FormatError::Io { .. })
    ));
}

#[test]
fn metadata_updates_keep_every_other_entry() {
    let dir = tempfile::tempdir().unwrap();
    let c = contents();
    let path = save_new(dir.path(), "cap", &c, &c.base).unwrap();
    let before = std::fs::read(&path).unwrap();
    let meta = update_metadata(&path, |m| {
        m.tags.push("bug".into());
        m.favorite = true;
    })
    .unwrap();
    assert_eq!(meta.tags, ["billing", "bug"]);
    let back = read(&path).unwrap();
    assert!(back.document.metadata.favorite);
    assert_eq!(back.document.objects, c.document.objects);
    assert_eq!(back.base_png, c.base_png);
    assert_eq!(back.assets, c.assets);
    let mut names = entry_names(&std::fs::read(&path).unwrap());
    let mut old = entry_names(&before);
    names.sort();
    old.sort();
    assert_eq!(names, old);
    // A corrupt file is not rewritten.
    std::fs::write(&path, b"garbage").unwrap();
    assert!(update_metadata(&path, |m| m.favorite = false).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"garbage");
}

#[test]
fn the_total_decompressed_size_is_bounded() {
    // Many entries each within their own limit, but together over the archive's budget: a
    // small budget stands in for the real 1 GiB one.
    let good = archive(&contents());
    let mut a = Archive::new(Cursor::new(good.clone())).unwrap();
    a.budget = 64;
    assert!(matches!(
        read_archive(a),
        Err(FormatError::TooLargeInTotal(_))
    ));
    // The budget covers what a full read needs with room to spare.
    let mut a = Archive::new(Cursor::new(good)).unwrap();
    let before = a.budget;
    a.manifest().unwrap();
    a.document().unwrap();
    assert!(before - a.budget < 64 * 1024);
}

#[test]
fn oversized_assets_are_rejected() {
    let mut c = contents();
    let big = vec![0_u8; usize::try_from(MAX_ASSET_BYTES).unwrap() + 1];
    let hash = c.add_asset(big);
    c.document.objects.push(Object::new(ObjectKind::Image {
        rect: Rect::new(0.0, 0.0, 1.0, 1.0),
        asset: hash,
    }));
    let bytes = write_to(Cursor::new(Vec::new()), &c, &c.base)
        .unwrap()
        .into_inner();
    assert!(matches!(
        read_from(Cursor::new(bytes)),
        Err(FormatError::TooLarge { .. })
    ));
}

#[test]
fn assets_of_unknown_objects_survive_a_save() {
    // A file from a newer build: an object type this build does not know, using an asset no
    // known object refers to.
    let extra = tiny_png([0, 255, 0, 255]);
    let extra_hash = sha256_hex(&extra);
    let bytes = rewrite(&archive(&contents()), |n, d| {
        Some(if n == DOCUMENT {
            let mut v: serde_json::Value = serde_json::from_slice(&d).unwrap();
            v["objects"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!({"type": "sticker", "asset": extra_hash}));
            serde_json::to_vec(&v).unwrap()
        } else {
            d
        })
    });
    let mut bytes = {
        let mut z = ZipWriter::new_append(Cursor::new(bytes)).unwrap();
        z.start_file(asset_name(&extra_hash), SimpleFileOptions::default())
            .unwrap();
        z.write_all(&extra).unwrap();
        z.finish().unwrap().into_inner()
    };
    let back = read_from(Cursor::new(&bytes)).unwrap();
    assert_eq!(back.document.unknown_objects.len(), 1);
    assert!(back.assets.contains_key(&extra_hash));
    // Saved and read again by this build: the asset is still there.
    for _ in 0..2 {
        let c = read_from(Cursor::new(&bytes)).unwrap();
        bytes = archive(&c);
        assert!(entry_names(&bytes).contains(&asset_name(&extra_hash)));
    }
    // Once the unknown object is gone, unreferenced assets are dropped as usual.
    let mut c = read_from(Cursor::new(&bytes)).unwrap();
    c.document.unknown_objects.clear();
    assert!(!entry_names(&archive(&c)).contains(&asset_name(&extra_hash)));
}

/// `png` with its IHDR width and height replaced (and the chunk's CRC fixed up).
fn with_header_size(png: &[u8], w: u32, h: u32) -> Vec<u8> {
    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = !0u32;
        for &b in bytes {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }
    let mut out = png.to_vec();
    // Signature (8), length (4), "IHDR" (4), then width and height.
    out[16..20].copy_from_slice(&w.to_be_bytes());
    out[20..24].copy_from_slice(&h.to_be_bytes());
    let crc = crc32(&out[12..29]);
    out[29..33].copy_from_slice(&crc.to_be_bytes());
    out
}

#[test]
fn base_png_header_is_checked_before_decoding() {
    // A header claiming a huge image (whose pixels would need gigabytes) in a small canvas is
    // rejected from the header alone.
    let huge = with_header_size(&encode_png(&base(40, 30)).unwrap(), 30_000, 30_000);
    let bytes = rewrite(&archive(&contents()), |n, d| {
        Some(if n == BASE { huge.clone() } else { d })
    });
    match read_from(Cursor::new(bytes)) {
        Err(FormatError::SizeMismatch { found, expected }) => {
            assert_eq!((found, expected), ((30_000, 30_000), (40, 30)));
        }
        other => panic!("expected a size mismatch, got {other:?}"),
    }
    // A header that matches the canvas still decodes.
    assert!(read_from(Cursor::new(archive(&contents()))).is_ok());
}

#[test]
fn bad_assets_of_unknown_objects_are_skipped_not_fatal() {
    // A newer build's object refers to two assets: one whose bytes do not match its name, and
    // one over the asset limit. The document still opens, without them.
    let bad = tiny_png([0, 255, 0, 255]);
    let bad_hash = sha256_hex(&bad);
    let big = vec![0_u8; usize::try_from(MAX_ASSET_BYTES).unwrap() + 1];
    let big_hash = sha256_hex(&big);
    let bytes = rewrite(&archive(&contents()), |n, d| {
        Some(if n == DOCUMENT {
            let mut v: serde_json::Value = serde_json::from_slice(&d).unwrap();
            let objects = v["objects"].as_array_mut().unwrap();
            objects.push(serde_json::json!({"type": "sticker", "asset": bad_hash}));
            objects.push(serde_json::json!({"type": "sticker", "asset": big_hash}));
            serde_json::to_vec(&v).unwrap()
        } else {
            d
        })
    });
    let bytes = {
        let mut z = ZipWriter::new_append(Cursor::new(bytes)).unwrap();
        let deflate = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        z.start_file(asset_name(&bad_hash), deflate).unwrap();
        z.write_all(b"corrupt").unwrap();
        z.start_file(asset_name(&big_hash), deflate).unwrap();
        z.write_all(&big).unwrap();
        z.finish().unwrap().into_inner()
    };
    let back = read_from(Cursor::new(&bytes)).unwrap();
    assert_eq!(back.document.unknown_objects.len(), 2);
    assert!(!back.assets.contains_key(&bad_hash));
    assert!(!back.assets.contains_key(&big_hash));
    assert_eq!(back.assets.len(), 1, "the needed asset is still read");
    // The parts this build needs are read before them, out of the same budget.
    let mut a = Archive::new(Cursor::new(&bytes)).unwrap();
    a.budget = 64 * 1024;
    assert!(read_archive(a).is_ok());
}

/// `contents()` saved in a temp file, with `flattened.png` replaced by `flat`.
fn file_with_flattened(dir: &Path, flat: &[u8]) -> PathBuf {
    let path = dir.join("cap.scln");
    let bytes = rewrite(&archive(&contents()), |n, d| {
        Some(if n == FLATTENED { flat.to_vec() } else { d })
    });
    std::fs::write(&path, bytes).unwrap();
    path
}

#[test]
fn flattened_png_must_fit_the_canvas() {
    let dir = tempfile::tempdir().unwrap();
    let c = contents();
    let path = save_new(dir.path(), "cap", &c, &c.base).unwrap();
    assert_eq!(
        read_flattened(&path).unwrap().unwrap().dimensions(),
        (40, 30)
    );
    // Cropped renders are smaller than the canvas, and still read.
    let cropped = encode_png(&base(20, 10)).unwrap();
    let path = file_with_flattened(dir.path(), &cropped);
    assert_eq!(
        read_flattened(&path).unwrap().unwrap().dimensions(),
        (20, 10)
    );
    // A header claiming more than the canvas (here 2 GiB of pixels) is not decoded: the caller
    // renders the document instead.
    for (w, h) in [(32_768, 16_384), (41, 30), (40, 31)] {
        let huge = with_header_size(&encode_png(&base(40, 30)).unwrap(), w, h);
        let path = file_with_flattened(dir.path(), &huge);
        assert!(read_flattened(&path).unwrap().is_none(), "{w}x{h}");
    }
}

#[test]
fn effects_round_trip_and_their_larger_render_is_read() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = contents();
    c.document.effects.border = Some(sc_core::Border {
        width: 5,
        color: sc_core::Color::BLACK,
    });
    c.document.scale = Some(2.0);
    c.document.objects.push(Object::new(ObjectKind::Blur {
        rect: Rect::new(0.0, 0.0, 10.0, 10.0),
        radius: 8.0,
        pixelate: true,
    }));
    // A render of the output size (80 × 60 scaled, plus 5 px of border on each side).
    let flat = base(90, 70);
    let path = save_new(dir.path(), "fx", &c, &flat).unwrap();
    let back = read(&path).unwrap();
    assert_eq!(back.document.effects, c.document.effects);
    assert_eq!(back.document.scale, Some(2.0));
    assert_eq!(back.document.objects, c.document.objects);
    assert_eq!(
        read_flattened(&path).unwrap().unwrap().dimensions(),
        (90, 70)
    );
    // Anything larger than the output size is still refused.
    let huge = with_header_size(&encode_png(&base(40, 30)).unwrap(), 91, 70);
    let bytes = rewrite(&std::fs::read(&path).unwrap(), |n, d| {
        Some(if n == FLATTENED { huge.clone() } else { d })
    });
    std::fs::write(&path, bytes).unwrap();
    assert!(read_flattened(&path).unwrap().is_none());
}

#[test]
fn decoding_never_allocates_more_than_2_gib() {
    // A header that matches a (crafted) canvas just over the 2 GiB cap is refused by the limit
    // before the pixel buffer is allocated, not by the truncated data after.
    let png = with_header_size(&encode_png(&base(4, 4)).unwrap(), 32_768, 16_385);
    match decode_png(BASE, &png, Fit::Exact((32_768, 16_385))) {
        Err(FormatError::Image {
            source: image::ImageError::Limits(_),
            ..
        }) => {}
        other => panic!("expected the allocation limit, got {other:?}"),
    }
    // Within the cap the limit leaves room for the image itself.
    let png = encode_png(&base(40, 30)).unwrap();
    assert!(decode_png(BASE, &png, Fit::Exact((40, 30))).is_ok());
}

#[test]
fn only_8_bit_rgba_pngs_are_decoded() {
    let rgb = image::DynamicImage::ImageRgba8(base(40, 30)).into_rgb8();
    let rgba16 = image::DynamicImage::ImageRgba8(base(40, 30)).into_rgba16();
    for (img, color) in [
        (image::DynamicImage::ImageRgb8(rgb), image::ColorType::Rgb8),
        (
            image::DynamicImage::ImageRgba16(rgba16),
            image::ColorType::Rgba16,
        ),
    ] {
        let mut png = Vec::new();
        img.write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let bytes = rewrite(&archive(&contents()), |n, d| {
            Some(if n == BASE { png.clone() } else { d })
        });
        match read_from(Cursor::new(bytes)) {
            Err(FormatError::NotRgba8 { name, found }) => {
                assert_eq!((name.as_str(), found), (BASE, color));
            }
            other => panic!("expected {color:?} to be rejected, got {other:?}"),
        }
    }
}

#[test]
fn document_versions_change_with_annotations_only() {
    let dir = tempfile::tempdir().unwrap();
    let c = contents();
    let path = save_new(dir.path(), "cap", &c, &c.base).unwrap();
    let (_, v) = read_versioned(&path).unwrap();
    assert_eq!(v, document_version(&c.document).unwrap());
    assert_eq!(read_summary(&path).unwrap().version, v);
    update_metadata(&path, |m| m.tags.push("later".into())).unwrap();
    assert_eq!(
        read_versioned(&path).unwrap().1,
        v,
        "tags are not annotations"
    );
    let mut d = c.clone();
    d.document.objects.pop();
    save(&path, &d, &d.base).unwrap();
    assert_ne!(read_versioned(&path).unwrap().1, v);
}

/// The stored (raw, still compressed) bytes, method and CRC of entry `name`.
fn raw_entry(bytes: &[u8], name: &str) -> (CompressionMethod, u32, Vec<u8>) {
    let mut a = ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut e = a.get_raw_by_raw_name(name.as_bytes()).unwrap();
    let mut raw = Vec::new();
    e.read_to_end(&mut raw).unwrap();
    (e.compression(), e.crc32(), raw)
}

#[test]
fn skipped_assets_of_unknown_objects_are_carried_byte_for_byte() {
    // A newer build's file: its unknown objects use an asset over this build's limit and one
    // this build sees as corrupt. Neither is read, but saves into the same document's file
    // copy both over untouched.
    let corrupt_hash = sha256_hex(b"whatever the newer build meant");
    let big = vec![0_u8; usize::try_from(MAX_ASSET_BYTES).unwrap() + 1];
    let big_hash = sha256_hex(&big);
    let bytes = rewrite(&archive(&contents()), |n, d| {
        Some(if n == DOCUMENT {
            let mut v: serde_json::Value = serde_json::from_slice(&d).unwrap();
            let objects = v["objects"].as_array_mut().unwrap();
            objects.push(serde_json::json!({"type": "sticker", "asset": corrupt_hash}));
            objects.push(serde_json::json!({"type": "sticker", "asset": big_hash}));
            serde_json::to_vec(&v).unwrap()
        } else {
            d
        })
    });
    let bytes = {
        let mut z = ZipWriter::new_append(Cursor::new(bytes)).unwrap();
        let deflate = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        z.start_file(asset_name(&corrupt_hash), deflate).unwrap();
        z.write_all(b"corrupt").unwrap();
        z.start_file(asset_name(&big_hash), deflate).unwrap();
        z.write_all(&big).unwrap();
        z.finish().unwrap().into_inner()
    };
    let orphans = [asset_name(&corrupt_hash), asset_name(&big_hash)];
    let original: Vec<_> = orphans.iter().map(|n| raw_entry(&bytes, n)).collect();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cap.scln");
    std::fs::write(&path, &bytes).unwrap();
    let c = read(&path).unwrap();
    assert!(!c.assets.contains_key(&corrupt_hash) && !c.assets.contains_key(&big_hash));
    let id = c.document.id.unwrap();
    let carry = |path: &Path, document| {
        Some(Carry {
            from: open_existing(path).unwrap(),
            document,
        })
    };
    // Saved twice in place, then beside it as a new file of the same document.
    for _ in 0..2 {
        save_carrying(&path, &c, &c.base, carry(&path, id)).unwrap();
        let now = std::fs::read(&path).unwrap();
        for (name, before) in orphans.iter().zip(&original) {
            assert_eq!(&raw_entry(&now, name), before, "{name}");
        }
        let manifest: Manifest = serde_json::from_slice(&read_entry(&now, MANIFEST)).unwrap();
        assert!(orphans.iter().all(|n| manifest.parts.contains(n)));
        assert_eq!(read(&path).unwrap().document, c.document);
    }
    let copy = save_new_carrying(dir.path(), "copy", &c, &c.base, carry(&path, id)).unwrap();
    let copied = std::fs::read(&copy).unwrap();
    for (name, before) in orphans.iter().zip(&original) {
        assert_eq!(&raw_entry(&copied, name), before, "{name}");
    }
    // Never from a file of another document, and not once the unknown objects are gone.
    let other = save_new_carrying(
        dir.path(),
        "other",
        &c,
        &c.base,
        carry(&path, DocumentId::new()),
    )
    .unwrap();
    let mut known_only = c.clone();
    known_only.document.unknown_objects.clear();
    let plain =
        save_new_carrying(dir.path(), "plain", &known_only, &c.base, carry(&path, id)).unwrap();
    for p in [other, plain] {
        let names = entry_names(&std::fs::read(&p).unwrap());
        assert!(
            orphans.iter().all(|n| !names.contains(n)),
            "{}",
            p.display()
        );
    }
}

#[test]
fn carried_assets_stop_at_the_size_cap() {
    // Two orphan assets of 100 stored bytes each, kept for an unknown object; a cap of 150
    // carries one and drops the other, from both the archive and its manifest.
    let first = (sha256_hex(b"first"), vec![1_u8; 100]);
    let second = (sha256_hex(b"second"), vec![2_u8; 100]);
    let bytes = rewrite(&archive(&contents()), |n, d| {
        Some(if n == DOCUMENT {
            let mut v: serde_json::Value = serde_json::from_slice(&d).unwrap();
            let objects = v["objects"].as_array_mut().unwrap();
            objects.push(serde_json::json!({"type": "sticker"}));
            serde_json::to_vec(&v).unwrap()
        } else {
            d
        })
    });
    let bytes = {
        let mut z = ZipWriter::new_append(Cursor::new(bytes)).unwrap();
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for (hash, data) in [&first, &second] {
            z.start_file(asset_name(hash), stored).unwrap();
            z.write_all(data).unwrap();
        }
        z.finish().unwrap().into_inner()
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cap.scln");
    std::fs::write(&path, &bytes).unwrap();
    let c = read(&path).unwrap();
    let mut carry = Carry {
        from: open_existing(&path).unwrap(),
        document: c.document.id.unwrap(),
    };
    let out = write_archive(
        Cursor::new(Vec::new()),
        &c,
        &c.base,
        Some(&mut carry),
        150,
        |_, _| {},
    )
    .unwrap()
    .into_inner();
    let names = entry_names(&out);
    let manifest: Manifest = serde_json::from_slice(&read_entry(&out, MANIFEST)).unwrap();
    // Taken in name order.
    let (kept, dropped) = if asset_name(&first.0) < asset_name(&second.0) {
        (&first, &second)
    } else {
        (&second, &first)
    };
    assert!(names.contains(&asset_name(&kept.0)));
    assert!(manifest.parts.contains(&asset_name(&kept.0)));
    assert!(!names.contains(&asset_name(&dropped.0)), "over the cap");
    assert!(!manifest.parts.contains(&asset_name(&dropped.0)));
    assert_eq!(read_from(Cursor::new(out)).unwrap().document, c.document);
}

#[test]
fn carried_entries_count_their_comments_and_extra_fields() {
    // Two 10-byte orphan assets, one with a 60 KB comment and a 1 KB extra field, which the
    // raw copy keeps: a 1000-byte cap carries only the plain one, and with no cap the
    // reserved estimate still covers the whole archive.
    let plain = asset_name(&sha256_hex(b"plain"));
    let padded = asset_name(&sha256_hex(b"padded"));
    let bytes = with_unknown_object(&[(plain.clone(), vec![1_u8; 10])]);
    let bytes = {
        let mut z = ZipWriter::new_append(Cursor::new(bytes)).unwrap();
        let mut options = zip::write::FullFileOptions::default()
            .compression_method(CompressionMethod::Stored)
            .with_file_comment("c".repeat(60_000));
        options
            .add_extra_field(0x1234, [7_u8; 1000], false)
            .unwrap();
        z.start_file(padded.as_str(), options).unwrap();
        z.write_all(&[2_u8; 10]).unwrap();
        z.finish().unwrap().into_inner()
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cap.scln");
    std::fs::write(&path, &bytes).unwrap();
    let c = read(&path).unwrap();
    let encode = |cap| {
        let mut carry = Carry {
            from: open_existing(&path).unwrap(),
            document: c.document.id.unwrap(),
        };
        let mut estimate = 0;
        let out = write_archive(
            Cursor::new(Vec::new()),
            &c,
            &c.base,
            Some(&mut carry),
            cap,
            |_, n| estimate = n,
        )
        .unwrap()
        .into_inner();
        (entry_names(&out), out.len(), estimate)
    };
    let (names, _, _) = encode(1000);
    assert!(names.contains(&plain));
    assert!(!names.contains(&padded), "its comment is over the cap");
    let (names, len, estimate) = encode(MAX_CARRY_BYTES);
    assert!(names.contains(&plain) && names.contains(&padded));
    assert!(estimate >= len, "estimate {estimate} < archive {len}");
}

/// `contents()` with an unknown object, as a newer build wrote it, plus `extra` entries
/// (name, bytes), stored.
fn with_unknown_object(extra: &[(String, Vec<u8>)]) -> Vec<u8> {
    let bytes = rewrite(&archive(&contents()), |n, d| {
        Some(if n == DOCUMENT {
            let mut v: serde_json::Value = serde_json::from_slice(&d).unwrap();
            let objects = v["objects"].as_array_mut().unwrap();
            objects.push(serde_json::json!({"type": "sticker"}));
            serde_json::to_vec(&v).unwrap()
        } else {
            d
        })
    });
    let mut z = ZipWriter::new_append(Cursor::new(bytes)).unwrap();
    let stored = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .large_file(true);
    for (name, data) in extra {
        z.start_file(name.as_str(), stored).unwrap();
        z.write_all(data).unwrap();
    }
    z.finish().unwrap().into_inner()
}

/// Breaks the local header of entry `name` (its signature), leaving the central directory.
fn break_local_header(bytes: &mut [u8], name: &str) {
    let offset = {
        let mut a = ZipArchive::new(Cursor::new(&*bytes)).unwrap();
        let i = a.index_for_name(name).unwrap();
        a.by_index_raw(i).unwrap().header_start()
    };
    let at = usize::try_from(offset).unwrap();
    assert_eq!(&bytes[at..at + 4], b"PK\x03\x04");
    bytes[at] = b'X';
}

#[test]
fn damaged_or_oversized_entries_are_not_carried_and_never_fail_the_save() {
    // An asset to carry, one over the per-entry limit, one whose local header is broken, and
    // a broken entry that is no asset at all: the save keeps the first and drops the others.
    let keep = (asset_name(&sha256_hex(b"keep")), vec![1_u8; 100]);
    let huge = (
        asset_name(&sha256_hex(b"huge")),
        vec![2_u8; usize::try_from(MAX_ASSET_BYTES).unwrap() + 1],
    );
    let broken = (asset_name(&sha256_hex(b"broken")), vec![3_u8; 100]);
    let junk = ("junk.bin".to_owned(), vec![4_u8; 100]);
    let mut bytes =
        with_unknown_object(&[keep.clone(), huge.clone(), broken.clone(), junk.clone()]);
    break_local_header(&mut bytes, &broken.0);
    break_local_header(&mut bytes, &junk.0);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cap.scln");
    std::fs::write(&path, &bytes).unwrap();
    let c = read(&path).unwrap();
    let carry = Carry {
        from: open_existing(&path).unwrap(),
        document: c.document.id.unwrap(),
    };
    save_carrying(&path, &c, &c.base, Some(carry)).unwrap();
    let names = entry_names(&std::fs::read(&path).unwrap());
    assert!(names.contains(&keep.0));
    for gone in [&huge.0, &broken.0, &junk.0] {
        assert!(!names.contains(gone), "{gone}");
    }
    assert_eq!(read(&path).unwrap().document, c.document);
}

#[test]
fn an_asset_claiming_more_data_than_its_file_holds_is_not_carried() {
    // The asset's header is fine, but its central directory entry claims more data than the
    // file holds: copied raw, it would leave a damaged entry in the save. It is dropped.
    let asset = (asset_name(&sha256_hex(b"short")), vec![5_u8; 100]);
    let mut bytes = with_unknown_object(std::slice::from_ref(&asset));
    let central = bytes.windows(4).rposition(|w| w == b"PK\x01\x02").unwrap();
    let name_at = central + 46;
    assert_eq!(&bytes[name_at..name_at + asset.0.len()], asset.0.as_bytes());
    bytes[central + 20..central + 24].copy_from_slice(&(1_u32 << 24).to_le_bytes());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cap.scln");
    std::fs::write(&path, &bytes).unwrap();
    let c = read(&path).unwrap();
    let carry = Carry {
        from: open_existing(&path).unwrap(),
        document: c.document.id.unwrap(),
    };
    let new = save_new_carrying(dir.path(), "copy", &c, &c.base, Some(carry)).unwrap();
    assert!(!entry_names(&std::fs::read(&new).unwrap()).contains(&asset.0));
    assert_eq!(read(&new).unwrap().document, c.document);
}

#[test]
fn assets_are_not_carried_from_a_file_changed_in_place_after_it_was_opened() {
    // Another program rewrites the file in place (same handle) after it was opened: what the
    // carry would copy is no longer what was read, so the save is written without it.
    let asset = (asset_name(&sha256_hex(b"orphan")), vec![6_u8; 100]);
    let bytes = with_unknown_object(std::slice::from_ref(&asset));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cap.scln");
    std::fs::write(&path, &bytes).unwrap();
    let c = read(&path).unwrap();
    let carry = |path: &Path| Carry {
        from: open_existing(path).unwrap(),
        document: c.document.id.unwrap(),
    };
    let unchanged = save_new_carrying(dir.path(), "a", &c, &c.base, Some(carry(&path))).unwrap();
    assert!(entry_names(&std::fs::read(&unchanged).unwrap()).contains(&asset.0));
    let opened = carry(&path);
    {
        use std::io::Write as _;
        let mut f = std::fs::File::options().write(true).open(&path).unwrap();
        f.write_all(&vec![0_u8; bytes.len() / 2]).unwrap();
    }
    let new = save_new_carrying(dir.path(), "b", &c, &c.base, Some(opened)).unwrap();
    assert!(!entry_names(&std::fs::read(&new).unwrap()).contains(&asset.0));
    assert_eq!(read(&new).unwrap().document, c.document);
}

#[test]
fn fingerprints_change_with_the_stored_document_or_metadata_only() {
    let dir = tempfile::tempdir().unwrap();
    let c = contents();
    let path = save_new(dir.path(), "cap", &c, &c.base).unwrap();
    let before = fingerprint(&path).unwrap();
    assert_eq!(before, open_existing(&path).unwrap().fingerprint);
    assert_eq!(before.id, c.document.id);
    // Rewritten with the same content: the same fingerprint.
    std::fs::write(
        &path,
        rewrite(&std::fs::read(&path).unwrap(), |_, d| Some(d)),
    )
    .unwrap();
    assert_eq!(fingerprint(&path).unwrap(), before);
    // A change of the same length to the metadata (a tag) is seen.
    std::fs::write(
        &path,
        rewrite(&std::fs::read(&path).unwrap(), |n, d| {
            Some(if n == METADATA {
                String::from_utf8(d)
                    .unwrap()
                    .replace("billing", "banking")
                    .into_bytes()
            } else {
                d
            })
        }),
    )
    .unwrap();
    let after = fingerprint(&path).unwrap();
    assert_eq!(after.id, before.id);
    assert_ne!(after, before);
}

/// The decompressed bytes of entry `name`.
fn read_entry(bytes: &[u8], name: &str) -> Vec<u8> {
    let mut a = ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut out = Vec::new();
    a.by_name(name).unwrap().read_to_end(&mut out).unwrap();
    out
}

/// A 2×2 RGBA PNG carrying an ICC profile of `len` zero bytes (compressed in the file).
fn png_with_icc_profile(len: usize) -> Vec<u8> {
    let mut png = Vec::new();
    let mut encoder = image::codecs::png::PngEncoder::new(&mut png);
    image::ImageEncoder::set_icc_profile(&mut encoder, vec![0; len]).unwrap();
    encoder
        .write_image(&[255; 16], 2, 2, image::ExtendedColorType::Rgba8)
        .unwrap();
    png
}

#[test]
fn a_compressed_icc_profile_cannot_allocate_beyond_the_slack() {
    use image::ImageDecoder as _;
    // Under a megabyte in the file, 64 MiB once inflated: the png crate's own budget stops
    // inflating it at DECODE_SLACK, so the profile is dropped (png ignores that error).
    let bomb = png_with_icc_profile(64 << 20);
    assert!(bomb.len() < 1 << 20, "{} bytes", bomb.len());
    let started = std::time::Instant::now();
    let mut decoder = png_decoder(BASE, &bomb).unwrap();
    assert_eq!(decoder.icc_profile().unwrap(), None);
    assert!(decode_png(BASE, &bomb, Fit::Exact((2, 2))).is_ok());
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    // A profile within the slack is still read.
    let small = png_with_icc_profile(4096);
    let mut decoder = png_decoder(BASE, &small).unwrap();
    assert_eq!(decoder.icc_profile().unwrap().map(|p| p.len()), Some(4096));
}

#[test]
fn images_larger_than_the_slack_still_decode() {
    // 2100 × 2100 RGBA is about 17 MiB, more than DECODE_SLACK: the pixels are not part of the
    // png crate's own budget.
    let img = base(2100, 2100);
    let png = encode_png(&img).unwrap();
    let back = decode_png(BASE, &png, Fit::Exact((2100, 2100))).unwrap();
    assert_eq!(back, img);
}
