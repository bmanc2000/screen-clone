# Screen Clone: instructions for Claude

Rust replacement for Snagit's image workflow on Windows. Read these before working:

- `docs/HANDOFF.md`: current state and the exact next steps. Start here.
- `docs/PLAN.md`: milestone checklists, ticked as steps merge, with dated notes. Keep it current.
- `docs/ARCHITECTURE.md`: crates, `.scln` format, library, UI tokens, decisions log. Update after each milestone.
- Product spec: https://claude.ai/artifact/Bc4jY2X86vY1gSfHhVntjp · UI mocks: `research/mocks/*.png`

## Tooling

- Use the Taskfile: `task lint`, `task test`, `task deny`, `task run`, `task golden:update`. All three
  checks must pass with zero warnings before anything is called done.
- The Taskfile shares one build cache across worktrees at `../.screen-clone-target`. Never
  `cargo clean` it casually; delete `release/` in it after any one-off release build.
- Latest stable versions of every dependency, declared in root `[workspace.dependencies]`;
  internal path deps carry a version (cargo-deny wildcard rule).
- `unsafe_code = "deny"`; only small, documented FFI modules opt in.

## How the work runs

- The session acts as **coordinator**: it hands one milestone at a time to a worker agent on a
  branch `mN-<topic>`, never in parallel (milestones touch the same files).
- Every milestone and every substantial fix round is reviewed with the personal skill
  **`/bc-code-review <PR#>`** (built-in `/code-review --comment` at high effort for inline PR
  comments, plus a targeted review agent; merged table posted on the PR). Post a "resolutions"
  comment mapping each finding to its fix or to "declined" with the reason.
- Open each milestone as a draft PR (body starts with the attribution lines in existing PRs), wait
  for CI, tick the plan, then squash-merge and delete the branch.
- Never commit `research/snagit/` (personal screenshots; gitignored). The repo is public.
- Don't run the app against the real library (`Documents\Screen Clone`,
  `%LOCALAPPDATA%\ScreenClone\library.db`) in automated checks; tests use temp folders.
- Commit identity is repo-local (GitHub noreply email). Commit messages end with a
  `Co-Authored-By: Claude ...` line.
