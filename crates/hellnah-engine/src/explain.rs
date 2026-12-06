//! Explaining a decision: what the engine read the call as, and how each rule applied to it.

use std::fmt::Write as _;

use crate::engine::decide_outcome;
use crate::execution::{Arg, Execution, Identity, Run};
use crate::fs::Filesystem;
use crate::path::Place;
use crate::policy::{Policy, Traced};
use crate::request::{Dialect, Request};
use crate::truth::Truth;

/// Decides a request as [`crate::decide`] does and explains it: the decision with its reasons,
/// then each reading's executions with their programs, facts, effects, and the rules they
/// reached. Readings that come out alike print once.
#[must_use]
pub fn explain(policy: &Policy, request: &Request, fs: &dyn Filesystem) -> String {
    let outcome = decide_outcome(policy, None, true, request, fs);
    let verdict = &outcome.verdict;
    let mut text = format!("{}\n", verdict.decision.policy_name());
    for reason in &verdict.reasons {
        let _ = writeln!(text, "  {reason}");
    }
    // Each reading's executions, in order, then the readings with the same ones together.
    let mut readings: Vec<(Option<&Dialect>, String)> = Vec::new();
    for step in outcome.trace.iter().flatten() {
        let reading = step.reading.as_ref();
        if readings.last().is_none_or(|(last, _)| *last != reading) {
            readings.push((reading, String::new()));
        }
        if let Some((_, block)) = readings.last_mut() {
            execution(block, step);
        }
    }
    let mut merged: Vec<(Vec<Option<&Dialect>>, String)> = Vec::new();
    for (reading, block) in readings {
        match merged.iter_mut().find(|(_, other)| *other == block) {
            Some((others, _)) => others.push(reading),
            None => merged.push((vec![reading], block)),
        }
    }
    for (readings, block) in merged {
        let names: Vec<&str> = readings.into_iter().map(name).collect();
        let _ = write!(text, "\n{}:\n{block}", names.join(" and "));
    }
    text
}

/// Returns the name of the shell a reading is in, or of the file tool.
const fn name(reading: Option<&Dialect>) -> &'static str {
    match reading {
        Some(Dialect::Bash) => "bash",
        Some(Dialect::Zsh) => "zsh",
        Some(Dialect::Sh) => "sh",
        Some(Dialect::Unmodeled(_)) => "another shell",
        None => "the file tool",
    }
}

/// Writes one execution and the rules it reached.
fn execution(text: &mut String, step: &Traced) {
    let run = match &step.execution {
        Execution::Opaque { reason } => {
            let _ = writeln!(text, "  cannot be analyzed: {reason}");
            return;
        }
        Execution::Run(run) => run,
    };
    let _ = writeln!(text, "  {}", command(run, step.reading.is_some()));
    if let Some(program) = &run.program {
        let identity = match &program.identity {
            Identity::Builtin => "a shell builtin".to_owned(),
            Identity::File(Place::Unknown) => "an unknown file".to_owned(),
            Identity::File(place) => self::place(place),
        };
        let _ = writeln!(text, "    runs {identity}");
    }
    if !run.facts.is_empty() {
        let facts: Vec<String> = run
            .facts
            .iter()
            .map(|&(fact, value)| format!("{} {}", fact_name(run, fact), truth(value)))
            .collect();
        let _ = writeln!(text, "    facts: {}", facts.join(", "));
    }
    for effect in &run.effects {
        let (name, object) = (&effect.target.name, &effect.target.object);
        let resolved = if name == object {
            String::new()
        } else {
            format!(", which leads to {}", place(object))
        };
        let _ = writeln!(text, "    {} {}{resolved}", effect.kind.name(), place(name));
    }
    for rule in &step.rules {
        let otherwise = rule
            .otherwise
            .map(|value| format!(", else {}", truth(value)))
            .unwrap_or_default();
        let _ = writeln!(
            text,
            "    {}: then {}{otherwise}",
            rule.rule,
            truth(rule.then)
        );
    }
}

/// Returns a run's command words as a shell would take them back, with the words the walk
/// could not read marked. A run without a program is the shell's own step, such as a
/// redirection, or a file tool's call.
fn command(run: &Run, in_shell: bool) -> String {
    let Some(program) = &run.program else {
        return if in_shell {
            "the shell itself"
        } else {
            "a file tool"
        }
        .to_owned();
    };
    let words = program.args.iter().map(|arg| match arg {
        Arg::Literal(text) => quoted(text),
        Arg::Unknown { prefix, .. } => format!("{}<unknown>", quoted(prefix)),
        Arg::Below { root } => format!("{}/<path>", quoted(root)),
        Arg::Pipe(_) => "<pipe>".to_owned(),
    });
    std::iter::once(quoted(&program.name))
        .chain(words)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Returns a word as the shell reads it back: in single quotes when it is empty or holds
/// anything but letters, digits and `-_./=:+,@%^`, with line breaks escaped.
fn quoted(word: &str) -> String {
    let plain = !word.is_empty()
        && word
            .chars()
            .all(|character| character.is_alphanumeric() || "-_./=:+,@%^".contains(character));
    if plain {
        return word.to_owned();
    }
    if word.contains(['\n', '\r']) {
        return format!("$'{}'", word.escape_default());
    }
    format!("'{}'", word.replace('\'', "'\\''"))
}

/// Returns a fact's name as a condition writes it, such as `git.force`.
fn fact_name(run: &Run, fact: &str) -> String {
    match &run.program {
        Some(program) if !matches!(fact, "dynamic_code" | "read_only") => {
            format!("{}.{fact}", program.name)
        }
        Some(_) | None => fact.to_owned(),
    }
}

const fn truth(value: Truth) -> &'static str {
    match value {
        Truth::Yes => "yes",
        Truth::No => "no",
        Truth::Unknown => "unknown",
    }
}

fn place(place: &Place) -> String {
    match place {
        Place::Exact(path) => quoted(path.as_str()),
        Place::Below(path) => format!("somewhere below {}", quoted(path.as_str())),
        Place::Unknown => "an unknown path".to_owned(),
    }
}
