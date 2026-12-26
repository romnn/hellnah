//! Models for `find` and `xargs`, which run other programs on paths they find or read.

use super::options::{Opt, Style, Syntax, Takes, both, long, parse, short};
use super::{Behavior, Child, ChildCwd, Invocation, Spawn, fallback_tree, literal, opaque};
use crate::execution::{Arg, EffectKind, Recursion, Stream};
use crate::pattern::Glob;
use crate::truth::Truth;

/// Returns the behavior of `find` or `xargs`, or `None` for another name.
pub(super) fn behavior(invocation: &Invocation<'_>) -> Option<Behavior> {
    match invocation.name {
        "find" => Some(find(invocation.args, invocation.stdin)),
        "xargs" => Some(xargs(invocation.args, invocation.stdin)),
        _ => None,
    }
}

/// Tests that take one value and may be false for any path.
const VALUE_TESTS: &str = "\
    -path -ipath -wholename -iwholename -regex -iregex -lname -ilname -type -xtype -user \
    -group -uid -gid -perm -size -mtime -atime -ctime -mmin -amin -cmin -inum -links -used \
    -fstype -context -newerat -newerBt -newerct -newermt";

/// Tests without a value that may be false for any path.
const PLAIN_TESTS: &str = "\
    -empty -executable -readable -writable -nouser -nogroup -false";

/// Words that are always true and change nothing about what is matched or done, so a start
/// point still matches after them; `-a` only spells the implicit `and`.
const ALWAYS_TRUE: &str = "\
    -true -a -and -print -print0 -ls -depth -d -mount -xdev -noleaf -ignore_readdir_race \
    -noignore_readdir_race -daystart -warn -nowarn";

/// Words that only change which paths are printed and how far the walk goes, but which paths
/// an action gets in ways the tests before it do not show.
const STEERING: &str = "! -not -o -or ( ) , -prune -quit";

fn listed(list: &str, word: &str) -> bool {
    list.split_whitespace().any(|listed| listed == word)
}

/// What the tests before an action say about one path.
#[derive(Clone, Debug)]
enum Test {
    /// `-name` or `-iname`, which can be checked against a start point's own name.
    Name { glob: Glob, fold: bool },
    /// Any other test, which may be true or false.
    Other,
}

/// What a find action does with each match.
enum Action {
    Delete,
    Exec(ExecAction),
}

/// One `-exec`-like action and the words up to its terminator.
struct ExecAction {
    words: Vec<Arg>,
    in_directory: bool,
    batch: bool,
}

/// What a find expression does.
struct Expression {
    /// Every test, in order.
    tests: Vec<Test>,
    /// Each action with how many of `tests` come before it.
    actions: Vec<(Action, usize)>,
    writes: Vec<Arg>,
    reads: Vec<Arg>,
    /// Whether the last `-maxdepth` keeps the walk at the start points.
    max_depth_zero: Truth,
    /// Whether the last `-mindepth` leaves the start points out.
    skips_start: Truth,
    /// Whether `-files0-from` replaces the start points.
    starts_from_file: bool,
    /// Whether `-follow` makes the walk follow symlinks, as `-L` does.
    follows_links: bool,
}

