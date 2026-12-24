# 31. An interpreter's written code changes only what its words name

**Status:** superseded by [ADR 35](0035-an-opaque-child-changes-only-what-its-words-name.md) · **Date:** 2026-12-24

## Context

An interpreter's inline code is opaque, and G4 made every path unknown after words hellnah cannot
read. So `python3 -c 'print(1)' && git push` lost the push's facts, and every program after it
"may run a file outside `programs`", while `python3 fix.py && git push`, which runs the same code
from a file, kept them: ADR 20 leaves what a script does beyond its words to the policy's trust in
the program (X1). Agents edit files with a quoted here-document to `python3 -` all day; in two days
of one decision log, 31 of 118 unsettled pushes of an ordinary branch had one before the push
(#358).

A shell's opaque code, as in `eval "$x"`, runs in the shell itself and may change the directory,
`PATH`, functions and variables of the steps after it. An interpreter is a child process and
changes none of these.

## Decision

- Code an interpreter such as `python3`, `node`, `perl` or `ruby` runs whose text hellnah reads,
  a code option's word or stdin such as a quoted here-document, as written in the command or
  expanded from the environment the harness reports, stays opaque, so nothing allows the call,
  but it changes nothing for the later steps beyond the paths the interpreter's other words name,
  which have the fallback's effects as a script's arguments do.
- node, perl and ruby read options after a code option's word, as `node -e CODE -i` then reads
  stdin as code, so their code counts only for the option and its word alone: node's `-e` and
  `--eval`, perl's `-e` and `-E`, and ruby's `-e`, each of which takes the next word whatever it
  looks like. node's `-p` takes its word only where one follows, and ruby's `-E` names an
  encoding, so they stay opaque. Python's `-c` ends its options.

## What this amends

- **ADR 20, G4.** Words hellnah cannot read still make every path unknown after them, but for an
  interpreter's written code, whose changes are the program's own (X1).

## Consequences

- `python3 -c 'print(1)' && git push` keeps the push's facts, so a force push after it still
  denies, and `python3 -c '…'; cat README.md` reads the file as the snapshot has it.
- `python3 -c "$x"`, `curl … | python3 -`, `eval "$x"` and `sh -c "$x"` still leave every later
  path unknown.

## References

- #358, ADR 20, ADR 29
