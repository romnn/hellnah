//! A rule's condition, its `when`: one CEL expression, checked when the policy loads against the
//! names the rule's subject provides, and evaluated to yes, no or unknown for one execution or
//! access (#106).
//!
//! A value hellnah cannot work out is left unbound, and a predicate it cannot settle fails, so
//! either is a CEL error, which `&&` and `||` absorb as the specification says and the result
//! reads as unknown. The checks make sure that no other name can be unbound.

mod check;
mod names;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use cel::extractors::{Arguments, This};
use cel::{Context, ExecutionError, Program, Value};

use check::{Argument, Walk};
use names::{Name, Predicate};

use crate::execution::{Effect, Run};
use crate::fs::FsView;
use crate::models;
use crate::policy::{Locations, Named, Policy};
use crate::truth::Truth;

/// What a rule is about, which decides the names its condition may read.
pub(crate) enum Subject {
    /// These programs, each with the subcommand words it names.
    Commands(Vec<Named>),
    /// Every execution: `command = "*"`.
    Every,
    /// One path an execution or a file tool acts on.
    Access,
}

/// A predicate call, whose arguments are fixed when the policy loads.
pub(crate) struct Call {
    predicate: Predicate,
    arguments: Vec<Argument>,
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
pub(crate) struct Condition {
    program: Program,
    /// The names it reads, by spelling.
    names: BTreeMap<String, Name>,
    calls: Vec<Call>,
    /// The `[let]` lists it reads.
    lets: BTreeMap<String, Vec<String>>,
    /// The patterns of `matches`, compiled once.
    patterns: Arc<BTreeMap<String, regex::Regex>>,
}

/// What a condition is evaluated against.
pub(crate) enum View<'a> {
    /// One execution, of the command the rule names, or of any program for `"*"`.
    Run {
        run: &'a Run,
        named: Option<&'a Named>,
        policy: &'a Policy,
    },
    /// One path an execution acts on.
    Access {
        effect: &'a Effect,
        locations: &'a Locations,
        fs: &'a FsView<'a>,
    },
}

/// The error a predicate gives for an answer hellnah cannot work out.
const UNKNOWN: &str = "hellnah cannot tell";

impl Condition {
    /// Parses and checks a condition for a subject, with the policy's `[let]` lists.
    pub(crate) fn compile(
        source: &str,
        subject: &Subject,
        lets: &BTreeMap<String, Vec<String>>,
    ) -> Result<Self, ConditionError> {
        if let Some(name) = lets.keys().find(|name| names::is_built_in(name)) {
            return Err(ConditionError {
                line: 1,
                column: 1,
                message: format!("`{name}` is a built-in name; give the `[let]` list another"),
            });
        }
        let program = Program::compile(source).map_err(|errors| {
            let first = errors.errors.first();
            let (line, column) = first.map_or((1, 1), |error| {
                (
                    usize::try_from(error.pos.0).unwrap_or(1).max(1),
                    usize::try_from(error.pos.1).unwrap_or(0) + 1,
                )
            });
            ConditionError {
                line,
                column,
                message: first.map_or_else(|| errors.to_string(), |error| error.msg.clone()),
            }
        })?;
        let mut walk = Walk::new(subject, lets);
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
        Ok(Self {
            program,
            names: found.names,
            calls: found.calls,
            lets: found.lets,
            patterns: Arc::new(found.patterns),
        })
    }

