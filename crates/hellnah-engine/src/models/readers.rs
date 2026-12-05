//! Models for programs that only read what they name and print what they find: `nl`, `comm`,
//! `column`, `od`, `xxd`, `file`, the checksum programs, `stat`, `realpath`, `readlink`, `df`,
//! `du`, `awk` with a program the model reads, which is opaque otherwise, and `basename`,
//! `dirname`, `date`, `which` and `ps`, which name no file they read.
//!
//! GNU, BSD and uutils builds read some options differently. Where one takes a value that
//! another does not, the table lists the option as taking none, so the word is read as one more
//! file rather than a file being read as a value. Any option a table does not list leaves the
//! argv to the fallback.

use super::files::{HELP, VERSION, gnu, informational};
use super::options::{Opt, Style, Syntax, Takes, both, long, parse, short};
use super::text::{files, reads};
use super::{Behavior, Child, fallback};
use crate::execution::{Arg, EffectKind, Recursion};

/// Returns the behavior of a reading program, or `None` when the name is not one.
pub(super) fn behavior(name: &str, args: &[Arg]) -> Option<Behavior> {
    let behavior = match name {
        "nl" => reads(args, NL),
        "comm" => reads(args, COMM),
        "column" => reads(args, COLUMN),
        "od" => reads(args, OD),
        "stat" => reads(args, STAT),
        "readlink" => reads(args, READLINK),
        "df" => reads(args, DF),
        "md5sum" | "sha1sum" | "sha224sum" | "sha256sum" | "sha384sum" | "sha512sum" | "b2sum" => {
            checksums(args)
        }
        "file" => file(args),
        "realpath" => realpath(args),
        "du" => du(args),
        "xxd" => xxd(args),
        "awk" | "gawk" | "mawk" | "nawk" => awk(args),
        "date" => date(args),
        // They print what they compute from their words, the process table or `PATH`.
        "basename" | "dirname" | "which" | "ps" => Behavior::nothing(),
        _ => return None,
    };
    Some(behavior)
}

const NL: &[Opt] = &[
    both('b', "body-numbering", Takes::Value),
    both('d', "section-delimiter", Takes::Value),
    both('f', "footer-numbering", Takes::Value),
    both('h', "header-numbering", Takes::Value),
    both('i', "line-increment", Takes::Value),
    both('l', "join-blank-lines", Takes::Value),
    both('n', "number-format", Takes::Value),
    both('p', "no-renumber", Takes::Nothing),
    both('s', "number-separator", Takes::Value),
    both('v', "starting-line-number", Takes::Value),
    both('w', "number-width", Takes::Value),
    HELP,
    VERSION,
];

const COMM: &[Opt] = &[
    short('1', Takes::Nothing),
    short('2', Takes::Nothing),
    short('3', Takes::Nothing),
    both('z', "zero-terminated", Takes::Nothing),
    long("check-order", Takes::Nothing),
    long("nocheck-order", Takes::Nothing),
    long("output-delimiter", Takes::Value),
    long("total", Takes::Nothing),
    HELP,
    VERSION,
];

const COLUMN: &[Opt] = &[
    both('t', "table", Takes::Nothing),
    both('x', "fillrows", Takes::Nothing),
    both('c', "output-width", Takes::Value),
    both('s', "separator", Takes::Value),
    both('o', "output-separator", Takes::Value),
    HELP,
    VERSION,
];

const OD: &[Opt] = &[
    both('A', "address-radix", Takes::Value),
    both('j', "skip-bytes", Takes::Value),
    both('N', "read-bytes", Takes::Value),
    both('t', "format", Takes::Value),
    both('v', "output-duplicates", Takes::Nothing),
    both('w', "width", Takes::Optional),
    long("endian", Takes::Value),
    short('a', Takes::Nothing),
    short('b', Takes::Nothing),
    short('c', Takes::Nothing),
    short('d', Takes::Nothing),
    short('f', Takes::Nothing),
    short('i', Takes::Nothing),
    short('l', Takes::Nothing),
    short('o', Takes::Nothing),
    short('s', Takes::Nothing),
    short('x', Takes::Nothing),
    HELP,
    VERSION,
];

