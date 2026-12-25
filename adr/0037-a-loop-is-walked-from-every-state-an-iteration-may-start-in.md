# 37. A loop is walked from every state an iteration may start in

**Status:** accepted · **Date:** 2026-12-25

## Context

The walk followed a `for` loop over words it knew, one iteration per word, and stopped at `while`,
`until` and a `for` over words it did not know, since it could not tell how often they run or with
which values. Everything from there on was opaque. So a harmless loop was never allowed, and a
command a rule denies went unseen in a loop's body and after it (#371).

An unknown number of iterations is not unknown control flow. What one iteration does is known from
the state it starts in, and the states it may start in are the ones before the loop and the ones the
body leaves.

## Decision

- A loop whose number of iterations the walk does not know is walked from each distinct state its
  body may be entered in, once, until the body leaves no new one. Its variable, and what `read`
  sets, are unknown text. The states stay apart, so a value one iteration sets is known in the next.
- After the loop come the states its condition may end it in, and the ones a `break` leaves. A loop
  that ran no body succeeds; after any body it may have failed.
- One path into a loop may enter its body in 8 states. Beyond that the walk stops on the paths still
  in the loop, which nothing then allows, and goes on after it from the states that left it.
- The words of a `for` all expand before its first iteration, and are walked in order: one iteration
  for each known word, one of unknown text included, and any number of them where a word may be any
  number of words. More than 32 are taken as any number of unknown ones.
- `break` and `continue` without a count jump in the nearest loop of the same shell. With a count, in
  a condition, and from a function, a subshell or an `eval`, they stop the walk, as `return` does.
- A loop's commands share its input, so what they read of a here-document is unknown.
- `true` and `:` succeed and `false` fails, so nothing follows a `while true` but by a `break`.
- `read` into names a variable may have, `break` and `continue` are `read_only`, and `IFS=` before
  `read` only splits what it reads.
- Outside zsh a pipeline's last stage may run in the shell or in a child, by an option the shell may
  inherit. The walk goes on from both, where it stopped if the two differed, as they do for
  `… | while read -r x`.

## Consequences

- `while IFS= read -r f; do cat "$f"; done < list` is decided by its commands, and a deny on one of
  them, or on a step after the loop, holds.
- A path a loop reads from a file or a command stays unknown to a rule on places, and a command name
  it reads stays opaque.
- The arithmetic `for ((…))` and `select` stop the walk as before.
- After a loop whose body leaves more than 8 states, such as one that sets a variable to another
  value in each arm of a long `case`, a rule may miss what the last of them do later. Nothing allows
  the call.

## References

- #371; ADR 4, ADR 19, ADR 20 (G1).
