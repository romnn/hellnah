//! Models for programs that read the files they name and print text: `head`, `tail`, `cut`,
//! `wc`, `sort`, `uniq`, `tr`, `diff`, `jq`, and `mkdir` and `sleep`, which print nothing.
//!
//! Each lists the options it reads; any other option, or a word that may be one, leaves the
//! argv to the fallback.
//! `sort` is then opaque where such a word may name a program to run, and `jq` unread, since the
//! word may hide the filter.

use super::files::{HELP, VERSION, gnu, informational};
use super::options::{Opt, Parsed, Takes, both, long, short};
use super::{
    Behavior, Invocation, Output, climbs_after_a_name, fallback, unread, unread_unless_given,
};
use crate::execution::{Arg, EffectKind, Operation, Recursion, Stream};

/// Returns the behavior of a text program, or `None` when the name is not one.
pub(super) fn behavior(invocation: &Invocation<'_>) -> Option<Behavior> {
    let args = invocation.args;
    let behavior = match invocation.name {
        "head" => one_line(args, invocation.stdin, reads(counted(args), HEAD)),
        "tail" => one_line(args, invocation.stdin, reads(counted(args), TAIL)),
        "cut" => reads(args, CUT),
        "wc" => reads(args, WC),
        "sort" => sort(args),
        "uniq" => uniq(args),
        // Its operands are character sets, and it reads only its stdin.
        "tr" => match gnu(args, TR) {
            Some(_) => Behavior::complete(),
            None => fallback(args),
        },
        "diff" => diff(args),
        "jq" => jq(args),
        "mkdir" => mkdir(args),
        // Every operand is a duration.
        "sleep" => Behavior::complete(),
        _ => return None,
    };
    Some(behavior)
}

const HEAD: &[Opt] = &[
    both('c', "bytes", Takes::Value),
    both('n', "lines", Takes::Value),
    both('q', "quiet", Takes::Nothing),
    long("silent", Takes::Nothing),
    both('v', "verbose", Takes::Nothing),
    both('z', "zero-terminated", Takes::Nothing),
    HELP,
    VERSION,
];

const TAIL: &[Opt] = &[
    both('c', "bytes", Takes::Value),
    both('n', "lines", Takes::Value),
    short('f', Takes::Nothing),
    long("follow", Takes::Optional),
    short('F', Takes::Nothing),
    long("pid", Takes::Value),
    long("retry", Takes::Nothing),
    both('s', "sleep-interval", Takes::Value),
    long("max-unchanged-stats", Takes::Value),
    both('q', "quiet", Takes::Nothing),
    long("silent", Takes::Nothing),
    both('v', "verbose", Takes::Nothing),
    both('z', "zero-terminated", Takes::Nothing),
    HELP,
    VERSION,
];

const CUT: &[Opt] = &[
    both('b', "bytes", Takes::Value),
    both('c', "characters", Takes::Value),
    both('d', "delimiter", Takes::Value),
    both('f', "fields", Takes::Value),
    short('n', Takes::Nothing),
    long("complement", Takes::Nothing),
    both('s', "only-delimited", Takes::Nothing),
    long("output-delimiter", Takes::Value),
    both('z', "zero-terminated", Takes::Nothing),
    HELP,
    VERSION,
];

const WC: &[Opt] = &[
    both('c', "bytes", Takes::Nothing),
    both('m', "chars", Takes::Nothing),
    both('l', "lines", Takes::Nothing),
    both('L', "max-line-length", Takes::Nothing),
    both('w', "words", Takes::Nothing),
    long("total", Takes::Optional),
    HELP,
    VERSION,
];

const TR: &[Opt] = &[
    both('c', "complement", Takes::Nothing),
    short('C', Takes::Nothing),
    both('d', "delete", Takes::Nothing),
    both('s', "squeeze-repeats", Takes::Nothing),
    both('t', "truncate-set1", Takes::Nothing),
    HELP,
    VERSION,
];

/// Returns what `head` or `tail` does, which prints its stdin where that is one line and it is
/// asked for one.
fn one_line(args: &[Arg], stdin: &Stream, behavior: Behavior) -> Behavior {
    let words: Option<Vec<&str>> = args.iter().map(Arg::literal).collect();
    let asked = matches!(words.as_deref(), Some(["-1" | "-n1"] | ["-n", "1"]));
    match stdin {
        Stream::Literal(text) if asked && text.lines().count() == 1 => Behavior {
            stdout: Output::Stream(stdin.clone()),
            ..behavior
        },
        _ => behavior,
    }
}

