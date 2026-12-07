# 17. A push is the refs it requests, and the remote is trusted

**Status:** accepted · **Date:** 2026-12-07

## Context

A `git push` rule must be able to say what the push updates, so that it can allow a pull request
branch and leave the default branch, tags and deletions to the user (#112). git matches every
destination against the refs the receiving server advertises before it uses the name, even a full
one such as `refs/heads/feat`. On the server, a ref can be a symref, and a `proc-receive` hook can
choose the ref an update lands on. No local state shows either.

## Decision

- `git.pushed` and `git.deleted` name the refs the client requests. The remote's own ref layout,
  its symrefs and hooks are trusted not to alias them.
- They are worked out in one resolver in the git model, from the parsed push and read-only state
  of the repository behind the gate of ADR 16. That state is the current branch, the push settings
  and the local refs the push's sources may name. The condition layer only binds the values.
- Each is unknown wherever local state does not settle it:
  - a destination that is no full ref name, which git matches against the remote's refs;
  - a source that is not `HEAD` or exactly one local ref, which may be an object id, the all-zero
    one included, which deletes;
  - pushes that enumerate refs (`--all`, `--tags`, `--mirror`, `--prune`, follow-tags,
    wildcards);
  - submodule pushes, push mappings, and a branch named alone under `push.default=upstream`,
    which goes to its upstream;
  - a source `@`, and a `--delete` name that starts with `+`;
  - a receiver that is no configured remote, such as a URL, a path, a group or a legacy remote,
    whose settings hellnah does not read, so the push is not shown to be unforced;
  - a remote reached through `pushurl`, several URLs or a URL rewrite, whose default is unknown.
- `git.force`, which only `git push` provides, comes from the same resolver. It includes
  leases and the receiver's forcing settings, and `git.pinned_lease` is true only when every lease
  names a full commit id at the hash width git reports, and no submodule push may follow.

## Consequences

- A policy can allow branch pushes positively, with `git.pushed` and `git.remote_default`.
- A server that aliases a branch to the default one defeats such a rule. That is accepted.
- `git.remote_default` is the default as git last fetched it, which can lag the server's.
- An abbreviated lease is no pin, so a rule that denies unpinned force pushes denies it.
- #174 made `git.force` push-only; `git clean` has `git.clean_deletes`.

## References

- #112, #111, #131; ADR 16.
