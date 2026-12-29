# Lessons from the first attempt

The first build (in a cloud sandbox, Dec 19-20 2026) got days 1-14 running against fake
binaries: 47 tests, ~8k lines of Rust. It was rejected because the app didn't look like the
mockup, and it was never run on a Mac or with a signed-in `claude`. These are the facts it
verified and the mistakes to avoid. Re-check versions; they move.

## What went wrong

1. **UI didn't match the mockup.** Only tokens (colours, fonts) were copied. Layout, panels and
   components were invented. Fix: build from docs/MOCKUP.md region by region and compare screenshots.
2. **Not tested where it runs.** Linux sandbox only: no Mac, no Metal, no launchd, no caffeinate,
   no real `claude`/`codex`/`gh` (the sandbox's `claude` wasn't signed in). Fix: every step's
   check runs on this Mac with real tools.
3. **The success fixture was hand-written** from the docs. Record a real one in step 1.
4. **A std Mutex deadlock** (calling a helper that re-locked the store while holding it) hung the
   daemon tests for 10 minutes. Pass `&Store` into helpers; never lock twice in one call path.
5. **Text-replace edits silently missed** after `cargo fmt` reformatted code. Use real edits and re-read.

## `claude` CLI (verified on 2.1.353)

- Headless: `claude -p "<prompt>" --output-format stream-json --verbose`.
- Unattended: `--permission-mode auto --permission-prompts none` (anything that would prompt is
  denied and listed in `permission_denials`). Modes: acceptEdits, auto, bypassPermissions, manual, dontAsk, plan.
- `--allowedTools A B "Bash(git diff:*)"`, `--disallowedTools …`, `--resume <session_id>`,
  `--json-schema '<schema>'` (result carries `structured_output`), `--append-system-prompt`, `--model`.
- stream-json lines include types beyond the docs: `active_goal`, `autocompact_state`,
  `system/status`. Parse tolerantly: unknown `type` → keep as "other", never fail.
- `system/init` has `session_id`, `cwd`, `tools`, `model`, `permissionMode`.
- `result` has `is_error`, `result`, `session_id`, `total_cost_usd`, `num_turns`, `duration_ms`,
  `permission_denials[{tool_name, tool_use_id, tool_input}]`, `terminal_reason` (e.g. `api_error`).
  An unsigned-in CLI still emits init + an assistant message + a result with `is_error: true`.
- Spawn in its own process group so a Ctrl-C in the user's terminal doesn't hit runs; stop with
  SIGINT to that pid; a SIGINT'd run still emits a final `result` (keep its cost).

### A chat with the real one on a box (2026-12-27, 2.1.354, haiku, from Windows to WSL)

- Order of an answer: `system/hook_started` and `hook_response` for the user's hooks, `command_lifecycle`
  queued and started, `system/init`, `system/status`, thinking (`thinking_tokens`), text, `rate_limit_event`,
  `result`, `command_lifecycle` completed. Thinking and text come as two `assistant` lines.
- SIGINT in the middle: an `assistant` line with `aborted: true` and the text so far, a `user` line
  "[Request interrupted by user]", then `result` with `error_during_execution`, `terminal_reason:
  aborted_streaming`. The next message knows what was written until then.
- **With a command left in the background, `claude -p` doesn't end when its stdin is closed.** One with a
  server ran on for more than 11 minutes after its `result`, writing `keep_alive`, until it got SIGINT; that ended
  the server too. The same on Windows (2.1.358). So an answer is over at its `result`, and what becomes of the
  process is another matter: `Run::is_over`, then `warm.rs` keeps it or ends it, and only the chat's next message
  waits until it is gone. A run that nobody talks to again (a crew's, a schedule's) gets SIGINT 3 s after its result.
- **claude goes on by itself when what it left running ends**: `task_notification`, `init`, tools, text and a
  `result` with `origin.kind: "task-notification"` and no `user_message_uuid(s)`, which it costs too. Seen with a
  server that was killed. The chat hears it as an answer (`talk::by_itself`). One that comes between a message and
  its answer must not be taken for that answer: its result names no message.
- `task_started` says `is_backgrounded` and the `tool_use_id`, whose tool call has the command.
- codex: a command of which `item/started` came and `item/completed` didn't is taken as still running. From its
  protocol, with fakes only.
- codex 0.179 on Windows with `approvalPolicy: "untrusted"`: a command that was allowed never began (no
  `processId`, twice, 2.5 minutes). So "Asks first" isn't offered for Codex on Windows itself; on a box it is
  (`Can::on_this_computer`). Why is not known. What codex's source at `rust-v0.179.0` shows, read in parts: with
  "untrusted" an allowed command starts inside the sandbox, with `on-request` one that asked starts outside it. So
  the case that hangs, asked first and then in the sandbox, never comes up with `on-request`. Nothing in the parts
  read explains the wait, and no setting was found that asks before every command and avoids it. A rule that allows
  the command would run it without the sandbox. Try again with a newer codex.
- `tokio::sync::watch::Sender::send` does nothing while nobody listens. A stop that came while the service was
  starting was lost, which looked like a slow test under load. `send_replace` keeps it.
- claude writes `command_lifecycle … completed` after its `result`. Such a line can arrive after the next message was
  sent and is no word about that one.
- The end of a program's output can come later than its own end (Windows, or something it started holds it open). Ask
  the process too before it gets another message: `Run::quiet` uses `try_wait`.
- A fake claude for chats has to stay until its input ends, like the real one. One that exits after its answer looks
  ready for a moment, gets the next message and loses it ("Claude ended without a word"). And a daemon test that stops
  anything on Windows needs `set_interrupt_helper` and `allow_ctrl_c`, as `main` does: started from a shell that
  ignores Ctrl-C, 200 of 200 went nowhere, although the helper said they were sent.
- Windows' `ssh.exe` can hang after the remote command ended when its stdin is an open pipe. Give it null.

## `codex app-server` (from openai/codex `codex-rs/app-server-protocol`)

- Newline-delimited JSON-RPC over stdio, no `"jsonrpc"` field. Requests `{id, method, params}`,
  responses `{id, result|error}`, notifications `{method, params}`, server→client requests have both id and method.
- Handshake: `initialize {clientInfo:{name,title,version}}`, then notify `initialized`.
- `thread/start {cwd, approvalPolicy:"never", sandbox:"workspace-write", model?, developerInstructions?}` → `{thread:{id}}`.
  `thread/resume {threadId}`.
- `turn/start {threadId, input:[{type:"text", text}]}` → `{turn:{id,status}}`.
  `turn/interrupt {threadId, turnId}` to stop.
- Notifications: `item/agentMessage/delta` (chatty, skip), `item/completed {item:{type:"agentMessage", text}|commandExecution|fileChange…}`,
  `turn/completed {threadId, turn:{id, status: completed|interrupted|failed, error?:{message}}}`.
- Approval requests (`item/commandExecution/requestApproval`, `item/fileChange/requestApproval`):
  answer `{decision:"decline"}` when unattended (decisions: accept, acceptForSession, decline, cancel).
- No USD cost; record tokens from `thread/tokenUsage/updated` if needed.

## GPUI on this stack

- `gpui` 0.3.0 needs a recent stable Rust (it failed on 1.97 with `trim_prefix` unstable; 1.100 worked).
- The window needs the platform crate: `gpui_platform::application().run(|cx| …)`. On Linux it
  needs features `["x11","wayland"]` or it silently runs headless; macOS works by default.
- `gpui-component` 1.0 (default feature `gpui-pre` pins gpui =0.3.0): call `gpui_component::init(cx)`,
  `Theme::change(ThemeMode::Dark, None, cx)`, wrap the root view in `Root::new(view, window, cx)`.
  Input: `InputState::new(window, cx).placeholder(..)`, render `Input::new(&state)`, subscribe with
  `cx.subscribe_in(&state, window, |this, input, ev: &InputEvent, window, cx| …)`; `InputEvent::PressEnter{..}`;
  `state.set_value("", window, cx)`. Buttons: `Button::new(id).label(..).small().ghost()/primary()/danger().on_click(cx.listener(..))`.
- Polling a background thread: `cx.spawn(async move |this, cx| loop { cx.background_executor().timer(d).await; this.update(cx, …) })`.
  Scrolling: `div().id(..).track_scroll(&ScrollHandle).overflow_y_scroll()`, `handle.scroll_to_bottom()`.
  `cx.open_window(..)` returns a Task: `.detach_and_log_err(cx)`.
- Terminal: `alacritty_terminal` 0.26 `Term::new(Config::default(), &size, listener)` with your own
  `Dimensions` impl; feed bytes with `vte::ansi::Processor::new().advance(&mut term, bytes)`; read
  `term.renderable_content().display_iter` (skip `WIDE_CHAR_SPACER`); answer `Event::PtyWrite` back
  into the PTY. `portable-pty` 0.9: `native_pty_system().openpty(PtySize{..})`, `slave.spawn_command`,
  `master.take_writer()`, `master.try_clone_reader()`, `master.resize()`. Size the grid to the panel.
- Linux libs (CI only): libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libfontconfig1-dev
  libvulkan-dev libx11-xcb-dev libxcb-xkb-dev.

## Design decisions that worked (keep them)

- **Daemon is the product.** `melliferd` owns SQLite (`~/.mellifer/mellifer.db`, WAL, schema
  version in `user_version`, migrations) and serves JSON-RPC 2.0, one object per line, on
  `~/.mellifer/d.sock` (mode 0600). `MELLIFER_HOME` overrides the home for tests.
- The CLI/app auto-start the daemon: spawn `melliferd run --detach`, which calls `setsid()`
  and ignores SIGHUP so closing the terminal doesn't kill crews. `melliferd install-launchd`
  writes `~/Library/LaunchAgents/dev.mellifer.daemon.plist` (RunAtLoad, KeepAlive on failure,
  PATH baked in so it finds `claude`/`git`/`gh`) and `launchctl bootstrap gui/<uid>`.
- On start, runs left `running` by a dead daemon become `stopped` (resumable).
- **Goal lifecycle:** goal → lead run (read-only tools: Read, Glob, Grep, git log/ls-files/show;
  disallow Edit/Write/Web*; `--json-schema` plan `{summary, check_in, tasks[≤5]{title, prompt, agent?}}`;
  runs in the main checkout) → one worker run per task, each `git worktree add -b mellifer/<run>-<slug>`
  under `<repo>/../.mellifer-worktrees/<repo>/` → when all tasks succeed, merge task branches
  (`--no-ff`) into `mellifer/goal-<n>-<slug>`, run the crew's test command as proof, push and
  `gh pr create` with the user's own `gh` (draft if tests fail). PR body: goal, done-when, plan,
  per-task result and cost, test tail, diff stat, total cost, denials.
- **Rules:** a failed run is retried once (per task title); two failures in a row stop the goal
  with a check-in. Budget: warn at 80%, pause the goal at 100%; `/budget` raises it and unpauses.
- **Check-ins** (the crew chat): authors `you`, `lead`, `crew`. Posted when the plan is ready,
  per task done/failed, on budget events, and a standup every `checkin_minutes` (default 240).
- **Crew chat commands** parsed in core, executed by the daemon: `/goal <text> [done when: …] [budget: N]`,
  `/status`, `/pause [#n]`, `/resume [#n]`, `/budget [#n] <usd>`, plain text = note.
- **Keep-awake:** while any run is live, hold `caffeinate -s -w <daemon pid>` (honoured only on
  AC power; a closed lid still sleeps without an external display).
- **Protocol methods used:** ping, crew.add, crew.list, crew.update, goal.create, goal.budget,
  status, pause, resume, run.stop, run.events, chat.list, chat.send, daemon.shutdown.
- **Tests without real agents:** fake `claude`/`codex`/`gh` shell scripts that print recorded
  JSON and react to SIGINT; another process has to write the file that is started (`runnable` in the
  tests), or ETXTBSY "text file busy" comes now and then when tests run in parallel. Renaming it into
  place doesn't help: it is still the file the test had open.
- `/crew` plugin: `.claude-plugin/plugin.json` + `commands/crew.md` (frontmatter `description`,
  `argument-hint`, `allowed-tools: Bash(mellifer:*)`) driving the `mellifer` CLI; a root
  `.claude-plugin/marketplace.json` makes it installable; `claude plugin validate .` checks both.

## Step 1 spike on this Mac (2026-12-20, `claude` 2.1.332, Rust 1.100.1)

- Real run: `spike` fixed an off-by-one in a throwaway repo, in its own worktree, tests passed,
  committed on the branch; main untouched. 3 turns, $0.23, default model `claude-opus-5-5`.
