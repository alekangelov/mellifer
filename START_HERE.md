# Mellifer: start here

**Where it stands now: `docs/STATUS.md`. The rules: `AGENTS.md`.** The rest of this page is the
original handoff, kept for the build steps and their acceptance checks.

This folder is a handoff for building the Mellifer client **from scratch** in Claude Code.
A first attempt was built in a cloud sandbox. Its backend worked against test doubles, but its UI
did not look like the mockup, and it was never run on a Mac. Don't reuse that code. Use these
docs and build it again here, where you can run it and compare screenshots.

## Read in this order

1. `AGENTS.md` (imported by `CLAUDE.md`): the rules every session in this repo follows.
2. `docs/PLAN_90_DAYS.md`: the product, the bet, pricing, the day-30/60/90 gates.
3. `docs/BUILD_GUIDE.md`: the credential rules, the architecture, the stack, the crate layout, the build order.
4. `docs/MOCKUP.md` and `docs/prototype.html`: what the app must look like. **The UI must match it.**
5. `docs/LESSONS.md`: verified facts, API details and mistakes from the first attempt. Read before writing code.

`docs/prototype.html` is the interactive mockup. Download it from the project Library
(`mellifer/prototype.html`) into `docs/`. Open it in a browser at 1440×900.

## Build sequence and acceptance criteria

Each step ends with something you run. Don't start the next step until its check passes on this Mac.

| # | Step | Done when (check on this Mac) |
|---|---|---|
| 0 | Cargo workspace, MIT licence, CLAUDE.md, CI | `cargo build`, `cargo clippy -- -D warnings`, `cargo test` all clean |
| 1 | Runner spike: `runner-claude` + `worktree` | An example binary fixes a small bug in a throwaway repo, in its own worktree. Record the raw stream-json into `tests/fixtures/` and read it once |
| 2 | Permissions, stop, resume, cost | A run starts, is stopped with SIGINT, resumes the same `session_id`; cost and permission denials are logged |
| 3 | `store` + `melliferd` + `mellifer` CLI | `mellifer goal "…" --crew web` keeps running after you close the terminal; `status` and `pause` work |
| 4 | Crew lead (`--json-schema`) | One goal becomes three worker runs in three worktrees and a check-in message |
| 5 | Merge, proof, PR | Worker branches merge into one goal branch; the test command runs; your own `gh` opens a PR with plan, task results, test output and cost |
| 6 | The GPUI app | **Side-by-side screenshots of the app and `prototype.html` at 1440×900 match** (layout, panels, rows, type sizes, colours). You can give a goal in the app and watch the workers |
| 7 | Codex runner, `/crew` plugin, keep-awake | A Codex task finishes through `codex app-server`; `/crew <goal>` starts a crew from a session; the Mac stays awake on power while runs are live |
| 8 | Day-30 gate | Give a real goal at night on this Mac; in the morning there is a reviewed PR with proof |

## How to work

- Small steps, each with tests that run without the network or a real `claude` (recorded fixtures, fake binaries).
- After each step, run it for real on this Mac with your own signed-in `claude`.
- For every UI change: run the app, take a screenshot, put it next to the same view of `prototype.html`, and fix the differences before moving on. Save the pairs in `docs/screenshots/`.
- Commit after each passing step.
