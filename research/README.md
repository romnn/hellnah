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

No existing tool combines:

- a real parser;
- recursive unwrapping of wrappers;
- flag matching that ignores position and understands aliases and bundled flags;
- path awareness;
- inline examples per rule;
- identical behavior across harnesses.

Eleven tools were tested hands-on with their default configurations.

- **Never allowed a dangerous command:** cc-safety-net, dcg, nah and cc-bash-guard. Of those:
  - cc-safety-net is the only path-aware one, and defers everyday commands to the harness;
  - dcg denies every `rm -rf`, even inside the workspace;
  - cc-bash-guard only catches literal forms.
- **Allowed some:** longline, rippy, tool-gates, cc-toolgate and agent-permissions, mostly secret
  reads through `cat`, `head`, `base64` and `cp`, and `find -delete`.

Eight failure classes recur across the tools, listed in [eval/README.md](eval/README.md). They set
the bar for hellnah.

## What came of it

The requirements first gathered here became the decisions in [../adr/](../adr/README.md), and
[../docs/plan.md](../docs/plan.md) shows how they fit together. Some changed on the way:

- **Nothing is exported** into a harness's own config, rules and writable roots included
  ([ADR 9](../adr/0009-the-policy-holds-every-rule.md)).
- **No risk scorer stands in the pipeline.** A risk scorer or local classifier for the harnesses
  without a safety model of their own is designed when it is needed (#98).
- **Rules are a checked subset of CEL**, not a grammar of our own
  ([ADR 2](../adr/0002-rule-conditions-are-one-checked-cel-expression.md)).
- **hellnah decides the command as written** and leaves containing what runs to the sandbox
  ([ADR 20](../adr/0020-hellnah-decides-the-command-as-written.md)).
