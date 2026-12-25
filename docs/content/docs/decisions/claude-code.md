---
title: Claude Code
description: What each decision does in Claude Code, what happens when hellnah fails, and how hellnah reads Claude Code's shell snapshot.
weight: 1
---

# Claude Code

`hellnah hook claude` answers Claude Code's `PreToolUse` hook for the tools it reads: `Bash`,
`PowerShell`, `Read`, `Write`, `Edit`, `MultiEdit`, `NotebookEdit`, `Grep`, `Glob` and `LS`. A
`PowerShell` command is left to Claude Code, since `hellnah` does not read PowerShell, unless a
[rule on the whole command]({{< ref "/docs/policy.md#rules-on-the-whole-command" >}}) denies or
asks about it through a check.
[Getting started]({{< ref "/docs/getting-started.md" >}}) shows how to register it.

## What each decision does

{{< decision-tree "claude-code" >}}

An allow never overrides Claude Code's own ask and deny rules, so a call you want `hellnah` to allow
needs any native ask rule that covers it removed. A deny or an ask starts with what each deciding
rule matched, in brackets, then the first rule's reason. The answer `hellnah` prints for a denied
force push:

```json
{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"hellnah: [git push] - Force pushes rewrite shared history."}}
```

## MCP tools

Claude Code names an MCP tool `mcp__<server>__<tool>`, with every character of the server's name but
letters, digits, `_` and `-` written as `_`, so a rule names the server `team docs` as
`mcp:team_docs/*`. Since version 2.1.274 it reports the server too, so
`mcp__gateway__tracker__search` is the tool `mcp:gateway/tracker__search` of the server `gateway`.
In an older version such a name splits more than one way: a deny or an ask of any tool it may stand
for holds, and no allow does.

## A call that leaves the sandbox

Claude can ask to run a Bash command outside Claude Code's sandbox, with
`dangerouslyDisableSandbox`. An allow would approve that without asking you, so for such a call
`hellnah` never answers `allow` and leaves it to Claude Code. A deny or an ask holds as for any
other call.

## When hellnah fails

- **A policy that does not load** answers every call `hellnah` decides with `deny`, the error
  and how to fix it, so a mistake in the policy never lets calls through. Run `hellnah test` after every change;
  it reports the same error before any session sees it.
- **A decision that fails** is denied with the reason: an internal error, a crash, a payload over
  16 MiB, an answer Claude Code could not read, or no answer within 5 seconds. The hook decides in
  a child process of its own and answers for it.
- **A `hellnah` that cannot run,** such as a missing binary, or a hook timeout of 5 seconds or less,
  blocks the call only when the hook is registered with `"onFailure": "block"`, as
  [Getting started]({{< ref "getting-started.md" >}}) does.

## A project's settings

`"disableAllHooks": true` in a project's `.claude/settings.json` or `.claude/settings.local.json`
turns off the hooks in your own settings, `hellnah` included; a hook an administrator installs in
managed settings keeps running. The example policy asks before a write to either file.

## Claude Code's shell snapshot

Before each Bash command, Claude Code sources a snapshot of your interactive shell, from
`~/.claude/shell-snapshots/` (or `$CLAUDE_CONFIG_DIR/shell-snapshots/`). A function or alias there
can stand in for any program, so for a Bash call `hellnah` reads every snapshot in that directory and
leaves a call to a name they define to Claude Code.

- A function stays defined until the command removes it with `unset -f` or defines its own, and a
  fresh shell such as `sh -c` starts without it. An alias replaces the command's name before any
  function is looked up.
- Claude Code's own `find`, `grep`, `rg` and `pkill` wrappers are read as the programs of the same
  name. That is an approximation: they pass their arguments on, but `grep`'s adds ignore and
  exclusion options and `pkill`'s can refuse a call.

The hook is not told which snapshot a call sources, so every snapshot counts. That reading misses:

- a function or alias that no snapshot in the directory holds yet, such as on a session's first
  command, or one in a snapshot `hellnah` cannot read;
- a zsh global alias, which can stand anywhere in a command;
- a command name quoted to skip an alias, as `\ls` is, which `hellnah` still leaves to Claude Code;
- the snapshot's `PATH`: `hellnah` finds programs on the hook's own `PATH`, which Claude Code usually
  shares;
- the snapshot's shell options and exported variables, which `hellnah` reads as plain shell
  variables.
