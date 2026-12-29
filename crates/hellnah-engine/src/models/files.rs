//! Models for builtins that only print or test, and for programs whose file effects they spell
//! out exactly: `rm`, `cat`, `ls`, `cp`, `mv`, `ln`, `tee` and `touch`.
//!
//! `rm`, `cat` and `ls` take only switches, so every word with a dash is one, and a word whose
//! text is unknown may be several switches.
//! The others list the options they read, those GNU and BSD share or GNU alone has; any other
//! option, or a word that may be one, leaves the argv to the fallback.

use super::options::{Opt, Parsed, Style, Syntax, Takes, both, long, parse, short};
use super::{
    BSD_TOOLS, Behavior, Invocation, Link, Output, climbs_after_a_name, fallback, join, literal,
};
use crate::execution::{Arg, EffectKind, Operation, Recursion, Stream};
use crate::truth::Truth;

/// Returns the behavior of a file program, or `None` when the name is not one.
pub(super) fn behavior(invocation: &Invocation<'_>) -> Option<Behavior> {
    let args = invocation.args;
    let behavior = match invocation.name {
        "test" => test(args),
        "[" => match args {
            [words @ .., Arg::Literal(end)] if end == "]" => test(words),
            _ => test(args),
        },
        name if is_plain_builtin(name) => Behavior::complete(),
        // `printf -v` and `%n` set variables, and `exit` and `shift` change the shell.
        "printf" | "exit" | "shift" => Behavior::nothing(),
        "echo" => echo(args),
        "rm" => rm(args),
        "cat" => cat(args, invocation.stdin),
        "ls" => ls(args),
        "cp" => cp(args),
        "mv" => mv(args),
        "ln" => ln(args),
        "tee" => tee(args, invocation.stdin),
        "touch" => touch(args),
        _ => return None,
    };
    Some(behavior)
}

/// Returns whether a name is a shell builtin that only prints or tests.
fn is_plain_builtin(name: &str) -> bool {
    matches!(name, "true" | "false" | ":" | "pwd")
}

/// `test`, which only compares text and looks files up, but for operators that evaluate their
/// operand and so may run code, as `-v` does an array subscript.
fn test(words: &[Arg]) -> Behavior {
    if only_tests(words) {
        Behavior::complete()
    } else {
        Behavior::nothing()
    }
}

/// Returns whether a test evaluates none of its words, whatever the unknown ones hold.
///
/// POSIX tells the operator of up to three words from its place, so an unknown word elsewhere is
/// an operand.
fn only_tests(words: &[Arg]) -> bool {
    /// Unary operators that take text or a path; zsh's `-t` evaluates its operand.
    const UNARY: &[&str] = &[
        "-n", "-z", "-e", "-f", "-d", "-r", "-w", "-x", "-s", "-L", "-h",
    ];
    /// Binary operators, of which the numeric ones reject what is no number.
    const BINARY: &[&str] = &[
        "=", "==", "!=", "<", ">", "-eq", "-ne", "-lt", "-le", "-gt", "-ge",
    ];
    let is = |word: &Arg, operators: &[&str]| {
        word.literal().is_some_and(|text| operators.contains(&text))
    };
    match words {
        [left, operator, right] if is(operator, BINARY) => {
            left.is_one_word() && right.is_one_word()
        }
        [not, rest @ ..] if is(not, &["!"]) && rest.len() <= 3 => only_tests(rest),
        [operator, operand] if is(operator, UNARY) => operand.is_one_word(),
        [word] => word.is_one_word(),
        _ => words
            .iter()
            .all(|word| word.literal().is_some_and(|text| text != "-v")),
    }
}

/// Reads an argv with GNU conventions, or `None` when the reading is uncertain or asks only for
/// help or the version, which runs nothing.
pub(super) fn gnu(args: &[Arg], options: &'static [Opt]) -> Option<Parsed> {
    let parsed = parse(
        args,
        &Syntax {
            style: Style::Gnu,
            options,
            stop_at_operand: false,
        },
    );
    (!parsed.uncertain()).then_some(parsed)
}

