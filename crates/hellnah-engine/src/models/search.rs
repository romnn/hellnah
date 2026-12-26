//! Models for `grep` and `rg`, which read files and the trees below directories.
//!
//! An argv either model cannot read gets the fallback's unknown effects, each of which may reach
//! the tree below its path, since both programs can walk a tree.

use std::collections::BTreeSet;
use std::rc::Rc;

use super::files::{HELP, gnu, informational};
use super::options::{Item, Opt, Parsed, Reading, Style, Syntax, Takes, both, long, parse, short};
use super::{Behavior, Child, Invocation, fallback_tree, literal, unread_unless_given};
use crate::execution::{Arg, EffectKind, Recursion, Stream};
use crate::fs::{Filter, last_components};
use crate::pattern::Glob;

/// Returns the behavior of `grep` or `rg`, or `None` for another name.
pub(super) fn behavior(invocation: &Invocation<'_>) -> Option<Behavior> {
    match invocation.name {
        "grep" => Some(grep(invocation)),
        "rg" => Some(rg(invocation.args, invocation.exported)),
        _ => None,
    }
}

/// `grep`, which reads its files, recursively with `-r` or `-R`, hidden files included, and
/// its pattern and exclude files.
///
/// With `--include` or an `--exclude` option no file below is read for certain, and the ones they
/// skip surely are not; `-r` still follows no symlink below its operands.
/// With `POSIXLY_CORRECT` set, GNU grep's options end at the first operand.
fn grep(invocation: &Invocation<'_>) -> Behavior {
    const OPTIONS: &[Opt] = &[
        both('E', "extended-regexp", Takes::Nothing),
        both('F', "fixed-strings", Takes::Nothing).alias("fixed-regexp"),
        both('G', "basic-regexp", Takes::Nothing),
        both('P', "perl-regexp", Takes::Nothing),
        both('e', "regexp", Takes::Value),
        both('f', "file", Takes::Value),
        both('i', "ignore-case", Takes::Nothing),
        long("no-ignore-case", Takes::Nothing),
        both('v', "invert-match", Takes::Nothing),
        both('w', "word-regexp", Takes::Nothing),
        both('x', "line-regexp", Takes::Nothing),
        both('c', "count", Takes::Nothing),
        long("color", Takes::Optional).alias("colour"),
        both('L', "files-without-match", Takes::Nothing),
        both('l', "files-with-matches", Takes::Nothing),
        both('m', "max-count", Takes::Value),
        both('o', "only-matching", Takes::Nothing),
        both('q', "quiet", Takes::Nothing).alias("silent"),
        both('s', "no-messages", Takes::Nothing),
        both('b', "byte-offset", Takes::Nothing),
        both('H', "with-filename", Takes::Nothing),
        both('h', "no-filename", Takes::Nothing),
        long("label", Takes::Value),
        both('n', "line-number", Takes::Nothing),
        both('T', "initial-tab", Takes::Nothing),
        both('Z', "null", Takes::Nothing),
        both('z', "null-data", Takes::Nothing),
        both('a', "text", Takes::Nothing),
        short('I', Takes::Nothing),
        both('r', "recursive", Takes::Nothing),
        both('R', "dereference-recursive", Takes::Nothing),
        both('D', "devices", Takes::Value),
        long("include", Takes::Value),
        long("exclude", Takes::Value),
        long("exclude-from", Takes::Value),
        long("exclude-dir", Takes::Value),
        both('A', "after-context", Takes::Value),
        both('B', "before-context", Takes::Value),
        both('C', "context", Takes::Value),
        long("line-buffered", Takes::Nothing),
        HELP,
        both('V', "version", Takes::Nothing),
    ];
    let args = invocation.args;
    // getopt only asks whether the variable is set, whatever its value.
    let posix = |name: &String| name == "POSIXLY_CORRECT";
    let assigned = invocation.assigned.iter().any(posix);
    let syntax = Syntax {
        style: Style::Gnu,
        options: OPTIONS,
        stop_at_operand: assigned || invocation.exported.iter().any(posix),
    };
    let parsed = parse(args, &syntax);
    // The command may have set or unset `POSIXLY_CORRECT`, which the walk does not follow
    // into the environment, and such a call is opaque past this run anyway.
    let unknown_mode = invocation.environment_changed && !assigned;
    if parsed.uncertain() {
        // The options placed before the unknown word still count for `flag()`.
        return Behavior {
            options: if unknown_mode {
                Reading::Unknown
            } else {
                Reading::Known(vec![parsed])
            },
            ..fallback_tree(args)
        };
    }
    let behavior = if informational(&parsed) {
        super::asks_for_help(args)
    } else {
        grep_reads(&parsed)
    };
    let options = if unknown_mode {
        Reading::Unknown
    } else {
        Reading::Known(vec![parsed])
    };
    Behavior {
        options,
        ..behavior
    }
}

