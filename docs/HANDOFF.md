# Handoff: where the work stands

Last updated 2026-12-20. Owner: bmanc2000. Repo: https://github.com/bmanc2000/screen-clone

## Status

| Milestone | State |
| --- | --- |
| M0 Skeleton | Merged (commit 94ddf12) |
| M1 Capture | Merged, PR #1. Multi-monitor manual checklist in PLAN.md still untested |
| M2 Editor core | Merged, PR #2 |
| M3 `.scln` and library | Merged, PR #3 (commit f20f44e) after 7 review rounds; edge cases needing two processes or crafted files declined (see PR #3 and ARCHITECTURE.md) |
| M4 Full toolset | Built on branch `m4-tools`, draft PR #4 awaiting `/bc-code-review 4` |
| M5 Polish | Not started |

## Next steps, in order

1. M4 (full toolset), draft PR #4: run `/bc-code-review 4`, fix rounds (at most 2) with a
   resolutions comment, tick the review item in PLAN.md, merge. Follow-ups are listed in
   PLAN.md's M4 notes. Then M5.
2. Open follow-ups from M3 (in PLAN.md's M3 notes and ARCHITECTURE.md's decisions log): no
   single-instance guard (a narrow cross-process window remains), the cursor stored as an
   Image object (still drawn as a placeholder: Image rendering was not part of M4), library
   keyboard shortcuts, the capture-to-editor time including the `.scln` write (M5
   performance pass), and the manual checks of the library window listed in the M3 notes.

## Resuming in VS Code or the CLI

Open `C:\code\screen-clone` (VS Code with the Claude extension, or `claude` in a terminal there).
`CLAUDE.md` in the repo root loads automatically and points here. A good first prompt:

> Read docs/HANDOFF.md and continue from "Next steps", acting as coordinator.

The global rules (independent review, efficient CI, clean up as you go) live in
`~/.claude/CLAUDE.md`; the review skill in `~/.claude/skills/bc-code-review/`; project memory in
`~/.claude/projects/C--code-screen-clone/memory/`. All three load in any local Claude Code session.
