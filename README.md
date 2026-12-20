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
