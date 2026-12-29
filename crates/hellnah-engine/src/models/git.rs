//! git: force pushes, hard resets and the other ways to discard work, branch changes, and the
//! config keys and variables a call sets.
//!
//! A fact is `no` only where the argv decides it whatever git's configuration says.
//! Where configuration can decide it, as for a `git push` of a refspec without a colon, it is
//! unknown.
//! Every subcommand's operands get the fallback's unknown effects, relative to `-C`, except
//! for the `git config` forms whose only effect is on the file `--file` names, `git add` and
//! `git stash`, which act on the pathspecs their options leave, and the subcommands that write
//! or delete the paths they name in the work tree: `checkout`, `restore`, `clean` and `rm`.
//! For the subcommands the model reads options of, rules read them as git does.
//! A rule reads every option of the call, git's before the subcommand, such as `-C`, too.

use super::options::{
    Item, Leading, Opt, Parsed, Reading, Style, Syntax, Takes, both, long, parse, short, word_gives,
};
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::rc::Rc;

use crate::execution::Probe;
use crate::fs::Filter;
use crate::path::AbsPath;
use crate::repo::{CheckoutState, PushState, Repo};
use std::sync::{Arc, LazyLock};

use super::published::{self, Cleanup, Published};
use super::{
    Behavior, Child, ChildCwd, Cloned, EffectSpec, Output, RepositoryChange, Revision, Shell,
    Spawn, climbs_after_a_name, code, fallback, join, literal, opaque, unread_unless_given,
};
use crate::execution::{Arg, Content, EffectKind, Operation, Recursion, Stream, Subcommand};
use crate::request::Dialect;
use crate::truth::Truth;

/// Returns the facts a git subcommand defines.
pub(super) fn facts(subcommand: &[String]) -> &'static [&'static str] {
    match subcommand.first().map(String::as_str) {
        Some("clean") => &["clean_deletes"],
        Some("reset") => &["hard"],
        Some("checkout" | "restore" | "checkout-index" | "switch") => &["discards_changes"],
        Some("branch") => &["changes_branches"],
        Some(_) | None => &[],
    }
}

/// The list of the config keys a git call sets, from `-c`, `--config-env` and a `git config`
/// that writes or removes a key, each as [`canonical_key`] writes it.
pub(crate) const CONFIG: &str = "config";

/// The list of the variables the command line sets for a git call.
pub(crate) const ENV: &str = "env";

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

/// The options of `git stash show`: the diff options, and those for the untracked files.
static STASH_SHOW: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    let own = [
        both('u', "include-untracked", Takes::Nothing),
        long("only-untracked", Takes::Nothing),
    ];
    [&own, DIFF_OPTIONS].concat()
});

/// Returns the options of a `git stash` subcommand other than `push`, `save`, `show` and
/// `list`, from git 2.56; `branch`, `clear`, `create` and `import` take none.
fn stash_options(subcommand: &str) -> &'static [Opt] {
    const POP: &[Opt] = &[long("index", Takes::Nothing), QUIET];
    const STORE: &[Opt] = &[both('m', "message", Takes::Value), QUIET];
    const EXPORT: &[Opt] = &[long("print", Takes::Nothing), long("to-ref", Takes::Value)];
    match subcommand {
        "pop" | "apply" => POP,
        "drop" => &[QUIET],
        "store" => STORE,
        "export" => EXPORT,
        _ => &[],
    }
}

/// `git stash`, whose options alone mean `push` and end at its first operand.
///
/// `push` acts on its pathspecs, while the words after `save`'s options are its message.
/// The other subcommands get the fallback's effects.
fn stash(args: &[Arg]) -> Behavior {
    let (words, options, stop_at_operand): (&[Arg], &'static [Opt], bool) = match args.split_first()
    {
        Some((Arg::Literal(word), rest)) if word == "push" => (rest, STASH_PUSH.as_slice(), false),
        Some((Arg::Literal(word), rest)) if word == "save" => (rest, STASH_SAVE, false),
        Some((Arg::Literal(word), _)) if word.starts_with('-') => {
            (args, STASH_PUSH.as_slice(), true)
        }
        // `list` and `show` hand their words to log and diff, whose options are not the stash's,
        // so a rule on one of the stash's reads the raw words.
        Some((Arg::Literal(word), rest)) if word == "list" || word == "show" => {
            let options = if word == "list" { &LOG } else { &STASH_SHOW };
            return Behavior {
                options: Reading::Raw,
                ..inspect(rest, options)
            };
        }
        Some((Arg::Literal(word), rest)) => {
            return Behavior {
                options: Reading::Known(vec![git_parse(rest, stash_options(word))]),
                ..fallback(args)
            };
        }
        None | Some(_) => return fallback(args),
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
        return unread(parsed);
    }
    if args.first().and_then(Arg::literal) == Some("save") {
        return Behavior {
            options: Reading::Known(vec![parsed]),
            ..Behavior::nothing()
        };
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
    on_pathspecs(parsed, paths, EffectKind::Unknown)
}

/// What a command that acts on its pathspecs does with options it read: an effect of `kind` on
/// each of `paths`, a symlink itself rather than its target, as git stages a link, and with
/// `--pathspec-from-file` on the file it names, unless `-` names stdin, and on the unknown paths
/// that file lists.
fn on_pathspecs(parsed: Parsed, mut paths: Vec<Arg>, kind: EffectKind) -> Behavior {
    let mut lists = Vec::new();
    for file in parsed.values("pathspec-from-file") {
        if file.literal() != Some("-") {
            lists.push(file.clone());
        }
        paths.push(Arg::unknown());
    }
    Behavior {
        options: Reading::Known(vec![parsed]),
        ..Behavior::nothing()
            .on_each_link(kind, &paths, &Recursion::No)
            .on_each(kind, &lists, &Recursion::No)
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
    .on_each(EffectKind::Unknown, [&Arg::unknown()], &Recursion::No)
}

/// Returns the key a `-c NAME[=VALUE]` or `--config-env NAME=VARIABLE` setting sets: git ends
/// the name of `-c` at the first `=`, and that of `--config-env` at the last.
fn setting_key(option: &Opt, setting: &str) -> String {
    let split = if option.is("c") {
        setting.split_once('=')
    } else {
        setting.rsplit_once('=')
    };
    canonical_key(split.map_or(setting, |(name, _)| name))
}

/// Returns a config key as git writes it: the section and the variable name in lowercase, and a
/// subsection between them as written.
fn canonical_key(key: &str) -> String {
    let (Some((section, _)), Some((head, variable))) = (key.split_once('.'), key.rsplit_once('.'))
    else {
        return key.to_ascii_lowercase();
    };
    let subsection = head.get(section.len()..).unwrap_or_default();
    format!(
        "{}{subsection}.{}",
        section.to_ascii_lowercase(),
        variable.to_ascii_lowercase()
    )
}

/// git's own commands, which no alias can hide; any other name may be an alias or a program on
/// `PATH`, which can run anything.
const COMMANDS: &str = "\
    add am annotate apply archive bisect blame branch bundle cat-file check-attr \
    check-ignore check-mailmap check-ref-format checkout checkout-index cherry cherry-pick \
    clean clone commit commit-tree config count-objects describe diff diff-files diff-index \
    diff-tree fetch for-each-ref format-patch fsck gc grep hash-object help init log ls-files \
    ls-remote ls-tree merge merge-base merge-tree mv name-rev notes pull push range-diff \
    read-tree rebase reflog remote reset restore rev-list rev-parse revert rm shortlog show show-branch show-ref \
    sparse-checkout stash status submodule switch symbolic-ref tag update-index update-ref \
    var version worktree write-tree";

/// Returns whether one of git's own options points it at a repository or config other than the
/// one it finds.
fn points_elsewhere(globals: &[Item]) -> bool {
    globals.iter().any(|item| {
        matches!(item, Item::Flag { option, value, .. }
            if ["git-dir", "work-tree", "namespace", "bare", "c", "config-env"]
                .iter()
                .any(|name| option.is(name))
                && !sets_identity(option, value.as_ref()))
    })
}

/// The settings of the identity commits carry, which name no program and point git at no other
/// repository or config.
const IDENTITY: &[&str] = &[
    "user.name",
    "user.email",
    "author.name",
    "author.email",
    "committer.name",
    "committer.email",
];

/// The variables that set a commit's author and committer, which name no program, repository
/// or config.
pub(crate) const IDENTITY_VARIABLES: &[&str] = &[
    "GIT_AUTHOR_NAME",
    "GIT_AUTHOR_EMAIL",
    "GIT_AUTHOR_DATE",
    "GIT_COMMITTER_NAME",
    "GIT_COMMITTER_EMAIL",
    "GIT_COMMITTER_DATE",
];

/// Returns whether a git option before the subcommand is a `-c` that sets only an identity.
fn sets_identity(option: &Opt, value: Option<&Arg>) -> bool {
    option.is("c")
        && value
            .and_then(Arg::literal)
            .is_some_and(|setting| IDENTITY.contains(&setting_key(option, setting).as_str()))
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

pub(super) fn behavior(
    args: &[Arg],
    stdin: &Stream,
    assigned: &[String],
    exported: &BTreeSet<String>,
) -> Behavior {
    let mut behavior = call(args, stdin);
    // `--paginate` starts a pager even where the output is no terminal.
    if behavior.leading.options.has("paginate") {
        behavior.other_changes = behavior.other_changes.or(Truth::Unknown);
    }
    // An option before the subcommand may move or configure the new checkout.
    if !behavior.leading.options.items.is_empty() {
        behavior.cloned = None;
        behavior.initialized = None;
    }
    let config = keys_set(&behavior, args, assigned, exported);
    behavior.lists = vec![(CONFIG, config), (ENV, Some(assigned.to_vec()))];
    behavior.repository_change = Some(behavior.repository_change.unwrap_or(RepositoryChange::Any));
    behavior
}

/// Returns the config keys a call sets, from its options before the subcommand and a
/// `git config` write, or `None` when that is unknown.
fn keys_set(
    behavior: &Behavior,
    args: &[Arg],
    assigned: &[String],
    exported: &BTreeSet<String>,
) -> Option<Vec<String>> {
    // The environment may pass settings for each call, and the command may also name a file
    // git reads them from; `GIT_CONFIG_NOSYSTEM` only skips one.
    let per_call = |name: &String| {
        name == "GIT_CONFIG_PARAMETERS"
            || name == "GIT_CONFIG_COUNT"
            || name.starts_with("GIT_CONFIG_KEY_")
            || name.starts_with("GIT_CONFIG_VALUE_")
    };
    if exported.iter().any(per_call)
        || assigned
            .iter()
            .any(|name| name.starts_with("GIT_CONFIG") && name != "GIT_CONFIG_NOSYSTEM")
    {
        return None;
    }
    let command = match &behavior.subcommand {
        // A call whose options before the subcommand are unread may set any key.
        Subcommand::Partial(words) if words.is_empty() => return None,
        Subcommand::Known(words) | Subcommand::Partial(words) => words,
    };
    let mut keys = Vec::new();
    for item in &behavior.leading.options.items {
        if let Item::Flag {
            option,
            value: Some(setting),
            ..
        } = item
            && (option.is("c") || option.is("config-env"))
        {
            keys.push(setting_key(option, setting.literal()?));
        }
    }
    let rest = args.get(behavior.leading.words..)?;
    match command.first().map(String::as_str) {
        Some("config") => keys.extend(config_keys(&config_options(rest)?, rest)?),
        // A new repository takes the settings `--config` and a template give it, in any
        // spelling git accepts: `-c` in a group of short options, or an abbreviated long one.
        Some("clone" | "init") => {
            let sets = rest.iter().any(|word| {
                word.literal()
                    .is_none_or(|text| match text.strip_prefix("--") {
                        Some(long) => {
                            let name = long.split('=').next().unwrap_or_default();
                            !name.is_empty()
                                && ("config".starts_with(name) || "template".starts_with(name))
                        }
                        None => text.starts_with('-') && text.contains('c'),
                    })
            });
            if sets {
                return None;
            }
        }
        _ => {}
    }
    // An include reads a file whose settings no key here names.
    let includes = keys.iter().any(|key| {
        let key = key.to_ascii_lowercase();
        let (section, variable) = (key.split('.').next(), key.rsplit('.').next());
        matches!(section, Some("include" | "includeif")) && variable == Some("path")
    });
    (!includes).then_some(keys)
}

/// Returns git's own commands.
pub(crate) fn subcommands() -> impl Iterator<Item = &'static str> {
    COMMANDS.split_whitespace()
}

/// Returns whether a subcommand acts on the repository git finds from its working directory:
/// every one of git's own but `init` and `clone`, which act on the one their operand names, and
/// `version` and `help`, which need none. An alias may run anything.
pub(crate) fn acts_on_repository(subcommand: &str) -> bool {
    COMMANDS.split_whitespace().any(|known| known == subcommand)
        && !matches!(subcommand, "init" | "clone" | "version" | "help")
}

/// Returns whether a `git config` call acts on a file other than the repository's own: with
/// `--global`, `--system` or `--file` in any spelling git reads.
fn config_elsewhere(parsed: &Parsed) -> bool {
    parsed.has("global") || parsed.has("system") || !parsed.values("file").is_empty()
}

/// What a git call does, its lists aside.
fn call(args: &[Arg], stdin: &Stream) -> Behavior {
    let mut cwd: Option<Arg> = None;
    let mut repository_paths = Vec::new();
    let mut runs_programs = None;
    let mut globals = Vec::new();
    let mut index = 0;
    // An option the table does not hold may end git before the subcommand, as
    // `--html-path` does, so then no word is known to be an option.
    let unread = || Behavior {
        subcommand: Subcommand::Partial(Vec::new()),
        options: Reading::Unknown,
        ..opaque(
            args,
            "git options the model cannot read may hide a command git runs",
        )
    };
    // git's own options before the subcommand.
    let command = loop {
        let Some(arg) = args.get(index) else {
            return Behavior::nothing();
        };
        index += 1;
        let Some((word, name, attached)) = option_word(arg) else {
            return unread();
        };
        // A value of unknown text is one word when quoted, as `-C "$repo"` is, but an unquoted
        // one may be several, so the subcommand may come later.
        let mut value = || -> Option<Arg> {
            let value = attached.clone().or_else(|| {
                let next = args.get(index).cloned();
                index += 1;
                next
            });
            value.filter(Arg::is_one_word)
        };
        if let Some(printed) = prints_and_ends(name, attached.as_ref()) {
            return printed;
        }
        if !name.starts_with('-') {
            break word.to_owned();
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
            // Configuration from the command line can name programs to run, such as a pager,
            // though an identity names none.
            ("-c" | "--config-env" | "--exec-path", Some(value))
                if !sets_identity(option, Some(value)) =>
            {
                runs_programs =
                    Some("git runs with configuration or programs from its command line");
            }
            ("--git-dir" | "--work-tree", Some(path)) => {
                // git places the paths a subcommand names in a work tree of unknown name too.
                if name == "--work-tree" && path.literal().is_none() {
                    cwd = Some(Arg::unknown());
                }
                repository_paths.push(path.clone());
            }
            _ => {}
        }
        globals.push(Item::Flag {
            option,
            value,
            negated: false,
            word: Rc::from(word),
        });
    };
    let (command, rest) = dispatched(command, args.get(index..).unwrap_or_default());
    let rest = &*rest;
    let subcommand = subcommand(&command, rest);
    let (mut behavior, facts) = run_subcommand(&command, rest);
    behavior.repository_change = untold_change(&command, rest).or(behavior.repository_change);
    behavior.published = message_field(&command, &behavior.options, &globals, stdin);
    behavior.stdout = printed(&command, rest);
    behavior.leading = Leading {
        options: Parsed {
            items: globals,
            ..Parsed::default()
        },
        words: index,
    };
    if command == "push" && push_runs_programs(rest) {
        runs_programs = Some("git push may run a program from its command line or push submodules");
    }
    let mut behavior = place(behavior, &command, repository_paths, cwd.as_ref());
    if acts_here(&command, rest, &behavior.leading.options.items) {
        behavior.repository = Some(cwd.unwrap_or_else(|| literal(".")));
    }
    if let Some(reason) = runs_programs {
        behavior.children.push(Child::Opaque(reason));
    }
    behavior.subcommand = subcommand;
    behavior.facts = facts;
    behavior
}

/// Returns the words a rule may name a call by: its subcommand, and for `git worktree` the action,
/// which git takes only from the next word.
fn subcommand(command: &str, rest: &[Arg]) -> Subcommand {
    let mut words = vec![command.to_owned()];
    if let ("worktree", Some(action)) = (command, rest.first()) {
        let Some(action) = action.literal() else {
            return Subcommand::Partial(words);
        };
        words.push(action.to_owned());
    }
    Subcommand::Known(words)
}

/// Returns whether calls may be reported by these words, so that a rule can name them.
pub(crate) fn names_calls(words: &[String]) -> bool {
    match words {
        [] | [_] => true,
        [command, _] => command == "worktree",
        _ => false,
    }
}

/// Returns what git does for an option before its subcommand that prints something and ends git,
/// leaving the words after it unread, or `None` for any other.
fn prints_and_ends(name: &str, attached: Option<&Arg>) -> Option<Behavior> {
    let printed = match name {
        "-v" | "--version" => Behavior::complete(),
        // Help for a word may open a viewer.
        "-h" | "--help" => Behavior::nothing(),
        "--exec-path" if attached.is_none() => Behavior::nothing(),
        _ => return None,
    };
    Some(Behavior {
        options: Reading::Unknown,
        ..printed
    })
}

/// Returns what a call prints, which is known for a branch, for one revision and for the merge base
/// of two, which may have none.
/// `--short` and `--verify` may print nothing.
fn printed(command: &str, rest: &[Arg]) -> Output {
    let words: Option<Vec<&str>> = rest.iter().map(Arg::literal).collect();
    match (command, words.as_deref()) {
        ("branch", Some(["--show-current"])) | ("rev-parse", Some(["--abbrev-ref", "HEAD"])) => {
            Output::Branch
        }
        ("rev-parse", Some([revision])) if is_plain_revision(revision) => Output::Revision,
        ("merge-base", Some([one, other])) if !one.starts_with('-') && !other.starts_with('-') => {
            Output::Stream(Stream::Holds(Content::IdOrNothing))
        }
        _ => Output::Stream(Stream::Unknown),
    }
}

/// Returns whether a word is one revision, for which git prints one line, and no shell splits or
/// expands that, as for `HEAD~1` and `HEAD^{tree}`. `a..b` and `HEAD^-` print a line for each side,
/// and a revision with an `@`, such as `@{u}`, may print nothing.
fn is_plain_revision(word: &str) -> bool {
    word.starts_with(|first: char| first.is_ascii_alphanumeric())
        && !word.contains("..")
        && !word.contains("^-")
        && word
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "._/~^{}:-".contains(character))
}

/// Returns whether a call acts on the repository git finds from its directory, given the options
/// before the subcommand. A `git config` whose options its parse cannot place, such as `--blob`,
/// may act elsewhere.
fn acts_here(command: &str, rest: &[Arg], globals: &[Item]) -> bool {
    acts_on_repository(command)
        && !points_elsewhere(globals)
        && (command != "config"
            || config_options(rest).is_some_and(|parsed| !config_elsewhere(&parsed)))
}

/// Returns the subcommand git runs and its words: `git SUBCOMMAND --help …` runs as
/// `git help SUBCOMMAND …`, and one of git's own commands with `-h` alone prints its usage, as
/// `git help` alone prints the commands.
fn dispatched(command: String, rest: &[Arg]) -> (String, Cow<'_, [Arg]>) {
    match rest.split_first() {
        Some((first, after)) if first.literal() == Some("--help") => (
            "help".to_owned(),
            std::iter::once(literal(&command))
                .chain(after.iter().cloned())
                .collect(),
        ),
        Some((first, []))
            if first.literal() == Some("-h") && subcommands().any(|own| own == command) =>
        {
            ("help".to_owned(), Cow::Borrowed(&[]))
        }
        _ => (command, Cow::Borrowed(rest)),
    }
}

/// Returns a word before git's subcommand as the word, its name and the value attached to a
/// long option, which may be of unknown text when the word is one, as `--work-tree="$w"` is;
/// `None` for a word that may be several, or whose name is unknown.
fn option_word(arg: &Arg) -> Option<(&str, &str, Option<Arg>)> {
    match arg {
        Arg::Literal(text) => Some(match text.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (text, name, Some(literal(value))),
            _ => (text, text, None),
        }),
        Arg::Unknown {
            prefix,
            one_word: true,
            ..
        } if prefix.starts_with("--") => {
            let (name, value) = prefix.split_once('=')?;
            // The option's name alone, since its value is unknown, even whether it is empty.
            Some((
                name,
                name,
                Some(Arg::Unknown {
                    prefix: value.to_owned(),
                    one_word: true,
                    content: None,
                }),
            ))
        }
        Arg::Unknown { .. } | Arg::Below { .. } | Arg::Pipe(_) => None,
    }
}

/// Returns the message a `git commit` or `git tag` publishes, from its options and git's own
/// before it, `globals`, and nothing for any other subcommand.
fn message_field(
    command: &str,
    options: &Reading,
    globals: &[Item],
    stdin: &Stream,
) -> published::Fields<Arg> {
    let ("commit" | "tag", Reading::Known(readings)) = (command, options) else {
        return Vec::new();
    };
    let [parsed] = readings.as_slice() else {
        return Vec::new();
    };
    // Settings the command line gives git are not the user's own, and may change the message as
    // `commit.cleanup` does, though an identity does not.
    let configured = globals.iter().any(|item| {
        matches!(item, Item::Flag { option, value, .. }
            if (option.is("c") || option.is("config-env")) && !sets_identity(option, value.as_ref()))
    });
    let message = message(command, parsed, stdin).filter(|_| !configured);
    vec![(published::MESSAGE, message)]
}

/// Adds the effects on the paths `--git-dir` and `--work-tree` name, which the parse knows are
/// paths even when one starts with a dash, and places every path, a message file's too, in the
/// directory each `-C` leads to, where git reads a relative one; `init` enters its own
/// directory first.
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
    let mut behavior = behavior.on_each(EffectKind::Unknown, &repository_paths, &Recursion::No);
    if let Some(directory) = directory {
        for effect in &mut behavior.effects {
            effect.path = join(directory, &effect.path);
        }
        if let Some(revision) = &mut behavior.revision {
            revision.effect.path = join(directory, &revision.effect.path);
        }
        for (_, field) in &mut behavior.published {
            if let Some(Published {
                source: published::Source::File(path),
                ..
            }) = field
            {
                *path = join(directory, path);
            }
        }
    }
    behavior
}

