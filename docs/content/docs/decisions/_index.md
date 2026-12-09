---
title: Decisions
description: The four decisions hellnah gives, how they combine, and what each one does in Claude Code, Codex, OpenCode, agy and pi.
weight: 2
---

# Decisions

`hellnah` answers every call with one of four decisions:

- `always_deny`: the call does not run, and the agent reads why.
- `ask_user`: you decide before it runs.
- `allow`: it runs without asking.
- `let_harness_decide`: `hellnah` says nothing, and the harness decides as if `hellnah` were not there.

## How they combine

Rules have no order: the strongest answer wins, a deny over an ask and an ask over an allow:

{{< decision-tree "claude-code" >}}

An allow must cover every program the call runs, each of them a shell builtin or a file in the
`programs` location, and no restriction may be left unsettled.
[Writing a policy]({{< ref "/docs/policy.md#answers" >}}) says how rules match.

## In each harness

What a decision does depends on the harness, since each one gives its hook different powers. In
Codex, for example, a hook cannot ask, so an ask becomes a deny that tells the agent a human must
run the command.

- **[Claude Code]({{< ref "claude-code.md" >}})** — `hellnah hook claude`, a `PreToolUse` hook.
- **[Codex]({{< ref "codex.md" >}})** — `hellnah hook codex`, a `PreToolUse` hook that can only deny.
- **[OpenCode]({{< ref "opencode.md" >}})** — `hellnah hook opencode`, run by a plugin.
- **[agy]({{< ref "agy.md" >}})** — `hellnah hook agy`, a `PreToolUse` hook in agy's global hooks file.
- **[pi]({{< ref "pi.md" >}})** — `hellnah hook pi`, run by an extension.
