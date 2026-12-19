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
| `sc-format` | Reads and writes `.scln` archives; `.snagx` import (M5) | `zip`, `serde_json`, `sha2` |
| `sc-library` | Library folder, SQLite index, watcher, search, tags, trash | `rusqlite` (bundled), `notify` |
| `sc-capture` | `CaptureBackend` trait, Windows backend (monitors, windows, DPI, cursor), fake backend for tests | `xcap`, `windows-sys`, `image` |
| `sc-app` | Tray, global hotkeys, overlay, editor and library UI, settings | `eframe`/`egui`, `global-hotkey`, `tray-icon`, `arboard`, `jiff`, `rfd`; `egui_kittest` for tests |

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
5. **Persist first**: `sc-format` writes the `.scln` into the library folder and `sc-library`
   indexes it before the editor opens, so a crash never loses a capture.
6. **Edit**: the editor mutates the document only through `sc_core::Command`s (undo/redo).
7. **Export**: `sc-render` flattens to PNG/JPEG/WebP/BMP or to the clipboard.

## The `.scln` format

A ZIP archive (PNG entries stored, JSON deflated):

```
manifest.json     formatVersion, appVersion, part list
document.json     canvas size, crop, effects, objects in z-order
metadata.json     capture time, source app, window title, URL, monitor, DPI
base.png          original pixels, never modified
flattened.png     current render, for other apps and quick preview
thumbnail.webp    320 px wide, for the library grid
assets/<sha256>.png   cursor and any other bitmap object
```

- `document.json` carries `formatVersion` (currently 1). Objects whose `type` this build does
  not know are kept verbatim and written back on save. `Document::validate()` runs on every
  save and load and rejects non-finite or negative geometry.
- Coordinates are base-image pixels. Bitmaps are referenced by hash, never Base64 in JSON.
- Blur, spotlight and magnify store parameters and re-render from `base.png`.
- `formatVersion` major bumps are rejected with a clear error; unknown fields within a major are
  ignored. Saves are atomic (temp file in the same folder, then rename).

## Library

- Default folder `Documents\Screen Clone`; index at `%LOCALAPPDATA%\ScreenClone\library.db`.
- Files are the source of truth; the index can always be rebuilt from them.
- Trash is an app folder purged after 30 days.

## UI

- egui via eframe (wgpu). A custom `Theme` maps the design tokens below onto `egui::Visuals`.
- Editor: tool rail (56 px), canvas, properties panel (280 px), filmstrip (96 px).
- Library: filter sidebar (248 px), grid/list, details panel (312 px).

| Token | Dark | Light |
| --- | --- | --- |
| bg | #0F1115 | #F6F7F9 |
| surface | #171A21 | #FFFFFF |
| surface-2 | #1F232C | #EEF0F4 |
| border | #2A2F3A | #E2E5EA |
| text | #E7E9EE | #14171F |
| text-muted | #9AA3B2 | #5B6474 |
| accent | #8B6CFF | #6246EA |
| danger | #F25C5C | #D93C3C |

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
