# Releases: packages, updates, signing

Nothing has been released yet. This page says how it is built, and what only you can do.

## What you have to do before the first release

1. Make the update key (below). Without it apps don't look for updates.
2. Set up GitHub (below), **before** the key goes there.
3. Decide on code signing (below). It works without, but Windows warns and macOS refuses.
4. The repository must be public: apps read the release files without signing in.
5. Set the version in `Cargo.toml`, commit, and push the tag `v<that version>`.
6. The workflow `release` runs all tests of that commit, then asks for your approval twice: before it signs the
   programs, and before it signs the update. Look at what is about to be released before you approve.
7. It makes a **draft**. Look at it, try the files, press "Publish". Only then do apps see it: they ask for the
   newest published release that isn't a pre-release.

To try the workflow without a release, start it by hand ("Run workflow"): the files are under Artifacts.

**At least every five months** do a release, or renew the last one (below).

## What to set in GitHub

Whoever can push a tag starts a release, and whoever can change a workflow can read its secrets. So, in the
repository's settings:

1. **Rules > Rulesets > New tag ruleset**: target `v*`, active; restrict creations, updates and deletions; bypass
   list: only you.
2. **Rules > Rulesets > New branch ruleset** for `main`: block force pushes and deletions; require a pull request
   and the check `check` if others have write access.
3. **Environments > New environment** `release`: *Required reviewers*: you. Tick "Prevent self-review" only if there
   is a second person. *Deployment branches and tags*: "Selected", tag `v*`. Untick "Allow administrators to bypass".
   The secret `MELLIFER_RELEASE_KEY` goes **into this environment**, not to the repository's secrets: there every
   workflow could read it.
4. The same for an environment `code-signing`, with the secrets and variables of Azure and Apple.
5. **Actions > General**: "Allow select actions": GitHub's own, `dtolnay/rust-toolchain`, `Swatinem/rust-cache`,
   `Azure/artifact-signing-action`. "Workflow permissions": read only.
6. Your account: two-factor sign-in with a passkey or an app.

Required reviewers need a public repository, or a paid plan. Actions are named by commit in the workflows. To take a
newer one, look at what changed and put its commit there (`git ls-remote https://github.com/<action> 'v4*'`).

## The key

Every update is described by `update.json`: version, size and SHA-256 of each archive, signed with our own
ed25519 key. The public half is built into the app. An app takes nothing that isn't signed by it, and nothing
that isn't newer than itself, whatever GitHub or the network sends.

`sh scripts/release-key.sh <file outside this folder>` makes one.

- **Who has the key can put a program on every user's computer.** Who loses it can never update them again:
  people would have to download by hand.
- Keep two copies that aren't online (a USB stick, a password manager or paper). The third is the GitHub secret
  `MELLIFER_RELEASE_KEY` in the environment `release`. Only the job `sign` sees it, which builds nothing.
- A new key: add its public line to `crates/update/release-keys.txt` **beside** the old one, release that signed
  with the old key, and only sign with the new one once people have that version. Then take the old line out.

**Renewing.** The note says when it was signed and counts for 180 days, so that nobody can be kept on an old version
by being shown an old note. When it is over, or older than one seen before, the app's update row says so in one
sentence, no more: the computer's date may be wrong. If there is no release for five months, take `update.json` from
the newest release and sign it anew, on a computer you trust:

```sh
cargo build --release -p mellifer-update --bin mellifer-release --features release
MELLIFER_RELEASE_KEY=<secret line> target/release/mellifer-release renew <the folder with update.json>
gh release upload v<version> <the folder>/update.json --clobber
```

## Code signing

This is another thing than the update key: it is for Windows and macOS, and it costs money.

| | Without | With | Costs | Needs |
|---|---|---|---|---|
| Windows | SmartScreen: "Windows protected your PC". "More info", then "Run anyway". Company PCs can forbid it | your name instead of "Unknown publisher". The warning stays at first and goes as downloads add up | see below | see below |
| macOS | "Mellifer can't be opened". Only System Settings > Privacy & Security > "Open Anyway" helps | opens | $99 a year | Apple Developer Program |
| Linux | nothing | | | |

Windows, from cheap to dear (prices as Microsoft gives them, looked up in December 2026):

- **SignPath Foundation**: free for open source it accepts. The publisher shown is "SignPath Foundation". They ask
  for a page about code signing in the project, two-factor sign-in, and a click for each release. Not built into
  the workflow.
- **Azure Artifact Signing** (was Trusted Signing): about $9.99 a month. Organisations in the USA, Canada, the EU
  and the UK; **individuals only in the USA and Canada**. The workflow uses it when it is set up.
- **An OV certificate**: $150 to 300 a year, the key on a USB token or in a cloud. Not built into the workflow.
- **An EV certificate**: from $400 a year. Since 2024 it doesn't skip the warning either, so it isn't worth it.

**Azure**: make an Artifact Signing account, have your identity checked, make a certificate profile (Public
Trust), register an app with a client secret and give it the role "Artifact Signing Certificate Profile Signer".
Then in GitHub: secrets `AZURE_TENANT_ID`, `AZURE_CLIENT_ID`, `AZURE_CLIENT_SECRET`; variables
`AZURE_SIGNING_ENDPOINT`, `AZURE_SIGNING_ACCOUNT`, `AZURE_SIGNING_PROFILE`.

