# Speed

**Provisional.** Measured while other builds ran on the same machine. The numbers are to be taken again on a
quiet one with the command below, and this page replaced.

2026-12-26 18:00, 5 runs, build 340d7e0-dirty. AMD Ryzen 7 5800X 8-Core Processor, 16 threads, 69 GB, Windows 11 Pro. Load while measuring: 8 % of all cores before the last run ended.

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
| Window usable in under 300 ms, warm | 325 ms | **no** |
| Idle CPU of the app about 0 % (under 0.5 % of one core), 1 chat | 0.62 % | **no** |
| 99 % of frames under 8 ms: one answer | 4.28 ms | yes |
| The same: scrolling 5,000 items | 3.14 ms | yes |
| The same: an answer in a chat of 5,000 items | 4.49 ms | yes |
| The same: six answers at once | 25.6 ms | **no** |
| Service under 20 MB in RAM, 10 chats | 10.1 MB | yes |

- **Start:** most of it passes before Mellifer can draw anything, above all while the graphics driver makes its
  device.
- **Idle CPU:** the UI toolkit wakes the window at every refresh of the screen, also when nothing changes or the
  window is hidden. Mellifer draws no frame then (see "nothing happens" below).
- **Six answers at once:** news of one chat builds the whole window again, not only its pane. With three or more
  answers on screen it comes less often, and words don't fade in. A view for each pane is the next step.

## Against the agents' own screens

Mellifer runs `claude` and `codex` underneath. **An answer can't come faster than theirs**, and while agents work
their memory comes on top of Mellifer's, as with anything else that runs them. What differs is what stays when
nobody works: Mellifer keeps no agent running for an idle chat (the tables count them), a terminal window keeps one.

|  | Mellifer | `claude` 2.1.358 | `codex` 0.179.0 |
|---|---:|---:|---:|
| Size on disk | 81 MB, and it needs one of the others | 329 MB | 406 MB |
| Start to the first screen | 305 ms | 214 ms | 313 ms |
| Idle CPU, of one core | 0.62 % | 0.00 % | 0.00 % |
| Idle memory of its own, 1 chat | 98.5 MB | 164 MB | 22.7 MB |
| The same, 10 chats (or 10 windows) | 111 MB | about 1637 MB (calculated) | about 227 MB (calculated) |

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

"Before" is one run on the same busy machine and already had a few of the changes. "Now" also has other work of
that day. Read it as the size of the difference, not as proof.

|  | Before | Now |
|---|---:|---:|
| First frame, service running | 1525 ms | 305 ms |
| An answer streams in, median frame | 13.8 ms | 2.36 ms |
| The same, 99 % | 49.8 ms | 4.28 ms |
| Scrolling 5,000 items, median frame | 530 ms | 1.55 ms |
| An answer streams into 5,000 items, median frame | 345 ms | 2.52 ms |
| Opening a chat of 5,000 items | 2052 ms | 123 ms |
| The state of everything, from the service | 7.78 ms | 0.23 ms |
| Service, until it answers | 344 ms | 14.9 ms |
| App and service, memory of their own, 10 chats, 6 on screen | 156 MB | 111 MB |

What did it: only the messages near the screen are built (`app/src/feed.rs`); an answer being written is parsed
from its last block on; news wakes the window, which used to ask 30 times a second; a font that doesn't exist is no
longer looked for at the start (0.6 s on Windows); the service has indexes for the sums it needs each second; what
a shell prints wakes the window, which used to look at intervals.

Link-time optimisation was tried: programs about 4 % smaller, a much longer build, and no gain in speed that stood
out from the noise. It is off. `panic = "abort"` is off for safety: one failed task must not end the service and
every agent with it.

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
| new copy, no service yet: first frame | 598 ms | 580 to 630 | 5 |
| new copy, no service yet: with your chats | 622 ms | 611 to 656 | 5 |
| service not running: first frame | 310 ms | 302 to 333 | 5 |
| service not running: with your chats | 330 ms | 322 to 355 | 5 |
| service running: first frame | 305 ms | 299 to 308 | 5 |
| service running: with your chats | 325 ms | 318 to 329 | 5 |

### Idle, 1 chat

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| app: CPU, of one core | 0.62 % | 0.47 to 0.94 | 5 |
| app: memory in RAM | 82.3 MB | 82.1 to 94.7 | 5 |
| app: memory of its own | 96.3 MB | 95.8 to 96.7 | 5 |
| service: CPU, of one core | 0.00 % | 0.00 to 0.16 | 5 |
| service: memory in RAM | 9.29 MB | 9.18 to 9.65 | 5 |
| service: memory of its own | 2.28 MB | 2.17 to 2.34 | 5 |
| both: memory of their own | 98.5 MB | 98.0 to 99.0 | 5 |
| agents running | 0.00  | 0.00 to 0.00 | 5 |

