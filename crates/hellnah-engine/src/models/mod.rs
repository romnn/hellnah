//! Command models: what each program does with its argv.
//!
//! A model is the only place that knows a program's spelling, and it covers a program only as
//! far as it can say exactly what the program does.
//! Every other program, and every invocation a model does not read, is unread: it has no facts
//! and an unknown effect on each path a word may name, the fallback, and it may run as code the
//! text the command makes.
//! Where the words may name a command the call runs, a model that cannot read it gives up with
//! [`opaque`], which keeps the call from an allow too.
//! A model that knows what a call runs but cannot place every path keeps its account of what
//! the call runs and takes only the fallback's effects.

mod files;
mod find;
pub(crate) mod gh;
pub(crate) mod git;
pub(crate) mod kubectl;
pub(crate) mod options;
mod packages;
pub(crate) mod published;
mod readers;
mod search;
mod sed;
mod shells;
mod text;
mod tmux;
mod wrappers;

pub(crate) use shells::{is_plain_letter, is_plain_option, is_plain_shopt_option, names_option};

use std::collections::BTreeSet;

use crate::execution::{
    Arg, Content, EffectKind, Identity, Operation, Recursion, Stream, Subcommand,
};
use crate::path::Place;
use crate::request::Dialect;
use crate::shell::Value;
use crate::truth::Truth;
use options::{Leading, Parsed, Reading};

/// Whether the platform's own `cp` and `sed` may be BSD's: anywhere but Linux, and Windows, where
/// they are GNU's.
const BSD_TOOLS: bool = !cfg!(any(target_os = "linux", target_os = "windows"));

/// Whose build of a program runs, where GNU's and BSD's read an argv differently.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Build {
    Gnu,
    Bsd,
    Either,
}

impl Build {
    /// Returns the build of a file: the platform's own programs in `/usr/bin` are BSD's where its
    /// tools are, and any other file there may be either's.
    pub(crate) fn of(identity: &Identity) -> Self {
        match identity {
            _ if !BSD_TOOLS => Self::Gnu,
            Identity::File(Place::Exact(file)) if file.as_str().starts_with("/usr/bin/") => {
                Self::Bsd
            }
            Identity::File(_) | Identity::Builtin => Self::Either,
        }
    }
}

/// One program invocation as a model sees it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Invocation<'a> {
    /// The program name, the last component of the command word.
    pub(crate) name: &'a str,
    /// The arguments after the command word.
    pub(crate) args: &'a [Arg],
    pub(crate) build: Build,
    pub(crate) stdin: &'a Stream,
    /// The names of the variables in the environment the shell started with, which reach the
    /// program unless the walk already made its run opaque.
    pub(crate) exported: &'a BTreeSet<String>,
    /// The names of the variables the command line sets for this program alone.
    pub(crate) assigned: &'a [String],
    /// Whether the command may have changed the environment the program gets beyond
    /// `assigned`, so that `exported` may no longer hold.
    pub(crate) environment_changed: bool,
}

