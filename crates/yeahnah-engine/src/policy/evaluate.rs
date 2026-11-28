//! Matching rules against executions and combining their decisions for a call.
//!
//! Each execution gets the strictest decision among its rules:
//!
//! - a deny or ask rule that matches `yes` gives its decision;
//! - a deny or ask rule that matches `unknown` gives `ask_user`;
//! - an allow rule allows only on `yes`.
//!
//! An opaque execution matches every rule as `unknown`.
//! The call is denied if any execution is, else asks if any does, else is allowed when it has
//! an execution, every execution is allowed, every program in it is a builtin or a file in the
//! `programs` location, and nothing is opaque; otherwise it is left to the harness.

use std::collections::BTreeMap;

use super::{Condition, Locations, Policy, Rule};
use crate::decision::{Decision, Verdict};
use crate::execution::{EffectKind, Execution, Identity, Program, Run, Subcommand};
use crate::fs::FsView;
use crate::truth::Truth;

/// The decision for a call and how each rule matched it.
#[derive(Clone, Debug)]
pub(crate) struct Outcome {
    pub(crate) verdict: Verdict,
    /// Every rule whose condition matched some execution, by index, with its strongest
    /// answer, before decisions and the trust in programs apply.
    pub(crate) matched: BTreeMap<usize, Truth>,
}

impl Outcome {
    /// Returns how a rule took part in the decision: `Yes` when it matched with the call's
    /// decision, and `Unknown` when it is a deny or ask rule whose unknown match made the call
    /// ask; `None` when it did not decide the call.
    pub(crate) fn decided_by(&self, index: usize, rule: &Rule) -> Option<Truth> {
        let truth = *self.matched.get(&index)?;
        let decision = self.verdict.decision;
        let decides = match truth {
            Truth::Yes => rule.decision == decision,
            Truth::Unknown => decision == Decision::AskUser && rule.decision != Decision::Allow,
            Truth::No => false,
        };
        decides.then_some(truth)
    }
}

/// Collects the decisions of every execution in one reading of a call.
pub(crate) struct Evaluator<'policy> {
    policy: &'policy Policy,
    locations: &'policy Locations,
    denied: bool,
    asked: bool,
    runs: usize,
    all_allowed: bool,
    opaque: bool,
    matched: BTreeMap<usize, Truth>,
    reasons: Vec<String>,
}

impl<'policy> Evaluator<'policy> {
    pub(crate) fn new(policy: &'policy Policy, locations: &'policy Locations) -> Self {
        Self {
            policy,
            locations,
            denied: false,
            asked: false,
            runs: 0,
            all_allowed: true,
            opaque: false,
            matched: BTreeMap::new(),
            reasons: Vec::new(),
        }
    }

    /// Records how a rule's condition matched one execution, keeping the strongest answer.
    fn record(&mut self, rule: usize, truth: Truth) {
        if truth != Truth::No {
            let entry = self.matched.entry(rule).or_insert(truth);
            *entry = (*entry).max(truth);
        }
    }

    fn reason(&mut self, reason: String) {
        if !self.reasons.contains(&reason) {
            self.reasons.push(reason);
        }
    }

    /// Takes one execution into account.
    pub(crate) fn observe(&mut self, execution: &Execution, view: FsView<'_>) {
        match execution {
            Execution::Opaque { reason } => {
                self.opaque = true;
                self.all_allowed = false;
                let policy = self.policy;
                for (index, rule) in policy.rules().iter().enumerate() {
                    self.record(index, Truth::Unknown);
                    if rule.decision != Decision::Allow {
                        self.asked = true;
                        self.reason(format!("part of the command cannot be analyzed: {reason}"));
                    }
                }
            }
            Execution::Run(run) => self.observe_run(run, &view),
        }
    }

