//! The shell walk: from command text to the executions it can cause.

mod arithmetic;
mod builtins;
mod command;
pub(crate) mod misread;
mod parse;
mod state;
mod walk;
mod words;

use std::rc::Rc;

use crate::execution::{Effect, Stream};
use crate::fs::{Changes, Filesystem, FsView};
use crate::models::EffectSpec;
use crate::path::Place;
use crate::policy::Evaluator;
use crate::repo::Lookups;
use crate::request::{Context, Dialect};

pub(crate) use state::shell_reads;
use state::{Cwd, Function, State};
use walk::Walker;

/// Returns the working directory a harness reports, as the shell starts in it.
pub(crate) fn start_cwd(cwd: &Place, view: &FsView<'_>) -> Cwd {
    let physical = match cwd {
        Place::Exact(path) => view
            .resolve(path.as_str(), true)
            .map_or(Place::Unknown, Place::Exact),
        Place::Below(_) | Place::Unknown => Place::Unknown,
    };
    Cwd {
        logical: cwd.clone(),
        physical,
    }
}

/// The reserved words of bash and zsh, which an alias can replace while the shell parses.
const RESERVED_WORDS: &str = "\
    ! [[ ]] { } case coproc declare do done elif else end esac export fi float for foreach \
    function if in integer local nocorrect readonly repeat select then time typeset until while";

/// When a hook function can run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HookTime {
    /// Before or between commands.
    During,
    /// As the shell exits.
    Exit,
}

/// Returns when a hook function from the shell's start can run, or `None` when it is no hook
/// or one `zsh -c` never runs, as the prompt and history hooks are.
fn hook_time(name: &str, dialect: &Dialect) -> Option<HookTime> {
    if !walk::is_hook(name, dialect) {
        return None;
    }
    match name {
        "zshexit" | "TRAPEXIT" => Some(HookTime::Exit),
        "precmd" | "preexec" | "periodic" | "zshaddhistory" => None,
        _ => Some(HookTime::During),
    }
}

/// Walks a command line in one dialect, handing every execution to the evaluator.
///
/// The context gives the environment the shell starts with.
pub(crate) fn analyze(
    command: &str,
    dialect: &Dialect,
    cwd: &Place,
    context: &Context,
    fs: &dyn Filesystem,
    evaluator: &mut Evaluator<'_>,
    lookups: &Rc<Lookups>,
) {
    let mut walker = Walker::new(fs, context, evaluator, dialect.clone(), Rc::clone(lookups));
    let changes = Changes::default();
    let cwd = start_cwd(
        cwd,
        &FsView {
            fs,
            changes: &changes,
            work: &walker.work,
            trace: &walker.trace,
        },
    );
    let mut state = State::process(cwd, changes);
    // What the shell defined at its start, which a fresh shell the command starts lacks.
    for name in &context.functions {
        state.functions.insert(name.clone(), Function::Startup);
    }
    // A hook from the shell's start runs by itself: one that can run before or between
    // commands leaves nothing known, and one that runs as the shell exits leaves what came
    // before it.
    let hook = |time| {
        context
            .functions
            .iter()
            .any(|name| hook_time(name, dialect) == Some(time))
    };
    if hook(HookTime::During) {
        walker.stop(state, "a function the shell runs by itself");
        return;
    }
    let exit = hook(HookTime::Exit).then(|| state.clone());
    state.aliases.clone_from(&context.aliases);
    // An alias named like a reserved word changes how the shell parses a command that uses it.
    let words: Vec<&str> = command
        .split(|character: char| character.is_whitespace() || ";&|()<>".contains(character))
        .collect();
    state.parser_changed = context.aliases.iter().any(|alias| {
        RESERVED_WORDS.split_whitespace().any(|word| word == alias)
            && words.contains(&alias.as_str())
    });
    // What reaches the command's stdin is unknown: the harness or a later write may feed it.
    walker.run_code(command, dialect, state, &Stream::Unknown);
    if let Some(state) = exit {
        walker.stop(state, "a function the shell runs as it exits");
    }
    walker.settle();
}

/// Resolves the effect of a file tool on its path, from the working directory.
pub(crate) fn resolve_file_effect(
    spec: &EffectSpec,
    cwd: &Place,
    view: &FsView<'_>,
) -> Option<Effect> {
    command::resolve_effect(view, &start_cwd(cwd, view), spec)
}
