# Boxes: the simplest design that works

A box is any machine Mellifer can reach with the user's own `ssh`: a rented
Hetzner server, a Linux desktop under the desk, another Mac. No WireGuard, no
inbound ports on the Mac, nothing to install on the box by hand. SSH is already outbound,
encrypted, key-authenticated and on every machine.

## Pieces

| Piece | How | Why this and not something bigger |
|---|---|---|
| Reach a box | `ssh` with the user's own config and agent, `BatchMode=yes`, one ControlMaster socket per box under `~/.mellifer/ssh/` | Mellifer never reads private keys; the user's `~/.ssh/config` and agent do the auth |
| Move code | git over ssh. The Mac pushes the goal's base to a bare repo on the box (`~/.mellifer/repos/<crew>.git`), the worker runs in a worktree there, the Mac fetches the worker branch back | git is already the transport for every other step; merge, proof and PR stay on the Mac unchanged |
| Run an agent | `ssh box -- sh -c 'cd <wt> && echo $$ && exec claude -p …'` streaming stream-json (or `codex app-server` JSON-RPC) over the ssh channel | The runners already parse stdout; only the launcher changes |
| Stop a run | `kill -INT <pid>` over ssh, never SIGTERM, and only if the program with that number began when the wrapper said (`BoxProc`) | Same rule as local runs |
| Ports | `ssh -O forward -L <local>:localhost:<remote>` on the ControlMaster | One command per port, no tunnel daemon |
| Terminal | the app's Terminal tab runs `melliferd box-link term …` in the worker's worktree. The shell runs under a holder on the box, so it survives a lost connection and an app restart. Where the helper doesn't run (a Mac box), it is `ssh -t box` | Same terminal widget |
| Sign-in on the box | the user runs `claude` / `codex` on the box once and signs in there | Hard rule: Mellifer never touches credentials |
| Rent a box | Hetzner Cloud API with the user's own API token, cloud-init installs git, node, `claude` and `codex` (unmodified, from their official installers) and the user's public key | Bring-your-own Hetzner account; a hosted reseller backend can replace this later without changing anything above |

## Connecting your own (`daemon/src/connect.rs`, `core/src/connect.rs`, `core/src/probe.rs`)

- "Connect your own" lists the hosts of `~/.ssh/config` (with its `Include`s): name, address, user and
  port, nothing else. Wildcards and git hosts are left out. The palette has "Connect <host>".
- One `ssh -v` does the whole check. Its debug lines tick off Reach it, Host key and Sign in; the lines
  of the script it runs tick off Shell, Claude, Codex and Git. The box is added only once ssh works.
- `connect::explain` turns ssh's words into one cause and one fix. An unknown host key shows its
  fingerprint and "Trust it", which adds exactly that key to the user's known_hosts. A changed key has
  no such button.
- What is missing gets a button that opens a terminal on the box with the command typed in. The user
  presses Enter. Nothing is typed unless the line looks like a shell prompt.
- Whether someone is signed in is asked of `claude auth status` and `codex login status`; only the
  exit code is used.
- While the Boxes page is on screen each box is asked every 10 s how busy it is, one ssh at a time.

**Your ssh keys stay here.** The service's own connections never forward your ssh-agent or X11, also when your
ssh config says `ForwardAgent yes`: an agent works there with nobody watching, and could use a forwarded key
for any server you can reach. If agents on a box pushed that way before, give the box a deploy key for that
repository, sign in to git there, or push from this computer. Terminals you open on a box yourself still follow
your ssh config.

## Nothing ends with the connection (`crates/keep`)

- `mellifer-box` is one static file of about 0.6 MB. Mellifer copies it to `~/.mellifer/bin/` over the
  user's ssh the first time it is needed; its name holds a hash of its content, so an update never
  replaces a file in use. It listens on no port and nothing runs when nothing is kept.
- On the box, each agent or terminal runs under a *holder* of its own, which writes all output to
  `~/.mellifer/held/<id>/`. Here, `melliferd box-link` runs in place of `ssh`: it connects again by
  itself and asks for the bytes after the last one it has. What was typed meanwhile is sent then.
- A chat's answer goes on while the daemon is off. The next daemon reads it from the start and skips
  the events it has stored. Crew runs use the link too, but are stopped with the daemon as before.
- A login that says nothing for 60 s counts as a lost connection: its ssh is ended and the next one is
  tried. Putting the helper on the box is a call of its own, with 5 minutes.
- Stop frees a chat here in any case: after 1 s without a connection, after 6 s with one. Its own ssh
  ends. The box is told when it can be reached, by a later service too (`daemon/src/late.rs`), and
  before the chat's next message goes there: two agents never write one session.
- A message for a box that can't be reached waits here and goes out by itself, for up to a day over a
  restart of the service. It can't run twice: the box takes each name once, and leaves a mark in
  `~/.mellifer/over/` when a command is over or was stopped before it came. After a day the chat says
  "not sent" and offers to send it. If the box had it, the chat says that a part may be done.
  A refused key or an unknown host key is said at once. Crews and schedules don't wait like this.
- Kept only until the box restarts, or ends the user's processes at logout (`KillUserProcesses=yes`
  without linger). A box that isn't Linux on x86_64 or arm64 gets plain ssh.
- The helpers are built with `scripts/box-helper.sh <target folder>` and must be in `box/` next to
  `melliferd` (or in `MELLIFER_BOX_HELPERS`). Without them everything runs over plain ssh.

## Moving a chat (`crates/keep/src/carry.rs`, `session.move`)

- "Send to <box>" and "Bring to this computer" in a chat's menu. An answer being written is stopped and
  goes on over there. The agent there is a new session that gets the conversation so far.
- The folder's commits, branch and uncommitted files go along through git, and arrive uncommitted.
  What git ignores (`.env`, `node_modules`) stays. The remote's address goes without its password.
- The folder there is `~/mellifer/<name>`, or the one it was in before.
- A folder with changes of its own is never written over: the chat stays, and its work is put there
  on the branch `mellifer/from-<place>`.
- An ignored file that is in the way there counts as such a change, and so does an edit that git was told
  to ignore (`assume-unchanged`, `skip-worktree`). The marks stay.
- A move into a folder with work is done for all files or for none (`keep/src/put.rs`). git makes the new
  files beside the user's, the old ones are moved aside and compared once more, and a new one only gets a
  name that is free. If it fails, all is put back. A file that is not exactly what was there or what we put
  there is never replaced or deleted: it stays, and the copy of what was there is in `kept-<time>` under
  `snapshots/carry/<folder>/` for 30 days. The chat names both.
- A move that was killed is put back at the next look at the folder, when the service starts and when a chat
  there is opened (on a box: at most every 10 minutes). What can't be put back is said in Changes and, once,
  in the chat. If git's side stays (a branch, HEAD, what is staged), Changes says so until the next commit.
- If the service stops during a move, the chat says at the next start that it was cut off. Moving it again
  finds the folder that the first try made.
- Another git that holds a lock is waited for, 5 seconds at most. Then nothing is moved.
- A new folder is made as `.mellifer-new-…` next to its place and gets its name when all is there.
- One move of a folder at a time, on each side: a lock that the system lets go of when a process ends. Another
  one waits up to 60 seconds. Two chats of one folder end up in the same new folder; a chat of another project
  that wanted the same name is told to move again.
- What is staged arrives staged, also when the file on disk is another one.
- Files that git-lfs keeps go along with their content. Without git-lfs on the other computer, or without
  the content here, the move is refused before it starts, with their names.
- Edits that git was told to ignore, and repositories inside this one, stay behind. The chat names them and
  isn't moved; moving it once more goes on without them.
- A project of more than 20 GB, or one that the disk has no room for, isn't moved. Both ends stay as they are.
- What moves need to know, and the snapshots of a chat's folder, are in `~/.mellifer/snapshots/`, here and
  on the box, never in the repository. They go with the chat. Only the user can read them.
- A repository with a filter of its own (git-crypt) is refused: its files would travel unencrypted.
- git runs with hooks, the repository's filters and every other command from its config turned off.
- Work from a box that could start programs here is stopped before a file is touched (`keep/src/starts.rs`):
  new, changed or deleted files in the agents' folders (`.claude`, `.codex`, `.agents`, ...), `.mcp.json`,
  `opencode.json` and the like, and scripts that these name. It looks at the files, at what is staged and at
  the last commit. The chat stays on the box and names the files. If the folder is here already, the work
  is put on a branch in it. Moving the chat here once more allows exactly these files, once.
- The yes to files here, before an agent starts, can be given by any program that runs as you, so also by an agent
  without a sandbox. Mellifer can't prevent that. It notes who says that they answered, and a yes that isn't the
  app's is shown in the chat.
- What the move doesn't see: a script that the settings name in another way than by its full file name; files that
  are only in older commits; what an agent runs because it decides to, such as the project's tests. A move
  from one box to another isn't stopped.
- Needs a git repository with a commit, and not a shallow one. New files over 500 MB are refused.

## Files (`crates/keep/src/files.rs`, `daemon/src/box_files.rs`)

- Files, Changes, the editor and Download work for a project on a box through the helper there. Only files
  in the project's folder are read or written; git's own files and sign-in files never are.
- A save goes only over the version that was opened. The old file stays whole if the connection is cut.
- What the user undoes in a folder on a box is kept in `~/.mellifer/undo/`, for 30 days, so that it can
  be brought back. Only the box's user can read it.
- A file dropped on a chat or a terminal goes to `~/.mellifer/uploads/`, which is emptied after 30 days.
  Images and short text stay inside the message.
- An upload or download goes on where it was after a cut.

## Always on (`daemon/src/homes.rs` and `homes/`, `app/src/home.rs`)

**The decision (2026-12-27).** Work given to a box has to go on while the user's computer is off.

1. The box runs a whole `melliferd` of its own, not a helper: schedules, goals, chats, the gate and
   messages to the phone are the same code there as here.
2. It has its own database, in `~/.mellifer/home` on the box. Nothing is synced between two
   databases, so nothing can disagree. The price: a project belongs to one of the two.
3. It is a systemd user service (`mellifer-home.service`) that also runs with nobody signed in. Without
   systemd it is a plain process that starts again when this computer connects, and Mellifer says so.
4. No port is opened there. This computer's service keeps one ssh per home, which runs
   `melliferd pipe`: requests go in as lines, answers come out. The box never calls us.
5. The home gets a window of its own ("on hz1"): the same app, talking to a socket in
   `~/.mellifer/homes/<box>` that hands its calls to that ssh. `mellifer --on <box> …` does the same.
6. That socket trusts the box with nothing here: only answers count, text loses its control
   characters, every project, run and question is marked as being on the box whatever it says.
7. Files the user sends or brings, and ports, stay the work of this computer's service. The phone
   page, renting, connecting boxes and moving chats are refused there.
8. The program travels over the user's ssh, under the name of its checksum. The switch is a link; who is
   at work is stopped with Ctrl-C and goes on after it. A newer database is never opened by an older one.
9. No sign-in and no key travels. The user signs in to claude and codex on the box. A Telegram key is on the
   box only if they type it in that home's own window, because two services can't share one bot.

What to know:

- Set up: Boxes › the box › "Keep Mellifer on there", or `mellifer home set-up <box>`. Doing it again brings the
  newer version; the page offers "Update" when the box runs another build than the one we bring.
- The user's own window has one line per home: what needs them, what is at work, the next schedule, and what
  ended since they last looked. The rest is in the home's window.
- Schedules there go by the time zone this computer had at the set-up, not by the server's clock.
- Everybody is taken for away there: nobody sits at a box, so its messages to the phone go out at once.
- A question waits there as it does here, with nothing allowed meanwhile. The phone says that there is one.
- When the box is turned off, who is at work is stopped and noted, and goes on after the start.
- "Stop using…" ends the service and takes away the unit, the programs and the right to run without a sign-in,
  if we asked for it. The database, chats and folders stay on the box. If the box can't be reached, it can only
  be forgotten here, and it goes on there.
- A box that is a home can't be removed or released before that.
- The box part comes from `scripts/box-service.sh`: static, about 14 MB for each kind of processor, made in the
  release by a Linux of that kind. A build without it says that it brings no service. A Mac can't be a home.

## Scheduling

- A crew has an optional list of boxes and an overflow rule (`local`, `box`,
  `overflow`). `overflow` runs workers on the Mac until its parallel slots are
  full (or the Mac is going to sleep), then on the crew's boxes.
- The lead always plans on the Mac. Merge, proof and PR always happen on the
  Mac.
- A box that fails its health check (`ssh … true` plus `claude --version`)
  takes no new work; running work on it is reported, not silently moved.

## Commands

```
mellifer box add <name> <ssh-destination>     # checks ssh, git, claude, codex
mellifer box list                              # health, latency, running work
mellifer box rm <name>
mellifer box forward <name> <port>[:<local>]   # port to localhost
mellifer box auto-ports <name> on|off          # forward ports as they open (on by default)
mellifer box prices                            # types, locations, monthly prices
mellifer box rent <name> --type cx33 --location fsn1 [--key ~/.ssh/id_ed25519.pub] [--yes]
mellifer box release <name> [--yes]            # deletes the Hetzner server
mellifer crew set <crew> --boxes a,b --run overflow
mellifer home set-up <box>                     # Mellifer goes on there with this computer off
mellifer home list | remove <box> [--anyway]
mellifer --on <box> goal "..." --crew shop    # any command, for the Mellifer there
```

Renting and releasing cost the user money: the CLI asks for confirmation and
the app shows the price before it calls Hetzner. `box.rent` refuses unless
`confirm_price_eur` equals the current quote, so no client can rent without
having shown the price.

## Ports that open by themselves

- One ssh per box runs a loop that prints the TCP ports the box user listens on
  (`/proc/net/tcp`, or `lsof` on a Mac) every 3 s. The daemon opens a forward for each
  new one and closes it after 3 scans without it.
- When the list changes, the loop also finds the process behind each port (Linux: the
  socket's inode in `/proc/*/fd`): its pid, folder and command, shown short (`vite`,
  `python -m http.server`). The folder decides the project, or the crew for a worker.
- A web port of a project has a name: `http://shop.localhost:1355/` is the project's newest
  one, `http://5173-shop.localhost:1355/` a certain one. `daemon/src/proxy.rs` serves them on
  127.0.0.1 and ::1, on 1355 or the next free port. Databases and debuggers have no name.
- A server in a chat's own copy has a name too, with the copy's: `shop-fix-login.localhost`.
- The dev server sees `Host: localhost:<its port>`, so its host check passes, and
  `X-Forwarded-Host` with the name. Streams and websockets pass through.
- A server on `::1` alone, or on another loopback address, is reached there.
- Only the box user's own ports from 1024 to 32767, on loopback or all addresses, at most
  20 per box. Same port locally if it's free, else the next free one.
- A link to `localhost:<port>` in a chat that works on a box leads to the box's port. If it has no
  forward, the click makes one, also after it was closed by hand. In any other chat it is this
  computer's own port.
- Closing one by hand keeps it closed until the port closes on the box too. Forwards made
  with `box forward` are never closed automatically.
- A WSL distro on the same PC already shares `localhost`, so its ports are only forwarded
  if nobody has them here. That is found out without connecting, once for each server.
- An sshd is never forwarded by itself.

## Windows

- Windows OpenSSH has no ControlMaster: every call connects by itself, and each forward is
  its own `ssh -N -L`, restarted on the same port within seconds when it dies or the PC
  slept, and ended with the daemon.
- A crew with no box runs on this PC, like on a Mac. claude has no sandbox on native Windows,
  so its workers and the proof command run with your own access; claude's `auto` permission
  mode and the deny list (no push, no `gh`) still apply. codex uses its own Windows sandbox.
  Give the crew a box to keep agents off this PC. The lead still only reads files.

## Renting (`box.prices`, `box.rent`, `box.release`)

- Token: `HCLOUD_TOKEN` in the daemon's environment, or `~/.mellifer/hcloud-token`
  (mode 0600). Never logged, stored or returned.
- A rented box goes `renting` (Hetzner creates and boots it; in daemon memory) →
  `installing` (in the store with its Hetzner id; cloud-init runs) → `ready`
  (`/var/lib/mellifer/ready` exists over ssh, polled every 10 s for up to 15 min;
  then checked like `box add`) or `failed`. `box.list` shows `provision` and
  `hetzner_id`.
- Host keys: the readiness poll is the box's first contact and the only ssh call
  with `StrictHostKeyChecking=accept-new` (a server created a minute ago has no key
  to verify against; a *changed* key is still refused, since Hetzner reuses IPs).
- The box user `mellifer` has no sudo. bubblewrap and socat are installed with an
  AppArmor profile for bwrap, because claude's sandbox needs them on Linux.
- `box.release` needs `confirm: true`, refuses while runs are live on the box and
  only deletes servers labelled `mellifer=1`. Boxes added by hand are removed with
  `box rm`, never released.
- Rent and release go to the daemon log and the `audit` table (name, type, price,
  Hetzner id).