/// Returns an argv without a first word `-NUM`, the count `head` and `tail` read there and only
/// there.
fn counted(args: &[Arg]) -> &[Arg] {
    let count = args.first().and_then(Arg::literal).is_some_and(|text| {
        text.strip_prefix('-')
            .is_some_and(|digits| !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()))
    });
    args.get(usize::from(count)..).unwrap_or_default()
}

/// Returns the files a reading names after `skip` operands that are not files, without `-`,
/// which is stdin.
fn files(parsed: &Parsed, skip: usize) -> Vec<Arg> {
    parsed
        .operands()
        .into_iter()
        .skip(skip)
        .filter(|operand| operand.literal() != Some("-"))
        .cloned()
        .collect()
}

/// A program that reads the files it names.
fn reads(args: &[Arg], options: &'static [Opt]) -> Behavior {
    match gnu(args, options) {
        Some(parsed) if informational(&parsed) => super::asks_for_help(args),
        Some(parsed) => {
            Behavior::complete().on_each(EffectKind::Read, &files(&parsed, 0), &Recursion::No)
        }
        None => fallback(args),
    }
}

/// `sort`, which reads its files, writes the one `-o` names, and runs the program
/// `--compress-program` names.
fn sort(args: &[Arg]) -> Behavior {
    const OPTIONS: &[Opt] = &[
        both('b', "ignore-leading-blanks", Takes::Nothing),
        both('d', "dictionary-order", Takes::Nothing),
        both('f', "ignore-case", Takes::Nothing),
        both('g', "general-numeric-sort", Takes::Nothing),
        both('h', "human-numeric-sort", Takes::Nothing),
        both('i', "ignore-nonprinting", Takes::Nothing),
        both('M', "month-sort", Takes::Nothing),
        both('n', "numeric-sort", Takes::Nothing),
        both('R', "random-sort", Takes::Nothing),
        both('r', "reverse", Takes::Nothing),
        both('V', "version-sort", Takes::Nothing),
        long("sort", Takes::Value),
        both('k', "key", Takes::Value),
        both('t', "field-separator", Takes::Value),
        both('u', "unique", Takes::Nothing),
        both('s', "stable", Takes::Nothing),
        both('z', "zero-terminated", Takes::Nothing),
        short('c', Takes::Nothing),
        long("check", Takes::Optional),
        short('C', Takes::Nothing),
        both('m', "merge", Takes::Nothing),
        both('S', "buffer-size", Takes::Value),
        long("parallel", Takes::Value),
        both('o', "output", Takes::Value),
        HELP,
        VERSION,
    ];
    let parsed = match gnu(args, OPTIONS) {
        Some(parsed) if informational(&parsed) => return super::asks_for_help(args),
        Some(parsed) => parsed,
        None => return unread_unless_given(args, &["--compress-program"]),
    };
    // The temporary files a large sort spills to are bookkeeping.
    Behavior::complete()
        .on_each(EffectKind::Read, &files(&parsed, 0), &Recursion::No)
        .on_each_operation(EffectKind::Write, Operation::Open, parsed.values("output"))
}

/// `uniq [INPUT [OUTPUT]]`, which reads its input and writes its output.
fn uniq(args: &[Arg]) -> Behavior {
    const OPTIONS: &[Opt] = &[
        both('c', "count", Takes::Nothing),
        both('d', "repeated", Takes::Nothing),
        short('D', Takes::Nothing),
        long("all-repeated", Takes::Optional),
        both('f', "skip-fields", Takes::Value),
        long("group", Takes::Optional),
        both('i', "ignore-case", Takes::Nothing),
        both('s', "skip-chars", Takes::Value),
        both('u', "unique", Takes::Nothing),
        both('w', "check-chars", Takes::Value),
        both('z', "zero-terminated", Takes::Nothing),
        HELP,
        VERSION,
    ];
    let parsed = match gnu(args, OPTIONS) {
        Some(parsed) if informational(&parsed) => return super::asks_for_help(args),
        Some(parsed) => parsed,
        None => return fallback(args),
    };
    let operands = parsed.operands();
    // GNU uniq may read a leading `+N` as an option, which shifts the files the others name.
    if operands
        .iter()
        .any(|operand| operand.literal().is_none_or(|word| word.starts_with('+')))
    {
        return fallback(args);
    }
    let named = |index: usize| {
        operands
            .get(index)
            .filter(|operand| operand.literal() != Some("-"))
    };
    Behavior::complete()
        .on_each(EffectKind::Read, named(0).copied(), &Recursion::No)
        .on_each(EffectKind::Write, named(1).copied(), &Recursion::No)
}

