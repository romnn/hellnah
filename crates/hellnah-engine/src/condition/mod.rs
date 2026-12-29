//! A rule's condition, its `when`: one CEL expression, checked when the policy loads against the
//! names the rule's subject provides, and evaluated to yes, no or unknown for one execution or
//! access (#106).
//!
//! Each predicate call becomes a variable of its own, `@p<id>`, which holds the call's answer.
//! A value hellnah cannot work out, a name or an answer, is left unbound, so it is a CEL error,
//! which `&&` and `||` absorb as the specification says and the result reads as unknown. The
//! checks make sure that no other name can be unbound.

mod check;
mod names;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Instant;

use cel::common::ast::Expr;
use cel::common::value::CowVal;
use cel::context::VariableResolver;
use cel::extractors::{Arguments, This};
use cel::{Context, Env, ExecutionError, IdedExpr, Program, Value};

use check::{Argument, Walk, excluding};
pub(crate) use names::is_built_in;
use names::{Name, Predicate, PushName};
pub use names::{Reference, reference};

use crate::check::Check;
use crate::execution::{Arg, Effect, EffectKind, Recursion, Run, Target};
use crate::fs::Entry;
use crate::fs::FsView;
use crate::models::{
    self,
    options::{Given, Item, Occurrence, Reading},
};
use crate::path::{AbsPath, Place};
use crate::pattern::Glob;
use crate::policy::{COMMITTED, Locations, Named, Policy, is_committed};
use crate::repo::Repo;
use crate::request::{Dialect, Request};
use crate::truth::Truth;

/// CEL's standard functions and types, which every evaluation reads and none changes.
static STANDARD: LazyLock<Arc<Env>> = LazyLock::new(|| Arc::new(Env::stdlib()));

/// What a rule is about, which decides the names its condition may read.
#[derive(Clone, Debug)]
pub(crate) enum Subject {
    /// These programs, each with the subcommand words it names.
    Commands(Vec<Named>),
    /// Every execution: `command = "*"`.
    Every,
    /// One path an execution or a tool acts on, in one of these ways.
    Access(Vec<EffectKind>),
    /// A call of a tool whose name matches one of these globs, such as `mcp:github/*`.
    Tools(Vec<crate::pattern::Glob>),
    /// A shell command as a whole, once for each shell that may run it: `call = "shell"`.
    Call,
}

/// A call in a condition, whose arguments are fixed when the policy loads.
#[derive(Clone, Debug)]
pub(crate) struct Call {
    /// The call's node, which names the variable that holds its answer.
    id: u64,
    kind: Kind,
}

/// What a call asks.
#[derive(Clone, Debug)]
enum Kind {
    /// One of hellnah's predicates, with its arguments as written.
    Predicate(Predicate, Vec<Argument>),
    /// A comparison of the value a call gives `option` with `text`, which a value known only by
    /// how it starts may settle.
    Compare {
        option: String,
        comparison: Comparison,
        text: String,
    },
    /// A program of the user's.
    Check(Check),
}

/// How a condition compares an option's value with a string.
#[derive(Clone, Copy, Debug)]
enum Comparison {
    Equals,
    NotEquals,
    StartsWith,
}

impl Call {
    const fn is_check(&self) -> bool {
        matches!(self.kind, Kind::Check(_))
    }
}

/// Why a condition does not load, at a line and column of the expression, counted from 1.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ConditionError {
    pub(crate) line: usize,
    pub(crate) column: usize,
    /// What is wrong, and how to write it instead.
    pub(crate) message: String,
}

/// A checked condition.
#[derive(Clone, Debug)]
pub(crate) struct Condition {
    /// The checked expression, each predicate call replaced by the variable of its answer.
    expression: IdedExpr,
    /// The names it reads, by spelling.
    names: BTreeMap<String, Name>,
    calls: Vec<Call>,
    /// The `[let]` lists it reads.
    lets: BTreeMap<String, Vec<String>>,
    /// The patterns of `matches`, compiled once.
    patterns: Arc<BTreeMap<String, regex::Regex>>,
    /// The globs of `matches_glob`, parsed once, by their text without a `!` before it.
    globs: Arc<BTreeMap<String, Glob>>,
}

/// The call a condition is evaluated for, as a check reads it.
pub(crate) struct Origin<'a> {
    pub(crate) request: &'a Request,
    /// The shell the walk reads the command for, or `None` for a tool.
    pub(crate) shell: Option<&'a Dialect>,
    /// When every check of the decision must have answered.
    pub(crate) deadline: Instant,
}

/// What a condition is evaluated against.
pub(crate) enum View<'a> {
    /// One execution, of the command the rule names, or of any program for `"*"`.
    Run {
        run: &'a Run,
        named: Option<&'a Named>,
        /// Whether the run surely is the command `named`, rather than only perhaps.
        surely: bool,
        policy: &'a Policy,
        /// The filesystem as the run sees it, which holds its repository.
        fs: &'a FsView<'a>,
        /// The directory the run starts in.
        dir: &'a Place,
        origin: &'a Origin<'a>,
    },
    /// One path an execution acts on.
    Access {
        effect: &'a Effect,
        /// The execution, whose program `by()` reads.
        run: &'a Run,
        policy: &'a Policy,
        locations: &'a Locations,
        fs: &'a FsView<'a>,
        origin: &'a Origin<'a>,
    },
    /// A shell command as a whole.
    Call { origin: &'a Origin<'a> },
}

impl<'a> View<'a> {
    /// Returns the call the view is part of.
    pub(crate) const fn origin(&self) -> &'a Origin<'a> {
        match self {
            Self::Run { origin, .. } | Self::Access { origin, .. } | Self::Call { origin } => {
                origin
            }
        }
    }
}

