//! Deciding one request: every reading of a shell command, or one file operation.

use std::cell::Cell;

use crate::decision::Verdict;
use crate::execution::{Arg, EffectKind, Execution, Operation, Recursion, Run, Workdir};
use crate::fs::{Changes, Filesystem, FsView};
use crate::models::EffectSpec;
use crate::path::{AbsPath, Place};
use crate::policy::{Evaluator, Locations, Outcome, Policy, combine};
use crate::request::{Action, Dialect, FileAccess, Request};
use crate::shell;

/// Decides a request under a policy, reading paths from `fs`.
#[must_use]
pub fn decide(policy: &Policy, request: &Request, fs: &dyn Filesystem) -> Verdict {
    decide_outcome(policy, None, false, request, fs).verdict
}

/// Decides a request, under the policy's rule `only` when given, and reports how far it reached
/// each rule, with every execution when `traced`.
pub(crate) fn decide_outcome(
    policy: &Policy,
    only: Option<usize>,
    traced: bool,
    request: &Request,
    fs: &dyn Filesystem,
) -> Outcome {
    let locations = Locations::new(policy, &request.context, fs);
    let new_evaluator = || {
        let evaluator = Evaluator::new(policy, &locations, only);
        if traced {
            evaluator.traced()
        } else {
            evaluator
        }
    };
    // A reported directory that names `.` or `..` resolves through the links before them, which
    // a plain parse would drop.
    let dotted = request
        .context
        .cwd
        .split('/')
        .any(|component| component == "." || component == "..");
    let cwd = AbsPath::parse(&request.context.cwd)
        .filter(|_| !dotted)
        .map_or(Place::Unknown, Place::Exact);
    let changes = Changes::default();
    let work = Cell::new(0);
    let trace = crate::fs::Trace::default();
    let lookups = &trace.lookups;
    let view = FsView {
        fs,
        changes: &changes,
        work: &work,
        trace: &trace,
    };
    match &request.action {
        Action::Shell { command, shells } => {
            let mut dialects = shells.clone();
            dialects.sort();
            dialects.dedup();
            if dialects.is_empty() {
                dialects.push(Dialect::Unmodeled("an unnamed shell".to_owned()));
            }
            let mut outcomes = Vec::new();
            for dialect in &dialects {
                let mut evaluator = new_evaluator();
                if let Dialect::Unmodeled(name) = dialect {
                    let reason =
                        format!("the command runs in {name}, which the engine does not model");
                    evaluator.observe(&Execution::Opaque { reason }, view);
                } else {
                    let context = &request.context;
                    shell::analyze(command, dialect, &cwd, context, fs, &mut evaluator, lookups);
                }
                let mut outcome = evaluator.finish();
                for step in outcome.trace.iter_mut().flatten() {
                    step.reading = Some(dialect.clone());
                }
                outcomes.push(outcome);
            }
            combine(outcomes)
        }
        Action::File { access, path } => {
            // A content search or listing walks the tree without following symlinks inside it,
            // and a delete removes a final symlink itself, as `rm` does.
            let (kind, recursion, follow) = match access {
                FileAccess::Read => (EffectKind::Read, Recursion::No, true),
                FileAccess::Write => (EffectKind::Write, Recursion::No, true),
                FileAccess::Delete => (EffectKind::Delete, Recursion::No, false),
                FileAccess::Search => (EffectKind::Read, Recursion::Physical, true),
                FileAccess::List => (EffectKind::List, Recursion::Physical, true),
            };
            let spec = EffectSpec {
                kind,
                path: Arg::Literal(path.clone()),
                recursion,
                follow,
                operation: Operation::Any,
            };
            let run = Run {
                program: None,
                facts: Vec::new(),
                effects: shell::resolve_file_effect(&spec, &cwd, &view)
                    .into_iter()
                    .collect(),
                transparent: false,
                directory: Workdir::Unknown,
                repository: None,
            };
            let mut evaluator = new_evaluator();
            evaluator.observe(&Execution::Run(Box::new(run)), view);
            evaluator.finish()
        }
    }
}
