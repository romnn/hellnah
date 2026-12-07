//! The names and predicates a condition may use, each with its type and the subjects that
//! provide it.

use crate::models;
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
    /// A fact a program's model reports, written `read_only` or `<program>.<fact>`.
    Fact(&'static str),
    /// A list of strings a program's model reports, written `<program>.<list>`.
    List(&'static str),
    /// The main checkout of the repository a git call acts on, a linked worktree's included.
    Checkout,
    /// Whether a rebase is in progress in the worktree a git call acts on.
    Rebasing,
    /// The github.com repository a gh or git call requests, as `owner/name`.
    Repository,
    /// What a `git push` asks for.
    Push(PushName),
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

/// The programs whose models report facts, whose names a condition writes `<program>.<fact>`.
const NAMESPACES: &[&str] = &["git", "gh", "kubectl"];

/// The facts hellnah no longer reports, each with what a rule writes instead.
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
];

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
        "dynamic_code" | "args" | "flags" | "read_only" | "repo" | WRITABLE
    ) || NAMESPACES.contains(&name)
        || is_location(name)
        || Predicate::named(name).is_some()
}

/// Returns the name a spelling such as `git.force` stands for and its type, or why the subject
/// cannot use it, with the fix.
pub(crate) fn resolve(spelling: &str, subject: &Subject) -> Result<(Name, Type), String> {
    match spelling {
        "dynamic_code" | "args" | "flags" => {
            if matches!(subject, Subject::Access(_)) {
                return Err(format!(
                    "`{spelling}` is about the program that runs; an `access` rule is about a path"
                ));
            }
            Ok(match spelling {
                "args" => (Name::Args, Type::Strings),
                "flags" => (Name::Flags, Type::Strings),
                _ => (Name::DynamicCode, Type::Bool),
            })
        }
        "read_only" => fact(subject, None, "read_only").map(|fact| (Name::Fact(fact), Type::Bool)),
        "git.pushed" | "git.deleted" | "git.remote_default" | "git.pinned_lease" => {
            if !pushes(subject) {
                return Err(format!(
                    "`{spelling}` is known only for `git push`; name it in the rule's `command`"
                ));
            }
            Ok(match spelling {
                "git.pushed" => (Name::Push(PushName::Pushed), Type::Strings),
                "git.deleted" => (Name::Push(PushName::Deleted), Type::Strings),
                "git.remote_default" => (Name::Push(PushName::RemoteDefault), Type::String),
                _ => (Name::Push(PushName::PinnedLease), Type::Bool),
            })
        }
        "repo.name" => {
            let known = matches!(subject, Subject::Commands(commands)
                if commands.iter().all(|named| matches!(named.program.as_str(), "gh" | "git")));
            if !known {
                return Err(
                    "`repo.name` is known only for gh and git calls; name them in the rule's \
                     `command`"
                        .to_owned(),
                );
            }
            Ok((Name::Repository, Type::String))
        }
        "repo.checkout" | "repo.rebasing" | "git.config" | "git.env" => {
            let git = matches!(subject, Subject::Commands(commands)
                if commands.iter().all(|named| named.program == "git"));
            if !git {
                return Err(format!(
                    "`{spelling}` is known only for git calls; name them in the rule's `command`"
                ));
            }
            Ok(match spelling {
                "repo.checkout" => (Name::Checkout, Type::String),
                "repo.rebasing" => (Name::Rebasing, Type::Bool),
                "git.config" => (Name::List(models::git::CONFIG), Type::Strings),
                _ => (Name::List(models::git::ENV), Type::Strings),
            })
        }
        _ if RETIRED.iter().any(|(name, _)| *name == spelling) => {
            let replacement = RETIRED
                .iter()
                .find(|(name, _)| *name == spelling)
                .map_or("", |(_, replacement)| *replacement);
            Err(format!("`{spelling}` is retired; write {replacement}"))
        }
        _ => match spelling.split_once('.') {
            Some((program, wanted)) if NAMESPACES.contains(&program) => {
                if wanted == "read_only" {
                    return Err(format!("write `read_only`, not `{spelling}`"));
                }
                fact(subject, Some(program), wanted).map(|fact| (Name::Fact(fact), Type::Bool))
            }
            _ => Err(format!("hellnah knows no name `{spelling}`")),
        },
    }
}

/// Returns whether every command of a subject is `git push`, whose push facts the resolver
/// works out from the repository.
fn pushes(subject: &Subject) -> bool {
    matches!(subject, Subject::Commands(commands) if commands.iter().all(|named| {
        named.program == "git" && named.subcommand.first().is_some_and(|word| word == "push")
    }))
}

/// Returns a fact every command of the subject reports, or why one does not, with the facts it
/// does report.
fn fact(subject: &Subject, program: Option<&str>, wanted: &str) -> Result<&'static str, String> {
    let spelling = program.map_or_else(
        || wanted.to_owned(),
        |program| format!("{program}.{wanted}"),
    );
    let Subject::Commands(commands) = subject else {
        return Err(format!(
            "`{spelling}` is reported only for some programs; name them in the rule's `command`"
        ));
    };
    let mut found = None;
    for named in commands {
        let reported = models::declared_facts(&named.program, &named.subcommand);
        let fact = reported
            .iter()
            .find(|fact| **fact == wanted)
            .filter(|_| program.is_none_or(|program| program == named.program));
        let Some(fact) = fact else {
            let spelled: Vec<String> = reported
                .iter()
                .map(|fact| match *fact {
                    "read_only" => "read_only".to_owned(),
                    fact => format!("{}.{fact}", named.program),
                })
                .collect();
            let reports = if spelled.is_empty() {
                "reports no facts".to_owned()
            } else {
                format!("reports {}", spelled.join(", "))
            };
            return Err(format!(
                "`{}` does not report `{spelling}`; it {reports}",
                command(named)
            ));
        };
        found = Some(*fact);
    }
    found.ok_or_else(|| format!("`{spelling}` needs a command that reports it"))
}

/// Returns a command as a rule names it.
fn command(named: &Named) -> String {
    std::iter::once(named.program.as_str())
        .chain(named.subcommand.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ")
}
