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
| [14 others](#the-other-14) | Built, not tested | No | Should work, not tried yet |

## Set one up

1. Install it the way its makers tell you to.
2. Run it once in a terminal and sign in there.
3. Open Mellifer. It uses the same program with the same sign-in.

There is nothing to paste into Mellifer: no key, no token, no password. If something asks you for one in our name, it isn't us.

If you installed `claude` or `codex` with npm on Windows, that works too. Starters made by pnpm don't yet.

## The other 14

Gemini CLI, Antigravity CLI, GitHub Copilot CLI, OpenCode, Goose, Qwen Code, Kiro CLI, Grok Build, Kimi Code, Cline, Auggie, Junie, Mistral Vibe and Qoder CLI.

**We haven't run one of these for real.** We built the support from their own docs and tested it with a stand-in. If you use one, you know more than we do. [Tell us what broke](https://github.com/alekangelov/mellifer/issues), or that nothing did.

1. Install the agent and sign in, as above.
2. Open Settings, then **Agents & models**. Choose **Look again** if it isn't there.
3. Choose **Test**. It starts the agent once and sends no message.
4. Pick it in a new chat.

Before you do: **these run without a sandbox**, with your own rights. With **Can edit**, files in your project change without a question. Anything else, the agent has to ask you, and we rely on it to ask. They can't join crews, and a spending limit doesn't work with them.

## Add your own

In **Agents & models**, choose **Add your own**. Give it a name and the command that starts it, then say how it opens:

- **Terminal.** Any program that runs in a terminal.
- **Chat.** It has to speak the Agent Client Protocol.

## Choices in a chat

- **Can edit**, **Asks first** or **Plan only.** Can edit lets the agent decide what it asks you. Asks first makes it ask before each change and each command. Codex can't do that on Windows yet, only on a box: there it plans instead. A server it starts in the background keeps running after its answer, with a Stop button above the message box. Plan only reads and thinks, and leaves your files alone.
- **Model and effort**, from the list the agent itself offers.
- **Ask both.** Claude and Codex answer the same question side by side, without editing. Keep the one you like.

## On a box

A box needs its own agents, signed in there. Mellifer never copies a sign-in from one machine to another. See [Boxes](/docs/boxes/).