/// Returns whether the argv only asks for help or the version.
pub(super) fn informational(parsed: &Parsed) -> bool {
    parsed.has("help") || parsed.has("version")
}

/// `echo`, whose output is known when every word is.
///
/// Backslashes are escapes to dash's and zsh's `echo` and literal to bash's, and only `-n` is
/// a flag to every one, so anything else makes the output unknown.
fn echo(args: &[Arg]) -> Behavior {
    let (newline, words) = match args.split_first() {
        Some((Arg::Literal(flag), rest)) if flag == "-n" => (false, rest),
        _ => (true, args),
    };
    let texts: Option<Vec<&str>> = words.iter().map(Arg::literal).collect();
    let stdout = match texts {
        Some(texts)
            if !texts
                .iter()
                .any(|text| text.contains('\\') || text.starts_with('-')) =>
        {
            let mut output = texts.join(" ");
            if newline {
                output.push('\n');
            }
            Stream::Literal(output)
        }
        Some(_) | None => Stream::Unknown,
    };
    Behavior {
        stdout: Output::Stream(stdout),
        ..Behavior::complete()
    }
}

pub(super) const HELP: Opt = long("help", Takes::Nothing);
pub(super) const VERSION: Opt = long("version", Takes::Nothing);

/// The argv of a program whose options are all switches, split into switches and operands.
struct Switches {
    /// Bundles of short switches without the dash, such as `rf`.
    short: Vec<String>,
    /// Long switches without the dashes, such as `recursive`.
    long: Vec<String>,
    operands: Vec<Arg>,
    /// Whether a word whose text is unknown may be a switch too.
    unknown: bool,
}

impl Switches {
    fn of(args: &[Arg]) -> Self {
        let mut switches = Self {
            short: Vec::new(),
            long: Vec::new(),
            operands: Vec::new(),
            unknown: false,
        };
        let mut ended = false;
        for arg in args {
            match arg {
                Arg::Literal(text) if !ended && text == "--" => ended = true,
                Arg::Literal(text) if !ended && text.starts_with("--") => {
                    switches
                        .long
                        .push(text.get(2..).unwrap_or_default().to_owned());
                }
                Arg::Literal(text) if !ended && text.len() > 1 && text.starts_with('-') => {
                    switches
                        .short
                        .push(text.get(1..).unwrap_or_default().to_owned());
                }
                Arg::Unknown { .. } if !ended => {
                    switches.unknown = true;
                    switches.operands.push(Arg::unknown());
                }
                other => switches.operands.push(other.clone()),
            }
        }
        switches
    }

    /// Returns whether one of `letters` or an abbreviation of `long` was given, unknown when a
    /// word may be one.
    fn has(&self, letters: &[char], long: &str) -> Truth {
        let given = self.short.iter().any(|bundle| bundle.contains(letters))
            || self.long.iter().any(|word| long.starts_with(word.as_str()));
        if given {
            Truth::Yes
        } else if self.unknown {
            Truth::Unknown
        } else {
            Truth::No
        }
    }
}

/// `rm`, which deletes each operand, recursively with `-r`.
fn rm(args: &[Arg]) -> Behavior {
    let switches = Switches::of(args);
    let recursion = match switches.has(&['r', 'R'], "recursive") {
        Truth::Yes => Recursion::Physical,
        Truth::Unknown => Recursion::Unknown,
        Truth::No => Recursion::No,
    };
    let mut behavior =
        Behavior::nothing().on_each_link(EffectKind::Delete, &switches.operands, &recursion);
    // With `-f` and no switch but these, rm prompts for nothing and succeeds only where it
    // removed each path or found none, as far as the kernel reaches the path as written: a `..`
    // after a name may climb out of one that is not there.
    let removes = !switches.unknown
        && switches.has(&['f'], "force") == Truth::Yes
        && switches
            .short
            .iter()
            .all(|bundle| bundle.chars().all(|c| "rRfv".contains(c)))
        && switches
            .long
            .iter()
            .all(|name| ["recursive", "force", "verbose"].contains(&name.as_str()));
    for effect in &mut behavior.effects {
        if removes
            && effect
                .path
                .literal()
                .is_some_and(|path| !climbs_after_a_name(path))
        {
            effect.operation = Operation::Remove;
        }
    }
    behavior
}