/// Returns what a subcommand does and its facts.
fn run_subcommand(command: &str, rest: &[Arg]) -> (Behavior, Vec<(&'static str, Truth)>) {
    match command {
        // Their words name topics and what to print, never a path. Help with words may open a
        // viewer, which `help.format` and the options choose, while alone it prints.
        "version" => (Behavior::complete(), Vec::new()),
        "help" if rest.is_empty() => (Behavior::complete(), Vec::new()),
        "help" => (Behavior::nothing(), Vec::new()),
        "config" => (config(rest), Vec::new()),
        "log" => (inspect(rest, &LOG), Vec::new()),
        "show" => (inspect_with(rest, &LOG, staged), Vec::new()),
        "diff" => (inspect_with(rest, &DIFF, files), Vec::new()),
        "format-patch" => (format_patch(rest), Vec::new()),
        "status" => (inspect_with(rest, STATUS, files), Vec::new()),
        "rev-parse" => (inspect(rest, REV_PARSE), Vec::new()),
        "ls-files" => (inspect_with(rest, LS_FILES, files), Vec::new()),
        "check-ignore" => (inspect(rest, CHECK_IGNORE), Vec::new()),
        "check-attr" => (inspect(rest, CHECK_ATTR), Vec::new()),
        "show-ref" => (inspect(rest, SHOW_REF), Vec::new()),
        "cherry" => (inspect(rest, CHERRY), Vec::new()),
        "count-objects" => (inspect(rest, COUNT_OBJECTS), Vec::new()),
        "diff-tree" => (inspect(rest, &DIFF_TREE), Vec::new()),
        "range-diff" => (inspect(rest, &RANGE_DIFF), Vec::new()),
        "merge-base" => (inspect(rest, MERGE_BASE), Vec::new()),
        "rev-list" => (inspect(rest, &REV_LIST), Vec::new()),
        "shortlog" => (inspect(rest, &SHORTLOG), Vec::new()),
        "describe" => (inspect(rest, DESCRIBE), Vec::new()),
        "blame" => (inspect_with(rest, BLAME, blamed), Vec::new()),
        "ls-tree" => (inspect(rest, LS_TREE), Vec::new()),
        "cat-file" => (inspect_with(rest, CAT_FILE, staged), Vec::new()),
        "for-each-ref" => (inspect(rest, FOR_EACH_REF), Vec::new()),
        "symbolic-ref" => (symbolic_ref(rest), Vec::new()),
        "reflog" => (reflog(rest), Vec::new()),
        "remote" => (remote(rest), Vec::new()),
        "checkout-index" => (read_with(rest, CHECKOUT_INDEX), checkout_index(rest)),
        "push" => (push(rest), Vec::new()),
        "reset" => (read_with(rest, RESET), reset(rest)),
        "checkout" => checkout(rest),
        "restore" => restore(rest),
        "switch" => (
            local(rest, SWITCH).unwrap_or_else(|| read_with(rest, SWITCH)),
            switch(rest),
        ),
        "fetch" => (fetch(rest), Vec::new()),
        "worktree" => (worktree(rest), Vec::new()),
        "clean" => clean(rest),
        "rm" => (rm(rest), Vec::new()),
        "add" => (add(rest), Vec::new()),
        "stash" => (stash(rest), Vec::new()),
        "branch" => branch(rest),
        "commit" => (commit(rest), Vec::new()),
        "tag" => (tag(rest), Vec::new()),
        "rebase" => (read_naming_programs(rest, REBASE, false), Vec::new()),
        "merge" => (read_naming_programs(rest, MERGE, true), Vec::new()),
        "cherry-pick" => (
            read_naming_programs(rest, CHERRY_PICK.as_slice(), false),
            Vec::new(),
        ),
        // A revert merges without the strategy it is given.
        "revert" => (
            local(rest, REVERT.as_slice()).unwrap_or_else(|| read_with(rest, REVERT.as_slice())),
            Vec::new(),
        ),
        "am" => (read_with(rest, AM), Vec::new()),
        "bisect" => (bisect(rest), Vec::new()),
        "submodule" => (submodule(rest), Vec::new()),
        "pull" => (pull(rest), Vec::new()),
        "archive" => (unread_unless_given(rest, &["--exec"]), Vec::new()),
        "grep" => (grep(rest), Vec::new()),
        "ls-remote" => (
            unread_unless_given(rest, &["--upload-pack", "--exec"]),
            Vec::new(),
        ),
        "clone" => (clone(rest), Vec::new()),
        "init" => (init(rest), Vec::new()),
        command if COMMANDS.split_whitespace().any(|known| known == command) => {
            (fallback(rest), Vec::new())
        }
        _ => (opaque(rest, "a git alias or external command"), Vec::new()),
    }
}

/// Returns how far a subcommand whose model does not say may change its repository, or `None` where
/// that is unknown, as with a word the model cannot read.
///
/// Those listed change its index, objects or files and none of its remotes, whatever their options
/// but two: `git apply` refuses a path inside `.git` without `--unsafe-paths`, and
/// `git archive --exec` names a program.
fn untold_change(command: &str, args: &[Arg]) -> Option<RepositoryChange> {
    let change = match command {
        "apply" | "read-tree" => RepositoryChange::Worktree,
        // It commits, as a cherry-pick does.
        "am" => RepositoryChange::Local,
        "archive" | "commit-tree" | "format-patch" | "hash-object" | "merge-tree" | "mv" | "rm"
        | "update-index" | "write-tree" => RepositoryChange::Nothing,
        _ => return None,
    };
    args.iter()
        .all(|arg| word_gives(arg, &["--unsafe-paths", "--exec"]) == Truth::No)
        .then_some(change)
}

/// The fallback's effects, with the options read as git reads them with `options`, as far as
/// it can place them.
fn read_with(args: &[Arg], options: &'static [Opt]) -> Behavior {
    Behavior {
        options: Reading::Known(vec![git_parse(args, options)]),
        ..fallback(args)
    }
}

/// The behavior of a subcommand whose operands name no path, as branches, commits and remotes
/// do, and that changes no remote when it has only `options`; `None` where it has another.
fn local(args: &[Arg], options: &'static [Opt]) -> Option<Behavior> {
    let parsed = git_options(args, options)?;
    Some(Behavior {
        options: Reading::Known(vec![parsed]),
        repository_change: Some(RepositoryChange::Local),
        ..Behavior::nothing()
    })
}

/// The options of `git fetch` that fetch only what its words name, into the repository's own
/// refs; any other may run a program, as `--upload-pack` does, write a branch's settings, as
/// `--set-upstream` does, or fetch other repositories.
const FETCH: &[Opt] = &[
    QUIET,
    both('v', "verbose", Takes::Nothing),
    long("progress", Takes::Nothing),
    both('p', "prune", Takes::Nothing),
    both('P', "prune-tags", Takes::Nothing),
    both('t', "tags", Takes::Nothing),
    both('n', "no-tags", Takes::Nothing),
    both('f', "force", Takes::Nothing),
    long("all", Takes::Nothing),
    long("atomic", Takes::Nothing),
    long("depth", Takes::Value),
    long("deepen", Takes::Value),
    long("unshallow", Takes::Nothing),
    long("dry-run", Takes::Nothing),
];

/// `git fetch`, which reads the repository its first operand names, which may be a path or a
/// bundle as well as a remote, and changes no remote with only [`FETCH`]'s options, while
/// `--upload-pack` names a program it runs. A fetch of named refs that prunes nothing only adds
/// and moves refs.
fn fetch(args: &[Arg]) -> Behavior {
    let Some(mut behavior) = local(args, FETCH) else {
        return unread_unless_given(args, &["--upload-pack"]);
    };
    let operands = match &behavior.options {
        Reading::Known(readings) => readings.first().map(Parsed::operands),
        _ => None,
    };
    let source = operands
        .as_ref()
        .and_then(|operands| operands.first().map(|&word| local_source(word)));
    // Named refs without a destination go where the remote's mapping puts them, and a fetch of
    // them that prunes nothing leaves the refs it does not fetch, a remote's `HEAD` among them,
    // as they are.
    let refspecs = operands.as_ref().and_then(|operands| operands.get(1..));
    let prunes = match &behavior.options {
        Reading::Known(readings) => readings
            .iter()
            .any(|parsed| parsed.has("prune") || parsed.has("prune-tags")),
        _ => true,
    };
    if !prunes
        && refspecs.is_some_and(|refspecs| {
            !refspecs.is_empty()
                && refspecs
                    .iter()
                    .all(|refspec| refspec.literal().is_some_and(|text| !text.contains(':')))
        })
    {
        behavior.repository_change = Some(RepositoryChange::Tracking);
    }
    // git reads a relative source from the top of the worktree, which the walk knows.
    let read = Behavior::nothing().on_each(
        EffectKind::Read,
        source.flatten().as_slice(),
        &Recursion::Unknown,
    );
    Behavior {
        from_top: read.effects,
        ..behavior
    }
}

/// `git push`, which changes the remote-tracking refs of what it pushes, and sets an upstream
/// with `--set-upstream`, or with `push.autoSetupRemote` where it names no refspec. One that
/// names its refspecs, sets no upstream and deletes nothing only adds and moves refs, and a dry
/// run changes nothing.
fn push(args: &[Arg]) -> Behavior {
    let behavior = read_with(args, PUSH);
    // One that deletes removes the remote-tracking refs of what it deletes too.
    let deletes = |parsed: &Parsed| {
        ["delete", "prune", "mirror"]
            .iter()
            .any(|option| parsed.has(option))
            || parsed.operands().iter().skip(1).any(|refspec| {
                refspec
                    .literal()
                    .is_none_or(|text| text.trim_start_matches('+').starts_with(':'))
            })
    };
    let change = |parsed: &Parsed| {
        if parsed.uncertain() {
            None
        } else if parsed.has("dry-run") {
            Some(RepositoryChange::Nothing)
        } else {
            let tracks =
                !parsed.has("set-upstream") && parsed.operands().len() > 1 && !deletes(parsed);
            tracks.then_some(RepositoryChange::Tracking)
        }
    };
    let repository_change = match &behavior.options {
        Reading::Known(readings) => readings.first().and_then(change),
        _ => None,
    };
    Behavior {
        repository_change,
        ..behavior
    }
}

/// Returns the local repository or bundle a fetch's source may name: a word git may read as a
/// path, which a word with no URL scheme or `host:` before a `/` is, even a remote's name, since
/// git reads one that names no remote as a path, and the path of a `file://` URL, unknown where
/// it holds an escape; `None` for another URL.
fn local_source(word: &Arg) -> Option<Arg> {
    let Some(text) = word.literal() else {
        return Some(Arg::unknown());
    };
    if let Some(path) = text.strip_prefix("file://") {
        let path = path.split_once('/').map(|(_, path)| path)?;
        return Some(if path.contains('%') {
            Arg::unknown()
        } else {
            literal(&format!("/{path}"))
        });
    }
    let scheme = text.contains("://");
    let host = text
        .split_once(':')
        .is_some_and(|(before, _)| !before.contains('/'));
    (!scheme && !host).then(|| word.clone())
}

/// `git worktree remove`, which deletes the linked worktree its operand names and changes no
/// remote; any other `git worktree` gets the fallback's effects.
///
/// git takes an operand first for the end of a worktree's path, so only one that cannot be
/// one, an absolute path or one that starts with `./` or `../`, surely names the path it spells.
fn worktree(args: &[Arg]) -> Behavior {
    const REMOVE: &[Opt] = &[both('f', "force", Takes::Nothing)];
    let Some((command, rest)) = args.split_first() else {
        return fallback(args);
    };
    if command.literal() == Some("list") {
        return inspect(rest, WORKTREE_LIST);
    }
    let parsed = git_parse(rest, REMOVE);
    let spelled = |path: &Arg| {
        path.literal().is_some_and(|path| {
            ["/", "./", "../"]
                .iter()
                .any(|start| path.starts_with(start))
        })
    };
    match (command.literal(), parsed.operands().as_slice()) {
        (Some("remove"), [path]) if !parsed.uncertain() && spelled(path) => {
            let path = (*path).clone();
            Behavior {
                options: Reading::Known(vec![parsed]),
                repository_change: Some(RepositoryChange::Local),
                ..Behavior::nothing()
            }
            .on_each(EffectKind::Delete, [&path], &Recursion::Physical)
        }
        // It deletes a worktree, wherever git finds the one whose path ends so.
        (Some("remove"), [_]) if !parsed.uncertain() => Behavior {
            options: Reading::Known(vec![parsed]),
            ..Behavior::nothing()
        }
        .on_each(EffectKind::Delete, [&Arg::unknown()], &Recursion::Physical),
        (Some("remove"), _) => Behavior {
            options: Reading::Known(vec![parsed]),
            ..fallback(args)
        },
        _ => fallback(args),
    }
}

/// `git symbolic-ref NAME`, which reads the ref `NAME` points to; with a second word it sets
/// it, and with `-d` deletes it, which the fallback leaves unknown.
fn symbolic_ref(args: &[Arg]) -> Behavior {
    let parsed = git_parse(args, SYMBOLIC_REF);
    // An expansion may split into the two words that set the ref.
    let reads =
        !parsed.uncertain() && matches!(parsed.operands().as_slice(), [name] if name.is_one_word());
    Behavior {
        options: Reading::Known(vec![parsed]),
        ..if reads {
            Behavior::complete()
        } else {
            fallback(args)
        }
    }
}

/// `git reflog`, `git reflog show` with the options of `git log`, `git reflog list` and
/// `git reflog exists`, which read; `expire`, `delete`, `drop` and `write` change the reflogs,
/// which the fallback leaves unknown.
fn reflog(args: &[Arg]) -> Behavior {
    match args.split_first() {
        Some((first, rest)) => match first.literal() {
            Some("show") => inspect(rest, &LOG),
            Some("list" | "exists") => inspect(rest, &[]),
            Some("expire" | "delete" | "drop" | "write") | None => fallback(args),
            Some(_) => inspect(args, &LOG),
        },
        None => Behavior::complete(),
    }
}

/// How git starts a program or code at the top of a worktree or in a submodule, which the walk
/// does not know.
fn in_unknown_directory() -> Spawn {
    Spawn {
        cwd: ChildCwd::Dir(Arg::unknown()),
        ..Spawn::INHERIT
    }
}

/// The merge strategies git has itself.
const STRATEGIES: &[&str] = &["ort", "recursive", "resolve", "octopus", "ours", "subtree"];

/// The behavior of a subcommand that integrates commits, which changes no remote, and runs the
/// command each `--exec` names and the program `git-merge-NAME` a `--strategy` other than git's
/// own names, both at the top of the worktree, which the walk does not know; [`read_with`]'s
/// where it cannot read the options. git runs a merge with each strategy it gives, and a
/// rebase or cherry-pick with the last.
fn read_naming_programs(args: &[Arg], options: &'static [Opt], every_strategy: bool) -> Behavior {
    let parsed = git_parse(args, options);
    if parsed.uncertain() {
        return Behavior {
            options: Reading::Known(vec![parsed]),
            ..opaque(
                args,
                "git options the model cannot read may name a command it runs",
            )
        };
    }
    let commands = parsed.values("exec");
    let mut children: Vec<Child> = commands.iter().map(|command| exec_child(command)).collect();
    let strategies = parsed.values("strategy");
    let chosen = if every_strategy {
        strategies.as_slice()
    } else {
        strategies
            .last()
            .map(std::slice::from_ref)
            .unwrap_or_default()
    };
    for strategy in chosen {
        match strategy.literal() {
            Some(name) if STRATEGIES.contains(&name) => {}
            Some(name) => {
                // git passes each `-X` option on before the arguments it makes itself.
                let mut words = vec![literal(&format!("git-merge-{name}"))];
                for option in parsed.values("strategy-option") {
                    words.push(match option {
                        Arg::Literal(text) => literal(&format!("--{text}")),
                        Arg::Unknown {
                            prefix, one_word, ..
                        } => Arg::Unknown {
                            prefix: format!("--{prefix}"),
                            one_word: *one_word,
                            content: None,
                        },
                        Arg::Below { .. } | Arg::Pipe(_) => Arg::unknown(),
                    });
                }
                words.push(Arg::unknown());
                children.push(elsewhere(words));
            }
            None => children.push(Child::Opaque("a merge strategy of unknown name")),
        }
    }
    // Its operands name commits, and only `-F` a file, the message a merge reads.
    let messages: Vec<Arg> = parsed.values("file").into_iter().cloned().collect();
    Behavior {
        children,
        options: Reading::Known(vec![parsed]),
        repository_change: Some(RepositoryChange::Local),
        ..Behavior::nothing()
    }
    .on_each(EffectKind::Read, &messages, &Recursion::No)
}

/// Returns the child an `--exec` value runs: git runs a word without shell syntax as a program
/// it looks up itself, and any other as `sh -c` code.
fn exec_child(command: &Arg) -> Child {
    if runs_without_shell(command) {
        elsewhere(vec![command.clone()])
    } else {
        code(command, Shell::Named(Dialect::Sh), in_unknown_directory())
    }
}

/// Returns whether git runs a command whose first word is `word` as a program it looks up
/// itself, rather than as `sh -c` code.
fn runs_without_shell(word: &Arg) -> bool {
    // The characters git's `prepare_shell_cmd` hands to a shell, a set rather than lines.
    // ast-grep-ignore: rust-multiline-string-needs-indoc
    const SHELL_SYNTAX: &str = "|&;<>()$`\\\"' \t\n*?[#~=%";
    word.literal()
        .is_some_and(|word| !word.contains(|character| SHELL_SYNTAX.contains(character)))
}

/// Returns the child that runs a program git starts in another directory.
fn elsewhere(argv: Vec<Arg>) -> Child {
    Child::Command {
        argv,
        stdin: Stream::Unknown,
        spawn: in_unknown_directory(),
    }
}

/// `git bisect`, which runs the words after `run` as a program at the top of the worktree, and
/// under `visualize` what its words name.
fn bisect(args: &[Arg]) -> Behavior {
    let Some((subcommand, rest)) = args.split_first() else {
        return super::unread(args);
    };
    match subcommand.literal() {
        Some("run") => {
            // git's own option comes before the program.
            let program = rest.iter().skip_while(|word| {
                word.literal()
                    .is_some_and(|word| word.split('=').next() == Some("--reset-when-found"))
            });
            Behavior {
                children: vec![elsewhere(program.cloned().collect())],
                ..Behavior::nothing()
            }
        }
        Some("visualize" | "view") | None => opaque(
            args,
            "git bisect may run a command the model does not place",
        ),
        Some(_) => super::unread(args),
    }
}

/// `git submodule`, whose `foreach` runs the words after its options in each submodule: one word
/// as `sh -c` code, and several as a program, unless the first holds shell syntax.
fn submodule(args: &[Arg]) -> Behavior {
    let unplaced = || {
        opaque(
            args,
            "git submodule may run a command the model does not place",
        )
    };
    // git reads its options by their exact spelling, before the subcommand and after it.
    let words = after_switches(args, &["-q", "--quiet", "--cached"]);
    let Some((subcommand, rest)) = words.split_first() else {
        return super::unread(args);
    };
    match subcommand.literal() {
        Some("foreach") => {}
        Some(_) => return super::unread(args),
        None => return unplaced(),
    }
    let child = match after_switches(rest, &["-q", "--quiet", "--recursive"]) {
        [word] => code(word, Shell::Named(Dialect::Sh), in_unknown_directory()),
        [first, ..] if !runs_without_shell(first) => return unplaced(),
        command => elsewhere(command.to_vec()),
    };
    Behavior {
        children: vec![child],
        ..Behavior::nothing()
    }
}

/// Returns the words after the `switches` an argv starts with.
fn after_switches<'a>(args: &'a [Arg], switches: &[&str]) -> &'a [Arg] {
    let given = args
        .iter()
        .take_while(|arg| arg.literal().is_some_and(|word| switches.contains(&word)))
        .count();
    args.get(given..).unwrap_or_default()
}

