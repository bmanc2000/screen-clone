# Screen Clone milestone plan

How the work runs: a coordinator (the project thread's Claude) owns this plan, hands each
milestone's steps to worker agents, and has a **separate review agent** review every milestone's
code before it is marked done. Findings are fixed or recorded under the milestone's notes.
Each step is ticked when it is merged to `main` with tests passing. After each milestone the
coordinator updates [ARCHITECTURE.md](ARCHITECTURE.md) and the status table below.

## Status

| Milestone | State | Done when |
| --- | --- | --- |
| M0 Skeleton | Done | `task test` and `task lint` pass locally and in CI |
| M1 Capture | Done (manual multi-monitor checks pending) | A hotkey capture lands on the clipboard and in the library in under 1 s |
| M2 Editor core | In progress | A capture can be annotated and exported |
| M3 `.scln` and library | Not started | Reopening a capture restores every annotation as editable |
| M4 Full toolset | Not started | Every tool works in both themes |
| M5 Polish | Not started | Snagit can be uninstalled |

## M0 Skeleton

- [x] Repo `bmanc2000/screen-clone`, public, no collaborators, MIT licence
- [x] Cargo workspace with `sc-core`, `sc-render`, `sc-format`, `sc-library`, `sc-capture`, `sc-app`
- [x] Latest dependency versions pinned in `[workspace.dependencies]`; `Cargo.lock` committed
- [x] Workspace lints (`unsafe_code` denied outside `sc-capture`, clippy pedantic warnings)
- [x] `Taskfile.yml`: setup, build, run, test, lint, fmt, deny, coverage, clean, ci
- [x] Shared `CARGO_TARGET_DIR` across worktrees via the Taskfile
- [x] `sc-core`: geometry types, `Document`, `Object` enum, `Style`, `Metadata` with serde and tests
- [x] `sc-app`: tray icon and global hotkey that logs a message
- [x] CI: Windows job with cached toolchain and build, fmt and clippy before tests, cargo-deny
- [x] Independent code review; findings addressed

Notes:

- 2026-12-19: Workspace, docs, Taskfile, cargo-deny and CI landed in `4ecba90`.
  `research/snagit/` is gitignored because those screenshots show personal captures.
- Review (separate agent) found 13 issues; all fixed in the follow-up commit:
  - `unsafe_code` is `deny`, not `forbid`, so `sc-capture` can opt in for Win32 calls.
  - `Metadata::default()` now has `scale_factor = 1.0` (was 0.0, a divide-by-zero risk).
  - `Document::validate()` rejects NaN/inf/negative geometry before save and on load, so a bad
    drag can never produce an unopenable file. Proptests cover NaN and infinity.
  - `Document` has `formatVersion`; newer majors are rejected. Objects of unknown types load
    into `unknown_objects` and are written back on save instead of failing the whole file.
  - `Metadata` is no longer part of `document.json` (`#[serde(skip)]`); it goes to
    `metadata.json` as the spec says.
  - CI: runs on `main` are never cancelled (only `main` saves the cache); PRs have no
    `paths-ignore` so docs-only PRs still report if checks become required.
  - Dependencies build at `opt-level = 1` instead of 2 to keep cold CI builds cheaper.
  - Hotkey and tray events use event handlers that wake egui, instead of 10 Hz polling.
  - Colour parser rejects `+` signs; step badge bounds scale with font size; Taskfile works
    outside a git checkout; hotkey test compares `HotKey` values, not display strings.

## M1 Capture

- [x] `CaptureBackend` trait and fake backend in `sc-capture`
- [x] Windows backend: enumerate monitors with DPI, grab all monitors, list top-level windows with rects, app name and title
- [ ] Cursor capture as a separate image with hotspot (partial: real position, built-in arrow; see notes)
- [x] Overlay window per monitor showing the frozen image (egui viewport, borderless, top-most)
- [x] Region drag with live size, handles, arrow-key nudge, Enter/Esc/Space
- [x] Window highlight under cursor and click-to-capture
- [x] Magnifier with pixel grid, coordinates and hex colour
- [x] Floating toolbar: Region, Window, Fullscreen, All monitors, delay, cursor, send-to (send-to deferred; see notes)
- [x] Copy to clipboard and save PNG to the library folder
- [x] Hotkeys: capture, repeat last region, active window, open library (library only logs until M4)
- [x] Tests: fake backend selection maths, DPI scaling, region clamping; Windows smoke test
- [x] Independent code review; findings addressed

Notes:

- 2026-12-19 (coordinator): two independent reviews. First found 3 bugs (racing saves, drags missing the last pixel, uncancellable delay) and 6 risks; second review of the fixes found monitor-slot misalignment after a skipped monitor, zoom-affected DPI check and locked-placeholder renames. All fixed; CI green on PR #1 (cached build 5 min vs 13 min cold). The manual checklist below still needs a person with a multi-monitor setup.

- 2026-12-19: All capture maths is in physical virtual-desktop pixels (`sc_capture::PxRect`,
  right/bottom exclusive). `MonitorMapping` converts overlay points to pixels using the overlay
  window's real width in points, not the reported DPI, so egui zoom or a DPI mismatch cannot skew
  the selection.
- 2026-12-19: One overlay viewport per monitor via `ViewportBuilder::with_monitor(i)` (borderless
  fullscreen on that monitor). This avoids a single window spanning monitors of different DPI,
  which Windows resizes on `WM_DPICHANGED`. It relies on winit and xcap listing monitors in the
  same `EnumDisplayMonitors` order. Overlay state is `overlay::state::OverlayState`, a plain struct
  with unit tests; the egui code in `overlay/mod.rs` only draws it and feeds input.
- 2026-12-19: Interaction model: in Region mode a drag makes a region and a click (under 3 px of
  movement) takes the window under the cursor; a click outside an existing selection clears it.
  Window mode ignores drags. Space takes the monitor under the cursor; Enter or a double-click
  inside the selection accepts; Esc or closing an overlay window cancels. "3 s delay" closes the
  overlay, waits 3 s and freezes the screen again (so menus can be opened first).
- 2026-12-19: Windows are listed with xcap; the EnumWindows index gives z-order (xcap's `z()`
  re-enumerates all windows per call). Our own process's windows and minimised windows are
  skipped. xcap logs an error for elevated windows it cannot open; the app's default log filter
  turns xcap's own logging off (its failures still reach us as errors). Freezing one monitor plus
  the window list took about 60 ms on the dev machine.
- 2026-12-19: Cursor position comes from `GetCursorPos` (`windows-sys` 0.101, the only unsafe
  block, in `sc-capture/src/windows.rs`). **Follow-up:** the cursor image is a built-in arrow
  scaled to the monitor DPI; reading the real cursor bitmap (`GetCursorInfo`, `GetIconInfo`,
  monochrome and colour cursors) is left for a later milestone. The cursor is composited only when
  the toolbar's Cursor toggle is on (off by default); M3 will store it as its own object instead.
- 2026-12-19: On accept the image is copied to the clipboard (`arboard`) and saved atomically
  (`.png.part` then rename) as `Documents\Screen Clone\YYYY-MM-DD_HH-MM-SS.png`, with `_2`, `_3`
  suffixes on clashes, on a worker thread. The timestamp is the moment of the freeze.
- 2026-12-19: `screen-clone --capture` opens the overlay at start-up, for testing without the
  global hotkey.
- 2026-12-19: Left for later: send-to destinations in the toolbar (nothing to send to until the
  editor and library exist); hiding the main status window before freezing (it currently appears
  in captures if it is on screen; it becomes a tray-only app with the editor in M2); the Windows
  smoke test `lists_and_captures_at_least_one_monitor` is `#[ignore]` because it needs an
  interactive desktop (`cargo test -p sc-capture -- --ignored`; passes locally). The overlay was
  started on a single-monitor machine and ran without errors, but mixed-DPI multi-monitor setups
  and the interactive flow were not exercised by hand.
- 2026-12-19 (review fixes): saves and clipboard copies run on one `capture-saver` thread; the
  final file name is reserved with `create_new` (so same-second captures get `_2`, `_3`) and the
  PNG is written to a unique hidden `.part` file, then renamed over the reservation; both are
  removed on error. Drags include both end pixels, so corner-to-corner selects the whole desktop
  in either direction. A pending delayed capture can be cancelled from the main window or the tray
  menu ("Cancel delayed capture"). A monitor that fails to capture is logged and skipped; capture
  fails only when none succeed. Each overlay window checks its measured bounds against its
  monitor (±2 px for fractional-scale rounding), re-matches by position if winit and xcap order
  monitors differently, and cancels with an error log if a window never lands on a captured
  monitor within 90 frames. If the home overlay is not focused (e.g. after a delayed capture),
  it retries `Focus` and then `AttachThreadInput` + `SetForegroundWindow` on its uniquely titled
  window, up to five times. Monitors larger than the GPU's maximum texture size are downscaled for
  display only. The magnifier leaves pixels off every monitor empty. The clipboard copy fills
  inter-monitor gaps with black; the PNG keeps them transparent. Small selections (shorter side up
  to 4× the grab radius) move when pressed inside instead of grabbing a handle.
- 2026-12-19: Freeze timing on the dev machine: monitor pixels 57 ms, window list and cursor 4 ms
  (10 windows). Window enumeration stays on the UI thread for now because the overlay needs it
  immediately; revisit if it shows up in profiles on busier desktops.
- 2026-12-19 (second review): each captured frame keeps its OS enumeration index
  (`MonitorInfo::index`), and its overlay window opens on that toolkit monitor, so a skipped
  monitor no longer shifts the others. Window-to-frame matching is a pure, tested function
  (`overlay/slots.rs`): a window keeps its frame if its measured bounds match, otherwise takes
  the free frame it does cover, and no frame is shown twice. A window that matches no free frame
  within 90 frames is closed (the capture is cancelled only if every window closes); unverified
  windows paint nothing. Bounds use `native_pixels_per_point` and keyboard zoom is off. Renaming
  the temp file over the reserved name retries 5 times, 50 ms apart, then reserves the next free
  name (up to 3 names) before failing, because Explorer, antivirus or OneDrive can briefly hold
  the empty placeholder. Temp files get the Windows hidden attribute.

Manual test checklist (run before closing M1; none of these can run in CI):

- [ ] Secondary monitor left of the primary (negative x): region, window and Space captures land
  on the right pixels
- [ ] Secondary monitor above the primary (negative y)
- [ ] Mixed scaling, 100% + 150%: selection edges match the frozen image on both monitors
- [ ] Drag a region across two monitors; the saved PNG is stitched correctly
- [ ] Esc cancels the overlay; toolbar Cancel cancels the overlay
- [ ] "3 s delay", then Cancel in the main window and in the tray menu: no overlay appears
- [ ] After "3 s delay" the overlay has keyboard focus (arrows and Esc work without clicking)
- [ ] Pressing the capture hotkey while the overlay is open does nothing
- [ ] Two captures in the same second both save (`_2` suffix) and the clipboard holds the last one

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
