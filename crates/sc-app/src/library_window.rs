//! The library window: a filter sidebar (248 px), a grid or list of captures grouped by day,
//! and a details panel (312 px) with the selected capture's metadata, tags and actions.
//!
//! The window only reads the index; every change (tags, favourites, trash) goes back to the
//! app as a [`LibraryAction`], which runs it on the output worker.

use std::path::PathBuf;

use eframe::egui::{
    self, Color32, CornerRadius, Rect, RichText, Sense, Stroke, StrokeKind, TextureHandle, Ui,
    pos2, vec2,
};
use jiff::{Span, Timestamp, ZonedDateTime as Zoned};
use sc_library::{Counts, Entry, Library, Query, Scope, Sort};

use crate::editor::widgets::{Icon, icon_button, paint_icon};
use crate::output::LibraryOp;
use crate::theme::{self, Tokens};
use crate::thumbs::Thumbnails;

/// Layout sizes from the design spec, in points.
pub const SIDEBAR: f32 = 248.0;
pub const DETAILS: f32 = 312.0;
const CARD_MIN_WIDTH: f32 = 180.0;
const CARD_THUMB: f32 = 132.0;
const CARD_TEXT: f32 = 84.0;
const GAP: f32 = 16.0;
const HEADING: f32 = 30.0;
const LIST_ROW: f32 = 58.0;
/// How long the search box waits after the last keystroke before querying.
const SEARCH_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(200);

/// One row of the scrolling content; see [`LibraryWindow::layout`].
#[derive(Debug, Clone, PartialEq)]
enum Row {
    Heading(String),
    Cards(Vec<usize>),
    Item(usize),
}

/// Which captures the sidebar has picked.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Filter {
    #[default]
    All,
    Favorites,
    Last7Days,
    Trash,
    Today,
    ThisWeek,
    Year(i16),
    App(String),
    Tag(String),
}

impl Filter {
    pub fn label(&self) -> String {
        match self {
            Filter::All => "All captures".into(),
            Filter::Favorites => "Favourites".into(),
            Filter::Last7Days => "Last 7 days".into(),
            Filter::Trash => "Trash".into(),
            Filter::Today => "Today".into(),
            Filter::ThisWeek => "This week".into(),
            Filter::Year(y) => y.to_string(),
            Filter::App(a) => a.clone(),
            Filter::Tag(t) => format!("#{t}"),
        }
    }

    /// The library query for this filter at local time `now`.
    pub fn query(&self, now: &Zoned) -> Query {
        let mut q = Query::default();
        match self {
            Filter::All => {}
            Filter::Favorites => q.scope = Scope::Favorites,
            Filter::Trash => q.scope = Scope::Trash,
            Filter::Last7Days => q.from = Some(last_7_days_from(now)),
            Filter::Today => (q.from, q.to) = day_range(now),
            Filter::ThisWeek => (q.from, q.to) = week_range(now),
            Filter::Year(y) => (q.from, q.to) = year_range(*y, now),
            Filter::App(a) => q.app = Some(a.clone()),
            Filter::Tag(t) => q.tag = Some(t.clone()),
        }
        q
    }
}

fn seconds(z: &Result<Zoned, jiff::Error>) -> i64 {
    z.as_ref().map_or(i64::MIN, |z| z.timestamp().as_second())
}

/// Start of "Last 7 days" in Unix seconds: midnight six days before today, so the range is
/// today and the six days before it. It moves only at midnight, which keeps the list (cached
/// per day) and its count in step.
pub fn last_7_days_from(now: &Zoned) -> i64 {
    seconds(
        &now.start_of_day()
            .and_then(|d| d.checked_sub(Span::new().days(6))),
    )
}

/// `[start of today, start of tomorrow)` in Unix seconds.
pub fn day_range(now: &Zoned) -> (Option<i64>, Option<i64>) {
    let start = now.start_of_day();
    let end = start
        .as_ref()
        .ok()
        .map(|s| s.checked_add(Span::new().days(1)));
    (Some(seconds(&start)), end.map(|e| seconds(&e)))
}

/// `[Monday 00:00, next Monday 00:00)` of this week in Unix seconds.
pub fn week_range(now: &Zoned) -> (Option<i64>, Option<i64>) {
    let back = i64::from(now.weekday().to_monday_zero_offset());
    let start = now
        .start_of_day()
        .and_then(|d| d.checked_sub(Span::new().days(back)));
    let end = start
        .as_ref()
        .ok()
        .map(|s| s.checked_add(Span::new().days(7)));
    (Some(seconds(&start)), end.map(|e| seconds(&e)))
}

/// Calendar year `y` in `now`'s time zone, in Unix seconds.
pub fn year_range(y: i16, now: &Zoned) -> (Option<i64>, Option<i64>) {
    let at = |y: i16| {
        jiff::civil::Date::new(y, 1, 1)
            .and_then(|d| d.to_zoned_datetime(now.time_zone().clone()))
            .map(|z| z.timestamp().as_second())
            .ok()
    };
    (at(y), y.checked_add(1).and_then(at))
}

