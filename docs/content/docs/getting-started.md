---
title: Getting started
description: Install hellnah, write your rules, register its hook in log-only mode, then let it answer every call.
weight: 1
---

# Getting started

This page takes you from installing `hellnah` to a hook that answers every call of your coding
agent. It takes about ten minutes, and nothing changes for your sessions until the last step.

`hellnah` works with Claude Code, Codex, OpenCode, agy and pi. A call `hellnah` is not sure about
goes on to the harness's own permission rules, so keep them in place until the last step says
which ones the policy replaces. pi has none, so there such a call runs.

## 1. Install it

Pick one:

```bash
# With Homebrew
brew install --cask romnn/tap/hellnah

# From source, which compiles it and takes a few minutes
cargo install --locked hellnah
```

## 2. Write your rules

`hellnah` reads its policy from `~/.config/hellnah/`:

- `*.toml`: the rules, as in the [example policy](https://github.com/romnn/hellnah/blob/main/policy/default.toml).
- `corpus/*.toml`: the calls each rule must decide, as in the
  [example corpus](https://github.com/romnn/hellnah/tree/main/policy/corpus).

An empty `rules.toml` is enough to start, and leaves every call to your harness. Without any
`*.toml` file there, the hook denies every call until you add one.

The example policy denies force pushes and deleting the root or home directory, and asks before
discarding work, changing files outside the workspace, reading secrets, and running code from
outside the places the agent may write or from the network. [Writing a policy]({{< ref "policy.md" >}})
covers every rule field.

Your agent can do most of the work from your own sessions. Paste this into the coding agent
you use:

```markdown
Find the session history of the coding agents I use on this machine, such as
Claude Code, Codex, OpenCode, agy or pi, and collect the shell commands the
agent ran and the files it read or wrote, each with its working directory, the
session's project directory, and the session's `HOME` and `PATH`. Pick the
ones whose outcome I care about, such as deleting, pushing, rewriting history,
reading secrets or writing outside the project, and a few harmless
look-alikes. Write them as `hellnah` corpus files in
`~/.config/hellnah/corpus/`, one file per project or theme, with what I want
for each: `deny`, `ask`, `allow` or `harness`. Then
write the rules in `~/.config/hellnah/` that give those decisions, using
https://github.com/romnn/hellnah/tree/main/policy as a reference, and run
`hellnah test` until every case holds. Replace tokens, passwords and other
secrets in a command with made-up values. Ask me where you are unsure.
```

## 3. Check it

{{< command "hellnah test" >}}

`hellnah test` runs every rule's examples and every corpus case. Run it after each change to the
policy, and before you deploy one: a policy that fails to load denies every call `hellnah` decides,
in every harness, unless its `[settings]` load and put that harness in log-only mode.
[Testing a policy]({{< ref "testing.md" >}}) explains what it checks and how to read a failure.

## 4. Register it in log-only mode

In log-only mode `hellnah` answers nothing and appends what it would have answered to a file, so you
can compare it with what your sessions did. The mode and the file are settings in the policy, so the
hook's command never changes: turning log-only mode on or off is an edit to the policy, not to the
harness. Add them to the policy's one `[settings]` table, which the example policy already has:

```toml {title="~/.config/hellnah/default.toml", hl_lines=["2-5"]}
[settings]
log = "~/.local/state/hellnah/decisions.jsonl"

[settings.claude]
mode = "log_only"
```

Each harness has its own `[settings.<harness>]` table: `claude`, `codex`, `agy`, `opencode` and
`pi`. A harness without one is answered. `hellnah` logs every call it decides while `log` is set,
in log-only mode or not.

Then register the hook. If you registered it from an older version of this page, replace that
registration with the one below, since an older matcher misses tools `hellnah` has learned since;
Codex then asks you to trust the hook again.

{{< tabs group="harness" >}}
{{< tab name="claude" label="Claude Code" >}}
```json {title="~/.claude/settings.json"}
{
  "hooks": {
    "PreToolUse": [
      {
        "matcher": "Bash|PowerShell|Read|Write|Edit|MultiEdit|NotebookEdit|Grep|Glob|LS|WebFetch|WebSearch|mcp__.*",
        "hooks": [
          {
            "type": "command",
            "command": "hellnah hook claude",
            "onFailure": "block"
          }
        ]
      }
    ]
  }
}
```

`"onFailure": "block"` blocks the call when `hellnah` cannot run at all, such as when the binary is
missing.
{{< /tab >}}
{{< tab name="codex" label="Codex" >}}
```toml {title="~/.codex/config.toml"}
[[hooks.PreToolUse]]
matcher = "^(Bash|apply_patch|webrun|mcp__.*)$"

[[hooks.PreToolUse.hooks]]
type = "command"
command = "hellnah hook codex"
```

Put it first among the `PreToolUse` hooks: Codex keys a hook's trust by its place in the list, so a
hook added above it makes you trust it again. Then start Codex and trust the hook under `/hooks`.
Codex skips a hook until you trust it.
{{< /tab >}}
{{< tab name="opencode" label="OpenCode" >}}
Copy the plugin into OpenCode's plugin directory, from the release of the `hellnah` you
installed, since the two exchange answers by name:

```bash
mkdir -p ~/.config/opencode/plugins
curl -fsSL -o ~/.config/opencode/plugins/hellnah.ts \
  "https://raw.githubusercontent.com/romnn/hellnah/v$(hellnah --version | cut -d' ' -f2)/integrations/opencode/hellnah.ts"
```

A `hellnah` built from a checkout takes the plugin from that checkout instead, `integrations/opencode/hellnah.ts`.
{{< /tab >}}
{{< tab name="agy" label="agy" >}}
```json {title="~/.gemini/config/hooks.json"}
{
  "hellnah": {
    "PreToolUse": [
      {
        "matcher": "run_command|read_file|write_file|edit_file|search_web|call_mcp_tool",
        "hooks": [
          {
            "type": "command",
            "command": "hellnah hook agy"
          }
        ]
      }
    ]
  }
}
```

Use this global file, not a workspace's `.agents/hooks.json`, which agy skips until you trust the
workspace.
{{< /tab >}}
{{< tab name="pi" label="pi" >}}
Copy the extension into pi's extension directory, which pi loads at start, from the release of
the `hellnah` you installed:

```bash
mkdir -p ~/.pi/agent/extensions
curl -fsSL -o ~/.pi/agent/extensions/hellnah.ts \
  "https://raw.githubusercontent.com/romnn/hellnah/v$(hellnah --version | cut -d' ' -f2)/integrations/pi/hellnah.ts"
```

A `hellnah` built from a checkout takes the plugin from that checkout instead, `integrations/pi/hellnah.ts`.
{{< /tab >}}
{{< /tabs >}}

Work as usual for a while, then read the file. [Log-only mode]({{< ref "log-only.md" >}}) shows
what each line holds and how to find the calls where `hellnah` would have answered differently.

## 5. Turn it on

Once the log looks right, let `hellnah` answer: remove the harness's `mode` line, or set it to
`"answer"`. The next call is answered, with no change to the hook.

```toml {title="~/.config/hellnah/default.toml", hl_lines=[5]}
[settings]
log = "~/.local/state/hellnah/decisions.jsonl"

[settings.claude]
mode = "answer"
```

Then remove each of the harness's own command and tool rules that the policy now covers, allows
included, so the harness keeps little more than the hook registration, its sandbox and its own
prompt or reviewer.
Keep a rule for a call the hook leaves to the harness, such as agy's eager MCP tools or a tool
called from OpenCode's code mode, and one whose scope a tool rule cannot state, such as Claude
Code's `WebFetch(domain:example.com)`.
In Codex, an allow takes effect only through `approve_escalations`, its `PermissionRequest`
registration, and a session that sends the call to that hook, which plain `codex exec` does not for
a shell command, so keep Codex's own allows wherever those do not all hold.
Once you have removed rules, never put the harness back in log-only mode, since it would then lack
them.

A call the policy denies now stops with the rule's `reason`, which the agent reads. What an ask
or an allow does, and which calls each harness leaves to itself, depends on the harness;
[Decisions]({{< ref "decisions" >}}) shows it for each.

## Next

- [Writing a policy]({{< ref "policy.md" >}}) for every rule field.
- [Testing a policy]({{< ref "testing.md" >}}) to build a corpus from your own sessions.
