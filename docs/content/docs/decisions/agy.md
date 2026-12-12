---
title: agy
description: What each hellnah decision does in the Antigravity CLI, agy, where to register the hook, and the flag that turns an ask into a run.
weight: 4
---

# agy

`hellnah hook agy` answers agy's `PreToolUse` hook for `run_command`, its file tools `read_file`,
`write_file` and `edit_file`, `search_web`, and `call_mcp_tool`, through which agy calls every MCP
tool.
[Getting started]({{< ref "/docs/getting-started.md#4-register-it-in-log-only-mode" >}}) shows how to
register it.

Register it in agy's global hooks file, `~/.gemini/config/hooks.json`. agy skips a workspace's own
`.agents/hooks.json` until you trust the workspace, and runs the agent's commands meanwhile.

## What each decision does

{{< decision-tree "agy" >}}

## Limits

- **`--dangerously-skip-permissions`** turns every ask into a run. The hook is not told that the
  flag is on, so `hellnah` cannot deny instead. Denies still hold under it.
- **A hook that fails** blocks the call: a timeout, a crash or an answer agy cannot read. agy waits
  30 seconds for the hook unless its entry sets another `timeout`, and `hellnah` denies a call it
  cannot decide within 5 seconds itself.
- **An MCP call starts with a read.** Before it calls an MCP tool, agy reads the tool's schema from
  `~/.gemini/antigravity-cli/mcp/<server>/<tool>.json` with `read_file`, a call of its own. A rule
  that denies or asks about reads outside the workspace refuses that read, and the agent may then
  not make the MCP call.
- **An eager MCP tool** is one agy's docs call by its own name, `mcp_<server>_<tool>`, which splits
  more than one way, so `hellnah` leaves it to agy.
