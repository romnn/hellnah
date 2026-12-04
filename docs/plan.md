# Plan: the hellnah engine

Status: draft, revised after the first adversarial review. Research behind it is in
[../research/](../research/README.md).

## Problem

Coding agents run shell commands and file tools.
Each harness has its own permission model, and none of them is good enough on its own:

- **Claude Code** matches `Bash(…)` globs on the raw string.
  It misses bundled short flags such as `-sd` and flags before a subcommand, and a PreToolUse
  `allow` cannot override one of its own ask rules.
- **Codex** matches token prefixes. Its shell extractor unwraps `bash`, `zsh` and `sh` with `-c` or
  `-lc` for plain word commands only, so `timeout 5 git push --force` matches nothing.
  A PreToolUse hook cannot make it ask: Codex documents `ask` as unsupported, and the call proceeds.
- **agy** splits compounds and sees through some wrappers, but cannot protect a nested `.git`.
- **OpenCode** has last-match-wins rules, and **pi** has no permissions at all.

The dotfiles work around this with one policy written four times:

- 752 `Bash(…)` rules in `home/dot_claude/managed.jsonc.tmpl`, whose comments list the gaps each
  harness leaves;
- 147 `prefix_rule`s in `home/dot_codex/rules/default.rules`, mirrored by hand;
- an OpenCode translation at apply time, which also carries non-shell permissions;
- two Python hooks, about 80 ms per call each:
  - `shell_policy/` (PreToolUse) denies model attribution, the wrong CI waits and git identity
    overrides;
  - `permissions/` (PermissionRequest) approves provably read-only `gh api` calls and file takes
    during a rebase.

Eleven existing engines were tested against a 127-case corpus ([eval](../research/eval/README.md)).
None combines a real parser, recursive unwrapping, semantic flag matching, path awareness, inline
rule tests and identical behavior across harnesses. Eight failure classes recur.

## Root difficulty

A hook authorizes an operation from a snapshot of the text that will cause it.
What actually runs depends on the shell dialect, the working directory, the environment, the
filesystem, and what each program does with its argv.
Every failure class in the evaluation is one instance of the same bug: **treating something the
engine could not establish as if it were harmless.**
The design therefore makes "could not establish" a value that flows through every step, and lets
only affirmative evidence allow.

## Goal

One policy file, one Rust binary, every harness. For every shell command or file-tool call, the
binary answers one of four decisions:

| Decision | Meaning |
| --- | --- |
| `always_deny` | Blocked. The reason goes back to the agent. |
| `ask_user` | A human confirms. No safety model may approve instead. Where a harness cannot deliver that, it is a deny whose reason says a human must run or approve it. |
| `allow` | Runs without asking anyone, the harness's safety model included. Requires positive evidence for the whole call. |
| `let_harness_decide` | No opinion. The harness's own rules, classifier and sandbox decide. |

`let_harness_decide` is the default, so Claude Code's and Codex's classifiers keep judging the grey
zone.

`ask_user` holds only as far as the harness lets it ([research/harness-contracts.md](../research/harness-contracts.md)).
A human can still opt out with agy's `--dangerously-skip-permissions` or `opencode run --auto`,
which the hook cannot see; that is the human's choice, not a safety model's.
In Claude Code, any PermissionRequest hook that returns allow approves a hook `ask` without a
prompt, so hellnah must be the only approving PermissionRequest hook, which phase 4 achieves by
moving `permissions/` into the policy.

## Non-goals

- **A sandbox or a provenance tracker.** A hook cannot stop a delegated build script from opening a
  secret, and cannot see that a file run now was downloaded two tool calls ago. Those guarantees
  belong to the harness sandbox and the OS. So do a program's implicit reads of its own
  credentials, such as `curl --netrc` reading `~/.netrc` or ssh reading its keys: effects come only
  from paths the command line names. So does code an agent plants in configuration that a trusted
  program loads later, such as a git hook or a shell startup file.
- **Protecting hellnah's own files against a determined agent.** A policy can deny writes to the
  policy and hook registrations as defense in depth; real protection is file permissions or the
  sandbox.
- **Project-level policy files.** A repository is writable by the agent, so a policy found there
  could loosen the user's.
