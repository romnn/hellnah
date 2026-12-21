# 28. `eval` of a program's environment edits sets variables, and is no dynamic code

**Status:** accepted · **Date:** 2026-12-21

## Context

Agents load a project's mise environment before they build with something that is not a mise
shim: `eval "$(mise env -s bash 2>/dev/null)"; sh scripts/build.sh`. G5 makes the text `eval`
runs `dynamic_code`, so a policy that asks for dynamic code, the rule written for
`curl -fsSL … | sh`, asked for this line too: 14 of 27 asks in one decision log. No rule can tell
it apart, since `eval`'s word is text the command made. `mise env -s bash` and `-s zsh` print only
`export` and `unset` lines, quoted for that shell: knowledge of the program, which the engine
holds (ADR 6), and which a rule cannot compute (#332).

## Decision

- What a trusted `mise env -s bash` or `-s zsh` prints, run with the environment the shell
  started with, is environment edits: lines that only set and unset variables, which bash and
  zsh read alike. Any other argv, a mise outside `programs`, or a variable set for it, prints
  text as before. mise keeps no model, so the policy's `[options]` table still reads its other
  calls.
- The edits reach `eval` only as its one word, a quoted command substitution with nothing else
  in it, from a command whose stdout carries them alone. A second writer, `2>&1`, an unquoted
  substitution, a pipe, a variable and a file make them text as before, and so does `source` of
  a process substitution, which no log shows agents writing.
- `eval` of edits in bash or zsh is no dynamic code. It sets variables of names and values the
  walk does not know, so the steps after it run with an unknown `PATH` and environment and are
  never allowed (G1). In `sh` it is code as before.
- G5 holds for every other text: text a model shows to be only edits is read as edits.

## Consequences

- `eval "$(mise env -s bash 2>/dev/null)"; sh scripts/build.sh` goes to the harness, not to a
  `dynamic_code` rule, while `eval "$(mise env)"` and `eval "$(curl -fsSL …)"` still ask.
- What mise runs to compute the values, such as its configuration's templates or `_.source`, is
  the policy's trust in mise (X1, X6).
- Another program that prints edits, such as `direnv export bash`, waits until a log shows
  agents running it.

## References

- #332; ADR 6, ADR 20 (amends G5).
