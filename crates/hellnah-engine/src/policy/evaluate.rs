//! Matching rules against executions and combining their decisions for a call.
//!
//! Only a rule that matches `yes` applies its decision.
//! A rule that matches `unknown`, as every rule matches an opaque execution, decides nothing,
//! but keeps the call from being allowed.
//!
//! The call is denied if a deny rule matches any execution, else asks if an ask rule does, else
//! is allowed when it has an execution, an allow rule matches every execution, every program in
//! it is a builtin or a file in the `programs` location, and no rule matched as unknown;
//! otherwise it is left to the harness.

use std::collections::BTreeMap;

use super::locations::PROGRAMS;
use super::{Condition, Locations, Named, Policy, Rule};
use crate::decision::{Decision, Verdict};
use crate::execution::{Arg, EffectKind, Execution, Identity, Program, Run, Subcommand};
use crate::fs::{Entry, FsView};
use crate::models::{self, options, options::Reading};
use crate::path::Place;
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
    /// Returns whether a rule decided the call: it matched `yes` with the call's decision.
    pub(crate) fn decided_by(&self, index: usize, rule: &Rule) -> bool {
        self.matched.get(&index) == Some(&Truth::Yes) && rule.decision == self.verdict.decision
    }
}

/// Collects the decisions of every execution in one reading of a call.
pub(crate) struct Evaluator<'policy> {
    policy: &'policy Policy,
    locations: &'policy Locations,
    denied: bool,
    asked: bool,
    runs: usize,
    /// Whether an allow rule matched every execution and no rule matched as unknown.
    all_allowed: bool,
    matched: BTreeMap<usize, Truth>,
    /// The reasons of the rules that matched `yes`.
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
    pub(crate) fn new(policy: &'policy Policy, locations: &'policy Locations) -> Self {
        Self {
            policy,
            locations,
            denied: false,
            asked: false,
            runs: 0,
            all_allowed: true,
            matched: BTreeMap::new(),
            reasons: Vec::new(),
            undecided: Vec::new(),
            #[cfg(test)]
            observed: Vec::new(),
        }
    }

    /// Records how a rule's condition matched one execution, keeping the strongest answer.
    fn record(&mut self, rule: usize, truth: Truth) {
        if truth != Truth::No {
            let entry = self.matched.entry(rule).or_insert(truth);
            *entry = (*entry).max(truth);
        }
    }

    /// Takes one execution into account.
    pub(crate) fn observe(&mut self, execution: &Execution, view: FsView<'_>) {
        #[cfg(test)]
        self.observed.push(execution.clone());
        match execution {
            Execution::Opaque { reason } => {
                self.all_allowed = false;
                for index in 0..self.policy.rules().len() {
                    self.record(index, Truth::Unknown);
                }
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
                    add(&mut self.reasons, reason);
                }
                (Decision::AskUser, Truth::Yes) => {
                    self.asked = true;
                    add(&mut self.reasons, reason);
                }
                (Decision::AlwaysDeny | Decision::AskUser, Truth::Unknown) => {
                    self.all_allowed = false;
                    add(&mut self.undecided, format!("could not rule out: {reason}"));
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
    pub(crate) fn trusted(&self, program: &Program) -> bool {
        match &program.identity {
            Identity::Builtin => true,
            Identity::File(place) => self.locations.trusts_program(place),
        }
    }

    fn matches(&self, condition: &Condition, run: &Run, view: &FsView<'_>) -> Truth {
        match condition {
            Condition::Command {
                commands,
                if_any,
                unless_any,
                if_option,
                unless_args,
            } => {
                // An entry matches when it names the program and the options it reads give
                // one of `if_option`.
                let mut words = Truth::No;
                let mut entries = Truth::No;
                for named in commands {
                    let named_words = self.words(named, run);
                    if named_words != Truth::No {
                        words = words.or(named_words);
                        entries = entries.or(named_words.and(self.option(named, run, if_option)));
                    }
                }
                if words == Truth::No {
                    return Truth::No;
                }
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
                let excused_by_args = excused_by_args(commands, unless_args, run);
                entries
                    .and(wanted)
                    .and(excused.not())
                    .and(excused_by_args.not())
            }
            Condition::Path {
                effects,
                inside,
                outside,
            } => {
                let inside = (!inside.is_empty()).then(|| self.locations.union(inside));
                let lifts_programs = outside.iter().any(|name| name == PROGRAMS);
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
                    // `programs` trusts a file a script's path leads to, as it trusts a program
                    // reached through a link, whatever the path is named. A directory is not
                    // trusted, since the file in it that runs may lead anywhere.
                    let trusted_script = lifts_programs
                        && effect.kind == EffectKind::Execute
                        && self.locations.trusts_program(&effect.target.object)
                        && matches!(
                            &effect.target.object,
                            Place::Exact(path) if matches!(view.entry_of(path), Some(Entry::File { .. }))
                        );
                    let out_location = match &outside {
                        Some(_) if trusted_script => Truth::No,
                        Some(location) => location.outside(effect, view),
                        None => Truth::Yes,
                    };
                    kind.and(in_location).and(out_location)
                }))
            }
        }
    }

    /// Returns whether a rule entry names the program that runs, with its subcommand.
    fn words(&self, named: &Named, run: &Run) -> Truth {
        names_run(self.policy, named, run)
    }

    /// Returns whether a run gives one of `if_option`, or `yes` when there is none.
    fn option(&self, named: &Named, run: &Run, if_option: &[String]) -> Truth {
        if if_option.is_empty() {
            return Truth::Yes;
        }
        gives(self.policy, named, run, if_option)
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
            matched: self.matched,
        }
    }
}