- **A daemon.** One process per call.

## Design

### Uncertainty is a value

The walk (below) forks at every point where the shell can go two ways, and analyzes each path
concretely. What remains uncertain on one path is marked unknown, never guessed:

- a word is a literal or unknown;
- a working directory is a path or unknown;
- a program is a known name or unknown;
- a stretch of code the engine cannot analyze, such as `eval "$x"`, a string from `$(…)` run as code,
  or input after a parse error, is an **opaque execution**: an execution of an unknown program
  with unknown arguments.

Every model and every walk step obeys one rule: it models a form exactly, or it marks what that form
affects as unknown. An unsupported form never falls back to a nearby supported one.

Matching a rule gives `yes`, `no` or `unknown`.
A condition that is definitely `yes` is `yes`, whatever else is unknown:
`git push -f "$target"` is a force push even though the target is unknown.

### Decisions

Models are knowledge and decisions are policy: the engine knows what programs do, and every
decision comes from the rules in the user's policy file. Nothing is preconfigured, so under a
policy without rules every call is left to the harness.

Only a definite match decides. Each execution on each path of the walk is matched against every
rule, so `if p; then t=build; else t=.git; fi; rm -rf "$t"` is denied on the path where `t` is
`.git`. A rule that matches `unknown` decides nothing, and an opaque execution matches every rule
as `unknown`: asking is the exception, kept for what hellnah is sure of, and what it cannot
establish is the harness's to judge. A policy that wants an ask where hellnah knows less says so
with a rule that matches definitely, such as one for an effect of unknown kind or for dynamic
code.

The call then gets:

- `always_deny` if a deny rule matches some execution `yes`, even when other parts are opaque;
- else `ask_user` if an ask rule does;
- else `let_harness_decide` if a rule matched as `unknown` or anything is opaque;
- else `allow` if there is at least one execution and an allow rule matches every execution on
  every path `yes`;
- else `let_harness_decide`.

A transparent wrapper such as `timeout 5` or `nice` is not an execution of its own for this purpose.
It contributes only its own effects, so an allow for `git branch --show-current` also covers
`timeout 5 git branch --show-current`.

Rules have no order and no priority. An exception is written as two rules that test the same fact
in opposite ways (`allow gh api if read_only`, `ask_user gh api unless read_only`).

### The walk

The parser is brush-parser, the parser of the brush shell
([research/parser.md](../research/parser.md) has the comparison). It parses one complete command at a
time, and one walk over the trees produces the executions, carrying state the way the shell does:

- **Sequencing:** `a && b` runs `b` after `a` succeeded, `a || b` after it failed, and `a; b`
  either way, so a `cd` in `a` forks `b` into a path where it worked and one where it did not.
- **Scope:** a subshell, `( … )`, `$( … )` and every pipeline stage but the last do not change the
  parent's working directory or variables. The last stage runs in the current shell under zsh, and
  under bash with `lastpipe`, so the walk forks on whether it did.
- **Branches:** the walk forks at every `if`, `case`, loop, `&&` and `||`; choices made on one path
  stay together along it. Paths that reach the same point with the same tracked state merge again,
  and decisions are combined as the walk meets them, so a script of independent
  `test -e f && …` lines does not multiply paths.
- **Functions:** a body counts as executed where the function is called. A call to an undefined
  non-literal name is opaque. Defining a function the shell calls by itself, such as zsh's `chpwd`,
  `precmd` or a `TRAP*` function, or bash's `command_not_found_handle`, is opaque.
- **Programs on stdin:** a shell or interpreter started without a script, such as `sh`, `python` or
  `node`, runs whatever reaches its stdin, which is opaque.
  Codex's `write_stdin` feeds such a process later without any hook seeing it.
- **Variables:** literal assignments earlier in the same scope are propagated. `$HOME` and `~` come
  from the environment the harness reports. Everything else is unknown. The harness also reports
  the names of the variables the shell starts with, all of which it exports. Assigning one of
  them, exporting any variable, or assigning a name the shell may read for itself changes what a
  later program runs with, which makes that program's run opaque. Any name with an upper-case
  letter may be one the shell reads, as are zsh's `path`, `functions` and their kin; the walk
  follows `PATH`, `HOME`, `CDPATH` and `IFS` itself. Any other assignment stays in the shell, so
  `x=build; rm -rf "$x"` is `rm -rf build`.
