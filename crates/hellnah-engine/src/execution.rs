//! What the walk hands to the policy: executions with their facts and path effects.

use std::collections::BTreeMap;
use std::rc::Rc;

use crate::fs::Filter;
use crate::models::options::{Leading, Reading};
use crate::models::published::Fields;
use crate::path::{AbsPath, Place};
use crate::request::Context;
use crate::shell::Value;
use crate::truth::Truth;
use strum::IntoEnumIterator;

/// One word of an argv after expansion.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Arg {
    /// A word whose text is known.
    Literal(String),
    /// Zero or more words whose text is unknown, or exactly one when `one_word` is set, as a
    /// double-quoted `"$x"` always is.
    ///
    /// When `prefix` is not empty, the first of them exists and starts with it, which is
    /// enough to recognize `--force-with-lease=$ref` as that flag.
    /// `content` is what the text after `prefix` holds, where that is known.
    Unknown {
        prefix: String,
        one_word: bool,
        content: Option<Content>,
    },
    /// One path at or below `root`, written starting with `root`, such as a match `find` passes
    /// to `-exec`.
    Below { root: String },
    /// The path of a pipe that carries this content, from a process substitution.
    Pipe(Stream),
}

/// What is known of text the walk cannot spell out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Content {
    /// Commands that only set and unset environment variables, quoted so that bash and zsh read
    /// them alike, as `mise env -s bash` prints.
    Edits,
    /// One whole number, as `$?` holds and `date +%s` prints.
    Number,
    /// One word of plain text that starts like no option, as the id `git rev-parse HEAD` prints.
    Plain,
    /// One object id or nothing, as `git merge-base main feat` prints.
    IdOrNothing,
}

impl Arg {
    /// Returns the text, if known.
    pub(crate) fn literal(&self) -> Option<&str> {
        match self {
            Self::Literal(text) => Some(text),
            Self::Unknown { .. } | Self::Below { .. } | Self::Pipe(_) => None,
        }
    }

    /// Returns an unknown run of words.
    pub(crate) const fn unknown() -> Self {
        Self::Unknown {
            prefix: String::new(),
            one_word: false,
            content: None,
        }
    }

    /// Returns what the argument holds where it is one word of unknown text.
    pub(crate) const fn content(&self) -> Option<Content> {
        match self {
            Self::Unknown {
                prefix,
                one_word: true,
                content,
            } if prefix.is_empty() => *content,
            _ => None,
        }
    }

    /// Returns whether a word of the argument may be an option, one that starts with a dash.
    pub(crate) fn may_be_option(&self) -> bool {
        match self {
            Self::Literal(start) => start.starts_with('-'),
            Self::Below { root } => root.is_empty() || root.starts_with('-'),
            Self::Pipe(_) => false,
            Self::Unknown {
                prefix, one_word, ..
            } => {
                let starts_plain = if prefix.is_empty() {
                    matches!(self.content(), Some(Content::Plain | Content::IdOrNothing))
                } else {
                    !prefix.starts_with('-')
                };
                !(*one_word && starts_plain)
            }
        }
    }

    /// Returns whether the argument surely gives at least one word: it is one, or starts with
    /// known text.
    pub(crate) fn surely_a_word(&self) -> bool {
        match self {
            Self::Unknown {
                prefix, one_word, ..
            } => *one_word || !prefix.is_empty(),
            Self::Literal(_) | Self::Below { .. } | Self::Pipe(_) => true,
        }
    }

    /// Returns whether the argument is exactly one word: anything but an unknown run of words.
    pub(crate) const fn is_one_word(&self) -> bool {
        !matches!(
            self,
            Self::Unknown {
                one_word: false,
                ..
            }
        )
    }
}

/// The data a program reads from a pipe, a here-document or a file descriptor.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Stream {
    /// Exactly this text.
    Literal(String),
    /// Anything, from a file or the call's own input.
    Unknown,
    /// Anything the command itself makes while it runs: an earlier program's output, or an
    /// expansion.
    Produced,
    /// Text the command itself makes, of which this is known.
    Holds(Content),
}