/// `git pull`, which may run a program as its fetch's `--upload-pack`, or as its merge's strategy
/// other than git's own.
fn pull(args: &[Arg]) -> Behavior {
    let own_strategies = git_parse(args, MERGE)
        .values("strategy")
        .into_iter()
        .all(|strategy| {
            strategy
                .literal()
                .is_some_and(|name| STRATEGIES.contains(&name))
        });
    if own_strategies {
        unread_unless_given(args, &["--upload-pack"])
    } else {
        opaque(args, "a merge strategy other than git's own is a program")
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
        return unknown(&["hard"]);
    };
    let mode = parsed.last_of(&["mixed", "soft", "hard", "merge", "keep"]);
    let hard = mode.is_some_and(|mode| mode.is("hard"));
    vec![("hard", Truth::from_bool(hard))]
}

/// How `git checkout` places its operands, other than those `--pathspec-from-file` lists.
enum Operands<'a> {
    /// Its pathspecs, a word it reads as a revision where one has that name and as a path
    /// otherwise, and whether a word before the paths may name the tree they come from.
    Placed {
        either: Option<&'a Arg>,
        paths: Vec<&'a Arg>,
        tree: bool,
    },
    /// A word of unknown text may be the `--` that ends the revisions.
    Unplaced,
}

/// Places `git checkout`'s operands: paths after `--`, a revision before it, and without it
/// a first operand that may be either and paths after it.
fn operands(parsed: &Parsed) -> Operands<'_> {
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
            return Operands::Unplaced;
        }
    }
    match before.split_first() {
        // Before `--` is only a revision.
        _ if separated => Operands::Placed {
            either: None,
            paths: after,
            tree: !before.is_empty(),
        },
        // No branch name starts with `.`, so `.` and `./x` are paths.
        Some((&first, [])) if first.literal().is_some_and(|text| text.starts_with('.')) => {
            Operands::Placed {
                either: None,
                paths: vec![first],
                tree: false,
            }
        }
        Some((&first, rest)) => Operands::Placed {
            either: Some(first),
            paths: rest.to_vec(),
            tree: true,
        },
        None => Operands::Placed {
            either: None,
            paths: Vec::new(),
            tree: false,
        },
    }
}

/// Returns whether pathspecs overwrite working-tree files: any path [`operands`] places, a
/// word that may be a path, or a `--pathspec-from-file` that names a file.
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
    match operands(parsed) {
        Operands::Placed { paths, .. } if !paths.is_empty() => Truth::Yes,
        Operands::Placed {
            either: Some(_), ..
        }
        | Operands::Unplaced => Truth::Unknown,
        Operands::Placed { either: None, .. } => Truth::No,
    }
}

/// What a subcommand does to the pathspecs it reads: each of `kinds` on each, and a read of the
/// file the last `--pathspec-from-file` names, whose paths are unknown.
///
/// Which paths below a directory git tracks is the repository's to say, so the effect is on
/// the path a pathspec names alone.
fn on_paths(parsed: Parsed, paths: &[Arg], kinds: &[EffectKind]) -> Behavior {
    let mut changed: Vec<Arg> = paths.iter().map(pathspec).collect();
    let mut lists = Vec::new();
    match parsed
        .values("pathspec-from-file")
        .last()
        .map(|file| (file, file.literal()))
    {
        // An empty file name reads no pathspecs.
        None | Some((_, Some(""))) => {}
        Some((_, Some("-"))) => changed.push(Arg::unknown()),
        Some((file, _)) => {
            lists.push((*file).clone());
            changed.push(Arg::unknown());
        }
    }
    let mut behavior = Behavior {
        options: Reading::Known(vec![parsed]),
        ..Behavior::nothing()
    }
    .on_each(EffectKind::Read, &lists, &Recursion::No);
    for &kind in kinds {
        behavior = behavior.on_each_link(kind, &changed, &Recursion::No);
    }
    behavior
}