/// `find`, whose matches include each start point unless a test before the action rules it out.
///
/// Only literal start points and an expression of the tests and actions listed here are
/// modeled. Operators other than `and`, `-prune` and `-quit` are read when the expression runs
/// and writes nothing, and are opaque otherwise, as is any other word.
fn find(args: &[Arg], stdin: &Stream) -> Behavior {
    let mut index = 0;
    let mut follows_links = false;
    // Options before the start points.
    while let Some(Arg::Literal(text)) = args.get(index) {
        match text.as_str() {
            "-H" | "-P" => index += 1,
            "-L" => {
                follows_links = true;
                index += 1;
            }
            "-D" => index += 2,
            text if text.starts_with("-O") => index += 1,
            _ => break,
        }
    }
    // The expression starts at the first word that starts with `-` or is an operator.
    let mut starts = Vec::new();
    while let Some(arg) = args.get(index) {
        match arg {
            Arg::Literal(text) if text.starts_with('-') || matches!(text.as_str(), "(" | "!") => {
                break;
            }
            Arg::Unknown { .. } => {
                let reason = "a find start point or expression is not literal";
                return fallback_tree(args).running_words(args, reason);
            }
            other => starts.push(other.clone()),
        }
        index += 1;
    }
    let expression = match expression(args.get(index..).unwrap_or_default()) {
        Ok(expression) => expression,
        Err(reason) => return fallback_tree(args).running_words(args, reason),
    };
    let follows_links = follows_links || expression.follows_links;
    if expression.starts_from_file {
        starts = vec![Arg::unknown()];
    } else if starts.is_empty() {
        starts.push(literal("."));
    }
    let recursion = if expression.max_depth_zero == Truth::Yes {
        Recursion::No
    } else if follows_links {
        Recursion::Following
    } else {
        Recursion::Physical
    };
    // Whether an action runs depends on tests the model may misjudge, as `-maxdepth 0 -name`
    // does in a locale it does not follow, so only a search without one is complete.
    let other_changes = if expression.actions.is_empty() {
        Truth::No
    } else {
        Truth::Unknown
    };
    let mut behavior = Behavior {
        other_changes,
        ..Behavior::nothing()
    }
    .on_each(EffectKind::List, &starts, &recursion)
    .on_each(EffectKind::Write, &expression.writes, &Recursion::No)
    .on_each(EffectKind::Read, &expression.reads, &Recursion::No);
    for (action, before) in &expression.actions {
        let tests = expression.tests.get(..*before).unwrap_or_default();
        let matches = matches(&starts, tests, &expression, follows_links);
        match action {
            Action::Delete => {
                for found in &matches {
                    behavior = match found {
                        // A start point that may or may not match may or may not be deleted.
                        Arg::Unknown { prefix, .. } if !prefix.is_empty() => behavior.on_each_link(
                            EffectKind::Unknown,
                            [&literal(prefix)],
                            &Recursion::Physical,
                        ),
                        other => {
                            behavior.on_each_link(EffectKind::Delete, [other], &Recursion::Physical)
                        }
                    };
                }
            }
            Action::Exec(exec) => behavior
                .children
                .extend(exec_children(exec, &matches, stdin)),
        }
    }
    behavior
}

/// Returns what an action receives: each start point that matches, as an unknown word that
/// starts with its path when it may, and the paths below it.
fn matches(
    starts: &[Arg],
    tests: &[Test],
    expression: &Expression,
    follows_links: bool,
) -> Vec<Arg> {
    let mut matches = Vec::new();
    for start in starts {
        let Arg::Literal(text) = start else {
            matches.push(Arg::unknown());
            continue;
        };
        let name = start_name(text);
        let start_matches = tests
            .iter()
            .fold(expression.skips_start.not(), |result, test| {
                result.and(match test {
                    Test::Name { glob, fold } => Truth::from_bool(glob.matches(name, *fold)),
                    Test::Other => Truth::Unknown,
                })
            });
        match start_matches {
            Truth::Yes => matches.push(start.clone()),
            Truth::Unknown => matches.push(Arg::Unknown {
                prefix: text.clone(),
                one_word: false,
                edits: false,
            }),
            Truth::No => {}
        }
        if expression.max_depth_zero != Truth::Yes {
            // Through symlinks, a match below can be any path.
            matches.push(if follows_links {
                Arg::unknown()
            } else {
                Arg::Below { root: text.clone() }
            });
        }
    }
    matches
}

/// Returns the name `-name` tests for a start point: its last component, or itself for `/`.
fn start_name(text: &str) -> &str {
    let trimmed = text.trim_end_matches('/');
    if trimmed.is_empty() {
        return text;
    }
    trimmed.rsplit('/').next().unwrap_or(trimmed)
}

/// Returns whether a depth option's value is zero, from its literal decimal text.
fn is_zero(value: Option<&str>) -> Truth {
    match value {
        Some(text) if !text.is_empty() && text.chars().all(|digit| digit.is_ascii_digit()) => {
            Truth::from_bool(text.chars().all(|digit| digit == '0'))
        }
        Some(_) | None => Truth::Unknown,
    }
}

