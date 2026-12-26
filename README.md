# Mellifer

Mellifer runs crews of coding agents on your Mac, organised by goals and check-ins.
It drives your own installed `claude` and `codex` binaries; you sign in to them yourself.

Status: early development. See `START_HERE.md` and `docs/`.

## Build

```sh
cargo build
cargo clippy --all-targets -- -D warnings
cargo test
```

Licensed under MIT.

## What needs you

`mellifer inbox` lists what waits for you, with the command to run next: failed and paused goals,
stopped runs and chats that ask something first, then finished work to look at, then runs that were
denied permissions. `--crew <name>` shows one crew without the chats, `--days <n>` sets how far back
finished goals go (default 7), and `--json` prints an array for scripts (fields in
`mellifer inbox --help`). In the app the same list opens with `I`.

The service reports finished and failed goals for 24 hours only, so older ones are missing whatever
`--days` says. Mellifer doesn't know whether a PR is a draft or already merged.

## `/crew` from an agent session

`plugin-claude/` adds `/crew <goal>` to agent sessions: it hands the goal to the crew for the
current repo and returns right away. Install it with `/plugin marketplace add alekangelov/mellifer`
then `/plugin install mellifer@mellifer`. It needs the `mellifer` CLI on your `PATH`.

## Why it is fast

Mellifer is native Rust, drawn on the graphics card, with no browser inside. It builds only the messages on screen,
wakes up only when something is new, and keeps no agent running for an idle chat. Measured on one Windows PC,
**provisional**: the window is up with your chats in 0.33 s, 99 % of frames take under 5 ms while an answer comes in,
and ten idle chats need 111 MB in all, where one idle `claude` window needs about 164 MB. An answer comes no faster than
from `claude` or `codex` themselves, and their memory comes on top while they work. All numbers, also those where
Mellifer loses, and the command to check them: `docs/SPEED.md`.

## Chats and terminals

The sidebar is boxes, the projects on them, and the chats and terminals in each project. A
project is any folder: `+` on this computer opens the folder dialog, `+` on a box takes a path
there. A chat is your own `claude` or `codex` working right in that folder; no crew needed.
Closing the window keeps the app open (in the notification area on Windows, right-click it to
quit).

## Windows

`cargo build --release` makes `mellifer-app.exe`, `melliferd.exe` and `mellifer.exe` in
`target/release`; keep them in one folder. Crews run on the PC
unless you give them a box. claude has no sandbox on native Windows; see `docs/BOXES.md`.

## The app

`scripts/bundle-app.sh` builds `target/release/Mellifer.app` (the app, `melliferd` and `mellifer`).
`mellifer-app --demo` shows the design prototype's sample screen instead of live data.