/// What one invocation does.
#[derive(Clone, Debug)]
pub(crate) struct Behavior {
    pub(crate) subcommand: Subcommand,
    pub(crate) facts: Vec<(&'static str, Truth)>,
    /// The lists of strings the model reports by name, such as the config keys a git call
    /// sets, each `None` where the model cannot tell.
    pub(crate) lists: Vec<(&'static str, Option<Vec<String>>)>,
    pub(crate) effects: Vec<EffectSpec>,
    pub(crate) children: Vec<Child>,
    /// Whether the program only wraps its children, like `timeout`.
    pub(crate) transparent: bool,
    pub(crate) stdout: Output,
    /// The symlinks it makes, which later commands resolve through.
    pub(crate) links: Vec<Link>,
    /// How the model read the options in the argv.
    pub(crate) options: Reading,
    /// The options before the subcommand, which `options` leaves out.
    pub(crate) leading: Leading,
    /// The directory, relative to the working directory, whose repository a git call acts on,
    /// or `None` when the call names its repository otherwise or is no git call.
    pub(crate) repository: Option<Arg>,
    /// What a git or gh call may change of a repository's state beyond the paths it names,
    /// unless it only reads, or `None` for any other program.
    pub(crate) repository_change: Option<RepositoryChange>,
    /// Whether the call changes state that neither its effects nor its children show, such as a
    /// commit or a merged pull request.
    ///
    /// `No` states that the model's account is complete: the effects and children are everything
    /// the call does, apart from bookkeeping such as a cache the program rebuilds by itself.
    /// An empty list of effects alone proves nothing, so the default is `Unknown`.
    pub(crate) other_changes: Truth,
    /// Whether the call looks its repository up with the git its `PATH` finds, as gh does,
    /// which the lookup runs only when the policy trusts it.
    pub(crate) path_git: bool,
    /// The fields the call publishes, such as a commit message.
    pub(crate) published: published::Fields<Arg>,
    /// Whether the model does not read what the call runs, so that it may run as code the text
    /// the command makes, as a program without a model may.
    pub(crate) unread: bool,
    /// The checkout a `git clone` makes, when its words leave the new checkout's remotes as its
    /// source's.
    pub(crate) cloned: Option<Cloned>,
    /// The directory a `git init` makes a new repository in, when its words leave it no
    /// remotes.
    pub(crate) initialized: Option<Arg>,
    /// Effects on paths git resolves from the top of the worktree, wherever it runs, as a fetch
    /// reads a relative source; the walk places them there.
    pub(crate) from_top: Vec<EffectSpec>,
    /// The one word `git checkout` reads as a revision where git resolves one of that name, and
    /// as a pathspec otherwise, which leaves whether it discards changes to the repository.
    pub(crate) revision: Option<Revision>,
}

/// A word `git checkout` reads as a revision or as a pathspec, whichever the repository makes it.
#[derive(Clone, Debug)]
pub(crate) struct Revision {
    pub(crate) name: String,
    /// Whether the argv turns `--guess` on or off, which otherwise `checkout.guess` decides.
    pub(crate) guess: Option<bool>,
    /// The effect on the path the word names as a pathspec, which the call has unless the
    /// repository shows the word is a revision.
    pub(crate) effect: EffectSpec,
}

/// A `git clone`'s source and the directory it makes the new checkout in.
#[derive(Clone, Debug)]
pub(crate) struct Cloned {
    pub(crate) source: Arg,
    pub(crate) destination: Arg,
    /// The name of the remote it gives the source, `None` when that is unknown.
    pub(crate) remote: Option<String>,
}

/// A symlink a program makes.
#[derive(Clone, Debug)]
pub(crate) struct Link {
    /// Where the link is made, unless something it does not replace is there already.
    pub(crate) path: Arg,
    /// The target as the link holds it.
    pub(crate) target: String,
    /// Whether a symlink already at `path` is replaced, rather than kept or entered.
    pub(crate) replaces_symlink: bool,
}

/// What a program prints on its standard output.
#[derive(Clone, Debug)]
pub(crate) enum Output {
    /// This, whatever state it runs in.
    Stream(Stream),
    /// The branch `HEAD` names in the repository it acts on.
    Branch,
    /// The id a revision names in the repository it acts on, or the revision itself where the
    /// repository has none of that name.
    Revision,
    /// This path, where it exists.
    Path(String),
}

impl Behavior {
    /// A program that does nothing the policy can see.
    pub(crate) const fn nothing() -> Self {
        Self {
            subcommand: Subcommand::Known(Vec::new()),
            facts: Vec::new(),
            lists: Vec::new(),
            effects: Vec::new(),
            children: Vec::new(),
            transparent: false,
            stdout: Output::Stream(Stream::Unknown),
            links: Vec::new(),
            options: Reading::Raw,
            leading: Leading {
                options: Parsed {
                    items: Vec::new(),
                    placed: None,
                    words: 0,
                    operands_at: Vec::new(),
                    rejected: false,
                },
                words: 0,
            },
            repository: None,
            repository_change: None,
            other_changes: Truth::Unknown,
            path_git: false,
            published: Vec::new(),
            unread: false,
            cloned: None,
            revision: None,
            initialized: None,
            from_top: Vec::new(),
        }
    }

    /// A program whose account is complete and that does nothing the policy can see, before
    /// the model adds what it reads or lists.
    pub(crate) fn complete() -> Self {
        Self {
            other_changes: Truth::No,
            ..Self::nothing()
        }
    }

    /// A wrapper whose only role is to run its children.
    pub(crate) fn wrapper(children: Vec<Child>) -> Self {
        Self {
            children,
            transparent: true,
            ..Self::complete()
        }
    }

    /// Returns whether the call changes nothing but bookkeeping: `No` once it surely writes,
    /// deletes, executes or runs a command, and `Yes` only from a complete account that reads,
    /// lists and runs nothing.
    pub(crate) fn read_only(&self) -> Truth {
        self.children
            .iter()
            .fold(self.reads_alone(), |read_only, child| {
                read_only.and(match child {
                    Child::Opaque(_) => Truth::Unknown,
                    Child::Command { .. } | Child::Code { .. } => Truth::No,
                })
            })
    }

    /// Returns whether the call only reads when the children it runs are left out.
    fn reads_alone(&self) -> Truth {
        let changes = |effect: &EffectSpec| {
            matches!(
                effect.kind,
                EffectKind::Write | EffectKind::Delete | EffectKind::Execute
            )
        };
        if self.effects.iter().any(changes) {
            return Truth::No;
        }
        let complete = self.other_changes.not();
        let reads =
            |effect: &EffectSpec| matches!(effect.kind, EffectKind::Read | EffectKind::List);
        if self.effects.iter().all(reads) {
            complete
        } else {
            complete.and(Truth::Unknown)
        }
    }

    /// Adds an effect on each path, following a final symlink as opening a file does.
    pub(crate) fn on_each<'a>(
        mut self,
        kind: EffectKind,
        paths: impl IntoIterator<Item = &'a Arg>,
        recursion: &Recursion,
    ) -> Self {
        for path in paths {
            self.effects.push(EffectSpec {
                kind,
                path: path.clone(),
                recursion: recursion.clone(),
                follow: true,
                inside: false,
                operation: Operation::Any,
            });
        }
        self
    }

    /// Adds an opaque child that may run what the call's words hold: any change to a repository
    /// where one names git or gh.
    pub(crate) fn running_words(mut self, args: &[Arg], reason: &'static str) -> Self {
        let names_git = args
            .iter()
            .filter_map(Arg::literal)
            .flat_map(str::split_whitespace)
            .any(|word| matches!(word.rsplit('/').next(), Some("git" | "gh")));
        if names_git {
            self.repository_change = Some(RepositoryChange::Any);
        }
        self.children.push(Child::Opaque(reason));
        self
    }

    /// Adds an effect on each path that does only `operation` to it, following a final
    /// symlink.
    pub(crate) fn on_each_operation<'a>(
        mut self,
        kind: EffectKind,
        operation: Operation,
        paths: impl IntoIterator<Item = &'a Arg>,
    ) -> Self {
        for path in paths {
            self.effects.push(EffectSpec {
                kind,
                path: path.clone(),
                recursion: Recursion::No,
                follow: true,
                inside: false,
                operation,
            });
        }
        self
    }