/// Reads a find expression, or returns why it cannot be modeled.
fn expression(args: &[Arg]) -> Result<Expression, &'static str> {
    let mut expression = Expression {
        tests: Vec::new(),
        actions: Vec::new(),
        writes: Vec::new(),
        reads: Vec::new(),
        max_depth_zero: Truth::No,
        skips_start: Truth::No,
        starts_from_file: false,
        follows_links: false,
    };
    let tests = &mut expression.tests;
    let mut steered = false;
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        index += 1;
        let Arg::Literal(text) = arg else {
            return Err("a find expression word is not literal");
        };
        let value = args.get(index);
        let literal_value = value.and_then(Arg::literal);
        match text.as_str() {
            "-delete" => expression.actions.push((Action::Delete, tests.len())),
            "-exec" | "-execdir" | "-ok" | "-okdir" => {
                let exec = exec_action(args, &mut index, text.ends_with("dir"));
                expression.actions.push((Action::Exec(exec), tests.len()));
            }
            "-name" | "-iname" => {
                let Some(pattern) = literal_value else {
                    return Err("a find pattern is not literal");
                };
                tests.push(match Glob::parse(pattern) {
                    Some(glob) => Test::Name {
                        glob,
                        fold: text == "-iname",
                    },
                    None => Test::Other,
                });
                index += 1;
            }
            "-maxdepth" => {
                expression.max_depth_zero = is_zero(literal_value);
                index += 1;
            }
            "-mindepth" => {
                expression.skips_start = is_zero(literal_value).not();
                index += 1;
            }
            "-follow" => expression.follows_links = true,
            // A test against a reference file reads it.
            "-newer" | "-anewer" | "-cnewer" | "-samefile" => {
                tests.push(Test::Other);
                expression.reads.extend(value.cloned());
                index += 1;
            }
            "-regextype" | "-printf" => index += 1,
            "-files0-from" => {
                expression.reads.extend(value.cloned());
                expression.starts_from_file = true;
                index += 1;
            }
            "-fprint" | "-fprint0" | "-fls" | "-fprintf" => {
                expression.writes.extend(value.cloned());
                index += if text == "-fprintf" { 2 } else { 1 };
            }
            text if listed(VALUE_TESTS, text) => {
                tests.push(Test::Other);
                index += 1;
            }
            text if listed(PLAIN_TESTS, text) => tests.push(Test::Other),
            text if listed(ALWAYS_TRUE, text) => {}
            text if listed(STEERING, text) => steered = true,
            _ => return Err("a find expression word is not modeled"),
        }
    }
    if steered && !(expression.actions.is_empty() && expression.writes.is_empty()) {
        return Err("a find expression with operators runs or writes");
    }
    Ok(expression)
}

/// Reads the words of an `-exec`-like action up to its `;`, or its `{} +` for a batch.
fn exec_action(args: &[Arg], index: &mut usize, in_directory: bool) -> ExecAction {
    let mut words = Vec::new();
    let mut batch = false;
    while let Some(word) = args.get(*index) {
        *index += 1;
        match word.literal() {
            Some(";") => break,
            Some("+") if words.last().and_then(Arg::literal) == Some("{}") => {
                batch = true;
                break;
            }
            _ => words.push(word.clone()),
        }
    }
    ExecAction {
        words,
        in_directory,
        batch,
    }
}

/// Builds the children of one `-exec`-like action.
fn exec_children(action: &ExecAction, matches: &[Arg], stdin: &Stream) -> Vec<Child> {
    let substitute = |found: &Arg| -> Vec<Arg> {
        action
            .words
            .iter()
            .map(|word| match word {
                Arg::Literal(text) if text == "{}" => found.clone(),
                Arg::Literal(text) if text.contains("{}") => Arg::unknown(),
                other => other.clone(),
            })
            .collect()
    };
    // `-execdir` runs from the directory holding each match, which for a start point is its
    // parent, and passes the match as `./name`.
    let in_directory = |found: &Arg| -> (Arg, ChildCwd) {
        match found {
            Arg::Literal(text) => {
                let trimmed = text.trim_end_matches('/');
                let (parent, name) = trimmed.rsplit_once('/').unwrap_or((".", trimmed));
                let parent = if parent.is_empty() { "/" } else { parent };
                (
                    literal(&format!("./{name}")),
                    ChildCwd::Dir(literal(parent)),
                )
            }
            Arg::Below { root } => (
                Arg::Below {
                    root: ".".to_owned(),
                },
                ChildCwd::Dir(Arg::Below { root: root.clone() }),
            ),
            Arg::Unknown { .. } | Arg::Pipe(_) => (Arg::unknown(), ChildCwd::Dir(Arg::unknown())),
        }
    };
    if action.batch && !action.in_directory {
        let mut argv: Vec<Arg> = action
            .words
            .iter()
            .take(action.words.len().saturating_sub(1))
            .cloned()
            .collect();
        argv.extend(matches.iter().cloned());
        return vec![Child::command(argv, stdin)];
    }
    matches
        .iter()
        .map(|found| {
            if action.in_directory {
                let (relative, cwd) = in_directory(found);
                Child::Command {
                    argv: substitute(&relative),
                    stdin: stdin.clone(),
                    spawn: Spawn {
                        cwd,
                        ..Spawn::INHERIT
                    },
                }
            } else {
                Child::command(substitute(found), stdin)
            }
        })
        .collect()
}

