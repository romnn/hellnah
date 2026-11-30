---
title: Getting started
description: Install hellnah, start from the example policy, try it in log-only mode, then let it answer every call.
weight: 1
---

# Getting started

This page takes you from installing hellnah to a hook that answers every Claude Code call. It takes
about ten minutes, and nothing changes for your sessions until the last step.

hellnah works with Claude Code. Its decisions build on Claude Code's own permission rules: a call
hellnah is not sure about goes on to them, so keep them in place.

## 1. Install it

Pick one:

```bash
# With Homebrew
brew install --cask romnn/tap/hellnah

# From source, which compiles it and takes a few minutes
cargo install --locked hellnah
```

## 2. Start from the example policy

hellnah reads its policy from `~/.config/hellnah/`: every `*.toml` file directly in that directory
is part of one policy, and `corpus/` beside them holds the calls that prove it. With an empty policy
it decides nothing and leaves every call to Claude Code.

Fetch the [example policy](https://github.com/romnn/hellnah/blob/main/policy/default.toml) and
its [corpus](https://github.com/romnn/hellnah/tree/main/policy/corpus):

```bash
git clone --depth 1 https://github.com/romnn/hellnah ~/hellnah-src
mkdir -p ~/.config/hellnah && cp -r ~/hellnah-src/policy/. ~/.config/hellnah/
```

It denies force pushes and deleting the root or home directory, and asks before discarding work,
changing files outside the workspace, reading secrets, and running code from outside the places
the agent may write or from the network.

## 3. Check it

{{< command "hellnah test" >}}

```text
the policy's examples and 261 corpus cases in 10 files hold
```

`hellnah test` runs every rule's examples and every corpus case. Run it after each change to the
policy; [Testing a policy]({{< ref "testing.md" >}}) explains what it checks and how to read a
failure.

## 4. Try it in log-only mode

In log-only mode hellnah answers nothing and appends what it would have answered to a file, so you
can compare it with what your sessions did. Add the hook to `~/.claude/settings.json`:

```json {title="~/.claude/settings.json"}
{
  "hooks": {
    "PreToolUse": [
      {
        "matcher": "Bash|PowerShell|Read|Write|Edit|MultiEdit|NotebookEdit|Grep|Glob|LS",
        "hooks": [
          {
            "type": "command",
            "command": "hellnah hook claude --log-only ~/.local/state/hellnah/decisions.jsonl",
            "onFailure": "continue"
          }
        ]
      }
    ]
  }
}
```

Work as usual for a while, then read the file. [Log-only mode]({{< ref "log-only.md" >}}) shows
what each line holds and how to find the calls where hellnah would have answered differently.

## 5. Turn it on

Once the log looks right, let hellnah answer. Replace the hook's command, and let a crash or a
timeout block the call rather than let it through:

```json {title="~/.claude/settings.json", hl_lines=["3-4"]}
{
  "type": "command",
  "command": "hellnah hook claude",
  "onFailure": "block"
}
```

A call the policy denies now stops with the rule's `reason`, which the agent reads, and a call it
asks about shows Claude Code's permission prompt. [Decisions]({{< ref "decisions" >}}) shows what
each decision does.

## Next

- [Writing a policy]({{< ref "policy.md" >}}) to change what the example decides.
- [Testing a policy]({{< ref "testing.md" >}}) to build a corpus from your own sessions.
