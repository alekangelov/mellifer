---
layout: ../../layouts/Docs.astro
title: "Reading changes"
description: "Read what an agent changed in Mellifer: what stands out, comments, undo of single parts, commit and a check of the tests."
lead: "The agent says it's done. This is where you find out."
---

So far a stand-in agent wrote the changes we tested this with, on Windows and Linux. Keep your own commits, as you would anyway.

## Open it

Press `D` in a chat. `Shift+D` opens it beside the chat. The project has to be a git repository.

Choose what to compare with: the last answer, the whole chat or the last commit.

## Read less

Mellifer puts what stands out first: deleted data, a switched-off test, a new package. It finds these with simple rules, not with magic. They miss things.

| Key | What it does |
|---|---|
| `J` and `K` | Next and previous part |
| `Space` | Read it, go on |
| `Y` | Why: the step that wrote it |
| `T` | One column or two |
| `M` | Comment on this part |
| `Shift+S` | Send your comments to the agent |
| `U` | Take this part back |
| `Shift+U` | Take the whole file back |

## Change your mind twice

**Put back** brings back what you took out. Mellifer keeps those files for 30 days, in `~/.mellifer/undo`.

## Do the tests notice?

This runs your tests twice in a copy: with the change and without it. If they pass both times, they don't test the change. Projects that need installed packages other than `node_modules` can't do this yet, and it says so.

## Ask the other one

Another agent can read the changes too, without editing. It sends your code to that agent's maker. Mellifer holds back files and lines that look like passwords, but that is a guess by name and shape. We've only tried this with stand-ins.

## Commit

Commit everything, or only the parts you picked. Mellifer never pushes from here.
