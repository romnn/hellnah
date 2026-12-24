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

use super::{Locations, Named, PlainVariables, Policy, Rule};
use crate::condition::{Origin, Subject, View};
use crate::decision::{Decision, Reason, Verdict};
use crate::execution::{EffectKind, Execution, Identity, Program, Run, Subcommand};
use crate::fs::FsView;
use crate::models;
use crate::path::Place;
use crate::request::{Action, Dialect};
use crate::truth::Truth;

/// The decision for a call and how far it reached each rule's branches.
#[derive(Clone, Debug)]
pub(crate) struct Outcome {
    pub(crate) verdict: Verdict,
    /// Whether the reading ran nothing an allow could cover and nothing that keeps the call from
    /// one, as zsh runs nothing where a glob matches no file.
    pub(crate) idle: bool,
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

/// The reasons of the rules that gave one answer, each with what its rule matched.
#[derive(Default)]
struct Answered(Vec<Reason>);

impl Answered {
    fn add(&mut self, trigger: String, text: String) {
        add(
            &mut self.0,
            Reason {
                trigger: Some(trigger),
                text,
            },
        );
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Collects the decisions of every execution in one reading of a call.
pub(crate) struct Evaluator<'policy> {
    policy: &'policy Policy,
    locations: &'policy Locations,
    /// The call this reading is of.
    origin: &'policy Origin<'policy>,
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
        origin: &'policy Origin<'policy>,
        only: Option<usize>,
    ) -> Self {
        let rules = match only {
            Some(index) => policy.rules().get(index..=index).unwrap_or_default(),
            None => policy.rules(),
        };
        Self {
            policy,
            locations,
            origin,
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

    /// Takes the shell command as a whole into account, under the `call` rules.
    pub(crate) fn observe_call(&mut self) {
        let mut allowed = false;
        let view = View::Call {
            origin: self.origin,
        };
        for rule in self.rules {
            if matches!(rule.subject, Subject::Call) {
                let reached = self.apply(rule, Truth::Yes, false, &view, &mut allowed);
                self.record(reached);
            }
        }
    }

    /// Takes one execution into account, which starts in `dir`.
    pub(crate) fn observe(&mut self, execution: &Execution, view: FsView<'_>, dir: &Place) {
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
            Execution::Run(run) => self.observe_run(run, &view, dir),
        }
    }

    fn observe_run(&mut self, run: &Run, view: &FsView<'_>, dir: &Place) {
        let mut allowed = false;
        let (policy, origin) = (self.policy, self.origin);
        let run_view = |named, surely| View::Run {
            run,
            named,
            surely,
            policy,
            fs: view,
            dir,
            origin,
        };
        for rule in self.rules {
            let mut reached = Reached::NEITHER;
            match &rule.subject {
                // Each entry the run matches reads the condition with its own subcommand.
                Subject::Commands(entries) => {
                    for named in entries {
                        let words = runs(self.policy, named, run);
                        if words != Truth::No {
                            let view = run_view(Some(named), words == Truth::Yes);
                            reached =
                                reached.max(self.apply(rule, words, true, &view, &mut allowed));
                        }
                    }
                }
                // `"*"` covers every program a shell command runs, and the shell's own steps.
                Subject::Every if run.tool.is_some() => {}
                Subject::Every => {
                    let view = run_view(None, true);
                    reached = reached.max(self.apply(rule, Truth::Yes, false, &view, &mut allowed));
                }
                Subject::Tools(globs) => {
                    let named = run
                        .tool
                        .as_deref()
                        .is_some_and(|tool| globs.iter().any(|glob| glob.matches(tool, false)));
                    // A tool rule reads only the call, through its checks.
                    if named {
                        let view = View::Call { origin };
                        reached =
                            reached.max(self.apply(rule, Truth::Yes, true, &view, &mut allowed));
                    }
                }
                // A `call` rule reads the command as a whole, once, in `observe_call`.
                Subject::Call => {}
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
                                run,
                                policy,
                                locations: self.locations,
                                fs: view,
                                origin,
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
        if !run.transparent {
            self.count(run, allowed);
        }
        if let Some(program) = &run.program {
            self.vouch(program);
        }
    }

    /// Notes why a program keeps the call from an allow, even as a wrapper that needs no allow of
    /// its own: it may run a file outside `programs`, or the command sets a variable for it that
    /// the policy does not call plain, even one its model knows to leave what it does alone.
    fn vouch(&mut self, program: &Program) {
        if !self.trusted(&program.identity) {
            self.all_allowed = false;
            add(
                &mut self.undecided,
                format!("`{}` may run a file outside `programs`", program.name),
            );
        }
        if let Some(name) = &program.unlisted {
            self.all_allowed = false;
            add(
                &mut self.undecided,
                format!("the command sets `{name}` for `{}`", program.name),
            );
        }
    }

    /// Counts a run that needs an allow of its own, noting why it is not allowed unless an
    /// allow applies to it.
    fn count(&mut self, run: &Run, allowed: bool) {
        self.runs += 1;
        // The shell's own redirection is no command or tool that an allow could name.
        let reason = match (&run.program, &run.tool) {
            (Some(program), _) => format!("no rule allows `{}`", program.command_line()),
            (None, Some(tool)) => format!("no rule allows the `{tool}` tool"),
            (None, None) => "an allow covers commands and tools".to_owned(),
        };
        let named = run.program.is_some() || run.tool.is_some();
        self.all_allowed &= allowed && named;
        if !(allowed && named) {
            add(&mut self.undecided, reason);
        }
    }

    /// Returns the variables the policy calls plain, which change what no command does.
    pub(crate) const fn plain_variables(&self) -> &'policy PlainVariables {
        &self.policy.plain_variables
    }

    /// Returns whether what runs is a builtin or a file the policy trusts.
    pub(crate) fn trusted(&self, identity: &Identity) -> bool {
        match identity {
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
                // A check that gave no answer, or a defect of hellnah, since the load's checks
                // leave only hellnah's own unknowns; either denies like every other failure.
                Err(error) => {
                    self.denials.add(
                        trigger(view),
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
                    self.denials.add(trigger(view), reason.clone());
                }
                (Some(Decision::AskUser), Truth::Yes) => {
                    self.asks.add(trigger(view), reason.clone());
                }
                // A command the rule names, about which hellnah cannot tell whether the
                // restriction applies, needs a person (#89).
                (Some(Decision::AlwaysDeny | Decision::AskUser), Truth::Unknown)
                    if named && subject == Truth::Yes =>
                {
                    self.asks
                        .add(trigger(view), format!("could not rule out: {reason}"));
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
        let idle = decision == Decision::LetHarnessDecide && self.undecided.is_empty();
        let reasons = match decision {
            Decision::AlwaysDeny => self.denials.0,
            Decision::AskUser => self.asks.0,
            // Every answer but an allow says why; an allow needs a program of the call's own,
            // which wrappers and the shell's own steps are not.
            Decision::LetHarnessDecide if idle => vec![Reason::plain(
                "the call runs no program but wrappers and the shell's own steps",
            )],
            Decision::LetHarnessDecide => self.undecided.into_iter().map(Reason::plain).collect(),
            Decision::Allow => Vec::new(),
        };
        Outcome {
            verdict: Verdict { decision, reasons },
            idle,
            reached: self.reached,
            trace: self.trace,
        }
    }
}

/// Returns what a rule's subject matched, for the start of its reason: the program and the
/// command words a command rule names, such as `git push`, the program for `"*"`, or the access
/// and the path, with where it leads when that is elsewhere.
fn trigger(view: &View<'_>) -> String {
    match view {
        View::Run {
            named: Some(named), ..
        } => std::iter::once(named.program.as_str())
            .chain(named.subcommand.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" "),
        View::Run {
            run, named: None, ..
        } => match (&run.program, &run.tool) {
            (Some(program), _) => program.name.clone(),
            (None, Some(tool)) => format!("the {tool} tool"),
            // A run without a program or a tool is the shell's own redirection.
            (None, None) => "a redirection".to_owned(),
        },
        View::Access { effect, .. } => {
            let (name, object) = (&effect.target.name, &effect.target.object);
            let mut trigger = format!("{} {}", effect.kind.name(), name.described());
            if name != object {
                trigger.push_str(" -> ");
                trigger.push_str(&object.described());
            }
            trigger
        }
        View::Call { origin } => match &origin.request.action {
            Action::Tool { tool, .. } => format!("the {tool} tool"),
            Action::Shell { .. } => "the command".to_owned(),
        },
    }
}

/// Returns the last component of a policy file's name, which is enough to find it.
fn file_name(file: &str) -> &str {
    file.rsplit(['/', '\\']).next().unwrap_or(file)
}

/// Adds a reason once.
fn add<T: PartialEq>(reasons: &mut Vec<T>, reason: T) {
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

/// Returns whether a run is the command a rule names: `Yes` where it surely is, `Unknown` where
/// its words may make it so. A redirection's and a tool's runs have no program, so they are no
/// command.
pub(crate) fn runs(policy: &Policy, named: &Named, run: &Run) -> Truth {
    run.program
        .as_ref()
        .filter(|actual| actual.name == named.program)
        .map_or(Truth::No, |actual| {
            if models::has_model(&actual.name) {
                subcommand_match(&actual.subcommand, &named.subcommand)
            } else {
                policy
                    .arities()
                    .words(&actual.name, &actual.args, &named.subcommand)
            }
        })
}

/// Combines the outcomes of every reading: deny and ask take the union, and allow requires
/// every reading that is not idle to allow. Idle readings answer only where all of them are.
pub(crate) fn combine(outcomes: Vec<Outcome>) -> Outcome {
    let idle = outcomes.iter().all(|outcome| outcome.idle);
    let decision = outcomes
        .iter()
        .filter(|outcome| outcome.idle == idle)
        .map(|outcome| outcome.verdict.decision)
        .max()
        .unwrap_or(Decision::LetHarnessDecide);
    let mut combined = Outcome {
        verdict: Verdict {
            decision,
            reasons: Vec::new(),
        },
        idle,
        reached: Reached::NEITHER,
        trace: None,
    };
    for outcome in outcomes {
        combined.reached = combined.reached.max(outcome.reached);
        if let Some(trace) = outcome.trace {
            combined.trace.get_or_insert_default().extend(trace);
        }
        if outcome.idle == idle && outcome.verdict.decision == decision {
            for reason in outcome.verdict.reasons {
                add(&mut combined.verdict.reasons, reason);
            }
        }
    }
    combined
}
