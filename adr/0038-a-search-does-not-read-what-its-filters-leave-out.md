# 38. A search does not read what its filters leave out

**Status:** accepted · **Date:** 2026-12-25

## Context

For a recursive search, `inside()` looks for a file of the location below the searched directory. The
model knew that `rg` skips hidden files and that `grep --include` skips others, but only as "may skip
files". So once a repository held a `.env`, a rule on `**/.env` was unsettled for `rg foo`, the most
common way agents search code, and the call went to the harness (#373).

What a search skips decides which files it reads, so it belongs in the walk that looks for them. In
265 logged `rg` calls that rules had left unsettled, the tree without its hidden names was still too
large to list for 258, since the walk stops after 4,096 names and a build directory holds more. The
tree `rg` itself visits fit for 244.

## Decision

- A search's effect carries its filter, and the walk below its directory leaves out the names the
  filter surely skips, and what lies below them. Any other file may be read, as before.
- A filter only says that a name is skipped. A pattern the walk cannot represent skips nothing, and
  one that lets names back in, but cannot be represented, lets every name in.
- `grep`: the last `--include` or `--exclude` glob that matches a file's name decides, and where none
  does, the first one says whether the rest is read. `--exclude-dir` skips a directory by its name.
- `rg` skips hidden names and what the ignore files name, unless a `-g` or `--iglob` glob or a `-t`
  type takes the name or a `!` pattern lets it back in. With any such glob or type, every file they
  do not take is skipped. They and `!` patterns are compared by their last component alone, which
  lets in more than `rg` does.
- The walk reads `.gitignore`, `.ignore` and `.rgignore` in every directory it enters and in those
  above the searched one. Of the patterns that ignore, only those of one component count, and
  `.gitignore`'s only inside a repository, as for `rg`.
- A type whose names the model does not list may take any name, as `-t sh` takes `.env`.

## Consequences

- `rg foo`, `rg foo -g '*.rs'` and `grep -rn foo --include='*.rs' .` are settled next to a `.env`.
  `rg --hidden foo`, `rg foo config/.env` and `rg foo` with `!.env` in an ignore file are not ruled
  out.
- `rg --hidden foo` still counts as reading a `.env` that `.gitignore` names.
- `rg -L` and `grep -R` may leave the tree through a symlink, so their filters do not count.
- `grep -r` over a tree with more than 4,096 names stays unsettled, since `grep` has no ignore files.
- A global ignore file and `.git/info/exclude` are not read. A `!` pattern there is the user's setup
  (ADR 20, X6).

## References

- #373; ADR 20 (G3, G6)
