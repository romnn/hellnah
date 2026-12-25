---
title: Log-only mode
description: Try a policy beside your current rules, and read what hellnah would have answered for each call.
weight: 6
---

# Log-only mode

In log-only mode `hellnah` answers nothing, so every call goes on as if the hook were not there, and
appends what it would have answered to a file. Use it to try a new policy against your real
sessions before it decides anything. Once your harness keeps no rules of its own, do not go back to
log-only to try a change, since every call would then run without `hellnah`'s rules:
[check the change with `hellnah replay`](#check-a-policy-change) instead.

## Turn it on

Set `log` under `[settings]` and `mode = "log_only"` under the harness's `[settings.<harness>]`.
[Getting started]({{< ref "getting-started.md#4-register-it-in-log-only-mode" >}}) shows how, and
how to register the hook, whose command stays the same in either mode. While `log` is set,
`hellnah` logs every call it decides, the calls it answers included.

[Checks]({{< ref "policy.md#checks" >}}) run in log-only mode as in any other, so a check that
reads a service still reads it, and a failed check logs the deny it would give.

`hellnah` creates the file and its directory. On Unix only you can read the file; on Windows it
takes its directory's permissions. An error, a rule that does not load included, goes into the log
instead of stopping the call.

The mode comes from the policy, so a call whose settings `hellnah` cannot read, such as a policy
file that is not valid TOML, is denied, as in any mode. A decision that crashes, or has no answer
within 5 seconds, after it has read its settings lets the call go on. One that has no answer in time
still logs the call once it ends, with `timeout`, while a crash leaves no line. A `hellnah` that
cannot run at all is the harness's to handle:

- **Claude Code** blocks the call, with `"onFailure": "block"`.
- **Codex** lets the call through.
- **agy** blocks the call.
- **The OpenCode plugin and the pi extension** block the call. They give `hellnah` 10 seconds.

## What each line holds

One JSON object per call of a tool `hellnah` reads:

```json
{"actions":[{"command":"git push --force origin main","shells":["bash","zsh"]}],"context":{"aliases":[],"cwd":"/home/me/dev/app","environment":{"CDPATH":null,"HOME":"/home/me","PATH":"/usr/bin:/bin"},"exported":["HOME","PATH","TERM"],"functions":[],"tmp":["/tmp"],"workspace":["/home/me/dev/app"]},"decision":"deny","reasons":["[git push] Force pushes rewrite shared history."],"session_id":"0b1c…","time":1796070190,"tool":"Bash","tool_use_id":"toolu_01…"}
```

- `decision` and `reasons`: the policy's decision, and why: every deciding rule's reason after what
  it matched in brackets, as `[git push] …`, and for `harness` what kept the call from being
  allowed, such as `` no rule allows `tail -3` ``, `could not rule out: …` or
  `part of the command cannot be analyzed: …`. An `allow` that `hellnah` does not answer, as for a
  [call that leaves the sandbox]({{< ref "decisions/claude-code.md#a-call-that-leaves-the-sandbox" >}}),
  is logged as `allow`.
- `actions`: what the call does, each a shell `command` with the `shells` that may run it, or a
  `tool` with the `files` it names, each an `access` and a `path`, and for an MCP or web tool its
  `input`, whole, as a check reads it.
- `context`: where the call runs, as the decision read it: the working directory, the workspace
  and temporary directories, the values of `HOME`, `PATH`, `CDPATH`, `GH_REPO`, `GH_HOST`,
  `GH_PROMPT_DISABLED`, `SHELL` and `XDG_CONFIG_HOME`, and the names of the exported variables
  and of the shell's startup functions and aliases. With `actions`, it is all
  a decision reads besides the policy and the filesystem, so
  [`hellnah replay`](#check-a-policy-change) can decide the call again. The values of other
  variables, and what a file tool writes, are never logged.
- `tool`: the harness's name for the tool, such as `Bash` in Claude Code and Codex, `shell` in
  OpenCode or `run_command` in agy.
- `session_id` and `tool_use_id`: where to find the call in the session's transcript, such as
  Claude Code's under `~/.claude/projects/`, to see what actually happened. The pi extension
  reports no session, so its `session_id` is `null`.
- `timeout`: only on a call the hook answered without waiting for the decision, almost always
  because it had no answer within 5 seconds, so the hook denied the call, or in log-only mode let it
  go on. `stage` is the last step the decision finished within those 5 seconds, `null` for none, and
  `ms` when it reached each step, in milliseconds since the hook started: `started`, `settings`,
  `payload`, `call`, `policy` and `decided`. The line is written when the decision ends, at most 15
  seconds after it started, and its `decision` is still what `hellnah` decided, so `replay`
  reads it like any other.

A hook that the harness stops while it writes, such as one past the 10 seconds the OpenCode plugin
waits, can leave its line unfinished. The next record still starts on a line of its own, unless
another hook held up the log for over a second, and the examples below read each line with
`jq -R 'fromjson?'`, which skips such a line where plain `jq` stops.

## Read it

Count the decisions:

```bash
jq -Rr 'fromjson? | .decision' ~/.local/state/hellnah/decisions.jsonl | sort | uniq -c
```

List the calls `hellnah` would have stopped:

```bash
jq -Rr 'fromjson? | select(.decision == "deny" or .decision == "ask")
  | .decision as $decision | .actions[]
  | "\($decision)\t\(.command // "\(.access) \(.path)")"' \
  ~/.local/state/hellnah/decisions.jsonl
```

A log written by `hellnah` 0.3 or older names the decisions `always_deny` and `ask_user` and has
no `actions`, so this leaves its lines out: start a new log after upgrading.

For each one, decide whether `hellnah` is right. A call it would deny that you want to run means a
rule is too broad; a call it would let through that you want stopped means one is missing. Add
both kinds to the [corpus]({{< ref "testing.md" >}}), change the rules until `hellnah test` passes,
and keep the log running until it holds no surprises. Then [turn the hook on]({{< ref
"getting-started.md#5-turn-it-on" >}}).

## Check a policy change

`hellnah replay` decides each call in a log again with the policy, and lists each whose decision
changed, with the line it is on:

```console
$ hellnah replay ~/.local/state/hellnah/decisions.jsonl
line 812: harness -> ask: "kubectl delete pod web-0"
1 changed, 4021 unchanged, 3 not replayable
```

It exits with status 1 when a decision changed, so it can gate a change to the policy, and with
status 2 when it cannot compare: the policy does not load, the log cannot be read, or no call in
it can be decided again. A line written before `hellnah` logged the `context`, or an MCP or web
tool's `input`, an error, or a line a hook left unfinished is not replayable, and only counted.

It prints the commands and paths the log holds, so keep its output as private as the log, also
when it runs as a check.

`replay` reads the filesystem as it is now. A path that changed since the call, such as a symlink
that now leads elsewhere, can change a decision too, so check a policy change against a log from
the same machine and checkout.
