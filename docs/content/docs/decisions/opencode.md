---
title: OpenCode
description: What each hellnah decision does in OpenCode, which calls it can ask about, and what happens when the plugin fails.
weight: 3
---

# OpenCode

OpenCode has no command hook, so `hellnah` comes as a plugin,
[`integrations/opencode/hellnah.ts`](https://github.com/romnn/hellnah/blob/main/integrations/opencode/hellnah.ts),
which runs `hellnah hook opencode` for every tool call.
[Getting started]({{< ref "/docs/getting-started.md#4-register-it-in-log-only-mode" >}}) shows how to
install it.

## What each decision does

{{< decision-tree "opencode" >}}

OpenCode can only ask about a call it checks itself, and a shell command may get no check, as
`cd dir` gets none. So the plugin asks only for a direct call of a file tool:

- `read`, `write`, `edit` and `patch`
- `glob` and `grep`
- `webfetch` and `websearch`
- an MCP server's tools

Every other call an ask rule matches is denied, with a reason saying that a human must run it. That
includes every shell command, and a tool called from OpenCode's code mode, where OpenCode calls MCP
tools unless the server's configuration sets `codemode` to `false`. An allow of a call from code
mode is left to OpenCode's own rules: its check names the tool, but under the id of the code-mode
call around it, so the plugin cannot apply its answer there.

The plugin names a tool `mcp:<server>/<tool>` only when its namespace is one of the MCP servers
OpenCode lists, since OpenCode's own tools have namespaces too. A server named like one of those
namespaces, such as `automation`, makes OpenCode's own tools there count as its tools.

## Limits

- **`opencode run --auto`** approves a file tool's ask without a prompt. The plugin is not told
  that the flag is on.
- **A project's own plugins** in `.opencode/` run inside OpenCode and can change how the hellnah
  plugin runs, or turn it off. The example policy asks before a write there or to `opencode.json`, an ask that
  `opencode run --auto` approves.
- **A plugin that fails to load** is skipped, and OpenCode then runs every call without it.
- **When `hellnah` fails** to answer within 10 seconds, exits with an error or does not start, the
  call is blocked with the error as its reason. `hellnah` denies a call it cannot decide within 5
  seconds itself.
