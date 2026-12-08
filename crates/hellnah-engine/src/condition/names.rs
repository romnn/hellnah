//! The names and predicates a condition may use, each with its type and the subjects that
//! provide it.

use crate::models::{self, published};
use crate::policy::Named;

use super::{Subject, check};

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

/// A name hellnah no longer knows, with what a rule writes instead.
pub(super) struct Retired {
    pub(super) name: &'static str,
    pub(super) instead: &'static [Instead],
}

/// What a rule writes instead of a retired name.
pub(super) enum Instead {
    /// A condition that takes the name's place where the rule's subject loads it, and a
    /// `command` it loads on, which the message names where the subject does not load it.
    When {
        condition: &'static str,
        loads_on: &'static str,
    },
    /// A rule of its own on another `command`, with the condition it needs, if any.
    Rule {
        command: &'static str,
        condition: Option<&'static str>,
    },
}

/// The names hellnah no longer knows.
pub(super) const RETIRED: &[Retired] = &[
    Retired {
        name: "gh.delete_branch",
        instead: &[Instead::When {
            condition: r#"flag("--delete-branch")"#,
            loads_on: "gh pr merge",
        }],
    },
    Retired {
        name: "gh.watch",
        instead: &[
            Instead::When {
                condition: r#"flag("--watch")"#,
                loads_on: "gh pr checks",
            },
            Instead::Rule {
                command: "gh run watch",
                condition: None,
            },
        ],
    },
    Retired {
        name: "git.interactive",
        instead: &[Instead::When {
            condition: r#"flag("--interactive", "--patch")"#,
            loads_on: "git add",
        }],
    },
    Retired {
        name: "git.abort",
        instead: &[Instead::When {
            condition: r#"flag("--abort")"#,
            loads_on: "git rebase",
        }],
    },
    Retired {
        name: "tmux.kills_default_server",
        instead: &[Instead::Rule {
            command: "tmux kill-server",
            condition: Some(r#"value("-L") in ["", "default"] && value("-S") == """#),
        }],
    },
    Retired {
        name: "git.unpinned_lease",
        instead: &[Instead::When {
            condition: "git.force && !git.pinned_lease",
            loads_on: "git push",
        }],
    },
    Retired {
        name: "git.sets_identity",
        instead: &[
            Instead::When {
                condition: r#""user.name" in git.config || git.env.exists(v, v.startsWith("GIT_AUTHOR_"))"#,
                loads_on: "git",
            },
            Instead::When {
                condition: r#"flag("--author")"#,
                loads_on: "git commit",
            },
        ],
    },
    Retired {
        name: "gh.read_only",
        instead: &[Instead::When {
            condition: "read_only",
            loads_on: "*",
        }],
    },
    Retired {
        name: "kubectl.read_only",
        instead: &[Instead::When {
            condition: "read_only",
            loads_on: "*",
        }],
    },
    Retired {
        name: "repo.checkout",
        instead: &[Instead::When {
            condition: "git.checkout",
            loads_on: "git status",
        }],
    },
    Retired {
        name: "repo.rebasing",
        instead: &[Instead::When {
            condition: "git.rebasing",
            loads_on: "git status",
        }],
    },
    Retired {
        name: "repo.name",
        instead: &[
            Instead::When {
                condition: "git.repo",
                loads_on: "git push",
            },
            Instead::When {
                condition: "gh.repo",
                loads_on: "gh pr merge",
            },
        ],
    },
];

/// Returns what a rule on the subject writes instead of a retired name: the conditions that
/// load on the subject, or else each condition with a command it loads on, and any rules of
/// their own.
fn replacement(retired: &Retired, subject: &Subject) -> String {
    let loads = |instead: &Instead| matches!(instead, Instead::When { condition, .. } if check::loads(condition, subject));
    let any_loads = retired.instead.iter().any(loads);
    let written: Vec<String> = retired
        .instead
        .iter()
        .filter_map(|instead| match *instead {
            Instead::When { condition, .. } if any_loads => {
                loads(instead).then(|| format!("`{condition}`"))
            }
            Instead::When {
                condition,
                loads_on,
            } => Some(format!(
                r#"`{condition}`, which loads on `command = "{loads_on}"`"#
            )),
            Instead::Rule {
                command,
                condition: None,
            } => Some(format!(r#"`command = "{command}"`"#)),
            Instead::Rule {
                command,
                condition: Some(condition),
            } => Some(format!(
                r#"`command = "{command}"` with `when = '{condition}'`"#
            )),
        })
        .collect();
    format!(
        "`{}` is retired; write {}",
        retired.name,
        written.join(", or ")
    )
}

/// A name a rule may read: how a condition spells it, without its program's namespace, what it
/// stands for and its type.
type Provided = (&'static str, Name, Type);

/// The names every call has, which a `"*"` rule may read too.
const EVERY_CALL: &[Provided] = &[
    (models::DYNAMIC_CODE, Name::DynamicCode, Type::Bool),
    ("args", Name::Args, Type::Strings),
    ("flags", Name::Flags, Type::Strings),
    (models::READ_ONLY, Name::Fact(models::READ_ONLY), Type::Bool),
];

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
    name == WRITABLE
        || EVERY_CALL.iter().any(|(every, ..)| *every == name)
        || NAMESPACES.contains(&name)
        || is_location(name)
        || Predicate::named(name).is_some()
}

/// Returns the name a spelling such as `git.force` stands for and its type, or why the subject
/// cannot use it, with the fix.
pub(crate) fn resolve(spelling: &str, subject: &Subject) -> Result<(Name, Type), String> {
    if let Some(retired) = RETIRED.iter().find(|retired| retired.name == spelling) {
        return Err(replacement(retired, subject));
    }
    let every_call = EVERY_CALL.iter().find(|(name, ..)| *name == spelling);
    let namespaced = spelling
        .split_once('.')
        .is_some_and(|(program, _)| NAMESPACES.contains(&program));
    match (subject, every_call) {
        (_, None) if !namespaced => Err(format!("hellnah knows no name `{spelling}`")),
        (Subject::Commands(commands), _) => provided_by_all(spelling, commands),
        (Subject::Every, Some(&(_, name, ty))) => Ok((name, ty)),
        (Subject::Access(_), Some(_)) => Err(format!(
            "`{spelling}` is about the program that runs; an `access` rule is about a path"
        )),
        (Subject::Every | Subject::Access(_), None) => Err(format!(
            "`{spelling}` is known only for some commands; name them in the rule's `command`"
        )),
    }
}

/// Returns what a name stands for and its type when every command provides it, or why one does
/// not, with the names it provides.
fn provided_by_all(spelling: &str, commands: &[Named]) -> Result<(Name, Type), String> {
    let mut found = None;
    for named in commands {
        let names = provided(named);
        let Some(&(_, name, ty)) = names.iter().find(|(provided, ..)| provided == spelling) else {
            // Every program provides `read_only` but one without a model.
            if spelling == models::READ_ONLY {
                return Err(format!(
                    "`read_only` is known only for programs hellnah models, and `{}` has no \
                     model; use `command = \"*\"` to allow every program that only reads",
                    named.program
                ));
            }
            let spelled: Vec<&str> = names
                .iter()
                .map(|(provided, ..)| provided.as_str())
                .collect();
            return Err(format!(
                "`{}` does not provide `{spelling}`; it provides {}",
                command(named),
                spelled.join(", ")
            ));
        };
        found = Some((name, ty));
    }
    found.ok_or_else(|| format!("`{spelling}` needs a command that provides it"))
}

/// Returns every name a rule on a command may read, by spelling: those every call has, the
/// facts its model declares, and the values hellnah works out for it.
///
/// It is the one list of which commands provide which names: the load checks a condition
/// against it, a load error lists what it holds, and each name it gives decides what the
/// evaluation reads.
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
        _ => &[],
    };
    // The fields a gh command publishes come from its model's definition of the command.
    let published = match program {
        "gh" => models::gh::publishing(&words).map_or(&[][..], |command| command.fields),
        _ => &[],
    }
    .iter()
    .map(|field| (field.name, Name::Published(field.name), Type::String));
    let facts = models::declared_facts(program, &named.subcommand)
        .iter()
        .map(|&fact| (fact, Name::Fact(fact), Type::Bool));
    let namespaced = facts
        .chain(values.iter().flat_map(|table| table.iter().copied()))
        .chain(published)
        .map(|(name, provided, ty)| (format!("{program}.{name}"), provided, ty));
    // Only a model can say that a program only reads, so a rule that names a program without
    // one could never allow it.
    let modeled = models::has_model(program);
    EVERY_CALL
        .iter()
        .filter(|(name, ..)| modeled || *name != models::READ_ONLY)
        .map(|&(name, provided, ty)| (name.to_owned(), provided, ty))
        .chain(namespaced)
        .collect()
}

/// Returns a command as a rule names it.
fn command(named: &Named) -> String {
    std::iter::once(named.program.as_str())
        .chain(named.subcommand.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ")
}
