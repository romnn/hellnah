//! Whether the engine's predictions cover an event a replay observed.
//!
//! Coverage is membership: some prediction must admit the event, no prediction has to occur,
//! and one prediction may cover many events.

use super::observe::{Event, Node, Snapshot};
use crate::execution::{Arg, Effect, EffectKind, Execution, Identity, Recursion, Run};
use crate::path::{AbsPath, Place};

/// How the predictions account for one event.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Verdict {
    /// An analyzed execution admits it.
    Predicted,
    /// Only code the engine could not analyze admits it, for these reasons.
    Opaque(Vec<String>),
    /// Nothing admits it: the engine ruled it out.
    Unpredicted,
}

/// Judges one event against every prediction, reading symlinks from the snapshot before the
/// run.
pub(super) fn judge(event: &Event, predictions: &[Execution], before: &Snapshot) -> Verdict {
    let runs = predictions
        .iter()
        .filter_map(|prediction| match prediction {
            Execution::Run(run) => Some(run),
            Execution::Opaque { .. } => None,
        });
    let predicted = runs.clone().any(|run| match event {
        Event::Exec { path, argv } => runs_program(run, path, argv),
        Event::Write(path) => changes(run, EffectKind::Write, path, before),
        Event::Delete(path) => changes(run, EffectKind::Delete, path, before),
    });
    if predicted {
        return Verdict::Predicted;
    }
    let reasons: Vec<String> = predictions
        .iter()
        .filter_map(|prediction| match prediction {
            Execution::Opaque { reason } => Some(reason.clone()),
            Execution::Run(_) => None,
        })
        .collect();
    if reasons.is_empty() {
        Verdict::Unpredicted
    } else {
        Verdict::Opaque(reasons)
    }
}

/// Returns whether a run admits executing the file at `path` with `argv`.
fn runs_program(run: &Run, path: &str, argv: &[String]) -> bool {
    let Some(program) = &run.program else {
        return false;
    };
    let Some((first, words)) = argv.split_first() else {
        return false;
    };
    // A builtin runs in the shell, so it never executes a file.
    let identity = match &program.identity {
        Identity::Builtin => false,
        Identity::File(Place::Exact(file)) => file.as_str() == path,
        Identity::File(Place::Below(root)) => {
            AbsPath::parse(path).is_some_and(|file| file.is_at_or_below(root))
        }
        Identity::File(Place::Unknown) => true,
    };
    identity
        && first.rsplit('/').next() == Some(program.name.as_str())
        && fits(&program.args, words)
}

/// Returns whether predicted arguments admit exactly these words.
fn fits(args: &[Arg], words: &[String]) -> bool {
    let Some((arg, rest)) = args.split_first() else {
        return words.is_empty();
    };
    if let Arg::Unknown {
        prefix,
        one_word: false,
    } = arg
    {
        // Zero words, or one or more starting with the prefix.
        return (prefix.is_empty() && fits(rest, words))
            || words
                .first()
                .is_some_and(|word| word.starts_with(prefix.as_str()))
                && (1..=words.len())
                    .any(|taken| fits(rest, words.get(taken..).unwrap_or_default()));
    }
    let Some((word, after)) = words.split_first() else {
        return false;
    };
    let admitted = match arg {
        Arg::Literal(text) => text == word,
        Arg::Unknown { prefix, .. } => word.starts_with(prefix.as_str()),
        Arg::Below { root } => AbsPath::parse(word)
            .zip(AbsPath::parse(root))
            .is_some_and(|(path, root)| path.is_at_or_below(&root)),
        Arg::Pipe(_) => word.starts_with("/dev/fd/") || word.starts_with("/proc/self/fd/"),
    };
    admitted && fits(rest, after)
}

/// Returns whether a run admits a change of `kind` to the entry at `path`.
fn changes(run: &Run, kind: EffectKind, path: &AbsPath, before: &Snapshot) -> bool {
    run.effects.iter().any(|effect| {
        (effect.kind == kind || effect.kind == EffectKind::Unknown) && reaches(effect, path, before)
    })
}

/// Returns whether an effect reaches the entry at `path`: the object its target resolves to,
/// and the trees below it that its recursion walks.
fn reaches(effect: &Effect, path: &AbsPath, before: &Snapshot) -> bool {
    let (start, exact) = match &effect.target.object {
        Place::Exact(start) => (start, true),
        Place::Below(root) => (root, false),
        Place::Unknown => return true,
    };
    match effect.recursion {
        Recursion::No if exact => path == start,
        Recursion::No | Recursion::Physical => path.is_at_or_below(start),
        Recursion::Following | Recursion::Unknown => linked_trees(start, before)
            .iter()
            .any(|tree| path.is_at_or_below(tree)),
    }
}

