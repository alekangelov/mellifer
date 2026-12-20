# Mellifer plugin

Adds `/crew` to your agent sessions: `/crew <goal>` gives the goal to a Mellifer crew
that runs in the background on your Mac, in its own git worktrees.

```
/crew Add rate limiting to the login endpoint done when: cargo test passes budget: $3
```

Needs the `mellifer` CLI on your `PATH` (it starts `melliferd` when needed). The first
`/crew` in a repo adds a crew for it; set its test command with
`mellifer crew set <crew> --test '<cmd>'` so merges are checked.

Install from this repository's marketplace:

```
/plugin marketplace add alekangelov/mellifer
/plugin install mellifer@mellifer
```
