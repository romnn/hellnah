---
title: Testing a policy
description: Rule examples, the corpus of real calls that proves the whole policy, and how to build that corpus from your own sessions.
weight: 5
---

# Testing a policy

`hellnah test` runs two kinds of checks, and fails on the first call that comes out differently:

- every rule's `match` and `not_match` examples, which prove one rule each;
- every case in the corpus, which proves the whole policy on real calls.

{{< command "hellnah test" >}}

```text
the policy's examples and 261 corpus cases in 10 files hold
```

It exits with status 1 when a check fails, so it can guard a deployment or run in CI.

## The corpus

The corpus is every `*.toml` file directly in `corpus/` beside the policy. Each file holds one or
more scenarios. A scenario states what the hook is told about the call, then lists its cases, one
per line:

```toml {title="~/.config/hellnah/corpus/app.toml"}
[[scenario]]
cwd = "/home/me/dev/app"
workspace = "/home/me/dev/app"
home = "/home/me"
path = "/usr/bin:/bin"
fixture.paths = ["/home/me/dev/app/.env"]
cases = [
  { command = "git push --force origin main", expect = "always_deny" },
  { command = "cat .env", expect = "ask_user" },
  { command = "rm -rf target", expect = "let_harness_decide", cwd = "/home/me/dev/app/crates/core" },
  { read = "/home/me/.ssh/id_ed25519", expect = "ask_user" },
]
```

- **The scenario's fields** are the hook's inputs: `cwd`, the call's working directory; `workspace`,
  the directory the session started in; `home`, `path`, `cdpath` and `tmpdir`, the values of
  `HOME`, `PATH`, `CDPATH` and `TMPDIR`; `exported`, the names of other environment variables; and
  `fixture`, the files that exist (`paths`, `executables`, `links`, `devices`).
- **Nothing is assumed.** A field left out is one the harness did not report: `HOME` and `PATH` are
  unknown, the workspace has no root, and the filesystem holds only the working directory, the
  workspace, `/tmp` and home. Nothing runs, so the paths need not exist on your machine.
- **A case** is a `command`, run as Claude Code's `Bash` tool runs it, or a file-tool call: `read`,
  `write`, `search` or `list` with its path. Its `expect` is one of the four decisions, matched
  exactly, whichever rule gives it. A case may replace any scenario field, as `cwd` above.

A `corpus/` directory without a `*.toml` file fails the check, so a corpus that went missing does
not pass unnoticed.

## Build a corpus from your sessions

Writing down what should happen is easier than writing rules, and an agent can do most of it. Ask
it something like:

> Go through my Claude Code session transcripts in `~/.claude/projects/` and collect the shell
> commands and file reads and writes the agent made, each with its working directory, the session's
> project directory, and the session's `HOME` and `PATH`. Pick the ones whose outcome I care about,
> such as deleting, pushing, rewriting history, reading secrets or writing outside the project, and
> a few harmless look-alikes. Write them as hellnah corpus files in `~/.config/hellnah/corpus/`, one
> file per project or theme, with what I want for each: `always_deny`, `ask_user`, `allow` or
> `let_harness_decide`. Replace tokens, passwords and other secrets with made-up values. Ask me
> where you are unsure.

Then change the rules until `hellnah test` passes. [Log-only mode]({{< ref "log-only.md" >}})
finds more cases: every call where hellnah would have answered differently from your current rules
is one to add.

## Reading a failure

A failing case names its file and line, the call, what you expected, what the policy gave, and the
reasons of the rules that decided it:

```text
corpus/app.toml:13: "rm -rf ../..": expected allow, got always_deny (Deleting the root or home directory deletes everything under it. This changes files outside the workspace.)
1 failures in the policy's examples and 261 corpus cases in 10 files
```

A failing example names the file, the rule and the example instead:

```text
k8s.toml: rule "kubectl": "kubectl apply -f deploy.yaml": expected this rule not to match it, but it matched it as unknown
```

[Troubleshooting]({{< ref "troubleshooting.md" >}}) goes through the usual causes.
