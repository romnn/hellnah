//! Compares brush's reading of an input with the reference shells' verdicts.

use std::panic::{self, AssertUnwindSafe};

use brush_parser::{Parser, ParserOptions};
use serde::{Deserialize, Serialize};

use crate::printer::{self, Fragments, Printed};

/// What the reference shells said about one input, as the oracle container reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Oracle {
    /// The exit status of `bash -n` (bash 5.2).
    pub bash_status: i32,
    /// The first line of `bash -n`'s message, empty when it accepted the input.
    pub bash_message: String,
    /// The exit status of `dash -n`.
    pub dash_status: i32,
    /// The exit status of `zsh -n`.
    pub zsh_status: i32,
    /// The exit status of bash-oracle (bash 5.3).
    pub oracle_status: i32,
    /// bash-oracle's s-expressions: the whole input, or the complete commands before a syntax
    /// error.
    pub oracle_tree: String,
}

/// One way brush's reading of an input differs from a reference shell's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Disagreement {
    /// brush panics on the input.
    Panic,
    /// brush accepts an input that bash rejects.
    ExtraAcceptance,
    /// Both accept the input but read it into different trees.
    Structure,
    /// Both reject the input, but brush recovers other commands before the error than bash
    /// runs.
    Recovery,
    /// brush rejects an input that bash accepts.
    Rejection,
    /// bash 5.2's `bash -n` disagrees with brush, while bash 5.3 agrees.
    Bash52,
    /// `zsh -n` disagrees with brush.
    Zsh,
    /// `dash -n` disagrees with brush in sh mode.
    Dash,
}

/// Whether a disagreement changes what the engine's walk sees.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Class {
    /// The walk would see other commands or words than the shell runs.
    Bug,
    /// The walk already treats the affected part as unknown, so the difference only needs
    /// review.
    Review,
}

/// A disagreement and its class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Finding {
    /// How brush's reading differs.
    pub disagreement: Disagreement,
    /// Whether the walk would see the difference.
    pub class: Class,
}

/// brush's reading of one input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reading {
    /// brush parsed the whole input.
    Accepted(Printed),
    /// brush rejected the input; the walk analyzes the recovered prefix and treats the rest as
    /// unknown.
    Rejected {
        /// brush's error message.
        error: String,
        /// The longest prefix that ends at a line break and parses, printed.
        recovered: Printed,
    },
    /// brush panicked.
    Panicked,
}

impl Reading {
    /// Reads an input with brush and prints the tree with the given fragments.
    #[must_use]
    pub fn new(source: &str, fragments: &Fragments) -> Self {
        let read = || match printer::parse(source) {
            Ok(program) => Self::Accepted(printer::print(source, &program, fragments)),
            Err(err) => Self::Rejected {
                error: err.to_string(),
                recovered: recover(source, fragments),
            },
        };
        panic::catch_unwind(AssertUnwindSafe(read)).unwrap_or(Self::Panicked)
    }

    /// The printed tree, or the printed recovered prefix.
    #[must_use]
    pub fn printed(&self) -> Option<&Printed> {
        match self {
            Self::Accepted(printed)
            | Self::Rejected {
                recovered: printed, ..
            } => Some(printed),
            Self::Panicked => None,
        }
    }

    const fn accepted(&self) -> bool {
        matches!(self, Self::Accepted(_))
    }
}

/// Prints the commands bash runs before a syntax error: the longest prefix that ends at a line
/// break and parses.
///
/// A line break after a backslash continues the line, so it is no cut point.
fn recover(source: &str, fragments: &Fragments) -> Printed {
    for (index, _) in source.match_indices('\n').rev() {
        let Some(prefix) = source.get(..=index) else {
            continue;
        };
        if prefix.ends_with("\\\n") {
            continue;
        }
        if let Ok(program) = printer::parse(prefix) {
            return printer::print(prefix, &program, fragments);
        }
    }
    Printed::default()
}

/// Whether brush in sh mode, the engine's reading for `sh`, accepts the input.
fn sh_accepts(source: &str) -> bool {
    let options = ParserOptions {
        sh_mode: true,
        posix_mode: true,
        ..printer::parser_options()
    };
    let parse = || {
        Parser::new(source.as_bytes(), &options)
            .parse_program()
            .is_ok()
    };
    panic::catch_unwind(AssertUnwindSafe(parse)).unwrap_or(false)
}

/// Compares brush's reading of an input with the oracle's verdicts, most severe first.
///
/// An empty result means brush agrees with every reference shell.
#[must_use]
pub fn compare(source: &str, reading: &Reading, oracle: &Oracle) -> Vec<Finding> {
    let mut findings = Vec::new();
    let mut push = |disagreement, class| {
        findings.push(Finding {
            disagreement,
            class,
        });
    };
    let bash_tree = normalize(oracle.oracle_tree.trim_end_matches('\n'));
    let bash_accepts = verdict(oracle.oracle_status);
    match (reading, bash_accepts) {
        (Reading::Panicked, _) => push(Disagreement::Panic, Class::Bug),
        (_, None) => {}
        (Reading::Accepted(printed), Some(false)) => {
            push(Disagreement::ExtraAcceptance, structure_class(printed));
        }
        (Reading::Accepted(printed), Some(true)) => {
            if normalize(printed.text.trim_end_matches('\n')) != bash_tree {
                push(Disagreement::Structure, structure_class(printed));
            }
        }
        (Reading::Rejected { recovered, .. }, Some(bash_accepts)) => {
            let recovered_text = normalize(recovered.text.trim_end_matches('\n'));
            let recovered_text = recovered_text.as_str();
            // The walk treats everything after the recovered prefix as unknown, so recovering
            // fewer commands than bash runs needs only review.
            let class = if bash_tree.starts_with(recovered_text) {
                Class::Review
            } else {
                structure_class(recovered)
            };
            if bash_accepts {
                push(Disagreement::Rejection, class);
            } else if recovered_text != bash_tree {
                push(Disagreement::Recovery, class);
            }
        }
    }
    let accepted = reading.accepted();
    if verdict(oracle.bash_status).is_some_and(|bash| bash != accepted)
        && bash_accepts == Some(accepted)
    {
        push(Disagreement::Bash52, Class::Review);
    }
    if verdict(oracle.zsh_status).is_some_and(|zsh| zsh != accepted) {
        push(Disagreement::Zsh, Class::Review);
    }
    if verdict(oracle.dash_status).is_some_and(|dash| dash != sh_accepts(source)) {
        push(Disagreement::Dash, Class::Review);
    }
    findings
}