/// The most input xargs is modeled for, in bytes.
///
/// POSIX makes xargs's default command line at least `LINE_MAX` long, which is at least 2048
/// bytes, so a command and input within half of that run as one invocation everywhere, and
/// BSD's default limit of 5000 arguments is out of reach.
const MAX_XARGS_INPUT: usize = 1024;

/// `xargs`, which appends the words it reads from stdin to its command.
///
/// Literal input of at most [`MAX_XARGS_INPUT`] bytes with the command, read without `-0`, `-d`
/// or `-n`, makes one run of the command, or one per line with `-I`, with the words it holds.
/// Any other input makes runs of the command with unknown words appended, or in place of the
/// `-I` placeholder, the program word included.
/// An option the model does not list may change what runs, so it is opaque.
fn xargs(args: &[Arg], stdin: &Stream) -> Behavior {
    const OPTIONS: &[Opt] = &[
        short('I', Takes::Value),
        both('0', "null", Takes::Nothing),
        both('d', "delimiter", Takes::Value),
        both('n', "max-args", Takes::Value),
        both('P', "max-procs", Takes::Value),
        both('r', "no-run-if-empty", Takes::Nothing),
        both('t', "verbose", Takes::Nothing),
        both('x', "exit", Takes::Nothing),
        long("help", Takes::Nothing),
        long("version", Takes::Nothing),
    ];
    let parsed = parse(
        args,
        &Syntax {
            style: Style::Gnu,
            options: OPTIONS,
            stop_at_operand: true,
        },
    );
    if parsed.uncertain() {
        return opaque(args, "an xargs option is not modeled");
    }
    if parsed.has("help") || parsed.has("version") {
        return Behavior::nothing();
    }
    let mut command: Vec<Arg> = parsed.operands().into_iter().cloned().collect();
    if command.is_empty() {
        command.push(literal("echo"));
    }
    let command_length: Option<usize> = command
        .iter()
        .map(|word| word.literal().map(|text| text.len() + 1))
        .sum();
    let splits = parsed.has("null")
        || !parsed.values("delimiter").is_empty()
        || !parsed.values("max-args").is_empty();
    // Quotes and backslashes are xargs's own quoting, which this does not model.
    let input = match (stdin, command_length) {
        (Stream::Literal(text), Some(length))
            if !splits
                && !text.contains(['\'', '"', '\\'])
                && text.len() + length <= MAX_XARGS_INPUT =>
        {
            Some(text.as_str())
        }
        (Stream::Literal(_) | Stream::Unknown | Stream::Produced | Stream::Edits, _) => None,
    };
    let mut behavior = Behavior::wrapper(Vec::new());
    let Some(input) = input else {
        let words = match parsed.values("I").last() {
            Some(Arg::Literal(placeholder)) => command
                .into_iter()
                .map(|word| match word {
                    Arg::Literal(text) if text.contains(placeholder.as_str()) => Arg::unknown(),
                    other => other,
                })
                .collect(),
            Some(_) => return opaque(args, "the xargs placeholder is not literal"),
            None => {
                command.push(Arg::unknown());
                command
            }
        };
        behavior
            .children
            .push(Child::command(words, &Stream::Unknown));
        return behavior;
    };
    match parsed.values("I").last() {
        Some(Arg::Literal(placeholder)) => {
            let replace = |line: &str| -> Vec<Arg> {
                command
                    .iter()
                    .map(|word| match word {
                        Arg::Literal(text) => literal(&text.replace(placeholder, line)),
                        other => other.clone(),
                    })
                    .collect()
            };
            for line in input
                .lines()
                .map(str::trim_start)
                .filter(|line| !line.is_empty())
            {
                behavior
                    .children
                    .push(Child::command(replace(line), &Stream::Unknown));
            }
        }
        Some(_) => return opaque(args, "the xargs placeholder is not literal"),
        None => {
            command.extend(input.split_whitespace().map(literal));
            behavior
                .children
                .push(Child::command(command, &Stream::Unknown));
        }
    }
    behavior
}
