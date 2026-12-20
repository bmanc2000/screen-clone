//! Golden-image tests: each scene is rendered with the bundled font and compared with a
//! checked-in PNG under `tests/golden/`. Re-record with `task golden:update`
//! (sets `SC_UPDATE_GOLDEN=1`) and review the changed images before committing.

use std::path::PathBuf;

use image::RgbaImage;
use sc_core::{
    Border, Color, Document, Effects, LineCap, Object, ObjectKind, Padding, Point, Rect, Shadow,
    ShapeKind, Size, StepSequence, Style, StyleSlot, TornEdge,
};
use sc_render::{FontBook, flatten};

/// Largest per-channel difference still counted as equal (anti-aliasing noise).
const CHANNEL_TOLERANCE: u8 = 3;
/// Share of pixels allowed to differ by more than that.
const MAX_BAD_FRACTION: f64 = 0.001;

/// A light, slightly textured background so blending and outlines are visible.
fn base(w: u32, h: u32) -> RgbaImage {
    RgbaImage::from_fn(w, h, |x, y| {
        let check = ((x / 16) + (y / 16)) % 2 == 0;
        let v = if check { 235 } else { 220 };
        image::Rgba([v, v, u8::try_from(200 + (x % 50)).unwrap(), 255])
    })
}

fn obj(kind: ObjectKind, style: Style) -> Object {
    Object {
        style,
        ..Object::new(kind)
    }
}

fn check(name: &str, doc: &Document) {
    let img = flatten(
        doc,
        &base(doc.canvas.width, doc.canvas.height),
        &FontBook::bundled(),
    )
    .expect("renders");
    compare(name, &img);
}

/// Compares `img` with `tests/golden/<name>.png`, or records it under `SC_UPDATE_GOLDEN`.
fn compare(name: &str, img: &RgbaImage) {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
    let path = dir.join(format!("{name}.png"));
    if std::env::var_os("SC_UPDATE_GOLDEN").is_some() {
        img.save(&path).expect("writing the golden image");
        return;
    }
    let want = image::open(&path)
        .unwrap_or_else(|e| panic!("{}: {e}; run `task golden:update`", path.display()))
        .to_rgba8();
    assert_eq!(img.dimensions(), want.dimensions(), "{name}: size");
    let bad = img
        .pixels()
        .zip(want.pixels())
        .filter(|(a, b)| {
            a.0.iter()
                .zip(b.0)
                .any(|(x, y)| x.abs_diff(y) > CHANNEL_TOLERANCE)
        })
        .count();
    #[allow(clippy::cast_precision_loss)]
    let fraction = bad as f64 / f64::from(img.width() * img.height());
    if fraction > MAX_BAD_FRACTION {
        let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.actual.png"));
        img.save(&out).expect("writing the actual image");
        panic!(
            "{name}: {bad} pixels differ (more than {:.2} %); actual image at {}",
            MAX_BAD_FRACTION * 100.0,
            out.display()
        );
    }
}

#[test]
fn arrows() {
    let mut doc = Document::new(Size::new(240, 160));
    let red = Style::default();
    let thick_blue = Style {
        stroke: Color::rgb(0x3B, 0x82, 0xF6),
        stroke_width: 8.0,
        start_cap: LineCap::Arrow,
        ..Style::default()
    };
    let no_outline = Style {
        stroke: Color::BLACK,
        stroke_width: 2.0,
        outline: None,
        start_cap: LineCap::Dot,
        ..Style::default()
    };
    doc.objects = vec![
        obj(
            ObjectKind::Arrow {
                start: Point::new(20.0, 20.0),
                end: Point::new(200.0, 40.0),
                control: None,
            },
            red,
        ),
        obj(
            ObjectKind::Arrow {
                start: Point::new(20.0, 140.0),
                end: Point::new(220.0, 120.0),
                control: Some(Point::new(110.0, 40.0)),
            },
            thick_blue,
        ),
        obj(
            ObjectKind::Line {
                start: Point::new(30.0, 70.0),
                end: Point::new(120.0, 100.0),
            },
            no_outline,
        ),
    ];
    check("arrows", &doc);
}

#[test]
fn shapes() {
    let mut doc = Document::new(Size::new(240, 160));
    let filled = Style {
        stroke: Color::rgb(0x22, 0xA0, 0x6B),
        fill: Color::rgba(0x22, 0xA0, 0x6B, 80),
        outline: None,
        ..Style::default()
    };
    let faded = Style {
        opacity: 0.5,
        stroke_width: 10.0,
        shadow: true,
        ..Style::default()
    };
    doc.objects = vec![
        obj(
            ObjectKind::Shape {
                rect: Rect::new(15.0, 15.0, 90.0, 60.0),
                shape: ShapeKind::Rectangle,
            },
            Style::default(),
        ),
        obj(
            ObjectKind::Shape {
                rect: Rect::new(130.0, 15.0, 95.0, 60.0),
                shape: ShapeKind::RoundedRectangle,
            },
            filled,
        ),
        obj(
            ObjectKind::Shape {
                rect: Rect::new(40.0, 85.0, 160.0, 60.0),
                shape: ShapeKind::Ellipse,
            },
            faded,
        ),
    ];
    check("shapes", &doc);
}

