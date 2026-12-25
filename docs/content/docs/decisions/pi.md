---
title: pi
description: What each hellnah decision does in the pi coding agent, which has no permission system of its own.
weight: 5
---

# pi

pi has no permission system of its own, so `hellnah` comes as an extension,
[`integrations/pi/hellnah.ts`](https://github.com/romnn/hellnah/blob/main/integrations/pi/hellnah.ts),
which runs `hellnah hook pi` for every tool call.
[Getting started]({{< ref "/docs/getting-started.md#4-register-it-in-log-only-mode" >}}) shows how to
install it.

## What each decision does

{{< decision-tree "pi" >}}

An `allow` rule changes nothing in pi, since every call that `hellnah` does not stop runs.

pi names an MCP tool `mcp__<server>__<tool>`, with every character but letters, digits and `_`
written as `_`, so a rule names the server `my-docs` as `mcp:my_docs/*`. A name in which that
leaves `__` inside the server, as `team--docs` does, splits more than one way, and a deny or an ask
of any tool it may stand for holds. The extension sees a call from a codemode script as it sees a direct one. pi has no
web tool of its own.

## Limits

- **An ask without a human** is blocked. Print mode has no UI, so the dialog answers no at once. In
  RPC mode the dialog waits 60 seconds for the client, then answers no.
- **When `hellnah` fails** to answer within 10 seconds, exits with an error or does not start, the
  call is blocked with the error as its reason. `hellnah` denies a call it cannot decide within 5
  seconds itself.
- **An extension that fails to load** stops pi from starting.
- **A project's own extensions** in `.pi/extensions` load once you trust the folder, and run inside pi,
  where they can change how the hellnah extension runs or turn it off. pi keeps that trust per folder,
  so the example policy asks before a write to `.pi/`.
