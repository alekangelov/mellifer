# Mellifer client build guide

_Copied from the Claude Doc "Mellifer client build guide" (2026-12-20, Alek). This is the source of truth for how the client is built; LESSONS.md has what the first attempt learned._

## The rules

Mellifer drives the user's own installed, unmodified `claude` and `codex` binaries. It never handles anyone's Claude login. This is the one constraint that shapes the whole design.

- **Never touch Claude credentials.** Anthropic doesn't allow third-party apps to offer claude.ai login, to route requests through Free, Pro, Max or Ultra credentials for their users, or to collect, store or pass on claude.ai session tokens. The user signs in inside Claude Code itself, through Anthropic's own flow.
- **Run the binary, not the Agent SDK, for subscription users.** The Agent SDK docs say third-party products built on it must use API keys unless Anthropic approves otherwise. An end user signing in to the unmodified Claude Code binary with their own plan is explicitly allowed.
- **Support API keys as the second path.** A user can point Mellifer at their own Console key. Usage is billed to them, and Mellifer never resells it.
- **Rented boxes run Claude Code under the Commercial Terms.** Preinstalling it on a hosted box is allowed only if the binary is unmodified, every sign-in method stays available, and each user signs in with their own credentials.
- **Branding.** "Runs Claude Code" in plain text is fine. "Claude Code" in a product or feature name, a logo, or anything implying a partnership is not.
- **Codex** is driven through `codex app-server`, the open-source JSON-RPC server that OpenAI's own IDE extension uses. Codex handles its own sign-in.

Open question: confirm with Anthropic before the paid launch that crews running `claude -p` in the background on a user's own plan fit "ordinary, individual usage". The advertised plan limits assume that.

## Architecture

A background daemon, `melliferd`, owns every crew, goal and run. The app, the CLI and the Claude Code plugin are thin clients of it, so crews keep working when the window is closed.

```
 GPUI app ──┐
 mellifer CLI ──┼── JSON-RPC over ~/.mellifer/d.sock ──► melliferd ──► claude -p (one per task, own worktree)
 /crew plugin ──┘                                            └──► codex app-server (JSON-RPC, stdio)
```

The daemon starts one `claude -p` per task, each in its own git worktree, and talks to Codex through `codex app-server`. The same socket protocol later reaches rented boxes through the tunnel.

## Stack and repo layout

The client is 100% Rust: a GPUI desktop app and a separate background daemon in one Cargo workspace. GPUI is the GPU-rendered UI framework Zed is built on, and Zed's terminal uses the same terminal crate we'd use. The trade-off is that the HTML prototype can't be reused as code. It becomes the visual reference, and the screens are rebuilt in GPUI.

| Piece | Crate | Why |
|---|---|---|
| Desktop UI | gpui 0.3 + gpui-component 1.0 | Native, GPU-rendered, fast; gpui-component adds tables, inputs, dialogs and themes |
| Background daemon | tokio, run as a macOS launchd agent | Crews keep running after the window closes |
| Terminals | alacritty_terminal + portable-pty | Interactive Claude Code and Codex sessions inside the app |
| State | rusqlite | Crews, goals, check-ins and run logs, one file in ~/.mellifer |
| App to daemon | serde_json, JSON-RPC over a Unix socket | The same protocol the phone and boxes use later |
| CLI | clap | The `mellifer` command |
| Workspace | Cargo workspace, MIT licence | One repo, one build |

```
mellifer/                    Cargo workspace, MIT, public
  crates/
    app/                     GPUI desktop app: windows, screens, theme
    ui/                      Design tokens and shared GPUI components
    daemon/                  melliferd: scheduler, crews, check-ins, socket server
    core/                    Types and logic: Crew, Goal, Run, CheckIn, budget rules
    store/                   SQLite schema and queries (rusqlite)
    worktree/                git worktree create, list, clean up, per run
    runner-claude/           Spawns `claude`, parses stream-json events
    runner-codex/            Speaks JSON-RPC to `codex app-server`
    protocol/                serde types shared by app, daemon and CLI
    cli/                     `mellifer` command: status, goal, pause
  plugin-claude/             Claude Code plugin with the /crew command (config files, not Rust)
  CLAUDE.md                  Rules for agents working on this repo
  docs/
```

