# Harness permission models

What each harness offers natively, and how a shared engine plugs into it. Live findings come from
probes on 2026-11-26 with agy 1.5.18, Codex 0.172.0 and Claude Code 2.1.332.

## Hook decisions per harness

A hook returns one of four outcomes:

- **`always_deny`:** the command is blocked.
- **`ask_user`:** a human must confirm, and no safety model may approve instead.
- **`allow`:** the command runs without asking anyone, the harness's safety model included.
- **`let_harness_decide`:** the engine has no opinion, and the harness's normal flow decides.

This table shows the native value each harness takes for each outcome:

| Harness | `always_deny` | `ask_user` | `allow` | `let_harness_decide` |
| --- | --- | --- | --- | --- |
| Claude Code | `deny` | `ask` | `allow` | no output |
| Codex | block | unverified | unverified | no output |
| agy | `deny` | `force_ask` | `auto_approve` | `allow` |
| OpenCode | throw in a plugin | a permission-ask hook | unverified | no output |
| pi | `{ block: true }` | `ctx.ui.confirm` | run | run, since pi has no safety model |

Notes on the native values:

- **Claude Code:** no output means its rules and the auto-mode classifier decide.
- **Codex:** no output means execpolicy and `auto_review` decide.
- **agy:** the docs define `allow` as "delegating to the next hook or default policy". Its real
  approve is `auto_approve`.
- **pi:** a tool call is gated from an extension's `tool_call` event.
- **Headless runs:** `ask_user` must fail closed and become a deny in `claude -p`, `agy -p`, pi's RPC
  mode and agentmux delegates.

agy's PreToolUse output also offers `ask`, which respects "always allow", and
`deny_unless_prior_grant`. It takes `permissionOverrides` and `overwrite`, which rewrites the
arguments. Its input is `toolCall.name`, `toolCall.args.CommandLine`, `Cwd` and `workspacePaths`.

## Native rule engines

### Claude Code

- **Rules:** `Bash(…)`, `Edit(…)`, `Read(…)`, `WebFetch`, `WebSearch` and `mcp__…`, with deny over
  ask over allow. Claude Code splits compound commands and strips some wrappers itself.
- **Auto mode:** a frontier-model classifier, configured by `autoMode.soft_deny`, judges what no rule
  covers. Explicit ask rules still prompt the user.

### Codex

- **Rules:** execpolicy's `prefix_rule`, matched on tokens with only `bash -lc` splitting (see
  [existing-tools.md](existing-tools.md)).
- **Review:** with `approvals_reviewer = auto_review`, a model handles prompt rules and can approve
  them.

### agy

Permissions are `action(target)` rules with deny over ask over allow, in
`~/.gemini/antigravity-cli/settings.json`. Live probes found:

- **Compound commands:** they are split before matching.
  - A deny on `command(echo forbidden)` blocked `true && echo forbidden`.
  - An allow on `command(echo hi)` did not approve `echo hi && touch pwned`.
- **Wrappers:** agy sees through some. A deny on `command(git stash)` blocked
  `timeout 5 git stash list` and `FOO=1 git stash list`.
- **Regex rules:** `command(regex:…)` is not anchored. `regex:ls` allowed `ls -a`, so a rule must add
  `^…$` itself. RE2 syntax is accepted.
- **Path rules:** `write_file(…)` matches below a workspace root and takes no wildcard.
  `write_file(.git/)`, `write_file(**/.git/)`, `write_file(*/.git)` and `write_file(regex:…)` all let
  the file tool write `deps/lib/.git/probe.txt`, so nested `.git` directories cannot be protected.
- **Unknown rules:** agy ignores a rule it cannot parse, without an error.
- **Auto mode:** the default. Commands run in the terminal sandbox, and a request to leave it is
  evaluated automatically.

### OpenCode

An ordered list of permission rules where the last match wins. It has a shell scanner whose
implementation is unverified, and its base rule allows shell commands by default. The
configuration repo translates Claude Code's policy into these rules at apply time.

### pi

pi has no permission system. Its docs say it "does not ask for approval before every tool call",
and leave safety to containers or extensions. Extensions handle the `tool_call` event and can block
it or prompt through `ctx.ui.confirm`.

### Rule export tools

**rulesync** (<https://github.com/dyoshikawa/rulesync>) is MIT, at v43.16.0, with about one release
a day.

- **Format:** one `.rulesync/permissions.jsonc` file maps a category to a pattern and an
  `allow`, `ask` or `deny` action, with override blocks per target.
- **Targets:** it generates native rules for about 50 targets, including Claude Code, Codex, both
  OpenCode versions, `antigravity-cli` and pi. There is no Gemini CLI target.
- **Global mode:** `--global` writes to the home directory.
- **Loss:** its release notes warn that rules are dropped or reordered for Zed, Kimi and Vibe, for
  webfetch hosts, and for targets where the last match wins.
- **Gaps:** its pattern grammar is undocumented.

Use it as a reference for exporting settings, not for deciding commands.

**Ruler** (<https://github.com/intellectronica/ruler>) syncs rule files across agents, with almost
no permission handling.

## Cost of a decision

- **Python hook:** the current one (`uv run --frozen`) takes about 80 ms per call, nearly all of it
  interpreter start.
- **Compiled binary:** a Rust or Go binary starts in a few milliseconds. `codex execpolicy check`
  took about 10 ms including its 47 KB rules file.
- **Rules and parsing:** loading about 1,000 rules and parsing one command line each take well
  under a millisecond.
- **Daemon:** a long-running engine saves only a few milliseconds. In exchange it needs a lifecycle,
  reload on edit, socket security, and fail-closed handling when it is down, so it is not worth it.
