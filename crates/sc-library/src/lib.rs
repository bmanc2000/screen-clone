//! The capture library: a folder of `.scln` files and a SQLite index of them.
//!
//! The files are the source of truth. Everything the index holds (capture time, app, window
//! title, URL, tags, favourite) comes from the files, so the index can be deleted and rebuilt
//! at any time; tags and favourites are written into each file's `metadata.json` first.
//!
//! The library folder holds captures directly; deleted captures move to its `Trash` subfolder
//! and are purged after [`TRASH_DAYS`]. Other subfolders and files that are not `.scln` are
//! ignored. A [`watch::Watcher`] keeps the index current when files change outside the app.

mod schema;
pub mod watch;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use rusqlite::{Connection, OptionalExtension as _, params};
use sc_core::Metadata;
use sc_format::{EXTENSION, FormatError};

pub use schema::SCHEMA_VERSION;
pub use watch::Watcher;

/// Name of the trash subfolder inside the library folder.
pub const TRASH_DIR: &str = "Trash";
/// Days a capture stays in the trash before [`Library::purge_trash`] deletes it.
pub const TRASH_DAYS: u64 = 30;
/// Longest tag kept, in characters.
pub const MAX_TAG_CHARS: usize = 64;

/// Why a library operation failed.
#[derive(Debug, thiserror::Error)]
pub enum LibraryError {
    #[error("library index: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error(transparent)]
    Format(#[from] FormatError),
    #[error("{0} is not a capture in this library")]
    NotInLibrary(PathBuf),
    #[error("file watcher: {0}")]
    Watch(#[from] notify::Error),
}

pub type Result<T, E = LibraryError> = std::result::Result<T, E>;

fn io_err(path: &Path) -> impl FnOnce(std::io::Error) -> LibraryError + '_ {
    move |source| LibraryError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// One indexed capture.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub path: PathBuf,
    /// The file stem.
    pub name: String,
    /// Unix seconds.
    pub captured_at: i64,
    pub app: String,
    pub window_title: String,
    pub url: Option<String>,
    pub width: u32,
    pub height: u32,
    /// Number of annotation objects.
    pub annotations: u32,
    pub tags: Vec<String>,
    pub favorite: bool,
    pub in_trash: bool,
    pub file_size: u64,
    /// The file's modification time in Unix nanoseconds; changes whenever the file does. For
    /// a capture in the trash it is when it was moved there.
    pub modified_ns: i64,
}

impl Entry {
    /// What the library shows as the capture's name: the window title, or the file name.
    pub fn title(&self) -> &str {
        if self.window_title.trim().is_empty() {
            &self.name
        } else {
            self.window_title.trim()
        }
    }
}

/// Which part of the library to list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scope {
    /// Everything not in the trash.
    #[default]
    All,
    Favorites,
    Trash,
}

/// List order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sort {
    #[default]
    Newest,
    Oldest,
    Name,
}

/// A library search. Every field narrows the result.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Query {
    /// Words that must each appear (case-insensitively) in the name, window title, app, URL
    /// or a tag.
    pub text: String,
    pub scope: Scope,
    /// Capture time range in Unix seconds, `from` inclusive, `to` exclusive.
    pub from: Option<i64>,
    pub to: Option<i64>,
    /// Exact source app name.
    pub app: Option<String>,
    /// A tag, compared case-insensitively.
    pub tag: Option<String>,
    pub sort: Sort,
    pub limit: Option<usize>,
}

/// Counts for the library sidebar (none include the trash, except `trash`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Counts {
    pub all: usize,
    pub favorites: usize,
    pub trash: usize,
    /// `(app, captures)`, most captures first.
    pub apps: Vec<(String, usize)>,
    /// `(tag, captures)`, most captures first.
    pub tags: Vec<(String, usize)>,
    /// Capture times (Unix seconds) of every capture, for date buckets in local time.
    pub times: Vec<i64>,
}

/// What a sync changed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SyncReport {
    pub indexed: usize,
    pub removed: usize,
    pub unchanged: usize,
    /// `.scln` files that could not be read (corrupt, too new…).
    pub failed: usize,
}