fn local(ts: i64, now: &Zoned) -> Option<Zoned> {
    Timestamp::from_second(ts)
        .ok()
        .map(|t| t.to_zoned_datetime(now.time_zone().clone()))
}

/// Whole days between the local dates of `ts` and `now` (0 = today, 1 = yesterday).
fn days_ago(ts: i64, now: &Zoned) -> Option<i64> {
    let then = local(ts, now)?.date();
    let span = then.until(now.date()).ok()?;
    Some(i64::from(span.get_days()))
}

/// The heading a capture is grouped under in the grid.
pub fn group_label(ts: i64, now: &Zoned) -> String {
    let Some(then) = local(ts, now) else {
        return "Unknown date".into();
    };
    let ago = days_ago(ts, now).unwrap_or(i64::MAX);
    let week = i64::from(now.weekday().to_monday_zero_offset());
    match ago {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        a if a >= 0 && a <= week => "Earlier this week".into(),
        _ if then.year() == now.year() && then.month() == now.month() => {
            "Earlier this month".into()
        }
        _ => then.strftime("%B %Y").to_string(),
    }
}

/// The short time on a card: `11:06` today, `Yesterday`, a weekday this week, else a date.
pub fn short_time(ts: i64, now: &Zoned) -> String {
    let Some(then) = local(ts, now) else {
        return String::new();
    };
    let week = i64::from(now.weekday().to_monday_zero_offset());
    match days_ago(ts, now) {
        Some(0) => then.strftime("%H:%M").to_string(),
        Some(1) => "Yesterday".into(),
        Some(a) if (0..=week).contains(&a) => then.strftime("%a").to_string(),
        _ if then.year() == now.year() => then.strftime("%-d %b").to_string(),
        _ => then.strftime("%-d %b %Y").to_string(),
    }
}

/// The full capture time for the details panel, e.g. `Today, 11:06`.
pub fn long_time(ts: i64, now: &Zoned) -> String {
    let Some(then) = local(ts, now) else {
        return String::new();
    };
    let day = match days_ago(ts, now) {
        Some(0) => "Today".to_owned(),
        Some(1) => "Yesterday".to_owned(),
        _ => then.strftime("%-d %b %Y").to_string(),
    };
    format!("{day}, {}", then.strftime("%H:%M"))
}

/// `182 KB`, `3.4 MB`.
pub fn human_size(bytes: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let b = bytes as f64;
    if b < 1024.0 {
        format!("{bytes} B")
    } else if b < 1024.0 * 1024.0 {
        format!("{:.0} KB", b / 1024.0)
    } else {
        format!("{:.1} MB", b / (1024.0 * 1024.0))
    }
}

/// Something the library window asks the app to do.
#[derive(Debug, Clone, PartialEq)]
pub enum LibraryAction {
    NewCapture,
    Open(PathBuf),
    CopyImage(PathBuf),
    Export(PathBuf),
    ShowInExplorer(PathBuf),
    Op(LibraryOp),
}

/// Everything the current list was queried with, to know when to query again.
#[derive(Debug, Clone, PartialEq)]
struct ListKey {
    revision: u64,
    filter: Filter,
    search: String,
    sort: Sort,
    day: jiff::civil::Date,
}

/// The library window's state.
#[derive(Debug, Default)]
pub struct LibraryWindow {
    /// Shown while true; closing the window clears it.
    pub open: bool,
    filter: Filter,
    /// What is typed in the search box, and what the list was last queried with: the query
    /// waits until typing pauses for [`SEARCH_DEBOUNCE`].
    search: String,
    applied_search: String,
    search_edited: Option<std::time::Instant>,
    sort: Sort,
    list_view: bool,
    selected: Option<PathBuf>,
    entries: Vec<Entry>,
    counts: Counts,
    loaded: Option<ListKey>,
    /// Text of the tag being added, while the "+ Tag" field is open.
    tag_input: Option<String>,
    error: Option<String>,
}

impl LibraryWindow {
    #[cfg(test)]
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn selected(&self) -> Option<&Entry> {
        let p = self.selected.as_ref()?;
        self.entries.iter().find(|e| &e.path == p)
    }

    fn refresh(&mut self, lib: &Library, now: &Zoned) {
        let key = ListKey {
            revision: lib.revision(),
            filter: self.filter.clone(),
            search: self.applied_search.clone(),
            sort: self.sort,
            day: now.date(),
        };
        if self.loaded.as_ref() == Some(&key) {
            return;
        }
        let mut q = self.filter.query(now);
        q.text.clone_from(&self.applied_search);
        q.sort = self.sort;
        let result = lib.search(&q).and_then(|e| Ok((e, lib.counts()?)));
        match result {
            Ok((entries, counts)) => {
                self.entries = entries;
                self.counts = counts;
                self.error = None;
            }
            Err(e) => {
                tracing::error!(error = %e, "library query failed");
                self.error = Some(e.to_string());
            }
        }
        if self
            .selected
            .as_ref()
            .is_some_and(|p| !self.entries.iter().any(|e| &e.path == p))
        {
            self.selected = None;
            self.tag_input = None;
        }
        self.loaded = Some(key);
    }

