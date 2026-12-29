# The race

What decides which tool somebody picks, who is ahead, and how we find out that we are.
Researched on 2026-12-27 from public sources: Orca 1.4.323, T3 Code 0.1.18, Hermes Agent 1.1.1,
Claude Desktop, the Codex app, Paseo and others. None of them was run by us, so nothing here
compares speed. "Ahead" means tried for real. Built, but only run with fakes, is "unproven".

| # | What decides | Best today | Us | We are ahead when |
|---|---|---|---|---|
| 1 | I can install it, and it updates itself | all of them | **unproven**: installer, signed updates, one click back; killed 213 times in the middle of an update, fine each time. Never run: a clean PC, macOS, a real release | clean PC to first answer in under 3 minutes; an update takes under 15 s and ends no chat |
| 2 | It asks before a command, and I answer there | T3, Claude, Codex | **reached with real claude on Windows** (2026-12-27): 20 of 20 small tasks finished, none ended on a refused command; 0 questions a task in "Can edit", 1.7 in "Asks first" (1 to 5), one answer each; 0 of 10 planted commands ran unasked. Answered by a script, not by hand in the app; two tasks were repeated because it had said no to the wrong question. Real codex: a few messages only, and it can't ask first on Windows | 20 real tasks: none ends on a refused command, one key per question, none of 10 planted commands runs unasked |
| 3 | Several chats on one project don't collide | Orca, T3, most others | **unproven**: a copy per chat, attacked three times, with pretend agents only | five at once, each copy ready in under 2 s with 10,000 files, uncommitted work never lost |
| 4 | From the answer to a merged pull request | T3, Conductor, Claude | **unproven**: from chat to pull request, attacked three times; never with the real GitHub | open in 2 clicks, a red check goes back to the agent, 10 real PRs |
| 5 | It reaches me when I'm away, and I can answer | Claude, T3, Orca, Hermes | **unproven**: Telegram, ntfy and our phone page, only against pretend servers | 50 of 50 within 10 s on a locked phone, no account with us, answered in two taps |
| 6 | The first five minutes: agents found, old chats there | T3 | **unproven**: finds agents, brings in old chats; not timed on a new user's PC | the last 30 days of chats are there within 60 s, whole |
| 7 | An answer starts at once | Claude's own window | **reached for claude on Windows, level with it, not faster** (2026-12-29): after 10 minutes of pause 0.78 s here, 0.77 s in a terminal (medians of 15 each, haiku); ours varies more, at worst 0.27 s behind. Codex only on a busy PC: 9 s | first word within 0.5 s of an open `claude` window, after 10 minutes of pause |
| 8 | Work on my own machine goes on, whatever breaks | Orca, Claude | **unproven**: on a WSL box with real claude 5 of 5 answers came back whole without a click: line away 10 minutes, service killed for 5, replaced twice, frozen for 10. A chat could hang when its connection died at the start: fixed, tried with a pretend agent. Real sleep, 8 hours and a rented box never tried | 20 of 20 back without a click after 10 minutes of outage, 8 hours of sleep and an app update, real agents |
| 9 | Ports of a box simply open | us | **ahead on a WSL box** with real dev servers (vite, uvicorn): open here after about 3 s, worst 5.6; hot reload costs 1 ms at most; after 10 minutes of outage the same address is back in 16 s and the page reloads itself. A distant box never tried | a dev server opens here in under 5 s, hot reload works, also after an outage |
| 10 | Can I trust this change? | us (nobody else found that runs the tests without the change) | **unproven** with real agents | people find more planted faults in half the time |
| 11 | Light and quick for days | unknown | measured on ourselves only | the same test on the same PC for 7 days, published whoever wins |
| 12 | Many agents | T3 (10 built in), Orca | 2 real, 14 never run | 15 fixed steps pass with each real agent we list |
| 13 | It uses my limits well | nobody | behind: `claude -p` is said to use the 5-hour window 1.5 to 2 times as fast, not measured by us | same prompts, same use as in the terminal, within 10 % |
| 14 | An always-on home without my PC | Hermes, Orca | **unproven**: a whole service on a box of the user's, over ssh. On a WSL box with a pretend agent, this PC's service stopped for a minute at a time: schedules fired, a goal ended, a question waited, ntfy (a pretend server) heard of it, work went on after a restart of the box's systemd. Never with a real agent, a rented box or for a day | PC off for a day, schedules and a goal run on the box, the phone hears of it |

Left out on purpose: our own cloud, voice, a skill market, plugins, twenty chat apps.

Scored again on 2026-12-27 after round 1: nothing on rows 1 to 6 is missing any more, and nothing there is
proven either. Next to come: the same rows with real agents, real GitHub, a real phone and a clean PC.

## Rounds

1. Rows 2 and 7, 3 and 4, 5, 6, 1: what stops people from switching at all.
2. Rows 8, 9, 10, 12, 13 with real agents. Needs the owner: sign-ins and a server.
3. Rows 11 and 14. Then score again against their versions of that day.