impl Stream {
    /// Returns the stream as text the command makes while it runs, unless its text is known.
    ///
    /// Only a substitution reads [`Self::Holds`] as what it is, so a pipe carries it as any other
    /// text.
    pub(crate) fn produced(self) -> Self {
        match self {
            Self::Unknown | Self::Holds(_) => Self::Produced,
            other => other,
        }
    }
}

/// One program run, or a stretch of code the engine cannot analyze.
#[derive(Clone, Debug)]
pub(crate) enum Execution {
    /// An execution of an unknown program with unknown arguments.
    Opaque { reason: String },
    /// An analyzed execution.
    Run(Box<Run>),
}

/// An analyzed execution.
#[derive(Clone, Debug)]
pub(crate) struct Run {
    /// The program, or `None` for effects of the shell itself, such as a redirection, and for
    /// tools.
    pub(crate) program: Option<Program>,
    /// The tool, such as `edit` or `mcp:github/search`, for a call that is no shell command.
    pub(crate) tool: Option<String>,
    /// The facts the program's model established, by name.
    pub(crate) facts: Vec<(&'static str, Truth)>,
    /// The lists of strings the program's model reports, by name, each `None` where it cannot
    /// tell.
    pub(crate) lists: Vec<(&'static str, Option<Vec<String>>)>,
    pub(crate) effects: Vec<Effect>,
    /// Whether this run only wraps another, like `timeout 5`, and so needs no allow of its own.
    pub(crate) transparent: bool,
    /// Where git would look up the repository the run acts on, or `None` when that is unknown.
    pub(crate) repository: Option<Probe>,
    /// What a gh run reads from the environment to choose its repository, or `None` when that
    /// is unknown or the run is no gh call.
    pub(crate) gh: Option<GhEnvironment>,
    /// The fields the run publishes, such as a commit message, with their files resolved.
    pub(crate) published: Fields<AbsPath>,
}

/// What gh reads from the environment to choose the repository it acts on.
#[derive(Clone, Debug)]
pub(crate) struct GhEnvironment {
    /// `GH_REPO`, unless it is unset or empty.
    pub(crate) repo: Option<String>,
    /// `GH_HOST`, unless it is unset or empty.
    pub(crate) host: Option<String>,
    /// Whether `GH_PROMPT_DISABLED` is set, which keeps gh from prompting whatever its value.
    pub(crate) prompt_disabled: bool,
}

/// How to ask which repository a git run acts on.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Probe {
    /// The directory git starts in, after `-C`.
    pub(crate) dir: AbsPath,
    /// The git program that runs.
    pub(crate) git: AbsPath,
    /// The home directory git reads its user config from.
    pub(crate) home: Option<String>,
    /// Where git reads its user config from instead, when the call says.
    pub(crate) config_home: Option<String>,
}

impl Probe {
    /// Returns the probe of the program `git` in `dir`, or `None` where the shell exports `HOME` or
    /// `XDG_CONFIG_HOME`, under which git reads its user config, and the harness did not report it.
    pub(crate) fn new(dir: AbsPath, git: AbsPath, context: &Context) -> Option<Self> {
        let value = |name: &str| {
            if context.exported.contains(name) {
                context.environment.get(name).cloned().flatten().map(Some)
            } else {
                Some(None)
            }
        };
        Some(Self {
            dir,
            git,
            home: value("HOME")?,
            config_home: value("XDG_CONFIG_HOME")?,
        })
    }
}

/// A program as rules name it.
#[derive(Clone, Debug)]
pub(crate) struct Program {
    /// The name, which is the last component of the command word.
    pub(crate) name: String,
    pub(crate) subcommand: Subcommand,
    /// The words after the name, as the walk expanded them.
    pub(crate) args: Vec<Arg>,
    /// How the program's model read the options in `args`.
    pub(crate) options: Reading,
    /// The options before the subcommand, which `options` leaves out.
    pub(crate) leading: Leading,
    /// What actually runs under that name.
    pub(crate) identity: Identity,
    /// A variable the command line sets for it that the policy does not call plain, which keeps
    /// the call from an allow.
    pub(crate) unlisted: Option<String>,
    pub(crate) variables: Variables,
}

/// The environment variables a program gets, as far as the walk follows them; by default it knows
/// none.
#[derive(Clone, Debug, Default)]
pub(crate) struct Variables {
    /// Those the command sets or removes.
    pub(crate) changed: BTreeMap<String, Value>,
    /// Whether every other one is as the harness reports it.
    pub(crate) others_reported: bool,
}

impl Variables {
    /// Returns the value of a variable, empty where the program gets none, or `None` where it is
    /// unknown.
    pub(crate) fn value(&self, name: &str, context: &Context) -> Option<String> {
        match self.changed.get(name) {
            Some(Value::Literal(value)) => Some(value.clone()),
            Some(Value::Unset) => Some(String::new()),
            Some(Value::Holds(_) | Value::Unknown) => None,
            None if !self.others_reported => None,
            None => match context.environment.get(name) {
                Some(value) => Some(value.clone().unwrap_or_default()),
                None => (!context.exported.contains(name)).then(String::new),
            },
        }
    }
}

/// What actually runs when a command names a program.
///
/// Models apply by name, which only errs toward strict for deny and ask, while an allow needs
/// the identity: a file the policy trusts.
#[derive(Clone, Debug)]
pub(crate) enum Identity {
    /// A builtin of the shell, which no file can replace.
    Builtin,
    /// The file the kernel runs, `Unknown` when the walk cannot establish it.
    File(Place),
}

/// The subcommand words a model recognized, such as `push` for `git push`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Subcommand {
    /// Exactly these words.
    Known(Vec<String>),
    /// These words, followed by words the model could not establish.
    Partial(Vec<String>),
}

