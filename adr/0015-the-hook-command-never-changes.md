# 15. The hook command never changes

**Status:** accepted · **Date:** 2026-12-06

## Context

Log-only mode was chosen by `--log-only <file>` on the hook's command line. Turning it on or off
changed every hook registration, and Codex then skipped the changed hook until someone trusted it
again under `/hooks`, so for a while hellnah answered nothing at all. The log was written only
while hellnah did not answer, so a policy change could not be checked against real sessions once
hellnah enforced it.

## Decision

The hook command is `hellnah hook <harness>`, nothing else, in every mode.

How the hook runs is a setting in the policy's one `[settings]` table: the `log` file, and a
`mode` per harness, `answer` or `log_only`, under `[settings.<harness>]`. While `log` is set, every
decision is logged, answered or not. `programs`, which the engine reads, is a setting too.

The decision reads the settings before the call and tells the supervising hook its mode first, so
that a later failure is answered as that mode answers it (ADR 14). A failure before the mode is
known is a deny, and settings that do not load, such as in a policy file that is not TOML, leave
the hook answering. A tool hellnah has no opinion on still gets no answer then.

A record that cannot be written to the log is reported, and the decision stands: the log records,
and a full disk should not block every call.

## Consequences

- Turning log-only mode on or off is an edit to the policy, with nothing to trust again.
- A harness whose own rules are gone must stay in `answer` mode, since log-only mode would leave
  it with no rules at all.
- Codex keys a hook's trust by its place among the hooks, so hellnah is registered first there.
- A registration that still passes `--log-only` denies every call, saying what replaces it.
- In log-only mode, a policy whose settings do not load denies, as in any mode.

## References

- #90
- ADR 8, ADR 14