### Idle, 10 chats, 6 of them on screen, window closed to the tray

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| app: CPU, of one core | 0.47 % | 0.31 to 0.62 | 5 |
| app: memory in RAM | 98.4 MB | 98.0 to 98.6 | 5 |
| app: memory of its own | 115 MB | 115 to 115 | 5 |
| service: CPU, of one core | 0.00 % | 0.00 to 0.15 | 5 |
| service: memory in RAM | 9.95 MB | 9.89 to 10.1 | 5 |
| service: memory of its own | 3.42 MB | 3.11 to 3.47 | 5 |
| both: memory of their own | 118 MB | 118 to 119 | 5 |
| agents running | 0.00  | 0.00 to 0.00 | 5 |

### Idle, 10 chats, 6 of them on screen

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| app: CPU, of one core | 0.78 % | 0.15 to 1.57 | 5 |
| app: memory in RAM | 92.7 MB | 92.0 to 92.9 | 5 |
| app: memory of its own | 107 MB | 107 to 108 | 5 |
| service: CPU, of one core | 0.16 % | 0.00 to 0.47 | 5 |
| service: memory in RAM | 10.1 MB | 10.1 to 10.4 | 5 |
| service: memory of its own | 3.54 MB | 3.45 to 3.71 | 5 |
| both: memory of their own | 111 MB | 110 to 112 | 5 |
| agents running | 0.00  | 0.00 to 0.00 | 5 |

### Frames: nothing happens

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| frames a second | 0.00 /s | 0.00 to 0.00 | 5 |

### Frames: an answer streams in, all effects on

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| frames a second | 117 /s | 117 to 117 | 5 |
| drawing a frame, median | 2.36 ms | 2.34 to 2.61 | 5 |
| drawing a frame, 99 % | 4.28 ms | 4.17 to 4.51 | 5 |
| drawing a frame, worst | 5.16 ms | 4.67 to 5.40 | 5 |
| with handing it to the GPU, 99 % | 4.38 ms | 4.26 to 4.61 | 5 |
| between two frames, 99 % | 9.92 ms | 9.77 to 9.98 | 5 |
| drawing, share of the window's thread | 28.7 % | 28.4 to 30.9 | 5 |

### Opening a chat with a long history

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| 5,000 items, until drawn | 123 ms | 119 to 126 | 5 |
| what it holds | 3.41 MB | 3.41 to 3.41 | 5 |

### Frames: scrolling a chat of 5,000 items

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| frames a second | 117 /s | 117 to 117 | 5 |
| drawing a frame, median | 1.55 ms | 1.54 to 1.59 | 5 |
| drawing a frame, 99 % | 3.14 ms | 3.02 to 3.40 | 5 |
| drawing a frame, worst | 3.74 ms | 3.73 to 4.62 | 5 |
| with handing it to the GPU, 99 % | 3.21 ms | 3.09 to 3.47 | 5 |
| between two frames, 99 % | 9.53 ms | 9.42 to 9.68 | 5 |
| drawing, share of the window's thread | 19.7 % | 19.7 to 20.4 | 5 |

### Frames: an answer streams into the chat of 5,000 items

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| frames a second | 117 /s | 117 to 117 | 5 |
| drawing a frame, median | 2.52 ms | 2.46 to 2.66 | 5 |
| drawing a frame, 99 % | 4.49 ms | 4.11 to 5.32 | 5 |
| drawing a frame, worst | 5.92 ms | 4.63 to 6.47 | 5 |
| with handing it to the GPU, 99 % | 4.62 ms | 4.20 to 5.45 | 5 |
| between two frames, 99 % | 9.99 ms | 9.80 to 10.4 | 5 |
| drawing, share of the window's thread | 30.5 % | 29.6 to 34.4 | 5 |

### Frames: six answers stream in, three over three

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| frames a second | 48.4 /s | 47.0 to 49.6 | 5 |
| drawing a frame, median | 13.8 ms | 12.4 to 14.5 | 5 |
| drawing a frame, 99 % | 25.6 ms | 23.4 to 26.4 | 5 |
| drawing a frame, worst | 26.8 ms | 25.1 to 28.4 | 5 |
| with handing it to the GPU, 99 % | 25.8 ms | 23.6 to 26.7 | 5 |
| between two frames, 99 % | 41.2 ms | 38.8 to 42.4 | 5 |
| drawing, share of the window's thread | 69.2 % | 64.3 to 69.7 | 5 |

