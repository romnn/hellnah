//! git: force pushes, hard resets and the other ways to discard work.
//!
//! A fact is `no` only where the argv decides it whatever git's configuration says.
//! Where configuration can decide it, as for a `git push` of a refspec without a colon, it is
//! unknown.
//! Every subcommand's operands get the fallback's unknown effects, relative to `-C`, except
//! for the `git config` forms whose only effect is on the file `--file` names.

use super::options::{Opt, Parsed, Style, Syntax, Takes, both, long, parse, short};
use super::{Behavior, Child, fallback, join, literal};
use crate::execution::{Arg, EffectKind, Recursion, Subcommand};
use crate::truth::Truth;

/// Returns the facts a git subcommand defines.
pub(super) fn facts(subcommand: &[String]) -> &'static [&'static str] {
    match subcommand.first().map(String::as_str) {
        Some("push") => &["force", "force_with_lease"],
        Some("reset") => &["hard"],
        Some("checkout" | "checkout-index" | "restore" | "switch") => &["discards_changes"],
        Some("clean") => &["force"],
        Some(_) | None => &[],
    }
}

/// git's own commands, which no alias can hide; any other name may be an alias or a program on
/// `PATH`, which can run anything.
const COMMANDS: &str = "\
    add am annotate apply archive bisect blame branch bundle cat-file check-attr \
    check-ignore check-mailmap check-ref-format checkout checkout-index cherry cherry-pick \
    clean clone commit config count-objects describe diff diff-files diff-index diff-tree \
    fetch for-each-ref format-patch fsck gc grep hash-object help init log ls-files \
    ls-remote ls-tree merge merge-base mv name-rev notes pull push range-diff rebase reflog \
    remote reset restore rev-list rev-parse revert rm shortlog show show-branch show-ref \
    sparse-checkout stash status submodule switch symbolic-ref tag update-index update-ref \
    var version worktree write-tree";

pub(super) fn behavior(args: &[Arg]) -> Behavior {
    let mut cwd: Option<Arg> = None;
    let mut repository_paths = Vec::new();
    let mut opaque = None;
    let mut index = 0;
    // git's own options before the subcommand, which it reads by exact name.
    let command = loop {
        let Some(arg) = args.get(index) else {
            return Behavior::nothing();
        };
        index += 1;
        let Arg::Literal(text) = arg else {
            return Behavior::unknown(Subcommand::Partial(Vec::new()), &[], args);
        };
        let (name, attached) = match text.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value)),
            _ => (text.as_str(), None),
        };
        // A word whose text is unknown may be several, so the subcommand may come later.
        let mut value = || -> Option<Arg> {
            let value = attached.map(literal).or_else(|| {
                let next = args.get(index).cloned();
                index += 1;
                next
            });
            value.filter(|value| !matches!(value, Arg::Unknown { .. }))
        };
        match name {
            "-C" => {
                let Some(directory) = value() else {
                    return Behavior::unknown(Subcommand::Partial(Vec::new()), &[], args);
                };
                cwd = Some(match &cwd {
                    Some(outer) => join(outer, &directory),
                    None => directory,
                });
            }
            // Configuration from the command line can name programs to run, such as a pager.
            "-c" | "--config-env" | "--exec-path" => {
                opaque = Some("git runs with configuration or programs from its command line");
                if value().is_none() {
                    return Behavior::unknown(Subcommand::Partial(Vec::new()), &[], args);
                }
            }
            "--git-dir" | "--work-tree" | "--namespace" | "--super-prefix" | "--attr-source"
            | "--list-cmds" => {
                let Some(path) = value() else {
                    return Behavior::unknown(Subcommand::Partial(Vec::new()), &[], args);
                };
                if matches!(name, "--git-dir" | "--work-tree") {
                    repository_paths.push(path);
                }
            }
            "-p"
            | "--paginate"
            | "-P"
            | "--no-pager"
            | "--bare"
            | "--no-replace-objects"
            | "--no-lazy-fetch"
            | "--no-optional-locks"
            | "--no-advice"
            | "--literal-pathspecs"
            | "--glob-pathspecs"
            | "--noglob-pathspecs"
            | "--icase-pathspecs" => {}
            "-v" | "--version" | "-h" | "--help" => return Behavior::nothing(),
            text if text.starts_with('-') => {
                return Behavior::unknown(Subcommand::Partial(Vec::new()), &[], args);
            }
            _ => break text.clone(),
        }
    };
    let rest = args.get(index..).unwrap_or_default();
    let subcommand = Subcommand::Known(vec![command.clone()]);
    let (mut behavior, facts) = run_subcommand(&command, rest);
    // `--receive-pack` and `--exec` name the program a push runs for a local remote.
    if command == "push"
        && rest
            .iter()
            .any(|arg| arg.literal().is_some_and(names_receive_pack))
    {
        opaque = Some("git push runs a receive-pack program from its command line");
    }
    if let Some(directory) = &cwd {
        for effect in &mut behavior.effects {
            effect.path = join(directory, &effect.path);
        }
    }
    behavior.effects.extend(fallback(&repository_paths).effects);
    if let Some(reason) = opaque {
        behavior.children.push(Child::Opaque(reason));
    }
    behavior.subcommand = subcommand;
    behavior.facts = facts;
    behavior
}

