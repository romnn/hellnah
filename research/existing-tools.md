# Existing tools

A survey of tools that decide whether a coding agent may run a shell command, made on 2026-11-26.
Three searches covered Rust, Go and Zig, and agent-specific hooks in any language. They read READMEs,
manifests and some source through the web, and installed or ran nothing. Star counts and dates are
from that day.

A claim marked "unverified" comes from a README or a search summary, not from reading the source.
Verify it before relying on it. Reddit could not be searched.

## The bar

Each tool was judged against six criteria:

1. **Parser.** A real shell parser, not regexes or splitting on the raw string. It must handle `&&`,
   `||`, `;`, `|`, subshells, `$(…)`, backticks and heredocs.
2. **Wrappers.** It sees through wrappers recursively. That covers `VAR=1` prefixes, `env`,
   `timeout`, `nice`, `nohup`, `time`, `sudo`, `xargs`, and `bash -c`, `sh -c` and `eval` strings,
   which it parses again. It also covers `find -exec` and `git -C`/`-c`.
3. **Semantics.** It matches flags in any position, with aliases (`-f` and `--force`), bundled short
   flags (`-rf`), argument globs, env vars and redirect targets.
4. **Unknowns.** It is conservative about what it cannot resolve: `$VAR`, globs and parse errors.
5. **Tests.** Every rule carries positive and negative examples, checked when the policy loads.
6. **Harnesses.** It works with Claude Code, Codex, Gemini or Antigravity, OpenCode and pi.

**Measured against our corpus.** [eval/README.md](eval/README.md) has the full results; the
claims below come from READMEs.

| Tool | Dangerous allowed | Key measured finding |
| --- | --- | --- |
| cc-safety-net | 0 | the only path-aware tool; misses unresolvable command words and `--force-with-lease` |
| dcg | 0 | denies every `rm -rf`, including inside the workspace; misses `--forc` and `=git` |
| nah | 0 | allows everyday commands; asks on every delete; denies secret reads |
| cc-bash-guard | 0 | literal-only denies, and every wrapped variant falls to its catch-all ask |
| longline | 2 | allows `git checkout -- .` and `cat $HOME/.ssh/…`; asks rather than deny for many root deletes |
| rippy | 6 | allows every secret read; otherwise robust |
| tool-gates | 6 | allows secret reads; `\rm -rf /` escapes its deny |
| cc-toolgate | 9 | allows `command git push --force` and `find / -delete` |
| agent-permissions | 10 | allows `find / -delete`, `mv ../`, and secret reads |

safe-chains only approves, and mmi asks about everything by default, so neither gives a useful
signal on its own.

**No tool meets all six.** No tool does:

- flag matching that understands position, aliases and bundled short flags;
- conservative handling of unresolved globs, and of `$VAR` used as a path;
- path-aware decisions, such as a delete inside the workspace against one outside it;
- inline examples per rule, checked against the whole policy rather than the one rule;
- one policy with identical, verified behavior across harnesses.

## Candidates to test hands-on

### longline (Rust)

- **Repository:** <https://github.com/devinbarry/longline>
- **Status:** MIT, 6 stars, 694 commits, v0.21.3, last pushed 2026-10-09.
- **Parser:** tree-sitter-bash produces a CST, which longline maps to a typed `Statement` enum. It
  handles pipelines, `&&`, `||`, `;`, subshells, `$(…)` and backticks.
- **Wrappers:** it treats `env`, `timeout`, `nice`, `nohup`, `strace`, `time`, `uv run`, `command`
  and `builtin` as transparent. It extracts the inner command of `find -exec` and `xargs`. It parses
  `bash -c` and `sh -c` strings again "when the inner string is safe".
- **Unknowns:** unknown or unparseable constructs become `Opaque` nodes and get ask, failing closed.
  Deny is kept for a short list, such as `rm -rf /` and `mkfs`. An optional AI judge can upgrade an
  ask to an allow.
- **Tests:** more than 2,300 golden YAML cases in `tests/golden/`, each a command with its expected
  decision. Rules carry no examples of their own.
- **Harnesses:** a PreToolUse hook for Claude Code and Codex.
- **Unverified:** `sudo`, `eval`, `git -C` and heredocs.

It is the strongest Rust base, and the first to test.

### safe-chains (Rust)

- **Repository:** <https://github.com/michaeldhopkins/safe-chains>
- **Status:** Apache-2.0 or MIT, 16 stars, 1,765 commits, crate 0.243.5 released 2026-11-26.
- **Parser:** a hand-written winnow grammar, verified in `src/cst/parse.rs`. It builds `Script`,
  `Stmt`, `Pipeline`, `Cmd`, `Word` and `Redir` types. It handles `&&`, `||`, `;`, `|`, subshells,
  brace groups, `$( )`, `<( )`, backticks, heredocs and here-strings. It parses `for`, `while` and
  `if` recursively. It has budget and depth guards. A heredoc body that does not parse fails closed.
