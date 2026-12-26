---
layout: ../../layouts/Docs.astro
title: "Agents"
description: "Which coding agents Mellifer runs, how it finds them, and how to sign in."
lead: "Mellifer has no agent of its own. It runs the ones you already have."
---

## What each one can do here

| | Chats | Crews | Terminal |
|---|---|---|---|
| Claude | Yes | Yes | Yes |
| Codex | Yes | As workers | Yes |
| Other agents | Being built | Later | Should work, not tried yet |

## Set one up

1. Install it the way its makers tell you to.
2. Run it once in a terminal and sign in there.
3. Open Mellifer. It uses the same program with the same sign-in.

There is nothing to paste into Mellifer: no key, no token, no password. If something asks you for one in our name, it isn't us.

If you installed `claude` or `codex` with npm on Windows, that works too. Starters made by pnpm don't yet.

## Use any other agent

Open a terminal in your project with `Ctrl+Shift+T` and start the agent by its name, as you always do. A terminal on a box keeps running when the connection drops, whatever is running in it.

Proper chats for other agents, and adding your own by its command, are being built now. We'll name each one here after we've run the real thing.

## Choices in a chat

- **Can edit** or **Plan only.** Plan only reads and thinks, and leaves your files alone.
- **Model and effort**, from the list the agent itself offers.
- **Ask both.** Claude and Codex answer the same question side by side, without editing. Keep the one you like.

## On a box

A box needs its own agents, signed in there. Mellifer never copies a sign-in from one machine to another. See [Boxes](/docs/boxes/).
