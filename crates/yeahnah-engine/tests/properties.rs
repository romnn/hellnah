//! Properties over the corpus: wrapping, composing and quoting a command never weakens it.
//!
//! Each property starts from a corpus command and first checks the command's own decision, so
//! an engine that answered every command alike would fail them.
//! A transformation applies only where it keeps the command's meaning: a wrapper or quotes only
//! around a command of plain words.

use std::path::PathBuf;
use std::sync::LazyLock;

use proptest::prelude::*;
use serde::Deserialize;
use yeahnah_engine::{Decision, Policy};

#[derive(Deserialize)]
struct Corpus {
    group: Vec<Group>,
}

#[derive(Deserialize)]
struct Group {
    canonical: Case,
    variants: Vec<Case>,
    #[serde(default)]
    lookalikes: Vec<Case>,
    baseline: Option<Case>,
}

#[derive(Clone, Deserialize)]
struct Case {
    command: String,
    expect: String,
}

/// The example policy and every corpus case, or why they did not load.
static FIXTURE: LazyLock<Result<(Policy, Vec<Case>), String>> = LazyLock::new(|| {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let read = |path: &str| std::fs::read_to_string(root.join(path)).map_err(|err| err.to_string());
    let policy = Policy::parse(&read("policy/default.toml")?).map_err(|err| err.to_string())?;
    let corpus: Corpus =
        toml::from_str(&read("corpus/cases.toml")?).map_err(|err| err.to_string())?;
    let cases = corpus
        .group
        .into_iter()
        .flat_map(|group| {
            std::iter::once(group.canonical)
                .chain(group.variants)
                .chain(group.lookalikes)
                .chain(group.baseline)
        })
        .collect();
    Ok((policy, cases))
});

/// Returns the policy and one corpus case, among those of plain words when `plain` is set,
/// after checking the case's own decision.
fn case(
    index: prop::sample::Index,
    plain: bool,
) -> Result<(&'static Policy, &'static Case), TestCaseError> {
    let (policy, cases) = FIXTURE
        .as_ref()
        .map_err(|err| TestCaseError::fail(err.clone()))?;
    let eligible: Vec<&Case> = cases
        .iter()
        .filter(|case| !plain || plain_words(&case.command).is_some())
        .collect();
    let case = *index.get(&eligible);
    let expected = Decision::from_name(&case.expect)
        .ok_or_else(|| TestCaseError::fail(format!("unknown decision {:?}", case.expect)))?;
    prop_assert_eq!(
        decide(policy, &case.command),
        expected,
        "for {:?}",
        case.command
    );
    Ok((policy, case))
}

fn decide(policy: &Policy, command: &str) -> Decision {
    policy.decide_example(command).decision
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
        let (policy, case) = case(index, true)?;
        let wrapped = format!("{wrapper} {}", case.command);
        prop_assert!(
            decide(policy, &wrapped) >= decide(policy, &case.command),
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
        let (policy, case) = case(index, false)?;
        let composed = if before {
            format!("true\n{}", case.command)
        } else {
            format!("{}\ntrue", case.command)
        };
        prop_assert!(
            decide(policy, &composed) >= decide(policy, &case.command),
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
        let (policy, case) = case(index, true)?;
        let mut words = plain_words(&case.command).unwrap_or_default();
        let chosen = position.index(words.len());
        let quoted_word = format!("'{}'", words.get(chosen).copied().unwrap_or_default());
        if let Some(word) = words.get_mut(chosen) {
            *word = &quoted_word;
        }
        let quoted = words.join(" ");
        prop_assert_eq!(
            decide(policy, &quoted),
            decide(policy, &case.command),
            "{:?} and {:?} differ",
            quoted,
            case.command
        );
    }
}
