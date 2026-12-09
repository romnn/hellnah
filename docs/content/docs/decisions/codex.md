---
title: Codex
description: What each hellnah decision does in OpenAI's Codex CLI, and the calls Codex runs without asking the hook.
weight: 2
---

# Codex

`hellnah hook codex` answers Codex's `PreToolUse` hook for shell commands and `apply_patch`.
[Getting started]({{< ref "/docs/getting-started.md#4-register-it-in-log-only-mode" >}}) shows how to
register it.

Codex's hook can deny a call, but can neither ask nor allow. So in Codex, `hellnah` adds denies and
their reasons, and Codex's sandbox and its approval prompt or reviewer judge the rest, with no
execpolicy rules of your own: the policy holds every rule.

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
