//! The names and predicates a condition may use, each with its type and the subjects that
//! provide it.

use crate::models::{self, published};
use crate::policy::Named;

use super::Subject;

/// The type of a value a condition reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Type {
    Bool,
    String,
    /// A list of strings.
    Strings,
}

impl Type {
    /// Returns how a message names the type.
    pub(crate) const fn describe(self) -> &'static str {
        match self {
            Self::Bool => "a boolean",
            Self::String => "a string",
            Self::Strings => "a list of strings",
        }
    }
}

/// A value a condition reads from the execution it is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Name {
    /// Whether the execution runs code the command makes while it runs, which every execution
    /// has.
    DynamicCode,
    /// The words after the program and its subcommand, which every execution of a program has.
    Args,
    /// The options the execution gives, each once by its canonical name.
    Flags,
    /// A fact a program's model reports, written `<program>.<fact>`, or `read_only`, which
    /// every run reports.
    Fact(&'static str),
    /// A list of strings a program's model reports, written `<program>.<list>`.
    List(&'static str),
    /// The main checkout of the repository a git call acts on, a linked worktree's included.
    Checkout,
    /// Whether a rebase is in progress in the worktree a git call acts on.
    Rebasing,
    /// The github.com repository a `gh pr merge` requests, as `owner/name`.
    GhRepository,
    /// What a `git push` asks for.
    Push(PushName),
    /// A field of text the call publishes, such as `git.message`, which its model reports.
    Published(&'static str),
}

/// What a `git push` asks for, as `git.<name>` names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PushName {
    /// The remote refs it updates.
    Pushed,
    /// The remote refs it deletes.
    Deleted,
    /// The default branch of the remote it pushes to.
    RemoteDefault,
    /// Whether it forces only through pinned leases.
    PinnedLease,
    /// Whether it may overwrite a remote ref without a fast-forward.
    Force,
    /// The github.com repository it pushes to, as `owner/name`.
    Repository,
}

/// A predicate a condition may call, each taking strings or `[let]` lists and meaning "any of".
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Predicate {
    /// Whether the execution gives one of these options.
    Flag,
    /// The value the execution gives an option, `""` when it gives none.
    Value,
    /// Whether one of the execution's arguments, its words that are neither options nor their
    /// values, matches one of these globs.
    Arg,
    /// Whether the access reaches a path in one of these locations.
    Inside,
    /// Whether the access reaches a path in none of these locations.
    Outside,
}

impl Predicate {
    /// Returns the predicate a call names, if it names one.
    pub(crate) fn named(name: &str) -> Option<Self> {
        match name {
            "flag" => Some(Self::Flag),
            "value" => Some(Self::Value),
            "arg" => Some(Self::Arg),
            "inside" => Some(Self::Inside),
            "outside" => Some(Self::Outside),
            _ => None,
        }
    }

    /// Returns the name a condition calls the predicate by.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Flag => "flag",
            Self::Value => "value",
            Self::Arg => "arg",
            Self::Inside => "inside",
            Self::Outside => "outside",
        }
    }

    /// Returns whether the predicate takes locations: `[let]` lists of path patterns, or the
    /// locations hellnah knows itself.
    pub(crate) const fn takes_locations(self) -> bool {
        matches!(self, Self::Inside | Self::Outside)
    }

    /// Returns why the subject cannot use the predicate, if it cannot.
    pub(crate) fn unavailable(self, subject: &Subject) -> Option<String> {
        match (self, subject) {
            (Self::Flag | Self::Value | Self::Arg, Subject::Commands(_) | Subject::Every)
            | (Self::Inside | Self::Outside, Subject::Access(_)) => None,
            (Self::Flag | Self::Value | Self::Arg, Subject::Access(_)) => Some(format!(
                "`{}()` reads a command's words; an `access` rule is about a path",
                self.name()
            )),
            (Self::Inside | Self::Outside, Subject::Commands(_) | Subject::Every) => Some(format!(
                "`{}()` reads an access's path; use it in an `access` rule",
                self.name()
            )),
        }
    }
}

/// The programs whose models provide names of their own, which a condition writes
/// `<program>.<name>`.
const NAMESPACES: &[&str] = &["git", "gh", "kubectl"];

