# Mellifer 90-day plan: boxes and crews

_Copied from the Claude Doc "Mellifer 90-day plan: boxes and crews" (2026-12-20, Alek). The roadmap chart in the original doc is summarised in text below._

## The bet

Mellifer wins by being the place where your coding agents live and work as a team. They run on your own computer when it's awake and on rented boxes when it isn't, and you manage them by goals instead of by prompts.

- **Orca and its peers** are IDEs for one person watching agents run in worktrees. Nobody ships crews that keep working when your laptop lid is closed.
- **The wedge** is three things working together: your Mac as the first box, rented boxes that tunnel in as extra power, and crews that take a goal ("done when...") and check in on a schedule.
- **Everything else** in the prototype (the ship view, merge train, audit, browser, phone) supports the wedge. None of it is the pitch.

The 90 days go to proving one claim: a developer gives a crew a goal on Friday, closes their laptop, and on Monday has a reviewed PR with proof.

## What we ship

The launch product is a Mac app plus a small hosted control plane. It runs Claude Code first, with Codex second.

**In scope**

- **Your Mac as a box.** A background agent runs crew sessions in worktrees, with the rules from the prototype: run while awake, wait for me, or overflow to a rented box.
- **Rented boxes.** Monthly Hetzner machines that you provision in one click. Each one is tunnelled into your Mac, shows up at ~/boxes/<name>, and forwards its ports to localhost.
- **Crews.** A lead bot plus workers. You talk to them in a crew chat with /goal, /status, /pause, /budget and @bot. A goal states its "done when" and has a budget.
- **Check-ins.** A scheduled standup posted to the crew chat and pushed to your phone, plus a "what needs me" queue.
- **Proof on PRs.** Every PR a crew opens carries its test run, a screenshot or recording, and its cost.

**Out of scope until day 90**

- Game dev and Mac boxes, team orgs and SSO, plugins and themes, the Linear and Slack inboxes, Windows and Linux desktop apps.
- Our own model routing or billing for tokens. Users bring their own Claude or Codex subscription, like Orca.

## Open client, hosted platform

Anything that runs on your machine is MIT open source. Anything that costs money or touches someone else's machine is the hosted platform. The client ships first, but the platform has to exist by day 60, because that gate needs a rented box.

| Part | Who uses it | What it does | Ready by |
|---|---|---|---|
| Mac client and crew engine (MIT) | Every user | Crews, worktrees, check-ins, the Claude Code plugin | Day 30 |
| Box backend | The platform | Provisioning on Hetzner, tunnels, keys, metering | Day 55 |
| Ops console (internal) | You | Fleet, tunnel health, price sync and markup, failed payments, abuse, audit | Day 55 |
| Account dashboard (web) | Customers | Billing, renting and cancelling boxes, seats, a read-only view of crews and check-ins | Day 85 |
| Org admin (web) | Company admins | Teams, SSO, spend limits, policies | After day 90 |

The ops console only has to work, not look good. The account dashboard is the first thing a paying customer sees on the web, so it ships with the paid launch.

## Roadmap

Each month ends at a gate, and the next phase starts only when its gate is met. The dates assume work starts on Monday, Jan 4, 2027.

- **Days 1-30, the Mac client and crews.** Gate (day 30): give a goal at night on your own Mac, get a reviewed PR with proof in the morning.
- **Days 31-60, rented boxes.** Box backend, tunnels, ops console; Show HN for the open-source agent at day 45. Gate (day 60): a crew overflows to a rented box and finishes there.
- **Days 61-90, paid launch.** Account dashboard, billing, design partners, the boxes-and-crews launch at day 85. Gate (day 90): the targets below.

If a gate slips, the next phase waits for it. Missing the day-30 gate means crews don't work unattended yet, and renting boxes to people would only sell them a broken promise.

## Pricing

Mellifer earns from a seat fee, and boxes are rented at Hetzner's monthly list price plus 30%. A box markup alone is too thin to fund the company, so the seat carries the margin.

