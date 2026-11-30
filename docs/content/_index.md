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

Fetch the example policy and the calls that prove it, and check that every case holds:

```bash
git clone --depth 1 https://github.com/romnn/hellnah ~/hellnah-src
mkdir -p ~/.config/hellnah && cp -r ~/hellnah-src/policy/. ~/.config/hellnah/
hellnah test
```

```text {title="Output"}
the policy's examples and 261 corpus cases in 10 files hold
```

Then register the hook in log-only mode, in `~/.claude/settings.json`. It answers nothing and
writes what hellnah would have answered, so your sessions run as before:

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

[The guide]({{< ref "/docs/getting-started.md" >}}) goes on to reading the log and letting hellnah
answer.
