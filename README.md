# Screen Clone

A fast, modern screenshot tool for Windows, written in Rust: press a hotkey, capture a region,
window or screen, annotate it, and keep it in a searchable library. Images only.

> Status: early development. See [docs/PLAN.md](docs/PLAN.md) for milestone progress and
> [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the design.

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