/// What an execution does to one path.
#[derive(Clone, Debug)]
pub(crate) struct Effect {
    pub(crate) kind: EffectKind,
    pub(crate) target: Target,
    pub(crate) recursion: Recursion,
    /// What the effect does to the filesystem.
    pub(crate) operation: Operation,
}

/// What an effect does to the filesystem, which decides how later commands see its path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Operation {
    /// Anything an effect of its kind may do, so a change leaves the path unknown.
    Any,
    /// Opens the path for input or output, as a redirection does: what it names keeps its
    /// kind, an absent path may become a regular file, and a device such as `/dev/null` only
    /// takes the stream.
    Open,
    /// Sets the path's times, as `touch` does: what it names keeps its kind and an absent path
    /// may become a regular file, while a device's times change too.
    Touch,
    /// Puts a new regular file in the path's place, as `sed -i` does: a symlink there is replaced,
    /// and anything else keeps its kind.
    Replace,
    /// Removes the path and everything below it, as `rm` does, so where it succeeds nothing is
    /// there.
    Remove,
    /// Makes the path a directory, with the directories above it, as `mkdir -p` does: one that is
    /// there stays as it is, and where it succeeds one it makes holds nothing.
    MakeDirectory,
}

/// Whether an effect also acts on everything below its path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Recursion {
    /// Only the path itself.
    No,
    /// The tree below it, without following the symlinks inside, as `rm -r` walks it.
    Physical,
    /// The tree below it, through the symlinks inside, as `grep -R` walks it.
    Following,
    /// Some of the tree below it, without following the symlinks inside, as `grep -r` walks
    /// it with `--include`: any file the filter does not leave out may be one.
    Skipping(Rc<Filter>),
    /// Maybe the tree below it, maybe through symlinks, as a program without a model may.
    Unknown,
}

impl Recursion {
    /// Returns whether the effect reaches below its path.
    pub(crate) const fn reaches_below(&self) -> Truth {
        match self {
            Self::No => Truth::No,
            Self::Physical | Self::Following => Truth::Yes,
            Self::Skipping(_) | Self::Unknown => Truth::Unknown,
        }
    }

