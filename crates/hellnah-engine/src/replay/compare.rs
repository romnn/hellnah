//! Whether the engine's predictions cover an event a replay observed.
//!
//! Coverage is membership: some prediction must admit the event, no prediction has to occur,
//! and one prediction may cover many events.
//! The comparator reads only the prediction forms the replayed cases need, and reports any
//! other form it would have to read as unsupported rather than guess.

use super::observe::Event;
use crate::execution::{Effect, EffectKind, Execution, Identity, Recursion, Run};
use crate::path::{AbsPath, Place};

/// How the predictions account for one event, from the strongest answer to the weakest.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Verdict {
    /// A prediction names it precisely: an exec by its file and literal argv, a change by its
    /// kind and an exact target.
    Exact,
    /// Only a prediction that leaves its kind, target, recursion or file unknown admits it.
    Loose,
    /// A prediction may admit it in a form the comparator does not read.
    Unsupported(String),
    /// Only code the engine could not analyze admits it, for these reasons.
    Opaque(Vec<String>),
    /// Nothing admits it: the engine ruled it out.
    Unpredicted,
}

/// Judges one event against every prediction.
pub(super) fn judge(event: &Event, predictions: &[Execution]) -> Verdict {
    let fits = predictions.iter().map(|prediction| match prediction {
        Execution::Run(run) => match event {
            Event::Exec { path, argv } => runs_program(run, path, argv),
            Event::Write(path) => changes(run, EffectKind::Write, path),
            Event::Delete(path) => changes(run, EffectKind::Delete, path),
        },
        Execution::Opaque { .. } => Verdict::Unpredicted,
    });
    let verdict = strongest(fits);
    let reasons: Vec<String> = predictions
        .iter()
        .filter_map(|prediction| match prediction {
            Execution::Opaque { reason } => Some(reason.clone()),
            Execution::Run(_) => None,
        })
        .collect();
    if verdict == Verdict::Unpredicted && !reasons.is_empty() {
        Verdict::Opaque(reasons)
    } else {
        verdict
    }
}

/// Returns the strongest of several answers.
fn strongest(verdicts: impl Iterator<Item = Verdict>) -> Verdict {
    let rank = |verdict: &Verdict| match verdict {
        Verdict::Exact => 3,
        Verdict::Loose => 2,
        Verdict::Unsupported(_) => 1,
        Verdict::Opaque(_) | Verdict::Unpredicted => 0,
    };
    verdicts.max_by_key(rank).unwrap_or(Verdict::Unpredicted)
}

/// Returns how a run admits executing the file at `path` with `argv`.
fn runs_program(run: &Run, path: &str, argv: &[String]) -> Verdict {
    let Some(program) = &run.program else {
        return Verdict::Unpredicted;
    };
    if argv.first().and_then(|first| first.rsplit('/').next()) != Some(program.name.as_str()) {
        return Verdict::Unpredicted;
    }
    let exact = match &program.identity {
        Identity::File(Place::Exact(file)) if file.as_str() == path => true,
        Identity::File(Place::Below(root))
            if AbsPath::parse(path).is_some_and(|file| file.is_at_or_below(root)) =>
        {
            false
        }
        Identity::File(Place::Unknown) => false,
        // A builtin runs in the shell, so it never executes a file.
        Identity::Builtin | Identity::File(Place::Exact(_) | Place::Below(_)) => {
            return Verdict::Unpredicted;
        }
    };
    let mut words = Vec::new();
    for arg in &program.args {
        let Some(word) = arg.literal() else {
            return Verdict::Unsupported(format!("{} has the argument {arg:?}", program.name));
        };
        words.push(word);
    }
    if argv
        .get(1..)
        .is_none_or(|actual| actual != words.as_slice())
    {
        Verdict::Unpredicted
    } else if exact {
        Verdict::Exact
    } else {
        Verdict::Loose
    }
}

/// Returns how a run admits a change of `kind` to the entry at `path`.
fn changes(run: &Run, kind: EffectKind, path: &AbsPath) -> Verdict {
    strongest(run.effects.iter().map(|effect| change(effect, kind, path)))
}