/// `cat`, which reads each file and, without switches, passes a lone stdin through.
fn cat(args: &[Arg], stdin: &Stream) -> Behavior {
    let switches = Switches::of(args);
    let files: Vec<&Arg> = switches
        .operands
        .iter()
        .filter(|operand| operand.literal() != Some("-"))
        .collect();
    let stdout = if files.is_empty() && switches.short.is_empty() && switches.long.is_empty() {
        stdin.clone()
    } else {
        Stream::Unknown
    };
    Behavior {
        stdout: Output::Stream(stdout),
        ..Behavior::complete().on_each(EffectKind::Read, files, &Recursion::No)
    }
}

/// `ls`, which lists each operand, or the working directory.
///
/// A word that an option takes as its value is listed too, which only lists more.
/// `ls -d` prints the one path it gets, while the order of several depends on the locale.
fn ls(args: &[Arg]) -> Behavior {
    let switches = Switches::of(args);
    let recursion = match switches.has(&['R'], "recursive") {
        Truth::Yes => Recursion::Physical,
        Truth::Unknown => Recursion::Unknown,
        Truth::No => Recursion::No,
    };
    let mut operands = switches.operands;
    if operands.is_empty() {
        operands.push(literal("."));
    }
    let stdout = match args {
        [flag, Arg::Literal(path)] if flag.literal() == Some("-d") && !path.starts_with('-') => {
            Output::Path(path.clone())
        }
        _ => Output::Stream(Stream::Unknown),
    };
    Behavior {
        stdout,
        ..Behavior::complete().on_each(EffectKind::List, &operands, &recursion)
    }
}

