---
title: Commands hellnah reads
description: The programs hellnah understands, the facts a rule can ask about, and what happens to a command it cannot read.
weight: 4
---

# Commands hellnah reads

`hellnah` reads a command as bash or zsh would: pipes, lists, subshells, redirections, variables,
`cd`, functions, and the code inside `bash -c` and `eval` when it is written out in the command.
A program started from the command has only the physical directory, and a shell such as
`sh -c` names it as the `PWD` it receives does, or by the physical path when that names another
directory, which decides where its `cd ..` leads. zsh's name is unknown, since it first tries
the account's home.
For each program the command starts, a model says which files it touches and which facts hold.
Where the shells read a command apart, the strictest answer holds, but a reading that runs nothing
leaves the answer to the other: zsh runs nothing where the glob in `grep -rn --include=*.rs foo`
matches no file.

## Facts

A fact is a yes-or-no question about a call that a rule's `when` reads by name. A program's own
facts carry its name, as `git.force` for the `force` of `git push`; `read_only` and
`dynamic_code` need none. Each answer is `yes`, `no` or unknown, and a rule `hellnah` cannot settle
asks when it restricts a command it names, and otherwise gives no answer and keeps the call from
being allowed. A rule may read only the names every command it names provides, or the load fails
and lists the names the command does provide.

Every program has two facts:

- `dynamic_code`: the call runs code that the command makes while it runs, such as a download piped
  into a shell or `eval "$cmd"`, rather than code written out in the command or kept in a file.
  A program without a model, a call its model does not read, such as `uv pip install` or
  `tmux send-keys`, one that runs a command its model does not spell out, such as
  `tmux run-shell`, and a file the policy does not trust in `programs` are unknown when they get
  text the command makes. `eval "$(mise env -s bash)"` and `-s zsh` of a trusted `mise`, alone in
  the quotes, only set variables, so they are no dynamic code, but the steps after them run with
  variables `hellnah` does not know and are never allowed. The words after an interpreter's code,
  as in `python3 - "$v" <<'EOF'` or `python3 -c '…' "$v"`, are the script's arguments: a value
  passed that way is no dynamic code, while one expanded inside the code is. A policy can deny
  an interpreter's dynamic code with a reason that teaches this form, so that the agent rewrites
  the call instead of a person being asked:

  ```hellnah
  [[rule]]
  command = ["python3", "node"]
  when = "dynamic_code"
  then = "deny"
  reason = "A value expanded inside a script becomes code. Quote the here-document's delimiter (<<'EOF'), pass each value as an argument the script reads, as in python3 - \"$V\" <<'EOF', and save downloaded code to a file first."
  ```
