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
| M2 Editor core | Done | A capture can be annotated and exported |
| M3 `.scln` and library | Done | Reopening a capture restores every annotation as editable |
| M4 Full toolset | In review (PR #4) | Every tool works in both themes |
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

- [x] `Command` trait, undo/redo stack, property test for edit-then-undo
- [x] `sc-render`: draw base image, crop, arrow, shape, text; export PNG/JPEG/WebP/BMP
- [x] Golden-image test harness (`task golden:update`)
- [x] Editor window layout: tool rail, canvas, properties panel, filmstrip placeholder
- [x] Canvas: zoom, pan, fit; hit-testing, selection, move, resize handles
- [x] Tools: select, arrow, shape, text, crop
- [x] Properties panel bound to the selection's style
- [x] Theme: dark and light from the design tokens, follow Windows
- [x] Copy, Save as, Quick export
- [x] `egui_kittest` tests for tool switching and undo
- [x] Independent code review; findings addressed

Notes:

- 2026-12-19 (coordinator): two independent reviews. First: 9 findings (HiDPI zoom, silent loss of edits on new capture, text clipping, 4K redraw cost, highlight blending, crop snapping, edit-box font, capture race, font licence). Second, on the fixes: 7 more (uncommitted text, same-second names, failed auto-export, permanent capture exclusion, per-frame font copies, tile stretch, cache key). All fixed; CI green on PR #2.

- 2026-12-19 (branch `m2-editor`): editor core built.
  - `sc-core::command`: `Command` is an enum (insert, remove, move, resize, restyle, replace,
    reorder, crop, batch). `apply` returns the exact inverse; inverses restore whole objects,
    so undo is exact with float geometry. `History` caps undo at 500 steps;
    `apply_merging` folds a drag or slider gesture (and a just-drawn object's insert) into one
    step until `seal()`. Proptest: random command sequences, with and without merging, undo
    back to the original and redo forward to the edited document; failed commands change
    nothing.
  - `sc-render`: tiny-skia renderer for arrows (straight and quadratic, heads at either end,
    dot caps, white outline under the stroke), lines, rectangles, rounded rectangles, ellipses
    (stroke, fill, opacity via an offscreen layer, simple offset shadow), text, highlight
    (multiply), pen strokes and crop. Callout, step, blur, spotlight, magnify and image draw a
    dashed placeholder box until M4. Text uses `ab_glyph` outlines filled by tiny-skia, greedy
    word wrap and kerning (no complex shaping, no font fallback chain beyond one bundled font):
    common Windows families (Segoe UI, Arial, Calibri, Consolas…) load from `%WINDIR%\Fonts`,
    anything else falls back to the bundled Ubuntu Light; bold without a bold file is faked with
    a thin stroke. Export: PNG, JPEG (q90, over white), lossless WebP, BMP (over white).
  - Golden images in `crates/sc-render/tests/golden/` (arrows, shapes, text, crop/highlight/
    placeholders) use only the bundled font; tolerance is 3 per channel on up to 0.1 % of
    pixels; a failing test writes the actual image to the cargo target tmp dir.
    `task golden:update` re-records them.
  - Editor (`sc-app/src/editor`): the main window is now the editor (top bar, 56 px tool rail,
    canvas, 280 px properties panel, 96 px filmstrip placeholder), with an empty state listing
    the hotkeys. Captures still save a PNG to the library and copy to the clipboard (M1
    behaviour), then open in the editor. Closing the window hides it; the tray has "Show
    editor" and Quit. "New capture" hides the editor for 250 ms before freezing the screen so it
    is not in the capture, and shows it again if the capture is cancelled.
    `screen-clone --open <image>` opens a file directly (for manual testing).
  - Canvas: fit (default, never above 100 %), Ctrl+wheel zoom around the pointer, Ctrl+0 fit,
    Ctrl+1 100 %, zoom menu; pan with the wheel, Space+drag or middle-drag. Annotations are
    rendered by `sc-render` into a texture covering only their bounds, re-rendered when the
    document revision changes, so the canvas matches the export. Hit-testing follows the stroke
    for arrows and lines and the bounds for everything else; eight box handles, or start/end/
    bend handles for arrows (dragging the bend handle curves the arrow through the pointer).
    Tools: select (V), arrow (A), shape (R), text (T, inline edit; double-click text to edit),
    crop (X; drag, Enter applies, Esc resets the draft). Delete, arrow-key nudge (Shift ×10),
    Ctrl+Z, Ctrl+Y / Ctrl+Shift+Z.
  - Properties panel: presets, colour swatches, fill (shapes, text), width/size and opacity
    sliders, line straight/curved and heads (arrows), shape kind, outline and shadow toggles,
    and a layers list with visibility toggles. Edits restyle the selection and become the
    tool's default; with nothing selected they set the tool's default.
  - Theme: dark and light `egui::Visuals` from the design tokens (`sc-app/src/theme.rs`);
    follows Windows by default; the top-bar button cycles follow-Windows → dark → light.
  - Output: Copy (Ctrl+C), Save as (Ctrl+Shift+S; native `rfd` dialog on its own thread; PNG,
    JPEG, WebP, BMP by extension, written to a temp file then renamed over the target) and
    Export (Ctrl+E; `<capture>_edited.png` in the library folder). Rendering, encoding and disk
    writes all run on the existing output worker thread.
  - Tests: 10 command/history tests + a proptest; 12 renderer unit tests and 4 golden tests;
    editor state, view and theme unit tests; 6 `egui_kittest` UI tests (tool keys, tool rail
    button, drawing an arrow by dragging then Ctrl+Z / Ctrl+Y / Undo button, Delete, theme
    button, export shortcuts). An `#[ignore]`d kittest renders dark and light screenshots with
    wgpu (`cargo test -p sc-app screenshot -- --ignored`, output in `SC_SHOT_DIR`).
  - Follow-ups: multi-select and marquee selection; rotation handles; title bar is the native
    one rather than the mock's custom bar; "Save preset" is not built (presets are fixed);
    the annotation layer is skipped (with a warning) if it exceeds the GPU texture limit, and
    very large images are shown downscaled; the font list is a fixed table rather than a
    system font enumeration; the inline text editor uses egui's font, so line breaks while
    typing can differ slightly from the rendered result; text boxes are resized with the box
    handles only (no auto-width).
  - Not verified by hand: the interactive editor with a real capture (mouse drawing, inline
    text, Save as dialog, clipboard paste into another app) and the hide-on-close / tray
    "Show editor" flow; the app was started with `--open` and `--capture` and ran without
    errors until stopped.

- 2026-12-19 (review fixes, separate review agent): all 9 findings and the nits addressed.
  - Zoom is now physical pixels per image pixel (`View::zoom`), so 100 % and fit are true 1:1
    at any Windows scale; the image origin snaps to the physical pixel grid. Tests cover zoom
    ≠ 1, pan, and 150 % scaling.
  - A new capture no longer drops unsaved annotations: if the open image `is_edited()`, it is
    exported as `<name>_edited.png` in the library first (toast shows the path). `is_edited()`
    now compares against the last saved/exported document, so it clears after Save as/Export
    and after undoing back to it.
  - Text boxes refit their height (in the same undo step) after a restyle, a resize or an
    edit; `EditorState` now owns the text measurer.
  - Canvas layers: a static tile (base pixels + all objects but the one being dragged or
    slider-edited) re-rendered only when those objects or the zoom step change, at screen
    resolution when zoomed out (capped at 1:1), plus a small active tile around the dragged
    object with everything overlapping it in z-order. Tiles include the base pixels, so
    highlights multiply correctly on the canvas. Timing on a 3840×2160 image with 30 shapes
    (`cargo test -p sc-app layer_timing -- --ignored --nocapture`): per pointer move, full
    re-render + upload 60 ms debug / 35 ms release before, active tile 0.4 / 0.3 ms after;
    static tile at fit zoom 0.25 costs 8.7 / 5.1 ms once per gesture. (The "before" figure
    includes drawing the base, which the old transparent layer skipped.) While dragged, an
    object is shown above the objects stacked over it only outside its tile; inside the tile
    z-order is exact.
  - Crop snaps to whole pixels, has a 4 px minimum, and a click without a drag keeps the
    draft; Enter never clears an applied crop.
  - The inline text box uses the same font file as the renderer (registered with egui per
    family/weight; usable from the frame after first use). Faked bold (no bold file) still
    shows regular while typing.
  - New capture from the editor: the window is excluded from screen captures with
    `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)` (FFI in `sc-capture`); the 250 ms hide
    stays only as a fallback if that call fails. Side effect: other screenshot tools cannot
    capture the editor window either.
  - `licenses/` (UFL 1.0, Hack, emoji-icon-font MIT) and `THIRD_PARTY_NOTICES.md` added.
  - Nits: arrow-key nudges are ignored while a widget has focus, and a held key is one undo
    step; a curved arrow's head uses the chord when the control point sits on the tip; fonts
    are also looked up in `%LOCALAPPDATA%\Microsoft\Windows\Fonts`; the theme preference
    persists in `%APPDATA%\ScreenClone\theme.txt` (written on a background thread); object
    validation rejects negative stroke width, non-positive font size and opacity outside 0–1.
  - New tests: typing V/X/Delete in a text box types instead of switching tools or deleting
    (kittest); undo during an active drag; export pixel alignment after a crop; text grows with
    font size and refits on resize; crop snapping/minimum/stray click; nudge merging; saved
    marker; region rendering over the base (highlight multiply matches the export).
  - Not verified by hand: the capture exclusion during a real capture (the call returned
    success on this machine), and the egui text box matching rendered line breaks exactly.

- 2026-12-19 (second review of `2c7675b`): all 5 findings and both nits fixed.
  - Text still being typed counts as an unsaved edit: `Editor::take_unsaved()` commits it
    before deciding whether to auto-export (kittest).
  - Each opened document gets a generation number; save results carry it, so a late export of
    an earlier same-second capture cannot mark the new document saved (test).
  - Auto-exports of replaced documents stay in memory (`output::PendingExports`) until the
    worker reports success; a failure logs an error and shows a persistent bar above the
    canvas with Retry (unit test of the tracking).
  - `WDA_EXCLUDEFROMCAPTURE` is now set only around a "New capture" snapshot (60 ms to take
    effect) and reset to `WDA_NONE` straight after, so screen sharing still sees the editor.
    It is used only on Windows build 19041+ (checked with `RtlGetVersion`); otherwise, or if
    the call fails, the editor is hidden for 250 ms as before.
  - The inline text box copies a font's bytes only the first time it registers the font.
  - Zoomed-out tiles are drawn over their true size / scale, so there is no sub-pixel stretch;
    the active tile's cache key includes the active object and the text being edited.
  - Found while testing: a plain click with the Text tool could lose the new box, because egui
    moved focus away on the click's release. The box now keeps claiming focus until the click
    is over.
  - Not verified by hand: the capture exclusion during a real "New capture".

## M3 `.scln` and library

- [x] `sc-format` writer and reader, atomic save, version checks
- [x] Assets by SHA-256; thumbnail and flattened render on save
- [x] Round-trip, corrupt-file and size tests
- [x] `sc-library`: SQLite schema, migrations, index build and rebuild
- [x] Folder watcher keeps the index current
- [x] Search across name, window title, app, URL, tags
- [x] Tags, favourites, trash with 30-day purge
- [x] Library window: sidebar filters, grid/list, details panel, actions
- [x] Editor filmstrip of recent captures
- [x] Captures saved as `.scln` before the editor opens
- [x] Independent code review; findings addressed

Notes:

- 2026-12-19 (branch `m3-library`): `.scln` format, library index and library window built.
  - `sc-format`: `Contents` (document with metadata, base image and its PNG bytes, assets by
    SHA-256) is written with `write_to`/`save`/`save_new` and read with `read`, plus partial
    reads for the library (`read_summary` without decoding images, `read_thumbnail`,
    `read_flattened`) and `update_metadata`, which rewrites only `metadata.json`. The atomic
    file helpers from M1's `output.rs` moved to `sc_format::atomic` (reserve a name with
    `create_new`, write a hidden temp file in the same folder, rename with retries on sharing
    violations, fall back to the next free name) and are used for every save, Save as and
    export. Format decisions (limits, entry-name checks, tags in `metadata.json`) are in
    ARCHITECTURE.md.
  - `sc-library`: `Library::open(root, db)` (both injectable; tests use temp folders),
    `sync`/`rebuild`/`refresh_path`, `search(Query)` with scope (all, favourites, trash), text,
    date range, app, tag, sort and limit, `counts` for the sidebar, `add_tag`/`remove_tag`/
    `set_favorite`, `move_to_trash`/`restore`/`purge_trash`, and `watch::watch` (notify,
    recursive, debounced; a rescan event, an error or an event on the folder or trash itself
    triggers a full sync). A revision counter tells views when to query again.
  - App: a capture is copied and written as `YYYY-MM-DD_HH-MM-SS.scln` (with `_2`… on clashes)
    and indexed on the output worker, then opened. Metadata comes from the snapshot: capture
    time (UTC, RFC 3339), the app and title of the window under the middle of the region, the
    monitor's name and scale. The editor saves back into the same file (Ctrl+S or the Save
    button); switching captures (filmstrip, library, a new capture) saves unsaved edits first,
    tracked by generation in `output::PendingSaves` until written, with the M2 alert bar and
    Retry on failure; quitting writes unsaved and pending saves on the UI thread. Save as and
    Ctrl+E (`_edited.png` next to the captures, not indexed) no longer count as saving the
    document. `--open` accepts a `.scln` (saves back to it) or an image (saved as a new
    capture on Ctrl+S).
  - Library window (a second viewport; tray "Open library", the editor's Library button and the
    Open-library hotkey): sidebar with New capture, All captures, Favourites, Last 7 days,
    Trash, Today, This week, years, source apps and tags with counts; header with count,
    search, sort (newest, oldest, name) and grid/list; cards grouped Today / Yesterday /
    Earlier this week / Earlier this month / month; details panel with preview, metadata, tags
    (click a chip to remove, "+ Tag" to add), favourite star, Open in editor (also
    double-click), Copy image, Export (Save as dialog for the flattened image), Show in
    Explorer (`explorer /select,"…"`), Move to Trash or Restore. Changes run on the output
    worker, after any queued save; if the open document is trashed or restored, later saves
    follow it. Thumbnails load on a background thread into a 400-texture cache keyed by path
    and modification time.
  - Filmstrip: up to 30 recent captures from the index with thumbnails; the open one is
    outlined; clicking another switches to it.
  - Tests: 20 in `sc-format` (round trip, layout and compression, 320 px thumbnails, no
    bitmaps in JSON, asset dedupe and tampering, each missing part, corrupt/truncated/flipped
    bytes, newer versions, unknown fields and entries, unsafe names, oversized entries, canvas
    mismatch, atomic save, metadata-only rewrite; atomic helpers including a briefly locked
    target); 11 in `sc-library` (schema, newer-schema rebuild, sync, non-`.scln` and broken
    files, case-insensitive and Unicode search, filters and sorting, tags and favourites
    surviving an index rebuild, counts, trash/restore/purge, offline changes, and the watcher
    following add/modify/rename/move-to-trash/delete with 10 s timeouts); in `sc-app`, worker
    tests on temp folders (capture saved and indexed, save back keeping library tags, unsaved
    documents saved new, failed saves, pending saves, library jobs, export), reopening a saved
    document restores editable annotations, thumbnails, date grouping and filter ranges, and
    `egui_kittest` tests of the library window (sidebar filters, search, details actions,
    trash and restore). An `#[ignore]`d test renders the library in both themes
    (`cargo test -p sc-app library_window::tests::screenshot -- --ignored`, output in
    `SC_SHOT_DIR`); the result matches the mocks' layout.
  - Not done / follow-ups: the cursor is still drawn into the pixels rather than stored as an
    Image object with an asset (the renderer draws Image objects as placeholders until M4);
    no URL is captured (nothing provides one yet); subfolders of the library are not indexed;
    PNGs from M1/M2 are not imported; capture-to-editor now includes the `.scln` write
    (PNG encode of base and flattened image plus thumbnail), to be measured in the M5
    performance pass; no keyboard shortcuts in the library window yet.
  - Not verified by hand: the interactive library window (mouse use, Explorer, Export
    dialog, clipboard), filmstrip switching, and capture → editor → Ctrl+S → library with a
    real capture. The app was started and ran without errors (index created and synced).

