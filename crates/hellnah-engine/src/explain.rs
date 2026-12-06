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
    let outcome = decide_outcome(policy, None, request, fs);
    let verdict = &outcome.verdict;
    let mut text = format!("{}\n", verdict.decision.policy_name());
    for reason in &verdict.reasons {
        let _ = writeln!(text, "  {reason}");
    }
    // Each reading's executions, in order, then the readings with the same ones together.
    let mut readings: Vec<(Vec<&str>, String)> = Vec::new();
    for traced in &outcome.trace {
        let name = match &traced.reading {
            Some(Dialect::Bash) => "bash",
            Some(Dialect::Zsh) => "zsh",
            Some(Dialect::Sh) => "sh",
            Some(Dialect::Unmodeled(_)) => "another shell",
            None => "the file tool",
        };
        match readings.last_mut() {
            Some((names, block)) if names.last() == Some(&name) => execution(block, traced),
            _ => {
                let mut block = String::new();
                execution(&mut block, traced);
                readings.push((vec![name], block));
            }
        }
    }
    let mut merged: Vec<(Vec<&str>, String)> = Vec::new();
    for (names, block) in readings {
        match merged.iter_mut().find(|(_, other)| *other == block) {
            Some((others, _)) => others.extend(names),
            None => merged.push((names, block)),
        }
    }
    for (names, block) in merged {
        let _ = write!(text, "\n{}:\n{block}", names.join(" and "));
    }
    text
}

/// Writes one execution and the rules it reached.
fn execution(text: &mut String, traced: &Traced) {
    let run = match &traced.execution {
        Execution::Opaque { reason } => {
            let _ = writeln!(text, "  cannot be analyzed: {reason}");
            return;
        }
        Execution::Run(run) => run,
    };
    let _ = writeln!(text, "  {}", command(run));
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
        let _ = writeln!(
            text,
            "    {} {}",
            effect.kind.name(),
            place(&effect.target.name)
        );
    }
    for rule in &traced.rules {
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

/// Returns a run's command words, with the words the walk could not read marked.
fn command(run: &Run) -> String {
    let Some(program) = &run.program else {
        return "a file tool".to_owned();
    };
    let words = program.args.iter().map(|arg| match arg {
        Arg::Literal(text) => text.clone(),
        Arg::Unknown { prefix, .. } => format!("{prefix}<unknown>"),
        Arg::Below { root } => format!("{root}/<path>"),
        Arg::Pipe(_) => "<pipe>".to_owned(),
    });
    std::iter::once(program.name.clone())
        .chain(words)
        .collect::<Vec<_>>()
        .join(" ")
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
        Place::Exact(path) => path.to_string(),
        Place::Below(path) => format!("somewhere below {path}"),
        Place::Unknown => "an unknown path".to_owned(),
    }
}
