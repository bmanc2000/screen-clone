# Screen Clone milestone plan

How the work runs: a coordinator (the project thread's Claude) owns this plan, hands each
milestone's steps to worker agents, and has a **separate review agent** review every milestone's
code before it is marked done. Findings are fixed or recorded under the milestone's notes.
Each step is ticked when it is merged to `main` with tests passing. After each milestone the
coordinator updates [ARCHITECTURE.md](ARCHITECTURE.md) and the status table below.

## Status

| Milestone | State | Done when |
| --- | --- | --- |
| M0 Skeleton | In progress | `task test` and `task lint` pass locally and in CI |
| M1 Capture | Not started | A hotkey capture lands on the clipboard and in the library in under 1 s |
| M2 Editor core | Not started | A capture can be annotated and exported |
| M3 `.scln` and library | Not started | Reopening a capture restores every annotation as editable |
| M4 Full toolset | Not started | Every tool works in both themes |
| M5 Polish | Not started | Snagit can be uninstalled |

## M0 Skeleton

- [ ] Repo `bmanc2000/screen-clone`, public, no collaborators, MIT licence
- [ ] Cargo workspace with `sc-core`, `sc-render`, `sc-format`, `sc-library`, `sc-capture`, `sc-app`
- [ ] Latest dependency versions pinned in `[workspace.dependencies]`; `Cargo.lock` committed
- [ ] Workspace lints (`unsafe_code` denied outside `sc-capture`, clippy pedantic warnings)
- [ ] `Taskfile.yml`: setup, build, run, test, lint, fmt, deny, coverage, clean, ci
- [ ] Shared `CARGO_TARGET_DIR` across worktrees via the Taskfile
- [ ] `sc-core`: geometry types, `Document`, `Object` enum, `Style`, `Metadata` with serde and tests
- [ ] `sc-app`: tray icon and global hotkey that logs a message
- [ ] CI: Windows job with cached toolchain and build, fmt and clippy before tests, cargo-deny
- [ ] Independent code review; findings addressed

Notes:

## M1 Capture

- [ ] `CaptureBackend` trait and fake backend in `sc-capture`
- [ ] Windows backend: enumerate monitors with DPI, grab all monitors, list top-level windows with rects, app name and title
- [ ] Cursor capture as a separate image with hotspot
- [ ] Overlay window per monitor showing the frozen image (egui viewport, borderless, top-most)
- [ ] Region drag with live size, handles, arrow-key nudge, Enter/Esc/Space
- [ ] Window highlight under cursor and click-to-capture
- [ ] Magnifier with pixel grid, coordinates and hex colour
- [ ] Floating toolbar: Region, Window, Fullscreen, All monitors, delay, cursor, send-to
- [ ] Copy to clipboard and save PNG to the library folder
- [ ] Hotkeys: capture, repeat last region, active window, open library
- [ ] Tests: fake backend selection maths, DPI scaling, region clamping; Windows smoke test
- [ ] Independent code review; findings addressed

Notes:

## M2 Editor core

- [ ] `Command` trait, undo/redo stack, property test for edit-then-undo
- [ ] `sc-render`: draw base image, crop, arrow, shape, text; export PNG/JPEG/WebP/BMP
- [ ] Golden-image test harness (`task golden:update`)
- [ ] Editor window layout: tool rail, canvas, properties panel, filmstrip placeholder
- [ ] Canvas: zoom, pan, fit; hit-testing, selection, move, resize handles
- [ ] Tools: select, arrow, shape, text, crop
- [ ] Properties panel bound to the selection's style
- [ ] Theme: dark and light from the design tokens, follow Windows
- [ ] Copy, Save as, Quick export
- [ ] `egui_kittest` tests for tool switching and undo
- [ ] Independent code review; findings addressed

Notes:

## M3 `.scln` and library

- [ ] `sc-format` writer and reader, atomic save, version checks
- [ ] Assets by SHA-256; thumbnail and flattened render on save
- [ ] Round-trip, corrupt-file and size tests
- [ ] `sc-library`: SQLite schema, migrations, index build and rebuild
- [ ] Folder watcher keeps the index current
- [ ] Search across name, window title, app, URL, tags
- [ ] Tags, favourites, trash with 30-day purge
- [ ] Library window: sidebar filters, grid/list, details panel, actions
- [ ] Editor filmstrip of recent captures
- [ ] Captures saved as `.scln` before the editor opens
- [ ] Independent code review; findings addressed

Notes:

## M4 Full toolset

- [ ] Callout, step (auto-numbering), highlight, pen
- [ ] Blur/pixelate, spotlight, magnify (parametric, re-rendered from base)
- [ ] Effects: border, shadow, torn edge
- [ ] Presets per tool, saved in settings
- [ ] Image size / canvas resize; colour picker
- [ ] Layers list with hide and lock
- [ ] Golden images for every tool in both themes' defaults
- [ ] Independent code review; findings addressed

Notes:

## M5 Polish

- [ ] Settings window: hotkey editor with clash detection, after-capture behaviour, theme, folders, naming
- [ ] Print Screen takeover toggle
- [ ] `.snagx` import (single file and whole folder)
- [ ] Installer (`task package`) and start-with-Windows option
- [ ] Performance pass: capture-to-editor under 1 s on a 4K monitor
- [ ] Independent code review; findings addressed

Notes:
