# Boxes: the simplest design that works

A box is any machine Mellifer can reach with the user's own `ssh`: a rented
Hetzner server, a Linux desktop under the desk, another Mac. No WireGuard, no
inbound ports on the Mac, no extra daemon on the box. SSH is already outbound,
encrypted, key-authenticated and on every machine.

## Pieces

| Piece | How | Why this and not something bigger |
|---|---|---|
| Reach a box | `ssh` with the user's own config and agent, `BatchMode=yes`, one ControlMaster socket per box under `~/.mellifer/ssh/` | Mellifer never reads private keys; the user's `~/.ssh/config` and agent do the auth |
| Move code | git over ssh. The Mac pushes the goal's base to a bare repo on the box (`~/.mellifer/repos/<crew>.git`), the worker runs in a worktree there, the Mac fetches the worker branch back | git is already the transport for every other step; merge, proof and PR stay on the Mac unchanged |
| Run an agent | `ssh box -- sh -c 'cd <wt> && echo $$ && exec claude -p …'` streaming stream-json (or `codex app-server` JSON-RPC) over the ssh channel | The runners already parse stdout; only the launcher changes |
| Stop a run | `ssh box -- kill -INT <pid>` (the pid the wrapper echoed), never SIGTERM | Same rule as local runs |
| Ports | `ssh -O forward -L <local>:localhost:<remote>` on the ControlMaster | One command per port, no tunnel daemon |
| Terminal | the app's Terminal tab runs `ssh -t box` with cwd set to the worker's worktree | Same terminal widget |
| Sign-in on the box | the user runs `claude` / `codex` on the box once and signs in there | Hard rule: Mellifer never touches credentials |
| Rent a box | Hetzner Cloud API with the user's own API token, cloud-init installs git, node, `claude` and `codex` (unmodified, from their official installers) and the user's public key | Bring-your-own Hetzner account; a hosted reseller backend can replace this later without changing anything above |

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
mellifer box prices                            # types, locations, monthly prices
mellifer box rent <name> --type cx33 --location fsn1 [--key ~/.ssh/id_ed25519.pub] [--yes]
mellifer box release <name> [--yes]            # deletes the Hetzner server
mellifer crew set <crew> --boxes a,b --run overflow
```

Renting and releasing cost the user money: the CLI asks for confirmation and
the app shows the price before it calls Hetzner. `box.rent` refuses unless
`confirm_price_eur` equals the current quote, so no client can rent without
having shown the price.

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
