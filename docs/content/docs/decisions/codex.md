---
title: Codex
description: What each hellnah decision does in OpenAI's Codex CLI, and the calls Codex runs without asking the hook.
weight: 2
---

# Codex

`hellnah hook codex` answers Codex's `PreToolUse` hook for shell commands and `apply_patch`.
[Getting started]({{< ref "/docs/getting-started.md#4-try-it-in-log-only-mode" >}}) shows how to
register it.

Codex's hook can deny a call, but can neither ask nor allow. So in Codex, `hellnah` adds denies and
their reasons, and Codex's own execpolicy rules and sandbox stay the layer that enforces.

## What each decision does

{{< decision-tree "codex" >}}

## What the hook does not cover

Codex runs a call without the hook's answer when:

- **the hook crashes, times out or cannot start.** `hellnah` answers within 5 seconds: an error it
  catches, a payload over 16 MiB and a decision that would take longer all exit with status 2, which
  Codex reads as a deny. A crash it cannot catch, a missing `hellnah` binary and a hook timeout
  below 5 seconds let the call run. To deny those too, point the hook's command at a wrapper:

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
  after its definition changes, such as when you turn off log-only mode.
- **the agent types into a running program.** A command written to a shell or interpreter through
  `write_stdin` reaches no hook, so only the command that started the program is decided.
