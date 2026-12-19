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
            &self.window_title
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

    /// The index key for `path`: `name.scln` or `Trash/name.scln`. `None` for paths outside
    /// the library folder and its trash, and for files that are not captures.
    fn key(&self, path: &Path) -> Option<(String, bool)> {
        let name = path.file_name()?.to_str()?;
        if !is_capture_name(name) {
            return None;
        }
        let parent = path.parent()?;
        if parent == self.root {
            Some((name.to_owned(), false))
        } else if parent == self.trash_dir() {
            Some((format!("{TRASH_DIR}/{name}"), true))
        } else {
            None
        }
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

    /// Brings the index in line with the folder: new and changed files are read, missing ones
    /// dropped. Unchanged files (same size and modification time) are not opened.
    ///
    /// # Errors
    /// On database errors; unreadable files are counted in [`SyncReport::failed`].
    pub fn sync(&self) -> Result<SyncReport> {
        let mut report = SyncReport::default();
        let files = self.scan();
        let mut seen = std::collections::HashSet::new();
        for path in &files {
            if let Some((key, _)) = self.key(path) {
                seen.insert(key);
            }
            match self.refresh(path)? {
                Refresh::Indexed => report.indexed += 1,
                Refresh::Unchanged => report.unchanged += 1,
                Refresh::Failed => report.failed += 1,
                Refresh::Removed | Refresh::Ignored => {}
            }
        }
        let keys: Vec<String> = {
            let conn = self.conn();
            let mut stmt = conn.prepare("SELECT rel_path FROM captures")?;
            stmt.query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?
        };
        for key in keys.into_iter().filter(|k| !seen.contains(k)) {
            self.conn()
                .execute("DELETE FROM captures WHERE rel_path = ?1", [&key])?;
            report.removed += 1;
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
    /// it from the index otherwise. Returns true when the index changed.
    ///
    /// # Errors
    /// On database errors.
    pub fn refresh_path(&self, path: &Path) -> Result<bool> {
        let changed = matches!(
            self.refresh(path)?,
            Refresh::Indexed | Refresh::Removed | Refresh::Failed
        );
        if changed {
            self.bump();
        }
        Ok(changed)
    }

    fn refresh(&self, path: &Path) -> Result<Refresh> {
        let Some((key, in_trash)) = self.key(path) else {
            return Ok(Refresh::Ignored);
        };
        let meta = match std::fs::metadata(path) {
            Ok(m) if m.is_file() => m,
            _ => {
                let n = self
                    .conn()
                    .execute("DELETE FROM captures WHERE rel_path = ?1", [&key])?;
                return Ok(if n > 0 {
                    Refresh::Removed
                } else {
                    Refresh::Ignored
                });
            }
        };
        let size = i64::try_from(meta.len()).unwrap_or(i64::MAX);
        let modified = unix_ns(meta.modified().unwrap_or(SystemTime::UNIX_EPOCH));
        let known: Option<(i64, i64)> = self
            .conn()
            .query_row(
                "SELECT file_size, modified_ns FROM captures WHERE rel_path = ?1",
                [&key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if known == Some((size, modified)) {
            return Ok(Refresh::Unchanged);
        }
        let summary = match sc_format::read_summary(path) {
            Ok(s) => s,
            Err(e) => {
                // An empty file is a name reserved by a save in progress; anything else is a
                // file we cannot read. Neither is listed.
                if size > 0 {
                    tracing::warn!(path = %path.display(), error = %e, "skipping unreadable capture");
                }
                self.conn()
                    .execute("DELETE FROM captures WHERE rel_path = ?1", [&key])?;
                return Ok(Refresh::Failed);
            }
        };
        let doc = &summary.document;
        let m = &doc.metadata;
        let name = path
            .file_stem()
            .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
        let captured_at = m
            .captured_at
            .parse::<jiff::Timestamp>()
            .map_or(modified.div_euclid(1_000_000_000), jiff::Timestamp::as_second);
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let id: i64 = tx.query_row(
            "INSERT INTO captures (rel_path, name, in_trash, captured_at, app, window_title, url,
                width, height, annotations, favorite, file_size, modified_ns, search)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
             ON CONFLICT (rel_path) DO UPDATE SET name = ?2, in_trash = ?3, captured_at = ?4,
                app = ?5, window_title = ?6, url = ?7, width = ?8, height = ?9,
                annotations = ?10, favorite = ?11, file_size = ?12, modified_ns = ?13,
                search = ?14
             RETURNING id",
            params![
                key,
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
        use rusqlite::types::Value;
        let mut sql = String::from(
            "SELECT c.id, c.rel_path, c.name, c.captured_at, c.app, c.window_title, c.url,
                c.width, c.height, c.annotations, c.favorite, c.in_trash, c.file_size,
                c.modified_ns
             FROM captures c WHERE 1 = 1",
        );
        let mut args: Vec<Value> = Vec::new();
        match q.scope {
            Scope::All => sql.push_str(" AND c.in_trash = 0"),
            Scope::Favorites => sql.push_str(" AND c.in_trash = 0 AND c.favorite = 1"),
            Scope::Trash => sql.push_str(" AND c.in_trash = 1"),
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
            Sort::Name => " ORDER BY lower(c.window_title || c.name) ASC, c.captured_at DESC",
        });
        if let Some(limit) = q.limit {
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
        let mut tag_stmt =
            conn.prepare_cached("SELECT tag FROM tags WHERE capture_id = ?1 ORDER BY position")?;
        let mut out = Vec::new();
        for row in rows {
            let (id, key, mut e) = row?;
            e.path = self.path_of(&key);
            e.tags = tag_stmt
                .query_map([id], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            out.push(e);
        }
        Ok(out)
    }

    /// The index entry for `path`, if it is an indexed capture.
    ///
    /// # Errors
    /// On database errors.
    pub fn entry(&self, path: &Path) -> Result<Option<Entry>> {
        let Some((key, in_trash)) = self.key(path) else {
            return Ok(None);
        };
        let scope = if in_trash { Scope::Trash } else { Scope::All };
        Ok(self
            .search(&Query {
                scope,
                ..Query::default()
            })?
            .into_iter()
            .find(|e| self.key(&e.path).is_some_and(|(k, _)| k == key)))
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

    fn require_key(&self, path: &Path) -> Result<(String, bool)> {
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
        self.update(path, |m| {
            if !m.tags.iter().any(|t| tag_key(t) == tag_key(&tag)) {
                m.tags.push(tag);
            }
        })
    }

    /// Removes `tag`, compared case-insensitively.
    ///
    /// # Errors
    /// When the file cannot be updated.
    pub fn remove_tag(&self, path: &Path, tag: &str) -> Result<Metadata> {
        let key = tag_key(tag.trim());
        self.update(path, |m| m.tags.retain(|t| tag_key(t.trim()) != key))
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

    /// Moves a capture into the trash and returns its new path. Its modification time is set to
    /// now, which is when the 30 days start.
    ///
    /// # Errors
    /// When the capture is not in the library folder or cannot be moved.
    pub fn move_to_trash(&self, path: &Path) -> Result<PathBuf> {
        if self.require_key(path)?.1 {
            return Ok(path.to_path_buf());
        }
        let dest = self.move_to(path, &self.trash_dir())?;
        let touched = std::fs::OpenOptions::new()
            .write(true)
            .open(&dest)
            .and_then(|f| f.set_modified(SystemTime::now()));
        if let Err(e) = touched {
            tracing::warn!(path = %dest.display(), error = %e, "could not stamp the trash time");
        }
        self.refresh(&dest)?;
        self.bump();
        Ok(dest)
    }

    /// Moves a capture out of the trash and returns its new path.
    ///
    /// # Errors
    /// When the capture is not in the trash or cannot be moved.
    pub fn restore(&self, path: &Path) -> Result<PathBuf> {
        if !self.require_key(path)?.1 {
            return Ok(path.to_path_buf());
        }
        let dest = self.move_to(path, &self.root.clone())?;
        self.refresh(&dest)?;
        self.bump();
        Ok(dest)
    }

    /// Deletes captures that have been in the trash for more than [`TRASH_DAYS`] days (by
    /// their modification time, set when they were trashed). Returns how many were deleted.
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
            if self.key(&path).is_none() {
                continue;
            }
            let old = e
                .metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|t| t < cutoff);
            if !old {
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
