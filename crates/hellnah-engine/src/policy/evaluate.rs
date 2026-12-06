//! Matching rules against executions and combining their answers for a call.
//!
//! A rule's `then` applies where its subject matches and its condition holds, its `else` where
//! the subject matches and the condition does not. A branch hellnah cannot rule out decides
//! nothing, but keeps the call from being allowed, except that a deny or ask of a named command
//! whose condition hellnah cannot work out asks (#89). An opaque execution keeps the call from
//! being allowed.
//!
//! The call is denied if a deny applies to any execution, else asks if an ask does, else is
//! allowed when it has an execution, an allow applies to every execution, every program in it
//! is a builtin or a file in the `programs` location, and no restriction is left undecided;
//! otherwise it is left to the harness.

use std::collections::BTreeMap;

use super::{Locations, Named, Policy, Rule};
use crate::condition::{Subject, View};
use crate::decision::{Decision, Verdict};
use crate::execution::{EffectKind, Execution, Identity, Program, Run, Subcommand};
use crate::fs::FsView;
use crate::models;
use crate::truth::Truth;

/// The decision for a call and how far it reached each rule's branches.
#[derive(Clone, Debug)]
pub(crate) struct Outcome {
    pub(crate) verdict: Verdict,
    /// Every rule whose subject matched some execution, by index, with how surely each of its
    /// branches was reached, before answers and the trust in programs apply.
    pub(crate) reached: BTreeMap<usize, Reached>,
}

/// How surely a call reached a rule's `then` and its `else`, the strongest over its executions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Reached {
    pub(crate) then: Truth,
    pub(crate) otherwise: Truth,
}

impl Reached {
    fn max(self, other: Self) -> Self {
        Self {
            then: self.then.max(other.then),
            otherwise: self.otherwise.max(other.otherwise),
        }
    }
}

/// Collects the decisions of every execution in one reading of a call.
pub(crate) struct Evaluator<'policy> {
    policy: &'policy Policy,
    locations: &'policy Locations,
    /// The one rule that applies, by index, when the others do not, as for a rule's examples.
    only: Option<usize>,
    denied: bool,
    asked: bool,
    runs: usize,
    /// Whether an allow rule matched every execution and no rule matched as unknown.
    all_allowed: bool,
    reached: BTreeMap<usize, Reached>,
    /// The reasons of the rules that answered.
    reasons: Vec<String>,
    /// Why the call is left to the harness: the rules that matched as unknown, and the code
    /// the walk could not analyze.
    undecided: Vec<String>,
    /// Every execution the evaluator took into account, which the effect replay compares with
    /// what really ran, and the condition tests evaluate.
    #[cfg(test)]
    pub(crate) observed: Vec<Execution>,
}

impl<'policy> Evaluator<'policy> {
    pub(crate) fn new(
        policy: &'policy Policy,
        locations: &'policy Locations,
        only: Option<usize>,
    ) -> Self {
        Self {
            policy,
            locations,
            only,
            denied: false,
            asked: false,
            runs: 0,
            all_allowed: true,
            reached: BTreeMap::new(),
            reasons: Vec::new(),
            undecided: Vec::new(),
            #[cfg(test)]
            observed: Vec::new(),
        }
    }

    /// Records how surely an execution reached a rule's branches, keeping the strongest.
    fn record(&mut self, rule: usize, reached: Reached) {
        let entry = self.reached.entry(rule).or_insert(reached);
        *entry = entry.max(reached);
    }

    /// Takes one execution into account.
    pub(crate) fn observe(&mut self, execution: &Execution, view: FsView<'_>) {
        #[cfg(test)]
        self.observed.push(execution.clone());
        match execution {
            Execution::Opaque { reason } => {
                self.all_allowed = false;
                add(
                    &mut self.undecided,
                    format!("part of the command cannot be analyzed: {reason}"),
                );
            }
            Execution::Run(run) => self.observe_run(run, &view),
        }
    }

    fn observe_run(&mut self, run: &Run, view: &FsView<'_>) {
        let mut allowed = false;
        let policy = self.policy;
        let only = self.only;
        let rules = policy.rules().iter().enumerate();
        for (index, rule) in rules.filter(|&(index, _)| only.is_none_or(|only| only == index)) {
            match &rule.subject {
                // Each entry the run matches reads the condition with its own subcommand.
                Subject::Commands(entries) => {
                    for named in entries {
                        let words = self.words(named, run);
                        if words != Truth::No {
                            let view = View::Run {
                                run,
                                named: Some(named),
                                policy,
                            };
                            allowed |= self.apply(index, rule, words, true, &view, run);
                        }
                    }
                }
                Subject::Every => {
                    let view = View::Run {
                        run,
                        named: None,
                        policy,
                    };
                    allowed |= self.apply(index, rule, Truth::Yes, false, &view, run);
                }
                Subject::Access(kinds) => {
                    for effect in &run.effects {
                        let kind = if kinds.contains(&effect.kind) {
                            Truth::Yes
                        } else if effect.kind == EffectKind::Unknown {
                            Truth::Unknown
                        } else {
                            Truth::No
                        };
                        if kind != Truth::No {
                            let view = View::Access {
                                effect,
                                locations: self.locations,
                                fs: view,
                            };
                            self.apply(index, rule, kind, false, &view, run);
                        }
                    }
                }
            }
        }
        if !run.transparent {
            self.runs += 1;
            self.all_allowed &= allowed;
        }
        // Even a wrapper that needs no allow of its own must be the program it claims to be.
        if run
            .program
            .as_ref()
            .is_some_and(|program| !self.trusted(program))
        {
            self.all_allowed = false;
        }
    }