### Frames: the swarm page of the demo

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| frames a second | 40.1 /s | 39.6 to 40.4 | 5 |
| drawing a frame, median | 2.96 ms | 2.47 to 2.97 | 5 |
| drawing a frame, 99 % | 4.29 ms | 3.90 to 4.87 | 5 |
| drawing a frame, worst | 5.21 ms | 4.53 to 5.64 | 5 |
| with handing it to the GPU, 99 % | 4.80 ms | 4.30 to 5.17 | 5 |
| between two frames, 99 % | 44.3 ms | 43.8 to 44.5 | 5 |
| drawing, share of the window's thread | 12.5 % | 10.6 to 12.8 | 5 |

### Frames: all animations at once, with 20 helpers

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| frames a second | 42.5 /s | 41.3 to 49.9 | 5 |
| drawing a frame, median | 2.64 ms | 2.09 to 2.81 | 5 |
| drawing a frame, 99 % | 3.79 ms | 3.44 to 3.99 | 5 |
| drawing a frame, worst | 3.90 ms | 3.67 to 4.77 | 5 |
| with handing it to the GPU, 99 % | 4.00 ms | 3.64 to 4.17 | 5 |
| between two frames, 99 % | 26.9 ms | 26.5 to 26.9 | 5 |
| drawing, share of the window's thread | 11.5 % | 11.2 to 11.7 | 5 |

### From a key to the frame that shows it

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| a short chat, median | 6.67 ms | 5.55 to 7.67 | 5 |
| a short chat, 99 % | 10.6 ms | 9.87 to 11.4 | 5 |
| a chat of 5,000 items, median | 6.32 ms | 5.69 to 7.00 | 5 |
| a chat of 5,000 items, 99 % | 10.6 ms | 10.4 to 11.5 | 5 |

### Frames: a terminal prints 200,000 lines

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| frames a second | 54.6 /s | 54.3 to 55.1 | 5 |
| drawing a frame, median | 3.38 ms | 3.05 to 3.75 | 5 |
| drawing a frame, 99 % | 4.77 ms | 4.41 to 4.98 | 5 |
| drawing a frame, worst | 5.01 ms | 4.58 to 5.36 | 5 |
| with handing it to the GPU, 99 % | 4.93 ms | 4.56 to 5.13 | 5 |
| between two frames, 99 % | 18.9 ms | 18.5 to 19.2 | 5 |
| drawing, share of the window's thread | 19.0 % | 16.9 to 20.1 | 5 |

### Terminal: 200,000 lines, through a real shell

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| until the last line is in the window | 1.72 s | 1.68 to 1.75 | 5 |
| a second | 9.26 MB | 9.11 to 9.50 | 5 |
| a second, if what it prints is thrown away | 13.4 MB | 13.1 to 13.6 | 5 |

### The service

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| start, until it answers | 14.9 ms | 14.5 to 15.5 | 5 |
| the least it can be asked, median | 0.02 ms | 0.02 to 0.02 | 5 |
| the least it can be asked, 99 % | 0.03 ms | 0.02 to 0.03 | 5 |
| the state of everything, median | 0.23 ms | 0.23 to 0.24 | 5 |
| the state of everything, 99 % | 0.34 ms | 0.32 to 0.35 | 5 |
| what is new in a chat, median | 3.89 ms | 3.55 to 4.54 | 5 |
| what is new in a chat, 99 % | 4.94 ms | 4.74 to 5.73 | 5 |
| without the app: CPU, of one core | 0.00 % | 0.00 to 0.00 | 5 |
| without the app: memory in RAM | 12.4 MB | 12.0 to 12.6 | 5 |
| without the app: memory of its own | 5.48 MB | 5.34 to 5.68 | 5 |

### Claude Code

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| size on disk | 329 MB | 329 to 329 | 5 |
| `--version` | 25.1 ms | 24.1 to 26.8 | 5 |
| start, until its first screen is drawn | 214 ms | 205 to 216 | 5 |
| that screen, idle: CPU, of one core | 0.00 % | 0.00 to 0.31 | 5 |
| that screen, idle: memory in RAM | 173 MB | 173 to 174 | 5 |
| that screen, idle: memory of its own | 164 MB | 158 to 170 | 5 |

### Codex

| | Median | Lowest to highest | Runs |
|---|---:|---:|---:|
| size on disk | 406 MB | 406 to 406 | 5 |
| `--version` | 23.7 ms | 22.9 to 63.9 | 5 |
| start, until its first screen is drawn | 313 ms | 295 to 321 | 5 |
| that screen, idle: CPU, of one core | 0.00 % | 0.00 to 0.00 | 5 |
| that screen, idle: memory in RAM | 47.9 MB | 47.7 to 47.9 | 5 |
| that screen, idle: memory of its own | 22.7 MB | 22.3 to 22.7 | 5 |