- 2026-12-19 (review fixes, separate review agent): 10 findings and 2 nits addressed.
  - Trash: if the trash time cannot be stamped the move is undone; the index records
    `trashed_at` (schema v2, which rebuilds the index) and the purge needs both it and the file
    time to be over 30 days old, so future times, a skewed clock and files moved into `Trash`
    by Explorer are safe (tests for each).
  - Quit: the last saves are queued behind everything in flight (captures included), then the
    worker is stopped with a `Shutdown` job and joined (30 s timeout, logged); also on
    `on_exit`. Nothing runs saves in parallel any more (test: quitting with five captures
    queued writes all five).
  - Saves: an existing file that cannot be read is retried briefly and the save then fails
    (kept for retry) instead of overwriting library tags; the worker remembers the moves it
    made, so a save queued before a trash or restore follows the file; a file deleted outside
    the app is saved as a new capture with a message, not silently recreated; a document
    without a file keeps the one its first save created (no `_2`). Tests for each.
  - Limits: 1 GiB decompressed per archive, 32 MiB per asset, 16 MiB per thumbnail entry;
    thumbnails over 320 × 2048 are refused with decode limits before any texture is made.
  - Index: refreshes are serialised and explicit ones always re-read (file times are only as
    fine as the system timer, so two quick saves can share one; found by the new concurrency
    test); keys are case-insensitive on Windows; tags load in batched queries; `entry` looks
    up by key; watcher batches flush after 2 s at most and turn into a full sync above 256
    paths; start-up removes our stale `.part` files and empty reservations older than a minute.
  - Library window: search waits for a 200 ms pause in typing; the grid and list draw only the
    rows in view (test: 300 captures lay out fewer than 60 cards). Queries still run on the UI
    thread, but only when the index, filter, sort or applied search changes. Timings with
    5000 captures (debug build; `five_thousand_captures` tests in sc-library and sc-app, run
    with `--ignored --nocapture`): first sync 5.0 s, unchanged sync 110 ms, search of all
    16 ms, text search 16 ms, counts 4 ms, entry 0.06 ms; a library frame that re-queries
    20 ms, other frames 3 ms.
  - Declined: moving queries off the UI thread (the change-only, debounced queries cost about
    20 ms in a debug build at 5000 captures; revisit if libraries grow much larger). A missing
    file is saved as a new capture rather than failing the save, so edits are never stuck in
    memory.

