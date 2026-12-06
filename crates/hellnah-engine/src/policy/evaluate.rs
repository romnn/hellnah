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

use super::{Locations, Named, Policy, Rule};
use crate::condition::{Subject, View};
use crate::decision::{Decision, Verdict};
use crate::execution::{EffectKind, Execution, Identity, Program, Run, Subcommand};
use crate::fs::FsView;
use crate::models;
use crate::request::Dialect;
use crate::truth::Truth;

/// The decision for a call and how far it reached each rule's branches.
#[derive(Clone, Debug)]
pub(crate) struct Outcome {
    pub(crate) verdict: Verdict,
    /// How surely the call reached the branches of the rules it was decided under, before
    /// answers and the trust in programs apply, which a rule's examples read when it is alone.
    pub(crate) reached: Reached,
    /// Every execution taken into account, in order, with the rules it reached, when traced.
    pub(crate) trace: Option<Vec<Traced>>,
}

/// One execution the evaluator took into account, and how far it reached each rule whose
/// subject it may match.
#[derive(Clone, Debug)]
pub(crate) struct Traced {
    /// The shell whose reading of the command ran it, `None` for a file tool's call.
    pub(crate) reading: Option<Dialect>,
    pub(crate) execution: Execution,
    /// The rules whose subject it may match, in the policy's order.
    pub(crate) rules: Vec<RuleTrace>,
}

/// How surely an execution reached one rule's branches.
#[derive(Clone, Debug)]
pub(crate) struct RuleTrace {
    /// The rule's file and label.
    pub(crate) rule: String,
    pub(crate) then: Truth,
    /// `None` for a rule without `else`.
    pub(crate) otherwise: Option<Truth>,
}

/// How surely a call reached a rule's `then` and its `else`, the strongest over its executions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Reached {
    pub(crate) then: Truth,
    pub(crate) otherwise: Truth,
}

impl Reached {
    const NEITHER: Self = Self {
        then: Truth::No,
        otherwise: Truth::No,
    };

    fn max(self, other: Self) -> Self {
        Self {
            then: self.then.max(other.then),
            otherwise: self.otherwise.max(other.otherwise),
        }
    }
}

/// The reasons of the rules that gave one answer, and what each matched.
#[derive(Default)]
struct Answered {
    reasons: Vec<String>,
    triggers: Vec<String>,
}

impl Answered {
    fn add(&mut self, trigger: String, reason: String) {
        add(&mut self.triggers, trigger);
        add(&mut self.reasons, reason);
    }

    fn is_empty(&self) -> bool {
        self.reasons.is_empty()
    }
}

/// Collects the decisions of every execution in one reading of a call.
pub(crate) struct Evaluator<'policy> {
    policy: &'policy Policy,
    locations: &'policy Locations,
    /// The rules that apply: the policy's, or the one whose examples run.
    rules: &'policy [Rule],
    runs: usize,
    /// Whether an allow rule matched every execution and no rule matched as unknown.
    all_allowed: bool,
    reached: Reached,
    /// The rules that denied, and those that asked.
    denials: Answered,
    asks: Answered,
    /// Why the call is not allowed: the rules hellnah could not settle, the code the walk
    /// could not analyze, and each execution no allow covered.
    undecided: Vec<String>,
    /// Every execution taken into account, with the rules it reached, when something reads
    /// them, as `explain` does.
    pub(crate) trace: Option<Vec<Traced>>,
}

impl<'policy> Evaluator<'policy> {
    pub(crate) fn new(
        policy: &'policy Policy,
        locations: &'policy Locations,
        only: Option<usize>,
    ) -> Self {
        let rules = match only {
            Some(index) => policy.rules().get(index..=index).unwrap_or_default(),
            None => policy.rules(),
        };
        Self {
            policy,
            locations,
            rules,
            runs: 0,
            all_allowed: true,
            reached: Reached::NEITHER,
            denials: Answered::default(),
            asks: Answered::default(),
            undecided: Vec::new(),
            trace: None,
        }
    }