The rule of thumb is that `core` knows nothing about GPUI, and `daemon` knows nothing about the UI. The daemon is the product, and the app is just one window onto it.

## Build order

Build from the bottom up: a crew that works from a terminal comes before any UI. Each step ends with something you can run.

1. **Days 1 and 2: the runner spike.** In `crates/runner-claude`, write a binary that makes a git worktree and runs `claude -p "<task>" --output-format stream-json --verbose` in it with `tokio::process`. It parses each line with serde into typed events, and saves the `session_id` so a second call can `--resume`. Done when one command fixes a small bug in a test repo, in its own worktree.
2. **Days 3 and 4: permissions and stopping.** Run unattended with `--permission-mode auto --permission-prompts none` and an `--allowedTools` list. Stop a run with SIGINT, never SIGTERM, so the turn ends cleanly. Record `total_cost_usd` and `permission_denials` from the result. Done when a run can be started, stopped and resumed, and its cost is logged.
3. **Days 5 to 7: the daemon and store.** `melliferd` keeps crews, goals and runs in SQLite, runs a queue (one run per worktree, N at once), and serves JSON-RPC on `~/.mellifer/d.sock`. Add the `mellifer` CLI with clap: `mellifer goal "..." --crew web`, `mellifer status`, `mellifer pause`. Done when a goal given from the CLI keeps running after you close the terminal.
4. **Days 8 and 9: the crew lead.** The lead is itself a `claude -p` run with a system prompt and a JSON schema (`--json-schema`). It turns a goal plus its "done when" into tasks, picks workers, and writes check-ins. The daemon runs the workers. Done when a goal becomes three worker runs and a check-in message.
5. **Days 10 to 12: the app.** A GPUI app with the design tokens from the prototype and three screens: the session list, a session view (an alacritty_terminal pane for interactive runs, the event stream for headless runs), and the crew chat. The app only talks to the daemon. Done when you can give a goal in the crew chat and watch the workers.
6. **Days 13 and 14: Codex, the plugin, and the lid.** Add `runner-codex` over `codex app-server` stdio, the Claude Code plugin with `/crew`, and the overnight rule: keep the Mac awake while crews run if it's on power. Done when the day-30 gate test passes on your own Mac: give a goal at night, get a PR in the morning.

Leave these for later: rented boxes and tunnels, the phone app, billing, and the web dashboard.

## First prompts for Claude Code (as originally planned)

1. "Set up a Cargo workspace with the crates listed in CLAUDE.md, stable Rust, clippy and rustfmt configs, an MIT licence and a README stub. Don't write features yet."
2. "In crates/worktree and crates/runner-claude, build `run_task(repo, prompt)`. It creates a git worktree on a new branch, spawns `claude -p` with `--output-format stream-json --verbose --permission-mode auto --permission-prompts none` via tokio, streams typed events, and returns session_id, cost and permission denials. Add `resume(session_id, prompt)` and `stop()` using SIGINT. Write tests against recorded fixtures, and an example binary that runs it on a real repo."
3. "Build crates/store (rusqlite, with tables for crews, goals, runs, events and check-ins) and crates/daemon: a run queue with a concurrency limit, a JSON-RPC server on ~/.mellifer/d.sock, and a launchd plist installer. Then build crates/cli with clap: `goal`, `status` and `pause`."

Run step 2's spike yourself before step 3, on a throwaway repo, and read the raw event stream once. Everything after that depends on it.

## Sources

- [Claude Code: Legal and compliance](https://code.claude.com/docs/en/legal-and-compliance) (authentication and credential use, offering Claude Code in products)
- [Agent SDK overview](https://code.claude.com/docs/en/agent-sdk/overview) (third-party login note, branding)
- [Run Claude Code programmatically](https://code.claude.com/docs/en/headless.md) (claude -p, stream-json, permissions, resume)
- [Use the Agent SDK with your Claude plan](https://support.claude.com/en/articles/15036540-use-the-agent-sdk-with-your-claude-plan)
- [Codex App Server](https://learn.chatgpt.com/docs/app-server)
