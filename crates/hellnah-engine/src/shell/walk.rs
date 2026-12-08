//! The walk over brush's tree: sequencing, scope, forks and merges, and loops.
//!
//! The walk carries a set of states, one per distinct path through the code so far.
//! It forks wherever the shell can go two ways, merges paths that reach a point with equal
//! states, and hands every execution to the evaluator as it meets it.
//! A path ends where the shell does, after `exec` or `exit`, and where the walk meets a step it
//! cannot follow, such as `eval` of unknown code or a loop over values it does not know, which
//! is opaque.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::rc::Rc;

use brush_parser::ast;

use super::parse;
use super::state::{Function, Outcomes, State, Value, dedup};
use super::words::Mode;
use crate::execution::{Arg, Execution, Identity, Program, Run, Stream};
use crate::fs::{Changes, Filesystem, FsView, Touched, Trace};
use crate::path::AbsPath;
use crate::policy::Evaluator;
use crate::repo::Lookups;
use crate::request::{Context, Dialect};

/// How many simple commands one decision may analyze, counting each path separately.
const MAX_STEPS: u32 = 4000;
/// How deeply the walk may recurse: into compound commands, and through `bash -c`, `eval`,
/// substitutions, function calls and the programs that run others.
///
/// Each of these adds one level, so the walk's own recursion stays within this many levels,
/// plus the depth of one word, test or arithmetic expression, which their parses bound.
pub(super) const MAX_DEPTH: u32 = 64;
/// How many distinct states one point of the walk may hold.
const MAX_STATES: usize = 32;
/// How many values a `for` loop may walk through, one iteration each.
const MAX_ITERATIONS: usize = 32;

/// What running a stretch of code produced.
pub(crate) struct Ran {
    pub(crate) outcomes: Outcomes,
    /// Its output, which is known only when every path through it printed the same text.
    pub(crate) stdout: Stream,
}

impl Ran {
    /// Outcomes where the step may have succeeded or failed, with unknown output.
    pub(super) fn both(states: Vec<State>) -> Self {
        Self {
            outcomes: Outcomes::both(states),
            stdout: Stream::Unknown,
        }
    }
}

/// Returns the one stream every path produced, or unknown when they differ.
pub(super) fn merge_streams(streams: impl IntoIterator<Item = Stream>) -> Stream {
    let mut merged: Option<Stream> = None;
    for stream in streams {
        merged = Some(match merged {
            Some(previous) if previous != stream => Stream::Unknown,
            Some(_) | None => stream,
        });
    }
    merged.unwrap_or(Stream::Unknown)
}

/// The walk over one reading of a command.
pub(crate) struct Walker<'run, 'policy> {
    pub(super) fs: &'run dyn Filesystem,
    /// Where the command runs, with the environment the shell starts with.
    pub(super) context: &'run Context,
    evaluator: &'run mut Evaluator<'policy>,
    pub(super) work: Cell<u32>,
    steps: u32,
    pub(super) depth: u32,
    /// Whether a program up the chain gave the running one a `PATH` the walk does not know.
    pub(super) path_unknown: bool,
    exhausted: bool,
    pub(super) dialect: Dialect,
    /// The text of the code being walked, which the tree's source spans index.
    pub(super) source: Rc<str>,
    /// Function definitions by id, one per time the walk met a definition, each with the text
    /// it was parsed from.
    pub(super) functions: Vec<(Rc<ast::FunctionDefinition>, Rc<str>)>,
    /// What each part of the command read and changed.
    pub(super) trace: Trace,
    /// The parts of the command by number, each as the parts it is in, from the outermost to
    /// itself, each with its number; the whole command is part 0, in none.
    parts: Vec<Vec<(usize, Part)>>,
    /// How many pipelines of more than one stage the walk met.
    pipelines: usize,
}

/// A part of a command that runs beside others.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Part {
    /// One stage of a pipeline, which runs beside the pipeline's other stages.
    Stage { pipeline: usize },
    /// A background job, coprocess or process substitution, which runs beside whatever the
    /// command runs after it starts.
    Started,
}