    /// Draws the window into `ui`. `lib` is `None` when the index could not be opened.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        lib: Option<&Library>,
        thumbs: Option<&Thumbnails>,
        now: &Zoned,
    ) -> Vec<LibraryAction> {
        let mut actions = Vec::new();
        let t = *theme::tokens(ui.ctx().theme());
        if self.search != self.applied_search {
            let since = self.search_edited.map_or(SEARCH_DEBOUNCE, |t| t.elapsed());
            if since >= SEARCH_DEBOUNCE {
                self.applied_search.clone_from(&self.search);
            } else {
                ui.ctx()
                    .request_repaint_after(SEARCH_DEBOUNCE.saturating_sub(since));
            }
        }
        if let Some(lib) = lib {
            self.refresh(lib, now);
        } else {
            self.error = Some("The library index could not be opened; see the log.".into());
        }
        egui::Panel::left("library-sidebar")
            .exact_size(SIDEBAR)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(t.surface)
                    .stroke(Stroke::new(1.0, t.border))
                    .inner_margin(egui::Margin::same(12)),
            )
            .show(ui, |ui| self.sidebar(ui, &t, now, &mut actions));
        egui::Panel::right("library-details")
            .exact_size(DETAILS)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(t.surface)
                    .stroke(Stroke::new(1.0, t.border))
                    .inner_margin(egui::Margin::same(18)),
            )
            .show(ui, |ui| self.details(ui, &t, thumbs, now, &mut actions));
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(t.bg)
                    .inner_margin(egui::Margin::symmetric(24, 14)),
            )
            .show(ui, |ui| {
                self.header(ui, &t);
                ui.add_space(12.0);
                if let Some(e) = &self.error {
                    ui.colored_label(t.danger, e);
                }
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show_viewport(ui, |ui, viewport| {
                        if self.entries.is_empty() {
                            ui.add_space(40.0);
                            ui.vertical_centered(|ui| {
                                let msg = if self.search.trim().is_empty() {
                                    "No captures here yet."
                                } else {
                                    "No captures match your search."
                                };
                                ui.label(RichText::new(msg).color(t.text_muted));
                            });
                        } else {
                            self.body(ui, viewport, &t, thumbs, now, &mut actions);
                        }
                    });
            });
        actions
    }

    fn set_filter(&mut self, f: Filter) {
        if self.filter != f {
            self.filter = f;
            self.selected = None;
            self.tag_input = None;
        }
    }

    #[allow(clippy::many_single_char_names)]
    fn sidebar(&mut self, ui: &mut Ui, t: &Tokens, now: &Zoned, actions: &mut Vec<LibraryAction>) {
        let w = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(vec2(w, 38.0), Sense::click());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "New capture"));
        let fill = if resp.hovered() {
            t.accent.gamma_multiply(0.85)
        } else {
            t.accent
        };
        ui.painter().rect_filled(rect, CornerRadius::same(8), fill);
        let label = ui.painter().layout_no_wrap(
            "New capture".into(),
            egui::FontId::proportional(14.0),
            Color32::WHITE,
        );
        let x = rect.center().x - f32::midpoint(label.size().x, 24.0);
        paint_icon(
            ui.painter(),
            Rect::from_center_size(pos2(x + 8.0, rect.center().y), vec2(16.0, 16.0)),
            Icon::Capture,
            Color32::WHITE,
        );
        ui.painter().galley(
            pos2(x + 24.0, rect.center().y - label.size().y / 2.0),
            label,
            Color32::WHITE,
        );
        if resp.clicked() {
            actions.push(LibraryAction::NewCapture);
        }
        ui.add_space(10.0);
        let c = self.counts.clone();
        let (today_from, today_to) = day_range(now);
        let (week_from, week_to) = week_range(now);
        let last7 = last_7_days_from(now);
        let within = |from: Option<i64>, to: Option<i64>| {
            c.times
                .iter()
                .filter(|&&x| from.is_none_or(|f| x >= f) && to.is_none_or(|e| x < e))
                .count()
        };
        let mut years: Vec<(i16, usize)> = Vec::new();
        for &ts in &c.times {
            if let Some(y) = local(ts, now).map(|z| z.year()) {
                match years.iter_mut().find(|(yy, _)| *yy == y) {
                    Some((_, n)) => *n += 1,
                    None => years.push((y, 1)),
                }
            }
        }
        years.sort_by_key(|y| std::cmp::Reverse(y.0));

        egui::ScrollArea::vertical().show(ui, |ui| {
            let mut pick = None;
            for (f, icon, n) in [
                (Filter::All, Icon::Folder, c.all),
                (Filter::Favorites, Icon::Star, c.favorites),
                (Filter::Last7Days, Icon::Clock, within(Some(last7), None)),
                (Filter::Trash, Icon::Trash, c.trash),
            ] {
                if nav_item(ui, t, icon, &f.label(), n, self.filter == f).clicked() {
                    pick = Some(f);
                }
            }
            section(ui, t, "DATE");
            let mut dates = vec![
                (Filter::Today, within(today_from, today_to)),
                (Filter::ThisWeek, within(week_from, week_to)),
            ];
            dates.extend(years.iter().map(|(y, n)| (Filter::Year(*y), *n)));
            for (f, n) in dates {
                if nav_item(ui, t, Icon::Clock, &f.label(), n, self.filter == f).clicked() {
                    pick = Some(f);
                }
            }
            if !c.apps.is_empty() {
                section(ui, t, "SOURCE APP");
                for (app, n) in &c.apps {
                    let f = Filter::App(app.clone());
                    if nav_item(ui, t, Icon::Window, app, *n, self.filter == f).clicked() {
                        pick = Some(f);
                    }
                }
            }
            if !c.tags.is_empty() {
                section(ui, t, "TAGS");
                for (tag, n) in &c.tags {
                    let f = Filter::Tag(tag.clone());
                    let on = matches!(&self.filter, Filter::Tag(x) if x.to_lowercase() == tag.to_lowercase());
                    if nav_item(ui, t, Icon::Tag, tag, *n, on).clicked() {
                        pick = Some(f);
                    }
                }
            }
            if let Some(f) = pick {
                self.set_filter(f);
            }
        });
    }

    fn header(&mut self, ui: &mut Ui, t: &Tokens) {
        ui.horizontal(|ui| {
            ui.set_min_height(40.0);
            ui.label(
                RichText::new(self.filter.label())
                    .size(20.0)
                    .strong()
                    .color(t.text),
            );
            ui.label(RichText::new(self.entries.len().to_string()).color(t.text_muted));
            ui.add_space(16.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icon_button(ui, Icon::List, "List view", 32.0, self.list_view).clicked() {
                    self.list_view = true;
                }
                if icon_button(ui, Icon::Grid, "Grid view", 32.0, !self.list_view).clicked() {
                    self.list_view = false;
                }
                ui.add_space(8.0);
                let label = |s: Sort| match s {
                    Sort::Newest => "Newest first",
                    Sort::Oldest => "Oldest first",
                    Sort::Name => "Name",
                };
                egui::ComboBox::from_id_salt("library-sort")
                    .selected_text(label(self.sort))
                    .width(120.0)
                    .show_ui(ui, |ui| {
                        for s in [Sort::Newest, Sort::Oldest, Sort::Name] {
                            ui.selectable_value(&mut self.sort, s, label(s));
                        }
                    })
                    .response
                    .widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Sort"));
                ui.add_space(8.0);
                egui::Frame::new()
                    .fill(t.surface_2)
                    .stroke(Stroke::new(1.0, t.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(egui::Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            let (r, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                            paint_icon(ui.painter(), r, Icon::Search, t.text_muted);
                            let resp = ui.add(
                                egui::TextEdit::singleline(&mut self.search)
                                    .frame(egui::Frame::NONE)
                                    .hint_text("Search names, apps, windows, URLs, tags")
                                    .desired_width(ui.available_width().clamp(120.0, 360.0)),
                            );
                            resp.widget_info(|| {
                                egui::WidgetInfo::labeled(egui::Role::SearchInput, true, "Search")
                            });
                            if resp.changed() {
                                self.search_edited = Some(std::time::Instant::now());
                            }
                        });
                    });
            });
        });
    }

    fn select(&mut self, e: &Entry) {
        if self.selected.as_ref() != Some(&e.path) {
            self.selected = Some(e.path.clone());
            self.tag_input = None;
        }
    }

    /// Groups of consecutive entries with the same heading (none when sorted by name).
    fn groups(&self, now: &Zoned) -> Vec<(Option<String>, Vec<usize>)> {
        let mut out: Vec<(Option<String>, Vec<usize>)> = Vec::new();
        for (i, e) in self.entries.iter().enumerate() {
            let label = (self.sort != Sort::Name).then(|| group_label(e.captured_at, now));
            match out.last_mut() {
                Some((l, v)) if *l == label => v.push(i),
                _ => out.push((label, vec![i])),
            }
        }
        out
    }

    /// The scrolling content as rows of known height: group headings, then rows of cards
    /// (grid) or one row per capture (list).
    fn layout(&self, now: &Zoned, cols: usize) -> Vec<(Row, f32)> {
        let mut rows = Vec::new();
        for (label, items) in self.groups(now) {
            if let Some(l) = label {
                rows.push((Row::Heading(l), HEADING));
            }
            if self.list_view {
                rows.extend(items.into_iter().map(|i| (Row::Item(i), LIST_ROW)));
            } else {
                rows.extend(
                    items
                        .chunks(cols)
                        .map(|c| (Row::Cards(c.to_vec()), CARD_THUMB + CARD_TEXT + GAP)),
                );
            }
        }
        rows
    }

    /// Draws only the rows inside `viewport`, so thousands of captures cost no more per
    /// frame than a screenful (and only visible thumbnails are loaded).
    fn body(
        &mut self,
        ui: &mut Ui,
        viewport: Rect,
        t: &Tokens,
        thumbs: Option<&Thumbnails>,
        now: &Zoned,
        actions: &mut Vec<LibraryAction>,
    ) {
        let width = ui.available_width();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let cols = (((width + GAP) / (CARD_MIN_WIDTH + GAP)).floor() as usize).max(1);
        #[allow(clippy::cast_precision_loss)]
        let card_w = ((width + GAP) / cols as f32 - GAP).max(CARD_MIN_WIDTH);
        let rows = self.layout(now, cols);
        let total: f32 = rows.iter().map(|(_, h)| h).sum();
        ui.set_height(total);
        let origin = ui.max_rect().min;
        let mut y = 0.0;
        for (row, h) in rows {
            let visible = y + h >= viewport.min.y && y <= viewport.max.y;
            if visible {
                let rect = Rect::from_min_size(origin + vec2(0.0, y), vec2(width, h));
                ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| match row {
                    Row::Heading(l) => {
                        ui.add_space(4.0);
                        ui.label(RichText::new(l).strong().color(t.text));
                    }
                    Row::Cards(items) => {
                        ui.horizontal_top(|ui| {
                            ui.spacing_mut().item_spacing.x = GAP;
                            for i in items {
                                self.show_card(ui, i, card_w, t, thumbs, now, actions);
                            }
                        });
                    }
                    Row::Item(i) => {
                        let e = self.entries[i].clone();
                        let selected = self.selected.as_ref() == Some(&e.path);
                        let tex = thumbs.and_then(|th| th.get(ui.ctx(), &e.path, e.modified_ns));
                        let resp = list_row(ui, t, &e, tex.as_ref(), selected, now);
                        self.clicked(&e, &resp, actions);
                    }
                });
            }
            y += h;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn show_card(
        &mut self,
        ui: &mut Ui,
        i: usize,
        width: f32,
        t: &Tokens,
        thumbs: Option<&Thumbnails>,
        now: &Zoned,
        actions: &mut Vec<LibraryAction>,
    ) {
        let e = self.entries[i].clone();
        let selected = self.selected.as_ref() == Some(&e.path);
        let tex = thumbs.and_then(|th| th.get(ui.ctx(), &e.path, e.modified_ns));
        let resp = card(ui, t, &e, tex.as_ref(), selected, width, now);
        self.clicked(&e, &resp, actions);
    }

    fn clicked(&mut self, e: &Entry, resp: &egui::Response, actions: &mut Vec<LibraryAction>) {
        if resp.clicked() {
            self.select(e);
        }
        if resp.double_clicked() && !e.in_trash {
            actions.push(LibraryAction::Open(e.path.clone()));
        }
    }

    #[allow(clippy::too_many_lines)] // one panel, top to bottom
    fn details(
        &mut self,
        ui: &mut Ui,
        t: &Tokens,
        thumbs: Option<&Thumbnails>,
        now: &Zoned,
        actions: &mut Vec<LibraryAction>,
    ) {
        let Some(e) = self.selected().cloned() else {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("Select a capture to see its details.").color(t.text_muted));
            });
            return;
        };
        let w = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(vec2(w, 170.0), Sense::hover());
        ui.painter()
            .rect_filled(rect, CornerRadius::same(8), t.surface_2);
        if let Some(tex) = thumbs.and_then(|th| th.get(ui.ctx(), &e.path, e.modified_ns)) {
            #[allow(clippy::cast_precision_loss)]
            let aspect = tex.resolution()[0] as f32 / tex.resolution()[1].max(1) as f32;
            ui.painter().image(
                tex.id(),
                contain(rect.shrink(4.0), aspect),
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(8),
            Stroke::new(1.0, t.border),
            StrokeKind::Inside,
        );
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            let star = if e.favorite {
                Icon::StarFilled
            } else {
                Icon::Star
            };
            let label = if e.favorite {
                "Remove from favourites"
            } else {
                "Add to favourites"
            };
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !e.in_trash && icon_button(ui, star, label, 28.0, e.favorite).clicked() {
                    actions.push(LibraryAction::Op(LibraryOp::Favorite(
                        e.path.clone(),
                        !e.favorite,
                    )));
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(e.title()).size(16.0).strong().color(t.text),
                        )
                        .truncate(),
                    );
                });
            });
        });
        ui.add_space(8.0);
        let mut rows = vec![
            ("Captured", long_time(e.captured_at, now)),
            ("Source", e.app.clone()),
            ("Window", e.window_title.clone()),
            ("File", e.name.clone()),
        ];
        if let Some(u) = &e.url {
            rows.push(("URL", u.clone()));
        }
        rows.push((
            "Size",
            format!("{} × {} · {}", e.width, e.height, human_size(e.file_size)),
        ));
        rows.push(("Annotations", format!("{}, editable", e.annotations)));
        egui::Grid::new("library-details-grid")
            .num_columns(2)
            .spacing(vec2(12.0, 6.0))
            .show(ui, |ui| {
                for (k, v) in rows {
                    ui.label(RichText::new(k).color(t.text_muted));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let v = if v.is_empty() { "—".to_owned() } else { v };
                        ui.add(egui::Label::new(RichText::new(v).color(t.text)).truncate());
                    });
                    ui.end_row();
                }
            });
        ui.add_space(12.0);
        ui.horizontal_wrapped(|ui| {
            for tag in &e.tags {
                if chip(ui, t, tag, !e.in_trash).clicked() && !e.in_trash {
                    actions.push(LibraryAction::Op(LibraryOp::RemoveTag(
                        e.path.clone(),
                        tag.clone(),
                    )));
                }
            }
            if e.in_trash {
                return;
            }
            match &mut self.tag_input {
                Some(text) => {
                    let resp = ui.add(
                        egui::TextEdit::singleline(text)
                            .hint_text("New tag")
                            .desired_width(110.0),
                    );
                    resp.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::TextInput, true, "New tag")
                    });
                    if !resp.has_focus() && !resp.lost_focus() {
                        resp.request_focus();
                    }
                    if resp.lost_focus() {
                        if ui.input(|i| i.key_pressed(egui::Key::Enter))
                            && let Some(tag) = sc_library::normalize_tag(text)
                        {
                            actions.push(LibraryAction::Op(LibraryOp::AddTag(e.path.clone(), tag)));
                        }
                        self.tag_input = None;
                    }
                }
                None => {
                    if add_chip(ui, t).clicked() {
                        self.tag_input = Some(String::new());
                    }
                }
            }
        });

        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            let w = ui.available_width();
            let half = (w - 8.0) / 2.0;
            let p = e.path.clone();
            let row = |ui: &mut Ui, add: &mut dyn FnMut(&mut Ui)| {
                ui.allocate_ui_with_layout(
                    vec2(w, 36.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        add(ui);
                    },
                );
            };
            row(ui, &mut |ui| {
                if button(ui, t, "Show in Explorer", half).clicked() {
                    actions.push(LibraryAction::ShowInExplorer(p.clone()));
                }
                if e.in_trash {
                    if button(ui, t, "Restore", half).clicked() {
                        actions.push(LibraryAction::Op(LibraryOp::Restore(p.clone())));
                    }
                } else if button(ui, t, "Move to Trash", half).clicked() {
                    actions.push(LibraryAction::Op(LibraryOp::Trash(p.clone())));
                }
            });
            ui.add_space(8.0);
            row(ui, &mut |ui| {
                if button(ui, t, "Copy image", half).clicked() {
                    actions.push(LibraryAction::CopyImage(p.clone()));
                }
                if button(ui, t, "Export", half).clicked() {
                    actions.push(LibraryAction::Export(p.clone()));
                }
            });
            ui.add_space(12.0);
            if !e.in_trash && primary_button(ui, t, "Open in editor").clicked() {
                actions.push(LibraryAction::Open(p.clone()));
            }
        });
    }
}

