# The mockup: what the app must look like

Source: `docs/prototype.html` (Library: `mellifer/prototype.html`). It is a working HTML
prototype: click through it. The default view at 1440×900 is described below; build that first,
then the other views the prototype has (Project, Goal, Swarm, Review, Ship, Boxes, Usage, Audit,
Settings, the ⌘K palette and the keyboard-shortcut sheet).

The first attempt matched only the colours and fonts and was rejected: no icon rail, no boxes
tree, no session tabs, no decision cards, no composer, no files panel, no status bar. Match the
**structure** first, then the details.

## Design tokens (from the prototype's CSS)

| Token | Default theme | Use |
|---|---|---|
| `--bg` | #0B0B0A | window background, icon rail |
| `--pan` | #131312 | panels |
| `--rai` | #1A1A19 | raised surfaces, cards |
| `--hi` | #232321 | hover, selected row |
| `--line` | #262624 | hairlines |
| `--line2` | #323230 | stronger borders |
| `--ink` | #F2F2EE | primary text |
| `--ink2` | #D4D4CE | secondary text |
| `--mute` | #A8A8A2 | muted text |
| `--dim` | #8F8F89 | dim text, meta |
| `--sage` | #F5A524 | accent: working, chosen. The user picks it in Settings |
| `--sageb` | #2A1C06 | accent background, mixed from the accent |
| (none) `GOOD` | #6CC58C | healthy or done, the same with every accent |
| `--red` | #E59C90 | error, tests red |
| `--redb` | #2C1A17 | error background |