/// The library folder and its index.
#[derive(Debug)]
pub struct Library {
    root: PathBuf,
    conn: Mutex<Connection>,
    revision: AtomicU64,
    /// Held while a path is re-read and written to the index, so two threads (the watcher and
    /// the app's worker) never write an older read over a newer one.
    refresh_lock: Mutex<()>,
}

/// Where a capture sits in the library.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Key {
    /// `name.scln` or `Trash/name.scln`, as the file system spells it.
    rel: String,
    /// `rel` normalised for comparison; see [`normalize`].
    norm: String,
    in_trash: bool,
}

/// `s` as file names compare on this platform. On Windows, NTFS compares names by upper-casing
/// each UTF-16 unit through the volume's table; this approximates that with each character's
/// simple (one-to-one) upper-case mapping, for characters in the Basic Multilingual Plane only
/// (NTFS does not fold surrogate pairs). So `ς`, `σ` and `Σ` match and the Kelvin sign does not
/// match `k`, as on NTFS. The volume's exact table can only be read through Win32 calls, which
/// this crate does not make; it can differ for a few characters whose case mapping changed
/// after the volume was formatted.
fn normalize(s: &str) -> String {
    if cfg!(windows) {
        s.chars()
            .map(|c| {
                if u32::from(c) > 0xFFFF {
                    return c;
                }
                let mut up = c.to_uppercase();
                match (up.next(), up.next()) {
                    (Some(u), None) if u32::from(u) <= 0xFFFF => u,
                    _ => c,
                }
            })
            .collect()
    } else {
        s.to_owned()
    }
}

/// `path` as a comparable string: on Windows without a verbatim (`\\?\`) prefix, with `/` read
/// as a separator and repeated or trailing separators dropped, then [`normalize`]d.
fn path_key(path: &Path) -> String {
    let s = path.to_string_lossy();
    if !cfg!(windows) {
        return s.into_owned();
    }
    let s = if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else {
        s.strip_prefix(r"\\?\").unwrap_or(&s).to_owned()
    };
    let s = s.replace('/', r"\");
    // Repeated separators and a trailing one name the same folder (but keep a UNC `\\`).
    let (lead, rest) = s.split_at(if s.starts_with(r"\\") { 2 } else { 0 });
    let mut joined: String = lead.to_owned();
    joined.push_str(
        &rest
            .split('\\')
            .enumerate()
            .filter(|(i, c)| *i == 0 || !c.is_empty())
            .map(|(_, c)| c)
            .collect::<Vec<_>>()
            .join(r"\"),
    );
    normalize(&joined)
}

/// True when `a` and `b` name the same file as far as names go: on Windows ignoring case (see
/// [`normalize`]), a verbatim `\\?\` prefix and the separator spelling (see [`path_key`]).
pub fn same_path(a: &Path, b: &Path) -> bool {
    path_key(a) == path_key(b)
}

/// Files the start-up sync may delete (stale temporary files and empty name reservations)
/// must be at least this old, so a save in progress is never disturbed.
const STALE_AFTER: Duration = Duration::from_secs(60);

fn unix_secs(t: SystemTime) -> i64 {
    unix_ns(t).div_euclid(1_000_000_000)
}

/// Normalises a tag: trimmed, inner whitespace collapsed, at most [`MAX_TAG_CHARS`]. `None`
/// when nothing is left.
pub fn normalize_tag(tag: &str) -> Option<String> {
    let t: String = tag
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_TAG_CHARS)
        .collect();
    (!t.is_empty()).then_some(t)
}

fn tag_key(tag: &str) -> String {
    tag.to_lowercase()
}

/// The key of `tag` as the index stores it: normalised, then case-folded.
fn normalized_tag_key(tag: &str) -> Option<String> {
    normalize_tag(tag).map(|t| tag_key(&t))
}

fn unix_ns(t: SystemTime) -> i64 {
    match t.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_nanos()).unwrap_or(i64::MAX),
        Err(e) => -i64::try_from(e.duration().as_nanos()).unwrap_or(i64::MAX),
    }
}

fn is_capture_name(name: &str) -> bool {
    !sc_format::atomic::is_temp_name(name)
        && Path::new(name)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case(EXTENSION))
}

