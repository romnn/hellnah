# 10. Shell readings combine for safety

**Status:** accepted · **Date:** 2026-12-06

## Context

A harness may run a command through bash, zsh or `sh`, and does not always say which: Codex picks
one without naming it in the payload, and `sh` is dash on Debian and bash in POSIX mode on macOS.
The shells read the same text differently in places, such as word splitting of unquoted `$VAR`
in zsh, `=cmd` at command position, and `echo` with backslashes.

## Decision

The walk runs once for each shell the harness can select: bash, zsh and `sh`. A value whose
meaning differs between them is unknown under each shell where it differs.

- `deny` and `ask` take any reading that gives them;
- `allow` needs every reading to allow.

A shell the engine does not model, such as PowerShell, makes the call opaque. zsh-only syntax
that the bash parser rejects is opaque under zsh.

## Consequences

- Which shell the harness picks never turns a deny into an allow.
- A command whose meaning hangs on a shell difference gets no allow, even when one shell would
  have been safe.
- Each call is walked up to three times.

## References

- [docs/plan.md](../docs/plan.md), "Dialects"
- ADR 1, the parser