    /// Adds the write of a new file in each path's place, a final symlink's included.
    pub(crate) fn on_each_replaced<'a>(mut self, paths: impl IntoIterator<Item = &'a Arg>) -> Self {
        for path in paths {
            self.effects.push(EffectSpec {
                kind: EffectKind::Write,
                path: path.clone(),
                recursion: Recursion::No,
                follow: false,
                inside: false,
                operation: Operation::Replace,
            });
        }
        self
    }

    /// Adds an effect on each path, acting on a final symlink itself rather than its target.
    pub(crate) fn on_each_link<'a>(
        mut self,
        kind: EffectKind,
        paths: impl IntoIterator<Item = &'a Arg>,
        recursion: &Recursion,
    ) -> Self {
        for path in paths {
            self.effects.push(EffectSpec {
                kind,
                path: path.clone(),
                recursion: recursion.clone(),
                follow: false,
                inside: false,
                operation: Operation::Any,
            });
        }
        self
    }
}

/// An effect on a path as written, before the walk resolves it.
#[derive(Clone, Debug)]
pub(crate) struct EffectSpec {
    pub(crate) kind: EffectKind,
    pub(crate) path: Arg,
    pub(crate) recursion: Recursion,
    /// Whether a final symlink is followed, as `cat` does and `rm` does not.
    pub(crate) follow: bool,
    /// Whether the path is the name a source takes inside a destination that may not be a
    /// directory, as `cp a DEST` writes `DEST/a` only where `DEST` is one, and nowhere else.
    pub(crate) inside: bool,
    /// What the effect does to the filesystem.
    pub(crate) operation: Operation,
}

