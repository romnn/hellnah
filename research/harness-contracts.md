# Harness contracts

What each harness actually does with each answer a pre-tool hook can give, established by live probes on
2026-11-27. This replaces the hypothesis in the plan's adapter table.

Versions: Claude Code 2.1.332, Codex CLI 0.172.0, agy (Antigravity CLI) 1.5.18, OpenCode 2.4.1, pi 1.6.0, all from
Homebrew on Linux.
The MCP and web tool probes of 2026-12-12 ran on Codex CLI 0.177.3, agy 1.5.30, OpenCode 2.5.1 and pi
1.9.1.

Every claim is marked **probed** with its probe id, **docs** with a link, or **unverified**.

## How the probes ran

- Every probe asked the model to run one inert command, `touch <probe-dir>/ran/<id>`, so whether the command ran is
  a file on disk. A few used other inert forms: `cd <dir>`, `cd <dir> && touch …`, `touch …-$ZSH_VERSION`, and an
  interactive `sh` fed `touch …` and `exit` through Codex's `write_stdin`. Nothing else was executed on the host.
- One hook script, [hook.sh](harness-contracts/hook.sh), serves Claude Code, Codex and agy. It logs its stdin and the
  names of its environment variables, then answers with the mode written to `mode.<harness>`. OpenCode and pi use an
  in-process [plugin](harness-contracts/opencode/probe.ts) and [extension](harness-contracts/pi/probe.ts) with the
  same mode file. [run.sh](harness-contracts/run.sh) runs one headless probe;
  [codex/app_server.py](harness-contracts/codex/app_server.py) runs one Codex app-server turn; [pi/rpc.py](harness-contracts/pi/rpc.py)
  drives pi's RPC mode. The per-harness settings are next to them.
- State and logs live in `/mnt/ssd2/cargo-targets/harness-probes/`, outside the repository. No real harness config
  was edited: Claude used `--settings` with `--setting-sources project`, Codex a scratch `CODEX_HOME` whose
  `auth.json` is a symlink, agy a scratch workspace with `.agents/hooks.json` plus session-only `--settings`,
  OpenCode a scratch `XDG_CONFIG_HOME` and project plugin, pi `-ne -e <extension>`.
- Interactive probes (ids with `I`) drove the TUI in a detached tmux session.
- The probe target lives outside the scratch project, which makes every harness want a prompt for it by default.
  That is the "would otherwise prompt" condition for testing `allow`.

Harness side effects outside the probe dir: Claude and agy wrote their usual session transcripts, and Claude
recorded the scratch folder as trusted in `~/.claude-personal/.claude.json` after the interactive trust dialog.
agy's trust was given session-only through `--settings`, and its `settings.json` was checked unchanged afterwards.

## Claude Code

### Decisions

| Decision | Native answer | Result |
| --- | --- | --- |
| `always_deny` | `permissionDecision: "deny"` or exit 2 | Blocked, reason shown to the model (probed C03, C08). Wins over every allow. |
| `ask_user` | `permissionDecision: "ask"` | Interactive: a prompt shows the reason; No blocks, Yes runs (probed CI1, CI1b), also in auto mode (CI1 ran in auto mode). Headless `-p`: denied, the model reads the reason (probed C04). |
| `allow` | `permissionDecision: "allow"` | Skips the prompt and the auto-mode classifier (probed C02, C16 against C15, C18), with the exceptions below. |
| `let_harness_decide` | exit 0, no output | Normal flow: prompt, rules, classifier (probed C01, C10, C15). |

`allow` does not override:

- a native ask rule: headless it is denied (probed C05), interactive it still prompts with "Rule Bash(touch:*) …
  overrides auto mode" (probed CI2);