- 2026-12-19 (review rounds 2-7, `/bc-code-review` on PR #3; resolutions posted per round):
  the guard against overwriting is now the document's identity, not its path.
  - Round 2 (14 rows): a capture whose file could not be written is kept as a failed save for
    Retry and quit; a save replaces its file only when the file's `document.json` hash matches
    the version the save started from, else it is saved as a new capture; `--open` resolves
    relative paths; a file deleted with saves queued gives one new capture, not several;
    assets of unknown objects are kept; PNG decoding counts against the memory budget; stale
    leftovers are cleaned only at start-up.
  - Round 3: an older retry arriving after a newer save of the same document is skipped, not
    saved as a copy; the move map is not followed while a file exists at the old path; skipped
    assets of unknown objects are carried raw from the same document's file; the 512 MiB
    capture cap counts failed, waiting and in-flight saves and captures; `.scln` PNGs must be
    8-bit RGBA, and the decoded buffer is reserved against the allocation limit.
  - Round 4: every document carries a UUID in `document.json` and a save replaces a file only
    when the ids match (then the version check), so a stale path can never overwrite another
    capture; assets are carried only from a file with the same id; PNG `max_alloc` is set to
    the slack before the header is read.
  - Round 5: just before replacing, a save re-checks the file's length and modification time
    from before it was read and saves as a new capture if another program changed it; carried
    raw assets are capped at 1 GiB compressed in total; a save that cannot be sent (worker
    stopped) is failed again for retry, and captures are then refused with "saving is
    unavailable"; the editor takes on the id a save was actually written under. Tests for each
    (`task test`: 279 passed, 6 skipped).
  - Round 6: when the worker stops, waiting saves become failed and in-flight captures are
    reported lost, and `snapshot` refuses captures once the worker is gone; carried assets are
    chosen from the central directory and a damaged entry is dropped instead of failing the
    save; the re-check before a replace also compares the id and a hash of `document.json` +
    `metadata.json`, with separate wording when the file cannot be read; a declined replace
    carries assets into the new capture from the encoded archive; carry caps are 32 MiB per
    entry and 256 MiB in total, reserved up front (`task test`: 288 passed, 6 skipped).
  - Round 7 (final gate, 2 findings): carried entries' comments and extra fields now count
    toward the per-entry and total caps and the reserve estimate (test with a large comment;
    `task test`: 289 passed, 6 skipped).
    Declined: a replace declined because the file changed in place during the encode gives a
    new capture without the unknown objects' assets; the original file is not replaced and
    keeps them, and unknown object types exist only in future builds. Streaming archives to
    disk (M5) removes the remaining in-memory carry findings.
  - Declined: rendering before the decision costs time on superseded retries only; a
    single-instance guard (see the decisions log in ARCHITECTURE.md for the cross-process
    limit that remains).

## M4 Full toolset

- [x] First, split oversized modules with no behaviour change (one commit): `sc-app/src/output.rs`
  (2,288 lines), `editor/mod.rs` (1,595), `editor/state.rs` (1,272), `library_window.rs` (1,205),
  `main.rs` (1,168), `sc-format/src/lib.rs` (1,164); target under ~1,000 lines per file
  - 2026-12-20: done as pure moves (289 tests, unchanged). Every source file is under 860 lines;
    only the test-only files `output/tests.rs` (1,177) and `sc-format/src/tests.rs` (1,103) stay
    larger. A few items became `pub(super)` where a moved piece is used by its siblings.
- [x] Callout, step (auto-numbering), highlight, pen
- [x] Blur/pixelate, spotlight, magnify (parametric, re-rendered from base)
- [x] Effects: border, shadow, torn edge
- [x] Presets per tool, saved in settings
- [x] Image size / canvas resize; colour picker
- [x] Layers list with hide and lock
- [x] Golden images for every tool in both themes' defaults
- [x] Independent code review; findings addressed
  - 2026-12-20: one full review (16 findings: 13 fixed, 3 declined) and two fix rounds under the
    review budget in CLAUDE.md, all on PR #4. No path leaks original pixels under a redaction
    into exports, copies, thumbnails or `flattened.png`. Added: a `renderer` stamp in the
    manifest (stored renders of older files are trusted only for arrow, line, shape and text;
    anything else is rendered again), blur/pixelate floors of 10/8 px, a 5,000-object cap
    enforced at insert (a new text box is refused before typing), a single presets writer.
    Declined: flatten peak memory at the 64 MP cap (moved to M5), cosmetic step-number and
    cache-key notes. The tools have not yet been tried by hand on a real capture.

Notes:

- 2026-12-20 (branch `fix-overlay-contrast`, design system): the capture bar painted a dark fill
  under the app's light-theme buttons. Colours are now semantic tokens with `on_` pairs in
  `sc-app/src/theme/`, the overlay uses `theme::scoped`, every hardcoded `Color32` in UI code is
  a token or carries `// colour-ok:`, and tests enforce WCAG AA for each pair and ban raw
  colours. Values changed to pass: light `danger` #D93C3C to #C93232; selected-row accent text
  uses the new `accent_text`; solid-accent hover uses `accent_hover()`; the off-toggle track
  uses `control_off` (the knob was invisible on `border` in the light theme). See ARCHITECTURE.md.
- 2026-12-20 (branch `m4-tools`, draft PR #4): the full toolset, in checkpoints
  (`cc33e3b`, `8973856`, `be1b372`, `f955c3a` and the docs commit).
  - Tools (rail and shortcuts): callout C, step N, highlight H, blur B, spotlight S, magnify M,
    pen P, colour picker I, alongside select V, arrow A, shape R, text T, crop X. The rail
    scrolls when the window is short. Each tool's default style lives in `sc_core::StyleSlot`
    (one per object family) so the editor, presets and golden tests share it.
  - Callout: drag out the bubble (or click for a 220 px one) and type; the tail starts below
    left and has its own handle; box handles resize the bubble only. Double-click or the
    Text/Callout tool edits the text. Drawn as one path (rounded box plus a wedge to the tail),
    white with dark text, a light edge and a shadow by default.
  - Step: a click places the next value of the chosen sequence (1 2 3, A B C, a b c); press and
    drag places and moves in one undo step. Deleting a badge renumbers the later ones of its
    sequence in the same undo step. Values are capped at 99,999.
  - Highlight: multiplies over light pixels and screens over dark ones (judged from the
    base's average brightness under it), so the default yellow at 40 % reads on dark
    screenshots too. Shift-to-snap to text lines is not built (follow-up).
  - Pen: points are collected while drawing (shown as a preview; at most 20,000) and become
    one object on release, simplified (Ramer–Douglas–Peucker at half a screen pixel) and drawn
    as quadratic curves through the midpoints.
  - Blur/pixelate: strength 10–60 px in the panel (floors 10 px blur, 8 px pixelate since review round 1); patches are computed from the base, snapped
    outwards to whole pixels and drawn opaque whatever the object's opacity; every pixelate
    block averages a full block-sized window (a test caught 1×1 edge blocks leaking the
    original pixel); strong blurs run on a box-averaged copy and scale back up. Computed
    patches are cached per open image (16 entries, 256 MiB). The panel says what is and is not
    hidden; README has the user-facing note.
  - Spotlight: all spotlights render together at the first one's place in z-order, dimming
    everything outside any of their rectangles (darkness = the strongest). Only a spotlight's
    edge picks it on the canvas, so what it highlights stays clickable.
  - Magnify: drag the area to magnify; the lens appears beside it at the chosen zoom (1.5–8×,
    circle or square), inside the canvas when there is room. The lens moves and resizes; the
    zoom slider changes the source area about its centre. It samples the base with every
    visible redaction applied, so a lens cannot reveal a blurred area. Moving the source on
    the canvas is not built (follow-up).
  - Effects and image size (Ctrl+Alt+I or the top-bar button): output width (50/100/200 % or
    any width within 16,384 px a side and 64 MP), canvas padding (colour or transparent),
    border, torn edge (sides, depth) and drop shadow (blur, offset, strength). They are
    document parameters applied after the annotations on export; the canvas shows them from a
    preview rendered by the same pipeline at screen resolution. Annotations cannot be drawn in
    the padding (they are clipped to the image).
  - Presets: a row per tool at the top of the panel (click applies, right-click deletes, "Save
    preset" adds the current style; at most 12 per tool) saved in
    `%APPDATA%\ScreenClone\presets.json` on a background thread. Unreadable or oversized files
    give the defaults; invalid styles are dropped.
  - Colour picker: a click takes the base pixel's colour into the selection's style, or the
    style of the tool the picker was opened from, and switches back to that tool.
  - Layers: hide, lock, bring forward and send backward per row. A locked object cannot be
    picked on the canvas, moved, resized, restyled or deleted; the panel greys out.
  - Golden images: `tool_<name>_<light|dark>.png` for each of the ten tools with its default
    style on a light and a dark screenshot-like background, and `tool_effects_*`.
  - Performance (debug build, `layer_timing`): a 1920×1080 blur at radius 24 on a 4K capture
    renders in 72 ms the first time and about 11 ms per redraw once cached; dragging other
    objects still costs 0.4 ms per move. `sc-render` builds at opt-level 2 in the dev profile.
  - Format: `effects` and `scale` are additive fields of `document.json` within format
    version 1 (see ARCHITECTURE.md). New parameters read from files are range-checked in
    `sc-core`.
  - Not built / follow-ups: Image objects (the stored cursor) still draw a placeholder; rotation
    handles; Shift-snap for highlights; dragging a magnifier's source; preset names; the
    canvas fit ignores effect margins; the filmstrip tile of a document without a file shows
    the base image (not an export).
  - Not verified by hand: the interactive tools with a real capture (mouse drawing in the real
    window, right-click preset menu, the effects window on a high-DPI display).

## M5 Polish

- [ ] Settings window: hotkey editor with clash detection, after-capture behaviour, theme, folders, naming
- [ ] Print Screen takeover toggle
- [ ] `.snagx` import (single file and whole folder)
- [ ] Installer (`task package`) and start-with-Windows option
- [ ] Performance pass: capture-to-editor under 1 s on a 4K monitor
- [ ] Lower flatten peak memory at the 64 MP cap; drop intermediates early (about six full-size buffers are alive at once, ~1.3 GiB; M4 review round 1)
- [ ] Stream `.scln` archives straight to the `.part` file instead of building them in memory
  (removes the carry memory findings from M3 review rounds 6-7)
- [ ] Independent code review; findings addressed

Notes:
