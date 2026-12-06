---
title: Writing a policy
description: Where hellnah reads its policy, locations, rules on commands and on paths, and how the decisions of several rules combine.
weight: 3
---

# Writing a policy

A policy is a set of rules, each with a decision, the calls it covers, a `reason` the agent reads,
and examples that prove it. This page shows each kind of rule and how they combine. The
[example policy](https://github.com/romnn/hellnah/blob/main/policy/default.toml) uses all of them.

## Where hellnah looks

Every `*.toml` file directly in `~/.config/hellnah/` is part of one policy; subdirectories are not
read, except `corpus/` for [testing]({{< ref "testing.md" >}}). `--policy` names another directory,
or a single file:

{{< command "hellnah --policy ./policy test" >}}

A run with a temporary `HOME`, as tests of agent tooling start one, has no policy there, so every
call is denied. For such a run, `HELLNAH_POLICY` names the policy instead, as an absolute path. Set
it before you change `HOME`, in a shell of the run's own, to point that run's hooks at your own
policy or at a test one:

```bash
(
  export HELLNAH_POLICY="$HOME/.config/hellnah"
  export HOME="$(mktemp -d)"
  # Register the hook in the harness's settings under the new HOME, then start the harness.
)
```

The variable applies only while `HOME` is not your account's own home, and then a policy in the
temporary `HOME` does not count, so an agent cannot plant one there. In your own sessions it is
ignored, since a project's harness settings could set it. The policy's `~` and its `home` stand for
the temporary `HOME`, so a rule on `~/.ssh/**` covers the new home's, not yours. On Windows the
variable is ignored.

Files have no order and no includes. Each file may define locations, rules and fixture entries, and
every rule sees the locations of all of them, so you can keep git rules in `git.toml` and file rules
in `files.toml`. A location defined in two files fails the load, naming both.

## Settings

One file of the policy holds a `[settings]` table: how the hook runs, rather than what it decides.

```toml {title="~/.config/hellnah/default.toml"}
[settings]
# The only files an allow may run. A program matches by the file a symlink to it leads to.
programs = ["/bin/*", "/usr/bin/*", "/usr/local/bin/*", "/opt/homebrew/Cellar/*/*/bin/*"]
# Every decision is appended here, one JSON object per line.
log = "~/.local/state/hellnah/decisions.jsonl"

# A harness in log-only mode is told nothing: the call goes on, and the decision is only logged.
[settings.codex]
mode = "log_only"
```

- `programs`: the files an allow may run. A policy with an allow rule needs it.
- `log`: an absolute path, or one under `~/`. `hellnah` logs every call it decides while it is
  set, and [log-only mode]({{< ref "log-only.md" >}}) shows what each line holds.
- `[settings.<harness>]`, for `claude`, `codex`, `agy`, `opencode` and `pi`: `mode` is `"answer"`,
  the default, or `"log_only"`, which needs `log`.

The hook's command stays `hellnah hook <harness>` in either mode, so turning log-only mode off is
an edit to the policy, with nothing to change or trust again in the harness.

## Decisions

Every rule has one of four decisions:

- `always_deny`: the call does not run, and the agent reads the rule's `reason`.
- `ask_user`: the harness asks you before the call runs, or denies it where it cannot ask.
- `allow`: the call runs without asking.
- `let_harness_decide`: `hellnah` says nothing, and the harness's own rules decide.

For each call, the strongest rule wins: a deny if any deny rule matches, else an ask if any ask rule
matches. A call is allowed only when an allow rule matches every program it runs, every one of those
programs is a shell builtin or a file in the `programs` location, and no rule matched as unknown.
Everything else is left to the harness.

## Locations

A location is a named set of paths, used by path rules:

```toml {title="~/.config/hellnah/common.toml"}
[locations]
secrets = ["~/.ssh/**", "~/.aws/**", "~/.gnupg/**", "~/.netrc", "**/.env", "**/.env.*"]

# Directories outside the workspace that builds and tools write to as a matter of course.
writable_roots = ["~/.cache/**"]
```

`programs`, the files an allow may run, is a setting (see [Settings](#settings)), and path rules can
name it like a location.

`**` matches any number of path components, so `~/.cache/**` holds that directory and everything in
it, while `/` holds only the root. A program matches by the file a symlink to it leads to, which is
why Homebrew's programs are listed by their cellar. So does a script an interpreter runs, for an
`execute` rule whose `outside` names `programs`, such as a skill reached through a link.

Four locations are built in and cannot be redefined:

- `workspace`: the directories of the session's project.
- `tmp`: the temporary directories, `/tmp` and `TMPDIR`, and on macOS also under the names the
  system's own links give them, such as `/private/tmp`.
- `home`: everything under `HOME`.
- `root`: everything under `/`.

## Rules on commands

A `[[rule]]` names the program and subcommand it covers with `run`, and the facts that make it apply
with `if_any` or `unless_any`:

```toml
[[rule]]
decision = "ask_user"
run = "git reset"
if_any = ["hard"]
reason = "A hard reset discards uncommitted work."
match = ["git reset --hard", "git reset origin/main --hard"]
not_match = ["git reset --soft HEAD~1"]
```

- **`run`** is a program and its subcommand, or a list of them. `hellnah` skips global options before
  the subcommand, so `git -C repo reset --hard` matches too. `*` names every program.
- **`if_any`** and **`unless_any`** name facts of that program, such as `hard` for `git reset`.
  [Commands `hellnah` reads]({{< ref "commands.md" >}}) lists every fact; a name the program does not
  define fails the load.
- **`if_option`** names options, as in `if_option = ["--patch"]`. For `grep` and the git
  subcommands `add`, `branch`, `checkout`, `checkout-index`, `clean`, `commit`, `push`, `reset`,
  `restore`, `stash` and `switch`, `hellnah` reads them as the program does, so `-vp` gives
  `--patch` and `git commit -m -- --amend` gives `--amend`.
- **`unless_args`** excuses calls whose whole rest is one of the listed argument lists, as
  `unless_args = ["--help"]` lets `agentmux start --help` past a rule on `agentmux start`.

A rule without `if_any`, `unless_any` or `if_option` covers every call of its `run`, as the example
policy's rule that asks before every `git push` does.

### Programs hellnah has no model for

For a program it has no model for, `hellnah` reads the words after the name front to back, so
`run = "docker volume rm"` works without one. An option stops that reading, since `hellnah` cannot
know whether it takes a value, and the rule then matches as unknown. An `[options]` table says
which options take a value, so the reading goes past them:

```toml
[options]
"docker compose" = { "-f" = 1, "--file" = 1 }
```

`0` marks a switch and `1` an option with a value. Only the spellings listed count, at exactly that
command.

## Rules on paths

A `[[path]]` rule covers what a call does to files, whatever program does it:

```toml
[[path]]
decision = "ask_user"
effect = ["write", "delete"]
outside = ["workspace", "tmp", "writable_roots"]
reason = "This changes files outside the workspace."
match = ["rm -rf ../x", "echo hi > ~/notes.txt", "find .. -delete"]
not_match = ["rm -rf build", "find . -name '*.o' -delete"]
```

- **`effect`** names what is done: `read`, `write`, `delete`, `execute`, `list`, or `unknown`, the
  effect of a program `hellnah` has no model for.
- **`inside`** or **`outside`** names one or more locations. A rule needs one of them, and with both
  it covers what is inside the one and outside the other, so `outside` exempts locations from an
  `inside`. A path counts as outside only when it is not in the location for certain.

A rule that asks before hand edits of a repository's internals would also ask before every cleanup
of a scratch repository a test built, since deleting it deletes its `.git`. `outside` leaves those
alone when they live in a directory kept for them, such as one `mktemp -d /tmp/tmp.XXXXXXXXXX`
makes. Plain `mktemp -d` may pick another directory, such as macOS's per-user one or `TMPDIR`:

```toml
[locations]
git_directories = ["**/.git/**"]
# Directories `mktemp -d /tmp/tmp.XXXXXXXXXX` makes; macOS also reaches /tmp as /private/tmp.
scratch = ["/tmp/tmp.*/**", "/private/tmp/tmp.*/**"]

[fixture]
paths = ["/w/.git/HEAD", "/tmp/tmp.x1/repo/.git/HEAD"]

[[path]]
decision = "ask_user"
effect = ["write", "delete"]
inside = "git_directories"
outside = ["scratch"]
reason = "This edits a repository's internals."
match = ["rm -rf .git", "rm .git/index.lock"]
not_match = ["rm -rf /tmp/tmp.x1/repo"]
```

An exempt location must hold no repository the rule should protect: a workspace checked out there
would lose the rule too. That is why the example names its own location rather than all of `tmp`.

Path rules cover file-tool calls too: Claude Code's `Read` reads its file, `Write`, `Edit`,
`MultiEdit` and `NotebookEdit` write theirs, `Grep` searches and `Glob` and `LS` list a directory.

## Examples

`match` and `not_match` hold calls as an agent would write them. Each `match` example must get
exactly the rule's decision and be decided by this rule; each `not_match` example must not be
decided by it. They run when you run `hellnah test`, in a fixed context: working directory and
workspace `/w`, home `/h`, `PATH` set to `/usr/bin:/bin`, and an empty filesystem unless the policy
declares a `[fixture]`:

```toml
[fixture]
paths = ["/w/README.md", "/w/.env"]
executables = ["/usr/bin/git", "/usr/bin/gh"]
```

An example that `hellnah` can only match as unknown fails a `not_match`, which is how you find out
that a rule cannot rule a call out. [Troubleshooting]({{< ref "troubleshooting.md" >}}) shows what
to do about it.
