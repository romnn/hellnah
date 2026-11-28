//! Running a policy's examples in a fixed context.
//!
//! Every example runs against the whole policy with workspace `/w`, home `/h`, the working
//! directory `/w`, `PATH` set to `/usr/bin:/bin` and `CDPATH` unset, `HOME` and `PATH` the only
//! variables in the environment, bash and zsh as candidate shells, and the policy's fixture as
//! the filesystem.

use std::fmt;

use super::Policy;
use super::evaluate::Outcome;
use crate::decision::Verdict;
use crate::engine;
use crate::fs::Fixture;
use crate::path::AbsPath;
use crate::request::{Action, Context, Dialect, Request};
use crate::truth::Truth;

/// An example whose decision did not come out as its rule says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExampleFailure {
    /// The file that holds the rule.
    pub file: String,
    /// The rule the example belongs to.
    pub rule: String,
    /// The example command.
    pub command: String,
    /// What came out instead.
    pub problem: String,
}

impl fmt::Display for ExampleFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{}: {}: {:?}: {}",
            self.file, self.rule, self.command, self.problem
        )
    }
}

/// Returns the fixed request examples run in.
fn example_request(command: &str) -> Request {
    Request {
        action: Action::Shell {
            command: command.to_owned(),
            shells: vec![Dialect::Bash, Dialect::Zsh],
        },
        context: Context {
            cwd: "/w".to_owned(),
            workspace: vec!["/w".to_owned()],
            tmp: vec!["/tmp".to_owned()],
            environment: [
                ("HOME", Some("/h")),
                ("PATH", Some("/usr/bin:/bin")),
                ("CDPATH", None),
            ]
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value.map(str::to_owned)))
            .collect(),
            exported: ["HOME", "PATH"].into_iter().map(str::to_owned).collect(),
        },
    }
}

impl Policy {
    /// Returns the filesystem examples run against: the fixture, with the workspace, home and
    /// temporary directories present.
    fn example_filesystem(&self) -> Fixture {
        let mut fixture = self.fixture().clone();
        for directory in ["w", "h", "tmp"] {
            fixture.add_directory(AbsPath::root().child(directory));
        }
        fixture
    }

    fn decide_example_outcome(&self, command: &str) -> Outcome {
        engine::decide_outcome(self, &example_request(command), &self.example_filesystem())
    }

    /// Decides a command in the fixed example context, with the policy's fixture as the
    /// filesystem.
    #[must_use]
    pub fn decide_example(&self, command: &str) -> Verdict {
        self.decide_example_outcome(command).verdict
    }

    /// Runs every rule's examples and returns those that failed.
    ///
    /// A `match` example must get exactly the rule's decision and be decided by the rule, or,
    /// when it expects `unknown`, be matched by the rule as unknown and never as `yes`, which
    /// leaves it to the harness.
    /// A `not_match` example must not match the rule at all, not even as unknown, whatever
    /// else decides it, and whether or not its decision and program would let it apply.
    #[must_use]
    pub fn check_examples(&self) -> Vec<ExampleFailure> {
        let mut failures = Vec::new();
        for (index, rule) in self.rules().iter().enumerate() {
            for example in &rule.examples {
                let outcome = self.decide_example_outcome(&example.command);
                let decision = outcome.verdict.decision;
                let problem = if example.matches && example.expects_unknown {
                    match outcome.matched.get(&index) {
                        Some(Truth::Unknown) => None,
                        Some(Truth::Yes) => Some(
                            "expected this rule to match as unknown, but it matched".to_owned(),
                        ),
                        Some(Truth::No) | None => Some(format!(
                            "expected this rule to match as unknown, but it did not match, got \
                             {decision}{}",
                            explanation(self, &outcome)
                        )),
                    }
                } else if example.matches {
                    (!outcome.decided_by(index, rule)).then(|| {
                        format!(
                            "expected {} decided by this rule, got {decision}{}",
                            rule.decision,
                            explanation(self, &outcome)
                        )
                    })
                } else {
                    outcome.matched.get(&index).map(|truth| match truth {
                        Truth::Unknown => {
                            "expected this rule not to match it, but it matched it as unknown"
                                .to_owned()
                        }
                        Truth::Yes | Truth::No => {
                            "expected this rule not to match it, but it matched it".to_owned()
                        }
                    })
                };
                if let Some(problem) = problem {
                    failures.push(ExampleFailure {
                        file: rule.file.clone(),
                        rule: rule.label.clone(),
                        command: example.command.clone(),
                        problem,
                    });
                }
            }
        }
        failures
    }
}

/// Names the rules behind an outcome, or why it was left to the harness, for a failure
/// message.
fn explanation(policy: &Policy, outcome: &Outcome) -> String {
    let labels: Vec<&str> = policy
        .rules()
        .iter()
        .enumerate()
        .filter(|&(index, rule)| outcome.decided_by(index, rule))
        .map(|(_, rule)| rule.label.as_str())
        .collect();
    if !labels.is_empty() {
        format!(" from {}", labels.join(", "))
    } else if outcome.verdict.reasons.is_empty() {
        String::new()
    } else {
        format!(" ({})", outcome.verdict.reasons.join("; "))
    }
}