#[test]
fn text() {
    let mut doc = Document::new(Size::new(240, 140));
    let boxed = Style {
        stroke: Color::WHITE,
        fill: Color::rgb(0x62, 0x46, 0xEA),
        font_size: 16.0,
        ..Style::default()
    };
    let bold = Style {
        stroke: Color::BLACK,
        font_size: 22.0,
        bold: true,
        ..Style::default()
    };
    doc.objects = vec![
        obj(
            ObjectKind::Text {
                rect: Rect::new(10.0, 10.0, 220.0, 40.0),
                text: "Plain text, wrapped inside its box".into(),
            },
            Style {
                stroke: Color::ANNOTATION_RED,
                ..Style::default()
            },
        ),
        obj(
            ObjectKind::Text {
                rect: Rect::new(10.0, 70.0, 130.0, 60.0),
                text: "Boxed label\nsecond line".into(),
            },
            boxed,
        ),
        obj(
            ObjectKind::Text {
                rect: Rect::new(150.0, 80.0, 90.0, 40.0),
                text: "Bold".into(),
            },
            bold,
        ),
    ];
    check("text", &doc);
}

#[test]
fn crop_highlight_and_placeholders() {
    let mut doc = Document::new(Size::new(240, 160));
    doc.crop = Some(Rect::new(20.0, 10.0, 200.0, 140.0));
    doc.objects = vec![
        obj(
            ObjectKind::Highlight {
                rect: Rect::new(30.0, 20.0, 120.0, 24.0),
            },
            Style {
                stroke: Color::HIGHLIGHT_YELLOW,
                ..Style::default()
            },
        ),
        obj(
            ObjectKind::Blur {
                rect: Rect::new(40.0, 60.0, 80.0, 50.0),
                radius: 8.0,
                pixelate: false,
            },
            Style::default(),
        ),
        obj(
            ObjectKind::Pen {
                points: vec![
                    Point::new(140.0, 120.0),
                    Point::new(160.0, 90.0),
                    Point::new(190.0, 130.0),
                    Point::new(210.0, 70.0),
                ],
            },
            Style {
                stroke: Color::rgb(0x8B, 0x6C, 0xFF),
                outline: None,
                ..Style::default()
            },
        ),
    ];
    check("crop_highlight_placeholders", &doc);
}

/// A screenshot-like background in a light or dark theme: flat panels with rows of
/// "text" so blur, highlight and magnify have detail to work on.
fn themed_base(w: u32, h: u32, dark: bool) -> RgbaImage {
    RgbaImage::from_fn(w, h, |x, y| {
        let panel = x < w / 3;
        let (bg, ink) = match (dark, panel) {
            (false, false) => ([246, 247, 249], [20, 23, 31]),
            (false, true) => ([238, 240, 244], [91, 100, 116]),
            (true, false) => ([15, 17, 21], [231, 233, 238]),
            (true, true) => ([31, 35, 44], [154, 163, 178]),
        };
        let text_row = (y % 14) >= 4 && (y % 14) < 10;
        let glyph = (x * 7 + y * 13) % 11 < 4 && (x / 9) % 5 != 4;
        let c = if text_row && glyph { ink } else { bg };
        image::Rgba([c[0], c[1], c[2], 255])
    })
}

fn check_themed(name: &str, doc: &Document) {
    for (theme, dark) in [("light", false), ("dark", true)] {
        let img = themed_base(doc.canvas.width, doc.canvas.height, dark);
        compare(
            &format!("tool_{name}_{theme}"),
            &flatten(doc, &img, &FontBook::bundled()).expect("renders"),
        );
    }
}

/// One object per tool with that tool's default style, as the editor draws it.
fn styled(slot: StyleSlot, kind: ObjectKind) -> Object {
    obj(kind, slot.default_style())
}

