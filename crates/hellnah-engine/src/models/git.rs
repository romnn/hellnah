//! git: force pushes, hard resets and the other ways to discard work, interactive commands,
//! aborts, branch changes, and settings of the identity commits carry.
//!
//! A fact is `no` only where the argv decides it whatever git's configuration says.
//! Where configuration can decide it, as for a `git push` of a refspec without a colon, it is
//! unknown.
//! Every subcommand's operands get the fallback's unknown effects, relative to `-C`, except
//! for the `git config` forms whose only effect is on the file `--file` names, and `git add` and
//! `git stash`, which act on the pathspecs their options leave.
//! For the subcommands the model reads options of, rules read them as git does.
//! A rule that names a subcommand reads only the subcommand's own options, so git's before it,
//! such as `-C`, are not among them, while a rule on `git` itself reads both.

use super::options::{
    END_OF_OPTIONS, Item, Leading, Opt, Parsed, Reading, Style, Syntax, Takes, both, given, long,
    parse, short,
};
use std::rc::Rc;

use crate::repo::PushState;
use std::sync::LazyLock;

use super::{Behavior, Child, fallback, join, literal};
use crate::execution::{Arg, EffectKind, Recursion, Subcommand};
use crate::truth::Truth;

/// Returns the facts a git subcommand defines.
///
/// Every command defines `sets_identity`, since `-c user.name=…` reaches any of them.
pub(super) fn facts(subcommand: &[String]) -> &'static [&'static str] {
    match subcommand.first().map(String::as_str) {
        Some("push") => &["force", "unpinned_lease", "sets_identity"],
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

/// Returns the facts read from a subcommand's raw words, for the commands without a table of
/// their options: whether a command aborts; and for every command whether it sets the identity
/// its commits carry, which `identity` says git's own options or variables already do.
fn word_facts(command: &str, rest: &[Arg], identity: Truth) -> Vec<(&'static str, Truth)> {
    let mut facts = match command {
        "rebase" | "merge" | "cherry-pick" | "revert" | "am" => {
            vec![("abort", given_raw(rest, &["--abort"]))]
        }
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

/// `git stash`, which prompts with `push` or `save` and `-p`, or with options alone, which
/// mean `push` and end at its first operand.
///
/// `push` acts on its pathspecs, while the words after `save`'s options are its message.
/// The other subcommands get the fallback's effects.
fn stash(args: &[Arg]) -> (Behavior, Vec<(&'static str, Truth)>) {
    let (words, options, stop_at_operand): (&[Arg], &'static [Opt], bool) = match args.split_first()
    {
        Some((Arg::Literal(word), rest)) if word == "push" => (rest, STASH_PUSH.as_slice(), false),
        Some((Arg::Literal(word), rest)) if word == "save" => (rest, STASH_SAVE, false),
        Some((Arg::Literal(word), _)) if word.starts_with('-') => {
            (args, STASH_PUSH.as_slice(), true)
        }
        None | Some((Arg::Literal(_), _)) => {
            return (fallback(args), vec![("interactive", Truth::No)]);
        }
        Some(_) => return (fallback(args), unknown(&["interactive"])),
    };
    let parsed = parse(
        words,
        &Syntax {
            style: Style::Git,
            options,
            stop_at_operand,
        },
    );
    if parsed.uncertain() {
        return (unread(parsed), unknown(&["interactive"]));
    }
    let interactive = vec![("interactive", Truth::from_bool(parsed.has("patch")))];
    if args.first().and_then(Arg::literal) == Some("save") {
        let behavior = Behavior {
            options: Reading::Known(vec![parsed]),
            ..Behavior::nothing()
        };
        return (behavior, interactive);
    }
    // git keeps `--` among the words it leaves and drops only one that comes first, so a `--`
    // after a pathspec is one more.
    let mut paths: Vec<Arg> = parsed
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Operand(path) => Some(path.clone()),
            Item::EndOfOptions => Some(literal("--")),
            Item::Flag { .. } => None,
        })
        .collect();
    if paths.first().and_then(Arg::literal) == Some("--") {
        paths.remove(0);
    }
    (on_pathspecs(parsed, paths), interactive)
}

/// What a command that acts on its pathspecs does with options it read: an unknown effect on
/// each of `paths`, and with `--pathspec-from-file` on the file it names, unless `-` names
/// stdin, and on the unknown paths that file lists.
fn on_pathspecs(parsed: Parsed, mut paths: Vec<Arg>) -> Behavior {
    for file in parsed.values("pathspec-from-file") {
        if file.literal() != Some("-") {
            paths.push(file.clone());
        }
        paths.push(Arg::unknown());
    }
    Behavior {
        options: Reading::Known(vec![parsed]),
        ..Behavior::nothing().on_each(EffectKind::Unknown, &paths, Recursion::No)
    }
}

/// What a call whose options git cannot all place does, keeping those it placed before the
/// first unknown word, which still count for `flag()`.
fn unread(parsed: Parsed) -> Behavior {
    Behavior {
        options: Reading::Known(vec![parsed]),
        ..unread_pathspecs()
    }
}

/// What a command that acts on its pathspecs does with options it cannot read: an effect on an
/// unknown path, since a word that looks like an option may be a pathspec, and one that looks
/// like a path may be an option's value.
fn unread_pathspecs() -> Behavior {
    Behavior {
        options: Reading::Unknown,
        ..Behavior::nothing()
    }
    .on_each(EffectKind::Unknown, [&Arg::unknown()], Recursion::No)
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

/// Returns whether one of git's own options points it at a repository or config other than the
/// one it finds.
fn points_elsewhere(globals: &[Item]) -> bool {
    globals.iter().any(|item| {
        matches!(item, Item::Flag { option, .. }
            if ["git-dir", "work-tree", "namespace", "bare", "c", "config-env"]
                .iter()
                .any(|name| option.is(name)))
    })
}

/// git's own options before the subcommand that the model reads, which git reads by their exact
/// spelling.
const GLOBAL: &[Opt] = &[
    short('C', Takes::Value),
    short('c', Takes::Value),
    long("config-env", Takes::Value),
    long("exec-path", Takes::Value),
    long("git-dir", Takes::Value),
    long("work-tree", Takes::Value),
    long("namespace", Takes::Value),
    long("super-prefix", Takes::Value),
    long("attr-source", Takes::Value),
    both('p', "paginate", Takes::Nothing),
    both('P', "no-pager", Takes::Nothing),
    long("bare", Takes::Nothing),
    long("no-replace-objects", Takes::Nothing),
    long("no-lazy-fetch", Takes::Nothing),
    long("no-optional-locks", Takes::Nothing),
    long("no-advice", Takes::Nothing),
    long("literal-pathspecs", Takes::Nothing),
    long("glob-pathspecs", Takes::Nothing),
    long("noglob-pathspecs", Takes::Nothing),
    long("icase-pathspecs", Takes::Nothing),
];

pub(super) fn behavior(args: &[Arg], assigned: &[String]) -> Behavior {
    let mut identity = assigned_identity(assigned);
    let mut cwd: Option<Arg> = None;
    let mut repository_paths = Vec::new();
    let mut opaque = None;
    let mut globals = Vec::new();
    let mut index = 0;
    // An option the table does not hold may end git before the subcommand, as
    // `--html-path` does, so then no word is known to be an option.
    let unread = || Behavior {
        options: Reading::Unknown,
        ..Behavior::unknown(Subcommand::Partial(Vec::new()), &[], args)
    };
    // git's own options before the subcommand.
    let command = loop {
        let Some(arg) = args.get(index) else {
            return Behavior::nothing();
        };
        index += 1;
        let Arg::Literal(text) = arg else {
            return unread();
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
        // These print something and end git, leaving the words after them unread.
        let terminal = matches!(name, "-v" | "--version" | "-h" | "--help")
            || (name == "--exec-path" && attached.is_none());
        if terminal {
            return Behavior {
                options: Reading::Unknown,
                ..Behavior::nothing()
            };
        }
        if !name.starts_with('-') {
            break text.clone();
        }
        let Some(option) = GLOBAL.iter().find(|option| option.spelled(name)) else {
            return unread();
        };
        let value = match option.takes {
            Takes::Value => match value() {
                Some(value) => Some(value),
                None => return unread(),
            },
            Takes::Nothing | Takes::Optional => None,
        };
        match (name, &value) {
            // git skips an empty directory.
            ("-C", Some(directory)) if directory.literal() != Some("") => {
                cwd = Some(match &cwd {
                    Some(outer) => join(outer, directory),
                    None => directory.clone(),
                });
            }
            // Configuration from the command line can name programs to run, such as a pager.
            ("-c" | "--config-env" | "--exec-path", Some(setting)) => {
                opaque = Some("git runs with configuration or programs from its command line");
                if name != "--exec-path" {
                    identity = identity.or(setting_identity(setting));
                }
            }
            ("--git-dir" | "--work-tree", Some(path)) => repository_paths.push(path.clone()),
            _ => {}
        }
        globals.push(Item::Flag {
            option,
            value,
            negated: false,
            word: Rc::from(text.as_str()),
        });
    };
    let rest = args.get(index..).unwrap_or_default();
    let subcommand = Subcommand::Known(vec![command.clone()]);
    let (mut behavior, mut facts) = run_subcommand(&command, rest);
    facts.extend(word_facts(&command, rest, identity));
    behavior.leading = Leading {
        options: Parsed {
            items: globals,
            ..Parsed::default()
        },
        words: index,
    };
    if command == "push" && push_runs_programs(rest) {
        opaque = Some("git push may run a program from its command line or push submodules");
    }
    let mut behavior = place(behavior, &command, repository_paths, cwd.as_ref());
    let elsewhere = points_elsewhere(&behavior.leading.options.items);
    // `init` and `clone` act on the repository their operand names.
    let named = matches!(command.as_str(), "init" | "clone");
    behavior.repository = (!elsewhere && !named).then(|| cwd.unwrap_or_else(|| literal(".")));
    if let Some(reason) = opaque {
        behavior.children.push(Child::Opaque(reason));
    }
    behavior.subcommand = subcommand;
    behavior.facts = facts;
    behavior
}

/// Adds the effects on the paths `--git-dir` and `--work-tree` name, which the parse knows are
/// paths even when one starts with a dash, and places every path in the directory each `-C`
/// leads to, where git reads a relative one; `init` enters its own directory first.
fn place(
    behavior: Behavior,
    command: &str,
    mut repository_paths: Vec<Arg>,
    directory: Option<&Arg>,
) -> Behavior {
    if command == "init" {
        for path in &mut repository_paths {
            if path.literal().is_none_or(|path| !path.starts_with('/')) {
                *path = Arg::unknown();
            }
        }
    }
    let mut behavior = behavior.on_each(EffectKind::Unknown, &repository_paths, Recursion::No);
    if let Some(directory) = directory {
        for effect in &mut behavior.effects {
            effect.path = join(directory, &effect.path);
        }
    }
    behavior
}

/// Returns what a subcommand does and its facts.
fn run_subcommand(command: &str, rest: &[Arg]) -> (Behavior, Vec<(&'static str, Truth)>) {
    match command {
        "config" => (config(rest), Vec::new()),
        "checkout-index" => (read_with(rest, CHECKOUT_INDEX), checkout_index(rest)),
        "push" => (read_with(rest, PUSH), push(rest)),
        "reset" => (read_with(rest, RESET), reset(rest)),
        "checkout" => (read_with(rest, CHECKOUT), checkout(rest)),
        "restore" => (read_with(rest, RESTORE), restore(rest)),
        "switch" => (read_with(rest, SWITCH), switch(rest)),
        "clean" => (read_with(rest, CLEAN), clean(rest)),
        "add" => add(rest),
        "stash" => stash(rest),
        "branch" => branch(rest),
        "commit" => (read_with(rest, COMMIT), commit(rest)),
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

/// The fallback's effects, with the options read as git reads them with `options`, as far as
/// it can place them.
fn read_with(args: &[Arg], options: &'static [Opt]) -> Behavior {
    Behavior {
        options: Reading::Known(vec![git_parse(args, options)]),
        ..fallback(args)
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
            .is_some_and(|mode| !pushes_no_submodule(mode));
        !parsed.values("receive-pack").is_empty() || !parsed.values("exec").is_empty() || submodules
    })
}

/// Returns whether a `--recurse-submodules` mode pushes no submodule.
fn pushes_no_submodule(mode: &Arg) -> bool {
    matches!(mode.literal(), Some("check" | "no" | "false" | "off" | "0"))
}

/// Reads a subcommand's argv as git does, as far as it can place the words.
fn git_parse(args: &[Arg], options: &'static [Opt]) -> Parsed {
    parse(
        args,
        &Syntax {
            style: Style::Git,
            options,
            stop_at_operand: false,
        },
    )
}

/// Reads a subcommand's argv, or returns `None` when the reading is uncertain.
fn git_options(args: &[Arg], options: &'static [Opt]) -> Option<Parsed> {
    let parsed = git_parse(args, options);
    (!parsed.uncertain()).then_some(parsed)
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
    long("all", Takes::Nothing).alias("branches"),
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
/// refspec is an explicit `src:dst` without `+` and `--recurse-submodules` names a mode that
/// pushes no submodule.
///
/// A refspec without a colon goes through the remote's push mapping, which can force it, and
/// pushing without a refspec pushes what the configuration says.
/// `push.recurseSubmodules` or `submodule.recurse` can make any push also push submodules,
/// which can go through their own push mappings, unless the command line turns that off.
///
/// `unpinned_lease` is a `--force-with-lease` that lets the push overwrite what a name
/// resolves to when it runs: the remote-tracking branch, which a background fetch can move
/// onto commits nobody has seen, or a ref given as the value; git sends an expected absence
/// to each remote of a group as a bare lease.
/// A lease that expects a commit id, full or abbreviated, as `--force-with-lease=main:c9b2915`
/// does, is unknown: git reads a full id as one only at the repository's own hash width, and
/// an abbreviation only when no ref has its name, which the walk cannot see.
/// git keeps every lease until `--no-force-with-lease` drops them all.
fn push(args: &[Arg]) -> Vec<(&'static str, Truth)> {
    let Some(parsed) = git_options(args, PUSH) else {
        return unknown(&["force", "unpinned_lease"]);
    };
    // The first operand is the repository, even after `--repo`.
    let refspecs: Vec<&Arg> = parsed.operands().into_iter().skip(1).collect();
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
    } else if explicit
        && !parsed.has("all")
        && parsed
            .values("recurse-submodules")
            .last()
            .is_some_and(|mode| pushes_no_submodule(mode))
    {
        Truth::No
    } else {
        Truth::Unknown
    };
    let unpinned = parsed
        .items
        .iter()
        .fold(Truth::No, |unpinned, item| match item {
            Item::Flag {
                option, negated, ..
            } if option.is("force-with-lease") && *negated => Truth::No,
            Item::Flag { option, value, .. } if option.is("force-with-lease") => {
                let id = value
                    .as_ref()
                    .and_then(Arg::literal)
                    .is_some_and(expects_id);
                unpinned.max(if id { Truth::Unknown } else { Truth::Yes })
            }
            Item::Flag { .. } | Item::Operand(_) | Item::EndOfOptions => unpinned,
        });
    vec![("force", force), ("unpinned_lease", unpinned)]
}

/// Returns whether a `--force-with-lease` value expects its ref at what may be an object id:
/// a SHA-1 or SHA-256 id or an abbreviation of one, at least as long as git's shortest, as in
/// `main:c9b2915`, but not the full-length all-zero id, which expects the ref to be absent.
fn expects_id(value: &str) -> bool {
    value.split_once(':').is_some_and(|(_, expected)| {
        let absent = matches!(expected.len(), 40 | 64) && expected.bytes().all(|byte| byte == b'0');
        (4..=64).contains(&expected.len())
            && expected.bytes().all(|byte| byte.is_ascii_hexdigit())
            && !absent
    })
}

/// The options of `git reset`.
const RESET: &[Opt] = &[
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

/// `git reset`, whose last mode decides.
fn reset(args: &[Arg]) -> Vec<(&'static str, Truth)> {
    let Some(parsed) = git_options(args, RESET) else {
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

/// The options of `git checkout`.
const CHECKOUT: &[Opt] = &[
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

/// `git checkout`: a forced checkout or checking out paths throws away local changes.
fn checkout(args: &[Arg]) -> Vec<(&'static str, Truth)> {
    let Some(parsed) = git_options(args, CHECKOUT) else {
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

/// The options of `git checkout-index`.
const CHECKOUT_INDEX: &[Opt] = &[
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

/// `git checkout-index`, which overwrites working-tree files with `-f`, and with `-a` writes
/// every file the index holds.
fn checkout_index(args: &[Arg]) -> Vec<(&'static str, Truth)> {
    let Some(parsed) = git_options(args, CHECKOUT_INDEX) else {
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
    (!parsed.uncertain()).then_some(parsed)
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
    // A word that looks like an option may be the file `--file` names.
    let Some(parsed) = config_options(args) else {
        return fallback(args).on_each(EffectKind::Unknown, [&Arg::unknown()], Recursion::No);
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

/// The options of `git restore`.
const RESTORE: &[Opt] = &[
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

/// `git restore`, which overwrites working-tree files unless it only restores the index.
fn restore(args: &[Arg]) -> Vec<(&'static str, Truth)> {
    let Some(parsed) = git_options(args, RESTORE) else {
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

/// The options of `git switch`.
const SWITCH: &[Opt] = &[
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

/// `git switch`, which throws away local changes only when forced.
fn switch(args: &[Arg]) -> Vec<(&'static str, Truth)> {
    let Some(parsed) = git_options(args, SWITCH) else {
        return unknown(&["discards_changes"]);
    };
    let discards = parsed.has("force") || parsed.has("discard-changes");
    vec![("discards_changes", Truth::from_bool(discards))]
}

/// The options of `git clean`.
const CLEAN: &[Opt] = &[
    QUIET,
    both('n', "dry-run", Takes::Nothing),
    both('f', "force", Takes::Nothing),
    both('i', "interactive", Takes::Nothing),
    short('d', Takes::Nothing),
    both('e', "exclude", Takes::Value),
    short('x', Takes::Nothing),
    short('X', Takes::Nothing),
];

/// `git clean`, which deletes untracked files with `-f`, or without it when configuration
/// lets it.
fn clean(args: &[Arg]) -> Vec<(&'static str, Truth)> {
    let Some(parsed) = git_options(args, CLEAN) else {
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

/// `git add`, which prompts for what to stage with `-i`, `-p` or `-e`, and acts on its
/// pathspecs; its options are from git 2.56.
fn add(args: &[Arg]) -> (Behavior, Vec<(&'static str, Truth)>) {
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
    let parsed = git_parse(args, OPTIONS);
    if parsed.uncertain() {
        return (unread(parsed), unknown(&["interactive"]));
    }
    let interactive = ["interactive", "patch", "edit"]
        .iter()
        .any(|name| parsed.has(name));
    let paths = parsed.operands().into_iter().cloned().collect();
    (
        on_pathspecs(parsed, paths),
        vec![("interactive", Truth::from_bool(interactive))],
    )
}

/// The options of `git branch`, from git 2.56, its hidden one included.
const BRANCH: &[Opt] = &[
    both('v', "verbose", Takes::Nothing),
    QUIET,
    both('t', "track", Takes::Optional),
    long("set-upstream", Takes::Nothing),
    both('u', "set-upstream-to", Takes::Value),
    long("unset-upstream", Takes::Nothing),
    long("color", Takes::Optional),
    both('r', "remotes", Takes::Nothing),
    long("contains", Takes::Value),
    long("no-contains", Takes::Value),
    long("with", Takes::Value),
    long("without", Takes::Value),
    long("abbrev", Takes::Optional),
    both('a', "all", Takes::Nothing),
    both('d', "delete", Takes::Nothing),
    short('D', Takes::Nothing),
    both('m', "move", Takes::Nothing),
    short('M', Takes::Nothing),
    long("omit-empty", Takes::Nothing),
    both('c', "copy", Takes::Nothing),
    short('C', Takes::Nothing),
    both('l', "list", Takes::Nothing),
    long("show-current", Takes::Nothing),
    long("create-reflog", Takes::Nothing),
    long("edit-description", Takes::Nothing),
    long("delete-merged", Takes::Value),
    long("dry-run", Takes::Nothing),
    both('f', "force", Takes::Nothing),
    long("merged", Takes::Value),
    long("no-merged", Takes::Value),
    long("forked", Takes::Value),
    long("column", Takes::Optional),
    long("sort", Takes::Value),
    long("points-at", Takes::Value),
    both('i', "ignore-case", Takes::Nothing),
    long("recurse-submodules", Takes::Nothing),
    long("format", Takes::Value),
];

/// `git branch`, whose operands get the fallback's effects.
fn branch(args: &[Arg]) -> (Behavior, Vec<(&'static str, Truth)>) {
    let parsed = git_parse(args, BRANCH);
    let changes = if parsed.uncertain() {
        Truth::Unknown
    } else {
        branch_changes(&parsed)
    };
    let behavior = Behavior {
        options: Reading::Known(vec![parsed]),
        ..fallback(args)
    };
    (behavior, vec![("changes_branches", changes)])
}

/// Returns whether `git branch` deletes, renames, copies, overwrites or retracks a branch, as
/// the one action its options select decides.
///
/// Without an action it lists branches when given no operand, and otherwise creates one, which
/// overwrites a branch only with `--force`.
fn branch_changes(parsed: &Parsed) -> Truth {
    // A word that may be none or several leaves the number of operands unknown.
    let operands = parsed.operands();
    if !operands.iter().all(|operand| operand.is_one_word()) {
        return Truth::Unknown;
    }
    let valued = |name: &str| !parsed.values(name).is_empty();
    let filters = [
        "contains",
        "no-contains",
        "with",
        "without",
        "merged",
        "no-merged",
        "points-at",
        "forked",
    ];
    let actions = [
        (parsed.has("delete") || parsed.has("D"), Truth::Yes),
        (parsed.has("move") || parsed.has("M"), Truth::Yes),
        (parsed.has("copy") || parsed.has("C"), Truth::Yes),
        (valued("set-upstream-to"), Truth::Yes),
        (parsed.has("unset-upstream"), Truth::Yes),
        (
            valued("delete-merged"),
            Truth::from_bool(!parsed.has("dry-run")),
        ),
        (parsed.has("show-current"), Truth::No),
        (parsed.has("edit-description"), Truth::No),
        (
            parsed.has("list") || filters.iter().any(|name| valued(name)),
            Truth::No,
        ),
    ];
    let mut selected = actions
        .iter()
        .filter(|&&(selected, _)| selected)
        .map(|&(_, changes)| changes);
    match (selected.next(), selected.next()) {
        (Some(changes), None) => changes,
        (None, _) if operands.is_empty() => Truth::No,
        (None, _) if operands.len() <= 2 => Truth::from_bool(parsed.has("force")),
        // git refuses more than one action, or more than two operands to create a branch from.
        _ => Truth::Unknown,
    }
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

/// What a `git push` asks the remote for, as far as the local repository settles it; each is
/// `None` where it does not. These are the refs the client requests: the remote's own aliases
/// and hooks are trusted (ADR 17).
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Push {
    /// The remote refs it updates, as full names.
    pub(crate) pushed: Option<Vec<String>>,
    /// The remote refs it deletes, as full names.
    pub(crate) deleted: Option<Vec<String>>,
    /// The default branch of the remote it pushes to, as git last saw it, as a full name.
    pub(crate) remote_default: Option<String>,
    /// Whether it may overwrite a ref without a fast-forward, a lease included.
    pub(crate) force: Option<bool>,
    /// Whether it forces only through leases pinned to a full object id.
    pub(crate) pinned_lease: Option<bool>,
}

/// Returns the sources a push's refspecs name, which the repository must resolve.
pub(crate) fn push_sources(parsed: &Parsed) -> Vec<String> {
    let operands = parsed.operands();
    operands
        .get(1..)
        .unwrap_or_default()
        .iter()
        .filter_map(|refspec| refspec.literal())
        .map(|text| text.trim_start_matches('+'))
        .map(|text| text.split_once(':').map_or(text, |(source, _)| source))
        .filter(|source| !source.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Works out what a push asks for from its parsed argv and what the repository holds, which
/// only the answers the argv settles alone do without.
pub(crate) fn resolve_push(parsed: &Parsed, state: Option<&PushState>) -> Push {
    if parsed.uncertain() {
        return Push::default();
    }
    // A dry run updates nothing.
    if parsed.has("dry-run") {
        return Push {
            pushed: Some(Vec::new()),
            deleted: Some(Vec::new()),
            force: Some(false),
            pinned_lease: Some(false),
            ..Push::default()
        };
    }
    let argv = forced_by_argv(parsed);
    // An explicit `src:dst` bypasses the push mappings, and git refuses a mirror with one.
    let operands = parsed.operands();
    let refspecs = operands.get(1..).unwrap_or_default();
    let explicit = !refspecs.is_empty()
        && refspecs
            .iter()
            .all(|refspec| refspec.literal().is_some_and(|text| text.contains(':')))
        && parsed
            .values("recurse-submodules")
            .last()
            .is_some_and(|mode| pushes_no_submodule(mode));
    let Some(state) = state else {
        return Push {
            force: argv.filter(|forced| *forced || explicit),
            pinned_lease: pinned_lease(parsed, None),
            ..Push::default()
        };
    };
    let operands = parsed.operands();
    let (repository, refspecs) = match operands.split_first() {
        Some((repository, refspecs)) => (Some(*repository), refspecs),
        // `--repo` names the repository only when no operand does.
        None => (parsed.values("repo").last().copied(), &[][..]),
    };
    let remote = match repository {
        Some(repository) => repository
            .literal()
            .filter(|name| is_remote(state, name))
            .map(str::to_owned),
        None => default_remote(state),
    };
    let requested = remote
        .as_deref()
        .and_then(|remote| requested(parsed, refspecs, remote, state));
    let (pushed, deleted) = requested.unzip();
    Push {
        pushed,
        deleted,
        remote_default: remote
            .as_deref()
            .and_then(|remote| remote_default(state, remote)),
        force: match argv {
            Some(true) => Some(true),
            Some(false) if forced_by_config(state) => Some(true),
            Some(false) if !recurses(parsed, state) => Some(false),
            Some(false) | None => None,
        },
        pinned_lease: pinned_lease(parsed, Some(state)),
    }
}

/// Returns whether the argv forces a push: `-f`, `--mirror`, a `+` refspec or a lease; `None`
/// when a refspec's text is unknown.
fn forced_by_argv(parsed: &Parsed) -> Option<bool> {
    if parsed.has("force") || parsed.has("mirror") || !leases(parsed).is_empty() {
        return Some(true);
    }
    let operands = parsed.operands();
    let mut plus = false;
    for refspec in operands.get(1..).unwrap_or_default() {
        plus |= refspec.literal()?.starts_with('+');
    }
    Some(plus)
}

/// Returns whether the repository's config forces a push: a mirror, or a push mapping with `+`.
fn forced_by_config(state: &PushState) -> bool {
    state.config.iter().any(|(key, value)| {
        let key = key.to_ascii_lowercase();
        match setting(&key, "remote") {
            Some("push") => value.starts_with('+'),
            Some("mirror") => !matches!(value.as_str(), "false" | "no" | "off" | "0"),
            _ => false,
        }
    })
}

/// Returns the name of a lowercase setting in a section with a subsection, such as `push` for
/// `remote.origin.push` in `remote`.
fn setting<'a>(key: &'a str, section: &str) -> Option<&'a str> {
    let rest = key.strip_prefix(section)?.strip_prefix('.')?;
    Some(rest.rsplit_once('.')?.1)
}

/// Returns whether a push may also push submodules, which push through their own config.
fn recurses(parsed: &Parsed, state: &PushState) -> bool {
    match parsed.values("recurse-submodules").last() {
        Some(mode) => !pushes_no_submodule(mode),
        None => [
            state.value("push.recurseSubmodules"),
            state.value("submodule.recurse"),
        ]
        .into_iter()
        .any(|mode| {
            mode.is_some_and(|mode| !matches!(mode, "check" | "no" | "false" | "off" | "0"))
        }),
    }
}

/// Returns the values of the leases a push gives, in order, `None` for one without a value; a
/// `--no-force-with-lease` drops those before it.
fn leases(parsed: &Parsed) -> Vec<Option<&Arg>> {
    let mut leases = Vec::new();
    for item in &parsed.items {
        if let Item::Flag {
            option,
            value,
            negated,
            ..
        } = item
            && option.is("force-with-lease")
        {
            if *negated {
                leases.clear();
            } else {
                leases.push(value.as_ref());
            }
        }
    }
    leases
}

/// Returns whether a name is a configured remote, rather than a URL, a path or a group.
fn is_remote(state: &PushState, name: &str) -> bool {
    !state.values(&format!("remote.{name}.url")).is_empty()
}

/// Returns the remote a push without one goes to: the branch's push remote, the default push
/// remote, the branch's remote, or the only remote there is.
fn default_remote(state: &PushState) -> Option<String> {
    let branch = state.head.as_deref()?.strip_prefix("refs/heads/")?;
    let named = state
        .value(&format!("branch.{branch}.pushRemote"))
        .or_else(|| state.value("remote.pushDefault"))
        .or_else(|| state.value(&format!("branch.{branch}.remote")));
    if let Some(name) = named {
        return is_remote(state, name).then(|| name.to_owned());
    }
    let mut remotes: Vec<&str> = state
        .config
        .iter()
        .filter_map(|(key, _)| {
            let rest = key.strip_prefix("remote.")?;
            rest.strip_suffix(".url")
        })
        .collect();
    remotes.dedup();
    match remotes.as_slice() {
        [only] => Some((*only).to_owned()),
        _ => None,
    }
}

/// Returns a remote's default branch as git last saw it, from its remote-tracking `HEAD`, or
/// `None` when a push to it may reach another URL than the one that `HEAD` came from.
fn remote_default(state: &PushState, remote: &str) -> Option<String> {
    let rewritten = state.config.iter().any(|(key, _)| {
        let key = key.to_ascii_lowercase();
        matches!(setting(&key, "url"), Some("insteadof" | "pushinsteadof"))
    });
    if rewritten
        || state.values(&format!("remote.{remote}.url")).len() != 1
        || !state.values(&format!("remote.{remote}.pushurl")).is_empty()
    {
        return None;
    }
    let head = format!("refs/remotes/{remote}/HEAD");
    let tracking = format!("refs/remotes/{remote}/");
    state
        .refs
        .iter()
        .find(|(name, _)| *name == head)
        .and_then(|(_, target)| target.as_deref()?.strip_prefix(tracking.as_str()))
        .map(|branch| format!("refs/heads/{branch}"))
}

/// Returns the remote refs a push updates and deletes, or `None` when the local repository does
/// not settle them.
fn requested(
    parsed: &Parsed,
    refspecs: &[&Arg],
    remote: &str,
    state: &PushState,
) -> Option<(Vec<String>, Vec<String>)> {
    let enabled = |value: Option<&str>| {
        value.is_some_and(|value| !matches!(value, "false" | "no" | "off" | "0"))
    };
    // These push refs the command does not name, or map the ones it does.
    let enumerates = ["all", "mirror", "tags", "prune", "follow-tags"]
        .iter()
        .any(|name| parsed.has(name));
    let configured = enabled(state.value(&format!("remote.{remote}.mirror")))
        || enabled(state.value("push.followTags"))
        || !state.values(&format!("remote.{remote}.push")).is_empty();
    if enumerates || configured || recurses(parsed, state) {
        return None;
    }
    if refspecs.is_empty() {
        return (!parsed.has("delete")).then(|| default_push(state, remote))?;
    }
    let mut pushed = Vec::new();
    let mut deleted = Vec::new();
    for refspec in refspecs {
        let text = refspec.literal()?.trim_start_matches('+');
        if text.contains('*') || text == ":" {
            return None;
        }
        // A destination is the name git asks the remote for only when it is a full one.
        let full = |name: &str| name.starts_with("refs/").then(|| name.to_owned());
        if parsed.has("delete") {
            deleted.push(full(text)?);
            continue;
        }
        match text.split_once(':') {
            Some(("", destination)) => deleted.push(full(destination)?),
            Some((source, destination)) => {
                source_ref(state, source)?;
                pushed.push(full(destination)?);
            }
            None => match source_ref(state, text)? {
                Source::Ref(name)
                    if name.starts_with("refs/heads/") || name.starts_with("refs/tags/") =>
                {
                    pushed.push(name);
                }
                Source::Ref(_) | Source::Object => return None,
            },
        }
    }
    Some((pushed, deleted))
}

/// Returns what a push without a refspec updates, as `push.default` says, or `None` when that
/// is not one branch named in the repository.
fn default_push(state: &PushState, remote: &str) -> Option<(Vec<String>, Vec<String>)> {
    let current = state.head.clone()?;
    let branch = current.strip_prefix("refs/heads/")?;
    let upstream_remote = state.value(&format!("branch.{branch}.remote"));
    let upstream = state.value(&format!("branch.{branch}.merge"));
    let mode = state
        .value("push.default")
        .unwrap_or("simple")
        .to_ascii_lowercase();
    let pushed = match mode.as_str() {
        "nothing" => Vec::new(),
        "current" => vec![current],
        // `simple` pushes the branch to the same name, and to its upstream only when that is
        // the same name.
        "simple" if upstream_remote != Some(remote) => vec![current],
        "simple" if upstream == Some(current.as_str()) => vec![current],
        "upstream" | "tracking" if upstream_remote == Some(remote) => vec![upstream?.to_owned()],
        _ => return None,
    };
    Some((pushed, Vec::new()))
}

/// What a refspec's source resolves to.
enum Source {
    /// A ref, by its full name.
    Ref(String),
    /// A commit that no branch holds, as a detached `HEAD` is.
    Object,
}

/// Returns what a refspec's source resolves to, or `None` when the repository does not settle
/// it: no ref or several, which may be an object id, the all-zero one included, which deletes.
fn source_ref(state: &PushState, source: &str) -> Option<Source> {
    let candidates = [
        format!("refs/{source}"),
        format!("refs/tags/{source}"),
        format!("refs/heads/{source}"),
        format!("refs/remotes/{source}"),
        format!("refs/remotes/{source}/HEAD"),
    ];
    let mut found = state.refs.iter().filter(|(name, _)| {
        candidates.contains(name) || (source.starts_with("refs/") && name == source)
    });
    match (found.next(), found.next()) {
        (Some((name, None)), None) => Some(Source::Ref(name.clone())),
        (None, None) if source == "HEAD" => {
            Some(state.head.clone().map_or(Source::Object, Source::Ref))
        }
        _ => None,
    }
}

/// Returns whether a push forces only through leases pinned to a full object id, at the
/// repository's hash width and not all zero; without the repository, only whether it surely
/// does not.
fn pinned_lease(parsed: &Parsed, state: Option<&PushState>) -> Option<bool> {
    let leases = leases(parsed);
    let operands = parsed.operands();
    let plus = operands
        .get(1..)
        .unwrap_or_default()
        .iter()
        .any(|refspec| refspec.literal().is_none_or(|text| text.starts_with('+')));
    // The id each lease expects, if it is one of a full length, which one of the repository's
    // object format is; any other lease follows what a ref resolves to when the push runs.
    let ids: Option<Vec<usize>> = leases
        .iter()
        .map(|lease| {
            let (_, expected) = (*lease)?.literal()?.split_once(':')?;
            let id = matches!(expected.len(), 40 | 64)
                && expected.bytes().all(|byte| byte.is_ascii_hexdigit())
                && expected.bytes().any(|byte| byte != b'0');
            id.then_some(expected.len())
        })
        .collect();
    let Some(ids) = ids else {
        return Some(false);
    };
    if leases.is_empty() || parsed.has("force") || parsed.has("mirror") || plus {
        return Some(false);
    }
    let state = state?;
    let width = match state.value("extensions.objectFormat") {
        Some("sha256") => 64,
        _ => 40,
    };
    Some(!forced_by_config(state) && ids.iter().all(|length| *length == width))
}
