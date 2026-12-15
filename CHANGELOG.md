# Changelog

## Unreleased

- **A redirection that fails writes none of the redirections after it (#245).** The shell opens a command's redirections in order and stops at one that fails, so in `sort < unsorted.txt > manifest.txt || git restore -- manifest.txt`, the path where the input is missing opens no `manifest.txt`, and a rule on git's repository decides the `git restore` there, where the write left it unknown. A missing input still may be one an earlier step made, so the path where the redirections worked stays. A point with more paths than the walk follows merges those that differ only in what they changed, keeping apart the one that changed nothing, before it gives up.
- **`cd -` enters a known `$OLDPWD` (#244).** After `cd /w/a && cd /w/b`, `cd - && rm -rf build` deletes `/w/a/build`, and rules judge it so, where the directory was unknown. The shells a command starts, as `sh -c` or `timeout 1 sh -c`, get the `OLDPWD` its `cd`, `pushd` or `popd` set, and a `pushd -n` or `popd +1`, which may only edit the stack, leaves it unknown.
- **`gh pr -R "$repo" merge` and `tmux -L"agent-$task" kill-server` keep their subcommand (#243).** gh takes its repository option between `pr` and its subcommand as before it, and a short option whose attached value is unknown text, as in `-L"agent-$task"`, takes that value, so the subcommand's rule decides each, where they were left to the harness. `-L"$label"` may be `-L` alone, which takes the next word, so it still leaves the subcommand unknown. `cp` and `mv` read `-u` as the switch it is, so `cp -ut/w/archive report.txt` writes into `/w/archive`, where `-u` took `t/w/archive` as its value and the write went unseen.
- **`flag()` compares the known start of an attached value of unknown text (#242).** A rule on `flag("--namespace=prod")` or `flag("--namespace=")` no longer applies to `kubectl --namespace="team-${team}" get pods`, where it asked.
- **A push whose refspecs name their destinations is not forced by the remote's push mapping (#241).** git maps only a refspec without `:` through `remote.<name>.push`, so with a `+refs/heads/feat:refs/heads/main` mapping, `git push --force-with-lease=feat:<full id> origin feat:feat` forces only through its pinned lease and now asks, where it was denied, and `git push origin feat:refs/heads/feat` is a plain branch push.
- **A path pattern with a `.` or `..` component does not load (#236).** The paths a pattern is matched against are normalized, so `~/./release/**` or `~/a/../b/**` in a `[let]` list or in `programs` matched no path, with nothing to show it. The load now rejects such a pattern and names the spelling without the component.
- **Breaking for log readers: the four decisions have one name everywhere (#237).** The log's `decision` field, `hellnah replay`'s output, the answer the OpenCode and pi plugins read and the docs now say `deny`, `ask`, `allow` and `harness`, as a rule's `then` and an example's `expect` do, where they said `always_deny`, `ask_user`, `allow` and `let_harness_decide`. A filter on the log, such as `select(.decision == "ask")`, takes the new names. The plugins deny on any other answer, so install them from the binary's release, as the guides now do. A log line with an old name is counted as not replayable, as one from before #145 is.
- **The reference, ADR 2, a load message and the testing page say what hellnah does (#238).** `hellnah reference` and the reference page list tool rules among those that take `check()`, from the load's own check of each predicate. ADR 2 says a tool rule's `when` reads its input through checks, and that an undecided rule asks only when the call surely runs its command or tool and a branch it may take asks or denies, as the policy page does. A rule with `match` or `not_match` fails the load saying that a `match` entry expects the rule's own answer and a `not_match` entry `harness`. `hellnah test` names no call for a branch no example reaches, where it printed `""`, and the testing page shows what it prints.
- **A macro variable named like a `[let]` list or an enclosing macro's variable does not load (#235).** In `args.exists(branches, branches.matches("^release/"))` with a `[let]` list `branches`, the name stood for each argument and the list was never read. Such a variable now fails the load as one named like a built-in name does.
- **A policy that negates `inside()` or `outside()` does not load (#233).** The two are not each other's negation: an effect touches the name as written, the file it leads to and what is below it, and each holds when any of them matches, so `!inside(workspace)` missed a link in the workspace that leads out, which `outside(workspace)` catches. The load now rejects either under a `!`, with a message naming the other predicate.
- **A Codex `webrun` call hellnah cannot account for is denied (#234).** A field hellnah does not know, such as a `max_results` the model added, or an operation in another shape, such as an `open` that is no list, left the call to Codex unanswered, so a rule on `web:search` or `web:fetch` was skipped. Such a call is now denied, naming the field.
- **The steps after a `cd` into a directory the snapshot lacks are decided (#231).** Such a `cd` may enter a directory an earlier step made without naming it, as `git clone URL`, an archive or a build does, so it now forks into a path where it worked and one where it failed. `make build && cd dist && git push -f origin main` and `git clone URL && cd b && git push --force` now deny, where the force push went unseen and, with allows for the other steps, the command was allowed.
- **A quoted value of unknown text before the subcommand keeps the subcommand known (#232).** `git -C "$REPO" push --force`, `git --work-tree="$w" clean -fd`, `gh -R "$repo" pr merge 1 -d` and `timeout "$t" sudo ls` now get the deny their subcommand's rule gives, where they were left to the harness: a double-quoted or attached value is one word, so the words after it are known, while the value itself stays unknown, and so do the paths an unknown `--work-tree` places. An unquoted `$x` may be no word or several, so it still leaves the subcommand unknown. gh reads `-R` and `--repo` before its command as after it, as gh does. Every model that reads its options with the shared reader takes a long option's attached value of unknown text, as in `kubectl --namespace="$ns"`, and reads a word whose known start cannot start an option, such as `"/tmp/$lock"` or `"30${unit}"`, as an operand.
- **A tool rule can ask a check about what the tool is asked (#225).** MCP and web tool calls carry their `input`, which a check reads as `call.input`: an MCP tool's arguments as the model wrote them, and a web tool's arguments with `url` for `web:fetch` and `query` for `web:search` under the same name in every harness, `null` where the harness gives none. So `tool = "web:fetch"`, `when = "check(docs_only)"` decides a fetch by its URL in Claude Code, Codex and OpenCode, and `mcp:github/*` by the repository a call names. A tool rule now takes `when` and `else`, which read only checks. Codex's `webrun` is one call for each page or search it batches, whose input names its `operation`, such as `image_query`. The OpenCode and pi plugins pass an MCP tool's arguments unchanged. A file tool carries no input, so the content a native write or edit tool writes reaches no check and no log, while an MCP tool's arguments, which may hold text it writes, reach both. The log records the input whole, and `hellnah replay` counts an MCP or web tool's line from before it did as not replayable. Examples give it as `input = { url = "…" }`.
- **git commands write and delete the paths they name (#53).** `git restore PATH` and `git checkout -- PATH` write the path, and `git rm PATH` and `git clean -f PATH` delete it, so access rules judge them as they judge `cp` or `rm`, where these were effects of unknown kind before. A restore or checkout from a tree without `--overlay` may also delete a path the tree lacks, so its kind stays unknown. The effect is on the named path alone, since which paths below a directory git tracks is the repository's to say. `--staged`, `--cached` and a dry run change no file, `--patch` reads the path, a word `git checkout` may read as a branch or a path stays unknown, and so do `git clean -i`, a pattern pathspec such as `'*.rs'`, magic such as `:(top)x` and a path that climbs out of a name.
- **A condition can ask a program of your own with `check()` (#105).** `check("python3", "checks/review.py")` runs the program beside the policy file, or `check(review)` runs the entry `[checks.review]` with its `run` and an optional `timeout`. It reads the call as JSON on stdin and answers `yes`, `no` or `unknown`, which combines like every other unknown value. Any other answer, an exit status other than 0 or running out of time denies the call, naming the check, whatever `!`, `||` or the rule's `else` would make of it. A new rule subject, `call = "shell"`, reads a shell command as a whole through checks, even one hellnah cannot follow, and answers deny or ask.
- **Tool rules decide MCP and web calls in Codex, agy, OpenCode and pi too, and agy's other file tools (#219).** `mcp:<server>/<tool>`, `web:fetch` and `web:search` now name these calls in every harness, and `read` and `edit` name agy's `read_file` and `edit_file`. Getting Started's matchers for Codex and agy include the new tools; re-register the hook to cover them. The Decisions pages say what an ask and an allow do for each harness. The OpenCode plugin loads and answers on OpenCode 2.5.1 (#222).

- **Codex can approve an escalation the policy allows (#95).** With `approve_escalations = true` under `[settings.codex]` and `hellnah hook codex` registered for Codex's `PermissionRequest` hook, a call that leaves the sandbox and that the policy allows runs without Codex's reviewer or prompt. Any other escalation goes to them as before. It is off by default, since an escalated call runs outside the sandbox. Codex's deny is now the reason on stderr with status 2, which both of its hook events read as a deny, so a deny or a failure also stops an escalation.
- **Tool rules decide file, MCP and web tools by name (#94).** `tool = ["read", "search", "list", "mcp:github/*"]` with `then = "allow"` allows those tools, so no harness needs an allow list of its own for them, while access rules still judge every file a tool names. The names are the same in every harness: `read`, `write`, `edit`, `search` and `list` for file tools, `mcp:<server>/<tool>` and `web:fetch` and `web:search` for Claude Code's MCP and web tools, whose matcher in Getting Started now includes them. A tool rule takes no `when` or `else`, and its allow needs no `programs`. **Breaking:** `command = "*"` covers shell commands only and no longer sees file-tool calls; use a `tool` rule for those, or an `access` rule for a restriction on a path that holds for every command and tool. An edit reads the file it changes as well as writing it, so read rules apply to it. The log records a tool call as its `tool` and the `files` it names; replay counts the file-tool records of older logs as not replayable, since they do not name their tool.
- **`hellnah reference` lists what a condition may read (#106).** Every name and predicate, with its type and the calls or rules that provide it, such as `git.checkout` on every git command hellnah knows but `clone`, `help`, `init` and `version`, worked out from the same list the load checks a condition against. `hellnah reference git` lists only the names every call has and git's, and the new Reference page holds the same table.
- **A symlink a subshell makes outlives it (#212).** After `(cd docs && ln -s ./content ./preview) && head docs/preview/x`, the read follows the link the subshell made, where it was left unknown before.
- **`plain_variables` lists variables that change what no command does (#91).** `RUST_LOG=debug cargo test`, `export NO_COLOR=1; ls` and the like are decided as the command alone is when the policy lists the variable under `[settings]`, while any other assignment keeps the command from being allowed, as before. A listed variable carries no code, whatever its value, and its assignment still reaches the facts that read it, such as `git.env`. The list refuses a variable hellnah reads itself, such as `SHELL` or one starting with `GIT_`, `GH_` or `KUBE`, and one the shell, the dynamic loader or a program reads to choose what runs, such as `PATH`, `BASH_ENV`, `LD_PRELOAD` or `EDITOR`. The example policy lists `NO_COLOR`, `RUST_BACKTRACE` and `RUST_LOG`.
- **Editors highlight a `when` as CEL (#133).** Tree-sitter queries in `editors/tree-sitter/queries/hellnah` mark the value of every `when` in a policy as CEL, and the policy guide shows the Neovim and Helix setup. Helix, which has no `#offset!`, uses the queries in `editors/tree-sitter/helix` on romnn/tree-sitter-toml, TOML's grammar with each multi-line string's closing quotes in a node of their own, so that every form of string's quotes stays out of the CEL without offsets. A CI check parses a sample policy and the default policy with the tree-sitter CLI and requires every `when` to be injected and to parse as CEL.
- **A command run through a launcher gets its own rules (#163).** `setsid`, `screen -dm` and `screen -dmS NAME` with a command of two words or more, `flock FILE COMMAND`, `flock FILE -c CODE`, `script -c CODE`, `systemd-run` and `micromux exec` run their command as a child, so `setsid git clean -fd` gets the answer `git clean -fd` gets, and `setsid cargo build` keeps that of `cargo build`. `systemd-run` and `micromux exec` change the command's environment, so they keep the call from being allowed. flock opens its lock file and script writes its typescript, which the access rules judge. tmux's `new-session`, `new-window`, `split-window`, `respawn-pane`, `respawn-window`, `run-shell`, `if-shell`, `display-popup` and `pipe-pane`, by name, alias or unique prefix and in every command of a sequence, run their shell command, or a command when given several words, and so does `tmux -c`. A tmux pane or job runs with the server's environment, which hellnah does not know, so a deny still matches a program it runs by name, but the call is never allowed. The code of `flock -c`, `script -c`, tmux's panes and `tmux -c` is read as bash, zsh and sh at once, a rule that holds in any of them applying, when `$SHELL` is one of bash, zsh, sh and dash, and is opaque for any other shell or an unknown `$SHELL`; that of `run-shell`, `if-shell` and `pipe-pane` is read as sh. The hook now reports the value of `SHELL`, which a corpus scenario gives as `environment`, and rule examples run with `SHELL=/bin/bash`. A launch the model cannot read is opaque: an unread option, `script` without `-c`, `respawn-pane` without a command, `run-shell -C`, `pipe-pane -I`, an environment set with tmux's `-e`, every other screen form, a config file named with `tmux -f`, and a shell command tmux expands as a format or, for `pipe-pane`, with strftime. **Breaking for tmux:** `send-keys`, `paste-buffer`, `set-hook`, `bind-key` and `display-panes` are opaque, since they type into a pane or run commands later, and so is a call with control mode (`-C`), a word whose text is unknown, or a format other than a plain variable such as `#{session_name}`, since `#()` runs a shell command and a modifier may expand an option, so `tmux kill-session -t "$name"` is no longer allowed by a tmux allow. A unique prefix such as `kill-serv` now names its command, so a rule on `tmux kill-server` matches it.
- **A retired name's load error fits the rule's subject (#178).** Where another name replaces it, the error suggests that name only when the rule's subject provides it, so `repo.name` points to `gh.repo` alone on `gh pr merge`, and otherwise says which rules provide it, as for `repo.checkout` on `git clone` or `gh.read_only` in an `access` rule. Where a condition or a rule replaces it, the error gives a recipe with the command it is for and what it misses: `git.sets_identity` reads `user.*`, `author.*` and `committer.*` in `git.config` and `GIT_AUTHOR_*` and `GIT_COMMITTER_*` in `git.env`, and misses `git commit --author`; `tmux.kills_default_server` covers a direct `tmux kill-server`, not a prefix, a sequence or a repeated `-L`. The names a load error lists for a command include those every call has, such as `flags` and, for a program hellnah models, `read_only`. `flag()` and `value()` check only that an option is spelled as one, so `flag("--sqaush")` loads on `gh pr merge`, and the docs now say so: an example catches the typo only when its expected answer depends on that option alone, which `flag("--sqaush", "--delete-branch")` with an example giving both options does not.
- **A call a model does not read reports `dynamic_code` as a program without a model does (#195).** A model can now decline an invocation it does not read, and the call is then unknown, never `no`, when it gets text the command makes, while the model keeps the options and paths it read. Every uv form but `uv run` declines, so `uv pip install "$x"` and `cat input.txt | uv pip install requests` are unknown. So do an argv git cannot read before its subcommand, as in `git -c "core.editor=$editor" commit`, the git subcommands that run what their words name (`archive`, `bisect`, `clone`, `fetch`, `grep`, `ls-remote`, `pull` and `submodule`), and `rebase`, `merge`, `cherry-pick` and `revert` with `--exec`, `--strategy` or options they cannot read; a jq filter whose text is unknown, and `--args`; `sort` and `rg` with options their tables do not hold, which may be `--compress-program` or drop `--pre`; every tmux call, whose keys and commands the model does not read; and `kubectl exec`, whose command a container runs. `uv run -` and `uv run` of a URL are opaque, and a URL's script counts as made code. A model describes only the program it is named after, so a run of a file the policy does not trust, such as the `cat` that `uv run cat "$x"` finds on uv's own `PATH`, is unknown too when it gets made text.
- **A rule reads the text a call publishes (#132):** `git.message` on `git commit` and `git tag`, `gh.title` on `gh pr create`, `gh pr edit`, `gh issue create`, `gh issue edit` and `gh release create`, `gh.body` on those pull request and issue commands and on `gh pr comment`, `gh pr review` and `gh issue comment`, and `gh.notes` on `gh release create`, each one whole string that `matches()` searches, so `git.message.matches("(?im)^co-authored-by: .*codex")` denies a commit that credits a model. A field is known only in full: from the command, heredocs and `$(cat <<'EOF' … EOF)` substitutions included, or from the regular file of at most 64 KiB that `-F`, `--body-file` or `--notes-file` names, which no earlier step of the command names, or from stdin the command holds. git's `-m`s join as paragraphs and its default cleanup applies. Settings the command gives git itself, through `-c`, `--config-env` or a variable set for git alone, leave the message unknown. gh has no terminal, so a field a gh call does not give is `""`, except the title of `gh release create`, which GitHub fills when it is missing or empty. An editor, `-C`, `-c`, `--amend` without a message, `--fixup`, `--squash`, `--trailer`, `--signoff`, `--template`, `--cleanup`, `git commit --verbose`, gh's `--web`, `--recover` and `--attach`, `--fill*` for a field the call does not give, `--generate-notes`, `--notes-from-tag`, inherited stdin or stdin `--pathspec-from-file=-` reads, and any word hellnah cannot read leave a field unknown. Hooks, `commit.template` and `trailer.*` are trusted configuration. `flag()`, `value()`, `flags` and `arg()` now read the options of these gh commands and of `git tag` from their models. Fixtures declare `files = { "/w/msg" = "fix: typo\n" }`. ADR 2 drops `says()`. A git call that only reads, such as `git status`, no longer leaves `git.checkout`, `git.rebasing` and a push's names unknown for the git calls after it.
- **`dynamic_code` follows made text through children, the environment and descriptors (#183).** It is unknown, never `no`, for a run that may execute text the command makes: through a child whose code or command name hellnah cannot read, as in `watch -- date "$x"`; through a variable the shell exports with such a value, which the programs a program starts inherit too; and through a descriptor above 2 the command fills, as in `bash /dev/fd/3 3<<<"$(cat f)"` or `source` of one. `bash /dev/stdin` runs its stdin as the stream it is.
- **An allow of gh covers only gh's own commands (#190).** A call is gh's own only when its words name one of gh's commands and, for one with subcommands, one of those, as listed in the model. Any other words may name an alias or an extension, so they are opaque: `gh pr mine`, `gh extension exec x`, `gh extension create`, `install` and `upgrade`, and `gh help`, which an extension of that name replaces.
- **Conditions read gh api's and kubectl's options (#177).** `value()`, `arg()`, `flag()` and `flags` now answer from the options these models parse, so `value("--method") == "GET"` holds for `gh api -X GET …` and `arg("pods")` for `kubectl -n default get pods`.
- **A child shell starts where `PWD` says (#170).** A program the command starts now has only the physical directory, and a shell such as `sh -c` names it as the `PWD` it receives does, as bash, dash and zsh do. So after `unset PWD`, a `cd ..` in the child leads to the physical parent, and a `PWD` handed on through `timeout` or another shell still reaches it.
- **`flag()`, `value()`, `flags` and `args` read one scope of a call (#175).** `flag()` now reads the options before a subcommand too, as `value()` and `flags` do, so under `command = "git reset"`, `git -C . reset --soft` gives `flag("-C")` true; a long name such as `--force-create` names only the subcommand's own option. `flag("--name=value")` matches an option an `[options]` table reads however the value is attached. `args` keeps the options before a subcommand, so it is known for `git -C . reset --soft`.
- **`dynamic_code` is unknown where no model can rule it out (#176).** A program without a model, or one that runs a command its model does not spell out, such as `tmux run-shell "$script"`, may run as code the text the command makes, so it is unknown there instead of `no` when it gets such text, and a `dynamic_code` rule no longer misses it.
- **Every call reports `read_only` (#79),** so one rule, `command = "*"`, `when = "read_only"`, `then = "allow"`, allows every call that only reads, such as `rg x | head -5`, `git log --oneline | head`, `gh pr view 7` and `kubectl get pods`. It is `yes` only where a model accounts for everything the call does and the call reads or lists every path it touches, `no` for a known write, run or change such as `gh pr merge`, and unknown otherwise, which a program without a model always is. Bookkeeping such as kubectl's discovery cache, gh's log cache and git's index refresh does not count, and hellnah assumes the command writes to no terminal. `read_only` describes the program, and what a redirection or a wrapper writes is judged by the access rules, as for every allow. A variable the command line sets for the program leaves it unknown. A rule that names a program without a model, such as `command = "tailscale"`, can no longer use `read_only` and fails to load. `read_only` replaces the facts of `gh api` and `kubectl` of that name, with their request guards kept (ADR 19). `rg --files` with a later search option now runs its `--pre` command, as rg 16 does.
- **Breaking: program-specific names live in their program's namespace, and load only where a model provides them (#174).** `git.force` is push-only, and `git clean` has `git.clean_deletes`: `yes` with `-f`, `no` with `--dry-run`, and unknown where `clean.requireForce` or `-i` decides. `git.checkout` and `git.rebasing` load on git's own subcommands but `init`, `clone`, `version` and `help`, never on an alias, and are unknown for a `git config` that may act on another file, such as `--global`. Every name in a namespace loads only on the subcommands that provide it, so `git.pushed`, `git.deleted`, `git.remote_default` and `git.pinned_lease` load only on `git push`, `kubectl.reads_secrets` fails on a kubectl plugin, and a load error lists the names the command does provide. A git `command` with words after the subcommand, such as `git reset HEAD`, never matched and now fails to load with a pointer to `arg()`.
- **A call names the GitHub repository it requests (#114):** `gh.repo` and `git.repo` are the github.com repository, as `owner/name` in lowercase, of a `gh pr merge` and of a `git push` to a remote it names. For gh it follows gh's own choice: a pull request URL leaves it unknown, then come `--repo`, `GH_REPO`, the remote `gh repo set-default` marked, and `upstream`, `github` or `origin` when `GH_PROMPT_DISABLED` is set. A bare `owner/name` counts only with `GH_HOST=github.com`. The remotes come from the read-only lookup of #111, run with the git gh finds on its `PATH`, and every one must be a plain github.com URL. Enterprise hosts and anything ambiguous are unknown, and GitHub's redirects are trusted (ADR 18). The hook now reports the values of `GH_REPO`, `GH_HOST`, `GH_PROMPT_DISABLED` and `XDG_CONFIG_HOME`, which the log records and a corpus scenario gives as `environment`.
- **Breaking: facts that repeat an option or hard-code one rule are retired (#131).** A policy that names one fails to load with what to write instead: `flag("--delete-branch")` for `gh.delete_branch`, `flag("--watch")` or `command = "gh run watch"` for `gh.watch`, `flag("--interactive", "--patch")` for `git.interactive`, `flag("--abort")` for `git.abort`, `command = "tmux kill-server"` with `value("-L")` and `value("-S")` for `tmux.kills_default_server`, and `git.force && !git.pinned_lease` for `git.unpinned_lease`. For `git.sets_identity`, every git call now lists `git.config`, the config keys it sets through `-c`, `--config-env` or a `git config` write, and `git.env`, the variables the command line sets for it, so a rule reads `"user.name" in git.config`, and `flag("--author")` on `git commit`. `flag()` now reads the options of `git rebase`, `merge`, `cherry-pick`, `revert`, `am` and every `git stash` subcommand. `flag()` reads the option given, so `git stash show -p` and `gh pr merge --delete-branch=false` give it, and `git add --edit` gives neither `--interactive` nor `--patch`. A tmux call that may run another command than its first, through a prefix such as `kill-serv` or a sequence, matches a rule's command as unknown.
- **A push says what it updates (#112):** `git push` rules read `git.pushed`, `git.deleted`, `git.remote_default` and `git.pinned_lease`, worked out from the command and the repository's settings and refs. `git.force` there now counts leases and forcing settings, and the default policy denies `git.force && !git.pinned_lease`, so an abbreviated lease, which pins nothing, is denied. Each is unknown wherever local state does not settle it, and the remote's own ref layout is trusted (ADR 17). Fixture repositories declare `head`, `config` and `refs`.
- **A git call knows its repository (#111):** `git.checkout`, the main checkout, a linked worktree's included, and `git.rebasing`, from read-only git plumbing with a deadline, run only for a git the policy trusts. Either is unknown after a change an earlier step's words name or a git or gh call earlier in the command that does more than read, as in `git checkout main && git push`, and when an option or a `GIT_*` variable points git elsewhere. Fixtures declare `repositories = [{ worktree = "/w" }]`.
- **`arg()` matches a call's arguments by glob (#118):** `arg("main", "release/*")` is true when one of the words that are neither options nor their values matches, false when none can, and unknown when an argument hellnah cannot read could.
- **zsh's `a && b &` and a word that climbs out of a name are left unknown (#137).** In zsh, `a && b &` backgrounds only `b`, so the walk stops there. A word that climbs out of a name, as in `a/../b`, is now an unknown path for a program without a model and for `mkdir`, which may make `a` on the way.
- **A command whose redirection may fail gives no known output (#138).** A failed redirection keeps the command from running, so `echo 'git push -f' 2>err/x | sh` may run nothing, and its stdout is now unknown. A redirection to `/dev/null` or a duplicated descriptor never fails, so `2>/dev/null` keeps the output known.
- **`hellnah replay <log>` checks a policy change against logged calls (#145).** It decides each logged call again with the policy and lists those whose decision changed, exiting with 1 when any did and with 2 when it cannot compare. **Breaking:** a log line now records what the call asked, so that it can be decided again: `actions`, each shell command with the `shells` that may run it, replaces `action`, and `context`, with the working directory, workspace, temporary directories, `HOME`, `PATH`, `CDPATH` and the names of the exported variables, startup functions and aliases, replaces `cwd`. Lines from before are counted as not replayable.
- **A deny or an ask starts with what matched (#149),** in brackets, so the permission prompt shows the trigger first: `hellnah: [git push] - Force pushes rewrite shared history.` The trigger is what the rule's subject matched: the program and the command words a command rule names, the program for a `"*"` rule, or the access and the path, with where a link leads. With several deciding rules, their triggers come first and then the first rule's reason. A long reason is cut before any trigger, and Codex's note on asks follows the triggers. The log's `reasons` carry each rule's trigger in brackets. What the rule's condition decided, such as `--hard`, is left for #159.
- **`sh` no longer reads past a pipeline's last stage that changes the shell (#139).** `sh` may be bash, which an inherited `BASHOPTS=lastpipe` makes run that stage in the shell itself, so `x=ls; : | x=rm; $x foo` is now left to the harness under `sh`, as it already was under bash.
- **`value()` and `flags` read a call's options (#130),** from the same parse as `flag()`. `value("-L")` is the value an option is given, `""` when it is not, so `!value("-L").startsWith("agent-")` tells `tmux -L agent-x kill-server` from the default server. `flags` lists every option given, by its long name, so an allow can state what a call may do: `flags.all(f, f in ["--squash", "--body"])`. Both are unknown wherever a word may be an option `hellnah` cannot place. `flag()` now keeps an option placed before such a word, as in `git add -p "$f"`, and reads gh's options, so `gh pr merge 12 -s` gives `--squash`. A tmux rule now matches its command after global options, as `command = "tmux kill-server"` does for `tmux -L default kill-server`.
- **`hellnah explain '<command>'` shows what the policy answers and why (#123):** each program the command runs, with its facts and the files it touches, and how far it reached each rule. Every answer but an allow now carries a reason, in the log too, such as "no rule allows `tail`", and a deny lists only the reasons of the rules that denied, not those of weaker rules that also applied.
- **Breaking: rules have a new format (#106).** A `[[rule]]` names one subject, a `command` or an `access` to a path, and answers `then` (`deny`, `ask` or `allow`) where its `when` holds and `else` where it does not. `when` is one expression in a checked subset of CEL, such as `git.force && !git.pinned_lease`, `flag("--patch")` or `outside(workspace, tmp)`. `[let]` holds the lists rules read, and `examples = [{ command, expect }]` replaces `match` and `not_match`, with `expect` one of `deny`, `ask`, `allow` and `harness`, in the corpus too. Each example runs against its rule alone, and a rule needs an example that surely reaches each of its branches. Every field of the old format fails the load with a message naming its replacement; `policy/default.toml` shows the new one.
- **A rule hellnah cannot settle asks when it restricts a command it names (#89).** `git push $FLAGS`, a plain `git push` whose force depends on configuration, and `gh api "$endpoint"` now ask instead of being left to the harness. Allow rules, `"*"` rules and access rules still give no answer when unsettled.
- **A plain `cd` into a directory you may search works,** so `cd src; grep -rn x .` no longer asks about the `.env` beside `src`, and `cd dir && P=x; python3 -c "import $P"` no longer counts as dynamic code. A plain `cd` names its directory without `..`, `-P`, `$HOME` or a link, and has no redirection. Every other `cd` may still fail, as before.
- **The hook's command never changes: log-only mode and the log file are settings in the
  policy.** Set `log` under a new `[settings]` table, and `mode = "log_only"` under
  `[settings.<harness>]` for each harness to try the policy on; every other harness is answered.
  While `log` is set, every decision is logged, answered or not. `--log-only` is gone: a
  registration that still passes it denies every call, saying what replaces it. Codex keys a hook's
  trust by its place among the hooks, so register hellnah first there.
- **`programs` is a setting:** it moves from `[locations]` to `[settings]`, and a policy that
  still lists it under `[locations]` fails to load, saying so. Path rules still name `programs`.
- **A record a killed hook left unfinished in the log-only file costs only its own line:** the
  next record starts on a line of its own instead of after the cut, so a reader loses one record
  rather than two.
- **`if_option` on a git subcommand reads only the options after it,** so git's own `-C` in
  `git -C ../other branch --show-current` no longer gives `git branch`'s `-C`, which copies a
  branch. A rule on `git` itself still reads both.
- **`HELLNAH_POLICY` names the policy under a temporary `HOME`,** as an absolute path, so the
  hooks of a harness started with one find a policy. It is ignored while `HOME` is the
  account's own home, and on Windows.
- **`programs` trusts a script an interpreter runs by the file its path leads to,** as it
  trusts a program, so `python3 ~/.agents/skills/x/run.py` through a link into `~/skills/**` no
  longer matches a rule on executing outside `programs`.
- **After a script runs, the walk no longer knows where a path leads,** since the script may
  have changed any file: in `python3 a.py; cat k`, a rule on reading secrets matches `cat k` as
  unknown, where the link `k` led elsewhere before.
- **The policy docs say a path rule may name both `inside` and `outside`,** so `outside` exempts
  locations from an `inside`, such as a scratch repository in `/tmp` from a rule on `.git`, and
  the rule's label in messages names both.
- **A relative `--git-dir` or `--work-tree` is read in the directory `-C` leads to,** as git
  reads it, so `git --git-dir=.git -C ../other status` acts on `../other/.git`.
- **`if_option` reads an option after a `--` that an option took as its value** for git's
  `commit`, `push`, `reset`, `checkout`, `checkout-index`, `restore`, `switch` and `clean`, which
  now give rules their own parse, so `git commit -m -- --amend` gives `--amend`.
  `git push --branches` gives `--all`, as git reads it.
- **Models for programs that only read what they name:** `nl`, `comm`, `column`, `od`, `file`,
  `stat`, `realpath`, `readlink`, `df`, `du`, `which`, the checksum programs, `awk` with a program
  that runs nothing, and `basename` and `dirname`. A step after one of them is decided on the
  same files, as in `nl -b a a.rs; cat a.rs`, where the unknown effect the program used to get
  left it undecided. Any other `awk` program is opaque, since it may run commands. A policy's
  `[options]` entry for one of these programs now fails to load, as for every modeled program.
- **`tmp` holds the names macOS's links give `/tmp` and `TMPDIR`,** `/private/tmp` and
  `/private/var/…`, so a rule exempting `tmp` no longer asks about every scratch file there. Only
  those two system links count, only on macOS and only for a directory, since any other link may
  be one the agent made.
- **A script runs from its path only when that is a regular file:** `bash deploy.sh` runs a
  script from `PATH` when the working directory has none, `python3 app` runs a directory's
  `__main__.py`, and `node tool` may run `tool.js`, so for any operand other than a regular file
  where the run happens is unknown, as it is for a script the same command creates first.
- **A failed `ln` leaves its link unknown:** after `ln -sfn a k; cat k/x` the link may not have
  been made, so `k` no longer reads as leading to `a` unless `ln` succeeded.
- **The hook denies a call whose decision fails:** it decides in a child process of itself, and
  answers for it, in the harness's own terms, when that child crashes, errs, gets a payload over
  16 MiB, answers something the harness cannot read, or has no answer after 5 seconds, so no
  harness reads a failure as an allow. In log-only mode such a call goes on, as every call does.
  The Codex page shows a wrapper that also denies when `hellnah` cannot run.
- **The example policy asks before a write to the settings and code a harness loads from a
  project** (`.claude/settings.json`, `.claude/settings.local.json`, `.opencode/`, `opencode.json`,
  `.pi/`), since each can turn the hellnah hook off. Probes show that project settings cannot
  redirect the hook's policy in Claude Code or Codex, nor turn the hook off in Codex.

## v0.3.0

- **Hooks for Codex, agy, OpenCode and pi,** next to Claude Code's, all deciding with the same
  policy:
  - `hellnah hook codex` answers Codex's `PreToolUse`. Codex cannot ask, so an `ask_user`
    decision denies the call with a reason saying a human must run it.
  - `hellnah hook agy` answers agy's global hook with `deny`, `force_ask` or `auto_approve`.
  - `integrations/opencode/hellnah.ts` and `integrations/pi/hellnah.ts` are a plugin and an
    extension that run `hellnah hook opencode` and `hellnah hook pi`.
  - Every hook takes `--log-only FILE`.
- **A patch is decided by every file it adds, changes, moves or deletes,** for Codex's
  `apply_patch` and OpenCode's `patch`. A file tool's request can now be a delete, which the
  policy's `effect = "delete"` rules see.
- **The example policy denies running `apply_patch` from a shell,** and tells the agent to use
  the `apply_patch` tool, whose patches hellnah checks file by file.

## v0.2.0

- **A command name that is not a literal word is opaque but no longer `dynamic_code`,** since
  word splitting makes no pipes, lists or redirections, so `cd ~/dev/app && M=./bin/run; $M`
  no longer asks about the path where the `cd` fails and `$M` comes from the starting
  environment. `eval`, `sh -c "$x"` and a download piped into a shell still are.
- **A `git push` of explicit `src:dst` refspecs is not forced only when it pushes no
  submodule,** as with `--recurse-submodules=no` or `=check`: `push.recurseSubmodules` or
  `submodule.recurse` can make any push also push submodules, which can go through their own
  push mappings and force them. `git push origin main:main` now matches a rule on `force` as
  unknown, so `hellnah test` fails a policy whose `not_match` example on such a rule names it,
  until the example reads `git push --recurse-submodules=no origin main:main`.
- **`git push` reads `unpinned_lease` in place of `force_with_lease`:** a `--force-with-lease`
  whose expected value can move, as the remote-tracking branch does on a background fetch.
  `--force-with-lease=main:<40 hex digits>` is unknown instead, since git reads a full-length
  id as one only at the repository's own hash width, so a policy that denies force pushes
  leaves the push after a rebase to its other rules, such as one that asks for every push. A policy that names
  `force_with_lease` fails to load until it names `unpinned_lease`.
- **A login or interactive shell's startup files count as code the walk cannot read,** so
  `bash -lc ls` is left to the harness, while a denied command in its code still decides.
- **git's `--git-dir` and `--work-tree` give their value a path effect even when it starts with
  a dash,** as in `git --git-dir --private.git log`.
- **A kubeconfig or kuberc the call chooses makes kubectl opaque,** since a kubeconfig's user
  entry can name a credential program that kubectl runs, and a kuberc can give any option a
  default: `kubectl --kubeconfig ./c.yaml get pods`, `KUBECONFIG=./c.yaml kubectl get pods`,
  `kubectl --kuberc ./x get pods` and `KUBERC=./x kubectl get pods` are left to the harness,
  while an empty `--kubeconfig`, a `--kubeconfig` after `exec`'s `--` and
  `--kubeconfig x config view` are not. kubectl finds `--kuberc=` inside any word before `--`, so a word of unknown text there,
  such as `-n "$ns"`, leaves a read to the harness too. kubectl reads the options of `exec`,
  `logs`, `describe`, `top`, `events`, `version`, `rollout status`, `rollout history`,
  `cluster-info dump`, `wait`, `auth can-i`, `api-resources` and `explain` from tables, so
  `logs -f` stays a plain read, `cluster-info dump --output-directory` may write anywhere,
  since the cluster names its files, and `kubectl config --kubeconfig x view` matches a rule for `kubectl config view`.
- **A word after `--` that starts with a dash counts as a possible path too,** so
  `git checkout -- --a/../.env`, which acts on `.env`, meets a rule on `.env`.
- **`if_option` for `git add`, `git stash`, `git branch` and `grep`, and the paths of
  `git add` and `git stash`, follow the program's own reading of its options,** so a value or a
  path that looks like an option is neither: `git add --end-of-options --patch` stages the file
  `--patch` without matching `if_option = ["--patch"]`, `grep -e --end-of-options -r` searches
  recursively, and `git branch --format -D --list` lists branches instead of deleting one.
- **The walk stops where the shell does,** so a command that never runs no longer decides the
  call: after `exec git status` or `exit`, `git push --force` is not denied. After a step the
  walk cannot follow, such as `eval "$x"`, `source` or a builtin it does not model, the rest of
  that shell is left to the harness, since the step may end the shell or change what a later
  `cd` finds, and so is a loop over values the walk does not know. A subshell's `exec` or
  `exit` ends only the subshell, with the status it exits with, while a subshell the walk
  stopped following decides neither `&&` nor `||` nor `if`. In zsh the last stage of a pipeline
  can end the shell itself, and in bash, which may inherit `lastpipe`, a last stage that would
  change the shell, such as `cd`, leaves the rest to the harness. An `exec` with
  a redirection, which bash skips when the redirection fails, `exec -a`, `-l` and `-c`, an
  `exit` with a status beyond 255 or other words, and the commands after `shopt -s lastpipe` or
  `execfail` are left to the harness.
- **Options whose value can touch files or run programs keep that effect:** `gh api --cache`
  with a positive duration, or a cache header, writes to gh's cache, and
  `git push --recurse-submodules` with a mode that may push submodules makes the push opaque.
- **Function names that start with a dash, or hold bytes outside the locale,** are read from
  Claude Code's shell snapshots too.
- **Each precommand modifier sets how the name after it is looked up,** as bash and zsh do, so
  `builtin exec git push --force` runs git. A name zsh's `POSIX_BUILTINS` option decides, such
  as a builtin after zsh's `command` or a function after its `exec`, and an unlisted name after
  `builtin` are left to the harness. A hook function from the shell's start counts: one that can
  run between commands, such as zsh's `chpwd`, leaves nothing known, `zshexit` leaves what came
  before it, and the prompt hooks never run for `zsh -c`.
- **`git stash` reads its options from a table,** so `git stash push -m --end-of-options --patch`
  prompts, as git reads it, instead of being unknown.
- **`hellnah hook claude --log-only FILE` records decisions without answering,** so a policy can
  run beside your existing controls and show what it would have asked or denied before it
  replaces them.
- **A quoted `"$x"` is one word,** so an option that takes it as its value no longer hides the
  options after it: `git commit -m "$msg" --author=x` sets the identity, and
  `kubectl config view --kubeconfig "$cfg" --raw` reads secrets, where both were unknown.
- **git's `--end-of-options` ends the options,** so `git add --end-of-options --patch` stages the
  file `--patch` and is not interactive. `git add` and `git commit` read their options from
  tables, so a value such as `-m --patch` is a message.
- **`kubectl config view --flatten` reads secrets** as `--raw` does, since it skips the same
  redaction, and `kubectl get --raw ''` is an ordinary read.
- **`cp`, `mv` and `ln` with a backup option may write anywhere,** since the backup's name
  depends on the mode and `SIMPLE_BACKUP_SUFFIX`; before, the backup was missed.
- **`hellnah hook claude` reads Claude Code's shell snapshots,** so a call to one of your shell
  functions or aliases is left to the harness instead of being judged as the program it shadows.
  Claude Code's own `find`, `grep`, `rg` and `pkill` wrappers are still read as those programs.

## v0.1.1

- **A tmux model denies killing your default server in every direct spelling.** A rule
  `run = "tmux"` with `if_any = ["kills_default_server"]` catches `tmux -q kill-server`,
  `tmux -L default kill-server` and `tmux new -d \; kill-server`, and leaves every other tmux call,
  such as stopping an agent's own `-L` server, to the harness.
- **An optional `[options]` table lists the options a program takes,** so a rule such as
  `run = "docker compose down"` matches `docker compose -f x.yaml down` instead of leaving it to
  the harness. Without it, a call whose missing words cannot follow is now a definite non-match,
  so `codex --version` no longer matches `run = "codex exec"` as unknown.

## v0.1.0

The first release.

- **`hellnah hook claude` decides Claude Code's Bash, Read, Write and Edit calls** against a TOML
  policy: it denies, asks or allows when it is sure, and leaves the rest to Claude Code's own
  permission rules.
- **Commands are read as the shell reads them,** with brush-parser, and modeled for what they do to
  files and which programs they start, through wrappers, pipes, `find -exec`, `xargs` and shells,
  with models for git, gh, kubectl, coreutils, sed, rg and grep.
- **`hellnah test` checks every rule's examples and a corpus of scenarios** beside the policy, so a
  policy can be grown from past sessions and kept in CI.
- **Installs from Homebrew and crates.io,** with `brew install --cask romnn/tap/hellnah` or
  `cargo install hellnah`.
