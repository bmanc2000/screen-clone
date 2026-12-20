//! The sidebar filter and the date and size formatting the window shows.

use jiff::{Span, Timestamp, ZonedDateTime as Zoned};
use sc_library::{Query, Scope};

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

pub(super) fn local(ts: i64, now: &Zoned) -> Option<Zoned> {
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