    /// Keeps every execution and the rules it reached, for `explain` and the tests.
    #[must_use]
    pub(crate) fn traced(mut self) -> Self {
        self.trace = Some(Vec::new());
        self
    }

    /// Records how surely an execution reached a rule's branches, keeping the strongest.
    fn record(&mut self, reached: Reached) {
        self.reached = self.reached.max(reached);
    }

    /// Takes one execution into account.
    pub(crate) fn observe(&mut self, execution: &Execution, view: FsView<'_>) {
        if let Some(trace) = &mut self.trace {
            trace.push(Traced {
                reading: None,
                execution: execution.clone(),
                rules: Vec::new(),
            });
        }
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
        for rule in self.rules {
            let mut reached = Reached::NEITHER;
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
                            reached =
                                reached.max(self.apply(rule, words, true, &view, &mut allowed));
                        }
                    }
                }
                Subject::Every => {
                    let view = View::Run {
                        run,
                        named: None,
                        policy,
                    };
                    reached = reached.max(self.apply(rule, Truth::Yes, false, &view, &mut allowed));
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
                            reached =
                                reached.max(self.apply(rule, kind, false, &view, &mut allowed));
                        }
                    }
                }
            }
            if reached != Reached::NEITHER {
                self.record(reached);
                if let Some(traced) = self.trace.as_mut().and_then(|trace| trace.last_mut()) {
                    traced.rules.push(RuleTrace {
                        rule: format!("{}: {}", file_name(&rule.file), rule.label),
                        then: reached.then,
                        otherwise: rule.otherwise.map(|_| reached.otherwise),
                    });
                }
            }
        }
        // Even a wrapper that needs no allow of its own must be the program it claims to be.
        let trusted = run
            .program
            .as_ref()
            .is_none_or(|program| self.trusted(program));
        if !run.transparent {
            self.runs += 1;
            self.all_allowed &= allowed && run.program.is_some();
            let reason = match &run.program {
                Some(program) if !allowed => {
                    Some(format!("no rule allows `{}`", program.command_line()))
                }
                Some(_) => None,
                None => Some("an allow covers commands, never a file tool".to_owned()),
            };
            if let Some(reason) = reason {
                add(&mut self.undecided, reason);
            }
        }
        if let Some(program) = run.program.as_ref().filter(|_| !trusted) {
            self.all_allowed = false;
            add(
                &mut self.undecided,
                format!("`{}` may run a file outside `programs`", program.name),
            );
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
    /// when `named`, notes in `allow` whether its allow applies to the run, and returns how
    /// surely the run reached its branches.
    fn apply(
        &mut self,
        rule: &Rule,
        subject: Truth,
        named: bool,
        view: &View<'_>,
        allowed: &mut bool,
    ) -> Reached {
        let when = match &rule.when {
            None => Truth::Yes,
            Some(condition) => match condition.evaluate(view) {
                Ok(truth) => truth,
                // The checks leave only hellnah's own unknowns, so this is a defect, which
                // denies like every other failure.
                Err(error) => {
                    self.denials.add(
                        rule.label.clone(),
                        format!("{} failed to evaluate: {error}", rule.label),
                    );
                    return Reached::NEITHER;
                }
            },
        };
        let reached = Reached {
            then: subject.and(when),
            otherwise: subject.and(when.not()),
        };
        let reason = rule
            .reason
            .clone()
            .unwrap_or_else(|| format!("{} matched", rule.label));
        for (truth, answer) in [
            (reached.then, Some(rule.then)),
            (reached.otherwise, rule.otherwise),
        ] {
            match (answer, truth) {
                (Some(Decision::AlwaysDeny), Truth::Yes) => {
                    self.denials.add(trigger(rule, view), reason.clone());
                }
                (Some(Decision::AskUser), Truth::Yes) => {
                    self.asks.add(trigger(rule, view), reason.clone());
                }
                // A command the rule names, about which hellnah cannot tell whether the
                // restriction applies, needs a person (#89).
                (Some(Decision::AlwaysDeny | Decision::AskUser), Truth::Unknown)
                    if named && subject == Truth::Yes =>
                {
                    self.asks
                        .add(trigger(rule, view), format!("could not rule out: {reason}"));
                }
                (Some(Decision::AlwaysDeny | Decision::AskUser), Truth::Unknown) => {
                    self.all_allowed = false;
                    add(&mut self.undecided, format!("could not rule out: {reason}"));
                }
                // An allow needs the real program, not a file that happens to share its name.
                (Some(Decision::Allow), Truth::Yes) => *allowed = true,
                (Some(_) | None, _) => {}
            }
        }
        reached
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
        let decision = if !self.denials.is_empty() {
            Decision::AlwaysDeny
        } else if !self.asks.is_empty() {
            Decision::AskUser
        } else if self.runs > 0 && self.all_allowed {
            Decision::Allow
        } else {
            Decision::LetHarnessDecide
        };
        let (reasons, triggers) = match decision {
            Decision::AlwaysDeny => (self.denials.reasons, self.denials.triggers),
            Decision::AskUser => (self.asks.reasons, self.asks.triggers),
            // Every answer but an allow says why; an allow needs a program of the call's own,
            // which wrappers and the shell's own steps are not.
            Decision::LetHarnessDecide if self.undecided.is_empty() => (
                vec!["the call runs no program but wrappers and the shell's own steps".to_owned()],
                Vec::new(),
            ),
            Decision::LetHarnessDecide => (self.undecided, Vec::new()),
            Decision::Allow => (Vec::new(), Vec::new()),
        };
        Outcome {
            verdict: Verdict {
                decision,
                reasons,
                triggers,
            },
            reached: self.reached,
            trace: self.trace,
        }
    }
}