/// Something a program runs.
#[derive(Clone, Debug)]
pub(crate) enum Child {
    /// A program with an argv.
    Command {
        argv: Vec<Arg>,
        stdin: Stream,
        spawn: Spawn,
    },
    /// Shell code, run by a new shell.
    Code {
        code: Stream,
        /// The words the shell gets after `-c` code, the first of them as `$0`.
        arguments: Vec<Arg>,
        shell: Shell,
        spawn: Spawn,
        /// Whether the shell starts with errexit on, as `-e` turns it on.
        errexit: bool,
    },
    /// Code the engine cannot analyze, which runs in a process of its own. The model gives what
    /// the program's words name as effects, and anything else it changes is its own (ADR 35).
    Opaque(&'static str),
}

impl Child {
    /// Runs `argv` in the parent's directory with the parent's stdin.
    pub(crate) fn command(argv: Vec<Arg>, stdin: &Stream) -> Self {
        Self::Command {
            argv,
            stdin: stdin.clone(),
            spawn: Spawn::INHERIT,
        }
    }
}

/// Where and how a program starts a child.
#[derive(Clone, Debug)]
pub(crate) struct Spawn {
    pub(crate) cwd: ChildCwd,
    /// Whether the child looks programs up in a `PATH` the walk does not know, such as one of
    /// the program's own or a server's.
    pub(crate) own_path: bool,
    /// The environment the child starts from, before what the program removes and sets.
    pub(crate) environment: Environment,
    /// The variables the program removes for the child.
    pub(crate) unset: Vec<String>,
    /// The variables the program sets for the child, after those it removes.
    pub(crate) set: Vec<(String, Value)>,
}

impl Spawn {
    /// A child in the parent's directory and environment.
    pub(crate) const INHERIT: Self = Self {
        cwd: ChildCwd::Inherit,
        own_path: false,
        environment: Environment::Inherited,
        unset: Vec::new(),
        set: Vec::new(),
    };

    /// Returns whether the child starts with an environment other than the program's own.
    pub(crate) fn changes_environment(&self) -> bool {
        self.environment != Environment::Inherited || !self.unset.is_empty() || !self.set.is_empty()
    }
}

/// The environment a child starts from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Environment {
    /// The program's own.
    Inherited,
    /// The program's own, changed in ways the walk does not follow, as sudo's and mise's
    /// configuration and `env -i` do: it is read as inherited, and nothing allows the call.
    Configured,
    /// One the walk does not know, such as a server's, in which every variable may hold anything.
    Unknown,
}

/// The shell that runs a child's code.
#[derive(Clone, Debug)]
pub(crate) enum Shell {
    /// A shell the program names, such as `/bin/sh`.
    Named(Dialect),
    /// The user's shell, which `$SHELL` names, as flock, script and tmux's `default-shell` take
    /// it.
    User,
}