/// Whether a shell accepted the input, or `None` when it crashed or ran past the time limit,
/// which says nothing about the input's syntax.
fn verdict(status: i32) -> Option<bool> {
    match status {
        0 => Some(true),
        124 | 129.. => None,
        _ => Some(false),
    }
}

/// A structural difference needs only review when brush's tree holds something the walk treats
/// as unknown anyway: a funsub, a word brush cannot split, a command brush misreads, or a
/// substitution body holding one of these.
fn structure_class(printed: &Printed) -> Class {
    // bash 5.3's `${ cmd; }` and `${| cmd; }`, which brush reads as literal text.
    let funsub = ["${ ", r"${\t", r"${\n", "${|"]
        .iter()
        .any(|marker| printed.text.contains(marker));
    if funsub
        || printed.word_error
        || printed.misread
        || printed.bodies.iter().any(|body| opaque(body))
    {
        Class::Review
    } else {
        Class::Bug
    }
}

/// Whether the walk treats a command substitution's body as opaque: brush cannot parse it, or
/// it holds such a body, a word brush cannot split or a command brush misreads.
fn opaque(body: &str) -> bool {
    printer::parse(body).map_or(true, |program| {
        let printed = printer::print(body, &program, &Fragments::new());
        printed.word_error || printed.misread || printed.bodies.iter().any(|body| opaque(body))
    })
}

/// Rewrites a printed tree where brush's tree cannot tell two spellings apart.
///
/// Both sides of a comparison go through it; brush's own output is already in this form.
///
/// - brush stores the predicate of a `[[ ]]` test, not its spelling, and prints `==` for both
///   `=` and `==`, and `-e` for both `-a` and `-e`.
/// - brush trims the parts of `for (( ; ; ))` and joins their words with single spaces, and
///   bash trims only their leading whitespace; arithmetic ignores whitespace.
fn normalize(tree: &str) -> String {
    let tree = tree
        .replace(r#"(cond-binary "=" "#, r#"(cond-binary "==" "#)
        .replace(r#"(cond-unary "-a" "#, r#"(cond-unary "-e" "#);
    let mut out = String::with_capacity(tree.len());
    let mut rest = tree.as_str();
    while let Some(start) = [r#"(init (word ""#, r#"(test (word ""#, r#"(step (word ""#]
        .iter()
        .filter_map(|marker| rest.find(marker).map(|index| index + marker.len()))
        .min()
    {
        let (head, tail) = rest.split_at(start);
        out.push_str(head);
        let end = closing_quote(tail);
        let (part, tail) = tail.split_at(end);
        out.push_str(
            &part
                .split(' ')
                .filter(|word| !word.is_empty())
                .collect::<Vec<_>>()
                .join(" "),
        );
        rest = tail;
    }
    out.push_str(rest);
    out
}

/// The index of the first unescaped `"` in an escaped word, or the text's length.
fn closing_quote(text: &str) -> usize {
    let mut escaped = false;
    for (index, c) in text.char_indices() {
        match c {
            '"' if !escaped => return index,
            '\\' => escaped = !escaped,
            _ => escaped = false,
        }
    }
    text.len()
}

/// A rough key for where a disagreement comes from, so that a run can minimize one input of
/// each kind instead of many inputs of the most frequent kind.
///
/// It is the text at which the two readings part, or the error message of the shell that
/// rejected the input, with every run of letters and digits shortened to `a`.
#[must_use]
pub fn signature(finding: &Finding, reading: &Reading, oracle: &Oracle) -> String {
    let text = match (finding.disagreement, reading) {
        (Disagreement::Structure | Disagreement::Recovery, _) => {
            let brush = reading
                .printed()
                .map(|printed| printed.text.as_str())
                .unwrap_or_default();
            let bash = normalize(&oracle.oracle_tree);
            let start = brush
                .char_indices()
                .zip(bash.chars())
                .find(|((_, left), right)| left != right)
                .map_or(brush.len().min(bash.len()), |((index, _), _)| index);
            let window = |text: &str| {
                text.get(start..)
                    .unwrap_or_default()
                    .chars()
                    .take(16)
                    .collect::<String>()
            };
            format!("{} | {}", window(brush), window(&bash))
        }
        (Disagreement::ExtraAcceptance, _) => oracle.bash_message.clone(),
        (Disagreement::Rejection, Reading::Rejected { error, .. }) => error.clone(),
        _ => String::new(),
    };
    let mut signature = String::new();
    for c in text.chars() {
        if !c.is_ascii_alphanumeric() {
            signature.push(c);
        } else if !signature.ends_with('a') {
            signature.push('a');
        }
    }
    signature
}
