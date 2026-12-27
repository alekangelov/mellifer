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
- **Never start codex with `danger-full-access`.** It then writes `trust_level = "trusted"` for the folder into
  the user's config by itself, and starts the servers of the project's `.codex/config.toml`. With
  `workspace-write` and `read-only` it leaves an untrusted project's config, hooks and servers off; skills load
  (0.179, tried on Windows with an empty `CODEX_HOME`).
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