- **Wrappers:** defined as data, one TOML table per wrapper, such as
  `commands/wrappers/timeout.toml` with its standalone and valued flags and `positional_skip = 1`.
  It covers `nice`, `time`, `dotenv` and `jai`.
- **Semantics:** one TOML table per command lists the allowed flags and the flags that take a value.
- **Unknowns:** an unknown command falls through to the normal prompt.
- **Harnesses:** a Claude Code hook, an OpenCode plugin, a CLI and an MCP server.
- **Gaps:** it only approves or falls through, and never denies. `sudo`, `env`, `xargs`, `bash -c`,
  `eval`, `find -exec` and `git -C` are unverified.

Worth taking: wrappers and command flags as data tables.

### cc-toolgate (Rust)

- **Repository:** <https://github.com/butterflyskies/cc-toolgate>
- **Status:** Apache-2.0 or MIT, 2 stars, 25 commits.
- **Parser:** a full tree-sitter-bash AST, checked part by part. It evaluates `$(…)` and backticks
  recursively.
- **Floors:**
  - `xargs`, `parallel`, `env`, `nohup`, `nice`, `timeout`, `time`, `watch`, `strace` and `ltrace`
    have an allow floor;
  - `sudo`, `su`, `doas` and `pkexec` have an ask floor;
  - the stricter of the floor and the inner command's decision wins.
- **Redirects:** a redirect that could write to a file raises an allowed command to ask.
- **Unknowns:** an unrecognized command gets ask.
- **Tests:** one-line integration cases such as `decision_test!(ask_rm, "rm -rf /tmp", Ask)`.
- **Gaps:** Claude Code only.

Worth taking: floors, and redirect writes as an escalation.

### cc-safety-net (TypeScript)

- **Repository:** <https://github.com/kenryu42/cc-safety-net>
- **Status:** MIT, 2,107 stars, v2.8.3, active.
- **Parser:** its own POSIX parser in `src/core/shell/posix.ts`, with no dependency. It reports a
  parse status of partial, invalid or limited, which feeds the policy. It nests `$(…)`, `<(…)` and
  backticks.
- **Harnesses:** 16 CLIs, including Claude Code, Codex, Gemini CLI, OpenCode and pi.
- **Gaps:** its backtick scan has no quote tracking. Its re-parse of `bash -c` is unverified. Rules
  carry no examples of their own.

It is the most widely used real-parser tool.

### pi-permission-system (TypeScript, pi only)

- **Repository:** <https://github.com/gotgenes/pi-packages>, under `packages/pi-permission-system`.
- **Status:** MIT, v5.18.1.
- **Parser:** tree-sitter-bash. It takes units from the parse, including those nested inside
  substitutions and subshells.
- **Wrappers:** opaque payloads (`bash -c`, `eval`) and indirection (`sudo`, `env`, `xargs`,
  `find -exec`) are raised from allow to ask.
- **Unknowns:** zero units, or a subtree that does not parse, gets ask. Only rules deny.
- **Gaps:** matching is globs, such as `"rm -rf *": "deny"`.

It is the best existing reference for pi.

## Worth borrowing from

### rippy (Rust)

- **Repository:** <https://github.com/mpecan/rippy-cli>, a Rust port of Dippy.
- **Status:** MIT, 7 stars.
- **Parser:** rable, a pure-Rust bash parser.
- **Semantics:** TOML rules on command, subcommand, flags and arguments.
- **Flag aliases:** it learns them from each tool's help output, through `rippy discover`.
- **Unknowns:** an unknown command, `$VAR` or a function definition gets ask.

It has the best matching design found.

### Codex execpolicy (Rust, built into Codex)

- **Repository:** <https://github.com/openai/codex>, under `codex-rs/execpolicy`.
- **Rules:** Starlark `prefix_rule(pattern, decision, justification, match, not_match)`, with
  decisions allow, prompt or forbidden. Tokens match in order. The strictest matched decision wins.
- **Tests:** `match` and `not_match` examples are validated when the policy loads. Codex is the
  only tool that does this.
- **Shell handling:** `codex-rs/shell-command/src/bash.rs` uses tree-sitter-bash. It accepts only
  plain word commands joined by `&&`, `||`, `;` and `|`, and refuses subshells, `$( )`, backticks,
  redirects and heredocs. It unwraps exactly one level of `bash`, `sh` or `zsh -c`/`-lc`.
- **What we measured:**
  - `codex execpolicy check` loaded a 47 KB rules file in about 10 ms;
  - `git push --force` matched the forbidden rule;
  - `timeout 5 git push --force` and `FOO=1 git stash list` matched nothing.

Worth taking: inline examples per rule, as a minimum.

### Gemini CLI policy engine (TypeScript, built in)