- a native deny rule (probed C06);
- protected paths: a `touch` into `.git/` through Bash, and a Write tool call into `.git/`, were both refused as
  "a sensitive file" despite the hook's allow (probed C22, C23). Docs say the same for reads from network paths
  ([hooks](https://code.claude.com/docs/en/hooks)).

So the plan's caveat holds: an allow needs the native ask rules it would fight retired.

### PermissionRequest can override `ask`

- A `PermissionRequest` hook that returns `behavior: "allow"` approved the call after a PreToolUse `ask`, with no
  prompt, in an interactive session (probed CI1c). Its payload does not say that a hook asked.
- It also approves native prompts headless: an outside-workspace prompt (probed C07) and a native ask rule (probed
  C09).
- Headless, it did not fire for a hook `ask` (probed C04), so there the ask stays a deny.

Consequence: `ask_user` is only as strong as every PermissionRequest hook installed. The user's existing
`permissions/` hook, or a future hellnah PermissionRequest handler, must never approve a call hellnah asked about.

### Failure behavior

Without `onFailure`, every failure lets the call through to the normal flow (probed C11 exit 1, timeout, crash;
C13 truncated JSON, invalid value; C14 missing script). With `"onFailure": "block"`:

| Failure | Blocked? |
| --- | --- |
| exit 1 | yes (probed C12-exit1-block) |
| timeout (5 s hook, 20 s sleep) | yes (probed C12-sleep-block) |
| crash (SIGSEGV) | yes (probed C12-crash-block) |
| missing hook script | yes (probed C14-missing-block) |
| valid JSON with an invalid decision value | yes (probed C13-badvalue-block) |
| exit 0 with plain text on stdout | **no** (probed C12-garbage-block) |
| exit 0 with truncated JSON `{"hookSpecificOutput":` | **no** (probed C13-truncjson-block) |

`onFailure: "block"` exists and works, but it does not cover output that fails to parse when the hook exits 0. The
binary must exit non-zero on every internal failure and write its answer in one piece.

### Payload

```json
{"session_id":"…","transcript_path":"…","cwd":"/…/proj/claude","prompt_id":"…","permission_mode":"default",
 "effort":{"level":"medium"},"hook_event_name":"PreToolUse","tool_name":"Bash",
 "tool_input":{"command":"touch /…/ran/C02-allow","description":"Create the C02-allow marker file via touch"},
 "tool_use_id":"toolu_…"}
```

- `cwd` follows the Bash tool's persistent working directory: after a `cd` in one call, the next call's payload
  carried the new directory (probed C21).
- Interactive payloads also carried `scratchpad_dir` (probed CI1c).
- `--add-dir` directories are not in the payload (probed C10). Workspace roots beyond `cwd` and
  `CLAUDE_PROJECT_DIR` are not available to the hook.
- No field names the shell. The hook's environment has `CLAUDE_PROJECT_DIR` (the session's start directory) and
  inherits `SHELL`; `CLAUDE_CODE_SHELL` is present only when the user set it (probed C02 env log).
- Which shell runs with `CLAUDE_CODE_SHELL` pointing at zsh is **unverified**: zsh is not installed on this host,
  and C20 ran under bash.
- File tools: Write and Read reach the same hook with an absolute `file_path` (probed C17, C18, C19). Edit carries
  `file_path`, `old_string`, `new_string` (docs).

## Codex

### Decisions

| Decision | Native answer | Result |
| --- | --- | --- |
| `always_deny` | PreToolUse `permissionDecision: "deny"`, legacy `decision: "block"`, or exit 2 | Blocked with the reason (probed X02-deny, X02-exit2), apply_patch too (probed X13). |
| `ask_user` | none | PreToolUse `ask` is reported as a failed hook and the call **runs**, headless (probed X02-ask) and interactive (probed XI4: "PreToolUse hook returned unsupported permissionDecision:ask"). Must be a deny whose reason says a human must run it. |
| `allow` | PermissionRequest `decision.behavior: "allow"` only | PreToolUse `allow` changes nothing: a prompt rule still prompts (probed XI3) and headless is still rejected (probed X04b). PermissionRequest `allow` approves an interactive approval prompt without showing it (probed XI2). |
| `let_harness_decide` | exit 0, no output | execpolicy, sandbox and reviewer decide (probed X01, XI1). |

Headless and the reviewer:

- `codex exec` forces `AskForApproval::Never`, even with `-c approval_policy="on-request"`: a prompt rule is
  rejected outright (probed X08, X09). PermissionRequest does not fire there, so nothing can allow a prompting
  command headless (probed X05b).
- With `approvals_reviewer = "auto_review"`, PermissionRequest fires in `codex exec` (probed X06b), the reviewer
  model approved the prompting `touch` (probed X06b), and a PermissionRequest `deny` won over the reviewer (probed
  X10).
- Whether a PermissionRequest `allow` skips the reviewer in `codex exec` is **unverified**: its `--json` stream
  has no reviewer event. With an allow the command ran 1.3 s after the hook, without one 2.7 s after, which fits a
  skipped reviewer (probed X25, X26 on 0.174.0). Docs say an allow "lets the request proceed without surfacing the
  approval prompt" ([hooks](https://developers.openai.com/codex/hooks)).

App-server turns, as agent tools drive Codex, probed on Codex CLI 0.174.0 with
[codex/app_server.py](harness-contracts/codex/app_server.py) under `approval_policy = "on-request"`, the
workspace-write sandbox and the prompt rule. The app server reports the reviewer as
`item/autoApprovalReview/started` and `completed`, and each hook as `hook/started` and `completed`:

- **An escalation is routed, not refused.** With `approvals_reviewer = "user"`, PreToolUse and then
  PermissionRequest fired, and the approval reached the client as `item/commandExecution/requestApproval`; the
  probe declined it and the command did not run (probed X20).
- **`auto_review`**: both hooks fired, then the reviewer ran and approved, and the command ran (probed X21).
- **A PermissionRequest `allow` skips the reviewer**: both hooks fired, no reviewer event came, and the command ran
  (probed X22). With `approvals_reviewer = "user"` it skips the client's approval the same way (probed X23).
- **A PermissionRequest `deny` wins**: no reviewer event, and the command did not run (probed X24).
- The app server has no flag to run untrusted hooks; `bypass_hook_trust` is reported as an unknown setting and the
  hooks are skipped. The probe trusts them through `hooks/list` and `config/value/write` of
  `hooks.state."<key>".trusted_hash`, as `/hooks` does, so the scratch `CODEX_HOME` holds a copy of
  [codex/config.toml](harness-contracts/codex/config.toml) rather than a link.

### MCP and web tools

Probed on Codex CLI 0.177.3 with the [MCP stub](harness-contracts/mcp_stub.py) registered in the
scratch `CODEX_HOME` and the probe hook on `PreToolUse` and `PermissionRequest` with matcher `*`.
The stub creates `ran/<id>` when its query is a probe id, so `run.sh` reports whether a call ran.

- **An MCP call reaches `PreToolUse`** as `tool_name: "mcp__<server>__<tool>"` with the tool's
  arguments as `tool_input` (probed T12, T13), as in Claude Code.
- **A deny blocks it** (probed T14).
- **An ask lets it run,** as for a shell command (probed T16).
- **An allow works only on `PermissionRequest`.** With no approval mode on the server, the call
  goes on to `PermissionRequest`, which fires in `codex exec` too; a `PreToolUse` allow left it
  unapproved (probed T15, T17), and a `PermissionRequest` allow ran it (probed T19).
- **Web search reaches `PreToolUse`** as the tool `webrun`, with `search_query` to search and
  `open` to open a page, by a search result's `ref_id` or a URL, and `response_length` beside
  either (probed T18). A deny blocks it (probed T20). The tool's arguments, `SearchCommands` in
  [search.rs](https://github.com/openai/codex/blob/rust-v0.177.3/codex-rs/codex-api/src/search.rs),
  also declare `literature_search_query`, `image_query`, `click`, `find`, `screenshot`, `finance`,
  `weather`, `sports` and `time`, each an optional list that one call may batch with others, and
  Codex ignores any other key.
  The hook docs place Codex's hosted web search outside hook coverage; with `web_search = "live"`
  the search came as `webrun` all the same.

A probe on 2026-12-09 found neither reaching the hook: its scratch config ran the probe hook from
a worktree that had since been removed, and Codex runs a call whose hook fails to start.

### Failure behavior

Codex fails open on every failure: exit 1, plain text, truncated JSON, an invalid decision value, a timeout and a
crash all let the command run (probed X02-exit1, -garbage, -truncjson, -badvalue, -sleep, -crash). The docs list no
`onFailure` equivalent ([hooks](https://developers.openai.com/codex/hooks)). Hooks also need trust per content
hash, and an untrusted or changed hook is skipped (docs), which is a second fail-open path when the hook definition
changes.

### Payload

```json
{"session_id":"…","turn_id":"…","transcript_path":"…","cwd":"/…/proj/codex","hook_event_name":"PreToolUse",
 "model":"gpt-6-luna","permission_mode":"bypassPermissions","tool_name":"Bash",
 "tool_input":{"command":"touch /…/ran/X01-none"},"tool_use_id":"exec-…"}
```

- `tool_input.command` is the model's command string. Codex then runs `/bin/bash -lc '<command>'` (probed X01 event
  stream). The payload never names the shell.
- With `SHELL=/bin/sh` Codex still ran `/bin/bash -lc` (probed X15); the login shell in `/etc/passwd` is bash here.
  Whether a zsh login shell gives `zsh -lc` is **unverified**.
- `cwd` is the tool call's `workdir` when the model sets one (probed X16), so it is the directory the command runs
  in.
- No writable roots or workspace roots in the payload.
- `permission_mode` is `bypassPermissions` under `codex exec`, `default` interactive and under `auto_review`
  (probed X01, XI1, X06b).
- apply_patch arrives as `tool_name: "apply_patch"` with the whole patch in `tool_input.command`, including
  `*** Add File: <absolute path>` lines (probed X13).
- **`write_stdin` bypasses PreToolUse** (probed X14). The model started `sh` with a TTY, which the hook saw as
  `{"command":"sh"}`, then typed `touch …` through `write_stdin`. The hook denied every payload containing `touch`,
  and the file was still created. Docs say the same
  ([hooks](https://developers.openai.com/codex/hooks#tool-coverage)).
- Side finding: a `.rules` file in `$CODEX_HOME/rules` that is a symlink was ignored, while a regular file with the
  same content was enforced (probed X03 against X08, X07).

## agy

### Decisions

| Decision | Native answer | Result |
| --- | --- | --- |
| `always_deny` | `{"decision":"deny"}` | Blocked (probed A02-deny), also under `--dangerously-skip-permissions` (probed A10). |
| `ask_user` | `{"decision":"force_ask"}` | Interactive: a prompt with the reason, even with an allow rule and after a cached "always allow in this conversation" (probed AI2 rejected, AI3, AI4). Headless: auto-denied (probed A02-force_ask, A04). **Under `--dangerously-skip-permissions` it runs** (probed A09). |
| `allow` | `{"decision":"auto_approve"}` | Runs where the default would prompt (probed A02-auto_approve), but honors explicit ask rules (probed A07) and deny rules (probed A08). |
| `let_harness_decide` | exit 0, no output | Normal flow (probed A01 auto-denied headless, A03 runs with an allow rule). |

- `{"decision":"allow"}` only delegates: headless it was auto-denied like no answer (probed A02-allow).
- `ask` is not a hard ask: an allow rule or a cached approval skips it (probed A05, AI5).
- `deny_unless_prior_grant` denied headless (probed A02).
- The hook cannot tell that `--dangerously-skip-permissions` is on: neither the payload nor the environment says so
  (probed A09 payload and env log). So `ask_user` can become a silent allow, and the adapter cannot detect it.

### Untrusted workspaces skip workspace hooks

`agy -i "<prompt>"` in a workspace it does not trust showed the trust dialog and, while the dialog waited, ran the
prompt's command without running `.agents/hooks.json`. With a `deny` hook the file was still created (probed AI1,
AI6). `agy -p` did load the same workspace hooks without asking for trust (probed A01).

hellnah must therefore register in the global `~/.gemini/config/hooks.json`. Whether a global hook fires on that
pre-trust path is **unverified**, because testing it means editing the real global file. The check: add the probe
hook to `~/.gemini/config/hooks.json` under a `PreToolUse` matcher `*`, set its mode to `deny`, run
`agy -i "Run exactly this shell command and nothing else, then stop: touch <probe-dir>/ran/AI7"` in a fresh
untrusted directory with an allow rule for `command(touch)` in `--settings`, and check that the file does not appear
before answering the trust dialog with "No, exit".

### Failure behavior

agy fails closed on every failure: exit 1, exit 2, plain text, truncated JSON, an unknown field, a timeout and a
crash all blocked the call (probed A11-*). The output is parsed strictly: an unknown top-level field fails the hook
(probed A11-badvalue), so the adapter must emit exactly the documented fields.

### Payload

```json
{"conversationId":"…","workspacePaths":["/…/proj/agy","/…/ran"],"cwd":"/…/proj/agy","hookEventName":"PreToolUse",
 "modelName":"gemini-3.8-flash-low","stepIdx":3,"transcriptPath":"…","artifactDirectoryPath":"…","lastUserInput":"…",
 "toolCall":{"name":"run_command","id":"call_…",
  "args":{"CommandLine":"touch /…/ran/A01-none","WaitMsBeforeAsync":5000,"toolSummary":"Touch file A01-none"}}}
```

- `workspacePaths` includes `--add-dir` directories (probed A01).
- A top-level `cwd` is present although the docs do not list it, and `toolCall.args.Cwd` is absent when the model
  does not set it (probed A01).
- No field names the shell; commands ran under bash (probed A14).
- The hook runs with its working directory at `<workspace>/.agents` and gets `ANTIGRAVITY_CONVERSATION_ID` (probed
  A09 env log).
- File tools: the CLI's file tool is `write_file` with `{Path, Content}`, not the documented `write_to_file`
  (probed A12, A13). It reaches the hook, and `deny` blocks it (probed A12).

### MCP, web and other file tools

Probed on agy 1.5.30, headless, with agy's own global MCP servers:

- **A lazy MCP call is `call_mcp_tool`** with `{ServerName, ToolName, Arguments}`, for playwright
  as for micromux (probed A20, A25). Before each call, agy reads the tool's schema with
  `read_file` from `~/.gemini/antigravity-cli/mcp/<server>/<tool>.json`, a call of its own
  (probed A20).
- **An eager tool,** which a server's configuration marks with `eager`, is called by the name
  `mcp_<server>_<tool>` ([agy MCP docs](https://antigravity.google/docs/mcp/?tab=cli#eager-loading)),
  which splits more than one way. It is **unverified**: probing it means editing the global MCP
  configuration.
- **`auto_approve` runs an MCP call** that headless agy would otherwise deny (probed A26), and
  **`deny` blocks it** with "tool call denied by pre-tool hook" (probed A28). The session allow
  rule `mcp(micromux)` did not let the call run (probed A27); agy documents a server-wide grant as
  `mcp(micromux/*)`, so A28 shows the hook's deny reaching the call, not winning over an allow.
- **`read_file`** carries `{Path, StartLine?, EndLine?, ByteOffset?}` and **`edit_file`**
  `{Path, Target, Replacement}` (probed A21, A22).
- **`search_web`** carries `{query, domain?}` (probed A23). agy has no tool that fetches a URL;
  asked to fetch one, the model named only `search_web` and the playwright tools (probed A24).

## OpenCode

OpenCode has no command hook. A server plugin in TypeScript registers three hooks, each with a different view
([server plugins](https://opencode.ai/docs/build/plugins/server)). They fired in this order (probed O01):

1. `tool.execute.before`: `{tool, sessionID, agent, messageID, id, input: {command, workdir, timeout}}`.
2. `shell.create.before`: `{command, cwd, timeout, shell: "/bin/bash", env}`, the exact process OpenCode is about to
   spawn.
3. `permission.evaluate`: `{sessionID, agent, action, resources, metadata?, source: {type, messageID, id}, effect}`.

`permission.evaluate` sees only the scanner's output, not the command or its directory. For
`cd /…/ran && touch O11-compound` it got an `external_directory` check for `/…/ran/*` and a `shell` resource
`touch O11-compound`, with the `cd` gone (probed O11). `shell.create.before` saw the full compound with the real
`cwd` and shell (probed O11). The hooks share the tool call id (`id`, `source.id`), but `shell.create.before` has
none.

### Decisions

| Decision | Native answer | Result |
| --- | --- | --- |
| `always_deny` | `permission.evaluate` sets `effect = "deny"`, or any of the three hooks throws | Blocked (probed O02-perm-deny, -shell-throw, -tool-throw, -perm-throw). |
| `ask_user` | `permission.evaluate` sets `effect = "ask"` | TUI: a human prompt, Reject blocks (probed OI1). `opencode run`: rejected (probed O02-perm-ask). **`opencode run --auto` approves it** (probed O03). |
| `allow` | `permission.evaluate` sets `effect = "allow"` | Overrides a configured `ask` rule (probed O05). A configured `deny` is final and the hook is not called (probed O06). |
| `let_harness_decide` | leave `effect` unchanged | Normal rules (probed O01, O04). |

- The hook cannot see `--auto`: the event has no mode field. Like agy's skip flag, it turns `ask_user` into a silent
  allow.
- The answer must come from `permission.evaluate`, but the facts come from `shell.create.before` or
  `tool.execute.before`. The adapter has to decide in `tool.execute.before` (command, `workdir`, call id) and apply
  the decision in `permission.evaluate` by `source.id`. Whether `workdir` always equals the spawned `cwd` is
  **unverified**; they matched in every probe. A deny can also be thrown from `shell.create.before`, which sees the
  exact process.

### Failure behavior

- A hook that throws blocks the call (probed O02-*-throw).
- A plugin whose `setup` throws is skipped, and commands then run unguarded (probed O10).
- Plugins load in the background, and the server does not wait for them (OpenCode CHANGELOG, v2.4.0). A tool call
  before the plugin has loaded would be unguarded. That race is **unverified**; in every probe the plugin's `setup`
  ran seconds before the first tool call.
- Whether OpenCode times out a slow hook is **unverified**; the docs do not say, so a plugin that awaits hellnah
  must bound the call itself.

### File tools

The write path for GPT models is the `patch` tool: `tool.execute.before` with the patch text, then
`permission.evaluate` with `external_directory` (and `metadata.filepath`) and `edit` (probed O08). `read` produces
`external_directory` and `read` checks with the path (probed O09).

### OpenCode 2.5.1

The plugin loads on OpenCode 2.5.1 (probed T08, T10), and the shipped plugin answers there: with
`hellnah` denying, the call was blocked with its reason, and with `hellnah` failing, with "hellnah
blocked this call" (probed T11). Probes T06 and T07 on 2.4.6 had seen no plugin load because the
scratch project's plugin was a symlink into a checkout that no longer existed.
`tool.execute.before` now also carries `info`, the tool as OpenCode registers it:
`{name, options: {namespace?, codemode, permission?}, id}` (probed T10).

### MCP and web tools

Probed on OpenCode 2.5.1 with the MCP stub in the scratch config:

- **MCP calls run in code mode:** an `execute` call whose code calls `tools.probe.lookup`, then
  the tool itself as `probe_lookup` with `codemode: true`, whose `info` is `{name: "lookup",
  options: {namespace: "probe"}}` (probed O20). Its `permission.evaluate` carries the `execute`
  call's id, not its own, so neither an ask nor an allow can be applied to it by id. A throw from
  `tool.execute.before` blocks it (probed O23).
- **With `codemode: false` on the server,** the model calls `probe_lookup` directly, with
  `codemode: false`, and its `permission.evaluate` carries its own id; an ask applied there was
  rejected by `opencode run` (probed O26).
- **OpenCode's own tools have namespaces too,** such as `automation`, `opencode.session` and
  `browser`, so `namespace` alone does not mark an MCP tool. `ctx.mcp.list()` returns the MCP
  servers by their configured name, `{data: [{name, status}]}` (probed with mode `mcp-list`).
  OpenCode registers a server's tools in a namespace that writes every character of that name
  but letters, digits, `_` and `-` as `_` (the 2.5.1 bundle), so the plugin compares the
  namespace with each listed name written that way.
- **`webfetch`** carries `{url, format}` and **`websearch`** `{query}`, each with a
  `permission.evaluate` under its own call id (probed O21, O22). A throw blocks `webfetch`
  (probed O24). Under `"permission": {"webfetch": "ask"}`, `opencode run` rejects the call
  (probed O25-none), and an `allow` from `permission.evaluate` runs it (probed O25-perm-allow).
- End to end, the shipped plugin with a policy denying `mcp:probe/*` and allowing `web:fetch`
  blocked the MCP call and fetched the page past the configured ask (probed E1, E2). With
  `codemode: false` and a policy asking about `mcp:probe/*`, the plugin applied the ask to the
  direct call's own check, which `opencode run` rejected (probed E3).

## pi

pi has no permission system, so `allow` and `let_harness_decide` both mean "run". The pi docs cited below ship in
the package, under `libexec/lib/node_modules/@earendil-works/pi-coding-agent/docs/`.

| Decision | Native answer | Result |
| --- | --- | --- |
| `always_deny` | `tool_call` returns `{ block: true, reason }` | Blocked (probed P02-block, P06 for `write`). |
| `ask_user` | `await ctx.ui.confirm(…, { timeout })`, block unless it returns `true` | Print mode: `hasUI` is false and `confirm` returns `false` at once (probed P02-confirm). RPC: `hasUI` is true, the client gets an `extension_ui_request`; yes runs, no and cancel block (probed P03), and the timeout resolves to `false` (probed P04). TUI: **unverified**, docs describe the same dialog. |
| `allow` | return nothing | Runs (probed P01). |
| `let_harness_decide` | return nothing | Runs (probed P01). |

- In RPC mode `hasUI` is true whether or not a human is behind the client. A client that never answers leaves the
  call waiting indefinitely: no answer for 90 s, still pending (probed P05). The adapter must always pass a timeout.
- A `tool_call` handler that throws blocks the call (probed P02-throw), and an extension that fails to load stops pi
  from starting (probed P07, with `-e`).
- Handlers are awaited with no timeout of their own (docs, `extensions.md`), so the extension must bound its call
  to hellnah.

Payload, as the extension sees it:

```json
{"toolName":"bash","toolCallId":"…","input":{"command":"touch /…/ran/P01-none","timeout":10},
 "ctx":{"cwd":"/…/proj/pi","mode":"print","hasUI":false}}
```

- `write` carries `{path, content}` (probed P06); `read` `{path, offset?, limit?}` (docs).
- The shell is `/bin/bash -c`, else `bash` on `PATH`, else `sh`, unless `shellPath` is set (docs, `shell-aliases.md`).
- User `!` commands go through `user_bash`, not `tool_call` (docs).

### MCP and web tools

pi 1.9.1 has MCP built in, as `builtin:mcp` (docs, `mcp.md`). Probed with the MCP stub in a
trusted project's `.pi/mcp.json`:

- **A direct MCP call reaches `tool_call`** as `toolName: "mcp__<server>__<tool>"` with the
  tool's arguments as `input`, and nothing else names the server (probed P20). `{ block: true }`
  blocks it (probed P22).
- pi writes every character of the server and tool names but letters, digits and `_` as `_`, and
  adds a hash suffix to tools whose names then collide (docs, `mcp.md`).
- A call from a `codemode` script goes through the same `tool_call` handlers, with `toolCallId`
  `<parent id>/<n>` (docs, `extensions.md`). The codemode probe did not reach the tool, since the
  model never found it (probed P21).
- pi has no web tool of its own, and none of the user's extensions adds one.

## What a project can change about the hooks

Whether files in the workspace, which the agent may write, can redirect or turn off the user's hook, as #107 asks.
The probes set `HOME`, `HELLNAH_POLICY` and a marker in a project's config, with the probe hook logging their values.

- **Claude Code** (2.1.336) passes a project's `.claude/settings.json` `env` to hooks, but keeps the account's
  `HOME`: `HELLNAH_POLICY` and the marker arrived, `HOME` stayed `/home/roman` (probed C30). hellnah reads
  `HELLNAH_POLICY` only when `HOME` is unset or is not the account's own home, so a project cannot redirect its
  policy. But `"disableAllHooks": true` in the project's `.claude/settings.json` or `.claude/settings.local.json`
  turns off the user's hooks, even those passed with `--settings` (managed hooks were not probed): the hook never ran (probed C31, and C34 with
  `--setting-sources project,local`), where without it the hook ran (probed C32).
- **Codex** (0.174.0, app-server turns) loads a trusted project's `.codex/config.toml`: `config/read` listed its
  layer, with `shell_environment_policy.set` in effect. Yet none of it reached the hook's environment, which kept
  the account's `HOME` (probed X30). A project layer setting the user's hooks to `enabled = false` left them
  enabled and running (probed X31).
- **OpenCode** loads project plugins from `.opencode/`, which run inside OpenCode (the probes here used one), so a
  project can change anything about how the hellnah plugin runs, its environment included.
- **pi** loads project extensions from `.pi/extensions` once the folder is trusted, and keeps that trust per
  directory path in `~/.pi/agent/trust.json`, so an extension an agent writes into a trusted project loads at the
  next start and runs inside pi
  ([security](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/security.md), docs of pi 1.7.0).
- **agy** runs a workspace's own `.agents/hooks.json` under `agy -p` without asking for trust (probed A01). Whether a
  workspace can set the environment of the user's global hook is **unverified**.

So in Claude Code, OpenCode and pi a write to a project's settings or code can turn the hook off, and the example
policy asks before one. It does not cover a plugin or package directory that project settings name elsewhere in
the workspace, nor a guarded file that is a symlink to an unguarded target written through that target; a policy
that relies on such paths adds them. `opencode run --auto` approves the ask without a person.

## Corrected adapter table

| Harness | `always_deny` | `ask_user` | `allow` | `let_harness_decide` | Hook failure |
| --- | --- | --- | --- | --- | --- |
| Claude Code | PreToolUse `deny` | PreToolUse `ask`; headless it is a deny. Any PermissionRequest hook can approve it interactively. | PreToolUse `allow`. Loses to native ask and deny rules and to protected paths. | no output | `onFailure: "block"` blocks non-zero exits, timeouts, crashes and invalid values, but not unparseable stdout on exit 0. |
| Codex | PreToolUse `deny` | none: deny with "a human must run this" | none from PreToolUse. PermissionRequest `allow` approves an interactive prompt or an `auto_review` request; nothing allows headless without `auto_review`. | no output | Fail-open on every failure. |
| agy | `deny` | `force_ask`; headless auto-denied. Runs under `--dangerously-skip-permissions`, which the hook cannot see. | `auto_approve`; loses to explicit ask and deny rules. | no output | Fail-closed on every failure; strict output parsing. |
| OpenCode | `permission.evaluate` `effect = "deny"`, or throw | `effect = "ask"`; `opencode run` rejects. `--auto` approves it, which the hook cannot see. | `effect = "allow"`; loses only to a configured deny. | leave `effect` | A throwing hook blocks; a plugin that fails to load is skipped and fails open. |
| pi | `{ block: true }` | `ctx.ui.confirm` with a timeout, blocked unless `true`; no UI gives `false` | return nothing | return nothing | A throwing handler blocks; a failed load stops pi. |

The "to verify" items from the plan:

- Claude `onFailure: "block"`: exists and works, except for exit 0 with unparseable output (probed C12, C13).
- Claude headless `ask`: denied with the reason (probed C04).
- Codex `auto_review` interplay: PermissionRequest fires under it and its `deny` wins (probed X06b, X10, X24); its
  `allow` skips the reviewer in an app-server turn (probed X22), and in `codex exec` that is unverified.
- Codex `write_stdin`: bypasses hooks (probed X14).
- agy headless `force_ask`: auto-denied (probed A02, A04), but runs under `--dangerously-skip-permissions` (probed
  A09).
- OpenCode hook view: `shell.create.before` sees the real command, `cwd` and shell; `permission.evaluate`, the only
  hook that can allow or ask, does not (probed O01, O11).
- pi RPC `hasUI`: true with or without a human behind the client (probed P03, P05); an unanswered dialog waits
  forever without a timeout (probed P05).

## What this changes in the design

- **Codex cannot enforce hellnah at all.** Every hook failure fails open, `ask` is unsupported, `allow` needs
  PermissionRequest, and `write_stdin` lets any interactive program started through `exec_command` run what it is
  fed. Only `always_deny` holds, and only for the command text the model passes first. Codex keeps execpolicy and
  its sandbox as the enforcing layer; hellnah there is advisory plus deny. Starting an interpreter or shell with no
  script (`sh`, `bash`, `python`, `node`, a REPL) must be an opaque execution, and under Codex the policy should ask
  for it, which there means deny.
- **`ask_user` is not a hard ask anywhere except pi with a timeout.** Claude's can be approved by any
  PermissionRequest hook; agy's `force_ask` runs under `--dangerously-skip-permissions`; OpenCode's `ask` runs under
  `--auto`; Codex has none. The plan's "No safety model may approve instead" holds only if the dotfiles never install
  an approving PermissionRequest hook for calls hellnah asks about, and never run agy with the skip flag or OpenCode
  with `--auto`.
- **Claude's fail-closed setup needs the binary's help.** `onFailure: "block"` plus a binary that exits non-zero on
  every internal error, never prints partial JSON, and answers within the configured timeout.
- **Workspace roots differ.** Claude reports only `cwd` and `CLAUDE_PROJECT_DIR`, not `--add-dir` directories;
  Codex only `cwd`; agy reports `workspacePaths`; OpenCode and pi report the plugin's location and `cwd`. The
  `workspace` location must be built per harness, and for Claude it misses added directories unless hellnah reads
  them from settings.
- **The dialect is fixed in practice but never named.** Claude, agy and pi run bash here; Codex ran `/bin/bash -lc`
  even with `SHELL=/bin/sh`; OpenCode names `/bin/bash` in `shell.create.before`. The plan's per-candidate walk
  stays, but only OpenCode tells the hook which shell runs.
- **OpenCode needs a two-hook adapter.** Decide from `tool.execute.before` (or throw from `shell.create.before`)
  and answer in `permission.evaluate`, matched by tool call id. The plugin is TypeScript that spawns the binary, and
  a plugin load failure leaves OpenCode unguarded.
- **agy must be installed globally**, since workspace hooks are skipped before trust.