/// Returns what a rule matched, for the start of its reason: the command line of the program
/// that runs, such as `git reset --hard`, or the access and the path, where the path leads when
/// that is elsewhere, and the rule's condition when it is short.
fn trigger(rule: &Rule, view: &View<'_>) -> String {
    const LONGEST: usize = 60;
    let cut = |text: String| match text.char_indices().nth(LONGEST) {
        Some((end, _)) => format!("{}…", text.get(..end).unwrap_or_default()),
        None => text,
    };
    match view {
        View::Run { run, .. } => match &run.program {
            Some(program) => cut(program.command_line()),
            // A run without a program in a shell is the shell's own redirection.
            None if run.transparent => "a redirection".to_owned(),
            None => "a file tool".to_owned(),
        },
        View::Access { effect, .. } => {
            let (name, object) = (&effect.target.name, &effect.target.object);
            let mut trigger = format!("{} {}", effect.kind.name(), name.described());
            if name != object {
                trigger.push_str(" -> ");
                trigger.push_str(&object.described());
            }
            if let Some(condition) = rule.when.as_ref().filter(|when| when.source.len() <= 40) {
                trigger.push_str(", ");
                trigger.push_str(condition.source.trim());
            }
            cut(trigger)
        }
    }
}

/// Returns the last component of a policy file's name, which is enough to find it.
fn file_name(file: &str) -> &str {
    file.rsplit(['/', '\\']).next().unwrap_or(file)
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
            triggers: Vec::new(),
        },
        reached: Reached::NEITHER,
        trace: None,
    };
    for outcome in outcomes {
        combined.reached = combined.reached.max(outcome.reached);
        if let Some(trace) = outcome.trace {
            combined.trace.get_or_insert_default().extend(trace);
        }
        if outcome.verdict.decision == decision {
            for reason in outcome.verdict.reasons {
                add(&mut combined.verdict.reasons, reason);
            }
            for trigger in outcome.verdict.triggers {
                add(&mut combined.verdict.triggers, trigger);
            }
        }
    }
    combined
}
