# Mellifer

Mellifer is an MIT-licensed Mac app and background daemon, written 100% in Rust,
that runs crews of coding agents (Claude Code and Codex) on the user's machine,
organised by goals and check-ins. Start with START_HERE.md.

## Hard rules
- Never read, store, copy or forward Claude or ChatGPT credentials or tokens.
  Users sign in inside `claude` and `codex` themselves.
- Always run the user's installed, unmodified `claude` and `codex` binaries.
  Do not use the Claude Agent SDK with subscription logins.
- Do not use "Claude Code" in product, feature or command names.
- Stop runs with SIGINT, never SIGTERM.
- Rust only. No JavaScript, TypeScript or webviews in the client.
- **The app must look like docs/prototype.html.** Check every screen with a
  side-by-side screenshot at 1440×900 before calling it done. Colours alone are not a match.

## Layout
- crates/core knows nothing about GPUI. crates/daemon knows nothing about UI.
- The app talks to the daemon only through crates/protocol (JSON-RPC over
  ~/.mellifer/d.sock).
- UI is GPUI + gpui-component. Colors, fonts and radii live in crates/ui and
  match docs/prototype.html. docs/MOCKUP.md describes every region.

## Conventions
- Stable Rust, tokio, serde, thiserror for errors, clippy clean.
- Every crate has tests that run without network or a real `claude` binary
  (use recorded stream-json fixtures in tests/fixtures).
- Read docs/LESSONS.md before touching the runners, the daemon or GPUI.