/// Returns the child that runs a word as shell code, which the command makes while it runs when
/// the word is not literal.
pub(crate) fn code(word: &Arg, shell: Shell, spawn: Spawn) -> Child {
    let code = word
        .literal()
        .map_or(Stream::Produced, |text| Stream::Literal(text.to_owned()));
    Child::Code {
        code,
        arguments: Vec::new(),
        shell,
        spawn,
        errexit: false,
    }
}

/// The working directory of a child.
#[derive(Clone, Debug)]
pub(crate) enum ChildCwd {
    Inherit,
    /// This directory, relative to the parent's.
    Dir(Arg),
}

/// Returns what an invocation does.
///
/// A program without a model gets the fallback, and its words are left to the policy's
/// `[options]` table to read.
pub(crate) fn behavior(invocation: &Invocation<'_>) -> Behavior {
    let (mut behavior, model) = match modeled(invocation) {
        Some(behavior) => (behavior, true),
        None => (unread(invocation.args), false),
    };
    if model && !reads_own_options(invocation.name) {
        behavior.subcommand = leading_words(invocation.args);
    }
    // A call whose model does not read what it runs, or one that runs something its model does
    // not spell out, such as a program its own `PATH` finds, may run as code the text the
    // command makes while it runs, when it gets any.
    let opaque = behavior.unread
        || behavior.children.iter().any(|child| match child {
            Child::Opaque(_) => true,
            Child::Code { code, spawn, .. } => {
                spawn.own_path || spawn.changes_environment() || !matches!(code, Stream::Literal(_))
            }
            Child::Command { argv, spawn, .. } => {
                spawn.own_path
                    || spawn.changes_environment()
                    || argv.first().is_none_or(|word| word.literal().is_none())
            }
        });
    let reports = behavior.facts.iter().any(|&(fact, _)| fact == DYNAMIC_CODE);
    if !reports && opaque && gets_made_text(invocation.args, invocation.stdin) {
        behavior.facts.push((DYNAMIC_CODE, Truth::Unknown));
    }
    if prints_edits(invocation.name, invocation.args) {
        behavior.stdout = Output::Stream(Stream::Holds(Content::Edits));
    }
    behavior
}

/// Returns whether an argv prints only environment edits that bash and zsh read alike:
/// `mise env -s bash` and `-s zsh`, which leave the program without a model, so that the
/// policy's `[options]` table still reads mise's other calls.
fn prints_edits(program: &str, args: &[Arg]) -> bool {
    program == "mise"
        && matches!(
            args,
            [env, flag, shell] if env.literal() == Some("env")
                && matches!(flag.literal(), Some("-s" | "--shell"))
                && matches!(shell.literal(), Some("bash" | "zsh"))
        )
}

/// Returns what a call that asks for help or the version does: nothing but print where that
/// option is its one word, and what the model cannot tell otherwise, since a program may act
/// on its other words first.
pub(crate) fn asks_for_help(args: &[Arg]) -> Behavior {
    if args.len() == 1 {
        Behavior::complete()
    } else {
        Behavior::nothing()
    }
}

/// Returns whether a program has a model, which reads its argv instead of the policy's
/// `[options]` table.
pub(crate) fn has_model(program: &str) -> bool {
    modeled(&Invocation {
        name: program,
        args: &[],
        build: Build::Either,
        stdin: &Stream::Unknown,
        exported: &BTreeSet::new(),
        assigned: &[],
        environment_changed: false,
    })
    .is_some()
}

/// Returns what a program's model says an invocation does, or `None` without a model.
fn modeled(invocation: &Invocation<'_>) -> Option<Behavior> {
    let args = invocation.args;
    reporting(invocation).or_else(|| match invocation.name {
        "git" => Some(git::behavior(
            args,
            invocation.stdin,
            invocation.assigned,
            invocation.exported,
        )),
        "gh" => Some(gh::behavior(args, invocation.stdin)),
        "kubectl" => Some(kubectl::behavior(args, invocation.assigned)),
        "tmux" => Some(tmux::behavior(args)),
        "uv" => Some(wrappers::uv(args, invocation.stdin)),
        _ => None,
    })
}

