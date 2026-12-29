# Speed

Measured on a quiet PC: nothing was being built, and only the usual programs were open.

2026-12-28 09:11, 3 runs, build d95fd27 with the changes of that day. AMD Ryzen 7 5800X 8-Core Processor, 16 threads, 69 GB, Windows 11 Pro. Load while measuring: 3 % of all cores before the last run ended. The frames, except the terminal's, were measured again later that day, also 3 runs, after the animations began to follow the screen.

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
| Window usable in under 300 ms, warm | 306 ms | **no** |
| Idle CPU of the app about 0 % (under 0.5 % of one core), 1 chat | 0.16 %, up to 0.94 % | mostly |
| 99 % of frames under 8 ms: one answer | 2.47 ms | yes |
| The same: scrolling 5,000 items | 3.63 ms | yes |
| The same: an answer in a chat of 5,000 items | 2.61 ms | yes |
| The same: six answers at once | 8.43 ms | **no**, just |
| Service under 20 MB in RAM, 10 chats | 14.6 MB | yes |

- **Start:** most of it passes before Mellifer can draw anything, above all while the graphics driver makes its
  device.
- **Idle CPU:** the UI toolkit wakes the window at every refresh of the screen, also when nothing changes or the
  window is hidden. Mellifer draws no frame then (see "nothing happens" below).
- **Six answers at once:** each pane is a view of its own by now, so an answer draws only its pane. The worst frame
  took 10.7 ms. An earlier run that day gave 7.58 ms, and the version before 9.34 ms: it is close to the aim, not safely
  under it.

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
| Size on disk | 107 MB, and it needs one of the others | 329 MB | 406 MB |
| Start to the first screen | 306 ms | 208 ms | 295 ms (132 to 303) |
| Idle CPU, of one core | 0.16 % | 0.16 % | 0.00 % |
| Idle memory of its own, 1 chat | 104 MB, 107 MB with the service | 173 MB | 23.6 MB |
| The same, 10 chats (or 10 windows) | 121 MB with the service | about 1734 MB (calculated) | about 236 MB (calculated) |

- `claude` was at its question whether to trust the folder, `codex` at its first screen or its question about an update. Nothing was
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

## What changed on 2026-12-28

The old and the new programs in turns on the same quiet PC, with the same corrected clock:

|  | Before | Now | |
|---|---:|---:|---:|
| Opening a chat of 5,000 items | 83 ms | 37 ms | 2.3 times as fast |
| What is new in a chat, from the service | 3.8 ms | 2.2 ms | 1.7 times as fast |
| The service without the app, memory of its own | 6.2 MB | 3.8 MB | 1.6 times less |

What did it: the service passes on the events it stored without building them again; the app reads a long chat over
several connections at once, and no longer pauses while you wait for a chat you clicked. The full run below gave
41 ms and 1.67 ms for the first two.

**120 frames a second while answers stream in, one or six (108 and 109 before).** That is all this screen can show. The
honeycomb waited 15 ms between two frames, meant as 60 a second; on a screen of 120 Hz it came to every third refresh,
40 a second. Now it moves at each refresh. With every animation at once that costs about 30 % of one core, 14 % before.
The swarm page of the demo stays at about 40, on purpose.

**The aim was four times, and nothing got there.** Start and the app's memory did not change beyond the noise.
Making the graphics driver's device takes about 200 ms and 50 MB on this PC in a program that does nothing
else, so a start in 80 ms or an app in 30 MB is not possible while the graphics card draws. A faster memory
allocator (mimalloc) was tried and taken out: the app then needed 50 to 90 MB more.

Wrong here until today: memory was counted in MiB and called MB, so all of it was 5 % too low (older numbers on this
page are corrected). The clocks for opening a chat, for "with your chats" and for the start of the service measured
in steps of 5 to 16 ms. The size on disk was out of date. So compare with older tables only roughly.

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
| App and service, memory of their own, 10 chats, 6 on screen | 164 MB | 116 MB |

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
real figures are the starts until the first screen above, 208 ms for `claude` and 295 ms for `codex`, and those are
another way of starting. The real claude is timed in the next part.