/// Returns what `grep` reads, given its argv as it reads it.
fn grep_reads(parsed: &Parsed) -> Behavior {
    let narrowed = ["include", "exclude", "exclude-from", "exclude-dir"]
        .iter()
        .any(|name| parsed.has(name));
    let recursion = match (parsed.has("R"), parsed.has("r"), narrowed) {
        (false, false, _) => Recursion::No,
        (true, _, true) => Recursion::Unknown,
        (true, _, false) => Recursion::Following,
        (false, true, true) => Recursion::Skipping(Rc::new(grep_filter(parsed))),
        (false, true, false) => Recursion::Physical,
    };
    let operands = parsed.operands();
    // The first operand is the pattern, unless `-e` or `-f` gave one.
    let has_pattern = !parsed.values("regexp").is_empty() || !parsed.values("file").is_empty();
    let mut files: Vec<Arg> = operands
        .into_iter()
        .skip(usize::from(!has_pattern))
        .filter(|operand| operand.literal() != Some("-"))
        .cloned()
        .collect();
    if files.is_empty() && recursion != Recursion::No {
        files.push(literal("."));
    }
    let mut pattern_files: Vec<&Arg> = parsed.values("file");
    pattern_files.extend(parsed.values("exclude-from"));
    Behavior::complete()
        .on_each(EffectKind::Read, &files, &recursion)
        .on_each(EffectKind::Read, pattern_files, &Recursion::No)
}

/// Returns what the options of `grep` leave out of the trees it searches.
///
/// A glob of unknown text may read or skip any file, and so may the ones a file holds, but a
/// directory only one of the known globs names is still skipped.
fn grep_filter(parsed: &Parsed) -> Filter {
    let files = parsed
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Flag { option, value, .. } if option.is("include") || option.is("exclude") => {
                let glob = value.as_ref().and_then(Arg::literal).and_then(Glob::parse);
                Some(glob.map(|glob| (option.is("include"), glob)))
            }
            _ => None,
        })
        .collect::<Option<_>>();
    Filter::Grep {
        files: files
            .filter(|_| !parsed.has("exclude-from"))
            .unwrap_or_default(),
        directories: parsed
            .values("exclude-dir")
            .into_iter()
            .filter_map(|glob| Glob::parse(glob.literal()?.trim_end_matches('/')))
            .collect(),
    }
}

/// The types of `rg` that take only the names these globs match; another may take a hidden one,
/// as `sh` takes `.env`.
const RG_TYPES: &[(&str, &[&str])] = &[
    ("go", &["*.go"]),
    ("js", &["*.cjs", "*.js", "*.jsx", "*.mjs", "*.vue"]),
    ("py", &["*.py", "*.pyi"]),
    ("rust", &["*.rs"]),
    ("ts", &["*.cts", "*.mts", "*.ts", "*.tsx"]),
];

/// Returns what `rg` leaves out of the trees it searches.
fn rg_filter(parsed: &Parsed, hidden: bool) -> Filter {
    let mut taken = Vec::new();
    for glob in parsed
        .values("glob")
        .into_iter()
        .chain(parsed.values("iglob"))
    {
        match glob.literal() {
            // One that starts with `!` leaves more out.
            Some(glob) if glob.starts_with('!') => {}
            Some(glob) => taken.extend(last_components(glob)),
            None => taken.push(Glob::any()),
        }
    }
    for name in parsed.values("type") {
        let known = RG_TYPES
            .iter()
            .find(|&&(known, _)| name.literal() == Some(known) && !parsed.has("type-add"));
        match known {
            Some((_, globs)) => taken.extend(globs.iter().filter_map(|glob| Glob::parse(glob))),
            None => taken.push(Glob::any()),
        }
    }
    let unread = parsed.has("ignore-file");
    let ignores = !unread
        && !parsed.has("unrestricted")
        && !parsed.items.iter().any(|item| {
            matches!(item, Item::Flag { option, .. } if option.names().any(|name| name.starts_with("no-ignore")))
        });
    Filter::Rg {
        hidden: !hidden && !unread,
        ignores,
        taken,
    }
}