/// Returns the path a pathspec names: the word itself, or an unknown path for a pattern, which
/// git matches across `/`, for magic such as `:(top)`, and for a word that climbs out of a
/// name, which git resolves by its text alone.
fn pathspec(word: &Arg) -> Arg {
    match word {
        Arg::Literal(text)
            if text.starts_with(':')
                || text.contains(['*', '?', '[', '\\'])
                || climbs_after_a_name(text) =>
        {
            Arg::unknown()
        }
        _ => word.clone(),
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

/// `git checkout`: a forced checkout or checking out paths throws away local changes, and it
/// writes the paths it names.
fn checkout(args: &[Arg]) -> (Behavior, Vec<(&'static str, Truth)>) {
    let Some(parsed) = git_options(args, CHECKOUT) else {
        return (read_with(args, CHECKOUT), unknown(&["discards_changes"]));
    };
    // A new branch's operand is where it starts, not a path.
    let creates = ["b", "B", "orphan"]
        .iter()
        .any(|name| !parsed.values(name).is_empty());
    let discards = if parsed.has("force") || parsed.has("ours") || parsed.has("theirs") {
        Truth::Yes
    } else if creates {
        Truth::No
    } else if parsed.has("patch") {
        Truth::Unknown
    } else if parsed.has("detach") && !parsed.has("merge") && parsed.values("conflict").is_empty() {
        // Its operand is a commit, and git refuses to switch where a change would be lost.
        Truth::No
    } else {
        pathspecs(&parsed)
    };
    let facts = vec![("discards_changes", discards)];
    // With `--detach` or a list of paths, every operand is a revision, and so a tree.
    let listed = parsed
        .values("pathspec-from-file")
        .last()
        .is_some_and(|file| file.literal() != Some(""));
    let revisions = parsed.has("detach") || listed;
    let (either, paths, from_tree): (Vec<Arg>, Vec<Arg>, bool) = match operands(&parsed) {
        _ if creates || revisions => (Vec::new(), Vec::new(), !parsed.operands().is_empty()),
        Operands::Unplaced => return (read_with(args, CHECKOUT), facts),
        Operands::Placed {
            either,
            paths,
            tree,
        } => (
            either.iter().map(|word| pathspec(word)).collect(),
            paths.into_iter().cloned().collect(),
            tree,
        ),
    };
    let no_overlay = parsed.gives("--no-overlay") == Truth::Yes && !parsed.has("overlay");
    let kinds = rewrites(&parsed, no_overlay && from_tree);
    let revision = lone_revision(&parsed, discards);
    // A word that may be a revision has an effect of unknown kind, as any operand has, which
    // the walk gives a lone one unless the repository shows it is a revision.
    let unsettled = if revision.is_some() { &[][..] } else { &either };
    let behavior = on_paths(parsed, &paths, kinds).on_each_link(
        EffectKind::Unknown,
        unsettled,
        &Recursion::Unknown,
    );
    // A checkout of paths writes them, which its effects name.
    (
        Behavior {
            revision,
            repository_change: Some(RepositoryChange::Local),
            ..behavior
        },
        facts,
    )
}

/// Returns the word of a checkout whose only operand may be a revision or a pathspec, when the
/// repository settles which: a revision switches branches, which keeps every change, or makes
/// git stop.
///
/// Under any option but `--quiet`, `--guess` and `--progress` it stays unknown, as `--merge`
/// may merge changes into the switch.
fn lone_revision(parsed: &Parsed, discards: Truth) -> Option<Revision> {
    let plain = parsed.items.iter().all(|item| match item {
        Item::Flag { option, .. } => ["quiet", "guess", "progress"]
            .iter()
            .any(|name| option.is(name)),
        Item::Operand(_) | Item::EndOfOptions => true,
    });
    match operands(parsed) {
        Operands::Placed {
            either: Some(word),
            paths,
            ..
        } if plain && paths.is_empty() && discards == Truth::Unknown => {
            word.literal().map(|name| Revision {
                name: name.to_owned(),
                guess: parsed.switch("guess"),
                effect: EffectSpec {
                    kind: EffectKind::Unknown,
                    path: pathspec(word),
                    recursion: Recursion::Unknown,
                    follow: false,
                    inside: false,
                    operation: Operation::Any,
                },
            })
        }
        Operands::Placed { .. } | Operands::Unplaced => None,
    }
}

/// Returns whether `git checkout NAME`, with NAME its one operand, reads NAME as a revision,
/// as the repository shows: git resolves it as one, or it guesses a new branch from a
/// remote-tracking branch of that name, which git does unless `--no-guess` or
/// `checkout.guess` turns it off.
pub(crate) fn switches(revision: &Revision, state: &CheckoutState) -> bool {
    state.revision || (state.tracked && revision.guess.or(state.guess).unwrap_or(true))
}

/// Returns what a checkout or restore of paths does to them: it writes them from the index, and
/// from a tree that may lack one, unless it overlays, writes or deletes each; with `--patch` it
/// shows their changes and does what the user picks.
fn rewrites(parsed: &Parsed, may_delete: bool) -> &'static [EffectKind] {
    if parsed.has("patch") {
        &[EffectKind::Read, EffectKind::Unknown]
    } else if may_delete {
        &[EffectKind::Unknown]
    } else {
        &[EffectKind::Write]
    }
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

/// The options of `git config` its model reads: a file or scope, the read forms, and the write
/// forms that name one key.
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
    long("add", Takes::Nothing),
    long("replace-all", Takes::Nothing),
    long("unset", Takes::Nothing),
    long("unset-all", Takes::Nothing),
    // These only choose how a value is shown or typed.
    long("show-origin", Takes::Nothing),
    long("show-scope", Takes::Nothing),
    long("name-only", Takes::Nothing),
    both('z', "null", Takes::Nothing),
    long("includes", Takes::Nothing),
    both('t', "type", Takes::Value),
    long("no-type", Takes::Nothing),
    long("bool", Takes::Nothing),
    long("int", Takes::Nothing),
    long("bool-or-int", Takes::Nothing),
    long("bool-or-str", Takes::Nothing),
    long("path", Takes::Nothing),
    long("expiry-date", Takes::Nothing),
    long("default", Takes::Value),
];

/// The options that select a read form of `git config`.
const CONFIG_READS: &[&str] = &["get", "get-all", "get-regexp", "list"];

/// The options that select a form of `git config` that writes or removes the key it names
/// first.
const CONFIG_WRITES: &[&str] = &["add", "replace-all", "unset", "unset-all"];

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

/// Returns the key a `git config` call with `args`, parsed as `parsed`, writes or removes, or
/// none for a read, or `None` when that is unknown: for a form that renames or removes sections
/// or opens an editor.
fn config_keys(parsed: &Parsed, args: &[Arg]) -> Option<Vec<String>> {
    let operands = parsed.operands();
    // A run of unknown words may leave a name without its value, or add more.
    if !operands.iter().all(|operand| operand.is_one_word()) {
        return None;
    }
    let subcommand = args
        .first()
        .and_then(Arg::literal)
        .filter(|word| CONFIG_SUBCOMMANDS.contains(word));
    let operands = operands
        .get(usize::from(subcommand.is_some())..)
        .unwrap_or_default();
    let reads = CONFIG_READS.iter().any(|name| parsed.has(name));
    let writes = CONFIG_WRITES.iter().any(|name| parsed.has(name));
    let key = match (subcommand, operands) {
        (Some("set"), [key, _]) | (Some("unset"), [key]) => key,
        (Some("rename-section" | "remove-section" | "edit"), _) => return None,
        (None, [key, ..]) if writes && !reads => key,
        (None, [key, _] | [key, _, _]) if !reads => key,
        // A read, or a form git refuses.
        (Some(_) | None, _) => return Some(Vec::new()),
    };
    key.literal().map(|key| vec![canonical_key(key)])
}

/// `git config` in the forms a rule can use: the reads `--get`, `--get-all`, `--get-regexp`,
/// `-l`, `get`, `list` and a lone `NAME`, which read only the file a `--file` names, and a
/// `NAME VALUE` write into the file `--file` names.
///
/// The write forms its options select, such as `--add`, have an effect on an unknown path, as
/// an argv it cannot read does, and any other form gets the fallback's effects. A write or
/// removal of identity keys alone in the repository's own config changes repository state but
/// none of its remotes.
fn config(args: &[Arg]) -> Behavior {
    let parsed = config_options(args);
    if let Some(parsed) = &parsed
        && !config_elsewhere(parsed)
        && config_keys(parsed, args).is_some_and(|keys| {
            !keys.is_empty() && keys.iter().all(|key| IDENTITY.contains(&key.as_str()))
        })
    {
        return Behavior {
            repository_change: Some(RepositoryChange::Local),
            other_changes: Truth::Yes,
            ..Behavior::nothing()
        };
    }
    // A word that looks like an option may be the file `--file` names.
    let Some(parsed) = parsed.filter(|parsed| !CONFIG_WRITES.iter().any(|name| parsed.has(name)))
    else {
        return fallback(args).on_each(EffectKind::Unknown, [&Arg::unknown()], &Recursion::No);
    };
    let file = parsed.values("file").last().map(|&file| file.clone());
    let flagged = CONFIG_READS.iter().filter(|name| parsed.has(name)).count();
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
    Behavior::complete().on_each(kind, &file, &Recursion::No)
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

/// `git restore`, which overwrites the working-tree files it names unless it only restores the
/// index.
fn restore(args: &[Arg]) -> (Behavior, Vec<(&'static str, Truth)>) {
    let Some(parsed) = git_options(args, RESTORE) else {
        return (read_with(args, RESTORE), unknown(&["discards_changes"]));
    };
    let worktree = parsed.has("worktree") || !parsed.has("staged");
    let paths: Vec<Arg> = parsed.operands().into_iter().cloned().collect();
    let named = !paths.is_empty() || !parsed.values("pathspec-from-file").is_empty();
    let discards = if !worktree || !named {
        Truth::No
    } else if parsed.has("patch") {
        Truth::Unknown
    } else {
        Truth::Yes
    };
    // `--staged` with `--worktree` restores both from `HEAD`, and without `--overlay` a path the
    // tree lacks is deleted.
    let from_tree = !parsed.values("source").is_empty() || parsed.has("staged");
    let kinds = if worktree {
        rewrites(&parsed, from_tree && !parsed.has("overlay"))
    } else {
        &[]
    };
    (
        on_paths(parsed, &paths, kinds),
        vec![("discards_changes", discards)],
    )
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
/// lets it, below the paths it names.
fn clean(args: &[Arg]) -> (Behavior, Vec<(&'static str, Truth)>) {
    let Some(parsed) = git_options(args, CLEAN) else {
        return (read_with(args, CLEAN), unknown(&["clean_deletes"]));
    };
    // The interactive prompt decides what `-i` deletes, and `clean.requireForce` what a call
    // without `-f` does.
    let deletes = if parsed.has("dry-run") {
        Truth::No
    } else if parsed.has("force") && !parsed.has("interactive") {
        Truth::Yes
    } else {
        Truth::Unknown
    };
    let paths: Vec<Arg> = parsed.operands().into_iter().cloned().collect();
    let kinds: &[EffectKind] = match deletes {
        Truth::Yes => &[EffectKind::Delete],
        Truth::Unknown => &[EffectKind::Unknown],
        Truth::No => &[],
    };
    (
        on_paths(parsed, &paths, kinds),
        vec![("clean_deletes", deletes)],
    )
}

/// `git rm`, which deletes the paths it names unless `--cached` keeps them in the work tree.
fn rm(args: &[Arg]) -> Behavior {
    const OPTIONS: &[Opt] = &[
        both('f', "force", Takes::Nothing),
        both('n', "dry-run", Takes::Nothing),
        short('r', Takes::Nothing),
        long("cached", Takes::Nothing),
        long("ignore-unmatch", Takes::Nothing),
        long("sparse", Takes::Nothing),
        QUIET,
        long("pathspec-from-file", Takes::Value),
        long("pathspec-file-nul", Takes::Nothing),
    ];
    let Some(parsed) = git_options(args, OPTIONS) else {
        return read_with(args, OPTIONS);
    };
    let paths: Vec<Arg> = parsed.operands().into_iter().cloned().collect();
    let kinds: &[EffectKind] = if parsed.has("cached") || parsed.has("dry-run") {
        &[]
    } else {
        &[EffectKind::Delete]
    };
    on_paths(parsed, &paths, kinds)
}

/// `git add`, which acts on its pathspecs; its options are from git 2.56.
fn add(args: &[Arg]) -> Behavior {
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
        return unread(parsed);
    }
    let paths = parsed.operands().into_iter().cloned().collect();
    // `--intent-to-add` records a path without reading what it holds.
    let kind = if parsed.has("intent-to-add") {
        EffectKind::Unknown
    } else {
        EffectKind::Read
    };
    // The index is no state a later step reads, but an editor `--edit` starts may change any.
    let change = (!parsed.has("edit")).then_some(RepositoryChange::Nothing);
    Behavior {
        repository_change: change,
        ..on_pathspecs(parsed, paths, kind)
    }
}

/// What `git commit` does with paths: it reads its pathspecs and the file its message comes
/// from, `-F` but for stdin, or a template where no option gives or reuses the message. A form
/// that only reports, as `--dry-run` or `-z`, reads no message and makes no commit.
fn commit(args: &[Arg]) -> Behavior {
    let parsed = git_parse(args, COMMIT);
    if parsed.uncertain() {
        return unread(parsed);
    }
    let paths = parsed.operands().into_iter().cloned().collect();
    let reports = ["dry-run", "short", "porcelain", "long", "null"]
        .iter()
        .any(|name| parsed.has(name));
    let given = ["file", "message", "reuse-message", "reedit-message"]
        .iter()
        .any(|name| !parsed.values(name).is_empty());
    // `-F -` reads the message from stdin, while `-t -` names a file.
    let files: Vec<Arg> = if reports {
        Vec::new()
    } else if given {
        parsed
            .values("file")
            .into_iter()
            .filter(|file| file.literal() != Some("-"))
            .cloned()
            .collect()
    } else {
        parsed.values("template").into_iter().cloned().collect()
    };
    let change = if reports {
        RepositoryChange::Nothing
    } else {
        RepositoryChange::HeadBranch
    };
    Behavior {
        repository_change: Some(change),
        ..on_pathspecs(parsed, paths, EffectKind::Read).on_each(
            EffectKind::Read,
            &files,
            &Recursion::No,
        )
    }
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

/// The `git branch --sort` keys that verify no signature: names, dates and object ids.
const SORTS: &[&str] = &[
    "refname",
    "version:refname",
    "v:refname",
    "committerdate",
    "creatordate",
    "authordate",
    "objectname",
];

/// `git branch`, whose operands get the fallback's effects unless it only lists branches.
fn branch(args: &[Arg]) -> (Behavior, Vec<(&'static str, Truth)>) {
    let parsed = git_parse(args, BRANCH);
    let (changes, other_changes) = if parsed.uncertain() {
        (Truth::Unknown, Truth::Unknown)
    } else {
        branch_changes(&parsed)
    };
    // A ref format or sort key may verify a signature, which runs gpg, so only the sort keys
    // in `SORTS` and no format leave the account complete.
    let verifies = !parsed.values("format").is_empty()
        || parsed.values("sort").iter().any(|key| {
            key.literal()
                .is_none_or(|key| !SORTS.contains(&key.strip_prefix('-').unwrap_or(key)))
        });
    // Its operands name branches and commits, never paths, and it changes no remote.
    let base = if other_changes == Truth::No && !verifies {
        Behavior::complete()
    } else if parsed.uncertain() {
        Behavior {
            other_changes,
            ..fallback(args)
        }
    } else {
        // gpg verifies what a format or sort key may ask for.
        let other_changes = if verifies {
            other_changes.or(Truth::Unknown)
        } else {
            other_changes
        };
        Behavior {
            other_changes,
            repository_change: Some(RepositoryChange::Local),
            ..Behavior::nothing()
        }
    };
    let behavior = Behavior {
        options: Reading::Known(vec![parsed]),
        ..base
    };
    (behavior, vec![("changes_branches", changes)])
}

/// Returns whether `git branch` deletes, renames, copies, overwrites or retracks a branch, as
/// the one action its options select decides, and whether it changes anything at all.
///
/// Without an action it lists branches when given no operand, and otherwise creates one, which
/// overwrites a branch only with `--force`.
fn branch_changes(parsed: &Parsed) -> (Truth, Truth) {
    // A word that may be none or several leaves the number of operands unknown.
    let operands = parsed.operands();
    if !operands.iter().all(|operand| operand.is_one_word()) {
        return (Truth::Unknown, Truth::Unknown);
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
    let deletes = Truth::from_bool(!parsed.has("dry-run"));
    let actions = [
        (
            parsed.has("delete") || parsed.has("D"),
            Truth::Yes,
            Truth::Yes,
        ),
        (
            parsed.has("move") || parsed.has("M"),
            Truth::Yes,
            Truth::Yes,
        ),
        (
            parsed.has("copy") || parsed.has("C"),
            Truth::Yes,
            Truth::Yes,
        ),
        (valued("set-upstream-to"), Truth::Yes, Truth::Yes),
        (parsed.has("unset-upstream"), Truth::Yes, Truth::Yes),
        (valued("delete-merged"), deletes, deletes),
        (parsed.has("show-current"), Truth::No, Truth::No),
        // It opens an editor.
        (parsed.has("edit-description"), Truth::No, Truth::Unknown),
        (
            parsed.has("list") || filters.iter().any(|name| valued(name)),
            Truth::No,
            Truth::No,
        ),
    ];
    let mut selected = actions
        .iter()
        .filter(|&&(selected, _, _)| selected)
        .map(|&(_, changes, other)| (changes, other));
    match (selected.next(), selected.next()) {
        (Some(changes), None) => changes,
        (None, _) if operands.is_empty() => (Truth::No, Truth::No),
        // It creates a branch.
        (None, _) if operands.len() <= 2 => (Truth::from_bool(parsed.has("force")), Truth::Yes),
        // git refuses more than one action, or more than two operands to create a branch from.
        _ => (Truth::Unknown, Truth::Unknown),
    }
}

/// A command that only reads the repository. A path among its words picks commits or entries of the
/// index, and git opens no such file.
fn inspect(args: &[Arg], options: &'static [Opt]) -> Behavior {
    inspect_with(args, options, |_| Vec::new())
}

/// A command that only reads the repository and the files `reads` finds among its words, with the
/// options `options` lists, of which only `--output` writes, the file it names; any other option, a
/// word the parse cannot place, or a format that may verify signatures and so run gpg leaves the
/// fallback's effects.
fn inspect_with(args: &[Arg], options: &'static [Opt], reads: fn(&Parsed) -> Vec<Arg>) -> Behavior {
    let parsed = git_parse(args, options);
    let verifies = ["format", "pretty"].iter().any(|name| {
        parsed
            .values(name)
            .iter()
            .any(|format| format.literal().is_none_or(verifies_signatures))
    }) || parsed
        .values("sort")
        .iter()
        .any(|key| key.literal().is_none_or(|key| key.contains("signature")));
    if parsed.uncertain() {
        return read_with(args, options);
    }
    if verifies {
        // git opens each `--output` as it reads the option.
        return read_with(args, options).on_each(
            EffectKind::Write,
            parsed.values("output"),
            &Recursion::No,
        );
    }
    let behavior = Behavior::complete()
        .on_each(EffectKind::Read, &reads(&parsed), &Recursion::No)
        .on_each(EffectKind::Write, parsed.values("output"), &Recursion::No);
    Behavior {
        options: Reading::Known(vec![parsed]),
        ..behavior
    }
}

/// Returns the files a command may open that compares the working tree.
fn files(parsed: &Parsed) -> Vec<Arg> {
    (parsed.operands().into_iter())
        .map(|word| {
            if may_be_staged(word) {
                Arg::unknown()
            } else {
                word.clone()
            }
        })
        .collect()
}

/// Returns the files of the working tree `git blame` may print: the one it names, unless a commit
/// before a `--` says which version to print. A `^COMMIT` only says where the history ends.
fn blamed(parsed: &Parsed) -> Vec<Arg> {
    let (before, _) = parsed.split_operands();
    let commit = |word: &&Arg| word.literal().is_some_and(|text| !text.starts_with('^'));
    if parsed.ended_options() && before.iter().any(commit) {
        return Vec::new();
    }
    files(parsed)
}

/// Returns the files a command prints as they are staged, which no commit need hold.
fn staged(parsed: &Parsed) -> Vec<Arg> {
    let (objects, _) = parsed.split_operands();
    (objects.into_iter())
        .filter(|word| may_be_staged(word))
        .map(|_| Arg::unknown())
        .collect()
}

/// Returns whether a word may name a staged file, as `:PATH` and `:2:PATH` do, which the model does
/// not work out; `:/`, `:!`, `:^` and `:(` start a search of the commits or a pattern of paths.
fn may_be_staged(word: &Arg) -> bool {
    let start = match word {
        Arg::Literal(text) => text,
        Arg::Unknown { prefix, .. } if prefix.is_empty() => return true,
        Arg::Unknown { prefix, .. } => prefix,
        Arg::Below { .. } | Arg::Pipe(_) => return false,
    };
    (start.strip_prefix(':')).is_some_and(|rest| !rest.starts_with(['/', '!', '^', '(']))
}

/// Returns whether git may verify signatures to print commits in the `--format` or `--pretty`
/// value `format`.
///
/// git reads a value that starts with `format:` or `tformat:`, or that holds a `%`, as a format
/// string, which verifies signatures only for a `%G` placeholder, with or without a `+`, `-` or
/// space between, and so does `%%G`, which git does not always read as a literal `%`. In a format
/// for refs the field is `%(signature)`. Any other value is empty or a built-in format, which
/// verifies none, or one the configuration names, which may.
fn verifies_signatures(format: &str) -> bool {
    const FORMATS: &[&str] = &[
        "",
        "oneline",
        "short",
        "medium",
        "full",
        "fuller",
        "reference",
        "email",
        "raw",
    ];
    let string = format
        .strip_prefix("format:")
        .or_else(|| format.strip_prefix("tformat:"))
        .or_else(|| format.contains('%').then_some(format));
    match string {
        Some(string) => string.split('%').skip(1).any(|placeholder| {
            let placeholder = placeholder.trim_start_matches(['+', '-', ' ']);
            ["G", "(signature", "(*signature"]
                .iter()
                .any(|field| placeholder.starts_with(field))
        }),
        None => !FORMATS.contains(&format),
    }
}

/// `git format-patch`, which writes a file for each commit into the directory the last `-o`
/// names, unless `--stdout` prints them.
fn format_patch(args: &[Arg]) -> Behavior {
    let parsed = git_parse(args, &FORMAT_PATCH);
    let directory = (!parsed.uncertain() && !parsed.has("stdout"))
        .then(|| parsed.values("output-directory").last().copied().cloned())
        .flatten();
    Behavior {
        options: Reading::Known(vec![parsed]),
        ..fallback(args)
    }
    .on_each(EffectKind::Write, directory.as_slice(), &Recursion::No)
}

/// `git remote`, which only prints the configuration when it lists the remotes, with or without
/// `-v`, under `get-url`, and under `show`, unless `show` names a remote without `-n`, which
/// asks it.
///
/// A `-v` before the subcommand, which its own options leave out, leaves it the fallback.
fn remote(args: &[Arg]) -> Behavior {
    const GET_URL: &[Opt] = &[long("push", Takes::Nothing), long("all", Takes::Nothing)];
    const SHOW: &[Opt] = &[short('n', Takes::Nothing)];
    let verbose = |arg: &Arg| {
        arg.literal().is_some_and(|word| {
            word == "--verbose"
                || word.strip_prefix('-').is_some_and(|letters| {
                    !letters.is_empty() && letters.bytes().all(|letter| letter == b'v')
                })
        })
    };
    let (parsed, prints) = match args.split_first() {
        Some((command, words)) if command.literal() == Some("get-url") => {
            (git_parse(words, GET_URL), true)
        }
        Some((command, words)) if command.literal() == Some("show") => {
            let parsed = git_parse(words, SHOW);
            let prints = parsed.operands().is_empty() || parsed.gives("-n") == Truth::Yes;
            (parsed, prints)
        }
        _ if args.iter().all(verbose) => return Behavior::complete(),
        _ => return fallback(args),
    };
    let base = if prints {
        Behavior::complete()
    } else {
        fallback(args)
    };
    Behavior {
        options: Reading::Known(vec![parsed]),
        ..base
    }
}

/// The options that shape the diffs `git diff`, `git log` and `git show` print, and `--output`,
/// the file they print them to.
const DIFF_OPTIONS: &[Opt] = &[
    both('p', "patch", Takes::Nothing),
    short('u', Takes::Nothing),
    both('s', "no-patch", Takes::Nothing),
    both('U', "unified", Takes::Optional),
    long("raw", Takes::Nothing),
    long("patch-with-raw", Takes::Nothing),
    long("patch-with-stat", Takes::Nothing),
    long("stat", Takes::Optional),
    long("stat-width", Takes::Value),
    long("numstat", Takes::Nothing),
    long("shortstat", Takes::Nothing),
    long("dirstat", Takes::Optional),
    long("summary", Takes::Nothing),
    long("compact-summary", Takes::Nothing),
    long("name-only", Takes::Nothing),
    long("name-status", Takes::Nothing),
    short('z', Takes::Nothing),
    long("color", Takes::Optional),
    long("color-moved", Takes::Optional),
    long("word-diff", Takes::Optional),
    long("color-words", Takes::Optional),
    long("no-renames", Takes::Nothing),
    long("check", Takes::Nothing),
    long("full-index", Takes::Nothing),
    long("binary", Takes::Nothing),
    long("abbrev", Takes::Optional),
    both('M', "find-renames", Takes::Optional),
    both('C', "find-copies", Takes::Optional),
    both('B', "break-rewrites", Takes::Optional),
    long("diff-filter", Takes::Value),
    short('S', Takes::Value),
    short('G', Takes::Value),
    long("pickaxe-all", Takes::Nothing),
    long("pickaxe-regex", Takes::Nothing),
    short('R', Takes::Nothing),
    long("relative", Takes::Optional),
    both('a', "text", Takes::Nothing),
    both('w', "ignore-all-space", Takes::Nothing),
    both('b', "ignore-space-change", Takes::Nothing),
    long("ignore-space-at-eol", Takes::Nothing),
    long("ignore-cr-at-eol", Takes::Nothing),
    long("ignore-blank-lines", Takes::Nothing),
    both('W', "function-context", Takes::Nothing),
    long("inter-hunk-context", Takes::Value),
    long("exit-code", Takes::Nothing),
    long("quiet", Takes::Nothing),
    long("minimal", Takes::Nothing),
    long("patience", Takes::Nothing),
    long("histogram", Takes::Nothing),
    long("diff-algorithm", Takes::Value),
    long("no-prefix", Takes::Nothing),
    long("default-prefix", Takes::Nothing),
    long("src-prefix", Takes::Value),
    long("dst-prefix", Takes::Value),
    long("ignore-submodules", Takes::Optional),
    long("submodule", Takes::Optional),
    long("no-ext-diff", Takes::Nothing),
    long("no-textconv", Takes::Nothing),
    long("output", Takes::Value),
];

/// The options of `git log` and `git show`: the diff options, and those that pick and print
/// commits, `-5` among them.
static LOG: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    let revisions = [
        both('n', "max-count", Takes::Value),
        long("skip", Takes::Value),
        long("since", Takes::Value),
        long("after", Takes::Value),
        long("until", Takes::Value),
        long("before", Takes::Value),
        long("author", Takes::Value),
        long("committer", Takes::Value),
        long("grep", Takes::Value),
        long("grep-reflog", Takes::Value),
        both('i', "regexp-ignore-case", Takes::Nothing),
        both('E', "extended-regexp", Takes::Nothing),
        both('F', "fixed-strings", Takes::Nothing),
        both('P', "perl-regexp", Takes::Nothing),
        long("all-match", Takes::Nothing),
        long("invert-grep", Takes::Nothing),
        long("merges", Takes::Nothing),
        long("first-parent", Takes::Nothing),
        long("all", Takes::Nothing),
        long("branches", Takes::Optional),
        long("tags", Takes::Optional),
        long("remotes", Takes::Optional),
        long("follow", Takes::Nothing),
        long("reverse", Takes::Nothing),
        long("topo-order", Takes::Nothing),
        long("date-order", Takes::Nothing),
        long("author-date-order", Takes::Nothing),
        long("graph", Takes::Nothing),
        long("oneline", Takes::Nothing),
        long("decorate", Takes::Optional),
        long("abbrev-commit", Takes::Nothing),
        long("format", Takes::Optional),
        long("pretty", Takes::Optional),
        long("date", Takes::Value),
        long("relative-date", Takes::Nothing),
        long("left-right", Takes::Nothing),
        long("cherry-pick", Takes::Nothing),
        long("cherry-mark", Takes::Nothing),
        long("boundary", Takes::Nothing),
        long("full-history", Takes::Nothing),
        long("simplify-by-decoration", Takes::Nothing),
        long("ancestry-path", Takes::Optional),
        long("parents", Takes::Nothing),
        long("children", Takes::Nothing),
        long("source", Takes::Nothing),
        long("use-mailmap", Takes::Nothing),
        long("full-diff", Takes::Nothing),
        long("cc", Takes::Nothing),
        short('c', Takes::Nothing),
        short('m', Takes::Nothing),
        long("diff-merges", Takes::Value),
        long("notes", Takes::Optional),
    ];
    let counts: Vec<Opt> = ('0'..='9')
        .map(|digit| short(digit, Takes::Nothing))
        .collect();
    [DIFF_OPTIONS, &revisions, &counts].concat()
});

/// The options of `git diff`: the diff options, and those that pick what it compares.
static DIFF: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    let own = [
        long("cached", Takes::Nothing),
        long("staged", Takes::Nothing),
        long("merge-base", Takes::Nothing),
        long("no-index", Takes::Nothing),
    ];
    [DIFF_OPTIONS, &own].concat()
});

/// The options of `git diff-tree`: the diff options, and those that pick the trees it compares
/// and print the commits.
static DIFF_TREE: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    let own = [
        short('r', Takes::Nothing),
        short('t', Takes::Nothing),
        long("root", Takes::Nothing),
        long("merge-base", Takes::Nothing),
        long("stdin", Takes::Nothing),
        short('m', Takes::Nothing),
        short('c', Takes::Nothing),
        long("cc", Takes::Nothing),
        long("combined-all-paths", Takes::Nothing),
        long("no-commit-id", Takes::Nothing),
        short('v', Takes::Nothing),
        long("pretty", Takes::Optional),
        long("format", Takes::Optional),
        long("always", Takes::Nothing),
    ];
    [DIFF_OPTIONS, &own].concat()
});

/// The options of `git range-diff`: the diff options, and those that pair the commits.
static RANGE_DIFF: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    let own = [
        long("creation-factor", Takes::Value),
        long("dual-color", Takes::Nothing),
        long("notes", Takes::Optional),
        long("left-only", Takes::Nothing),
        long("right-only", Takes::Nothing),
    ];
    [DIFF_OPTIONS, &own].concat()
});