impl<'run, 'policy> Walker<'run, 'policy> {
    pub(crate) fn new(
        fs: &'run dyn Filesystem,
        context: &'run Context,
        evaluator: &'run mut Evaluator<'policy>,
        dialect: Dialect,
        lookups: Rc<Lookups>,
    ) -> Self {
        Self {
            fs,
            context,
            evaluator,
            work: Cell::new(0),
            steps: 0,
            depth: 0,
            path_unknown: false,
            exhausted: false,
            dialect,
            source: Rc::from(""),
            functions: Vec::new(),
            trace: Trace {
                lookups,
                ..Trace::default()
            },
            parts: vec![Vec::new()],
            pipelines: 0,
        }
    }

    /// Walks one part of the command, which records what it reads and changes as its own.
    pub(super) fn in_part<T>(&mut self, part: Part, walk: impl FnOnce(&mut Self) -> T) -> T {
        let outer = self.trace.part.get();
        let number = self.parts.len();
        let mut ancestry = self.parts.get(outer).cloned().unwrap_or_default();
        ancestry.push((number, part));
        self.parts.push(ancestry);
        self.trace.part.set(number);
        let walked = walk(self);
        self.trace.part.set(outer);
        walked
    }

    /// Numbers a pipeline of more than one stage.
    pub(super) fn new_pipeline(&mut self) -> usize {
        self.pipelines += 1;
        self.pipelines
    }

    /// Makes the command opaque when a part may have changed what another part, running beside
    /// it, read: the walk read each part against the filesystem before the other ran.
    pub(super) fn settle(&mut self) {
        let touched = self.trace.touched.take();
        // What the whole command did before any part started runs beside nothing.
        let Some(first) = touched.iter().position(|&(part, _)| part != 0) else {
            return;
        };
        let touched = touched.get(first..).unwrap_or_default();
        // Whether a step in `first` may run beside a later one in `second`: in other stages of
        // one pipeline, or with `second` outside a job `first` is in, which started before it.
        let beside = |first: usize, second: usize| {
            let (Some(first), Some(second)) = (self.parts.get(first), self.parts.get(second))
            else {
                return true;
            };
            first.iter().any(|&(number, part)| match part {
                Part::Started => !second.iter().any(|&(other, _)| other == number),
                Part::Stage { pipeline } => second
                    .iter()
                    .any(|&(other, part)| other != number && part == Part::Stage { pipeline }),
            })
        };
        let changes = touched.iter().enumerate().filter(|(_, (_, touched))| {
            matches!(
                touched,
                Touched::Content { .. }
                    | Touched::Names(_)
                    | Touched::Rewrite(_)
                    | Touched::Everything
                    | Touched::Repositories
            )
        });
        for (index, (part, change)) in changes {
            let conflict = touched
                .iter()
                .enumerate()
                .any(|(other, (other_part, seen))| {
                    let runs_beside = match other.cmp(&index) {
                        std::cmp::Ordering::Less => beside(*other_part, *part),
                        std::cmp::Ordering::Greater => beside(*part, *other_part),
                        std::cmp::Ordering::Equal => false,
                    };
                    runs_beside && affects(change, seen)
                });
            if conflict {
                let changes = Changes::default();
                let view = FsView {
                    fs: self.fs,
                    changes: &changes,
                    work: &self.work,
                    trace: &self.trace,
                };
                let reason = "steps that run at once, one of which may change what another reads";
                let opaque = Execution::Opaque {
                    reason: reason.to_owned(),
                };
                self.evaluator.observe(&opaque, view);
                return;
            }
        }
    }

    /// Returns the filesystem as `state` sees it.
    pub(super) fn view<'view>(&'view self, state: &'view State) -> FsView<'view> {
        FsView {
            fs: self.fs,
            changes: &state.changes,
            work: &self.work,
            trace: &self.trace,
        }
    }

    /// Returns whether the policy trusts what runs to be the program its name says.
    pub(super) fn trusted(&self, identity: &crate::execution::Identity) -> bool {
        self.evaluator.trusted(identity)
    }

    /// Returns the variables the policy calls plain.
    pub(super) fn plain_variables(&self) -> &BTreeSet<String> {
        self.evaluator.plain_variables()
    }