/// The names hellnah no longer knows, each with what a rule writes instead.
const RETIRED: &[(&str, &str)] = &[
    ("gh.delete_branch", "`flag(\"--delete-branch\")`"),
    (
        "gh.watch",
        "`flag(\"--watch\")`, or `command = \"gh run watch\"`",
    ),
    ("git.interactive", "`flag(\"--interactive\", \"--patch\")`"),
    ("git.abort", "`flag(\"--abort\")`"),
    (
        "tmux.kills_default_server",
        "`command = \"tmux kill-server\"` with `value(\"-L\")` and `value(\"-S\")`",
    ),
    ("git.unpinned_lease", "`git.force && !git.pinned_lease`"),
    (
        "git.sets_identity",
        "`\"user.name\" in git.config`, with `git.env` for `GIT_AUTHOR_*` variables and \
         `flag(\"--author\")` for `git commit`",
    ),
    ("repo.checkout", "`git.checkout`"),
    ("repo.rebasing", "`git.rebasing`"),
    (
        "repo.name",
        "`git.repo` for `git push`, or `gh.repo` for `gh pr merge`",
    ),
];

/// A name a command provides beyond those every call has: how its program's namespace spells
/// it, what it stands for and its type.
type Provided = (&'static str, Name, Type);

/// The names every git call provides.
const GIT: &[Provided] = &[
    ("config", Name::List(models::git::CONFIG), Type::Strings),
    ("env", Name::List(models::git::ENV), Type::Strings),
];

/// The names of a git call that acts on the repository it finds.
const GIT_REPOSITORY: &[Provided] = &[
    ("checkout", Name::Checkout, Type::String),
    ("rebasing", Name::Rebasing, Type::Bool),
];

/// The names of `git push`, which hellnah works out from the repository.
const GIT_PUSH: &[Provided] = &[
    ("force", Name::Push(PushName::Force), Type::Bool),
    ("pushed", Name::Push(PushName::Pushed), Type::Strings),
    ("deleted", Name::Push(PushName::Deleted), Type::Strings),
    (
        "remote_default",
        Name::Push(PushName::RemoteDefault),
        Type::String,
    ),
    (
        "pinned_lease",
        Name::Push(PushName::PinnedLease),
        Type::Bool,
    ),
    ("repo", Name::Push(PushName::Repository), Type::String),
];

/// The names of `gh pr merge`.
const GH_PR_MERGE: &[Provided] = &[("repo", Name::GhRepository, Type::String)];

/// The message of a `git commit` or `git tag`.
const GIT_MESSAGE: &[Provided] = &[(
    published::MESSAGE,
    Name::Published(published::MESSAGE),
    Type::String,
)];

/// The title of a gh call that creates or edits a pull request or an issue, or creates a
/// release.
const GH_TITLE: &[Provided] = &[(
    published::TITLE,
    Name::Published(published::TITLE),
    Type::String,
)];

/// The body of a gh call that creates or edits a pull request or an issue, comments on one, or
/// reviews a pull request.
const GH_BODY: &[Provided] = &[(
    published::BODY,
    Name::Published(published::BODY),
    Type::String,
)];

/// The notes of `gh release create`.
const GH_NOTES: &[Provided] = &[(
    published::NOTES,
    Name::Published(published::NOTES),
    Type::String,
)];

/// The location of the writable roots of the harness's sandbox, which #106 promises but hellnah
/// cannot know yet, since it reads no harness settings; the name is reserved.
pub(crate) const WRITABLE: &str = "writable";

/// Returns whether a name is a location hellnah knows itself: the built-in ones, and the
/// `programs` that the settings name.
pub(crate) fn is_location(name: &str) -> bool {
    crate::policy::BUILT_IN_LOCATIONS.contains(&name) || name == crate::policy::PROGRAMS
}

/// The names built into hellnah, which no `[let]` list may take.
pub(crate) fn is_built_in(name: &str) -> bool {
    matches!(
        name,
        "dynamic_code" | "args" | "flags" | "read_only" | WRITABLE
    ) || NAMESPACES.contains(&name)
        || is_location(name)
        || Predicate::named(name).is_some()
}

/// Returns the name a spelling such as `git.force` stands for and its type, or why the subject
/// cannot use it, with the fix.
pub(crate) fn resolve(spelling: &str, subject: &Subject) -> Result<(Name, Type), String> {
    if let Some((_, replacement)) = RETIRED.iter().find(|(name, _)| *name == spelling) {
        return Err(format!("`{spelling}` is retired; write {replacement}"));
    }
    match spelling {
        "dynamic_code" | "args" | "flags" | "read_only" => {
            if matches!(subject, Subject::Access(_)) {
                return Err(format!(
                    "`{spelling}` is about the program that runs; an `access` rule is about a path"
                ));
            }
            // Only a model can say that a program only reads, so a rule that names a program
            // without one could never allow it.
            if spelling == "read_only"
                && let Subject::Commands(commands) = subject
                && let Some(named) = commands
                    .iter()
                    .find(|named| !models::has_model(&named.program))
            {
                return Err(format!(
                    "`read_only` is known only for programs hellnah models, and `{}` has no \
                     model; use `command = \"*\"` to allow every program that only reads",
                    named.program
                ));
            }
            Ok(match spelling {
                "args" => (Name::Args, Type::Strings),
                "flags" => (Name::Flags, Type::Strings),
                "read_only" => (Name::Fact(models::READ_ONLY), Type::Bool),
                _ => (Name::DynamicCode, Type::Bool),
            })
        }
        _ => match spelling.split_once('.') {
            Some((program, "read_only")) if NAMESPACES.contains(&program) => {
                Err(format!("write `read_only`, not `{spelling}`"))
            }
            Some((program, _)) if NAMESPACES.contains(&program) => {
                provided_by_all(spelling, subject)
            }
            _ => Err(format!("hellnah knows no name `{spelling}`")),
        },
    }
}

/// Returns what a name stands for and its type when every command of the subject provides it,
/// or why one does not, with the names it provides.
fn provided_by_all(spelling: &str, subject: &Subject) -> Result<(Name, Type), String> {
    let Subject::Commands(commands) = subject else {
        return Err(format!(
            "`{spelling}` is known only for some commands; name them in the rule's `command`"
        ));
    };
    let mut found = None;
    for named in commands {
        let names = provided(named);
        let Some(&(_, name, ty)) = names.iter().find(|(provided, ..)| provided == spelling) else {
            let spelled: Vec<&str> = names
                .iter()
                .map(|(provided, ..)| provided.as_str())
                .collect();
            let provides = if spelled.is_empty() {
                "provides only the names every call has".to_owned()
            } else {
                format!("provides {}", spelled.join(", "))
            };
            return Err(format!(
                "`{}` does not provide `{spelling}`; it {provides}",
                command(named)
            ));
        };
        found = Some((name, ty));
    }
    found.ok_or_else(|| format!("`{spelling}` needs a command that provides it"))
}

/// Returns every name a command a rule names provides beyond those every call has, by spelling:
/// the facts its model declares, and the values hellnah works out for it.
///
/// It is the one list of which commands provide which names: the load checks a condition
/// against it, and each name it gives decides what the evaluation reads.
fn provided(named: &Named) -> Vec<(String, Name, Type)> {
    let program = named.program.as_str();
    let words: Vec<&str> = named.subcommand.iter().map(String::as_str).collect();
    let values: &[&[Provided]] = match (program, words.as_slice()) {
        ("git", ["push"]) => &[GIT, GIT_REPOSITORY, GIT_PUSH],
        ("git", ["commit" | "tag"]) => &[GIT, GIT_REPOSITORY, GIT_MESSAGE],
        ("git", [subcommand]) if models::git::acts_on_repository(subcommand) => {
            &[GIT, GIT_REPOSITORY]
        }
        ("git", _) => &[GIT],
        ("gh", ["pr", "merge", ..]) => &[GH_PR_MERGE],
        ("gh", ["pr" | "issue", "create" | "edit", ..]) => &[GH_TITLE, GH_BODY],
        ("gh", ["pr", "comment" | "review", ..] | ["issue", "comment", ..]) => &[GH_BODY],
        ("gh", ["release", "create", ..]) => &[GH_TITLE, GH_NOTES],
        _ => &[],
    };
    let facts = models::declared_facts(program, &named.subcommand)
        .iter()
        .map(|&fact| (fact, Name::Fact(fact), Type::Bool));
    facts
        .chain(values.iter().flat_map(|table| table.iter().copied()))
        .map(|(name, provided, ty)| (format!("{program}.{name}"), provided, ty))
        .collect()
}

/// Returns a command as a rule names it.
fn command(named: &Named) -> String {
    std::iter::once(named.program.as_str())
        .chain(named.subcommand.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ")
}
