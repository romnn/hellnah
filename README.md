# hellnah

```console
$ git push --force origin main
hell nah.
```

Allows when it's sure, asks when it isn't.

hellnah reads every shell command a coding agent wants to run and works out what it would do: the
files it reads and writes, the programs it starts, the code it downloads. It checks that against
your policy and denies, asks you, or allows. When it cannot tell what a command does, it stays out
of the way and the agent's own permission rules decide.

## Install

```bash
cargo install --git https://github.com/romnn/hellnah hellnah
```

## Use it with Claude Code

Add the hook to `~/.claude/settings.json`:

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

## Write a policy

The policy lives in `~/.config/hellnah/`, and every `*.toml` file there is part of it. Each rule
names a decision, the command it covers, a reason the agent sees, and examples that prove it:

```toml
[[rule]]
decision = "ask_user"
run = "git reset"
if_any = ["hard"]
reason = "A hard reset discards uncommitted work."
match = ["git reset --hard", "git reset origin/main --hard"]
not_match = ["git reset --soft HEAD~1"]
```

[`policy/default.toml`](policy/default.toml) is a full example to copy and adapt. Check that every
example still holds:

```bash
hellnah test
```

## License

MIT