    /// Returns the assignments of variables the policy does not call plain.
    pub(super) fn unplain(&self, assigned: &[(String, Value)]) -> Vec<(String, Value)> {
        assigned
            .iter()
            .filter(|(name, _)| !self.plain_variables().contains(name))
            .cloned()
            .collect()
    }

    /// Returns whether the programs a state starts may get text the command makes, other than
    /// through a variable the policy calls plain.
    pub(super) fn passes_made_text(&self, state: &State) -> bool {
        state.passes_made_text(&self.context.exported, self.plain_variables())
    }

    /// Returns whether the programs a state starts may get another environment than the shell
    /// started with, beyond the variables the policy calls plain.
    pub(super) fn environment_changed(&self, state: &State) -> bool {
        state.environment_changed(&self.context.exported, self.plain_variables())
    }

    /// Hands an execution to the evaluator.
    pub(super) fn emit(&mut self, state: &State, execution: &Execution) {
        let view = FsView {
            fs: self.fs,
            changes: &state.changes,
            work: &self.work,
            trace: &self.trace,
        };
        self.evaluator.observe(execution, view);
    }

    /// Records opaque code inside a command, such as an expansion the walk cannot read, after
    /// which the shell goes on: it may have changed the directory, any variable and any file.
    pub(super) fn opaque_here(&mut self, state: &mut State, reason: &str) {
        self.emit(
            state,
            &Execution::Opaque {
                reason: reason.to_owned(),
            },
        );
        state.clobber();
    }

    /// Records a step in this shell the walk cannot follow to its end, which ends the path: the
    /// step may change any file, and may even end the shell, so nothing after it is walked.
    pub(super) fn stop(&mut self, state: State, reason: &str) -> Ran {
        self.emit(
            &state,
            &Execution::Opaque {
                reason: reason.to_owned(),
            },
        );
        let mut changes = state.changes;
        changes.record_everything();
        Ran {
            outcomes: Outcomes::stopped(changes),
            stdout: Stream::Unknown,
        }
    }

    /// Stops the walk in each state, as [`Self::stop`] does.
    fn stop_all(&mut self, states: Vec<State>, reason: &str) -> Outcomes {
        let mut outcomes = Outcomes::default();
        for state in states {
            outcomes.add(self.stop(state, reason).outcomes);
        }
        outcomes
    }

    /// Records that the builtin `name` runs code made while the command runs, before the walk
    /// treats that code as opaque.
    pub(super) fn emit_dynamic_code(&mut self, state: &State, name: &str, args: &[Arg]) {
        let run = Run {
            program: Some(Program {
                name: name.to_owned(),
                subcommand: crate::models::leading_words(args),
                args: args.to_vec(),
                options: crate::models::options::Reading::Raw,
                leading: crate::models::options::Leading::default(),
                identity: Identity::Builtin,
            }),
            facts: vec![(crate::models::DYNAMIC_CODE, crate::truth::Truth::Yes)],
            lists: Vec::new(),
            effects: Vec::new(),
            transparent: true,
            repository: None,
            gh: None,
            from_path: Vec::new(),
            published: Vec::new(),
        };
        self.emit(state, &Execution::Run(Box::new(run)));
    }

    /// Records an opaque execution in a child process, which may have changed any file but not
    /// this shell.
    pub(super) fn opaque_child(&mut self, state: &mut State, reason: &str) {
        self.emit(
            state,
            &Execution::Opaque {
                reason: reason.to_owned(),
            },
        );
        state.changes.record_everything();
    }

    /// Counts one analyzed command, returning `false` once the budget is spent, after which
    /// every command is opaque.
    pub(super) fn step(&mut self) -> bool {
        self.steps += 1;
        if self.steps > MAX_STEPS {
            self.exhausted = true;
        }
        !self.exhausted
    }

    /// Merges equal states and bounds how many a point may hold, adding the paths it stops to
    /// `stopped`.
    ///
    /// Beyond the bound the budget is spent: the paths stop there, and every command after
    /// them is opaque too.
    pub(super) fn limit(&mut self, mut states: Vec<State>, stopped: &mut Outcomes) -> Vec<State> {
        dedup(&mut states);
        if states.len() <= MAX_STATES {
            return states;
        }
        self.exhausted = true;
        // One stop records that any file may have changed, which holds what every path changed.
        if let Some(state) = states.pop() {
            let reason = "the command has too many paths to analyze";
            stopped.add(self.stop(state, reason).outcomes);
        }
        Vec::new()
    }

