# Status

Checked 2026-12-26 on Windows 11 against the code and LESSONS.md. Update this in the same change
that makes a line untrue. "Fakes" means tests with fake agents only, never the real thing.

## Build steps (START_HERE.md)

| # | Step | State |
|---|---|---|
| 0-2 | Workspace, runner spike, stop, resume, cost | Done on the Mac with a real `claude` |
| 3-4 | Store, daemon, CLI, crew lead | Done on the Mac with a real `claude` |
| 5 | Merge, proof, PR | Merge, proof and push done for real. **Opening a PR with a real `gh` is not on record**: it wasn't installed on the Mac |
| 6 | The app matches the prototype | Every view was built and compared on 2026-12-20. **Those screenshots are out of date**, see below |
| 7 | Codex, `/crew`, keep-awake | Done on the Mac with real binaries |
| 8 | Day-30 gate: goal at night, reviewed PR in the morning | **Not done.** Everything else is in service of this |

## What works

| Area | State |
|---|---|
| Goals, budgets, pause and resume, retry, standups, crew chat | Real on macOS |
| Finished tasks that conflict or fail the tests together: one repair run by the crew's agent within the budget, checked before use. If it fails, the goal stops with every branch kept, and Try again goes on from there (`daemon/src/repair.rs`, `merge.rs`) | Fakes, on Windows and Linux. Never with a real agent |
| Finished work is never lost or paid for twice: edits by hand in a task's folder are merged or the folder stays; commits by hand on the goal's branch come along when it is built again, or are saved on `…-your-commits`; work that can't be committed or fetched stops the goal, and Try again repeats only that; no run starts past the budget | Fakes, on Windows and Linux; fetching from a box on Linux only |
| A stopped goal says why, what to do, and has a button for each (`core/src/stop.rs`, Goals page) | New |
| Warning when a goal starts with uncommitted work, which workers can't see; no commits at all is refused | Fakes |
| Usage limits: a crew waits for the claude or codex plan to reset, then goes on | New. Fakes; never hit for real |
| Codex workers | Real on macOS. No cost in dollars |
| Proof command on Linux, in bubblewrap (`crates/keep/src/proof.rs`). Without it nothing is run and the PR is a draft that says "Not proved" | Real bubblewrap on WSL Arch. Not tried on Ubuntu, where AppArmor may forbid it |
| Connecting your own box: hosts from the ssh config, a check with live steps, causes with a fix, facts on each card (`app/src/pages/connect.rs`, `daemon/src/connect.rs`) | Real from Windows, to a WSL box: unknown key and "Trust it", changed key, passphrase, key refused, key readable by Codex's account, port closed, unknown name, no answer, Install typed in a terminal. Not tried: "Sign in" with a real claude or codex, a box that ends sessions at logout, a Mac box, connecting from macOS |
| Boxes over ssh: workers, stop, resume, port forwards | Real from macOS, to an Ubuntu container |
| Terminals on boxes go on through a lost connection and an app restart (`app/src/term.rs`, `crates/keep`) | Real from Windows, to a WSL box: cuts, typing meanwhile, restart, `top` drawn again, closing. The plain `ssh -t` fallback and a sleeping laptop not tried |
| Chats on boxes go on through a lost connection and a restart of the service (`crates/keep`, `daemon/src/chats.rs`) | Real from Windows to a WSL box, with a fake claude: connection cut twice, service killed and stopped in the middle, stop while offline; no word lost or doubled. Never with a real agent. No helper for Mac boxes |
| Settings: looks, terminal, layout, chats (`app/src/prefs.rs`, `looks.rs`, `schemes.rs`, `shells.rs`, `pages/settings/`). 12 themes, 4 of them light, a theme editor, theme and terminal colour files, fonts, search, Reset, and `app-settings.json` applied when saved | Tried on Windows with a fake claude: every page in a light theme, a broken file, terminals with cmd, Git Bash and WSL. **Not tried:** the file dialogs of import and export, "Start with Windows" in the app (its registry part has a test), macOS |
| Chat motion: messages rise in, the feed glides, tools shown as running | Tried on Windows with a fake claude, also with Reduce motion |
| A motion for each state (thinking, writing, reading, searching, editing, running, a helper leaving, a swarm, needs you, asleep, connection gone, moving, done, stopped, failed) around the message box, on the working line, in tabs, sidebar, start screen, goal and swarm pages. Running helpers are listed with what they do | Tried on Windows with a fake claude: thinking to done, 4 and 20 helpers, limit, stop, split panes; off, calm, Reduce motion, light themes. All states: `mellifer-app --demo --page animations`, pictures `docs/screenshots/motion-*.png`. Not tried: codex's helpers, a real move or a lost box (gallery only), a live crew, macOS |
| Soft light and frosted glass: three layers of blurred light behind a chat at work, helpers as lights with trails; the chat goes on under the message box, about six lines of it softer and softer, and shows a little through its glass, also with no agent at work; "Latest", menus and the palette blur what is behind them | Tried on Windows with a fake claude: prose, code, tables and links behind the box, 20 helpers, while an answer comes in, light themes, other accents, calm, off, Reduce motion, pictures behind the box, zoom, selecting and clicking in the soft part, six chats at work in panes, a low pane, dragging a divider, a terminal beside chats. Compiles for macOS. Not run: macOS and Linux (`ui/glass` wraps GPUI's window there too) |
| Sending a chat to a box and back, with uncommitted work (`daemon/src/carry.rs`, `crates/keep/src/carry.rs`) | Real from Windows to a WSL box, with a fake claude: mid-answer, with the box offline, stopped meanwhile. Reviewed; the 12 problems found are fixed, and those of the second review: a move that fails puts everything back, git-lfs content and what is staged go along, and what would stay behind is named first. The third review is fixed too: a save at any moment of a move stays, a killed move is put back at the next look, two chats can go to one new place at once. Work from a box that could start programs here is stopped, and the chat names the files (`keep/src/starts.rs`): tested with folders on Windows and Linux, not yet with a chat over ssh. git-lfs on a real box not tried (it has none). Box to box not tried |
| Reading what an agent changed (`core/src/review.rs`, `daemon/src/review.rs`, `keep/src/look.rs`): since the last commit, the chat's start or its last message; moved lines, order, what stands out, which step wrote it, what the answer says about tests against what ran, comments that follow their line and go to the agent. Chats here and on boxes, branches of goals | Real repositories in tests on Windows and Linux with a fake claude; for real on a WSL box over ssh. 200 files with 20,000 lines: 0.4 s on Linux; on Windows 1.2 s the first time and 0.65 s after that; a chat's changes are read right after its answer, so opening them is the second kind. What was seen is tied to its place, also across commits. Edits in repositories inside this one are named, not shown. The rules over this repository's own changes: 33 flags over 344 files, later 18 over 228, two of them doubtful. Of other chats in the folder it knows the files their commands wrote only when claude says so; else it says "may be shared". Not on macOS. Comments on a goal can't be sent: nobody is left to read them. Of a diff over 24 MB or 150,000 lines a part is left out, and it says so |
| Taking back parts of an agent's changes and bringing them back, a commit of what was picked, whole files or single hunks (`daemon/src/acts.rs`, `crates/keep/src/undo.rs`, `commit.rs`). A chat's folder is noted as a git tree before each message (`daemon/src/snapshots.rs`), which is what "since the last message" compares with; a message waits 2 seconds for it at most, 4 on a box, and without one the review says so | Fakes on Windows and Linux: a crash and an edit at every step, CRLF, no line end, links. For real on Windows with the service killed in the middle of undoing 300 files, and on a WSL box with the connection cut. Not on macOS. Snapshots are in `~/.mellifer/snapshots`, never in the repository (`keep/src/shelf.rs`); undone files stay 30 days in `~/.mellifer/undo`. The findings of the second and third review are fixed: a crash followed by `git reset --hard`, "commit anyway" only for the scripts that were shown, no edits that git was told to ignore in "everything". Also tried: git-lfs on Windows, a full disk on Linux, a merge and a rebase half done (a commit is refused). For a goal: undo is a commit on its branch, never a push |
| The Changes screen for all of this (`app/src/pages/changes/`): one or two columns, seen, comments, undo and "Put back", commit, the check of the tests, a second look, "why", as a tab, beside the chat, or for a goal | Tried on Windows with a fake claude and the real service: every action on a chat here, reading and undo on a WSL box, also when it is offline, reading and comments on a goal, and a change of 7,700 lines. Black, Daylight, 150 %, narrow. Not tried: macOS, a real agent, a second look by codex. For frame times see `docs/SPEED.md` |
| "Do the tests notice?": the test command with the change and without it, in a copy (`daemon/src/prove.rs`, `crates/keep/src/prove.rs`) | Fakes on Windows and Linux, and on a WSL box in bubblewrap. Which files are tests goes by their names and, in Rust, by `#[cfg(test)]`; where that is unclear it says so and runs nothing. Only `node_modules` comes along: other tests that need installed packages fail in the copy, and it says so |
| A second look by another agent, read-only (`daemon/src/second_look.rs`) | Gets no content of files for passwords or keys, and no line that looks like one; the user sees how much was kept back. **This is a guess by names and shapes. A password that nothing around it gives away, like `run('letmein')`, goes out.** Whole files are read for it, so that a change deep in a Kubernetes secret is known as one. Too much is hidden on purpose: of the 176,000 lines of this repository 1,112, of which 840 in a lock file and in these rules and their tests. It is told not to open such files, and claude is forbidden to read the usual ones; codex could still. Fakes only. Never with a real claude or codex. Codex's costs aren't known |
| Any agent, as data (`core/src/agents.rs`, `daemon/src/agents.rs`): a name nobody knows never breaks a list or a chat, code asks for abilities. 14 agents that speak the Agent Client Protocol are described from their own documentation, plus the user's own (a program and a list of arguments, for chats or only for a terminal) | **None of the 14 was ever run by us**; `tried_at` says what was, on this computer. Left out: Cursor, Factory Droid, OpenHands (no command to rely on in their pages) |
| Chats with agents that speak the protocol (`crates/runner-acp`, `daemon/src/acp.rs`), versions 1 and 2: text, tools, diffs, plans, models, modes, going on later, cancel, and its questions. "Can edit" says yes to files inside the project only, "plan only" needs a mode of the agent's that reads; everything else waits for the user | Stand-in agent only, also a hostile one, on Windows and Linux. The service itself: Windows, and a WSL box over real ssh, killed while a question waited and after the answer, and a chat moved to the box. Schedules with one are untested |
| The screens for them (`app/src/agents.rs`, `asks.rs`, `picker.rs`, `pages/settings/agents.rs`): a picker you type in, the ones here first and the last used on top, the others under "More" with what is missing; controls follow what an agent can do; its questions above the message box (Alt Y once, Alt A for this chat, Alt N no), under "needs you" and as a notification; Settings › Agents with test, add your own and remove; a default per project | Tried on Windows with the stand-in as twelve agents and with only Claude and Codex, Black and Paper, 1440 and 1115 wide: questions answered by key and by button, one asked while the window was in the tray (the notification was printed, not shown), an own agent added, tested and removed, one in a terminal, the lists of a WSL box. Not tried: macOS, a real one of the 14, a question or a chat with one on a box from these screens, a second look, sending a schedule. The card of a box on the Boxes page still names only Claude and Codex |
| Not offered with those agents: crews, a second look (no sandbox Mellifer can hold them in), a spending cap, waiting for a usage limit, PDFs. "Both agents at once" is still Claude and Codex | By design; each is refused with the reason |
| Usage limits in chats: goes on by itself, or hands over to the other agent | Fakes; never hit for real. A codex limit has no reset time, so it is an ordinary failure |
| Ports that open by themselves, with what runs there and an address by name (`daemon/src/ports.rs`, `proxy.rs`, `core/src/ports.rs`) | Real from Windows, to a WSL box: names, a stream, an upgraded connection and a page in Edge; all ssh killed; the daemon frozen for 15 s in place of a sleep. No real dev server (vite, next) and no real sleep tried. On a Mac box a port has no command or name. Servers on this PC, and those WSL already shares, have no name either |
| Renting on Hetzner | Fakes; no server was ever rented |
| Projects, chats and terminals without a crew | Real on Windows: claude chats run in it. Being extended |
| claude and codex installed by npm on Windows (`sys/src/program.rs`): what npm's `.cmd` starts is started directly, for chats, crews and second looks. Any other script is refused, with what to install instead | Starters made by the real npm 10.9 with a fake agent and the real Node: found on the PATH, hostile text, stop. Not with the real claude or codex from npm. pnpm's starters are refused |
| Message box: several lines, images, PDFs and files, `@` files, `/` commands, model and effort, plan mode, waiting messages, both agents at once | Real on Windows with claude and codex. Ctrl+V of an image and drag and drop are untested by hand. No dictation |
| Tabs and split panes in a project (`app/src/panes.rs`, `layout.rs`): several chats, terminals, browsers and histories, up to 6 panes, back after a restart | Tried on Windows with a fake claude: two chats answering side by side, dragging tabs and dividers, the keys. A browser tab lists what is served and opens it in your own browser; it shows no pages. Not run on macOS or Linux |
| Coming back (`app/src/away.rs`, `inbox.rs`, `daemon/src/ends.rs`): unread chats marked in the sidebar and on tabs, kept over restarts; "While you were away" after 15 minutes; the inbox (`I`, and `mellifer inbox`) | Real on Windows with a fake claude, one chat on a WSL box. Goals in it were written into the test database, no crew ran |
| Notifications, a count on the taskbar button and the tray icon (`sys/src/desktop_windows.rs`) | Windows only. Notifications were shown; **clicking one was never tried, and nobody has looked at the count**. Debug builds print them unless `MELLIFER_NOTIFY` is set |
| The service is gone or stuck: said in the status bar, with a button to start it | Real on Windows: killed, frozen, back by itself; what was typed stayed |
| Right-click menus (`app/src/context.rs`) | Real on Windows. A copy item writes the clipboard; that click is untested |
| Keyboard (`app/src/keys.rs`, `pages/shortcuts.rs`): one table binds every key and fills Settings > Keyboard shortcuts, the `?` sheet, the palette and the key caps. Any key can be changed, with a question when it is taken, reset of one or all, and Undo; kept in `keys.json` | Real on Windows: keys pressed through the `bench` build, a key changed, taken from another command, reset, brought back with Undo, used. Not run on macOS |
| Palette finds every command, project, chat and setting, also with a typo | Real on Windows, ranking by unit test |
| Terminal: find in the scrollback, Ctrl+click on links and paths, a question before pasting several lines, copy on select (off by default), underline kinds, strikethrough, emoji and wide characters (`app/src/term_find.rs`, `term_links.rs`, `term.rs`) | Real on Windows with Command Prompt. Not tried: opening a web link, the clipboard itself, links to files on boxes. A file opens at its top, not at the line. A double underline is lost on Windows |
| Menus with icons and arrow keys, the new palette (`app/src/overlay.rs`), deleting with a 7-second Undo (`app/src/toast.rs`, `projects.rs`) | Real on Windows: menu, search, delete and Undo tried in the running app. Arrow keys in menus only by unit test |
| Claude and Codex marks instead of CC and CX (`agent_logo` in `app/src/view.rs`), also on each model in the picker | Real on Windows |
| Old chats' costs corrected (store migration 8): they had counted claude's running total once per answer | Real on Windows, plus a unit test |
| New design (`docs/DESIGN_PLAN.md`): one top row, names-first sidebar, crew pages hidden until there is a crew, launcher with the comb (`app/src/launcher.rs`), Send/Stop button, side panel closed until wanted, bundled fonts, dense terminal with drawn block characters | Real on Windows: every live screen looked at, Send, Stop, Continue and Edit my message tried. A second jury's 14 fixes are in (`docs/screenshots/app-*.png`). Ctrl+N/B/L and Ctrl+Shift+E/P not tried. macOS and Linux not looked at |
| App on Windows: own title bar, notification area | Being finished |
| File editor in the app | Tried on Windows: edit, save, changes on disk by others. On boxes too, see the next row |
| Files of projects on boxes: Files, Changes with diffs, the editor, `@`, Download, and files dropped on a chat or a terminal there (`daemon/src/box_files.rs`, `crates/keep/src/files.rs`, `app/src/transfers.rs`, `box_files.rs`) | Real from Windows to a WSL box with a fake claude: odd names, 50 MB both ways with the connection cut twice, saves cut in the middle, a file changed meanwhile, no helper on the box. The drop itself was only simulated (`--attach`). Without the helper only `@` and sending work. No helper for Mac boxes |
| Chats from a phone's browser (`daemon/src/phone.rs`, `core/src/phone.rs`, `app/src/pages/phone.rs`), off until switched on in Settings › Phone: what needs you, reading while it is written, sending, stopping, starting a chat | Tried on Windows with a fake claude, a chat on a WSL box included, in headless Edge at phone size and on 127.0.0.1 only (`MELLIFER_PHONE_HERE=1` offers just that). Turned on, paired, removed and turned off from the app; the QR code read back from a picture of it. One test for each security rule (`daemon/tests/phone.rs`). Reviewed; the 7 problems found are fixed. On the local network it is for one network (its router's hardware address, `sys/src/net.rs`): read for real on Windows and in WSL, never on a Mac; no change of network was tried. A PC whose address is on a Hyper-V switch is not offered. On the local network a cookie that was read there still works: only Tailscale prevents that. **Not tried: a real phone, iOS Safari, a real Tailscale or local network address, what the Windows firewall asks.** No notifications: the phone has to look |
| Search in all chats (`store/src/library.rs`, SQLite FTS5; `app/src/pages/search.rs`), Ctrl+Shift+F or the rail: as you type, the words marked, jump to the place | Tried on Windows with fakes. Only what was said is searched, not tool output. Chats from before are read in once, in the background |
| Saved prompts with `{{blanks}}`, for one project or all, from `/`, the palette and their page | Tried on Windows with a fake claude: write, fill in, use, delete, Undo |
| Project settings: standing instructions, default agent and model, named commands in a terminal (`core/src/found.rs`, `app/src/library.rs`) | Tried on Windows and on a WSL box over ssh, with fakes. Commands from package.json, make, just, cargo and compose are only offered; if the file changed since, you are shown both and asked. Files that take precedence, override files and the tools' own settings count too. Files these include or call aren't watched |
| Speed (`crates/bench`, `docs/SPEED.md`): one command measures start, idle, frames, typing, the terminal and the service with a made-up agent. Long chats build only what is on screen | Each pane is a view of its own, so an answer draws only its pane, and words fade in with any number of them. Measured on one Windows PC, the six answers with a few builds running beside them. Missed so far: 8 ms a frame with six answers at once (99 % in 9 to 10, half in 4, about 100 frames a second; before 19 to 27, 12 and 51), a start under 300 ms (322), idle CPU of about 0 % (0.6 % of one core: gpui wakes the window at every refresh) |
| New chat from an earlier message, for both agents (`daemon/src/library.rs`) | Tried on Windows with a fake claude. The new chat gets the conversation as text, because neither CLI documents a way back to an earlier message; files stay as they are now |
| Ask both: Claude and Codex side by side, plan only, then keep one | Tried on Windows with fakes. The other chat is deleted, with Undo |
| Export a chat as Markdown, copy one answer | The text is tested and was read. **Not clicked: the save dialog and the copy button** (they take focus and the clipboard) |
| Schedules (`daemon/src/schedules.rs`, `app/src/pages/schedules.rs`): once, on days or on repeat, pause, a cap in dollars, off after 3 failures in a row | Tried on Windows with a fake claude: a missed one is sent once when the service is back. The cap covers every answer of the chat, also after a usage limit. It needs Claude: Codex reports no cost. **Not tried: over a real night, a sleeping computer, a change to summer time** |
| Agent replies as markdown | Tried on Windows with a fake claude: code, tables, links, streaming |

