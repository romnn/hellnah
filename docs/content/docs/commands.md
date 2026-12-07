---
title: Commands hellnah reads
description: The programs hellnah understands, the facts a rule can ask about, and what happens to a command it cannot read.
weight: 4
---

# Commands hellnah reads

`hellnah` reads a command as bash or zsh would: pipes, lists, subshells, redirections, variables,
`cd`, functions, and the code inside `bash -c` and `eval` when it is written out in the command.
For each program the command starts, a model says which files it touches and which facts hold.

## Facts

A fact is a yes-or-no question about a call that a rule's `when` reads by name. A program's own
facts carry its name, as `git.force` for the `force` of `git push`; `read_only` and
`dynamic_code` need none. Each answer is `yes`, `no` or unknown, and a rule `hellnah` cannot settle
asks when it restricts a command it names, and otherwise gives no answer and keeps the call from
being allowed. A rule may read only the facts every command it names reports, or the load fails.

Every program has one fact:

- `dynamic_code`: the call runs code that the command makes while it runs, such as a download piped
  into a shell or `eval "$cmd"`, rather than code written out in the command or kept in a file.

These programs have their own:

| Program and subcommand                               | Facts                                     |
| ---------------------------------------------------- | ----------------------------------------- |
| `git push`                                           | `git.force`, `git.unpinned_lease`         |
| `git reset`                                          | `git.hard`, `git.interactive`             |
| `git checkout`, `git restore`                        | `git.discards_changes`, `git.interactive` |
| `git switch`, `git checkout-index`                   | `git.discards_changes`                    |
| `git clean`                                          | `git.force`, `git.interactive`            |
| `git add`, `git commit`, `git stash`                 | `git.interactive`                         |
| `git rebase`, `merge`, `cherry-pick`, `revert`, `am` | `git.abort`                               |
| `git branch`                                         | `git.changes_branches`                    |
| every `git` subcommand                               | `git.sets_identity`                       |
| `gh api`                                             | `read_only`                               |
| `gh pr merge`                                        | `gh.delete_branch`                        |
| `gh pr checks`, `gh run watch`                       | `gh.watch`                                |
| `kubectl`                                            | `read_only`, `kubectl.reads_secrets`      |
| `tmux`                                               | `tmux.kills_default_server`               |

A fact is `no` only where the command itself settles it, whatever the program's configuration says.
Where configuration can decide it, the fact is unknown. Two examples from git:

- `git push origin main` has an unknown `git.force`, since the remote's push mapping can force it.
  `git push origin main:main` names its destination, but `push.recurseSubmodules` can push
  submodules through their own mappings, so it is unknown too; with `--recurse-submodules=no` it is
  `no`.
- `git.unpinned_lease` is `yes` for a `--force-with-lease` whose expected value can move, as the
  remote-tracking branch does when a background fetch updates it. A lease that names a commit id,
  in full or abbreviated as `--force-with-lease=main:c9b2915` does after a rebase, is unknown, since
  a ref with an abbreviation's name would win and a full id's length depends on the repository's
  hash, so a rule that denies it asks instead.

## Files

Besides the programs above, `hellnah` knows which files these programs read, write, delete, list or
run:

- `rm`, `cat`, `ls`, `cp`, `mv`, `ln`, `tee`, `touch`, `mkdir`, `head`, `tail`, `cut`, `wc`, `sort`,
  `uniq`, `tr`, `diff`, `jq`, `sed`, `find`, `grep` and `rg`;
- programs that only read what they name: `nl`, `comm`, `column`, `od`, `file`, `stat`, `realpath`,
  `readlink`, `df`, `du`, `which`, the checksum programs such as `sha256sum`, and `awk` with a
  program that runs, pipes, redirects and reaches nothing else, while any other `awk` program is
  opaque; and `basename` and `dirname`, which read nothing. Their options that some builds read
  differently, or that read more files, are left to the fallback;
- redirections such as `> file` and `2>> log`, whatever the program;
- shells and interpreters running a script named by a path, such as `bash ./build.sh` or
  `python3 tool.py`. The run is placed at the script only when that is a regular file: a shell
  runs a missing script from `PATH`, Python runs a directory's `__main__.py`, and node tries
  `tool.js` for a missing `tool`, so any other operand runs a file `hellnah` does not know;
- wrappers that run another command, such as `timeout`, `nice`, `nohup`, `stdbuf`, `time` and
  `watch`, whose command gets its own rules. `sudo`, and `env` when it changes the environment, also
  keep the call from being allowed, since the command then runs as another user or with variables
  `hellnah` does not see.

Every other program gets an `unknown` effect on each word that may be a path, which an access rule
with `access = ["unknown"]` covers.

## What hellnah cannot read

A command, or part of one, that `hellnah` cannot read is opaque: nothing allows it, so the call
goes to the harness, while a definite deny or ask elsewhere in the command still decides. Examples:

- code that only exists while the command runs, such as `sh -c "$script"`, which also has
  `dynamic_code`;
- a command name that is not a literal word, such as `$CMD build`;
- an interpreter's own code, as in `python3 -c '...'`, and a script the walk does not read, such as
  `. ./env.sh`;
- a login or interactive shell, such as `bash -lc ls`, whose startup files run first;
- a git alias or an external git command, a `gh` extension or a kubectl plugin;
- steps that run at once where one may change what another reads, such as
  `cat p/x | ln -sfn ~/.ssh p`: the stages of a pipeline, and a background job, coprocess or
  process substitution with everything after it. A write that keeps what its path names, as in
  `cmd | tee log`, leaves the pipeline readable.

`hellnah` never allows what it cannot read. The worst a gap in its models causes is a call left to
the harness.

Later steps are decided on the files as the earlier ones leave them. A change `hellnah` cannot
place is unknown to the steps after it, such as whatever a script may change and a link a failed
`ln` was to make. Two limits remain. A program without a model is taken to change only the paths
it names, so after `helper; cat link/x` the read follows `link` as it was before `helper`. And the
stages of a pipeline, a background job and a process substitution run at the same time as other
steps, which may see their changes in either order (#137).
