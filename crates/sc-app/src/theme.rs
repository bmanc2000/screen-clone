//! Dark and light egui themes built from the design tokens in `docs/ARCHITECTURE.md`.

use eframe::egui::{self, Color32, CornerRadius, Stroke, Theme, ThemePreference, Visuals};

/// One theme's design tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tokens {
    pub bg: Color32,
    pub surface: Color32,
    pub surface_2: Color32,
    pub border: Color32,
    pub text: Color32,
    pub text_muted: Color32,
    pub accent: Color32,
    pub danger: Color32,
}

const fn hex(v: u32) -> Color32 {
    let [_, r, g, b] = v.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

pub const DARK: Tokens = Tokens {
    bg: hex(0x0F_1115),
    surface: hex(0x17_1A21),
    surface_2: hex(0x1F_232C),
    border: hex(0x2A_2F3A),
    text: hex(0xE7_E9EE),
    text_muted: hex(0x9A_A3B2),
    accent: hex(0x8B_6CFF),
    danger: hex(0xF2_5C5C),
};

pub const LIGHT: Tokens = Tokens {
    bg: hex(0xF6_F7F9),
    surface: hex(0xFF_FFFF),
    surface_2: hex(0xEE_F0F4),
    border: hex(0xE2_E5EA),
    text: hex(0x14_171F),
    text_muted: hex(0x5B_6474),
    accent: hex(0x62_46EA),
    danger: hex(0xD9_3C3C),
};

pub fn tokens(theme: Theme) -> &'static Tokens {
    match theme {
        Theme::Dark => &DARK,
        Theme::Light => &LIGHT,
    }
}

/// `c` mixed towards `toward` by `t` (0–1), for hover and pressed states.
fn mix(c: Color32, toward: Color32, t: f32) -> Color32 {
    let lerp = |a: u8, b: u8| {
        let v = f32::from(a) + (f32::from(b) - f32::from(a)) * t;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        // 0..=255 by construction
        let v = v.round().clamp(0.0, 255.0) as u8;
        v
    };
    Color32::from_rgb(
        lerp(c.r(), toward.r()),
        lerp(c.g(), toward.g()),
        lerp(c.b(), toward.b()),
    )
}

/// egui visuals for `theme`.
pub fn visuals(theme: Theme) -> Visuals {
    let t = tokens(theme);
    let mut v = match theme {
        Theme::Dark => Visuals::dark(),
        Theme::Light => Visuals::light(),
    };
    let radius = CornerRadius::same(6);
    v.panel_fill = t.surface;
    v.window_fill = t.surface;
    v.window_stroke = Stroke::new(1.0, t.border);
    v.extreme_bg_color = t.bg;
    v.faint_bg_color = t.surface_2;
    v.text_edit_bg_color = Some(t.surface_2);
    v.hyperlink_color = t.accent;
    v.error_fg_color = t.danger;
    v.selection.bg_fill = t.accent.gamma_multiply(0.45);
    v.selection.stroke = Stroke::new(1.0, t.accent);
    v.window_corner_radius = CornerRadius::same(8);
    v.menu_corner_radius = radius;

    let w = &mut v.widgets;
    w.noninteractive.bg_fill = t.surface;
    w.noninteractive.weak_bg_fill = t.surface;
    w.noninteractive.bg_stroke = Stroke::new(1.0, t.border);
    w.noninteractive.fg_stroke = Stroke::new(1.0, t.text_muted);
    w.noninteractive.corner_radius = radius;

    w.inactive.bg_fill = t.surface_2;
    w.inactive.weak_bg_fill = t.surface_2;
    w.inactive.bg_stroke = Stroke::NONE;
    w.inactive.fg_stroke = Stroke::new(1.0, t.text);
    w.inactive.corner_radius = radius;

    let hover = mix(t.surface_2, t.text, 0.08);
    w.hovered.bg_fill = hover;
    w.hovered.weak_bg_fill = hover;
    w.hovered.bg_stroke = Stroke::new(1.0, t.border);
    w.hovered.fg_stroke = Stroke::new(1.5, t.text);
    w.hovered.corner_radius = radius;

    let pressed = mix(t.surface_2, t.accent, 0.35);
    w.active.bg_fill = pressed;
    w.active.weak_bg_fill = pressed;
    w.active.bg_stroke = Stroke::new(1.0, t.accent);
    w.active.fg_stroke = Stroke::new(2.0, t.text);
    w.active.corner_radius = radius;

    w.open.bg_fill = t.surface_2;
    w.open.weak_bg_fill = t.surface_2;
    w.open.bg_stroke = Stroke::new(1.0, t.border);
    w.open.fg_stroke = Stroke::new(1.0, t.text);
    w.open.corner_radius = radius;
    v
}