    pub(super) fn limit_outcomes(&mut self, outcomes: Outcomes) -> Outcomes {
        let Outcomes {
            ok,
            fail,
            unknown,
            ended,
        } = outcomes;
        let mut limited = Outcomes {
            ended,
            ..Outcomes::default()
        };
        limited.ok = self.limit(ok, &mut limited);
        limited.fail = self.limit(fail, &mut limited);
        limited.unknown = self.limit(unknown, &mut limited);
        limited
    }

    /// Runs code in the shell whose state is `state`, in `dialect`.
    pub(crate) fn run_code(
        &mut self,
        code: &str,
        dialect: &Dialect,
        state: State,
        stdin: &Stream,
    ) -> Ran {
        if self.depth >= MAX_DEPTH {
            return self.stop(state, "code is nested too deeply to analyze");
        }
        let Some(parsed) = parse::parse(code, dialect) else {
            return self.stop(state, "code too large or too deeply nested to parse");
        };
        if *dialect == Dialect::Zsh && parse::has_numeric_glob(code) {
            return self.stop(
                state,
                "a zsh numeric glob, which brush reads as redirections",
            );
        }
        let saved = std::mem::replace(&mut self.dialect, dialect.clone());
        let saved_source = std::mem::replace(&mut self.source, Rc::from(code));
        self.depth += 1;
        let mut ran = Ran::both(vec![state]);
        let count = parsed.program.complete_commands.len();
        for (index, complete) in parsed.program.complete_commands.iter().enumerate() {
            let entry = ran.outcomes.take_returning();
            let result = self.list(complete, entry, stdin);
            ran.outcomes.add(result.outcomes);
            ran.stdout = if count == 1 && index == 0 {
                result.stdout
            } else {
                Stream::Unknown
            };
        }
        if parsed.rest_opaque {
            let entry = ran.outcomes.take_returning();
            let stopped = self.stop_all(entry, "input after a syntax error");
            ran.outcomes.add(stopped);
        }
        self.depth -= 1;
        self.source = saved_source;
        self.dialect = saved;
        ran
    }

    /// Walks a list of commands separated by `;`, `&` or newlines.
    pub(super) fn list(
        &mut self,
        list: &ast::CompoundList,
        states: Vec<State>,
        stdin: &Stream,
    ) -> Ran {
        let mut ran = Ran::both(states);
        let single = list.0.len() == 1;
        for item in &list.0 {
            let ast::CompoundListItem(and_or, separator) = item;
            let entry = ran.outcomes.take_returning();
            match separator {
                // zsh puts only the last pipeline of an AND/OR list in the background, and runs
                // the others in this shell, which the walk does not follow.
                ast::SeparatorOperator::Async
                    if self.dialect == Dialect::Zsh && !and_or.additional.is_empty() =>
                {
                    let reason = "an AND/OR list zsh runs only in part in the background";
                    ran.outcomes.add(self.stop_all(entry, reason));
                    ran.stdout = Stream::Unknown;
                }
                // A background job runs in a subshell and always succeeds.
                ast::SeparatorOperator::Async => {
                    let inner = self.in_part(Part::Started, |walker| {
                        walker.and_or(and_or, entry.clone(), stdin)
                    });
                    let after = with_changes(entry, &inner.outcomes);
                    ran.outcomes.add(Outcomes::ok_only(after));
                    ran.stdout = Stream::Unknown;
                }
                ast::SeparatorOperator::Sequence => {
                    let result = self.and_or(and_or, entry, stdin);
                    ran.outcomes.add(result.outcomes);
                    ran.stdout = if single {
                        result.stdout
                    } else {
                        Stream::Unknown
                    };
                }
            }
        }
        ran
    }

