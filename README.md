<h1 align="center">hellnah</h1>

<p align="center">A permission hook that reads what an agent's commands do.</p>

<p align="center">
    <a href="#decisions">Decisions</a> · <a href="#install">Install</a> ·
    <a href="#example">Example</a> · <a href="#the-policy">Policy</a> ·
    <a href="https://romnn.github.io/hellnah/">Documentation</a>
</p>

<p align="center">
    <a href="https://github.com/romnn/hellnah/actions/workflows/build.yaml"
        ><img
            alt="build status"
            src="https://img.shields.io/github/actions/workflow/status/romnn/hellnah/build.yaml?branch=main&label=build"
    /></a>
    <a href="https://github.com/romnn/hellnah/actions/workflows/test.yaml"
        ><img
            alt="test status"
            src="https://img.shields.io/github/actions/workflow/status/romnn/hellnah/test.yaml?branch=main&label=test"
    /></a>
    <a href="https://deps.rs/repo/github/romnn/hellnah"
        ><img alt="dependency status" src="https://deps.rs/repo/github/romnn/hellnah/status.svg"
    /></a>
    <a href="https://docs.rs/hellnah-engine"
        ><img alt="docs.rs" src="https://img.shields.io/docsrs/hellnah-engine/latest?label=docs.rs"
    /></a>
    <a href="https://crates.io/crates/hellnah"
        ><img alt="crates.io" src="https://img.shields.io/crates/v/hellnah"
    /></a>
</p>

`hellnah` reads every shell command and file-tool call a coding agent wants to make, works out what
it would do (the files it touches, the programs it starts, whether a `git push` forces), and
denies, asks you, or allows it by your policy. When it cannot tell what a command does, it stays
out of the way and the agent's own permission rules decide.

> `git push --force origin main`<br />
> hell-nah! 🙅

**Good for**

- Rules about what a command does, not how it is spelled: `git -C repo push -f`,
  `bash -c 'git push --force'` and `timeout 60 git push origin +main` are all force pushes.
- Holding back the few things an agent should not do alone, such as rewriting shared history,
  deleting outside the project or reading secrets, while everything else runs as before.
- Policies you can test: every rule carries examples, and a corpus of real calls proves the whole
  policy before it is deployed.

**Not for**

- Sandboxing. `hellnah` decides before a call runs; it does not watch what the call does. Use the
  harness's sandbox, a container or a VM for that.

## Decisions

`hellnah` asks its questions in this order, and the first "yes" decides:

<p align="center">
    <picture>
        <source
            media="(max-width: 600px) and (prefers-color-scheme: light)"
            srcset="https://raw.githubusercontent.com/romnn/hellnah/main/docs/screenshots/decisions-narrow-light.svg"
        />
        <source media="(max-width: 600px)" srcset="https://raw.githubusercontent.com/romnn/hellnah/main/docs/screenshots/decisions-narrow.svg" />
        <source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/romnn/hellnah/main/docs/screenshots/decisions-light.svg" />
        <img
            width="85%"
            alt="The path of a call: `hellnah` reads it, then asks whether a deny rule, an ask rule or an allow rule decides it, and otherwise leaves it to Claude Code, with what each decision does."
            src="https://raw.githubusercontent.com/romnn/hellnah/main/docs/screenshots/decisions.svg"
        />
    </picture>
</p>

