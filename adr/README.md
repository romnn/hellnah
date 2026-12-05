# Decision records

Each record states one design decision, the context it was made in, and what follows from it.
A record that a later decision replaces stays, marked superseded.

| # | Decision |
| --- | --- |
| [1](0001-brush-parser-checked-against-bash.md) | brush-parser reads shell commands, and bash itself checks it |
| [2](0002-rule-conditions-are-one-checked-cel-expression.md) | Rule conditions are one checked CEL expression over one call model |
| [3](0003-three-answers-and-no-rule-leaves-the-harness.md) | Three answers, and no rule means the harness decides |
| [4](0004-decisions-combine-by-strength.md) | Decisions combine by strength, never by order |
| [5](0005-ask-means-a-person.md) | Ask means a person |
| [6](0006-the-engine-holds-knowledge-the-policy-holds-decisions.md) | The engine holds knowledge, the policy holds decisions |
| [7](0007-effects-land-on-resolved-paths.md) | Effects land on resolved paths |
| [8](0008-one-binary-one-process-per-call.md) | One Rust binary, one process per call, no daemon |
| [9](0009-the-policy-holds-every-rule.md) | The policy holds every rule, and nothing is exported |
| [10](0010-shell-readings-combine-for-safety.md) | Shell readings combine for safety |
| [11](0011-no-project-policy-files.md) | No project policy files |
| [12](0012-mit-with-no-gpl-code.md) | MIT, with no GPL code vendored or linked |
| [13](0013-hellnah-test-validates-a-policy.md) | `hellnah test` validates a policy, and every load runs the same checks |
| [14](0014-every-failure-is-a-deny.md) | Every failure hellnah can reach is a deny |
