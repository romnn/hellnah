//! The walk over brush's tree: sequencing, scope, forks and merges, and loops.
//!
//! The walk carries a set of states, one per distinct path through the code so far.
//! It forks wherever the shell can go two ways, merges paths that reach a point with equal
//! states, and hands every execution to the evaluator as it meets it.
//! A path ends where the shell does, after `exec` or `exit`, and where the walk meets a step it
//! cannot follow, such as `eval` of unknown code, which is opaque.

use std::rc::Rc;

use brush_parser::ast;

use super::parse;
use super::state::{Function, Outcomes, State, Value, dedup, merge_changes};
use super::words::Mode;
use crate::execution::{Arg, Execution, Identity, Program, Run, Stream};
use crate::fs::{Filesystem, FsView};
use crate::models;
use crate::policy::{Evaluator, PlainVariables};
use crate::repo::Lookups;
use crate::request::{Context, Dialect};
use crate::truth::Truth;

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
/// How many distinct states one path may enter a loop's body in, few enough that the ones it leaves
/// the loop in fit the point after it.
const MAX_ENTRIES: usize = 8;
/// How many values a `for` loop may walk through, one iteration each, before the walk takes them
/// as unknown.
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
    steps: u32,
    pub(super) depth: u32,
    /// Whether a program up the chain gave the running one a `PATH` the walk does not know.
    pub(super) path_unknown: bool,
    /// Whether the walk is where the shell ignores errexit: in an `if` or `elif` condition, a
    /// pipeline negated with `!` or a command of an AND/OR list but the last, and in everything
    /// these run in the same shell or a subshell, functions included.
    pub(super) errexit_ignored: bool,
    exhausted: bool,
    pub(super) dialect: Dialect,
    /// The text of the code being walked, which the tree's source spans index.
    pub(super) source: Rc<str>,
    /// Function definitions by id, one per time the walk met a definition, each with the text
    /// it was parsed from.
    pub(super) functions: Vec<(Rc<ast::FunctionDefinition>, Rc<str>)>,
    /// The decision's repository and file lookups, which every shell reading shares.
    lookups: &'run Lookups,
}

impl<'run, 'policy> Walker<'run, 'policy> {
    pub(crate) fn new(
        fs: &'run dyn Filesystem,
        context: &'run Context,
        evaluator: &'run mut Evaluator<'policy>,
        dialect: Dialect,
        lookups: &'run Lookups,
    ) -> Self {
        Self {
            fs,
            context,
            evaluator,
            steps: 0,
            depth: 0,
            path_unknown: false,
            errexit_ignored: false,
            exhausted: false,
            dialect,
            source: Rc::from(""),
            functions: Vec::new(),
            lookups,
        }
    }

    /// Returns the filesystem as `state` sees it.
    pub(super) fn view<'view>(&'view self, state: &'view State) -> FsView<'view> {
        FsView {
            fs: self.fs,
            changes: &state.changes,
            lookups: self.lookups,
        }
    }

    /// Returns whether the policy trusts what runs to be the program its name says.
    pub(super) fn trusted(&self, identity: &crate::execution::Identity) -> bool {
        self.evaluator.trusted(identity)
    }

    /// Returns the variables the policy calls plain.
    pub(super) fn plain_variables(&self) -> &PlainVariables {
        self.evaluator.plain_variables()
    }

    /// Returns the first of the variables set that the policy does not call plain.
    pub(super) fn unlisted_variable(&self, assigned: &[(String, Value)]) -> Option<String> {
        assigned
            .iter()
            .find(|(name, value)| !self.plain_variables().covers(name, value))
            .map(|(name, _)| name.clone())
    }

    /// Returns the assignments of variables for `program` that neither the policy calls plain
    /// nor its model knows to be.
    pub(super) fn unplain(
        &self,
        program: &str,
        assigned: &[(String, Value)],
    ) -> Vec<(String, Value)> {
        assigned
            .iter()
            .filter(|(name, value)| {
                !self.plain_variables().covers(name, value) && !models::plain_for(program, name)
            })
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
        self.changed_variables(state)
            .is_none_or(|mut names| names.next().is_some())
    }

