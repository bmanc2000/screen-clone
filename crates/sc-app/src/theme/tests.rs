//! Theme tests: token values, WCAG contrast of every pair, and the raw-colour ban.

use eframe::egui::{Color32, Theme, ThemePreference};

use super::*;

#[test]
fn tokens_match_the_architecture_doc() {
    assert_eq!(DARK.bg, Color32::from_rgb(0x0F, 0x11, 0x15));
    assert_eq!(LIGHT.accent, Color32::from_rgb(0x62, 0x46, 0xEA));
}

#[test]
fn visuals_use_the_tokens() {
    let d = visuals(Theme::Dark);
    assert!(d.dark_mode);
    assert_eq!(d.panel_fill, DARK.surface);
    let l = visuals(Theme::Light);
    assert!(!l.dark_mode);
    assert_eq!(l.extreme_bg_color, LIGHT.bg);
}

/// WCAG 2.1 relative luminance of an opaque colour.
fn luminance(c: Color32) -> f64 {
    let ch = |v: u8| {
        let v = f64::from(v) / 255.0;
        if v <= 0.040_45 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * ch(c.r()) + 0.7152 * ch(c.g()) + 0.0722 * ch(c.b())
}

fn contrast(a: Color32, b: Color32) -> f64 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// `fg` (premultiplied, possibly translucent) painted over the opaque `bg`.
fn over(fg: Color32, bg: Color32) -> Color32 {
    let k = 255 - u16::from(fg.a());
    let ch = |f: u8, b: u8| {
        u8::try_from((u16::from(f) + (u16::from(b) * k + 127) / 255).min(255)).unwrap_or(255)
    };
    Color32::from_rgb(ch(fg.r(), bg.r()), ch(fg.g(), bg.g()), ch(fg.b(), bg.b()))
}

/// Every foreground/background pair the design system defines, in both themes. Text is held
/// to WCAG AA (4.5:1); muted and hint text, and non-text UI (focus ring, handles, toggles), to 3:1.
#[test]
#[allow(clippy::too_many_lines)] // one table of pairs
fn every_defined_pair_meets_wcag_aa_in_both_themes() {
    let mut failures = Vec::new();
    for theme in [Theme::Dark, Theme::Light] {
        let t = tokens(theme);
        let mut check = |name: &str, fg: Color32, bg: Color32, min: f64| {
            let ratio = contrast(fg, bg);
            if ratio < min {
                failures.push(format!("{theme:?} {name}: {ratio:.2} < {min}"));
            }
        };
        let panels = [
            ("bg", t.bg),
            ("surface", t.surface),
            ("surface_2", t.surface_2),
        ];
        for (n, fill) in panels {
            check(&format!("text on {n}"), t.text, fill, 4.5);
            check(&format!("text_muted on {n}"), t.text_muted, fill, 3.0);
            check(&format!("danger text on {n}"), t.danger, fill, 4.5);
            check(&format!("focus on {n}"), t.focus, fill, 3.0);
            check(&format!("accent on {n}"), t.accent, fill, 3.0);
            // Selected rows and buttons tint the panel with the accent.
            for a in [0.14, 0.18, 0.22] {
                let tint = over(t.accent.gamma_multiply(a), fill);
                check(&format!("text on accent {a} over {n}"), t.text, tint, 4.5);
                check(
                    &format!("accent_text on accent {a} over {n}"),
                    t.accent_text,
                    tint,
                    4.5,
                );
            }
            check(
                &format!("text on danger banner over {n}"),
                t.text,
                over(t.danger.gamma_multiply(0.18), fill),
                4.5,
            );
        }
        check("on_accent on accent", t.on_accent, t.accent, 4.5);
        check("on_danger on danger", t.on_danger, t.danger, 4.5);

        // Text drawn on the scrim, whatever lies under it.
        for (n, under) in [("white", Color32::WHITE), ("black", Color32::BLACK)] {
            check(
                &format!("on_scrim on scrim over {n}"),
                t.on_scrim,
                over(t.scrim, under),
                4.5,
            );
        }

        // Handles and toggles.
        check(
            "handle_fill on accent outline",
            t.handle_fill,
            t.accent,
            3.0,
        );
        check(
            "toggle knob on control_off",
            t.handle_fill,
            t.control_off,
            3.0,
        );
        check("toggle knob on accent", t.handle_fill, t.accent, 3.0);
        check("control_off on surface", t.control_off, t.surface, 3.0);

        // egui's widget states and text selection.
        let v = visuals(theme);
        let w = &v.widgets;
        for (name, state) in [
            ("inactive", &w.inactive),
            ("hovered", &w.hovered),
            ("active", &w.active),
            ("open", &w.open),
        ] {
            check(
                &format!("{name} widget text"),
                state.fg_stroke.color,
                state.bg_fill,
                4.5,
            );
        }
        check(
            "noninteractive text",
            w.noninteractive.fg_stroke.color,
            w.noninteractive.bg_fill,
            3.0,
        );
        check(
            "selection ring on surface",
            v.selection.stroke.color,
            t.surface,
            3.0,
        );
        for (n, fill) in [("surface", t.surface), ("surface_2", t.surface_2)] {
            check(
                &format!("text on selected text over {n}"),
                t.text,
                over(v.selection.bg_fill, fill),
                4.5,
            );
            check(
                &format!("selected label text over {n}"),
                v.selection.stroke.color,
                over(v.selection.bg_fill, fill),
                4.5,
            );
        }
    }
    assert!(
        failures.is_empty(),
        "contrast failures:\n{}",
        failures.join("\n")
    );
}

/// No UI file picks its own colours: they come from `theme` tokens, so every colour is in
/// the contrast test above. A line may opt out with a trailing `// colour-ok: <reason>`.
#[test]
fn ui_code_has_no_raw_colours() {
    fn files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if path.is_dir() {
                if name != "theme" && name != "tests" {
                    files(&path, out);
                }
            } else if path.extension().is_some_and(|e| e == "rs") && name != "tests.rs" {
                out.push(path);
            }
        }
    }
    let banned = ["Color32::from_", "Rgba::", "Hsva::", "hex_color!"];
    let mut found = Vec::new();
    let mut all = Vec::new();
    files(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut all,
    );
    assert!(all.len() > 10, "scanned too few files: {}", all.len());
    for path in all {
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            // Stop at an inline test module (they sit at the end of a file); a `#[cfg(test)]`
            // on a single test-only item higher up does not end the scan.
            let next = lines.get(i + 1).map_or("", |l| l.trim_start());
            if line.contains("#[cfg(test)]")
                && (next.starts_with("mod ") || next.starts_with("pub mod "))
            {
                break;
            }
            let code = line.split("//").next().unwrap_or("");
            let named = code
                .match_indices("Color32::")
                .any(|(at, m)| code[at + m.len()..].starts_with(|c: char| c.is_ascii_uppercase()));
            let raw = named || banned.iter().any(|b| code.contains(b));
            if raw && !line.contains("// colour-ok:") {
                found.push(format!("{}:{}: {}", path.display(), i + 1, line.trim()));
            }
        }
    }
    assert!(
        found.is_empty(),
        "raw colours in UI code (use a theme token, or add `// colour-ok: <reason>`):\n{}",
        found.join("\n")
    );
}

#[test]
fn preference_names_round_trip() {
    for p in [
        ThemePreference::System,
        ThemePreference::Dark,
        ThemePreference::Light,
    ] {
        assert_eq!(parse_preference(preference_name(p)), Some(p));
    }
    assert_eq!(parse_preference("dark\n"), Some(ThemePreference::Dark));
    assert_eq!(parse_preference("purple"), None);
}

#[test]
fn preference_cycle_visits_all_three() {
    let mut p = ThemePreference::System;
    let mut seen = vec![p];
    for _ in 0..2 {
        p = next_preference(p);
        seen.push(p);
    }
    assert_eq!(next_preference(p), ThemePreference::System);
    assert_eq!(seen.len(), 3);
    assert_ne!(seen[1], seen[2]);
}
