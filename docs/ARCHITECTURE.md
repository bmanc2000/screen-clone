# Screen Clone architecture

Screen Clone is a Windows-first screenshot tool written in Rust that replaces Snagit's image
workflow: press a global hotkey, pick a region, window or screen, annotate the capture in a
modern editor, then save, copy, or keep it in a searchable library. Video is out of scope.

- Product spec: <https://claude.ai/artifact/Bc4jY2X86vY1gSfHhVntjp>
- UI mocks: <https://claude.ai/artifact/EJPWwg8fQUQDy5mNpeGMun> (PNG copies in `research/mocks/`)
- Milestone plan and progress: [PLAN.md](PLAN.md)

## Goals

- Capture in under a second from a global hotkey (default **Ctrl+Shift+Alt+S**).
- Edit before saving; every annotation stays an editable object.
- A native `.scln` file keeps annotations editable; PNG, JPEG, WebP and BMP export flatten them.
- A library of every capture with thumbnails, search, tags, source-app and date filters.
- A modern editor UI with dark and light themes that follow Windows by default.

## Workspace

One Cargo workspace, six crates. Only `sc-capture` and `sc-app` touch Windows APIs; the rest is
plain Rust that builds and tests on any platform.

```
sc-app ──┬──> sc-capture ──┐
         ├──> sc-library ──┼──> sc-format ──┐
         ├──> sc-render ───┼────────────────┼──> sc-core
         └─────────────────┴────────────────┘
```

| Crate | Responsibility | Key dependencies |
| --- | --- | --- |
| `sc-core` | Document model: canvas, crop, annotation objects, styles, metadata; commands with undo/redo | `serde`, `serde_json`, `uuid`, `thiserror` |
| `sc-render` | Rasterises a document: export, thumbnails, blur/pixelate, spotlight, magnify, effects | `tiny-skia`, `image` (PNG/JPEG/WebP/BMP), `ab_glyph`, `epaint_default_fonts` (bundled fallback font) |
| `sc-format` | Reads and writes `.scln` archives atomically; `.snagx` import (M5) | `zip` (deflate only), `serde_json`, `sha2`, `image` (PNG, WebP thumbnail) |
| `sc-library` | Library folder, SQLite index, watcher, search, tags, trash | `rusqlite` (bundled SQLite), `notify`, `jiff` |
| `sc-capture` | `CaptureBackend` trait, Windows backend (monitors, windows, DPI, cursor), fake backend for tests | `xcap`, `windows-sys`, `image` |
| `sc-app` | Tray, global hotkeys, overlay, editor and library UI, settings | `eframe`/`egui`, `global-hotkey`, `tray-icon`, `arboard`, `jiff`, `rfd`; `egui_kittest` and `tempfile` for tests |

### Module layout (files kept under ~1,000 lines)

- `sc-format/src`: `lib.rs` (constants, errors, `Manifest`, `Contents`, hashing, PNG and thumbnail
  encoding), `read.rs` (`Archive` with its limits, image decoding, read entry points, `update_metadata`),
  `write.rs` (`Carry`, archive encoding, the `save*` functions), `existing.rs` (`Existing`,
  `Fingerprint`), `atomic.rs`, `tests.rs`. Public paths are unchanged (re-exported from `lib.rs`).
- `sc-app/src`: `main.rs` (the `App`), `cli.rs` (arguments, `--open`, backend), `shell.rs`
  (library index, Explorer, tray icon, window helpers), `output/` (`mod.rs` job types and `Worker`,
  `pending.rs` `PendingSaves`, `saver.rs` the worker thread), `editor/` (`mod.rs`, `canvas.rs`,
  `frame.rs` the Image size and effects window and its canvas preview, `icons.rs`,
  `properties/{mod,options,presets,layers}.rs`, `state/{mod,tools,text,create,handles}.rs`,
  `view.rs`, `widgets.rs`), `presets.rs` (saved presets), `library_window.rs` with
  `library_window/{filter,paint}.rs`. Tests sit in `tests.rs` beside each.
- `sc-core/src`: `lib.rs` (`Document`), `object.rs` (kinds and their limits), `slot.rs`
  (`StyleSlot`: per-tool default styles), `effects.rs` (effects, output scale and their limits),
  `style.rs`, `geometry.rs`, `command.rs`.
