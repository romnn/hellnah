---
title: Testing a policy
description: Rule examples, the corpus of real calls that proves the whole policy, and how to build that corpus from your own sessions.
weight: 5
---

# Testing a policy

`hellnah test` runs two kinds of checks, and reports every call that comes out differently:

- every rule's `examples`, which prove one rule each, run against that rule alone;
- every example in the corpus, which proves the whole policy on real calls.

For a policy with three corpus cases in two files:

```console
$ hellnah test
the policy's examples and 3 corpus cases in 2 files hold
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
  (`paths`, `executables`, `links`, `devices`, `fifos`, `files`, files with what they hold such as
  `{ "/w/msg" = "fix: typo\n" }`) and the git `repositories`. Each
  repository is a `worktree` with its `git_dir` when it is not `<worktree>/.git`, its main
  `checkout` when it is not the worktree, the `head`, `config` and `refs` git reports, such as
  `config = { "remote.origin.url" = "git@github.com:me/app.git" }`, and the object ids of its
  `commits` as a checkout names them, such as `commits = ["0123abc"]`. Its `committed` lists the
  files whose contents are the ones `HEAD` has, such as `committed = ["/w/.env"]`.
  A directory in no repository is in none.
- **Nothing is assumed.** A field left out is one the harness did not report: `HOME` and `PATH` are
  unknown, the workspace has no root, and the filesystem holds only the working directory, the
  workspace, `/tmp` and home. The commands never run, so the paths need not exist on your
  machine, but a rule's [checks]({{< ref "policy.md#checks" >}}) run on it, as they do for a
  real call.
- **An example** is a `command`, run as Claude Code's `Bash` tool runs it, or a tool call: a
  `tool`, with the `path` of the file a file tool names and its `access`, or a list of them, as an
  edit's `["read", "write"]`, or the `input` an MCP or web tool is asked, such as
  `input = { url = "https://docs.rs/serde" }`. An `access` of `read`,
  `write`, `delete`, `search` or `list` with its `path` alone is a call of the file tool that
  does it. Its `expect` is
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

A failing corpus case names its file and line, the call, what you expected, what the policy gave,
and the reasons of the rules that decided it. The `app.toml` above, against a policy that holds
only a rule on force pushes, prints:

```text
corpus/app.toml:9: "cat .env": expected ask, got harness (no rule allows `cat .env` `cat` may run a file outside `programs`)
corpus/app.toml:11: the read tool "/home/me/.ssh/id_ed25519": expected ask, got harness (no rule allows the `read` tool)
2 failures in the policy's examples and 4 corpus cases in 1 files
```

A rule's failing example names the file and the rule instead, and so does a branch of a rule that
no example reaches:

```text
policy.toml: rule at line 1 (git push): "git push --force origin main": expected ask, got deny ([git push] Force pushes rewrite history.)
policy.toml: rule at line 10 (git reset): no example surely reaches `then`
```

[Troubleshooting]({{< ref "troubleshooting.md" >}}) goes through the usual causes.