/// The largest rect with `aspect` (w / h) centred in `r`.
fn contain(r: Rect, aspect: f32) -> Rect {
    let size = if r.width() / r.height() > aspect {
        vec2(r.height() * aspect, r.height())
    } else {
        vec2(r.width(), r.width() / aspect)
    };
    Rect::from_center_size(r.center(), size)
}

/// Texture coordinates that crop an image of `aspect` to fill a rect of `target` aspect.
fn cover_uv(aspect: f32, target: f32) -> Rect {
    if aspect > target {
        let w = target / aspect;
        Rect::from_min_max(pos2((1.0 - w) / 2.0, 0.0), pos2(f32::midpoint(1.0, w), 1.0))
    } else {
        // Keep the top of tall captures: that is where titles are.
        let h = aspect / target;
        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, h))
    }
}

fn section(ui: &mut Ui, t: &Tokens, title: &str) {
    ui.add_space(14.0);
    ui.label(RichText::new(title).small().strong().color(t.text_muted));
    ui.add_space(4.0);
}

/// A sidebar row: icon, label and count, highlighted when selected.
fn nav_item(
    ui: &mut Ui,
    t: &Tokens,
    icon: Icon,
    label: &str,
    count: usize,
    selected: bool,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, label));
    let fill = if selected {
        t.accent.gamma_multiply(0.18)
    } else if resp.hovered() {
        t.surface_2
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
    let fg = if selected { t.accent } else { t.text };
    paint_icon(
        ui.painter(),
        Rect::from_center_size(pos2(rect.left() + 18.0, rect.center().y), vec2(16.0, 16.0)),
        icon,
        if selected { t.accent } else { t.text_muted },
    );
    let count_text = count.to_string();
    let count_galley =
        ui.painter()
            .layout_no_wrap(count_text, egui::FontId::proportional(13.0), t.text_muted);
    let max_label = rect.width() - 36.0 - count_galley.size().x - 16.0;
    let galley = ui.painter().layout(
        label.to_owned(),
        egui::FontId::proportional(14.0),
        fg,
        max_label.max(10.0),
    );
    ui.painter()
        .galley(pos2(rect.left() + 36.0, rect.center().y - 9.0), galley, fg);
    ui.painter().galley(
        pos2(
            rect.right() - 10.0 - count_galley.size().x,
            rect.center().y - count_galley.size().y / 2.0,
        ),
        count_galley,
        t.text_muted,
    );
    resp
}

