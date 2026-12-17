# Changelog

## Unreleased

## v0.6.0

- **A path whose last component is not followed resolves after a change above it (#309).** A step that does not follow it, such as `rm`, `mkdir` or `ln -sfn`, names it whenever the directory above it resolves.
- **A write in a new repository keeps what its init or clone gave it (#305).** A write after `git init` or `git clone` in the same command, such as `printf … > a.rs`, keeps the checkout's `git.remotes` and `git.repo`.
- **`git -c user.name=… -c user.email=…` is read (#304).** A `-c` that only sets a `user.`, `author.` or `committer.` `name` or `email` no longer makes the call opaque, and its keys stay in `git.config`.
- **Git calls that change no remote keep `git.repo` and `git.remotes` (#298).** These are switch, checkout, branch, merge, rebase, cherry-pick, revert, a fetch from a named remote and `git worktree remove` (ADR 24).
- **A git call knows the remotes of its checkout (#297).** `git.remotes` lists them, `[]` for a repository without any, and a clone in the same command gives its checkout `origin` or the remote `-o` names (ADR 23).
- **`git checkout NAME` of a ref keeps changes (#292).** `git.discards_changes` is now `no` for `git checkout main` where the word names a ref under `refs/`.
- **`git remote get-url` and `git remote show -n` only read (#296).** Both are now `read_only`, as is `git remote show` without a name.
- **A `git log` format string is a format (#295).** A `--format` or `--pretty` string of `git log` and `git show` leaves the call `read_only` unless it holds a `%G` placeholder.
- **A failing command ends the shell under `set -e` (#293).** `set -e`, `set -o errexit`, zsh's `setopt errexit` and `-e` on a shell's command line turn errexit on, and `set +e` turns it off.

## v0.5.0

- **Breaking: a git call names the GitHub repository of its checkout (#290).** On `git push`, the repository the push requests, which was `git.repo`, is now `git.push_repo`.
- **gh 2.107's newer commands are gh's own (#285).** `gh discussion`, `gh agent-task`, `gh skill`, `gh repo read-file` and `read-dir` are now known, so an allow of them applies.
- **An option that names the file a command writes is a write there (#284).** This covers `--output` of `git diff`, `git log` and `git show`, `-o` of `git format-patch`, and `--dir` and `--output` of `gh release download` and `gh run download`.
- **An unexported variable with an upper-case name leaves a command allowable (#280).** Any unexported assignment other than one the shells read, such as `PS4`, `BASH_ENV` or `ENV`, reaches no program.
- **A shell started with `-n` runs nothing (#279).** `bash -n`, `sh -n`, `sh -o noexec` and `zsh --no_exec` read their script without running it, so `bash -n script.sh` is `read_only`.
- **`git rebase --exec` and a custom merge strategy run what they name (#281).** Each `--exec` is read as `sh -c` code, and a strategy other than git's own as the program `git-merge-NAME`.
- **A push after `git add` or `git commit` keeps its repository facts (#278).** `git add -A && git commit -qm x && git push` reads facts such as `git.pushed` and `git.force` from the repository (ADR 21).

## v0.4.0

- **`push.default=upstream` maps only a word that names one local ref.** So `git push -u origin HEAD` from `feat` is a plain push of `feat`.
- **Push mappings apply where git selects them (#266).** With `+refs/heads/feat:refs/heads/main` configured, `git push -u origin HEAD` is a plain branch push.
- **`flag()` is settled past what an `[options]` table cannot read where the words settle it (#267).** With `"docker compose" = { "--file" = 1 }`, `docker compose --file $COMPOSE_FILE config` gives `--file`.
- **`sh` ends where a special builtin's redirection fails (#263).** dash, and bash as `sh`, exit when the redirection of `exec`, `:`, `export` or another special builtin fails.
- **`--no-follow-tags` overrides `push.followTags` (#255).** With `push.followTags = true`, `git push --no-follow-tags origin feat` is a plain branch push.
- **A comparison of `value()` is settled by how a value of unknown text starts (#260).** So `value("--namespace") == "prod"` does not hold for `--namespace="team-${team}"`.
- **`flag()` compares the known start of a value an `[options]` table places (#259).** With `"docker compose" = { "--file" = 1 }`, `flag("--file=prod.yaml")` no longer applies to `docker compose --file "team-$t.yaml" up`.
- **A remote's push mappings count only where git applies them (#254).** git maps a push that names no refspec, and a local ref named alone that a mapping's source matches.
- **A redirection that fails writes none of the redirections after it (#245).** So in `sort < unsorted.txt > manifest.txt || git restore -- manifest.txt`, a rule on git's repository decides the `git restore`.
- **`cd -` enters a known `$OLDPWD` (#244).** After `cd /w/a && cd /w/b`, `cd - && rm -rf build` deletes `/w/a/build`, and rules judge it so.
- **`gh pr -R "$repo" merge` and `tmux -L"agent-$task" kill-server` keep their subcommand (#243).** `cp` and `mv` also read `-u` as a switch, so `cp -ut/w/archive report.txt` writes into `/w/archive`.
- **`flag()` compares the known start of an attached value of unknown text (#242).** A rule on `flag("--namespace=prod")` no longer applies to `kubectl --namespace="team-${team}" get pods`.
- **A push whose refspecs name their destinations is not forced by the remote's push mapping (#241).** With a `+refs/heads/feat:refs/heads/main` mapping, `git push origin feat:refs/heads/feat` is a plain branch push.
- **A path pattern with a `.` or `..` component does not load (#236).** The load error names the spelling without the component for a pattern such as `~/./release/**`.
- **Breaking for log readers: the four decisions have one name everywhere (#237).** They are now `deny`, `ask`, `allow` and `harness`, where they were `always_deny`, `ask_user`, `allow` and `let_harness_decide`.
- **The reference, ADR 2, a load message and the testing page say what hellnah does (#238).** `hellnah reference` lists tool rules among those that take `check()`.
- **A macro variable named like a `[let]` list or an enclosing macro's variable does not load (#235).** `args.exists(branches, branches.matches("^release/"))` with a `[let]` list `branches` now fails the load.
- **A policy that negates `inside()` or `outside()` does not load (#233).** The load error names the other predicate, such as `outside(workspace)` for `!inside(workspace)`.
- **A Codex `webrun` call hellnah cannot account for is denied (#234).** A field hellnah does not know, such as a `max_results` the model added, denies the call, naming the field.
- **The steps after a `cd` into a directory the snapshot lacks are decided (#231).** So `git clone URL && cd b && git push --force` now denies.
- **A quoted value of unknown text before the subcommand keeps the subcommand known (#232).** So `git -C "$REPO" push --force` gets the deny its subcommand's rule gives.
- **A tool rule can ask a check about what the tool is asked (#225).** A check reads it as `call.input`, such as `url` for `web:fetch` and `query` for `web:search`.
- **git commands write and delete the paths they name (#53).** `git restore PATH` and `git checkout -- PATH` write the path, and `git rm PATH` and `git clean -f PATH` delete it.
- **A condition can ask a program of your own with `check()` (#105).** `check(review)` runs the entry `[checks.review]`, which reads the call as JSON on stdin and answers `yes`, `no` or `unknown`.
- **Tool rules decide MCP and web calls in Codex, agy, OpenCode and pi too, and agy's other file tools (#219, #222).** Re-register the hook with Getting Started's matchers for Codex and agy to cover them.
- **Codex can approve an escalation the policy allows (#95).** Set `approve_escalations = true` under `[settings.codex]` and register `hellnah hook codex` for Codex's `PermissionRequest` hook.
- **Breaking: tool rules decide file, MCP and web tools by name (#94).** `command = "*"` covers shell commands only and no longer sees file-tool calls; use a `tool` rule for those.
- **`hellnah reference` lists what a condition may read (#106).** `hellnah reference git` lists only the names every call has and git's.
- **A symlink a subshell makes outlives it (#212).** After `(cd docs && ln -s ./content ./preview) && head docs/preview/x`, the read follows the link the subshell made.
- **`plain_variables` lists variables that change what no command does (#91).** List them under `[settings]`, as the example policy does with `NO_COLOR`, `RUST_BACKTRACE` and `RUST_LOG`.
- **Editors highlight a `when` as CEL (#133).** The tree-sitter queries are in `editors/tree-sitter/queries/hellnah`, and the policy guide shows the Neovim and Helix setup.
- **Breaking: a command run through a launcher gets its own rules (#163).** tmux's `send-keys`, `paste-buffer`, `set-hook`, `bind-key` and `display-panes` are now opaque, as is a tmux call with a word whose text is unknown.
- **A retired name's load error fits the rule's subject (#178).** So `repo.name` points to `gh.repo` alone on `gh pr merge`.
- **A call a model does not read reports `dynamic_code` as a program without a model does (#195).** So `uv pip install "$x"` is unknown, never `no`.
- **A rule reads the text a call publishes (#132).** `git.message`, `gh.title`, `gh.body` and `gh.notes` hold it, so `git.message.matches("(?im)^co-authored-by: .*codex")` denies a commit that credits a model.
- **`dynamic_code` follows made text through children, the environment and descriptors (#183).** It is unknown, never `no`, for a run such as `bash /dev/fd/3 3<<<"$(cat f)"`.
- **An allow of gh covers only gh's own commands (#190).** Other words may name an alias or an extension, so `gh pr mine` and `gh help` are opaque.
- **Conditions read gh api's and kubectl's options (#177).** So `value("--method") == "GET"` holds for `gh api -X GET …`.
- **A child shell starts where `PWD` says (#170).** So after `unset PWD`, a `cd ..` in the child leads to the physical parent.
- **`flag()`, `value()`, `flags` and `args` read one scope of a call (#175).** Under `command = "git reset"`, `git -C . reset --soft` gives `flag("-C")` true.
- **`dynamic_code` is unknown where no model can rule it out (#176).** So a `dynamic_code` rule no longer misses `tmux run-shell "$script"`.
- **Every call reports `read_only` (#79).** So one rule, `command = "*"`, `when = "read_only"`, `then = "allow"`, allows every call that only reads.
- **Breaking: program-specific names live in their program's namespace, and load only where a model provides them (#174).** `git.force` is push-only, and `git clean` has `git.clean_deletes`.
- **A call names the GitHub repository it requests (#114).** `gh.repo` and `git.repo` give it as lowercase `owner/name` for `gh pr merge` and a `git push` to a remote it names (ADR 18).
- **Breaking: facts that repeat an option or hard-code one rule are retired (#131).** A policy that names one fails to load with what to write instead, such as `flag("--delete-branch")` for `gh.delete_branch`.
- **A push says what it updates (#112).** `git push` rules read `git.pushed`, `git.deleted`, `git.remote_default` and `git.pinned_lease` (ADR 17).
- **A git call knows its repository (#111).** It reads `git.checkout` and `git.rebasing` from read-only git plumbing.
- **`arg()` matches a call's arguments by glob (#118).** `arg("main", "release/*")` is true when one of the arguments matches.
- **zsh's `a && b &` and a word that climbs out of a name are left unknown (#137).** A word such as `a/../b` is an unknown path for a program without a model and for `mkdir`.
- **A command whose redirection may fail gives no known output (#138).** A redirection to `/dev/null`, as in `2>/dev/null`, keeps the output known.
- **Breaking: `hellnah replay <log>` checks a policy change against logged calls (#145).** A log line's `actions` replaces `action` and `context` replaces `cwd`, and lines from before are not replayable.
- **A deny or an ask starts with what matched (#149).** The prompt reads `hellnah: [git push] - Force pushes rewrite shared history.`
- **`sh` no longer reads past a pipeline's last stage that changes the shell (#139).** So `x=ls; : | x=rm; $x foo` is left to the harness under `sh`, as under bash.
- **`value()` and `flags` read a call's options (#130).** `value("-L")` is the value an option is given, and `flags` lists every option given by its long name.
- **`hellnah explain '<command>'` shows what the policy answers and why (#123).** Every answer but an allow now carries a reason, such as "no rule allows `tail`".
- **Breaking: rules have a new format (#106).** `policy/default.toml` shows it, and every field of the old format fails the load naming its replacement.
- **A rule hellnah cannot settle asks when it restricts a command it names (#89).** So `git push $FLAGS` and `gh api "$endpoint"` now ask instead of being left to the harness.
- **A plain `cd` into a directory you may search works.** So `cd src; grep -rn x .` no longer asks about the `.env` beside `src`.
- **The hook's command never changes: log-only mode and the log file are settings in the policy.** Set `log` under `[settings]` and `mode = "log_only"` under `[settings.<harness>]`; `--log-only` is gone.
- **`programs` is a setting.** It moves from `[locations]` to `[settings]`, and a policy that still lists it under `[locations]` fails to load.
- **A record a killed hook left unfinished in the log-only file costs only its own line.**
- **`if_option` on a git subcommand reads only the options after it.** So git's own `-C` in `git -C ../other branch --show-current` no longer gives `git branch`'s `-C`.
- **`HELLNAH_POLICY` names the policy under a temporary `HOME`.** It is ignored while `HOME` is the account's own home, and on Windows.
- **`programs` trusts a script an interpreter runs by the file its path leads to.** So `python3 ~/.agents/skills/x/run.py` through a link into `~/skills/**` no longer matches a rule on executing outside `programs`.
- **After a script runs, the walk no longer knows where a path leads.** In `python3 a.py; cat k`, a rule on reading secrets matches `cat k` as unknown.
- **The policy docs say a path rule may name both `inside` and `outside`.** `outside` then exempts locations from an `inside`, such as a scratch repository in `/tmp` from a rule on `.git`.
- **A relative `--git-dir` or `--work-tree` is read in the directory `-C` leads to.** So `git --git-dir=.git -C ../other status` acts on `../other/.git`.
- **`if_option` reads an option after a `--` that an option took as its value.** So `git commit -m -- --amend` gives `--amend`.
- **Models for programs that only read what they name.** These cover `nl`, `comm`, `column`, `od`, `file`, `stat`, `realpath`, `readlink`, `df`, `du`, `which`, the checksum programs, `awk` with a program that runs nothing, and `basename` and `dirname`.
- **`tmp` holds the names macOS's links give `/tmp` and `TMPDIR`.** These are `/private/tmp` and `/private/var/…`.
- **A script runs from its path only when that is a regular file.** For any other operand, such as `python3 app` on a directory, where the run happens is unknown.
- **A failed `ln` leaves its link unknown.** After `ln -sfn a k; cat k/x`, `k` reads as leading to `a` only if `ln` succeeded.
- **The hook denies a call whose decision fails.** This covers a crash, an error, a payload over 16 MiB, an answer the harness cannot read and no answer after 5 seconds.
- **The example policy asks before a write to the settings and code a harness loads from a project.** These are `.claude/settings.json`, `.claude/settings.local.json`, `.opencode/`, `opencode.json` and `.pi/`.

## v0.3.0

- **Hooks for Codex, agy, OpenCode and pi decide with the same policy as Claude Code's.** They are `hellnah hook codex`, `hellnah hook agy`, and the plugin and extension `integrations/opencode/hellnah.ts` and `integrations/pi/hellnah.ts`.
- **A patch is decided by every file it adds, changes, moves or deletes.** This covers Codex's `apply_patch` and OpenCode's `patch`.
- **The example policy denies running `apply_patch` from a shell.** It tells the agent to use the `apply_patch` tool instead.

## v0.2.0

- **A command name that is not a literal word is opaque but no longer `dynamic_code`.** `eval`, `sh -c "$x"` and a download piped into a shell still are.
- **A `git push` of explicit `src:dst` refspecs is not forced only when it pushes no submodule.** So `git push origin main:main` matches a rule on `force` as unknown, unless it passes `--recurse-submodules=no` or `=check`.
- **`git push` reads `unpinned_lease` in place of `force_with_lease`.** A policy that names `force_with_lease` fails to load until it names `unpinned_lease`.
- **A login or interactive shell's startup files count as code the walk cannot read.** So `bash -lc ls` is left to the harness.
- **git's `--git-dir` and `--work-tree` give their value a path effect even when it starts with a dash.** So `--private.git` in `git --git-dir --private.git log` is a path.
- **A kubeconfig or kuberc the call chooses makes kubectl opaque.** So `kubectl --kubeconfig ./c.yaml get pods` and `KUBECONFIG=./c.yaml kubectl get pods` are left to the harness.
- **A word after `--` that starts with a dash counts as a possible path too.** So `git checkout -- --a/../.env` meets a rule on `.env`.
- **`if_option` for `git add`, `git stash`, `git branch` and `grep`, and the paths of `git add` and `git stash`, follow the program's own reading of its options.** So `git add --end-of-options --patch` stages the file `--patch` without matching `if_option = ["--patch"]`.
- **The walk stops where the shell does.** So after `exec git status` or `exit`, `git push --force` is not denied.
- **Options whose value can touch files or run programs keep that effect.** These are `gh api --cache` with a positive duration or a cache header, and `git push --recurse-submodules` with a mode that may push submodules.
- **Function names that start with a dash, or hold bytes outside the locale, are read from Claude Code's shell snapshots too.**
- **Each precommand modifier sets how the name after it is looked up.** So `builtin exec git push --force` runs git.
- **`git stash` reads its options from a table.** So `git stash push -m --end-of-options --patch` prompts, as git reads it.
- **`hellnah hook claude --log-only FILE` records decisions without answering.**
- **A quoted `"$x"` is one word.** So `git commit -m "$msg" --author=x` sets the identity, where it was unknown.
- **git's `--end-of-options` ends the options.** So `git add --end-of-options --patch` stages the file `--patch` and is not interactive.
- **`kubectl config view --flatten` reads secrets as `--raw` does.** `kubectl get --raw ''` is an ordinary read.
- **`cp`, `mv` and `ln` with a backup option may write anywhere.**
- **`hellnah hook claude` reads Claude Code's shell snapshots.** So a call to one of your shell functions or aliases is left to the harness.

## v0.1.1

- **A tmux model denies killing your default server in every direct spelling.** A rule `run = "tmux"` with `if_any = ["kills_default_server"]` catches `tmux -q kill-server` and `tmux -L default kill-server`.
- **An optional `[options]` table lists the options a program takes.** So `run = "docker compose down"` matches `docker compose -f x.yaml down`.

## v0.1.0

The first release.

- **`hellnah hook claude` decides Claude Code's Bash, Read, Write and Edit calls against a TOML policy.** It denies, asks or allows when it is sure, and leaves the rest to Claude Code's own permission rules.
- **Commands are read as the shell reads them.** There are models for git, gh, kubectl, coreutils, sed, rg and grep.
- **`hellnah test` checks every rule's examples and a corpus of scenarios beside the policy.**
- **Installs from Homebrew and crates.io.** Run `brew install --cask romnn/tap/hellnah` or `cargo install hellnah`.
