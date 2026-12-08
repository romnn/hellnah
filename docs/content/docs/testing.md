---
title: Testing a policy
description: Rule examples, the corpus of real calls that proves the whole policy, and how to build that corpus from your own sessions.
weight: 5
---

# Testing a policy

`hellnah test` runs two kinds of checks, and reports every call that comes out differently:

- every rule's `examples`, which prove one rule each, run against that rule alone;
- every example in the corpus, which proves the whole policy on real calls.

{{< command "hellnah test" >}}

On the [example policy](https://github.com/romnn/hellnah/tree/main/policy) it prints:

```text
the policy's examples and 270 corpus cases in 11 files hold
```

It exits with status 1 when a check fails, so it can guard a deployment or run in CI.

## The corpus

The corpus is every `*.toml` file directly in `corpus/` beside the policy. Each file holds one or
more scenarios. A scenario states what the hook is told about the call, then lists its examples, one
per line:

```toml {title="~/.config/hellnah/corpus/app.toml"}
[[scenario]]
cwd = "/home/me/dev/app"
workspace = "/home/me/dev/app"
home = "/home/me"
path = "/usr/bin:/bin"
fixture.paths = ["/home/me/dev/app/.env"]
examples = [
  { command = "git push --force origin main", expect = "deny" },
  { command = "cat .env", expect = "ask" },
  { command = "rm -rf target", expect = "harness", cwd = "/home/me/dev/app/crates/core" },
  { access = "read", path = "/home/me/.ssh/id_ed25519", expect = "ask" },
]
```

- **The scenario's fields** are the hook's inputs: `cwd`, the call's working directory; `workspace`,
  the directory the session started in; `home`, `path`, `cdpath` and `tmpdir`, the values of
  `HOME`, `PATH`, `CDPATH` and `TMPDIR`; `environment`, the values of `GH_REPO`, `GH_HOST`,
  `GH_PROMPT_DISABLED`, `SHELL` and `XDG_CONFIG_HOME`, such as
  `environment = { GH_PROMPT_DISABLED = "1" }`;
  `exported`, the names of other environment variables; and `fixture`, the files that exist
  (`paths`, `executables`, `links`, `devices`, `fifos`, `scripts`, executables with their first
  line such as `{ "/w/run" = "#!/bin/sh" }`, `files`, files with what they hold such as
  `{ "/w/msg" = "fix: typo\n" }`, and `hardlinks`, a declared file followed by its other names such
  as `[["/w/bin/tool", "/w/bin/tool-copy"]]`, and `case_insensitive = true`, for a filesystem
  that finds an entry under a name that differs in ASCII case, as APFS does by default) and the
  git `repositories`. Each
  repository is a `worktree` with its `git_dir` when it is not `<worktree>/.git`, its main
  `checkout` when it is not the worktree, and the `head`, `config` and `refs` git reports, such as
  `config = { "remote.origin.url" = "git@github.com:me/app.git" }`.
  A directory in no repository is in none.
- **Nothing is assumed.** A field left out is one the harness did not report: `HOME` and `PATH` are
  unknown, the workspace has no root, and the filesystem holds only the working directory, the
  workspace, `/tmp` and home. Nothing runs, so the paths need not exist on your machine.
- **An example** is a `command`, run as Claude Code's `Bash` tool runs it, or a file-tool call: an
  `access` of `read`, `write`, `delete`, `search` or `list` with its `path`. Its `expect` is
  `deny`, `ask`, `allow` or `harness`, matched exactly, whichever rule gives it. An example may give
  its own `cwd`, as above; the rest of the context belongs to its scenario.

A `corpus/` directory without a `*.toml` file fails the check, so a corpus that went missing does
not pass unnoticed.

## Build a corpus from your sessions

Writing down what should happen is easier than writing rules, and an agent can do most of it.
[Getting started]({{< ref "getting-started.md#2-write-your-rules" >}}) has a prompt that
collects the calls from your sessions and writes them as a corpus.

Then change the rules until `hellnah test` passes. [Log-only mode]({{< ref "log-only.md" >}})
finds more cases: every call where `hellnah` would have answered differently from your current rules
is one to add.

## Reading a failure

A failing example names its file and line, the call, what you expected, what the policy gave, and the
reasons of the rules that decided it:

```text
corpus/app.toml:13: "rm -rf ../..": expected allow, got deny (Deleting the root or home directory deletes everything under it. This changes files outside the workspace.)
1 failures in the policy's examples and 270 corpus cases in 11 files
```

A failing example names the file, the rule and the example instead:

```text
k8s.toml: rule "kubectl": "kubectl apply -f deploy.yaml": expected this rule not to match it, but it matched it as unknown
```

[Troubleshooting]({{< ref "troubleshooting.md" >}}) goes through the usual causes.
