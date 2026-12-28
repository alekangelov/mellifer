# Speed

Measured on a quiet PC: nothing was being built, and only the usual programs were open.

2026-12-26 18:38, 5 runs, build 340d7e0-dirty. AMD Ryzen 7 5800X 8-Core Processor, 16 threads, 69 GB, Windows 11 Pro. Load while measuring: 7 % of all cores before the last run ended.

## Run it yourself

```sh
cargo run --release --target-dir target/bench -p mellifer-bench -- --runs 5
```

It needs git and a screen. It builds Mellifer in `target/bench`, copies the programs to a temporary folder and
runs them with a home of their own. The agent is the benchmark itself, writing a made-up answer: nothing is sent
or paid, and a Mellifer you have open is not touched. Windows open and close; leave them alone.
`--others` also measures `claude` and `codex` if you have them, without sending a prompt. `--only frames,start`
measures a part, `--out file.json` keeps every run. Every run counts: the tables show the median, the lowest and
the highest.

## Against the aims

| Aim | Measured | Reached? |
|---|---:|---|
| Window usable in under 300 ms, warm | 322 ms | **no** |
| Idle CPU of the app about 0 % (under 0.5 % of one core), 1 chat | 0.63 % | **no** |
| 99 % of frames under 8 ms: one answer | 3.88 ms | yes |
| The same: scrolling 5,000 items | 2.99 ms | yes |
| The same: an answer in a chat of 5,000 items | 4.81 ms | yes |
| The same: six answers at once | 24.7 ms | **no** |
| Service under 20 MB in RAM, 10 chats | 10.4 MB | yes |

- **Start:** most of it passes before Mellifer can draw anything, above all while the graphics driver makes its
  device.
- **Idle CPU:** the UI toolkit wakes the window at every refresh of the screen, also when nothing changes or the
  window is hidden. Mellifer draws no frame then (see "nothing happens" below).
- **Six answers at once:** news of one chat builds the whole window again, not only its pane. With three or more
  answers on screen it comes less often, and words don't fade in. A view for each pane is the next step.

## Reading changes

Scrolling a change of 7,700 lines in the Changes screen, 1440x900, release build, measured by hand (`diff` and
`scroll` of the `bench` feature), not by the tool above. One run of 8 s each while little else ran:

| | One column | Side by side |
|---|---:|---:|
| frames a second | 120 /s | 120 /s |
| drawing a frame, median | 2.9 ms | 3.1 ms |
| drawing a frame, 99 % | 6.3 ms | 7.2 ms |

With other builds using the whole processor, 99 % rose to 12 to 38 ms. Measure again on a quiet machine.

## Storing what agents say

Every event an agent writes is stored, and the service holds its one database lock while it does. Since the
evening of 2026-12-26 that no longer waits for the disk, except for events with a cost. **Measured on a busy
PC**, a small program calling the store, 1,000 events a run, three runs before and after in turns:

| Median of a run | Before | After |
|---|---:|---:|
| text of an answer | 4.8 to 9.5 ms | 0.26 ms |
| result of a tool | 2.2 to 4.6 ms | 0.07 to 0.11 ms |

About one text in a hundred still takes 9 ms. If the whole computer loses power, the last events can be missing;
a crash of the service loses nothing. Not measured again on a quiet PC. The time to read a chat or the state of
everything showed no clear difference.

## Against the agents' own screens

Mellifer runs `claude` and `codex` underneath. **An answer can't come faster than theirs**, and while agents work
their memory comes on top of Mellifer's, as with anything else that runs them. What differs is what stays when
nobody works: Mellifer keeps no agent running for an idle chat (the tables count them), a terminal window keeps one.

|  | Mellifer | `claude` 2.1.358 | `codex` 0.179.0 |
|---|---:|---:|---:|
| Size on disk | 81 MB, and it needs one of the others | 329 MB | 406 MB |
| Start to the first screen | 304 ms | 216 ms | 302 ms |
| Idle CPU, of one core | 0.63 % | 0.00 % | 0.00 % |
| Idle memory of its own, 1 chat | 98.9 MB | 168 MB | 22.6 MB |
| The same, 10 chats (or 10 windows) | 111 MB | about 1681 MB (calculated) | about 226 MB (calculated) |

