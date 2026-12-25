# 36. An edit in place leaves a file

**Status:** accepted · **Date:** 2026-12-25

## Context

G4 makes a path a step changes unknown to the steps after it, since the step may leave anything
there, a symlink included. A redirection is the exception: the shell opens the path for output, so
what is there keeps its kind and only its content is new. Editing a file and looking at the result,
as in `sed -i s/a/b/ notes.txt; cat notes.txt`, is among the most common things agents do, and the
read could not be settled: `notes.txt` might by then have led to a secret (#377).

## Decision

- `sort -o FILE` opens `FILE` for output, as a redirection does.
- `sed -i` puts a new regular file in the place of each file it edits. Where no symlink was at the
  path, a later step finds there what an open for output leaves: a file, or what was there, of
  unknown content.
- Where a symlink was at the path, or may have been, the path stays unknown. So does a backup, which
  is what was at the name before, a symlink included.
- Only a program the policy trusts to be the one its model describes gives either.

## What this amends

- **ADR 20, G4,** and **ADR 26,** by one more thing known of what a change leaves.

## Consequences

- `sed -i s/a/b/ notes.txt; cat notes.txt` is decided as `cat notes.txt` is, and
  `sed -i s/a/b/ .env; cat .env` still asks where reading `.env` does.
- `sed -i s/a/b/ tool.sh; ./tool.sh` still runs a file the command changed, which no `programs` entry
  trusts.
- A symlink `sed -i` replaced is not read as the file it now is.

## References

- #377; ADR 7, ADR 20, ADR 26.