    /// Walks `a && b || c`: each next pipeline runs only after the previous result allows it.
    fn and_or(&mut self, and_or: &ast::AndOrList, states: Vec<State>, stdin: &Stream) -> Ran {
        let first = self.pipeline(&and_or.first, states, stdin);
        let mut outcomes = first.outcomes;
        let stdout = if and_or.additional.is_empty() {
            first.stdout
        } else {
            Stream::Unknown
        };
        for next in &and_or.additional {
            // Where the status is unknown, the walk cannot tell which way the next operator goes,
            // so the path stops there.
            let guessed = std::mem::take(&mut outcomes.unknown);
            let stopped = self.stop_all(guessed, "a command after a status the walk does not know");
            outcomes.add(stopped);
            let after = match next {
                ast::AndOr::And(pipeline) => {
                    let entry = std::mem::take(&mut outcomes.ok);
                    self.pipeline(pipeline, entry, stdin).outcomes
                }
                ast::AndOr::Or(pipeline) => {
                    let entry = std::mem::take(&mut outcomes.fail);
                    self.pipeline(pipeline, entry, stdin).outcomes
                }
            };
            outcomes.add(after);
            outcomes = self.limit_outcomes(outcomes);
        }
        Ran { outcomes, stdout }
    }

    /// Walks a pipeline, whose stages but the last run in subshells.
    ///
    /// The last stage runs in the current shell under zsh, where it may end the shell, and in
    /// a subshell under dash. Under bash it runs in a subshell unless `lastpipe` is on, which
    /// the shell may inherit through `BASHOPTS`, and `sh` may be bash, so outside zsh the walk
    /// stops where running it in the current shell would leave that shell otherwise.
    /// With `pipefail` any stage decides the status, so a pipeline that returns may succeed or
    /// fail.
    fn pipeline(&mut self, pipeline: &ast::Pipeline, states: Vec<State>, stdin: &Stream) -> Ran {
        let Some((last, earlier)) = pipeline.seq.split_last() else {
            return Ran::both(states);
        };
        if earlier.is_empty() {
            let ran = self.command(last, states, stdin);
            return if pipeline.bang {
                Ran {
                    outcomes: ran.outcomes.negate(),
                    stdout: ran.stdout,
                }
            } else {
                ran
            };
        }
        let stage = Part::Stage {
            pipeline: self.new_pipeline(),
        };
        let mut current = states;
        let mut input = stdin.clone();
        for command in earlier {
            let ran = self.in_part(stage, |walker| {
                walker.command(command, current.clone(), &input)
            });
            current = with_changes(current, &ran.outcomes);
            input = ran.stdout.produced();
        }
        let ran = self.in_part(stage, |walker| {
            walker.command(last, current.clone(), &input)
        });
        let mut outcomes = match self.dialect {
            Dialect::Zsh => ran.outcomes,
            // `sh` may be bash, which `BASHOPTS` can put in POSIX mode with `lastpipe`.
            Dialect::Bash | Dialect::Sh | Dialect::Unmodeled(_) => {
                let placement_matters = ran.outcomes.ended.any()
                    || ran
                        .outcomes
                        .returning()
                        .any(|after| !current.iter().any(|before| before.same_shell(after)));
                let mut outcomes = ran.outcomes.in_parent(&current);
                if placement_matters {
                    let returning = outcomes.take_returning();
                    let reason = "a pipeline's last stage, which the shell may run in itself";
                    outcomes.add(self.stop_all(returning, reason));
                }
                outcomes
            }
        };
        let mut decided = std::mem::take(&mut outcomes.ok);
        decided.append(&mut outcomes.fail);
        outcomes.add(Outcomes::both(decided));
        Ran {
            outcomes: self.limit_outcomes(outcomes),
            stdout: ran.stdout,
        }
    }