/// `diff`, which reads its two operands, and the trees below them with `-r`, through symlinks
/// unless `--no-dereference` is given.
fn diff(args: &[Arg]) -> Behavior {
    const OPTIONS: &[Opt] = &[
        short('u', Takes::Nothing),
        long("unified", Takes::Optional),
        short('U', Takes::Value),
        short('c', Takes::Nothing),
        long("context", Takes::Optional),
        short('C', Takes::Value),
        both('r', "recursive", Takes::Nothing),
        both('N', "new-file", Takes::Nothing),
        both('q', "brief", Takes::Nothing),
        both('s', "report-identical-files", Takes::Nothing),
        both('y', "side-by-side", Takes::Nothing),
        both('W', "width", Takes::Value),
        long("suppress-common-lines", Takes::Nothing),
        both('w', "ignore-all-space", Takes::Nothing),
        both('b', "ignore-space-change", Takes::Nothing),
        both('B', "ignore-blank-lines", Takes::Nothing),
        both('i', "ignore-case", Takes::Nothing),
        both('E', "ignore-tab-expansion", Takes::Nothing),
        both('Z', "ignore-trailing-space", Takes::Nothing),
        both('I', "ignore-matching-lines", Takes::Value),
        both('a', "text", Takes::Nothing),
        long("strip-trailing-cr", Takes::Nothing),
        both('p', "show-c-function", Takes::Nothing),
        both('F', "show-function-line", Takes::Value),
        long("label", Takes::Value),
        long("color", Takes::Optional),
        both('x', "exclude", Takes::Value),
        both('t', "expand-tabs", Takes::Nothing),
        both('T', "initial-tab", Takes::Nothing),
        long("tabsize", Takes::Value),
        both('d', "minimal", Takes::Nothing),
        long("normal", Takes::Nothing),
        both('e', "ed", Takes::Nothing),
        both('n', "rcs", Takes::Nothing),
        long("no-dereference", Takes::Nothing),
        HELP,
        both('v', "version", Takes::Nothing),
    ];
    let parsed = match gnu(args, OPTIONS) {
        Some(parsed) if informational(&parsed) => return super::asks_for_help(args),
        Some(parsed) => parsed,
        None => return fallback(args),
    };
    let recursion = if !parsed.has("recursive") {
        Recursion::No
    } else if parsed.has("no-dereference") {
        Recursion::Physical
    } else {
        Recursion::Following
    };
    Behavior::complete().on_each(EffectKind::Read, &files(&parsed, 0), &recursion)
}

/// `jq FILTER [FILE...]`, which reads its files, and those `--slurpfile` and `--rawfile` name.
///
/// `--arg` and `--argjson` take a name and a value.
/// With `-f` the filter is a file too.
/// The filter is code, so an argv whose filter the model cannot tell, as after `--args` or
/// `--jsonargs`, which make later operands values, or whose filter's text is unknown, is
/// unread.
fn jq(args: &[Arg]) -> Behavior {
    const OPTIONS: &[Opt] = &[
        both('r', "raw-output", Takes::Nothing),
        long("raw-output0", Takes::Nothing),
        both('j', "join-output", Takes::Nothing),
        both('a', "ascii-output", Takes::Nothing),
        both('c', "compact-output", Takes::Nothing),
        both('n', "null-input", Takes::Nothing),
        both('R', "raw-input", Takes::Nothing),
        both('s', "slurp", Takes::Nothing),
        both('e', "exit-status", Takes::Nothing),
        both('S', "sort-keys", Takes::Nothing),
        both('C', "color-output", Takes::Nothing),
        both('M', "monochrome-output", Takes::Nothing),
        long("tab", Takes::Nothing),
        long("indent", Takes::Value),
        long("seq", Takes::Nothing),
        long("stream", Takes::Nothing),
        both('f', "from-file", Takes::Nothing),
        both('h', "help", Takes::Nothing),
        both('V', "version", Takes::Nothing),
    ];
    let mut words = Vec::new();
    let mut named_files = Vec::new();
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        match arg.literal() {
            Some("--arg" | "--argjson") => index += 3,
            Some("--slurpfile" | "--rawfile") => {
                named_files.extend(args.get(index + 2).cloned());
                index += 3;
            }
            Some("--args" | "--jsonargs") => return unread(args),
            _ => {
                words.push(arg.clone());
                index += 1;
            }
        }
    }
    let parsed = match gnu(&words, OPTIONS) {
        Some(parsed) if informational(&parsed) => return super::asks_for_help(args),
        Some(parsed) => parsed,
        None => return unread(args),
    };
    let from_file = parsed.has("from-file");
    let made_filter = !from_file
        && parsed
            .operands()
            .first()
            .is_some_and(|filter| filter.literal().is_none());
    Behavior {
        unread: made_filter,
        ..Behavior::complete()
            .on_each(
                EffectKind::Read,
                &files(&parsed, usize::from(!from_file)),
                &Recursion::No,
            )
            .on_each(EffectKind::Read, &named_files, &Recursion::No)
    }
}

