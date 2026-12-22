//! Running a policy's examples in a fixed context.
//!
//! Every example runs against its rule alone in [`World::example`], with bash and zsh as
//! candidate shells, so that it shows what that rule answers.

use std::fmt;

use super::corpus::{World, shell};
use super::evaluate::Outcome;
use super::{Example, Locations, Policy, PolicyError, Rule};
use crate::condition::Condition;
use crate::decision::Verdict;
use crate::request::Action;
use crate::truth::Truth;

/// An example whose decision did not come out as its rule says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExampleFailure {
    /// The file that holds the rule.
    pub file: String,
    /// The rule the example belongs to.
    pub rule: String,
    /// The example's call, or `None` for a branch no example reaches.
    pub command: Option<String>,
    /// What came out instead.
    pub problem: String,
}

impl fmt::Display for ExampleFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}: ", self.file, self.rule)?;
        if let Some(command) = &self.command {
            write!(formatter, "{command:?}: ")?;
        }
        formatter.write_str(&self.problem)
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
        let mut world = ExampleWorld::default();
        for (index, rule) in self.rules().iter().enumerate() {
            let failure = |command: Option<String>, problem: String| ExampleFailure {
                file: rule.file.clone(),
                rule: rule.label.clone(),
                command,
                problem,
            };
            let (mut then, mut otherwise) = (false, false);
            for example in &rule.examples {
                let outcome = world.run(self, index, example);
                then |= outcome.reached.then == Truth::Yes;
                otherwise |= outcome.reached.otherwise == Truth::Yes;
                let decision = outcome.verdict.decision;
                if decision != example.expect {
                    let reasons = if outcome.verdict.reasons.is_empty() {
                        String::new()
                    } else {
                        {
                            let reasons: Vec<String> = outcome
                                .verdict
                                .reasons
                                .iter()
                                .map(ToString::to_string)
                                .collect();
                            format!(" ({})", reasons.join("; "))
                        }
                    };
                    failures.push(failure(
                        Some(describe(example)),
                        format!(
                            "expected {}, got {}{reasons}",
                            example.expect.name(),
                            decision.name()
                        ),
                    ));
                }
            }
            for problem in uncovered(rule, then, otherwise) {
                failures.push(failure(None, problem.to_owned()));
            }
        }
        failures
    }
}

impl Policy {
    /// Checks that every rule has examples that surely reach its branches, as the load does,
    /// running each rule's examples only until they do.
    ///
    /// A rule whose condition runs a check is left to [`Policy::check_examples`], since its
    /// examples would run the check on every load, with the examples' context, which the host
    /// the check reads knows nothing of.
    ///
    /// # Errors
    ///
    /// Returns [`PolicyError::Invalid`] for a rule with a branch no example surely reaches.
    pub fn check_branches(&self) -> Result<(), PolicyError> {
        let mut world = ExampleWorld::default();
        for (index, rule) in self.rules().iter().enumerate() {
            if rule.when.as_ref().is_some_and(Condition::runs_checks) {
                continue;
            }
            let (mut then, mut otherwise) = (false, rule.otherwise.is_none());
            for example in &rule.examples {
                if then && otherwise {
                    break;
                }
                let reached = world.run(self, index, example).reached;
                then |= reached.then == Truth::Yes;
                otherwise |= reached.otherwise == Truth::Yes;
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
}

/// The world examples run in, with the policy's locations in it, kept while they run in one
/// working directory.
#[derive(Default)]
struct ExampleWorld(Option<(Option<String>, World, Locations)>);

impl ExampleWorld {
    /// Runs an example of the rule at `index` in the examples' world, against that rule alone.
    fn run(&mut self, policy: &Policy, index: usize, example: &Example) -> Outcome {
        // The world of another working directory goes before the next one is built.
        if self.0.as_ref().is_some_and(|(cwd, ..)| *cwd != example.cwd) {
            self.0 = None;
        }
        let (_, world, locations) = self.0.get_or_insert_with(|| {
            let world = World::example_in(policy, example.cwd.as_deref());
            let locations = world.locations(policy);
            (example.cwd.clone(), world, locations)
        });
        world.decide_under(policy, locations, Some(index), &example.action)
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
        Action::Tool { tool, files, .. } => std::iter::once(format!("the {tool} tool"))
            .chain(files.iter().map(|file| file.path.clone()))
            .collect::<Vec<_>>()
            .join(" "),
    }
}