/// `cp`, which reads each source and writes the target.
///
/// Without the filesystem the model cannot tell whether the destination is a directory, so
/// it writes both the destination and the name each source takes inside it; one of them is
/// what `cp` writes, through any symlink already there.
/// A recursive copy reads the tree below each source and writes paths below the target, which only
/// the source knows.
/// A copy that builds other paths, as with `--parents`, is left to the fallback.
fn cp(args: &[Arg]) -> Behavior {
    const OPTIONS: &[Opt] = &[
        long("backup", Takes::Optional),
        short('b', Takes::Nothing),
        long("debug", Takes::Nothing),
        both('f', "force", Takes::Nothing),
        both('i', "interactive", Takes::Nothing),
        short('H', Takes::Nothing),
        both('l', "link", Takes::Nothing),
        both('L', "dereference", Takes::Nothing),
        both('n', "no-clobber", Takes::Nothing),
        both('P', "no-dereference", Takes::Nothing),
        both('R', "recursive", Takes::Nothing),
        short('r', Takes::Nothing),
        both('a', "archive", Takes::Nothing),
        short('p', Takes::Nothing),
        long("preserve", Takes::Optional),
        long("no-preserve", Takes::Value),
        long("remove-destination", Takes::Nothing),
        long("sparse", Takes::Value),
        long("strip-trailing-slashes", Takes::Nothing),
        both('s', "symbolic-link", Takes::Nothing),
        both('S', "suffix", Takes::Value),
        both('t', "target-directory", Takes::Value),
        both('T', "no-target-directory", Takes::Nothing),
        // `-u` takes no value; only `--update` takes one, attached.
        short('u', Takes::Nothing),
        long("update", Takes::Optional),
        both('v', "verbose", Takes::Nothing),
        both('x', "one-file-system", Takes::Nothing),
        HELP,
        VERSION,
    ];
    let Some(parsed) = gnu(args, OPTIONS) else {
        return fallback(args);
    };
    if informational(&parsed) {
        return super::asks_for_help(args);
    }
    let recursive = ["recursive", "r", "archive"]
        .iter()
        .any(|name| parsed.has(name));
    let (sources, targets, inside) = landings(&parsed);
    if recursive {
        // BSD's `cp -r` follows links, and its `-R` and `-a` do not.
        let follows = parsed.has("dereference") || (BSD_TOOLS && parsed.has("r"));
        let behavior = backups(&parsed);
        let behavior = if follows {
            behavior.on_each(EffectKind::Read, &sources, &Recursion::Following)
        } else if parsed.has("H") {
            behavior.on_each(EffectKind::Read, &sources, &Recursion::Physical)
        } else {
            behavior.on_each_link(EffectKind::Read, &sources, &Recursion::Physical)
        };
        // The names inside a destination are below it, and only `-t` gives nothing but names.
        let roots = if parsed.has("target-directory") {
            targets.len()
        } else {
            1
        };
        let trees: Vec<Arg> = targets.iter().take(roots).map(below).collect();
        // The copy enters a target that is a link to a directory, and may write through links that
        // the target has below it.
        let behavior = behavior
            .on_each_link(EffectKind::Write, &trees, &Recursion::No)
            .on_each(EffectKind::Write, &targets, &Recursion::Unknown);
        return land_inside(behavior, inside);
    }
    let behavior = backups(&parsed).on_each(EffectKind::Read, &sources, &Recursion::No);
    // These replace the name rather than writing through it.
    let replaces = backs_up(&parsed)
        || ["remove-destination", "link", "symbolic-link"]
            .iter()
            .any(|name| parsed.has(name));
    let behavior = if replaces {
        behavior.on_each_link(EffectKind::Write, &targets, &Recursion::No)
    } else {
        behavior.on_each(EffectKind::Write, &targets, &Recursion::No)
    };
    land_inside(behavior, inside)
}

/// Marks the last `count` effects as landing inside a destination
/// ([`super::EffectSpec::inside`]).
fn land_inside(mut behavior: Behavior, count: usize) -> Behavior {
    for effect in behavior.effects.iter_mut().rev().take(count) {
        effect.inside = true;
    }
    behavior
}

/// Returns what `cp`, `mv` or `ln` does before its landings: back up a file it replaces, unless
/// the last `--backup` is `none` or `off`, even with `-b` or `--suffix`, under a name the backup mode and
/// `SIMPLE_BACKUP_SUFFIX` decide, which the model does not follow, so the backup's path is
/// unknown.
fn backups(parsed: &Parsed) -> Behavior {
    let backup = Arg::unknown();
    Behavior::nothing().on_each(
        EffectKind::Write,
        backs_up(parsed).then_some(&backup),
        &Recursion::No,
    )
}

/// Returns whether `cp`, `mv` or `ln` backs up a file it replaces.
fn backs_up(parsed: &Parsed) -> bool {
    let disabled = parsed
        .values("backup")
        .last()
        .and_then(|control| control.literal())
        .is_some_and(turns_backups_off);
    !disabled && (parsed.has("backup") || parsed.has("b") || !parsed.values("suffix").is_empty())
}

/// Returns whether a `--backup` control turns backups off, as GNU reads it: by its name, or by
/// a start that only the names meaning the same take.
fn turns_backups_off(control: &str) -> bool {
    /// Each control's names, `none` and `off` turning backups off.
    const CONTROLS: [&[&str]; 4] = [
        &["none", "off"],
        &["numbered", "t"],
        &["existing", "nil"],
        &["simple", "never"],
    ];
    let matching: Vec<usize> = CONTROLS
        .iter()
        .enumerate()
        .filter(|(_, names)| names.iter().any(|name| name.starts_with(control)))
        .map(|(index, _)| index)
        .collect();
    let exact = CONTROLS.iter().position(|names| names.contains(&control));
    match exact {
        Some(index) => index == 0,
        None => matching == [0],
    }
}

