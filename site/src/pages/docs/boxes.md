---
layout: ../../layouts/Docs.astro
title: "Boxes"
description: "Add a server or another computer to Mellifer over ssh, run agents on it and close your laptop."
lead: "A box is any machine you can ssh to. A server, a rented one, or the old PC you never threw away."
---

## Before you start

If this works in a normal terminal without asking for a password, you're nearly done:

```
ssh dev@gpu-box
```

Linux on x86-64 or ARM is best. Chats and terminals there survive a lost connection. A Mac works as a box too, but over plain ssh, so its terminals end when the connection does.

## Add one in the app

1. Open **Boxes** and choose **Connect your own**.
2. Pick a name from your ssh config, or type what you'd type after `ssh`.
3. The first time, you see the box's fingerprint. If it's your box, choose **Trust it**.
4. Mellifer checks ssh, Claude, Codex and Git, one after the other.
5. For anything missing you get a button. It opens a terminal on the box with the command typed in, and you press Enter.
6. Choose **Open a folder on it**, and start a chat.

## Or with one command

```
mellifer box add gpu-box dev@gpu-box
mellifer box list
```

The first word is a short name you make up: small letters, digits and `-`.

## Then close the lid

A chat on a box runs there, not on your laptop. When you're back, Mellifer reads everything it missed. It lasts until the box restarts. Some systems also end your programs when you log out; then `loginctl enable-linger` on the box helps.

## Move a chat there

Right-click a chat and choose **Send to** and the box's name. Your commits and uncommitted changes go along. What git ignores, such as `.env` and `node_modules`, stays home. **Bring to this computer** is the way back.

## Ports open by themselves

Start a dev server on the box and it opens on your computer, on the same port if that's free. A project called `shop` also gets a name: `http://shop.localhost:1355/`.

To do it by hand:

```
mellifer box forward gpu-box 3000
mellifer box auto-ports gpu-box off
```

## Rent one

Mellifer can rent a server on your own Hetzner account. You see the monthly price and confirm it first. We've only tested this with a stand-in for Hetzner, so keep an eye on their console the first time.

```
mellifer box prices
mellifer box rent night-shift --type cx33 --location fsn1
mellifer box release night-shift
```

`release` deletes the server **and everything on it**. It costs money until you do.

## What Mellifer puts on your box

One small helper program and its files, in `~/.mellifer`. It listens on no port, and nothing runs when there's nothing to keep.