/// GNU's options of `stat`, where BSD's `-f` and `-t` take a format: as switches they leave the
/// format a file read.
const STAT: &[Opt] = &[
    both('L', "dereference", Takes::Nothing),
    both('f', "file-system", Takes::Nothing),
    both('t', "terse", Takes::Nothing),
    both('c', "format", Takes::Value),
    long("printf", Takes::Value),
    long("cached", Takes::Value),
    HELP,
    VERSION,
];

const READLINK: &[Opt] = &[
    both('f', "canonicalize", Takes::Nothing),
    both('e', "canonicalize-existing", Takes::Nothing),
    both('m', "canonicalize-missing", Takes::Nothing),
    both('n', "no-newline", Takes::Nothing),
    both('q', "quiet", Takes::Nothing),
    both('s', "silent", Takes::Nothing),
    both('v', "verbose", Takes::Nothing),
    both('z', "zero", Takes::Nothing),
    HELP,
    VERSION,
];

const DF: &[Opt] = &[
    both('a', "all", Takes::Nothing),
    both('B', "block-size", Takes::Value),
    both('h', "human-readable", Takes::Nothing),
    both('H', "si", Takes::Nothing),
    both('i', "inodes", Takes::Nothing),
    short('k', Takes::Nothing),
    both('l', "local", Takes::Nothing),
    both('P', "portability", Takes::Nothing),
    both('T', "print-type", Takes::Nothing),
    both('t', "type", Takes::Value),
    both('x', "exclude-type", Takes::Value),
    long("output", Takes::Optional),
    long("total", Takes::Nothing),
    long("sync", Takes::Nothing),
    long("no-sync", Takes::Nothing),
    HELP,
    VERSION,
];

/// `md5sum` and the other checksum programs, which with `--check` read the files a checksum
/// file lists, whatever they are.
fn checksums(args: &[Arg]) -> Behavior {
    const OPTIONS: &[Opt] = &[
        both('b', "binary", Takes::Nothing),
        both('c', "check", Takes::Nothing),
        both('t', "text", Takes::Nothing),
        both('z', "zero", Takes::Nothing),
        both('w', "warn", Takes::Nothing),
        both('l', "length", Takes::Value),
        long("tag", Takes::Nothing),
        long("quiet", Takes::Nothing),
        long("status", Takes::Nothing),
        long("strict", Takes::Nothing),
        long("ignore-missing", Takes::Nothing),
        HELP,
        VERSION,
    ];
    let Some(parsed) = gnu(args, OPTIONS) else {
        return fallback(args);
    };
    if informational(&parsed) {
        return Behavior::nothing();
    }
    let behavior = Behavior::nothing().on_each(EffectKind::Read, &files(&parsed, 0), Recursion::No);
    if parsed.has("check") {
        behavior.on_each(EffectKind::Read, [&Arg::unknown()], Recursion::No)
    } else {
        behavior
    }
}

/// `file`, which reads its files and a magic file `-m` names; `-f` reads the files a list
/// names and `-C` compiles a magic file, so neither is in the table.
fn file(args: &[Arg]) -> Behavior {
    const OPTIONS: &[Opt] = &[
        both('b', "brief", Takes::Nothing),
        both('i', "mime", Takes::Nothing),
        long("mime-type", Takes::Nothing),
        long("mime-encoding", Takes::Nothing),
        both('L', "dereference", Takes::Nothing),
        both('h', "no-dereference", Takes::Nothing),
        both('z', "uncompress", Takes::Nothing),
        both('k', "keep-going", Takes::Nothing),
        both('r', "raw", Takes::Nothing),
        both('s', "special-files", Takes::Nothing),
        both('N', "no-pad", Takes::Nothing),
        both('F', "separator", Takes::Value),
        both('e', "exclude", Takes::Value),
        both('m', "magic-file", Takes::Value),
        HELP,
        VERSION,
    ];
    let Some(parsed) = gnu(args, OPTIONS) else {
        return fallback(args);
    };
    if informational(&parsed) {
        return Behavior::nothing();
    }
    Behavior::nothing()
        .on_each(EffectKind::Read, &files(&parsed, 0), Recursion::No)
        .on_each(EffectKind::Read, parsed.values("magic-file"), Recursion::No)
}

