# Market: agents on remote boxes

Researched 2026-12-26 from the projects' own repositories, docs and issue trackers. Star counts and
issue numbers move; check before quoting. Corrected 2026-12-27. The whole comparison is in `RACE.md`. Nothing here was tested by running the other apps.

## Who else does this

| Tool | Built with | Remote boxes | What users complain about |
|---|---|---|---|
| Orca (MIT, ~214k stars) | Electron | Best of the rivals: agents outlive the connection. Installs a server with its own Node; no fallback without it. Ports are found, but you click to forward | Windows freezes of 5-20 s (#57994, fixes under way), tunnel stays down after ~100 s (#62305), one worktree on screen (#8377), "the only missing feature" is ports (#28037) |
| T3 Code (~112k stars) | Electron | Downloads a 198 MB runtime to the box | Stuck on "Reconnecting" (#66217), full access by default, processes left on Windows |
| Hermes Agent (Nous) | Its own agent | A gateway | Gateway reliability (#143547), busy when idle |
| Claude Desktop over SSH | Electron | A helper survives; ports by hand | Tasks stop when the sign-in there expires |
| Paseo, Emdash | | Closest in scope to us | |
| cmux | Native | | Mac only |
| Conductor | | | Mac only; bought by Meta, goes on |
| Paradev (was Superset) | | | No Windows |

## What people ask for and don't get

1. Work on a box that a bad connection, a sleeping laptop or an app update can't end.
2. Ports that just work, including servers that listen on `::1` only.
3. Going on when a usage limit hits.
4. Moving a running piece of work between machines, uncommitted files included.
5. A phone client that reaches a box behind the PC.
6. Several accounts. Vendor terms not checked; not planned.

## Where Mellifer stands

| Need | Mellifer | State |
|---|---|---|
| Survive a lost connection | A 0.6 MB helper installs itself; output continues at the exact byte, typing is kept | Works, from Windows to a Linux box |
| Survive a restart of the app or its service | Chats and terminals on boxes go on and are picked up again | Works |
| Ports | Open by themselves, on Windows too | Works, by name: `shop.localhost:1355` |
| Move work | "Send to <box>" and "Bring to this computer", also in the middle of an answer | Works |
| Usage limit | Goes on by itself when the limit is back, or one click hands over to the other agent | Tests only; never hit for real |
| Weight | Native Rust, no Electron, no Node on the box | |
| Phone | A page for the phone's browser, and messages by Telegram or ntfy | Tests only; no real phone yet |
| Mac box | Plain ssh: no helper for macOS yet, so a lost connection ends the work there | Gap |

## Rules we took from this

- Never leave the user on "Reconnecting" without saying that the work goes on.
- Setting up a box must not be able to get stuck: one file, named by its content, moved into place whole.
- Never write over changes on the other machine: put the work on a branch and say so.
- Safe defaults: `auto` permission mode, not full access.