impl Condition {
    /// Parses and checks a condition for a subject, with the policy's `[let]` lists and
    /// `[checks]`, for a rule in a policy file in `dir`.
    pub(crate) fn compile(
        source: &str,
        subject: &Subject,
        lets: &BTreeMap<String, Vec<String>>,
        checks: &BTreeMap<String, Check>,
        dir: &Path,
    ) -> Result<Self, ConditionError> {
        // The parser folds `--x` into `x`, so a minus never reaches the checks; outside a string
        // it can only be arithmetic, which a condition does not take.
        if let Some(offset) = minus_outside_strings(source) {
            let (line, column) = position(source, u32::try_from(offset).unwrap_or(u32::MAX));
            return Err(ConditionError {
                line,
                column,
                message: "arithmetic is not part of a condition".to_owned(),
            });
        }
        let program = Program::compile(source).map_err(|errors| {
            let first = errors.errors.first();
            let (line, column) = first.map_or((1, 1), |error| {
                (
                    usize::try_from(error.pos.0).unwrap_or(1).max(1),
                    usize::try_from(error.pos.1).unwrap_or(1).max(1),
                )
            });
            ConditionError {
                line,
                column,
                message: first.map_or_else(|| errors.to_string(), |error| error.msg.clone()),
            }
        })?;
        let mut walk = Walk::new(subject, lets, checks, dir);
        walk.condition(program.expression()).map_err(|rejected| {
            let (line, column) = program
                .source_info()
                .offset_for(rejected.id)
                .map_or((1, 1), |(start, _)| position(source, start));
            ConditionError {
                line,
                column,
                message: rejected.message,
            }
        })?;
        let found = walk.found;
        let mut expression = program.expression().clone();
        answered(&mut expression, &found.calls);
        Ok(Self {
            expression,
            names: found.names,
            calls: found.calls,
            lets: found.lets,
            patterns: Arc::new(found.patterns),
            globs: Arc::new(found.globs),
        })
    }

    /// Returns the locations its `inside` and `outside` calls name.
    pub(crate) fn locations(&self) -> impl Iterator<Item = &str> {
        self.calls
            .iter()
            .flat_map(|call| match &call.kind {
                Kind::Predicate(_, arguments) => arguments.as_slice(),
                _ => &[],
            })
            .filter_map(|argument| match argument {
                Argument::Location(name) => Some(name.as_str()),
                Argument::Let(_) | Argument::Text(_) | Argument::Command(_) => None,
            })
    }

    /// Returns whether the condition reads `inside()` or `outside()`.
    pub(crate) fn reads_locations(&self) -> bool {
        self.calls.iter().any(|call| {
            matches!(&call.kind, Kind::Predicate(predicate, _) if predicate.takes_locations())
        })
    }

    /// Returns whether evaluating the condition may run a check.
    pub(crate) fn runs_checks(&self) -> bool {
        self.calls.iter().any(Call::is_check)
    }

    /// Evaluates the condition, or reports how evaluating it failed: a check that gave no
    /// answer, or a defect of hellnah.
    pub(crate) fn evaluate(&self, view: &View<'_>) -> Result<Truth, String> {
        let truth = self.evaluate_without(&[], view)?;
        if truth != Truth::No && self.holds_for_no_path(view)? {
            return Ok(Truth::No);
        }
        Ok(truth)
    }