/// The options of `rg` the model reads.
const RG_OPTIONS: &[Opt] = &[
    both('i', "ignore-case", Takes::Nothing),
    both('s', "case-sensitive", Takes::Nothing),
    both('S', "smart-case", Takes::Nothing),
    both('F', "fixed-strings", Takes::Nothing),
    both('w', "word-regexp", Takes::Nothing),
    both('x', "line-regexp", Takes::Nothing),
    both('v', "invert-match", Takes::Nothing),
    both('U', "multiline", Takes::Nothing),
    long("multiline-dotall", Takes::Nothing),
    both('P', "pcre2", Takes::Nothing),
    long("engine", Takes::Value),
    both('e', "regexp", Takes::Value),
    both('f', "file", Takes::Value),
    both('n', "line-number", Takes::Nothing),
    both('N', "no-line-number", Takes::Nothing),
    both('H', "with-filename", Takes::Nothing),
    both('I', "no-filename", Takes::Nothing),
    both('l', "files-with-matches", Takes::Nothing),
    long("files-without-match", Takes::Nothing),
    both('c', "count", Takes::Nothing),
    long("count-matches", Takes::Nothing),
    long("include-zero", Takes::Nothing),
    both('o', "only-matching", Takes::Nothing),
    both('q', "quiet", Takes::Nothing),
    both('b', "byte-offset", Takes::Nothing),
    long("column", Takes::Nothing),
    long("no-column", Takes::Nothing),
    long("heading", Takes::Nothing),
    long("no-heading", Takes::Nothing),
    both('p', "pretty", Takes::Nothing),
    long("vimgrep", Takes::Nothing),
    long("json", Takes::Nothing),
    long("trim", Takes::Nothing),
    both('0', "null", Takes::Nothing),
    long("null-data", Takes::Nothing),
    long("stats", Takes::Nothing),
    long("passthru", Takes::Nothing),
    both('a', "text", Takes::Nothing),
    long("binary", Takes::Nothing),
    long("crlf", Takes::Nothing),
    long("line-buffered", Takes::Nothing),
    long("block-buffered", Takes::Nothing),
    long("no-messages", Takes::Nothing),
    both('m', "max-count", Takes::Value),
    both('A', "after-context", Takes::Value),
    both('B', "before-context", Takes::Value),
    both('C', "context", Takes::Value),
    long("context-separator", Takes::Value),
    long("field-match-separator", Takes::Value),
    long("field-context-separator", Takes::Value),
    long("path-separator", Takes::Value),
    long("color", Takes::Value),
    long("colors", Takes::Value),
    both('r', "replace", Takes::Value),
    both('M', "max-columns", Takes::Value),
    long("max-columns-preview", Takes::Nothing),
    long("sort", Takes::Value),
    long("sortr", Takes::Value),
    both('j', "threads", Takes::Value),
    both('E', "encoding", Takes::Value),
    both('g', "glob", Takes::Value),
    long("iglob", Takes::Value),
    both('t', "type", Takes::Value),
    both('T', "type-not", Takes::Value),
    long("type-add", Takes::Value),
    both('d', "max-depth", Takes::Value),
    long("max-filesize", Takes::Value),
    long("hidden", Takes::Nothing),
    short('.', Takes::Nothing),
    both('u', "unrestricted", Takes::Nothing),
    long("no-ignore", Takes::Nothing),
    long("no-ignore-dot", Takes::Nothing),
    long("no-ignore-exclude", Takes::Nothing),
    long("no-ignore-files", Takes::Nothing),
    long("no-ignore-global", Takes::Nothing),
    long("no-ignore-parent", Takes::Nothing),
    long("no-ignore-vcs", Takes::Nothing),
    long("no-require-git", Takes::Nothing),
    long("ignore-file", Takes::Value),
    long("ignore-file-case-insensitive", Takes::Nothing),
    both('L', "follow", Takes::Nothing),
    long("one-file-system", Takes::Nothing),
    long("files", Takes::Nothing),
    long("pre", Takes::Value),
    long("no-config", Takes::Nothing),
    long("type-list", Takes::Nothing),
    long("pcre2-version", Takes::Nothing),
    both('h', "help", Takes::Nothing),
    both('V', "version", Takes::Nothing),
];