## Last test runs (2026-12-26)

- Windows: the whole workspace passes (656 tests), clippy clean.
- Linux (WSL; everything but the app and `ui`): all pass, `lifecycle.rs` included. The box tests
  bring their own stand-ins for `bwrap` and `socat`; claude's real sandbox on a box is not tested.
- macOS: **not run since the Windows port and the chats were added.**

## Not verified on Windows

- No crew goal has run with a real `claude`: only chats have.
- Stopping a real `claude` run with Ctrl-C (tested with `ping -t` only).
- An agent on a box, started from Windows.

## Demo only

The app shows these with `--demo`; live they are hidden or replaced by what the daemon knows.

- Ship: conflict radar, merge train, cost by person
- Review: risk scores and approving a change
- Tasks: GitHub, Linear and Slack issues (live lists the crews' own tasks)
- Access: secret broker (live lists denials and sandbox rules)
- Team: people and invites. Settings: notifications, team, plugins. The phone
  app (live: Settings › Phone, pages in the phone's own browser)
- Swarm: confidence scores

## Known gaps

- Chats and crew runs resumed before the cost fix keep their too high totals.
- Sandboxed workers have **no network**, so `npm install` or a first `cargo build` fails. Needs an
  allowed-domains setting per crew, off by default.
- On native Windows claude has no sandbox: workers and the proof command run with the user's own
  access. A box avoids that.
- CI runs only the box parts on Linux, not the daemon.
- Crew runs load the user's own hooks, plugins and MCP servers; a hook that rewrites commands can
  get the lead denied. Undecided: `--setting-sources`.
- Proof on a PR is the test output only. The plan also promises a screenshot or recording.
- A daemon restart while Hetzner is still creating a server loses track of it, and it keeps
  costing money (find it by the `mellifer=1` label).
- Approving a single command from the app needs a permission bridge; today it is denied and listed.
- `docs/screenshots/` predates the prototype's change to a black palette and the live screens
  built since. All pairs need retaking.
- The live screens left the prototype's layout on purpose on 2026-12-26 (`docs/DESIGN_PLAN.md`: one
  top row, sidebar, launcher, message box). `docs/prototype.html` has the new colours, not yet the
  new layout.
- `prototype.html` in the root is an old copy. `docs/prototype.html` is the one to match.

- Found in the security review of the service and the tunnels, and left as they are:
  - An automatic forward takes the same port here as on the box when it is free. A bad box can so
    stand in for a local server that isn't running (a database on 5432). Asking first, or only
    names, would end that.
  - Cookies are shared by all ports of `localhost`, so a page from a forward sees those of local
    apps. The names (`*.localhost`) don't.
  - The phone page over a plain LAN is HTTP: others in that network can read along. Tailscale
    is encrypted.
  - A package of work from a box has no size limit on its way to this computer's disk.

## Next, in this order

1. Commit the work in the tree. Everything since `340d7e0` is uncommitted: 60+ files,
   the whole Windows port and the chats included.
2. Run one small real goal on Windows end to end: plan, workers, merge, proof, PR with `gh`. Stop
   and resume it once on the way.
3. Allowed domains per crew, so real repositories can install and build.
4. The day-30 gate on a real repository, overnight.
5. Retake the screenshot pairs and fix what differs.

Not before day 90: teams and SSO, plugins, Linear and Slack, billing for tokens.
