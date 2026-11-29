//! git: force pushes, hard resets and the other ways to discard work, interactive commands,
//! aborts, branch changes, and settings of the identity commits carry.
//!
//! A fact is `no` only where the argv decides it whatever git's configuration says.
//! Where configuration can decide it, as for a `git push` of a refspec without a colon, it is
//! unknown.
//! Every subcommand's operands get the fallback's unknown effects, relative to `-C`, except
//! for the `git config` forms whose only effect is on the file `--file` names.

use super::options::{
    END_OF_OPTIONS, Item, Opt, Parsed, Style, Syntax, Takes, both, given, long, parse, short,
};
use std::sync::LazyLock;

use super::{Behavior, Child, fallback, join, literal};
use crate::execution::{Arg, EffectKind, Recursion, Subcommand};
use crate::truth::Truth;

/// Returns the facts a git subcommand defines.
///
/// Every command defines `sets_identity`, since `-c user.name=…` reaches any of them.
pub(super) fn facts(subcommand: &[String]) -> &'static [&'static str] {
    match subcommand.first().map(String::as_str) {
        Some("push") => &["force", "force_with_lease", "sets_identity"],
        Some("reset") => &["hard", "interactive", "sets_identity"],
        Some("checkout" | "restore") => &["discards_changes", "interactive", "sets_identity"],
        Some("checkout-index" | "switch") => &["discards_changes", "sets_identity"],
        Some("clean") => &["force", "interactive", "sets_identity"],
        Some("add" | "commit" | "stash") => &["interactive", "sets_identity"],
        Some("rebase" | "merge" | "cherry-pick" | "revert" | "am") => &["abort", "sets_identity"],
        Some("branch") => &["changes_branches", "sets_identity"],
        Some(_) | None => &["sets_identity"],
    }
}

/// The options of `git branch` that delete, rename, copy, overwrite or retrack a branch.
const BRANCH_CHANGES: &[&str] = &[
    "-d",
    "-D",
    "-m",
    "-M",
    "-c",
    "-C",
    "-f",
    "-u",
    "--delete",
    "--move",
    "--copy",
    "--force",
    "--set-upstream-to",
    "--unset-upstream",
];

/// Returns the facts read from a subcommand's raw words, for the commands without a table of
/// their options: whether `stash` prompts, a command aborts, or `branch` changes branches;
/// and for every command whether it sets the identity its commits carry, which `identity`
/// says git's own options or variables already do.
fn word_facts(command: &str, rest: &[Arg], identity: Truth) -> Vec<(&'static str, Truth)> {
    let mut facts = match command {
        "stash" => vec![("interactive", stash_interactive(rest))],
        "rebase" | "merge" | "cherry-pick" | "revert" | "am" => {
            vec![("abort", given_raw(rest, &["--abort"]))]
        }
        "branch" => vec![("changes_branches", given_raw(rest, BRANCH_CHANGES))],
        _ => Vec::new(),
    };
    facts.push((
        "sets_identity",
        identity.or(subcommand_identity(command, rest)),
    ));
    facts
}

/// Returns whether raw words give one of `options`, as [`given`] reads them, where a word after
/// `--end-of-options` gives one at most as unknown: it is an operand, unless an option before
/// it took `--end-of-options` as its value.
fn given_raw(args: &[Arg], options: &[&str]) -> Truth {
    let Some(end) = args
        .iter()
        .position(|arg| arg.literal() == Some(END_OF_OPTIONS))
    else {
        return given(args, options);
    };
    let (before, after) = args.split_at(end);
    let after = match given(after, options) {
        Truth::No => Truth::No,
        Truth::Yes | Truth::Unknown => Truth::Unknown,
    };
    given(before, options).or(after)
}

/// Returns whether a variable set for git alone names the author or committer.
fn assigned_identity(assigned: &[String]) -> Truth {
    Truth::from_bool(
        assigned
            .iter()
            .any(|name| name.starts_with("GIT_AUTHOR_") || name.starts_with("GIT_COMMITTER_")),
    )
}

