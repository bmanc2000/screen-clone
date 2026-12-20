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
- Every milestone is reviewed once in full with the personal skill **`/bc-code-review <PR#>`**
  (built-in `/code-review --comment` at high effort for inline PR comments, plus a targeted review
  agent; merged table posted on the PR). Post a "resolutions" comment mapping each finding to its
  fix or to "declined" with the reason.
- **Review budget** (M3 took 7 rounds and most of a usage window; don't repeat that):
  - Fix rounds are reviewed with `/bc-code-review <range> --fixes`: medium effort, and only
    findings that meet the **merge bar** are reported: overwrites or loses user content, leaves
    saves stuck or failing forever, crashes on a realistic (not crafted) file, or a security hole
    reachable without a crafted file. Everything else is fixed only if trivial, else declined.
  - At most **2 fix rounds** per milestone. After that, remaining findings are recorded as declined
    or as PLAN.md items, and the milestone merges once CI is green.
  - If two rounds in a row find new bugs in the same code, stop patching: redesign that part (or
    cut the feature) and say so in the PR, rather than running another round.
- **Models and effort:** the milestone worker uses the session's model. Fix-round workers, the
  targeted review agent and documentation-only work use `model: "sonnet"`. Brief every agent with
  the exact files and line ranges it needs, so it doesn't re-read the whole codebase.
- **Keep files small:** no source file over ~1,000 lines; split modules before adding to one that
  is. Every agent re-reads big files, so their size is paid for on every run.
- Open each milestone as a draft PR (body starts with the attribution lines in existing PRs), wait
  for CI, tick the plan, then squash-merge and delete the branch.
- Never commit `research/snagit/` (personal screenshots; gitignored). The repo is public.
- Don't run the app against the real library (`Documents\Screen Clone`,
  `%LOCALAPPDATA%\ScreenClone\library.db`) in automated checks; tests use temp folders.
- Commit identity is repo-local (GitHub noreply email). Commit messages end with a
  `Co-Authored-By: Claude ...` line.
