---
title: Reference
description: Every name, predicate and location a rule's `when` may use, with its type and the calls that provide it.
weight: 8
---

# Reference

A rule's `when` may use these names, predicates and locations. A name in a program's namespace,
such as `git.force`, loads only in a rule whose every command provides it.
[Writing a policy]({{< ref "policy.md#conditions" >}}) and
[Commands]({{< ref "commands.md#facts" >}}) say what sets each one. `hellnah reference` prints
the same list, and `hellnah reference git` only the names every call has and git's.

<!-- Generated from `hellnah reference` to the end of the page; a test fails when it differs. -->
| Name | Type | Provided by |
| --- | --- | --- |
| `dynamic_code` | a boolean | every call |
| `args` | a list of strings | every call |
| `flags` | a list of strings | every call |
| `read_only` | a boolean | a "*" rule, and a rule on a program hellnah has a model for |
| `flag(option, …)` | a boolean | a command rule |
| `value(option)` | a string | a command rule |
| `env(variable)` | a string | a command rule |
| `arg(glob, …)` | a boolean | a command rule |
| `inside(location, …)` | a boolean | an access rule |
| `outside(location, …)` | a boolean | an access rule |
| `by(command, …)` | a boolean | an access rule |
| `matches_glob(glob, …)` | a boolean | any string, as `gh.repo.matches_glob(glob, …)` |
| `check(name)` | a boolean | every rule |
| `check(program, argument, …)` | a boolean | every rule |
| `workspace` | a location | inside() and outside() |
| `tmp` | a location | inside() and outside() |
| `home` | a location | inside() and outside() |
| `root` | a location | inside() and outside() |
| `programs` | a location | inside() and outside() |
| `committed` | a location | outside() |
| `git.changes_branches` | a boolean | git branch |
| `git.checkout` | a string | `git` alone, and every git command hellnah knows but clone, help, init, version |
| `git.clean_deletes` | a boolean | git clean |
| `git.config` | a list of strings | every git call |
| `git.deleted` | a list of strings | git push |
| `git.discards_changes` | a boolean | git checkout, git checkout-index, git restore, git switch |
| `git.env` | a list of strings | every git call |
| `git.force` | a boolean | git push |
| `git.hard` | a boolean | git reset |
| `git.message` | a string | git commit, git tag |
| `git.pinned_lease` | a boolean | git push |
| `git.push_repo` | a repository name | git push |
| `git.pushed` | a list of strings | git push |
| `git.rebasing` | a boolean | `git` alone, and every git command hellnah knows but clone, help, init, version |
| `git.remote_default` | a string | git push |
| `git.remotes` | a list of strings | `git` alone, and every git command hellnah knows but clone, help, init, version |
| `git.repo` | a repository name | `git` alone, and every git command hellnah knows but clone, help, init, version |
| `gh.body` | a string | gh issue comment, gh issue create, gh issue edit, gh pr comment, gh pr create, gh pr edit, gh pr review |
| `gh.notes` | a string | gh release create |
| `gh.repo` | a repository name | gh pr merge |
| `gh.title` | a string | gh issue create, gh issue edit, gh pr create, gh pr edit, gh release create |
| `kubectl.reads_secrets` | a boolean | `kubectl` alone, and every kubectl command hellnah knows |