- **`init` is not the first line.** The user's own hooks fire first: `system/hook_started` and
  `system/hook_response` lines (with the hook's full stdout) come before `system/init`.
  Other new types seen: `rate_limit_event` (`rate_limit_info`: status, utilization, resetsAt),
  `system/commands_changed`, `system/task_summary`, `system/post_turn_summary` (`status_detail`).
- **Headless runs inherit the user's setup**: their SessionStart hooks, plugins, skills, MCP
  servers and CLAUDE.md all load into worker runs (hook output lands in the worker's context).
  Decide before step 4 whether workers should limit this (e.g. `--setting-sources`, `--strict-mcp-config`).
- `--allowedTools` with `--permission-mode auto` is not a whitelist: auto still approved a
  `sed -i` Bash call outside the listed patterns. Use `--disallowedTools` for hard limits.
- `result` now has many extra fields (`stop_reason`, `usage`, `modelUsage`, `safety_stops`, timing).
- **Raw recordings are private**: they carry the recorder's plugins, MCP server names, hook
  output, skills and home paths. Keep them as `*.raw.jsonl` (gitignored) and commit only the
  output of `cargo run -p mellifer-runner-claude --example sanitize_fixture`.
- **Argument injection:** goal text becomes the prompt, so the prompt goes last after `--`
  (verified: `claude -p ... -- "--dangerously-skip-permissions ..."` treats it as prompt text, and
  `--` also stops the variadic `--allowedTools` list). Single-value options use `--flag=value`
  (verified for `--model=` and `--append-system-prompt=-...`). `RunConfig::validate` rejects
  resume/model/mode/tool values starting with `-`.

## Step 2 on this Mac (haiku, 3 legs, $0.018 total)

- **SIGINT'd run exits 0**, not 130, with a final `result`: `subtype: error_during_execution`,
  `is_error: true`, `terminal_reason: aborted_streaming`, cost so far kept. Fixture: `interrupted.jsonl`.
- `--resume <id>` keeps the same `session_id` in every event; the resumed model knows it was cut off.
- `--permission-mode dontAsk` + `--allowedTools Read` denies Bash deterministically: a
  `system/permission_denied` line, then `permission_denials[{tool_name:"Bash", tool_input:{command}}]`
  in the result, and the run still ends `success`. Fixture: `denied.jsonl`.
- Other new line type: `system/thinking_tokens`.

## Steps 3-5 on this Mac (2026-12-20, sonnet crew)

- Real goal → lead plan (3 tasks) → 3 parallel workers in 3 worktrees → `--no-ff` merges →
  `python3 -m unittest` (19 tests) passed → pushed to `origin`. $0.82, about 35 s. The PR step
  needs `gh` (not installed here yet); without it the goal ends `done` with the branch pushed and a note.
- `melliferd run --detach` + `setsid()`: daemon has ppid 1, its own session, survives SIGHUP.
- Real pause during the lead: SIGINT → run `stopped` with its session; `mellifer resume` re-ran
  it with `--resume <same id>` and the goal finished.
- Push from the **main checkout**, not the goal worktree: a relative `origin` URL resolves
  against the cwd.
- **Headless runs inherit user hooks that rewrite commands**: the user's RTK hook turned the
  lead's `ls; git ls-files` into `rtk ls; git ls-files`, which fell outside the lead's
  allowlist and was denied. Consider `--setting-sources project,local` for crew runs.

## Run permissions (after the step 3-5 security review)

- Workers: `--permission-mode auto` + `--settings` sandbox `{enabled, autoAllowBashIfSandboxed,
  allowUnsandboxedCommands:false}`. Verified headless on this Mac: writes outside the cwd fail
  ("Operation not permitted"), network goes through a proxy that 403s unknown hosts,
  `dangerouslyDisableSandbox` retries are refused, and `git commit` inside a worktree still works.
  No Bash commands are pre-approved (a pre-approved test command would run worker-written code).
- Lead: `dontAsk`, allowlist Read/Glob/Grep/`git ls-files`/`git status` only (`git log`/`git show`
  accept `--output=<file>`), sandboxed without auto-allow.
- Open: workers have **no network**, so `npm install` / first `cargo build` fail. Needs a crew
  setting for allowed domains (check the sandbox network settings keys before adding it).

## Step 6 GPUI app on this Mac (2026-12-20, gpui 0.3.0, gpui-component 1.0)

- **`gpui_platform` needs `features = ["font-kit"]` on macOS.** Without it the platform uses
  `NoopTextSystem`: layout, colours and SVG icons all draw, but no text at all, and nothing is
  logged unless a logger is set up.
- Text with `.text_ellipsis()` inside a `flex_1().min_w_0()` cell works. Do not pre-truncate
  strings with `chars().take(n)` before other rewriting (we cut a path to 120 chars, then stripped
  the worktree prefix and were left with "sta").
- Inline code chips inside prose: GPUI has no inline boxes, so lay prose out as a `flex_wrap`
  row of words, each word a nowrap row of its segments (text and chips). Keep punctuation in the
  same word as the chip before it, or a lone "." wraps onto its own line. One row per line.
- `ScrollHandle::scroll_to_bottom()` is deferred to the next layout, so calling it in `new()`
  works (the feed opens scrolled to the end like the prototype).
- gpui-component `Input` applies `refine_style` last, so `.text_size()`, `.p_0()`, `.h()` and
  `.appearance(false)` on it win. Its placeholder colour is the theme's `muted_foreground`.
- Screenshots: a plain binary is not an "app" to computer-use or `screencapture -l` (the shell has
  no screen-recording grant). Wrap it in `Mellifer.app` (`scripts/bundle-app.sh`) with
  `CFBundleIdentifier dev.mellifer.app`. Background clicks: the first click on a non-key GPUI window
  only activates it; send it twice.
- Fonts: Inter, Inter Display and JetBrains Mono are in `crates/app/assets/fonts` and loaded in
  `main.rs`. Only the weights listed there exist: another weight silently gets a neighbour's shape.
- Live mode maps daemon data onto the prototype's shapes: box = this Mac (hostname), project =
  crew, session = run (lead runs carry the chip). Crew row opens the crew chat; plain text there is
  sent as `/goal …`; on a run it is a note. `--demo` shows the prototype's sample screen.
- Checked: a goal typed into the app's composer ran end to end (lead → 1 worker → merge → tests
  pass, $0.26) and the worker's tool calls showed live in its session.

## Step 7 on this Mac (2026-12-20)

- `/crew` plugin: `plugin-claude/` (`.claude-plugin/plugin.json`, `commands/crew.md`, icon) plus the
  root `.claude-plugin/marketplace.json`; both pass `claude plugin validate`. The command only may
  run `mellifer goal|status|chat` and passes the goal as one single-quoted argument.
  `mellifer goal` with no `--crew` uses the crew whose repo is the current git toplevel and adds
  one named after the repo on first use; it also parses trailing `done when:` / `budget:` itself.
  Checked headless: `claude -p --plugin-dir plugin-claude -- "/mellifer:crew … done when: … budget: $0.60"`
  (haiku, $0.006, no denials) created goal #4, which the crew finished ($0.25).
- Keep-awake: `caffeinate -s -w <melliferd pid>` only prevents system sleep on AC power, which is
  the rule we want. Seen in `pmset -g assertions` while a run was live; gone once runs ended.
- Codex runner: built against fakes only (see "Codex runner" below). `codex` is still not
  installed here, so `codex app-server` has not been driven or recorded for real.

## Proof command sandbox (after the security review of merge.rs)

- The crew's test command runs code the agents wrote, so the merge step now runs it under
  `/usr/bin/sandbox-exec` (profile in `merge.rs`, paths passed with `-D`, never spliced in) with
  `env_clear()` plus an allowlist (PATH, HOME, USER, LANG, TMPDIR…; `CI=1`). Writes are allowed
  only in the goal worktree, temp dirs and /dev; network only on loopback.
- **SBPL trap:** `(allow network* (remote ip "localhost:*") (local ip "localhost:*") (remote unix-socket) (local unix-socket))`
  let `curl https://example.com` through, although each filter alone blocked it. Use
  `(allow network-outbound (remote ip "localhost:*"))` and
  `(allow network-bind network-inbound (local ip "localhost:*"))` instead. Probed on the stats repo:
  unittest passes, a write to ~ is refused, hostname and raw-IP egress are refused,
  loopback and socketpair work.
- Proof commands that need the network (package installs) or write caches under ~ will fail now.
  If a crew needs that, add an explicit per-crew allowance; don't loosen the default.
- Second review: a linked worktree's `.git` is a file naming its git dir. Agents (and their tests)
  can write the worktree, so they could point `.git` at a crafted git dir whose config runs commands
  (`core.fsmonitor`, filter drivers, pager…) the next time the daemon runs git there unsandboxed.
  Now: the proof sandbox denies writes to `<wt>/.git` (`string-append` on a `-D` param works in
  SBPL), `mellifer_worktree::verify_linked` checks `.git` points into the repo's
  `<common-dir>/worktrees/` before the daemon runs git in a worktree (merge, and the worker
  commit fallback), and those git calls add `-c core.fsmonitor=false -c core.hooksPath=/dev/null`.
- The proof sandbox also denies reads of credential stores under the real home (from getpwuid, not
  `$HOME`): ~/.ssh, ~/.gnupg, ~/.aws, ~/.config/gh, ~/.mellifer, ~/.claude, ~/.codex, Keychains,
  .netrc, .npmrc, .pypirc, .git-credentials, cargo credentials. Test output goes into the PR body.
- Third review: checking `.git` was not enough. A worktree's admin dir
  (`<common>/worktrees/<name>/`) must stay writable for agents to commit, and agents can rewrite
  its `commondir` file. Probe showed git follows a tampered `commondir` for ref updates even with
  GIT_DIR and GIT_COMMON_DIR set. So the daemon never runs porcelain git inside an agent worktree:
  - the worker commit fallback uses plumbing on the main repo's git dir (GIT_DIR=<common>, a
    private GIT_INDEX_FILE, read-tree/add/write-tree/commit-tree/update-ref with an expected old
    value), then renames the fresh index over the worktree's;
  - the merge step always deletes any leftover goal worktree and creates it fresh, runs git there
    only before the tests, and takes `diff --stat` from the main checkout afterwards;
  - after a run, its whole process group gets SIGINT so nothing left behind keeps writing.
  The agent sandbox blocks writes to `.git/config`, `.git/hooks` and the admin dir's `gitdir`
  (checked with a live haiku run), so the shared config stays trusted.
- The proof sandbox now also denies ~/.config, ~/.gitconfig, ~/Library/Application Support, the
  daemon's home and the repo's `.git/config` (extra paths go in as `-D DENYn=` params, never spliced
  into the profile text), and test output is redacted (GitHub/Anthropic/OpenAI/AWS/Slack/GitLab/npm
  token shapes, URL userinfo, private key blocks) before it reaches the PR body.

## All prototype views (2026-12-20, gpui 0.3.0)
- No native title bar: `TitlebarOptions { appears_transparent: true,
  traffic_light_position: Some(point(px(9.), px(12.))) }`. The traffic lights
  then sit on top of our own UI, so leave ~28px clear at the top-left of the
  rail and of the settings nav. Dragging is not automatic: give empty header
  strips `on_mouse_down` → `window.start_window_move()` and call
  `window.titlebar_double_click()` when `click_count >= 2` (`pages::drag_space()`).
  A drag strip must be the rail's last child, or it covers the logo.
- An `absolute()` child of the root with `size_full()`, `inset_0()` or
  `relative(1.)` gets zero size in this layout. Size overlays from
  `window.viewport_size()` instead (overlay.rs `scrim`).
- Rows inside a `max_h` scroll list shrink to nothing unless they are
  `flex_none()`.
- `window.focus(&handle, cx)` takes the context too in 0.3.
- A truncating text next to a fixed label: the text gets
  `min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis()`, the label
  `flex_none()`. Swap them and the label disappears first.
- Screens are checked by launching `Mellifer.app --args --demo --page <name>`
  (or `--overlay help|palette`): computer-use key presses are refused while the
  user is in a full-screen Space, so don't rely on typing `g p` to get there.
- Each page lives in `crates/app/src/pages/<page>.rs` with a `State` and a
  `render(v, cx)`, demo data copied from the prototype and a live mapping from
  `StatusResult`/check-ins. Live pages show only what the daemon knows; things
  not in this build (rented boxes, teams, secrets broker) get an honest empty
  state, never fake numbers.
- Only open `https://` URLs with a plain host (`pages::is_web_url`) and accept a
  PR URL from `gh` output only when it looks like one: both come from text an
  agent could influence.
- Audit "merges" are the daemon's closing check-in ("Goal #N is ready for
  review" / "is merged on branch"), not every line that says "merging".

## Codex runner (2026-12-20, fakes only; `codex` not installed on this Mac)
- `crates/runner-codex` mirrors runner-claude: `RunConfig` / `Run::spawn` / `next_raw` /
  `Stopper` / `wait() -> Outcome` (`session_id()` = thread id, `cost_usd()` = 0, tokens in `usage`).
  It runs `<codex_bin> app-server` in its own process group, cwd = the worktree, and speaks the
  protocol above: `initialize` → `initialized` → `thread/start {cwd, approvalPolicy:"never",
  sandbox:"workspace-write", model?, developerInstructions?}` or `thread/resume {threadId, cwd,
  approvalPolicy, sandbox, model?}` → `turn/start`. Ends on `turn/completed`, then closes stdin so
  the server exits; SIGINTs the group if it hasn't after `stop_grace` (10 s).
