//! What the capture overlay is doing, with no UI types, so every interaction can be unit-tested.
//!
//! All coordinates are physical virtual-desktop pixels. The egui layer converts pointer positions
//! with [`sc_capture::MonitorMapping`], feeds them in here, and draws what the queries return.

use std::time::Duration;

use sc_capture::geometry::clamp_point;
use sc_capture::{PxPoint, PxRect, Snapshot};

/// A press and release closer than this many pixels on both axes is a click, not a drag.
pub const CLICK_SLOP: u32 = 3;

/// How long the toolbar's delay button waits before freezing the screen again.
pub const DELAY: Duration = Duration::from_secs(3);

/// What a plain click picks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tool {
    /// Drag a region; a click without dragging takes the window under the cursor.
    #[default]
    Region,
    /// Only whole windows: dragging is ignored.
    Window,
}

/// The eight resize handles around a selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Handle {
    NorthWest,
    North,
    NorthEast,
    East,
    SouthEast,
    South,
    SouthWest,
    West,
}

impl Handle {
    pub const ALL: [Handle; 8] = [
        Handle::NorthWest,
        Handle::North,
        Handle::NorthEast,
        Handle::East,
        Handle::SouthEast,
        Handle::South,
        Handle::SouthWest,
        Handle::West,
    ];

    fn moves_left(self) -> bool {
        matches!(self, Handle::NorthWest | Handle::West | Handle::SouthWest)
    }
    fn moves_right(self) -> bool {
        matches!(self, Handle::NorthEast | Handle::East | Handle::SouthEast)
    }
    fn moves_top(self) -> bool {
        matches!(self, Handle::NorthWest | Handle::North | Handle::NorthEast)
    }
    fn moves_bottom(self) -> bool {
        matches!(self, Handle::SouthWest | Handle::South | Handle::SouthEast)
    }

    /// Where this handle sits on `r`.
    pub fn position(self, r: &PxRect) -> PxPoint {
        let (l, t, rt, b) = (r.x, r.y, r.right(), r.bottom());
        let cx = l + (rt - l) / 2;
        let cy = t + (b - t) / 2;
        match self {
            Handle::NorthWest => PxPoint::new(l, t),
            Handle::North => PxPoint::new(cx, t),
            Handle::NorthEast => PxPoint::new(rt, t),
            Handle::East => PxPoint::new(rt, cy),
            Handle::SouthEast => PxPoint::new(rt, b),
            Handle::South => PxPoint::new(cx, b),
            Handle::SouthWest => PxPoint::new(l, b),
            Handle::West => PxPoint::new(l, cy),
        }
    }
}

/// Keys the overlay reacts to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Left,
    Right,
    Up,
    Down,
    Enter,
    Space,
    Escape,
}

/// Toolbar buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarAction {
    Region,
    Window,
    Fullscreen,
    AllMonitors,
    Delay,
    ToggleCursor,
}

