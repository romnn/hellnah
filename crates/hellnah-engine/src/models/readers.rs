//! Models for programs that only read what they name and print what they find: `nl`, `comm`,
//! `column`, `od`, `stat`, `readlink`, `df`, the checksum programs, `file`, `realpath`, `du`,
//! `which`, `readelf` and `nm`, `awk` with a program the model reads, which is opaque otherwise,
//! and `basename` and `dirname`, which read nothing.
//!
//! GNU, BSD and uutils builds share these names but not their syntax, so each table holds only
//! the options every build reads alike or rejects, and any other option leaves the argv to the
//! fallback. BSD's options end at the first operand, so every word from there on may be a file,
//! and GNU's options may follow operands, so their flags count wherever they are. A `-` may be
//! a file, so it is read as one too.

use super::files::{HELP, VERSION, informational};
use super::options::{Opt, Parsed, Style, Syntax, Takes, both, long, parse, short};
use super::{Behavior, Child, fallback, fallback_tree};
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
        "file" => reads(args, FILE),
        "realpath" => reads(args, REALPATH),
        "md5sum" | "sha1sum" | "sha224sum" | "sha256sum" | "sha384sum" | "sha512sum" | "b2sum" => {
            checksums(args)
        }
        "du" => du(args),
        "which" => which(args),
        "awk" | "gawk" | "mawk" | "nawk" => awk(args),
        "readelf" | "llvm-readelf" => binutils(args, READELF, None),
        "nm" | "llvm-nm" => binutils(args, NM, Some("a.out")),
        // They print what they compute from their words.
        "basename" | "dirname" => Behavior::complete(),
        _ => return None,
    };
    Some(behavior)
}

/// An argv as every build reads it: the flags GNU's syntax finds, and the files either syntax
/// may read.
struct Reading {
    flags: Parsed,
    files: Vec<Arg>,
    /// Whether it only asks for help or the version, before any operand, so that no build
    /// reads a file.
    informational: bool,
}

/// Reads an argv both ways, or returns `None` when a word's meaning is unknown.
fn reading(args: &[Arg], options: &'static [Opt]) -> Option<Reading> {
    let read = |stop_at_operand| {
        let parsed = parse(
            args,
            &Syntax {
                style: Style::Gnu,
                options,
                stop_at_operand,
            },
        );
        (!parsed.uncertain()).then_some(parsed)
    };
    let gnu = read(false)?;
    let bsd = read(true)?;
    let mut files: Vec<Arg> = gnu.operands().into_iter().cloned().collect();
    files.extend(bsd.operands().into_iter().cloned());
    Some(Reading {
        informational: informational(&bsd),
        flags: gnu,
        files,
    })
}

