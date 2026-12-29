//! The names and predicates a condition may use, each with its type and the subjects that
//! provide it.

use std::collections::BTreeMap;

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
    /// A github.com repository, as `owner/name` in lowercase.
    Repository,
}

impl Type {
    /// Returns how a message names the type.
    pub(crate) const fn describe(self) -> &'static str {
        match self {
            Self::Bool => "a boolean",
            Self::String => "a string",
            Self::Strings => "a list of strings",
            Self::Repository => "a repository name",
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
    /// The github.com repository of the checkout a git call acts on, as `owner/name`: the one
    /// its remotes name.
    Repository,
    /// The names of the remotes of the repository a git call acts on.
    Remotes,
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
    /// The value the execution has for an environment variable, `""` when it has none.
    Env,
    /// Whether one of the execution's arguments, its words that are neither options nor their
    /// values, matches one of these globs.
    Arg,
    /// Whether the access reaches a path in one of these locations.
    Inside,
    /// Whether the access reaches a path in none of these locations.
    Outside,
    /// Whether the program that makes the change is one of these commands.
    By,
}

/// The name of the call that runs a check, a program of the user's, which no predicate's rules
/// govern.
pub(crate) const CHECK: &str = "check";

/// The method that tests any string against globs.
pub(super) const MATCHES_GLOB: &str = "matches_glob";

impl Predicate {
    /// Returns the predicate a call names, if it names one.
    pub(crate) fn named(name: &str) -> Option<Self> {
        match name {
            "flag" => Some(Self::Flag),
            "value" => Some(Self::Value),
            "env" => Some(Self::Env),
            "arg" => Some(Self::Arg),
            "inside" => Some(Self::Inside),
            "outside" => Some(Self::Outside),
            "by" => Some(Self::By),
            _ => None,
        }
    }

    /// Returns the name a condition calls the predicate by.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Flag => "flag",
            Self::Value => "value",
            Self::Env => "env",
            Self::Arg => "arg",
            Self::Inside => "inside",
            Self::Outside => "outside",
            Self::By => "by",
        }
    }

    /// Returns the type of the predicate's answer: the value of the one thing it names, or whether
    /// any of its arguments holds, `[let]` lists among them.
    pub(crate) const fn gives(self) -> Type {
        match self {
            Self::Value | Self::Env => Type::String,
            Self::Flag | Self::Arg | Self::Inside | Self::Outside | Self::By => Type::Bool,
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
            (
                Self::Flag | Self::Value | Self::Arg | Self::Env,
                Subject::Commands(_) | Subject::Every,
            )
            | (Self::Inside | Self::Outside | Self::By, Subject::Access(_)) => None,
            (_, Subject::Call) => Some(CALL_READS_CHECKS.to_owned()),
            (Self::Flag | Self::Value | Self::Arg, Subject::Access(_)) => Some(format!(
                "`{}()` reads a command's words; an `access` rule is about a path",
                self.name()
            )),
            (Self::Env, Subject::Access(_)) => Some(
                "`env()` reads a command's variables; an `access` rule is about a path".to_owned(),
            ),
            (Self::Inside | Self::Outside, Subject::Commands(_) | Subject::Every) => Some(format!(
                "`{}()` reads an access's path; use it in an `access` rule",
                self.name()
            )),
            (Self::By, Subject::Commands(_) | Subject::Every) => Some(
                "`by()` names the command an access comes from; a `command` rule names its \
                 command itself"
                    .to_owned(),
            ),
            (_, Subject::Tools(_)) => Some(TOOL_READS_CHECKS.to_owned()),
        }
    }
}

/// Why a `call` rule takes no name or predicate but `check()`.
pub(super) const CALL_READS_CHECKS: &str =
    "a `call` rule is about the command as a whole, which only `check()` reads";

/// Why a `tool` rule takes no name or predicate but `check()`.
pub(super) const TOOL_READS_CHECKS: &str =
    "a `tool` rule is about a tool's call, whose input only `check()` reads";

/// The programs whose models provide names of their own, which a condition writes
/// `<program>.<name>`.
const NAMESPACES: &[&str] = &["git", "gh", "kubectl"];

/// A name hellnah no longer knows, with what replaces it.
pub(super) struct Retired {
    pub(super) name: &'static str,
    pub(super) replacement: Replacement,
}

