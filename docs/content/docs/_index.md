---
title: Documentation
description: How to set hellnah up, write and test a policy, and read the decisions it gives.
toc: false
---

# Documentation

The [README](https://github.com/romnn/hellnah#readme) shows how to install `hellnah`, turn on the
hook, and the shape of a rule. These pages go into the details.

- **[Getting started]({{< ref "getting-started.md" >}})** — from installing `hellnah` to a hook that
  answers every call, by way of log-only mode.
- **[Decisions]({{< ref "decisions" >}})** — the four decisions, the order `hellnah` checks them in,
  and what each does in Claude Code and in the harnesses without a hook yet.
- **[Writing a policy]({{< ref "policy.md" >}})** — locations, command rules, path rules, and how
  the decisions of several rules combine.
- **[Commands `hellnah` reads]({{< ref "commands.md" >}})** — the programs `hellnah` understands, the
  facts a rule can ask about, and what happens to a command it cannot read.
- **[Testing a policy]({{< ref "testing.md" >}})** — rule examples, the corpus of real calls, and
  building that corpus from your own sessions.
- **[Log-only mode]({{< ref "log-only.md" >}})** — trying a policy beside your current rules, and
  reading what it would have answered.
- **[Troubleshooting]({{< ref "troubleshooting.md" >}})** — a policy that does not load, a test that
  fails, and a call that is not decided the way you expect.
