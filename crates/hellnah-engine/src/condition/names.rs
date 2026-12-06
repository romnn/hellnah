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
    /// A fact a program's model reports, written `read_only` or `<program>.<fact>`.
    Fact(&'static str),
}

/// A predicate a condition may call, each taking strings or `[let]` lists and meaning "any of".
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Predicate {
    /// Whether the execution gives one of these options.
    Flag,
    /// Whether the access's path is in one of these locations.
    Inside,
}

impl Predicate {
    /// Returns the predicate a call names, if it names one.
    pub(crate) fn named(name: &str) -> Option<Self> {
        match name {
            "flag" => Some(Self::Flag),
            "inside" => Some(Self::Inside),
            _ => None,
        }
    }

    /// Returns the name a condition calls the predicate by.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Flag => "flag",
            Self::Inside => "inside",
        }
    }

    /// Returns why the subject cannot use the predicate, if it cannot.
    pub(crate) fn unavailable(self, subject: &Subject) -> Option<String> {
        match (self, subject) {
            (Self::Flag, Subject::Commands(_) | Subject::Every)
            | (Self::Inside, Subject::Access) => None,
            (Self::Flag, Subject::Access) => Some(
                "`flag()` reads a command's options; an `access` rule is about a path".to_owned(),
            ),
            (Self::Inside, Subject::Commands(_) | Subject::Every) => {
                Some("`inside()` reads an access's path; use it in an `access` rule".to_owned())
            }
        }
    }
}

/// The programs whose models report facts, whose names a condition writes `<program>.<fact>`.
const NAMESPACES: &[&str] = &["git", "gh", "kubectl", "tmux"];

/// The names built into hellnah, which no `[let]` list may take.
pub(crate) fn is_built_in(name: &str) -> bool {
    matches!(name, "dynamic_code" | "args" | "read_only")
        || NAMESPACES.contains(&name)
        || crate::policy::BUILT_IN_LOCATIONS.contains(&name)
        || Predicate::named(name).is_some()
}

/// Returns the name a spelling such as `git.force` stands for and its type, or why the subject
/// cannot use it, with the fix.
pub(crate) fn resolve(spelling: &str, subject: &Subject) -> Result<(Name, Type), String> {
    match spelling {
        "dynamic_code" | "args" => {
            if matches!(subject, Subject::Access) {
                return Err(format!(
                    "`{spelling}` is about the program that runs; an `access` rule is about a path"
                ));
            }
            Ok(if spelling == "args" {
                (Name::Args, Type::Strings)
            } else {
                (Name::DynamicCode, Type::Bool)
            })
        }
        "read_only" => fact(subject, None, "read_only").map(|fact| (Name::Fact(fact), Type::Bool)),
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
