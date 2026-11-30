---
title: hellnah
intro:
  lead: A Claude Code hook that **reads what each command does**, then denies, asks or allows it by your policy.
  install:
    - via: Homebrew
      command: brew install --cask romnn/tap/hellnah
    - via: Cargo
      command: cargo install --locked hellnah
---

## Get started

Write your rules in `~/.config/hellnah/`:

- `*.toml`: the rules, as in the [example policy](https://github.com/romnn/hellnah/blob/main/policy/default.toml).
- `corpus/*.toml`: the calls each rule must decide, as in the
  [example corpus](https://github.com/romnn/hellnah/tree/main/policy/corpus).

An empty `rules.toml` is enough to start. Then check that every case holds:

{{< command "hellnah test" >}}

Then register the hook in log-only mode, in `~/.claude/settings.json`. It answers nothing and
writes what `hellnah` would have answered, so your sessions run as before:

```json {title="~/.claude/settings.json, under hooks"}
"PreToolUse": [{
  "matcher": "Bash|PowerShell|Read|Write|Edit|MultiEdit|NotebookEdit|Grep|Glob|LS",
  "hooks": [{
    "type": "command",
    "command": "hellnah hook claude --log-only ~/.local/state/hellnah/decisions.jsonl",
    "onFailure": "continue"
  }]
}]
```

[The guide]({{< ref "/docs/getting-started.md" >}}) has a prompt that lets your agent write the
rules, and goes on to reading the log and letting `hellnah` answer.
