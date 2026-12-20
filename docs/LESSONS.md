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
  JSON and react to SIGINT; write the script to a temp name and rename it into place (avoids
  ETXTBSY "text file busy" when tests run in parallel).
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
- Fonts: Inter is installed here; JetBrains Mono is not, so `mellifer_ui::mono()` falls back to
  Menlo. That is the main remaining difference from the prototype in
  `docs/screenshots/session-view-side-by-side.png`. Bundle or install JetBrains Mono to close it.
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
