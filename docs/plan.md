# Plan: the hellnah engine

Status: the design as built. The decisions it rests on are recorded in
[../adr/](../adr/README.md), and this plan points to each rather than restating it. The research
behind it is in [../research/](../research/README.md).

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

One policy file, one Rust binary, every harness. Each shell command or file-tool call gets one of
four answers: deny, ask, allow, or none, which leaves it to the harness's own rules, classifier and
sandbox ([ADR 3](../adr/0003-three-answers-and-no-rule-leaves-the-harness.md)). An ask means a
person ([ADR 5](../adr/0005-ask-means-a-person.md)), and every call is a fresh run of the binary
([ADR 8](../adr/0008-one-binary-a-fresh-run-per-call.md)), under the MIT license with no GPL code
([ADR 12](../adr/0012-mit-with-no-gpl-code.md)).

## Non-goals

- **Containing what runs,** which belongs to the harness sandbox and the OS
  ([ADR 20](../adr/0020-hellnah-decides-the-command-as-written.md)).
- **Protecting hellnah's own files against a determined agent.** A policy can deny writes to the
  policy and hook registrations as defense in depth; real protection is file permissions or the
  sandbox.
- **Project-level policy files** ([ADR 11](../adr/0011-no-project-policy-files.md)).
- **A daemon** ([ADR 8](../adr/0008-one-binary-a-fresh-run-per-call.md)).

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

How a rule's condition decides, an unknown value included, is
[ADR 2](../adr/0002-rule-conditions-are-one-checked-cel-expression.md); how the answers of all
rules combine is [ADR 4](../adr/0004-decisions-combine-by-strength.md); and that models hold
knowledge while the policy holds every decision is
[ADR 6](../adr/0006-the-engine-holds-knowledge-the-policy-holds-decisions.md).

An exception is written as one rule's `else`, as in `command = "gh api"` with `when = "read_only"`,
`then = "allow"` and `else = "ask"`.

### The walk

The parser is brush-parser, checked against bash itself
([ADR 1](../adr/0001-brush-parser-checked-against-bash.md)). It parses one complete command at a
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
  later program runs with, which makes that program's run opaque, unless the policy lists the
  variable in `plain_variables`. Any name with an upper-case
  letter may be one the shell reads, as are zsh's `path`, `functions` and their kin; the walk
  follows `PATH`, `HOME`, `CDPATH` and `IFS` itself. Any other assignment stays in the shell, so
  `x=build; rm -rf "$x"` is `rm -rf build`.
- **Variables for one program:** `VAR=x prog …` sets `VAR` for `prog` alone, so its run stays
  visible: a fact its argv proves still holds, every other fact of its model is unknown, each
  value gets the unknown effect a program without a model has on its operands, and no allow holds,
  since the variable may change which code runs, unless the policy lists it in `plain_variables`. `CARGO_TARGET_DIR=/x git push -f` is still a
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

Deny and ask take any reading, and allow needs every reading
([ADR 10](../adr/0010-shell-readings-combine-for-safety.md)).

The zsh reading differs where zsh expands differently on text bash also parses: `=cmd` at command
position, `~name` named directories, no word splitting of unquoted `$VAR`, and `noglob`. Any of these
in a position that matters is unknown under zsh rather than guessed. zsh-only syntax that the bash
parser rejects is opaque.

### Command models

A command model says what one program does with its argv, and is the only place spelling lives.
What git reports of a repository, the refs a push requests, the repository a call names and
whether a call only reads follow ADRs
[16](../adr/0016-repository-state-from-read-only-git.md),
[17](../adr/0017-a-push-is-the-refs-it-requests.md),
[18](../adr/0018-a-repository-is-the-github-name-a-call-requests.md) and
[19](../adr/0019-read-only-comes-from-a-complete-account.md).
Models are compiled into the binary, not configured. Each model turns an argv and its context into:

- **facts:** named, typed meanings in the program's namespace, such as `git.force` for `git push`
  (from `-f`, `--force`, bundled `-fu`, or a `+refspec` operand, including after `--`), and
  `git.pinned_lease`, whether it forces only through leases that pin what the remote ref must be;
  or `read_only`, which every call has, proven for `gh api` by the same checks as the current
  Python hook. git also reads `git.hard` for `reset`,
  `git.discards_changes` for `checkout`, `restore`, `switch` and `checkout-index`,
  `git.changes_branches` (`branch -d`, `-m`, `-u` and kin) and `git.clean_deletes`, and lists
  `git.config` and `git.env`, the config keys and variables a call sets; kubectl reads
  `kubectl.reads_secrets`, for `get` of secrets in an output that shows their data. A rule reads
  an option itself with `flag()`, so no fact repeats one (#131);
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
ask about it with `command = "*"`.

Most models are a table: flags with aliases, which take values, the argument convention (GNU, git,
pflag) and which operands are paths with which effect. A model that needs more, such as `gh api`'s
read-only proof, `find`'s action list or `sed`'s script, is plain Rust next to its table. An argv a
model cannot read gets the fallback's effects, which reach the tree below each path where the
program can walk one, as `grep` and `rg` can.

A program without a model has no facts of its own, and `read_only` is unknown for it
([ADR 19](../adr/0019-read-only-comes-from-a-complete-account.md)). Each of its operands is a possible path, resolved like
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

A path is resolved the way the operation will resolve it
([ADR 7](../adr/0007-effects-land-on-resolved-paths.md)):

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
and render both the policy and the harness settings from it with your own tooling, as a dotfiles
template does; hellnah itself exports nothing
([ADR 9](../adr/0009-the-policy-holds-every-rule.md)).
hellnah does not read the harness settings itself: each harness merges them from several files
of its own format, such as Claude Code's managed, user, project and local settings, and a second
reader of them would drift from the harness's own.
A call's working directory resolves relative paths, and is a root only where the harness reports
nothing else, as Codex and pi do.
The harnesses report different roots: agy its `workspacePaths`, Codex and pi the call's `cwd`, and
Claude Code its `CLAUDE_PROJECT_DIR` but not `--add-dir` directories, which therefore
count as outside the workspace there.

### File tools

A file-tool call becomes an execution with path effects and goes through the same path rules: `Read`
reads, `Edit` and `Write` write, `apply_patch` writes and deletes every path it names, both sides of
a move included.

### Running scripts

Executing a file is an *execute* effect on its path, which the `execute` rules judge. The example
policy asks before running a file from anywhere but the workspace, the temporary directories and
the writable roots, where the agent may write anyway, and `programs`, which the user trusts. A
download piped into a shell is `dynamic_code`. Where a file came from, such as a download in an
earlier call, hellnah does not track ([ADR 20](../adr/0020-hellnah-decides-the-command-as-written.md)).

## Harness adapters

One binary, one subcommand per harness: `hellnah hook claude`, `codex`, `agy`, `opencode`, `pi`,
each registered with a command that never changes
([ADR 15](../adr/0015-the-hook-command-never-changes.md)).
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
| OpenCode | `permission.evaluate` deny, or throw | `effect = "ask"`, for file tools only; rejected by `opencode run` | `effect = "allow"`; loses only to a configured deny | a throw blocks; a plugin that fails to load is skipped |
| pi | `{ block: true }` | `ctx.ui.confirm` with a timeout; `false` without a UI | return nothing | a throw blocks; a failed load stops pi |

- **A harness keeps no command rules of its own,** allows included: the policy holds every rule
  ([ADR 9](../adr/0009-the-policy-holds-every-rule.md), #93), and the harness contributes its
  judge, its sandbox and the hook registration.
- **Codex cannot enforce the policy.** Only deny holds, a hook that cannot run or times out lets the
  call run, and `write_stdin` bypasses hooks. Codex's sandbox and review model are its judge, and hellnah adds
  denies and reasons.
- **OpenCode needs two hooks.** `permission.evaluate`, the only hook that can allow or ask, sees the
  scanner's resources but not the command, cwd or shell. The plugin decides in
  `tool.execute.before`, which sees them, and answers in `permission.evaluate`, matched by call id.
  It asks only for a direct call of a file tool, since a shell command may get no check
  ([OpenCode](content/docs/decisions/opencode.md)).
- **agy's hook is registered globally,** because agy skips workspace hooks before the workspace is
  trusted.
- **pi's confirm always gets a timeout,** because in RPC mode `hasUI` is true with nobody behind the
  client, and an unanswered dialog never resolves.

### Failure behavior

Every failure hellnah can reach is a deny, apart from the exceptions
[ADR 14](../adr/0014-every-failure-is-a-deny.md) lists for log-only mode and the log. A
binary that cannot run, or a hook timeout, is the harness's to handle: Claude Code blocks the call
when the hook is registered with `onFailure: "block"`, and Codex lets it run.

## Policy file

[Writing a policy](content/docs/policy.md) describes the policy file, and
[Testing a policy](content/docs/testing.md) its examples and corpus. The policy holds every rule
([ADR 9](../adr/0009-the-policy-holds-every-rule.md)), rule conditions are checked CEL
([ADR 2](../adr/0002-rule-conditions-are-one-checked-cel-expression.md)), no policy comes from a
project for the user's hook ([ADR 11](../adr/0011-no-project-policy-files.md)), and `hellnah test` runs the same
checks as every load ([ADR 13](../adr/0013-hellnah-test-validates-a-policy.md)).

## Testing

1. **Inline examples,** exact, as above.
2. **The corpus,** `policy/corpus/`, with the exact expected decision per case under the example
   policy, and every case left to the harness under a policy without rules.
   Regressions from longline's MIT golden cases are imported one by one where they test something
   ours does not.
3. **Property tests** with explicit preconditions: wrapping a command in a model whose child
   execution is the unchanged command (`timeout 5`, `nice`, `env A=1`) never weakens the decision;
   the same for `a && b`, `a; b` and `( a )`; quoting a literal word never changes it.
4. **Parser fuzzing against the real shells,** as
   [ADR 1](../adr/0001-brush-parser-checked-against-bash.md) decides.
5. **Execution coverage:** each corpus line runs under real bash and zsh in an ephemeral container
   with real wrappers and shells, a fake home and workspace on disposable fixture files,
   and no network. Nothing from the corpus or the fuzzer is ever evaluated on the host.
   Real programs act on the fixtures wherever the effect is what the case checks, such as `rm`
   through a symlink. Network programs are fixture producers: `curl` prints an inert
   script or writes the expected file. Programs that would reach outside the sandbox, such as
   `git push`, are recorders of their argv. Every recorded execution, and every change to a path the
   command names, must be covered by what the engine predicted. Precision is checked separately, on the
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
5. **Other harnesses.** Done: Codex, agy, OpenCode and pi answer with the same policy (#71).
6. **Later, each designed when it is needed:** a risk scorer or local classifier for pi and
   OpenCode (#98).

## Open questions

- How large is the prompt cost of unknown effects on unmodeled programs in a real session?
  Phase 4's log-only runs measure it. An assignment such as `RUST_LOG=debug cargo test` no longer
  costs an answer when the policy lists the variable in `plain_variables` (#91).
- Claude Code sources a snapshot of the user's interactive shell before each command, with its
  aliases, functions, options and `PATH`, and the hook payload does not say which one.
  The Claude adapter reads every snapshot and makes the names they define as functions or aliases
  opaque, reading Claude Code's own `find`, `grep`, `rg` and `pkill` wrappers as their programs
  ([Claude Code](content/docs/decisions/claude-code.md), "Claude Code's shell snapshot").
  It misses a function no snapshot holds yet, zsh aliases that stay global, the snapshot's own
  `PATH` and its shell options, and the names it exports that the hook's environment lacks,
  which the walk then takes for plain shell variables; a payload field naming the snapshot
  would close those gaps.
- Does a Codex PermissionRequest `allow` skip the `auto_review` model? Does agy run a global hook
  before the workspace is trusted? Both are probed when their adapter is built.