- **Repository:** <https://github.com/google-gemini/gemini-cli>, in
  `packages/core/src/utils/shell-utils.ts` and `packages/core/src/policy/policy-engine.ts`.
- **Parser:** web-tree-sitter with tree-sitter-bash. It checks every split subcommand again, and
  denies the whole command if any part is denied.
- **Wrappers:** `extractWrappedShellCommands` covers `sh`, `bash` and `zsh` with `-c` and `-lc`,
  plus `eval`, `env`, `sudo`, `timeout`, `xargs` and `watch`. This is the most complete wrapper list
  verified in any harness.
- **Unknowns:** a parse failure falls to the default decision, which is ask, or deny when nothing
  can prompt. YOLO mode allows unparseable input.

### nah

- **Repository:** <https://github.com/manuelschipper/nah>
- **Status:** MIT, 494 stars. The searches disagree on whether it is Python or Rust.
- **Approach:** it parses tool calls into typed effects and never approves anything itself.
  Unclassified calls go to the harness's own permission flow, which is our `let_harness_decide`.
- **Tests:** each guard has three tested examples.
- **Harnesses:** Claude Code, Codex, Cursor, pi, OpenCode and others.

### claude-hooker (Zig)

- **Repository:** <https://github.com/mattsta/claude-hooker>
- **Status:** 1 star, no license detected.
- **Parser:** a hand-written lexer; the README says "the `tokens` pattern is not a shell parser".
- **Tests:** a `tests` block in the rule file with must-catch and must-not-catch cases, 519 of them
  shipped. The installer aborts if any fail.
- **Gaps:** it fails open on an unreadable config.

Worth taking: its corpus, and refusing to install on a failing test.

### sh-guard (Rust)

- **Repository:** <https://github.com/aryanbhosale/sh-guard>
- **Status:** GPL-3.0, 30 stars, last pushed 2026-06-13.
- **Approach:** AST-based risk scoring.
- **License:** GPL-3.0 means vendoring it or depending on it makes hellnah GPL. Use it as a design
  reference, or run it as a separate program to compare decisions against in tests.

The idea we want: a risk scorer for commands no rule covers.

### Go and Zig tools

- **cc-bash-guard** (Go): <https://github.com/tasuku43/cc-bash-guard>
  - mvdan/sh; each rule carries a `test` block with allow, ask and deny matches plus `abstain`
    non-matches, checked by `verify`;
  - unsupported shell shapes fail closed;
  - few wrappers; Claude Code only.
- **agent-permissions** (Go): <https://github.com/Sothatsit/agent-permissions>
  - mvdan/sh, and it denies the whole command if any AST node is unrecognized;
  - the broadest wrapper list: `bash -c`, `sh -c`, `eval`, `find -exec`, `xargs`, `timeout`, `env`
    and `sudo`, plus git, docker and podman options before the subcommand;
  - Claude Code only; its README calls it "early".
- **mmi** (Go): <https://github.com/dgerlanc/mmi>
  - unwraps `timeout`, `nice`, `env` and `VAR=` prefixes;
  - rejects `$(…)` and backticks;
  - rules carry no tests.
- **rein** (Go): <https://github.com/voravitl/rein>
  - mvdan/sh, and refuses dynamic command names;
  - catches `bash -c "git -C . push"`;
  - Claude Code, Codex and Antigravity.

## Not useful

These tools match with regexes, fail open, or both.

- **dcg**, destructive_command_guard (Rust, 6.4k stars):
  - matches with a `RegexSet`, using tree-sitter only for embedded scripts;
  - allows unparseable input by default;
  - its README admits the fallback regex misses `rm -fr`;
  - its license is unclear.
- **shellfirm** (Rust, 954 stars) and **tool-gate-hook** (Rust, 40 stars) both match with regexes.
  tool-gate-hook's README says "shell chaining isn't parsed".
- **tool-gates** (Rust) uses partial trees without checking for parse errors. Its Codex output can
  only deny.
- **claw-hooks** (Rust) can only deny, and its custom filters are regexes.
- **rtk**, **lean-ctx**, **cupcake**, **iota-policy**, **agent-policy-engine** and the Microsoft
  Agent Governance Toolkit either have no shell parsing or match globs on the raw string.
- **rulesync** generates permission files per harness and never evaluates a command (see
  [harness-permissions.md](harness-permissions.md)).

## Parsers

- **tree-sitter-bash** is used by Codex, Gemini CLI, longline, cc-toolgate and pi-permission-system.
  It recovers from errors and marks them, which fits "a parse error means ask".
- **brush-parser** (Rust, MIT) is the parser of brush, a bash-compatible shell, and gives a typed
  AST. The searches found no agent-policy project using it.
- **rable** (Rust) is used by rippy.
- **yash-syntax** (Rust) is GPL-3.0-or-later.
- **mvdan/sh** (Go) is the most battle-tested shell parser, and powers shfmt.
- **zsh:** no zsh parser has been evaluated yet.
