---
layout: ../../layouts/Docs.astro
title: "Commands"
description: "Every mellifer command on one page."
lead: "Everything the command line does, on one page. Add --help to any of them."
---

## Goals

| Command | What it does |
|---|---|
| `mellifer goal 'text'` | Give a crew a goal |
| `mellifer status` | Crews, goals, runs and today's spend |
| `mellifer inbox` | What needs you, and the command to run next |
| `mellifer pause '#4'` | Pause one goal, or all of them without a number |
| `mellifer resume '#4'` | Go on |
| `mellifer budget '#4' 8` | Change a goal's budget, in dollars |
| `mellifer stop 12` | Stop one run. You can resume it |
| `mellifer logs 12 --follow` | See what a run is doing |

## Crews

| Command | What it does |
|---|---|
| `mellifer crew add shop --repo path` | Add a crew for a repository |
| `mellifer crew list` | List crews |
| `mellifer crew set shop --agent codex` | Change its agent, model, tests, budget or boxes |
| `mellifer chat shop 'message'` | Say something to the crew |

## Boxes

| Command | What it does |
|---|---|
| `mellifer box add name user@host` | Add a machine you can ssh to |
| `mellifer box list` | Health, delay, running work and ports |
| `mellifer box check name` | Check it again |
| `mellifer box forward name 3000` | Open a port of the box here |
| `mellifer box unforward name 3000` | Close it |
| `mellifer box auto-ports name off` | Stop opening ports by themselves |
| `mellifer box rm name` | Forget the box. The machine stays as it is |
| `mellifer box prices` | What you can rent at Hetzner |
| `mellifer box rent name --type cx33 --location fsn1` | Rent one, after you confirm the price |
| `mellifer box release name` | Delete a rented server and everything on it |

## The service

Agents run in a background service, so closing the window doesn't stop them. It starts by itself.

| Command | What it does |
|---|---|
| `mellifer daemon status` | Is it running? |
| `mellifer daemon start` | Start it |
| `mellifer daemon stop` | Stop it |

`mellifer status`, `inbox` and the two box lists take `--json`, for your scripts.