- **Variables for one program:** `VAR=x prog …` sets `VAR` for `prog` alone, so its run stays
  visible: a fact its argv proves still holds, every other fact of its model is unknown, each
  value gets the unknown effect a program without a model has on its operands, and no allow holds,
  since the variable may change which code runs. `CARGO_TARGET_DIR=/x git push -f` is still a
  force push. A name the shell reads to find the program, such as `PATH`, makes the run opaque,
  and so does any assignment for a program that starts others, such as `timeout` or `bash -c`.
- **Parse errors:** bash runs complete commands before it reaches a syntax error on a later line.
  The walk tries a bounded number of prefixes that end at a line break, the longest first, and
  analyzes the first that parses; the rest of the input, which may hold commands bash runs, is
  opaque.
- **Parser state:** `shopt -s extglob`, `set -f`, `alias` and `set -o posix` change how the shell
  parses or expands the commands after them, from the next command on, so every later command is
  opaque.
- **Words and arithmetic:** brush keeps the text of substitutions, `${x:-…}` defaults and
  arithmetic as strings, and the walk parses them again. Arithmetic is code: `(( a[$(cmd)] ))` runs
  `cmd`, and an unknown value used in arithmetic is unknown code. bash 5.3's `${ cmd; }` and
  `${| cmd; }`, which brush does not read, are opaque.
- **Bounds:** a budget on depth, forks and work; exceeding it is opaque.
- **Exact forms only:** every step of the walk and every model reads the forms it lists, and any
  other form is unknown or opaque at that step, rather than read as the nearest listed one.

### Dialects

The candidates are every shell the harness can select on this machine, as phase 1 establishes:

- Claude Code names it through `$CLAUDE_CODE_SHELL`, else `$SHELL`. As in the current scanner, a
  value that is not an existing bash or zsh makes the call opaque.
- Codex picks bash, zsh, `sh` or PowerShell without naming the choice in the payload.
  Here it ran `/bin/bash -lc` even with `SHELL=/bin/sh`; whether it picks zsh where zsh is
  installed is not yet probed.
- OpenCode names the shell in `shell.create.before`; agy and pi run bash.
- A candidate the engine does not model, such as an installed PowerShell, makes the call opaque.

The walk runs once per modeled candidate: bash, zsh, and `sh`, which is dash on Debian and bash in
POSIX mode on macOS. `sh` reuses the bash parser, but values whose meaning differs between the
shells, such as `echo` output containing backslashes, are unknown under every candidate where they
differ.

- deny and ask take the union of the readings;
- allow requires every reading to allow.

The zsh reading differs where zsh expands differently on text bash also parses: `=cmd` at command
position, `~name` named directories, no word splitting of unquoted `$VAR`, and `noglob`. Any of these
in a position that matters is unknown under zsh rather than guessed. zsh-only syntax that the bash
parser rejects is opaque.

### Command models

A command model says what one program does with its argv, and is the only place spelling lives.
Models are compiled into the binary, not configured. Each model turns an argv and its context into:

- **facts:** named, typed meanings, such as `force` for `git push` (from `-f`, `--force`, bundled
  `-fu`, an abbreviation such as `--forc`, or a `+refspec` operand, including after `--`), and
  `unpinned_lease` separately, for a `--force-with-lease` whose expected value a fetch or a ref
  can move, unknown for one that expects an object id, full or abbreviated; or `read_only` for `gh api`, proven by the same checks as the
  current Python hook. git also reads `interactive` (`add -p`, `commit -p`, `stash -p` and kin),
  `abort` (`rebase --abort` and kin), `changes_branches` (`branch -d`, `-m`, `-u` and kin) and
  `sets_identity` (`commit --author`, `-c user.*`, a `GIT_AUTHOR_*` assignment, `git config
  user.email …`); gh reads `delete_branch` for `pr merge` and `watch` for `pr checks` and
  `run watch`; kubectl reads `read_only`, `yes` only for a fixed list of reading commands, and
  `reads_secrets`, for `get` of secrets in an output that shows their data; tmux reads
  `kills_default_server`, yes for `kill-server` or an unambiguous prefix of it anywhere in a
  command sequence sent to the default server and unknown for every other call, since aliases,
  config files, nested commands, the end of the last session and a socket that leads to the
  default one can stop it too;