It costs memory while it waits: `claude` had 173 MB of its own at rest. That is why at most 3 stay.

## First word: a ready claude here and one in a terminal (2026-12-29)

From Enter to the answer's first word, each time after 10 minutes of pause. Claude 2.1.358 with haiku and medium
effort, both sides in the same small folder, three chats and three terminals, taking turns. The question was a sum.
Build 925aa43, Windows, 3 to 16 % load while an answer was measured.

| | Runs | Median | Middle half | Lowest to highest |
|---|---:|---:|---:|---:|
| Mellifer | 15 | 0.78 s | 0.74 to 0.86 | 0.70 to 1.10 |
| `claude` in a terminal | 15 | 0.77 s | 0.73 to 0.81 | 0.71 to 0.87 |

**No clear difference in the median, but Mellifer varies more:** it was faster in 7 of 15 pairs, and its three slowest
answers (0.94 to 1.10 s) were slower than any of the terminal's. All three came in the first round, where claude thought
for 31 to 48 tokens before it answered; in the other rounds it didn't. Why is not known.

- Somebody used the PC during 6 of the pairs. With only the 9 others: 0.78 and 0.77 s, the same.
- Of our 0.78 s about 0.04 s pass before claude has the message, 0.06 s in claude before it asks its model, and 0.6
  to 0.8 s until the model answers.
- Drawing is counted on neither side: here the word has reached a client that asks every 40 ms, as the app does;
  there it has come out of the program.
- Before 2026-12-27 a message waited about 190 ms for git, which notes how the folder is. Now that happens while the
  message is on its way. With pauses of a few seconds the median went from 0.97 s (4 runs) to 0.72 s (6 runs); the
  terminal had 0.79 and 0.77 s then.
- One model, one folder with one file, short questions, one PC. Codex wasn't measured. In a folder where noting takes
  over 0.35 s, a message still waits for it.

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
- Real agents beyond the first word above, chats on boxes.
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
| mellifer-app | 73.8 MB | 73.8 to 73.8 | 1 |
| melliferd | 27.5 MB | 27.5 to 27.5 | 1 |
| mellifer | 5.69 MB | 5.69 to 5.69 | 1 |

### Start, until the window can be used

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| new copy, no service yet: first frame | 571 ms | 565 to 582 | 3 |
| new copy, no service yet: with your chats | 643 ms | 636 to 650 | 3 |
| service not running: first frame | 311 ms | 309 to 311 | 3 |
| service not running: with your chats | 311 ms | 309 to 311 | 3 |
| service running: first frame | 306 ms | 305 to 307 | 3 |
| service running: with your chats | 306 ms | 305 to 307 | 3 |

### Idle, 1 chat

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| app: CPU, of one core | 0.16 % | 0.00 to 0.94 | 3 |
| app: memory in RAM | 90.8 MB | 90.4 to 91.0 | 3 |
| app: memory of its own | 104 MB | 104 to 104 | 3 |
| service: CPU, of one core | 0.00 % | 0.00 to 0.00 | 3 |
| service: memory in RAM | 13.4 MB | 13.4 to 28.4 | 3 |
| service: memory of its own | 3.39 MB | 3.37 to 3.47 | 3 |
| both: memory of their own | 107 MB | 107 to 108 | 3 |
| agents running | 0.00  | 0.00 to 0.00 | 3 |

### Idle, 10 chats, 6 of them on screen, window closed to the tray

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| app: CPU, of one core | 0.15 % | 0.00 to 0.31 | 3 |
| app: memory in RAM | 108 MB | 107 to 108 | 3 |
| app: memory of its own | 125 MB | 124 to 125 | 3 |
| service: CPU, of one core | 0.15 % | 0.00 to 0.16 | 3 |
| service: memory in RAM | 14.5 MB | 14.4 to 14.5 | 3 |
| service: memory of its own | 4.59 MB | 4.50 to 4.64 | 3 |
| both: memory of their own | 129 MB | 129 to 130 | 3 |
| agents running | 0.00  | 0.00 to 0.00 | 3 |

