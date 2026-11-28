//! Delta debugging with the oracle in the loop: shrinks each finding's input while the same
//! disagreement persists.

use std::collections::HashMap;

use color_eyre::eyre;
use yeahnah_parser_fuzz::compare::Finding;

use crate::session::{Evaluation, Session};

/// A bound on the rounds, each one oracle batch, in case an input keeps shrinking slowly.
const MAX_ROUNDS: usize = 150;

/// How many candidates of one input a round tries at most, so that a long input at a fine
/// granularity does not crowd out the others.
const WINDOW: usize = 64;

/// One input being shrunk.
struct Target {
    finding: Finding,
    current: String,
    /// How many chunks the input is cut into; each candidate drops one of them.
    chunks: usize,
    /// The first chunk this round's candidates drop.
    offset: usize,
    done: bool,
}

/// Shrinks every input while it keeps its finding, all targets sharing each oracle batch.
///
/// Returns the evaluation of each shrunk input, in the order of `targets`.
pub fn minimize(
    session: &mut Session,
    targets: Vec<(String, Finding)>,
) -> eyre::Result<Vec<Evaluation>> {
    let mut targets: Vec<Target> = targets
        .into_iter()
        .map(|(input, finding)| Target {
            finding,
            current: input,
            chunks: 2,
            offset: 0,
            done: false,
        })
        .collect();
    for round in 0..MAX_ROUNDS {
        let candidates: Vec<Vec<String>> = targets.iter().map(candidates).collect();
        let mut batch: Vec<String> = candidates.iter().flatten().cloned().collect();
        batch.sort();
        batch.dedup();
        let evaluations: HashMap<String, Evaluation> = session
            .evaluate(batch)?
            .into_iter()
            .map(|evaluation| (evaluation.input.clone(), evaluation))
            .collect();
        for (target, candidates) in targets.iter_mut().zip(candidates) {
            if target.done {
                continue;
            }
            let smallest = candidates
                .into_iter()
                .filter(|candidate| {
                    evaluations
                        .get(candidate)
                        .is_some_and(|evaluation| evaluation.findings.contains(&target.finding))
                })
                .min_by_key(String::len);
            let length = target.current.chars().count();
            match smallest {
                Some(smaller) => {
                    target.current = smaller;
                    target.chunks = target.chunks.saturating_sub(1).max(2);
                    target.offset = 0;
                }
                // Try the next window of chunks at this granularity.
                None if target.offset + WINDOW < removals(target).len() => {
                    target.offset += WINDOW;
                }
                None if target.chunks >= length => target.done = true,
                None => {
                    target.chunks = (target.chunks * 2).min(length);
                    target.offset = 0;
                }
            }
        }
        let active = targets.iter().filter(|target| !target.done).count();
        eprintln!("minimize round {round}: {active} inputs still shrinking");
        if active == 0 {
            break;
        }
    }
    session.evaluate(targets.into_iter().map(|target| target.current).collect())
}

/// The input with each of its chunks removed in turn.
fn removals(target: &Target) -> Vec<String> {
    let chars: Vec<char> = target.current.chars().collect();
    let size = chars.len().div_ceil(target.chunks.max(1)).max(1);
    let mut removals = Vec::new();
    let mut start = 0;
    while start < chars.len() {
        let end = (start + size).min(chars.len());
        let removal: String = chars
            .iter()
            .take(start)
            .chain(chars.iter().skip(end))
            .collect();
        removals.push(removal);
        start = end;
    }
    removals
}

/// This round's window of removals.
fn candidates(target: &Target) -> Vec<String> {
    if target.done {
        return Vec::new();
    }
    removals(target)
        .into_iter()
        .skip(target.offset)
        .take(WINDOW)
        .filter(|candidate| !candidate.trim().is_empty())
        .collect()
}
