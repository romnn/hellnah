# 35. An opaque child changes only what its program's words name

**Status:** accepted · **Date:** 2026-12-24

## Context

A program hellnah has no model of, such as `cargo test`, changes the paths its words name, and
what else it does is its own (ADR 20, X1), so a later push keeps its facts. A program hellnah does
have a model of, but whose call the model does not read in full, such as `node --test` or
`mise exec -- cargo test`, made every path unknown instead, so knowing more about a program
answered worse: an ordinary push after its tests asked (#404). ADR 31 had mended this for the code
an interpreter's words write out, with a kind of child of its own.

What a shell runs in itself, as `eval "$x"` does, may change its directory, `PATH`, functions and
variables. A child process changes none of these.

## Decision

- Code the walk does not read that runs in a process of its own keeps the call from an allow, and
  changes for the later steps only the paths its program's words name. A model that gives up on a
  call gives its words the fallback's effects, as a program without a model has. Where one of them
  names git or gh, the call may run it, so every repository may have changed.
- Every path is unknown after such a child where what it runs may be text the command makes: where
  a word is unknown, its standard input is another command's output, or a variable it gets is.
- An interpreter's code written out in the command is one such child, and its text names no path.
- A file that the value of a variable set for a program names counts as changed for the steps
  after the program, and every path does where the value is unread. What the program starts is
  still read from the snapshot, as the program's own words are.
- A child process gets the variables of what starts it: those the shell exports, and those set for
  the program alone. So `GIT_DIR=/x/.git timeout 60 git push` is read as `GIT_DIR=/x/.git git push`
  is, which every path being unknown had covered for.
- What a launcher does to the environment is said of the child it starts, and is no opaque child of
  its own: what `env` sets and removes by name, in that order, after the variables it was given. A
  variable `env` sets judges the program as the same assignment before the program's name does, so
  `env NAME=value PROGRAM` is read as `NAME=value PROGRAM` is, whether hellnah reads the value or
  not. A word that may be several, as an unquoted `NAME=$x` is, may name the program too, so that
  call stays unread. sudo, `mise exec`, `micromux exec` and `systemd-run` pass the environment on as
  their configuration says, and `env -i` empties it. Both are read as passing it on. Any of these
  keeps the call from an allow, and makes no path unknown. A rule may miss a call whose answer turns
  on a variable `env -i` removes, as `env -i gh pr merge 1` with `GH_REPO` set; agents do not write
  `env -i`, which 6,000 logged calls never do.
- A shell a program starts reads its own code exactly, whatever ran in the shell before it: code the
  walk could not read leaves the new shell's environment unknown, not its assignments and globs.
- Code the shell itself runs and the walk does not read still leaves everything unknown.

## What this amends

- **ADR 20, G4.** Every path is unknown after words hellnah cannot read only where they, or the
  code they stand for, are text of unknown content.
- **ADR 31** is superseded: its rule holds for every opaque child, whatever options the interpreter
  reads before or after the code.

## Consequences

- `node --test && git push`, `python3 -W ignore x.py && git push` and `mise exec -- cargo test && git
  push` keep the push's facts, so a force push after them is still denied.
- A rule on a program or a path holds behind a launcher with a variable in front, as in
  `FOO=1 nice ./tool`, where it was unknown.
- `env GIT_SSH_COMMAND="ssh -i $KEY" git push --force` meets a rule on a forced push,
  `env GIT_AUTHOR_NAME=t git commit` one on `git.env`, and a push after `env GIT_DIR=/x git status`
  asks as it does without `env` (#447).
- `TOKEN="$(cat t)" timeout 60 cat link` and `TOKEN="$(cat t)" bash -c 'cat link'` meet a rule on
  the file the link leads to, where the unread value hid it.
- A variable set in front of a launcher, as in `GIT_AUTHOR_NAME=t timeout 30 git commit`, reaches
  what the launcher starts only as part of its environment, so a rule on `git.env` still misses
  it (#323).
- `python3 -c "$x"`, `sh -c "$x"`, `curl … | python3 -` and `eval "$x"` still leave every later path
  unknown.
- A program that moves a branch without a git or gh call in the words hellnah reads, as a
  `node release.js` may, leaves the push's facts as they were, as `cargo test` does (X1).

## References

- #404, #358, #447, #323; ADR 20, ADR 29, ADR 31