    fn observe_run(&mut self, run: &Run, view: &FsView<'_>) {
        let mut allowed = false;
        let policy = self.policy;
        for (index, rule) in policy.rules().iter().enumerate() {
            let truth = self.matches(&rule.condition, run, view);
            self.record(index, truth);
            let reason = rule
                .reason
                .clone()
                .unwrap_or_else(|| format!("{} matched", rule.label));
            match (rule.decision, truth) {
                (Decision::AlwaysDeny, Truth::Yes) => {
                    self.denied = true;
                    self.reason(reason);
                }
                (Decision::AskUser, Truth::Yes) => {
                    self.asked = true;
                    self.reason(reason);
                }
                (Decision::AlwaysDeny | Decision::AskUser, Truth::Unknown) => {
                    self.asked = true;
                    self.reason(format!("could not rule out: {reason}"));
                }
                // An allow needs the real program, not a file that happens to share its name.
                (Decision::Allow, Truth::Yes) => {
                    allowed |= run
                        .program
                        .as_ref()
                        .is_some_and(|program| self.trusted(program));
                }
                _ => {}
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
    fn trusted(&self, program: &Program) -> bool {
        match &program.identity {
            Identity::Builtin => true,
            Identity::File(place) => self.locations.trusts_program(place),
        }
    }

    fn matches(&self, condition: &Condition, run: &Run, view: &FsView<'_>) -> Truth {
        match condition {
            Condition::Command {
                program,
                subcommand,
                if_any,
                unless_any,
            } => {
                let Some(actual) = &run.program else {
                    return Truth::No;
                };
                if actual.name != *program {
                    return Truth::No;
                }
                let words = subcommand_match(&actual.subcommand, subcommand);
                // Facts of a subcommand that could not be established are unknown too.
                let missing = if words == Truth::Yes {
                    Truth::No
                } else {
                    Truth::Unknown
                };
                let fact = |name: &String| {
                    run.facts
                        .iter()
                        .find(|(fact, _)| *fact == name.as_str())
                        .map_or(missing, |&(_, truth)| truth)
                };
                let wanted = if if_any.is_empty() {
                    Truth::Yes
                } else {
                    Truth::any(if_any.iter().map(fact))
                };
                let excused = if unless_any.is_empty() {
                    Truth::No
                } else {
                    Truth::any(unless_any.iter().map(fact))
                };
                words.and(wanted).and(excused.not())
            }
            Condition::Path {
                effects,
                inside,
                outside,
            } => {
                let inside = (!inside.is_empty()).then(|| self.locations.union(inside));
                let outside = (!outside.is_empty()).then(|| self.locations.union(outside));
                Truth::any(run.effects.iter().map(|effect| {
                    let kind = if effects.contains(&effect.kind) {
                        Truth::Yes
                    } else if effect.kind == EffectKind::Unknown {
                        Truth::Unknown
                    } else {
                        Truth::No
                    };
                    if kind == Truth::No {
                        return Truth::No;
                    }
                    let in_location = inside
                        .as_ref()
                        .map_or(Truth::Yes, |location| location.inside(effect, view));
                    let out_location = outside
                        .as_ref()
                        .map_or(Truth::Yes, |location| location.outside(effect, view));
                    kind.and(in_location).and(out_location)
                }))
            }
        }
    }

    /// Returns the decision for this reading and how each rule matched it.
    pub(crate) fn finish(self) -> Outcome {
        let decision = if self.denied {
            Decision::AlwaysDeny
        } else if self.asked {
            Decision::AskUser
        } else if self.runs > 0 && self.all_allowed && !self.opaque {
            Decision::Allow
        } else {
            Decision::LetHarnessDecide
        };
        let reasons = match decision {
            Decision::AlwaysDeny | Decision::AskUser => self.reasons,
            Decision::Allow | Decision::LetHarnessDecide => Vec::new(),
        };
        Outcome {
            verdict: Verdict { decision, reasons },
            matched: self.matched,
        }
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
        matched: BTreeMap::new(),
    };
    for outcome in outcomes {
        for (rule, truth) in outcome.matched {
            let entry = combined.matched.entry(rule).or_insert(truth);
            *entry = (*entry).max(truth);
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