#[test]
#[allow(clippy::too_many_lines)] // one scene per tool, listed in full
fn every_tool_with_its_default_style_in_both_themes() {
    let rect = |x, y, w, h| Rect::new(x, y, w, h);
    let p = Point::new;
    let scenes: Vec<(&str, Vec<Object>)> = vec![
        (
            "arrow",
            vec![
                styled(
                    StyleSlot::Arrow,
                    ObjectKind::Arrow {
                        start: p(20.0, 90.0),
                        end: p(150.0, 25.0),
                        control: None,
                    },
                ),
                styled(
                    StyleSlot::Arrow,
                    ObjectKind::Arrow {
                        start: p(20.0, 40.0),
                        end: p(160.0, 95.0),
                        control: Some(p(60.0, 110.0)),
                    },
                ),
            ],
        ),
        (
            "shape",
            vec![
                styled(
                    StyleSlot::Shape,
                    ObjectKind::Shape {
                        rect: rect(15.0, 15.0, 70.0, 50.0),
                        shape: ShapeKind::Rectangle,
                    },
                ),
                styled(
                    StyleSlot::Shape,
                    ObjectKind::Shape {
                        rect: rect(95.0, 40.0, 70.0, 55.0),
                        shape: ShapeKind::Ellipse,
                    },
                ),
            ],
        ),
        (
            "text",
            vec![styled(
                StyleSlot::Text,
                ObjectKind::Text {
                    rect: rect(15.0, 30.0, 150.0, 40.0),
                    text: "Label".into(),
                },
            )],
        ),
        (
            "callout",
            vec![styled(
                StyleSlot::Callout,
                ObjectKind::Callout {
                    rect: rect(60.0, 10.0, 110.0, 46.0),
                    text: "Click here".into(),
                    tail: p(25.0, 95.0),
                },
            )],
        ),
        (
            "step",
            vec![
                styled(
                    StyleSlot::Step,
                    ObjectKind::Step {
                        center: p(35.0, 35.0),
                        value: 1,
                        sequence: StepSequence::Numbers,
                    },
                ),
                styled(
                    StyleSlot::Step,
                    ObjectKind::Step {
                        center: p(90.0, 55.0),
                        value: 12,
                        sequence: StepSequence::Numbers,
                    },
                ),
                styled(
                    StyleSlot::Step,
                    ObjectKind::Step {
                        center: p(145.0, 75.0),
                        value: 2,
                        sequence: StepSequence::UpperLetters,
                    },
                ),
            ],
        ),
        (
            "highlight",
            vec![styled(
                StyleSlot::Highlight,
                ObjectKind::Highlight {
                    rect: rect(10.0, 30.0, 160.0, 14.0),
                },
            )],
        ),
        (
            "blur",
            vec![
                styled(
                    StyleSlot::Blur,
                    ObjectKind::Blur {
                        rect: rect(10.0, 10.0, 75.0, 90.0),
                        radius: 12.0,
                        pixelate: false,
                    },
                ),
                styled(
                    StyleSlot::Blur,
                    ObjectKind::Blur {
                        rect: rect(95.0, 10.0, 75.0, 90.0),
                        radius: 12.0,
                        pixelate: true,
                    },
                ),
            ],
        ),
        (
            "spotlight",
            vec![styled(
                StyleSlot::Spotlight,
                ObjectKind::Spotlight {
                    rect: rect(50.0, 25.0, 80.0, 50.0),
                    dim: 0.6,
                },
            )],
        ),
        (
            "magnify",
            vec![
                styled(
                    StyleSlot::Magnify,
                    ObjectKind::Magnify {
                        source: rect(10.0, 30.0, 25.0, 25.0),
                        rect: rect(45.0, 15.0, 60.0, 60.0),
                        circle: true,
                    },
                ),
                styled(
                    StyleSlot::Magnify,
                    ObjectKind::Magnify {
                        source: rect(70.0, 85.0, 20.0, 15.0),
                        rect: rect(115.0, 30.0, 56.0, 42.0),
                        circle: false,
                    },
                ),
            ],
        ),
        (
            "pen",
            vec![styled(
                StyleSlot::Pen,
                ObjectKind::Pen {
                    points: vec![
                        p(15.0, 80.0),
                        p(40.0, 30.0),
                        p(70.0, 75.0),
                        p(100.0, 25.0),
                        p(130.0, 80.0),
                        p(165.0, 30.0),
                    ],
                },
            )],
        ),
    ];
    assert_eq!(scenes.len(), StyleSlot::ALL.len(), "one scene per tool");
    for (name, objects) in scenes {
        let mut doc = Document::new(Size::new(180, 110));
        doc.objects = objects;
        check_themed(name, &doc);
    }
}

#[test]
fn effects_in_both_themes() {
    let mut doc = Document::new(Size::new(240, 140));
    doc.scale = Some(0.75);
    doc.objects.push(styled(
        StyleSlot::Arrow,
        ObjectKind::Arrow {
            start: Point::new(30.0, 110.0),
            end: Point::new(200.0, 30.0),
            control: None,
        },
    ));
    doc.effects = Effects {
        padding: Some(Padding {
            size: 6,
            color: Color::WHITE,
        }),
        border: Some(Border {
            width: 3,
            color: Color::rgb(0x11, 0x11, 0x11),
        }),
        torn_edge: Some(TornEdge {
            right: true,
            bottom: true,
            depth: 8,
            ..TornEdge::default()
        }),
        shadow: Some(Shadow::default()),
    };
    check_themed("effects", &doc);
}
