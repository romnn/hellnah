# 18. A repository is the github.com name a call requests, and unknown on any doubt

**Status:** accepted · **Date:** 2026-12-07

## Context

Rules such as "allow squash merges in these repositories" need the GitHub repository a call acts
on, not the checkout it runs in (#114). A checkout can lead gh to several repositories, through an
`upstream` remote, a default set with `gh repo set-default`, `GH_REPO` or `--repo`. The same
`owner/name` can also name different repositories on github.com and on an Enterprise host. gh
chooses with its own rules and may prompt or ask the network, and git pushes wherever a remote's
push URL, rewrites and submodules lead.

## Decision

- `gh.repo` on `gh pr merge` and `git.repo` on `git push` are the github.com repository the call
  requests, as `owner/name` in lowercase, since GitHub compares names without regard to case.
  GitHub's redirects after a rename or a transfer are trusted, as ADR 17 trusts the remote's refs.
- gh's choice is worked out in the gh model, from the argv, the environment and the repository's
  settings. Only `gh pr merge` has one so far, and it follows gh:
  - a pull request URL selects its own repository first, and leaves the name unknown, as does a
    selector that may be one;
  - then the last `--repo` unless empty, then `GH_REPO` unless empty;
  - then the remote that `gh repo set-default` marked, and then `upstream`, `github` or `origin`,
    or the only remote, only when `GH_PROMPT_DISABLED` is set and one remote ranks first.
- A name counts only on a host proven to be github.com: a URL or `github.com/owner/name`, or a
  bare `owner/name` with `GH_HOST=github.com`. Without `GH_HOST`, gh puts a bare name on the only
  host its config names, which hellnah does not read.
- The remotes come from the read-only lookup of ADR 16, run with the git gh finds on its `PATH`,
  and only when the policy's `programs` trust it. gh itself never runs. Every remote must have one
  plain github.com URL over HTTPS or SSH, a name without a dot, no `pushurl` and no remote helper,
  and no URL rewrite may apply: gh drops or reads any other remote differently, which may change
  its choice.
- For git, only `git push` to a remote it names has a name: a configured remote, no group, with
  one github.com URL, no `pushurl`, no rewrite and no submodule push. Any other push is unknown.
- The hook reports the values of `GH_REPO`, `GH_HOST` and `GH_PROMPT_DISABLED` into the request,
  and so the log, besides `XDG_CONFIG_HOME`, which git reads its user config from. A command that
  changes the environment leaves gh's choice unknown.

## Consequences

- A policy can allow `gh pr merge` in the repositories a `[let]` list names, and a checkout path
  never stands in for one.
- A user who wants the remote fallback sets `GH_PROMPT_DISABLED`, and one who passes bare names
  sets `GH_HOST=github.com`, in the environment the harness starts with.
- An SSH config that sends `github.com` elsewhere, or a GitHub redirect, defeats a rule. Both are
  accepted.
- Enterprise repositories, aliases, rewrites and forks with several remotes of equal rank stay
  unknown.
- #174 renamed `repo.name` to `gh.repo` and `git.repo`, each loading only on its command.

## References

- #114, #111, #112; ADR 16 (repository state from read-only git), ADR 17 (a push is the refs it
  requests).