/// Returns what a subcommand does and its facts.
fn run_subcommand(command: &str, rest: &[Arg]) -> (Behavior, Vec<(&'static str, Truth)>) {
    match command {
        "config" => (config(rest), Vec::new()),
        "checkout-index" => (fallback(rest), checkout_index(rest)),
        "push" => (fallback(rest), push(rest)),
        "reset" => (fallback(rest), reset(rest)),
        "checkout" => (fallback(rest), checkout(rest)),
        "restore" => (fallback(rest), restore(rest)),
        "switch" => (fallback(rest), switch(rest)),
        "clean" => (fallback(rest), clean(rest)),
        command if COMMANDS.split_whitespace().any(|known| known == command) => {
            (fallback(rest), Vec::new())
        }
        _ => {
            let mut behavior = fallback(rest);
            behavior
                .children
                .push(Child::Opaque("a git alias or external command"));
            (behavior, Vec::new())
        }
    }
}

fn names_receive_pack(text: &str) -> bool {
    ["--receive-pack", "--exec"]
        .iter()
        .any(|name| text == *name || text.starts_with(&format!("{name}=")))
}

/// Reads a subcommand's argv, or returns `None` when the reading is uncertain.
fn git_options(args: &[Arg], options: &'static [Opt]) -> Option<Parsed> {
    let parsed = parse(
        args,
        &Syntax {
            style: Style::Git,
            options,
            stop_at_operand: false,
        },
    );
    (!parsed.uncertain).then_some(parsed)
}

fn unknown(facts: &[&'static str]) -> Vec<(&'static str, Truth)> {
    facts.iter().map(|&fact| (fact, Truth::Unknown)).collect()
}

const QUIET: Opt = both('q', "quiet", Takes::Nothing);

/// `git push`: forced by `-f`, `--mirror` or a `+` refspec, and not forced only when every
/// refspec is an explicit `src:dst` without `+`.
///
/// A refspec without a colon goes through the remote's push mapping, which can force it, and
/// pushing without a refspec pushes what the configuration says.
fn push(args: &[Arg]) -> Vec<(&'static str, Truth)> {
    const OPTIONS: &[Opt] = &[
        both('v', "verbose", Takes::Nothing),
        QUIET,
        long("repo", Takes::Value),
        long("all", Takes::Nothing),
        long("branches", Takes::Nothing),
        long("mirror", Takes::Nothing),
        both('d', "delete", Takes::Nothing),
        long("tags", Takes::Nothing),
        both('n', "dry-run", Takes::Nothing),
        long("porcelain", Takes::Nothing),
        both('f', "force", Takes::Nothing),
        long("force-with-lease", Takes::Optional),
        long("force-if-includes", Takes::Nothing),
        long("recurse-submodules", Takes::Value),
        long("thin", Takes::Nothing),
        long("receive-pack", Takes::Value),
        long("exec", Takes::Value),
        both('u', "set-upstream", Takes::Nothing),
        long("progress", Takes::Nothing),
        long("prune", Takes::Nothing),
        long("verify", Takes::Nothing),
        long("follow-tags", Takes::Nothing),
        long("signed", Takes::Optional),
        long("atomic", Takes::Nothing),
        both('o', "push-option", Takes::Value),
        both('4', "ipv4", Takes::Nothing),
        both('6', "ipv6", Takes::Nothing),
    ];
    let Some(parsed) = git_options(args, OPTIONS) else {
        return unknown(&["force", "force_with_lease"]);
    };
    let operands = parsed.operands();
    // The first operand is the repository, unless `--repo` names it.
    let skip = usize::from(parsed.values("repo").is_empty());
    let refspecs: Vec<&Arg> = operands.into_iter().skip(skip).collect();
    let plus = refspecs.iter().any(|refspec| match refspec {
        Arg::Literal(text) => text.starts_with('+'),
        Arg::Unknown { prefix } => prefix.starts_with('+'),
        Arg::Below { .. } | Arg::Pipe(_) => false,
    });
    let explicit = !refspecs.is_empty()
        && refspecs.iter().all(|refspec| {
            refspec
                .literal()
                .is_some_and(|text| text.contains(':') && !text.starts_with('+'))
        });
    let force = if parsed.has("force") || parsed.has("mirror") {
        Truth::Yes
    } else if parsed.has("dry-run") {
        Truth::No
    } else if plus {
        Truth::Yes
    } else if explicit && !parsed.has("all") && !parsed.has("branches") {
        Truth::No
    } else {
        Truth::Unknown
    };
    let lease = Truth::from_bool(parsed.has("force-with-lease"));
    vec![("force", force), ("force_with_lease", lease)]
}

/// `git reset`, whose last mode decides.
fn reset(args: &[Arg]) -> Vec<(&'static str, Truth)> {
    const OPTIONS: &[Opt] = &[
        QUIET,
        long("refresh", Takes::Nothing),
        long("mixed", Takes::Nothing),
        long("soft", Takes::Nothing),
        long("hard", Takes::Nothing),
        long("merge", Takes::Nothing),
        long("keep", Takes::Nothing),
        long("recurse-submodules", Takes::Optional),
        both('p', "patch", Takes::Nothing),
        both('N', "intent-to-add", Takes::Nothing),
        long("pathspec-from-file", Takes::Value),
        long("pathspec-file-nul", Takes::Nothing),
    ];
    let Some(parsed) = git_options(args, OPTIONS) else {
        return unknown(&["hard"]);
    };
    let mode = parsed.last_of(&["mixed", "soft", "hard", "merge", "keep"]);
    let hard = mode.is_some_and(|mode| mode.is("hard"));
    vec![("hard", Truth::from_bool(hard))]
}

/// Returns whether pathspecs overwrite working-tree files: paths after `--`, any operand
/// after the first, or a single operand that can only be a path.
fn pathspecs(parsed: &Parsed) -> Truth {
    if !parsed.values("pathspec-from-file").is_empty() {
        return Truth::Yes;
    }
    let (before, after) = parsed.split_operands();
    if !after.is_empty() || before.len() > 1 {
        return Truth::Yes;
    }
    match before.first() {
        None => Truth::No,
        // No branch name starts with `.`, so `.` and `./x` are paths.
        Some(Arg::Literal(text)) if text.starts_with('.') => Truth::Yes,
        Some(_) => Truth::Unknown,
    }
}

/// `git checkout`: a forced checkout or checking out paths throws away local changes.
fn checkout(args: &[Arg]) -> Vec<(&'static str, Truth)> {
    const OPTIONS: &[Opt] = &[
        short('b', Takes::Value),
        short('B', Takes::Value),
        short('l', Takes::Nothing),
        long("guess", Takes::Nothing),
        long("overlay", Takes::Nothing),
        QUIET,
        long("recurse-submodules", Takes::Optional),
        long("progress", Takes::Nothing),
        both('m', "merge", Takes::Nothing),
        long("conflict", Takes::Value),
        both('d', "detach", Takes::Nothing),
        both('t', "track", Takes::Optional),
        both('f', "force", Takes::Nothing),
        long("orphan", Takes::Value),
        long("overwrite-ignore", Takes::Nothing),
        long("ignore-other-worktrees", Takes::Nothing),
        both('2', "ours", Takes::Nothing),
        both('3', "theirs", Takes::Nothing),
        both('p', "patch", Takes::Nothing),
        long("ignore-skip-worktree-bits", Takes::Nothing),
        long("pathspec-from-file", Takes::Value),
        long("pathspec-file-nul", Takes::Nothing),
    ];
    let Some(parsed) = git_options(args, OPTIONS) else {
        return unknown(&["discards_changes"]);
    };
    let discards = if parsed.has("force") || parsed.has("ours") || parsed.has("theirs") {
        Truth::Yes
    } else if ["b", "B", "orphan"]
        .iter()
        .any(|name| !parsed.values(name).is_empty())
    {
        Truth::No
    } else if parsed.has("patch") {
        Truth::Unknown
    } else {
        pathspecs(&parsed)
    };
    vec![("discards_changes", discards)]
}

/// `git checkout-index`, which overwrites working-tree files with `-f`, and with `-a` writes
/// every file the index holds.
fn checkout_index(args: &[Arg]) -> Vec<(&'static str, Truth)> {
    const OPTIONS: &[Opt] = &[
        both('u', "index", Takes::Nothing),
        QUIET,
        both('f', "force", Takes::Nothing),
        both('a', "all", Takes::Nothing),
        both('n', "no-create", Takes::Nothing),
        long("prefix", Takes::Value),
        long("stage", Takes::Value),
        long("temp", Takes::Nothing),
        long("ignore-skip-worktree-bits", Takes::Nothing),
        short('z', Takes::Nothing),
        long("stdin", Takes::Nothing),
    ];
    let Some(parsed) = git_options(args, OPTIONS) else {
        return unknown(&["discards_changes"]);
    };
    let discards = parsed.has("force") || parsed.has("all");
    vec![("discards_changes", Truth::from_bool(discards))]
}

/// `git config` in the forms a rule can use: the reads `--get`, `--get-all`, `--get-regexp`,
/// `-l`, `get`, `list` and a lone `NAME`, which read only the file a `--file` names, and a
/// `NAME VALUE` write into the file `--file` names.
///
/// Any other form gets the fallback's effects.
fn config(args: &[Arg]) -> Behavior {
    const OPTIONS: &[Opt] = &[
        both('f', "file", Takes::Value),
        long("get", Takes::Nothing),
        long("get-all", Takes::Nothing),
        long("get-regexp", Takes::Nothing),
        both('l', "list", Takes::Nothing),
    ];
    let Some(parsed) = git_options(args, OPTIONS) else {
        return fallback(args);
    };
    let file = parsed.values("file").last().map(|&file| file.clone());
    let flagged = ["get", "get-all", "get-regexp", "list"]
        .iter()
        .filter(|name| parsed.has(name))
        .count();
    let operands = parsed.operands();
    let words: Vec<Option<&str>> = operands.iter().map(|operand| operand.literal()).collect();
    let (kind, file) = match (flagged, words.as_slice(), file) {
        (1, _, file) | (0, [Some("get" | "list"), ..], file) => (EffectKind::Read, file),
        (0, [Some(name)], file) if name.contains('.') => (EffectKind::Read, file),
        (0, [Some(name), Some(_)], Some(file)) if name.contains('.') => {
            (EffectKind::Write, Some(file))
        }
        _ => return fallback(args),
    };
    Behavior::nothing().on_each(kind, &file, Recursion::No)
}

/// `git restore`, which overwrites working-tree files unless it only restores the index.
fn restore(args: &[Arg]) -> Vec<(&'static str, Truth)> {
    const OPTIONS: &[Opt] = &[
        both('s', "source", Takes::Value),
        both('S', "staged", Takes::Nothing),
        both('W', "worktree", Takes::Nothing),
        long("ignore-unmerged", Takes::Nothing),
        long("overlay", Takes::Nothing),
        QUIET,
        long("recurse-submodules", Takes::Optional),
        long("progress", Takes::Nothing),
        both('m', "merge", Takes::Nothing),
        long("conflict", Takes::Value),
        both('2', "ours", Takes::Nothing),
        both('3', "theirs", Takes::Nothing),
        both('p', "patch", Takes::Nothing),
        long("ignore-skip-worktree-bits", Takes::Nothing),
        long("pathspec-from-file", Takes::Value),
        long("pathspec-file-nul", Takes::Nothing),
    ];
    let Some(parsed) = git_options(args, OPTIONS) else {
        return unknown(&["discards_changes"]);
    };
    let worktree = parsed.has("worktree") || !parsed.has("staged");
    let paths = !parsed.operands().is_empty() || !parsed.values("pathspec-from-file").is_empty();
    let discards = if !worktree || !paths {
        Truth::No
    } else if parsed.has("patch") {
        Truth::Unknown
    } else {
        Truth::Yes
    };
    vec![("discards_changes", discards)]
}

/// `git switch`, which throws away local changes only when forced.
fn switch(args: &[Arg]) -> Vec<(&'static str, Truth)> {
    const OPTIONS: &[Opt] = &[
        both('c', "create", Takes::Value),
        both('C', "force-create", Takes::Value),
        long("guess", Takes::Nothing),
        long("discard-changes", Takes::Nothing),
        QUIET,
        long("recurse-submodules", Takes::Optional),
        long("progress", Takes::Nothing),
        both('m', "merge", Takes::Nothing),
        long("conflict", Takes::Value),
        both('d', "detach", Takes::Nothing),
        both('t', "track", Takes::Optional),
        both('f', "force", Takes::Nothing),
        long("orphan", Takes::Value),
        long("overwrite-ignore", Takes::Nothing),
        long("ignore-other-worktrees", Takes::Nothing),
    ];
    let Some(parsed) = git_options(args, OPTIONS) else {
        return unknown(&["discards_changes"]);
    };
    let discards = parsed.has("force") || parsed.has("discard-changes");
    vec![("discards_changes", Truth::from_bool(discards))]
}

/// `git clean`, which deletes untracked files with `-f`, or without it when configuration
/// lets it.
fn clean(args: &[Arg]) -> Vec<(&'static str, Truth)> {
    const OPTIONS: &[Opt] = &[
        QUIET,
        both('n', "dry-run", Takes::Nothing),
        both('f', "force", Takes::Nothing),
        both('i', "interactive", Takes::Nothing),
        short('d', Takes::Nothing),
        both('e', "exclude", Takes::Value),
        short('x', Takes::Nothing),
        short('X', Takes::Nothing),
    ];
    let Some(parsed) = git_options(args, OPTIONS) else {
        return unknown(&["force"]);
    };
    let force = if parsed.has("dry-run") {
        Truth::No
    } else if parsed.has("force") {
        Truth::Yes
    } else {
        // `clean.requireForce` decides, or the interactive prompt.
        Truth::Unknown
    };
    vec![("force", force)]
}