/// `mkdir`, which creates each operand, and its parents with `-p`.
///
/// An operand with `..` after a name, as in `a/../b`, is unknown: `mkdir -p` may make `a` on
/// the way, which the operand's path leaves out, as the fallback reads such a word too.
fn mkdir(args: &[Arg]) -> Behavior {
    const OPTIONS: &[Opt] = &[
        both('p', "parents", Takes::Nothing),
        both('m', "mode", Takes::Value),
        both('v', "verbose", Takes::Nothing),
        HELP,
        VERSION,
    ];
    match gnu(args, OPTIONS) {
        Some(parsed) if informational(&parsed) => super::asks_for_help(args),
        Some(parsed) => {
            let directories: Vec<Arg> = parsed
                .operands()
                .into_iter()
                .map(|operand| match operand.literal() {
                    Some(text) if climbs_after_a_name(text) => Arg::unknown(),
                    Some(_) | None => operand.clone(),
                })
                .collect();
            // mkdir makes nothing through a final symlink: it fails on one, or with `-p` leaves
            // one to a directory as it is.
            let mut behavior =
                Behavior::nothing().on_each_link(EffectKind::Write, &directories, &Recursion::No);
            for effect in &mut behavior.effects {
                effect.operation = Operation::MakeDirectory;
            }
            behavior
        }
        None => fallback(args),
    }
}

#[cfg(test)]
mod tests {
    use super::behavior;
    use crate::execution::{Arg, EffectKind, Identity, Stream};
    use crate::models::{Invocation, literal};

    fn effects(command: &[&str]) -> Vec<(EffectKind, Arg)> {
        let (name, rest) = command.split_first().unwrap();
        let args: Vec<Arg> = rest.iter().map(|word| literal(word)).collect();
        let exported = std::collections::BTreeSet::new();
        let invocation = Invocation {
            name,
            args: &args,
            identity: &Identity::Builtin,
            stdin: &Stream::Unknown,
            exported: &exported,
            assigned: &[],
            environment_changed: false,
        };
        behavior(&invocation)
            .unwrap()
            .effects
            .into_iter()
            .map(|effect| (effect.kind, effect.path))
            .collect()
    }

    /// Each reads its files and nothing else, and `sort -o`, `uniq` and `mkdir` write.
    #[test]
    fn read_their_files() {
        use EffectKind::{Read, Write};
        assert_eq!(effects(&["head", "-40", "a"]), vec![(Read, literal("a"))]);
        assert_eq!(
            effects(&["head", "-n", "-5", "a"]),
            vec![(Read, literal("a"))]
        );
        assert_eq!(
            effects(&["jq", "-f", "p.jq", "a"]),
            vec![(Read, literal("p.jq")), (Read, literal("a"))]
        );
        assert_eq!(
            effects(&["tail", "-f", "--pid", "1", "log"]),
            vec![(Read, literal("log"))]
        );
        assert_eq!(effects(&["tr", "a", "b"]), vec![]);
        assert_eq!(
            effects(&["sort", "-o", "out", "in"]),
            vec![(Read, literal("in")), (Write, literal("out"))]
        );
        assert_eq!(
            effects(&["uniq", "in", "out"]),
            vec![(Read, literal("in")), (Write, literal("out"))]
        );
        assert_eq!(
            effects(&[
                "jq",
                "--arg",
                "k",
                "v",
                "--slurpfile",
                "s",
                "x.json",
                ".a",
                "f.json"
            ]),
            vec![(Read, literal("f.json")), (Read, literal("x.json"))]
        );
        assert_eq!(
            effects(&["mkdir", "-p", "a/b"]),
            vec![(Write, literal("a/b"))]
        );
    }
}
