//! Running a policy's examples in a fixed context.
//!
//! Every example runs against its rule alone in [`World::example`], with bash and zsh as
//! candidate shells, so that it shows what that rule answers.

use std::fmt;

use super::corpus::{World, shell};
use super::evaluate::Outcome;
use super::{Example, Policy, PolicyError, Rule};
use crate::decision::Verdict;
use crate::request::{Action, FileAccess};
use crate::truth::Truth;

/// An example whose decision did not come out as its rule says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExampleFailure {
    /// The file that holds the rule.
    pub file: String,
    /// The rule the example belongs to.
    pub rule: String,
    /// The example's call, or empty for a branch no example reaches.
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

impl Policy {
    /// Decides a command in the fixed example context, with the policy's fixture as the
    /// filesystem.
    #[must_use]
    pub fn decide_example(&self, command: &str) -> Verdict {
        World::example(self).decide(self, &shell(command)).verdict
    }

    /// Runs every rule's examples, each against its rule alone, and returns those that failed.
    ///
    /// Each example must get the answer it expects. A rule needs an example that surely
    /// reaches its `then`, and one that surely reaches its `else` when it has one, so that a
    /// branch no call can reach does not load unnoticed.
    #[must_use]
    pub fn check_examples(&self) -> Vec<ExampleFailure> {
        let mut failures = Vec::new();
        for rule in self.rules() {
            let alone = self.alone(rule);
            let failure = |command: String, problem: String| ExampleFailure {
                file: rule.file.clone(),
                rule: rule.label.clone(),
                command,
                problem,
            };
            let (mut then, mut otherwise) = (false, false);
            for example in &rule.examples {
                let outcome = alone.run(example);
                if let Some(reached) = outcome.reached.get(&0) {
                    then |= reached.then == Truth::Yes;
                    otherwise |= reached.otherwise == Truth::Yes;
                }
                let decision = outcome.verdict.decision;
                if decision != example.expect {
                    let reasons = if outcome.verdict.reasons.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", outcome.verdict.reasons.join("; "))
                    };
                    failures.push(failure(
                        describe(example),
                        format!(
                            "expected {}, got {}{reasons}",
                            example.expect.policy_name(),
                            decision.policy_name()
                        ),
                    ));
                }
            }
            for problem in uncovered(rule, then, otherwise) {
                failures.push(failure(String::new(), problem.to_owned()));
            }
        }
        failures
    }
}

impl Policy {
    /// Checks that every rule has examples that surely reach its branches, as the load does,
    /// running each rule's examples only until they do.
    ///
    /// # Errors
    ///
    /// Returns [`PolicyError::Invalid`] for a rule with a branch no example surely reaches.
    pub fn check_branches(&self) -> Result<(), PolicyError> {
        for rule in self.rules() {
            let alone = self.alone(rule);
            let (mut then, mut otherwise) = (false, rule.otherwise.is_none());
            for example in &rule.examples {
                if then && otherwise {
                    break;
                }
                if let Some(reached) = alone.run(example).reached.get(&0) {
                    then |= reached.then == Truth::Yes;
                    otherwise |= reached.otherwise == Truth::Yes;
                }
            }
            if let Some(problem) = uncovered(rule, then, otherwise).next() {
                return Err(PolicyError::Invalid {
                    file: rule.file.clone(),
                    location: rule.label.clone(),
                    problem: problem.to_owned(),
                });
            }
        }
        Ok(())
    }

    /// Returns this policy with `rule` as its only rule, which its examples run against.
    fn alone(&self, rule: &Rule) -> Self {
        Self {
            rules: vec![rule.clone()],
            ..self.clone()
        }
    }

    /// Runs an example in the examples' world.
    fn run(&self, example: &Example) -> Outcome {
        World::example_in(self, example.cwd.as_deref()).decide(self, &example.action)
    }
}

/// Returns what a rule's examples leave unproven, given whether they surely reached its `then`
/// and its `else`.
fn uncovered(rule: &Rule, then: bool, otherwise: bool) -> impl Iterator<Item = &'static str> {
    let then = (!then).then_some("no example surely reaches `then`");
    let otherwise =
        (rule.otherwise.is_some() && !otherwise).then_some("no example surely reaches `else`");
    then.into_iter().chain(otherwise)
}

/// Describes an example's call for a failure message.
fn describe(example: &Example) -> String {
    match &example.action {
        Action::Shell { command, .. } => command.clone(),
        Action::File { access, path } => {
            let access = match access {
                FileAccess::Read => "read",
                FileAccess::Write => "write",
                FileAccess::Search => "search",
                FileAccess::List => "list",
                FileAccess::Delete => "delete",
            };
            format!("{access} {path}")
        }
    }
}