/// `realpath`, which resolves its files and the directories it prints them relative to.
fn realpath(args: &[Arg]) -> Behavior {
    const OPTIONS: &[Opt] = &[
        both('e', "canonicalize-existing", Takes::Nothing),
        both('m', "canonicalize-missing", Takes::Nothing),
        both('L', "logical", Takes::Nothing),
        both('P', "physical", Takes::Nothing),
        both('q', "quiet", Takes::Nothing),
        both('s', "strip", Takes::Nothing),
        long("no-symlinks", Takes::Nothing),
        both('z', "zero", Takes::Nothing),
        long("relative-to", Takes::Value),
        long("relative-base", Takes::Value),
        HELP,
        VERSION,
    ];
    let Some(parsed) = gnu(args, OPTIONS) else {
        return fallback(args);
    };
    if informational(&parsed) {
        return Behavior::nothing();
    }
    let mut bases = parsed.values("relative-to");
    bases.extend(parsed.values("relative-base"));
    Behavior::nothing()
        .on_each(EffectKind::Read, &files(&parsed, 0), Recursion::No)
        .on_each(EffectKind::Read, bases, Recursion::No)
}

/// `du`, which lists the trees it names, `.` when it names none, and reads the patterns
/// `--exclude-from` names; `--files0-from` reads the trees a list names, so it is not in the
/// table.
fn du(args: &[Arg]) -> Behavior {
    const OPTIONS: &[Opt] = &[
        both('0', "null", Takes::Nothing),
        both('a', "all", Takes::Nothing),
        long("apparent-size", Takes::Nothing),
        both('B', "block-size", Takes::Value),
        both('b', "bytes", Takes::Nothing),
        both('c', "total", Takes::Nothing),
        both('D', "dereference-args", Takes::Nothing),
        both('d', "max-depth", Takes::Value),
        short('H', Takes::Nothing),
        both('h', "human-readable", Takes::Nothing),
        long("inodes", Takes::Nothing),
        short('k', Takes::Nothing),
        both('L', "dereference", Takes::Nothing),
        both('l', "count-links", Takes::Nothing),
        short('m', Takes::Nothing),
        both('P', "no-dereference", Takes::Nothing),
        both('S', "separate-dirs", Takes::Nothing),
        long("si", Takes::Nothing),
        both('s', "summarize", Takes::Nothing),
        both('t', "threshold", Takes::Value),
        long("time", Takes::Optional),
        long("time-style", Takes::Value),
        both('X', "exclude-from", Takes::Value),
        long("exclude", Takes::Value),
        both('x', "one-file-system", Takes::Nothing),
        HELP,
        VERSION,
    ];
    let Some(parsed) = gnu(args, OPTIONS) else {
        return fallback(args);
    };
    if informational(&parsed) {
        return Behavior::nothing();
    }
    let mut trees = files(&parsed, 0);
    if trees.is_empty() {
        trees.push(Arg::Literal(".".to_owned()));
    }
    // `-H` and `-D` follow only the links the command line names, which the walk resolves.
    let recursion = if parsed.has("dereference") {
        Recursion::Following
    } else {
        Recursion::Physical
    };
    Behavior::nothing()
        .on_each(EffectKind::List, &trees, recursion)
        .on_each(
            EffectKind::Read,
            parsed.values("exclude-from"),
            Recursion::No,
        )
}