- `sc-render/src`: `lib.rs` (`flatten`, `render_region`, encoding), `draw.rs` (vector objects,
  text, callouts, steps), `redact.rs` (blur, pixelate, magnify, spotlight, highlight blending,
  the patch cache), `effects.rs` (scale, padding, border, torn edge, shadow, editor preview),
  `text.rs`.

### Dependency rules

- Lower crates never depend on higher ones; `sc-core` depends on nothing in the workspace.
- All versions live in `[workspace.dependencies]`; crates use `dep.workspace = true`.
- Use the latest stable release of every dependency; `cargo deny` checks advisories, licences
  and duplicate versions in CI.

## Data flow

1. **Hotkey** (`global-hotkey`) fires in `sc-app`'s event loop.
2. **Freeze**: `sc-capture` grabs every monitor before any overlay is drawn, so menus survive.
3. **Overlay**: a borderless, top-most window per monitor shows the frozen image, window
   highlights, the region rectangle, magnifier and toolbar.
4. **Commit**: the selected pixels plus metadata (time, app, window title, monitor, DPI) become an
   `sc_core::Document` with the cursor as its own object.
5. **Persist first**: on the output worker thread, the capture is copied to the clipboard,
   `sc-format` writes the `.scln` into the library folder and `sc-library` indexes it; only
   then does the editor open it, so a crash never loses a capture. (If the file cannot be
   written the capture still opens, unsaved, with an error.)
6. **Edit**: the editor mutates the document only through `sc_core::Command`s (undo/redo).
   Ctrl+S, switching to another capture, and quitting save it back into the same `.scln`.
7. **Export**: `sc-render` flattens to PNG/JPEG/WebP/BMP or to the clipboard.

## The `.scln` format

A ZIP archive (PNG entries stored, JSON deflated):

```
manifest.json     formatVersion, appVersion, renderer level, part list
document.json     document id, canvas size, crop, effects, objects in z-order
metadata.json     capture time, source app, window title, URL, monitor, DPI
base.png          original pixels, never modified
flattened.png     current render, for other apps and quick preview
thumbnail.webp    320 px wide, for the library grid
assets/<sha256>.png   cursor and any other bitmap object
```

- `document.json` carries the document's `id`, a random UUID given when the capture is made and
  kept through every save, tag change and move. A save that falls back to a new capture gives
  the copy a fresh id. Files without an id (none outside tests) match no document, so they are
  never replaced: a save of one becomes a new capture. The field is additive within format
  version 1 (unknown fields are ignored), so the version stays 1.
- `document.json` carries `formatVersion` (currently 1). Objects whose `type` this build does
  not know are kept verbatim and written back on save. `Document::validate()` runs on every
  save and load and rejects non-finite or negative geometry.
- Coordinates are base-image pixels. Bitmaps are referenced by hash, never Base64 in JSON.
- Blur, spotlight and magnify store parameters and re-render from `base.png`.
- Since M4, `document.json` may carry `effects` (`padding {size, color}`, `border {width,
  color}`, `tornEdge {top, right, bottom, left, depth}`, `shadow {offsetX, offsetY, blur,
  color}`, each left out when off) and `scale` (output scale, left out at 1). Both are
  additive within format version 1, so the version stays 1; older builds ignore them (and
  would drop them on save). `flattened.png` and the thumbnail are rendered with them, so
  `flattened.png` may be larger than the canvas: readers accept up to the document's
  `output_size()`. Object kinds are unchanged (M3 already knew every type).
- Every parameter read from a file is range-checked by `Document::validate` (rejecting the
  file): blur radius 0–250, step value 1–99,999, at most 100,000 pen points, stroke width and
  font size up to 1,000, spotlight darkness 0–1, padding up to 1,000 px, border 200, torn
  depth 100, shadow blur 100 and offset ±100, scale 0.05–8; with any effect or an upscale the
  whole canvas's export must fit 16,384 px a side and 64 MP. The renderer clamps further
  (blur at least 10 px, pixelate blocks at least 8 px, magnification at most 32×; a document holds at most 5,000 objects).
- **Redaction.** Blur and pixelate patches are computed from the base, snapped outwards to
  whole pixels and drawn opaque whatever the object's opacity; every pixelate block averages a
  full block-sized window; magnifiers sample the base with every visible redaction applied. So
  `flattened.png`, the thumbnail, exports and the clipboard never hold the original pixels
  under a visible blur. `base.png` deliberately keeps them (that is what keeps the blur
  editable), so a `.scln` file is not safe to share as a redacted image; the editor and the
  README say so. A hidden blur hides nothing.