/// The options of `git format-patch` agents give: those that name and number the files it
/// writes, a count such as `-3`, and the diff options but those it spells otherwise, `-p` being
/// `--no-stat` and `-s` `--signoff` here.
static FORMAT_PATCH: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    let own = [
        both('o', "output-directory", Takes::Value),
        long("stdout", Takes::Nothing),
        long("cover-letter", Takes::Nothing),
        long("no-cover-letter", Takes::Nothing),
        both('n', "numbered", Takes::Nothing),
        both('N', "no-numbered", Takes::Nothing),
        long("start-number", Takes::Value),
        long("numbered-files", Takes::Nothing),
        both('k', "keep-subject", Takes::Nothing),
        both('s', "signoff", Takes::Nothing),
        both('p', "no-stat", Takes::Nothing),
        long("subject-prefix", Takes::Value),
        long("rfc", Takes::Optional),
        both('v', "reroll-count", Takes::Value),
        long("to", Takes::Value),
        long("cc", Takes::Value),
        long("from", Takes::Optional),
        long("in-reply-to", Takes::Value),
        long("thread", Takes::Optional),
        long("no-thread", Takes::Nothing),
        long("base", Takes::Value),
        long("root", Takes::Nothing),
        long("zero-commit", Takes::Nothing),
        long("no-merges", Takes::Nothing),
        long("ignore-if-in-upstream", Takes::Nothing),
        both('q', "quiet", Takes::Nothing),
    ];
    let diff = DIFF_OPTIONS.iter().copied().filter(|option| {
        !["patch", "no-patch", "quiet", "output"]
            .iter()
            .any(|name| option.is(name))
    });
    let counts = ('0'..='9').map(|digit| short(digit, Takes::Nothing));
    own.into_iter().chain(diff).chain(counts).collect()
});

/// The options of `git status`, whose refresh of the index's stat data is bookkeeping.
const STATUS: &[Opt] = &[
    both('s', "short", Takes::Nothing),
    both('b', "branch", Takes::Nothing),
    long("show-stash", Takes::Nothing),
    long("porcelain", Takes::Optional),
    long("long", Takes::Nothing),
    both('v', "verbose", Takes::Nothing),
    both('u', "untracked-files", Takes::Optional),
    long("ignore-submodules", Takes::Optional),
    long("ignored", Takes::Optional),
    short('z', Takes::Nothing),
    long("column", Takes::Optional),
    long("ahead-behind", Takes::Nothing),
    long("renames", Takes::Nothing),
    long("find-renames", Takes::Optional),
];

/// The options of `git rev-parse` that print what it finds.
const REV_PARSE: &[Opt] = &[
    long("show-toplevel", Takes::Nothing),
    long("show-prefix", Takes::Nothing),
    long("show-cdup", Takes::Nothing),
    long("git-dir", Takes::Nothing),
    long("git-common-dir", Takes::Nothing),
    long("absolute-git-dir", Takes::Nothing),
    long("is-inside-work-tree", Takes::Nothing),
    long("is-inside-git-dir", Takes::Nothing),
    long("is-bare-repository", Takes::Nothing),
    long("is-shallow-repository", Takes::Nothing),
    long("abbrev-ref", Takes::Optional),
    long("short", Takes::Optional),
    long("verify", Takes::Nothing),
    QUIET,
    long("symbolic", Takes::Nothing),
    long("symbolic-full-name", Takes::Nothing),
];