/// Returns what a file or text program's model says an invocation does: models that report
/// every change their program makes, and run other programs only as children the walk reads.
fn reporting(invocation: &Invocation<'_>) -> Option<Behavior> {
    wrappers::behavior(invocation)
        .or_else(|| shells::behavior(invocation))
        .or_else(|| files::behavior(invocation))
        .or_else(|| search::behavior(invocation))
        .or_else(|| sed::behavior(invocation))
        .or_else(|| find::behavior(invocation))
        .or_else(|| text::behavior(invocation))
        .or_else(|| readers::behavior(invocation.name, invocation.args))
        .or_else(|| packages::behavior(invocation.name, invocation.args))
}

/// Returns the words an argv starts with, before its first option or word whose text is
/// unknown, which a rule for a program without a subcommand model matches literally.
pub(crate) fn leading_words(args: &[Arg]) -> Subcommand {
    let mut words = Vec::new();
    for arg in args {
        match arg.literal() {
            Some(word) if !word.starts_with('-') => words.push(word.to_owned()),
            Some(_) | None => return Subcommand::Partial(words),
        }
    }
    Subcommand::Known(words)
}

/// The fact every execution has: whether it runs code whose text the command makes while it
/// runs, such as a download piped into a shell or `eval "$cmd"`, rather than code written out
/// in the command or kept in a file.
pub(crate) const DYNAMIC_CODE: &str = "dynamic_code";

/// Returns whether a program gets text the command makes while it runs, through its stdin or a
/// word the walk cannot read.
pub(crate) fn gets_made_text(args: &[Arg], stdin: &Stream) -> bool {
    *stdin == Stream::Produced || args.iter().any(|arg| arg.literal().is_none())
}

/// Returns whether a path names the process's own stdin.
pub(crate) fn is_stdin(path: &str) -> bool {
    descriptor(path) == Some(0)
}

/// Returns the descriptor of the process's own that a path names, as `/dev/stderr` and
/// `/dev/fd/2` name 2.
pub(crate) fn descriptor(path: &str) -> Option<u32> {
    match path {
        "/dev/stdin" => Some(0),
        "/dev/stdout" => Some(1),
        "/dev/stderr" => Some(2),
        _ => path
            .strip_prefix("/dev/fd/")
            .or_else(|| path.strip_prefix("/proc/self/fd/"))
            .and_then(|number| {
                number
                    .parse()
                    .ok()
                    .filter(|descriptor: &u32| descriptor.to_string() == number)
            }),
    }
}

/// The fact every run has, which [`Behavior::read_only`] works out and the walk narrows by the
/// redirections and wrappers around the run: whether it changes nothing but bookkeeping.
pub(crate) const READ_ONLY: &str = "read_only";

/// Returns the facts a model defines for a program and subcommand, or none when the program has
/// no model with facts.
pub(crate) fn declared_facts(program: &str, subcommand: &[String]) -> &'static [&'static str] {
    match program {
        "git" => git::facts(subcommand),
        "kubectl" => kubectl::facts(subcommand),
        _ => &[],
    }
}

/// Returns whether a program's model knows a variable set for it to change no more than the
/// model reads of it, as git's identity variables name no program, repository or config.
pub(crate) fn plain_for(program: &str, variable: &str) -> bool {
    program == "git" && git::IDENTITY_VARIABLES.contains(&variable)
}

/// Returns whether a program's model reads its subcommands itself.
fn reads_own_options(program: &str) -> bool {
    matches!(program, "git" | "gh" | "kubectl" | "tmux")
}

/// What a program without a model does: the [`fallback`]'s effects, and whatever it runs,
/// which nothing reads.
///
/// A model returns it for an invocation it does not read whose words surely name no command it
/// runs, so that [`behavior`] treats the call as a program without a model; any other gets
/// [`opaque`].
pub(crate) fn unread(args: &[Arg]) -> Behavior {
    Behavior {
        unread: true,
        ..fallback(args)
    }
}