- **path effects:** read, write, delete, execute, list, each on a resolved path, recursive or not;
- **child executions:** what it runs, with their own context. This covers what the first draft
  called wrappers: `timeout` and `nice` run their operand; `env` runs its operand with assignments,
  and with a new working directory under `-C`; `sudo` runs its operand as root, keeping its own
  deny; `uv run` runs its operand in the project's environment, as a run of its own that an allow
  must cover too; `python -m` executes an unknown file; `watch` runs `sh -c`; `strace -o f` writes `f` and runs its operand; `find -exec` runs its command with
  each found path at `{}`, and `-execdir` runs it from the directory containing each match, which for a root is
  the root's parent; `xargs` runs
  its command with unknown words appended, or, under `-I`, substituted where the placeholder stands,
  the program word included; `bash -c`, `eval`, `sh` fed by a pipe
  or here-document, and `bash <(…)` run code, parsed again when it is literal and opaque otherwise;
  `git -C d` and `-c` change the working directory and config.

Every execution also has the fact `dynamic_code`: whether it runs code the command makes while it
runs, such as a download piped into a shell, a process substitution, or an expansion as the code of
`bash -c` or `eval`. Code written out in the command or kept in a file is not dynamic, and neither
is a command name that is not literal: expansion makes words, not shell syntax, so it runs an
unknown program, which is opaque. The fact is `yes` even though the code itself is opaque, so a policy can
ask about it with `run = "*"`.

Most models are a table: flags with aliases, which take values, the argument convention (GNU, git,
pflag) and which operands are paths with which effect. A model that needs more, such as `gh api`'s
read-only proof, `find`'s action list or `sed`'s script, is plain Rust next to its table. An argv a
model cannot read gets the fallback's effects, which reach the tree below each path where the
program can walk one, as `grep` and `rg` can.

A program without a model has no facts, and each of its operands is a possible path, resolved like
any other, with an **unknown effect** on that path, not on the tree below it: only a model knows
that a program walks a tree. An unknown effect matches every path rule whose location it falls
in, as `unknown`, which decides nothing. A path rule that names the effect `unknown` matches it
`yes` where its path is definitely in the rule's locations, so a policy can ask about
`scp ~/.ssh/id_ed25519 host:` and leave `tail -5 /tmp/build.log` and `du -sh ~` to the harness.
The cure for a program the engine cannot read is a model for it.

Glob expansion comes before a model sees the argv, as in the shell: a file named `--force` makes
`git push *` a force push. An unexpanded glob is an unknown word, which may be a flag.

The first model set covers the corpus and the current dotfiles policy: coreutils, find, xargs,
grep, rg, sed, diff, jq, the shells and interpreters, env, sudo, timeout, nice, watch, strace,
`uv run`, git, gh, kubectl, tmux.

### Paths

A path is resolved the way the operation will resolve it:

- relative paths against each possible working directory;
- `~` and `$HOME` from the reported environment;
- symlinks resolved component by component against the filesystem, with `..` applied after each
  symlink, never lexically first;
- the final component followed for operations that follow it (`cat`) and not for those that act on
  the link itself (`rm`, `mv`);
- globs expanded against the filesystem, as the shell will do; an unmatched glob or a pattern under
  an unknown directory is unknown.

A path keeps both its name as written and the object it resolves to, and a location rule matches
either. If `.env` links to `settings`, reading it still matches the `.env` rule.

A recursive effect on a directory also acts on every location inside it, so `rm -rf .` in a
workspace that contains a protected `.git` matches the `.git` rule.

A resolution, glob expansion or recursive effect may only rely on filesystem state that nothing
earlier on the same path can have changed. A write, delete or unknown effect on a path changes that
path, everything below it, and the listing of its parent directory; an opaque execution changes
everything. A later path that passes through a changed path, or a glob or recursive effect that
reads a changed listing, is unknown, so in `cp sample config/.env && cat config/.*` the glob is
unknown. The one change that is known is a symlink `ln -s` makes where nothing was, or where
`-f` replaces a symlink: a later path resolves through it, so `ln -sfn /outside link && rm -f
link/x` deletes `/outside/x`.

