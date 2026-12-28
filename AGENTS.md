# Mellifer: rules for coding agents

Mellifer is an MIT-licensed desktop app and background daemon, written 100% in Rust, that runs
crews of coding agents (Claude Code and Codex) on the user's own machine, organised by goals and
check-ins. macOS came first; Windows works too; Linux builds the daemon and CLI.

This file is for every agent. `CLAUDE.md` imports it and adds nothing but Claude-specific notes,
so change rules here. What works, what doesn't and what's next: `docs/STATUS.md`.

## Hard rules

- Never read, store, copy or forward Claude or ChatGPT credentials or tokens.
  Users sign in inside `claude` and `codex` themselves.
- Always run the user's installed, unmodified `claude` and `codex` binaries.
  Do not use the Claude Agent SDK with subscription logins.
- Do not use "Claude Code" in product, feature or command names.
- Stop runs with SIGINT, never SIGTERM. On Windows that is Ctrl-C through `mellifer_sys::interrupt`.
- Rust only. No JavaScript, TypeScript or webviews in the client.
- **The app must look like docs/prototype.html.** Check every screen with a side-by-side
  screenshot at 1440×900 before calling it done. Colours alone are not a match.
- Live screens show only what the daemon knows. Nothing behind it yet: an honest empty state or
  no control at all, never fake numbers. Sample data is for `--demo`.

## Before you edit

1. Several agents often work in this folder at once, on uncommitted changes. Run `git status`,
   and look at what changed in the last minutes. Never `git stash`, `checkout`, `reset` or
   `clean` work that isn't yours.
2. Mellifer may be running you. Never stop a `melliferd` or `mellifer-app` you didn't start, or
   overwrite the binaries they run from (`target/release/`). Try your build in another folder,
   with its own `MELLIFER_HOME`.
3. Read the part of `docs/LESSONS.md` for what you touch. It is required for the runners, the
   daemon, git in worktrees, boxes, Windows and GPUI; most rules there cost a bug to learn.

## Where things are

| Crate | Holds | Must not |
|---|---|---|
| `core` | types, plan schema, budget rules, chat commands, remote quoting | know about GPUI or do I/O |
| `store` | SQLite schema, migrations, queries | be locked twice in one call path |
| `protocol` | JSON-RPC types and the client, over `~/.mellifer/d.sock`; the lock on the data folder (`service.rs`) | |
| `daemon` | `melliferd`: scheduler, crews, chats, boxes, merge, proof, PR | know about UI |
| `runner-claude`, `runner-codex` | start the agent, parse its events, stop it | fail on unknown events |
| `runner-acp` | the same for every agent that speaks the Agent Client Protocol; hands out its questions | answer a question by itself, offer files or terminals |
| `worktree` | git worktrees and the checks that make them safe to run git in | |
| `box-hetzner` | rent and release servers on the user's own account | log the token |
| `sys` | everything that differs between macOS, Linux and Windows | |
| `keep` | what runs on boxes: the holder, the link, carrying a folder's work | depend on more than std, rustix and `sys` |
| `cli` | the `mellifer` command | |
| `update` | installing, updating, going back, uninstalling; the tool that packs and signs releases | take anything unsigned or older; end work without noting it (`daemon/src/pause.rs`) |
| `ui` | colours, fonts, radii and shared parts, matching docs/prototype.html | |
| `app` | the GPUI app | reach the daemon except through `protocol` |

`sys` is the only crate with `unsafe`. Elsewhere, OS differences go through it, not new `cfg`s.

In the daemon: `lifecycle.rs` is goal → plan → workers → merge, `exec.rs` one run, `merge.rs`
merge, proof and PR, `agents.rs` which agents there are, `acp.rs` one answer of a protocol agent and
its questions, `limits.rs` usage limits, `chats.rs` chats without a crew, `boxes.rs` and
`ports.rs` ssh, `homes.rs` a whole service of ours on a box. In the app: one file per page in `pages/`, `live.rs` is the daemon connection.

## Easy to get wrong

- **Never run plain git inside a worktree an agent can write.** It can plant config that runs
  commands. Use the functions in `crates/worktree`, or `check_linked` plus the hardening env.
- **Never loosen a sandbox default** (worker settings, the proof command). Make it an explicit
  per-crew choice instead.
- User text goes after `--`; option values as `--flag=value`. Shell-quote everything sent over ssh.
- Text from a box or an agent goes through `remote::printable` before anyone sees it.
- Database changes are a new entry at the end of `MIGRATIONS`. Never edit an old one.
- New protocol fields need `#[serde(default)]`: the app and the daemon can be different versions.
- Agents' raw recordings are private. Commit only sanitized fixtures (see LESSONS, step 1).

## Checks

```sh
cargo fmt --all --check          # format only your own files if others are editing
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

- Stable Rust, tokio, serde, thiserror for errors, clippy clean.
- Every crate has tests that run without network or a real `claude` (recorded stream-json in
  `tests/fixtures`, or fake binaries).
- **Green on Windows is not the whole suite.** `daemon/tests/lifecycle.rs` (goals, merge, PR,
  boxes) only runs on Unix. From Windows, run it in WSL with its own target folder:
  `CARGO_TARGET_DIR=/tmp/mellifer-target cargo test --locked --workspace --exclude mellifer-app --exclude mellifer-ui`
  The tests of the proof command need `bubblewrap` installed. All of it should pass on macOS.
- New daemon tests should run on every OS. `daemon/tests/limits.rs` shows how.
- See a screen: `mellifer-app --demo --page <name>` or `--overlay help|palette`.

## Done means

- The checks pass, and you ran the thing itself. Say which OS, and what you couldn't run.
- UI: the screenshot pair is in `docs/screenshots/`.
- `docs/STATUS.md` is updated in the same change. Surprises go in `docs/LESSONS.md`.
- Commit only when asked.