/// Returns the sources of `cp`, `mv` or `ln`, the paths they may land on, and how many of the
/// last of those are names inside a destination: inside the `-t` directory, or the last operand
/// and, unless `-T`, the name each source takes inside it.
fn landings(parsed: &Parsed) -> (Vec<Arg>, Vec<Arg>, usize) {
    let mut sources: Vec<Arg> = parsed.operands().into_iter().cloned().collect();
    if let Some(&directory) = parsed.values("target-directory").last() {
        let targets: Vec<Arg> = sources
            .iter()
            .map(|source| inside(directory, source))
            .collect();
        let count = targets.len();
        return (sources, targets, count);
    }
    let Some(destination) = sources.pop() else {
        return (Vec::new(), Vec::new(), 0);
    };
    let mut targets = vec![destination.clone()];
    if !parsed.has("no-target-directory") {
        targets.extend(sources.iter().map(|source| inside(&destination, source)));
    }
    let count = targets.len() - 1;
    (sources, targets, count)
}

/// Returns some path at or below `target`.
fn below(target: &Arg) -> Arg {
    target.literal().map_or_else(
        || target.clone(),
        |root| Arg::Below {
            root: root.to_owned(),
        },
    )
}

/// `mv`, which deletes each source and writes where it lands, with the tree below a
/// directory, acting on a symlink itself.
fn mv(args: &[Arg]) -> Behavior {
    const OPTIONS: &[Opt] = &[
        long("backup", Takes::Optional),
        short('b', Takes::Nothing),
        both('f', "force", Takes::Nothing),
        both('i', "interactive", Takes::Nothing),
        both('n', "no-clobber", Takes::Nothing),
        long("strip-trailing-slashes", Takes::Nothing),
        both('S', "suffix", Takes::Value),
        both('t', "target-directory", Takes::Value),
        both('T', "no-target-directory", Takes::Nothing),
        // `-u` takes no value; only `--update` takes one, attached.
        short('u', Takes::Nothing),
        long("update", Takes::Optional),
        both('v', "verbose", Takes::Nothing),
        HELP,
        VERSION,
    ];
    let Some(parsed) = gnu(args, OPTIONS) else {
        return fallback(args);
    };
    if informational(&parsed) {
        return super::asks_for_help(args);
    }
    let (sources, targets, inside) = landings(&parsed);
    let behavior = backups(&parsed)
        .on_each_link(EffectKind::Delete, &sources, &Recursion::Physical)
        .on_each_link(EffectKind::Write, &targets, &Recursion::Physical);
    land_inside(behavior, inside)
}