/// Adds a reason once.
fn add(reasons: &mut Vec<String>, reason: String) {
    if !reasons.contains(&reason) {
        reasons.push(reason);
    }
}

/// Returns whether a run's arguments are exactly one of `unless_args` after the words of a
/// rule entry that names the program that runs; another entry's words never excuse it.
/// Returns whether a rule entry names the program that runs, with its subcommand.
pub(crate) fn names_run(policy: &Policy, named: &Named, run: &Run) -> Truth {
    // `*` names every execution, even one of a program nobody named.
    if named.program == "*" {
        return Truth::Yes;
    }
    run.program
        .as_ref()
        .filter(|actual| actual.name == named.program)
        .map_or(Truth::No, |actual| {
            if models::has_model(&actual.name) {
                subcommand_match(&actual.subcommand, &named.subcommand)
            } else {
                let arities = policy.arities();
                arities.words(&actual.name, &actual.args, &named.subcommand)
            }
        })
}

/// Returns whether a run gives one of these options: among the subcommand's own options for an
/// entry that names a subcommand, and among the options before it too for one that names only
/// the program, or every program.
pub(crate) fn gives(policy: &Policy, named: &Named, run: &Run, spellings: &[String]) -> Truth {
    let Some(program) = &run.program else {
        return Truth::No;
    };
    let leading = if named.program == "*" || named.subcommand.is_empty() {
        let options = &program.leading.options;
        Truth::any(spellings.iter().map(|spelling| options.gives(spelling)))
    } else {
        Truth::No
    };
    let own = match &program.options {
        Reading::Known(parsed) => {
            Truth::any(spellings.iter().map(|spelling| parsed.gives(spelling)))
        }
        Reading::Unknown => Truth::Unknown,
        // Only the program's own reading knows which words are values, so the raw readers
        // apply only without one.
        Reading::Raw => match program.args.get(program.leading.words..) {
            Some(args) => policy
                .arities()
                .option(&program.name, args, spellings)
                .unwrap_or_else(|| options::given(args, spellings)),
            None => Truth::Unknown,
        },
    };
    leading.or(own)
}

fn excused_by_args(commands: &[Named], unless_args: &[Vec<String>], run: &Run) -> Truth {
    let Some(program) = &run.program else {
        return Truth::No;
    };
    Truth::any(
        commands
            .iter()
            .filter(|named| named.program == "*" || named.program == program.name)
            .flat_map(|named| {
                unless_args
                    .iter()
                    .map(|words| exactly(&program.args, &named.subcommand, words))
            }),
    )
}

/// Returns whether `args` are exactly the named words followed by `words`.
///
/// A word the walk could not read may be any word, so it makes the answer unknown, never `yes`.
/// Arguments that do not start with the named words, such as an option before them, are never
/// excused.
fn exactly(args: &[Arg], named: &[String], words: &[String]) -> Truth {
    let wanted: Vec<&String> = named.iter().chain(words).collect();
    if args.len() != wanted.len() {
        return Truth::No;
    }
    args.iter()
        .zip(wanted)
        .map(|(arg, word)| match arg {
            Arg::Literal(text) => Truth::from_bool(text == word),
            Arg::Pipe(_) => Truth::No,
            Arg::Unknown { .. } | Arg::Below { .. } => Truth::Unknown,
        })
        .fold(Truth::Yes, Truth::and)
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