- `formatVersion` major bumps are rejected with a clear error; unknown fields within a major are
  ignored. Saves are atomic (temp file in the same folder, then rename).
- `manifest.json` has its own `formatVersion` (archive layout, currently 1) besides
  `document.json`'s; both are checked. Unknown entries are ignored. `renderer` is the level of
  the build that wrote `flattened.png` and the thumbnail (`sc_format::RENDERER_LEVEL`, 2 from M4);
  Copy, Export and thumbnails use the stored renders only when it is at least this build's level
  (a missing stamp counts as 0), and otherwise render the document again.
- `metadata.json` also holds the library's `tags` and `favorite`, so they live in the file and
  survive an index rebuild. A tag or favourite change rewrites only `metadata.json`, copying
  the other entries raw. Saving from the editor keeps the tags and favourite already in the
  file, so library edits made while a capture is open are not overwritten.
- `base.png` bytes are kept in memory with the document, so a save never re-encodes it.
  `flattened.png` and `thumbnail.webp` (lossless, at most 320 px wide and 2048 px tall, keeping
  the aspect ratio) are re-rendered on every save; readers treat them as caches and do not
  require them (Copy and Export render the document when `flattened.png` is missing or
  broken).
- The SHA-256 of the stored `document.json` is the document's *version*. It changes with the
  annotations but not with a tag or favourite change or a move. The editor remembers the
  version it opened or last saved; a save into an existing file only replaces it when the file
  holds the same document id (the one guarantee against overwriting another capture: the
  output worker's path bookkeeping of moves and created files is best-effort, and a mistake
  there can only make a duplicate) and still holds that version (or the one this app last wrote for the same open document), and
  otherwise writes the edits as a new capture, so a late or retried save never replaces newer
  edits. A save older (by export sequence) than one already written for the same open
  document, into a file that still holds it, is skipped. A document whose file was deleted is
  likewise saved once as a new capture, and its later saves go to that file.
- Only assets referenced by Image objects are written, so a deleted object's bitmap goes with
  it; while the document holds objects of unknown types (which may refer to assets this build
  cannot see) every asset in the file is read and written back. Each is checked against its
  SHA-256 name on write and read, and the same bitmap is stored once. Those unreferenced
  assets are read last (after every part this build needs); one that is unreadable, over a
  limit or does not match its hash is skipped with a warning, not fatal. A save into (or
  beside) a file holding the same document id copies every such `assets/` entry it does not
  write itself raw from that file (`ZipWriter::raw_copy_file`, never decompressed) and lists
  it in the manifest, so skipped assets survive byte for byte. The identity check and the copy
  use one open handle.
- Reading never trusts the archive: at most 4096 entries; names with `..`, a root, a drive or a
  backslash reject the file; JSON entries are read through a 32 MiB limit and images through
  512 MiB whatever their headers say. A PNG's header is read before it is decoded: `base.png`
  must match the canvas and `flattened.png` must fit within it (otherwise Copy and Export
  render the document instead); anything but 8-bit RGBA, which is all the app writes, is
  refused; and decoding may allocate only what the declared size needs plus 16 MiB (never more
  than 2 GiB, at most 32768 px per side). The 16 MiB is the `png` crate's own budget from
  construction, so an ICC profile that inflates large is dropped at 16 MiB.

## Library

- Default folder `Documents\Screen Clone`; index at `%LOCALAPPDATA%\ScreenClone\library.db`.
- Files are the source of truth; the index can always be rebuilt from them. Only `.scln` files
  directly in the folder (and in `Trash`) are indexed; other files, subfolders, temp files and
  unreadable captures are skipped.
- On start-up a sync compares each file's size and modification time with the index and
  re-reads only changed files; a `notify` watcher (300 ms debounce) keeps it current while the
  app runs. The schema has a version (`PRAGMA user_version`) with append-only migrations; an
  index from a newer build is dropped and rebuilt.
- Search matches every word, case-insensitively (Unicode lower-casing in Rust, then `instr`,
  so no wildcards), against the file name, window title, app, URL and tags.
