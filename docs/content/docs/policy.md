---
title: Writing a policy
description: Where hellnah reads its policy, its lists, rules on commands and on paths, and how the answers of several rules combine.
weight: 3
---

# Writing a policy

A policy is a set of rules, each with the calls it covers, when it applies, its answers, a
`reason` the agent reads, and examples that prove it. This page shows each kind of rule and how
they combine. The [example policy](https://github.com/romnn/hellnah/blob/main/policy/default.toml)
uses all of them.

## Where hellnah looks

Every `*.toml` file directly in `~/.config/hellnah/` is part of one policy; subdirectories are not
read, except `corpus/` for [testing]({{< ref "testing.md" >}}). `--policy` names another directory,
or a single file:

```sh
hellnah --policy ./policy test
```

A run with a temporary `HOME`, as tests of agent tooling start one, has no policy there, so every
call is denied. For such a run, `HELLNAH_POLICY` names the policy instead, as an absolute path. Set
it before you change `HOME`, in a shell of the run's own, to point that run's hooks at your own
policy or at a test one:

```bash
(
  export HELLNAH_POLICY="$HOME/.config/hellnah"
  export HOME="$(mktemp -d)"
  # Register the hook in the harness's settings under the new HOME,
  # then start the harness.
)
```

The variable applies only while `HOME` is not your account's own home, and then a policy in the
temporary `HOME` does not count, so an agent cannot plant one there. In your own sessions it is
ignored, since a project's harness settings could set it. The policy's `~` and its `home` stand for
the temporary `HOME`, so a rule on `~/.ssh/**` covers the new home's, not yours. On Windows the
variable is ignored.

Files have no order and no includes. Each file may define lists, rules and fixture entries, and
every rule sees the lists of all of them, so you can keep git rules in `git.toml` and file rules in
`files.toml`. A list defined in two files fails the load, naming both.

## Settings

One file of the policy holds a `[settings]` table: how the hook runs, rather than what it decides.

```hellnah {title="~/.config/hellnah/default.toml"}
[settings]
# The only files an allow may run. A program matches by the file a symlink to it leads to.
programs = ["/bin/*", "/usr/bin/*", "/usr/local/bin/*", "/opt/homebrew/Cellar/*/*/bin/*"]
# Every decision is appended here, one JSON object per line.
log = "~/.local/state/hellnah/decisions.jsonl"
# Variables that change what no command does, so `RUST_LOG=debug cargo test` is decided as
# `cargo test` is, and `GIT_EDITOR=true git commit --amend` as without the editor.
plain_variables = ["RUST_LOG", "NO_COLOR", "CI", "GIT_EDITOR=true"]

# A harness in log-only mode is told nothing: the call goes on, and the decision is only logged.
[settings.codex]
mode = "log_only"
```

- `programs`: the files an allow may run. A policy with an allow rule needs it. List only files
  the agent cannot change without being asked, since an allow trusts whatever is there.
- `log`: an absolute path, or one under `~/`. `hellnah` logs every call it decides while it is
  set, and [log-only mode]({{< ref "log-only.md" >}}) shows what each line holds.
- `plain_variables`: variables whose assignment, before a program's name or in the shell, changes
  what no command does. `"NAME"` covers any value, and `"NAME=value"` exactly that one. Any other
  assignment keeps a command from being allowed, since a variable may change which code a program
  runs. The assignment still reaches every fact that reads it, such as `git.env`. The list cannot
  hold a variable `hellnah` reads itself, such as `SHELL` or one starting with `GIT_`, `GH_` or
  `KUBE`, nor one the shell or the dynamic loader reads to choose what runs, such as `PATH`,
  `BASH_ENV` or `LD_PRELOAD`. One that names an editor, a pager or a browser, such as
  `GIT_EDITOR`, `GH_PAGER` or `EDITOR`, needs a value. For any other, the list is your word that
  it changes nothing.
- `[settings.<harness>]`, for `claude`, `codex`, `agy`, `opencode` and `pi`: `mode` is `"answer"`,
  the default, or `"log_only"`, which needs `log`. For Codex alone, `approve_escalations = true`
  approves a call that leaves the sandbox, or an MCP call Codex would ask about, when the policy
  allows it, as
  [Codex]({{< ref "decisions/codex.md#approving-escalations" >}}) describes.

The hook's command stays `hellnah hook <harness>` in either mode, so turning log-only mode off is
an edit to the policy, with nothing to change or trust again in the harness.

## Answers

A rule answers one of three ways:

- `deny`: the call does not run, and the agent reads what the rule matched and its `reason`, as
  `[git push] - Force pushes rewrite shared history.`
- `ask`: the harness asks you before the call runs, or denies it where it cannot ask.
- `allow`: the call runs without asking.

For each call, the strongest answer wins: a deny if any rule denies, else an ask if any rule asks.
A call is allowed only when an allow covers every program it runs, every one of those programs is
a shell builtin or a file in `programs`, and no restriction is left unsettled. A call no rule
answers is left to the harness, whose own rules decide.

## Lists

`[let]` names lists that rules read, such as the paths of secrets:

```hellnah {title="~/.config/hellnah/common.toml"}
[let]
secrets = ["~/.ssh/**", "~/.aws/**", "~/.gnupg/**", "~/.netrc", "**/.env", "**/.env.*"]

# Directories outside the workspace that builds and tools write to as a matter of course.
writable_roots = ["~/.cache/**"]
```

`**` matches any number of path components, so `~/.cache/**` holds that directory and everything in
it, while `/` holds only the root. A pattern is matched against paths without `.` or `..` parts, so
one that holds them does not load. A program matches by the file a symlink to it leads to, which is
why Homebrew's programs are listed by their cellar. So does a script an interpreter runs, for an
`execute` rule whose `outside()` names `programs`, such as a skill reached through a link.

Some locations are built in, and no list may take their names:

- `workspace`: the directories of the session's project.
- `tmp`: the temporary directories, `/tmp` and `TMPDIR`, and on macOS also under the names the
  system's own links give them, such as `/private/tmp`.
- `home`: everything under `HOME`.
- `root`: everything under `/`.
- `programs`: the files an allow may run, from [Settings](#settings).
- `committed`: the files whose contents are the ones `HEAD` has for them. Only `outside()` takes it;
  see [Rules on paths](#rules-on-paths).

`writable`, the writable roots of the harness's sandbox, is reserved for when hellnah can read them;
until then, name them in a list of your own.

## Rules on commands

A `[[rule]]` with `command` covers a program and its subcommand, or a list of them, and answers
`then` where its `when` holds:

```hellnah
[[rule]]
command = "git reset"
when = "git.hard"
then = "ask"
reason = "A hard reset discards uncommitted work."
examples = [
  { command = "git reset --hard", expect = "ask" },
  { command = "git reset origin/main --hard", expect = "ask" },
  { command = "git reset --soft HEAD~1", expect = "harness" },
]
```

- **`command`** is a program and its subcommand, or a list of them. `hellnah` skips global options
  before the subcommand, so `git -C repo reset --hard` matches too. The subcommand is the one the
  program's model reads: `git stash push` is `git stash`, so a rule names `git stash`, and a git
  command with words after the subcommand, such as `git reset HEAD`, fails the load, since `arg()`
  reads those. `"*"`, alone, names every program a shell command runs; a tool call is a `tool`
  rule's.
- **`when`** is one expression over what the call does, such as `git.hard`, `flag("--patch")`,
  `args == ["--help"]` or `read_only`, joined with `&&`, `||` and `!`.
  [Commands `hellnah` reads]({{< ref "commands.md" >}}) lists what each program provides; a name
  the command does not provide fails the load, and the message lists those it does. Without `when`, the rule covers every call of its
  `command`.
- **`reason`** is what the agent and the permission prompt read, after what the rule matched. Keep
  it to one short clause, and put any longer explanation in a TOML comment above the rule.
- **`then`** and **`else`** are `deny`, `ask` or `allow`: `then` where `when` holds, and `else`, if
  given, where it does not. Write an allow's `when` as what the call does rather than what it must
  not do, since a form nobody thought of is then less likely to pass.

### Programs hellnah has no model for

For a program it has no model for, `hellnah` reads the words after the name front to back, so
`command = "docker volume rm"` works without one. `hellnah` cannot know whether an option takes a
value, so an option among the command's words can leave it unknown whether the rule covers the
call, and `flag()`, `value()` and `flags` are unknown for any word with a dash it cannot place. An
`[options]` table says which options take a value, so the reading goes past them and finds the
options listed, which `flags` names as the table spells them:

```hellnah
[options]
"docker compose" = { "-f" = 1, "--file" = 1 }
```

`0` marks a switch and `1` an option with a value. Only the spellings listed count, at exactly that
command.

## Rules on paths

A `[[rule]]` with `access` covers what a call does to files, whatever program does it:

```hellnah
[[rule]]
access = ["write", "delete"]
when = "outside(workspace, tmp, writable_roots)"
then = "ask"
reason = "This changes files outside the workspace."
examples = [
  { command = "rm -rf ../x", expect = "ask" },
  { command = "find . -name '*.o' -delete", expect = "harness" },
]
```

- **`access`** names what is done: `read`, `write`, `delete`, `execute`, `list`, or `unknown`, the
  effect of a program `hellnah` has no model for.
- **`inside()`** holds when the path is in any of the lists or locations it names, and
  **`outside()`** when it is in none of them for certain.
- **`outside(committed)`** leaves out a file whose contents are the ones `HEAD` has for it, which
  `git show` prints anyway. A project can then commit a `.env` of defaults and keep its secrets in
  an ignored one:

  ```hellnah
  [let]
  env_files = ["**/.env", "**/.env.*"]

  [[rule]]
  access = "read"
  when = "inside(env_files) && outside(committed)"
  then = "ask"
  ```

  `cat .env` is then out of the rule until the file differs from `HEAD`, the command itself may have
  changed it or made a commit before, or git cannot tell. git has to be in `programs`. A repository
  may commit a real secret, so leave `committed` out where one of yours does.
- **`by()`** holds when the program that makes the change is one of the commands it names, each
  as a `command` rule names one. It is false for a change a tool or a redirection makes, which no
  program makes, and unknown where the program's words may make it the command. So a rule on
  git's own files can leave out the command whose own checks already cover them:

  ```hellnah
  [let]
  git_directories = ["**/.git/**"]

  [[rule]]
  access = ["write", "delete"]
  when = 'inside(git_directories) && outside(tmp) && !by("git worktree remove")'
  then = "ask"
  reason = "Writing into .git/ bypasses git's own safeguards."
  ```

  `git worktree remove ../app-fix` then goes to the harness, since git refuses to remove a
  worktree with changes without `--force`, while `rm -rf ../app-fix` and
  `git worktree remove ../app-fix 2> .git/log` still ask, and a `command = "git worktree remove"`
  rule can ask on `flag("--force")`. `git worktree` is the one git subcommand whose action a rule
  names as a second word; for the others, test it with `arg()`.
- An access rule answers `deny` or `ask`; an allow takes evidence about the whole command.

`inside()` and `outside()` are not each other's negation, so a policy that negates either, with `!`,
`== false` or an `else`, does not load. Give what the `else` is meant to cover a rule of its own. An
effect touches several paths: the name as written, the file it leads to, and what is below it for a
recursive effect, but for the files a `grep` or `rg` skips by its options, and `rg` as hidden or
ignored. `inside()` holds when any of them is in a location,
and `outside()` when any of them is in none, so both err toward the rule. A link in the workspace
to `/etc` is both inside and outside it: `rm etc-link/hosts` deletes `/etc/hosts`, which
`outside(workspace)` catches and `!inside(workspace)` would miss.

With an exception such as `inside(env_files) && outside(committed)`, a rule holds for a search only
when both hold for the same path: `grep -rn API_PORT .` is out of it where every `.env` below is
committed, and in it where an ignored `.env.local` lies there. Where `hellnah` cannot tell which
files those are, as below a link, the rule holds.

Access rules cover the files a tool names too: Claude Code's `Read` reads its file, `Write`, `Edit`,
`MultiEdit` and `NotebookEdit` write theirs, `Grep` searches and `Glob` and `LS` list a directory,
and a patch writes or deletes each file it changes.

## Rules on tools

A `[[rule]]` with `tool` covers calls of a harness's own tools, by name:

```hellnah
[[rule]]
tool = ["read", "search", "list", "mcp:github/*"]
then = "allow"
examples = [
  { tool = "read", access = "read", path = "/w/README.md", expect = "allow" },
  { tool = "mcp:github/get_issue", expect = "allow" },
  { tool = "web:fetch", expect = "harness" },
]
```

A check decides a tool by its input, such as the pages it may fetch:

```hellnah
[checks.docs_only]
run = ["python3", "checks/docs_only.py"]

[[rule]]
tool = "web:fetch"
when = "check(docs_only)"
then = "allow"
else = "deny"
reason = "Fetch only the documentation sites."
examples = [
  { tool = "web:fetch", input = { url = "https://docs.rs/serde" }, expect = "allow" },
  { tool = "web:fetch", input = { url = "https://example.com" }, expect = "deny" },
]
```

- **`tool`** is a name, or a list of them, each of which may hold `*`, `?` and `[…]`. The names
  are the same in every harness:
  - `read`, `write`, `edit`, `search` and `list` for the file tools: Claude Code's `Read`;
    `Write`; `Edit`, `MultiEdit`, `NotebookEdit`, and Codex's and OpenCode's patches; `Grep`; and
    `Glob` and `LS`, with OpenCode's and pi's tools of the same kind and agy's `read_file`,
    `write_file` and `edit_file`. An edit reads the file it changes as well as writing it;
  - `mcp:<server>/<tool>` for an MCP tool, with the server and the tool as the harness spells
    them, in every harness;
  - `web:fetch` for Claude Code's `WebFetch`, OpenCode's `webfetch` and a page Codex's `webrun`
    opens, clicks, finds text in or screenshots, and `web:search` for Claude Code's `WebSearch`,
    OpenCode's `websearch`, agy's `search_web` and a search or a lookup, such as the weather,
    through Codex's `webrun`.
- A tool rule's `when` reads what an MCP or web tool is asked only through
  [checks](#checks), which get it as the call's `input`: an MCP tool's arguments as the model
  wrote them, and a web tool's arguments with `url`, the page `web:fetch` reads, or `query`,
  the text `web:search` looks for, added under the same name in every harness, `null` where the
  harness does not give one, as for a Codex `click` or a page Codex names by an earlier result.
  Codex's `webrun` is one call for each page or search it batches, each with its own input and
  the field it came from as `operation`, such as `image_query`. A file tool has no `input`: its
  files say what it acts on, and access rules judge them. An MCP tool's arguments are logged
  and checked whole, text it writes included.
- An allow needs a tool rule that allows the tool, and no access rule that denies or asks about a
  file it names. A tool no rule names is left to the harness.
- An allow of a tool needs no `programs`, since a tool runs no file.

## Rules on the whole command

A `[[rule]]` with `call = "shell"` covers a shell command as a whole, once for each shell that may
run it, even where `hellnah` cannot read it, such as a `for ((…))` loop or a shell it does not read,
such as PowerShell. It reads the command only
through [checks](#checks), and answers only `deny` or `ask`, since an allow needs a rule for every
program the command runs:

```hellnah
[[rule]]
call = "shell"
when = 'check("python3", "checks/ci_wait.py")'
then = "deny"
reason = "Wait for CI with the wait-ci script, alone, as a background command."
```

## Allowing what only reads

`read_only` holds when a call changes nothing, on this machine or on a service, apart from
bookkeeping. One rule then allows every call that only reads, a chain of readers included, and
leaves the rest to your other rules and the harness:

```hellnah
[[rule]]
command = "*"
when = "read_only"
then = "allow"
examples = [
  { command = "cat README.md | head -5", expect = "allow" },
  { command = "sed -i s/a/b/ README.md", expect = "harness" },
]
```

An example that expects an allow needs its programs among the fixture's `executables`, as
[Examples](#examples) shows.

`read_only` is `yes` only where a model of `hellnah` accounts for everything the call does, and
the call reads or lists every path it touches. It is `no` where the call surely writes, deletes,
runs a program or changes a service, as `gh pr merge` does, and unknown everywhere else: for a
program without a model, an option the model does not read, and a form it does not prove, such as
`git reset --hard`. A rule that names programs may use `read_only` only when `hellnah` models each
of them, so `command = "tailscale"` with `when = "read_only"` fails to load.
[Commands `hellnah` reads]({{< ref "commands.md#what-only-reads" >}}) lists the forms that only
read.

Bookkeeping is state a tool keeps for itself and rebuilds on its own: kubectl's discovery cache,
gh's log cache, git's refresh of the index's stat data and its textconv cache, the objects a
partial clone fetches on demand, a client refreshing its own credentials, and the temporary files a
large `sort` spills to. File content, refs, config, the worktree and anything remote are changes.
Your own configuration is trusted: the programs it names, such as a credential helper, a textconv
driver or a pager, and the defaults it sets, such as a kuberc. An option on the command line that
turns such a program on, such as `--show-signature`, leaves `read_only` unknown.

`read_only` describes the program. What the shell writes through a redirection, as in
`cat a > notes.txt`, and what a wrapper such as `nohup` writes, is judged by your access rules, as
for every allow, so an access rule on writes outside the workspace still asks for `cat a > ~/b`. A
variable the command line sets for a program, as in `LC_ALL=C sort a`, leaves `read_only` unknown,
since it can change what the program does.

`hellnah` assumes the agent's command writes to no terminal, so a pager such as git's never starts.
An option that opens something regardless, such as `--web` or `git --paginate`, is not read-only.
Whether a harness gives a command a terminal:

- Claude Code: not confirmed, since the hook payload does not say how the command runs.
- Codex: yes, when the model asks for one. A pager may then start, and what the model types into it
  through `write_stdin` never reaches the hook, whatever `hellnah` answers.
- pi: no, since its bash tool reads the command's output through pipes.
- OpenCode: not confirmed. It ships a terminal library, and whether its bash tool uses one is
  unverified.
- agy: not confirmed. It runs commands in its terminal sandbox, which is unverified.

## Conditions

`when` is one expression in a small, checked part of [CEL](https://cel.dev). `hellnah reference`
lists every name and predicate it may use, with its type and the calls that provide it, and
`hellnah reference git` only those every call has and git's. It holds:

- `&&`, `||`, `!` and parentheses;
- a program's facts, such as `git.force`, and `read_only` and `dynamic_code`, which every call
  has. A rule may read a name in a program's namespace, such as `git.force`, only when every
  command it names provides it, and `read_only` only when `hellnah` models each program it names;
- `git.checkout`, the main checkout of the repository a git call acts on, a linked worktree's
  included, and `git.rebasing`, whether a rebase is in progress in its worktree, for every git
  subcommand but `init`, `clone`, `version` and `help`, which act on no repository they find. A
  rule on `git` alone may read them too, and finds them unknown on those and on a subcommand
  `hellnah` does not know, such as an alias. git itself reports them, read-only, and only a git that `programs` covers is asked. They are unknown
  after an earlier step changes what git reads them from: the repository's git directory or the
  one its worktrees share, a `.git` git finds from where it runs, a file it reads settings from or
  one an include names, or a directory above one, or makes a symlink. They are unknown too after a
  git or gh call earlier in the command that does more than read, as in
  `git checkout main && git push`, but not after `git add`, `git commit` or a git call that only
  makes objects or files or changes the index, such as `git format-patch` or `git mv`, which change
  none of it, nor after `gh pr edit`, `ready`, `comment` or `review` or a `gh issue` command but
  `develop`, which change only GitHub, and when an option or a variable points git
  elsewhere: one whose name starts with `GIT_`, or any other that `plain_variables` cannot list
  without a value, such as `HOME` or `PATH`. A fetch of named refs and a `git push` that names its refspecs without `-u` keep
  them too, and keep what a later push reads where every source it names is `HEAD` or one local
  branch, so `git fetch -q origin main && git push` has its facts, while
  `git fetch origin && git push` and a tag pushed after a fetch do not. Other changes, in the worktree
  too, keep them, so `cargo test && git push` reads the repository as it is;
- `git.config`, the config keys a git call sets, and `git.env`, the variables the command line sets
  for it, both lists of strings, which [Commands]({{< ref "commands.md#facts" >}}) describes;
- `git.repo`, the github.com repository of the checkout a git call acts on, for the subcommands
  that have `git.checkout`: the one its remotes name, or the one a clone earlier in the command
  took from its source, as the
  [commands]({{< ref "commands.md#the-repository-a-checkout-belongs-to" >}}) describe;
- `gh.repo` for `gh pr merge` and `git.push_repo` for `git push`, the github.com repository the call
  requests, as `owner/name` in lowercase; for a push, only to a remote it names. It is known only
  where the host is surely github.com; the
  [commands]({{< ref "commands.md#the-repository-a-call-requests" >}}) say how each program
  chooses it and where it stays unknown;
- `git.message` for `git commit` and `git tag`; `gh.title` for `gh pr create`, `gh pr edit`,
  `gh issue create`, `gh issue edit` and `gh release create`; `gh.body` for those pull request and
  issue commands and for `gh pr comment`, `gh pr review` and `gh issue comment`; and `gh.notes`
  for `gh release create`: the whole text the call publishes,
  known only where `hellnah` reads all of it, from the command or a file it names. Your hooks and
  git's message settings are trusted as a pager is. The
  [commands]({{< ref "commands.md#the-text-a-call-publishes" >}}) list which provide each and
  where it is unknown;
- `args`, the call's words after the program, but for the words the rule's `command` names, so
  options before a subcommand stay: under `command = "git reset"`, `git -C . reset --hard` gives
  `["-C", ".", "--hard"]`. It is unknown when any word is;
- `flag()`, true when the call gives any of the options it names, as the program's model or an
  `[options]` table places them, such as `flag("-f", "--force")`, and unknown where it cannot
  place them. It takes strings or `[let]` lists, and `flag("--git-dir=/tmp")` asks for that
  option with that value, which a value of unknown text, such as `--git-dir="/srv/$p"`, cannot
  be when it does not start the same way. An option placed before a word `hellnah` cannot read
  stays given, as `-p` does in `git add -p "$f"`. Like `value()` and `flags`, it reads every
  option of the call, those before a subcommand too, so under `command = "git switch"`,
  `flag("-C")` holds for git's `-C <dir>` as well as for switch's own. A long name, such as
  `--force-create`, names only the subcommand's option when git has none of that name before it,
  which `--git-dir` does;
- `value()`, the value the call gives one option, such as `value("-L")` for `tmux -L agent-x`,
  and `""` when the call does not give it, or gives it without its optional value. It is unknown
  when any word of the call may give the option, when the call gives it twice with different
  values, and for a switch, which takes no value, so use `flag()` for that. A value of unknown
  text, as in `tmux -L"agent-$task"`, is unknown too, but `value(o) == "text"`, `!=` and
  `value(o).startsWith("text")` are settled by how it starts where every value that starts so
  gives the same answer, so `value("-L").startsWith("agent-")` holds there;
- `env()`, the value a variable has for the call, such as `env("DOCKER_HOST")`, whether the command
  sets it on the call, exports it before or hands it through `env`, `timeout` or `bash -c`, and `""`
  when the call gets none. It is unknown when hellnah cannot read the value, when the variable comes
  from your own environment and the harness does not report its value, and for whatever `sudo`,
  `env -i`, `mise exec`, `uv run` and the like start, since they change the environment in ways
  hellnah does not follow. For a program hellnah has no model for, list in
  [`[options]`](#programs-hellnah-has-no-model-for) the options that overrule the variable, as
  `docker = { "-H" = 1, "--host" = 1 }` does, so that `flag("-H", "--host")` finds them;
- `arg()`, true when one of the call's arguments, its words that are neither options nor their
  values, after the words the rule's `command` names, matches one of the globs it names, such as
  `arg("main", "release/*")`. It takes globs in quotes or `[let]` lists. It is true only for a
  word the program's model places as an argument, since otherwise a word may be an option's
  value, as in `tar tf x`, which no `[options]` table can describe. It is false when no word can match, and
  unknown otherwise, as when a word hellnah cannot read may be an option. An allow states which arguments it allows, as in
  `command = "gh workflow run"`, `when = "arg(ci_workflows)"`, since a workflow also goes by its
  name and its ID;
- `flags`, every option the call gives, global options such as git's `-C` included, each once by
  its long name where the program has one, so `-s` is `--squash`, and a negation such as
  `--no-verify` as written. It is unknown when any word may be an option `hellnah` cannot place,
  so an allow can list what a call may give:
  `flags.all(f, f in ["--squash", "--subject", "--body"])`;
- `inside()` and `outside()` for an access rule, which take `[let]` lists or the built-in
  locations, never a path itself. `outside()` holds when the path is in none of them for certain,
  so a link in the workspace to a file elsewhere is both inside and outside it, and neither may
  be negated, by `!`, `== false` or a rule's `else`;
- `in` against `args`, a `[let]` list or a list of strings in quotes, `==` and `!=` with a value
  of the name's type, `.all()` and `.exists()` over a list, and `startsWith`, `endsWith` and
  `matches` with a string in quotes. `matches` searches with a regular expression, so `^(…)$`
  makes it match the whole string. A repository name, as `gh.repo`, `git.repo` and `git.push_repo`
  hold, compares only with a name one can have, `owner/name` in lowercase, so any other text beside
  it fails the load;
- `matches_glob()` on any string, such as `gh.repo.matches_glob(agent_repos)`, which takes globs in
  quotes or `[let]` lists as `arg()` does. It is true when a glob matches the whole string and none
  that starts with `!` does, in any order, so `["acme/*", "!acme/handbook"]` names every repository
  of one owner but one.

So a rule can deny a commit whose message credits a model, wherever the message's lines say so:

```hellnah
[[rule]]
command = "git commit"
when = 'git.message.matches("(?im)^co-authored-by: .*(claude|codex)")'
then = "deny"
```

Arithmetic, `?:`, `has()`, indexing such as `args[0]` and building strings fail the load, as do a
name the subject does not provide, a value of the wrong type and a pattern that does not compile.
A misspelled or misplaced name therefore never leaves a rule silently unable to answer, and a
retired name fails with what replaces it.

Options are checked only for their form: `flag("--sqaush")` loads on `gh pr merge`, and is never
given. An example catches a misspelled option only when its expected answer depends on that option
alone: with `flag("--sqaush", "--delete-branch")`, an example that gives both options still
reaches `then` through `--delete-branch`. Give each option its own example.

When `hellnah` cannot work out a value, such as whether `git push "$branch"` forces, the value is
unknown, and so is the condition unless the rest settles it: `false && unknown` is false. A deny or
ask then asks, when the call surely runs the command the rule names and only `when` is unknown,
since that program runs and you decide. Any other unsettled rule gives no answer: a restriction
that might apply keeps the call from being allowed, and an allow that might apply does not allow
it.

## Checks

`check()` asks a program of your own, for what no name or predicate reads, such as what a file
in the index is or how a command's pipeline is built. It takes the program and its arguments as
strings, passed as written, without a shell, and is true when the program answers `yes`, false
when it answers `no` and unknown when it answers `unknown`:

```hellnah
[[rule]]
command = ["git checkout", "git restore"]
when = 'git.rebasing && check("python3", "checks/rebase_files.py")'
then = "allow"
else = "ask"
reason = "Outside a rebase, this overwrites uncommitted work."
```

That is the shorthand. To use a check in several rules, or to give it a time of its own, name it
in a `[checks]` table and call it by its name alone:

```hellnah
[checks.ci_wait]
run = ["python3", "checks/ci_wait.py"]
timeout = "1s"

[[rule]]
call = "shell"
when = 'check(ci_wait)'
then = "deny"
reason = "Wait for CI with the wait-ci script, alone, as a background command."
```

`run` holds the program and its arguments, and `timeout` is optional. A name is declared once
across the policy's files, and a name no entry declares fails the load. A check written inline
is an entry without a name or a `timeout`.

- **Where it runs.** The program runs in the directory of the policy file that holds the rule,
  or, for a named check, of the one that declares it, so `checks/rebase_files.py` above is the
  one beside it. A program path that holds a `/` starts there too, and one that starts with `~/`
  from your home, which fails the check when `HOME` is not set. The system finds any other name
  as it finds every program `hellnah` starts: on the `PATH` `hellnah` runs with, and on Windows
  first in the directory of `hellnah` itself and in the system directories. The program runs
  directly, never through a shell, so on Windows name a native program or the interpreter of a
  script, such as `python`, and not a `.bat` or `.cmd` file, which Windows runs through
  `cmd.exe`.
- **What it reads.** One JSON object on stdin, whose `version` is `1`:

  ```json
  {
    "version": 1,
    "call": { "command": "cd sub && git restore -- f", "shells": ["bash"] },
    "context": { "cwd": "/w", "workspace": ["/w"], "tmp": ["/tmp"], "environment": { "HOME": "/h" } },
    "shell": "bash",
    "run": { "program": "git", "path": "/usr/bin/git", "args": ["restore", "--", "f"], "dir": "/w/sub" }
  }
  ```

  `call` and `context` are the call as the [log]({{< ref "log-only.md" >}}) records it: a shell
  command, or a tool with the files it names and, for an MCP or web tool, its
  [`input`](#rules-on-tools). `shell` is the shell `hellnah` reads the command
  for, so a check may run once for each: `"bash"`, `"zsh"` or `"sh"`, a shell `hellnah` does not
  read as the harness names it, such as `{ "unmodeled": "PowerShell" }`, which only a `call` rule
  sees, and `null` for a tool. The rule's subject comes last: for a `command` rule,
  `run` holds the program's name, the file that runs, its words after its name and the directory
  the process starts in, before any option of its own such as git's `-C`; for an `access` rule,
  `access` holds the `kind`, the path as written made absolute, `name`, so `cat ./notes.md` in
  `/w` gives `/w/notes.md`, and the file it leads to, `path`; a `call` or `tool` rule has
  neither. A value
  `hellnah` cannot work out is `null`, and so is `args` when any word is unknown, since such a
  word may stand for any number of words.
- **What it answers.** `yes`, `no` or `unknown` on stdout, alone, and exit status 0. `unknown` is
  an answer like the others, and is the unknown of [conditions](#conditions): `false && unknown`
  is false and `!unknown` is unknown. An allow whose condition stays unknown does not allow. A
  deny or ask asks when the call surely runs the command or is the tool the rule names, as an
  allow with a deny `else` does; any other, a `call` rule's included, gives no answer but keeps
  the call from being allowed. Answer `unknown` where
  the check cannot tell, rather than fail, which denies.
- **When it fails.** Anything but an answer, an exit status other than 0, other output, a program
  that does not start or one that has not answered within its `timeout` or when the call's time
  for checks is up, denies the call with a reason that names the check, by its name if it has
  one, however the condition reads its answer: neither `!`, `||` nor the rule's `else` turns a
  failure into an answer. A check that exits and fails quotes the end of what it printed on
  stderr; one that runs out of time quotes nothing.
- **When it runs.** `hellnah` works out every other part of the condition first. A check then
  runs only when its own answer could change the result, for some answers of the other checks
  still to run, so in `flag("--force") && check(…)`, `check(…) || arg("main")` and
  `(check(…) || arg("main")) && check(review)` the first check never runs on `git push origin
  main`. The checks it needs run from left to right, and a condition holds at most eight. The
  checks of one call share three seconds from when the hook starts, which leaves it time to
  answer within its own deadline. A `timeout`, such as `"200ms"` or `"1s"`, gives a check less
  of them, so a slow one fails early; it is more than zero and at most `"3s"`.
- **What it sees.** The program reads the machine as it is when the call is decided, not after
  the steps the command takes before the run, so gate it on what `hellnah` knows, as
  `git.rebasing` above does: that is unknown after a step that may change the repository, as in
  `git add f && git restore f`. The program is part of your setup, as `programs` is, so keep it
  where an agent does not write.

The hook runs no check while it loads the policy, so the examples of a rule with a check run only
in `hellnah test`, which runs its check against the machine it runs on, with the examples' context
as its input. `hellnah replay` and `explain` run a check again, against the machine as it is then.

## Examples

`examples` hold calls as an agent would write them, each with the answer the rule alone gives it,
or `harness` for none: a `command`, or a `tool`, with the `path` of the file a file tool names and
its `access`, or a list of them, as an edit's `["read", "write"]`. A rule needs an
example that surely reaches `then`, and one that reaches `else` if it has one. They run when you
run `hellnah test`, in a fixed context: working directory and workspace `/w`, home `/h`, `PATH`
set to `/usr/bin:/bin`, `SHELL` to `/bin/bash`, and an empty filesystem unless the policy declares
a `[fixture]`:

```hellnah
[fixture]
paths = ["/w/README.md", "/w/.env"]
executables = ["/usr/bin/git", "/usr/bin/gh"]
```

## Highlighting conditions

A `when` is CEL inside a TOML string, which an editor shows as one flat string. The repository ships
tree-sitter queries in
[`editors/tree-sitter/queries/hellnah`](https://github.com/romnn/hellnah/tree/main/editors/tree-sitter/queries/hellnah)
that keep TOML's highlighting and mark the value of every `when` as CEL, which the
[tree-sitter-cel](https://github.com/bufbuild/tree-sitter-cel) grammar parses. They need a `hellnah`
language that reuses the TOML grammar, so the injection applies to policy files only.

In Neovim, install the TOML parser, for example with nvim-treesitter's `:TSInstall toml`, then
build the CEL parser into your runtime path, with its highlights:

```sh
git clone https://github.com/bufbuild/tree-sitter-cel
cd tree-sitter-cel
tree-sitter build -o ~/.local/share/nvim/site/parser/cel.so .
mkdir -p ~/.local/share/nvim/site/queries/cel
cp queries/highlights.scm ~/.local/share/nvim/site/queries/cel/
```

Copy `editors/tree-sitter/queries/hellnah` to `~/.local/share/nvim/site/queries/hellnah`, then load
the TOML parser a second time under the name `hellnah` for policy files, and start it there:

```lua {title="~/.config/nvim/init.lua"}
vim.filetype.add({ pattern = { [".*/hellnah/.*%.toml"] = "hellnah" } })
vim.treesitter.language.add("hellnah", {
  path = vim.api.nvim_get_runtime_file("parser/toml.so", false)[1],
  symbol_name = "toml",
})
vim.api.nvim_create_autocmd("FileType", {
  pattern = "hellnah",
  callback = function() vim.treesitter.start() end,
})
```

Helix has no `#offset!` directive, so it takes the queries in `editors/tree-sitter/helix` on
[romnn/tree-sitter-toml](https://github.com/romnn/tree-sitter-toml), TOML's grammar with each
multi-line string's closing quotes in a node of their own. Helix leaves a string's child nodes
out of the injection, so it strips every form of string's quotes without offsets, and the grammar
parses TOML as the original does. Install the queries and the CEL highlights:

```sh
mkdir -p ~/.config/helix/runtime/queries/hellnah ~/.config/helix/runtime/queries/cel
cp editors/tree-sitter/helix/queries/hellnah/*.scm ~/.config/helix/runtime/queries/hellnah/
curl -fsSL https://raw.githubusercontent.com/bufbuild/tree-sitter-cel/fd2e8efaa07e71e46dcc1d5c4c85556a742d8c36/queries/highlights.scm \
  > ~/.config/helix/runtime/queries/cel/highlights.scm
```

then add the languages and grammars, and build them with `hx --grammar fetch && hx --grammar build`:

```toml {title="~/.config/helix/languages.toml"}
[[language]]
name = "hellnah"
scope = "source.hellnah"
file-types = [{ glob = "**/hellnah/*.toml" }]
grammar = "toml"
comment-token = "#"

[[grammar]]
name = "toml"
source = { git = "https://github.com/romnn/tree-sitter-toml", rev = "34d04b9f230128009d3874da40e091d4f3ed05c1" }

[[language]]
name = "cel"
scope = "source.cel"
file-types = ["cel"]

[[grammar]]
name = "cel"
source = { git = "https://github.com/bufbuild/tree-sitter-cel", rev = "fd2e8efaa07e71e46dcc1d5c4c85556a742d8c36" }
```

Another editor that cannot load the TOML grammar under a second name can add one of the two
`injections.scm` files to its TOML queries instead, which marks every `when` in any TOML file as
CEL.

The editors leave a basic string's escapes out of what they highlight as CEL, so
`"\"a\" == \"a\""` reads as `a == a`: write a condition that holds a double quote in a literal
string, `'…'`.

[Troubleshooting]({{< ref "troubleshooting.md" >}}) shows what to do when `hellnah` cannot settle
a rule.
