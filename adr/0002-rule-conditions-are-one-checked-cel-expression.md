# 2. Rule conditions are one checked CEL expression over one call model

**Status:** accepted · **Date:** 2026-12-06

## Context

A rule's condition grew one field or fact per use case: `if_any`, `unless_any`, `if_option`,
`unless_args`, `inside` and `outside`, with proposals for `unless_option`, operand patterns,
repository conditions and typed keys still queued. Facts copied options, such as `delete_branch`
and `watch`, or encoded one user's rule, such as `kills_default_server`. Each new need added
policy syntax, and the syntax never stopped growing.

Names that only some programs provide made rules that silently never fire. A misspelled or
misplaced fact or option leaves a deny rule unable to match, and nothing says so.

Issues: #106 (the rule language), #89 (what an undecided rule does), #79, #111, #112, #118, #130,
#131 and #132 (the names and predicates it reads), and #105 (a proposed predicate).

## Decision

### A rule

A policy is a set of `[[rule]]` tables. Each rule has exactly one subject:

- `command`: program and subcommand words, a list of them, or `"*"`, which covers every program a
  shell command runs;
- `access`: `read`, `write`, `delete`, `execute`, `list` or `unknown` access to a path, by any
  command or tool;
- `tool`: a harness's tool by its name, the same in every harness, such as `edit` or
  `mcp:github/search` (#94). A tool rule's `when` reads the tool's input only through `check()`
  (#225);
- `call = "shell"`: a shell command as a whole, once for each shell that may run it, even where
  the walk cannot follow it, such as a `while` loop (#105). Its condition reads the command only
  through `check()`.

Then `when`, a condition that is absent for "always"; `then`; an optional `else`; `reason`; and
`examples`. The answers are `deny`, `ask` and `allow`, and an `access` rule answers only `deny`
or `ask`, since an allow takes evidence about the whole command; so does a `call` rule, since an
allow needs a rule for every program a command runs. `then` applies when `when` is
true, `else` when it is false.

An allow states what a call does, such as "every option is one of these", never "anything but
these bad forms", so an option nobody listed falls to `else`.

### The expression

`when` is one expression in a checked subset of [CEL](https://cel.dev):

- `&&`, `||`, `!` and parentheses;
- hellnah's predicates: `flag()`, `value()`, `env()` and `arg()` for a `command` rule, and
  `inside()` and `outside()` for an `access` rule's path. `flag()` and `arg()` take strings in
  quotes or `[let]` lists and mean "any of", `value()` takes one option in quotes and gives its
  value, `env()` one variable ([ADR 42](0042-a-rule-may-read-a-variable-the-call-gets.md)), and
  `inside()` and `outside()` take `[let]` lists and built-in locations; `by()`, for an `access`
  rule, the command the change comes from ([ADR 33](0033-an-access-rule-may-read-which-command-makes-the-change.md));
  and `check()` for any rule
  with a condition, which runs a program of the user's, given as its argv in strings or as the
  name of a `[checks]` entry, which holds the argv and an optional timeout and runs beside the
  file that declares it, and is true when it answers `yes`, false for `no` and unknown for
  `unknown` (#105). A check reads the call and the rule's subject as versioned JSON on stdin,
  and any other answer, exit status or a timeout fails the evaluation, which denies, outside
  CEL's logic, so `!` and `||` cannot read a failure as an answer. These eight are all the load
  accepts;
- typed names: those every call has, such as `flags`, `args`, `read_only` and `dynamic_code`, and
  names in a namespace of the program that provides them, such as `git.force`, `git.pushed`,
  `git.checkout` and the text a call publishes, such as `git.message`;
- strings in quotes, `true`, `false` and lists of strings in quotes;
- `in` against a list, `==` and `!=` between a name and a value of its type, `.all()` and
  `.exists()` over a list name, `startsWith`, `endsWith` and `matches` with a literal argument, and
  `matches_glob()` on a string, which takes globs in quotes or `[let]` lists as `arg()` does, those
  that start with `!` leaving out what they match (#453).

Arithmetic, ternaries, `has()`, indexing such as `args[0]` and string building fail the load.

`[let]` holds the named lists expressions use, such as `secrets` or `squash_merge_repos`. The
locations hellnah knows itself (`workspace`, `tmp`, `home`, `root`, and `programs` from the
settings) are built-in names, and built-in names are reserved. `writable`, the harness sandbox's
writable roots, is reserved too, and fails the load with a pointer to a `[let]` list until
hellnah reads a source for those roots.

### Checked when the policy loads

The load rejects, naming the file, the line and the fix:

- a name or predicate hellnah does not know, and a `[let]` name that clashes with a built-in one;
- a name the subject does not provide: every command a rule names must provide every name it
  uses, so `git.pushed` loads only for `git push` and `read_only` only for programs whose model
  reports it, while a `"*"` rule may use only names every call has. One list says which commands
  provide each name, and the load checks against it;
- a git command with words after its subcommand, which git's model never matches, so a rule tests
  them with `arg()`;
- a comparison with a value of the wrong type, and a pattern that does not compile. A repository
  name has a type of its own, so text that is no `owner/name` in lowercase fails beside one (#454);
- `inside()` or `outside()` under a `!`, in an `==` or `!=` that may negate it, such as `== false`,
  or in the `when` of a rule with an `else`, which negates it (#419). An effect touches several paths, the name as written,
  the file it leads to and what is below it, and each predicate holds when any of them matches,
  erring toward the rule. Their negations err away from it, so `!inside(workspace)` misses a link
  in the workspace that leads out, which `outside(workspace)` catches;
- a rule without an example that reaches `then`, or with `else` but no example that reaches it.
  The examples of a rule with a check run only in `hellnah test`, since the load would otherwise
  run the check on every call, against a machine that knows nothing of the examples' context.

So a misspelled or misplaced name never leaves a rule silently unable to fire. A retired name
fails with what replaces it: a name, where the rule's subject provides it, or else with the
commands that do, or a recipe that names the command it is for and what it misses.

The load checks that `flag()` and `value()` name something spelled like an option, not an option
the program has, so `flag("--sqaush")` loads on `gh pr merge` and is never given. An example
catches the typo only when its expected answer depends on that option alone:
`flag("--sqaush", "--delete-branch")` with an example that gives both options still reaches
`then`, through `--delete-branch`.

### Three outcomes

A value hellnah cannot work out is unknown, as is a check that answers `unknown`, and `&&` and
`||` absorb it on either side as CEL specifies, so `false && unknown` is false. The load checks
make sure only these unknowns reach this point, never a typo.

An undecided rule asks if the call surely runs its subject, a `command` other than `"*"` or a
`tool`, only its `when` is unknown, and a branch it may take is `ask` or `deny` (#89): the program
or tool the rule is about runs, and hellnah cannot tell which way the rule goes, so a person
decides. A rule whose subject the call may not run, such as `git push` for `git "$subcommand"`,
gives no answer, though a check its condition runs still denies when it fails, as every failure
does. Every other undecided rule gives no answer: a `"*"` or `access`
rule asking from unknown would prompt for every `cat "$f"`, and 42% of logged calls had an
unknown path.

### Combining rules

The strongest answer wins: deny over ask over allow, and an allow needs every execution of the
call allowed. When no rule answers, the harness decides. There is no default rule, no order and no
priority.

### What goes

`run`, `decision`, `if_any`, `unless_any`, `if_option`, `unless_args`, `effect`, the `inside` and
`outside` fields, `[[path]]`, `match`, `not_match`, `[locations]`, `[repositories]`, and
`let_harness_decide` as a rule answer. Each fails the load with a message naming its replacement.
There is no compatibility layer. Examples, in rules and corpus files alike, take one shape:
`{ command | tool + (access + path)? | access + path, expect, cwd? }`, where `access` is what a
file tool does: `read`, `write`, `search`, `list` or `delete`, or for a `tool`, a list of them. An example with an `access` and no
`tool` names the file tool that does it.

## Consequences

- A new need becomes data in the call model, a typed name or a predicate, never new policy syntax.
  One list says which commands provide each name, and a load error names those the rule's
  command provides.
- Facts that repeat an option or hard-code one rule are retired (#131).
- Every policy has to be rewritten once, including `policy/default.toml`, the corpus and the
  user's own; the load says what replaces each old field.
- The `cel` crate parses and evaluates but has no type checker, so hellnah walks the parsed
  expression itself to check names, providers, types and patterns. Patterns compile once, at
  load, rather than on every call as the crate's `matches` would.
- Unknown travels as a CEL error, since the crate has no unknown value. The checks keep any other
  error from reaching evaluation.
- A check spends the hook's time and runs code of the user's on every call that reaches it, so
  the checks of one call share a fixed budget, which a named check's `timeout` may only
  shorten. hellnah answers every other predicate first; a check is then needed when, for some
  yes or no of the other unanswered checks, its own yes and no give different results, an
  unsettled result counting as one. The first needed check in source order runs, and with none
  needed the condition is unknown. Working this out tries every answer of the other checks, so
  a condition holds at most eight.
- Rules about one program ask more often than today's rules, which leave every undecided call to
  the harness; rules about every call never do.

#174 renamed `repo.checkout`, `repo.rebasing` and `repo.name` into the git and gh namespaces, and
made each name load only on the commands that provide it.

## References

- #106, the rule language, and #89, undecided rules
- #99, the decision records this one opens
- <https://cel.dev>, <https://crates.io/crates/cel>