/// `rg`, which reads the files it is given and every file below the directories it is given,
/// or below the working directory when it is given none.
///
/// rg skips hidden files unless an ignore file, a glob or a type lets it search one, as `!.env` in
/// `.ignore` does, so a file below is read for certain only when `--hidden`, `-.` or `-uu` makes
/// rg search hidden files and no glob, type or depth option narrows the search. It follows a
/// symlink below only with `-L`.
/// `--pre` runs its command on every file searched.
/// The last of `--files`, `--type-list` and the options that pick a kind of search, such as
/// `--count`, sets rg's mode, so with both it may search.
/// A configuration file that `RIPGREP_CONFIG_PATH` names can add any option, so it makes the
/// run opaque, while `--pre-glob`, `--search-zip` and every option the model does not list
/// make its effects unknown, and the run opaque beside `--pre` or `--hostname-bin`, which name a
/// program.
fn rg(args: &[Arg], exported: &BTreeSet<String>) -> Behavior {
    const SEARCHES: &[&str] = &[
        "count",
        "count-matches",
        "files-with-matches",
        "files-without-match",
        "json",
    ];
    let Some(parsed) = gnu(args, RG_OPTIONS) else {
        return Behavior {
            effects: fallback_tree(args).effects,
            ..unread_unless_given(args, &["--pre", "--hostname-bin"])
        };
    };
    let listing = parsed.has("files");
    let types = parsed.has("type-list");
    let search = SEARCHES.iter().any(|name| parsed.has(name));
    if informational(&parsed) || (types && !listing && !search) || parsed.has("pcre2-version") {
        return super::asks_for_help(args);
    }
    let searches = search || (!listing && !types);
    if exported.contains("RIPGREP_CONFIG_PATH") && !parsed.has("no-config") {
        return fallback_tree(args)
            .running_words(args, "rg reads options from RIPGREP_CONFIG_PATH");
    }
    // The first operand is the pattern, unless `-e`, `-f` or `--files` stands for it.
    let has_pattern =
        listing || !parsed.values("regexp").is_empty() || !parsed.values("file").is_empty();
    let mut roots: Vec<Arg> = parsed
        .operands()
        .into_iter()
        .skip(usize::from(!has_pattern))
        .cloned()
        .collect();
    if roots.is_empty() {
        roots.push(literal("."));
    }
    // `-` is stdin.
    roots.retain(|root| root.literal() != Some("-"));
    let hidden = parsed.has("hidden") || parsed.has(".") || parsed.count("unrestricted") >= 2;
    let narrowed = [
        "glob",
        "iglob",
        "type",
        "type-not",
        "max-depth",
        "max-filesize",
    ]
    .iter()
    .any(|name| parsed.has(name));
    let recursion = match (parsed.has("follow"), hidden && !narrowed) {
        (true, true) => Recursion::Following,
        (true, false) => Recursion::Unknown,
        (false, true) => Recursion::Physical,
        (false, false) => Recursion::Skipping(Rc::new(rg_filter(&parsed, hidden))),
    };
    let mut read_files = parsed.values("file");
    read_files.extend(parsed.values("ignore-file"));
    let mut behavior = Behavior::complete();
    if listing {
        behavior = behavior.on_each(EffectKind::List, &roots, &recursion);
    }
    if searches {
        behavior = behavior.on_each(EffectKind::Read, &roots, &recursion);
    }
    behavior = behavior.on_each(EffectKind::Read, read_files, &Recursion::No);
    if let Some(&command) = parsed.values("pre").last()
        && searches
    {
        behavior.children = roots
            .iter()
            .map(|root| {
                let file = match root {
                    Arg::Literal(root) => Arg::Below { root: root.clone() },
                    other => other.clone(),
                };
                Child::command(vec![command.clone(), file], &Stream::Unknown)
            })
            .collect();
    }
    behavior
}
