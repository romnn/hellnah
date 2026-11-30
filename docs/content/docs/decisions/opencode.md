---
title: OpenCode
description: What each hellnah decision will do in OpenCode, which hellnah has no hook for yet.
weight: 3
---

# OpenCode

> [!NOTE]
> `hellnah` has no hook for OpenCode yet; `hellnah hook claude` is the only one. This page says what
> each decision will do there, from live probes of OpenCode's hooks.

OpenCode has no command hook, so `hellnah` will come as a plugin. The plugin reads the command,
its directory and its shell before OpenCode runs it, and gives the decision in OpenCode's
permission check, which sees only OpenCode's own reading of the command.

## What each decision will do

{{< decision-tree "opencode" >}}