Locations are named sets of paths, written as glob patterns: a plain path names only that path,
and `dir/**` names `dir` and everything below it.
Roots the harness reports are literal, never glob syntax.
Built in are `workspace` (every root the harness reports, including worktrees and additional
directories), `tmp`, `home` and `root`; the policy adds the rest, such as `secrets` and
`writable_roots`.
A location such as `writable_roots` repeats what a harness's sandbox grants, so keep one list
and render both the policy and the harness settings from it, as a dotfiles template does.
hellnah does not read the harness settings itself: each harness merges them from several files
of its own format, such as Claude Code's managed, user, project and local settings, and a second
reader of them would drift from the harness's own.
A call's working directory resolves relative paths, and is a root only where the harness reports
nothing else, as Codex and pi do.
The harnesses report different roots: agy its `workspacePaths`, Codex and pi the call's `cwd`, and
Claude Code its `CLAUDE_PROJECT_DIR` but not `--add-dir` directories, which therefore
count as outside the workspace there.

Concurrent retargeting between the decision and the run is out of scope, as with every hook.

### File tools

A file-tool call becomes an execution with path effects and goes through the same path rules: `Read`
reads, `Edit` and `Write` write, `apply_patch` writes and deletes every path it names, both sides of
a move included.

### Running scripts

Executing a file is an *execute* effect on its path. The example policy lets the harness decide
for scripts inside the workspace and asks for any other location.
That catches `curl -o /tmp/i.sh https://… && bash /tmp/i.sh` without tracking downloads. A script
downloaded into the workspace and run in a later call is the harness's and the sandbox's problem.

## Harness adapters

One binary, one subcommand per harness: `hellnah hook claude`, `codex`, `agy`, `opencode`, `pi`.
Each reads its payload into a `Request` (shell command or file operation, dialect if known, working
directory, workspace roots, environment) and writes back the native answer.

What each harness can deliver decides the adapter.
Each entry was probed live
([research/harness-contracts.md](../research/harness-contracts.md) has the probes):

| Harness | `always_deny` | `ask_user` | `allow` | Hook failure |
| --- | --- | --- | --- | --- |
| Claude Code | PreToolUse `deny` | PreToolUse `ask`; a deny headless | PreToolUse `allow`; loses to native ask and deny rules and protected paths | `onFailure: "block"` blocks, except on exit 0 with unparseable output |
| Codex | PreToolUse `deny`, for the first command text only | deny with "a human must run this" | none headless; PermissionRequest `allow` only approves a prompt already raised | fails open |
| agy | `deny` | `force_ask`; auto-denied headless | `auto_approve`; loses to explicit native rules | fails closed |
| OpenCode | `permission.evaluate` deny, or throw | `effect = "ask"`; rejected by `opencode run` | `effect = "allow"`; loses only to a configured deny | a throw blocks; a plugin that fails to load is skipped |
| pi | `{ block: true }` | `ctx.ui.confirm` with a timeout; `false` without a UI | return nothing | a throw blocks; a failed load stops pi |

- **Codex cannot enforce the policy.** Only deny holds, every hook failure lets the call run, and
  `write_stdin` bypasses hooks. execpolicy and the sandbox stay the enforcing layer there, and
  hellnah adds denies and reasons.
- **OpenCode needs two hooks.** `permission.evaluate`, the only hook that can allow or ask, sees the
  scanner's resources but not the command, cwd or shell. The plugin decides in
  `tool.execute.before`, which sees them, and answers in `permission.evaluate`, matched by call id.
- **agy's hook is registered globally,** because agy skips workspace hooks before the workspace is
  trusted.
- **pi's confirm always gets a timeout,** because in RPC mode `hasUI` is true with nobody behind the
  client, and an unanswered dialog never resolves.

### Failure behavior

- A policy that fails to load or check, and a panic, are answered as `always_deny` with the error
  and how to repair it. Neither can tell a hard deny from anything else, and an ask would put a
  force push in front of the user looking like any other prompt. chezmoi runs `hellnah test`
  before deploying a policy, so a broken policy is rare.