**Apple**: join the Developer Program, make a "Developer ID Application" certificate and export it as `.p12`,
make an app-specific password on account.apple.com. Secrets: `APPLE_CERTIFICATE` (the .p12 in base64),
`APPLE_CERTIFICATE_PASSWORD`, `APPLE_ID`, `APPLE_APP_PASSWORD`, `APPLE_TEAM_ID`.

## What is made

`scripts/package.sh build`, then `pack`, on each system; into `dist/`.

| File | For |
|---|---|
| `Mellifer-Setup.exe` | Windows 10 and 11, x86_64. Per user, no administrator |
| `Mellifer-aarch64.dmg`, `Mellifer-x86_64.dmg` | Macs, macOS 13 and later |
| `mellifer_<v>_amd64.deb`, `_arm64.deb` | Debian 12, Ubuntu 22.04 and later. apt or you update it, Mellifer doesn't |
| `mellifer-<v>-linux-<arch>.tar.gz` | other Linux: unpack, run `./mellifer-setup`. Updates itself with `mellifer update` |
| `update-<system>.tar.gz`, `update.json` | what installed apps fetch |

The Windows programs bring the C library with them (`.cargo/config.toml`): a clean PC has no `VCRUNTIME140.dll`.
`package.sh` stops if one of them needs it. The installer takes libraries only from Windows' own folder, so that a
file somebody planted in the downloads isn't loaded.

Linux gets the service and the command line; there is no app for it yet.

## How it is installed

Windows: `%LOCALAPPDATA%\Programs\Mellifer`. Each version has its own folder in `versions\`; `Mellifer.exe` and
`bin\mellifer.exe` beside them are small and start the current one, which `state.json` names. Linux: the same in
`~/.local/share/mellifer` with a link `current`. macOS: the app itself; the version before is kept in
`~/.mellifer/update`. Uninstalling asks whether to keep `~/.mellifer`.

`--dir <folder>` installs elsewhere: the folder must be empty, or have a Mellifer in it. Outside your own profile the
installer makes it so that other users of the PC can't change the programs. Uninstalling takes only what is ours: versions
with our mark, and files in the data folder that have our names. The folders stay if anything else is in them.

## How it updates (`crates/update`)

1. The app looks once a day (a setting, on at first; it says so at the first start). The request names no version,
   system or person. GitHub sees the IP address, as with any page.
2. It gets the archive, checks it, and unpacks it beside the current version. Nothing that runs is touched.
3. On a click, or when the user is away and nobody works if they chose that, the *current* version's
   `mellifer-setup` takes over: the app closes, the service notes who is at work and stops, the new version becomes
   current in one step, its service starts, its app starts and says that it is up.
4. The new service copies the database (`mellifer.db.v<n>`) before it changes it. An older service refuses a newer
   database instead of damaging it. A service holds `melliferd.lock` before it opens the database, so one that hangs
   is known to be there, and nobody else touches the database then.
5. If the new service or app ends, hangs or answers as another version, the old one comes back with the copy of the
   database. If the computer went off in the middle, the next start does that: `Mellifer.exe`, the app or the
   command, whichever comes first. If the new version runs and answers by then, it stays instead.
6. "Go back" on the settings page does the same by a click. If the database had changed, chats since the update are
   not shown then; they stay in `mellifer.db.newer`.

Every copy gets a name of its own (`.newer-2`), and `state.json` says which ones the change under way made. No older
file is ever taken for one of them, and nothing is written over. Copies from before an update go after the next one
that worked. `.newer` and `.failed` are listed with their size in the settings, with a button to delete them. By
themselves they only go after 30 days, never the two latest, and only if every message, waiting message, schedule and
review comment in them is in the current database too.

A copy is moved into place, so going back needs no room on the disk. If it can't be moved, because a scanner has it
open, the new version goes on with the database that is there. If neither version can start, the app opens a small
window that says what to do, with "Try again" (`app/src/trouble.rs`). A service that isn't of the version that
`state.json` names ends before it opens the database.

A database that is brought back starts nothing by itself: what waited in it may be done already. Each chat says what
was waiting, goals are paused, and after "Go back" schedules, phones and messages to you are off.

Chats that were answering here are stopped as by the stop button and told "Go on where you left off" by the next
service, with the messages that waited. Tasks of crews are queued again. Chats on boxes don't notice.

## Why our own, and not …

| | Why not |
|---|---|
| Velopack | ends every process in its folder, chats too; doesn't check a key of ours; ships its own updater |
| Inno Setup, NSIS | an uninstaller that isn't Rust on the user's disk; no way back; updates would be ours to write anyway |
| WiX / MSI | can't ask about the data when uninstalling; no way back once a program was started |
| MSIX | only signed or from the Store; runs programs in a container with other folders |
| cargo-dist | archives and scripts; no start menu, no uninstall, no way back |

Changing versions safely is the hard part and had to be ours. An installer is that plus an archive.

## Trying it without touching your own Mellifer

A test product has its own name, folder, registry entries and data (`~/.mellitest`):

```sh
export MELLIFER_BUILD_NAME=Mellitest MELLIFER_BUILD_ID=mellitest MELLIFER_BUILD_VERSION=0.1.1 \
  MELLIFER_BUILD_KEYS=<public line> MELLIFER_BUILD_SITE=http://127.0.0.1:8099 DIST=<a folder>
sh scripts/package.sh build && sh scripts/package.sh pack
MELLIFER_RELEASE_KEY=<secret line> target/release/mellifer-release sign <the folder>
```

Serve `latest/download/update.json` and `download/v0.1.1/<archive>` at that address.