/// Returns how an effect admits a change of `kind` to the entry at `path`: on the object its
/// target resolves to, or below it when it recurses.
///
/// A recursion that follows symlinks reaches only the tree below the object here, so a change
/// it made through a link counts as unpredicted.
fn change(effect: &Effect, kind: EffectKind, path: &AbsPath) -> Verdict {
    if effect.kind != kind && effect.kind != EffectKind::Unknown {
        return Verdict::Unpredicted;
    }
    let (reached, exact) = match &effect.target.object {
        Place::Exact(start) if effect.recursion == Recursion::No => (path == start, true),
        Place::Exact(start) => (path.is_at_or_below(start), true),
        Place::Below(root) => (path.is_at_or_below(root), false),
        Place::Unknown => (true, false),
    };
    if !reached {
        Verdict::Unpredicted
    } else if exact && effect.kind == kind && effect.recursion != Recursion::Unknown {
        Verdict::Exact
    } else {
        Verdict::Loose
    }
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
    use crate::replay::observe::{Event, absolute};

    /// A prediction of `rm` with these arguments and one effect.
    fn remove(args: Vec<Arg>, kind: EffectKind, object: Place, recursion: Recursion) -> Execution {
        Execution::Run(Run {
            program: Some(Program {
                name: "rm".to_owned(),
                subcommand: Subcommand::Known(Vec::new()),
                args,
                options: Reading::Raw,
                identity: Identity::File(Place::Exact(absolute("/usr/bin/rm"))),
            }),
            facts: Vec::new(),
            effects: vec![Effect {
                kind,
                target: Target {
                    name: object.clone(),
                    object,
                },
                recursion,
                operation: Operation::Any,
            }],
            transparent: false,
        })
    }

    /// The engine's prediction for `rm -r /w/dir`.
    fn remove_tree() -> Execution {
        let args = ["-r", "/w/dir"].map(|word| Arg::Literal(word.to_owned()));
        let dir = Place::Exact(absolute("/w/dir"));
        remove(args.to_vec(), EffectKind::Delete, dir, Recursion::Physical)
    }

    /// The exact argv and the tree below the target are covered precisely.
    #[test]
    fn covers_what_was_predicted() {
        let predictions = [remove_tree()];
        for event in [
            Event::exec("/usr/bin/rm", &["rm", "-r", "/w/dir"]),
            Event::delete("/w/dir"),
            Event::delete("/w/dir/sub/file"),
        ] {
            assert_eq!(judge(&event, &predictions), Verdict::Exact, "{event:?}");
        }
    }

    /// A wrong argument, a wrong file and a wrong target are each ruled out.
    #[test]
    fn rejects_what_was_not_predicted() {
        let predictions = [remove_tree()];
        for event in [
            Event::exec("/usr/bin/rm", &["rm", "-rf", "/w/dir"]),
            Event::exec("/usr/bin/rm", &["rm", "-r", "/etc"]),
            Event::exec("/usr/bin/rm", &["rm", "-r", "/w/dir", "/w/more"]),
            Event::exec("/usr/bin/rm", &["rm", "-r"]),
            Event::exec("/tmp/rm", &["rm", "-r", "/w/dir"]),
            Event::delete("/w/dirt"),
            Event::delete("/w"),
            Event::write("/w/dir/file"),
        ] {
            assert_eq!(
                judge(&event, &predictions),
                Verdict::Unpredicted,
                "{event:?}"
            );
        }
    }

    /// An unknown kind, object or recursion admits a change only loosely, and opaque code
    /// admits anything with the engine's reason, so neither can stand in for a precise
    /// prediction.
    #[test]
    fn weak_predictions_stay_weak() {
        let delete = Event::delete("/w/dir/f");
        let dir = || Place::Exact(absolute("/w/dir"));
        for prediction in [
            remove(Vec::new(), EffectKind::Unknown, dir(), Recursion::Physical),
            remove(
                Vec::new(),
                EffectKind::Delete,
                Place::Unknown,
                Recursion::No,
            ),
            remove(Vec::new(), EffectKind::Delete, dir(), Recursion::Unknown),
        ] {
            assert_eq!(judge(&delete, &[prediction]), Verdict::Loose);
        }
        let opaque = Execution::Opaque {
            reason: "an expansion".to_owned(),
        };
        assert_eq!(
            judge(&Event::delete("/etc/hosts"), &[remove_tree(), opaque]),
            Verdict::Opaque(vec!["an expansion".to_owned()])
        );
    }

    /// An argument the comparator cannot read is reported, not guessed.
    #[test]
    fn unread_arguments_are_unsupported() {
        let dir = Place::Exact(absolute("/w/dir"));
        let prediction = remove(vec![Arg::unknown()], EffectKind::Delete, dir, Recursion::No);
        assert!(matches!(
            judge(&Event::exec("/usr/bin/rm", &["rm", "x"]), &[prediction]),
            Verdict::Unsupported(_)
        ));
    }
}