    /// Walks one command, which is opaque after a command changed how the shell parses or
    /// expands it.
    pub(super) fn command(
        &mut self,
        command: &ast::Command,
        states: Vec<State>,
        stdin: &Stream,
    ) -> Ran {
        if self.exhausted {
            return Ran {
                outcomes: self.stop_all(states, "the command is too large to analyze"),
                stdout: Stream::Unknown,
            };
        }
        if states.iter().any(|state| state.parser_changed) {
            return Ran {
                outcomes: self.stop_all(states, "a command after an option or alias changed"),
                stdout: Stream::Unknown,
            };
        }
        match command {
            ast::Command::Simple(simple) => self.simple(simple, states, stdin),
            ast::Command::Compound(compound, redirects) => {
                let Some(redirects) = redirects else {
                    return Ran {
                        outcomes: self.compound(compound, states, stdin),
                        stdout: Stream::Unknown,
                    };
                };
                // Each path redirects with its own values, so it walks the body with them.
                let mut outcomes = Outcomes::default();
                for mut state in states {
                    let redirected =
                        self.redirects(&mut state, &redirects.0.iter().collect::<Vec<_>>());
                    let input = redirected.stdin.clone().unwrap_or_else(|| stdin.clone());
                    let entry = self.apply_redirects(state, &redirected);
                    let ran = self.compound(compound, vec![entry.clone()], &input);
                    outcomes.add(self.after_redirects(ran, entry));
                }
                Ran {
                    outcomes: self.limit_outcomes(outcomes),
                    stdout: Stream::Unknown,
                }
            }
            ast::Command::Function(definition) => {
                let id = self.functions.len();
                self.functions
                    .push((Rc::new(definition.clone()), Rc::clone(&self.source)));
                let name = definition.fname.value.clone();
                let states: Vec<State> = states
                    .into_iter()
                    .map(|mut state| {
                        state.functions.insert(name.clone(), Function::Defined(id));
                        state
                    })
                    .collect();
                // The shell may run a hook before any later command, which may then not run.
                let outcomes = if is_hook(&name, &self.dialect) {
                    self.stop_all(states, "a function the shell runs by itself")
                } else {
                    Outcomes::ok_only(states)
                };
                Ran {
                    outcomes,
                    stdout: Stream::Unknown,
                }
            }
        }
    }

    /// Walks a compound command, one level deeper.
    pub(super) fn compound(
        &mut self,
        compound: &ast::CompoundCommand,
        states: Vec<State>,
        stdin: &Stream,
    ) -> Outcomes {
        if self.depth >= MAX_DEPTH {
            return self.stop_all(states, "code nests too deeply to analyze");
        }
        self.depth += 1;
        let outcomes = self.compound_body(compound, states, stdin);
        self.depth -= 1;
        outcomes
    }

    fn compound_body(
        &mut self,
        compound: &ast::CompoundCommand,
        states: Vec<State>,
        stdin: &Stream,
    ) -> Outcomes {
        match compound {
            ast::CompoundCommand::BraceGroup(group) => {
                self.list(&group.list, states, stdin).outcomes
            }
            ast::CompoundCommand::Subshell(subshell) => self
                .list(&subshell.list, states.clone(), stdin)
                .outcomes
                .in_parent(&states),
            ast::CompoundCommand::Coprocess(coprocess) => {
                let inner = self
                    .in_part(Part::Started, |walker| {
                        walker.command(&coprocess.body, states.clone(), stdin)
                    })
                    .outcomes;
                Outcomes::ok_only(with_changes(states, &inner))
            }
            ast::CompoundCommand::IfClause(clause) => self.if_clause(clause, states, stdin),
            ast::CompoundCommand::CaseClause(clause) => self.case_clause(clause, states, stdin),
            ast::CompoundCommand::ForClause(clause) => self.for_clause(clause, states, stdin),
            // The walk does not know how often these run, or with which values.
            ast::CompoundCommand::WhileClause(_)
            | ast::CompoundCommand::UntilClause(_)
            | ast::CompoundCommand::ArithmeticForClause(_) => {
                self.stop_all(states, "a loop the walk cannot follow")
            }
            ast::CompoundCommand::Arithmetic(command) => {
                let mut after = Vec::new();
                for mut state in states {
                    self.arithmetic(&mut state, &command.expr.value);
                    after.push(state);
                }
                Outcomes::both(after)
            }
            ast::CompoundCommand::ExtendedTest(test) => {
                let mut outcomes = Outcomes::default();
                for state in states {
                    outcomes.add(self.extended_test(state, &test.expr));
                }
                outcomes
            }
        }
    }

