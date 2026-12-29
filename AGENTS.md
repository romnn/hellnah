# Agent guidelines

`CLAUDE.md` is a symlink to this file, so Claude Code and Codex read the same instructions.

## What counts as a defect

hellnah decides a command as written: from its text, what the harness reports about the shell, and
the filesystem as it is when the call is decided, the snapshot. It guards a fallible agent against
the commands it writes. It does not contain what runs: the sandbox does.
[ADR 20](adr/0020-hellnah-decides-the-command-as-written.md) holds the clauses in full, and wins
where this summary differs.

hellnah answers for:

- **G1 Reading.** Which programs start, in which order, with which words, variables and
  directory, in every shell that may run the command. What it cannot read is opaque and never
  allowed.
- **G2 Programs.** An allow needs a rule for every program, each a builtin or the file in
  `programs` the shell finds in the snapshot.
- **G3 Paths.** A path the command names resolves as the kernel resolves it: working directory,
  `~`, symlinks, `..` and globs.
- **G4 Named changes.** What a step's words write, delete, move or link is changed, under its
  resolved name, for the steps written after it, but for what a removal or a `mkdir` that
  succeeded leaves (ADR 26) and the file an edit in place leaves (ADR 36).
- **G5 Made code.** Text the command makes and then runs is `dynamic_code`, but for the
  environment edits a model shows `eval` runs (ADR 28).
- **G6 Models.** What a model says of a call is what the documented program does with those
  words, and unknown where the words do not settle it.
- **G7 Repository state.** git's own answer in the snapshot, unknown after a named change to a
  place git reads it from (ADR 30) or a git or gh call not shown to only read, but for what
  `git add`, `git commit` (ADR 21) and git calls on files (ADR 43) keep, the repository a clone gives its checkout (ADR 22), the
  remotes an init or a clone gives it (ADR 23), and the repository and remotes kept across calls
  that change no remote (ADR 24).
- **G8 Rules.** Answers combine as documented, an unknown never allows, and a failure denies.

hellnah does not answer for:

- **X1 Unnamed effects.** Anything a program does that its words do not name, whether a rule
  allows it or not: files, helpers, hooks, interpreters, plugins, the network, and what it leaves
  for the steps after it.
- **X2 Aliasing.** Two names for one file other than a symlink: hard links, case folding, Unicode
  normalization, mounts.
- **X3 Time and order.** A race between decision and run, another process, and the order in
  which steps that run at once see each other's changes.
- **X4 Privilege.** Setuid and privileged helpers, capabilities, ACLs, namespaces, other users.
- **X5 Other calls.** What an earlier call left behind is the snapshot.
- **X6 The user's setup.** The policy, `programs`, `plain_variables`, the user's configuration
  and the harness's report are taken as given.
- **X7 Commands agents do not write.**

### Sorting a finding

A finding, a reviewer's or your own, has three parts, or it is rejected:

1. the clause it breaks, one of G1 to G8;
2. a command in full that an agent plausibly writes, with the rule and the files it needs;
3. the answer hellnah gives, and the answer the clause requires.

An agent plausibly writes a command when the corpus, a rule's examples or a decision log holds it
or one that differs only in names and values, or when it does an ordinary task that the finding
names and every step serves. A command with a step that is only there to make hellnah misread
another is not one. Whoever runs the review decides this, once.

| The finding | What happens |
| --- | --- |
| Has all three parts and needs none of X1 to X7 | **A defect.** It blocks the change that causes it and is fixed with a test. One that `main` already has becomes a `bug` issue. |
| Names no G clause, or needs any of X1 to X6 | **Out of scope.** Rejected with the clause, as in "rejected, X2". No fix, no test, no issue, and never reported as a blocker. |
| Breaks a G clause, but only on a command agents do not write (X7) | **A known limitation.** It never blocks. Note it in the pull request in one line. Where it lets a call through, the author may make the construct opaque or unknown, if that is a local change that adds no field, variant, flag or parameter. |

A wrong answer is one that lets a call through, an allow the rules do not support or a deny or
ask a rule should have given, or one that holds back a command agents write. Both are defects
under the first row. A rejected finding is not reopened unless the reviewer supplies the part
that was missing.

### Writing code

- **Make what you cannot establish unknown; do not model it.** Marking a construct opaque, or its
  fact unknown, is one line and always sound. Model a construct only when real commands reach it,
  as the log-only mode or the corpus shows.
- **Code that serves an X clause is a defect.** A change that adds a field, a state kind, a trait
  method or a fixture key to model something in X1 to X7 is over-engineering, and blocks like a
  wrong answer does.

### Briefing a reviewer

Apply this bar to your own work, and paste the paragraph below into every review brief,
adversarial reviews included. The table above holds even when a brief leaves it out.

> **Scope and bar (ADR 20, `adr/0020-hellnah-decides-the-command-as-written.md`).** hellnah
> decides a command as written, from its text, the harness's report and the filesystem when the
> call is decided. It does not contain what runs. Report a finding only with all three of: the
> guarantee it breaks, as a clause G1 to G8 of ADR 20; a command in full that an agent plausibly
> writes for an ordinary task, with the rule and the files it needs; and the answer hellnah gives
> against the one the clause requires. A finding that names no clause, or that depends on
> anything ADR 20 excludes, is rejected without a fix and must not be reported as a blocker: a
> program doing more than its words name, whether a rule allows it or not (X1); two names for one
> file other than a symlink, such as a hard link, case folding or a mount (X2); a race between
> decision and run, another process, or the order of steps that run at once (X3); privileged
> helpers and kernel features (X4); what an earlier call left behind (X5); the user's own policy,
> `programs` and configuration (X6); and a construct agents do not write, or a command built only
> to be misread (X7). List such observations, if at all, under "Out of scope", one line each with
> its clause. Code that models any of X1 to X7 is itself a finding: over-engineering blocks.

## Documentation site

- `task docs` previews the documentation site in `docs/` (Hugo with the recto theme), and
  `task docs:build` builds it as the pages workflow does.

## Decision records

`adr/` holds the project's lasting decisions ([index](adr/README.md)). Read the ones that govern an
area before you change it. A change that alters a recorded decision adds a new ADR that supersedes
the old one, and sets the old one's status to `superseded by [ADR N](…)`.

## Changelog

A pull request with a change users notice adds one bullet at the top of `## Unreleased` in
`CHANGELOG.md`: a bold one-line statement of what users notice, then at most one short sentence
naming the key, command or flag. Lead a breaking change with `**Breaking:**`. CI, tooling, tests,
refactors and dependency bumps get no entry.

## Versioning

A patch release keeps what users rely on:

- the policy format: its files, rule keys, `[settings]`, `[let]`, `[fixture]` and the names a
  `when` condition reads;
- the command line: `hellnah`'s commands `test`, `explain`, `reference`, `replay` and
  `hook <harness>`, and their flags;
- each harness's hook protocol, the answer `hellnah` prints for it;
- the contract of the `integrations/*.ts` shims.

`hellnah-engine` serves the `hellnah` binary: its Rust API is an internal layer and may change in
any release.
