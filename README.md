# Mellifer

Mellifer runs crews of coding agents on your own computer (Windows or macOS; Linux without the app), organised by goals and check-ins.
It drives your own installed `claude` and `codex` binaries; you sign in to them yourself.

Status: early development. See `START_HERE.md` and `docs/`.

## Install (coming)

**There is no release yet**, so for now you build it yourself, see below. Once there is one, it is on the
[releases page](https://github.com/alekangelov/mellifer/releases):

- **Windows 10 and 11**: `Mellifer-Setup.exe`. No administrator needed. Without a paid certificate Windows says
  "Windows protected your PC": "More info", then "Run anyway".
- **macOS 13 and later**: `Mellifer-aarch64.dmg` (Apple chips) or `Mellifer-x86_64.dmg` (Intel). Drag it to
  Applications. Until it is signed by Apple's rules, macOS refuses at first: System Settings, Privacy & Security,
  "Open Anyway".
- **Linux** (the service and the command, no app yet): the `.deb`, then
  `systemctl --user enable --now melliferd`; or unpack the `.tar.gz` and run `./mellifer-setup`.

You also need `claude` or `codex`, installed and signed in.

It looks for a new version once a day and installs it when you click; chats go on after it. Settings, General,
Updates turns that off, and goes back one version. In a terminal: `mellifer update`, `mellifer update --back`.
How it works, and how releases are made: `docs/RELEASE.md`.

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
wakes up only when something is new, and keeps no agent running for an idle chat. Measured on one quiet
Windows PC: the window is up with your chats in 0.32 s, 99 % of frames take under 4 ms while an answer comes in,
and ten idle chats need 111 MB in all, where one idle `claude` window needs 168 MB. An answer comes no faster than
from `claude` or `codex` themselves, and their memory comes on top while they work. All numbers, also those where
Mellifer loses, and the command to check them: `docs/SPEED.md`.

## Chats and terminals

The sidebar is boxes, the projects on them, and the chats and terminals in each project. A
project is any folder: `+` on this computer opens the folder dialog, `+` on a box takes a path
there. A chat is your own `claude` or `codex` working right in that folder; no crew needed.
A box can also keep Mellifer running while your computer is off: `mellifer home set-up <box>`, see
`docs/BOXES.md`.
Closing the window keeps the app open (in the notification area on Windows, right-click it to
quit).

## Windows

`cargo build --release` makes `mellifer-app.exe`, `melliferd.exe` and `mellifer.exe` in
`target/release`; keep them in one folder. Crews run on the PC
unless you give them a box. claude has no sandbox on native Windows; see `docs/BOXES.md`.

## The app

`scripts/bundle-app.sh` builds `target/release/Mellifer.app` (the app, `melliferd` and `mellifer`).
`mellifer-app --demo` shows the design prototype's sample screen instead of live data.
