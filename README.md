# Screen Clone

A fast, modern screenshot tool for Windows, written in Rust: press a hotkey, capture a region,
window or screen, annotate it, and keep it in a searchable library. Images only.

> Status: early development. See [docs/PLAN.md](docs/PLAN.md) for milestone progress and
> [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the design.

## Blur and pixelate: what they hide

Blur and pixelate hide what is under them in everything you share: copies, exports (PNG, JPEG,
WebP, BMP), the library thumbnail and the `flattened.png` preview inside a `.scln` file. They
stay editable because the `.scln` file also keeps the untouched capture (`base.png`). So a
`.scln` file still contains the original pixels: to share a redacted image, export or copy it;
do not share the `.scln` file. Hiding a blur in the layers list shows the original again. A
weak blur over large text can sometimes still be read; pixelate or a filled shape is safer for
secrets.

## Build

Requires Rust (stable, see `rust-version` in `Cargo.toml`) and [Task](https://taskfile.dev).

```powershell
task setup   # one-time: rustfmt, clippy, cargo-nextest, cargo-deny, cargo-llvm-cov
task run     # build and start the app
task test    # run all tests
task lint    # fmt check + clippy
task ci      # everything CI runs
```

Default capture hotkey: **Ctrl+Shift+Alt+S**.

Builds go to a cache shared by all worktrees of this repo, `../.screen-clone-target`; set
`SC_TARGET_DIR` to use another folder.

## Licence

MIT