/// `xxd [options] [infile [outfile]]`, which reads its input and writes its output.
///
/// xxd reads every option with a single dash and matches it by its first letter, so `-ps` is
/// `-p` and `-cols 8` is `-c 8`; a value-taking letter followed by more text is a value
/// attached, as in `-c8`, unless the word is the option's own long name.
fn xxd(args: &[Arg]) -> Behavior {
    const SWITCHES: &str = "abCEehiprudv";
    const VALUED: &[(char, &str)] = &[
        ('c', "-cols"),
        ('g', "-groupsize"),
        ('l', "-len"),
        ('n', "-name"),
        ('o', "-offset"),
        ('s', "-seek"),
        ('R', ""),
    ];
    let mut operands: Vec<&Arg> = Vec::new();
    let mut words = args.iter();
    while let Some(arg) = words.next() {
        let Arg::Literal(word) = arg else {
            return fallback(args);
        };
        if word == "-" || !word.starts_with('-') || !operands.is_empty() {
            operands.push(arg);
            continue;
        }
        let Some(letter) = word.chars().nth(1) else {
            return fallback(args);
        };
        if let Some(&(_, name)) = VALUED.iter().find(|&&(valued, _)| valued == letter) {
            let separate = word.len() == 2 || (!name.is_empty() && word == name);
            if separate && words.next().is_none() {
                return fallback(args);
            }
        } else if !SWITCHES.contains(letter) {
            return fallback(args);
        }
    }
    let (input, output) = match operands.as_slice() {
        [] => (None, None),
        [input] => (Some(*input), None),
        [input, output] => (Some(*input), Some(*output)),
        _ => return fallback(args),
    };
    let stdio = |arg: &&Arg| arg.literal() != Some("-");
    Behavior::nothing()
        .on_each(EffectKind::Read, input.filter(stdio), Recursion::No)
        .on_each(EffectKind::Write, output.filter(stdio), Recursion::No)
}

/// `awk`, which reads the files it names when its program is literal and runs, pipes, redirects
/// and includes nothing.
///
/// Any other program, one from `-f` or an option the table does not hold, may run commands, so
/// it is opaque; so is a program with a `>`, even one that only compares.
fn awk(args: &[Arg]) -> Behavior {
    const OPTIONS: &[Opt] = &[short('F', Takes::Value), short('v', Takes::Value)];
    const ACTIONS: &[&str] = &["system", "getline", "close", "fflush", "|", ">", "@"];
    // awk's options end at its program, so a later `-F` is a file.
    let parsed = parse(
        args,
        &Syntax {
            style: Style::Gnu,
            options: OPTIONS,
            stop_at_operand: true,
        },
    );
    let operands = parsed.operands();
    let program = operands
        .first()
        .and_then(|program| program.literal())
        .filter(|program| {
            !parsed.uncertain && !ACTIONS.iter().any(|action| program.contains(action))
        });
    if program.is_none() {
        return Behavior {
            children: vec![Child::Opaque("an awk program that may run commands")],
            ..fallback(args)
        };
    }
    Behavior::nothing().on_each(EffectKind::Read, &files(&parsed, 1), Recursion::No)
}

/// `date`, which reads the dates `-f` names and the time of the file `-r` names; setting the
/// clock, with `-s` or an operand other than `+FORMAT`, is not in the table.
fn date(args: &[Arg]) -> Behavior {
    const OPTIONS: &[Opt] = &[
        both('d', "date", Takes::Value),
        both('f', "file", Takes::Value),
        both('r', "reference", Takes::Value),
        both('I', "iso-8601", Takes::Optional),
        both('R', "rfc-email", Takes::Nothing),
        long("rfc-3339", Takes::Value),
        both('u', "utc", Takes::Nothing),
        HELP,
        VERSION,
    ];
    let Some(parsed) = gnu(args, OPTIONS) else {
        return fallback(args);
    };
    let formats = parsed.operands();
    if !formats
        .iter()
        .all(|operand| operand.literal().is_some_and(|text| text.starts_with('+')))
    {
        return fallback(args);
    }
    let mut read = parsed.values("file");
    read.extend(parsed.values("reference"));
    Behavior::nothing().on_each(EffectKind::Read, read, Recursion::No)
}
