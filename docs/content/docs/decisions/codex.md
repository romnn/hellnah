---
title: Codex
description: What each hellnah decision does in OpenAI's Codex CLI, and the calls Codex runs without asking the hook.
weight: 2
---

# Codex

`hellnah hook codex` answers Codex's `PreToolUse` hook for shell commands, `apply_patch`, MCP tools
and `webrun`, Codex's web search and page opener.
[Getting started]({{< ref "/docs/getting-started.md#4-register-it-in-log-only-mode" >}}) shows how to
register it.

A `webrun` call is decided as one web tool call for each search or page it batches. In answer
mode, one with a top-level field hellnah does not know, such as a `max_results` the model added,
or an operation in another shape, is denied with the field's name, since it may hide a search or a
page the policy never sees.

Codex's `PreToolUse` hook can deny a call, but can neither ask nor allow. So in Codex, `hellnah`
adds denies and their reasons, and Codex's sandbox and its approval prompt or reviewer judge the
rest, with no execpolicy rules of your own: the policy holds every rule.

## Approving escalations

A call that has to leave the sandbox, such as `git commit` writing `.git`, escalates: Codex asks its
reviewer model or you. With `approve_escalations` on, `hellnah` answers Codex's `PermissionRequest`
hook, which fires then, and approves the call when the policy allows it, so the reviewer and the
prompt are skipped. The hook also fires for an MCP call that Codex would ask you to approve, which
an allow of its tool then approves, unless its name, `mcp__<server>__<tool>`, splits more than one
way, as `mcp__gateway__tracker__search` does. Any other escalation goes to them as before.

```hellnah {title="~/.config/hellnah/default.toml"}
[settings.codex]
approve_escalations = true
```

Register the hook for that event too, beside its `PreToolUse` registration:

```toml {title="~/.codex/config.toml"}
[[hooks.PermissionRequest]]
matcher = "^(Bash|apply_patch|mcp__.*)$"

[[hooks.PermissionRequest.hooks]]
type = "command"
command = "hellnah hook codex"
```

It is off by default, since an escalated call runs outside the sandbox: an allow vouches for the
command as written, not for what the program then does, which inside the sandbox the sandbox would
have bounded. Without the setting, `hellnah` approves no escalation. Either way, a call the policy
denies or asks about is denied on both events, as Codex cannot ask, and any other escalation goes
to the reviewer or you.

## What each decision does

{{< decision-tree "codex" >}}

## What the hook does not cover

Codex runs a call without the hook's answer when:

- **`hellnah` cannot run,** such as when the binary is missing, or the hook's `timeout` is 5 seconds
  or less. A decision that fails is denied: an internal error, a crash, a payload over 16 MiB, or
  no answer within 5 seconds, since the hook decides in a child process of its own and answers for
  it. To deny when `hellnah` cannot run as well, point the hook's command at a wrapper:

  ```sh {title="~/.codex/hellnah-hook"}
  #!/bin/sh
  # Runs hellnah's Codex hook, and denies the call when hellnah cannot answer.
  hellnah hook codex
  status=$?
  if [ "$status" -ne 0 ]; then
    echo "hellnah could not answer (status $status); the call is blocked" >&2
    exit 2
  fi
  ```
- **you have not trusted the hook.** Codex skips a hook until you trust it under `/hooks`, and again
  after its definition or its place among the hooks changes. The command never changes, since the
  mode is a setting in the policy.
- **the agent types into a running program.** A command written to a shell or interpreter through
  `write_stdin` reaches no hook, so only the command that started the program is decided.
