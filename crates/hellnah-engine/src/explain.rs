//! Explaining a decision: what the engine read the call as, and how each rule applied to it.

use std::fmt::Write as _;

use crate::engine::decide_outcome;
use crate::execution::{Execution, Identity, Run};
use crate::fs::Filesystem;
use crate::path::Place;
use crate::policy::{Locations, Policy, Traced};
use crate::request::{Dialect, Request};
use crate::truth::Truth;

/// Decides a request as [`crate::decide`] does and explains it: the decision with its reasons,
/// then each reading's executions with their programs, facts, effects, and the rules they
/// reached. Readings that come out alike print once.
#[must_use]
pub fn explain(policy: &Policy, request: &Request, fs: &dyn Filesystem) -> String {
    let deadline = std::time::Instant::now() + crate::CHECK_BUDGET;
    let locations = Locations::new(policy, &request.context, fs);
    let outcome = decide_outcome(policy, &locations, None, true, request, fs, deadline);
    let verdict = &outcome.verdict;
    let mut text = format!("{}\n", verdict.decision.name());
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
        text.push('\n');
        let _ = writeln!(text, "{}:", names.join(" and "));
        text.push_str(&block);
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
            Identity::File(place) => place.described(),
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
            format!(", which leads to {}", object.described())
        };
        let _ = writeln!(
            text,
            "    {} {}{resolved}",
            effect.kind.name(),
            name.described()
        );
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

/// Returns a run's command line. A run without a program is the shell's own step, such as a
/// redirection, or a file tool's call.
fn command(run: &Run, in_shell: bool) -> String {
    match &run.program {
        Some(program) => program.command_line(),
        None if in_shell => "the shell itself".to_owned(),
        None => "a file tool".to_owned(),
    }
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
