# Handoff: where the work stands

Last updated 2026-12-20. Owner: bmanc2000. Repo: https://github.com/bmanc2000/screen-clone

## Status

| Milestone | State |
| --- | --- |
| M0 Skeleton | Merged (commit 94ddf12) |
| M1 Capture | Merged, PR #1. Multi-monitor manual checklist in PLAN.md still untested |
| M2 Editor core | Merged, PR #2 |
| M3 `.scln` and library | Branch `m3-library`, draft PR #3. Round 1 fixed (7fcf601). **Round 2 findings not fixed yet** |
| M4 Full toolset | Not started |
| M5 Polish | Not started |

## Next steps, in order

1. `git checkout m3-library && git pull`, then fix all 14 rows of review round 2:
   `gh pr view 3 --comments` (the "Review round 2" comment). The most important are data-safety
   bugs 1-4 (a capture that failed to save can be dropped; a retried stale save can overwrite newer
   edits; `--open` with a relative path; duplicate captures when a file is deleted with saves
   queued), then 5-7 (assets of unknown objects dropped on save; PNG decode outside the memory
   budget; leftover cleanup running on every sync).
2. Add tests for those rows, run `task lint`, `task test`, `task deny`, commit, push, and post a
   "Review round 2: resolutions" comment on PR #3.
3. Run `/bc-code-review 3 --fixes` on the fix commit; fix anything real.
4. When CI is green: tick the M3 review step in `docs/PLAN.md`, add a dated note, mark PR #3 ready,
   squash-merge, delete the branch, update this file.
5. M4 (full toolset) on branch `m4-tools`, per its checklist in PLAN.md, then review, merge; then M5.

## Resuming in VS Code or the CLI

Open `C:\code\screen-clone` (VS Code with the Claude extension, or `claude` in a terminal there).
`CLAUDE.md` in the repo root loads automatically and points here. A good first prompt:

> Read docs/HANDOFF.md and continue from "Next steps", acting as coordinator.

The global rules (independent review, efficient CI, clean up as you go) live in
`~/.claude/CLAUDE.md`; the review skill in `~/.claude/skills/bc-code-review/`; project memory in
`~/.claude/projects/C--code-screen-clone/memory/`. All three load in any local Claude Code session.