/// How the overlay ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Capture these desktop pixels.
    Accept(PxRect),
    Cancel,
    /// Close, wait, then freeze the screen again and reopen.
    Retake {
        delay: Duration,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Drag {
    None,
    /// A new region from `anchor` to the pointer. `had_selection` makes a click clear it.
    Creating {
        anchor: PxPoint,
        had_selection: bool,
    },
    Moving {
        origin: PxRect,
        grab: PxPoint,
    },
    Resizing {
        handle: Handle,
        origin: PxRect,
        grab: PxPoint,
    },
}

/// The overlay's state for one capture.
#[derive(Debug, Clone)]
pub struct OverlayState {
    desktop: PxRect,
    monitors: Vec<PxRect>,
    /// Front-most first.
    windows: Vec<PxRect>,
    tool: Tool,
    include_cursor: bool,
    pointer: Option<PxPoint>,
    selection: Option<PxRect>,
    drag: Drag,
    outcome: Option<Outcome>,
}

impl OverlayState {
    /// State over the given monitors and windows (front-most first). `monitors` must not be empty;
    /// the first one is used when the pointer position is unknown.
    pub fn new(monitors: Vec<PxRect>, windows: Vec<PxRect>) -> Self {
        let desktop = monitors
            .iter()
            .copied()
            .reduce(|a, b| a.union(&b))
            .unwrap_or_default();
        Self {
            desktop,
            monitors,
            windows,
            tool: Tool::default(),
            include_cursor: false,
            pointer: None,
            selection: None,
            drag: Drag::None,
            outcome: None,
        }
    }

    pub fn from_snapshot(s: &Snapshot) -> Self {
        let mut state = Self::new(
            s.frames().iter().map(|f| f.monitor.rect).collect(),
            s.windows().iter().map(|w| w.rect).collect(),
        );
        state.pointer = s.cursor();
        state
    }

    /// Carries the user's choices over to a new capture.
    #[must_use]
    pub fn with_options(mut self, tool: Tool, include_cursor: bool) -> Self {
        self.tool = tool;
        self.include_cursor = include_cursor;
        self
    }

    // ---- queries -------------------------------------------------------------------------

    pub fn tool(&self) -> Tool {
        self.tool
    }
    pub fn include_cursor(&self) -> bool {
        self.include_cursor
    }
    pub fn pointer(&self) -> Option<PxPoint> {
        self.pointer
    }
    /// The committed selection, if any (not the one being dragged).
    pub fn selection(&self) -> Option<PxRect> {
        self.selection
    }

    /// The rectangle to draw: the one being dragged, or else the committed selection.
    pub fn current_rect(&self) -> Option<PxRect> {
        match (self.drag, self.pointer) {
            (Drag::Creating { anchor, .. }, Some(p)) if self.is_drag(anchor, p) => {
                Some(self.span(anchor, p))
            }
            (Drag::Moving { origin, grab }, Some(p)) => Some(self.moved(origin, grab, p)),
            (
                Drag::Resizing {
                    handle,
                    origin,
                    grab,
                },
                Some(p),
            ) => Some(self.resized(handle, origin, grab, p)),
            _ => self.selection,
        }
    }

    /// The window to highlight: only while nothing is selected or being dragged.
    pub fn hovered_window(&self) -> Option<PxRect> {
        if self.selection.is_some() || self.drag != Drag::None {
            return None;
        }
        self.pointer.and_then(|p| self.window_at(p))
    }

    /// True while the pointer button is held on the overlay.
    pub fn is_dragging(&self) -> bool {
        self.drag != Drag::None
    }

    /// The magnifier helps place corners, so it shows until a region is settled.
    pub fn show_magnifier(&self) -> bool {
        self.pointer.is_some()
            && (self.selection.is_none()
                || matches!(self.drag, Drag::Creating { .. } | Drag::Resizing { .. }))
    }

    /// The handle within `radius` pixels of `p`, if a selection exists.
    pub fn handle_at(&self, p: PxPoint, radius: u32) -> Option<Handle> {
        let sel = self.selection?;
        Handle::ALL.into_iter().find(|h| {
            let hp = h.position(&sel);
            hp.x.abs_diff(p.x) <= radius && hp.y.abs_diff(p.y) <= radius
        })
    }

    /// The monitor under `p`, or the nearest one.
    pub fn monitor_at(&self, p: PxPoint) -> PxRect {
        self.monitors
            .iter()
            .copied()
            .min_by_key(|m| {
                let c = clamp_point(p, m);
                u64::from(c.x.abs_diff(p.x)).pow(2) + u64::from(c.y.abs_diff(p.y)).pow(2)
            })
            .unwrap_or(self.desktop)
    }

    /// The front-most window containing `p`, clamped to the desktop.
    pub fn window_at(&self, p: PxPoint) -> Option<PxRect> {
        self.windows
            .iter()
            .find(|w| w.contains(p))
            .and_then(|w| w.intersect(&self.desktop))
    }

    /// The final result, once the overlay is done. Further input is ignored after this.
    pub fn outcome(&self) -> Option<Outcome> {
        self.outcome
    }

    // ---- input ---------------------------------------------------------------------------

    pub fn pointer_moved(&mut self, p: PxPoint) {
        self.pointer = Some(p);
    }

    /// Primary button down at `p`. `grab_radius` is the handle hit size in physical pixels.
    pub fn pointer_pressed(&mut self, p: PxPoint, grab_radius: u32) {
        if self.outcome.is_some() {
            return;
        }
        self.pointer = Some(p);
        // In a selection too small to fit handles without them covering it, a press inside moves
        // it; otherwise handles win over moving.
        let inside = self.selection.filter(|s| s.contains(p));
        let small = inside.is_some_and(|s| s.width.min(s.height) <= grab_radius.saturating_mul(4));
        self.drag = if let Some(sel) = inside.filter(|_| small) {
            Drag::Moving {
                origin: sel,
                grab: p,
            }
        } else if let Some(handle) = self.handle_at(p, grab_radius) {
            Drag::Resizing {
                handle,
                origin: self.selection.unwrap_or_default(),
                grab: p,
            }
        } else if let Some(sel) = self.selection.filter(|s| s.contains(p)) {
            Drag::Moving {
                origin: sel,
                grab: p,
            }
        } else {
            Drag::Creating {
                anchor: self.clamp(p),
                had_selection: self.selection.is_some(),
            }
        };
    }

    /// Primary button up at `p`.
    pub fn pointer_released(&mut self, p: PxPoint) {
        if self.outcome.is_some() {
            return;
        }
        self.pointer = Some(p);
        let drag = std::mem::replace(&mut self.drag, Drag::None);
        match drag {
            Drag::None => {}
            Drag::Creating {
                anchor,
                had_selection,
            } => {
                if self.tool == Tool::Region && self.is_drag(anchor, p) {
                    let r = self.span(anchor, p);
                    self.selection = (!r.is_empty()).then_some(r);
                } else if had_selection {
                    self.selection = None;
                } else if let Some(w) = self.window_at(p) {
                    self.accept(w);
                }
            }
            Drag::Moving { origin, grab } => self.selection = Some(self.moved(origin, grab, p)),
            Drag::Resizing {
                handle,
                origin,
                grab,
            } => {
                let r = self.resized(handle, origin, grab, p);
                self.selection = (!r.is_empty()).then_some(r);
            }
        }
    }

    /// A double click inside the selection accepts it.
    pub fn double_clicked(&mut self, p: PxPoint) {
        if let Some(sel) = self.selection.filter(|s| s.contains(p)) {
            self.drag = Drag::None;
            self.accept(sel);
        }
    }

    /// A key press. `shift` makes arrow nudges 10 px instead of 1.
    pub fn key(&mut self, key: Key, shift: bool) {
        if self.outcome.is_some() {
            return;
        }
        let step = if shift { 10 } else { 1 };
        match key {
            Key::Left => self.nudge(-step, 0),
            Key::Right => self.nudge(step, 0),
            Key::Up => self.nudge(0, -step),
            Key::Down => self.nudge(0, step),
            Key::Enter => {
                if let Some(sel) = self.selection {
                    self.accept(sel);
                }
            }
            Key::Space => self.accept_monitor_under_pointer(),
            Key::Escape => self.outcome = Some(Outcome::Cancel),
        }
    }

    pub fn toolbar(&mut self, action: ToolbarAction) {
        if self.outcome.is_some() {
            return;
        }
        match action {
            ToolbarAction::Region => self.tool = Tool::Region,
            ToolbarAction::Window => {
                self.tool = Tool::Window;
                self.selection = None;
            }
            ToolbarAction::Fullscreen => self.accept_monitor_under_pointer(),
            ToolbarAction::AllMonitors => self.accept(self.desktop),
            ToolbarAction::Delay => self.outcome = Some(Outcome::Retake { delay: DELAY }),
            ToolbarAction::ToggleCursor => self.include_cursor = !self.include_cursor,
        }
    }

    // ---- helpers -------------------------------------------------------------------------

    fn accept(&mut self, r: PxRect) {
        let r = r.clamp_to(&self.desktop);
        if !r.is_empty() {
            self.outcome = Some(Outcome::Accept(r));
        }
    }

    fn accept_monitor_under_pointer(&mut self) {
        let m = match self.pointer {
            Some(p) => self.monitor_at(p),
            None => self.monitors.first().copied().unwrap_or(self.desktop),
        };
        self.accept(m);
    }

    fn nudge(&mut self, dx: i32, dy: i32) {
        if self.drag != Drag::None {
            return;
        }
        if let Some(sel) = self.selection {
            self.selection = Some(sel.translate(dx, dy).shift_inside(&self.desktop));
        }
    }

    /// The pointer pixel, clamped to the desktop's pixels.
    fn clamp(&self, p: PxPoint) -> PxPoint {
        clamp_point(p, &self.desktop)
    }

    /// The region a drag from pixel `anchor` to pixel `p` selects. Both end pixels are included,
    /// whichever way the drag goes, so corner-to-corner covers the whole desktop.
    fn span(&self, anchor: PxPoint, p: PxPoint) -> PxRect {
        let (a, b) = (self.clamp(anchor), self.clamp(p));
        PxRect::from_edges(
            a.x.min(b.x),
            a.y.min(b.y),
            a.x.max(b.x) + 1,
            a.y.max(b.y) + 1,
        )
    }

    fn is_drag(&self, anchor: PxPoint, p: PxPoint) -> bool {
        let p = self.clamp(p);
        anchor.x.abs_diff(p.x) >= CLICK_SLOP || anchor.y.abs_diff(p.y) >= CLICK_SLOP
    }

    fn moved(&self, origin: PxRect, grab: PxPoint, p: PxPoint) -> PxRect {
        origin
            .translate(p.x - grab.x, p.y - grab.y)
            .shift_inside(&self.desktop)
    }

    fn resized(&self, handle: Handle, origin: PxRect, grab: PxPoint, to: PxPoint) -> PxRect {
        let (dx, dy) = (to.x - grab.x, to.y - grab.y);
        let mut left = origin.x;
        let mut top = origin.y;
        let mut right = origin.right();
        let mut bottom = origin.bottom();
        if handle.moves_left() {
            left += dx;
        }
        if handle.moves_right() {
            right += dx;
        }
        if handle.moves_top() {
            top += dy;
        }
        if handle.moves_bottom() {
            bottom += dy;
        }
        let desk = self.desktop;
        PxRect::from_edges(
            left.clamp(desk.x, desk.right()),
            top.clamp(desk.y, desk.bottom()),
            right.clamp(desk.x, desk.right()),
            bottom.clamp(desk.y, desk.bottom()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const R: u32 = 4;

    /// Two 100x100 monitors side by side; a window at front over a larger one.
    fn state() -> OverlayState {
        OverlayState::new(
            vec![PxRect::new(0, 0, 100, 100), PxRect::new(100, 0, 100, 100)],
            vec![PxRect::new(20, 20, 10, 10), PxRect::new(10, 10, 50, 50)],
        )
    }

    fn drag(s: &mut OverlayState, from: (i32, i32), to: (i32, i32)) {
        s.pointer_pressed(PxPoint::new(from.0, from.1), R);
        s.pointer_moved(PxPoint::new(to.0, to.1));
        s.pointer_released(PxPoint::new(to.0, to.1));
    }

    /// A state with the selection `from..to` (`to` exclusive), made by dragging to the last pixel.
    fn selected(from: (i32, i32), to: (i32, i32)) -> OverlayState {
        let mut s = state();
        drag(&mut s, from, (to.0 - 1, to.1 - 1));
        s
    }

    #[test]
    fn drag_creates_a_normalised_selection_and_shows_it_live() {
        let mut s = state();
        s.pointer_pressed(PxPoint::new(80, 60), R);
        s.pointer_moved(PxPoint::new(30, 40));
        assert_eq!(s.current_rect(), Some(PxRect::new(30, 40, 51, 21)));
        assert_eq!(s.selection(), None, "not committed until release");
        s.pointer_released(PxPoint::new(30, 40));
        assert_eq!(s.selection(), Some(PxRect::new(30, 40, 51, 21)));
        assert_eq!(s.outcome(), None);
    }

    #[test]
    fn drag_across_monitors_and_off_the_desktop_is_clamped() {
        let mut s = state();
        drag(&mut s, (50, 50), (500, -40));
        assert_eq!(s.selection(), Some(PxRect::new(50, 0, 150, 51)));
    }

    #[test]
    fn corner_to_corner_drag_covers_every_pixel_in_both_directions() {
        let mut s = state();
        drag(&mut s, (0, 0), (199, 99));
        assert_eq!(s.selection(), Some(PxRect::new(0, 0, 200, 100)));
        let mut s = state();
        drag(&mut s, (199, 99), (0, 0));
        assert_eq!(s.selection(), Some(PxRect::new(0, 0, 200, 100)));
    }

    #[test]
    fn reverse_drag_keeps_the_anchor_pixel() {
        let mut s = state();
        drag(&mut s, (50, 50), (40, 45));
        assert_eq!(s.selection(), Some(PxRect::new(40, 45, 11, 6)));
        let mut s = state();
        drag(&mut s, (40, 45), (50, 50));
        assert_eq!(s.selection(), Some(PxRect::new(40, 45, 11, 6)));
    }

    #[test]
    fn small_selection_moves_instead_of_resizing() {
        let mut s = selected((10, 10), (16, 16)); // 6x6, smaller than 4 x grab radius
        drag(&mut s, (15, 15), (25, 25)); // near the SE handle but inside
        assert_eq!(s.selection(), Some(PxRect::new(20, 20, 6, 6)));
    }

    #[test]
    fn click_takes_the_front_most_window() {
        let mut s = state();
        assert_eq!(
            s.hovered_window(),
            None,
            "no pointer yet means nothing to highlight"
        );
        s.pointer_moved(PxPoint::new(22, 22));
        assert_eq!(s.hovered_window(), Some(PxRect::new(20, 20, 10, 10)));
        s.pointer_pressed(PxPoint::new(22, 22), R);
        s.pointer_released(PxPoint::new(23, 23)); // within the click slop
        assert_eq!(
            s.outcome(),
            Some(Outcome::Accept(PxRect::new(20, 20, 10, 10)))
        );
    }

    #[test]
    fn click_on_bare_desktop_does_nothing() {
        let mut s = state();
        s.pointer_pressed(PxPoint::new(150, 90), R);
        s.pointer_released(PxPoint::new(150, 90));
        assert_eq!(s.outcome(), None);
        assert_eq!(s.selection(), None);
    }

    #[test]
    fn click_outside_a_selection_clears_it_instead_of_taking_a_window() {
        let mut s = selected((60, 60), (90, 90));
        s.pointer_pressed(PxPoint::new(22, 22), R);
        s.pointer_released(PxPoint::new(22, 22));
        assert_eq!(s.selection(), None);
        assert_eq!(s.outcome(), None);
    }

    #[test]
    fn window_tool_ignores_drags() {
        let mut s = state();
        s.toolbar(ToolbarAction::Window);
        drag(&mut s, (15, 15), (90, 90));
        assert_eq!(s.selection(), None);
        // The release point decides which window is taken.
        assert_eq!(
            s.outcome(),
            None,
            "(90, 90) is over no window, so nothing is taken"
        );
        drag(&mut s, (15, 15), (40, 40));
        assert_eq!(
            s.outcome(),
            Some(Outcome::Accept(PxRect::new(10, 10, 50, 50)))
        );
    }

    #[test]
    fn hover_highlight_hides_while_a_selection_exists() {
        let mut s = selected((60, 60), (90, 90));
        s.pointer_moved(PxPoint::new(22, 22));
        assert_eq!(s.hovered_window(), None);
    }

    #[test]
    fn arrows_nudge_by_one_and_shift_arrows_by_ten() {
        let mut s = selected((10, 10), (30, 30));
        s.key(Key::Right, false);
        s.key(Key::Down, false);
        assert_eq!(s.selection(), Some(PxRect::new(11, 11, 20, 20)));
        s.key(Key::Left, true);
        s.key(Key::Up, true);
        assert_eq!(s.selection(), Some(PxRect::new(1, 1, 20, 20)));
        s.key(Key::Left, true);
        assert_eq!(
            s.selection(),
            Some(PxRect::new(0, 1, 20, 20)),
            "clamped at the edge"
        );
    }

    #[test]
    fn nudge_stops_at_the_far_edge_of_the_desktop() {
        let mut s = selected((170, 50), (200, 60));
        s.key(Key::Right, true);
        assert_eq!(s.selection(), Some(PxRect::new(170, 50, 30, 10)));
    }

    #[test]
    fn arrows_without_selection_do_nothing() {
        let mut s = state();
        s.key(Key::Right, true);
        assert_eq!(s.selection(), None);
        assert_eq!(s.outcome(), None);
    }

    #[test]
    fn enter_accepts_selection_only_when_there_is_one() {
        let mut s = state();
        s.key(Key::Enter, false);
        assert_eq!(s.outcome(), None);
        let mut s = selected((10, 10), (30, 40));
        s.key(Key::Enter, false);
        assert_eq!(
            s.outcome(),
            Some(Outcome::Accept(PxRect::new(10, 10, 20, 30)))
        );
    }

    #[test]
    fn space_takes_the_monitor_under_the_pointer() {
        let mut s = state();
        s.pointer_moved(PxPoint::new(150, 50));
        s.key(Key::Space, false);
        assert_eq!(
            s.outcome(),
            Some(Outcome::Accept(PxRect::new(100, 0, 100, 100)))
        );
    }

    #[test]
    fn space_without_pointer_takes_the_first_monitor() {
        let mut s = state();
        s.key(Key::Space, false);
        assert_eq!(
            s.outcome(),
            Some(Outcome::Accept(PxRect::new(0, 0, 100, 100)))
        );
    }

    #[test]
    fn escape_cancels_and_freezes_further_input() {
        let mut s = selected((10, 10), (30, 30));
        s.key(Key::Escape, false);
        assert_eq!(s.outcome(), Some(Outcome::Cancel));
        s.key(Key::Enter, false);
        s.toolbar(ToolbarAction::AllMonitors);
        assert_eq!(s.outcome(), Some(Outcome::Cancel));
    }

    #[test]
    fn double_click_inside_selection_accepts() {
        let mut s = selected((10, 10), (30, 30));
        s.double_clicked(PxPoint::new(50, 50));
        assert_eq!(s.outcome(), None, "outside does nothing");
        s.pointer_pressed(PxPoint::new(20, 20), R);
        s.double_clicked(PxPoint::new(20, 20));
        assert_eq!(
            s.outcome(),
            Some(Outcome::Accept(PxRect::new(10, 10, 20, 20)))
        );
    }

    #[test]
    fn dragging_inside_moves_the_selection_within_the_desktop() {
        let mut s = selected((10, 10), (30, 30));
        drag(&mut s, (20, 20), (25, 22));
        assert_eq!(s.selection(), Some(PxRect::new(15, 12, 20, 20)));
        drag(&mut s, (20, 20), (-50, 500));
        assert_eq!(s.selection(), Some(PxRect::new(0, 80, 20, 20)));
    }

    #[test]
    fn handles_sit_on_corners_and_edge_midpoints() {
        let r = PxRect::new(10, 20, 30, 40);
        assert_eq!(Handle::NorthWest.position(&r), PxPoint::new(10, 20));
        assert_eq!(Handle::North.position(&r), PxPoint::new(25, 20));
        assert_eq!(Handle::East.position(&r), PxPoint::new(40, 40));
        assert_eq!(Handle::SouthEast.position(&r), PxPoint::new(40, 60));
        let s = selected((10, 20), (40, 60));
        assert_eq!(
            s.handle_at(PxPoint::new(42, 58), R),
            Some(Handle::SouthEast)
        );
        assert_eq!(s.handle_at(PxPoint::new(25, 40), R), None);
    }

    #[test]
    fn corner_handle_resizes_two_edges() {
        let mut s = selected((10, 10), (30, 30));
        drag(&mut s, (30, 30), (50, 45));
        assert_eq!(s.selection(), Some(PxRect::new(10, 10, 40, 35)));
        drag(&mut s, (10, 10), (5, 0));
        assert_eq!(s.selection(), Some(PxRect::new(5, 0, 45, 45)));
    }

    #[test]
    fn edge_handle_resizes_one_edge() {
        let mut s = selected((10, 10), (30, 30));
        drag(&mut s, (20, 10), (99, 2)); // North handle: only y moves
        assert_eq!(s.selection(), Some(PxRect::new(10, 2, 20, 28)));
        drag(&mut s, (10, 16), (0, 16)); // West handle
        assert_eq!(s.selection(), Some(PxRect::new(0, 2, 30, 28)));
    }

    #[test]
    fn resizing_past_the_opposite_edge_flips_and_is_clamped() {
        let mut s = selected((10, 10), (30, 30));
        drag(&mut s, (30, 30), (0, 0)); // SE handle dragged beyond NW corner
        assert_eq!(s.selection(), Some(PxRect::new(0, 0, 10, 10)));
        let mut s = selected((150, 50), (180, 80));
        drag(&mut s, (180, 80), (900, 900));
        assert_eq!(s.selection(), Some(PxRect::new(150, 50, 50, 50)));
    }

    #[test]
    fn resizing_to_nothing_clears_the_selection() {
        let mut s = selected((10, 10), (30, 30));
        drag(&mut s, (30, 20), (10, 20)); // East handle onto the west edge
        assert_eq!(s.selection(), None);
    }

    #[test]
    fn toolbar_fullscreen_all_monitors_delay_and_cursor() {
        let mut s = state();
        s.toolbar(ToolbarAction::ToggleCursor);
        assert!(s.include_cursor());
        s.pointer_moved(PxPoint::new(10, 10));
        s.toolbar(ToolbarAction::Fullscreen);
        assert_eq!(
            s.outcome(),
            Some(Outcome::Accept(PxRect::new(0, 0, 100, 100)))
        );

        let mut s = state();
        s.toolbar(ToolbarAction::AllMonitors);
        assert_eq!(
            s.outcome(),
            Some(Outcome::Accept(PxRect::new(0, 0, 200, 100)))
        );

        let mut s = state();
        s.toolbar(ToolbarAction::Delay);
        assert_eq!(s.outcome(), Some(Outcome::Retake { delay: DELAY }));
    }

    #[test]
    fn magnifier_shows_until_a_region_is_settled() {
        let mut s = state();
        assert!(!s.show_magnifier(), "no pointer");
        s.pointer_moved(PxPoint::new(5, 5));
        assert!(s.show_magnifier());
        drag(&mut s, (10, 10), (30, 30));
        assert!(!s.show_magnifier());
        s.pointer_pressed(PxPoint::new(30, 30), R);
        assert!(s.show_magnifier(), "resizing a corner");
    }

    #[test]
    fn monitor_lookup_falls_back_to_nearest() {
        let s = state();
        assert_eq!(
            s.monitor_at(PxPoint::new(500, 50)),
            PxRect::new(100, 0, 100, 100)
        );
        assert_eq!(
            s.monitor_at(PxPoint::new(-5, 50)),
            PxRect::new(0, 0, 100, 100)
        );
    }

    #[test]
    fn options_carry_over() {
        let s = state().with_options(Tool::Window, true);
        assert_eq!(s.tool(), Tool::Window);
        assert!(s.include_cursor());
    }

    #[test]
    fn from_snapshot_uses_cursor_and_windows() {
        let snap = sc_capture::FakeBackend::new()
            .with_monitor(PxRect::new(0, 0, 50, 50), 1.0, [0; 4])
            .with_window(1, "back", PxRect::new(0, 0, 50, 50), 1)
            .with_window(2, "front", PxRect::new(5, 5, 5, 5), 9)
            .with_cursor(PxPoint::new(6, 6));
        let snap = sc_capture::CaptureBackend::snapshot(&snap).unwrap();
        let s = OverlayState::from_snapshot(&snap);
        assert_eq!(s.pointer(), Some(PxPoint::new(6, 6)));
        assert_eq!(s.hovered_window(), Some(PxRect::new(5, 5, 5, 5)));
        assert_eq!(s.desktop, PxRect::new(0, 0, 50, 50));
    }
}