    /// Returns whether a program is a builtin or a file the policy trusts.
    pub(crate) fn trusted(&self, program: &Program) -> bool {
        match &program.identity {
            Identity::Builtin => true,
            Identity::File(place) => self.locations.trusts_program(place),
        }
    }

    /// Applies a rule's answers where its subject matched as `subject`, for a named command
    /// when `named`, and returns whether its allow applies to the run.
    fn apply(
        &mut self,
        index: usize,
        rule: &Rule,
        subject: Truth,
        named: bool,
        view: &View<'_>,
        run: &Run,
    ) -> bool {
        let when = match &rule.when {
            None => Truth::Yes,
            Some(condition) => match condition.evaluate(view) {
                Ok(truth) => truth,
                // The checks leave only hellnah's own unknowns, so this is a defect, which
                // denies like every other failure.
                Err(error) => {
                    self.denied = true;
                    add(
                        &mut self.reasons,
                        format!("{} failed to evaluate: {error}", rule.label),
                    );
                    return false;
                }
            },
        };
        let reached = Reached {
            then: subject.and(when),
            otherwise: subject.and(when.not()),
        };
        self.record(index, reached);
        let reason = rule
            .reason
            .clone()
            .unwrap_or_else(|| format!("{} matched", rule.label));
        let mut allowed = false;
        for (truth, answer) in [
            (reached.then, Some(rule.then)),
            (reached.otherwise, rule.otherwise),
        ] {
            match (answer, truth) {
                (Some(Decision::AlwaysDeny), Truth::Yes) => {
                    self.denied = true;
                    add(&mut self.reasons, reason.clone());
                }
                (Some(Decision::AskUser), Truth::Yes) => {
                    self.asked = true;
                    add(&mut self.reasons, reason.clone());
                }
                // A command the rule names, about which hellnah cannot tell whether the
                // restriction applies, needs a person (#89).
                (Some(Decision::AlwaysDeny | Decision::AskUser), Truth::Unknown)
                    if named && subject == Truth::Yes =>
                {
                    self.asked = true;
                    add(&mut self.reasons, format!("could not rule out: {reason}"));
                }
                (Some(Decision::AlwaysDeny | Decision::AskUser), Truth::Unknown) => {
                    self.all_allowed = false;
                    add(&mut self.undecided, format!("could not rule out: {reason}"));
                }
                // An allow needs the real program, not a file that happens to share its name.
                (Some(Decision::Allow), Truth::Yes) => {
                    allowed |= run
                        .program
                        .as_ref()
                        .is_some_and(|program| self.trusted(program));
                }
                (Some(_) | None, _) => {}
            }
        }
        allowed
    }

    /// Returns whether a rule entry names the program that runs, with its subcommand.
    fn words(&self, named: &Named, run: &Run) -> Truth {
        run.program
            .as_ref()
            .filter(|actual| actual.name == named.program)
            .map_or(Truth::No, |actual| {
                if models::has_model(&actual.name) {
                    subcommand_match(&actual.subcommand, &named.subcommand)
                } else {
                    let arities = self.policy.arities();
                    arities.words(&actual.name, &actual.args, &named.subcommand)
                }
            })
    }

    /// Returns the decision for this reading and how each rule matched it.
    pub(crate) fn finish(self) -> Outcome {
        let decision = if self.denied {
            Decision::AlwaysDeny
        } else if self.asked {
            Decision::AskUser
        } else if self.runs > 0 && self.all_allowed {
            Decision::Allow
        } else {
            Decision::LetHarnessDecide
        };
        let reasons = match decision {
            Decision::AlwaysDeny | Decision::AskUser => self.reasons,
            Decision::LetHarnessDecide => self.undecided,
            Decision::Allow => Vec::new(),
        };
        Outcome {
            verdict: Verdict { decision, reasons },
            reached: self.reached,
        }
    }
}

/// Adds a reason once.
fn add(reasons: &mut Vec<String>, reason: String) {
    if !reasons.contains(&reason) {
        reasons.push(reason);
    }
}

/// Returns whether a rule's subcommand words match what the model recognized.
fn subcommand_match(actual: &Subcommand, wanted: &[String]) -> Truth {
    match actual {
        Subcommand::Known(words) => Truth::from_bool(words.starts_with(wanted)),
        Subcommand::Partial(words) if words.starts_with(wanted) => Truth::Yes,
        Subcommand::Partial(words) if wanted.starts_with(words) => Truth::Unknown,
        Subcommand::Partial(_) => Truth::No,
    }
}

/// Combines the outcomes of every reading: deny and ask take the union, and allow requires
/// every reading to allow.
pub(crate) fn combine(outcomes: Vec<Outcome>) -> Outcome {
    let decision = outcomes
        .iter()
        .map(|outcome| outcome.verdict.decision)
        .max()
        .unwrap_or(Decision::LetHarnessDecide);
    let mut combined = Outcome {
        verdict: Verdict {
            decision,
            reasons: Vec::new(),
        },
        reached: BTreeMap::new(),
    };
    for outcome in outcomes {
        for (rule, reached) in outcome.reached {
            let entry = combined.reached.entry(rule).or_insert(reached);
            *entry = entry.max(reached);
        }
        if outcome.verdict.decision == decision {
            for reason in outcome.verdict.reasons {
                if !combined.verdict.reasons.contains(&reason) {
                    combined.verdict.reasons.push(reason);
                }
            }
        }
    }
    combined
}
