//! Dark and light egui themes built from the design tokens in `docs/ARCHITECTURE.md`.

use eframe::egui::{self, Color32, CornerRadius, Stroke, Theme, ThemePreference, Visuals};

mod components;
#[cfg(test)]
mod tests;

pub use components::{floating_frame, hint, muted, paint_pill, panel_frame, section_header};

/// One theme's design tokens, named by role. Colours that get drawn on a fill have an `on_`
/// partner chosen to be readable on it; `tests.rs` checks every such pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tokens {
    /// The window background behind panels.
    pub bg: Color32,
    /// Panels, windows and floating toolbars.
    pub surface: Color32,
    /// Inputs, buttons and hovered rows.
    pub surface_2: Color32,
    /// Hairlines and panel outlines (decoration, not a control's only boundary).
    pub border: Color32,
    pub text: Color32,
    /// Secondary and hint text.
    pub text_muted: Color32,
    pub accent: Color32,
    /// The accent as text or an icon on a pale accent tint (selected rows and buttons).
    pub accent_text: Color32,
    /// Text and icons on a solid `accent` fill.
    pub on_accent: Color32,
    pub danger: Color32,
    /// Text and icons on a solid `danger` fill.
    #[allow(dead_code)] // part of the pair set; no solid danger button exists yet
    pub on_danger: Color32,
    /// Keyboard-focus and selection outline.
    pub focus: Color32,
    /// Dim over the canvas outside a crop.
    pub scrim: Color32,
    /// Lines and handles drawn on top of `scrim` (and so on the image).
    pub on_scrim: Color32,
    /// The lighter dim over the frozen desktop in the capture overlay.
    pub backdrop: Color32,
    /// Fill of selection handles and toggle knobs (outlined with `accent`).
    pub handle_fill: Color32,
    /// An "off" toggle's track, which the knob must stand out from.
    pub control_off: Color32,
    /// The drop shadow under the canvas image.
    pub shadow: Color32,
    /// Pixel-grid lines over the magnifier's zoomed image.
    pub grid_line: Color32,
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
    accent_text: hex(0xAA_98FF),
    on_accent: hex(0x0F_1115),
    danger: hex(0xF2_5C5C),
    on_danger: hex(0x0F_1115),
    focus: hex(0x8B_6CFF),
    scrim: Color32::from_black_alpha(140),
    on_scrim: Color32::WHITE,
    backdrop: Color32::from_black_alpha(110),
    handle_fill: Color32::WHITE,
    control_off: hex(0x6B_7487),
    shadow: Color32::from_black_alpha(140),
    grid_line: Color32::from_rgba_premultiplied(40, 40, 40, 40),
};

pub const LIGHT: Tokens = Tokens {
    bg: hex(0xF6_F7F9),
    surface: hex(0xFF_FFFF),
    surface_2: hex(0xEE_F0F4),
    border: hex(0xE2_E5EA),
    text: hex(0x14_171F),
    text_muted: hex(0x5B_6474),
    accent: hex(0x62_46EA),
    accent_text: hex(0x53_38D0),
    on_accent: hex(0xFF_FFFF),
    danger: hex(0xC9_3232),
    on_danger: hex(0xFF_FFFF),
    focus: hex(0x62_46EA),
    scrim: Color32::from_black_alpha(140),
    on_scrim: Color32::WHITE,
    backdrop: Color32::from_black_alpha(110),
    handle_fill: Color32::WHITE,
    control_off: hex(0x7A_8394),
    shadow: Color32::from_black_alpha(50),
    grid_line: Color32::from_rgba_premultiplied(40, 40, 40, 40),
};

impl Tokens {
    /// A solid accent fill under the pointer: nudged away from the panel so `on_accent` keeps
    /// its contrast (lighter in the dark theme, darker in the light one).
    pub fn accent_hover(&self) -> Color32 {
        mix(self.accent, self.text, 0.12)
    }
}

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
    v.hyperlink_color = t.accent_text;
    v.error_fg_color = t.danger;
    v.selection.bg_fill = t.accent.gamma_multiply(0.45);
    // egui draws a selected label's text in `selection.stroke`, on the accent tint: it must be
    // body text, not `focus` (that gave 2.4:1 on the capture bar's selected "Region").
    v.selection.stroke = Stroke::new(1.0, t.text);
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

/// Applies a fixed scheme to `ui` and everything inside it, whatever the app's theme, and returns
/// its tokens. Any surface that paints its own fill (the capture overlay's toolbar, say) must
/// call this and take every colour inside it from the returned tokens, so its fill, text and
/// widgets always come from one scheme.
pub fn scoped(ui: &mut egui::Ui, theme: Theme) -> &'static Tokens {
    ui.set_visuals(visuals(theme));
    tokens(theme)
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
