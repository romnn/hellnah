# Decision records

| # | Decision |
| --- | --- |
| [1](0001-brush-parser-checked-against-bash.md) | brush-parser reads shell commands, and bash itself checks it |
| [2](0002-rule-conditions-are-one-checked-cel-expression.md) | Rule conditions are one checked CEL expression over one call model |
| [3](0003-three-answers-and-no-rule-leaves-the-harness.md) | Three answers, and no rule means the harness decides |
| [4](0004-decisions-combine-by-strength.md) | Decisions combine by strength, never by order |
| [5](0005-ask-means-a-person.md) | Ask means a person |
| [6](0006-the-engine-holds-knowledge-the-policy-holds-decisions.md) | The engine holds knowledge, the policy holds decisions |
| [7](0007-effects-land-on-resolved-paths.md) | Effects land on resolved paths |
| [8](0008-one-binary-a-fresh-run-per-call.md) | One Rust binary, a fresh run per call, no daemon |
| [9](0009-the-policy-holds-every-rule.md) | The policy holds every rule, and nothing is exported |
| [10](0010-shell-readings-combine-for-safety.md) | Shell readings combine for safety |
| [11](0011-no-project-policy-files.md) | No project policy files |
| [12](0012-mit-with-no-gpl-code.md) | MIT, with no GPL code vendored or linked |
| [13](0013-hellnah-test-validates-a-policy.md) | `hellnah test` validates a policy, and every load runs the same checks |
| [14](0014-every-failure-is-a-deny.md) | Every failure hellnah can reach is a deny |
| [15](0015-the-hook-command-never-changes.md) | The hook command never changes |
| [16](0016-repository-state-from-read-only-git.md) | Repository state comes from read-only git, and is unknown on doubt |
| [17](0017-a-push-is-the-refs-it-requests.md) | A push is the refs it requests, and the remote is trusted |
| [18](0018-a-repository-is-the-github-name-a-call-requests.md) | A repository is the github.com name a call requests, and unknown on any doubt |
| [19](0019-read-only-comes-from-a-complete-account.md) | `read_only` comes from a complete account, and defaults to unknown |
| [20](0020-hellnah-decides-the-command-as-written.md) | hellnah decides the command as written, and the sandbox bounds what runs |
| [21](0021-git-add-and-commit-keep-a-pushs-facts.md) | `git add` and `git commit` keep the repository facts a later step reads |
| [22](0022-a-checkout-is-the-github-repository-its-remotes-name.md) | A checkout is the github.com repository its remotes name, and a clone passes its source's on |
| [23](0023-a-checkout-knows-its-remotes-and-an-init-has-none.md) | A checkout knows its remotes, and a repository `git init` makes in the command has none |
| [24](0024-git-calls-that-change-no-remote-keep-a-checkouts-repository.md) | Git calls that change no remote keep a checkout's repository and remotes |
| [25](0025-predicted-effects-are-checked-by-replay-under-strace.md) | Predicted effects are checked by replaying the corpus under strace |
| [26](0026-a-removal-leaves-nothing-and-a-mkdir-an-empty-directory.md) | A removal that succeeds leaves nothing, and a `mkdir` an empty directory |
| [27](0027-the-decision-logs-the-call-the-hook-answered.md) | The decision logs the call as the hook answered it, and the hook never stops it |
| [28](0028-eval-of-a-programs-environment-edits-sets-variables.md) | `eval` of a program's environment edits sets variables, and is no dynamic code |
| [29](0029-a-scripts-arguments-are-no-code.md) | A script's arguments are no code, and a value spliced into code stays dynamic |
| [30](0030-repository-facts-hold-across-changes-git-does-not-read.md) | Repository facts hold across changes to paths git does not read |
| [31](0031-an-interpreters-written-code-changes-only-what-its-words-name.md) | An interpreter's written code changes only what its words name |
| [32](0032-a-fetch-a-push-and-github-calls-keep-a-pushs-facts.md) | A fetch, a push and GitHub calls keep a push's facts |
| [33](0033-an-access-rule-may-read-which-command-makes-the-change.md) | An access rule may read which command makes the change |
| [34](0034-a-reading-that-runs-nothing-leaves-the-answer-to-the-others.md) | A reading that runs nothing leaves the answer to the others |
| [35](0035-an-opaque-child-changes-only-what-its-words-name.md) | An opaque child changes only what its program's words name |
| [36](0036-an-edit-in-place-leaves-a-file.md) | An edit in place leaves a file |
| [37](0037-a-loop-is-walked-from-every-state-an-iteration-may-start-in.md) | A loop is walked from every state an iteration may start in |
| [38](0038-a-search-does-not-read-what-its-filters-leave-out.md) | A search does not read what its filters leave out |
| [39](0039-a-committed-file-is-one-git-shows-unchanged.md) | A committed file is one git shows unchanged |
| [40](0040-a-rule-holds-for-a-search-by-one-path-it-reads.md) | A rule holds for a search by one path it reads |
| [41](0041-a-push-of-an-object-id-updates-the-ref-it-names.md) | A push of an object id updates the ref it names |
| [42](0042-a-rule-may-read-a-variable-the-call-gets.md) | A rule may read a variable the call gets |
| [43](0043-git-calls-on-files-keep-the-repository.md) | Git calls that change files, objects or the index keep the repository |
| [44](0044-a-variable-git-does-not-read-keeps-the-repository.md) | A variable git does not read keeps the repository |