- Trash is the `Trash` subfolder. Moving a capture there records the time in the index and
  sets the file's modification time to now (the move is undone if that fails); a capture is
  purged at start-up only when both are over 30 days old, so a file dropped into the trash by
  Explorer (keeping an old time) or a future modification time never purges early; a system
  clock set weeks ahead does. Stamping the time is retried briefly in case a scanner holds the
  file. Unreadable files in the trash have no recorded trash time, so they are never purged;
  they are logged for the user to delete. Restoring never overwrites a newer capture with the
  same name (it gets a `_2` suffix).
- Index keys are case-insensitive on Windows, approximating NTFS: each BMP character is
  upper-cased by its one-to-one mapping (so final sigma matches and the Kelvin sign is not
  `k`), a `\\?\` prefix is ignored and `/` counts as a separator. Sort by name orders the
  shown title (window title, else file name) after Unicode lower-casing, in Rust. Explicit refreshes (watcher, app) always re-read
  the file and are serialised, so an older read never overwrites a newer one; only the
  start-up sync skips files by size and modification time. Only at start-up, before that sync,
  the app deletes our own stale temp files (`.<stem>.<pid>-<n>.<ext>.part`) and empty name
  reservations older than a minute; later syncs (a watcher overflow) delete nothing. Watcher
  batches are applied after 300 ms of quiet or 2 s at most, and more than
  256 paths become a full sync.
- Archives decompress at most 1 GiB in total; assets at most 32 MiB and thumbnails 16 MiB
  each. Thumbnails larger than 320 × 2048 are refused before decoding.
  Assets carried raw into a save (see the decisions log) are each at most 32 MiB and in
  total at most 256 MiB compressed (comments and extra fields included); the rest are
  dropped with a warning.

## UI

- egui via eframe (wgpu). The design system below maps tokens onto `egui::Visuals`.
- Editor: tool rail (56 px), canvas, properties panel (280 px), filmstrip (96 px).
- Library: filter sidebar (248 px), grid/list, details panel (312 px).

## Design system

All UI colour comes from `crates/sc-app/src/theme/` (`mod.rs` tokens and egui visuals,
`components.rs` shared pieces, `tests.rs` enforcement). A capture-bar bug (pale text on pale
buttons) came from a panel that painted a hardcoded dark fill while its buttons used the app's
light visuals; this system exists so that cannot recur.

Tokens are named by role, never by hue. Annotation colours (the default styles in `sc-core`) are
document content, not UI, and are not tokens.

| Token | Role | Dark | Light |
| --- | --- | --- | --- |
| bg | window background | #0F1115 | #F6F7F9 |
| surface | panels, windows, floating bars | #171A21 | #FFFFFF |
| surface_2 | inputs, buttons, hovered rows | #1F232C | #EEF0F4 |
| border | hairlines | #2A2F3A | #E2E5EA |
| text | body text | #E7E9EE | #14171F |
| text_muted | secondary and hint text | #9AA3B2 | #5B6474 |
| accent | solid accent fills, outlines | #8B6CFF | #6246EA |
| accent_text | accent as text on a pale accent tint | #AA98FF | #5338D0 |
| on_accent | text and icons on `accent` | #0F1115 | #FFFFFF |
| danger | errors | #F25C5C | #C93232 |
| on_danger | text and icons on `danger` | #0F1115 | #FFFFFF |
| focus | focus and selection ring | #8B6CFF | #6246EA |
| scrim | dim outside a crop | black 55% | black 55% |
| on_scrim | lines drawn over the scrim | #FFFFFF | #FFFFFF |
| backdrop | dim over the frozen desktop (capture overlay) | black 43% | black 43% |
| handle_fill | handle and toggle-knob fill | #FFFFFF | #FFFFFF |
| control_off | an off toggle's track | #6B7487 | #7A8394 |
| shadow | shadow under the canvas image | black 55% | black 20% |
| grid_line | magnifier pixel grid | white 16% | white 16% |

`Tokens::accent_hover()` derives the hovered solid-accent fill (the accent mixed 12% towards
`text`), so `on_accent` keeps its contrast in both themes.

**On-pairs.** A colour drawn on a solid fill has an `on_` partner: `on_accent` on `accent`,
`on_danger` on `danger`, `on_scrim` on `scrim` (over white or black). `text` and `text_muted`
go on `bg`, `surface` and `surface_2`; `accent_text` on accent tints of those; `handle_fill`
against `accent` and `control_off`.

**Schemes.** `theme::scoped(ui, Theme::Dark)` sets the visuals of a region to a fixed theme and
returns its tokens. The capture overlay always uses the dark scheme this way. Any surface that
paints its own fill must be scoped like this, and take every colour in it from the returned
tokens.

**Components** (`theme/components.rs`): `floating_frame` (toolbar and popover card),
`panel_frame` (side panels), `paint_pill` (info label background), `muted`, `hint`,
`section_header`. Each takes the tokens to draw with.

**Rules**

1. No raw colours in UI code. `theme::tests::ui_code_has_no_raw_colours` fails on
   `Color32::from_*` or a named `Color32::` constant anywhere under `sc-app/src` except the theme
   module and test files. A genuine exception carries a trailing `// colour-ok: <reason>`
   (used for "no tint" image multipliers, `TRANSPARENT` no-fill, and converting document colours).