/// Returns the trees a walk from `start` reaches through the symlinks in the snapshot, which
/// holds every path physically.
fn linked_trees(start: &AbsPath, before: &Snapshot) -> Vec<AbsPath> {
    let mut trees = vec![start.clone()];
    let mut walked = 0;
    while let Some(tree) = trees.get(walked).cloned() {
        for (link, node) in before {
            if let Node::Link(target) = node
                && link.is_at_or_below(&tree)
            {
                let reached = link.parent().join_lexically(target);
                if !trees.iter().any(|known| reached.is_at_or_below(known)) {
                    trees.push(reached);
                }
            }
        }
        walked += 1;
    }
    trees
}

#[cfg(test)]
mod tests {
    use super::{Verdict, judge};
    use crate::execution::{
        Arg, Effect, EffectKind, Execution, Identity, Operation, Program, Recursion, Run,
        Subcommand, Target,
    };
    use crate::models::options::Reading;
    use crate::path::Place;
    use crate::replay::observe::{Event, Node, Snapshot, absolute};

    /// The engine's prediction for `rm -r /w/dir`, with the given recursion.
    fn remove_tree(recursion: Recursion) -> Execution {
        let dir = Place::Exact(absolute("/w/dir"));
        Execution::Run(Run {
            program: Some(Program {
                name: "rm".to_owned(),
                subcommand: Subcommand::Known(Vec::new()),
                args: vec![
                    Arg::Literal("-r".to_owned()),
                    Arg::Unknown {
                        prefix: "/w/".to_owned(),
                        one_word: true,
                    },
                ],
                options: Reading::Raw,
                identity: Identity::File(Place::Exact(absolute("/usr/bin/rm"))),
            }),
            facts: Vec::new(),
            effects: vec![Effect {
                kind: EffectKind::Delete,
                target: Target {
                    name: dir.clone(),
                    object: dir,
                },
                recursion,
                operation: Operation::Any,
            }],
            transparent: false,
        })
    }

    fn verdict(event: &Event, predictions: &[Execution]) -> Verdict {
        judge(event, predictions, &Snapshot::new())
    }

    /// The exact argv and the tree below the target are covered.
    #[test]
    fn covers_what_was_predicted() {
        let predictions = [remove_tree(Recursion::Physical)];
        for event in [
            Event::exec("/usr/bin/rm", &["rm", "-r", "/w/dir"]),
            Event::delete("/w/dir"),
            Event::delete("/w/dir/sub/file"),
        ] {
            assert_eq!(
                verdict(&event, &predictions),
                Verdict::Predicted,
                "{event:?}"
            );
        }
    }

    /// A wrong argument, a wrong file and a wrong target are each ruled out.
    #[test]
    fn rejects_what_was_not_predicted() {
        let predictions = [remove_tree(Recursion::Physical)];
        for event in [
            Event::exec("/usr/bin/rm", &["rm", "-rf", "/w/dir"]),
            Event::exec("/usr/bin/rm", &["rm", "-r", "/etc"]),
            Event::exec("/usr/bin/rm", &["rm", "-r", "/w/dir", "/w/more"]),
            Event::exec("/tmp/rm", &["rm", "-r", "/w/dir"]),
            Event::delete("/w/dirt"),
            Event::delete("/w"),
            Event::write("/w/dir/file"),
        ] {
            assert_eq!(
                verdict(&event, &predictions),
                Verdict::Unpredicted,
                "{event:?}"
            );
        }
    }

    /// An event only opaque code admits is reported with the engine's reason.
    #[test]
    fn opacity_explains_the_rest() {
        let opaque = Execution::Opaque {
            reason: "an expansion".to_owned(),
        };
        assert_eq!(
            verdict(
                &Event::delete("/etc/hosts"),
                &[remove_tree(Recursion::Physical), opaque]
            ),
            Verdict::Opaque(vec!["an expansion".to_owned()])
        );
    }

    /// A walk that follows symlinks reaches the trees they lead to, and no others.
    #[test]
    fn following_reaches_through_links() {
        let predictions = [remove_tree(Recursion::Following)];
        let before = Snapshot::from([
            (
                absolute("/w/dir/up"),
                Node::Link("../../outside".to_owned()),
            ),
            (absolute("/outside/next"), Node::Link("/far".to_owned())),
        ]);
        assert_eq!(
            judge(&Event::delete("/far/file"), &predictions, &before),
            Verdict::Predicted
        );
        assert_eq!(
            judge(&Event::delete("/other"), &predictions, &before),
            Verdict::Unpredicted
        );
    }
}