/// A tag chip. When `removable`, hovering shows a cross and clicking it removes the tag.
fn chip(ui: &mut Ui, t: &Tokens, tag: &str, removable: bool) -> egui::Response {
    let font = egui::FontId::proportional(12.0);
    let galley = ui.painter().layout_no_wrap(tag.to_owned(), font, t.text);
    let extra = if removable { 16.0 } else { 0.0 };
    let size = vec2(galley.size().x + 16.0 + extra, 22.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = if removable {
        resp.on_hover_text(format!("Remove the tag {tag}"))
    } else {
        resp
    };
    resp.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Remove tag {tag}"))
    });
    ui.painter()
        .rect_filled(rect, CornerRadius::same(11), t.surface_2);
    ui.painter().galley(
        pos2(rect.left() + 8.0, rect.center().y - galley.size().y / 2.0),
        galley,
        t.text,
    );
    if removable {
        let c = pos2(rect.right() - 11.0, rect.center().y);
        let color = if resp.hovered() {
            t.danger
        } else {
            t.text_muted
        };
        let s = Stroke::new(1.2, color);
        ui.painter()
            .line_segment([c + vec2(-3.0, -3.0), c + vec2(3.0, 3.0)], s);
        ui.painter()
            .line_segment([c + vec2(-3.0, 3.0), c + vec2(3.0, -3.0)], s);
    }
    resp
}