Other themes in the prototype: a blue-black one (bg #0A0D14, pan #10141D, rai #151A25, hi #1E2533,
line #1F2633) and "honey" (bg #0F0C08, pan #15110B, rai #1C170F, hi #272015, line #2A2318,
line2 #3A3021, accent #E8C27A).

Type: Inter for UI (body 14px/1.5; common sizes 13.5, 13, 12.5, 12px), JetBrains Mono for
session names, paths, branches, key/value tables and the status bar. Radii: 8, 10, 12, 14px.
Easing: out cubic-bezier(.16,1,.3,1), in cubic-bezier(.4,0,1,1), spring cubic-bezier(.34,1.3,.64,1).

Reference capture of the default view: `docs/screenshots/prototype-session-view.png` (if missing,
take it yourself from prototype.html at 1440×900).

## The default view, left to right

1. **Icon rail** (~60px, darkest bg): app logo at top; icons for Sessions (active), Inbox,
   Review (badge "6"), Ship/PRs, Boxes, Team, Usage, Access/secrets, Audit; at the bottom phone,
   keyboard shortcuts, settings, avatar "A".
2. **Sidebar** (~270px): org name "Acme Labs" + "+" button; a search field "Search or run… ⌘K";
   a highlighted button "4 sessions need you  [N]"; then a **Boxes tree**:
   box (e.g. `alek-mac` "this Mac", `gpu-box` "RTX PRO 6000…", `build-box` "CPU · 20%",
   `web-box` "Work Pro") → project folder (e.g. `api-server` with a count) → sessions as
   monospace names (`fix-auth-redirect`) with a right-aligned state ("needs you", "ready",
   "working", "tests red") and a small status dot. Collapsible with chevrons. "No agents yet" for empty boxes.
3. **Main panel** (rounded, raised card on the bg, ~760px):
   - Top: **session tabs** like a browser/editor (`● fix-auth-redirect ×`, `+`).
   - Breadcrumb line in mono: `gpu-box / api-server · Claude Opus`; on the right `↑ Open PR`,
     avatars of who's on it, `Split`.
   - The **conversation**: tool calls as compact rows (`✓ Bash  pnpm test auth   14 passed`),
     agent prose, inline code chips, and **decision cards** ("Requires approval · waiting 6m 12s",
     title, explanation, a key/value table in mono, two side-by-side boxes "If you approve" /
     "If you deny", buttons "A Hold to approve once", "D Deny", "Always allow on api-server…",
     "Inspect request").
   - **Composer** at the bottom: rounded box "Message this agent", with a model picker chip
     ("Claude Code · Claude Opus · High"), "Swarm", attach, mic, "Enter…", and a mono chip
     "worktree · mellifer/…".
4. **Right panel** (~340px): view switcher at the very top-right as a segmented control
   **Session | Project | Goal | Swarm**; under it tabs **Conversation | Terminal | Browser | History 6**;
   an icon toolbar (branch, files, comments badge 2, checklist, PRs badge 1, info); a **Files tree**
   of the worktree (`Files  mellifer/fix-auth-redirect`) with M/A git markers and dimmed ignored folders.
5. **Status bar** along the bottom: `● 2 boxes online  2 working  4 need you  7 ports  $9.51 today`
   on the left; `melliferd 0.4.2 · gpu-box 41 ms · build-box 63 ms` on the right.

## Board (not in the prototype)

`app/src/pages/board.rs`: every chat and goal of all projects as one card. Rail, `G K`, the palette, "N working" in
the status bar. `mellifer-app --demo --page board`.

- **Lanes:** Needs you, Working, Ready to review, Done (the last 7 days). `core/src/board.rs` works them out from
  the inbox's own list, so both always agree. Cards can't be dragged.
- **Card:** state, title, agent (or the team icon for a goal), project and box, one line of why it is there, what
  the tests said, then time, tasks, files and cost. What isn't known is left out.
- **Clicks:** a card opens its chat, or the crew of its goal. Buttons: Answer, Try again, Resume, Raise, Stop,
  Pause, Changes, Open PR, Mark as done. A question is answered in its chat, where all of it can be read, never
  on the card. Right-click: the menu of the chat.
- **Narrow:** a lane is never under 224px; the lanes scroll sideways.

## Changes (not in the prototype)

`app/src/pages/changes/`, beside the demo's Review page. A tab of a chat, also beside it, or a page
for a goal. Opened by "N changes", under the last answer, the changes list, a goal, the palette, `D`
(`Shift D`: beside the chat). `mellifer-app --demo --page changes`.

- **Bar:** Last answer | This chat | Last commit, what is left ("14 of 60 left"), "Do the tests
  notice?", "Ask Codex to look", "Commit…", one column or two, `···`. Narrow: what doesn't fit is in `···`.
- **Files:** name, folder, a mark for what stands out, a pencil for comments, +/−. Read ones get a tick.
- **Top:** what the agent said about tests against what ran, then what stands out. Never a score
  and never "safe"; with nothing found it says that the rules only catch some things.
- **Parts:** a gold bar at the one the keys are about; Why, Comment, Undo, Seen in its line. Words
  that changed have a stronger colour, moved lines are quiet. Marks in the scrollbar: white for
  what stands out, gold for comments.
- **Bottom:** the keys, or "Send 2 comments to Claude" as soon as there are any.

## Agents (not in the prototype)

- **Picker** in the message box: agents on the left, the last used first, with a box to type in when
  there are more than two; "More (14)" for those that aren't here, greyed. On the right the models and the
  effort, or "As it is set up", or what is missing and how to get it. A line when there is no sandbox.
- **Marks:** ours, a letter in a tinted cell. Only Claude and Codex have their own.
- **Still running: npm run dev** with **Stop** is a line above the box while something the agent started goes on after
  its answer. While it answers, the line has no Stop: the one in the box stops all.
- **What it may do** is a button beside the agent: "Can edit", "Asks first" (shield), "Plan only", each with a line in
  its menu that says what it means for this agent. Anything but the first is tinted. Shift+Tab takes the next one.
  Codex on Windows itself has no "Asks first". Where it is set all the same, a line above the box (shield) says why and
  that it is on "Plan only".
- **Menus** list five agents, then "More agents…".
- **A question** stands above the message box: who wants what and in which shell, the command or the diff as it is, what the agent
  says about it, then "Allow once", "Always in this chat" and more if offered, "Don't allow", "No, and say why…". The folder and the
  computer stand below the command, and for a build or test one line that it runs the project's own code. White, like all that waits. When it is longer than the card, "49 more lines below"
  and "Show more" stand under it, and the yeses are pale until its end was on screen. In a low pane
  the title scrolls too and that line moves beside the buttons. After an agent that died with a
  message a line says so, with "Send it again".
- **Costs** are left out where an agent doesn't tell them, never $0.00.
- **Settings › Agents & models:** the default, then per computer or box what was found, what works with it
  and when it was used; one row opens to the program, version, what it can't do, Test and Sign in.

## Mapping Mellifer data onto it

- **Boxes tree**: today there is one box, this Mac. Show it as `<hostname>` "this Mac", with
  crews as the folder level (crew name + repo) and runs as sessions. Rented boxes come later.
- **Session names**: use the worker branch slug (`2-task-1`) or the task title in mono.
- **State labels**: queued → "queued", running → "working", stopped → "needs you",
  failed → "tests red"/"failed", succeeded → "ready" (or "merged" when the goal's PR exists).
- **Decision cards**: map permission denials and failed/stopped runs to cards ("Retry", "Resume",
  "Open terminal"). Real approvals need a permission-prompt bridge later (`--permission-prompts host`).
- **Goal view** (right switcher "Goal"): the crew chat + goal progress belong here, not in the
  right panel by default.
- **Not like the prototype, on purpose (the user's choice, 2026-12-26):** Conversation, Terminal,
  Browser and History are not fixed labels on the right. Each is a tab of the project, as many as
  you like, in panes that split right and down.
- **Terminal tab**: an alacritty_terminal pane sized to the panel (not a fixed 100×30).
- **Status bar**: from `status` (running, queued, needs-you count, today's spend).
