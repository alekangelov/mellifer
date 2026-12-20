---
description: Give this repo's Mellifer crew a goal (runs in the background on this Mac)
argument-hint: <goal> [done when: <check>] [budget: $<usd>]
allowed-tools: Bash(mellifer goal:*), Bash(mellifer status:*), Bash(mellifer chat:*)
---

Hand the user's goal to Mellifer, which runs a crew of agents on this Mac in the
background (`melliferd`). The crew works in its own git worktrees, so this session's
working tree is not touched.

The user's goal: $ARGUMENTS

Steps:

1. If the goal above is empty, run `mellifer status`, show the user the result in a few
   lines, and stop.
2. Otherwise run exactly one command, from the current directory:
   `mellifer goal '<goal>'`
   Put the goal text, unchanged, inside single quotes as one argument, and write every
   single quote inside it as `'\''`. Do not add other flags or commands. `mellifer`
   picks the crew for this repo (adding one on first use) and reads any trailing
   "done when:" and "budget:" parts itself.
3. Tell the user, in two or three short lines, the goal number and crew from the output,
   and that they can follow it with `mellifer chat <crew> -f` or in the Mellifer app.
   If the command failed because `mellifer` is not installed, say so and point to
   https://github.com/alekangelov/mellifer.

Do not start working on the goal yourself in this session.
