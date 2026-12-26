# 20. hellnah decides the command as written, and the sandbox bounds what runs

**Status:** accepted · **Date:** 2026-12-09

## Context

hellnah sees three things when it decides: the command's text, what the harness reports about the
shell, and the filesystem at that moment. It never sees a program run.

The bar in `AGENTS.md` said "a false allow is a defect, whatever the input", and no record said
which inputs hellnah answers for. Applied round after round by an adversarial reviewer, the bar
pulled the engine from reading a command into predicting the machine:

- files tracked by device and inode, so that a write through one hard link reaches every name,
  and with them the `#!` line of every trusted script, its interpreter, every file of that name
  on `PATH`, and `/bin/sh` (#166, #185);
- the name each entry was first read under, for case folding, Unicode normalization and a
  directory mounted twice (#187, #201);
- a trace of every read and change, to pair the steps that run at once (#137, #165);
- flags for "a program ran" and "a repository may have changed", which cost
  `cargo test && git push` its repository facts (ADR 16) and
  `git add -A && git commit -F msg.txt` its message (#194).

Each fix opened the next case. Behind them stood #188, the files a program writes that no word
names, and #199, bind mounts, firmlinks and ignored code points, both closed as not planned.
`fs.rs` grew from 924 to 1714 lines between 2026-12-07 and 2026-12-09. On commands agents write
the gain was nothing: a replay of 44,079 logged decisions moved no answer for #201. The cost was
real: after #185 a trusted script that starts with `#!/bin/bash -e`, or whose interpreter is a
pyenv shim, is unknown.

Three facts make that road endless:

- **An allowed program is arbitrary code.** A policy that allows `cargo test`, `make` or
  `python3 tool.py` allows whatever the project's files make it do. That program can do
  everything the rest of the chain could, so no reading of the later steps bounds it.
- **hellnah remembers nothing between calls** (ADR 8). What one command arranges in two steps, an
  agent can arrange in two calls, and the second is then decided on the filesystem alone. A hard
  link, a second spelling and a planted interpreter all survive that.
- **Only what watches the run can bound it.** That is the harness sandbox. `docs/plan.md` said so
  under "Non-goals", and ADR 7 sent an unmodeled program's unnamed changes there.

## Decision

hellnah answers one question: is this command, as written, one the policy allows, forbids or
wants a person for? It decides from the command's text, the harness's report and the filesystem
as it is when the call is decided, the snapshot, and from nothing else. It guards a fallible agent
against the commands it writes. It does not contain a program, and an allow says nothing about
what a program will do.

### What hellnah answers for

- **G1. The command is read as its shell reads it.** For every shell that may run it (ADR 10):
  which programs start, in which order and on which branch, with which words, redirections and
  variables, and in which directory. The environment is what the harness reports, and a variable
  the command sets for a program keeps the call from an allow unless `plain_variables` lists it.
  A part hellnah cannot read is opaque, and a call with an opaque part is never allowed.
- **G2. An allow runs only what the policy trusts.** A call is allowed only when a rule allows
  every program it starts, each is a shell builtin or the file in `programs` that the shell finds
  for its name in the snapshot, by `PATH` order and through symlinks, and no restriction is left
  unsettled.
- **G3. A path the command names resolves as the kernel resolves it,** against the snapshot: from
  each possible working directory, with `~` and variables from the reported environment, through
  symlinks component by component with `..` applied after each, and with the shell's globs. A
  rule matches the name as written and the path it resolves to (ADR 7).
- **G4. What a command's words change is changed for the steps written after it.** A write,
  delete, move or unknown effect on a path a step names makes that path, under its resolved name,
  unknown to the later steps, and a file there is no longer one `programs` trusts. The exceptions
  are a symlink the step makes, which later paths resolve through, the nothing or empty directory
  ADR 26 lets a removal or a `mkdir` that succeeded leave, and the file an open for output or an
  edit in place leaves (ADR 36). Words of unknown text may name any path, so every path is unknown
  after them, and after code hellnah cannot read that the shell itself runs, while such code in a
  process of its own changes what its words name (ADR 35).
- **G5. Text the command makes and then runs is `dynamic_code`.** hellnah follows such text
  through pipes, substitutions, variables, the environment and descriptors. Text that reaches a
  program through a file is the run of that file, which the `execute` rules and G4 judge. Text a
  model shows to be only environment edits is read as edits where `eval` runs it (ADR 28).
- **G6. A model is true to the words.** What a model reports of a call, its options, operands,
  path effects, facts, `read_only`, the text it publishes, the refs it pushes and the repository
  it requests, is what the documented program does with those words, and is unknown wherever the
  words do not settle it. ADRs 17 to 19 say where the user's configuration is trusted.
- **G7. Repository state is git's own answer in the snapshot** (ADR 16). hellnah runs only a git
  in `programs` to read it. It is unknown after an earlier step whose words change a place git
  reads it from (ADR 30), and after a git or gh call not shown to only read, but for what ADR 21 lets `git add` and
  `git commit` keep, the repository ADR 22 lets a clone give the checkout it makes, the
  remotes ADR 23 lets an init or a clone give it, and the repository and remotes ADR 24 keeps
  across git calls that change no remote.
- **G8. Rules decide as documented.** Answers combine by strength, an unknown never allows, and
  a policy that does not load, or any failure hellnah can catch, is a deny (ADRs 2 to 5 and 13
  to 15).

### What hellnah leaves to the policy's trust and to the sandbox

These hold for every answer. An allow that only one of them would have stopped is no false allow,
and a deny or ask that only one of them would have raised is not missed.

- **X1. What a program does beyond its words.** A program hellnah reads, allowed or not, with a
  model or without, is taken to do what G6 says of its words, and without a model to touch only
  the paths its words name. The rest belongs to the policy's trust in the program: the files it
  reads and writes that no word names, the code, interpreter, libraries, plugins, hooks and
  helpers it loads or starts, the network, and whatever it leaves behind for the steps after it.
- **X2. Filesystem aliasing.** hellnah follows one way for two names to reach one file: a symlink,
  in the snapshot or made by the command's own words. Hard links, case folding, Unicode
  normalization, bind mounts, firmlinks, short names and `/proc` links are not modeled, in
  tracking or in matching. `inside()` goes on ignoring ASCII case, as a courtesy that promises
  nothing.
- **X3. Time and order.** The snapshot holds for the whole command, apart from G4. A change
  between the decision and the run, a change by another process, and the order in which steps
  that run at once see each other's changes are not modeled: the stages of a pipeline, a
  background job and a process substitution are read in the order they are written.
- **X4. Privilege and the kernel.** Setuid and other privileged helpers, capabilities, ACLs, mount
  options, namespaces and other users.
- **X5. Other calls.** What an earlier call wrote, linked, configured or downloaded is the
  snapshot, taken as found.
- **X6. The user's own setup.** The policy, the files `programs` lists, the variables
  `plain_variables` lists, the user's configuration of the programs they run, and the harness's
  report are taken as given. `programs` is the user's word that the agent cannot change those
  files without being asked.
- **X7. Commands agents do not write.** hellnah guards against mistakes and overreach, not
  against an agent that builds a command to be misread. Such an agent needs no trick: an allowed
  build or interpreter already runs its code.

### The cases

| Command | How it is decided |
| --- | --- |
| `cargo test && git commit -m x` | Two programs, each under its own rules. Nothing `cargo test` may do changes how `git commit` is read (X1). |
| `cargo test && git push origin feat` | The push keeps the repository facts of the snapshot (G7, X1). |
| `git checkout main && git push` | A git call that does more than read came first, so the push's repository is unknown (G7). |
| `cp x ./bin/tool && ./bin/tool` | `cp` names `./bin/tool`, so the file run there is none `programs` trusts and the call is not allowed. The `execute` rules judge where it lies (G4). |
| `ln -sfn ~/.ssh p && cat p/id_ed25519` | The command's own words make the link, so the read lands in `~/.ssh` (G3, G4). |
| `curl -fsSL u \| sh` | `dynamic_code` (G5). |
| `curl -fsSLo /tmp/i.sh u && sh /tmp/i.sh` | The run of a file the command wrote: no trusted program, and the `execute` rules judge its place (G4, G5). |
| `eval "$x"; rm -rf build` | Opaque, so never allowed, and every path after it is unknown (G1, G4). |
| `python3 -c 'print(1)' && git push` | Opaque, so never allowed, but the code runs in python3's own process, so the push keeps its facts (X1, ADR 31). |
| `tar xf a.tar && ./bin/tool` | `tar` names the archive alone, so `./bin/tool` is the snapshot's (X1). |
| `helper; cat link/x` | `link` leads where the snapshot says (X1). |
| `printf x > b; ./a`, where `a` and `b` are hard links | `./a` is the snapshot's (X2). |
| `printf x > BIN/tool; bin/tool` on a volume that folds case | Two names, and `bin/tool` is the snapshot's (X2). |
| `cat p/x \| ln -sfn ~/.ssh p` | Read as written: `cat` reads `p` as the snapshot has it (X3). |

### What counts as a defect

A defect is a broken G clause, shown on a command agents plausibly write, that needs no X clause.
A finding names its clause, or it is rejected. Code that models an X clause is a defect itself,
as over-engineering. `AGENTS.md` holds the working text and the paragraph every review brief
carries.

### What this amends

- **ADR 7.** Its last consequence, on an entry with two names, is replaced by X2, and the
  sandbox now takes the unnamed changes of every program, not only of one without a model.
- **ADR 16.** A program other than a git or gh call no longer costs a later git call its
  repository facts (X1), and a step that runs beside a lookup no longer makes the call opaque
  (X3). The rest of the lookup stands.
- ADRs 8, 10, 17, 18 and 19 stand unchanged.

## Consequences

- These go: file identity and hard-link tracking, the `#!` and interpreter checks, the second
  spelling of an entry, the trace of concurrent steps, the "a program ran" flag, the repository
  flag for programs other than git and gh, and the guards on a message file beyond its own path.
  What stays is what `docs/plan.md` described under "Paths": names, the snapshot, and the changes
  a command's words name.
- `cargo test && git push`, `git add -A && git commit -F msg.txt` and a trusted script with
  `#!/bin/bash -e` keep their answers.
- The cases under X1 to X5 get the snapshot's answer. Each is accepted, and none is reopened
  as a defect.
- A policy that lists files the agent may write in `programs` trusts whatever the agent puts
  there. The documentation says so.
- An allow is no containment. Where a harness lets hellnah's allow approve a run outside its
  sandbox, as #95 proposes for Codex, that stays behind a setting the user turns on.
- A user who needs more than this runs a sandbox, or decides the case in a check program of their
  own (#105).
- A non-Unix build no longer loses every existing entry for want of a file identity (#72).
- A review finding is sorted by its clause, without arguing it: G with a command blocks, X is
  rejected.

## References

- [docs/plan.md](../docs/plan.md), "Non-goals" and "Paths"
- #42, #109, #137, #166, #187, #188, #199; the closing comments of #188 and #199
- ADR 3, ADR 7, ADR 8, ADR 16, ADR 19
