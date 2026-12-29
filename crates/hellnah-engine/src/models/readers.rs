//! Models for programs that only read what they name and print what they find: `nl`, `cmp`,
//! `comm`, `column`, `od`, `stat`, `readlink`, `df`, the checksum programs, `file`, `realpath`,
//! `du`, `which`, `readelf` and `nm`, `awk` with a program the model reads, which is opaque
//! otherwise, and `basename`, `dirname` and `date`, which read nothing.
//!
//! GNU, BSD and uutils builds share these names but not their syntax, so each table holds only
//! the options every build reads alike or rejects, and any other option leaves the argv to the
//! fallback. BSD's options end at the first operand, so every word from there on may be a file,
//! and GNU's options may follow operands, so their flags count wherever they are. A `-` may be
//! a file, so it is read as one too.

use std::iter::Peekable;
use std::str::Chars;

use super::files::{HELP, VERSION, informational};
use super::options::{Opt, Parsed, Style, Syntax, Takes, both, long, parse, short};
use super::{Behavior, Invocation, Output, fallback, fallback_tree};
use crate::execution::{Arg, Content, EffectKind, Recursion, Stream};

/// Returns the behavior of a reading program, or `None` when the name is not one.
pub(super) fn behavior(invocation: &Invocation<'_>) -> Option<Behavior> {
    let args = invocation.args;
    let behavior = match invocation.name {
        "nl" => reads(args, NL),
        "cmp" => reads(args, CMP),
        "comm" => reads(args, COMM),
        "column" => reads(args, COLUMN),
        "od" => reads(args, OD),
        "stat" => reads(args, if invocation.is_bsds() { BSD_STAT } else { STAT }),
        "readlink" => reads(args, READLINK),
        "df" => reads(args, DF),
        "file" => reads(args, FILE),
        "realpath" => reads(args, REALPATH),
        "md5sum" | "sha1sum" | "sha224sum" | "sha256sum" | "sha384sum" | "sha512sum" | "b2sum" => {
            checksums(args, reading(args, GNU_CHECKSUMS))
        }
        // Perl's `shasum` is one program everywhere; BSD's `md5` stops at its first operand
        // only in older builds.
        "shasum" => checksums(args, permuted(args, SHASUM)),
        "md5" => checksums(args, reading(args, MD5)),
        "du" => du(args),
        "which" => which(args),
        "awk" | "gawk" | "mawk" | "nawk" => awk(args),
        "readelf" | "llvm-readelf" => binutils(args, READELF, None),
        "nm" | "llvm-nm" => binutils(args, NM, Some("a.out")),
        // They print what they compute from their words.
        // Of `command`, only `command -v` and `-V` get here; the walk runs any other as the words
        // after it.
        "basename" | "command" | "dirname" => Behavior::complete(),
        "date" => date(args),
        _ => return None,
    };
    Some(behavior)
}

/// `date` where it prints the time, given a format, UTC or ISO 8601; any other word may set the
/// clock or name a file.
fn date(args: &[Arg]) -> Behavior {
    let words: Option<Vec<&str>> = args.iter().map(Arg::literal).collect();
    match words {
        Some(words)
            if words
                .iter()
                .all(|word| *word == "-u" || word.starts_with('+') || word.starts_with("-I")) =>
        {
            Behavior {
                stdout: Output::Stream(if words == ["+%s"] {
                    Stream::Holds(Content::Number)
                } else {
                    Stream::Unknown
                }),
                ..Behavior::complete()
            }
        }
        Some(_) | None => fallback(args),
    }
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
    let gnu = permuted(args, options)?;
    let bsd = syntax(args, options, true)?;
    let mut files = gnu.files;
    files.extend(bsd.operands().into_iter().cloned());
    Some(Reading {
        informational: informational(&bsd),
        flags: gnu.flags,
        files,
    })
}

/// Reads an argv as a program that takes options anywhere reads it, or returns `None` when a
/// word's meaning is unknown.
fn permuted(args: &[Arg], options: &'static [Opt]) -> Option<Reading> {
    let parsed = syntax(args, options, false)?;
    Some(Reading {
        informational: informational(&parsed),
        files: parsed.operands().into_iter().cloned().collect(),
        flags: parsed,
    })
}

