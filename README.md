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

## `/crew` from an agent session

`plugin-claude/` adds `/crew <goal>` to agent sessions: it hands the goal to the crew for the
current repo and returns right away. Install it with `/plugin marketplace add alekangelov/mellifer`
then `/plugin install mellifer@mellifer`. It needs the `mellifer` CLI on your `PATH`.

## The app

`scripts/bundle-app.sh` builds `target/release/Mellifer.app` (the app, `melliferd` and `mellifer`).
`mellifer-app --demo` shows the design prototype's sample screen instead of live data.