### Idle, 10 chats, 6 of them on screen

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| app: CPU, of one core | 0.15 % | 0.00 to 3.59 | 3 |
| app: memory in RAM | 102 MB | 102 to 102 | 3 |
| app: memory of its own | 117 MB | 116 to 118 | 3 |
| service: CPU, of one core | 0.00 % | 0.00 to 0.16 | 3 |
| service: memory in RAM | 14.6 MB | 14.5 to 14.7 | 3 |
| service: memory of its own | 4.76 MB | 4.65 to 4.81 | 3 |
| both: memory of their own | 121 MB | 121 to 123 | 3 |
| agents running | 0.00  | 0.00 to 0.00 | 3 |

### Frames: nothing happens

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| frames a second | 0.00 /s | 0.00 to 0.00 | 3 |

### Frames: an answer streams in, all effects on

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| frames a second | 120 /s | 120 to 120 | 3 |
| drawing a frame, median | 1.32 ms | 1.30 to 1.34 | 3 |
| drawing a frame, 99 % | 2.47 ms | 2.44 to 2.56 | 3 |
| drawing a frame, worst | 2.96 ms | 2.92 to 3.11 | 3 |
| with handing it to the GPU, 99 % | 2.72 ms | 2.66 to 2.81 | 3 |
| between two frames, 99 % | 10.2 ms | 10.2 to 10.3 | 3 |
| drawing, share of the window's thread | 15.5 % | 15.5 to 16.1 | 3 |

### Opening a chat with a long history

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| 5,000 items, until drawn | 41.1 ms | 39.7 to 44.3 | 3 |
| what it holds | 3.41 MB | 3.41 to 3.41 | 3 |

### Frames: scrolling a chat of 5,000 items

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| frames a second | 120 /s | 120 to 120 | 3 |
| drawing a frame, median | 1.76 ms | 1.73 to 1.87 | 3 |
| drawing a frame, 99 % | 3.63 ms | 3.41 to 3.75 | 3 |
| drawing a frame, worst | 4.92 ms | 4.83 to 5.80 | 3 |
| with handing it to the GPU, 99 % | 4.00 ms | 3.65 to 4.13 | 3 |
| between two frames, 99 % | 9.66 ms | 9.64 to 9.90 | 3 |
| drawing, share of the window's thread | 23.0 % | 22.4 to 24.1 | 3 |

### Frames: an answer streams into the chat of 5,000 items

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| frames a second | 120 /s | 120 to 120 | 3 |
| drawing a frame, median | 1.38 ms | 1.31 to 1.49 | 3 |
| drawing a frame, 99 % | 2.61 ms | 2.40 to 2.78 | 3 |
| drawing a frame, worst | 3.54 ms | 3.00 to 3.97 | 3 |
| with handing it to the GPU, 99 % | 2.84 ms | 2.68 to 2.97 | 3 |
| between two frames, 99 % | 10.5 ms | 10.2 to 10.6 | 3 |
| drawing, share of the window's thread | 16.4 % | 15.7 to 17.4 | 3 |

### Frames: six answers stream in, three over three

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| frames a second | 120 /s | 120 to 120 | 3 |
| drawing a frame, median | 3.17 ms | 3.14 to 3.32 | 3 |
| drawing a frame, 99 % | 8.43 ms | 7.80 to 8.59 | 3 |
| drawing a frame, worst | 10.7 ms | 10.1 to 12.4 | 3 |
| with handing it to the GPU, 99 % | 8.85 ms | 8.17 to 8.93 | 3 |
| between two frames, 99 % | 13.1 ms | 13.0 to 13.2 | 3 |
| drawing, share of the window's thread | 41.1 % | 40.3 to 42.6 | 3 |

### Frames: the swarm page of the demo

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| frames a second | 40.1 /s | 39.6 to 40.2 | 3 |
| drawing a frame, median | 2.84 ms | 2.70 to 2.85 | 3 |
| drawing a frame, 99 % | 6.19 ms | 5.50 to 6.38 | 3 |
| drawing a frame, worst | 8.46 ms | 5.81 to 9.88 | 3 |
| with handing it to the GPU, 99 % | 6.49 ms | 5.87 to 6.98 | 3 |
| between two frames, 99 % | 44.8 ms | 43.9 to 44.9 | 3 |
| drawing, share of the window's thread | 9.16 % | 8.91 to 9.60 | 3 |