/// The options of `git stash save`, from git 2.56.
const STASH_SAVE: &[Opt] = &[
    both('k', "keep-index", Takes::Nothing),
    both('S', "staged", Takes::Nothing),
    both('p', "patch", Takes::Nothing),
    long("auto-advance", Takes::Nothing),
    both('U', "unified", Takes::Value),
    long("inter-hunk-context", Takes::Value),
    QUIET,
    both('u', "include-untracked", Takes::Nothing),
    both('a', "all", Takes::Nothing),
    both('m', "message", Takes::Value),
];

/// The options of `git stash push`, which are `save`'s and its pathspec options.
static STASH_PUSH: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    let pathspec = [
        long("pathspec-from-file", Takes::Value),
        long("pathspec-file-nul", Takes::Nothing),
    ];
    [STASH_SAVE, &pathspec].concat()
});

/// Returns whether `git stash` prompts: `push` or `save` with `-p`, or options alone, which
/// mean `push` and end at its first operand.
fn stash_interactive(args: &[Arg]) -> Truth {
    let (words, options, stop_at_operand): (&[Arg], &'static [Opt], bool) = match args.split_first()
    {
        Some((Arg::Literal(word), rest)) if word == "push" => (rest, STASH_PUSH.as_slice(), false),
        Some((Arg::Literal(word), rest)) if word == "save" => (rest, STASH_SAVE, false),
        Some((Arg::Literal(word), _)) if word.starts_with('-') => {
            (args, STASH_PUSH.as_slice(), true)
        }
        None | Some((Arg::Literal(_), _)) => return Truth::No,
        Some(_) => return Truth::Unknown,
    };
    let parsed = parse(
        words,
        &Syntax {
            style: Style::Git,
            options,
            stop_at_operand,
        },
    );
    if parsed.uncertain {
        Truth::Unknown
    } else {
        Truth::from_bool(parsed.has("patch"))
    }
}

/// Returns whether a `-c` or `--config-env` setting, `NAME=…`, sets the identity a commit
/// carries.
fn setting_identity(setting: &Arg) -> Truth {
    match setting.literal() {
        Some(text) => Truth::from_bool(is_identity_key(text.split('=').next().unwrap_or(text))),
        None => Truth::Unknown,
    }
}

/// Returns whether a configuration key belongs to the identity a commit carries: `user.*`,
/// `author.*` or `committer.*`, in any case.
fn is_identity_key(key: &str) -> bool {
    let section = key
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    key.contains('.') && matches!(section.as_str(), "user" | "author" | "committer")
}

/// Returns whether a subcommand sets the identity of the commits it makes: `commit --author`,
/// or a `git config` that writes an identity key.
fn subcommand_identity(command: &str, rest: &[Arg]) -> Truth {
    match command {
        "commit" => git_options(rest, COMMIT).map_or(Truth::Unknown, |parsed| {
            Truth::from_bool(!parsed.values("author").is_empty())
        }),
        "config" => config_identity(rest),
        _ => Truth::No,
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

pub(super) fn behavior(args: &[Arg], assigned: &[String]) -> Behavior {
    let mut identity = assigned_identity(assigned);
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
                let Some(setting) = value() else {
                    return Behavior::unknown(Subcommand::Partial(Vec::new()), &[], args);
                };
                if name != "--exec-path" {
                    identity = identity.or(setting_identity(&setting));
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
    let (mut behavior, mut facts) = run_subcommand(&command, rest);
    facts.extend(word_facts(&command, rest, identity));
    if command == "push" && push_runs_programs(rest) {
        opaque = Some("git push may run a program from its command line or push submodules");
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
        "add" => (fallback(rest), add(rest)),
        "commit" => (fallback(rest), commit(rest)),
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

/// Returns whether a push may run a program its command line names or push other repositories:
/// with `--receive-pack` or `--exec`, which name the program a local remote runs, with
/// `--recurse-submodules` other than a mode that pushes no submodule, or with options it cannot
/// read.
fn push_runs_programs(args: &[Arg]) -> bool {
    git_options(args, PUSH).is_none_or(|parsed| {
        let submodules = parsed
            .values("recurse-submodules")
            .last()
            .is_some_and(|mode| {
                !matches!(mode.literal(), Some("check" | "no" | "false" | "off" | "0"))
            });
        !parsed.values("receive-pack").is_empty() || !parsed.values("exec").is_empty() || submodules
    })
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

/// The options of `git push`.
const PUSH: &[Opt] = &[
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

/// `git push`: forced by `-f`, `--mirror` or a `+` refspec, and not forced only when every
/// refspec is an explicit `src:dst` without `+`.
///
/// A refspec without a colon goes through the remote's push mapping, which can force it, and
/// pushing without a refspec pushes what the configuration says.
fn push(args: &[Arg]) -> Vec<(&'static str, Truth)> {
    let Some(parsed) = git_options(args, PUSH) else {
        return unknown(&["force", "force_with_lease"]);
    };
    let operands = parsed.operands();
    // The first operand is the repository, unless `--repo` names it.
    let skip = usize::from(parsed.values("repo").is_empty());
    let refspecs: Vec<&Arg> = operands.into_iter().skip(skip).collect();
    let plus = refspecs.iter().any(|refspec| match refspec {
        Arg::Literal(text) => text.starts_with('+'),
        Arg::Unknown { prefix, .. } => prefix.starts_with('+'),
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
        both('U', "unified", Takes::Value),
        long("inter-hunk-context", Takes::Value),
        long("auto-advance", Takes::Nothing),
        both('N', "intent-to-add", Takes::Nothing),
        long("pathspec-from-file", Takes::Value),
        long("pathspec-file-nul", Takes::Nothing),
    ];
    let Some(parsed) = git_options(args, OPTIONS) else {
        return unknown(&["hard", "interactive"]);
    };
    let mode = parsed.last_of(&["mixed", "soft", "hard", "merge", "keep"]);
    let hard = mode.is_some_and(|mode| mode.is("hard"));
    vec![
        ("hard", Truth::from_bool(hard)),
        ("interactive", Truth::from_bool(parsed.has("patch"))),
    ]
}

/// Returns whether pathspecs overwrite working-tree files: paths after `--`, any operand
/// after the first, or a single operand that can only be a path.
fn pathspecs(parsed: &Parsed) -> Truth {
    // An empty file name reads no pathspecs.
    match parsed
        .values("pathspec-from-file")
        .last()
        .map(|file| file.literal())
    {
        Some(Some("")) | None => {}
        Some(Some(_)) => return Truth::Yes,
        Some(None) => return Truth::Unknown,
    }
    let (mut before, mut after) = parsed.split_operands();
    let mut separated = parsed.ended_options();
    // After `--end-of-options`, checkout still reads the first `--` as the end of revisions.
    if !separated && let Some(at) = before.iter().position(|arg| arg.literal() == Some("--")) {
        after = before.split_off(at + 1);
        before.pop();
        separated = true;
        // A word of unknown text before it may be that first `--`, which makes this one a
        // path; the words after it are paths either way.
        if after.is_empty() && before.iter().any(|arg| matches!(arg, Arg::Unknown { .. })) {
            return Truth::Unknown;
        }
    }
    if !after.is_empty() || before.len() > 1 {
        return Truth::Yes;
    }
    match before.first() {
        None => Truth::No,
        // Before `--` is only a revision.
        Some(_) if separated => Truth::No,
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
        both('U', "unified", Takes::Value),
        long("inter-hunk-context", Takes::Value),
        long("auto-advance", Takes::Nothing),
        long("ignore-skip-worktree-bits", Takes::Nothing),
        long("pathspec-from-file", Takes::Value),
        long("pathspec-file-nul", Takes::Nothing),
    ];
    let Some(parsed) = git_options(args, OPTIONS) else {
        return unknown(&["discards_changes", "interactive"]);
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
    vec![
        ("discards_changes", discards),
        ("interactive", Truth::from_bool(parsed.has("patch"))),
    ]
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

/// The options of `git config` its model reads: a file or scope, and the read forms.
const CONFIG_OPTIONS: &[Opt] = &[
    both('f', "file", Takes::Value),
    long("global", Takes::Nothing),
    long("system", Takes::Nothing),
    long("local", Takes::Nothing),
    long("worktree", Takes::Nothing),
    long("get", Takes::Nothing),
    long("get-all", Takes::Nothing),
    long("get-regexp", Takes::Nothing),
    both('l', "list", Takes::Nothing),
];

/// The subcommands of `git config`, which read their own options after their name.
const CONFIG_SUBCOMMANDS: &[&str] = &[
    "list",
    "get",
    "set",
    "unset",
    "rename-section",
    "remove-section",
    "edit",
];

/// Reads `git config`'s options as git does, or returns `None` when the reading is uncertain:
/// a leading subcommand such as `set` selects its form, and either form's options end at its
/// first operand.
fn config_options(args: &[Arg]) -> Option<Parsed> {
    let syntax = Syntax {
        style: Style::Git,
        options: CONFIG_OPTIONS,
        stop_at_operand: true,
    };
    let parsed = match args.split_first() {
        Some((first, rest))
            if first
                .literal()
                .is_some_and(|word| CONFIG_SUBCOMMANDS.contains(&word)) =>
        {
            let mut parsed = parse(rest, &syntax);
            parsed.items.insert(0, Item::Operand(first.clone()));
            parsed
        }
        _ => parse(args, &syntax),
    };
    (!parsed.uncertain).then_some(parsed)
}

/// Returns whether `git config [SCOPE] NAME VALUE [VALUE_PATTERN]` or `git config set NAME VALUE`
/// writes an identity key.
fn config_identity(args: &[Arg]) -> Truth {
    let Some(parsed) = config_options(args) else {
        return Truth::Unknown;
    };
    let operands = parsed.operands();
    // A run of unknown words may leave a name without its value, or add more.
    if !operands.iter().all(|operand| operand.is_one_word()) {
        return Truth::Unknown;
    }
    let name = match operands.as_slice() {
        [set, name, _] if set.literal() == Some("set") => name,
        [name, _] | [name, _, _]
            if !["get", "get-all", "get-regexp", "list"]
                .iter()
                .any(|flag| parsed.has(flag)) =>
        {
            name
        }
        _ => return Truth::No,
    };
    match name.literal() {
        Some(key) => Truth::from_bool(is_identity_key(key)),
        None => Truth::Unknown,
    }
}

/// `git config` in the forms a rule can use: the reads `--get`, `--get-all`, `--get-regexp`,
/// `-l`, `get`, `list` and a lone `NAME`, which read only the file a `--file` names, and a
/// `NAME VALUE` write into the file `--file` names.
///
/// Any other form gets the fallback's effects.
fn config(args: &[Arg]) -> Behavior {
    let Some(parsed) = config_options(args) else {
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
        both('U', "unified", Takes::Value),
        long("inter-hunk-context", Takes::Value),
        long("ignore-skip-worktree-bits", Takes::Nothing),
        long("pathspec-from-file", Takes::Value),
        long("pathspec-file-nul", Takes::Nothing),
    ];
    let Some(parsed) = git_options(args, OPTIONS) else {
        return unknown(&["discards_changes", "interactive"]);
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
    vec![
        ("discards_changes", discards),
        ("interactive", Truth::from_bool(parsed.has("patch"))),
    ]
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
        return unknown(&["force", "interactive"]);
    };
    let force = if parsed.has("dry-run") {
        Truth::No
    } else if parsed.has("force") {
        Truth::Yes
    } else {
        // `clean.requireForce` decides, or the interactive prompt.
        Truth::Unknown
    };
    vec![
        ("force", force),
        ("interactive", Truth::from_bool(parsed.has("interactive"))),
    ]
}

/// `git add`, which prompts for what to stage with `-i`, `-p` or `-e`; its options are from
/// git 2.56.
fn add(args: &[Arg]) -> Vec<(&'static str, Truth)> {
    const OPTIONS: &[Opt] = &[
        both('n', "dry-run", Takes::Nothing),
        both('v', "verbose", Takes::Nothing),
        both('i', "interactive", Takes::Nothing),
        both('p', "patch", Takes::Nothing),
        long("auto-advance", Takes::Nothing),
        both('U', "unified", Takes::Value),
        long("inter-hunk-context", Takes::Value),
        both('e', "edit", Takes::Nothing),
        both('f', "force", Takes::Nothing),
        both('u', "update", Takes::Nothing),
        long("renormalize", Takes::Nothing),
        long("resolved", Takes::Nothing),
        both('N', "intent-to-add", Takes::Nothing),
        both('A', "all", Takes::Nothing),
        long("ignore-removal", Takes::Nothing),
        long("refresh", Takes::Nothing),
        long("ignore-errors", Takes::Nothing),
        long("ignore-missing", Takes::Nothing),
        long("sparse", Takes::Nothing),
        long("chmod", Takes::Value),
        long("pathspec-from-file", Takes::Value),
        long("pathspec-file-nul", Takes::Nothing),
        long("warn-embedded-repo", Takes::Nothing),
    ];
    let Some(parsed) = git_options(args, OPTIONS) else {
        return unknown(&["interactive"]);
    };
    let interactive = ["interactive", "patch", "edit"]
        .iter()
        .any(|name| parsed.has(name));
    vec![("interactive", Truth::from_bool(interactive))]
}

/// The options of `git commit`, from git 2.56, its hidden ones included.
const COMMIT: &[Opt] = &[
    QUIET,
    both('v', "verbose", Takes::Nothing),
    both('F', "file", Takes::Value),
    long("author", Takes::Value),
    long("date", Takes::Value),
    both('m', "message", Takes::Value),
    both('c', "reedit-message", Takes::Value),
    both('C', "reuse-message", Takes::Value),
    long("fixup", Takes::Value),
    long("squash", Takes::Value),
    long("reset-author", Takes::Nothing),
    long("trailer", Takes::Value),
    both('s', "signoff", Takes::Nothing),
    both('t', "template", Takes::Value),
    both('e', "edit", Takes::Nothing),
    long("cleanup", Takes::Value),
    long("status", Takes::Nothing),
    both('S', "gpg-sign", Takes::Optional),
    both('a', "all", Takes::Nothing),
    both('i', "include", Takes::Nothing),
    long("interactive", Takes::Nothing),
    both('p', "patch", Takes::Nothing),
    both('U', "unified", Takes::Value),
    long("inter-hunk-context", Takes::Value),
    both('o', "only", Takes::Nothing),
    both('n', "no-verify", Takes::Nothing),
    long("verify", Takes::Nothing),
    long("dry-run", Takes::Nothing),
    long("short", Takes::Nothing),
    long("branch", Takes::Nothing),
    long("ahead-behind", Takes::Nothing),
    long("porcelain", Takes::Nothing),
    long("long", Takes::Nothing),
    both('z', "null", Takes::Nothing),
    long("amend", Takes::Nothing),
    long("no-post-rewrite", Takes::Nothing),
    long("post-rewrite", Takes::Nothing),
    both('u', "untracked-files", Takes::Optional),
    long("pathspec-from-file", Takes::Value),
    long("pathspec-file-nul", Takes::Nothing),
    long("allow-empty", Takes::Nothing),
    long("allow-empty-message", Takes::Nothing),
];

/// `git commit`, which prompts for the changes to commit with `--interactive` or `-p`.
fn commit(args: &[Arg]) -> Vec<(&'static str, Truth)> {
    let Some(parsed) = git_options(args, COMMIT) else {
        return unknown(&["interactive"]);
    };
    let interactive = parsed.has("interactive") || parsed.has("patch");
    vec![("interactive", Truth::from_bool(interactive))]
}