2. A surface that sets its own fill uses a scheme (above).
3. Every pair is contrast-tested: `every_defined_pair_meets_wcag_aa_in_both_themes` checks text
   at 4.5:1, muted text and non-text UI (focus ring, handles, toggle track and knob) at 3:1.
4. To add a token: add the field to `Tokens` with a role comment, give it a value in `DARK` and
   `LIGHT`, add its pairs to the contrast test, and add a row above.

## Tooling

- **Taskfile** (`task --list`) wraps every command; CI calls the same tasks.
- **Shared build cache across worktrees**: the Taskfile sets `CARGO_TARGET_DIR` to
  `<parent of repo>/.screen-clone-target` (override with `SC_TARGET_DIR`). Cargo locks and
  fingerprints the directory, so worktrees share it safely. `task clean` clears it.
- **CI** (GitHub Actions, Windows): fmt and clippy first, then nextest, then `cargo deny`.
  `Swatinem/rust-cache` keyed on `Cargo.lock` and the toolchain; docs-only changes skip CI;
  superseded runs are cancelled.

## Testing strategy

| Crate | Tests |
| --- | --- |
| `sc-core` | Unit tests per command and its undo; `proptest` that edit-then-undo restores the document |
| `sc-render` | Golden-image tests against checked-in PNGs with a small tolerance (`task golden:update` re-records) |
| `sc-format` | Round-trip, version, corrupt-file, and "no bitmaps in JSON" tests |
| `sc-library` | Integration tests on temp folders: index, watcher, search, trash |
| `sc-capture` | Fake backend everywhere; Windows-only tests behind `#[cfg(windows)]` |
| `sc-app` | `egui_kittest` UI interaction and snapshot tests |

## Decisions log

