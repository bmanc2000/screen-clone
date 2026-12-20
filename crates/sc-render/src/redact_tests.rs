//! Redaction, magnifier, spotlight and effects tests.

use image::RgbaImage;
use sc_core::{
    Border, Color, Document, Effects, Object, ObjectKind, Padding, Point, Rect, Shadow, Size,
    StepSequence, TornEdge,
};

use crate::redact::{BlurSpec, MIN_BLOCK, MIN_BLUR};
use crate::{FontBook, Patches, PixelRect, flatten, premultiplied, render_region, to_straight};

/// One-pixel black and white checkerboard: every original pixel is 0 or 255.
fn checker(w: u32, h: u32) -> RgbaImage {
    RgbaImage::from_fn(w, h, |x, y| {
        let v = if (x + y) % 2 == 0 { 0 } else { 255 };
        image::Rgba([v, v, v, 255])
    })
}

fn blur(rect: Rect, radius: f32, pixelate: bool) -> Object {
    Object::new(ObjectKind::Blur {
        rect,
        radius,
        pixelate,
    })
}

/// Every pixel of `area` in `img` is grey, so none of the original black or white survives.
fn assert_redacted(img: &RgbaImage, area: PixelRect, what: &str) {
    for y in area.y..area.y + area.height {
        for x in area.x..area.x + area.width {
            let p = img.get_pixel(x, y).0;
            assert!(
                (40..=215).contains(&p[0]),
                "{what}: original pixel {p:?} at {x},{y}"
            );
        }
    }
}

#[test]
fn blur_and_pixelate_leave_no_original_pixel_whatever_the_settings() {
    let img = checker(60, 40);
    let rect = Rect::new(10.4, 5.6, 20.3, 12.2);
    let area = PixelRect::covering(rect, 60, 40).unwrap();
    for (radius, pixelate) in [
        (0.0, false),
        (1.0, false),
        (12.0, false),
        (0.0, true),
        (9.0, true),
    ] {
        let mut doc = Document::new(Size::new(60, 40));
        let mut o = blur(rect, radius, pixelate);
        // A faded redaction still hides everything.
        o.style.opacity = 0.1;
        doc.objects.push(o);
        let out = flatten(&doc, &img, &FontBook::bundled()).unwrap();
        assert_redacted(&out, area, &format!("radius {radius}, pixelate {pixelate}"));
        // Outside the area the image is untouched.
        assert_eq!(out.get_pixel(0, 0), img.get_pixel(0, 0));
        assert_eq!(out.get_pixel(40, 30), img.get_pixel(40, 30));
        // The editor's tiles show the same redaction.
        let pm = premultiplied(&img).unwrap();
        let full = PixelRect::covering(doc.visible_rect(), 60, 40).unwrap();
        let p = Patches::default();
        let tile = render_region(&doc, &pm, full, 1.0, &FontBook::bundled(), &p, &|_| true);
        assert_eq!(to_straight(&tile.unwrap()), out);
    }
}

#[test]
fn a_magnifier_shows_redacted_pixels_not_the_original() {
    let img = checker(80, 40);
    let mut doc = Document::new(Size::new(80, 40));
    doc.objects
        .push(blur(Rect::new(0.0, 0.0, 10.0, 10.0), 8.0, true));
    let mut lens = Object::new(ObjectKind::Magnify {
        source: Rect::new(2.0, 2.0, 6.0, 6.0),
        rect: Rect::new(40.0, 5.0, 24.0, 24.0),
        circle: false,
    });
    lens.style.stroke_width = 0.0;
    lens.style.shadow = false;
    // The lens sits below the blur in z-order; it must be redacted anyway.
    doc.objects.insert(0, lens);
    let out = flatten(&doc, &img, &FontBook::bundled()).unwrap();
    assert_redacted(
        &out,
        PixelRect {
            x: 44,
            y: 9,
            width: 16,
            height: 16,
        },
        "lens",
    );
    // Without the blur the lens shows the checkerboard, magnified 4×.
    doc.objects.pop();
    let out = flatten(&doc, &img, &FontBook::bundled()).unwrap();
    let (a, b) = (out.get_pixel(46, 11).0[0], out.get_pixel(50, 11).0[0]);
    assert!(a.abs_diff(b) > 200, "{a} vs {b}");
}

#[test]
fn spotlights_dim_only_outside_all_their_rectangles() {
    let img = RgbaImage::from_pixel(50, 20, image::Rgba([200, 200, 200, 255]));
    let mut doc = Document::new(Size::new(50, 20));
    for x in [5.0, 30.0] {
        doc.objects.push(Object::new(ObjectKind::Spotlight {
            rect: Rect::new(x, 5.0, 10.0, 10.0),
            dim: 0.5,
        }));
    }
    let out = flatten(&doc, &img, &FontBook::bundled()).unwrap();
    assert_eq!(out.get_pixel(10, 10).0[0], 200, "inside the first");
    assert_eq!(out.get_pixel(35, 10).0[0], 200, "inside the second");
    let dimmed = out.get_pixel(22, 10).0[0];
    assert!(
        (95..=105).contains(&dimmed),
        "outside dimmed once: {dimmed}"
    );
}

