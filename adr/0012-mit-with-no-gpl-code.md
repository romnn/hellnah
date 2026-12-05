# 12. MIT, with no GPL code vendored or linked

**Status:** accepted · **Date:** 2026-12-06

## Context

hellnah is meant to be embedded in other people's setups and shipped in dotfiles and images.
The best references for shell behavior are GPL: bash itself, bash-oracle, and yash-syntax among
the Rust parsers.

## Decision

hellnah is MIT-licensed, and no GPL code is vendored into it or linked into any of its binaries.
GPL tools may run only as external test oracles in an offline container, as bash and bash-oracle
do for the parser fuzzer.

## Consequences

- yash-syntax was excluded from the parser choice (ADR 1).
- The fuzzer's oracle image is built separately and never shipped.
- Nothing checks dependency licenses automatically, so a new dependency's license is checked by
  hand when it is added.

## References

- [LICENSE](../LICENSE)
- [research/parser.md](../research/parser.md)
- `crates/hellnah-parser-fuzz/oracle/Dockerfile`