    /// Returns whether an effect on a directory and what is below it surely meets the condition
    /// with no single one of those paths.
    ///
    /// Each `inside()` and `outside()` answers for all of them at once, so an `outside()` meant as
    /// an exception holds for some other path. A condition negates neither, so where it fails
    /// without the `inside()` calls that divide the tree, only a path in one of their lists can
    /// meet it.
    fn holds_for_no_path(&self, view: &View<'_>) -> Result<bool, String> {
        let &View::Access {
            effect,
            run,
            policy,
            locations,
            fs,
            origin,
        } = view
        else {
            return Ok(false);
        };
        let Place::Exact(root) = &effect.target.object else {
            return Ok(false);
        };
        if effect.recursion == Recursion::No
            || effect.target.name != effect.target.object
            || !(self.locations_read()).any(|(_, predicate, _)| predicate == Predicate::Outside)
            || self.runs_checks()
        {
            return Ok(false);
        }
        let fails_for = |path: &AbsPath| {
            let place = Place::Exact(path.clone());
            let effect = Effect {
                target: Target {
                    name: place.clone(),
                    object: place,
                },
                recursion: Recursion::No,
                ..effect.clone()
            };
            let view = View::Access {
                effect: &effect,
                run,
                policy,
                locations,
                fs,
                origin,
            };
            Ok::<bool, String>(self.evaluate_without(&[], &view)? == Truth::No)
        };
        if !fails_for(root)? {
            return Ok(false);
        }
        let (dividing, names): (Vec<usize>, Vec<Vec<String>>) = self
            .locations_read()
            .filter(|(_, predicate, names)| {
                *predicate == Predicate::Inside && locations.of(names).divides(root)
            })
            .map(|(index, _, names)| (index, names))
            .unzip();
        if self.evaluate_without(&dividing, view)? != Truth::No {
            return Ok(false);
        }
        let Some(paths) = (locations.of(&names.concat())).paths_below(root, fs, &effect.recursion)
        else {
            return Ok(false);
        };
        for path in &paths {
            if !fails_for(path)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Returns its `inside()` and `outside()` calls, each with its place among the calls and the
    /// locations it names.
    fn locations_read(&self) -> impl Iterator<Item = (usize, Predicate, Vec<String>)> {
        (self.calls.iter().enumerate()).filter_map(|(index, call)| match &call.kind {
            Kind::Predicate(predicate, arguments) if predicate.takes_locations() => {
                Some((index, *predicate, locations_named(arguments)))
            }
            Kind::Predicate(..) | Kind::Compare { .. } | Kind::Check(_) => None,
        })
    }

    /// Evaluates the condition with the `inside()` calls at `inside` answered no.
    ///
    /// A call is answered only once CEL looks its variable up, so a call in a branch CEL skips
    /// does no work: each pass answers one unanswered call CEL read, for the next pass, until
    /// the whole expression has a result. A pass answers the first predicate it read, and
    /// runs a check only once no predicate is left: the first check, in source order, that is
    /// needed, one whose yes and no give different results, unsettled counting as one, for
    /// some yes or no of the other unanswered checks. With no check needed, the condition is
    /// unknown. A name or answer hellnah cannot work out stays unbound.
    fn evaluate_without(&self, inside: &[usize], view: &View<'_>) -> Result<Truth, String> {
        let demand = Demand(Mutex::new(Pending {
            variables: self
                .calls
                .iter()
                .map(|call| Some(variable(call.id)))
                .collect(),
            read: BTreeSet::new(),
        }));
        let mut context = Context::with_env(Arc::clone(&STANDARD));
        context.set_variable_resolver(&demand);
        for (name, values) in &self.lets {
            context.add_variable_from_value(name.clone(), strings(values));
        }
        for (spelling, name) in &self.names {
            if let Some(value) = value(*name, view) {
                context.add_variable_from_value(spelling.clone(), value);
            }
        }
        let patterns = Arc::clone(&self.patterns);
        let matches = move |This(text): This<Arc<String>>,
                            pattern: Arc<String>|
              -> Result<Value, ExecutionError> {
            patterns
                .get(pattern.as_str())
                .map(|compiled| Value::Bool(compiled.is_match(&text)))
                .ok_or_else(|| ExecutionError::function_error("matches", "an unchecked pattern"))
        };
        let globs = Arc::clone(&self.globs);
        let matches_glob = move |This(text): This<Arc<String>>, Arguments(entries): Arguments| {
            matches_glob(&globs, &text, &entries)
        };
        context
            .add_function("matches", matches)
            .and_then(|()| context.add_function(names::MATCHES_GLOB, matches_glob))
            .map_err(|err| err.to_string())?;
        for &index in inside {
            if let Some(call) = self.calls.get(index) {
                demand.answered(index);
                context.add_variable_from_value(variable(call.id), false);
            }
        }
        loop {
            let result = context.resolve(&self.expression);
            let read = demand.take_read();
            // A definite result stands, whatever else CEL looked up on the way.
            if result.is_ok() {
                return self.read(result);
            }
            let Some((index, call)) = self
                .first_predicate(&read)
                .or_else(|| self.needed(&context, &demand, &read))
                .and_then(|index| Some((index, self.calls.get(index)?)))
            else {
                return self.read(result);
            };
            demand.answered(index);
            let value = match &call.kind {
                // A check that gives no answer fails the evaluation, outside CEL, so that
                // neither `!` nor `||` can read the failure as an answer, while one that answers
                // `unknown` stays unbound like every other unknown.
                Kind::Check(check) => {
                    let input = || crate::check::input(view);
                    known(check.run(input, view.origin().deadline)?)
                }
                Kind::Compare {
                    option,
                    comparison,
                    text,
                } => compared(option, *comparison, text, view),
                Kind::Predicate(predicate, arguments) => {
                    // `flag()` and `value()` read their arguments as option spellings, `arg()`
                    // as globs.
                    let spelled = if matches!(
                        predicate,
                        Predicate::Flag | Predicate::Value | Predicate::Arg
                    ) {
                        self.spelled(arguments)
                    } else {
                        Vec::new()
                    };
                    answer(*predicate, arguments, &spelled, view)
                }
            };
            if let Some(value) = value {
                context.add_variable_from_value(variable(call.id), value);
            }
        }
    }

    /// Returns the first predicate, in source order, of the calls `read`.
    fn first_predicate(&self, read: &BTreeSet<usize>) -> Option<usize> {
        read.iter()
            .copied()
            .find(|&index| self.calls.get(index).is_some_and(|call| !call.is_check()))
    }

    /// Returns the call to answer next once a pass read no predicate: the first of the checks
    /// it read, in source order, whose yes and no give different results for some yes or no of
    /// the other unanswered checks, an unsettled result counting as one.
    ///
    /// The others are all the unanswered checks, not only those the pass read, since CEL
    /// stops reading a comparison such as `==` at its first unbound side. For the same reason a
    /// probe may read a predicate the pass did not, which may decide which checks are needed,
    /// so such a predicate is answered first.
    fn needed(
        &self,
        context: &Context<'_, '_>,
        demand: &Demand,
        read: &BTreeSet<usize>,
    ) -> Option<usize> {
        let checks: Vec<(usize, u64)> = demand
            .unanswered()
            .into_iter()
            .filter_map(|index| {
                let call = self.calls.get(index)?;
                call.is_check().then_some((index, call.id))
            })
            .collect();
        let needed = checks
            .iter()
            .filter(|(index, _)| read.contains(index))
            .find(|&&(candidate, id)| {
                let others: Vec<u64> = checks
                    .iter()
                    .filter(|&&(other, _)| other != candidate)
                    .map(|&(_, other)| other)
                    .collect();
                (0..1_u32 << others.len()).any(|answers| {
                    let result = |answer: bool| {
                        let mut scope = context.new_inner_scope();
                        for (bit, other) in others.iter().enumerate() {
                            scope.add_variable_from_value(
                                variable(*other),
                                (answers >> bit) & 1 == 1,
                            );
                        }
                        scope.add_variable_from_value(variable(id), answer);
                        scope.resolve(&self.expression).ok()
                    };
                    result(true) != result(false)
                })
            });
        // The probes bind every unanswered check, so they can only have read predicates.
        let probed = demand.take_read();
        self.first_predicate(&probed)
            .or_else(|| needed.map(|&(index, _)| index))
    }

    /// Reads CEL's result: a boolean, or the error of something hellnah could not work out,
    /// and reports any other error.
    fn read(&self, result: Result<Value, ExecutionError>) -> Result<Truth, String> {
        match result {
            Ok(Value::Bool(true)) => Ok(Truth::Yes),
            Ok(Value::Bool(false)) => Ok(Truth::No),
            Ok(other) => Err(format!("the condition gave {other:?}")),
            // CEL names the first part of a dotted name it finds unbound.
            Err(ExecutionError::UndeclaredReference(name))
                if name.starts_with("@p")
                    || self
                        .names
                        .keys()
                        .any(|spelling| spelling.split('.').next() == Some(name.as_str())) =>
            {
                Ok(Truth::Unknown)
            }
            Err(err) => Err(err.to_string()),
        }
    }

    /// Returns the strings a `flag()` call's arguments stand for.
    fn spelled(&self, arguments: &[Argument]) -> Vec<String> {
        arguments
            .iter()
            .flat_map(|argument| match argument {
                Argument::Text(text) | Argument::Location(text) => vec![text.clone()],
                Argument::Let(name) => self.lets.get(name).cloned().unwrap_or_default(),
                Argument::Command(_) => Vec::new(),
            })
            .collect()
    }
}

/// The calls of one evaluation that CEL has yet to read, and those a pass looked up, which a
/// variable resolver records.
struct Demand(Mutex<Pending>);

struct Pending {
    /// The variable of each call, or `None` once the call is answered, in the order of the
    /// condition's calls.
    variables: Vec<Option<String>>,
    /// The unanswered calls a pass looked up, by their place in that order.
    read: BTreeSet<usize>,
}

impl Demand {
    /// Takes the calls looked up since the last take.
    fn take_read(&self) -> BTreeSet<usize> {
        self.0
            .lock()
            .map(|mut pending| std::mem::take(&mut pending.read))
            .unwrap_or_default()
    }

    /// Returns the calls not yet answered, by their place in the condition's order.
    fn unanswered(&self) -> Vec<usize> {
        self.0
            .lock()
            .map(|pending| {
                let variables = pending.variables.iter().enumerate();
                variables
                    .filter_map(|(index, variable)| variable.as_ref().map(|_| index))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Marks a call answered, so that no later pass reads it as pending.
    fn answered(&self, index: usize) {
        if let Ok(mut pending) = self.0.lock()
            && let Some(variable) = pending.variables.get_mut(index)
        {
            *variable = None;
        }
    }
}

impl VariableResolver for Demand {
    fn resolve<'b>(&'b self, variable: &str) -> Option<CowVal<'b, 'b>> {
        let mut pending = self.0.lock().ok()?;
        if let Some(read) = pending
            .variables
            .iter()
            .position(|pending| pending.as_deref() == Some(variable))
        {
            pending.read.insert(read);
        }
        // The variables bound in the context answer every other name.
        None
    }
}

/// Returns the byte offset of the first `-` outside string literals and comments, if any.
///
/// It reads them as CEL's lexer does: a comment runs from `//` to the end of the line, and a
/// string is quoted with `'`, `"` or three of either, where a backslash escapes the next
/// character unless an `r` or `R` prefix makes the string raw.
fn minus_outside_strings(source: &str) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        match byte {
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                while bytes.get(index).is_some_and(|&byte| byte != b'\n') {
                    index += 1;
                }
            }
            b'"' | b'\'' => {
                // A prefix of `r`, `b` or both, in either order.
                let prefix = bytes
                    .get(index.saturating_sub(2)..index)
                    .unwrap_or_default();
                let raw = prefix
                    .iter()
                    .rev()
                    .take_while(|byte| b"rRbB".contains(byte))
                    .any(|byte| b"rR".contains(byte));
                let triple = bytes.get(index..index + 3) == Some(&[byte; 3][..]);
                let quote = if triple { 3 } else { 1 };
                index += quote;
                loop {
                    match bytes.get(index) {
                        None => return None,
                        Some(b'\\') if !raw => index += 2,
                        Some(&next)
                            if next == byte
                                && bytes.get(index..index + quote).is_some_and(|run| {
                                    run.iter().all(|&quoted| quoted == byte)
                                }) =>
                        {
                            index += quote;
                            break;
                        }
                        Some(_) => index += 1,
                    }
                }
                continue;
            }
            b'-' => return Some(index),
            _ => {}
        }
        index += 1;
    }
    None
}

/// Returns the variable that holds a predicate call's answer.
fn variable(id: u64) -> String {
    format!("@p{id}")
}

/// Replaces each predicate call in the expression by the variable of its answer.
fn answered(node: &mut IdedExpr, calls: &[Call]) {
    if calls.iter().any(|call| call.id == node.id) {
        node.expr = Expr::Ident(variable(node.id));
        return;
    }
    match &mut node.expr {
        Expr::Call(call) => {
            if let Some(target) = &mut call.target {
                answered(target, calls);
            }
            for argument in &mut call.args {
                answered(argument, calls);
            }
        }
        Expr::Comprehension(comprehension) => {
            for part in [
                &mut comprehension.iter_range,
                &mut comprehension.accu_init,
                &mut comprehension.loop_cond,
                &mut comprehension.loop_step,
                &mut comprehension.result,
            ] {
                answered(part, calls);
            }
        }
        Expr::List(list) => {
            for element in &mut list.elements {
                answered(element, calls);
            }
        }
        Expr::Select(select) => answered(&mut select.operand, calls),
        Expr::Ident(_) | Expr::Literal(_) | Expr::Map(_) | Expr::Struct(_) | Expr::Unspecified => {}
    }
}

/// Returns a name's value for the view, or `None` when hellnah cannot work it out.
fn value(name: Name, view: &View<'_>) -> Option<Value> {
    let View::Run {
        run,
        named,
        surely,
        fs,
        ..
    } = view
    else {
        return None;
    };
    match name {
        Name::Checkout | Name::Rebasing => {
            let repository = fs.repository(run.repository.as_ref()?)?;
            Some(match name {
                Name::Checkout => {
                    Value::String(Arc::new(repository.checkout.as_ref()?.as_str().to_owned()))
                }
                _ => Value::Bool(rebasing(fs, &repository)?),
            })
        }
        Name::Repository => repository(run, fs).map(|name| Value::String(Arc::new(name))),
        Name::Remotes => remotes(run, fs).map(|names| strings(&names)),
        Name::Push(wanted) => {
            let push = push(run, fs)?;
            match wanted {
                PushName::Pushed => push.pushed.as_deref().map(strings),
                PushName::Deleted => push.deleted.as_deref().map(strings),
                PushName::RemoteDefault => push
                    .remote_default
                    .map(|name| Value::String(Arc::new(name))),
                PushName::PinnedLease => push.pinned_lease.map(Value::Bool),
                PushName::Force => push.force.map(Value::Bool),
                PushName::Repository => push.repository.map(|name| Value::String(Arc::new(name))),
            }
        }
        Name::GhRepository => gh_repository(run, fs).map(|name| Value::String(Arc::new(name))),
        Name::Published(field) => {
            published(run, field, fs).map(|text| Value::String(Arc::new(text)))
        }
        // A run whose model reports no dynamic code runs none.
        Name::DynamicCode => match fact(run, models::DYNAMIC_CODE) {
            Some(truth) => known(truth),
            None => Some(Value::Bool(false)),
        },
        // A fact the model does not report is unknown: knowing the program says nothing of it.
        Name::Fact(wanted) => fact(run, wanted).and_then(known),
        Name::List(wanted) => run
            .lists
            .iter()
            .find(|(list, _)| *list == wanted)?
            .1
            .as_deref()
            .map(strings),
        Name::Args => {
            let program = run.program.as_ref()?;
            let texts: Vec<&str> = program
                .args
                .iter()
                .map(Arg::literal)
                .collect::<Option<_>>()?;
            let skip = named.map_or(&[][..], |named| named.subcommand.as_slice());
            let at = named_at(&texts, skip, program.leading.words, *surely)?;
            let words: Vec<String> = texts
                .iter()
                .enumerate()
                .filter(|(index, _)| !at.contains(index))
                .map(|(_, text)| (*text).to_owned())
                .collect();
            Some(strings(&words))
        }
        // Every option of the call, git's globals included, since an allow that lists the
        // options a call may give must see them all.
        Name::Flags => {
            let View::Run { policy, .. } = view else {
                return None;
            };
            let flags = agreed(&occurrences(policy, run)?, |given| {
                let mut flags: Vec<String> = Vec::new();
                for occurrence in given {
                    // The same name before the command and after it names two options.
                    let twice = given.iter().any(|other| {
                        other.name == occurrence.name && other.leading != occurrence.leading
                    });
                    if twice {
                        return None;
                    }
                    if !flags.contains(&occurrence.name) {
                        flags.push(occurrence.name.clone());
                    }
                }
                Some(flags)
            })?;
            Some(strings(&flags))
        }
    }
}

/// Returns the github.com repository of the checkout a git run acts on: the one a clone in the
/// command gave the checkout it made there, or the one the repository's remotes name, which
/// earlier git calls that change no remote leave as it was.
fn repository(run: &Run, fs: &FsView<'_>) -> Option<String> {
    let probe = run.repository.as_ref()?;
    fs.made_checkout(&probe.dir)
        .and_then(|checkout| checkout.repository.clone())
        .or_else(|| models::git::checkout_repository(probe, |probe| fs.remote_settings(probe)))
}

/// Returns the names of the remotes of the checkout a git run acts on: those a clone or init in
/// the command gave the checkout it made there, or those the repository's settings name.
fn remotes(run: &Run, fs: &FsView<'_>) -> Option<Vec<String>> {
    let probe = run.repository.as_ref()?;
    if let Some(checkout) = fs.made_checkout(&probe.dir) {
        return checkout.remotes.clone();
    }
    let (_, state) = fs.remote_settings(probe)?;
    Some(
        models::git::remotes(&state)
            .into_iter()
            .map(str::to_owned)
            .collect(),
    )
}

/// Works out what a `git push` run asks for, from its parsed argv and, for a git the policy
/// trusts, the repository's state; `None` unless the argv has one reading.
fn push(run: &Run, fs: &FsView<'_>) -> Option<models::git::Push> {
    let Reading::Known(readings) = &run.program.as_ref()?.options else {
        return None;
    };
    let [parsed] = readings.as_slice() else {
        return None;
    };
    let sources = models::git::push_sources(parsed);
    let state = run
        .repository
        .as_ref()
        .and_then(|probe| fs.push(probe, &sources));
    Some(models::git::resolve_push(parsed, state.as_deref()))
}

/// Works out the repository a gh run acts on, from its parsed argv, its environment and, for a
/// git the policy trusts, the settings of the repository it runs in.
fn gh_repository(run: &Run, fs: &FsView<'_>) -> Option<String> {
    let Reading::Known(readings) = &run.program.as_ref()?.options else {
        return None;
    };
    let [parsed] = readings.as_slice() else {
        return None;
    };
    models::gh::repository(parsed, run.gh.as_ref()?, || {
        fs.push(run.repository.as_ref()?, &[])
    })
}

/// Returns the text a run publishes in a field, reading the file it may come from.
fn published(run: &Run, field: &str, fs: &FsView<'_>) -> Option<String> {
    let (_, published) = run.published.iter().find(|(name, _)| *name == field)?;
    published.as_ref()?.published(|path| fs.text(path))
}

/// Returns whether a rebase is in progress in a worktree, as git tells: `rebase-apply` in its
/// git directory without `applying`, which `git am` leaves, or else `rebase-merge`; unknown
/// when the filesystem cannot tell, or a marker is a symlink, which git follows.
fn rebasing(fs: &FsView<'_>, repository: &Repo) -> Option<bool> {
    let exists = |path: &AbsPath| match fs.entry_of(path)? {
        Entry::Missing => Some(false),
        Entry::Directory | Entry::File { .. } | Entry::Device => Some(true),
        Entry::Symlink(_) => None,
    };
    let apply = repository.git_dir.child("rebase-apply");
    if exists(&apply)? {
        return Some(!exists(&apply.child("applying"))?);
    }
    exists(&repository.git_dir.child("rebase-merge"))
}

/// Returns a predicate call's answer for the view, given the strings its arguments stand for,
/// or `None` when hellnah cannot work it out.
fn answer(
    predicate: Predicate,
    arguments: &[Argument],
    spelled: &[String],
    view: &View<'_>,
) -> Option<Value> {
    match (predicate, view) {
        // Like `flags` and `value()`, every option of the call, those before its command too.
        (Predicate::Flag, View::Run { run, policy, .. }) => known(placed(policy, run, spelled)),
        // Like `flags`, every option of the call, as tmux's `-L` comes before its command.
        (Predicate::Value, View::Run { run, policy, .. }) => {
            match option_value(policy, run, spelled.first()?)? {
                OptionValue::Text(value) => Some(Value::String(Arc::new(value))),
                OptionValue::Starts(_) => None,
            }
        }
        (Predicate::Env, View::Run { run, origin, .. }) => {
            let [Argument::Text(name)] = arguments else {
                return None;
            };
            let variables = &run.program.as_ref()?.variables;
            let value = variables.value(name, &origin.request.context)?;
            Some(Value::String(Arc::new(value)))
        }
        (
            predicate @ (Predicate::Inside | Predicate::Outside),
            View::Access {
                effect,
                locations,
                fs,
                origin,
                ..
            },
        ) => {
            let names = locations_named(arguments);
            let context = &origin.request.context;
            known(located(predicate, &names, effect, locations, context, fs))
        }
        (Predicate::Arg, View::Run { run, named, .. }) => {
            arg(spelled, run, *named).map(Value::Bool)
        }
        (Predicate::By, View::Access { run, policy, .. }) => known(
            arguments
                .iter()
                .filter_map(|argument| match argument {
                    Argument::Command(named) => Some(crate::policy::runs(policy, named, run)),
                    Argument::Text(_) | Argument::Let(_) | Argument::Location(_) => None,
                })
                .fold(Truth::No, Truth::or),
        ),
        (
            Predicate::Flag | Predicate::Value | Predicate::Arg | Predicate::Env,
            View::Access { .. },
        )
        | (Predicate::Inside | Predicate::Outside | Predicate::By, View::Run { .. })
        | (_, View::Call { .. }) => None,
    }
}

/// Returns the locations among a call's arguments.
fn locations_named(arguments: &[Argument]) -> Vec<String> {
    (arguments.iter())
        .filter_map(|argument| match argument {
            Argument::Location(name) => Some(name.clone()),
            Argument::Let(_) | Argument::Text(_) | Argument::Command(_) => None,
        })
        .collect()
}

/// Returns whether an effect acts inside, or outside, the union of the named locations.
fn located(
    predicate: Predicate,
    names: &[String],
    effect: &Effect,
    locations: &Locations,
    context: &crate::request::Context,
    fs: &FsView<'_>,
) -> Truth {
    let answer = |names: &[String]| {
        let location = locations.of(names);
        if predicate == Predicate::Inside {
            location.inside(effect, fs)
        } else {
            location.outside(effect, fs)
        }
    };
    let truth = answer(names);
    // `committed` holds no paths, so a file is outside it until git shows that it is committed.
    if predicate == Predicate::Outside
        && truth != Truth::No
        && names.iter().any(|name| name == COMMITTED)
        && is_committed(&effect.target.object, locations, context, fs)
    {
        return Truth::No;
    }
    let script = match &effect.target.object {
        Place::Exact(path)
            if names.iter().any(|name| name == crate::policy::PROGRAMS)
                && effect.kind == EffectKind::Execute
                && matches!(fs.entry_of(path), Some(Entry::File { .. })) =>
        {
            path
        }
        Place::Exact(_) | Place::Below(_) | Place::Unknown => return truth,
    };
    if !fs.unchanged(script) {
        // `programs` holds a file only while no step named it, so an answer about one a
        // step may have rewritten stands only where `programs` does not decide it.
        let others: Vec<String> = names
            .iter()
            .filter(|name| *name != crate::policy::PROGRAMS)
            .cloned()
            .collect();
        return if answer(others.as_slice()) == truth {
            truth
        } else {
            Truth::Unknown
        };
    }
    // `programs` trusts a file a script's path leads to, as it trusts a program reached
    // through a link, whatever the path is named. A directory is not trusted, since the
    // file in it that runs may lead anywhere.
    if predicate == Predicate::Outside && locations.trusts_program(&effect.target.object) {
        Truth::No
    } else {
        truth
    }
}

/// Returns where the words a rule's command names sit among a call's words, or `None` when that
/// is unclear.
///
/// They start at the subcommand, when the program's model places it after the program's own
/// options; otherwise they lead the call, or, when the run `surely` is the command, each is the
/// only word of its text.
fn named_at(texts: &[&str], skip: &[String], leading: usize, surely: bool) -> Option<Vec<usize>> {
    let fits = |at: &[usize]| {
        at.iter()
            .zip(skip)
            .all(|(&index, word)| texts.get(index) == Some(&word.as_str()))
    };
    if let Some(subcommand) = leading.checked_sub(1) {
        let at: Vec<usize> = (subcommand..subcommand + skip.len()).collect();
        return fits(&at).then_some(at);
    }
    let prefix: Vec<usize> = (0..skip.len()).collect();
    if fits(&prefix) {
        return Some(prefix);
    }
    if !surely {
        return None;
    }
    let mut at = Vec::new();
    for word in skip {
        let mut found = texts
            .iter()
            .enumerate()
            .filter(|(_, text)| **text == word.as_str());
        let (index, _) = found.next()?;
        if found.next().is_some() || at.last().is_some_and(|&last| last >= index) {
            return None;
        }
        at.push(index);
    }
    Some(at)
}

/// Returns the options the run gives, those before its command and its own, once for each
/// reading of its own, or `None` when a word may be an option no reading places.
fn occurrences(policy: &Policy, run: &Run) -> Option<Vec<Vec<Occurrence>>> {
    let Some(program) = &run.program else {
        return Some(vec![Vec::new()]);
    };
    let leading = program.leading.options.occurrences(true)?;
    let own = match &program.options {
        Reading::Known(readings) => readings
            .iter()
            .map(|parsed| parsed.occurrences(false))
            .collect::<Option<Vec<_>>>()?,
        Reading::Unknown => return None,
        Reading::Raw => {
            let args = program.args.get(program.leading.words..)?;
            let arities = policy.arities();
            if arities.lists(&program.name) {
                vec![arities.occurrences(&program.name, args)?]
            } else if raw_absent(args) == Truth::No {
                vec![Vec::new()]
            } else {
                return None;
            }
        }
    };
    Some(
        own.into_iter()
            .map(|own| leading.iter().cloned().chain(own).collect())
            .collect(),
    )
}

/// The value a run gives an option: its text, or only how it starts.
#[derive(PartialEq)]
enum OptionValue {
    Text(String),
    Starts(String),
}

/// Returns the value a run gives the option `spelling` names, as `value()` reads it: `""` when
/// the run does not give it, and `None` where the options' reading or their values disagree.
fn option_value(policy: &Policy, run: &Run, spelling: &str) -> Option<OptionValue> {
    agreed(&occurrences(policy, run)?, |given| {
        // Every occurrence of the options the spelling names, however each is written.
        let options: Vec<(&str, bool)> = given
            .iter()
            .filter(|occurrence| occurrence.spellings.iter().any(|name| name == spelling))
            .map(|occurrence| (occurrence.key.as_str(), occurrence.leading))
            .collect();
        let mut named = given
            .iter()
            .filter(|occurrence| options.contains(&(occurrence.key.as_str(), occurrence.leading)));
        let Some(first) = named.next() else {
            return Some(OptionValue::Text(String::new()));
        };
        let value = match &first.given {
            Given::Text(text) => OptionValue::Text(text.clone()),
            Given::Unknown(start) => OptionValue::Starts(start.clone()),
            Given::Switch => return None,
        };
        // A repeat must give the same text on the same side of the command, since two values
        // that start alike may differ, and the spelling may name two options there.
        let repeats = named.all(|occurrence| {
            occurrence.leading == first.leading
                && matches!(value, OptionValue::Text(_))
                && occurrence.given == first.given
        });
        repeats.then_some(value)
    })
}

/// Returns the answer of comparing the value a run gives `option` with `text`: from the value,
/// or from how it starts where every value that starts so gives the same answer.
fn compared(option: &str, comparison: Comparison, text: &str, view: &View<'_>) -> Option<Value> {
    let View::Run { run, policy, .. } = view else {
        return None;
    };
    let truth = match option_value(policy, run, option)? {
        OptionValue::Text(value) => Truth::from_bool(match comparison {
            Comparison::Equals => value == text,
            Comparison::NotEquals => value != text,
            Comparison::StartsWith => value.starts_with(text),
        }),
        OptionValue::Starts(start) => match comparison {
            Comparison::StartsWith if start.starts_with(text) => Truth::Yes,
            // No value that starts so is `text`, nor starts with it.
            Comparison::Equals | Comparison::StartsWith if !text.starts_with(&start) => Truth::No,
            Comparison::NotEquals if !text.starts_with(&start) => Truth::Yes,
            Comparison::Equals | Comparison::NotEquals | Comparison::StartsWith => Truth::Unknown,
        },
    };
    known(truth)
}

/// Returns whether an entry of the strings and lists `entries` matches `text`, and none that
/// starts with `!` does.
fn matches_glob(
    globs: &BTreeMap<String, Glob>,
    text: &str,
    entries: &[Value],
) -> Result<Value, ExecutionError> {
    let mut matched = false;
    for entry in entries.iter().flat_map(|entry| match entry {
        Value::List(entries) => entries.as_slice(),
        entry => std::slice::from_ref(entry),
    }) {
        let glob = match entry {
            Value::String(entry) => {
                let (excludes, glob) = excluding(entry);
                globs.get(glob).map(|glob| (excludes, glob))
            }
            _ => None,
        };
        let (excludes, glob) = glob.ok_or_else(|| {
            ExecutionError::function_error(names::MATCHES_GLOB, "an unchecked glob")
        })?;
        if glob.matches(text, false) {
            if excludes {
                return Ok(Value::Bool(false));
            }
            matched = true;
        }
    }
    Ok(Value::Bool(matched))
}

/// Returns whether one of a run's arguments, after the words a rule's command names, matches
/// one of the globs `spelled`, or `None` when that is unknown.
fn arg(spelled: &[String], run: &Run, named: Option<&Named>) -> Option<bool> {
    let globs: Vec<Glob> = spelled
        .iter()
        .map(|text| Glob::parse(text))
        .collect::<Option<_>>()?;
    if globs.is_empty() {
        return Some(false);
    }
    let command = named.map_or(&[][..], |named| named.subcommand.as_slice());
    matched(&arguments(run, command)?, &globs)
}

/// A word of a run that may be one of its arguments.
#[derive(Clone, PartialEq)]
struct Word {
    /// Its text, or `None` when it is unknown.
    text: Option<String>,
    /// Whether a reading of the options places it as an argument, rather than only finding no
    /// option before it, as `tar tf x` hides a value.
    placed: bool,
}

/// Returns whether one of the arguments matches one of the globs in every reading: true when a
/// placed one does, false when none can, and `None` otherwise.
fn matched(readings: &[Vec<Word>], globs: &[Glob]) -> Option<bool> {
    agreed(readings, |words| {
        let matches = |word: &Word| {
            word.text
                .as_ref()
                .map(|text| globs.iter().any(|glob| glob.matches(text, false)))
        };
        if words
            .iter()
            .any(|word| word.placed && matches(word) == Some(true))
        {
            Some(true)
        } else if words.iter().all(|word| matches(word) == Some(false)) {
            Some(false)
        } else {
            None
        }
    })
}

/// Returns the run's words that may be arguments, those that are neither options nor their
/// values, after the `command` words a rule names, once for each reading of its options; or
/// `None` when a word may be an option no reading places, or the words do not start with
/// `command`.
///
/// Each reading finds them by their place in the argv: the subcommand that ends the leading
/// span, the words a model read itself between that span and the words it parsed, and the
/// operands of the parse.
fn arguments(run: &Run, command: &[String]) -> Option<Vec<Vec<Word>>> {
    let Some(program) = &run.program else {
        return Some(vec![Vec::new()]);
    };
    let args = &program.args;
    let leading = program.leading.words;
    let subcommand = leading.checked_sub(1);
    let place = |at: Vec<usize>, rest_placed: bool, start: usize| {
        at.into_iter()
            .map(|at| {
                let text = args.get(at)?.literal().map(str::to_owned);
                Some(Word {
                    text,
                    placed: rest_placed || at < start,
                })
            })
            .collect::<Option<Vec<Word>>>()
    };
    let readings: Vec<Vec<Word>> = match &program.options {
        Reading::Known(readings) => readings
            .iter()
            .map(|parsed| {
                let start = args.len().checked_sub(parsed.words)?;
                let operands = parsed
                    .items
                    .iter()
                    .filter(|item| matches!(item, Item::Operand(_)))
                    .count();
                if parsed.uncertain() || start < leading || parsed.operands_at.len() != operands {
                    return None;
                }
                let at = subcommand
                    .into_iter()
                    .chain(leading..start)
                    .chain(parsed.operands_at.iter().map(|at| start + at))
                    .collect();
                place(at, true, start)
            })
            .collect::<Option<_>>()?,
        Reading::Unknown => return None,
        // Without a model every word may be an argument or an option's value, which no
        // `[options]` table can rule out, as `tar tf x` hides a value.
        Reading::Raw => {
            let at = subcommand.into_iter().chain(leading..args.len()).collect();
            vec![place(at, false, leading)?]
        }
    };
    readings
        .into_iter()
        .map(|words| {
            let named = words.get(..command.len())?;
            let starts = named
                .iter()
                .zip(command)
                .all(|(word, wanted)| word.text.as_deref() == Some(wanted.as_str()));
            if starts {
                return words.get(command.len()..).map(<[Word]>::to_vec);
            }
            // Options may come between the command words of a program the walk does not model,
            // as in `docker compose -f x up`, and then every word stays a candidate.
            (!words.iter().any(|word| word.placed)).then_some(words)
        })
        .collect()
}

/// Answers a question about each reading of a run, its options or its arguments, or `None`
/// unless every reading gives the same answer.
fn agreed<Item, T: PartialEq>(
    readings: &[Vec<Item>],
    question: impl Fn(&[Item]) -> Option<T>,
) -> Option<T> {
    let mut answers = readings.iter().map(|given| question(given));
    let first = answers.next()??;
    for answer in answers {
        if answer? != first {
            return None;
        }
    }
    Some(first)
}

/// Returns whether the run gives one of the options, as its program's parse places them: a
/// model's reading, or the policy's option table. A word a raw scan finds may be another
/// option's value, so it leaves the answer unknown.
fn placed(policy: &Policy, run: &Run, spellings: &[String]) -> Truth {
    let Some(program) = &run.program else {
        return Truth::No;
    };
    let options = &program.leading.options;
    let leading = Truth::any(spellings.iter().map(|spelling| options.gives(spelling)));
    let own = match &program.options {
        // Readings that disagree leave the answer unknown.
        Reading::Known(readings) => {
            let mut answers = readings
                .iter()
                .map(|parsed| Truth::any(spellings.iter().map(|spelling| parsed.gives(spelling))));
            let first = answers.next().unwrap_or(Truth::Unknown);
            if answers.all(|answer| answer == first) {
                first
            } else {
                Truth::Unknown
            }
        }
        Reading::Unknown => Truth::Unknown,
        Reading::Raw => match program.args.get(program.leading.words..) {
            Some(args) => policy
                .arities()
                .option(&program.name, args, spellings)
                .unwrap_or_else(|| raw_absent(args)),
            None => Truth::Unknown,
        },
    };
    leading.or(own)
}

/// Returns whether options are absent from words no parse placed: only when none of them can be
/// an option, since a word may be another option's value or an alias nobody listed.
fn raw_absent(args: &[Arg]) -> Truth {
    if args.iter().any(Arg::may_be_option) {
        Truth::Unknown
    } else {
        Truth::No
    }
}

/// Returns the truth of a fact the run reports, or `None` when it reports none of that name.
fn fact(run: &Run, wanted: &str) -> Option<Truth> {
    run.facts
        .iter()
        .find(|(fact, _)| *fact == wanted)
        .map(|&(_, truth)| truth)
}

/// Returns a definite truth as a value, and `None` for an unknown one.
fn known(truth: Truth) -> Option<Value> {
    match truth {
        Truth::Yes => Some(Value::Bool(true)),
        Truth::No => Some(Value::Bool(false)),
        Truth::Unknown => None,
    }
}

fn strings(values: &[String]) -> Value {
    Value::List(Arc::new(
        values
            .iter()
            .map(|value| Value::String(Arc::new(value.clone())))
            .collect(),
    ))
}

/// Returns the line and column, counted from 1, of a character offset into the source.
fn position(source: &str, offset: u32) -> (usize, usize) {
    let offset = usize::try_from(offset).unwrap_or(usize::MAX);
    let before: String = source.chars().take(offset).collect();
    let line = before.matches('\n').count() + 1;
    let column = before.chars().rev().take_while(|&c| c != '\n').count() + 1;
    (line, column)
}