    /// Returns the variables that may differ in the environment of the programs a state starts,
    /// but for those the policy calls plain, or `None` where any may.
    pub(super) fn changed_variables<'state>(
        &'state self,
        state: &'state State,
    ) -> Option<impl Iterator<Item = &'state str>> {
        state.changed_variables(&self.context.exported, self.plain_variables())
    }

    /// Hands an execution to the evaluator.
    pub(super) fn emit(&mut self, state: &State, execution: &Execution) {
        let view = FsView {
            fs: self.fs,
            changes: &state.changes,
            lookups: self.lookups,
        };
        self.evaluator.observe(execution, view, &state.cwd.physical);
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
            tool: None,
            program: Some(Program {
                name: name.to_owned(),
                subcommand: crate::models::leading_words(args),
                args: args.to_vec(),
                options: crate::models::options::Reading::Raw,
                leading: crate::models::options::Leading::default(),
                identity: Identity::Builtin,
                unlisted: None,
                variables: self.process(state, &[]).into_variables(),
            }),
            facts: vec![(crate::models::DYNAMIC_CODE, crate::truth::Truth::Yes)],
            lists: Vec::new(),
            effects: Vec::new(),
            transparent: true,
            repository: None,
            gh: None,
            published: Vec::new(),
        };
        self.emit(state, &Execution::Run(Box::new(run)));
    }

    /// Records an opaque execution in a child process, which changes nothing in this shell. The
    /// files it may change are those of its program's own effects.
    pub(super) fn unread_child(&mut self, state: &State, reason: &str) {
        self.emit(
            state,
            &Execution::Opaque {
                reason: reason.to_owned(),
            },
        );
    }

    /// Records an opaque execution in a child process whose code or words the walk does not know,
    /// which may have changed any file but not this shell.
    pub(super) fn opaque_child(&mut self, state: &mut State, reason: &str) {
        self.unread_child(state, reason);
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
    /// Beyond the bound, states that differ only in what they changed merge first; if that is
    /// not enough, the budget is spent: the paths stop there, and every command after them is
    /// opaque too.
    pub(super) fn limit(&mut self, mut states: Vec<State>, stopped: &mut Outcomes) -> Vec<State> {
        dedup(&mut states);
        if states.len() > MAX_STATES {
            states = merge_changes(states);
        }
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
            breaks,
            continues,
            ended,
        } = outcomes;
        let mut limited = Outcomes {
            ended,
            ..Outcomes::default()
        };
        limited.ok = self.limit(ok, &mut limited);
        limited.fail = self.limit(fail, &mut limited);
        limited.unknown = self.limit(unknown, &mut limited);
        limited.breaks = self.limit(breaks, &mut limited);
        limited.continues = self.limit(continues, &mut limited);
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
            return self.stop(state, "code too large to parse");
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
            ran.outcomes.add(self.confine(result.outcomes));
            ran.stdout = if count == 1 && index == 0 {
                result.stdout
            } else {
                Stream::Unknown
            };
        }
        if parsed.rest_opaque {
            let entry = ran.outcomes.take_returning();
            let stopped = self.stop_all(
                entry,
                "input after a syntax error or a command that nests too deeply",
            );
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
                    let inner = self.and_or(and_or, entry.clone(), stdin);
                    let after = with_changes(entry, &self.confine(inner.outcomes));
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

    /// Walks `walk` where the shell ignores errexit if `ignored` holds.
    fn ignoring_errexit<T>(&mut self, ignored: bool, walk: impl FnOnce(&mut Self) -> T) -> T {
        let saved = self.errexit_ignored;
        self.errexit_ignored |= ignored;
        let result = walk(self);
        self.errexit_ignored = saved;
        result
    }

    /// Ends the paths where a command failed while errexit is on, as the shell does.
    ///
    /// It applies where a status returns to this shell: from a simple command, a subshell, a
    /// test, arithmetic or a pipeline whose last stage ran in a subshell. A brace group, `if`,
    /// `case` or `for` passes on the status of the last command it ran, which already met
    /// errexit, or failed where the shell ignores it, and then the shell goes on.
    fn exit_on_failure(&self, mut outcomes: Outcomes) -> Outcomes {
        if self.errexit_ignored {
            return outcomes;
        }
        let (exits, stays) = std::mem::take(&mut outcomes.fail)
            .into_iter()
            .partition(|state: &State| state.errexit);
        outcomes.fail = stays;
        for state in exits {
            outcomes.add(Outcomes::ended(Truth::No, state.changes));
        }
        outcomes
    }

    /// Walks `a && b || c`: each next pipeline runs only after the previous result allows it.
    fn and_or(&mut self, and_or: &ast::AndOrList, states: Vec<State>, stdin: &Stream) -> Ran {
        let last = and_or.additional.len();
        let first = self.ignoring_errexit(last > 0, |walker| {
            walker.pipeline(&and_or.first, states, stdin)
        });
        let mut outcomes = first.outcomes;
        let stdout = if and_or.additional.is_empty() {
            first.stdout
        } else {
            Stream::Unknown
        };
        for (index, next) in and_or.additional.iter().enumerate() {
            // Where the status is unknown, the walk cannot tell which way the next operator goes,
            // so the path stops there.
            let guessed = std::mem::take(&mut outcomes.unknown);
            let stopped = self.stop_all(guessed, "a command after a status the walk does not know");
            outcomes.add(stopped);
            let (pipeline, entry) = match next {
                ast::AndOr::And(pipeline) => (pipeline, std::mem::take(&mut outcomes.ok)),
                ast::AndOr::Or(pipeline) => (pipeline, std::mem::take(&mut outcomes.fail)),
            };
            let after = self.ignoring_errexit(index + 1 < last, |walker| {
                walker.pipeline(pipeline, entry, stdin).outcomes
            });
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
    /// goes on both from the shell as it was and as the stage leaves it.
    /// With `pipefail` any stage decides the status, so a pipeline that returns may succeed or
    /// fail.
    /// The shell ignores errexit throughout a pipeline negated with `!`.
    fn pipeline(&mut self, pipeline: &ast::Pipeline, states: Vec<State>, stdin: &Stream) -> Ran {
        let ran = self.ignoring_errexit(pipeline.bang, |walker| {
            walker.stages(pipeline, states, stdin)
        });
        if pipeline.bang {
            Ran {
                outcomes: ran.outcomes.negate(),
                stdout: ran.stdout,
            }
        } else {
            ran
        }
    }

    fn stages(&mut self, pipeline: &ast::Pipeline, states: Vec<State>, stdin: &Stream) -> Ran {
        let Some((last, earlier)) = pipeline.seq.split_last() else {
            return Ran::both(states);
        };
        if earlier.is_empty() {
            return self.command(last, states, stdin);
        }
        let mut current = states;
        let mut input = stdin.clone();
        for stage in earlier {
            let ran = self.command(stage, current.clone(), &input);
            current = with_changes(current, &self.confine(ran.outcomes));
            input = ran.stdout.produced();
        }
        let ran = match self.dialect {
            Dialect::Zsh => self.command(last, current, &input),
            // `sh` may be bash, which `BASHOPTS` can put in POSIX mode with `lastpipe`.
            Dialect::Bash | Dialect::Sh | Dialect::Unmodeled(_) => {
                let mut in_shell = Outcomes::default();
                let mut ran = self.in_child(current, |walker, states| {
                    let mut ran = walker.command(last, states, &input);
                    ran.outcomes = walker.confine(ran.outcomes);
                    in_shell.add(ran.outcomes.clone());
                    ran
                });
                ran.outcomes.add(in_shell);
                ran
            }
        };
        let mut outcomes = ran.outcomes;
        // A last stage that failed fails the pipeline with or without `pipefail`.
        let succeeded = std::mem::take(&mut outcomes.ok);
        outcomes.add(Outcomes::both(succeeded));
        // zsh ran the last stage in this shell, where its own command met errexit.
        if self.dialect != Dialect::Zsh {
            outcomes = self.exit_on_failure(outcomes);
        }
        Ran {
            outcomes: self.limit_outcomes(outcomes),
            stdout: ran.stdout,
        }
    }

    /// Walks code that runs in a child process once from each of `states`, and returns how each
    /// run ends in the shell it started from.
    fn in_child(
        &mut self,
        states: Vec<State>,
        mut walk: impl FnMut(&mut Self, Vec<State>) -> Ran,
    ) -> Ran {
        let mut outcomes = Outcomes::default();
        let mut streams = Vec::new();
        for state in states {
            let ran = walk(self, vec![state.clone()]);
            outcomes.add(self.confine(ran.outcomes).in_parent(&state));
            streams.push(ran.stdout);
        }
        Ran {
            outcomes,
            stdout: merge_streams(streams),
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
            ast::Command::Simple(simple) => {
                let ran = self.simple(simple, states, stdin);
                Ran {
                    outcomes: self.exit_on_failure(ran.outcomes),
                    stdout: ran.stdout,
                }
            }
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
                    let (entry, failed) = self.apply_redirects(&state, &redirected);
                    outcomes.add(self.compound(compound, vec![entry], &input));
                    outcomes.fail.extend(failed);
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
        match compound {
            ast::CompoundCommand::Subshell(_)
            | ast::CompoundCommand::Arithmetic(_)
            | ast::CompoundCommand::ExtendedTest(_) => self.exit_on_failure(outcomes),
            _ => outcomes,
        }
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
            ast::CompoundCommand::Subshell(subshell) => {
                self.in_child(states, |walker, states| {
                    walker.list(&subshell.list, states, stdin)
                })
                .outcomes
            }
            ast::CompoundCommand::Coprocess(coprocess) => {
                let inner = self
                    .command(&coprocess.body, states.clone(), stdin)
                    .outcomes;
                Outcomes::ok_only(with_changes(states, &self.confine(inner)))
            }
            ast::CompoundCommand::IfClause(clause) => self.if_clause(clause, states, stdin),
            ast::CompoundCommand::CaseClause(clause) => self.case_clause(clause, states, stdin),
            ast::CompoundCommand::ForClause(clause) => self.for_clause(clause, states, stdin),
            ast::CompoundCommand::WhileClause(clause) => {
                self.conditional_loop(clause, true, states, stdin)
            }
            ast::CompoundCommand::UntilClause(clause) => {
                self.conditional_loop(clause, false, states, stdin)
            }
            ast::CompoundCommand::ArithmeticForClause(_) => {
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
        let mut condition = self.ignoring_errexit(true, |walker| {
            walker.list(&clause.condition, states, stdin).outcomes
        });
        let then = std::mem::take(&mut condition.ok);
        let mut remaining = std::mem::take(&mut condition.fail);
        let guessed = std::mem::take(&mut condition.unknown);
        // What is left are the paths the condition ended.
        let mut result = condition;
        result.add(self.stop_all(guessed, reason));
        result.add(self.list(&clause.then, then, stdin).outcomes);
        for branch in clause.elses.iter().flatten() {
            if let Some(condition) = &branch.condition {
                let mut tested = self.ignoring_errexit(true, |walker| {
                    walker.list(condition, remaining, stdin).outcomes
                });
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

    /// Stops the paths a `break` or `continue` sends out of where it cannot leave a loop from as
    /// the walk follows it: a child of this shell, a function, code the shell parses apart from
    /// the loop, or its condition.
    pub(super) fn confine(&mut self, mut outcomes: Outcomes) -> Outcomes {
        let mut jumping = std::mem::take(&mut outcomes.breaks);
        jumping.append(&mut outcomes.continues);
        if !jumping.is_empty() {
            outcomes.add(self.stop_all(jumping, "a jump out of a loop or function"));
        }
        outcomes
    }

    /// Walks a `for` loop over its words in order: one iteration for each known one, and any number
    /// of them, each with an unknown word, where a word may be any number of words.
    fn for_clause(
        &mut self,
        clause: &ast::ForClauseCommand,
        states: Vec<State>,
        stdin: &Stream,
    ) -> Outcomes {
        let body = &clause.body.list;
        let input = later_input(stdin);
        let assign = |mut states: Vec<State>, value: &Value| {
            for state in &mut states {
                state.set_var(&clause.variable_name, value.clone());
            }
            states
        };
        let mut result = Outcomes::default();
        for mut state in states {
            let values = match &clause.values {
                Some(words) => self.loop_values(&mut state, words),
                None => Some(vec![None]),
            };
            let Some(values) = values else {
                result.add(Outcomes::ended(Truth::No, state.changes));
                continue;
            };
            // The loop's status is its last body's, or success when it ran no body.
            let mut current = Outcomes::ok_only(vec![state]);
            for (index, value) in values.iter().enumerate() {
                let entry = current.take_returning();
                let entry = self.limit(entry, &mut current);
                current.add(match value {
                    Some(value) => self.loop_body(body, assign(entry, value), &input),
                    None => self.repeat(entry, body, &input, index > 0, |_, states, _| {
                        (assign(states.clone(), &Value::Unknown), states)
                    }),
                });
            }
            current.ok.append(&mut current.breaks);
            result.add(current);
        }
        self.limit_outcomes(result)
    }

    /// Expands a `for` loop's words, every one of them, into the values it walks, `None` for one
    /// that may be any number of words, or for all of them when there are too many. Returns `None`
    /// where a glob matches no file under zsh, which ends the shell, as for a builtin.
    fn loop_values(
        &mut self,
        state: &mut State,
        words: &[ast::Word],
    ) -> Option<Vec<Option<Value>>> {
        let mut values = Vec::new();
        let mut matched = true;
        for word in words {
            match self.expand(state, &word.value, Mode::Fields).as_slice() {
                [] => matched = false,
                [fields] => values.extend(fields.iter().map(one_word)),
                _ => values.push(None),
            }
        }
        if values.len() > MAX_ITERATIONS {
            values = vec![None];
        }
        matched.then_some(values)
    }

    /// Walks a `while` loop, which goes on where its condition succeeds, or an `until` loop, where
    /// it fails.
    fn conditional_loop(
        &mut self,
        clause: &ast::WhileOrUntilClauseCommand,
        while_true: bool,
        states: Vec<State>,
        stdin: &Stream,
    ) -> Outcomes {
        let ast::WhileOrUntilClauseCommand(condition, body, _) = clause;
        // Each round reads on in the same input.
        let input = later_input(stdin);
        let mut outcomes = Outcomes::default();
        for state in states {
            let test = |walker: &mut Self, states, result: &mut Outcomes| {
                let tested =
                    walker.ignoring_errexit(true, |walker| walker.list(condition, states, &input));
                let mut tested = walker.confine(tested.outcomes);
                let guessed = std::mem::take(&mut tested.unknown);
                let reason = "a loop after a status the walk does not know";
                result.add(walker.stop_all(guessed, reason));
                let succeeded = std::mem::take(&mut tested.ok);
                let failed = std::mem::take(&mut tested.fail);
                result.add(tested);
                if while_true {
                    (succeeded, failed)
                } else {
                    (failed, succeeded)
                }
            };
            outcomes.add(self.repeat(vec![state], &body.list, &input, false, test));
        }
        outcomes.ok.append(&mut outcomes.breaks);
        self.limit_outcomes(outcomes)
    }

    /// Walks a body that runs any number of times: once from each distinct state it may be entered
    /// in, until it leaves no new one.
    ///
    /// `test` returns the states that enter the body, and the ones that go on after the loop.
    /// `ran` says whether a body ran before.
    fn repeat(
        &mut self,
        states: Vec<State>,
        body: &ast::CompoundList,
        input: &Stream,
        mut ran: bool,
        mut test: impl FnMut(&mut Self, Vec<State>, &mut Outcomes) -> (Vec<State>, Vec<State>),
    ) -> Outcomes {
        let mut result = Outcomes::default();
        let mut entered: Vec<State> = Vec::new();
        let mut starting = states;
        loop {
            dedup(&mut starting);
            let (mut entering, leaving) = test(self, starting, &mut result);
            // The status is the last body's, or success when none ran.
            result.add(if ran {
                Outcomes::both(leaving)
            } else {
                Outcomes::ok_only(leaving)
            });
            ran = true;
            dedup(&mut entering);
            entering.retain(|state| !entered.contains(state));
            if entering.is_empty() {
                return self.limit_outcomes(result);
            }
            if !self.step() || entered.len() + entering.len() > MAX_ENTRIES {
                result.add(self.stop_all(entering, "a loop with too many states to analyze"));
                return self.limit_outcomes(result);
            }
            entered.extend(entering.iter().cloned());
            let mut after = self.loop_body(body, entering, input);
            starting = after.take_returning();
            result.add(after);
        }
    }

    /// Walks a loop's body once. The paths a `break` ended are left to the loop.
    fn loop_body(
        &mut self,
        body: &ast::CompoundList,
        states: Vec<State>,
        input: &Stream,
    ) -> Outcomes {
        let mut outcomes = self.list(body, states, input).outcomes;
        outcomes.ok.append(&mut outcomes.continues);
        outcomes
    }
}

/// Returns the value a word of a `for` loop's list gives its variable, or `None` where it may be
/// any number of words.
fn one_word(word: &Arg) -> Option<Value> {
    match word {
        Arg::Literal(text) => Some(Value::Literal(text.clone())),
        Arg::Unknown { one_word: true, .. } => Some(Value::Unknown),
        _ => None,
    }
}

/// Returns what a loop's commands read from its input, which an earlier iteration, or its
/// condition, may have read part of.
fn later_input(stdin: &Stream) -> Stream {
    match stdin {
        Stream::Literal(_) => Stream::Unknown,
        other => other.clone(),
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
