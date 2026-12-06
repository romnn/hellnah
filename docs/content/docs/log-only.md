---
title: Log-only mode
description: Try a policy beside your current rules, and read what hellnah would have answered for each call.
weight: 6
---

# Log-only mode

In log-only mode `hellnah` answers nothing, so every call goes on as if the hook were not there, and
appends what it would have answered to a file. Use it to try a new policy, or a change to one,
against your real sessions before it decides anything.

## Turn it on

Set `log` under `[settings]` and `mode = "log_only"` under the harness's `[settings.<harness>]`.
[Getting started]({{< ref "getting-started.md#4-register-it-in-log-only-mode" >}}) shows how, and
how to register the hook, whose command stays the same in either mode. While `log` is set,
`hellnah` logs every call it decides, the calls it answers included.

`hellnah` creates the file and its directory, readable only by you. An error, a rule that does not
load included, goes into the log instead of stopping the call.

The mode comes from the policy, so a call whose settings `hellnah` cannot read, such as a policy
file that is not valid TOML, is denied, as in any mode. A decision that crashes, or has no answer
within 5 seconds, after it has read its settings lets the call go on, but may leave no line in the
log, since the hook stops it before it wrote one. A `hellnah` that cannot run at all is the
harness's to handle:

- **Claude Code** blocks the call, with `"onFailure": "block"`.
- **Codex** lets the call through.
- **agy** blocks the call.
- **The OpenCode plugin and the pi extension** block the call. They give `hellnah` 10 seconds.

## What each line holds

One JSON object per call of a tool `hellnah` reads:

```json
{"action":{"command":"git push --force origin main"},"cwd":"/home/me/dev/app","decision":"always_deny","reasons":["Force pushes rewrite shared history."],"triggers":["git push"],"session_id":"0b1c…","time":1796070190,"tool":"Bash","tool_use_id":"toolu_01…"}
```

- `decision` and `reasons`: what `hellnah` would have answered, and why: every deciding rule's
  reason, and for `let_harness_decide` what kept the call from being allowed, such as
  `` no rule allows `tail -3` ``, `could not rule out: …` or `part of the command cannot be analyzed: …`.
- `triggers`: for a deny or an ask, what each deciding rule matched, such as `git push`.
- `action`: the shell `command`, or the file-tool call's `access` and `path`.
- `tool`: the harness's name for the tool, such as `Bash` in Claude Code and Codex, `shell` in
  OpenCode or `run_command` in agy.
- `session_id` and `tool_use_id`: where to find the call in the session's transcript, such as
  Claude Code's under `~/.claude/projects/`, to see what actually happened. The pi extension
  reports no session, so its `session_id` is `null`.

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
jq -Rr 'fromjson? | select(.decision == "always_deny" or .decision == "ask_user")
  | "\(.decision)\t\(.action.command // "\(.action.access) \(.action.path)")"' \
  ~/.local/state/hellnah/decisions.jsonl
```

For each one, decide whether `hellnah` is right. A call it would deny that you want to run means a
rule is too broad; a call it would let through that you want stopped means one is missing. Add
both kinds to the [corpus]({{< ref "testing.md" >}}), change the rules until `hellnah test` passes,
and keep the log running until it holds no surprises. Then [turn the hook on]({{< ref
"getting-started.md#5-turn-it-on" >}}).