/// Parses an argv in GNU's syntax, whose options end at the first operand where
/// `stop_at_operand` holds, or returns `None` when a word's meaning is unknown.
fn syntax(args: &[Arg], options: &'static [Opt], stop_at_operand: bool) -> Option<Parsed> {
    let parsed = parse(
        args,
        &Syntax {
            style: Style::Gnu,
            options,
            stop_at_operand,
        },
    );
    (!parsed.uncertain()).then_some(parsed)
}

/// A program that reads the files it names.
fn reads(args: &[Arg], options: &'static [Opt]) -> Behavior {
    match reading(args, options) {
        Some(reading) if reading.informational => super::asks_for_help(args),
        Some(reading) => {
            Behavior::complete().on_each(EffectKind::Read, &reading.files, &Recursion::No)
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

const CMP: &[Opt] = &[
    both('b', "print-bytes", Takes::Nothing),
    both('i', "ignore-initial", Takes::Value),
    both('l', "verbose", Takes::Nothing),
    both('n', "bytes", Takes::Value),
    both('s', "quiet", Takes::Nothing),
    long("silent", Takes::Nothing),
    both('v', "version", Takes::Nothing),
    HELP,
];

const STAT: &[Opt] = &[
    both('L', "dereference", Takes::Nothing),
    both('c', "format", Takes::Value),
    both('f', "file-system", Takes::Nothing),
    both('t', "terse", Takes::Nothing),
    long("printf", Takes::Value),
    HELP,
    VERSION,
];

/// The options of BSD's `stat`, whose `-f` and `-t` take a format, beside those it rejects.
const BSD_STAT: &[Opt] = &[
    both('L', "dereference", Takes::Nothing),
    both('c', "format", Takes::Value),
    short('f', Takes::Value),
    short('t', Takes::Value),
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

/// The options of GNU readelf that agents use, which llvm-readelf reads alike.
const READELF: &[Opt] = &[
    both('d', "dynamic", Takes::Nothing),
    both('h', "file-header", Takes::Nothing),
    both('l', "program-headers", Takes::Nothing),
    both('n', "notes", Takes::Nothing),
    both('r', "relocs", Takes::Nothing),
    both('S', "section-headers", Takes::Nothing),
    both('s', "syms", Takes::Nothing),
    both('V', "version-info", Takes::Nothing),
    both('W', "wide", Takes::Nothing),
    long("dyn-syms", Takes::Nothing),
    both('p', "string-dump", Takes::Value),
    HELP,
    VERSION,
];

/// The options of nm that agents use, which GNU, LLVM and macOS read alike; `--plugin`, which
/// loads code, is not among them, nor `-U`, after which GNU nm 2.38 to 2.41 read a value.
const NM: &[Opt] = &[
    both('a', "debug-syms", Takes::Nothing),
    both('A', "print-file-name", Takes::Nothing),
    short('o', Takes::Nothing),
    both('C', "demangle", Takes::Nothing),
    both('D', "dynamic", Takes::Nothing),
    both('g', "extern-only", Takes::Nothing),
    short('j', Takes::Nothing),
    both('n', "numeric-sort", Takes::Nothing),
    both('p', "no-sort", Takes::Nothing),
    both('P', "portability", Takes::Nothing),
    both('r', "reverse-sort", Takes::Nothing),
    both('u', "undefined-only", Takes::Nothing),
    long("defined-only", Takes::Nothing),
    HELP,
    VERSION,
];

/// `readelf` and `nm`, which read the object files they name, or `default` when they name
/// none.
fn binutils(args: &[Arg], options: &'static [Opt], default: Option<&str>) -> Behavior {
    // GNU and LLVM expand a word such as `@args` into the options a file holds, even after
    // `--`.
    let Some(reading) = reading(args, options).filter(|_| !args.iter().any(may_name_options))
    else {
        return fallback(args);
    };
    if reading.informational {
        return super::asks_for_help(args);
    }
    // LLVM skips an empty word and reads options after it.
    let names_none = reading
        .flags
        .operands()
        .into_iter()
        .all(|file| file.literal() == Some(""));
    let mut files = reading.files;
    if let Some(default) = default
        && names_none
    {
        files.push(Arg::Literal(default.to_owned()));
    }
    Behavior::complete().on_each(EffectKind::Read, &files, &Recursion::No)
}

/// Returns whether a word may start with `@`.
fn may_name_options(arg: &Arg) -> bool {
    match arg {
        Arg::Literal(text) | Arg::Below { root: text } => text.starts_with('@'),
        Arg::Unknown { prefix, .. } => prefix.is_empty() || prefix.starts_with('@'),
        Arg::Pipe(_) => false,
    }
}

/// The options of GNU's `md5sum` and the other checksum programs.
const GNU_CHECKSUMS: &[Opt] = &[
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

/// The options of `shasum` that only choose the algorithm and how it reads its files.
const SHASUM: &[Opt] = &[
    both('a', "algorithm", Takes::Value),
    both('b', "binary", Takes::Nothing),
    both('c', "check", Takes::Nothing),
    both('t', "text", Takes::Nothing),
    both('h', "help", Takes::Nothing),
    both('v', "version", Takes::Nothing),
];

/// The options of BSD's `md5` that only shape what it prints, and `-s`, which sums its value
/// as text.
const MD5: &[Opt] = &[
    short('q', Takes::Nothing),
    short('r', Takes::Nothing),
    short('s', Takes::Value),
];

/// `md5sum`, `shasum`, `md5` and the other checksum programs, given how they read the argv,
/// which with `--check` read the files a checksum file lists, whatever they are.
fn checksums(args: &[Arg], reading: Option<Reading>) -> Behavior {
    let Some(reading) = reading else {
        return fallback(args);
    };
    if reading.informational {
        return super::asks_for_help(args);
    }
    let behavior = Behavior::complete().on_each(EffectKind::Read, &reading.files, &Recursion::No);
    if reading.flags.has("check") {
        behavior.on_each(EffectKind::Read, [&Arg::unknown()], &Recursion::No)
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
        return super::asks_for_help(args);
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
    Behavior::complete().on_each(EffectKind::List, &trees, &recursion)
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
    Behavior::complete().on_each(EffectKind::Read, paths, &Recursion::No)
}

/// `awk`, which reads the files it names when its program is literal and runs, pipes,
/// redirects, includes and reaches nothing else, as [`awk_reaches_out`] reads it.
///
/// Any other program, one from `-f`, or an option the table does not hold may run commands or
/// read other files, so it is opaque; so is an operand that is not a literal file name, since
/// some builds read an option there. An operand such as `n=1` may assign a variable, but is
/// read as a file too.
fn awk(args: &[Arg]) -> Behavior {
    const OPTIONS: &[Opt] = &[short('F', Takes::Value), short('v', Takes::Value)];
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
            .is_some_and(|program| !awk_reaches_out(program))
        // An option after the program is one to some builds.
        && files
            .iter()
            .all(|file| file.literal().is_some_and(|text| !text.starts_with('-') || text == "-"));
    if !readable {
        return opaque_awk(args);
    }
    Behavior::complete().on_each(EffectKind::Read, files.iter().copied(), &Recursion::No)
}

/// Returns whether an awk program may run a command, write a file or read one its operands do
/// not name, as its tokens show: `system`, `getline`, `close`, `fflush`, `ARGV` or `SYMTAB`, an
/// `@` directive or indirect call, a single `|`, and a `>` or `>>` that a `print` or `printf`
/// statement holds outside parentheses, where POSIX reads it as output; elsewhere `>` compares.
///
/// Strings, regular expressions and comments are skipped. A `/` starts a regular expression
/// where an operand is expected and divides after one, and a program where the scan cannot
/// tell, after `++`, `--` or `case`, or with a `/` in a bracket expression, reaches out too. A
/// newline ends a statement only after an operand or a bare `print`.
fn awk_reaches_out(program: &str) -> bool {
    const ACTIONS: &[&str] = &["system", "getline", "close", "fflush", "ARGV", "SYMTAB"];
    let mut characters = program.chars().peekable();
    let mut last = Last::Operator;
    let mut depth = 0_usize;
    // The parentheses a `print` or `printf` statement started at, while one runs.
    let mut printing: Option<usize> = None;
    while let Some(character) = characters.next() {
        match character {
            // A line that a backslash continues goes on as one.
            '\\' if characters.peek() == Some(&'\n') => {
                characters.next();
            }
            // A comment runs to its newline, which then counts as any other.
            '#' => while characters.next_if(|&next| next != '\n').is_some() {},
            '"' => {
                if skip_string(&mut characters).is_none() {
                    return true;
                }
                last = Last::Operand;
            }
            '/' if last == Last::Unclear => return true,
            '/' if last != Last::Operand => {
                if skip_regex(&mut characters).is_none() {
                    return true;
                }
                last = Last::Operand;
            }
            '|' if characters.peek() == Some(&'|') => {
                characters.next();
                last = Last::Operator;
            }
            '|' | '@' => return true,
            '>' if printing == Some(depth) => return true,
            '(' => {
                depth += 1;
                last = Last::Operator;
            }
            ')' => {
                depth = depth.saturating_sub(1);
                last = Last::Operand;
            }
            ';' | '{' | '}' => {
                printing = None;
                last = Last::Operator;
            }
            // No awk continues a statement after an operand or a bare `print`, and some awk may
            // after anything else.
            '\n' if matches!(last, Last::Operand | Last::Print) => {
                printing = None;
                last = Last::Operator;
            }
            '+' | '-' if characters.peek() == Some(&character) => {
                characters.next();
                last = Last::Unclear;
            }
            ']' => last = Last::Operand,
            character if in_word(character) => {
                let mut word = String::from(character);
                while let Some(next) = characters.next_if(|&next| in_word(next)) {
                    word.push(next);
                }
                if ACTIONS.contains(&word.as_str()) {
                    return true;
                }
                last = match word.as_str() {
                    "print" | "printf" => {
                        printing = Some(depth);
                        Last::Print
                    }
                    "return" | "in" | "do" | "else" => Last::Operator,
                    // A keyword before a regular expression to gawk, and a name to the others.
                    "case" => Last::Unclear,
                    _ => Last::Operand,
                };
            }
            character if character.is_whitespace() => {}
            _ => last = Last::Operator,
        }
    }
    false
}

/// The kinds of token an awk program's next `/` or newline may follow, which decide what it
/// means.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Last {
    /// An operand, after which `/` divides and a newline ends the statement.
    Operand,
    /// `print` or `printf`, after which `/` starts a regular expression and a newline ends the
    /// statement.
    Print,
    /// An operator, another keyword or the start, after which `/` starts a regular expression.
    Operator,
    /// `++`, `--` or `case`, which may end an operand or start one.
    Unclear,
}

/// Returns whether a character belongs to an awk name, keyword or number.
fn in_word(character: char) -> bool {
    character.is_ascii_alphanumeric() || character == '_' || character == '.'
}

/// Skips an awk string after its opening quote, or returns `None` where it does not end on its
/// line, as no string does.
fn skip_string(characters: &mut Peekable<Chars<'_>>) -> Option<()> {
    loop {
        match characters.next()? {
            '\\' => {
                characters.next();
            }
            '"' => return Some(()),
            '\n' => return None,
            _ => {}
        }
    }
}

/// Skips an awk regular expression after its opening slash, or returns `None` where it does not
/// end on its line, as no regular expression does, so that a division taken for one is opaque.
fn skip_regex(characters: &mut Peekable<Chars<'_>>) -> Option<()> {
    loop {
        match characters.next()? {
            '\\' => {
                characters.next();
            }
            '/' => return Some(()),
            '[' => skip_bracket(characters)?,
            '\n' => return None,
            _ => {}
        }
    }
}

/// Skips a bracket expression in an awk regular expression after its `[`, with a leading `]`
/// and its `[:class:]`, `[.x.]` and `[=x=]` parts, or returns `None` where a `/` falls inside it,
/// which ends the expression to some builds and not to others.
fn skip_bracket(characters: &mut Peekable<Chars<'_>>) -> Option<()> {
    characters.next_if_eq(&'^');
    characters.next_if_eq(&']');
    loop {
        match characters.next()? {
            ']' => return Some(()),
            '/' | '\n' => return None,
            '[' if matches!(characters.peek(), Some(':' | '.' | '=')) => {
                let kind = characters.next()?;
                loop {
                    match characters.next()? {
                        '/' | '\n' => return None,
                        next if next == kind && characters.next_if_eq(&']').is_some() => break,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
}

fn opaque_awk(args: &[Arg]) -> Behavior {
    super::opaque(args, "an awk program that may run commands")
}
