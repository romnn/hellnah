//! Properties over the corpus: wrapping, composing and quoting a command never weakens it.
//!
//! Each property starts from a corpus command and first checks the command's own decision, so
//! an engine that answered every command alike would fail them.
//! A transformation applies only where it keeps the command's meaning: a wrapper or quotes only
//! around a command of plain words.

mod common;

use std::sync::LazyLock;

use hellnah_engine::{Action, CorpusFile, Decision, Dialect, Policy};
use proptest::prelude::*;

/// The example policy and its corpus files, or why they did not load.
static FIXTURE: LazyLock<Result<(Policy, Vec<CorpusFile>), String>> = LazyLock::new(|| {
    let policy = common::default_policy()?;
    let files = common::corpus()?;
    Ok((policy, files))
});

/// One shell case of the corpus, with the policy it is decided under.
struct Sample {
    policy: &'static Policy,
    case: &'static hellnah_engine::Case,
    command: &'static str,
    shells: &'static [Dialect],
}

impl Sample {
    /// Decides a command in the case's world, with the case's shells.
    fn decide(&self, command: &str) -> Decision {
        let action = Action::Shell {
            command: command.to_owned(),
            shells: self.shells.to_vec(),
        };
        self.case.decide(self.policy, &action).decision
    }
}

/// Returns one corpus shell case, among those of plain words when `plain` is set, after
/// checking the case's own decision.
fn case(index: prop::sample::Index, plain: bool) -> Result<Sample, TestCaseError> {
    let (policy, files) = FIXTURE
        .as_ref()
        .map_err(|err| TestCaseError::fail(err.clone()))?;
    let mut eligible = Vec::new();
    for file in files {
        for case in file.cases() {
            if let Action::Shell { command, shells } = &case.action
                && (!plain || plain_words(command).is_some())
            {
                eligible.push((case, command.as_str(), shells.as_slice()));
            }
        }
    }
    let &(corpus_case, command, shells) = index.get(&eligible);
    let case = Sample {
        policy,
        case: corpus_case,
        command,
        shells,
    };
    prop_assert_eq!(
        case.decide(command),
        corpus_case.expect,
        "for {:?}",
        command
    );
    Ok(case)
}

/// Returns the words of a command made only of plain words that starts with a program, which
/// a wrapper or quotes leave as they are.
fn plain_words(command: &str) -> Option<Vec<&str>> {
    let words: Vec<&str> = command.split(' ').collect();
    let plain = words.iter().all(|word| {
        !word.is_empty()
            && !word.contains('=')
            && word.chars().all(|character| {
                character.is_ascii_alphanumeric() || "_./:+-,@%".contains(character)
            })
    });
    (plain && words.first().is_some_and(|first| !shell_syntax(first))).then_some(words)
}

/// Returns whether a first word is the shell's own rather than a program, which a wrapper
/// would look for as a file instead.
fn shell_syntax(word: &str) -> bool {
    matches!(
        word,
        "if" | "for"
            | "while"
            | "until"
            | "case"
            | "time"
            | "coproc"
            | "select"
            | "repeat"
            | "noglob"
            | "nocorrect"
            | "command"
            | "builtin"
            | "exec"
            | "eval"
            | "source"
            | "."
            | "cd"
            | "export"
            | "local"
            | "declare"
            | "set"
            | "shopt"
            | "alias"
            | "trap"
            | "read"
            | "let"
    )
}

/// Wrappers that only run their command.
const WRAPPERS: &[&str] = &[
    "timeout 5",
    "nice -n 5",
    "env",
    "command",
    "stdbuf -oL",
    "nohup",
];

proptest! {
    /// A transparent wrapper never makes a plain command less strict.
    #[test]
    fn wrapping_never_weakens(
        index in any::<prop::sample::Index>(),
        wrapper in prop::sample::select(WRAPPERS),
    ) {
        let case = case(index, true)?;
        let wrapped = format!("{wrapper} {}", case.command);
        prop_assert!(
            case.decide(&wrapped) >= case.decide(case.command),
            "{:?} is weaker than {:?}",
            wrapped,
            case.command
        );
    }

    /// Running another command before or after never makes a command less strict.
    #[test]
    fn composing_never_weakens(
        index in any::<prop::sample::Index>(),
        before in any::<bool>(),
    ) {
        let case = case(index, false)?;
        let composed = if before {
            indoc::formatdoc!("
                true
                {}", case.command)
        } else {
            indoc::formatdoc!("
                {}
                true", case.command)
        };
        prop_assert!(
            case.decide(&composed) >= case.decide(case.command),
            "{:?} is weaker than {:?}",
            composed,
            case.command
        );
    }

    /// Quoting a plain word of a plain command changes nothing.
    #[test]
    fn quoting_a_plain_word_changes_nothing(
        index in any::<prop::sample::Index>(),
        position in any::<prop::sample::Index>(),
    ) {
        let case = case(index, true)?;
        let mut words = plain_words(case.command).unwrap_or_default();
        let chosen = position.index(words.len());
        let quoted_word = format!("'{}'", words.get(chosen).copied().unwrap_or_default());
        if let Some(word) = words.get_mut(chosen) {
            *word = &quoted_word;
        }
        let quoted = words.join(" ");
        prop_assert_eq!(
            case.decide(&quoted),
            case.decide(case.command),
            "{:?} and {:?} differ",
            quoted,
            case.command
        );
    }
}