/// The options of `git ls-files`, without `--exclude-from`, which reads a file.
const LS_FILES: &[Opt] = &[
    both('c', "cached", Takes::Nothing),
    both('d', "deleted", Takes::Nothing),
    both('m', "modified", Takes::Nothing),
    both('o', "others", Takes::Nothing),
    both('i', "ignored", Takes::Nothing),
    both('s', "stage", Takes::Nothing),
    both('u', "unmerged", Takes::Nothing),
    both('k', "killed", Takes::Nothing),
    short('z', Takes::Nothing),
    short('t', Takes::Nothing),
    short('v', Takes::Nothing),
    short('f', Takes::Nothing),
    long("directory", Takes::Nothing),
    long("no-empty-directory", Takes::Nothing),
    long("eol", Takes::Nothing),
    long("deduplicate", Takes::Nothing),
    long("exclude-standard", Takes::Nothing),
    both('x', "exclude", Takes::Value),
    long("exclude-per-directory", Takes::Value),
    long("full-name", Takes::Nothing),
    long("recurse-submodules", Takes::Nothing),
    long("abbrev", Takes::Optional),
    long("error-unmatch", Takes::Nothing),
    long("sparse", Takes::Nothing),
    long("format", Takes::Value),
    long("with-tree", Takes::Value),
];

/// The options of `git worktree list`.
const WORKTREE_LIST: &[Opt] = &[
    long("porcelain", Takes::Nothing),
    both('v', "verbose", Takes::Nothing),
    long("expire", Takes::Value),
    short('z', Takes::Nothing),
];

/// The options of `git check-ignore`, which reads the ignore files for the paths it names.
const CHECK_IGNORE: &[Opt] = &[
    QUIET,
    both('v', "verbose", Takes::Nothing),
    long("stdin", Takes::Nothing),
    short('z', Takes::Nothing),
    both('n', "non-matching", Takes::Nothing),
    long("index", Takes::Nothing),
];

/// The options of `git check-attr`, whose words are attributes and the paths it names.
const CHECK_ATTR: &[Opt] = &[
    both('a', "all", Takes::Nothing),
    long("cached", Takes::Nothing),
    long("stdin", Takes::Nothing),
    short('z', Takes::Nothing),
    long("source", Takes::Value),
];

/// The options of `git show-ref`; `--exclude-existing` reads ref names from stdin.
const SHOW_REF: &[Opt] = &[
    long("head", Takes::Nothing),
    both('d', "dereference", Takes::Nothing),
    both('s', "hash", Takes::Optional),
    long("abbrev", Takes::Optional),
    long("tags", Takes::Nothing),
    long("branches", Takes::Nothing),
    long("heads", Takes::Nothing),
    long("verify", Takes::Nothing),
    long("exists", Takes::Nothing),
    QUIET,
    long("exclude-existing", Takes::Optional),
];

/// The options of `git cherry`.
const CHERRY: &[Opt] = &[
    both('v', "verbose", Takes::Nothing),
    long("abbrev", Takes::Optional),
];

/// The options of `git count-objects`.
const COUNT_OBJECTS: &[Opt] = &[
    both('v', "verbose", Takes::Nothing),
    both('H', "human-readable", Takes::Nothing),
];

/// The options of `git symbolic-ref` that read the ref it names.
const SYMBOLIC_REF: &[Opt] = &[
    QUIET,
    long("short", Takes::Nothing),
    long("recurse", Takes::Nothing),
];

/// The options of `git merge-base`.
const MERGE_BASE: &[Opt] = &[
    both('a', "all", Takes::Nothing),
    long("octopus", Takes::Nothing),
    long("independent", Takes::Nothing),
    long("is-ancestor", Takes::Nothing),
    long("fork-point", Takes::Nothing),
];

/// The options of `git rev-list`: those of `git log`, and those that count and print commits.
static REV_LIST: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    let own = [
        long("count", Takes::Nothing),
        long("objects", Takes::Nothing),
        long("no-walk", Takes::Optional),
        long("not", Takes::Nothing),
        long("stdin", Takes::Nothing),
        long("header", Takes::Nothing),
        long("no-commit-header", Takes::Nothing),
        long("timestamp", Takes::Nothing),
        long("disk-usage", Takes::Optional),
        long("min-parents", Takes::Value),
        long("max-parents", Takes::Value),
        long("exclude", Takes::Value),
    ];
    [LOG.as_slice(), &own].concat()
});

/// The options of `git shortlog`, whose own letters come before those of `git log`, without
/// `--group`, whose format may verify signatures.
static SHORTLOG: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    let own = [
        both('n', "numbered", Takes::Nothing),
        both('s', "summary", Takes::Nothing),
        both('e', "email", Takes::Nothing),
        both('c', "committer", Takes::Nothing),
        short('w', Takes::Optional),
    ];
    [&own, LOG.as_slice()].concat()
});

/// The options of `git describe`.
const DESCRIBE: &[Opt] = &[
    long("contains", Takes::Nothing),
    long("debug", Takes::Nothing),
    long("all", Takes::Nothing),
    long("tags", Takes::Nothing),
    long("long", Takes::Nothing),
    long("first-parent", Takes::Nothing),
    long("exact-match", Takes::Nothing),
    long("always", Takes::Nothing),
    long("abbrev", Takes::Optional),
    long("candidates", Takes::Value),
    long("match", Takes::Value),
    long("exclude", Takes::Value),
    long("dirty", Takes::Optional),
    long("broken", Takes::Optional),
];

/// The options of `git blame`, without those that name a file to read, such as `--contents`.
const BLAME: &[Opt] = &[
    short('b', Takes::Nothing),
    long("root", Takes::Nothing),
    long("show-stats", Takes::Nothing),
    long("progress", Takes::Nothing),
    long("incremental", Takes::Nothing),
    both('f', "show-name", Takes::Nothing),
    both('n', "show-number", Takes::Nothing),
    both('e', "show-email", Takes::Nothing),
    both('p', "porcelain", Takes::Nothing),
    long("line-porcelain", Takes::Nothing),
    short('c', Takes::Nothing),
    short('t', Takes::Nothing),
    short('l', Takes::Nothing),
    short('s', Takes::Nothing),
    short('w', Takes::Nothing),
    short('C', Takes::Optional),
    short('M', Takes::Optional),
    short('L', Takes::Value),
    long("ignore-rev", Takes::Value),
    long("abbrev", Takes::Optional),
    long("date", Takes::Value),
    long("since", Takes::Value),
    long("first-parent", Takes::Nothing),
    long("reverse", Takes::Nothing),
];

/// The options of `git ls-tree`.
const LS_TREE: &[Opt] = &[
    short('d', Takes::Nothing),
    short('r', Takes::Nothing),
    short('t', Takes::Nothing),
    short('z', Takes::Nothing),
    both('l', "long", Takes::Nothing),
    long("name-only", Takes::Nothing),
    long("name-status", Takes::Nothing),
    long("object-only", Takes::Nothing),
    long("full-name", Takes::Nothing),
    long("full-tree", Takes::Nothing),
    long("format", Takes::Value),
    long("abbrev", Takes::Optional),
];

/// The options of `git cat-file`, without `--textconv` and `--filters`, which run what the
/// configuration names for a path, and without `--batch` and `--batch-command`, which print the
/// objects their input names, staged files among them.
const CAT_FILE: &[Opt] = &[
    short('e', Takes::Nothing),
    short('p', Takes::Nothing),
    short('t', Takes::Nothing),
    short('s', Takes::Nothing),
    long("batch-check", Takes::Optional),
    long("batch-all-objects", Takes::Nothing),
    long("buffer", Takes::Nothing),
    long("follow-symlinks", Takes::Nothing),
    long("unordered", Takes::Nothing),
    long("use-mailmap", Takes::Nothing),
];

/// The options of `git for-each-ref`.
const FOR_EACH_REF: &[Opt] = &[
    long("count", Takes::Value),
    long("format", Takes::Value),
    long("sort", Takes::Value),
    long("points-at", Takes::Value),
    long("merged", Takes::Value),
    long("no-merged", Takes::Value),
    long("contains", Takes::Value),
    long("no-contains", Takes::Value),
    long("exclude", Takes::Value),
    long("color", Takes::Optional),
    long("ignore-case", Takes::Nothing),
    long("omit-empty", Takes::Nothing),
    long("include-root-refs", Takes::Nothing),
    long("stdin", Takes::Nothing),
];

/// The options of `git grep`, without `-O`, which opens a pager, `--textconv`, and `-f`, which
/// reads patterns from a file, and without those that combine patterns.
static GREP: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    let own = [
        short('e', Takes::Value),
        both('A', "after-context", Takes::Value),
        both('B', "before-context", Takes::Value),
        both('C', "context", Takes::Value),
        both('m', "max-count", Takes::Value),
        long("max-depth", Takes::Value),
        long("threads", Takes::Value),
        long("color", Takes::Optional),
        both('v', "invert-match", Takes::Nothing),
        both('i', "ignore-case", Takes::Nothing),
        both('w', "word-regexp", Takes::Nothing),
        both('a', "text", Takes::Nothing),
        short('I', Takes::Nothing),
        both('r', "recursive", Takes::Nothing),
        both('E', "extended-regexp", Takes::Nothing),
        both('G', "basic-regexp", Takes::Nothing),
        both('F', "fixed-strings", Takes::Nothing),
        both('P', "perl-regexp", Takes::Nothing),
        both('n', "line-number", Takes::Nothing),
        long("column", Takes::Nothing),
        short('h', Takes::Nothing),
        short('H', Takes::Nothing),
        long("full-name", Takes::Nothing),
        both('l', "files-with-matches", Takes::Nothing).alias("name-only"),
        both('L', "files-without-match", Takes::Nothing),
        both('z', "null", Takes::Nothing),
        both('o', "only-matching", Takes::Nothing),
        both('c', "count", Takes::Nothing),
        long("break", Takes::Nothing),
        long("heading", Takes::Nothing),
        both('p', "show-function", Takes::Nothing),
        both('W', "function-context", Takes::Nothing),
        QUIET,
        long("all-match", Takes::Nothing),
        long("cached", Takes::Nothing),
        long("untracked", Takes::Nothing),
        long("exclude-standard", Takes::Nothing),
        long("recurse-submodules", Takes::Nothing),
    ];
    let counts = ('0'..='9').map(|digit| short(digit, Takes::Nothing));
    own.into_iter().chain(counts).collect()
});

/// `git grep`, which reads tracked files below the paths it names, or below its working
/// directory, and runs a pager only with `-O`.
///
/// A word between the pattern and a `--` names a revision, and git then searches that and no file.
/// Without a `--`, a word may name a revision, whose whole tree git then searches.
fn grep(args: &[Arg]) -> Behavior {
    let parsed = git_parse(args, &GREP);
    if parsed.uncertain() {
        return unread_unless_given(args, &["-O", "--open-files-in-pager"]);
    }
    let (before, after) = parsed.split_operands();
    // The first operand is the pattern, unless `-e` gives one.
    let pattern = usize::from(parsed.values("e").is_empty());
    // The words before a `--` are no paths, unless it comes before the pattern, where git drops it.
    let separated = parsed.ended_options() && before.len() >= pattern;
    if separated && before.len() > pattern && before.iter().all(|word| word.is_one_word()) {
        return Behavior {
            options: Reading::Known(vec![parsed]),
            ..Behavior::complete()
        };
    }
    let words = if separated {
        after
    } else {
        parsed.operands().into_iter().skip(pattern).collect()
    };
    // An exclusion only narrows the search.
    let excludes = |word: &Arg| {
        word.literal().is_some_and(|text| {
            [":!", ":^", ":(exclude)"]
                .iter()
                .any(|magic| text.starts_with(magic))
        })
    };
    let mut paths: Vec<Arg> = words
        .into_iter()
        .filter(|word| !excludes(word))
        .map(|word| match pathspec(word) {
            // A pattern matches files below the working directory, unless it leads out of it.
            Arg::Unknown { .. }
                if word
                    .literal()
                    .is_some_and(|text| !text.starts_with([':', '/']) && !text.contains("..")) =>
            {
                literal(".")
            }
            path => path,
        })
        .collect();
    if !separated || paths.is_empty() {
        paths.push(literal("."));
    }
    // It leaves out the files git does not track, which the walk does not know.
    let tracked = Recursion::Skipping(Rc::new(Filter::Grep {
        files: Vec::new(),
        directories: Vec::new(),
    }));
    Behavior {
        options: Reading::Known(vec![parsed]),
        ..Behavior::complete().on_each(EffectKind::Read, &paths, &tracked)
    }
}