    fn if_clause(
        &mut self,
        clause: &ast::IfClauseCommand,
        states: Vec<State>,
        stdin: &Stream,
    ) -> Outcomes {
        let reason = "a branch after a status the walk does not know";
        let mut condition = self.list(&clause.condition, states, stdin).outcomes;
        let then = std::mem::take(&mut condition.ok);
        let mut remaining = std::mem::take(&mut condition.fail);
        let guessed = std::mem::take(&mut condition.unknown);
        // What is left are the paths the condition ended.
        let mut result = condition;
        result.add(self.stop_all(guessed, reason));
        result.add(self.list(&clause.then, then, stdin).outcomes);
        for branch in clause.elses.iter().flatten() {
            if let Some(condition) = &branch.condition {
                let mut tested = self.list(condition, remaining, stdin).outcomes;
                let body = std::mem::take(&mut tested.ok);
                remaining = std::mem::take(&mut tested.fail);
                let guessed = std::mem::take(&mut tested.unknown);
                result.add(tested);
                result.add(self.stop_all(guessed, reason));
                result.add(self.list(&branch.body, body, stdin).outcomes);
            } else {
                result.add(self.list(&branch.body, remaining, stdin).outcomes);
                remaining = Vec::new();
            }
        }
        // No branch ran: `if` then succeeds.
        result.add(Outcomes::ok_only(remaining));
        self.limit_outcomes(result)
    }

    /// Walks a `case`, whose patterns expand one at a time, each only on the paths where no
    /// earlier pattern matched.
    fn case_clause(
        &mut self,
        clause: &ast::CaseClauseCommand,
        states: Vec<State>,
        stdin: &Stream,
    ) -> Outcomes {
        let mut unmatched = Vec::new();
        for mut state in states {
            self.expand(&mut state, &clause.value.value, Mode::Single);
            unmatched.push(state);
        }
        let mut result = Outcomes::default();
        let mut fallthrough: Vec<State> = Vec::new();
        for item in &clause.cases {
            let mut matched = Vec::new();
            for pattern in &item.patterns {
                let mut tested = Vec::new();
                for mut state in unmatched {
                    self.expand(&mut state, &pattern.value, Mode::Single);
                    tested.push(state);
                }
                // Whether a pattern matches is not decided here, so both ways go on.
                matched.extend(tested.iter().cloned());
                unmatched = tested;
            }
            matched.extend(std::mem::take(&mut fallthrough));
            let matched = self.limit(matched, &mut result);
            let ran = match &item.cmd {
                Some(list) => self.list(list, matched, stdin).outcomes,
                None => Outcomes::both(matched),
            };
            match item.post_action {
                ast::CaseItemPostAction::ExitCase => result.add(ran),
                // `;&` runs the next body, and `;;&` tests the next patterns, as if unmatched.
                ast::CaseItemPostAction::UnconditionallyExecuteNextCaseItem => {
                    fallthrough = ran.returning().cloned().collect();
                    result.add(ran);
                }
                ast::CaseItemPostAction::ContinueEvaluatingCases => {
                    unmatched.extend(ran.returning().cloned());
                    result.add(ran);
                }
            }
            unmatched = self.limit(unmatched, &mut result);
        }
        // No pattern matched, which succeeds.
        result.add(Outcomes::ok_only(unmatched));
        self.limit_outcomes(result)
    }

    /// Walks a `for` loop over a list of known words, one iteration per word in order.
    fn for_clause(
        &mut self,
        clause: &ast::ForClauseCommand,
        states: Vec<State>,
        stdin: &Stream,
    ) -> Outcomes {
        let name = &clause.variable_name;
        let mut result = Outcomes::default();
        for mut state in states {
            let values = clause
                .values
                .as_ref()
                .and_then(|words| self.loop_values(&mut state, words));
            let Some(values) = values else {
                result.add(self.stop(state, "a loop the walk cannot follow").outcomes);
                continue;
            };
            // The loop's status is its last body's, or success when it ran no body.
            let mut current = Outcomes::ok_only(vec![state]);
            for value in values {
                let entry: Vec<State> = current
                    .take_returning()
                    .into_iter()
                    .map(|mut state| {
                        state.set_var(name, Value::Literal(value.clone()));
                        state
                    })
                    .collect();
                let entry = self.limit(entry, &mut current);
                current.add(self.list(&clause.body.list, entry, stdin).outcomes);
            }
            result.add(current);
        }
        self.limit_outcomes(result)
    }