#[test]
fn callouts_and_steps_draw() {
    let img = RgbaImage::from_pixel(120, 80, image::Rgba([40, 40, 40, 255]));
    let mut doc = Document::new(Size::new(120, 80));
    let mut c = Object::new(ObjectKind::Callout {
        rect: Rect::new(10.0, 10.0, 60.0, 30.0),
        text: "Hi".into(),
        tail: Point::new(100.0, 70.0),
    });
    c.style = sc_core::StyleSlot::Callout.default_style();
    let mut s = Object::new(ObjectKind::Step {
        center: Point::new(100.0, 20.0),
        value: 3,
        sequence: StepSequence::UpperLetters,
    });
    s.style = sc_core::StyleSlot::Step.default_style();
    doc.objects = vec![c, s];
    let out = flatten(&doc, &img, &FontBook::bundled()).unwrap();
    assert_eq!(
        out.get_pixel(15, 35).0,
        [255, 255, 255, 255],
        "white bubble"
    );
    assert!(
        out.get_pixel(85, 58).0[0] > 200,
        "tail reaches toward the target"
    );
    assert_eq!(
        out.get_pixel(100, 10).0[..3],
        [0xE5, 0x48, 0x4D],
        "red badge"
    );
}

#[test]
fn effects_grow_the_output_to_the_documented_size() {
    let img = RgbaImage::from_pixel(40, 30, image::Rgba([10, 20, 30, 255]));
    let mut doc = Document::new(Size::new(40, 30));
    doc.scale = Some(0.5);
    doc.effects = Effects {
        padding: Some(Padding {
            size: 3,
            color: Color::WHITE,
        }),
        border: Some(Border {
            width: 2,
            color: Color::rgb(255, 0, 0),
        }),
        torn_edge: Some(TornEdge {
            depth: 4,
            ..TornEdge::default()
        }),
        shadow: Some(Shadow {
            offset_x: 3,
            offset_y: 3,
            blur: 4,
            color: Color::BLACK,
        }),
    };
    let out = flatten(&doc, &img, &FontBook::bundled()).unwrap();
    let want = doc.output_size();
    assert_eq!(out.dimensions(), (want.width, want.height));
    // Shadow margin: 1 px left and top, 7 right and bottom.
    assert_eq!(want, Size::new(20 + 10 + 8, 15 + 10 + 8));
    assert_eq!(out.get_pixel(0, 0).0[3], 0, "transparent corner");
    assert_eq!(out.get_pixel(2, 2).0, [255, 0, 0, 255], "border");
    assert_eq!(out.get_pixel(4, 4).0, [255, 255, 255, 255], "padding");
    assert_eq!(out.get_pixel(10, 10).0, [10, 20, 30, 255], "scaled image");
    // The bottom is torn: along the framed image's last row the red border is gone (the
    // shadow shows there instead).
    let bottom = 1 + 25 - 1;
    let gone = (1..31)
        .filter(|&x| out.get_pixel(x, bottom).0[0] < 128)
        .count();
    assert!(gone > 20, "{gone} torn pixels");
    // The shadow shows past the right edge.
    assert!(out.get_pixel(33, 20).0[3] > 0);
}

#[test]
fn the_preview_is_clear_over_the_image_and_drawn_around_it() {
    let fx = Effects {
        border: Some(Border {
            width: 4,
            color: Color::rgb(0, 0, 255),
        }),
        ..Effects::default()
    };
    let (pm, origin) = crate::effects::preview(20, 10, &fx, 1.0, Color::rgb(9, 9, 9)).unwrap();
    assert_eq!((pm.width(), pm.height(), origin), (28, 18, (4, 4)));
    assert_eq!(
        pm.pixel(10, 8).unwrap().alpha(),
        0,
        "image area is see-through"
    );
    assert_eq!(pm.pixel(1, 1).unwrap().blue(), 255, "border");
}

#[test]
fn highlights_darken_light_pixels_and_lighten_dark_ones() {
    for (bg, brighter) in [(240u8, false), (20u8, true)] {
        let img = RgbaImage::from_pixel(20, 10, image::Rgba([bg, bg, bg, 255]));
        let mut doc = Document::new(Size::new(20, 10));
        let mut o = Object::new(ObjectKind::Highlight {
            rect: Rect::new(0.0, 0.0, 20.0, 10.0),
        });
        o.style = sc_core::StyleSlot::Highlight.default_style();
        doc.objects.push(o);
        let out = flatten(&doc, &img, &FontBook::bundled()).unwrap();
        let b = out.get_pixel(5, 5).0[2];
        assert_eq!(b > bg, brighter, "{bg} -> {b}");
        assert_ne!(out.get_pixel(5, 5).0[1], bg, "visible on {bg}");
    }
}

#[test]
fn strengths_below_the_floors_are_raised_when_rendering() {
    for (pixelate, floor) in [(false, MIN_BLUR), (true, MIN_BLOCK)] {
        let weak = Object::new(ObjectKind::Blur {
            rect: Rect::new(2.0, 2.0, 20.0, 20.0),
            radius: 1.0,
            pixelate,
        });
        let at_floor = Object::new(ObjectKind::Blur {
            rect: Rect::new(2.0, 2.0, 20.0, 20.0),
            radius: floor,
            pixelate,
        });
        assert_eq!(BlurSpec::of(&weak, 64, 64), BlurSpec::of(&at_floor, 64, 64));
    }
    assert_eq!((MIN_BLUR, MIN_BLOCK), (10.0, 8.0));
}