- A hook that cannot start or times out is configured to block where the harness supports it
  (Claude's `onFailure: "block"`). Where it does not, the native controls for that slice stay in
  place until the harness can block.
- Claude Code does not block on exit 0 with unparseable output, so the binary exits non-zero on
  every internal error and writes its answer in a single write, never partial JSON.

## Policy file

TOML in `~/.config/hellnah/`, where every `*.toml` file directly in the directory is part of one
policy, or in the one file `--policy` names. TOML costs no parser and gets editor support and error
locations; the selectors inside it are the only grammar, and they name facts, not spellings.
`policy/default.toml` is an example to copy and adapt.

Each file may define locations, rules and fixture entries, and every rule sees the locations of
all of them. A location defined in two files fails the load, naming both, and so does a directory
without a `*.toml` file. Rules have no order, so neither do the files. There is no include syntax,
and subdirectories are not read.

```toml
[locations]
secrets = ["~/.ssh/**", "~/.aws/**", "~/.gnupg/**", "**/.env", "**/.env.*"]
writable_roots = ["~/.cache/**", "/srv/cargo-targets/**"]

[[rule]]
decision = "always_deny"
run = "git push"
if_any = ["force", "unpinned_lease"]
reason = "Force pushes rewrite shared history."
match = ["git push -fu origin main", "git push -- origin +main", "timeout 5 git push --forc"]
not_match = ["git push origin main", "git push --follow-tags"]

[[rule]]
decision = "allow"
run = "gh api"
if_any = ["read_only"]
match = ["gh api repos/o/r/pulls"]
not_match = ["gh api -X POST repos/o/r/issues"]

[[rule]]
decision = "ask_user"
run = "gh api"
unless_any = ["read_only"]
reason = "gh api can write through any endpoint."
match = ["gh api -X POST repos/o/r/issues", "gh api repos/o/r --jq env"]

[[path]]
decision = "ask_user"
effect = ["write", "delete"]
outside = ["workspace", "tmp", "writable_roots"]
match = ["rm -rf ../x", "echo hi > ~/notes.txt", "find .. -delete", "env -C .. rm -rf x"]
not_match = ["rm -rf build", "find . -name '*.o' -delete"]

[[path]]
decision = "ask_user"
effect = ["read", "unknown"]
inside = "secrets"
match = ["cat $HOME/.ssh/id_ed25519", "scp ~/.ssh/id_ed25519 host:", "bash -c 'head .env'"]
not_match = ["ls ~/.ssh", "cat README.md"]
```

- **`run`** names a program and subcommand, or a list of them; the model skips global flags before
  the subcommand. For a program whose model reads no subcommands, the words after the name are
  read front to back, past the options the `[options]` table lists, so `run = "docker volume rm"`
  works without a docker model. An option the table does not list, `-`, `--` or an unreadable
  word stops the reading; the match is then `unknown` while the missing words still occur in order
  after it, and `no` when they cannot, so `codex --version` is no `codex exec`. `*` names every
  execution.
- **`if_option`** names options. For `git add`, `git stash push` and `save`, `git branch` and
  `grep`, the model reads them as the program does: `yes` when the program takes one of them as an
  option, however it is spelled, so `--patc` and the `p` in `-vp` give `--patch`, while
  `--no-patch` gives only itself and `--name=value` also asks for that value; `no` when it does
  not, as for `git add --end-of-options --patch`; and `unknown` when the model cannot read the
  argv. For any other program they are read as raw words up to `--`: `yes` when a word is one or
  `--long=value` for one, `unknown` when a bundle of short options holds a listed letter, a word
  abbreviates a listed long option, or a word is not literal, and `no` otherwise. For a program
  the `[options]` table lists, a listed option the reading met gives it and a value an option took
  never does; in the unread rest, a word that may give it, or a `--`, makes it `unknown`, since an
  option there that the table does not list may take that word as its value.
- **`[options]`** is optional and only makes matches more precise. Each entry names a command
  prefix and maps option spellings at that prefix to the words they take, `0` for a switch and
  `1` for an option with a value, which may also start with a dash; a long option of arity `1`
  may carry its value as `--file=x.yaml`. Only the exact spellings listed count, at exactly that
  prefix. A listing also says the option does not change which command runs, so only a program
  without a model can be listed; a model, such as git's or python's, reads its own options:

  ```toml
  [options]
  "docker compose" = { "-f" = 1, "--file" = 1 }
  codex = { "-m" = 1, "--model" = 1 }
  agentmux = { "--json" = 0 }
  ```
- **`unless_args`** names exact argument lists, each written as words separated by spaces, that
  excuse a call when they are all that follows the rule's `run` words, as
  `unless_args = ["--help"]` lets `agentmux start --help` through a rule on `agentmux start`.
  Any other word, an option before the `run` words included, leaves the rule to apply, and a word
  the walk cannot read leaves it unknown, since a raw `--help` elsewhere may be an option's value.
- **`if_any`** and **`unless_any`** name facts of that program's model. A name the model does not
  define fails the load.
- **`effect`** names effect kinds: `read`, `write`, `delete`, `execute`, `list`, and `unknown`,
  the effect of a program without a model.
- **`reason`** goes back to the agent, which is how the standing rules keep teaching it.
- **Examples** run against the whole policy in a fixed context: working directory and workspace
  `/w`, home `/h`, `PATH` set to `/usr/bin:/bin`, `CDPATH` unset, and an empty filesystem unless
  the policy declares a fixture. Each `match` example must get exactly the rule's
  decision *and* be decided by this rule; each `not_match` example must not be decided by it.
  An example may expect `unknown`: the rule matches it as unknown and never as `yes`, which leaves
  it to the harness.

### Corpus

The examples prove one rule; the corpus proves the whole policy. It is every `*.toml` file
directly in `corpus/` beside the policy, which users commit and grow with it, usually by having
their agent collect cases from their session transcripts. Each case is one hook call and the
decision the policy must give it, matched exactly, whichever rule supplies it:

```toml
[[scenario]]
cwd = "/home/me/dev/app"
workspace = "/home/me/dev/app"
home = "/home/me"
path = "/usr/bin:/bin"
fixture.paths = ["/home/me/dev/app/.env"]
cases = [
  { command = "cat .env", expect = "ask_user" },
  { command = "rm -rf ../etc", expect = "let_harness_decide", cwd = "/home/me/dev/app/src" },
  { write = "/scratch/agent/out.txt", expect = "let_harness_decide", tmpdir = "/scratch/agent" },
]
```

- **A scenario is what the hook is told, and nothing else.** A file holds one or more
  `[[scenario]]` tables, each with its fields and its `cases`. The fields are the hook's inputs:
  `cwd`, the call's working directory; `workspace`, the directory the session started in;
  `home`, `path`, `cdpath` and `tmpdir`, the values of `HOME`, `PATH`, `CDPATH` and `TMPDIR`;
  `exported`, the names of the other variables in the environment, whose values the hook never
  sees; and `fixture`, of the policy fixture's shape, the filesystem. They become a request
  through `Context::reported`, the same function the Claude Code adapter uses, so a case knows
  no more than the hook does. It gets the hook's decision when its fixture also holds the files
  that decision depends on, such as a symlink a path goes through.
- **There is no default.** A field left out is one the harness did not report: `HOME` and
  `PATH` are then unknown, `CDPATH` is unset, the workspace has no root, and `/tmp` is the only
  temporary directory. Without a fixture the filesystem holds only the working directory, the
  workspace, the temporary directories and home, as empty directories, so a scenario declares
  every file its cases name. `cwd` is required, from the scenario or the case.
- **Each file reads on its own.** A scenario's fields sit right above its cases, and no file
  refers to another.
- **A case** is one line: a `command`, run as the Claude Code `Bash` tool runs it, or a file-tool
  call, `read`, `write`, `search` or `list` with its path; an `expect`, which may be any of the
  four decisions; and any scenario field the case gives itself, which replaces the scenario's for
  that case, as a case taken from a session gives `cwd` once the agent changed directory.

A `corpus/` directory without a `*.toml` file fails the check, so a corpus that went missing does
not pass unnoticed. `policy/corpus/` is the example policy's corpus.

`hellnah test` runs the examples and the corpus, and names each failure's file, and line for a
case; chezmoi and CI run it before deploying.

## Testing

1. **Inline examples,** exact, as above.
2. **The corpus,** `policy/corpus/`, with the exact expected decision per case under the example
   policy, and every case left to the harness under a policy without rules.
   Regressions from longline's MIT golden cases are imported one by one where they test something
   ours does not.
3. **Property tests** with explicit preconditions: wrapping a command in a model whose child
   execution is the unchanged command (`timeout 5`, `nice`, `env A=1`) never weakens the decision;
   the same for `a && b`, `a; b` and `( a )`; quoting a literal word never changes it.
4. **Parser fuzzing against the real shells.** bash, zsh and dash are the reference parsers.
   A fuzzer generates and mutates inputs from the corpus and a shell grammar, and each input goes
   through our parser and through each shell's own parser in an ephemeral container:
   - acceptance must agree with `bash -n`, `zsh -n` and `dash -n`;
   - structure must agree with bash-oracle, a bash 5.3 fork that prints its parse tree instead of
     running the input, through a printer from brush's tree to bash-oracle's format.
   A disagreement that changes which commands or words the walk sees is a bug; one the walk turns
   into unknown is reviewed. The fuzzer runs in CI and continuously during development.
5. **Execution coverage:** each corpus line runs under real bash and zsh in an ephemeral container
   with real wrappers and shells, a fake home and workspace on disposable fixture files,
   and no network. Nothing from the corpus or the fuzzer is ever evaluated on the host.
   Real programs act on the fixtures wherever the effect is what the case checks, such as `rm`
   through a symlink. Network programs are fixture producers: `curl` prints an inert
   script or writes the expected file. Programs that would reach outside the sandbox, such as
   `git push`, are recorders of their argv. Every recorded execution and every observed filesystem
   change must be covered by what the engine predicted. Precision is checked separately, on the
   harmless cases.
6. **Latency:** cold process start with the deployed policy, including the expensive cases such as
   the rebase check, p99 under 5 ms.

## Phases

1. **Harness contracts.** Done: every harness probed live with inert commands
   ([research/harness-contracts.md](../research/harness-contracts.md)).
2. **Parser choice.** Done: brush-parser, fuzzed against bash-oracle
   ([research/parser.md](../research/parser.md)).
3. **Core engine and Claude Code.** The walk, the first command models, paths, the policy file with
   its example check, `hellnah test`, `hellnah hook claude`, the parser fuzzer and the execution-coverage
   harness.
   Done when: the corpus passes exactly, every failure class has cases, properties hold, the
   fuzzer has run without a structural disagreement, latency holds.
4. **Dotfiles migration, slice by slice.** Each slice (git, gh, docker, read-only tools, the CI wait,
   attribution, identity, rebase takes) moves into the policy with tests ported from the current
   hook or comments, runs in log-only mode beside the existing controls, and only then replaces
   them. Non-shell permissions in the OpenCode translation stay where they are.
5. **Other harnesses,** in the order they can enforce decisions: pi, agy, OpenCode, then Codex
   with denies only.
6. **Later, each designed when it is needed:** a risk scorer or local classifier for pi and
   OpenCode.

## Open questions

- How large is the prompt cost of unknown effects on unmodeled programs, and of making every
  program run after an exported or upper-case assignment opaque (`RUST_LOG=debug cargo test`,
  `X=1; cargo test`), in a real session?
  Phase 4's log-only runs measure it.
- Claude Code sources a snapshot of the user's interactive shell before each command, with its
  aliases, functions, options and `PATH`, and the hook payload does not say which one.
  The Claude adapter reads every snapshot and makes the names they define as functions or aliases
  opaque, reading Claude Code's own `find`, `grep`, `rg` and `pkill` wrappers as their programs
  (README, "Claude Code's shell snapshot").
  It misses a function no snapshot holds yet, zsh aliases that stay global, the snapshot's own
  `PATH` and its shell options, and the names it exports that the hook's environment lacks,
  which the walk then takes for plain shell variables; a payload field naming the snapshot
  would close those gaps.
- Does a Codex PermissionRequest `allow` skip the `auto_review` model? Does agy run a global hook
  before the workspace is trusted? Both are probed when their adapter is built.