    /// Expands a `for` loop's words into the values it walks, or `None` when they are not
    /// known exactly or too many.
    fn loop_values(&mut self, state: &mut State, words: &[ast::Word]) -> Option<Vec<String>> {
        let mut values = Vec::new();
        for word in words {
            let alternatives = self.expand(state, &word.value, Mode::Fields);
            let [fields] = alternatives.as_slice() else {
                return None;
            };
            for field in fields {
                values.push(field.literal()?.to_owned());
            }
        }
        (values.len() <= MAX_ITERATIONS).then_some(values)
    }
}

/// Returns `states` with every filesystem change made in `inner`, as a subshell leaves them.
pub(super) fn with_changes(states: Vec<State>, inner: &Outcomes) -> Vec<State> {
    let mut states = states;
    for state in &mut states {
        for changes in inner.changes() {
            state.changes.merge(changes);
        }
    }
    dedup(&mut states);
    states
}

/// Returns whether a change one part of a command made may change what another part read or
/// changed: a change to what a path names reaches every path at or below it, every listing that
/// holds them, and a missing path above it, which it may create; a write reaches only the file,
/// and the listing of its directory when it may create the file; a rewrite of a file reaches a
/// run of it through whichever name, and one the walk cannot place a run of a file with another
/// name, since a name made beside it lies where it changes what paths name; and two changes to
/// what paths name may land in either order.
fn affects(change: &Touched, other: &Touched) -> bool {
    let overlap = |a: &AbsPath, b: &AbsPath| a.is_at_or_below(b) || b.is_at_or_below(a);
    // A name read as missing may be one a change makes under another name the filesystem takes
    // for it, while an existing entry has one name in a decision, which `FsView` checks.
    let may_overlap = |a: &AbsPath, b: &AbsPath| a.may_be_at_or_below(b) || b.may_be_at_or_below(a);
    match (change, other) {
        (Touched::Everything, _)
        | (_, Touched::Everything)
        | (
            Touched::Repositories | Touched::Names(_) | Touched::Content { .. },
            Touched::Repository,
        )
        | (Touched::Repositories, Touched::Worktree) => true,
        (Touched::Names(changed), Touched::Entry(path) | Touched::Content { path, .. }) => {
            path.is_at_or_below(changed)
        }
        (Touched::Names(changed), Touched::Missing(path)) => may_overlap(changed, path),
        (Touched::Names(changed), Touched::Listing(path) | Touched::Names(path)) => {
            overlap(changed, path)
        }
        (Touched::Content { path: written, .. }, Touched::Entry(path)) => path == written,
        (Touched::Content { path: written, .. }, Touched::Missing(path)) => {
            path.may_be_at_or_below(written) && written.may_be_at_or_below(path)
        }
        (Touched::Content { path, creates }, Touched::Listing(directory)) => {
            *creates && path.parent() == *directory
        }
        (Touched::Content { path, .. }, Touched::Names(changed)) => path.is_at_or_below(changed),
        (Touched::Rewrite(changed), Touched::Runs(read)) => changed.reaches(*read),
        (
            Touched::Content { .. } | Touched::Names(_),
            Touched::Repositories | Touched::Rewrite(_) | Touched::Runs(_) | Touched::Worktree,
        )
        | (Touched::Content { .. }, Touched::Content { .. })
        | (
            Touched::Repositories
            | Touched::Entry(_)
            | Touched::Missing(_)
            | Touched::Listing(_)
            | Touched::Repository
            | Touched::Worktree
            | Touched::Rewrite(_)
            | Touched::Runs(_),
            _,
        ) => false,
    }
}

/// Returns whether the shell calls a function of this name by itself, at a hook such as a
/// change of directory, a missing command or a signal, where the walk does not follow it.
pub(super) fn is_hook(name: &str, dialect: &Dialect) -> bool {
    match dialect {
        Dialect::Zsh => {
            name.starts_with("TRAP")
                || matches!(
                    name,
                    "chpwd"
                        | "precmd"
                        | "preexec"
                        | "periodic"
                        | "zshaddhistory"
                        | "zshexit"
                        | "zsh_directory_name"
                        | "command_not_found_handler"
                )
        }
        Dialect::Bash => name == "command_not_found_handle",
        Dialect::Sh | Dialect::Unmodeled(_) => false,
    }
}