- `read_only`: the call changes nothing, on this machine or on a service, apart from bookkeeping,
  as [Allowing what only reads]({{< ref "policy.md#allowing-what-only-reads" >}}) explains. It is
  `yes` only for the forms [below](#what-only-reads), and unknown for a program without a model.

These programs have their own:

| Program and subcommand             | Facts                   |
| ---------------------------------- | ----------------------- |
| `git push`                         | `git.force`             |
| `git reset`                        | `git.hard`              |
| `git checkout`, `git restore`      | `git.discards_changes`  |
| `git switch`, `git checkout-index` | `git.discards_changes`  |
| `git clean`                        | `git.clean_deletes`     |
| `git branch`                       | `git.changes_branches`  |
| `kubectl`                          | `kubectl.reads_secrets` |

`git.clean_deletes` is `yes` with `-f`, `no` with `--dry-run`, and unknown otherwise, since
`clean.requireForce` decides. A kubectl plugin, such as `kubectl view-secret`, provides no
`kubectl.reads_secrets`, since its model cannot tell what the plugin prints.

`git.discards_changes` of `git checkout NAME`, with `NAME` its only word, is `no` where the
repository shows that git reads `NAME` as a revision and switches to it: a branch, tag or other ref
of that name, the object id of a commit, or the one remote-tracking branch the fetch mappings
give it, which git makes a new branch from. Otherwise, and after an earlier step that may change
the refs, such as `git fetch`, it is unknown. With `--detach`, whose words are commits, it is `no`
unless `-f` or `--merge` is given.

Apart from that checkout, a fact is `no` only where the command itself settles it, whatever the
program's configuration says. Where configuration can decide it, the fact is unknown.

A rule on any git call can read two lists, which are unknown wherever the command does not settle
them:

- `git.config`, the config keys the call sets: through `-c` and `--config-env`, and the key a
  `git config` write such as `git config user.email x`, `set`, `--add` or `--unset` names. Keys are
  written as git writes them, the section and variable name in lowercase, so
  `-c User.Name=x` gives `user.name`. A read, with `--get`, `--list` or a name alone, gives
  `[]`, also with options that only choose how values are shown or typed, such as
  `--show-origin`, `--name-only`, `-z`, `--type=bool` or `--default`. A variable whose name
  starts with `GIT_CONFIG` leaves it unknown, since it may pass settings too;
- `git.env`, the variables the command line sets for the call, such as `GIT_AUTHOR_NAME`.

git's identity variables, `GIT_AUTHOR_NAME`, `GIT_AUTHOR_EMAIL`, `GIT_AUTHOR_DATE` and their
`GIT_COMMITTER_` twins, name no program, repository or config, so a call they are set for keeps
its facts. Like any variable `plain_variables` does not list, they still keep the call from being
allowed.

A rule against setting the identity commits carry can then read:

```hellnah
[[rule]]
command = "git"
when = '"user.name" in git.config || git.env.exists(v, v.startsWith("GIT_AUTHOR_"))'
then = "ask"
```

`git commit --author` sets it too, which `flag("--author")` reads.

What git runs for a call is read like any other command: each `--exec` of `git rebase` as shell
code `sh -c` runs at the top of the worktree, the command of `git submodule foreach` in each
submodule, the one of `git bisect run`, and a merge strategy other than git's own, as in
`git merge -s custom`, as the program `git-merge-custom`. An allow of `git rebase` therefore needs
a rule for every program its `--exec` runs, and `git rebase -x 'git push -f'` meets the force-push
deny.

Where a question is about an option, a rule reads the option itself with `flag()`, as
`flag("--abort")` for `git rebase`, `merge`, `cherry-pick`, `revert` and `am`,
`flag("--interactive", "--patch")` for the git commands that prompt, and `flag("--delete-branch")`
for `gh pr merge`. `flag()` reads the option a call gives, whatever it does there, so
`git add -p --no-patch` gives `--patch` too, and `git add --edit` prompts without either;
`git stash show` and `list` hand their options to diff and log, so `flag()` is unknown there. A rule
names a command, such as `command = "gh run watch"` or `command = "tmux kill-server"`. A tmux
command is the one a call runs, by its name, its alias or a prefix of its name that names no other
command, as `kill-serv` names `kill-server`, and unknown when the call may run another through a
sequence or a prefix of several names. A call that runs commands it does not spell out is opaque:
tmux commands through `source-file`, `if-shell`, `run-shell -C`, `display-panes`, a hook or a key
binding, keys typed into a pane through `send-keys` or `paste-buffer`, an environment set with
`-e`, a format whose `#()` runs a shell command or whose modifiers may expand an option that holds
one, as `E:`, `T:` and any list of several such as `q;E:` may, a word whose text is unknown, and
control mode. A command alias in tmux's own configuration is trusted,
since hellnah cannot see it.

A rule on `git push` alone can also read what the push asks the remote for. hellnah works these
out from the command and, for a git the policy trusts, from the repository's own settings and refs,
read as `git.checkout` is:

- `git.pushed`, the remote refs it updates, as full names such as `refs/heads/feat/x`;
- `git.deleted`, the remote refs it deletes, through `--delete` or `:ref`;
- `git.remote_default`, the default branch of the remote it pushes to, as a full name, from that
  remote's `HEAD` as git last fetched it;
- `git.force`, whether it may overwrite a ref without a fast-forward: `-f`, `--mirror`, a `+`
  refspec, a lease, or a mirror or a forcing push mapping git applies to the push in the
  settings;
- `git.pinned_lease`, whether it forces only through leases that name a full commit id, at the
  repository's hash width.

These are the refs the push requests. A remote can alias refs or run hooks that change others, and
hellnah trusts it not to. Each is unknown wherever the command and the repository do not settle it:

- a destination that is no full name, such as `HEAD:feat`, which git matches against the remote's
  own refs;
- a source that is neither a single local ref nor an object id of four or more digits, and the
  all-zero id, which deletes;
- `--all`, `--tags`, `--mirror`, `--prune`, `--follow-tags` or `push.followTags` unless the
  last of `--follow-tags` and `--no-follow-tags` turns it off, wildcards, submodule pushes, a
  push mapping git applies, and a branch named alone with `push.default=upstream`. git applies a
  remote's push mappings to a push that names no refspec and gives no `--all` or `--tags`, and
  to a word without `:` that names one local ref, which takes the first mapping with a
  destination whose source is that ref's full name or a pattern that matches it; never to
  `--delete`, `tag NAME`, a refspec with `:`, or a word that names no local ref or several, such
  as `HEAD`. A negative mapping is not read, so a push it leaves unmapped may still count as
  mapped;
- a receiver that is no configured remote, such as a URL, a path or a remote group;
- a remote reached through `pushurl`, several URLs or a URL rewrite, whose default is unknown.

`git push` follows `push.default` and the branch's upstream, so with `simple` it pushes the current
branch to the same name. A policy can then allow pull request branches positively:

```hellnah
[[rule]]
command = "git push"
when = '!git.force && git.deleted == [] && git.pushed.all(r, r.startsWith("refs/heads/") && r != git.remote_default)'
then = "allow"
else = "ask"

[[rule]]
command = "git push"
when = "git.force && !git.pinned_lease"
then = "deny"
```

Without the repository, `git push origin main` has an unknown `git.force`, since the remote's push
mapping can force it, and `git push origin main:main` names its destination but
`push.recurseSubmodules` can push submodules through their own mappings; with
`--recurse-submodules=no` it is `no`. An abbreviated lease such as `--force-with-lease=main:c9b2915`
pins nothing. Whether 40 digits are a full id depends on the repository's hash, so without the
repository a rule that denies an unpinned lease asks.

## The repository a checkout belongs to

`git.repo` is the github.com repository of the checkout a git call acts on, as `owner/name` in
lowercase, on every git subcommand that has `git.checkout`, `git push` included. It comes from the
checkout's remotes, read as `git.checkout` is and unknown where it is:

- a remote counts by its fetch URL, its first `url` after the last empty one; its `pushurl` and
  any `pushInsteadOf` play no part;
- a plain github.com URL over HTTPS or SSH names that repository, and an absolute path that is a
  repository's worktree stands for that repository's remotes in turn, so a clone of a local clone
  still has a name;
- the name is known only when the remotes name exactly one repository. A fork with `upstream`, a
  remote on another host or through an SSH alias, an `insteadOf` rewrite, a remote helper, a
  relative path or one through `..`, a bare repository, or a path inside a repository rather than
  its own leaves it unknown.

A clone in the same command gives the checkout it makes its source's repository: the one a
github.com URL names, or the one a local repository's remotes name, read before the clone. That
holds for a fresh path, with no option but those that pick what it fetches, how it stores it and
how much it prints, such as `-q`, `-b`, `--depth` and `--shared`, only where the clone succeeded,
and until a later step but a commit may change it. So `git clone -q /data/work /data/land && cd /data/land && git checkout -b land HEAD`
has it, and the same with `;` does not: after a failed clone the checkout runs where the shell is.
After `set -e` the shell ends where the clone fails, so `;` there has it too.

Unlike `git.checkout`, the name holds across earlier git calls that change no remote: a switch,
checkout, branch, merge, rebase, cherry-pick or revert with options hellnah reads, `git am`, a git
call on files, objects or the index such as `git apply`, `git format-patch` or `git mv`, a fetch from
a named remote, a push that names its refspecs without `-u`, a gh call that changes only GitHub,
such as `gh pr edit`, and `git worktree remove`. So
`git switch -q main && git merge -q --ff-only origin/main && git branch -D feature` has it in every
step. A `git remote` write, a `git config` write but one of identity keys alone, `user.name`,
`user.email` and their `author.` and `committer.` twins, in the repository's own config, a
symlink, a change or redirection in the checkout's git directories or to the `.git` git finds
from where it runs, a change or redirection to a file git reads its settings from, as
`git config --show-origin` names them, or to one an include names, a redirection to a file
`hellnah` cannot place, or any other git or gh call leaves it unknown again. A change elsewhere,
in the worktree too, keeps it, as a redirection to `/tmp/notes` or the `./test` `cargo test` names
does. `git.remotes` holds across the same calls.

A policy can then be looser in the repositories agents work alone:

```hellnah
[let]
agent_repos = ["owner/helm-schema"]

[[rule]]
command = "git checkout"
when = 'git.discards_changes || !(git.repo in agent_repos)'
then = "ask"
reason = "A checkout switches branches or overwrites uncommitted changes."
```

Each call reads the remotes as it finds them, so a call that changes them can point any checkout at
a listed repository for the calls after it. Guard that too:

```hellnah
[[rule]]
command = "git remote"
when = 'args.exists(a, a in ["add", "set-url", "rename", "remove", "rm"])'
then = "ask"
reason = "Remotes decide which repository a checkout belongs to."

[[rule]]
command = "git"
when = 'git.config.exists(k, k.startsWith("remote.") || k.startsWith("url."))'
then = "ask"
reason = "Remotes decide which repository a checkout belongs to."
```

## The remotes of a checkout

`git.remotes` is the names of the remotes of the checkout a git call acts on, on every git
subcommand that has `git.checkout`. It comes from the `remote.NAME.*` settings, read as
`git.checkout` is and unknown where it is, so a remote without a URL counts too. A repository
without remotes has `[]`, and nothing in it reaches anyone else until a remote is added.

A `git init` in the same command gives the checkout it makes `[]` where it succeeded, with no
option but `-q`, `-b`, `--object-format` and `--ref-format`, since a `--template` may hold remotes.
A clone in the same command gives its checkout the remote it names the source, `origin` or the one
`-o` names. Each needs what git gives a new repository to be as it was:

- **An init's directory** must have no `.git`, since git keeps the config of a repository it
  initializes again. A removal that succeeded clears it, so
  `rm -rf /data/fx && mkdir -p /data/fx && cd /data/fx && git init -q` has `[]` even where
  `/data/fx` held an older repository, while the same with `;` after the `rm` does not, unless
  nothing was there.
- **The settings every repository shares** must not have changed before an init or a clone: no
  git or gh call that may change remotes, no symlink, and no change or redirection to a file git
  reads its settings from outside any repository, such as `~/.gitconfig`, or to a directory above
  one. Copying, making, clearing or writing other files and directories keeps them.
- **A clone of a local repository** needs the same of that repository, whose remotes it reads: no
  change or redirection in its git directories, or to a file git reads its settings from there.
- **A clone's destination** must be absent, in the snapshot and after the steps before it, since
  a clone into a directory that is there may fail. Making the directory it goes into keeps that.

What either gives holds for the directory the checkout is in, until a later step may change it. A
commit, a `git config` of identity keys alone, and a write in the checkout outside its `.git` do
not, so `git init -q -b main && printf 'x\n' > a.rs && git add . && git commit -qm base &&
git checkout -qb feature` has `[]` on each call after the init, while a `git remote add`, or a
write to the checkout's `.git` or outside the checkout, leaves it unknown.

A policy can then leave identities in throwaway repositories to the harness:

```hellnah
[[rule]]
command = ["git commit", "git config"]
when = 'git.remotes != [] && git.config.exists(k, k in ["user.name", "user.email"])'
then = "ask"
reason = "A commit identity set in a shared repository reaches others."
```

## The repository a call requests

`gh.repo`, on `gh pr merge`, and `git.push_repo`, on `git push`, are the github.com repository the
call requests, as `owner/name` in lowercase.
GitHub may redirect a renamed or transferred repository, and `hellnah` trusts it to. The name is
known only where the host is surely github.com, so a GitHub Enterprise repository, and any choice
`hellnah` cannot be sure of, is unknown.

`gh pr merge` acts on the first of:

1. a pull request URL, which leaves `gh.repo` unknown, as does a selector that may be one;
2. `--repo`, unless its last value is empty, and then `GH_REPO`, unless it is empty. Each may be a
   URL such as `https://github.com/owner/name`, `github.com/owner/name`, or `owner/name`, which
   counts only when `GH_HOST` is `github.com`, since gh otherwise puts it on the only host its
   config names;
3. the remote that `gh repo set-default` marked;
4. the remote `upstream`, `github` or `origin`, in that order, or else the only remote, but only
   when `GH_PROMPT_DISABLED` is set, since gh that can prompt asks the network instead.

The last two read the checkout's remotes with the git gh finds on its `PATH`, and only when
`programs` trusts it. Every remote must have one plain github.com URL, over HTTPS or SSH, and a name
without a dot, with no `pushurl` and no URL rewrite. Any other remote, such as one through an SSH
host alias, a local path or another host, leaves the name unknown, since gh may read it
differently.

`git push` requests the repository of the remote it names, when that remote has one github.com URL,
no `pushurl` and no URL rewrite, is no remote group, and the push sends no submodules. A push that
names no remote leaves it unknown.

The hook reports the values of `GH_REPO`, `GH_HOST` and `GH_PROMPT_DISABLED`, and the log records
them. A rule can then allow squash merges in the repositories it lists:

```hellnah
[let]
squash_merge_repos = ["me/cooldown", "me/agentmux"]

[[rule]]
command = "gh pr merge"
when = 'flag("--squash") && flags.all(f, f in ["--squash", "--repo"]) && gh.repo in squash_merge_repos'
then = "allow"
examples = [
  { command = "gh pr merge 12 --squash --repo github.com/me/cooldown", expect = "allow" },
  { command = "gh pr merge 12 --merge --repo github.com/me/cooldown", expect = "harness" },
]
```

## The text a call publishes

A rule can read the text a call publishes, each field as one string that `matches()` searches:

| Name | Commands that provide it |
| --- | --- |
| `git.message` | `git commit`, and `git tag` with `-m` or `-F` |
| `gh.title` | `gh pr create`, `gh pr edit`, `gh issue create`, `gh issue edit`, `gh release create` |
| `gh.body` | `gh pr create`, `gh pr edit`, `gh pr comment`, `gh pr review`, `gh issue create`, `gh issue edit`, `gh issue comment` |
| `gh.notes` | `gh release create` |

A field is known only in full. Its text comes from the command, as an option's value, a heredoc or
a `$(cat <<'EOF' … EOF)` substitution, or from a file an option names: `-F`, `--body-file` or
`--notes-file`. `hellnah` reads such a file only when it is a regular file of at most 64 KiB of
UTF-8 that no earlier step of the command names, so `printf x > msg.txt; git commit -F msg.txt`
leaves the message unknown while `git add -A && git commit -F msg.txt` keeps it. `-` reads stdin, which is known only when it is a
heredoc or other text the command holds.

git joins repeated `-m`s into paragraphs with an empty line between them and cleans the message up
as it does by default: it drops whitespace at the ends of lines and extra empty lines, and for a tag
the comment lines too. A tag message with a line starting with `#` is unknown, since the comment
character is your configuration. Settings the command gives git itself, through `-c`,
`--config-env` or a variable set for git alone, are not, so they leave the message unknown; an
identity such as `-c user.name=…` does not. gh
publishes the last `--title`, `--body` or `--notes` as given.
gh has no terminal, so it prompts for nothing, and a field the call does not give is `""`: an edit
leaves it alone, so `gh pr edit 12 --body-file b.md` has `gh.title` `""`, and
`gh pr review 12 --approve` has `gh.body` `""`. `gh release create` without a title, or with an
empty one, is the exception, since GitHub then titles the release itself.

A field is unknown where the program may take its text from elsewhere:

- an editor, as `git commit` without a message, `git tag -a` and `-e` open, and gh's `--editor`;
- `git commit` `-C`, `-c`, `--amend` without a new message, `--fixup` and `--squash`;
- `--trailer`, `--signoff`, `--template` and `--cleanup`, and `git commit --verbose`, which cuts
  the message at a scissors line;
- gh's `--web`, `--template`, `--recover` and `--attach`, which adds to the body, and `--fill`,
  `--fill-first` and `--fill-verbose` for a field the call does not give;
- `--generate-notes` and `--notes-from-tag`;
- stdin the command does not hold, or that `git commit --pathspec-from-file=-` reads first, both a
  text and a file option, and any word `hellnah` cannot read;
- a variable the command line sets for the program, which may point it at other hooks.

Your own configuration is trusted, as a pager is: git's `prepare-commit-msg` and `commit-msg`
hooks, `commit.template`, `commit.cleanup` and `trailer.*` may still change the message.

```hellnah
[[rule]]
command = ["gh pr create", "gh pr edit", "gh pr comment", "gh issue comment"]
when = 'gh.body.matches("gh[pousr]_[A-Za-z0-9]{36}")'
then = "deny"
reason = "A GitHub token does not belong in a public text."
examples = [
  { command = "gh pr comment 12 --body 'token ghp_0123456789abcdefghijklmnopqrstuvwxyz'", expect = "deny" },
  { command = "gh pr comment 12 --body 'Fixed in #13.'", expect = "harness" },
]
```

## Files

Besides the programs above, `hellnah` knows which files these programs read, write, delete, list or
run:

- `rm`, `cat`, `ls`, `cp`, `mv`, `ln`, `tee`, `touch`, `mkdir`, `head`, `tail`, `cut`, `wc`, `sort`,
  `uniq`, `tr`, `diff`, `jq`, `sed`, `find`, `grep` and `rg`;
- programs that only read what they name: `nl`, `cmp`, `comm`, `column`, `od`, `file`, `stat`,
  `realpath`, `readlink`, `df`, `du`, `which`, `command -v`, `readelf`, `nm`, which reads `a.out` when it names no file, the
  checksum programs such as `sha256sum`, macOS's `shasum` and `md5`, and `awk` with a program that
  runs, pipes, redirects and reaches nothing else, while any other `awk` program is opaque. Outside
  strings, regular expressions and comments, a single `|`, `system`, `getline`, `close`, `fflush`,
  `ARGV`, `SYMTAB` and `@` reach out, and so does a `>` or `>>` in a `print` or `printf` statement
  outside parentheses, while elsewhere `>` compares; and
  `basename`, `dirname` and a `date` that prints the time, which read nothing. Their options that some builds read differently, or
  that read more files or load code, such as `nm --plugin`, are left to the fallback;
- redirections such as `> file` and `2>> log`, whatever the program;
- shells and interpreters running a script named by a path, such as `bash ./build.sh` or
  `python3 tool.py`. The run is placed at the script only when that is a regular file: a shell
  runs a missing script from `PATH`, Python runs a directory's `__main__.py`, and node tries
  `tool.js` for a missing `tool`, so any other operand runs a file `hellnah` does not know;
- shells running code written out in the command, such as `bash -c 'cat a | head'` or a
  here-document. The commands in it get their own rules, and the shell needs no allow of its own;
- wrappers that run another command, such as `timeout`, `nice`, `nohup`, `stdbuf`, `time` and
  `watch`, whose command gets its own rules. `sudo`, and `env` when it changes the environment, also
  keep the call from being allowed, since the command then runs as another user or with variables
  `hellnah` does not see;
- launchers that only change how the command is scheduled, limited or placed: `chrt`, `taskset`,
  `ionice`, `prlimit`, `choom`, and `setarch` with `linux32` and `linux64`. Their command gets its
  own rules, and they need no allow of their own. Their forms that act on a running process, such
  as `chrt -p PID` or `taskset -p MASK PID`, run nothing, and only read where they show what they
  find. `systemd-inhibit`, `perf stat` and `perf record`, which write the file `-o` names, run their command
  too, but need an allow of their own, and `mise exec -- COMMAND` and `mise exec -c CODE` run it
  with the environment the config sets, which keeps the call from being allowed;
- launchers, whose command gets its own rules the same way: `setsid`, `screen -dm` and `screen -dmS NAME`,
  `flock FILE COMMAND` and `flock FILE -c CODE`, which also opens the lock file for writing,
  `script -c CODE [FILE]`, which writes `FILE` or `typescript`, and tmux's `new-session`,
  `new-window`, `split-window`, `respawn-pane`, `respawn-window`, `run-shell`, `if-shell`,
  `display-popup` and `pipe-pane`, by name, alias or prefix, in every command of a sequence, and
  `tmux -c`. tmux runs a pane's command without a shell when it is given as several words.
  `systemd-run` and `micromux exec` run the command with another environment, so they also keep
  the call from being allowed. A tmux pane or job runs with the tmux server's environment, which
  `hellnah` does not know, so a deny still matches the programs it runs by name, but the call is
  never allowed. `hellnah` reads the code of `flock -c`, `script -c`, tmux's panes and `tmux -c`
  as bash, zsh and `sh` at once, since they run it with the user's shell or tmux's
  `default-shell`, and `sh` may be bash: a rule that holds in any of them applies. It does so
  when `$SHELL` is bash, zsh, `sh` or `dash`, and leaves the code opaque for any other shell or
  an unknown `$SHELL`. It reads the code of `run-shell`, `if-shell` and `pipe-pane` as `sh`. A
  command that a launcher leaves running is read where the launcher is written, as a background
  job is. A tmux pane named with `-c`, or respawned, starts in a directory `hellnah` does not
  know, and so do a pipe and a popup, and a `systemd-run` command without `--same-dir`. A launch
  whose command, options or mode `hellnah` cannot read, such as `script` without `-c`,
  `respawn-pane` without a command, a `run-shell` or `if-shell` command with `#` in it, a
  `pipe-pane` command with `#` or `%`, or a `#{…}` format other than a plain variable such as
  `#{session_name}`, is opaque, and so is a config file named with `tmux -f`. screen places its
  command in many ways, so only `screen -dm COMMAND` and `screen -dmS NAME COMMAND` with a
  command of two words or more are read, and every other screen call is opaque. screen's own
  startup files are trusted as tmux's are.

Every other program gets an `unknown` effect on each word that may be a path, which an access rule
with `access = ["unknown"]` covers.

## What only reads

`read_only` is `yes` for these forms when the model reads every option, in a pipe or a list too:

- the shell builtins `true`, `false`, `:`, `test`, `[`, `pwd` and `echo`;
- `--help` or `--version` as the only word of a program that only reads, such as
  `nm --version`, `stat --help` or `rg --help`;
- `cat`, `ls`, `head`, `tail`, `cut`, `wc`, `tr`, `diff`, `jq`, `sleep`, `grep`, and the programs
  above that only read what they name, `awk` with a program it reads among them;
- `sort` and `uniq` without an output file, and `rg` unless it runs a `--pre` command, which it
  does for any search, `rg --files --count` included, since a later search option makes `--files`
  search;
- `sed` without `-i`, with a script `hellnah` reads to its end that writes no file and runs no
  command. A script the model stops reading early, at a character GNU sed may accept, is unknown;
- `find` without an action other than `-print`, `-print0`, `-ls` and `-printf`, with any of the
  operators `!`, `-not`, `-o`, `-or`, `,` and parentheses, and `-prune` and `-quit`. With
  `-exec`, `-ok`, `-delete`, `-fprint` or `-fls` it is `no` or unknown, and opaque when it also
  has an operator other than `-a` or `-and`, `-prune` or `-quit`;
- the package queries `dpkg` and `dpkg-query` with `-l` or `-S`, `dpkg-query -W` with `-f`, and
  `apt-cache show`, `policy` and `depends` with package names. Any other action, option or word,
  such as `dpkg -i`, `apt-cache -o` or a package file `./x.deb`, is left unread;
- the command that `timeout`, `nice`, `stdbuf`, `watch`, `xargs`, `nohup`, `env` that leaves the
  environment alone, `time`, `strace`, `setsid`, `screen -dm`, `flock`, `script -c` and the
  scheduling launchers run, and the forms of the scheduling launchers that show what a process
  has. A wrapper that runs a command is `no` itself, but needs no allow of its own, so `timeout 5 ls` is
  allowed wherever `ls` is and `programs` holds `timeout`, while the access rules judge its own
  output and lock files;
- git: `log`, `show`, `diff`, `status`, `rev-parse`, `ls-files`, `check-ignore`, `check-attr`,
  `show-ref`, `cherry`, `count-objects`, `diff-tree`, `range-diff`, `merge-base`, `rev-list`,
  `shortlog`, `describe`, `blame`, `ls-tree`, `cat-file`, `for-each-ref` and `grep` with the options
  that shape what they print, `worktree list`, `stash list`, `stash show`, `symbolic-ref NAME`,
  `reflog` with `show`, `list`, `exists` or the options of `log`, `branch` and `tag` when they list,
  `--version`, `remote` alone or with `-v`, `remote get-url`,
  `remote show` with `-n` or without a name, and the `config` reads. `--output`, `--ext-diff`,
  `--textconv`, `--show-signature`, `grep -O`, a format with a `%G` or `%(signature)` placeholder or
  a name the configuration defines, `branch --format`, a `branch --sort` key other than a name, date or object id, and
  `git -p` leave it unknown, and so does `-c`, which makes the call opaque, unless it only sets an
  identity such as `user.name` or `user.email`. A partial
  clone's lazy fetch is trusted as bookkeeping;
- gh: `pr view`, `pr list`, `pr status`, `pr checks`, `pr diff`, `issue view`, `issue list`,
  `run view`, `run list`, `run watch`, `repo view`, `repo list`, `release view`, `release list`,
  `label list`, `workflow list`, `search issues` and `search prs`, without `--web`, and `gh api` with a request it proves
  only reads, without `--cache`, also where only the start of a quoted endpoint is known, as in
  `gh api "repos/o/r/actions/jobs/$job/logs"`. A merge, a new pull request or issue, a comment,
  an edit, a workflow run and an `api` request that is no plain GET are `no`;
- kubectl: `get` without `--raw`, `describe`, `logs`, `top`, `events`, `explain`, `api-resources`,
  `api-versions`, `version`, `cluster-info` without a dump to files, `wait`, `auth can-i` and
  `whoami`, `config view`, `get-contexts` and `current-context`, and `rollout status` and
  `history`, without `--kustomize`, and without a kubeconfig or kuberc the call names.
  `--profile` and `--cache-dir` write, and every other command is `no`.

Everything else is unknown unless a write, a delete, a file it runs or a command it starts makes it
`no`: tmux, `sudo`, `printf`, which may set a variable, and git's other subcommands among them.

## What hellnah cannot read

A command, or part of one, that `hellnah` cannot read is opaque: nothing allows it, so the call
goes to the harness, while a definite deny or ask elsewhere in the command still decides. Examples:

- code that only exists while the command runs, such as `sh -c "$script"`, which also has
  `dynamic_code`;
- a command name that is not a literal word, such as `$CMD build`;
- an interpreter's own code, as in `python3 -c '...'`, and a script the walk does not read, such as
  `. ./env.sh`;
- a login or interactive shell, such as `bash -lc ls`, whose startup files run first;
- the action of a `trap`; the steps after one on `EXIT` alone still meet the rules, while any other
  trap leaves them unread;
- a git alias or an external git command, a `gh` extension or a kubectl plugin;
- a call with an option that names a program to run, such as `git fetch --upload-pack ./pack` or
  `sort --compress-program=./z`.

`hellnah` never allows what it cannot read. The worst a gap in its models causes is a call left to
the harness.

Later steps are decided on the files as the earlier ones leave them: a path a step's words change
is unknown to the steps after it, and so is a link a failed `ln` was to make. After code the
command makes, or code the shell itself runs that `hellnah` cannot read, every path is unknown. A
program `hellnah` cannot read in full runs in a process of its own and changes only what its words
name, whether or not `hellnah` knows the program: `cargo test && git push`,
`node --test && git push` and `python3 -c '…' && git push` keep the push's facts.

## What hellnah leaves to the sandbox

`hellnah` decides a command as it is written, from its text, what the harness reports and the
files as they are when the call is decided. It does not contain what runs, and an allow says
nothing about what a program does beyond its words. That belongs to your trust in the program and
to the harness's sandbox ([ADR 20](https://github.com/romnn/hellnah/blob/main/adr/0020-hellnah-decides-the-command-as-written.md)):

- what a program does that its words do not name: after `cargo test`, `tar xf a.tar` or
  `python3 tool.py`, later steps see the files as they were, apart from the paths the words name;
- two names for one file other than a symlink, such as a hard link, a case-folding volume or a
  directory mounted twice;
- the order in which steps that run at once see each other's changes, which `hellnah` reads in
  the order they are written, and anything that changes between the decision and the run;
- privileged helpers, and what an earlier call left behind;
- your own policy, `programs` and configuration, which it takes as given.