/// What a git or gh call may change of the repository state a later step reads: what `HEAD`
/// names and leads to, the config, the names of refs, rebase state and checkouts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RepositoryChange {
    /// None of it, as `git add` changes only the index.
    Nothing,
    /// The commit `HEAD` leads to, and the branch an unborn `HEAD` names, which a commit makes.
    HeadBranch,
    /// The commit `HEAD` leads to alone, as a commit changes where the branch is there.
    Head,
    /// Refs it adds or moves, and never `HEAD`, the config or a remote's `HEAD`, as a fetch of
    /// named refs, or a push that names its refspecs and sets no upstream, changes them.
    Tracking,
    /// Its refs, `HEAD`, worktrees, index, work tree, branch settings and identity, and none of
    /// its remotes, as a switch, a merge, a fetch into a local branch or a
    /// `git config user.name` changes them.
    Local,
    /// Anything.
    Any,
}

/// The effects of a program the model cannot read: an unknown effect on every path its words
/// may name, and on that path alone, since only a model knows that a program walks a tree.
///
/// It says nothing about what the call runs, so a model that gives up on an invocation returns
/// [`opaque`] or [`unread`] instead.
pub(crate) fn fallback(args: &[Arg]) -> Behavior {
    let mut behavior = Behavior::nothing();
    let mut after_end = false;
    for arg in args {
        let paths = match arg {
            Arg::Literal(text) => match possible_paths(text) {
                Some(mut paths) => {
                    // After `--` a word that starts with a dash is an operand too, as
                    // `git rm -- --a/../.env` deletes `.env`. The `--` may also be an option's
                    // value, so the word keeps its other candidates.
                    if after_end && text.starts_with('-') {
                        paths.push(text);
                    }
                    after_end |= text == "--";
                    // A path that climbs out of a name may make that name on the way, as
                    // `mkdir -p a/../b` makes `a`, which the resolved path leaves out.
                    paths
                        .into_iter()
                        .map(|path| {
                            if climbs_after_a_name(path) {
                                Arg::unknown()
                            } else {
                                literal(path)
                            }
                        })
                        .collect()
                }
                None => vec![Arg::unknown()],
            },
            // An unknown word may hold a path, even after a dash.
            Arg::Unknown { .. } => vec![Arg::unknown()],
            other => vec![other.clone()],
        };
        for path in paths {
            behavior.effects.push(EffectSpec {
                kind: EffectKind::Unknown,
                path,
                recursion: Recursion::No,
                follow: true,
                inside: false,
                operation: Operation::Any,
            });
        }
    }
    behavior
}

/// A call whose model does not read what it runs: opaque, with the [`fallback`]'s effects on the
/// paths its words may name.
pub(crate) fn opaque(args: &[Arg], reason: &'static str) -> Behavior {
    fallback(args).running_words(args, reason)
}

/// A call whose model does not place every word: [`opaque`] where a word may give one of
/// `options`, each of which names a program the call runs, and [`unread`] otherwise.
pub(crate) fn unread_unless_given(args: &[Arg], options: &[&str]) -> Behavior {
    if args
        .iter()
        .any(|arg| options::word_gives(arg, options) != Truth::No)
    {
        opaque(args, "an option may name a program the call runs")
    } else {
        unread(args)
    }
}

/// What a program that can walk the tree below its operands does with an argv its model
/// cannot read: the fallback's unknown effects, and one on the working directory, which such a
/// program searches when no word names a path, each of which may reach the tree below its
/// path.
pub(crate) fn fallback_tree(args: &[Arg]) -> Behavior {
    let mut behavior = fallback(args).on_each(EffectKind::Unknown, [&literal(".")], &Recursion::No);
    for effect in &mut behavior.effects {
        effect.recursion = Recursion::Unknown;
    }
    behavior
}

/// Returns whether a path has a `..` component after a name, as `a/../b` does.
pub(crate) fn climbs_after_a_name(path: &str) -> bool {
    let mut named = false;
    path.split('/').any(|component| match component {
        ".." => named,
        "" | "." => false,
        _ => {
            named = true;
            false
        }
    })
}