fn add_chip(ui: &mut Ui, t: &Tokens) -> egui::Response {
    let font = egui::FontId::proportional(12.0);
    let galley = ui
        .painter()
        .layout_no_wrap("+ Tag".to_owned(), font, t.text_muted);
    let (rect, resp) = ui.allocate_exact_size(vec2(galley.size().x + 20.0, 22.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Add tag"));
    let color = if resp.hovered() { t.accent } else { t.border };
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(11),
        Stroke::new(1.0, color),
        StrokeKind::Inside,
    );
    ui.painter().galley(
        pos2(rect.left() + 10.0, rect.center().y - galley.size().y / 2.0),
        galley,
        t.text_muted,
    );
    resp
}

/// A full-width accent button.
fn primary_button(ui: &mut Ui, t: &Tokens, label: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    let fill = if resp.hovered() {
        t.accent.gamma_multiply(0.85)
    } else {
        t.accent
    };
    ui.painter().rect_filled(rect, CornerRadius::same(8), fill);
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(14.0),
        Color32::WHITE,
    );
    resp
}

/// An outlined button of a given width.
fn button(ui: &mut Ui, t: &Tokens, label: &str, width: f32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 36.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    let fill = if resp.hovered() {
        t.surface_2
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(6),
        Stroke::new(1.0, t.border),
        StrokeKind::Inside,
    );
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(14.0),
        t.text,
    );
    resp
}

