---
layout: ../../layouts/Docs.astro
title: "Goals and crews"
description: "Give a crew of agents a goal, a budget and a test, and get a branch or a pull request back."
lead: "A chat needs you. A crew needs a goal, a test and a budget."
---

This has really run on macOS. On Windows a whole goal has only run with stand-in agents so far. [What works today](/works/)

## Make a crew

A crew belongs to one git repository. Tell it how to test the work:

```
mellifer crew add shop --repo ~/code/shop --test 'pnpm test' --parallel 3 --budget 10
```

`--parallel` is how many workers run at once. `--budget` is the usual limit for a goal, in dollars.

## Give it a goal

```
mellifer goal --crew shop 'Make checkout twice as fast. done when: pnpm test passes. budget: $5'
```

Use single quotes, or your shell eats the `$5`. Inside the repository you can leave out `--crew`.

A good goal says what should be true at the end. "Improve the code" is not a goal, it's a mood.

**Commit first.** Workers start from your last commit and can't see changes you haven't committed.

## Watch, or don't

```
mellifer status
mellifer inbox
mellifer logs 12 --follow
```

`inbox` lists only what needs you, with the command to run next. In the app, press `I`.

## Change your mind

```
mellifer pause '#4'
mellifer resume '#4'
mellifer budget '#4' 8
```

A paused goal keeps its work.

## Run workers on a box

```
mellifer crew set shop --boxes gpu-box --run overflow
```

| `--run` | Where workers go |
|---|---|
| `local` | This computer |
| `box` | The boxes you listed |
| `overflow` | This computer first, then the boxes |

The plan, the merge and the tests always happen on your computer, so it has to stay on.

## Good to know

- Workers in a sandbox have no network. If your tests need a fresh `npm install`, they fail for now.
- On Windows, Claude has no sandbox. [Read this first](/safety/).
- For a pull request you need GitHub's `gh`, signed in. We haven't tested that last step for real yet.