- `claude` was at its question whether to trust the folder, `codex` at its question about an update. Nothing was
  answered, so neither had a session open; with one they may need more.
- Ten windows are ten times one window, not measured.
- Where a number of theirs is lower than Mellifer's, they win there.

## Against other apps

Only what the projects publish themselves, read on 2026-12-26; nothing was installed or measured. A download is
packed, so its size is **not** comparable with Mellifer's unpacked programs. Mellifer has no installer yet.

| | Published download | Source |
|---|---|---|
| T3 Code 0.1.18 | Windows 435.9 MB, macOS arm64 248.2 MB, Linux 268.0 MB | [release](https://github.com/pingdotgg/t3code/releases/tag/v0.1.18), 2026-12-26 |
| Orca 1.4.323 | Windows 274.1 MB, macOS arm64 339.1 MB, Linux 354.3 MB | [release](https://github.com/stablyai/orca/releases/tag/v1.4.323), 2026-12-25 |

We found no published start times, memory or frame times of either.

## What changed on 2026-12-26

"Before" is one run while other builds ran on the same PC, and already had a few of the changes. "Now" also has other work of
that day. Read it as the size of the difference, not as proof.

|  | Before | Now |
|---|---:|---:|
| First frame, service running | 1525 ms | 304 ms |
| An answer streams in, median frame | 13.8 ms | 2.32 ms |
| The same, 99 % | 49.8 ms | 3.88 ms |
| Scrolling 5,000 items, median frame | 530 ms | 1.52 ms |
| An answer streams into 5,000 items, median frame | 345 ms | 2.44 ms |
| Opening a chat of 5,000 items | 2052 ms | 125 ms |
| The state of everything, from the service | 7.78 ms | 0.23 ms |
| Service, until it answers | 344 ms | 15.0 ms |
| App and service, memory of their own, 10 chats, 6 on screen | 156 MB | 111 MB |

What did it: only the messages near the screen are built (`app/src/feed.rs`); an answer being written is parsed
from its last block on; news wakes the window, which used to ask 30 times a second; a font that doesn't exist is no
longer looked for at the start (0.6 s on Windows); the service has indexes for the sums it needs each second; what
a shell prints wakes the window, which used to look at intervals.

Link-time optimisation was tried: programs about 4 % smaller, a much longer build, and no gain in speed that stood
out from the noise. It is off. `panic = "abort"` is off for safety: one failed task must not end the service and
every agent with it.

## An agent that stays between messages (2026-12-27, fakes only)

From sending to the agent having the message, with a pretend agent that starts in about a millisecond
(`daemon/tests/talk.rs`, `how_long_a_message_takes`), Linux in WSL, while other builds ran on the PC: about 10 ms at
best, both with a process for each message and with one that stays. On Windows, just as busy, 40 to 60 ms, both ways. **So nothing of our own became faster.** What a
process that stays saves is the agent's own start and its reading of the session. That is not measured: the only
real figures are the starts until the first screen above, 216 ms for `claude` and 302 ms for `codex`, and those are
another way of starting. Time it with the real ones before saying anything about it.

It costs memory while it waits: `claude` had 168 MB of its own at rest. That is why at most 3 stay.

## Found, not done yet (2026-12-27)

From reading the code, most useful first. Nothing here has been timed.

- **Git holds up the answer:** the thread that reads a chat also runs up to five git calls every 5 s
  (`app/src/live.rs`, `changes::load`), once for each pane, probably also in the tray. Give it a thread of its own.
- **Git on the service's four threads:** `prepare_cwd` and `save_work` in `daemon/src/exec.rs` need `spawn_blocking`.
- **Changes while an agent works:** each stored event starts the look at the folder again, about 12 git calls
  (`look` in `daemon/src/review.rs`). Those starts also make edits show up soon, so measure both.
- **Changes of a goal:** 9 git calls every 3 s for commits that can't change (`goal_place`).
- **A key in the message box, the editor or a terminal** draws the whole window (`composer_changed`, `editor.rs`,
  `tabs.rs`), and a focused editor does so at each blink. Use `redraw`.
- **History tab** builds every row at each batch of words (`tabs.rs`). Use `uniform_list`.
- **The model is copied whole** for each batch of words (`publish` and `poll` in `app/src/live.rs`). Use `Arc`.
- **Merging** hashes each task's whole folder up to four times (`commit_all` in `crates/worktree`).
- **The first frame is drawn twice:** the settings are read after the window opens (`app/src/pages/mod.rs`).
- **Pictures are stored twice** in the database. It does get smaller now when chats are deleted (`store/src/shrink.rs`).

The benchmark has no pictures, no big tool results and no big database, so it can't show any of that yet.

## What must not get worse

Ordinary tests without a clock, so they don't fail on a slow machine:

- the service's sums use their indexes (`crates/store`)
- a chat's events are read once, and nothing new wakes nobody (`app/src/live.rs`)
- a new message leaves the heights of the others alone (`app/src/feed.rs`)
- an answer only grows while it is written, so it isn't parsed again (`app/src/markdown.rs`)

## Not measured

- macOS and Linux. All of this is one Windows PC.
- A first start after the PC was switched on. "New copy" is a program Windows has not run yet, not a cold disk.
- Real agents, real networks, chats on boxes.
- Memory after days of use, and on the graphics card.
- The keyboard and the screen themselves: "key to frame" begins when the app gets the key and ends when the frame
  is handed to the graphics card.
- Terminal speed goes through Windows' own console layer. "Thrown away" is what that layer allows by itself.

## All numbers

"Memory of its own" is private memory; "in RAM" includes what is shared with other programs. CPU is in per cent of
one core, not of the whole processor. A frame's time is what the window's thread needs for it.

### Size on disk

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| mellifer-app | 65.2 MB | 65.2 to 65.2 | 1 |
| melliferd | 13.4 MB | 13.4 to 13.4 | 1 |
| mellifer | 2.29 MB | 2.29 to 2.29 | 1 |

### Start, until the window can be used

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| new copy, no service yet: first frame | 588 ms | 578 to 602 | 5 |
| new copy, no service yet: with your chats | 615 ms | 612 to 637 | 5 |
| service not running: first frame | 307 ms | 301 to 322 | 5 |
| service not running: with your chats | 328 ms | 324 to 346 | 5 |
| service running: first frame | 304 ms | 297 to 311 | 5 |
| service running: with your chats | 322 ms | 318 to 330 | 5 |

### Idle, 1 chat

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| app: CPU, of one core | 0.63 % | 0.16 to 1.41 | 5 |
| app: memory in RAM | 82.4 MB | 82.2 to 95.1 | 5 |
| app: memory of its own | 96.6 MB | 96.4 to 97.3 | 5 |
| service: CPU, of one core | 0.00 % | 0.00 to 0.15 | 5 |
| service: memory in RAM | 9.29 MB | 9.22 to 9.64 | 5 |
| service: memory of its own | 2.32 MB | 2.25 to 2.39 | 5 |
| both: memory of their own | 98.9 MB | 98.7 to 99.7 | 5 |
| agents running | 0.00  | 0.00 to 0.00 | 5 |

### Idle, 10 chats, 6 of them on screen, window closed to the tray

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| app: CPU, of one core | 0.16 % | 0.00 to 0.62 | 5 |
| app: memory in RAM | 98.5 MB | 98.1 to 98.7 | 5 |
| app: memory of its own | 115 MB | 115 to 115 | 5 |
| service: CPU, of one core | 0.00 % | 0.00 to 0.16 | 5 |
| service: memory in RAM | 9.98 MB | 9.94 to 10.0 | 5 |
| service: memory of its own | 3.37 MB | 3.20 to 3.40 | 5 |
| both: memory of their own | 118 MB | 118 to 119 | 5 |
| agents running | 0.00  | 0.00 to 0.00 | 5 |

### Idle, 10 chats, 6 of them on screen

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| app: CPU, of one core | 0.78 % | 0.47 to 1.25 | 5 |
| app: memory in RAM | 93.1 MB | 92.7 to 93.5 | 5 |
| app: memory of its own | 108 MB | 108 to 108 | 5 |
| service: CPU, of one core | 0.15 % | 0.00 to 0.16 | 5 |
| service: memory in RAM | 10.4 MB | 10.3 to 10.4 | 5 |
| service: memory of its own | 3.60 MB | 3.51 to 3.62 | 5 |
| both: memory of their own | 111 MB | 111 to 112 | 5 |
| agents running | 0.00  | 0.00 to 0.00 | 5 |

### Frames: nothing happens

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| frames a second | 0.00 /s | 0.00 to 0.00 | 5 |

### Frames: an answer streams in, all effects on

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| frames a second | 117 /s | 117 to 117 | 5 |
| drawing a frame, median | 2.32 ms | 2.31 to 2.55 | 5 |
| drawing a frame, 99 % | 3.88 ms | 3.79 to 4.58 | 5 |
| drawing a frame, worst | 4.70 ms | 4.27 to 4.93 | 5 |
| with handing it to the GPU, 99 % | 3.96 ms | 3.87 to 4.66 | 5 |
| between two frames, 99 % | 9.73 ms | 9.68 to 9.87 | 5 |
| drawing, share of the window's thread | 27.9 % | 27.6 to 30.4 | 5 |

### Opening a chat with a long history

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| 5,000 items, until drawn | 125 ms | 121 to 126 | 5 |
| what it holds | 3.41 MB | 3.41 to 3.41 | 5 |

### Frames: scrolling a chat of 5,000 items

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| frames a second | 117 /s | 116 to 117 | 5 |
| drawing a frame, median | 1.52 ms | 1.50 to 1.95 | 5 |
| drawing a frame, 99 % | 2.99 ms | 2.93 to 3.76 | 5 |
| drawing a frame, worst | 4.05 ms | 3.81 to 4.86 | 5 |
| with handing it to the GPU, 99 % | 3.05 ms | 3.00 to 3.85 | 5 |
| between two frames, 99 % | 9.54 ms | 9.49 to 9.88 | 5 |
| drawing, share of the window's thread | 19.2 % | 19.0 to 23.1 | 5 |

### Frames: an answer streams into the chat of 5,000 items

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| frames a second | 117 /s | 116 to 117 | 5 |
| drawing a frame, median | 2.44 ms | 2.39 to 2.95 | 5 |
| drawing a frame, 99 % | 4.81 ms | 3.95 to 4.88 | 5 |
| drawing a frame, worst | 5.45 ms | 4.58 to 5.78 | 5 |
| with handing it to the GPU, 99 % | 4.91 ms | 4.03 to 5.01 | 5 |
| between two frames, 99 % | 9.81 ms | 9.79 to 10.1 | 5 |
| drawing, share of the window's thread | 31.1 % | 28.8 to 35.3 | 5 |

### Frames: six answers stream in, three over three

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| frames a second | 48.4 /s | 48.3 to 50.3 | 5 |
| drawing a frame, median | 13.2 ms | 12.0 to 13.8 | 5 |
| drawing a frame, 99 % | 24.7 ms | 22.5 to 25.5 | 5 |
| drawing a frame, worst | 27.6 ms | 23.7 to 29.3 | 5 |
| with handing it to the GPU, 99 % | 24.9 ms | 22.7 to 25.7 | 5 |
| between two frames, 99 % | 40.7 ms | 37.7 to 43.1 | 5 |
| drawing, share of the window's thread | 67.9 % | 62.9 to 68.5 | 5 |

### Frames: the swarm page of the demo

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| frames a second | 40.2 /s | 39.8 to 40.6 | 5 |
| drawing a frame, median | 2.91 ms | 2.36 to 3.06 | 5 |
| drawing a frame, 99 % | 4.20 ms | 3.73 to 4.99 | 5 |
| drawing a frame, worst | 5.01 ms | 3.85 to 5.35 | 5 |
| with handing it to the GPU, 99 % | 4.67 ms | 4.07 to 5.35 | 5 |
| between two frames, 99 % | 44.1 ms | 43.5 to 44.4 | 5 |
| drawing, share of the window's thread | 12.4 % | 10.1 to 12.8 | 5 |

### Frames: all animations at once, with 20 helpers

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| frames a second | 44.2 /s | 42.0 to 53.2 | 5 |
| drawing a frame, median | 2.54 ms | 1.97 to 2.63 | 5 |
| drawing a frame, 99 % | 3.44 ms | 2.79 to 3.67 | 5 |
| drawing a frame, worst | 3.80 ms | 2.93 to 3.87 | 5 |
| with handing it to the GPU, 99 % | 3.62 ms | 2.89 to 3.85 | 5 |
| between two frames, 99 % | 26.6 ms | 25.9 to 27.0 | 5 |
| drawing, share of the window's thread | 11.2 % | 10.9 to 11.6 | 5 |

### From a key to the frame that shows it

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| a short chat, median | 6.06 ms | 5.87 to 6.28 | 5 |
| a short chat, 99 % | 9.93 ms | 9.51 to 10.8 | 5 |
| a chat of 5,000 items, median | 6.91 ms | 6.25 to 7.57 | 5 |
| a chat of 5,000 items, 99 % | 10.5 ms | 9.10 to 11.5 | 5 |

### Frames: a terminal prints 200,000 lines

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| frames a second | 54.6 /s | 53.8 to 55.3 | 5 |
| drawing a frame, median | 3.11 ms | 2.96 to 3.61 | 5 |
| drawing a frame, 99 % | 4.71 ms | 4.08 to 5.58 | 5 |
| drawing a frame, worst | 4.97 ms | 4.19 to 5.65 | 5 |
| with handing it to the GPU, 99 % | 4.86 ms | 4.19 to 5.70 | 5 |
| between two frames, 99 % | 18.5 ms | 18.3 to 19.2 | 5 |
| drawing, share of the window's thread | 16.9 % | 16.5 to 19.8 | 5 |

### Terminal: 200,000 lines, through a real shell

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| until the last line is in the window | 1.70 s | 1.68 to 1.73 | 5 |
| a second | 9.37 MB | 9.23 to 9.50 | 5 |
| a second, if what it prints is thrown away | 13.2 MB | 13.1 to 13.6 | 5 |

### The service

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| start, until it answers | 15.0 ms | 14.9 to 15.3 | 5 |
| the least it can be asked, median | 0.02 ms | 0.02 to 0.02 | 5 |
| the least it can be asked, 99 % | 0.03 ms | 0.03 to 0.03 | 5 |
| the state of everything, median | 0.23 ms | 0.23 to 0.24 | 5 |
| the state of everything, 99 % | 0.34 ms | 0.33 to 0.36 | 5 |
| what is new in a chat, median | 3.80 ms | 3.76 to 4.44 | 5 |
| what is new in a chat, 99 % | 4.89 ms | 4.62 to 5.49 | 5 |
| without the app: CPU, of one core | 0.00 % | 0.00 to 0.00 | 5 |
| without the app: memory in RAM | 12.3 MB | 12.2 to 12.6 | 5 |
| without the app: memory of its own | 5.46 MB | 5.29 to 5.61 | 5 |

### Claude Code

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| size on disk | 329 MB | 329 to 329 | 5 |
| `--version` | 25.5 ms | 24.7 to 30.7 | 5 |
| start, until its first screen is drawn | 216 ms | 212 to 220 | 5 |
| that screen, idle: CPU, of one core | 0.00 % | 0.00 to 0.47 | 5 |
| that screen, idle: memory in RAM | 173 MB | 173 to 174 | 5 |
| that screen, idle: memory of its own | 168 MB | 163 to 171 | 5 |

### Codex

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| size on disk | 406 MB | 406 to 406 | 5 |
| `--version` | 24.8 ms | 23.1 to 64.0 | 5 |
| start, until its first screen is drawn | 302 ms | 297 to 330 | 5 |
| that screen, idle: CPU, of one core | 0.00 % | 0.00 to 0.00 | 5 |
| that screen, idle: memory in RAM | 47.8 MB | 47.7 to 47.9 | 5 |
| that screen, idle: memory of its own | 22.6 MB | 22.5 to 22.8 | 5 |