fn paint_thumb(ui: &Ui, t: &Tokens, rect: Rect, tex: Option<&TextureHandle>, round: CornerRadius) {
    ui.painter().rect_filled(rect, round, t.surface_2);
    if let Some(tex) = tex {
        #[allow(clippy::cast_precision_loss)]
        let aspect = tex.resolution()[0] as f32 / tex.resolution()[1].max(1) as f32;
        let uv = cover_uv(aspect, rect.width() / rect.height());
        ui.painter().add(egui::Shape::Rect(
            egui::epaint::RectShape::filled(rect, round, Color32::WHITE).with_texture(tex.id(), uv),
        ));
    }
}

/// Tag chips laid out from `x` along a row at `y`, clipped to `max_x`.
#[allow(clippy::many_single_char_names)]
fn paint_tags(ui: &Ui, t: &Tokens, tags: &[String], x: f32, y: f32, max_x: f32) {
    let mut x = x;
    for tag in tags {
        let galley =
            ui.painter()
                .layout_no_wrap(tag.clone(), egui::FontId::proportional(11.0), t.text);
        let w = galley.size().x + 14.0;
        if x + w > max_x {
            break;
        }
        let r = Rect::from_min_size(pos2(x, y), vec2(w, 18.0));
        ui.painter()
            .rect_filled(r, CornerRadius::same(9), t.surface_2);
        ui.painter().galley(
            pos2(r.left() + 7.0, r.center().y - galley.size().y / 2.0),
            galley,
            t.text,
        );
        x += w + 6.0;
    }
}

