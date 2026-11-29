//! The walk over brush's tree: sequencing, scope, forks and merges, and loops.
//!
//! The walk carries a set of states, one per distinct path through the code so far.
//! It forks wherever the shell can go two ways, merges paths that reach a point with equal
//! states, and hands every execution to the evaluator as it meets it.
//! What it cannot follow exactly, such as a loop over values it does not know, is opaque.

use std::cell::Cell;
use std::rc::Rc;

use brush_parser::ast;

use super::parse;
use super::state::{Function, Outcomes, State, Value, dedup};
use super::words::Mode;
use crate::execution::{Arg, Execution, Identity, Program, Run, Stream};
use crate::fs::{Filesystem, FsView};
use crate::policy::Evaluator;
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
}

impl<'run, 'policy> Walker<'run, 'policy> {
    pub(crate) fn new(
        fs: &'run dyn Filesystem,
        context: &'run Context,
        evaluator: &'run mut Evaluator<'policy>,
        dialect: Dialect,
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
        }
    }

    /// Returns the filesystem as `state` sees it.
    pub(super) fn view<'view>(&'view self, state: &'view State) -> FsView<'view> {
        FsView {
            fs: self.fs,
            changes: &state.changes,
            work: &self.work,
        }
    }

    /// Returns whether the policy trusts a program to be the one its name says.
    pub(super) fn trusted(&self, program: &crate::execution::Program) -> bool {
        self.evaluator.trusted(program)
    }

    /// Hands an execution to the evaluator.
    pub(super) fn emit(&mut self, state: &State, execution: &Execution) {
        let view = FsView {
            fs: self.fs,
            changes: &state.changes,
            work: &self.work,
        };
        self.evaluator.observe(execution, view);
    }

    /// Records an opaque execution in this shell: it may have changed anything, the directory
    /// and variables included.
    pub(super) fn opaque_here(&mut self, state: &mut State, reason: &str) {
        self.emit(
            state,
            &Execution::Opaque {
                reason: reason.to_owned(),
            },
        );
        state.clobber();
    }

    /// Records that code made while the command runs runs here, by the builtin `name` with its
    /// arguments when one runs it, before the walk treats that code as opaque.
    pub(super) fn emit_dynamic_code(&mut self, state: &State, builtin: Option<(&str, &[Arg])>) {
        let run = Run {
            program: builtin.map(|(name, args)| Program {
                name: name.to_owned(),
                subcommand: crate::models::leading_words(args),
                args: args.to_vec(),
                identity: Identity::Builtin,
            }),
            facts: vec![(crate::models::DYNAMIC_CODE, crate::truth::Truth::Yes)],
            effects: Vec::new(),
            transparent: true,
        };
        self.emit(state, &Execution::Run(run));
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

    /// Counts one analyzed command, returning `false` once the budget is spent.
    pub(super) fn step(&mut self, state: &mut State) -> bool {
        if self.exhausted {
            state.clobber();
            return false;
        }
        self.steps += 1;
        if self.steps > MAX_STEPS {
            self.exhausted = true;
            self.opaque_here(state, "the command is too large to analyze");
            return false;
        }
        true
    }

    /// Merges equal states and bounds how many a point may hold.
    pub(super) fn limit(&mut self, mut states: Vec<State>) -> Vec<State> {
        dedup(&mut states);
        if states.len() <= MAX_STATES {
            return states;
        }
        let Some((mut joined, _)) = State::join(&states) else {
            return states;
        };
        self.opaque_here(&mut joined, "the command has too many paths to analyze");
        vec![joined]
    }

    fn limit_outcomes(&mut self, outcomes: Outcomes) -> Outcomes {
        Outcomes {
            ok: self.limit(outcomes.ok),
            fail: self.limit(outcomes.fail),
        }
    }

    /// Runs code in the shell whose state is `state`, in `dialect`.
    pub(crate) fn run_code(
        &mut self,
        code: &str,
        dialect: &Dialect,
        mut state: State,
        stdin: &Stream,
    ) -> Ran {
        if self.depth >= MAX_DEPTH {
            self.opaque_here(&mut state, "code is nested too deeply to analyze");
            return Ran::both(vec![state]);
        }
        let Some(parsed) = parse::parse(code, dialect) else {
            self.opaque_here(&mut state, "code too large or too deeply nested to parse");
            return Ran::both(vec![state]);
        };
        if *dialect == Dialect::Zsh && parse::has_numeric_glob(code) {
            self.opaque_here(
                &mut state,
                "a zsh numeric glob, which brush reads as redirections",
            );
            return Ran::both(vec![state]);
        }
        let saved = std::mem::replace(&mut self.dialect, dialect.clone());
        let saved_source = std::mem::replace(&mut self.source, Rc::from(code));
        self.depth += 1;
        let mut current = vec![state];
        let mut ran = Ran {
            outcomes: Outcomes::both(current.clone()),
            stdout: Stream::Unknown,
        };
        let count = parsed.program.complete_commands.len();
        let rest_opaque = parsed.rest_opaque;
        for (index, complete) in parsed.program.complete_commands.iter().enumerate() {
            let result = self.list(complete, current, stdin);
            current = result.outcomes.all();
            ran = Ran {
                stdout: if count == 1 && index == 0 {
                    result.stdout
                } else {
                    Stream::Unknown
                },
                outcomes: result.outcomes,
            };
        }
        if rest_opaque {
            let mut states = Vec::new();
            for mut state in current {
                self.opaque_here(&mut state, "input after a syntax error");
                states.push(state);
            }
            ran = Ran::both(states);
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
            let entry = ran.outcomes.all();
            ran = match separator {
                // A background job runs in a subshell and always succeeds.
                ast::SeparatorOperator::Async => {
                    let inner = self.and_or(and_or, entry.clone(), stdin);
                    Ran {
                        outcomes: Outcomes::ok_only(with_changes(entry, &inner.outcomes)),
                        stdout: Stream::Unknown,
                    }
                }
                ast::SeparatorOperator::Sequence => {
                    let result = self.and_or(and_or, entry, stdin);
                    Ran {
                        stdout: if single {
                            result.stdout
                        } else {
                            Stream::Unknown
                        },
                        outcomes: result.outcomes,
                    }
                }
            };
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
            outcomes = match next {
                ast::AndOr::And(pipeline) => {
                    let after = self.pipeline(pipeline, outcomes.ok, stdin).outcomes;
                    let mut fail = outcomes.fail;
                    fail.extend(after.fail);
                    Outcomes { ok: after.ok, fail }
                }
                ast::AndOr::Or(pipeline) => {
                    let after = self.pipeline(pipeline, outcomes.fail, stdin).outcomes;
                    let mut ok = outcomes.ok;
                    ok.extend(after.ok);
                    Outcomes {
                        ok,
                        fail: after.fail,
                    }
                }
            };
            outcomes = self.limit_outcomes(outcomes);
        }
        Ran { outcomes, stdout }
    }

    /// Walks a pipeline, whose stages but the last run in subshells.
    ///
    /// The last stage runs in the current shell under zsh, and under bash with `lastpipe`, so
    /// the walk keeps both readings.
    /// With `pipefail` any stage decides the status, so a pipeline may succeed or fail.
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
        let mut current = states;
        let mut input = stdin.clone();
        for stage in earlier {
            let ran = self.command(stage, current.clone(), &input);
            current = with_changes(current, &ran.outcomes);
            input = ran.stdout.produced();
        }
        let ran = self.command(last, current.clone(), &input);
        let mut ends = with_changes(current, &ran.outcomes);
        ends.extend(ran.outcomes.all());
        let ends = self.limit(ends);
        Ran {
            outcomes: Outcomes::both(ends),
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
        if states.iter().any(|state| state.parser_changed) {
            let mut after = Vec::new();
            for mut state in states {
                self.opaque_here(&mut state, "a command after an option or alias changed");
                after.push(state);
            }
            return Ran::both(after);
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
                    outcomes.add(self.compound(compound, vec![entry], &input));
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
                let hook = is_hook(&name, &self.dialect);
                let states = states
                    .into_iter()
                    .map(|mut state| {
                        if hook {
                            self.opaque_here(&mut state, "a function the shell runs by itself");
                        }
                        state.functions.insert(name.clone(), Function::Defined(id));
                        state
                    })
                    .collect();
                Ran {
                    outcomes: Outcomes::ok_only(states),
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
            let mut after = Vec::new();
            for mut state in states {
                self.opaque_here(&mut state, "code nests too deeply to analyze");
                after.push(state);
            }
            return Outcomes::both(after);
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
            ast::CompoundCommand::Subshell(subshell) => {
                let inner = self.list(&subshell.list, states.clone(), stdin).outcomes;
                Outcomes {
                    ok: with_changes(states.clone(), &Outcomes::ok_only(inner.ok)),
                    fail: with_changes(states, &Outcomes::ok_only(inner.fail)),
                }
            }
            ast::CompoundCommand::Coprocess(coprocess) => {
                let inner = self
                    .command(&coprocess.body, states.clone(), stdin)
                    .outcomes;
                Outcomes::ok_only(with_changes(states, &inner))
            }
            ast::CompoundCommand::IfClause(clause) => self.if_clause(clause, states, stdin),
            ast::CompoundCommand::CaseClause(clause) => self.case_clause(clause, states, stdin),
            ast::CompoundCommand::ForClause(clause) => self.for_clause(clause, states, stdin),
            ast::CompoundCommand::WhileClause(ast::WhileOrUntilClauseCommand(test, body, _))
            | ast::CompoundCommand::UntilClause(ast::WhileOrUntilClauseCommand(test, body, _)) => {
                self.opaque_loop(states, stdin, &[test, &body.list])
            }
            ast::CompoundCommand::ArithmeticForClause(clause) => {
                self.opaque_loop(states, stdin, &[&clause.body.list])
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
                let mut after = Vec::new();
                for state in states {
                    after.extend(self.extended_test(state, &test.expr));
                }
                Outcomes::both(after)
            }
        }
    }

    fn if_clause(
        &mut self,
        clause: &ast::IfClauseCommand,
        states: Vec<State>,
        stdin: &Stream,
    ) -> Outcomes {
        let condition = self.list(&clause.condition, states, stdin).outcomes;
        let mut result = self.list(&clause.then, condition.ok, stdin).outcomes;
        let mut remaining = condition.fail;
        for branch in clause.elses.iter().flatten() {
            if let Some(condition) = &branch.condition {
                let tested = self.list(condition, remaining, stdin).outcomes;
                result.add(self.list(&branch.body, tested.ok, stdin).outcomes);
                remaining = tested.fail;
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
            let matched = self.limit(matched);
            let ran = match &item.cmd {
                Some(list) => self.list(list, matched, stdin).outcomes,
                None => Outcomes::both(matched),
            };
            match item.post_action {
                ast::CaseItemPostAction::ExitCase => result.add(ran),
                // `;&` runs the next body, and `;;&` tests the next patterns, as if unmatched.
                ast::CaseItemPostAction::UnconditionallyExecuteNextCaseItem => {
                    fallthrough = ran.all();
                    result.add(ran);
                }
                ast::CaseItemPostAction::ContinueEvaluatingCases => {
                    unmatched.extend(ran.all());
                    result.add(ran);
                }
            }
            unmatched = self.limit(unmatched);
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
                result.add(self.opaque_loop(vec![state], stdin, &[&clause.body.list]));
                continue;
            };
            // The loop's status is its last body's, or success when it ran no body.
            let mut current = Outcomes::ok_only(vec![state]);
            for value in values {
                let entry: Vec<State> = current
                    .all()
                    .into_iter()
                    .map(|mut state| {
                        state.set_var(name, Value::Literal(value.clone()));
                        state
                    })
                    .collect();
                let entry = self.limit(entry);
                current = self.list(&clause.body.list, entry, stdin).outcomes;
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

    /// Walks a loop the walk cannot follow: it may run any number of times with values it
    /// cannot see, so it is opaque, and its parts are walked once from that unknown state so
    /// that the commands inside still get their rules.
    fn opaque_loop(
        &mut self,
        states: Vec<State>,
        stdin: &Stream,
        parts: &[&ast::CompoundList],
    ) -> Outcomes {
        let mut after = Vec::new();
        for mut state in states {
            self.opaque_here(&mut state, "a loop the walk cannot follow");
            let mut current = vec![state];
            for part in parts {
                current = self.list(part, current, stdin).outcomes.all();
            }
            after.extend(current);
        }
        let after = self.limit(after);
        Outcomes::both(after)
    }
}

/// Returns `states` with every filesystem change made in `inner`, as a subshell leaves them.
pub(super) fn with_changes(states: Vec<State>, inner: &Outcomes) -> Vec<State> {
    let mut states = states;
    for state in &mut states {
        for after in inner.ok.iter().chain(&inner.fail) {
            state.changes.merge(&after.changes);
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
