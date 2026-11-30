---
title: agy
description: What each hellnah decision will do in the Antigravity CLI, agy, which hellnah has no hook for yet.
weight: 4
---

# agy

> [!NOTE]
> `hellnah` has no hook for agy yet; `hellnah hook claude` is the only one. This page says what
> each decision will do there, from live probes of agy's hooks.

agy's hook can deny, ask and allow. It is registered globally, since agy skips a workspace's
hooks until the workspace is trusted, and agy blocks a call when the hook fails.
`--dangerously-skip-permissions` turns every ask into a run, and the hook cannot tell it is on.

## What each decision will do

{{< decision-tree "agy" >}}
