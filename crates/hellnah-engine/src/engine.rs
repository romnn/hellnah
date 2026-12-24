//! Deciding one request: every reading of a shell command, or one file operation.

use std::time::Instant;

use crate::condition::Origin;
use crate::decision::Verdict;
use crate::execution::{Arg, EffectKind, Execution, Operation, Recursion, Run};
use crate::fs::{Changes, Filesystem, FsView};
use crate::models::EffectSpec;
use crate::path::{AbsPath, Place};
use crate::policy::{Evaluator, Locations, Outcome, Policy, combine};
use crate::request::{Action, Dialect, FileAccess, Request};
use crate::shell;

/// Decides a request under a policy, reading paths from `fs`, with
/// [`CHECK_BUDGET`](crate::CHECK_BUDGET) for the checks the policy runs for it.
#[must_use]
pub fn decide(policy: &Policy, request: &Request, fs: &dyn Filesystem) -> Verdict {
    decide_by(policy, request, fs, Instant::now() + crate::CHECK_BUDGET)
}

/// Decides a request as [`decide`] does, with every check the policy runs for it answered by
/// `deadline`, which the requests of one call share so that their checks fit the hook's time.
#[must_use]
pub fn decide_by(
    policy: &Policy,
    request: &Request,
    fs: &dyn Filesystem,
    deadline: Instant,
) -> Verdict {
    let locations = Locations::new(policy, &request.context, fs);
    decide_outcome(policy, &locations, None, false, request, fs, deadline).verdict
}

/// Decides a request, under the policy's rule `only` when given, and reports how far it reached
/// each rule, with every execution when `traced`.
pub(crate) fn decide_outcome(
    policy: &Policy,
    locations: &Locations,
    only: Option<usize>,
    traced: bool,
    request: &Request,
    fs: &dyn Filesystem,
    deadline: Instant,
) -> Outcome {
    let cwd = AbsPath::parse(&request.context.cwd).map_or(Place::Unknown, Place::Exact);
    let changes = Changes::default();
    let lookups = &crate::repo::Lookups::default();
    let view = FsView {
        fs,
        changes: &changes,
        lookups,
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
                let origin = Origin {
                    request,
                    shell: Some(dialect),
                    deadline,
                };
                let mut evaluator = evaluator(policy, locations, &origin, only, traced);
                evaluator.observe_call();
                if let Dialect::Unmodeled(name) = dialect {
                    let reason =
                        format!("the command runs in {name}, which the engine does not model");
                    evaluator.observe(&Execution::Opaque { reason }, view, &cwd);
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
        Action::Tool { tool, files, .. } => {
            // A content search or listing walks the tree without following symlinks inside it,
            // and a delete removes a final symlink itself, as `rm` does.
            let effects = files
                .iter()
                .filter_map(|file| {
                    let (kind, recursion, follow) = match file.access {
                        FileAccess::Read => (EffectKind::Read, Recursion::No, true),
                        FileAccess::Write => (EffectKind::Write, Recursion::No, true),
                        FileAccess::Delete => (EffectKind::Delete, Recursion::No, false),
                        FileAccess::Search => (EffectKind::Read, Recursion::Physical, true),
                        FileAccess::List => (EffectKind::List, Recursion::Physical, true),
                    };
                    let spec = EffectSpec {
                        kind,
                        path: Arg::Literal(file.path.clone()),
                        recursion,
                        follow,
                        inside: false,
                        operation: Operation::Any,
                    };
                    shell::resolve_file_effect(&spec, &cwd, &view)
                })
                .collect();
            let run = Run {
                program: None,
                tool: Some(tool.clone()),
                facts: Vec::new(),
                lists: Vec::new(),
                effects,
                transparent: false,
                repository: None,
                gh: None,
                published: Vec::new(),
            };
            let origin = Origin {
                request,
                shell: None,
                deadline,
            };
            let mut evaluator = evaluator(policy, locations, &origin, only, traced);
            evaluator.observe(&Execution::Run(Box::new(run)), view, &cwd);
            evaluator.finish()
        }
    }
}

/// Returns an evaluator for one reading of a call, which keeps every execution when `traced`.
fn evaluator<'a>(
    policy: &'a Policy,
    locations: &'a Locations,
    origin: &'a Origin<'a>,
    only: Option<usize>,
    traced: bool,
) -> Evaluator<'a> {
    let evaluator = Evaluator::new(policy, locations, origin, only);
    if traced {
        evaluator.traced()
    } else {
        evaluator
    }
}