/// What replaces a retired name.
pub(super) enum Replacement {
    /// Names that say what it said, which a message suggests where the rule's subject provides
    /// them, and otherwise with where they are provided.
    Names(&'static [Renamed]),
    /// A recipe that says what it said: a condition or a rule, the command it is for, and what
    /// it misses.
    Recipe(&'static str),
}

/// A name that replaces a retired one, and the rules whose subject provides it.
pub(super) struct Renamed {
    pub(super) name: &'static str,
    pub(super) provided_on: &'static str,
}

/// What replaces `<program>.read_only`, for every program.
const READ_ONLY: Replacement = Replacement::Names(&[Renamed {
    name: models::READ_ONLY,
    provided_on: r#"a program hellnah models, or on `command = "*"`"#,
}]);

/// The names hellnah no longer knows, but `<program>.read_only`.
pub(super) const RETIRED: &[Retired] = &[
    Retired {
        name: "gh.delete_branch",
        replacement: Replacement::Recipe(
            r#"write `flag("--delete-branch")` in a rule on `command = "gh pr merge"`"#,
        ),
    },
    Retired {
        name: "gh.watch",
        replacement: Replacement::Recipe(
            r#"write `flag("--watch")` in a rule on `command = "gh pr checks"`; a rule on `command = "gh run watch"` needs no `when`, since that command always watches"#,
        ),
    },
    Retired {
        name: "git.interactive",
        replacement: Replacement::Recipe(
            r#"write `flag("--interactive", "--patch")` in a rule on `command = ["git add", "git commit", "git reset", "git checkout", "git restore", "git clean"]`; it misses `git add --edit`, which `flag("--edit")` reads; on `command = "git stash"` the same condition also reads `git stash -p`, but is unknown for `git stash show` and `git stash list`, whose options hellnah does not read, so a deny there asks on them"#,
        ),
    },
    Retired {
        name: "git.abort",
        replacement: Replacement::Recipe(
            r#"write `flag("--abort")` in a rule on `command = ["git rebase", "git merge", "git cherry-pick", "git revert", "git am"]`"#,
        ),
    },
    Retired {
        name: "tmux.kills_default_server",
        replacement: Replacement::Recipe(
            r#"write `value("-L") in ["", "default"] && value("-S") == ""` in a rule on `command = "tmux kill-server"`; it covers a direct, unambiguous `tmux kill-server` call, not a prefix such as `kill-serv`, a command sequence or a repeated `-L`"#,
        ),
    },
    Retired {
        name: "git.unpinned_lease",
        replacement: Replacement::Recipe(
            r#"write `git.force && !git.pinned_lease` in a rule on `command = "git push"`, which also holds for a push that forces without a lease"#,
        ),
    },
    Retired {
        name: "git.sets_identity",
        replacement: Replacement::Recipe(
            r#"write `git.config.exists(k, k.startsWith("user.") || k.startsWith("author.") || k.startsWith("committer.")) || git.env.exists(v, v.startsWith("GIT_AUTHOR_") || v.startsWith("GIT_COMMITTER_"))` in a rule on `command = "git"`; it misses `git commit --author`, which `flag("--author")` reads in a rule on `command = "git commit"`"#,
        ),
    },
    Retired {
        name: "repo.checkout",
        replacement: Replacement::Names(&[Renamed {
            name: "git.checkout",
            provided_on: "git's own subcommands but `init`, `clone`, `version` and `help`",
        }]),
    },
    Retired {
        name: "repo.rebasing",
        replacement: Replacement::Names(&[Renamed {
            name: "git.rebasing",
            provided_on: "git's own subcommands but `init`, `clone`, `version` and `help`",
        }]),
    },
    Retired {
        name: "repo.name",
        replacement: Replacement::Names(&[
            Renamed {
                name: "git.push_repo",
                provided_on: r#"`command = "git push"`"#,
            },
            Renamed {
                name: "gh.repo",
                provided_on: r#"`command = "gh pr merge"`"#,
            },
        ]),
    },
];

/// Returns what replaces a name hellnah no longer knows, if it is one.
fn replacement_of(spelling: &str) -> Option<&'static Replacement> {
    let read_only = spelling
        .split_once('.')
        .is_some_and(|(program, name)| NAMESPACES.contains(&program) && name == models::READ_ONLY);
    if read_only {
        return Some(&READ_ONLY);
    }
    RETIRED
        .iter()
        .find(|retired| retired.name == spelling)
        .map(|retired| &retired.replacement)
}

/// Returns what a rule on the subject writes instead of a retired name: the names that replace
/// it which the subject provides, or else each with where it is provided, or the recipe.
fn instead(replacement: &Replacement, subject: &Subject) -> String {
    let names = match replacement {
        Replacement::Recipe(recipe) => return (*recipe).to_owned(),
        Replacement::Names(names) => names,
    };
    let provided: Vec<String> = names
        .iter()
        .filter(|renamed| resolve(renamed.name, subject).is_ok())
        .map(|renamed| format!("`{}`", renamed.name))
        .collect();
    let written = if provided.is_empty() {
        names
            .iter()
            .map(|renamed| format!("`{}` in a rule on {}", renamed.name, renamed.provided_on))
            .collect()
    } else {
        provided
    };
    format!("write {}", written.join(", or "))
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
    ("repo", Name::Repository, Type::Repository),
    ("remotes", Name::Remotes, Type::Strings),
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
    (
        "push_repo",
        Name::Push(PushName::Repository),
        Type::Repository,
    ),
];

/// The names of `gh pr merge`.
const GH_PR_MERGE: &[Provided] = &[("repo", Name::GhRepository, Type::Repository)];

/// The message of a `git commit` or `git tag`.
const GIT_MESSAGE: &[Provided] = &[(
    published::MESSAGE,
    Name::Published(published::MESSAGE),
    Type::String,
)];

/// The location of the writable roots of the harness's sandbox, which #106 promises but hellnah
/// cannot know yet, since it reads no harness settings; the name is reserved.
pub(crate) const WRITABLE: &str = "writable";

/// Returns whether a name is a location hellnah knows itself: the built-in ones, the
/// `programs` that the settings name, and the `committed` files that git does.
pub(crate) fn is_location(name: &str) -> bool {
    crate::policy::BUILT_IN_LOCATIONS.contains(&name)
        || name == crate::policy::PROGRAMS
        || name == crate::policy::COMMITTED
}

/// Returns whether a condition reads a word as a name, or as the namespace of one such as
/// `git` in `git.force`.
pub(crate) fn is_name(name: &str) -> bool {
    EVERY_CALL.iter().any(|(every, ..)| *every == name) || NAMESPACES.contains(&name)
}

/// The names built into hellnah, which no `[let]` list may take.
pub(crate) fn is_built_in(name: &str) -> bool {
    name == WRITABLE || name == CHECK || is_name(name) || is_location(name)
}

/// Returns the name a spelling such as `git.force` stands for and its type, or why the subject
/// cannot use it, with the fix.
pub(crate) fn resolve(spelling: &str, subject: &Subject) -> Result<(Name, Type), String> {
    if let Some(replacement) = replacement_of(spelling) {
        return Err(format!(
            "`{spelling}` is retired; {}",
            instead(replacement, subject)
        ));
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
        (Subject::Tools(_), _) => Err(TOOL_READS_CHECKS.to_owned()),
        (Subject::Call, _) => Err(CALL_READS_CHECKS.to_owned()),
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
        // A rule on every git call reads them too, unknown on a call with no checkout.
        ("git", []) => &[GIT, GIT_REPOSITORY],
        ("git", [subcommand, ..]) if models::git::acts_on_repository(subcommand) => {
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

/// One line of `hellnah reference`: a name or predicate, its type, and what provides it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reference {
    /// The name as a condition writes it, or the predicate with its arguments.
    pub name: String,
    /// The type of its value, as a load error describes it.
    pub kind: &'static str,
    /// The calls or rules that provide it.
    pub providers: String,
}

/// Names the kinds of rule whose subject `available` holds for, as "a command or call rule".
fn rules(available: impl Fn(&Subject) -> bool) -> String {
    let kinds: Vec<&str> = [
        (Subject::Commands(Vec::new()), "command"),
        (Subject::Access(Vec::new()), "access"),
        (Subject::Tools(Vec::new()), "tool"),
        (Subject::Call, "call"),
    ]
    .iter()
    .filter(|(subject, _)| available(subject))
    .map(|&(_, kind)| kind)
    .collect();
    let article = if kinds.first() == Some(&"access") {
        "an"
    } else {
        "a"
    };
    match kinds.split_last() {
        Some((last, [])) => format!("{article} {last} rule"),
        Some((last, rest)) => format!("{article} {} or {last} rule", rest.join(", ")),
        None => "no rule".to_owned(),
    }
}

/// Returns every name, predicate and location a condition may use, with its type and what
/// provides it: only those every call has and `program`'s, when one is given.
///
/// The providers come from [`provided`], the list the load checks a condition against, run over
/// every command each model knows, the program alone, and a word that names none of its
/// commands, as an alias or a plugin does, so the two cannot disagree.
#[must_use]
pub fn reference(program: Option<&str>) -> Vec<Reference> {
    let line = |name: &str, kind: &'static str, providers: &str| Reference {
        name: name.to_owned(),
        kind,
        providers: providers.to_owned(),
    };
    let mut lines: Vec<Reference> = EVERY_CALL
        .iter()
        .map(|&(name, _, kind)| {
            let providers = if name == models::READ_ONLY {
                r#"a "*" rule, and a rule on a program hellnah has a model for"#
            } else {
                "every call"
            };
            line(name, kind.describe(), providers)
        })
        .collect();
    for (written, predicate) in [
        ("flag(option, …)", Predicate::Flag),
        ("value(option)", Predicate::Value),
        ("env(variable)", Predicate::Env),
        ("arg(glob, …)", Predicate::Arg),
        ("inside(location, …)", Predicate::Inside),
        ("outside(location, …)", Predicate::Outside),
        ("by(command, …)", Predicate::By),
    ] {
        let providers = rules(|subject| predicate.unavailable(subject).is_none());
        lines.push(line(written, predicate.gives().describe(), &providers));
    }
    lines.push(line(
        "matches_glob(glob, …)",
        Type::Bool.describe(),
        "any string, as `gh.repo.matches_glob(glob, …)`",
    ));
    // The load takes `check()` in a rule of any kind.
    for written in ["check(name)", "check(program, argument, …)"] {
        lines.push(line(written, Type::Bool.describe(), "every rule"));
    }
    for &location in crate::policy::BUILT_IN_LOCATIONS
        .iter()
        .chain([&crate::policy::PROGRAMS])
    {
        lines.push(line(location, "a location", "inside() and outside()"));
    }
    lines.push(line(crate::policy::COMMITTED, "a location", "outside()"));
    for &namespace in NAMESPACES
        .iter()
        .filter(|&&namespace| program.is_none_or(|program| program == namespace))
    {
        let commands: Vec<Vec<&str>> = match namespace {
            "git" => models::git::subcommands().map(|word| vec![word]).collect(),
            "kubectl" => models::kubectl::verbs().map(|word| vec![word]).collect(),
            _ => models::gh::commands(),
        };
        let names_of = |words: &[&str]| -> Vec<(String, Type)> {
            let named = Named {
                program: namespace.to_owned(),
                subcommand: words.iter().map(|&word| word.to_owned()).collect(),
            };
            let prefix = format!("{namespace}.");
            provided(&named)
                .into_iter()
                .filter(|(name, ..)| name.starts_with(&prefix))
                .map(|(name, _, kind)| (name, kind))
                .collect()
        };
        let mut providers: BTreeMap<String, (Type, Vec<String>)> = BTreeMap::new();
        for words in &commands {
            for (name, kind) in names_of(words) {
                providers
                    .entry(name)
                    .or_insert((kind, Vec::new()))
                    .1
                    .push(words.join(" "));
            }
        }
        let alone: Vec<String> = names_of(&[]).into_iter().map(|(name, _)| name).collect();
        let other: Vec<String> = names_of(&["an-alias"])
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        for (name, (kind, given)) in providers {
            let text = described(namespace, &commands, &given, other.contains(&name));
            // First, so that the exceptions after "but" do not read as excluding it.
            let text = if alone.contains(&name) && !other.contains(&name) {
                format!("`{namespace}` alone, and {text}")
            } else {
                text
            };
            lines.push(line(&name, kind.describe(), &text));
        }
    }
    lines
}

/// Describes the commands of `namespace` that provide a name: `given` of all its `commands`, and
/// whether any other word does too, as an alias or a plugin does.
fn described(namespace: &str, commands: &[Vec<&str>], given: &[String], other: bool) -> String {
    let missing: Vec<String> = commands
        .iter()
        .map(|words| words.join(" "))
        .filter(|words| !given.contains(words))
        .collect();
    if missing.is_empty() && other {
        format!("every {namespace} call")
    } else if missing.is_empty() {
        format!("every {namespace} command hellnah knows")
    } else if missing.len() < given.len() {
        format!(
            "every {namespace} command hellnah knows but {}",
            missing.join(", ")
        )
    } else {
        given
            .iter()
            .map(|words| format!("{namespace} {words}"))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// Returns a command as a rule names it.
fn command(named: &Named) -> String {
    std::iter::once(named.program.as_str())
        .chain(named.subcommand.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ")
}
