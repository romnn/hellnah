# 10. Shell readings combine for safety

**Status:** accepted · **Date:** 2026-12-06

## Context

A harness may run a command through more than one shell: Claude Code and Codex can use bash or
zsh, and a command can start `sh -c` itself. The shells read the same text differently in places,
such as word splitting of an unquoted `$VAR` in zsh or `=cmd` at command position.

## Decision

The walk reads a command once for each shell the adapter reports the harness may run it with,
and each reading works out its own words and effects.

- `deny` and `ask` take any reading that gives them;
- `allow` needs every reading to allow.

A shell the engine does not model makes that reading opaque, which keeps the call from an allow
without hiding a deny or an ask from another reading.

## Consequences

- Which of the reported shells a harness picks never turns a deny into an allow.
- A shell the adapter does not report, such as a shell set through pi's `shellPath`, is not read.

## References

- [docs/plan.md](../docs/plan.md), "Dialects"
- ADR 1
