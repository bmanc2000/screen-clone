//! The library window: a filter sidebar (248 px), a grid or list of captures grouped by day,
//! and a details panel (312 px) with the selected capture's metadata, tags and actions.
//!
//! The window only reads the index; every change (tags, favourites, trash) goes back to the
//! app as a [`LibraryAction`], which runs it on the output worker.

use std::path::PathBuf;

use eframe::egui::{
    self, Color32, CornerRadius, Rect, RichText, Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};
use jiff::ZonedDateTime as Zoned;
use sc_library::{Counts, Entry, Library, Sort};

use crate::editor::widgets::{Icon, icon_button, paint_icon};
use crate::output::LibraryOp;
use crate::theme::{self, Tokens};
use crate::thumbs::Thumbnails;

mod filter;
mod paint;

use filter::local;
pub use filter::{
    Filter, day_range, group_label, human_size, last_7_days_from, long_time, week_range,
};
use paint::{add_chip, button, card, chip, contain, list_row, nav_item, primary_button, section};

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
            t.accent_hover()
        } else {
            t.accent
        };
        ui.painter().rect_filled(rect, CornerRadius::same(8), fill);
        let label = ui.painter().layout_no_wrap(
            "New capture".into(),
            egui::FontId::proportional(14.0),
            t.on_accent,
        );
        let x = rect.center().x - f32::midpoint(label.size().x, 24.0);
        paint_icon(
            ui.painter(),
            Rect::from_center_size(pos2(x + 8.0, rect.center().y), vec2(16.0, 16.0)),
            Icon::Capture,
            t.on_accent,
        );
        ui.painter().galley(
            pos2(x + 24.0, rect.center().y - label.size().y / 2.0),
            label,
            t.on_accent,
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
                Color32::WHITE, // colour-ok: image tint meaning "no tint"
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

#[cfg(test)]
mod tests;