/// Builds the lowercase text searched by [`Query::text`].
fn search_text(name: &str, meta: &Metadata) -> String {
    let mut s = vec![name, &meta.window_title, &meta.app_name];
    if let Some(u) = &meta.url {
        s.push(u);
    }
    s.extend(meta.tags.iter().map(String::as_str));
    s.join("\n").to_lowercase()
}

impl Library {
    /// Opens the library at `root` (created if missing) with its index at `db` (created or
    /// migrated). Call [`Library::sync`] afterwards to catch up with the folder.
    ///
    /// # Errors
    /// When the folders or the database cannot be created.
    pub fn open(root: &Path, db: &Path) -> Result<Self> {
        std::fs::create_dir_all(root).map_err(io_err(root))?;
        if let Some(dir) = db.parent() {
            std::fs::create_dir_all(dir).map_err(io_err(dir))?;
        }
        let mut conn = Connection::open(db)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        schema::migrate(&mut conn)?;
        Ok(Self {
            root: root.to_path_buf(),
            conn: Mutex::new(conn),
            revision: AtomicU64::new(1),
            refresh_lock: Mutex::new(()),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn trash_dir(&self) -> PathBuf {
        self.root.join(TRASH_DIR)
    }

    /// Changes whenever the index changes, so views know when to query again.
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::SeqCst)
    }

    fn bump(&self) {
        self.revision.fetch_add(1, Ordering::SeqCst);
    }

    fn conn(&self) -> MutexGuard<'_, Connection> {
        // A panic while holding the lock leaves SQLite itself consistent; keep going.
        self.conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The index key for `path`. `None` for paths outside the library folder and its trash,
    /// and for files that are not captures.
    fn key(&self, path: &Path) -> Option<Key> {
        let name = path.file_name()?.to_str()?;
        if !is_capture_name(name) {
            return None;
        }
        let parent = path.parent()?;
        let (rel, in_trash) = if same_path(parent, &self.root) {
            (name.to_owned(), false)
        } else if same_path(parent, &self.trash_dir()) {
            (format!("{TRASH_DIR}/{name}"), true)
        } else {
            return None;
        };
        Some(Key {
            norm: normalize(&rel),
            rel,
            in_trash,
        })
    }

    fn path_of(&self, key: &str) -> PathBuf {
        key.split('/').fold(self.root.clone(), |p, c| p.join(c))
    }

    /// The `.scln` files in the library folder and the trash.
    fn scan(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for dir in [self.root.clone(), self.trash_dir()] {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for e in entries.flatten() {
                let path = e.path();
                if e.file_type().is_ok_and(|t| t.is_file()) && self.key(&path).is_some() {
                    out.push(path);
                }
            }
        }
        out
    }

    /// Deletes our own stale leftovers in the library folder and the trash: temporary files
    /// of an interrupted save, and empty name reservations, once older than a minute. Call it
    /// once at start-up, before [`Library::sync`]: while the app runs its own saves may
    /// legitimately leave such files for a moment.
    pub fn clean_leftovers(&self) {
        let now = SystemTime::now();
        for dir in [self.root.clone(), self.trash_dir()] {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for e in entries.flatten() {
                let Ok(meta) = e.metadata() else { continue };
                let name = e.file_name().to_string_lossy().into_owned();
                let ours = sc_format::atomic::is_own_temp_name(&name)
                    || (is_capture_name(&name) && meta.len() == 0);
                let stale = meta
                    .modified()
                    .ok()
                    .and_then(|m| now.duration_since(m).ok())
                    .is_some_and(|age| age >= STALE_AFTER);
                if meta.is_file() && ours && stale {
                    match std::fs::remove_file(e.path()) {
                        Ok(()) => {
                            tracing::info!(file = %name, "removed a stale leftover");
                        }
                        Err(err) => {
                            tracing::warn!(file = %name, error = %err, "could not remove a stale leftover");
                        }
                    }
                }
            }
        }
    }

    /// Brings the index in line with the folder: new and changed files are read, missing ones
    /// dropped. Unchanged files (same size and modification time) are not opened. Files are
    /// never deleted here; see [`Library::clean_leftovers`].
    ///
    /// # Errors
    /// On database errors; unreadable files are counted in [`SyncReport::failed`].
    pub fn sync(&self) -> Result<SyncReport> {
        let mut report = SyncReport::default();
        let files = self.scan();
        let mut seen = std::collections::HashSet::new();
        for path in &files {
            if let Some(key) = self.key(path) {
                seen.insert(key.norm);
            }
            match self.refresh(path)? {
                Refresh::Indexed => report.indexed += 1,
                Refresh::Unchanged => report.unchanged += 1,
                Refresh::Failed => report.failed += 1,
                Refresh::Removed | Refresh::Ignored => {}
            }
        }
        let rows: Vec<(String, String)> = {
            let conn = self.conn();
            let mut stmt = conn.prepare("SELECT path_key, rel_path FROM captures")?;
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?
        };
        // Re-check each row not seen in the scan rather than deleting it outright: the watcher
        // may have indexed a file created after the scan.
        for (_, rel) in rows.into_iter().filter(|(k, _)| !seen.contains(k)) {
            if self.refresh(&self.path_of(&rel))? == Refresh::Removed {
                report.removed += 1;
            }
        }
        if report.indexed + report.removed > 0 {
            self.bump();
        }
        tracing::info!(?report, "library synced");
        Ok(report)
    }

    /// Empties the index and reads every file again.
    ///
    /// # Errors
    /// See [`Library::sync`].
    pub fn rebuild(&self) -> Result<SyncReport> {
        self.conn().execute("DELETE FROM captures", [])?;
        self.bump();
        self.sync()
    }

    /// Re-reads one path after it changed: indexes it if it is a capture that exists, drops
    /// it from the index otherwise. Returns true when the index may have changed.
    ///
    /// # Errors
    /// On database errors.
    pub fn refresh_path(&self, path: &Path) -> Result<bool> {
        let changed = matches!(
            self.refresh_with(path, true)?,
            Refresh::Indexed | Refresh::Removed | Refresh::Failed
        );
        if changed {
            self.bump();
        }
        Ok(changed)
    }

    fn refresh(&self, path: &Path) -> Result<Refresh> {
        self.refresh_with(path, false)
    }

    /// Re-reads `path` into the index. Unless `force`, a file whose size and modification time
    /// match the index is not opened (file times are only as fine as the system timer, so two
    /// quick saves can share one; explicit refreshes therefore always read).
    #[allow(clippy::too_many_lines)] // one read, one upsert
    fn refresh_with(&self, path: &Path, force: bool) -> Result<Refresh> {
        let Some(key) = self.key(path) else {
            return Ok(Refresh::Ignored);
        };
        let _serial = self
            .refresh_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let in_trash = key.in_trash;
        let meta = match std::fs::metadata(path) {
            Ok(m) if m.is_file() => m,
            _ => {
                let n = self
                    .conn()
                    .execute("DELETE FROM captures WHERE path_key = ?1", [&key.norm])?;
                return Ok(if n > 0 {
                    Refresh::Removed
                } else {
                    Refresh::Ignored
                });
            }
        };
        let size = i64::try_from(meta.len()).unwrap_or(i64::MAX);
        let modified = unix_ns(meta.modified().unwrap_or(SystemTime::UNIX_EPOCH));
        let known: Option<(i64, i64, String, Option<i64>)> = self
            .conn()
            .query_row(
                "SELECT file_size, modified_ns, rel_path, trashed_at FROM captures
                 WHERE path_key = ?1",
                [&key.norm],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        if !force
            && known
                .as_ref()
                .is_some_and(|k| (k.0, k.1) == (size, modified))
        {
            return Ok(Refresh::Unchanged);
        }
        // When the capture arrived in the trash: kept from the index if it was already there,
        // otherwise now (also after a rebuild, which only delays the purge).
        let trashed_at = in_trash.then(|| {
            known
                .as_ref()
                .and_then(|k| k.3)
                .unwrap_or_else(|| unix_secs(SystemTime::now()))
        });
        let summary = match sc_format::read_summary(path) {
            Ok(s) => s,
            Err(e) => {
                // An empty file is a name reserved by a save in progress; anything else is a
                // file we cannot read. Neither is listed.
                if size > 0 {
                    tracing::warn!(path = %path.display(), error = %e, "skipping unreadable capture");
                }
                self.conn()
                    .execute("DELETE FROM captures WHERE path_key = ?1", [&key.norm])?;
                return Ok(Refresh::Failed);
            }
        };
        let doc = &summary.document;
        let m = &doc.metadata;
        let name = path
            .file_stem()
            .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
        let captured_at = m.captured_at.parse::<jiff::Timestamp>().map_or(
            modified.div_euclid(1_000_000_000),
            jiff::Timestamp::as_second,
        );
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let id: i64 = tx.query_row(
            "INSERT INTO captures (rel_path, name, in_trash, captured_at, app, window_title, url,
                width, height, annotations, favorite, file_size, modified_ns, search, path_key,
                trashed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
             ON CONFLICT (path_key) DO UPDATE SET rel_path = ?1, name = ?2, in_trash = ?3,
                captured_at = ?4, app = ?5, window_title = ?6, url = ?7, width = ?8,
                height = ?9, annotations = ?10, favorite = ?11, file_size = ?12,
                modified_ns = ?13, search = ?14, trashed_at = ?16
             RETURNING id",
            params![
                key.rel,
                name,
                in_trash,
                captured_at,
                m.app_name,
                m.window_title,
                m.url,
                doc.canvas.width,
                doc.canvas.height,
                i64::try_from(doc.objects.len() + doc.unknown_objects.len()).unwrap_or(i64::MAX),
                m.favorite,
                size,
                modified,
                search_text(&name, m),
                key.norm,
                trashed_at,
            ],
            |r| r.get(0),
        )?;
        tx.execute("DELETE FROM tags WHERE capture_id = ?1", [id])?;
        let mut seen = std::collections::HashSet::new();
        for (i, tag) in m
            .tags
            .iter()
            .map(String::as_str)
            .filter_map(normalize_tag)
            .enumerate()
        {
            if seen.insert(tag_key(&tag)) {
                tx.execute(
                    "INSERT INTO tags (capture_id, position, tag, tag_key) VALUES (?1, ?2, ?3, ?4)",
                    params![id, i64::try_from(i).unwrap_or(i64::MAX), tag, tag_key(&tag)],
                )?;
            }
        }
        tx.commit()?;
        Ok(Refresh::Indexed)
    }

    /// Captures matching `q`.
    ///
    /// # Errors
    /// On database errors.
    pub fn search(&self, q: &Query) -> Result<Vec<Entry>> {
        self.select(q, None)
    }

    /// [`Library::search`], or only the capture with index key `key` when given.
    #[allow(clippy::too_many_lines)] // builds one SQL query
    fn select(&self, q: &Query, key: Option<&str>) -> Result<Vec<Entry>> {
        use rusqlite::types::Value;
        let mut sql = String::from(
            "SELECT c.id, c.rel_path, c.name, c.captured_at, c.app, c.window_title, c.url,
                c.width, c.height, c.annotations, c.favorite, c.in_trash, c.file_size,
                c.modified_ns
             FROM captures c WHERE 1 = 1",
        );
        let mut args: Vec<Value> = Vec::new();
        if let Some(k) = key {
            args.push(Value::Text(k.to_owned()));
            let _ = write!(sql, " AND c.path_key = ?{}", args.len());
        }
        match (key, q.scope) {
            (Some(_), _) => {}
            (None, Scope::All) => sql.push_str(" AND c.in_trash = 0"),
            (None, Scope::Favorites) => sql.push_str(" AND c.in_trash = 0 AND c.favorite = 1"),
            (None, Scope::Trash) => sql.push_str(" AND c.in_trash = 1"),
        }
        for word in q.text.to_lowercase().split_whitespace() {
            args.push(Value::Text(word.to_owned()));
            let _ = write!(sql, " AND instr(c.search, ?{}) > 0", args.len());
        }
        if let Some(from) = q.from {
            args.push(Value::Integer(from));
            let _ = write!(sql, " AND c.captured_at >= ?{}", args.len());
        }
        if let Some(to) = q.to {
            args.push(Value::Integer(to));
            let _ = write!(sql, " AND c.captured_at < ?{}", args.len());
        }
        if let Some(app) = &q.app {
            args.push(Value::Text(app.clone()));
            let _ = write!(sql, " AND c.app = ?{}", args.len());
        }
        if let Some(tag) = &q.tag {
            args.push(Value::Text(tag_key(tag)));
            let _ = write!(
                sql,
                " AND EXISTS (SELECT 1 FROM tags t WHERE t.capture_id = c.id AND t.tag_key = ?{})",
                args.len()
            );
        }
        sql.push_str(match q.sort {
            Sort::Newest => " ORDER BY c.captured_at DESC, c.name DESC",
            Sort::Oldest => " ORDER BY c.captured_at ASC, c.name ASC",
            // Sorted below, on the displayed name with Unicode case folding, which SQLite's
            // `lower` (ASCII only) cannot do; the limit is applied after that.
            Sort::Name => " ORDER BY c.captured_at DESC",
        });
        if let Some(limit) = q.limit.filter(|_| q.sort != Sort::Name) {
            args.push(Value::Integer(i64::try_from(limit).unwrap_or(i64::MAX)));
            let _ = write!(sql, " LIMIT ?{}", args.len());
        }
        let conn = self.conn();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(args), |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                Entry {
                    path: PathBuf::new(),
                    name: r.get(2)?,
                    captured_at: r.get(3)?,
                    app: r.get(4)?,
                    window_title: r.get(5)?,
                    url: r.get(6)?,
                    width: r.get(7)?,
                    height: r.get(8)?,
                    annotations: r.get(9)?,
                    tags: Vec::new(),
                    favorite: r.get(10)?,
                    in_trash: r.get(11)?,
                    file_size: u64::try_from(r.get::<_, i64>(12)?).unwrap_or(0),
                    modified_ns: r.get(13)?,
                },
            ))
        })?;
        let mut found = Vec::new();
        for row in rows {
            let (id, rel, mut e) = row?;
            e.path = self.path_of(&rel);
            found.push((id, e));
        }
        if q.sort == Sort::Name {
            // Stable, so equal names stay newest first.
            found.sort_by_cached_key(|(_, e)| e.title().to_lowercase());
            if let Some(limit) = q.limit {
                found.truncate(limit);
            }
        }
        let (ids, mut out): (Vec<i64>, Vec<Entry>) = found.into_iter().unzip();
        // Tags in a few batched queries rather than one per capture.
        let mut tags: std::collections::HashMap<i64, Vec<String>> =
            std::collections::HashMap::new();
        for chunk in ids.chunks(500) {
            let marks = vec!["?"; chunk.len()].join(",");
            let mut stmt = conn.prepare(&format!(
                "SELECT capture_id, tag FROM tags WHERE capture_id IN ({marks})
                 ORDER BY capture_id, position"
            ))?;
            let rows = stmt.query_map(rusqlite::params_from_iter(chunk), |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (id, tag) = row?;
                tags.entry(id).or_default().push(tag);
            }
        }
        for (id, e) in ids.iter().zip(&mut out) {
            e.tags = tags.remove(id).unwrap_or_default();
        }
        Ok(out)
    }

    /// The index entry for `path`, if it is an indexed capture.
    ///
    /// # Errors
    /// On database errors.
    pub fn entry(&self, path: &Path) -> Result<Option<Entry>> {
        let Some(key) = self.key(path) else {
            return Ok(None);
        };
        Ok(self.select(&Query::default(), Some(&key.norm))?.pop())
    }

    /// Counts for the sidebar.
    ///
    /// # Errors
    /// On database errors.
    pub fn counts(&self) -> Result<Counts> {
        let conn = self.conn();
        let n = |v: i64| usize::try_from(v).unwrap_or(0);
        let count =
            |sql: &str| -> rusqlite::Result<usize> { conn.query_row(sql, [], |r| r.get(0)).map(n) };
        let pairs = |sql: &str| -> rusqlite::Result<Vec<(String, usize)>> {
            let mut stmt = conn.prepare(sql)?;
            stmt.query_map([], |r| Ok((r.get(0)?, n(r.get(1)?))))?
                .collect()
        };
        let times = {
            let mut stmt = conn.prepare("SELECT captured_at FROM captures WHERE in_trash = 0")?;
            stmt.query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?
        };
        Ok(Counts {
            all: count("SELECT count(*) FROM captures WHERE in_trash = 0")?,
            favorites: count("SELECT count(*) FROM captures WHERE in_trash = 0 AND favorite = 1")?,
            trash: count("SELECT count(*) FROM captures WHERE in_trash = 1")?,
            apps: pairs(
                "SELECT app, count(*) AS n FROM captures WHERE in_trash = 0 AND app <> ''
                 GROUP BY app ORDER BY n DESC, app",
            )?,
            tags: pairs(
                "SELECT min(t.tag), count(*) AS n FROM tags t JOIN captures c ON c.id = t.capture_id
                 WHERE c.in_trash = 0 GROUP BY t.tag_key ORDER BY n DESC, t.tag_key",
            )?,
            times,
        })
    }

    fn require_key(&self, path: &Path) -> Result<Key> {
        self.key(path)
            .ok_or_else(|| LibraryError::NotInLibrary(path.to_path_buf()))
    }

    /// Changes a capture's metadata in its file, then re-indexes it.
    fn update(&self, path: &Path, change: impl FnOnce(&mut Metadata)) -> Result<Metadata> {
        self.require_key(path)?;
        let meta = sc_format::update_metadata(path, change)?;
        self.refresh_path(path)?;
        Ok(meta)
    }

    /// Adds `tag` (normalised; ignored if the capture already has it, in any case).
    ///
    /// # Errors
    /// When the file cannot be updated.
    pub fn add_tag(&self, path: &Path, tag: &str) -> Result<Metadata> {
        let Some(tag) = normalize_tag(tag) else {
            return self.update(path, |_| {});
        };
        let key = tag_key(&tag);
        self.update(path, |m| {
            if !m
                .tags
                .iter()
                .any(|t| normalized_tag_key(t).as_ref() == Some(&key))
            {
                m.tags.push(tag);
            }
        })
    }

    /// Removes `tag`, compared as the library lists tags: normalised (see [`normalize_tag`])
    /// and case-insensitively, so a tag written into the file with odd spacing (by another
    /// build or by hand) can be removed by the name the library shows.
    ///
    /// # Errors
    /// When the file cannot be updated.
    pub fn remove_tag(&self, path: &Path, tag: &str) -> Result<Metadata> {
        let Some(key) = normalized_tag_key(tag) else {
            return self.update(path, |_| {});
        };
        self.update(path, |m| {
            m.tags
                .retain(|t| normalized_tag_key(t).as_ref() != Some(&key));
        })
    }

    /// Marks or unmarks a favourite.
    ///
    /// # Errors
    /// When the file cannot be updated.
    pub fn set_favorite(&self, path: &Path, favorite: bool) -> Result<Metadata> {
        self.update(path, |m| m.favorite = favorite)
    }

    /// Moves `path` to `dir`, under a free name, and re-indexes both paths.
    fn move_to(&self, path: &Path, dir: &Path) -> Result<PathBuf> {
        std::fs::create_dir_all(dir).map_err(io_err(dir))?;
        let stem = path
            .file_stem()
            .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
        // Reserve the destination name so nothing there is ever replaced.
        let dest = sc_format::atomic::reserve_path(dir, &stem, EXTENSION).map_err(io_err(dir))?;
        if let Err(e) = sc_format::atomic::rename_with_retry(path, &dest) {
            let _ = std::fs::remove_file(&dest);
            return Err(io_err(path)(e));
        }
        self.refresh(path)?;
        Ok(dest)
    }

    /// Moves a capture into the trash and returns its new path. The index records when, and
    /// the file's modification time is set to now as well, so the 30 days also survive an
    /// index rebuild. If the time cannot be stamped the move is undone: an old modification
    /// time would get the capture purged at the next start.
    ///
    /// # Errors
    /// When the capture is not in the library folder, or cannot be moved or stamped.
    pub fn move_to_trash(&self, path: &Path) -> Result<PathBuf> {
        if self.require_key(path)?.in_trash {
            return Ok(path.to_path_buf());
        }
        let dest = self.move_to(path, &self.trash_dir())?;
        // Retried briefly: a virus scanner or the indexer may hold the just-moved file.
        let mut touched = Ok(());
        for attempt in 0..5_u64 {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(50 * attempt));
            }
            touched = std::fs::OpenOptions::new()
                .write(true)
                .open(&dest)
                .and_then(|f| f.set_modified(SystemTime::now()));
            if touched.is_ok() {
                break;
            }
        }
        if let Err(e) = touched {
            tracing::warn!(path = %dest.display(), error = %e, "could not stamp the trash time; moving it back");
            match self.move_to(&dest, &self.root.clone()) {
                Ok(back) => {
                    self.refresh_with(&back, true)?;
                }
                Err(undo) => {
                    tracing::error!(path = %dest.display(), error = %undo, "could not move it back");
                    self.refresh_with(&dest, true)?;
                }
            }
            self.bump();
            return Err(io_err(&dest)(e));
        }
        self.refresh_with(&dest, true)?;
        self.bump();
        Ok(dest)
    }

    /// Moves a capture out of the trash and returns its new path.
    ///
    /// # Errors
    /// When the capture is not in the trash or cannot be moved.
    pub fn restore(&self, path: &Path) -> Result<PathBuf> {
        if !self.require_key(path)?.in_trash {
            return Ok(path.to_path_buf());
        }
        let dest = self.move_to(path, &self.root.clone())?;
        self.refresh_with(&dest, true)?;
        self.bump();
        Ok(dest)
    }

    /// Deletes captures that have been in the trash for more than [`TRASH_DAYS`] days: both the
    /// time the index recorded and the file's modification time (stamped when it was trashed)
    /// must be that old. So a file dropped into the trash by another program (with an old
    /// modification time) or a capture trashed before an index rebuild waits the full 30 days
    /// from when the index first saw it, and a modification time in the future never purges.
    /// Both times come from the system clock, though: a clock set weeks ahead purges early.
    ///
    /// Files in the trash that cannot be read as captures are not indexed, so they have no
    /// recorded trash time: they are never deleted here (they may not be ours) and are
    /// logged instead, for the user to remove. Returns how many captures were deleted.
    ///
    /// # Errors
    /// On database errors; files that cannot be deleted are logged and skipped.
    pub fn purge_trash(&self, now: SystemTime) -> Result<usize> {
        let cutoff = now
            .checked_sub(Duration::from_secs(TRASH_DAYS * 24 * 3600))
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let Ok(entries) = std::fs::read_dir(self.trash_dir()) else {
            return Ok(0);
        };
        let mut purged = 0;
        for e in entries.flatten() {
            let path = e.path();
            let Some(key) = self.key(&path) else {
                continue;
            };
            let old_file = e
                .metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|t| t < cutoff);
            if !old_file {
                continue;
            }
            // Make sure the index knows the file (a new one counts as trashed now).
            if self.refresh(&path)? == Refresh::Failed {
                tracing::warn!(path = %path.display(), "an unreadable file in the trash is never purged; delete it by hand");
                continue;
            }
            let trashed_at: Option<i64> = self
                .conn()
                .query_row(
                    "SELECT trashed_at FROM captures WHERE path_key = ?1",
                    [&key.norm],
                    |r| r.get(0),
                )
                .optional()?
                .flatten();
            if trashed_at.is_none_or(|t| t >= unix_secs(cutoff)) {
                continue;
            }
            match std::fs::remove_file(&path) {
                Ok(()) => {
                    purged += 1;
                    self.refresh(&path)?;
                }
                Err(e) => {
                    tracing::warn!(path = %path.display(), error = %e, "could not purge from the trash");
                }
            }
        }
        if purged > 0 {
            self.bump();
            tracing::info!(purged, "trash purged");
        }
        Ok(purged)
    }
}

/// What [`Library::refresh`] did with a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refresh {
    Indexed,
    Unchanged,
    Removed,
    /// Not a capture (or a missing one that was never indexed).
    Ignored,
    /// A capture file that could not be read; not listed.
    Failed,
}

#[cfg(test)]
mod tests;