### Frames: all animations at once, with 20 helpers

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| frames a second | 120 /s | 120 to 120 | 3 |
| drawing a frame, median | 1.52 ms | 1.52 to 1.55 | 3 |
| drawing a frame, 99 % | 2.23 ms | 2.20 to 2.45 | 3 |
| drawing a frame, worst | 3.53 ms | 3.41 to 4.66 | 3 |
| with handing it to the GPU, 99 % | 2.69 ms | 2.68 to 2.92 | 3 |
| between two frames, 99 % | 9.59 ms | 9.28 to 10.2 | 3 |
| drawing, share of the window's thread | 18.7 % | 18.6 to 19.2 | 3 |

### From a key to the frame that shows it

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| a short chat, median | 6.86 ms | 6.32 to 7.08 | 3 |
| a short chat, 99 % | 10.8 ms | 9.72 to 10.8 | 3 |
| a chat of 5,000 items, median | 7.31 ms | 6.52 to 7.49 | 3 |
| a chat of 5,000 items, 99 % | 11.0 ms | 10.5 to 11.2 | 3 |

### Frames: a terminal prints 200,000 lines

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| frames a second | 54.7 /s | 54.3 to 54.9 | 3 |
| drawing a frame, median | 2.64 ms | 2.63 to 2.69 | 3 |
| drawing a frame, 99 % | 3.66 ms | 3.47 to 3.89 | 3 |
| drawing a frame, worst | 3.86 ms | 3.76 to 3.95 | 3 |
| with handing it to the GPU, 99 % | 4.00 ms | 3.60 to 4.08 | 3 |
| between two frames, 99 % | 24.2 ms | 24.1 to 24.6 | 3 |
| drawing, share of the window's thread | 14.6 % | 14.6 to 14.8 | 3 |

### Terminal: 200,000 lines, through a real shell

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| until the last line is in the window | 1.61 s | 1.60 to 1.62 | 3 |
| a second | 9.91 MB | 9.85 to 9.98 | 3 |
| a second, if what it prints is thrown away | 13.2 MB | 12.2 to 13.9 | 3 |

### The service

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| start, until it answers | 15.9 ms | 15.7 to 16.5 | 3 |
| the least it can be asked, median | 0.02 ms | 0.02 to 0.02 | 3 |
| the least it can be asked, 99 % | 0.03 ms | 0.03 to 0.04 | 3 |
| the state of everything, median | 0.20 ms | 0.20 to 0.20 | 3 |
| the state of everything, 99 % | 0.28 ms | 0.28 to 0.29 | 3 |
| what is new in a chat, median | 1.67 ms | 1.63 to 1.97 | 3 |
| what is new in a chat, 99 % | 2.21 ms | 2.16 to 2.53 | 3 |
| without the app: CPU, of one core | 0.00 % | 0.00 to 0.00 | 3 |
| without the app: memory in RAM | 13.5 MB | 13.4 to 13.6 | 3 |
| without the app: memory of its own | 3.98 MB | 3.85 to 4.03 | 3 |

### Claude Code

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| size on disk | 329 MB | 329 to 329 | 3 |
| `--version` | 23.7 ms | 23.2 to 32.5 | 3 |
| start, until its first screen is drawn | 208 ms | 208 to 209 | 3 |
| that screen, idle: CPU, of one core | 0.16 % | 0.00 to 0.31 | 3 |
| that screen, idle: memory in RAM | 167 MB | 167 to 167 | 3 |
| that screen, idle: memory of its own | 173 MB | 172 to 180 | 3 |

### Codex

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| size on disk | 406 MB | 406 to 406 | 3 |
| `--version` | 26.2 ms | 23.1 to 29.0 | 3 |
| start, until its first screen is drawn | 295 ms | 132 to 303 | 3 |
| that screen, idle: CPU, of one core | 0.00 % | 0.00 to 0.15 | 3 |
| that screen, idle: memory in RAM | 50.1 MB | 50.1 to 52.5 | 3 |
| that screen, idle: memory of its own | 23.6 MB | 23.5 to 24.4 | 3 |