fn card(
    ui: &mut Ui,
    t: &Tokens,
    e: &Entry,
    tex: Option<&TextureHandle>,
    selected: bool,
    width: f32,
    now: &Zoned,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, CARD_THUMB + CARD_TEXT), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, e.title()));
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let round = CornerRadius::same(8);
    ui.painter().rect_filled(rect, round, t.surface);
    let thumb = Rect::from_min_size(rect.min, vec2(width, CARD_THUMB));
    paint_thumb(
        ui,
        t,
        thumb,
        tex,
        CornerRadius {
            nw: 8,
            ne: 8,
            sw: 0,
            se: 0,
        },
    );
    let x = rect.left() + 12.0;
    let max_w = width - 24.0;
    let title = ui.painter().layout_no_wrap(
        e.title().to_owned(),
        egui::FontId::proportional(14.0),
        t.text,
    );
    let mut y = thumb.bottom() + 10.0;
    ui.painter()
        .with_clip_rect(Rect::from_min_size(pos2(x, y), vec2(max_w, 20.0)))
        .galley(pos2(x, y), title, t.text);
    y += 22.0;
    let sub = if e.app.is_empty() {
        short_time(e.captured_at, now)
    } else {
        format!("{} · {}", e.app, short_time(e.captured_at, now))
    };
    let sub = ui
        .painter()
        .layout_no_wrap(sub, egui::FontId::proportional(12.0), t.text_muted);
    ui.painter()
        .with_clip_rect(Rect::from_min_size(pos2(x, y), vec2(max_w, 18.0)))
        .galley(pos2(x, y), sub, t.text_muted);
    y += 22.0;
    paint_tags(ui, t, &e.tags, x, y, rect.right() - 12.0);
    let (stroke, color) = if selected {
        (2.0, t.accent)
    } else if resp.hovered() {
        (1.0, t.text_muted)
    } else {
        (1.0, t.border)
    };
    ui.painter()
        .rect_stroke(rect, round, Stroke::new(stroke, color), StrokeKind::Inside);
    resp
}

fn list_row(
    ui: &mut Ui,
    t: &Tokens,
    e: &Entry,
    tex: Option<&TextureHandle>,
    selected: bool,
    now: &Zoned,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 56.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, e.title()));
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let fill = if selected {
        t.accent.gamma_multiply(0.14)
    } else if resp.hovered() {
        t.surface_2
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
    let thumb = Rect::from_min_size(rect.min + vec2(8.0, 6.0), vec2(72.0, 44.0));
    paint_thumb(ui, t, thumb, tex, CornerRadius::same(4));
    let x = thumb.right() + 14.0;
    let right_cols = 300.0;
    let max_w = (rect.right() - right_cols - x).max(60.0);
    let clip = |h: f32, y: f32| Rect::from_min_size(pos2(x, y), vec2(max_w, h));
    let title = ui.painter().layout_no_wrap(
        e.title().to_owned(),
        egui::FontId::proportional(14.0),
        t.text,
    );
    ui.painter()
        .with_clip_rect(clip(20.0, rect.top() + 9.0))
        .galley(pos2(x, rect.top() + 9.0), title, t.text);
    let sub = if e.app.is_empty() {
        e.name.clone()
    } else {
        format!("{} · {}", e.app, e.name)
    };
    let sub = ui
        .painter()
        .layout_no_wrap(sub, egui::FontId::proportional(12.0), t.text_muted);
    ui.painter()
        .with_clip_rect(clip(18.0, rect.top() + 30.0))
        .galley(pos2(x, rect.top() + 30.0), sub, t.text_muted);
    let rx = rect.right() - right_cols;
    ui.painter().text(
        pos2(rx, rect.center().y),
        egui::Align2::LEFT_CENTER,
        short_time(e.captured_at, now),
        egui::FontId::proportional(12.0),
        t.text_muted,
    );
    ui.painter().text(
        pos2(rx + 90.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        human_size(e.file_size),
        egui::FontId::proportional(12.0),
        t.text_muted,
    );
    paint_tags(
        ui,
        t,
        &e.tags,
        rx + 160.0,
        rect.center().y - 9.0,
        rect.right() - 8.0,
    );
    resp
}

#[cfg(test)]
mod tests;