- **Free:** your Mac as the only box, 1 crew, 2 check-ins a day.
- **Pro, €20 a month:** unlimited crews and check-ins, overflow to rented boxes, proof on PRs.
- **Boxes:** billed monthly, with GPU setup fees passed through at cost.

| Plan | Hetzner box | Our cost (€/mo) | Price (€/mo) | Margin (€/mo) |
|---|---|---|---|---|
| Work Plus | CX33 | 8.99 | 12 | 3.01 |
| Work Pro | CX43 | 16.49 | 22 | 5.51 |
| Work Max | CX53 | 29.99 | 39 | 9.01 |
| Dev Plus | CCX23 | 86.49 | 113 | 26.51 |
| Dev Pro | CCX33 | 138.99 | 181 | 42.01 |
| Dev Max | CCX43 | 276.49 | 360 | 83.51 |
| GPU | GEX45 (setup €209) | 214 | 279 | 65 |
| Big 128 GB | AX102 (setup €129) | 259 | 337 | 78 |

Costs are the Hetzner list prices in the prototype, in euros, excluding VAT. Bandwidth overage, backups and support come out of the margin. Re-check the prices against Hetzner before launch.

Open question: the box lines are not final. This table assumes Work, Dev and GPU at launch, plus one Big box.

## Distribution

The users are heavy Claude Code users who already run agents overnight and hit the limits of a single laptop. Reach them where they already show their work.

1. **Open-source the Mac agent and crew engine under MIT.** Keep the box control plane and tunnels hosted. Orca is MIT, so a closed client loses that comparison.
2. **Ship as a Claude Code plugin first.** Running `/crew` inside Claude Code should start a crew on your Mac. The desktop app comes second.
3. **Run a public weekend demo every week.** Give a crew a real goal on a public repo on Friday and post the Monday PR with its proof and cost.
4. **Hand-hold 30 design partners.** Pick developers who already post about running agents in parallel. Give them free boxes for 90 days in exchange for a weekly call.
5. **Launch twice:** a Show HN at day 45 for the open-source agent, and a launch for boxes and crews at day 85.

## Day-90 targets

The number that matters is goals completed without a human touching the keyboard. Everything else feeds it. These targets are first guesses, to be reset after the first 30 days of real data.

| Metric | Day-90 target |
|---|---|
| Goals completed per week, unattended | 200 |
| Share of goals that end in a merged PR | 50% |
| Weekly active crew owners | 300 |
| Paying Pro seats | 100 |
| Rented boxes live | 60 |
| GitHub stars on the open-source agent | 3,000 |
| Median cost per merged PR | Shown in-app; no target yet |

## Acquisition positioning and risks

Build a company that is worth funding, and an acquihire becomes one option instead of the only exit. Both labs bought small agent-tooling teams in 2026, but they bought teams, and they often shut down the product.

- **Anthropic** is the more natural buyer, though that is a guess. It bought [Vercept](https://www.anthropic.com/news/acquires-vercept) for computer use, [Stainless](https://www.anthropic.com/news/anthropic-acquires-stainless) for SDKs, and the [Mendral](https://thenewstack.io/anthropic-mendral-cicd-acquihire/) team for CI agents.
- **OpenAI** already has an agent cloud through [Ona](https://openai.com/index/openai-to-acquire-ona/), formerly Gitpod. That overlaps with boxes, so OpenAI is a less likely buyer for this wedge.
- **What makes the team attractive:** deep Claude Code usage that people can see, an open-source repo with traction, and crews running unattended that nobody else has.

| Risk | What we do |
|---|---|
| Anthropic or OpenAI ship crews and cloud boxes themselves | Stay deeply native to Claude Code and lead on your-own-machine plus overflow, which a lab cloud doesn't do. |
| Agents fail unattended, and Monday brings junk PRs | Budgets, proof on every PR, and a check-in that stops a crew after two failed runs. |
| Box margin is too thin | The Pro seat carries the margin, and boxes are priced at cost plus 30%. |
| Tunnels and security on users' machines | Outbound-only tunnels, one key per box, and an audit log from day 1. |
| Rate limits on users' Claude subscriptions | Show usage per crew and pause crews before the limit hits. |
