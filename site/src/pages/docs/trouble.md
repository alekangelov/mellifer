---
layout: ../../layouts/Docs.astro
title: "When something breaks"
description: "Fixes for the usual ssh, agent and service problems in Mellifer."
lead: "It’s usually ssh. It’s nearly always ssh."
---

## The box doesn't answer

It's off, asleep, or behind a firewall or VPN. Wake it or connect the VPN, then try again. If `ssh` in a normal terminal fails too, it isn't Mellifer.

## The box didn't accept your ssh key

Mellifer needs a key that works without typing. Put your public key in `~/.ssh/authorized_keys` on the box.

If your key has a passphrase, load it once:

```
ssh-add ~/.ssh/id_ed25519
```

If Windows can't find the agent, turn on the service called **OpenSSH Authentication Agent** first.

## This box isn't the one you connected to before

Its key has changed. That happens after a reinstall. It also happens when someone sits between you and the box, so find out which it is. Mellifer has no "ignore this" button here, on purpose.

## Another account can read your key

On Windows, ssh refuses a key that other accounts can open. Codex runs its commands under an account of its own, which can cause this. Mellifer shows you which account it is and how to take the access away.

## Claude or Codex isn't found

Run `claude --version` or `codex --version` in a normal terminal. If that fails, install it again. If it works, restart Mellifer so it sees the new program.

## A goal stopped

It says why, and has a button or a command for what to do. `mellifer inbox` lists them all. No branch is thrown away.

## The service is gone

The bar at the bottom says so and has a button to start it. By hand, that's `mellifer daemon start`. What went wrong is in `~/.mellifer/melliferd.log`.

## Still broken

[Open an issue](https://github.com/alekangelov/mellifer/issues). Say which system you're on and what you did last. Leave out anything private: logs can hold parts of your code.