    /// Evaluates the condition, or reports how evaluating it failed, which only a defect of
    /// hellnah can cause.
    pub(crate) fn evaluate(&self, view: &View<'_>) -> Result<Truth, String> {
        let mut context = Context::default();
        for (name, values) in &self.lets {
            context.add_variable_from_value(name.clone(), strings(values));
        }
        for (spelling, name) in &self.names {
            if let Some(value) = value(*name, view) {
                context.add_variable_from_value(spelling.clone(), value);
            }
        }
        let mut answers: HashMap<(Predicate, Vec<String>), Truth> = HashMap::new();
        for call in &self.calls {
            for argument in &call.arguments {
                // A built-in location a predicate names stands for itself.
                if let Argument::Location(name) = argument {
                    context.add_variable_from_value(
                        name.clone(),
                        Value::String(Arc::new(name.clone())),
                    );
                }
            }
            answers.insert(
                (call.predicate, self.spelled(&call.arguments)),
                answer(call, view),
            );
        }
        let answers = Arc::new(answers);
        for predicate in [Predicate::Flag, Predicate::Inside] {
            let answers = Arc::clone(&answers);
            let function = move |Arguments(arguments): Arguments| -> Result<Value, ExecutionError> {
                match answers.get(&(predicate, flatten(&arguments))) {
                    Some(Truth::Yes) => Ok(Value::Bool(true)),
                    Some(Truth::No) => Ok(Value::Bool(false)),
                    Some(Truth::Unknown) | None => {
                        Err(ExecutionError::function_error(predicate.name(), UNKNOWN))
                    }
                }
            };
            context
                .add_function(predicate.name(), function)
                .map_err(|err| err.to_string())?;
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
        context
            .add_function("matches", matches)
            .map_err(|err| err.to_string())?;
        match self.program.execute(&context) {
            Ok(Value::Bool(true)) => Ok(Truth::Yes),
            Ok(Value::Bool(false)) => Ok(Truth::No),
            Ok(other) => Err(format!("the condition gave {other:?}")),
            // CEL names the first part of a dotted name it finds unbound.
            Err(ExecutionError::UndeclaredReference(name))
                if self
                    .names
                    .keys()
                    .any(|spelling| spelling.split('.').next() == Some(name.as_str())) =>
            {
                Ok(Truth::Unknown)
            }
            Err(ExecutionError::FunctionError { message, .. }) if message == UNKNOWN => {
                Ok(Truth::Unknown)
            }
            Err(err) => Err(err.to_string()),
        }
    }

    /// Returns the strings a predicate's arguments stand for, as the predicate receives them.
    fn spelled(&self, arguments: &[Argument]) -> Vec<String> {
        arguments
            .iter()
            .flat_map(|argument| match argument {
                Argument::Text(text) | Argument::Location(text) => vec![text.clone()],
                Argument::Let(name) => self.lets.get(name).cloned().unwrap_or_default(),
            })
            .collect()
    }
}

/// Returns a name's value for the view, or `None` when hellnah cannot work it out.
fn value(name: Name, view: &View<'_>) -> Option<Value> {
    let View::Run { run, named, policy } = view else {
        return None;
    };
    match name {
        // A run whose model reports no dynamic code runs none.
        Name::DynamicCode => match fact(run, models::DYNAMIC_CODE) {
            Some(truth) => known(truth),
            None => Some(Value::Bool(false)),
        },
        Name::Fact(wanted) => match fact(run, wanted) {
            Some(truth) => known(truth),
            // A fact of a subcommand the walk could not establish is unknown.
            None => named
                .is_some_and(|named| crate::policy::names_run(policy, named, run) == Truth::Yes)
                .then_some(Value::Bool(false)),
        },
        Name::Args => {
            let program = run.program.as_ref()?;
            let skip = named.map_or(&[][..], |named| named.subcommand.as_slice());
            let mut words = Vec::new();
            for (index, arg) in program.args.iter().enumerate() {
                let text = arg.literal()?;
                match skip.get(index) {
                    Some(expected) if expected == text => {}
                    Some(_) => return None,
                    None => words.push(text.to_owned()),
                }
            }
            (words.len() + skip.len() == program.args.len()).then(|| strings(&words))
        }
    }
}

/// Returns a predicate call's answer for the view.
fn answer(call: &Call, view: &View<'_>) -> Truth {
    match (call.predicate, view) {
        (Predicate::Flag, View::Run { run, named, policy }) => {
            let every = Named {
                program: "*".to_owned(),
                subcommand: Vec::new(),
            };
            let spellings: Vec<String> = call
                .arguments
                .iter()
                .filter_map(|argument| match argument {
                    Argument::Text(text) => Some(vec![text.clone()]),
                    Argument::Let(_) | Argument::Location(_) => None,
                })
                .flatten()
                .collect();
            crate::policy::gives(policy, named.unwrap_or(&every), run, &spellings)
        }
        (
            Predicate::Inside,
            View::Access {
                effect,
                locations,
                fs,
            },
        ) => {
            let names: Vec<String> = call
                .arguments
                .iter()
                .map(|argument| match argument {
                    Argument::Text(name) | Argument::Let(name) | Argument::Location(name) => {
                        name.clone()
                    }
                })
                .collect();
            locations.union(&names).inside(effect, fs)
        }
        (Predicate::Flag, View::Access { .. }) | (Predicate::Inside, View::Run { .. }) => {
            Truth::Unknown
        }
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

/// Returns the strings among values, and those in lists of them, in order.
fn flatten(values: &[Value]) -> Vec<String> {
    values
        .iter()
        .flat_map(|value| match value {
            Value::String(text) => vec![text.to_string()],
            Value::List(items) => flatten(items),
            _ => Vec::new(),
        })
        .collect()
}

/// Returns the line and column, counted from 1, of a character offset into the source.
fn position(source: &str, offset: u32) -> (usize, usize) {
    let offset = usize::try_from(offset).unwrap_or(usize::MAX);
    let before: String = source.chars().take(offset).collect();
    let line = before.matches('\n').count() + 1;
    let column = before.chars().rev().take_while(|&c| c != '\n').count() + 1;
    (line, column)
}