/// How many parts of one word the fallback takes as separate possible paths.
const MAX_PATHS_PER_WORD: usize = 16;

/// The longest path a kernel opens, `PATH_MAX` on Linux.
const MAX_PATH_BYTES: usize = 4096;

/// Returns every part of a word that a program may take as a path: the word, unless it is an
/// option, the text after each `=`, as in `--output=../x`, and every text that may be a
/// value attached to a run of short options, as `-T/path` and `-ofile` are, which a number
/// such as `-40` is not.
///
/// Returns `None`, so that the word is one unknown path, for a word longer than
/// [`MAX_PATH_BYTES`] or with more than [`MAX_PATHS_PER_WORD`] parts, before any is copied.
fn possible_paths(text: &str) -> Option<Vec<&str>> {
    let number = text
        .strip_prefix('-')
        .is_some_and(|digits| !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()));
    if number {
        return Some(Vec::new());
    }
    let attached = match text.strip_prefix('-') {
        None => 1,
        Some(letters) if !letters.starts_with('-') => letters.chars().count().saturating_sub(1),
        Some(_) => 0,
    };
    if text.len() > MAX_PATH_BYTES || attached + text.matches('=').count() > MAX_PATHS_PER_WORD {
        return None;
    }
    let mut paths = Vec::new();
    match text.strip_prefix('-') {
        None => paths.push(text),
        // `-ofile` is `-o` with `file`, or `-of` with `ile`, depending on the program.
        Some(letters) if !letters.starts_with('-') => paths.extend(
            letters
                .char_indices()
                .skip(1)
                .filter_map(|(index, _)| letters.get(index..)),
        ),
        Some(_) => {}
    }
    paths.extend(
        text.match_indices('=')
            .filter_map(|(index, _)| text.get(index + 1..)),
    );
    paths.retain(|path| !path.is_empty());
    paths.sort_unstable();
    paths.dedup();
    Some(paths)
}

/// Joins a directory word and a name, as the program will.
pub(crate) fn join(directory: &Arg, name: &Arg) -> Arg {
    match (directory, name) {
        (_, Arg::Literal(name)) if name.starts_with('/') => Arg::Literal(name.clone()),
        (Arg::Literal(directory), Arg::Literal(name)) => {
            Arg::Literal(format!("{}/{name}", directory.trim_end_matches('/')))
        }
        _ => Arg::unknown(),
    }
}

/// Returns a word whose text is known as such.
pub(crate) fn literal(text: &str) -> Arg {
    Arg::Literal(text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::{fallback, literal, possible_paths};
    use crate::execution::Arg;

    /// The fallback keeps the value after `=` and every value a short option may have attached.
    #[test]
    fn keeps_every_possible_path() {
        assert_eq!(possible_paths("build"), Some(vec!["build"]));
        assert_eq!(possible_paths("--output=../x"), Some(vec!["../x"]));
        assert_eq!(
            possible_paths("-T/etc"),
            Some(vec!["/etc", "c", "etc", "tc"])
        );
        assert_eq!(
            possible_paths("DESTDIR=/usr"),
            Some(vec!["/usr", "DESTDIR=/usr"])
        );
        assert_eq!(possible_paths("--release"), Some(Vec::new()));
        assert_eq!(possible_paths("-40"), Some(Vec::new()));
        assert_eq!(possible_paths("-v"), Some(Vec::new()));
    }

    /// A word with many candidates, or too long for a path, is one unknown path.
    #[test]
    fn collapses_long_words() {
        let long = format!("-{}", "a".repeat(65_536));
        let effects = fallback(&[literal(&long), literal(&"x".repeat(5000))]).effects;
        let paths: Vec<&Arg> = effects.iter().map(|effect| &effect.path).collect();
        assert_eq!(paths, vec![&Arg::unknown(), &Arg::unknown()]);
        assert_eq!(possible_paths("-abcdefghijklmnopqr"), None);
    }
}
