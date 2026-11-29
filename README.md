## hellnah

[<img alt="build status" src="https://img.shields.io/github/actions/workflow/status/romnn/hellnah/build.yaml?branch=main&label=build">](https://github.com/romnn/hellnah/actions/workflows/build.yaml)
[<img alt="test status" src="https://img.shields.io/github/actions/workflow/status/romnn/hellnah/test.yaml?branch=main&label=test">](https://github.com/romnn/hellnah/actions/workflows/test.yaml)
[![dependency status](https://deps.rs/repo/github/romnn/hellnah/status.svg)](https://deps.rs/repo/github/romnn/hellnah)
[<img alt="docs.rs" src="https://img.shields.io/docsrs/hellnah-engine/latest?label=docs.rs">](https://docs.rs/hellnah-engine)
[<img alt="crates.io" src="https://img.shields.io/crates/v/hellnah">](https://crates.io/crates/hellnah)

```console
$ git push --force origin main
hell nah.
```

Allows when it's sure, asks when it isn't.

hellnah reads every shell command a coding agent wants to run and works out what it would do: the
files it reads and writes, the programs it starts, the code it downloads. It checks that against
your policy and denies, asks you, or allows. When it cannot tell what a command does, it stays out
of the way and the agent's own permission rules decide.

### Get started

1. **Install it.** Pick one:

   ```bash
   # With Homebrew
   brew install --cask romnn/tap/hellnah

   # From source, which compiles it and takes a few minutes
   cargo install --locked hellnah
   ```

2. **Start from the example.** Copy [`policy/default.toml`](policy/default.toml) and
   [`policy/corpus/`](policy/corpus) into `~/.config/hellnah/`. They are a working policy and the
   cases that prove it, to adapt or to look things up in.

3. **Build a corpus from your own sessions.** Writing down what should happen is easier than
   writing rules, and your agent can do most of it. Ask it something like:

   > Go through my Claude Code session transcripts in `~/.claude/projects/` and collect the shell
   > commands and file reads and writes the agent made, each with its working directory, the
   > session's project directory, and the session's `HOME` and `PATH`. Pick the ones whose outcome I care about, such as deleting,
   > pushing, rewriting history, reading secrets or writing outside the project, and a few
   > harmless look-alikes. Write them as hellnah corpus files in `~/.config/hellnah/corpus/`, one
   > file per project or theme, with what I want for each: `always_deny`, `ask_user`, `allow` or
   > `let_harness_decide`. Replace tokens, passwords and other secrets in a command with made-up
   > values. Ask me where you are unsure.

4. **Tune your rules until the corpus passes.** `hellnah test` runs every rule example and every
   corpus case and names each one that comes out differently. Run it in CI too.

5. **Turn on the hook.** Add it to `~/.claude/settings.json`:

   ```json
   {
     "hooks": {
       "PreToolUse": [
         {
           "matcher": "Bash|Read|Write|Edit|MultiEdit",
           "hooks": [{ "type": "command", "command": "hellnah hook claude", "onFailure": "block" }]
         }
       ]
     }
   }
   ```

   `onFailure: "block"` makes a crash or timeout block the call instead of letting it through.

   To try a policy beside the controls you already have, register it in log-only mode instead:

   ```json
   { "type": "command", "command": "hellnah hook claude --log-only ~/.local/state/hellnah/decisions.jsonl", "onFailure": "continue" }
   ```

   It answers nothing and always exits with status 0, so every call goes on as before, and
   appends what it would have answered to the file: one JSON object for each call of a tool it
   reads, with the session and tool-call ids that find the call in the session's transcript.
   `onFailure: "continue"` keeps a crash or timeout from blocking the call.

### The corpus

Each `*.toml` file in `corpus/` beside the policy holds one or more scenarios. A scenario states
what the hook is told about each call, and the files that exist, then lists its cases, one per
line. A case can replace any scenario field, such as its working directory. Nothing is assumed:
a field left out is one the harness did not report, and nothing runs, so the paths need not
exist.

```toml
[[scenario]]
cwd = "/home/me/dev/app"
workspace = "/home/me/dev/app"
home = "/home/me"
path = "/usr/bin:/bin"
cases = [
  { command = "git push --force origin main", expect = "always_deny" },
  { command = "rm -rf ../other-app", expect = "ask_user" },
  { command = "rm -rf target", expect = "let_harness_decide", cwd = "/home/me/dev/app/crates/core" },
  { read = "/home/me/.ssh/id_ed25519", expect = "ask_user" },
]
```

[docs/plan.md](docs/plan.md#corpus) describes every field.

### The policy

Every `*.toml` file in `~/.config/hellnah/` is part of the policy. Each rule names a decision, the
command it covers, a reason the agent sees, and examples that prove it:

```toml
[[rule]]
decision = "ask_user"
run = "git reset"
if_any = ["hard"]
reason = "A hard reset discards uncommitted work."
match = ["git reset --hard", "git reset origin/main --hard"]
not_match = ["git reset --soft HEAD~1"]
```

### Claude Code's shell snapshot

Before each Bash command, Claude Code sources a snapshot of your interactive shell, from
`~/.claude/shell-snapshots/` (or `$CLAUDE_CONFIG_DIR/shell-snapshots/`). A function or alias
there can stand in for any program, so `hellnah hook claude` reads every snapshot in that
directory and treats a call to a name one of them defines as opaque: it leaves the call to the
harness, unless the command itself defines that function or skips functions with `command`.

Claude Code's own `find`, `grep`, `rg` and `pkill` wrappers pass their arguments on to the
program of the same name, or to the copy Claude Code embeds, so they are read as that program.
Yours replace them only for `rg`, which Claude Code defines when you have none.

The hook payload does not say which snapshot a call sources, so every snapshot counts. That is a
practical reading, not a proof, and it misses:

- a function or alias that no snapshot in the directory holds, such as one Claude Code has not
  yet written down on a session's first command, or a snapshot hellnah cannot read;
- a zsh global alias, which can stand anywhere in a command, not only as its name;
- the snapshot's `PATH`, which the command runs with: hellnah finds programs on the hook's own
  `PATH`, which Claude Code usually shares;
- shell options the snapshot sets.

### License

MIT