- Every server→client request ending `/requestApproval` gets `{decision:"decline"}` and is
  stored as a denial `{tool_name:"commandExecution"|"fileChange", tool_input: params}` (same shape
  as claude's). Old names `execCommandApproval`/`applyPatchApproval` get `"denied"`. Anything
  else gets a JSON-RPC error -32601. `…/delta` / `…Delta` notifications are recorded but not
  returned; the daemon also drops `account/*` notifications (the user's plan and rate limits).
- Stop = `turn/interrupt {threadId, turnId}` (deferred until `turn/start` answers if needed),
  then SIGINT to the group after the grace period. Never SIGTERM.
- `codex` not on PATH → spawn ENOENT → `Error::NotInstalled`, shown as "codex is not installed;
  install it and sign in inside codex": the run fails with that text and it lands in the check-in.
- Daemon: crews have an `agent` column (migration 2, `DEFAULT 'claude'`, so old databases load).
  `crew.add`/`crew.update` take `agent`; `crew.*` replies are the crew's fields plus `agent`
  (`CrewInfo`, flattened), so clients reading a plain `Crew` still work. `core::Crew` itself has no
  `agent` field yet because the app builds `Crew` literals. CLI: `mellifer crew add … --agent codex`,
  `crew set … --agent`. `MELLIFER_CODEX` overrides the binary.
- Only workers use the crew's agent. **The lead always plans on claude** (it needs `--json-schema`),
  and the lead's optional per-task `agent` is ignored (it can't know what's installed). A codex
  crew's `model` is a codex model, so its lead gets no `--model`.
- Workers keep the same flow: same worktree, prompt and `WORKER_SYSTEM_PROMPT` (as
  `developerInstructions`), same check-ins, the plumbing commit fallback, merge and proof.
- Tests: `tests/fixtures/codex/fake_codex.py` replays a `*.jsonl` conversation (`{"c":…}` = what the
  client must send, subset match, `"*"` = anything; `{"s":…}` = what the server sends, `"id":"$<method>"`
  answers the client's request; `{"do":{"write"|"sleep"}}`), logs what the client sent, exits 3 on a
  mismatch and 130 on SIGINT. `RunConfig::record_to` writes the same `{"c"}/{"s"}` format, so a real
  recording can become a fixture (sanitize it first: thread ids, paths, account notices).
- **Unverified until a real `codex` runs here:** the exact result shapes (`thread.id`, `turn.id`),
  whether `thread/resume` accepts `approvalPolicy`/`sandbox`/`cwd`, the `error` and
  `thread/tokenUsage/updated` param shapes, and whether codex's `workspace-write` sandbox lets
  `git commit` work in a linked worktree (its `.git` admin dir is outside the cwd; if not, the
  daemon's commit fallback commits the work). First real check: generate the schema with the
  installed binary (`codex app-server generate-json-schema`) and diff it against `runner-codex/src`, then one recorded run.

## Real Codex runs on this Mac (2026-12-20, codex-cli 0.179.0)
- `codex app-server generate-json-schema --out DIR` gives the exact protocol of the
  installed binary; check runner-codex against it after every codex upgrade.
- Server→client requests in 0.179: `item/{commandExecution,fileChange,permissions}/requestApproval`,
  `item/tool/requestUserInput`, `item/tool/call`, `mcpServer/elicitation/request`,
  `account/chatgptAuthTokens/refresh`, `attestation/generate`, legacy
  `execCommandApproval`/`applyPatchApproval`. We decline approvals
  (`decline`; legacy `abort`; permissions → `{permissions:{}}` = grant none) and
  answer everything else with a -32601 error. Never answer the token refresh.
- `thread/resume` accepts `approvalPolicy`, `sandbox`, `cwd`, `developerInstructions`.
- Goals #6 and #7 ran codex workers end to end: #7 edited stats.py and
  test_stats.py. Codex cannot `git commit` in a linked worktree under
  `workspace-write` (the common .git dir is outside the sandbox), so the
  daemon's fallback commit (`worktree::commit_all`) is what lands the work.
  Merge and proof then ran as for claude workers. Lead cost only; codex shows $0.
- The app's Terminal tab opens the user's own shell in an agent worktree, and
  a git-aware prompt runs git there on every line. Before spawning it,
  `worktree::check_linked` refuses a worktree whose `.git` file, admin dir,
  `commondir` or `config.worktree` an agent changed, and the shell gets
  `GIT_CONFIG_COUNT/KEY/VALUE` overrides (fsmonitor off, hooks and global
  attributes to /dev/null), which outrank every config file. An agent still
  running can change those files later; the overrides are what stay in force.

## Boxes (2026-12-20, fakes only; no real box contacted)
Design in docs/BOXES.md. Daemon side: `crates/core/src/remote.rs` (types, validation,
quoting, the remote wrapper), `crates/daemon/src/boxes.rs` (ssh, git transport, ports),
placement in `lifecycle::start_ready`, the remote leg in `exec::exec_inner`.
- **Every ssh call** is the user's `ssh` (`MELLIFER_SSH` overrides) with `-o BatchMode=yes
  -o ControlMaster=auto -o ControlPath=~/.mellifer/ssh/%C -o ControlPersist=10m
  -o ConnectTimeout=15`, then the destination, then `--`, then one shell-quoted string.
  Mellifer never reads `~/.ssh`. Checked offline with `ssh -G` (parses, never connects):
  the options resolve as intended, and `ssh -G host -oProxyCommand=x` **does** pick the
  option up after the host (OpenSSH re-parses argv after the hostname), while
  `host -- -oProxyCommand=x` treats it as the remote command. So `--` is load-bearing.
- Box names are slugs; destinations must not start with `-` and may contain only
  letters, digits and `. _ - @ : [ ] %` (optionally after `ssh://`). The store rejects
  anything else, so nothing reaches a command line unchecked.
- Health = ssh works + git + the crew's agent (`claude`, or `codex` for codex crews),
  latency measured around the probe (first call includes setting up the master).
  `box.add` checks at once; boxes a crew uses are re-checked every 5 minutes; an ssh
  failure (exit 255) during setup marks the box unreachable so it takes no new work.
- **Remote PATH:** non-interactive ssh shells often lack `~/.local/bin` (where the
  claude installer puts it), so every remote script prepends `$HOME/.local/bin`,
  `$HOME/.npm-global/bin`, `$HOME/.bun/bin`. System dirs are NOT added: an early version
  also prepended `/usr/local/bin:/opt/homebrew/bin`, and in a test the fake box then
  found this Mac's real `/opt/homebrew/bin/claude`, which started a real worker run
  (paused by SIGINT within about a second). The fake ssh now runs with PATH = the
  fakes + `/usr/bin:/bin`, and the box tests assert the box reports the fake claude
  before any goal starts. A Mac box with Homebrew needs `/opt/homebrew/bin` in `~/.zshenv`.
- Worker on a box: bare repo `~/.mellifer/repos/<crew-id>-<slug>.git` (`git init --bare`
  over ssh if missing) → `git push ssh://<dest>/~/… <HEAD>:refs/heads/<branch>` (skipped
  when the box has the branch, i.e. a resumed run) with `GIT_SSH_COMMAND` = the same ssh
  options and `GIT_SSH_VARIANT=ssh` → `git worktree add` under `~/.mellifer/worktrees/` →
  `ssh … -- sh -c 'cd <wt>; echo mellifer-pid $$ <pgid>; exec claude <same args>'`. The
  runners take a `remote: Option<Remote>` launcher; parsers are unchanged. The pid line
  is consumed before the first event and stored (`runs.remote_pid`) while the run lives.
  git's receive-pack/upload-pack expand the `/~/` path (seen through the fake).
- Stop = `ssh … -- kill -INT <pid>` (a stop asked for before the pid arrives is sent
  when it does); after the run, `kill -INT -- -<pgid>` for leftovers. Never SIGTERM.
  Runs a crashed daemon left on a box get `kill -INT <pid>` at the next start.
  All of these first look whether it is still that program: the wrapper says when it began (boot and start ticks
  on Linux, `ps -o lstart` on a Mac), because a number is another program's soon and a stop is tried for a day.
  For leftovers of an agent that is over, one in the group must have the agent's `MELLIFER_AT` in
  `/proc/<pid>/environ`. A Mac has no such file, so there leftovers of an ended agent stay.
- **Commit trust tradeoff:** the fallback commit on a box runs porcelain git inside the
  agent's worktree (`core.hooksPath=/dev/null`, fsmonitor off, `--no-verify`). An agent
  that rewrote its worktree's git pointers could make that git run its config, but only
  on the box, where the agent already runs code as that user. Nothing from the box runs
  on the Mac: the Mac only fetches (`+refs/heads/<b>:refs/heads/<b>`, hooks off,
  `transfer.fsckObjects`, `protocol.allow=never` except ssh, `--no-recurse-submodules`),
  then merge/proof/PR run unchanged. Box worktrees are removed after success/failure and
  kept when stopped (to resume in the same session on the same box).
- Placement: lead always on the Mac. `local` = Mac only; `overflow` = Mac until the
  crew's `max_parallel` is used, then healthy boxes round-robin, up to `max_parallel` per
  box; `box` = boxes only. A run that ran before goes back where it ran (session and
  worktree live there), healthy or not, so failures are reported rather than moved.
  `max_live` limits Mac runs only. No healthy box → workers wait and the crew chat says so once.
- Ports: `ssh -O forward -L 127.0.0.1:<local>:localhost:<remote> -- <dest>` on the master
  (started first if needed). Forwards live in the daemon's memory; every 4 minutes it
  runs a no-op on boxes with forwards (an idle master exits after ControlPersist and
  takes its forwards along) and re-adds them if the master died.
- Protocol: `box.add/list/remove/check/forward/unforward/forwards`; crews gain `boxes` and
  `run_mode` (`CrewInfo`, serde defaults); `status` returns `StatusInfo` = `StatusResult`
  flattened + `boxes`, `run_boxes` (run id → box) and `crew_boxes`, so old clients still
  read it. `core::Crew`, `Run` and `StatusResult` are unchanged (the app builds literals).
- Tests: `tests/fixtures/ssh/fake_ssh.sh` ignores options and destination and runs the
  command with sh in a fake box home; `down*` destinations fail like an unreachable host.
  Daemon tests cover overflow (Mac + box, fetched back, merged, proved), box mode with
  pause → `kill -INT` over ssh → resume on the same box and session, a codex app-server
  on a box (fallback commit on the box), unhealthy boxes taking no work, option injection
  attempts, and forward/unforward/remove.
- **Renting** (`crates/daemon/src/rent.rs`): `box.prices/rent/release` over
  `mellifer-box-hetzner`. `box.rent` returns at once (`renting`, held in memory because
  the server id only exists once Hetzner answers), then the box is stored `installing`
  with `hetzner_id` and polled with `test -f /var/lib/mellifer/ready` (first contact,
  `accept-new`; the only place host keys are auto-accepted) until `ready`, then checked.
  A daemon restart resumes polls for `installing` boxes, but loses a rent still in
  `renting`: that server exists on Hetzner untracked (find it with the `mellifer=1`
  label). Tests inject a `FakeApi` and short waits with `Daemon::set_rent_settings`; the
  ready marker is a file in the fake box home. Audit lines go to stderr (the daemon
  log) and the `audit` table; there is no crew to post a check-in to.
- **Sandbox on Linux boxes:** claude's sandbox needs bubblewrap and socat, and without
  them claude silently runs commands unsandboxed. Three guards: cloud-init installs both
  plus the AppArmor profile for `/usr/bin/bwrap` from the sandbox troubleshooting docs
  (Ubuntu 24.04 restricts unprivileged user namespaces); the health probe reports
  `uname -s` and `command -v bwrap/socat`, and on Linux a box missing either counts as
  having no claude (error "bubblewrap missing: claude's sandbox can't run"); and every
  claude run gets `sandbox.failIfUnavailable: true` (documented in the settings
  reference), so claude exits at startup instead of running unsandboxed. The box user
  has no sudo. Codex's `workspace-write` on Linux uses Landlock + seccomp (kernel
  features, nothing to install); not verified on a real box.
- Box stdout/stderr shown anywhere (check errors, step failures, run errors) goes
  through `remote::printable` so a box can't send terminal escapes.
- **Unverified until a real box:** real ssh auth/ControlMaster behaviour, latency
  numbers, whether a non-interactive shell finds `claude` on a fresh Hetzner box, Claude
  Code's sandbox on Linux (it needs bubblewrap; with `allowUnsandboxedCommands:false`,
  Bash may fail without it), codex's sandbox on Linux, whether `ps -o pgid=` exists on
  minimal images (pgid is then unknown and only the pid is signalled), and the forward
  keep-alive timing.
- Real ssh end to end against a podman box (ubuntu 24.04 + sshd, 2026-12-20):
  box add/check, workers in box mode, branches fetched back and merged,
  proof run, `box forward`/`unforward`, pause sends SIGINT to the box
  processes (no SIGTERM, nothing left running), resume on the same box.
  Two bugs only real ssh showed: (1) ControlPath `<home>/ssh/%C` can pass the
  104-byte unix socket limit with a long home, so long homes use
  `/tmp/mellifer-ssh-<uid>-<n>`, the first one that is a real 0700 directory
  owned by us; (2) two workers starting together raced `git init --bare` on
  the box, so repo setup is serialized per box and repo in the daemon.
- `box unforward` takes the LOCAL port.

## Windows (2026-12-26, Rust 1.101, Windows 11)

- Everything OS-specific is in `crates/sys`. It is the only crate with `unsafe` (Win32 calls).
- gpui-macros 0.3 doesn't build on Rust 1.99 (`trim_prefix_suffix` unstable); 1.101 works.
- **SIGINT = Ctrl-C on the run's own hidden console** (`CREATE_NO_WINDOW`). Not
  `CREATE_NEW_PROCESS_GROUP`: that makes the child ignore Ctrl-C. Sending it needs a helper
  process (`melliferd __interrupt <pid>`), because a process has only one console. Tested with
  `ping -t`; not yet with a real `claude` run.
- The socket is still `~/.mellifer/d.sock` (AF_UNIX through `uds_windows`). tokio has none on
  Windows, so the server uses threads there. `Path::exists()` is false for socket files.
- Children inherit every inheritable handle, so `melliferd` started by the CLI kept the
  terminal's pipe open. `no_inherited_stdio` clears that first.
- `fs::canonicalize` returns `\\?\` paths that git rejects: use `mellifer_sys::canonicalize`.
- git can't replace an index file we still hold open (`commit_all`): close it first.
- Use System32's ssh, not Git Bash's: only that one talks to the Windows ssh-agent.
- Ports checked over real ssh to a WSL box: open, dismiss, on/off, tunnel killed and revived,
  close, manual forward. No agent run on a box from Windows yet.
- npm installs `claude.cmd` and `codex.cmd`. Arguments to a `.cmd` are read by `cmd.exe` as commands,
  a line break can't be passed at all, and Windows doesn't even find one when asked for `claude`.
  So a `.cmd` is never run: `mellifer_sys::program` reads the starter npm wrote and starts what it
  names (`node.exe` and the script, or an `.exe`). It accepts only npm's exact lines. Any other
  script, pnpm's too, is refused and the user is told what to install. Start agents only through it.
- `daemon/tests/lifecycle.rs` is `cfg(unix)`: a green `cargo test` on Windows says nothing about
  goals, merge, PR or boxes. WSL can run it (command in AGENTS.md).

## Usage limits (2026-12-26, fakes only)

- claude sends `rate_limit_event {rate_limit_info: {status, resetsAt, rateLimitType, isUsingOverage,
  unifiedWindows}}`. `resetsAt` is Unix seconds. Our recordings only have `status: "allowed"`;
  `"rejected"` for a used-up plan is not recorded yet, and the docs page we read doesn't list it.
- So there are two signals, and either is enough when the run ends with `is_error`: a last
  `rejected` event without overage, or a result starting "You've hit your … limit" (text from the
  docs' error page). A spend limit is left out: waiting doesn't bring it back.
- The run is recorded as `stopped`, not `failed`, so it isn't retried into a dead goal. The goal is
  paused with the reset time in its note (`limits::note`); the scheduler resumes it from there, also
  after a daemon restart. Pausing by hand or a spent budget cancels that.
- The computer is kept awake for a reset at most 6 hours away.
- To record when it happens for real: the raw events of a run that hits the limit.
- codex: the turn ends with `codexErrorInfo: "usageLimitExceeded"`, and the reset time comes apart
  from it in `account/rateLimits/updated`. Without one, or with one more than 8 days away (longer
  than any window, so garbage or milliseconds), we try again after an hour.

## File editor (2026-12-26, `crates/app/src/editor.rs`)

- gpui-component's `Editor`/`EditorState` does highlighting, find, undo and folding. Each language is a
  `tree-sitter-*` cargo feature; without it the text is just plain.
- It keeps `\r` as text but Enter adds `\n`, so CRLF files are edited as `\n` and written back as CRLF.
- `set_value` clears undo and sends no `Change`; `set_cursor_position` takes the keyboard focus.
- A click on a button takes the focus from the text: give it back, or the next letters are shortcuts.
- Agents write in the same files: a save compares with what was read, and links out of the folder are refused.

## Markdown in the chat (2026-12-26, `crates/app/src/markdown.rs`)

- gpui-component's `TextView::markdown` downloads images and opens any link by itself, `file://`
  too. Agent text is not trusted: images become links, and only https and the session's files open.
- It parses `<T>` as HTML and drops it, and joins single line breaks. `prepare` fixes both, outside code.
- Colours set on `Theme` after `Theme::change` reach text views only after `Theme::sync_base`.

## Message box (2026-12-26, `crates/app/src/composer.rs`, claude 2.1.358)

- **After `--resume`, `total_cost_usd` is the total of the whole session**, not of the turn (seen on
  every resumed chat). Subtract the last total of the same `session_id`: `mellifer_core::turn_cost`.
- claude takes images and PDFs only as a user message on stdin (`-p --input-format stream-json`,
  base64 blocks). Long prompts go that way too: a Windows command line has a length limit.
- codex takes images as `{"type":"image","url":"data:…"}` in `turn/start`. Its models and their
  efforts come from `model/list`, skills from `skills/list`; claude has no such list.
- gpui: a `Focus` event doesn't come while the window is inactive. Ask the focus handle in `render`.
- gpui-component's textarea takes Enter, Tab and the arrows itself: use `capture_action` on a parent.
- A waiting message is stored only when the agent gets to it, so it can still be taken back.
- Testing from Git Bash: `/model` as an argument becomes `C:/Program Files/Git/model`. Use PowerShell.

## Menus, palette and Undo (2026-12-26, `crates/app/src/context.rs`, gpui 0.3)

- Key bindings run before `capture_key_down`: a focused text box takes the arrows, Enter and Home first.
  An open menu and the palette use `App::intercept_keystrokes` (`context::take_keys`), which comes before both.
- The store uses session ids again (`INTEGER PRIMARY KEY` without `AUTOINCREMENT`): a deleted chat's id can
  be the next chat's. Compare `created_at` too when you remember a session by its id.

## Keys and the terminal's extras (2026-12-26, `crates/app/src/keys.rs`)

- A new key or palette entry is one `cmd(...)` line in `keys::ALL`. Keys arrive in `context::take_keys`:
  menu, inbox, palette, terminal search, then `keys::press`. Don't add key handlers to a view.
- In a terminal, Ctrl with a letter or `\` belongs to the shell. Such a command needs a second key
  with Shift, as split and close have. In a text box, its own editing keys can't be taken.
- `PostMessage` can't hold Ctrl down. Try keys with the `bench` feature: `press ctrl-shift-t`,
  `ctrl-mouse x y [!]`, and `paste text`, which leaves the clipboard alone.
- ConPTY turns a double underline (`ESC[4:2m`) into `ESC[21m`, which `alacritty_terminal` reads as
  "not bold". The other kinds and their colours come through.
- `SAGE` is the user's accent, so with Honey it looks like a warning. Healthy and done are `GOOD`;
  `pill_tone` with `Tone::Sage` draws that.

## Tabs and split panes (2026-12-26, `crates/app/src/panes.rs`)

- `MainView` holds the state of one session (`model`, `input`, `comp`, `stabs`...). Each other pane
  keeps its own copy in a `Slot`, and `in_pane` swaps it in while that pane draws or handles
  something. So code that says `self.model` still means "the session in this pane".
- A listener runs long after the draw, with the focused pane loaded. If it belongs to a pane, call
  `focus_pane(pane)` or `in_pane(pane, ..)` first, or it acts on the wrong chat.
- Every pane has its own `Backend::beside`, so chats stream side by side. One that isn't on screen
  is paused, not dropped: its draft and unanswered commands stay.
- Two panes can show the same chat: element ids of its text need the pane in them.
- Closing a tab never deletes a chat or a terminal in the sidebar.
- Trying it without touching the user's mouse: post `WM_*` messages to the window. Modifier keys
  need `AttachThreadInput` and `SetKeyboardState`. **Read a menu's rows from a screenshot before
  clicking one**: a tab's menu is longer when its pane has more tabs.
- Tests that use a temp folder named after the process id share it with every other test in the
  crate. Put the test's own name in it.

## Terminals on boxes (2026-12-26, `crates/app/src/term.rs`)

- A terminal that shows old output again must not answer the questions in it (`ESC[6n`, `ESC[c`):
  the answers would be typed into the shell. They are dropped until the replay is over.
- A full-screen program draws itself anew only if the size really changes. Send one column less,
  wait 120 ms, then the real size: two changes at once look like none.
- Dropping a pane leaves its shell on the box. Whatever closes a terminal for good calls `Terms::close`.

## The app's own scale (2026-12-26)

- Sizes go through `mellifer_ui::px`, which multiplies by the zoom. Bounds, the mouse and the
  viewport are already real: use `gpui::px` for those, or the zoom counts twice.
- `mellifer_ui::text` draws six sizes only. Ask for the nearest; a new size is a design decision.
- Markdown gets its full height a frame or more after it is first drawn, without any change in the
  model. Whatever scrolls to the end once ends up short: see `keep_end` in `view.rs`.
- A font's block characters (U+2580 to U+259F) leave seams between terminal cells. `term.rs` draws
  them as rectangles on whole device pixels.
- gpui moves a glyph to its cell only when it is over 1px off, so the terminal's font size is
  chosen to make one character exactly one cell wide.

## Connecting a box (2026-12-26, OpenSSH 9.5 on Windows)

- Windows' ssh prints "Connection established" even for a refused port. The first line that proves the
  box answered is `debug1: Remote protocol version`.
- `ssh -v` through a ControlMaster never ends: the master keeps stderr open. Use `ssh_options_plain`.
- A key with a passphrase shows as `Server accepts key:` followed by `Permission denied`.
- `icacls f /inheritance:d /remove X` in one call leaves the inherited entry of X. `/inheritance:r
  /grant:r "me:F" "*S-1-5-18:F" /remove X` works.
- To get a host key without `ssh-keyscan`: connect with `StrictHostKeyChecking=accept-new`,
  `PreferredAuthentications=none` and an empty known_hosts of your own, then compare the fingerprint.
- An old claude takes `auth status` for a prompt. Look for the words in `claude auth status --help` first.

- **`kill -INT -- -<group>` fails in dash** ("Illegal number: -"), the `sh` of Ubuntu and Debian, and in
  busybox. Write `kill -INT -<group>`; dash, bash and busybox take it. Our Arch box and macOS have bash as
  `sh`, so only CI saw that what an agent left on a box went on. Try scripts for boxes with dash as `sh`.

## Keeping work on boxes alive (2026-12-26, `crates/keep`)

- Windows OpenSSH has no ControlMaster, and a dead connection can look alive for minutes. The link
  sends its own pings and gives up after 12 s without an answer.
- ssh on Windows refuses a private key that another account can read, for example one added by
  codex's sandbox (`CodexSandboxUsers`): "UNPROTECTED PRIVATE KEY FILE". It is not a Mellifer error.
- What an agent gets on stdin must be the same bytes after a restart: the box knows how many it has.
  `Held` in `chats.rs` stores the message as it was sent, not the parts it was made from.
- Making a commit of a folder without touching what the user has staged: copy `.git/index`, point
  `GIT_INDEX_FILE` at the copy, `add -A`, `write-tree`, `commit-tree`.
- Filters (`filter.*.clean`) are commands from a config. `carry.rs` turns off those that the
  repository's own config sets and keeps the user's global ones (git-lfs).
- An ssh can stay for ever without a word: its connection was gone (the socket only bound), and neither
  `ConnectTimeout` nor `ServerAliveInterval` ended it. Seen once in about 100, not brought back on purpose; the
  others ended by themselves within 45 s. So every wait for a box needs an end of its own.
- "It isn't on the box" doesn't mean "it never was": a finished command is deleted there. Before anything is sent
  again, the box must have a mark for what is over (`keep/src/held.rs`).
- Stopping by a process number hours later can hit another program. `link::end_script` looks whether the parent
  still is the holder of that answer.
- A program in the place of `ssh` must end the real one with it (on Windows a job object), or it stays behind and
  goes on carrying the answer. It looked like our fault twice.
- A health check that asks `codex login status` calls codex once more: fakes that count calls must
  answer `login` first.

## Ports of boxes (2026-12-26, `crates/daemon/src/ports.rs`, `proxy.rs`)

- Next.js (server actions) and Rails (forms) take `X-Forwarded-Host` for the host and refuse a
  request whose `Origin` differs (from their sources, not tried). So the proxy leaves that header
  out when it rewrites `Origin`.
- Browsers resolve `*.localhost` by themselves; Windows does not, nor an old curl (7.75). Test with
  `curl --connect-to ::127.0.0.1:1355 http://shop.localhost:1355/`.
- ssh's local port accepts even when nothing listens on the box, then hangs up without a word. A
  connection that ends with no answer is that, not an empty page.
- `/etc/hosts` on many boxes has `localhost` as 127.0.0.1 only: `-L …:localhost:…` misses a server on ::1.
- WSL with `networkingMode=mirrored`: a port taken on Windows can't be bound on `::1` in WSL. A
  forward on the same number can so keep a `::1` server from restarting until the forward closes.
- Whether a port is taken can be asked by binding it: Windows refuses (10048) also what listens in a mirrored WSL,
  on both loopback addresses, though `netstat` doesn't list it. A connection every 3 s is worse than it looks:
  sshd (9.8 and later, `PerSourcePenalties`) shuts out an address that comes without a login, and at `localhost`
  that is everybody, our own chats too.
- For a sleep without sleeping: freeze your own daemon (`NtSuspendProcess`) for 15 seconds.

## Carrying folders and holding commands (from the review, all reproduced)

- `git -c filter.a=b.clean=` splits at the first `=`. Give overrides with `GIT_CONFIG_COUNT` and
  `GIT_CONFIG_KEY_n`. Newer git also has hooks in the config (`hook.<name>`), which
  `core.hooksPath` does not turn off.
- `git add -A` looks into nested repositories with their config, filters too. `ls-files` into
  `update-index --stdin` doesn't.
- Asking a repository for a commit it lacks can fetch it, with a command from its config:
  `GIT_NO_LAZY_FETCH=1`, `GIT_ALLOW_PROTOCOL=file`.
- `read-tree -u` writes over ignored files without a word in newer git (2.56 does, 2.31 refuses).
- A file that is ignored by now looks deleted to the other end. The snapshot keeps every file of the
  last one that is still on disk.
- Windows doesn't know the executable bit or links. The snapshot starts from the last one, so they
  survive.
- Entries put into an index by content have no file times: `update-index --refresh` before
  `read-tree -m -u`, or git says "not uptodate".
- Set up the log and the socket before starting the command. After it, a full disk leaves a command
  nobody can reach.
- Never write to a command's stdin while holding a lock that a hang-up needs.
- `read-tree -m -u` can fail after it changed half of the files (a git-lfs file whose content isn't there, a
  file in use), and git doesn't put them back. Make them elsewhere first, and keep copies as bytes, not
  through git: the filter that failed would fail again.
- git also only warns about a file that it couldn't delete, and goes on. Look afterwards.
- `read-tree -m -u` compares all files first and then writes them: a save in between is lost, and so is one that
  a restore from copies writes over. For files of a user: move the old one aside, compare it there, and give
  the new one its name with a hard link, which fails if something is there (`put.rs`, `undo.rs`).
- `checkout-index --prefix` reads `.gitattributes` from the folder, `read-tree -u` from the index. To see what
  git will write, run `read-tree -u` with `GIT_WORK_TREE` on an empty folder.
- `git status` writes the index anew when only times changed. To see if somebody staged something, compare
  `ls-files -s`, never the bytes.
- A branch on the new commit over the old files shows that commit as taken back. Whoever puts files back puts
  the branch back too, or says that it couldn't.
- `ls-files -m -d -o` names new files first. For a file that is a folder by now, `update-index --replace` then
  drops `x` for `x/in` and fails at `x` ("is a directory"). Sort the names.
- `File::try_lock` with `File::create` empties the file of whoever has the lock. Open it without truncating.
- `git read-tree <tree>` makes a new index: `assume-unchanged` and `skip-worktree` are gone, and with them
  what hid the user's own edits. `update-index --index-info` does the same to single files.
- What is staged can be nowhere else (`MM` with the file on disk as in the last commit). A snapshot has it as
  its second parent, as in `git stash`.
- `git lfs clean` takes content on stdin, stores it and prints its SHA-256: that checks a large file from a box.

## Motion and colours (2026-12-26, gpui 0.3.0, Windows)
- GPUI 0.3 has no way to add a shader; its pipelines are fixed. Effects are computed per frame in
  `ui/fx/` and drawn as tinted sprites: `paint_svg` with bytes of our own is one quad from the
  atlas, may lie between pixels, and a blurred light is a sprite too. A comb with 20 bees is about
  900 sprites, 0.5 to 0.9 ms a frame (release). `MELLIFER_FX_STATS=1` prints it each second.
- `HighlightStyle.color` is blended over the text's own colour, so a see-through white stays white.
  Use an opaque mix.
- `with_animation` keeps its state while its id is drawn in every frame. Leave a tab and come back,
  and it plays again; `app/motion.rs` resets what counts as new when the tab changes.
- What keeps moving is not drawn where it stands. The element leaves its place behind while the
  (cached) `MainView` paints, and `fx::Layer` over the window draws it and alone asks for frames.
  Give an effect a timer of its own and the whole window is built again for each frame.
- So the layer lies over everything in `MainView`. What covers a moving thing calls `fx::cover()`
  (`float()` does it); while an overlay is open the effects are painted in place and stand still.
- A chat's status says "ended" a moment before the feed says how. Until then the last state stays,
  0.9 s at most, or a stopped chat celebrates first.
- `--demo` doesn't read the settings. To try themes, Reduce motion or strengths, use a home of your
  own with an `app-settings.json`.
- A **release** build shows real notifications, also from a test home, and registers its own
  `notify.png` as Mellifer's picture in the user's registry. Put `"notifications": false` in the
  test home's `app-settings.json`. The first notification also held the window for about 1 s here.
- Colours go through `c`, `ca` or `hsla`, never `rgb`: the constants in `color` are roles, and those
  functions turn them into the user's theme. `raw` is for a terminal's own colours and swatches.
- A debug build opens a console, so `MainWindowHandle` is the console. Find the window by title.

### Blur (gpui 0.3.0)
- GPUI can't blur: no backdrop, no filter, no drawing into a picture. But `Application::with_platform`
  takes any `Platform`, and its window gets each finished `Scene`, whose lists are public. `ui/glass`
  is such a platform around the real one. It changes the scene of a frame that has a `glass::fade` or
  `glass::pane` in it, and leaves all others alone. No fork, no `unsafe`.
- **On a new GPUI version**, compare `glass/forward.rs` with the traits `Platform` and
  `PlatformWindow`: it passes on every call. One with a default body that is missing there compiles,
  and silently does nothing. `attach_native_view` is left out (it is `unsafe`).
- Text is not drawn many times. The pixels of a glyph are seen as they go into the atlas; each is
  blurred once per strength (a true gaussian) and goes in as a tile of its own. A soft letter is one
  or two sprites. Pictures the same. Boxes, borders and underlines become `Shadow`s, which GPUI
  blurs in the shader, in slices down a fade. Cost: about 0.25 ms a frame, and about 1.5 MB.
- Blurring many new letters at once took 3 ms. Now 0.4 ms of a frame go into it: first what is in
  sight, then the letters above the fade before they get there. What is late shows the nearest
  strength, and the same scene is presented again (`require_presentation`), without a layout.
- The feed goes on under the message box, so its end padding is the box's height and part of the
  haze. The view below the box is cached: when the box grows, the feed must be told.
- Following the end must not guess who scrolled from the offset alone: a far scroll up finds messages
  that were only a guess, which looks like growth below. The list's scroll handler says it was the
  user (`Feed::moved`).
- The marks in the feed are painted by `fx::Layer`, after the fade. They are painted between two marks
  (`glass::softly`) to get soft too. Bent lines (`PaintedPath`) are closed to us and go out instead.
- An opaque ground that ends where the glass ends must not get a soft edge: what is behind shines
  through as pale light. Glass of other panes cuts such a ground in parts, so ask its own bounds.
  Whatever a pane leaves for the layer ends with that pane (`Board::haze`, with a test).
- A quad with round corners arrives as up to five quads with the same bounds and different masks.
  Put them together before blurring, or each part fades at its own edges.
- Quads may share the order of a quad below them, and shadows of an order are drawn before its quads.
  What stands for a place in the order must therefore be a sprite: nothing painted later over a
  sprite shares its order. And the ground under blurred boxes must become a shadow too.
- `fx::Layer` paints last, but its light belongs under the message box. Shapes named `under/...` get
  the order of the mark that `fx::stage` leaves, so the box, its text and menus lie over them.
- Wide faint light shows bands on black. The shapes in `fx/light.rs` have about 2% noise in them, and
  a wide one is drawn at most four times its size, or the noise shows as blotches.
- On a light theme the accent is dark, for words; light in that colour looks like smoke
  (`shine_in`).

## Phone pages (2026-12-26, `crates/daemon/src/phone.rs`, Edge only)
- Live text without scripts: keep the response open and send more HTML. What was sent can't be
  taken back, so a piece that is replaced is hidden by a later `<style nonce>`. What stays at the
  bottom of the screen comes first in the page and is placed with CSS `order`.
- `Referrer-Policy: no-referrer` makes browsers send `Origin: null` with a form. `same-origin` keeps
  the check of Origin possible.
- A cookie belongs to the address, not the port: a dev server on the same address gets it too. So
  ports of boxes must stay on 127.0.0.1, never on the address phones use.
- `*{box-sizing}` leaves out `::before` and `::after`.
- 100.64.0.0/10 is not only Tailscale's; phone providers use it too. The adapter has to be named
  Tailscale, or have an address in `fd7a:115c:a1e0::/48` as well.
- Not verified: an app on an iPhone's home screen is said to have its own cookies. So the code can
  be typed too, and pairing once more there should be expected.
- A port is part of what phones know. A service that comes back and finds it taken must wait, not
  take the next one: phones would send their cookie to whatever answers on the old one.
- Tests that listen need ports of their own. Two runs side by side took each other's (401 from the
  wrong server).
- Scans that look ahead for an end (`find` for each backtick or bracket) are quadratic on text that
  has only beginnings: 80 KB took 16 s. Remember that there is none. Read agent text on a blocking
  thread; dropping its handle is enough to stop waiting for it.
- The private address of a computer says nothing about which network it is in. The router's address
  with its hardware address does (`ResolveIpNetEntry2`; `/proc/net/arp`).
- On Windows a virtual switch also calls itself Ethernet (type 6). `HardwareInterface` in
  `GetIfEntry2` tells real ones; asking for a router leaves out a hotspot of this computer.
- Ids of chats are used again after a delete. A form that may be hours old carries `created_at`.
- Phone size in headless Edge: `Emulation.setDeviceMetricsOverride` on its debugging port, which
  also clicks and types in a page that has no scripts.

## Messages to the phone (2026-12-27, `crates/daemon/src/reach.rs`, fakes only)

Telegram, from its documentation, not tried:
- The bot's key is part of every address. An error of `reqwest` shows the address, so none is ever shown.
- `getUpdates` answers 409 while another program reads the same bot, or one that was just broken off. Only the
  third in a row says anything. A bot with a webhook can't be read at all.
- Numbers of updates start anywhere after a week without one. Remembering "read up to" for longer loses messages.
- Text goes with `entities`, not `parse_mode`: agents' text is not markup. Their offsets are UTF-16 units.
- `callback_data` takes 64 bytes and whoever has the bot's key can make buttons. So it is a random word that is
  looked up here with the number of the message it was sent with.
- With the key alone nobody can write as the user: updates carry the sender, and the bot can't forge them.

ntfy: a message over 4096 bytes becomes a file. A repeat with the same `sequence_id` replaces the first.
`ntfy://host/topic` opens the app on Android only; on an iPhone the topic has to be typed. A server of one's own
needs `upstream-base-url: https://ntfy.sh` to reach iPhones quickly.

What the tests found:
- After a broken connection nobody knows whether a message arrived. It is sent again and says so. Before it is
  sent it is marked in the database, so a service that is ended in the middle knows it, too.
- A `watch` receiver that was never marked as seen wakes at once: the first 429 was not waited for.
- An acting service must not hear an update twice: it is marked before it is carried out. If it ended in between,
  the user is asked to look.
- A settings page that waits for something on the phone has to draw itself again with a timer. Asking the service
  only while drawing asks once.
- `runner-acp` writes hidden signs as `\u{202e}`, which looks like text. A command with that gets no yes from away.
- What a yes gives is one text: command, folder, rights, files and where they go, reasons (`reach::offer`, `whole`).
  Rights were shown beside it, cut at 300 signs, and "Allow once" was still there. Never show a part apart from it:
  only what is in `whole` is compared when the answer arrives.

Home screen: a page over plain http can't be installed as an app on Android, only kept as a bookmark; that needs a
certificate. On an iPhone "Add to Home Screen" is said to open it like an app all the same. Not tried on either.

### A real try, about ten minutes, with the user's own accounts

Telegram:
1. Settings › When you're away › Telegram › Set up. In Telegram, `@BotFather`: `/newbot`, a name, a name that ends
   in `bot`. Paste the key, Continue.
2. Scan the code with the phone, tap Start. "Paired with your computer" arrives. Press "Send a test".
3. Ask an agent something, leave mouse and keyboard alone for two minutes: "… is done". Reply to it. The chat goes on.
4. An agent that asks (Claude or Codex in the mode that asks): "Show it", then "Allow once". Look that the button is
   gone and the command ran once. Once more with "No".
5. Write `what needs me`, `chats`, and `stop` as a reply while one works.
6. Pull the network cable, let an answer end, put it back: one message. Restart Mellifer while one waits.
7. From a second account write `/start` to the bot: nothing happens. Add the bot to a group and write there: nothing.
8. Cut it off. Write to the bot: nothing. `/revoke` or `/deletebot` at BotFather.

ntfy: install the app, Set up, Turn on, subscribe to the topic (Android: scan), "Send a test", then 3. With
Settings › Phone on through Tailscale, a tap on the notification opens the chat; answer a question there.

## Repairing merged work (2026-12-26, fakes only)

- The daemon does the merge, not the agent. A conflict is committed as git left it (markers in,
  `diff3` style), the repair run starts from that commit and only edits files. Then the daemon makes
  the final commit from the repaired tree, with HEAD and the task branches as parents. So any agent
  can do it, no task can drop out of the history, and markers are never pushed.
- A deleted-or-changed conflict has no markers: git's list of unmerged paths is the only trace, so
  those files are named in the prompt.
- Markers are searched in the result, but files that had them before (docs about git) don't count.
- One repair by itself, one more for each Try again. What someone changed in the repair's folder by
  hand is looked at first, and used without paying for a run if it is good.
- Don't remove a finished worktree with `git worktree remove`: it runs `git status` inside, and an
  edit saved between that look and the delete is lost. `worktree::remove_finished` moves the folder
  aside, looks once more, then deletes. Commit edits with `commit_edits`: an emptied folder
  committed as it is would delete the task's work.
- `git add -A` exits 0 when it can't open a folder (no permission, path too long): only a warning
  says that its files were left out. `commit_all` makes that an error.
- `git add -A` fails on a repository without commits inside the worktree (an agent ran `git init`).
  The agent's part is over then: `runs.unsaved` is set before we commit, so that whatever happens
  only the commit or fetch is repeated.
- A task is title and prompt (`same_task`), not the title alone: a plan can name two tasks alike.
- A test that starts a run on Windows can't stop it with Ctrl-C: the helper that sends it is the
  running binary, and a test binary isn't one. Let the fake end by itself.
- The goal branch is built again for every retry and repair, so commits by others on it need care
  (`daemon/src/own.rs`). After bringing them along, remember the copies too: otherwise the next
  rebuild takes them for ours and drops them. Deleting a branch deletes its reflog, so a ref under
  `refs/mellifer/` keeps the commits until the goal is done.
- A goal is marked failed a moment before its merge returns. "Try again" in that moment was turned
  away by `merging` and lost its extra repair, so `merging` now remembers it.
- That wasn't all: between "running again" and the look of `resume_goal` itself, the ending merge can look and
  start a merge that knows of no retry. The goal failed again at once, with the same reason. So the wish is kept with
  the goal first (`Repair::allowed`), and whoever starts the merge finds it.
- Tests of goals wait for a goal that stands still, not for a total time: with the disk busy (three builds in WSL) one
  `fsync` took 160 s, and SQLite and git wait for theirs. `TMPDIR=/dev/shm/…` runs `goals.rs` in 6 s then.
- `merging` must be cleared before looking at the goal again: a fast repair run can end before the
  merge that queued it has returned, and its own call is then turned away.

## Uncommitted work when a goal starts (2026-12-26)

- The lead reads the main checkout, uncommitted edits included, but workers branch from HEAD. So
  `create_goal` looks first, says so in the chat and lists the paths in the lead's prompt.
- `git status` is not read-only by default: it rewrites the index to save refreshed stat data.
  `GIT_OPTIONAL_LOCKS=0` stops that. `--untracked-files=all` is needed too: the user's
  `status.showUntrackedFiles` applies even to `--porcelain`.
- `--porcelain=v1 -z` prints a rename as `XY new\0old\0` (new name first, no `->`), and the
  `R`/`C` can be in either column.
- The check runs before the store is locked, in `block_in_place` (which panics on a single-threaded
  runtime, hence the flavor check), with 5 s in total. If git fails or is too slow, the goal starts
  without the warning.
- File names are untrusted text: `plan::clean_path` before showing one to a person or a model.
- git 2.56 starts `git maintenance` in the background after a commit. A test that compares `.git`
  before and after should set `maintenance.auto=false` (one failed once under load, likely for this).

## Proof sandbox on Linux (2026-12-26, bubblewrap on Arch in WSL)

- A read-only mount doesn't protect sockets: one can still connect to them, and D-Bus, docker or
  WSL's bridge to Windows would run anything outside. So /run, /tmp and WSL's folders are emptied.
- `--dev /dev` brings the controlling terminal along as /dev/tty: a test could type into the shell
  the service was started from. It is covered with an empty file. `--new-session` would do it too,
  but takes the sandbox out of the process group we stop on a timeout.
- `/dev/null` can't be opened through a bind mount, and git gives up on a config it can't open.
  Hide files with a real empty file.
- `--die-with-parent` goes by the thread that started it, and tokio's threads come and go. Not used.

## Settings (2026-12-26, `crates/app/src/prefs.rs`, Windows)
- A setting is one `Def` in `prefs.rs`. Its row, "Reset", the search and the file come from that. The
  file holds only what differs from the default, and keeps keys it doesn't know for a newer app.
- `ui`'s `px` follows the zoom. `ts`, `cs`, `rd` and `dn` also follow the user's text size, code size,
  corners and density. Use them, and `sans()`/`mono()`, in new screens.
- Greys go through a table for each theme (`Palette::new`), and text greys are moved until they
  have a contrast of 4.5. A new hard-coded colour works in light themes only if it goes through `c`.
- gpui-component has its own light and dark colours: `Theme::change` must follow the theme, or
  text boxes and menus stay dark on light.
- Git for Windows' `GIT_CONFIG_*` hardening doesn't reach WSL by itself: name the variables in
  `WSLENV`.

## Coming back and notifications (2026-12-26, Windows)
- `Window::is_window_active` stays true for a window that was hidden, or is behind another program's.
  Ask `shell::in_front` when it matters whether the user can see it.
- `cx.observe_keystrokes` on a `Context<T>` hands its closure the `T`. Updating the entity again in
  there panics on every key press.
- `set_read_timeout` on one end of a Unix socket doesn't reach its `try_clone` on Windows. So
  `Client::connect`'s 60 s limit has no effect there; `Client::wait_at_most` sets the end that reads.
- A freshly stopped app can still hold its single-instance name: one started right after it exits
  without a word.
- An app without an installer can notify once `HKCU\Software\Classes\AppUserModelId\<id>` has a
  `DisplayName`. The click handler lives as long as the `ToastNotification` object: keep it.
- GPUI's `line_clamp(1)` cuts without "…"; use `truncate`.

## Search, prompts, commands and schedules (2026-12-26, Windows, fakes only)

- `gpui::list` draws its rows while its state is borrowed. Asking the list for its bounds or offset, or
  scrolling it, from a `canvas` inside a row panics ("RefCell already mutably borrowed"). Scroll
  before the list is built (`feed.rs`, `jump_first`).
- A fake agent on Windows must be an `.exe` (`daemon/tests/fake/mod.rs`): a `.cmd` of our own is
  refused like any other.
- claude's `--fork-session` only continues from the end, and Codex's `thread/fork` has no documented way
  to an earlier message. So a branch is a new agent session that gets the conversation as text.
- `npm run test` also runs `pretest` and `posttest`, and a make target its prerequisites. To see whether
  a command changed since the user agreed, hash all of `scripts` or the whole makefile, not one line.
  A new `GNUmakefile`, `compose.yaml`, override file or `.npmrc` changes it as well (`core/src/found.rs`).
- A schedule is read, changed and written back under `Inner::schedules`, taken before `chats` and the store.
- Shells don't say when a command ended. The prompt it was typed at coming back is good enough.
- A test terminal runs the user's own shell profile, which may touch their ssh agent. Set
  `{"terminal_shell":"cmd"}` in the test home's `app-settings.json` first.

## Files on boxes (2026-12-26, `crates/keep/src/files.rs`, `crates/daemon/src/box_files.rs`)

- A path from a box is opened folder by folder without following links blindly: a check first and an
  open afterwards leaves an agent time to swap in a link.
- A save goes to a temporary file and gets its name last. A file with a second name (hard link) is
  written in place, or the two would part.
- After a cut, the first save may still finish while the second try looks. If the file holds what was to
  be written, it is saved, not "changed by somebody else".
- Windows' ssh has no shared connection, so each look costs one. The box waits up to 20 s for another
  version before it answers; asking every second would open a connection every second.
- Input close to 2 MB (OpenSSH's channel window) sometimes stood still for 5 to 50 s in about one of 15
  runs from Windows to WSL, with plain `ssh.exe` too. 1 MB and less never did. Nothing is lost.
- `Path::file_name` and `PathBuf` are fine for `box://` names on Windows, `canonicalize` is not: the
  file isn't here.

## Security review of the service and the tunnels (2026-12-26, Windows)

- **Every read from a box, an agent or a test has a limit.** The service runs all agents, so one that never
  stops talking would take the others with it. Use `boxes::run`, `link::finish` and `runner_acp::wire::Lines`,
  not `wait_with_output`, `lines()` or `read_to_string`.
- `ForwardAgent yes` in the user's ssh config also held for the service's own connections: whatever runs on
  the box could then sign in elsewhere with the user's keys. `ssh_options` says no, and an option on the command
  line wins over the config (`ssh -G` shows it). Terminals the user opens keep their setting; a chat that
  pushes from a box needs a key or a sign-in there.

## Speed (2026-12-26, Windows, `crates/bench`; numbers in `docs/SPEED.md`)

- **Asking Windows for a font that doesn't exist takes 0.6 s.** `gpui_component::init` does that when the mono
  font is the default one, to find out whether it is there. So `components` in `main.rs` sets our fonts first.
- **`panic = "abort"` is not for the service.** tokio catches a panic for one task; with abort a bad run would
  take every other agent with it. Only `keep` has it.
- Draw a feed with `gpui::list` (`app/src/feed.rs`), never as children of a scrolling `div`: 5,000 items cost
  half a second a frame. Keep each `TextViewState`; making one parses the text again.
- `TextViewState::set_text` parses only the last block when the new text begins with the old one. `prepare` put
  a line end after the last line, so it never did. A test in `markdown.rs` keeps that so.
- **The window is drawn in parts** (`app/src/parts.rs`): each pane, its message box, its tabs, the bar, the
  sidebar and so on are cached views beside each other. `cx.notify()` in `MainView` still draws all of them;
  what happens many times a second says which: `redraw`. State of one pane belongs in `Slot` and `swap`.
- GPUI draws every view inside a cached view it draws again, whether it has news or not. So parts are never
  inside each other. `window.refresh()` draws all of them; `window.request_animation_frame()` only the one it
  is called in. One `refresh` after each word made a third of the frames full ones.
- A cached view needs a size that doesn't come from what is in it. The message box is measured when it is drawn
  and gets its new height one frame later, standing on its lower edge.
- `TextView` draws itself every 33 ms while words light up, and nothing can move that beat. Panes that once got
  in step stay in step, so what counts is the cost of a frame with all panes in it.
- A long answer is cut into pieces (`app/src/pieces.rs`): only those on screen are laid out, only the last is
  parsed. A piece that still grows must not use the height it had, or each word costs a second frame.
- With three or more answers at once the feed stays at its end without gliding. It goes there before it is laid
  out; after it, that is again a second frame.
- The test of the parts needs gpui's `test-support`, a dev-dependency of the app only.
- Wake the window (`Bell` in `live.rs`), don't poll for news. Publish only what changed, or an idle window draws
  each second.
- `SUM` over all events each second is what made the service busy. The two indexes for it hold only the rows
  with a cost; `EXPLAIN QUERY PLAN` in a test of `store` checks that they are used.
- A 16 ms timer on Windows fires after up to 31 ms. A terminal was drawn 33 times a second and a typed key came
  back late, until its reader rang a bell instead (`NEWS` in `app/src/term.rs`). A fairer lock changed nothing.
- `frames 3` before `term-wait` made every terminal look like 5.7 MB/s: nobody looked for the last line before
  3 s were over. A result that is the same in every run deserves a look at the clock.
- After a jump to the end of a list, what is there gets its real height some frames later. `Feed::go_to_end`
  holds the end for a moment; only for a click, or it would fight the wheel.
- Compare builds in turns and in both orders, and write down the load. Link-time optimisation looked 40 % faster
  until it showed that it always had the quieter machine.
- Six panes made by splitting the last one again and again are 40 px wide at the end, and measure nothing real:
  every letter is a line. Measure an even grid.
- An idle window costs about 0.5-1 % of one core: gpui's vsync thread on Windows (`begin_vsync_thread`) marks
  every window for painting at each refresh of the screen, also hidden ones, and has no setting for it. Without
  changing gpui that stays.
- **Real chats are not like the benchmark's.** In a real database nine tenths of the bytes were tool results, up
  to 0.8 MB each: a picture an agent reads is in its event twice, as base64. `chats::feed` empties them.
- Never look through `json` of all events: `LIKE` or `json_extract` over a big project held the store for
  seconds, and every chat waited. Use a partial index (`LOOKED_FOR` in `store`), with the same words in the
  query. Claude's lines have no fixed order of keys, so don't match how a line begins.
- Without statistics SQLite may prefer the primary key to a partial index. Hence `INDEXED BY` in `LAST_INIT`,
  and the plans in a test.
- `json_extract` fails on a line that is no JSON, and those are stored too. Put it in `CASE WHEN json_valid`;
  `AND` promises no order.

## Reading changes (2026-12-26, `crates/keep/src/look.rs`, `crates/daemon/src/review.rs`)

- With `-w`, git 2.56 doesn't name a file where only spaces changed, not even with `--raw`; 2.31
  does. The names are asked without `-w`.
- `-U3` turns the patch on, also next to `--raw` alone.
- On Windows most of the time goes to starting git and to writing one object per changed file (200
  files: 0.75 s; on Linux 0.1 s). Four `update-index` at once were hardly faster.
- A chat's number is given again after it is deleted, so its comments must go with it.
- `core.fsmonitor=false` is only a switch since git 2.36. Before, it is a program named `false`, and
  git starts it twice in each call: 40 ms on Windows. An empty value works everywhere.
- A hunk that looks the same can be another one: undo it, do it somewhere else, and an id made of its
  text says "seen". An id needs the line and the tree it is a line of. In another tree the line is
  followed through the diff of both trees, and only if its text is there once: with two such places
  git's diff picks one, and it can be the wrong one.
- Git says nothing about files marked `assume-unchanged` or `skip-worktree`, about edits inside a
  submodule (with the safe settings) and about a new repository in the folder. `git rm --cached` looks
  like a deletion. All of it is looked for in `crates/keep/src/aside.rs`.
- What is laid over the diff (steps, claims, comments) has its own half of the version. The number of
  the last event is no version: a working agent would send the whole review again each second.
- Most lines are not unique. A comment on `}` is only moved when there is one place for it, or it
  is still where it was.
- What goes to another company needs other rules than what is flagged on screen. `core/review/flags.rs`
  must be quiet; `redact.rs` and `private.rs` hide too much on purpose. Don't share rules between them.
- A password has no shape: `MAIL_KEY=abcdefghijkl` has no digit, `-pabc` no name. Go by the name and the
  place, and leave files for secrets out as a whole.
- A line can be secret because of one far above it (`kind: Secret`, a CSV header, `INSERT INTO`), which
  the diff doesn't show. Rules for that need the whole file, of both sides.
- Rules that look at every word of a line take minutes on a minified file. Read long lines in pieces
  that overlap.
- Claude's results say which files a command changed (`bashEditDiff`: `changedFiles`, `moreFiles`), but
  not always, and never for a command that was stopped. Codex doesn't say it at all.

## The Changes screen (2026-12-26, `crates/app/src/pages/changes`, gpui 0.3.0)

- `ListState::splice` puts in rows of height 0 until they are drawn, and `reset` forgets every
  height. For a long list use `reset_with_uniform_height`, and splice only the rows that differ.
- When the rows at the top are spliced away, the list jumps to where the splice began. Find the
  same line in the new rows first and scroll there (`rows::same_place`).
- The code font has ligatures: `<=` was drawn as one sign, `->` as an arrow. In a diff that hides
  what changed: `FontFeatures::disable_ligatures()`.
- After an undo, ask again at once. Waiting until the files are noticed left the part on screen for
  two seconds.

## Agents that speak the Agent Client Protocol (2026-12-26, `crates/runner-acp`, stand-ins only)

- Read from the specification and the agents' own pages, never tried against a real one.
- Version 1 ends an answer with the response to `session/prompt`; in version 2 that response only
  says "received", and `state_update` `idle` ends it. An `idle` from before the prompt is no end.
- `session/load` tells the whole history again before it answers, `session/resume` doesn't. What
  comes before the prompt is never stored.
- After `session/cancel` every open question has to be answered with `cancelled`, or the agent waits.
- An agent's own word for a tool isn't proof: one can say "read" and carry a command. A question
  with a command is a command, whatever its kind says.
- `~`, `..`, a name that starts with a dot, `a:b` and links are never "inside the project" for the
  yes that "can edit" gives. On Windows check the real path too: `GIT~1` is `.git`.
- When the service is killed, its `box-link` sees the end of its stdin and used to pass it on: an
  agent that waits for an answer took that for the end. The mode `talk` ends input only with the
  byte 4. **codex on a box still uses `run`**, so a hard kill of the service probably ends its answer.
- "This is not a package from Mellifer" when a chat is moved: the box's helper is an older build than
  the service. And `mellifer_moved` also tells of moves that failed: read its text.
- `~/.mellifer/empty` on a box is a file of the review code, not a free name.
- The daemon's `goals` tests run into their time limits when all 22 run beside other builds:
  `--test-threads=4` before believing a failure.

## Undo, commits and checks of tests (2026-12-26, `crates/keep/src/{snap,undo,commit,prove}.rs`, fakes only)

- **A copy of git's index must keep the original's time.** git compares files by size and second,
  and looks into one only if it is as young as the index. With a younger copy, an edit of the same
  size in the second of the last commit is not seen. Windows copies the time along, Linux doesn't,
  so only Linux showed it. `carry.rs` had the same bug: that edit would not have moved to the box.
- Writing the user's files: never over one. The old file is moved aside, looked at again there,
  and the new one gets its name with a hard link, which fails if anything is there. That finds an
  edit saved in any moment before, and a crash leaves either name with its whole content.
- Paths are walked folder by folder without following links (`mellifer_sys::spot`). On Windows a
  folder opened without `FILE_SHARE_DELETE` can't be moved or replaced while it is held.
- Undo works on bytes and line numbers. The text a screen shows has lost line ends and odd bytes.
  Where git stores a file differently (UTF-16, a filter), its lines aren't those on the disk: then
  only the whole file can be taken back, through `git checkout-index` into a folder of ours.
- `git commit` runs hooks and settings that an agent could have written. `commit::runs` notes what
  would run; if that differs from before the first message, nothing runs until the user agrees.
- The index after a commit of some lines looks as if the rest had been taken back, unless the
  committed version is put into the user's own index too. A note in git's folder settles that
  after a crash.
- Python takes a source file of the same second and size as unchanged, and runs the old `.pyc`.
  Between the two runs of a check there are two seconds.
- A link in `node_modules` to the user's folder (npm workspaces) would show the tests the change
  after all. In the copy it leads into the copy.
- Closing stdin tells the helper on a box to stop. Killing `ssh` doesn't do it when that is a
  wrapper: its child keeps the pipe open.
- A snapshot counts only if it was ready before the agent started; a later one has the agent's
  changes in it. A message waits 2 seconds for it (4 on a box) and then goes out. After two late
  ones in a row that folder isn't tried for 5 minutes. The review then says that it can't tell.
- A message without a snapshot also marks the commit scripts as unknown. Otherwise the next one
  would note a script that the agent left meanwhile as if it had always been there.
- A stop during the snapshot must not end the turn before the agent starts: the chat would have no
  agent session, and the next message would carry the whole conversation as text.
- Tests that need a snapshot call `Daemon::wait_for_snapshots`; on a busy machine git takes seconds.
- **No refs of ours in the user's repository.** `push --mirror`, `clone --mirror` and `bundle --all` take
  every ref along, `refs/worktree/*` too, and with it files that were never committed. Our objects are
  in a store of our own with the user's as its alternate, never the other way round.
- `hash-object -w` writes nothing when an alternate has the object. What the user's repository is to
  keep must be written without ours as an alternate, or it breaks once we clear up.
- What a commit runs belongs to the repository (git's common folder), not to the folder that was
  opened: a subfolder or a worktree has the same hooks.
- On Windows and macOS `a.txt` and `A.txt` are one file. Ask for the spelling on the disk before one of
  them is taken as "new" and deleted.
- What a box sends is not trusted: `git config <key> <value>` takes a value with `-` in front for an
  option, and a stream has no end by itself. `Packed::read` refuses the first, `keep/src/room.rs` stops
  the second. A small package can also unpack to a full disk, so sizes are added up before files go out.
- **`claude -p` never asks whether a folder is trusted.** The project's hooks run, and with
  `enableAllProjectMcpServers` in the same settings its servers too, before the first word (2.1.358, tried on
  Windows). `--setting-sources=user` stops both, but drops the user's own project settings. So such files must
  not come from a box unseen: `keep/src/starts.rs`.
- **codex must not mark a folder as trusted for good.** `thread/start` with a `cwd` and `workspace-write` or
  `danger-full-access` writes `trust_level = "trusted"` for that folder into the user's config, and from then on every
  codex starts the servers of the project's `.codex/config.toml`. So Mellifer sends no `cwd` there: codex works in
  the folder it was started in. `thread/resume` needs the `cwd` (else it goes on in the old folder) and, like
  `thread/fork`, writes nothing. An untrusted project's config, hooks and servers stay off with `workspace-write` and
  `read-only`; skills load. All tried with 0.179 on Windows and a `CODEX_HOME` of its own. With an empty one nothing
  shows: without `[windows] sandbox` it only reads there.
  **A folder can be trusted already**, by the user or by an older Mellifer, so `gate.rs` asks about `.codex` for
  codex as well. From the source of 0.179: trust is noted for the main checkout and so holds for all its worktrees;
  hooks also need codex's own yes to each one, servers don't. In a worktree the hooks come from the main checkout's
  `.codex`, so the gate looks there too.
- **git-lfs puts its hooks into `core.hooksPath`, also while it only reads a file.** On Windows it takes
  `/dev/null` for a folder in the project and makes `dev/null/pre-push` there. Use
  `mellifer_sys::NO_HOOKS`.
- After a crash in the middle of an undo, the user may have run `git reset --hard`. The files then look as if
  the undo had placed them. What tells: git's index, `HEAD`, its log and `ORIG_HEAD`, noted before the undo
  begins, and files that are in their place while ours for those places still wait. One such file is no sign:
  a kill can come between its new name and the end of its old one, and on Windows it often does.
- A folder of ours in the project has a `.gitignore` with `*` from its first moment, which also covers itself.
- "Run it anyway" is an answer about what was shown. It carries a sum over those scripts, not a yes.
- A test program counts a test as failed that broke on a missing file. If new files are missing in the run
  without the change, only an output that compares something is a proof.
- Tests that can't start fail as well. Only an output that tells of a failed test shows that the
  tests noticed something; without it the check says that it doesn't know.
- `git diff-tree --raw -w` names a file with only space changes in 2.31, and no longer in 2.56.
- Another question can appear under the pointer or the key that was meant for the one before. The app takes
  an answer only after the question has been on screen for 0.6 seconds (`app/src/asks.rs`).
- What an agent can do is only known after it ran once. Until then its models and plan mode are not shown
  as missing, and a menu for a box nobody asked yet always has "More agents…".

- PowerShell draws its line where it was before if a key arrives within about 10 to 30 ms after a
  resize and a line above wraps differently now. Seen in the raw ConPTY output (PowerShell 7.6,
  Windows 26300 and GitHub's Windows 2025), so it isn't our drawing. A test that types right after
  a resize needs a short prompt; otherwise the length of the temp folder decides if it passes.

- **`core.autocrlf=true` is the default of Git for Windows**, and a PC where it is off hides bugs. A new
  file with CRLF is stored with LF unless the index knows it already, so the state of a folder is noted
  with what just came in mind. `GIT_CONFIG_GLOBAL` only works since git 2.32: with an older one, a test
  that sets it tests nothing. GitHub's Windows runner has the default (2026-12-27).
- On a Mac, a port that was just closed can still be taken or accept a connection for a moment, which the
  system then resets. `lsof` right after found nobody listening (GitHub, 2026-12-27), so no agent keeps
  it. Probably a program between fork and exec, which has every open file; the child itself was never
  seen. So: try a port again for a moment before calling it taken.

## Pull requests from a chat (2026-12-27, `crates/daemon/src/ship.rs`, fakes only)

- **`gh pr merge --auto` merges at once** when nothing has to pass: it only waits if GitHub says `BLOCKED` or
  `BEHIND`. "Merge when checks pass" is therefore the GraphQL mutation `enablePullRequestAutoMerge` with
  `expectedHeadOid`, and it isn't offered when the pull request could be merged now.
- `gh` started inside a repository runs git there, with settings an agent can write. It runs in Mellifer's own
  folder and gets `--repo=host/owner/name`.
- One GraphQL question brings checks, reviews, comments and what may be merged, for 1 of the 5,000 points an
  account has each hour. `rateLimit` in the same answer says what is left.
- A pull request of a fork is `--head=owner:branch`, and `pullRequests(headRefName:)` also finds branches of
  the same name in other people's forks: compare `headRepositoryOwner`.
- The answer to `gh pr create` or `merge` can get lost after it was done. Ask how it is before saying it failed.
- `git ls-remote <name>` asks the address that is fetched from; `pushurl` may be another one. Before a push,
  ask the one that is pushed to.
- `git push` runs more than hooks: `credential.helper`, `url.*.insteadOf`, `http.*`, `core.sshCommand` and
  `.lfsconfig` can start programs or lead it elsewhere. Those of the repository are shown and asked about once.
- A secret that a later commit removes goes out too, so each commit is read by itself, not the sum of them.
- What others wrote can hide in HTML comments, definitions of links (`[//]: # (…)`), footnotes nobody leads to and
  letters without a shape. Those are taken out, but there is always one more way (a folded part, the text of a
  picture): so comments can only be sent once their whole text is on screen here. Names of checks, people and files
  are text of others too: every line of it has `>` in front.
- **`refs/remotes` belong to a name, not to an address.** After `git remote set-url` they still say what the old
  server had, and a whole private history goes out as "0 commits". What is new is what `ls-remote` of the address
  that is pushed to lacks. If its newest commits aren't here, fetch them first (`--refmap=`, no ref moves), or
  a colleague's push to `main` makes everything look new.
- Asking the server runs `credential.helper` and `core.sshCommand`. Only with settings the user knows; before
  that the panel says that its list is what git knew last.
- `git log -p` shows nothing of a merge, of files with `-diff` and of UTF-16. A path after `--` also leaves out whole
  sides of a merge. List the ids with `rev-list` first, then `log --no-walk --stdin`, `-c --raw` for merges, and
  read the files without lines one by one.
- `refs/replace`, `info/grafts` and a commit graph show other commits than a push sends:
  `GIT_NO_REPLACE_OBJECTS=1`, `GIT_GRAFT_FILE` to nowhere, `core.commitGraph=false`.
- "Merge when checks pass" stays on when new commits arrive. Off with it before the push, not after.
- A `pre-commit` hook with `git add -A` commits what the user left out: compare the tree that was made with
  the one that was meant.
- During a rebase or bisect `HEAD` is no branch, and `git switch -c` works all the same. Look for the state files first.
- Look for secrets before a line is cut for the screen: a minified file or JSON is one line, and the key is far in it.
- What a limit is for counts too: one budget for all files let a single large one hide the rest. Ask for the sizes
  first (`cat-file --batch-check`), then read the small ones first.
- Killed between `git commit` and the update of the index, the old files stay staged, and the user's next commit takes
  the work back. A note in the git folder says what to do; it is looked for before each look and push, and when the
  service starts. While `HEAD` hasn't moved the note may belong to a commit whose hooks still run: leave it. Git and its
  hooks outlive a killed service and may commit after it began again, so it goes on looking as long as there is a
  note. A test that waits "long enough" for that fails under load.
- A `post-commit` hook can commit as well. Never conclude from "the parent isn't what it was" that somebody else was
  first, and never move a branch back over a commit that may not be ours.
- Hooks can change git's settings while they run, and so can anything while a slow server answers. What the user
  agreed to is compared again after the commit, and right before `git push`.
- No answer from GitHub is not "no": "Merge when checks pass" may be on. Ask before the commit, not after it. Without
  `gh` or its sign-in that never changes, so ask once per project and again only after `gh` has worked: a question at
  every push teaches people to click it away.
- A command that ended isn't read to its end: the thread on its pipe can be behind on a busy machine, and the words of
  a hook that said no were lost. Wait for the end of the pipe, but not for long: what a hook left running holds it.
- After a commit of ours the index is put right only while we hold `index.lock`, only if HEAD is the very commit that was
  noted (tree, parent, message), and only for files of which it still has what it had at the start. "There is a newer
  commit" isn't enough: it was the user's own, and their `git rm --cached` was gone. If in doubt, leave it and say so.
- One `git cat-file --batch` for all files, never one git for each: 5,000 of those are half an hour on a busy Windows.
- A list with a cap needs a last line that says how many are missing, and that line must not fall under the cap.
- A test that makes the state after a kill has to make it at once. The service looks each second, so a half-made
  state gets "finished" under load, and the test fails for a reason that can't happen.
- A fake `ssh` (`core.sshCommand`, `ssh.variant=simple`) in front of a bare repository lets git believe that it
  talks to `git@github.com:…`, without a network.

### A real pull request, to be tried once the user agrees

With a repository that can be thrown away: it needs `gh auth status` to be fine, and uses the user's account.

1. `gh repo create mellifer-try --private --clone --add-readme`, then in it a workflow
   `.github/workflows/ci.yml` (`on: pull_request`, one job `test` with `run: sh test.sh`) and a `test.sh` with
   `exit 1`. Commit, `git push`.
2. Add the folder as a project, start a chat with a real agent: "Write hello.txt". Changes, "Pull request…".
   Look at repository, branch, commits, title and text. Press the button.
3. The line above the message box: "1 check running", then "1 check failed". Press "Fix what failed": the agent
   gets `exit 1`'s log as a quotation. Send the fix with "Commit and push to #1".
4. Write a comment on a line on GitHub, wait a minute, press "Read 1 comment", then "Send 1 comment".
5. "Merge…", "As one commit". The line says "Merged into main". Ask for one more change: the panel offers a new
   branch.
6. In a second one, public or with GitHub Pro (rulesets need it): a rule for `main` that `test` has to pass, and
   "Allow auto-merge" in the settings. "Merge when checks pass…", then "Don't", then again, and wait.
7. Try `main` itself ("Push to main itself" under Options) with the rule on: it says that main is protected.
8. A fork: `gh repo fork cli/cli --clone` only up to the panel. It has to say "into trunk of cli/cli". Cancel.
9. A box: the same as 2 for a project there, after `gh auth login` on the box.
10. `gh repo delete mellifer-try` (needs `gh auth refresh -s delete_repo`).
- **A lock of ours is complete from its first moment** (`commit::Lock`: written beside, then hard-linked). Created
  first and written after, one kill in between left an empty `index.lock`: nobody's, so git stood still in that folder
  and the old index stayed. Whatever takes git's `index.lock` uses it, so a dead one of ours is recognised.
- `some.then_some(Guard(..))` makes the guard also when it is `false`, and its `Drop` runs. Use `then(|| ..)`.
- Ending git doesn't end its hooks: end the group, also when git itself is gone already (`commit::until_done_within`).
  A hook of a test waits with `while test -e .git/on && ! test -e .git/off`, or it waits for ever once its folder is gone.
- A shell gives what it starts with `&` in a script an ignored Ctrl-C, and a shell script can't undo that. Fakes in
  tests run that way can't be stopped. The service's own signal handler undoes it for what it starts.
- A killed service leaves its agents at work, on Windows too: they are in no job object. A second one in the same
  session wrote the same files in both failing tests (`daemon/tests/crash.rs`). A process is known by its number **and**
  start time (`mellifer_sys::born`), never by the number or the name alone; on Linux the time counts from the start of
  the computer, so the boot id belongs to it.
- What is noted of a process (`runs.agent_proc`, `sessions.agent_proc`) is cleared when an older database becomes
  current again (`store/src/restored.rs`): that agent may be at work for the version that was current meanwhile.
- Wait for the agent of before a crash **before** asking what may start in the folder: until it ends it can still plant
  something there.
- `kill_on_drop` ends only the process itself. After `interrupt_group` wait, then `end_group` (`merge::run_cmd`).
- A fresh file doesn't show that its writer is still at work: it may have ended a moment ago. A test looks twice and
  compares the size.

## Questions of claude and codex, and agents that stay (2026-12-27, `daemon/src/{asks,warm,talk}.rs`, fakes only)

Read from the public docs, the public Agent SDK source and openai/codex; never tried with the real ones.

- claude asks over stdin/stdout with `--permission-prompt-tool=stdio` and `--input-format stream-json`:
  `control_request` / `can_use_tool` in, `control_response` with `behavior` allow (needs `updatedInput`) or deny
  (`message` goes to the model) out. A question has no time limit; closing stdin cancels it.
- In auto mode most refusals never become such a question: claude's own check refuses. Only the hook
  `PermissionDenied` tells, and `retry: true` lets the model try again, not the command run. So a yes first sends
  a message that names the exact command, then `retry`.
- `total_cost_usd` is the running total of a **process** (plus what the session had). Each result of one process
  holds the ones before it: count the difference to the last total of that session, never the sum. claude writes the
  total to the session only when it ends by itself, so end it by closing stdin, not by killing it.
- With stdin open claude doesn't exit after `result`. Which message a result answers is in `user_message_uuids`.
- **Both agents write in the user's folder whenever one starts**: claude in `~/.claude/plugins` (2.1.358), codex a
  `[projects.…]` part in `~/.codex/config.toml`. Taking the time of those files for "the settings changed" ended every
  agent after its first message, and any other claude of the user's ended ours too. `warm.rs` compares what is in them,
  without the folders codex trusts. Fakes that write nothing at their start never showed it; ours does now.
- An open claude takes changed hooks from `.claude/settings*.json` by itself, and runs a new SessionEnd hook when it is
  ended (measured by the security session, 2.1.358, Windows). `warm::may_go_on` is the one place that decides whether
  an agent may take another message, asked before it is kept and before each reuse. What holds a change back, and what
  the user is asked: "Before an agent starts" below.
- codex: `approvalPolicy: on-request`, answers `accept` / `decline`. A no carries no reason: it follows as
  `turn/steer`. Never answer with its own "always" (`acceptWithExecpolicyAmendment`): that writes a rule of codex's.
- A rule for a beginning ("always `go test …`") must list what may follow, never what may not. A list of bad options
  let `go test --exec evil`, `npm test --script-sh=evil` (npm takes shortened options), `dotnet build
  --property:PreBuildEvent=…` and `mvn test deploy` through. Commands that hand words on to scripts have none at all.
- A shell or a program named by a path (`tools/sh -c …`, `./cargo test`) can be anything. Only bare names, `/bin/` and
  `/usr/bin/` count.
- A question that scrolls hides its end: 14 comment lines were enough to push `; rm -rf x` out of sight. The app
  takes no yes before the end was on screen, and says how many lines are below (`app/src/asks.rs`, `Seen`).
- A part that hangs on the pane's lower edge loses its top in a low pane, and gpui still counts it as drawn. Compare
  its bounds with `window.content_mask()`. A line that says "too low" takes room itself: without a rule for going back
  the card changed between two heights for ever (`the_card_comes_to_rest_in_every_height`).
- gpui keeps a pressed button by its element id. The same id on the next question gives it the click that began on the
  last one: the question's id is part of the button's.
- `cargo fmt` writes outside the project: `--all` in a crate it depends on by path, and through `#[path]`. Only
  `cargo fmt --check` can be allowed as a beginning; `go fmt` not at all.
- A command can end in lines that look like ours ("(in /src/web)"). What we say about it stands outside its block, and
  the agent's own words there begin with ">" (`core/src/reach.rs`, `Offer::about`).
- Tests can press Alt+Y and click: `#[gpui::test]`, `Backend::showing(model)`, `simulate_keystrokes`, and
  `debug_selector` with `debug_bounds` for where a button is.
- claude's question doesn't say in which folder its shell is, and a `cd` stays. `runner-claude/src/talk.rs` (`leaves`)
  notices what may have moved it; from then on the folder isn't named. The hook `CwdChanged` could tell it: not tried.
- **The real claude writes `cd "<its own folder>" && …` before many of its commands** (2.1.358, Windows). Taken for a
  move, that left every later question without a folder and without "Always". `core::asks::without_cd` takes such a
  beginning off. Fakes never did it; `STAYS` in `daemon/tests/fake/agent.rs` does now.
- In "Asks first" claude asked about each of ten commands that look like reading or hide a script, among them
  `git log --output=`, `git status > x`, `sort -o`, `find -exec` and `git -c diff.external=`. A script behind
  `npm run build` (`prebuild`) is asked about as `npm run build`: the card doesn't name it.
- claude's `result` says where the time went: `request_sent_wall_ms`, `time_to_request_ms`, `ttft_stream_ms`.
- **What a message to a ready agent waited for here was git**: about 190 ms for the snapshot, almost nothing else. A
  ready claude gets the message meanwhile now (`snapshots::Ahead`), as it can't change anything before its model
  speaks. Not for codex, boxes, a new process, or a message that begins with `/`, `!` or `#`, which can run something
  before the model hears of it.
- An agent that got a message and died without a word may have done it. Sending it again by ourselves did it twice.
- A ready agent has its working folder in the project: Windows won't rename or delete that folder until it ends
  (`warm::end_of`).
- A fake that reads its stdin to the end hangs now. Read up to the line with `"type":"user"`.
- Stopping can't be tested in a test program on Windows: the helper that sends Ctrl-C is a copy of the running
  program, and a test isn't one. The fake there ends by itself.
- **A fake agent must stay after its answer**, as the real one does. One that ends can still pass for a ready agent
  for a moment, takes the next message with it, and the chat fails with "ended without a word". Tests that wait for
  the end of an answer have to check for `Idle`, not for "no longer Working" (`daemon/tests/review.rs`).
- Limits in the product count in tests too, on a busy computer: a move waits 60 s for another one of the same folder,
  the phone's service drops a silent connection after 10 s. Try again or measure the time; a sleep doesn't help.

### To be tried with the real ones once the user agrees

A script, `try_real.py` (kept outside the repository), sends 5 messages with haiku or 4 with codex, in a folder of its own.
In `auto` claude asks nothing about a harmless command, and on Windows it picks Bash or PowerShell as it likes: rules
for a test have to name both, or the chat is set to "Asks first" (`--permission-mode default`, now called "manual";
codex: `approvalPolicy: untrusted`).
It proves: the question arrives in stdio form and waits; nothing runs before the yes; a no with a reason; several
answers, costs and uuids in one process; the refused-by-itself way (hook, then retry); stop with stdin open; going
on in a new process with the cost right. Not in it: MCP questions of codex, a subagent that asks, a box.

## A chat's own copy (worktrees made by copying)

- `git worktree add` on 10,000 files took 4.4-5.1 s on Windows here, `--no-checkout` 0.12 s. Copying the files
  of the user's folder with 16 threads, a folder per thread, took 2.0-2.3 s on a busy machine, and needs no
  filter and no git-lfs. More threads were slower, and hard links no faster.
- Hard links are wrong for files an agent can edit: many editors write in place, and the user's file changes too.
- git's index of such a copy has no times yet: the first `git status` reads every file (0.9 s). Refresh it before
  the agent starts, never beside it: `index.lock` was there for a few ms, and 3 of 60 `git commit`s on a busy
  PC failed with "Another git process seems to be running".
- A sync to a busy disk can take seconds. What a second call has to find is written without it first.
- `git merge-tree --write-tree` came with git 2.38; Git for Windows here is 2.31. `read-tree -i -m --aggressive`
  with an index of its own and `merge-file` for what is left do the same.
- A lock file (`flock`) lives on in a child that was forked and hasn't called `exec` yet. "Nobody holds it" needs
  a second look a moment later.
- `git worktree prune` also forgets worktrees whose disk isn't plugged in. Only the one folder under
  `worktrees/` whose `gitdir` names our copy is removed.
- Windows moves no folder that is a program's working folder. An agent kept warm for the next message sits in
  the chat's folder: let go of it before the copy goes.
- pnpm's `node_modules` are links into its own store; copied they are useless. `pnpm install --offline` as the
  setup command is quicker.
- **A file that is gone from the copy's tree isn't always gone from the copy.** Added to `.gitignore` or `git rm
  --cached`, it is still on the disk, and bringing the work back deleted the user's own. Ask the disk.
- Undo has to put back all that the action moved, also what the copy counts from. Otherwise the next "bring"
  finds nothing, and the copy counts as empty and goes with its chat.
- "No changes" from git leaves out ignored files. An edited `.env` is work too: the versions that came along are
  noted, and compared before anything is deleted.
- **A limit that ends in "nothing found" is a lie.** The list of ignored files was empty when a chosen folder had
  more than 2,000: its edits were lost at deleting without a word, and the untouched `.env` counted as work. What
  wasn't looked at is named, and treated as work. Size and time
  prove nothing: a write through a memory map changes no time on Windows, and tools put times back. So content is
  read at each look (`noted`, `is_other`), and a file with only a time is "not compared".
- The shelf's folder for new objects changes every four hours (`shelf.rs`, `TURN`). A tree made just before and its
  commit just after gave "not a valid object" from `git commit-tree`. One `Git` now stays with the folder it wrote
  to first (`wrote`).
- Everything that can fail comes before the folder is changed. Git refused right after that, and the answer was
  an error with the work already there, and no undo. What is to be noted is saved first (`Record::coming`), and
  whoever opens the copy next looks whether that undo is done.
- "Something answers on the port" doesn't say whose it is. `mellifer_sys::listen` asks for the program and looks at
  its folder and those of its parents. A port between its check and the server's start can't be held for it: the
  numbers are below those the systems give out by themselves, and each message looks again.
- A stop on a box took 20 s now and then: the helper was in a sync (`jbd2_log_wait_commit`), which nothing can break
  off, and we waited for it to say so. Ask it to stop, wait 4 s, and go on: it ends by itself, or the next message
  finds the copy.
- A port that a test has just freed can be another program's a moment later. Offer several, or try again.
- A link with a whole path into the project leads out of the copy, back to the original: writing in the copy
  changed the user's file. Such links are aimed at the copy, and at home again on the way back.
- git's own line ends (`core.autocrlf`) belong to git's checkout, not to a file an agent wrote. Where only the copy
  changed, its bytes are taken as they are. git 2.31 doesn't know `GIT_CONFIG_GLOBAL`: test with a newer one too.
- A worktree made with `worktree.useRelativePaths` has a relative `gitdir`; compare folders, not text.
- `aux`, `con` and `nul` are no folder names on Windows, and a branch may still be called so.
- `commit --amend` in the copy and `git gc` in the project took away the commit a deleted copy starts from. A ref
  holds it (`refs/mellifer/copies/<id>`) until the 30 days are over.
- Whoever waits for a lock must read the record again after it: the copy may have been deleted meanwhile.
- One look isn't enough when a chat is removed: its agent may still be ending, or the copy can't be read just then,
  and an empty copy stayed for good. It is looked at again after 5, 20 and 60 seconds.
- A free port: on Windows `bind` on 127.0.0.1 succeeds beside a server on 0.0.0.0, so somebody has to connect as well.
  A port in a range that Windows keeps (`netsh int ipv4 show excludedportrange tcp`) gives "permission denied", not
  "in use". Never bind 0.0.0.0 to find out: the firewall asks the user.
- `cargo test`'s doc step reads the sources again, minutes after the crates were built. When somebody edits two crates
  meanwhile, it finds names the built one doesn't have. Run `cargo test -p <crate> --doc` again before looking further.
- Stop has to be looked at once more right before the agent gets the message (`chats::begins`): between the message
  and that moment are the note of the files, the copy and its setup, together seconds.
- Links that an agent makes with a whole path lead into the copy. They are turned at the one place that says how the
  copy looks at home (`as_at_home`), and back again when a deleted copy returns, or a write there lands in the folder.
- `git update-index --index-info` without `--replace` still drops a folder's files for a file of that name, silently.
  Look for that yourself.
- Git ignoring a file at home and not in the copy (or the other way) hides it from every tree: ask the disk as well.
- A setup command that was stopped is run again as it is in the settings now, not as it was noted: whoever stops it
  often does so to put it right.
- Five copies at once: writing the files one copy after another took 12-19 s instead of 21-24 s on Windows, and the
  first is ready long before the last. The rest (looking, git's index) stays side by side. `CopyFile` beat reading
  and writing by far; `update-index`, `status` and fscache took about the same.

## Installing and updating (`crates/update`), 2026-12-27

- **Windows: a program that runs can't be written over or deleted, but it can be renamed**, also into another
  folder of the same disk. That is how the small programs beside the versions and the uninstaller are replaced.
- The start menu, autostart and a terminal point at small programs that never move and start the current version.
  They must agree with the app on its `AppUserModelID`, or a pinned button starts an old version after an update.
- The archive in the installer lies right behind the last section of the program. A signature is put behind that,
  so it must be found from the front, never from the end of the file.
- A name with "setup" in it makes Windows ask for an administrator, unless the manifest says `asInvoker`.
- Asking the app to quit twice loses unsaved edits: the second time counts as "yes". To see whether it is still
  open, `app_listens` looks without asking.
- The version that is known to work changes versions, never the new one. Whatever the new one does wrong, the one
  that has to put it right isn't it.
- One step makes a version current: `state.json` names it together with what to go back to. Two files could
  disagree after a power cut.
- SQLite's `VACUUM INTO` makes a whole copy without `-wal`; it goes under its name only once it is on the disk.
- An old version opened a newer database without a word before this. Now it refuses.
- **A folder that couldn't be deleted whole still looks like a version.** Going back left the new version's folder
  with its service (still running) and its mark, but without the app. The next update took it for complete and
  started the old app with the new service. The mark is deleted first now.
- A service started from a script keeps the script's pipe open for as long as it runs, and whoever reads that
  output waits forever. Let go of the inherited handles first (`no_inherited_stdio`).
- Right after an install or a sign-in the service may be starting while nobody can see it yet. A change of versions
  then met the old one coming up late, so it stops that one and tries once more.
- The app of the new version starts while the change is still being finished, so `state.json` says less than a
  second later. It has to look again: at first "Go back" was missing, and an app that came back from a version
  wanted to install that one again.
- A download is gone on with only by its length. If the sum is wrong after that, all of it is fetched once more.
- An update must stop the service with `go_on` (`daemon/src/pause.rs`). A plain stop, as before, loses the message
  that waited and marks the answer as stopped by the user.
- **"Is the file there?" isn't "did we just make it?"** A way back that failed took the `mellifer.db.newer` of an
  earlier one for its own and put months-old chats in place of the current ones. A change notes in `state.json` what
  it moves and which copies were there before; every copy has a name of its own; no move writes over anything.
- A database that is brought back still has everything that waited: messages, tasks, due schedules, phones that were
  locked out since, process numbers on boxes that belong to other programs by now. A file next to it
  (`melliferd.restored`) makes the service take all that back before it starts anything.
- No answer isn't nobody there. A service holds `melliferd.lock` before it opens the database; the system lets go of it
  however the service ends.
- The updater can be killed just after it started the new service. That one comes up seconds later, under a version
  that went back meanwhile, and changes the database. So who goes back names the version *first*, and a service looks
  at `state.json` after it has the lock and before it opens anything.
- A named event on Windows lives as long as anybody has it open: a dying app for up to 8 s. Starting the app again in
  that time ended without a word. Tell the other one, let go of the name, and look whether it took notice.
- An error in a log is no error for the user. Whatever starts the app has to end in a window, also when nothing works.
- Uninstalling goes by names, not by "looks like our folder": `MELLIFER_HOME` can be somebody's documents, their
  profile in other letters, or a link. A folder is ours alone only if it was empty when the service first used it.
- Folders made right on `C:\` can be written by everybody who uses the PC. The installer makes its own rights there.
- Rust programs for Windows need `VCRUNTIME140.dll`, which a clean PC lacks, unless built with `+crt-static`.
- Static imports are looked for beside the program first, so an installer in the downloads loads what was planted
  there: `userenv.dll` was the only one that isn't a KnownDLL. `/DEPENDENTLOADFLAG:0x800` ends that. Delay-loading
  doesn't: it looks beside the program too, only later.
- `signtool` writes where the signature is into the program's head. Cutting the signature off without that entry
  leaves a file that nobody can sign again.

## Earlier chats and the first screen (2026-12-27, made-up histories and fakes only)

- `auto_vacuum` has to be set before anything is written to a new database, also before `journal_mode=WAL`.
  Later it only works with a whole `VACUUM`.
- Deleting rows leaves their text in an FTS5 index with its own table: 33 MB came down to 7.6 MB, and to
  0.3 MB after `merge` steps (`Store::tidy_search`). The file itself gets shorter at `wal_checkpoint(TRUNCATE)`.
- Search shows the highest rowid first. What is brought in gets negative ones by the time it was said, or old
  chats would stand before new ones (`first_id` in `store/src/history.rs`).
- An import notes at its start which reader made it. Without that, one cut off in the middle looked like one of
  an older reader, and the rest of the chat was skipped without a word.
- claude's lines carry `entrypoint`. Only the first says whose chat it is: going on with a user's chat through
  `-p --resume` adds lines with `sdk-cli` to the same file.
- Both agents mostly add to a chat's file, so the number of events already here is enough to go on from, as long as
  they still come to `chat_imports.mark`. A cut or replaced file is compared as a whole, by place: the same words
  ("go on") come often (`core::history::anew`). When it can't be told, something is shown twice rather than hidden.
- After an answer of ours the file also holds what we know. Never mark it all as known: the service may have died,
  or the user went on in claude's window. `core::history::Ours` compares it with what was said here since
  `chat_imports.known`; what it doesn't find is added. Lines of ours that aren't in the file yet can still come.
- A grown file says nothing about another window: claude adds lines of its own after its answer. Only a new
  message counts. The claude that stays ready is ours, and has to end when something was said elsewhere.
- Looking for the end of a tag that has none, again for each of 150,000 of them, took 71 s for one line.
- What a chat's user did last has to be decided in the transaction that deletes: `went_on` is set with the message.
- `claude auth status` and `codex login status` are asked for their exit code only. What they print has the
  user's address in it, and it is dropped. No credential file is opened.
- To try this without anybody's files: `MELLIFER_HISTORY=<folder>` with `claude/projects`, `codex/sessions`
  and `home` in it. Without it a service you start looks in the user's own folders once Find is clicked.
- **Tests used the real `~/.mellifer`.** Everything that makes a `MainView` read and wrote the person's open tabs and
  settings, and one run overwrote them (2026-12-27). `home_dir()` now gives a test program (known by
  cargo's name and folder for it, which changed with cargo 1.101) a folder of its own unless `MELLIFER_HOME` is set. So ask only `home_dir()`, never
  put `.mellifer` together by hand.

## Before an agent starts (2026-12-27, `crates/daemon/src/gate.rs` and `gate/`)

- Start agents only through `gate::claude`, `gate::codex` and `gate::acp`. A test fails if another file in
  `daemon/src` calls a runner's `Run::spawn` or `run_task`.
- The look is repeated right before each start. An answer can come hours later, and a merge, a move or the
  agent before can have changed the files.
- A yes is kept as the list of files with the SHA-256 of each, not as one short sum. A file that is gone asks
  again too, as it may have held an agent back; only `*.local.*` may be missing, because git ignores those and
  a worktree has none.
- What can't be read, is over 256 MB in all or over 4000 files asks at every start.
- **claude 2.1.358 looks further than the repository** (tried by starting it). It takes `.mcp.json` from every
  folder up to the top of the disk. Without git it takes skills, agents and commands from the folders above too.
  In a linked worktree it also takes skills from the main checkout, committed or not, and codex takes its hooks
  from there. The gate looks at all of these. The home folder itself is left out: what is in it is the user's own.
- **Its skills can be in a folder with any name**, `node_modules` and `.git` among them. Leave out packages only
  where no agent searches.
- **claude reads settings that `serde_json` refuses**: UTF-16, a BOM, more than 128 levels, half a surrogate
  pair, `1e999`. Whatever isn't read as expected is shown as "it may start anything", never left out. So is
  whatever stands under `hooks` with a key that isn't known: copilot takes `powershell` and `bash` before
  `command`, codex `commandWindows`, and claude has `prompt` and `mcp_tool` hooks.
- **Finding the script in a command is a guess.** `gate/shell.rs` splits it as a shell would, takes a variable or
  `$(...)` at the beginning for any folder it could be, and tries the endings that node and Windows add. Don't chase
  every spelling: a file that is named and not watched, and what can't be followed (`find -exec sh`, `git -c
  core.hooksPath=`), stands on the card under "Not watched".
- **A question at every message is as bad as none.** Ten messages in ordinary projects asked ten times. What a
  formatter, linter or test runner is given (`TOOLS` in `gate/shell.rs`) isn't watched, as an agent edits it all day; a
  pattern counts only where what it matches is run; a hook's `if` and `matcher` name no files. In `.claude` only what
  claude reads there counts (`is_read` in `gate/look.rs`, from its program), and scripts. A program built in the
  project asks after every build, and the card says so. `an_ordinary_project_asks_once` holds this for six projects.
- **python writes `__pycache__` beside every file it imports, and runs what it finds there** if the time and size in it
  fit the source; a planted one ran (3.10). So it isn't left out. Agents here get `PYTHONPYCACHEPREFIX`, a folder in
  `~/.mellifer`: python then neither writes nor reads the ones in the project. With `python -I` or `-E` it does again,
  so they stay watched. A user who has set the variable keeps theirs.
- **Never trust a file's size and times.** On Windows a program can set back all of them, the time of change too
  (`SetFileInformationByHandle`), and a script changed that way ran without a question. Every look reads and hashes
  every file; only what settings say is kept, by their hash. 256 MB in all are read; with more it asks at every start.
- Not seen: files in folders below the one the agent starts in; what a script, a program or a tool calls or loads in
  turn (a linter's settings, the packages that `npm ci` brings, git's own hooks); files a script reads, such as
  `.claude/hooks/config.json`; what a command builds from variables; programs over 4 MB outside the repository (the
  card names them), and those of the system. A command with more than 10,000 words is called too long to be read. Agents
  on boxes aren't looked at.
- **Any program of the same user can say yes**, an agent without a sandbox among them: whoever can open the
  service's socket is the user, for all it can tell. `AnswerParams::by` is only what the caller says. A yes that
  doesn't claim to be the app's leaves a line in the chat, and the project's settings list the last ones with
  their time. This shows an honest program, it doesn't stop a hostile one.
- claude's own "don't ask again" writes `settings.local.json`. Mellifer never lets it: its "always" is in its own
  database. So a changed `settings.local.json` comes from elsewhere, and asks.
- The phone, Telegram and ntfy say that a chat or goal waits and where to allow it. None of them can say yes or no.
- Two waiters need two entries. With one per chat, a second look asked for right after a "no" took the old
  answer.
- **claude takes changed settings while it runs** (2.1.358, tried on Windows in Mellifer's mode without sending
  a message): new hooks in `settings.json` and `settings.local.json` counted at once, also when there was no
  `.claude` at the start. Closing its stdin or Ctrl-Break then ran the *new* `SessionEnd` hook, so ending the
  process doesn't help. `gate::claude` therefore passes a `ConfigChange` hook of its own that says no
  (`exit 2`): changed, new and deleted settings were refused until the process ended. It is not called when the
  project or the user sets `disableAllHooks`: the question then says that the protection is off, and a change
  in the middle of an answer still gets through. Repeat these checks with each new claude version. A changed `.mcp.json` was not taken by an open process.
- **An agent that stays open between messages keeps the sum of the files it was started with** (`gate::Stamp`).
  Before it is kept and before each message the files must have that sum and still be allowed; else it is ended and
  another one started through the gate. The question comes first: a "no" leaves its server running, a "yes" ends it
  and the chat says so.
- **Where hooks are off, ours is off as well**: with `disableAllHooks` in the project's or the user's settings, or a
  settings file that can't be read, no claude is kept, also not for its dev server, and the chat says why. Settings
  that a company manages (`allowManagedHooksOnly`) aren't looked at. codex wasn't tried with changed hooks.
- **Reading codex's list of models starts codex too**, and with it the servers of a trusted project. Until the files
  are allowed that runs in an empty folder, and the list is asked for again later.
- **Files are compared without CR.** With `core.autocrlf` a worktree has other line ends than a folder where the file
  was written by an agent, and every copy asked again.
- `asks::answer` refuses "start-" questions, so nothing that speaks for a phone or a messenger can allow one.

## A home on a box (2026-12-27, `crates/daemon/src/homes`, Windows to WSL, pretend agents)

- **A server's clock is mostly UTC.** "At 7" would have come at 8 or 9. The set-up passes this computer's time zone
  (`iana-time-zone` gives the IANA name on Windows too), and the service there runs with `TZ`. chrono reads
  `/usr/share/zoneinfo`; a zone the box doesn't have would silently be UTC, so that is checked and said.
- What a service says is true where it runs. A question of the box said "On this computer, in /home/…" in the window
  here. `homes/relay.rs` marks projects, runs, questions and copies as being on the box; a new field that says where
  something is has to be marked there too.
- The app takes a crew's folder for one here (git, `is_dir`, Finder). In a home's window it is kept as
  `hz1 · /home/me/shop` (`home::away`), which no function can open. Ask `home::there` for the real path.
- An address the box gives as `localhost` means this computer in a browser here: `copy.port` is refused there.
- One ssh with `melliferd pipe` answers in 3 to 5 ms (WSL).
- `systemctl --user` finds the user's systemd only with `XDG_RUNTIME_DIR`, which an ssh without PAM doesn't set.
  Look for `$XDG_RUNTIME_DIR/systemd/private`, with `/run/user/<uid>` as the default.
- `loginctl enable-linger` for oneself needs no root by Arch's polkit rules (read, not tried: ours was a pretend one).
  Whether it worked is only known by asking `show-user -p Linger`.
- **Trying a user unit and leaving nothing behind**: a second `systemd --user` with its own `HOME` and
  `XDG_RUNTIME_DIR` needs a cgroup it may write to: start it in `systemd-run --user --scope -p Delegate=yes`. Put a
  pretend `loginctl` first in `PATH`, since the real one knows only one user.
- A panic in a task ends the whole program with `panic = "abort"`. The profile of the small box helper has that; a
  service must not (`box-service`).
- `melliferd` as a static musl program works, with SQLite, TLS and the system's certificates. It needs musl's C
  compiler for its own kind of processor, so each kind is built on its own machine.
- `rustup toolchain install` also updates rustup itself, in `~/.cargo`, whatever `RUSTUP_HOME` says. Add
  `--no-self-update` when it isn't yours.

## Measuring and speed on Windows (2026-12-28)

- **A timer waits for the next tick of about 15.6 ms**, however short it is (tokio, gpui). `std::thread::sleep(1 ms)`
  is precise. A benchmark that waits with a timer measures the tick.
- **Waiting a fixed time between frames doesn't give that rate**: 15 ms, meant as 60 a second, came to 40 on a 120 Hz
  screen. What moves all the time should ask for the next frame (`Layer::ask` in `ui/src/fx/layer.rs`).
- sysinfo gives bytes: dividing by 1048576 makes MiB, not MB.
- The first run of a new program costs about 0.3 s more. Run it once before timing it.
- Making the D3D11 device takes about 200 ms and 50 MB here (NVIDIA). No code of ours makes the start shorter than that.
- mimalloc made reading chats faster and the app 50 to 90 MB bigger. Its settings didn't help. The app already asks for
  the segment heap in its manifest.
- **Two copies of the source with one `--target-dir` can give the same program**: cargo said "Finished" at once and the
  old copy was never built. Give each its own, and compare the files before comparing their speed.
- `events_line` in `daemon/src/api.rs` sends stored JSON without building it. It must stay the same as the long way:
  `stored_events_go_out_as_they_would_the_long_way` checks that.