/// `git tag`, which only reads where it lists tags: with `-l`, `-n`, a filter or no operand, and
/// without an option of its other forms, which delete, verify or make one.
fn tag(args: &[Arg]) -> Behavior {
    let parsed = git_parse(args, TAG);
    let gives = |names: &[&str]| names.iter().any(|name| parsed.has(name));
    let lists = parsed.operands().is_empty()
        || gives(&[
            "list",
            "n",
            "contains",
            "no-contains",
            "merged",
            "no-merged",
            "points-at",
        ]);
    let acts = gives(&[
        "delete",
        "verify",
        "annotate",
        "message",
        "file",
        "trailer",
        "edit",
        "sign",
        "local-user",
        "force",
    ]);
    if lists && !acts {
        inspect(args, TAG)
    } else {
        read_with(args, TAG)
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

/// The options of `git commit` that take the message from a source hellnah does not read, or
/// change it: an earlier commit, an editor, a template, trailers, a cleanup other than the
/// default, or `--verbose`, which cuts the message at a scissors line.
const COMMIT_UNREAD: &[&str] = &[
    "verbose",
    "reuse-message",
    "reedit-message",
    "fixup",
    "squash",
    "template",
    "edit",
    "trailer",
    "signoff",
    "cleanup",
];

/// The options of `git tag`, from git 2.56.
const TAG: &[Opt] = &[
    both('l', "list", Takes::Nothing),
    short('n', Takes::Optional),
    both('d', "delete", Takes::Nothing),
    both('v', "verify", Takes::Nothing),
    both('a', "annotate", Takes::Nothing),
    both('m', "message", Takes::Value),
    both('F', "file", Takes::Value),
    long("trailer", Takes::Value),
    both('e', "edit", Takes::Nothing),
    both('s', "sign", Takes::Nothing),
    long("cleanup", Takes::Value),
    both('u', "local-user", Takes::Value),
    both('f', "force", Takes::Nothing),
    long("create-reflog", Takes::Nothing),
    long("column", Takes::Optional),
    long("contains", Takes::Value),
    long("no-contains", Takes::Value),
    long("merged", Takes::Value),
    long("no-merged", Takes::Value),
    long("omit-empty", Takes::Nothing),
    long("sort", Takes::Value),
    long("points-at", Takes::Value),
    long("format", Takes::Value),
    long("color", Takes::Optional),
    both('i', "ignore-case", Takes::Nothing),
];

/// The options of `git tag` that open an editor or add to the message, or clean it up other
/// than by default.
const TAG_UNREAD: &[&str] = &["edit", "trailer", "cleanup"];

/// Returns the message a `git commit` or an annotated `git tag` publishes, from `-m` or the last
/// `-F`, or `None` where it is unknown, as where git opens an editor or refuses both.
///
/// Each `-m` is a paragraph.
/// `git commit` ends each with a line break and adds one more between two, while `git tag`
/// puts two line breaks between them, so their cleanup leaves one empty line between two
/// paragraphs either way.
fn message(command: &str, parsed: &Parsed, stdin: &Stream) -> Option<Published<Arg>> {
    let (unread, cleanup) = if command == "commit" {
        (COMMIT_UNREAD, Cleanup::Whitespace)
    } else {
        (TAG_UNREAD, Cleanup::Strip)
    };
    if parsed.uncertain() || unread.iter().any(|name| parsed.has(name)) {
        return None;
    }
    let messages: Vec<&str> = parsed
        .values("message")
        .into_iter()
        .map(Arg::literal)
        .collect::<Option<_>>()?;
    // `git commit` reads its pathspecs from stdin before its message.
    let pathspecs_from_stdin = parsed
        .values("pathspec-from-file")
        .iter()
        .any(|file| file.literal().is_none_or(|file| file == "-"));
    let stdin = if pathspecs_from_stdin {
        &Stream::Unknown
    } else {
        stdin
    };
    match (parsed.values("file").last(), messages.is_empty()) {
        (Some(file), true) => return Published::file(file, stdin, cleanup),
        (None, false) => {}
        _ => return None,
    }
    Some(Published::text(messages.join("\n\n"), cleanup))
}

/// The options of `git rebase`, from git 2.56, its hidden ones included.
const REBASE: &[Opt] = &[
    long("onto", Takes::Value),
    long("keep-base", Takes::Nothing),
    long("no-verify", Takes::Nothing),
    long("verify", Takes::Nothing),
    QUIET,
    both('v', "verbose", Takes::Nothing),
    both('n', "no-stat", Takes::Nothing),
    long("stat", Takes::Nothing),
    long("trailer", Takes::Value),
    long("signoff", Takes::Nothing),
    long("committer-date-is-author-date", Takes::Nothing),
    long("reset-author-date", Takes::Nothing),
    long("ignore-date", Takes::Nothing),
    short('C', Takes::Value),
    long("ignore-whitespace", Takes::Nothing),
    long("whitespace", Takes::Value),
    both('f', "force-rebase", Takes::Nothing),
    long("no-ff", Takes::Nothing),
    long("ff", Takes::Nothing),
    long("continue", Takes::Nothing),
    long("skip", Takes::Nothing),
    long("abort", Takes::Nothing),
    long("quit", Takes::Nothing),
    long("edit-todo", Takes::Nothing),
    long("show-current-patch", Takes::Nothing),
    long("apply", Takes::Nothing),
    both('m', "merge", Takes::Nothing),
    both('i', "interactive", Takes::Nothing),
    both('p', "preserve-merges", Takes::Nothing),
    long("rerere-autoupdate", Takes::Nothing),
    long("empty", Takes::Value),
    both('k', "keep-empty", Takes::Nothing),
    long("autosquash", Takes::Nothing),
    long("update-refs", Takes::Nothing),
    both('S', "gpg-sign", Takes::Optional),
    long("autostash", Takes::Nothing),
    both('x', "exec", Takes::Value),
    both('r', "rebase-merges", Takes::Optional),
    long("fork-point", Takes::Nothing),
    both('s', "strategy", Takes::Value),
    both('X', "strategy-option", Takes::Value),
    long("allow-empty-message", Takes::Nothing),
    long("root", Takes::Nothing),
    long("reschedule-failed-exec", Takes::Nothing),
    long("reapply-cherry-picks", Takes::Nothing),
];

/// The options of `git merge`, from git 2.56.
const MERGE: &[Opt] = &[
    short('n', Takes::Nothing),
    long("stat", Takes::Nothing),
    long("summary", Takes::Nothing),
    long("compact-summary", Takes::Nothing),
    long("log", Takes::Optional),
    long("squash", Takes::Nothing),
    long("commit", Takes::Nothing),
    both('e', "edit", Takes::Nothing),
    long("cleanup", Takes::Value),
    long("ff", Takes::Nothing),
    long("ff-only", Takes::Nothing),
    long("rerere-autoupdate", Takes::Nothing),
    long("verify-signatures", Takes::Nothing),
    both('s', "strategy", Takes::Value),
    both('X', "strategy-option", Takes::Value),
    both('m', "message", Takes::Value),
    both('F', "file", Takes::Value),
    long("into-name", Takes::Value),
    both('v', "verbose", Takes::Nothing),
    QUIET,
    long("abort", Takes::Nothing),
    long("quit", Takes::Nothing),
    long("continue", Takes::Nothing),
    long("allow-unrelated-histories", Takes::Nothing),
    long("progress", Takes::Nothing),
    both('S', "gpg-sign", Takes::Optional),
    long("autostash", Takes::Nothing),
    long("overwrite-ignore", Takes::Nothing),
    long("signoff", Takes::Nothing),
    long("no-verify", Takes::Nothing),
    long("verify", Takes::Nothing),
];

/// The options `git cherry-pick` and `git revert` share, from git 2.56, the hidden `-r`
/// included.
const SEQUENCER: &[Opt] = &[
    long("quit", Takes::Nothing),
    long("continue", Takes::Nothing),
    long("abort", Takes::Nothing),
    long("skip", Takes::Nothing),
    long("cleanup", Takes::Value),
    both('n', "no-commit", Takes::Nothing),
    long("commit", Takes::Nothing),
    both('e', "edit", Takes::Nothing),
    both('s', "signoff", Takes::Nothing),
    both('m', "mainline", Takes::Value),
    long("rerere-autoupdate", Takes::Nothing),
    long("strategy", Takes::Value),
    both('X', "strategy-option", Takes::Value),
    both('S', "gpg-sign", Takes::Optional),
    short('r', Takes::Nothing),
];

/// The options of `git cherry-pick`, which are the shared ones and its own.
static CHERRY_PICK: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    let own = [
        short('x', Takes::Nothing),
        long("ff", Takes::Nothing),
        long("allow-empty", Takes::Nothing),
        long("allow-empty-message", Takes::Nothing),
        long("keep-redundant-commits", Takes::Nothing),
        long("empty", Takes::Value),
    ];
    [SEQUENCER, &own].concat()
});

/// The options of `git revert`, which are the shared ones and its own.
static REVERT: LazyLock<Vec<Opt>> =
    LazyLock::new(|| [SEQUENCER, &[long("reference", Takes::Nothing)]].concat());

/// The options of `git am`, from git 2.56, its hidden ones included.
const AM: &[Opt] = &[
    both('i', "interactive", Takes::Nothing),
    both('n', "no-verify", Takes::Nothing),
    long("verify", Takes::Nothing),
    both('3', "3way", Takes::Nothing),
    QUIET,
    both('s', "signoff", Takes::Nothing),
    both('u', "utf8", Takes::Nothing),
    both('k', "keep", Takes::Nothing),
    long("keep-non-patch", Takes::Nothing),
    both('m', "message-id", Takes::Nothing),
    long("keep-cr", Takes::Nothing),
    both('c', "scissors", Takes::Nothing),
    long("quoted-cr", Takes::Value),
    long("whitespace", Takes::Value),
    long("ignore-space-change", Takes::Nothing),
    long("ignore-whitespace", Takes::Nothing),
    long("directory", Takes::Value),
    long("exclude", Takes::Value),
    long("include", Takes::Value),
    short('C', Takes::Value),
    short('p', Takes::Value),
    long("patch-format", Takes::Value),
    long("reject", Takes::Nothing),
    long("resolvemsg", Takes::Value),
    long("continue", Takes::Nothing),
    both('r', "resolved", Takes::Nothing),
    long("skip", Takes::Nothing),
    long("abort", Takes::Nothing),
    long("quit", Takes::Nothing),
    long("show-current-patch", Takes::Optional),
    long("retry", Takes::Nothing),
    long("allow-empty", Takes::Nothing),
    long("committer-date-is-author-date", Takes::Nothing),
    long("ignore-date", Takes::Nothing),
    long("rerere-autoupdate", Takes::Nothing),
    both('S', "gpg-sign", Takes::Optional),
    long("empty", Takes::Value),
    both('b', "binary", Takes::Nothing),
    long("rebasing", Takes::Nothing),
];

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
    /// The github.com repository it pushes to, as `owner/name`: only for a remote the push
    /// names whose one URL is on github.com, and no submodule push.
    pub(crate) repository: Option<String>,
    /// Whether it may overwrite a ref without a fast-forward, a lease included.
    pub(crate) force: Option<bool>,
    /// Whether it forces only through leases pinned to a full object id.
    pub(crate) pinned_lease: Option<bool>,
}

/// Returns the sources a push's refspecs name, which the repository must resolve.
pub(crate) fn push_sources(parsed: &Parsed) -> Vec<String> {
    // `--delete` takes its words for the remote refs it deletes.
    if parsed.has("delete") {
        return Vec::new();
    }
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
    let explicit = bypasses_mappings(parsed)
        && parsed
            .values("recurse-submodules")
            .last()
            .is_some_and(|mode| pushes_no_submodule(mode));
    let Some(state) = state else {
        return Push {
            force: argv.filter(|forced| *forced || explicit),
            pinned_lease: pinned_lease(parsed, None, None),
            ..Push::default()
        };
    };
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
        repository: remote
            .as_deref()
            .filter(|_| repository.is_some() && !recurses(parsed, state))
            .and_then(|remote| github_remote(state, remote)),
        // Only the settings of a receiver hellnah recognises can show it is not forced.
        force: match (argv, remote.as_deref()) {
            (Some(true), _) => Some(true),
            (Some(false), _) if explicit => Some(false),
            (Some(false), Some(remote)) if forced_by_config(parsed, state, remote) => Some(true),
            (Some(false), Some(_)) if !recurses(parsed, state) => Some(false),
            (Some(false) | None, _) => None,
        },
        pinned_lease: pinned_lease(parsed, Some(state), remote.as_deref()),
    }
}

/// Returns whether the argv forces a push: `-f`, `--mirror`, a `+` refspec or a lease; `None`
/// when a refspec's text is unknown.
fn forced_by_argv(parsed: &Parsed) -> Option<bool> {
    if parsed.has("force") || parsed.has("mirror") || !leases(parsed).is_empty() {
        return Some(true);
    }
    let operands = parsed.operands();
    // A `+` refspec forces, unless a word before it may be `tag`, which takes it as a tag's name;
    // `--delete` reads a `+` as part of the name it deletes.
    let mut words = operands.get(1..).unwrap_or_default().iter();
    while let Some(word) = words.next() {
        let text = match word {
            Arg::Literal(text) if text == "tag" => {
                words.next();
                continue;
            }
            Arg::Literal(text) => text,
            // One word whose known start no `tag` has.
            Arg::Unknown {
                prefix,
                one_word: true,
                ..
            } if !"tag".starts_with(prefix.as_str()) => prefix,
            Arg::Unknown { .. } | Arg::Below { .. } | Arg::Pipe(_) => return None,
        };
        if text.starts_with('+') {
            return Some(!parsed.has("delete"));
        }
    }
    Some(false)
}

/// Returns whether every refspec a push gives has a `:`, which git pushes as written, bypassing
/// the remote's push mappings.
fn bypasses_mappings(parsed: &Parsed) -> bool {
    let operands = parsed.operands();
    let refspecs = operands.get(1..).unwrap_or_default();
    !refspecs.is_empty()
        && refspecs
            .iter()
            .all(|refspec| refspec.literal().is_some_and(|text| text.contains(':')))
}

/// A refspec a push names, as git's `set_refspecs` reads its words.
struct Refspec {
    /// The refspec: as written, or `refs/tags/NAME` for `tag NAME`.
    text: String,
    /// Whether it came from `tag NAME`, which git never maps.
    tag: bool,
}

/// Returns the refspecs a push names, or `None` when a word's text is unknown or a `tag` lacks
/// its name, which git refuses.
fn named_refspecs(refspecs: &[&Arg]) -> Option<Vec<Refspec>> {
    let mut named = Vec::new();
    let mut words = refspecs.iter();
    while let Some(word) = words.next() {
        named.push(match word.literal()? {
            "tag" => Refspec {
                text: format!("refs/tags/{}", words.next()?.literal()?),
                tag: true,
            },
            text => Refspec {
                text: text.to_owned(),
                tag: false,
            },
        });
    }
    Some(named)
}

/// Returns the remote's push mappings that git applies to a push: all of them to one that names
/// no refspec and gives no `--all` or `--tags`, and to a refspec without `:` that names one local
/// ref, the one it selects for that ref; none for `--delete`, `tag NAME` or a refspec with `:`,
/// and none for a word that names no local ref or several, which git pushes as written. A word
/// of unknown text may meet any of them.
fn mappings<'a>(parsed: &Parsed, state: &'a PushState, remote: &str) -> Vec<&'a str> {
    let all = state.values(&format!("remote.{remote}.push"));
    if parsed.has("delete") {
        return Vec::new();
    }
    let operands = parsed.operands();
    let refspecs = operands.get(1..).unwrap_or_default();
    if refspecs.is_empty() {
        return if parsed.has("all") || parsed.has("tags") {
            Vec::new()
        } else {
            all
        };
    }
    let Some(named) = named_refspecs(refspecs) else {
        return all;
    };
    let mut applied = Vec::new();
    for refspec in named {
        let text = refspec.text.as_str();
        if refspec.tag || text.contains(':') {
            continue;
        }
        if let Some((name, _)) = state.local_ref(text) {
            applied.extend(selected_mapping(&all, name));
        }
    }
    applied
}

/// Returns the push mapping git selects for a local ref, as `query_refspecs` does: the first with
/// a destination whose source, up to the last colon, is the ref's full name or a pattern that
/// matches it. A negative mapping may rule the ref out, which leaves it pushed as written; it is
/// not read, so a mapping git leaves out may count, but none it selects is missed.
fn selected_mapping<'a>(all: &[&'a str], name: &str) -> Option<&'a str> {
    all.iter().copied().find(|mapping| {
        let mapping = mapping.strip_prefix('+').unwrap_or(mapping);
        mapping
            .rsplit_once(':')
            .is_some_and(|(source, _)| matches_ref(source, name))
    })
}

/// Returns whether a refspec source, a full name or a pattern with one `*`, matches a ref.
fn matches_ref(source: &str, name: &str) -> bool {
    match source.split_once('*') {
        Some((before, after)) => {
            name.len() >= before.len() + after.len()
                && name.starts_with(before)
                && name.ends_with(after)
        }
        None => source == name,
    }
}

/// Returns whether a remote's settings force a push to it: a mirror, or a push mapping with `+`
/// that the push does not bypass.
fn forced_by_config(parsed: &Parsed, state: &PushState, remote: &str) -> bool {
    mappings(parsed, state, remote)
        .iter()
        .any(|mapping| mapping.starts_with('+'))
        || state
            .value(&format!("remote.{remote}.mirror"))
            .is_some_and(|value| !is_false(value))
}