| Date | Decision | Why |
| --- | --- | --- |
| 2026-12-19 | Rust workspace of six crates | Keeps Windows code isolated and the core testable headless |
| 2026-12-19 | egui/eframe for UI | Pure Rust; immediate mode suits a canvas with live handles |
| 2026-12-19 | `.scln` = ZIP of PNG + JSON | Mirrors `.snagx` but avoids its Base64-in-JSON bloat |
| 2026-12-19 | Hotkey Ctrl+Shift+Alt+S | Rarely bound; Print Screen takeover comes in M5 |
| 2026-12-19 | MIT licence, public repo | Requested public; MIT is the simplest permissive choice |
| 2026-12-19 | `unsafe_code = "deny"` workspace-wide; only `sc-capture` opts in | Win32 capture needs FFI; everything else stays safe |
| 2026-12-19 | Unknown object types are preserved, not rejected | Older builds can open files from newer builds of the same major version |
| 2026-12-19 | Hotkey and tray events wake egui via handlers | Zero idle CPU; works while the window is hidden to the tray |
| 2026-12-19 | Commands return their exact inverse; undo restores whole objects | Exact undo with float geometry; drags and slider moves merge into one step |
| 2026-12-19 | Editor canvas draws annotations with `sc-render` into a texture | The canvas matches the export pixel for pixel; one renderer to test |
| 2026-12-19 | `ab_glyph` + glyph outlines filled by tiny-skia for text, not `cosmic-text` | Small and pure Rust, no new duplicate crates; no complex shaping needed yet |
| 2026-12-19 | Closing the editor hides it to the tray; Quit is in the tray menu | The app must stay alive for the capture hotkey |
| 2026-12-19 | Tags and favourites are stored in each `.scln`'s `metadata.json` | Files are the source of truth; a rebuilt index keeps them |
| 2026-12-19 | The trash time is the file's modification time, set when it is trashed | Survives index rebuilds without another field in the file |
| 2026-12-19 | The editor opens a capture only after its `.scln` is written (on the worker) | "Persist first" without blocking the UI thread; costs the save time on capture-to-editor latency |
| 2026-12-19 | The library is a second egui viewport; changes go through the output worker | Keeps file writes off the UI thread and in order with editor saves |
| 2026-12-19 | A save checks the file's `document.json` hash against the version it started from; a mismatch saves the edits as a new capture | File times are too coarse to tell two quick saves apart, and tag edits and moves rewrite the file without touching annotations |
| 2026-12-19 | A capture that could not be written is kept as a failed save for Retry and quit | It has no edits, so the "unsaved edits" path would drop it |
| 2026-12-19 | Index path keys upper-case each BMP character (schema v3), compared component-wise in safe Rust | Matches NTFS name rules closer than lower-casing; the volume's exact upcase table needs Win32 calls, kept out of `sc-library` |
| 2026-12-19 | Stale leftovers are deleted only at start-up | A sync mid-session (watcher overflow) must never touch files a save may be using |
| 2026-12-19 | An older save of a document arriving after a newer one was written is skipped, not saved as a new capture | The newer save is the user's latest state of the same document; a copy would bring back what they removed. The app already drops such failed saves once the newer one reports back |
| 2026-12-19 | The worker's move map is not followed while a file exists at a move's old path, and is pruned when the worker puts a file there | Moves are keyed by path (library ops carry no document); a file at the old path is a different document whose saves must stay its own |
| 2026-12-19 | Unwritten saves are never dropped for memory; above 512 MiB new captures are refused with an alert | Bounds memory while the library folder is unwritable without losing anything already captured |
| 2026-12-19 | `.scln` PNGs must be 8-bit RGBA; `flattened.png` must fit the canvas | The app writes only RGBA8, so no conversion copy is needed and a crafted header cannot allocate beyond what the document's own size allows |
| 2026-12-19 | Every document carries a UUID in `document.json`; a save replaces a file only when the ids match | Untouched same-size captures share a version hash, so version checks alone let a stale path (trash, then a new capture at the freed name) overwrite another capture. Path bookkeeping stays best-effort |
| 2026-12-19 | No format version bump for the document id | Additive field within major 1; older builds of the same major ignore it |
| 2026-12-19 | Skipped assets of unknown objects are carried with `raw_copy_file` from the same document's file; readable ones are still also kept in memory | Raw copy keeps over-limit or corrupt assets byte for byte; the in-memory copies cover a source file that has gone |
| 2026-12-19 | PNG `max_alloc` is set to the 16 MiB slack before the header is read | `image` passes `max_alloc` to `png` only at construction, and iCCP is inflated while the header is read |
| 2026-12-19 | The 512 MiB capture cap counts failed, waiting and in-flight saves and captures | Retry moved failed saves to an uncounted list, so Retry + capture could grow memory without limit |
| 2026-12-19 | No single-instance guard yet | A named mutex needs Win32 FFI (`unsafe`) or a new crate, and a guard alone would break `--open`/`--capture` while the tray app runs (needs forwarding to the running instance). Remaining risk: within one process a stale path can no longer overwrite another capture, but across two processes a narrow race remains inside one save's read-to-rename window, and two processes saving the same document lose edits to the last writer. Since 2026-12-19 a save re-checks the file's length and modification time just before the rename, and (since round 6) its id and `document.json`/`metadata.json` hash, which narrows that window to the re-check and the rename; it is not a guarantee |
| 2026-12-19 | Just before replacing a file, a save compares its length and modification time with those from before it was read; a change saves the edits as a new capture | Encoding takes seconds after the check, long enough for OneDrive restoring a version or another program to write the file. The new capture carries the same raw assets (see below) |
| 2026-12-19 | Assets carried raw total at most 256 MiB compressed per save, each at most 32 MiB; the in-memory archive is reserved up front (superseded the 1 GiB cap) | They are copied into an in-memory archive; a doubling `Vec` would peak at twice the cap, and a crafted multi-GB orphan must not crash the save |
| 2026-12-19 | The re-check before a replace also compares the document id and a hash of `document.json` + `metadata.json` (`sc_format::Fingerprint`), after the length and time; a file that cannot be read to tell is reported as such | Length and time can stay the same across a change (FAT32 2 s times, tools that restore mtimes). Both entries are small |
| 2026-12-19 | Carried assets are chosen from the central directory (each counted with its comment and extra fields toward the caps); only those entries are opened, and one that cannot be opened, overruns the central directory or fails to copy is dropped (the save is encoded again without carried assets) rather than failing the save | One damaged entry must not make every save of a file fail; a raw copy of an entry claiming more data than the file holds would write a damaged entry |
| 2026-12-19 | When the re-check declines a replace, the new capture carries assets from the archive just encoded (in memory), not from the changed file; carried bytes are also dropped if the open file was changed in place while they were copied, and then the fallback new capture lacks the unknown objects' assets (the original file is not replaced and keeps them) | Another program may have rewritten the file in place, and the open handle then reads its new bytes. Residual: a change during the copy that keeps length, time and fingerprint goes unnoticed; it can only affect assets of unknown objects. Rebuilding the carry from the changed file was declined (M3 review round 7): unknown object types exist only in future builds, and nothing is lost |
| 2026-12-20 | Effects and output scale are document parameters applied after the annotations, not edits to `base.png` | Keeps the capture untouched and every effect editable, like blur |
| 2026-12-20 | `effects` and `scale` added within `document.json` format version 1 | Additive; M3 builds ignore them. Risk accepted: an M3 build re-saving an M4 file drops the effects, and would draw blurs as placeholders in its `flattened.png` (only a downgrade does this) |
| 2026-12-20 | Redaction is always opaque and pixel-snapped; magnifiers sample the redacted base | No opacity, anti-aliased edge or lens may show a pixel a blur hides |
| 2026-12-20 | Spotlights render together, dimming outside the union of their rectangles | Spec: "one or more rectangles"; drawing each alone would dim the others' areas |
| 2026-12-20 | Highlights multiply over light pixels and screen over dark ones | A multiply marker vanishes on dark screenshots; the spec wants defaults that read on both |
| 2026-12-20 | Default styles per object family live in `sc_core::StyleSlot` | One source for the editor, presets and golden images |
| 2026-12-20 | Presets saved as JSON in `%APPDATA%\ScreenClone\presets.json`, defaults per slot | Settings window comes in M5; a missing or broken file must never block the editor |
| 2026-12-20 | Strong blurs run on a box-averaged copy; `sc-render` is opt-level 2 in dev | A 1080p blur took over a second unoptimised; now 72 ms uncached, ~11 ms cached at 4K |
| 2026-12-20 | Pen strokes are collected outside the document and inserted once on release | Replacing a growing point list per move is quadratic |
| 2026-12-19 | When the output worker stops, saves waiting for a result become failed and captures in flight are reported lost; `snapshot` checks the worker is alive before freezing | Nothing would ever report on them, and a capture must be refused before the user frames it, not after |
| 2026-12-20 | `manifest.json` carries `renderer: 2`, written by every save; stored `flattened.png` and thumbnail are trusted only at that level or above, else the document is rendered again. No format major bump | An older build re-saving an M4 file writes placeholder blurs over the original text and no stamp; those renders must never reach Copy or Export. Older builds still open M4 files (accepted), but their renders are ignored |
| 2026-12-20 | Blur floor 10 px, pixelate floor 8 px (lower stored values are raised when rendering, not rejected); at most 5,000 objects per document | 4 px left text legible; each blur or magnifier costs a pass over the base, so a crafted object count must not hang or exhaust memory |
| 2026-12-20 | An editor layer wider than the GPU texture limit is drawn downscaled, never dropped; the effects preview likewise | A dropped layer would hide every blur on the canvas |
| 2026-12-20 | Presets save through one serialised writer that writes only the newest JSON per path, via `atomic::write_replace`; egui sliders and drag values use `SliderClamping::Edits` / `clamp_existing_to_range(false)` and act only when changed | Overlapping saves could truncate `presets.json`; clamping an existing value to a UI range rewrote documents just by opening a window or selecting an object |
| 2026-12-20 | `Patches` is keyed by redaction parameters only, not base identity | Sound because each base image owns one cache; a caller that swaps the base must make a new one (commented in `redact.rs`) |
| 2026-12-20 | Colours are semantic tokens with `on_` pairs, fixed-scheme regions use `theme::scoped`, and a test bans raw `Color32` literals in UI code | A hardcoded dark panel with light-theme buttons made unreadable text; contrast is now tested per pair, in both themes |
