---
title: Codex
description: What each hellnah decision will do in OpenAI's Codex CLI, which hellnah has no hook for yet.
weight: 2
---

# Codex

> [!NOTE]
> `hellnah` has no hook for Codex yet; `hellnah hook claude` is the only one. This page says what
> each decision will do there, from live probes of Codex's hooks.

Codex's hooks can deny, but cannot ask, and can allow only a prompt Codex raises itself. Every
hook failure lets the call run, and `write_stdin` bypasses hooks. So in Codex, `hellnah` will add
denies and their reasons, while Codex's execpolicy rules and sandbox stay the layer that enforces.

## What each decision will do

{{< decision-tree "codex" >}}
