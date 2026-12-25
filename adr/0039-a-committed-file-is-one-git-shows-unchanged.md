# 39. A committed file is one git shows unchanged

**Status:** accepted · **Date:** 2026-12-25

## Context

Some projects commit their `.env` with development defaults and keep the real secrets in an ignored
`.env.local`. A rule on reads of `**/.env` cannot tell the two apart. A list of the checkouts whose
`.env` is harmless goes stale, and goes on trusting a file after someone adds a secret to it. Asking
about a committed file protects nothing, since `git show HEAD:.env` prints the same bytes (#390).

A `check()` cannot settle it. It reads the machine before the command runs, so it would allow
`echo A=1 >> .env; cat .env`.

## Decision

- `committed` is a built-in location: the files whose contents are the ones `HEAD` has for their
  path. It compares contents, not whether git tracks the file, since a tracked file may hold a new
  secret and `git add` alone makes one tracked.
- Only `outside()` takes it, and only a file git surely shows to be committed is in it. A file git
  cannot tell of, one a step before may have changed, and any file after a commit or another git call
  that may move `HEAD` stay outside, so a rule keeps applying to them. `inside(committed)` would need
  the opposite for a doubtful file, and no rule needs it.
- The file is the one the path leads to, since its contents are what a read prints.
- git tells what `HEAD` has through the lookup of ADR 16, with the git on the harness's `PATH` where
  `programs` trusts it. hellnah compares it with the file it reads itself, so no filter the
  repository sets runs. A file git converts on checkout, such as one with CRLF line endings, counts
  as not committed, and so does one of more than 64 KiB or that is not UTF-8.
- The index has to hold the same, since `git diff --cached -- .env` names the file and prints what is
  staged for it.
- A condition is read from the left, so with `inside()` first git is asked only about files that are
  in its lists.

## Consequences

- `cat .env` leaves the rule while `.env` is as committed, for a tool's read as for a command's.
- A repository may commit a real secret. The location says nothing about that, so a policy decides
  whether to name it (ADR 6).
- A search names its directory, which is no committed file, so `grep -rn API_PORT .` still asks where
  the only `.env` below is committed.

## References

- #390; ADR 6, ADR 16, ADR 21
