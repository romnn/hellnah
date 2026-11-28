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

## Requirements agreed so far

- **Language:** Rust, shipped as one static binary through Homebrew.
- **Decisions:** `always_deny`, `ask_user`, `allow` and `let_harness_decide`.
  - `let_harness_decide` is the default, so Claude Code's and Codex's frontier classifiers keep
    deciding the grey zone.
  - Across one command line, any `always_deny` part denies the whole line.
  - Otherwise, any `ask_user` part asks the user.
  - The line is allowed only if every part is allowed and nothing was unresolvable.
  - In every other case the harness decides.
  - `ask_user` fails closed when nothing can prompt.
- **Pipeline:**
  1. Rules in our own simple grammar.
  2. A risk scorer for unclear commands, in the spirit of sh-guard. It may only escalate.
  3. An optional classifier for harnesses without a safety model: a built-in tiny CPU model, or any
     external endpoint kept warm.
  4. Otherwise the harness decides.
- **Parsing:**
  - a real shell parser, with recursive unwrapping driven by data tables;
  - parse errors and unresolvable parts never allow;
  - zsh support for macOS.
- **Matching:**
  - semantic: subcommands, and flags in any position with aliases and bundled short flags;
  - environment variables and redirect targets.
- **Paths:**
  - arguments resolve to paths with an effect: read, write or delete;
  - paths resolve against the effective working directory, including an earlier `cd`, with `~`,
    `..` and symlinks resolved;
  - rules match named locations such as the workspace, `tmp`, home and the writable roots;
  - for example, a delete inside the workspace goes to the harness, one outside it asks;
  - the same model covers file tools, which protects nested `.git` directories.
- **Tests:**
  - every rule carries positive and negative examples, checked against the whole policy when it
    loads, and an example may expect "can't tell";
  - a broken example fails the policy load;
  - a shared adversarial corpus;
  - property tests, for example that adding a wrapper never turns a deny into an allow.
- **Fuzzing:** differential fuzzing against the real shells.
  - Our parser must accept and reject exactly what `bash -n` and `zsh -n` do.
  - A traced, sandboxed run must start exactly the commands we extracted.
- **Export:** settings that are not decisions per call are exported into each harness's native
  config. That covers writable roots, sandbox directories and coarse fallback rules.
- **Performance:** a few milliseconds per decision at p99, not counting the classifier, with no
  daemon.
