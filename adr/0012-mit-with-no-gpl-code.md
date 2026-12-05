# 12. MIT, with no GPL code vendored or linked

**Status:** accepted · **Date:** 2026-12-06

## Context

hellnah is meant to be shipped in other people's setups, dotfiles and images. Some of the best
references for shell behavior are GPL-licensed, such as bash-oracle and the yash-syntax parser.

## Decision

hellnah is MIT-licensed, and no GPL code is vendored into it or linked into any of its binaries.

## Consequences

- yash-syntax was excluded from the parser choice (ADR 1).
- bash-oracle runs only as an external test oracle in the fuzzer's container, which is built
  separately and never shipped.

## References

- [LICENSE](../LICENSE)
- [research/parser.md](../research/parser.md)
- `crates/hellnah-parser-fuzz/oracle/Dockerfile`