/// A program that reads the files it names.
fn reads(args: &[Arg], options: &'static [Opt]) -> Behavior {
    match reading(args, options) {
        Some(reading) if reading.informational => Behavior::nothing(),
        Some(reading) => {
            Behavior::complete().on_each(EffectKind::Read, &reading.files, Recursion::No)
        }
        None => fallback(args),
    }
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

/// BSD's `-f` and `-t` take a format where GNU's take none, so neither is here.
const STAT: &[Opt] = &[
    both('L', "dereference", Takes::Nothing),
    both('c', "format", Takes::Value),
    long("printf", Takes::Value),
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

/// Without `-t`, `-T` and `-x`, which take a value in one build and none in another.
const DF: &[Opt] = &[
    both('a', "all", Takes::Nothing),
    both('h', "human-readable", Takes::Nothing),
    both('H', "si", Takes::Nothing),
    both('i', "inodes", Takes::Nothing),
    short('k', Takes::Nothing),
    both('l', "local", Takes::Nothing),
    both('P', "portability", Takes::Nothing),
    long("total", Takes::Nothing),
    HELP,
    VERSION,
];

/// `file` without `-m`, `-f` and `-C`, which name more files to read or write, and `-z`, which
/// may run a decompressor.
const FILE: &[Opt] = &[
    both('b', "brief", Takes::Nothing),
    both('i', "mime", Takes::Nothing),
    long("mime-type", Takes::Nothing),
    long("mime-encoding", Takes::Nothing),
    both('L', "dereference", Takes::Nothing),
    both('h', "no-dereference", Takes::Nothing),
    both('k', "keep-going", Takes::Nothing),
    both('r', "raw", Takes::Nothing),
    both('s', "special-files", Takes::Nothing),
    both('N', "no-pad", Takes::Nothing),
    HELP,
    VERSION,
];

/// `realpath` without `-L`, which applies `..` before it resolves links, and the bases, which
/// it resolves too.
const REALPATH: &[Opt] = &[
    both('e', "canonicalize-existing", Takes::Nothing),
    both('m', "canonicalize-missing", Takes::Nothing),
    both('P', "physical", Takes::Nothing),
    both('q', "quiet", Takes::Nothing),
    both('s', "strip", Takes::Nothing),
    long("no-symlinks", Takes::Nothing),
    both('z', "zero", Takes::Nothing),
    HELP,
    VERSION,
];

/// GNU readelf's options that llvm-readelf reads alike, without `-v` and `-H`, which some builds
/// do not read as the version and help, and `-w`, whose value is optional.
const READELF: &[Opt] = &[
    both('a', "all", Takes::Nothing),
    both('h', "file-header", Takes::Nothing),
    both('l', "program-headers", Takes::Nothing),
    long("segments", Takes::Nothing),
    both('S', "section-headers", Takes::Nothing),
    long("sections", Takes::Nothing),
    both('g', "section-groups", Takes::Nothing),
    both('t', "section-details", Takes::Nothing),
    both('e', "headers", Takes::Nothing),
    both('s', "syms", Takes::Nothing),
    long("symbols", Takes::Nothing),
    long("dyn-syms", Takes::Nothing),
    both('n', "notes", Takes::Nothing),
    both('r', "relocs", Takes::Nothing),
    both('u', "unwind", Takes::Nothing),
    both('d', "dynamic", Takes::Nothing),
    both('V', "version-info", Takes::Nothing),
    both('A', "arch-specific", Takes::Nothing),
    both('I', "histogram", Takes::Nothing),
    both('W', "wide", Takes::Nothing),
    both('x', "hex-dump", Takes::Value),
    both('p', "string-dump", Takes::Value),
    both('R', "relocated-dump", Takes::Value),
    both('C', "demangle", Takes::Nothing),
    both('D', "use-dynamic", Takes::Nothing),
    HELP,
    VERSION,
];

/// The options GNU, LLVM and macOS nm read alike or reject, without `--plugin`, which loads
/// code, and `-f`, `-s`, `-v` and `-x`, which differ between them.
const NM: &[Opt] = &[
    both('a', "debug-syms", Takes::Nothing),
    both('A', "print-file-name", Takes::Nothing),
    short('o', Takes::Nothing),
    short('B', Takes::Nothing),
    both('C', "demangle", Takes::Nothing),
    both('D', "dynamic", Takes::Nothing),
    long("format", Takes::Value),
    both('g', "extern-only", Takes::Nothing),
    short('j', Takes::Nothing),
    both('n', "numeric-sort", Takes::Nothing),
    both('p', "no-sort", Takes::Nothing),
    both('P', "portability", Takes::Nothing),
    both('r', "reverse-sort", Takes::Nothing),
    both('S', "print-size", Takes::Nothing),
    both('t', "radix", Takes::Value),
    both('u', "undefined-only", Takes::Nothing),
    both('U', "defined-only", Takes::Nothing),
    long("print-armap", Takes::Nothing),
    long("size-sort", Takes::Nothing),
    long("special-syms", Takes::Nothing),
    HELP,
    VERSION,
];

/// `readelf` and `nm`, which read the object files they name, or `default` when they name
/// none. binutils reads a word such as `@args` as a file of more options, even after `--`,
/// which leaves the argv to the fallback.
fn binutils(args: &[Arg], options: &'static [Opt], default: Option<&str>) -> Behavior {
    let response_file = args
        .iter()
        .any(|arg| arg.literal().is_some_and(|text| text.starts_with('@')));
    let Some(reading) = reading(args, options).filter(|_| !response_file) else {
        return fallback(args);
    };
    if reading.informational {
        return Behavior::nothing();
    }
    let mut files = reading.files;
    if let Some(default) = default
        && files.is_empty()
    {
        files.push(Arg::Literal(default.to_owned()));
    }
    Behavior::complete().on_each(EffectKind::Read, &files, Recursion::No)
}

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
    let Some(reading) = reading(args, OPTIONS) else {
        return fallback(args);
    };
    if reading.informational {
        return Behavior::nothing();
    }
    let behavior = Behavior::complete().on_each(EffectKind::Read, &reading.files, Recursion::No);
    if reading.flags.has("check") {
        behavior.on_each(EffectKind::Read, [&Arg::unknown()], Recursion::No)
    } else {
        behavior
    }
}

/// `du`, which lists the trees it names, `.` when it names none; `--files0-from` and
/// `--exclude-from` read more files, so they are not in the table, and an argv the table
/// cannot read may walk any tree.
fn du(args: &[Arg]) -> Behavior {
    const OPTIONS: &[Opt] = &[
        both('a', "all", Takes::Nothing),
        both('c', "total", Takes::Nothing),
        both('d', "max-depth", Takes::Value),
        short('H', Takes::Nothing),
        both('h', "human-readable", Takes::Nothing),
        short('k', Takes::Nothing),
        both('L', "dereference", Takes::Nothing),
        short('m', Takes::Nothing),
        both('P', "no-dereference", Takes::Nothing),
        both('s', "summarize", Takes::Nothing),
        both('t', "threshold", Takes::Value),
        both('x', "one-file-system", Takes::Nothing),
        HELP,
        VERSION,
    ];
    let Some(reading) = reading(args, OPTIONS) else {
        return fallback_tree(args);
    };
    if reading.informational {
        return Behavior::nothing();
    }
    let mut trees = reading.files;
    if trees.is_empty() {
        trees.push(Arg::Literal(".".to_owned()));
    }
    // `-H` follows only the links the command line names, which the walk resolves; `-L` may
    // be undone by a later `-P`, which the walk does not know.
    let recursion = if reading.flags.has("dereference") {
        Recursion::Following
    } else {
        Recursion::Physical
    };
    Behavior::complete().on_each(EffectKind::List, &trees, recursion)
}

/// `which`, which looks programs up in `PATH` and reads a name with a `/` as a path.
fn which(args: &[Arg]) -> Behavior {
    const OPTIONS: &[Opt] = &[short('a', Takes::Nothing), short('s', Takes::Nothing)];
    let Some(reading) = reading(args, OPTIONS) else {
        return fallback(args);
    };
    let paths = reading
        .files
        .iter()
        .filter(|name| name.literal().is_none_or(|text| text.contains('/')));
    Behavior::complete().on_each(EffectKind::Read, paths, Recursion::No)
}

/// `awk`, which reads the files it names when its program is literal and runs, pipes,
/// redirects, includes and reaches nothing else.
///
/// Any other program, one from `-f`, or an option the table does not hold may run commands or
/// read other files, so it is opaque; so is a program with a `>`, even one that only compares,
/// one that names `ARGV` or `SYMTAB`, which can make it read any file, and an operand that is
/// not a literal file name, since some builds read an option there. An operand such as `n=1`
/// may assign a variable, but is read as a file too.
fn awk(args: &[Arg]) -> Behavior {
    const OPTIONS: &[Opt] = &[short('F', Takes::Value), short('v', Takes::Value)];
    const ACTIONS: &[&str] = &[
        "system", "getline", "close", "fflush", "ARGV", "SYMTAB", "|", ">", "@",
    ];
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
    let Some((program, files)) = operands.split_first() else {
        return opaque_awk(args);
    };
    let readable = !parsed.uncertain()
        && program
            .literal()
            .is_some_and(|program| !ACTIONS.iter().any(|action| program.contains(action)))
        // An option after the program is one to some builds.
        && files
            .iter()
            .all(|file| file.literal().is_some_and(|text| !text.starts_with('-') || text == "-"));
    if !readable {
        return opaque_awk(args);
    }
    Behavior::complete().on_each(EffectKind::Read, files.iter().copied(), Recursion::No)
}

fn opaque_awk(args: &[Arg]) -> Behavior {
    Behavior {
        children: vec![Child::Opaque("an awk program that may run commands")],
        ..fallback(args)
    }
}
