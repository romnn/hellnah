---
title: Getting started
description: Install hellnah, write your rules, try it in log-only mode, then let it answer every call.
weight: 1
---

# Getting started

This page takes you from installing `hellnah` to a hook that answers every Claude Code call. It takes
about ten minutes, and nothing changes for your sessions until the last step.

`hellnah` works with Claude Code. Its decisions build on Claude Code's own permission rules: a call
`hellnah` is not sure about goes on to them, so keep them in place.

## 1. Install it

Pick one:

```bash
# With Homebrew
brew install --cask romnn/tap/hellnah

# From source, which compiles it and takes a few minutes
cargo install --locked hellnah
```

## 2. Write your rules

`hellnah` reads its policy from `~/.config/hellnah/`:

- `*.toml`: the rules, as in the [example policy](https://github.com/romnn/hellnah/blob/main/policy/default.toml).
- `corpus/*.toml`: the calls each rule must decide, as in the
  [example corpus](https://github.com/romnn/hellnah/tree/main/policy/corpus).

An empty `rules.toml` is enough to start, and leaves every call to Claude Code. Without any
`*.toml` file there, the hook denies every call until you add one.

The example policy denies force pushes and deleting the root or home directory, and asks before
discarding work, changing files outside the workspace, reading secrets, and running code from
outside the places the agent may write or from the network. [Writing a policy]({{< ref "policy.md" >}})
covers every rule field.

Your agent can do most of the work from your own sessions. Paste this into the coding agent
you use:

```markdown
Find the session history of the coding agents I use on this machine, such as
Claude Code, Codex, OpenCode, agy or pi, and collect the shell commands the
agent ran and the files it read or wrote, each with its working directory, the
session's project directory, and the session's `HOME` and `PATH`. Pick the
ones whose outcome I care about, such as deleting, pushing, rewriting history,
reading secrets or writing outside the project, and a few harmless
look-alikes. Write them as `hellnah` corpus files in
`~/.config/hellnah/corpus/`, one file per project or theme, with what I want
for each: `always_deny`, `ask_user`, `allow` or `let_harness_decide`. Then
write the rules in `~/.config/hellnah/` that give those decisions, using
https://github.com/romnn/hellnah/tree/main/policy as a reference, and run
`hellnah test` until every case holds. Replace tokens, passwords and other
secrets in a command with made-up values. Ask me where you are unsure.
```

## 3. Check it

{{< command "hellnah test" >}}

`hellnah test` runs every rule's examples and every corpus case. Run it after each change to the
policy; [Testing a policy]({{< ref "testing.md" >}}) explains what it checks and how to read a
failure.

## 4. Try it in log-only mode

In log-only mode `hellnah` answers nothing and appends what it would have answered to a file, so you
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
what each line holds and how to find the calls where `hellnah` would have answered differently.

## 5. Turn it on

Once the log looks right, let `hellnah` answer. Replace the hook's command, and let a crash or a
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

- [Writing a policy]({{< ref "policy.md" >}}) for every rule field.
- [Testing a policy]({{< ref "testing.md" >}}) to build a corpus from your own sessions.
