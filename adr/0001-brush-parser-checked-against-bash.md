# 1. brush-parser reads shell commands, and bash itself checks it

**Status:** accepted · **Date:** 2026-11-27

## Context

The engine decides on what a shell will run, so a parser that misreads valid input turns into a wrong
decision.
Three Rust parsers were compared on 272 inputs, 139 hand-picked cases and every corpus line, with
bash, dash, zsh and bash-oracle as references in an offline container.
[research/parser.md](../research/parser.md) has the inputs, numbers and failures.

- tree-sitter-bash, which Codex, Gemini CLI and longline use, is a grammar for editors.
  It misreads valid input without marking an error: a line continuation inside a command name, two
  assignment lines merged into one command, `test a == b` losing `==`, heredocs attached to the
  wrong command.
  longline's lowering on top of it also drops commands that run.
- rable agrees with bash most often and already prints bash-oracle's format, but it has one
  maintainer, and its words keep their quotes inside literal parts, so the word layer would be ours.
- brush-parser, the parser of the brush shell, rejected three valid inputs and misread none.
  Its typed tree separates literal from expanded word parts, which the walk needs.

## Decision

The engine parses shell text with brush-parser only.
Every parser gap must fail toward "can't tell": input brush rejects, and constructs it reads as
literal text such as bash 5.3's `${ cmd; }`, are opaque to the walk.

The parser is checked against bash, not trusted:

- a fuzzer compares brush's tree with bash-oracle's on generated and mutated inputs, through a
  printer from brush's tree to bash-oracle's format;
- `bash -n`, `zsh -n` and `dash -n` check acceptance;
- every shell runs in an ephemeral, offline container, never on the host.

bash-oracle is GPL-3.0 and only ever runs as a test oracle in that container; nothing links it.

## Consequences

- The walk parses words, substitutions and arithmetic a second time, because brush keeps them as
  text.
- A printer to bash-oracle's format, about 300 lines, exists only for the fuzzer.
- brush's API changes between minor versions, so upgrades need care.
- No parser reads zsh; the zsh reading comes from the bash tree, and zsh-only syntax is opaque.
- Revisit in favor of rable if the fuzzer finds brush structurally wrong more often than the spike
  did.
- That condition was evaluated on 2026-11-27 and brush stayed: rable agreed with the shells no more
  often on the same inputs and has misreads of its own, while brush's dangerous misreads, groups 1
  to 4 in [research/parser.md](../research/parser.md#fuzzing-results-2026-11-27), are detectable
  and the walk marks them opaque.

## References

- [research/parser.md](../research/parser.md) and `research/parser-spike/`
- `crates/yeahnah-parser-fuzz/`, the fuzzer, and its `oracle/Dockerfile`, the oracle image
- [docs/plan.md](../docs/plan.md), "The walk" and "Testing"
- <https://github.com/reubeno/brush>, <https://github.com/ldayton/bash-oracle>
