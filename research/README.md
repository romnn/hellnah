# Research

Findings from 2026-11-26 that shape hellnah, the shared exec permission engine for coding agents.

- [existing-tools.md](existing-tools.md) surveys the tools that already gate agent shell commands,
  and what each does well.
- [harness-permissions.md](harness-permissions.md) covers each harness's native permission model,
  how a hook plugs in, live agy probes, and what a decision costs.
- [harness-contracts.md](harness-contracts.md) records what each harness does with each hook decision,
  headless and on hook failure, from live probes; the probe scripts are in
  [harness-contracts/](harness-contracts/).
- [local-classifiers.md](local-classifiers.md) covers local models for judging commands no rule
  covers.
- [eval/](eval/README.md) has the hands-on results for 11 tools against `research/eval/cases.toml`, and
  the runner that produced them.

## Bottom line

No existing tool combines a real parser, recursive unwrapping, flag matching that understands
aliases and bundled flags, path awareness, inline examples per rule, and identical behavior across
harnesses. [eval/README.md](eval/README.md) has the results for each of the eleven tools and the
eight failure classes that recur, which set the bar for hellnah.

## What came of it

The requirements first gathered here became the decisions in [../adr/](../adr/README.md), and
[../docs/plan.md](../docs/plan.md) shows how they fit together.
