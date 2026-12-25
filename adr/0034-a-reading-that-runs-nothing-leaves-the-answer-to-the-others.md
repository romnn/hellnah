# 34. A reading that runs nothing leaves the answer to the others

**Status:** accepted · **Date:** 2026-12-24

## Context

ADR 10 allows a call only where every shell's reading of it allows. A reading that runs no program
has nothing to allow, so it held the call back, although running nothing is harmless. Agents meet
this with an unquoted glob in an option: bash passes `grep -rn --include=*.rs foo src` on as it is
where no file matches, while zsh prints an error and runs nothing. 1,459 of 28,772 calls that were
not allowed in eight days of one decision log held an unquoted `--include=*` (#374).

## Decision

- A reading is idle where it runs nothing an allow could cover and nothing that keeps the call
  from one: no program but wrappers `programs` trusts, no code the walk cannot read, and no rule
  that denies, asks or cannot be settled. The rules on writes judge its redirections.
- An idle reading takes no part in the answer while another reading is not idle.
- zsh names a command from its leading words, then globs, and opens its redirections last. A glob
  that matches no file ends the process that globs, with a failure: the child for a program, after
  which the shell goes on, and the shell itself for a builtin, a function or a glob in the name's
  place. The walk follows it, by the lookup that runs any other command.
- Where every reading is idle, as for `X=1`, the call is left to the harness, as before.
- `command -v` and `command -V` are a run of `command` that only reads, as `which` is, rather than
  a step of the shell's own.

## What this amends

- **ADR 10.** An allow needs every reading that is not idle to allow. A deny and an ask still take
  any reading that gives them.

## Consequences

- `grep -rn --include=*.rs foo src` is allowed where a rule allows bash's reading of it, whether or
  not a file matches the glob.
- The rules on writes still judge `> out.txt` in `ls *.nomatch > out.txt`, in bash's reading, as
  they do with the glob in quotes. zsh opens no file there.
- `command -v jq && jq . x.json` needs an allow for `command` as well as for `jq`, which a rule on
  `read_only` gives.

## References

- #374; ADR 10, ADR 19