When `hellnah` cannot be sure a rule applies, that rule decides nothing, and the call is never
allowed. The [decisions page](https://romnn.github.io/hellnah/docs/decisions/) has the same diagram
for Codex, OpenCode, agy and pi, where some decisions differ. Codex's hook cannot ask, for one, so an
ask is a deny there.

## Install

Pick one:

```bash
# With Homebrew
brew install --cask romnn/tap/hellnah

# From source, which compiles it and takes a few minutes
cargo install --locked hellnah
```

It works with Claude Code, Codex, OpenCode, agy and pi. A call `hellnah` is not sure about goes on
to the harness's own permission rules, so keep them in place.

## Example

1. **Write your rules** in `~/.config/hellnah/`:

    - `*.toml`: the rules, as in [`policy/default.toml`](policy/default.toml).
    - `corpus/*.toml`: the calls each rule must decide, as in [`policy/corpus/`](policy/corpus).

    An empty `rules.toml` is enough to start, and leaves every call to your harness.

> [!TIP]
> <details>
> <summary><strong>Let your agent help you define rules and build a corpus</strong>, with a
> prompt to paste</summary>
> <br />
>
> Paste this into the coding agent you use:
>
> ```markdown
> Find the session history of the coding agents I use on this machine, such as
> Claude Code, Codex, OpenCode, agy or pi, and collect the shell commands the
> agent ran and the files it read or wrote, each with its working directory, the
> session's project directory, and the session's `HOME` and `PATH`. Pick the
> ones whose outcome I care about, such as deleting, pushing, rewriting history,
> reading secrets or writing outside the project, and a few harmless
> look-alikes. Write them as `hellnah` corpus files in
> `~/.config/hellnah/corpus/`, one file per project or theme, with what I want
> for each: `deny`, `ask`, `allow` or `harness`. Then
> write the rules in `~/.config/hellnah/` that give those decisions, using
> https://github.com/romnn/hellnah/tree/main/policy as a reference, and run
> `hellnah test` until every case holds. Replace tokens, passwords and other
> secrets in a command with made-up values. Ask me where you are unsure.
> ```
>
> </details>

2. **Check it.** `hellnah test` runs every rule example and every corpus case, and names each one
   that fails:

    ```bash
    hellnah test
    ```

3. **Register it in log-only mode.** The hook answers nothing and writes what it would have
   answered, one JSON line per call, so your sessions run as before. The mode is a setting in the
   policy, so the hook's command never changes:

    ```toml
    [settings]
    log = "~/.local/state/hellnah/decisions.jsonl"

    [settings.claude]
    mode = "log_only"
    ```

   Add `log` to the policy's one `[settings]` table, which the example policy already has, and
   give each harness you register its own table: `[settings.codex]`, `[settings.agy]`,
   `[settings.opencode]` or `[settings.pi]`. A harness without one is answered from the first
   call. For Claude Code, add the hook to `~/.claude/settings.json`:

    ```json
    {
      "hooks": {
        "PreToolUse": [
          {
            "matcher": "Bash|PowerShell|Read|Write|Edit|MultiEdit|NotebookEdit|Grep|Glob|LS",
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

> [!TIP]
> <details>
> <summary><strong>Codex</strong>, with its config</summary>
> <br />
>
> Add the hook to `~/.codex/config.toml`, first among the `PreToolUse` hooks, since Codex keys a
> hook's trust by its place in the list. Then start Codex and trust it under `/hooks`, as once more
> when you replace an older registration that passed `--log-only`:
>
> ```toml
> [[hooks.PreToolUse]]
> matcher = "^(Bash|apply_patch|webrun|mcp__.*)$"
>
> [[hooks.PreToolUse.hooks]]
> type = "command"
> command = "hellnah hook codex"
> ```
>
> </details>
>
> <details>
> <summary><strong>OpenCode</strong>, with its plugin</summary>
> <br />
>
> Copy the plugin into `~/.config/opencode/plugins/`:
>
> ```bash
> mkdir -p ~/.config/opencode/plugins
> curl -fsSL -o ~/.config/opencode/plugins/hellnah.ts \
>   "https://raw.githubusercontent.com/romnn/hellnah/v$(hellnah --version | cut -d' ' -f2)/integrations/opencode/hellnah.ts"
> ```
>
> A `hellnah` built from a checkout takes the plugin from that checkout instead, `integrations/opencode/hellnah.ts`.
>
> </details>
>
> <details>
> <summary><strong>agy</strong>, with its config</summary>
> <br />
>
> Add the hook to the global `~/.gemini/config/hooks.json`, since agy skips a workspace's hooks
> until you trust the workspace:
>
> ```json
> {
>   "hellnah": {
>     "PreToolUse": [
>       {
>         "matcher": "run_command|read_file|write_file|edit_file|search_web|call_mcp_tool",
>         "hooks": [
>           {
>             "type": "command",
>             "command": "hellnah hook agy"
>           }
>         ]
>       }
>     ]
>   }
> }
> ```
>
> </details>
>
> <details>
> <summary><strong>pi</strong>, with its extension</summary>
> <br />
>
> Copy the extension into `~/.pi/agent/extensions/`:
>
> ```bash
> mkdir -p ~/.pi/agent/extensions
> curl -fsSL -o ~/.pi/agent/extensions/hellnah.ts \
>   "https://raw.githubusercontent.com/romnn/hellnah/v$(hellnah --version | cut -d' ' -f2)/integrations/pi/hellnah.ts"
> ```
>
> A `hellnah` built from a checkout takes the plugin from that checkout instead, `integrations/pi/hellnah.ts`.
>
> </details>

4. **Turn it on.** Once the log looks right, remove the harness's `mode` line from the policy. The
   next call is answered, and the hook stays as it is. Once the harness's own permission rules are
   gone too, never put it back in log-only mode, which would leave it with no rules at all.

[Getting started](https://romnn.github.io/hellnah/docs/getting-started/) goes through each step,
and [log-only mode](https://romnn.github.io/hellnah/docs/log-only/) shows how to read the log.

## The policy

Every `*.toml` file in `~/.config/hellnah/` is part of the policy. A rule names what it is about,
when it applies, its answer, the reason the agent reads, and examples that prove it:

```toml
[let]
writable_roots = ["~/.cache/**"]

# Ask before a hard reset, however it is spelled.
[[rule]]
command = "git reset"
when = "git.hard"
then = "ask"
reason = "A hard reset discards uncommitted work."
examples = [
  { command = "git reset --hard", expect = "ask" },
  { command = "git reset origin/main --hard", expect = "ask" },
  { command = "git reset --soft HEAD~1", expect = "harness" },
]

# Ask before any program changes files outside the project.
[[rule]]
access = ["write", "delete"]
when = "outside(workspace, tmp, writable_roots)"
then = "ask"
reason = "This changes files outside the workspace."
examples = [
  { command = "rm -rf ../x", expect = "ask" },
  { command = "echo hi > ~/notes.txt", expect = "ask" },
]
```

The corpus in `~/.config/hellnah/corpus/` holds real calls and the answer each must get:

```toml
[[scenario]]
cwd = "/home/me/dev/app"
workspace = "/home/me/dev/app"
home = "/home/me"
path = "/usr/bin:/bin"
examples = [
  { command = "git push --force origin main", expect = "deny" },
  { command = "rm -rf ../other-app", expect = "ask" },
  { access = "read", path = "/home/me/.ssh/id_ed25519", expect = "ask" },
]
```

[Writing a policy](https://romnn.github.io/hellnah/docs/policy/) covers locations, facts and every
rule field, [commands `hellnah` reads](https://romnn.github.io/hellnah/docs/commands/) lists the facts
each program has, and [testing a policy](https://romnn.github.io/hellnah/docs/testing/) shows how to
build a corpus from your own sessions.

## License

MIT