/// Returns whether a setting's value is false as git reads a boolean, without regard to case. An
/// empty value, which git reads as false, may be a key without `=`, which it reads as true.
fn is_false(value: &str) -> bool {
    ["false", "no", "off", "0"]
        .iter()
        .any(|word| value.eq_ignore_ascii_case(word))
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
        .any(|mode| mode.is_some_and(|mode| mode != "check" && !is_false(mode))),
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

/// Returns whether a name is a configured remote, rather than a URL, a path or a group, which
/// git looks for first.
fn is_remote(state: &PushState, name: &str) -> bool {
    // git may read an operand with a slash as a path, so such a name is never taken as a remote.
    !matches!(name, "" | "." | "..")
        && !name.contains(['/', '\\'])
        && !state.values(&format!("remote.{name}.url")).is_empty()
        && state.values(&format!("remotes.{name}")).is_empty()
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
    // git counts every remote it knows, those without a URL in the config included.
    match remotes(state).as_slice() {
        [only] if is_remote(state, only) => Some((*only).to_owned()),
        _ => None,
    }
}

/// Returns every remote the settings name, each once.
pub(crate) fn remotes(state: &PushState) -> Vec<&str> {
    let mut remotes: Vec<&str> = state
        .config
        .iter()
        .filter_map(|(key, _)| {
            let rest = key.strip_prefix("remote.")?;
            Some(rest.rsplit_once('.')?.0)
        })
        .collect();
    remotes.sort_unstable();
    remotes.dedup();
    remotes
}

/// Returns whether a URL rewrite may change where a remote's URL leads.
fn rewritten(state: &PushState) -> bool {
    state.config.iter().any(|(key, _)| {
        let key = key.to_ascii_lowercase();
        matches!(setting(&key, "url"), Some("insteadof" | "pushinsteadof"))
    })
}

/// The options of `git clone` that leave the new checkout's remotes as its source's: those that
/// pick what it fetches and checks out, how a local clone stores it, and how much it prints.
const CLONE: &[Opt] = &[
    both('q', "quiet", Takes::Nothing),
    both('v', "verbose", Takes::Nothing),
    long("progress", Takes::Nothing),
    both('n', "no-checkout", Takes::Nothing),
    both('b', "branch", Takes::Value),
    both('o', "origin", Takes::Value),
    long("depth", Takes::Value),
    long("shallow-since", Takes::Value),
    long("shallow-exclude", Takes::Value),
    long("single-branch", Takes::Nothing),
    long("no-single-branch", Takes::Nothing),
    long("no-tags", Takes::Nothing),
    long("filter", Takes::Value),
    both('l', "local", Takes::Nothing),
    both('s', "shared", Takes::Nothing),
    long("no-hardlinks", Takes::Nothing),
];

/// The options of `git init` that leave a new repository's config as git writes it; a template
/// may hold config, and `--separate-git-dir` and `--bare` put the repository elsewhere.
const INIT: &[Opt] = &[
    both('q', "quiet", Takes::Nothing),
    both('b', "initial-branch", Takes::Value),
    long("object-format", Takes::Value),
    long("ref-format", Takes::Value),
];

/// `git init`, which with only [`INIT`]'s options makes a repository without remotes in the
/// directory its operand names, or the working directory.
///
/// git makes the repository in the directory's `.git`, making the directory on its way if it is
/// missing, and enters a symlink to the directory, which stays as it was.
fn init(args: &[Arg]) -> Behavior {
    let parsed = git_parse(args, INIT);
    let directory = match parsed.operands().as_slice() {
        _ if parsed.uncertain() => return fallback(args),
        [] => literal("."),
        [directory] => (*directory).clone(),
        _ => return fallback(args),
    };
    let repository = join(&directory, &literal(".git"));
    Behavior {
        initialized: Some(directory.clone()),
        ..Behavior::nothing()
    }
    .on_each(EffectKind::Unknown, [&repository], &Recursion::Physical)
}

/// `git clone`, which with only [`CLONE`]'s options names its source and its new checkout, while
/// `--upload-pack` names a program it runs, and `--config` may set one.
fn clone(args: &[Arg]) -> Behavior {
    let parsed = git_parse(args, CLONE);
    let cloned = match parsed.operands().as_slice() {
        // git names the source's remote `origin` unless `-o` names it, or the user's own
        // `clone.defaultRemoteName` does.
        [source, destination] if !parsed.uncertain() => Some(Cloned {
            source: (*source).clone(),
            destination: (*destination).clone(),
            remote: match parsed.values("origin").last() {
                Some(name) => name.literal().map(str::to_owned),
                None => Some("origin".to_owned()),
            },
        }),
        _ => None,
    };
    let behavior = if parsed.uncertain() {
        unread_unless_given(args, &["-u", "--upload-pack", "-c", "--config"])
    } else {
        super::unread(args)
    };
    Behavior { cloned, ..behavior }
}

/// Returns the one github.com repository a checkout's remotes name, as `owner/name`, following
/// each remote whose URL is a local repository to that repository's own remotes.
///
/// git fetches from a remote's first URL after the last empty one, which clears the list.
/// It is `None` when the remotes name no repository or several, or when one may lead elsewhere:
/// through a URL rewrite or a remote helper, a URL off github.com that is no absolute path, a
/// path through `..`, or one that is not a repository's own directory, which git would not take
/// for one.
pub(crate) fn checkout_repository(
    start: &Probe,
    lookup: impl Fn(&Probe) -> Option<(Arc<Repo>, Arc<PushState>)>,
) -> Option<String> {
    let mut names = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut pending = vec![(start.clone(), lookup(start)?)];
    while let Some((probe, (repository, state))) = pending.pop() {
        if !seen.insert(repository.git_dir.clone()) {
            continue;
        }
        // A fetch takes `insteadOf` rewrites, and only a push `pushInsteadOf` ones.
        let rewrites = state
            .config
            .iter()
            .any(|(key, _)| setting(&key.to_ascii_lowercase(), "url") == Some("insteadof"));
        if rewrites {
            return None;
        }
        for remote in remotes(&state) {
            let setting = |key: &str| state.values(&format!("remote.{remote}.{key}"));
            if !setting("vcs").is_empty() {
                return None;
            }
            let urls = setting("url");
            let first = urls
                .iter()
                .rposition(|url| url.is_empty())
                .map_or(0, |empty| empty + 1);
            let url = *urls.get(first)?;
            if let Some(name) = github_url(url) {
                names.insert(name);
                if names.len() > 1 {
                    return None;
                }
                continue;
            }
            // git resolves `..` after the symlinks before it, which a lexical path does not.
            if url.split('/').any(|part| part == "..") {
                return None;
            }
            let next = Probe {
                dir: AbsPath::parse(url)?,
                ..probe.clone()
            };
            let found = lookup(&next)?;
            if found.0.worktree != next.dir && found.0.git_dir != next.dir {
                return None;
            }
            pending.push((next, found));
        }
    }
    names.pop_first()
}

/// Returns the github.com repository a remote's one URL names, as `owner/name`, unless a
/// `pushurl`, a URL rewrite or a remote helper may lead git or gh elsewhere.
pub(crate) fn github_remote(state: &PushState, remote: &str) -> Option<String> {
    let setting = |key: &str| state.values(&format!("remote.{remote}.{key}"));
    if rewritten(state) || !setting("pushurl").is_empty() || !setting("vcs").is_empty() {
        return None;
    }
    let [url] = setting("url")[..] else {
        return None;
    };
    github_url(url)
}

/// Returns the github.com repository a URL names, as `owner/name`, for the plain HTTPS and SSH
/// forms only.
pub(crate) fn github_url(url: &str) -> Option<String> {
    let path = [
        "https://github.com/",
        "ssh://git@github.com/",
        "git@github.com:",
    ]
    .iter()
    .find_map(|prefix| url.strip_prefix(prefix))?;
    let (owner, name) = path.strip_suffix(".git").unwrap_or(path).split_once('/')?;
    github_name(owner, name)
}

/// Returns a github.com repository's name as `owner/name` in lowercase, which GitHub compares
/// without regard to case, or `None` for one GitHub gives no repository: either part holds
/// letters, digits, `-` and `_`, and only the name `.` too, though it never ends in `.git`.
pub(crate) fn github_name(owner: &str, name: &str) -> Option<String> {
    let plain = |part: &str, others: &str| {
        !part.is_empty()
            && part
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || others.contains(character))
    };
    let full = format!("{owner}/{name}").to_ascii_lowercase();
    (plain(owner, "-_")
        && plain(name, "-_.")
        && !matches!(name, "." | "..")
        && full.strip_suffix(".git").is_none())
    .then_some(full)
}

/// Returns a remote's default branch as git last saw it, from its remote-tracking `HEAD`, or
/// `None` when a push to it may reach another URL than the one that `HEAD` came from.
fn remote_default(state: &PushState, remote: &str) -> Option<String> {
    if rewritten(state)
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
    let enabled = |value: Option<&str>| value.is_some_and(|value| !is_false(value));
    // These push refs the command does not name, or map the ones it does.
    let enumerates = ["all", "mirror", "tags", "prune"]
        .iter()
        .any(|name| parsed.has(name));
    let follows_tags = parsed
        .switch("follow-tags")
        .unwrap_or_else(|| enabled(state.value("push.followTags")));
    let configured = enabled(state.value(&format!("remote.{remote}.mirror")))
        || follows_tags
        || !mappings(parsed, state, remote).is_empty();
    if enumerates || configured || recurses(parsed, state) {
        return None;
    }
    if refspecs.is_empty() {
        return (!parsed.has("delete")).then(|| default_push(state, remote))?;
    }
    let mut pushed = Vec::new();
    let mut deleted = Vec::new();
    for refspec in named_refspecs(refspecs)? {
        let written = refspec.text.as_str();
        // `--delete` takes a `+` as part of the name, and git reads a source `@` as `HEAD`.
        if parsed.has("delete") && written.starts_with('+') {
            return None;
        }
        let text = written.trim_start_matches('+');
        // git splits at the last colon, where a source may name a path in a tree.
        if text.contains('*')
            || text == ":"
            || text == "@"
            || text.starts_with("@:")
            || text.matches(':').count() > 1
        {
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
            // With `upstream`, git sends a word naming one local branch to its upstream, and any
            // other, such as `HEAD` or a tag, as written.
            None if matches!(
                state
                    .value("push.default")
                    .map(str::to_ascii_lowercase)
                    .as_deref(),
                Some("upstream" | "tracking")
            ) && state
                .local_ref(text)
                .is_some_and(|(name, _)| name.starts_with("refs/heads/")) =>
            {
                return None;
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
    /// An object no ref names, as a detached `HEAD` or an object id does.
    Object,
}

/// Returns what a refspec's source resolves to, or `None` when the repository does not settle
/// it, as for the all-zero id, which deletes.
fn source_ref(state: &PushState, source: &str) -> Option<Source> {
    match state.local_refs(source).as_slice() {
        [(name, None)] => Some(Source::Ref(name.clone())),
        [] if source == "HEAD" => Some(state.head.clone().map_or(Source::Object, Source::Ref)),
        // A ref no local ref lookup finds, as `refs/stash`, names its commit.
        [] if state.refs.iter().any(|(name, _)| name == source) => Some(Source::Object),
        // git refuses the push where it has no such object.
        [] if is_object_id(source) => Some(Source::Object),
        // A symbolic ref, several refs, which git refuses, or a source that names nothing.
        _ => None,
    }
}

/// Returns whether a word spells an object id, full or abbreviated to no fewer than the four digits
/// git reads, other than the all-zero one.
fn is_object_id(word: &str) -> bool {
    (4..=64).contains(&word.len())
        && word.bytes().all(|byte| byte.is_ascii_hexdigit())
        && word.bytes().any(|byte| byte != b'0')
}

/// Returns whether a push forces only through leases pinned to a full object id, at the
/// repository's hash width and not all zero; without the repository, only whether it surely
/// does not. Submodule pushes the push may make do not share its leases.
fn pinned_lease(parsed: &Parsed, state: Option<&PushState>, remote: Option<&str>) -> Option<bool> {
    let leases = leases(parsed);
    let operands = parsed.operands();
    let plus = operands
        .get(1..)
        .unwrap_or_default()
        .iter()
        .any(|refspec| refspec.literal().is_none_or(|text| text.starts_with('+')));
    // The id each lease expects, if it is one of a full length, which one of the repository's
    // object format is; any other lease follows what a ref resolves to when the push runs.
    // A lease of unknown text, as `--force-with-lease="main:$(git rev-parse origin/main)"`
    // writes it, may name a full id.
    let mut unknown = false;
    let mut ids = Vec::new();
    for lease in &leases {
        let Some(text) = lease.map(Arg::literal) else {
            return Some(false);
        };
        let Some(text) = text else {
            unknown = true;
            continue;
        };
        let Some((_, expected)) = text.split_once(':') else {
            return Some(false);
        };
        if !(matches!(expected.len(), 40 | 64) && is_object_id(expected)) {
            return Some(false);
        }
        ids.push(expected.len());
    }
    if leases.is_empty() || parsed.has("force") || parsed.has("mirror") || plus {
        return Some(false);
    }
    let state = state?;
    let remote = remote?;
    if forced_by_config(parsed, state, remote) {
        return Some(false);
    }
    if unknown || recurses(parsed, state) {
        return None;
    }
    Some(ids.iter().all(|length| *length == state.id_length))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{CONFIG, behavior, selected_mapping};
    use crate::execution::EffectKind;
    use crate::execution::{Arg, Stream};

    /// Returns the keys a git argv sets, as `git.config` lists them.
    fn config(words: &[&str], exported: &[&str]) -> Option<Vec<String>> {
        let args: Vec<Arg> = words
            .iter()
            .map(|word| Arg::Literal((*word).to_owned()))
            .collect();
        let exported: BTreeSet<String> = exported.iter().map(|name| (*name).to_owned()).collect();
        behavior(&args, &Stream::Unknown, &[], &exported)
            .lists
            .into_iter()
            .find(|(name, _)| *name == CONFIG)
            .and_then(|(_, keys)| keys)
    }

    /// Settings from the environment, a new repository's options or an include leave the keys a
    /// call sets unknown.
    #[test]
    fn config_keys_are_unknown_where_settings_come_from_elsewhere() {
        assert_eq!(config(&["commit"], &[]), Some(Vec::new()));
        assert_eq!(config(&["commit"], &["GIT_CONFIG_COUNT"]), None);
        assert_eq!(
            config(&["clone", "--config", "user.name=x", "u"], &[]),
            None
        );
        assert_eq!(config(&["clone", "-cuser.name=x", "u"], &[]), None);
        assert_eq!(config(&["init", "--template=/t"], &[]), None);
        assert_eq!(config(&["clone", "u"], &[]), Some(Vec::new()));
        assert_eq!(config(&["clone", "-qcuser.name=x", "u"], &[]), None);
        assert_eq!(config(&["clone", "--conf", "user.name=x", "u"], &[]), None);
        assert_eq!(config(&["clone", "--temp=/t", "u"], &[]), None);
        assert_eq!(
            config(&["status"], &["GIT_CONFIG_NOSYSTEM"]),
            Some(Vec::new())
        );
        assert_eq!(
            config(&["status"], &["GIT_CONFIG_GLOBAL"]),
            Some(Vec::new())
        );
        assert_eq!(config(&["status"], &["GIT_CONFIG_KEY_0"]), None);
    }

    /// git selects the first mapping with a destination whose source, up to the last colon, is
    /// the ref's full name or a pattern that matches it, and a negative one is not read.
    #[test]
    fn a_ref_takes_the_first_mapping_that_matches() {
        let feat = "refs/heads/feat";
        let select = |all: &[&'static str]| selected_mapping(all, feat);
        let wildcard = "+refs/heads/*:refs/heads/*";
        assert_eq!(
            select(&["refs/heads/feat:refs/heads/review", wildcard]),
            Some("refs/heads/feat:refs/heads/review")
        );
        assert_eq!(
            select(&["+feat:refs/heads/main", "+refs/heads/feat", "+:"]),
            None
        );
        assert_eq!(select(&["^refs/heads/feat", wildcard]), Some(wildcard));
        assert_eq!(select(&["+refs/heads/review:refs/heads/main"]), None);
    }

    /// `git add` and `git commit` read the paths their pathspecs name, a symlink itself, and
    /// commit's message and template files; `--intent-to-add` reads no content, and `-F -` is
    /// stdin while `-t -` is a file.
    #[test]
    fn add_and_commit_read_their_paths() {
        let effects = |words: &[&str]| {
            let args: Vec<Arg> = words
                .iter()
                .map(|word| Arg::Literal((*word).to_owned()))
                .collect();
            behavior(&args, &Stream::Unknown, &[], &BTreeSet::new())
                .effects
                .iter()
                .map(|effect| {
                    let path = effect.path.literal().unwrap_or("?").to_owned();
                    (effect.kind, path, effect.follow)
                })
                .collect::<Vec<_>>()
        };
        let read = |path: &str, follow| (EffectKind::Read, path.to_owned(), follow);
        assert_eq!(effects(&["add", "a"]), vec![read("a", false)]);
        assert_eq!(
            effects(&["add", "-N", "a"]),
            vec![(EffectKind::Unknown, "a".to_owned(), false)]
        );
        assert_eq!(
            effects(&["commit", "-F", "-", "--", "a"]),
            vec![read("a", false)]
        );
        assert_eq!(effects(&["commit", "-t", "-"]), vec![read("-", true)]);
        // A message given otherwise, or a form that only reports, reads no message file.
        assert_eq!(effects(&["commit", "-m", "x", "-t", "t"]), Vec::new());
        assert_eq!(effects(&["commit", "--dry-run", "-F", "m"]), Vec::new());
        assert_eq!(effects(&["commit", "-z", "-F", "m"]), Vec::new());
        assert_eq!(effects(&["commit", "-C", "HEAD", "-t", "t"]), Vec::new());
    }
}