/// `ln`, which writes each link it makes and leaves the target alone.
///
/// A symbolic link is known to later commands where the walk can tell its path: always under
/// `-t`, `-T`, a lone target or several targets, and for `ln TARGET LINK` only where `LINK`
/// is not a directory to enter.
fn ln(args: &[Arg]) -> Behavior {
    const OPTIONS: &[Opt] = &[
        long("backup", Takes::Optional),
        short('b', Takes::Nothing),
        both('f', "force", Takes::Nothing),
        both('i', "interactive", Takes::Nothing),
        both('L', "logical", Takes::Nothing),
        both('n', "no-dereference", Takes::Nothing),
        both('P', "physical", Takes::Nothing),
        both('r', "relative", Takes::Nothing),
        both('s', "symbolic", Takes::Nothing),
        both('S', "suffix", Takes::Value),
        both('t', "target-directory", Takes::Value),
        both('T', "no-target-directory", Takes::Nothing),
        both('v', "verbose", Takes::Nothing),
        HELP,
        VERSION,
    ];
    let Some(parsed) = gnu(args, OPTIONS) else {
        return fallback(args);
    };
    if informational(&parsed) {
        return super::asks_for_help(args);
    }
    let operands = parsed.operands();
    let into_named = !parsed.values("target-directory").is_empty();
    let alone = operands.len() == 1 && !into_named;
    let (sources, targets, inside_count) = if alone {
        let sources: Vec<Arg> = operands.into_iter().cloned().collect();
        let targets = sources
            .iter()
            .map(|source| inside(&literal("."), source))
            .collect();
        (sources, targets, 0)
    } else {
        landings(&parsed)
    };
    let mut behavior = land_inside(
        backups(&parsed).on_each_link(EffectKind::Write, &targets, &Recursion::No),
        inside_count,
    );
    if !parsed.has("symbolic") {
        return behavior;
    }
    // Several targets land inside the last operand, which comes first among the paths.
    let skip = usize::from(!into_named && sources.len() > 1);
    // `ln TARGET LINK` enters `LINK` when that is a directory, so only there the path is a guess.
    let exact = alone || into_named || sources.len() > 1 || parsed.has("no-target-directory");
    let replaces_symlink = parsed.has("force") && (exact || parsed.has("no-dereference"));
    for (source, path) in sources.iter().zip(targets.iter().skip(skip)) {
        // `-r` rewrites a relative target against the link's directory.
        if let Some(target) = source.literal()
            && (!parsed.has("relative") || target.starts_with('/'))
        {
            behavior.links.push(Link {
                path: path.clone(),
                target: target.to_owned(),
                replaces_symlink,
            });
        }
    }
    behavior
}

/// `tee`, which writes each file it names, appending or not, and passes its input on.
fn tee(args: &[Arg], stdin: &Stream) -> Behavior {
    const OPTIONS: &[Opt] = &[
        both('a', "append", Takes::Nothing),
        both('i', "ignore-interrupts", Takes::Nothing),
        short('p', Takes::Nothing),
        long("output-error", Takes::Optional),
        HELP,
        VERSION,
    ];
    let Some(parsed) = gnu(args, OPTIONS) else {
        return fallback(args);
    };
    if informational(&parsed) {
        return super::asks_for_help(args);
    }
    Behavior {
        stdout: Output::Stream(stdin.clone()),
        ..Behavior::nothing()
    }
    .on_each_operation(EffectKind::Write, Operation::Open, parsed.operands())
}

/// `touch FILE...`, which sets each file's times, creating an absent one as a regular file
/// unless `-c` is given, and reads them from the `-r` file.
///
/// `-h`, which sets a symlink's own times, and the operand `-`, which GNU applies to standard
/// output, are left to the fallback.
fn touch(args: &[Arg]) -> Behavior {
    const OPTIONS: &[Opt] = &[
        short('a', Takes::Nothing),
        short('m', Takes::Nothing),
        short('f', Takes::Nothing),
        both('c', "no-create", Takes::Nothing),
        both('h', "no-dereference", Takes::Nothing),
        both('d', "date", Takes::Value),
        both('r', "reference", Takes::Value),
        short('t', Takes::Value),
        long("time", Takes::Value),
        HELP,
        VERSION,
    ];
    let Some(parsed) = gnu(args, OPTIONS) else {
        return fallback(args);
    };
    if informational(&parsed) {
        return super::asks_for_help(args);
    }
    let operands = parsed.operands();
    if parsed.has("no-dereference")
        || operands
            .iter()
            .any(|operand| operand.literal() == Some("-"))
    {
        return fallback(args);
    }
    Behavior::nothing()
        .on_each(EffectKind::Read, parsed.values("reference"), &Recursion::No)
        .on_each_operation(EffectKind::Write, Operation::Touch, operands)
}

/// Returns the path a source takes inside a destination directory.
fn inside(directory: &Arg, source: &Arg) -> Arg {
    match source {
        Arg::Literal(text) => {
            let name = text
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or_default();
            join(directory, &literal(name))
        }
        Arg::Unknown { .. } | Arg::Below { .. } | Arg::Pipe(_) => Arg::unknown(),
    }
}