/// Installs both themes and follows Windows' light/dark setting.
pub fn install(ctx: &egui::Context) {
    ctx.set_visuals_of(Theme::Dark, visuals(Theme::Dark));
    ctx.set_visuals_of(Theme::Light, visuals(Theme::Light));
    ctx.set_theme(ThemePreference::System);
}

/// What the top bar's theme button cycles through.
pub fn next_preference(p: ThemePreference) -> ThemePreference {
    match p {
        ThemePreference::System => ThemePreference::Dark,
        ThemePreference::Dark => ThemePreference::Light,
        ThemePreference::Light => ThemePreference::System,
    }
}

pub fn preference_label(p: ThemePreference) -> &'static str {
    match p {
        ThemePreference::System => "Theme: follow Windows",
        ThemePreference::Dark => "Theme: dark",
        ThemePreference::Light => "Theme: light",
    }
}

/// `%APPDATA%\ScreenClone\theme.txt`, holding `system`, `dark` or `light`.
fn preference_path() -> Option<std::path::PathBuf> {
    directories::BaseDirs::new().map(|d| d.config_dir().join("ScreenClone").join("theme.txt"))
}

pub fn preference_name(p: ThemePreference) -> &'static str {
    match p {
        ThemePreference::System => "system",
        ThemePreference::Dark => "dark",
        ThemePreference::Light => "light",
    }
}

pub fn parse_preference(s: &str) -> Option<ThemePreference> {
    match s.trim() {
        "system" => Some(ThemePreference::System),
        "dark" => Some(ThemePreference::Dark),
        "light" => Some(ThemePreference::Light),
        _ => None,
    }
}

/// The saved theme preference, read at startup (a few bytes, before the first frame).
pub fn load_preference() -> Option<ThemePreference> {
    parse_preference(&std::fs::read_to_string(preference_path()?).ok()?)
}

/// Saves the preference on a background thread, so the UI never waits on the disk.
pub fn save_preference(p: ThemePreference) {
    let Some(path) = preference_path() else {
        return;
    };
    let spawned = std::thread::Builder::new()
        .name("save-theme".into())
        .spawn(move || {
            let written = path
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(&path, preference_name(p)));
            if let Err(e) = written {
                tracing::warn!(path = %path.display(), error = %e, "could not save the theme");
            }
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "could not save the theme");
    }
}

#[cfg(test)]
mod tests {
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

    /// Every text colour the themes produce is readable on every fill it is drawn on:
    /// 4.5:1 for body text (WCAG AA), 3:1 for muted hint text on panels.
    #[test]
    fn text_has_enough_contrast_on_every_fill_in_both_themes() {
        for theme in [Theme::Dark, Theme::Light] {
            let t = tokens(theme);
            for fill in [t.bg, t.surface, t.surface_2] {
                assert!(contrast(t.text, fill) >= 4.5, "{theme:?} text on {fill:?}");
                assert!(
                    contrast(t.text_muted, fill) >= 3.0,
                    "{theme:?} muted on {fill:?}"
                );
            }
            let v = visuals(theme);
            let w = &v.widgets;
            for (name, state) in [
                ("inactive", &w.inactive),
                ("hovered", &w.hovered),
                ("active", &w.active),
                ("open", &w.open),
            ] {
                let ratio = contrast(state.fg_stroke.color, state.bg_fill);
                assert!(ratio >= 4.5, "{theme:?} {name} button text: {ratio:.2}");
            }
        }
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
}