    /// Returns whether the walk below the path may pass through a symlink to anywhere.
    pub(crate) const fn may_follow_links(&self) -> bool {
        matches!(self, Self::Following | Self::Unknown)
    }

    /// Returns what the walk below the path surely leaves out.
    pub(crate) fn filter(&self) -> Option<&Filter> {
        match self {
            Self::Skipping(filter) => Some(filter),
            Self::No | Self::Physical | Self::Following | Self::Unknown => None,
        }
    }
}

/// The kinds of path effects.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, strum::EnumIter)]
pub(crate) enum EffectKind {
    Read,
    Write,
    Delete,
    Execute,
    List,
    /// An effect of a program without a model, which may be any of the others.
    ///
    /// A path rule matches it as unknown, or as `yes` when the rule names this kind.
    Unknown,
}

impl EffectKind {
    /// Returns whether the effect may change the path.
    pub(crate) const fn changes(self) -> bool {
        match self {
            Self::Write | Self::Delete | Self::Unknown => true,
            Self::Read | Self::Execute | Self::List => false,
        }
    }

    /// Returns the name the policy uses.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::Delete => "delete",
            Self::Execute => "execute",
            Self::List => "list",
            Self::Unknown => "unknown",
        }
    }

    /// Parses the name the policy uses.
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Self::iter().find(|kind| kind.name() == name)
    }
}

/// The path an effect acts on, both as written and as resolved.
///
/// A location rule matches either, so a read through a link named `.env` still matches a rule
/// for `.env` files.
#[derive(Clone, Debug)]
pub(crate) struct Target {
    /// The path as written, made absolute lexically.
    pub(crate) name: Place,
    /// The object the kernel will resolve it to.
    pub(crate) object: Place,
}

impl Program {
    /// Returns the program's name and arguments as a shell would take them back, with the
    /// words the walk could not read marked.
    pub(crate) fn command_line(&self) -> String {
        let words = self.args.iter().map(|arg| match arg {
            Arg::Literal(text) => quoted(text),
            Arg::Unknown { prefix, .. } if prefix.is_empty() => "<unknown>".to_owned(),
            Arg::Unknown { prefix, .. } => format!("{}<unknown>", quoted(prefix)),
            Arg::Below { root } => format!("{}/<path>", quoted(root)),
            Arg::Pipe(_) => "<pipe>".to_owned(),
        });
        std::iter::once(quoted(&self.name))
            .chain(words)
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// Returns a word as the shell reads it back: as it is when it holds only letters, digits and
/// `-_./=:+,@%^`, else in single quotes, or as `$'…'` with escapes when it holds a line break.
pub(crate) fn quoted(word: &str) -> String {
    let plain = !word.is_empty()
        && word
            .chars()
            .all(|character| character.is_alphanumeric() || "-_./=:+,@%^".contains(character));
    if plain {
        return word.to_owned();
    }
    if !word.contains(['\n', '\r']) {
        return format!("'{}'", word.replace('\'', r"'\''"));
    }
    let mut escaped = String::from("$'");
    for character in word.chars() {
        match character {
            '\\' => escaped.push_str(r"\\"),
            '\'' => escaped.push_str(r"\'"),
            '\n' => escaped.push_str(r"\n"),
            '\r' => escaped.push_str(r"\r"),
            other => escaped.push(other),
        }
    }
    escaped.push('\'');
    escaped
}

#[cfg(test)]
mod tests {
    use super::quoted;

    /// A word prints so that the shell reads it back as it was, line breaks and all.
    #[test]
    fn words_quote_as_the_shell_reads_them() {
        assert_eq!(quoted("ls"), "ls");
        assert_eq!(quoted(""), "''");
        assert_eq!(quoted("a b"), "'a b'");
        assert_eq!(quoted("it's"), r"'it'\''s'");
        assert_eq!(
            quoted(indoc::indoc! {"
            café
            it's"}),
            r"$'café\nit\'s'"
        );
    }
}
