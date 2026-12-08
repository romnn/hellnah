//! tmux: the commands a call runs, after tmux's global options, such as `-L`.
//!
//! A call runs a sequence of commands, separated by a `;` word or a word that ends in an
//! unescaped `;`, each named by its name, its alias or a unique prefix of its name, as
//! `kill-ser` names `kill-server`.
//! The model splits the call and looks each command up once, in [`COMMANDS`], and both the
//! rule's subject and what the call runs come from that reading.
//! The subject is the first command, known only when it is the one command the call may run.
//! Configuration can still change what any call does: an alias, a config file, a command that
//! runs other commands or types into a pane, or the end of the last session can stop a server.
//!
//! The commands that start a pane or a job run their shell command, in every command of a
//! sequence, and `tmux -c` runs its own.
//! A pane runs it with tmux's `default-shell`, read as the shell `$SHELL` names, and a job with
//! `/bin/sh`, both with the server's environment, none of whose variables the walk knows.
//! Any other way a call may run a shell command makes it opaque: a format, whose `#()` runs
//! one and whose modifiers, such as `E:` and `T:`, expand options that may hold one, a word
//! whose text is unknown, which may be such a format, or control mode, which reads commands from
//! stdin.

use super::options::{Item, Opt, Parsed, Reading, Style, Syntax, Takes, parse, short};
use super::{Behavior, Child, ChildCwd, Leading, Shell, Spawn, code, fallback, literal};
use crate::execution::{Arg, Stream, Subcommand};
use crate::request::Dialect;

/// tmux's global options, before its first command: `2c:CDdf:hlL:NqS:T:uUvV`.
const GLOBAL: &[Opt] = &[
    short('2', Takes::Nothing),
    short('C', Takes::Nothing),
    short('D', Takes::Nothing),
    short('d', Takes::Nothing),
    short('h', Takes::Nothing),
    short('l', Takes::Nothing),
    short('N', Takes::Nothing),
    short('q', Takes::Nothing),
    short('u', Takes::Nothing),
    short('U', Takes::Nothing),
    short('v', Takes::Nothing),
    short('V', Takes::Nothing),
    short('c', Takes::Value),
    short('f', Takes::Value),
    short('L', Takes::Value),
    short('S', Takes::Value),
    short('T', Takes::Value),
];

/// What a tmux command does, as far as rules and the walk care.
#[derive(Clone, Copy)]
enum Does {
    /// Nothing beyond tmux's own work.
    Nothing,
    /// Runs other tmux commands, from a file, a key, a prompt, a hook or a binding, or types
    /// into a pane, none of which the model reads.
    Delegates,
    /// Starts a pane or a job that runs a shell command.
    Launches(Launch),
}

/// One of tmux's commands.
struct Command {
    name: &'static str,
    alias: Option<&'static str>,
    does: Does,
}

const fn plain(name: &'static str, alias: Option<&'static str>) -> Command {
    Command {
        name,
        alias,
        does: Does::Nothing,
    }
}

const fn delegate(name: &'static str, alias: Option<&'static str>) -> Command {
    Command {
        name,
        alias,
        does: Does::Delegates,
    }
}

const fn launch(name: &'static str, alias: Option<&'static str>, launch: Launch) -> Command {
    Command {
        name,
        alias,
        does: Does::Launches(launch),
    }
}

/// tmux's commands and their aliases, from tmux 3.9.
const COMMANDS: &[Command] = &[
    plain("attach-session", Some("attach")),
    delegate("bind-key", Some("bind")),
    plain("break-pane", Some("breakp")),
    plain("capture-pane", Some("capturep")),
    plain("choose-buffer", None),
    plain("choose-client", None),
    plain("choose-tree", None),
    plain("clear-history", Some("clearhist")),
    plain("clear-prompt-history", Some("clearphist")),
    plain("clock-mode", None),
    delegate("command-prompt", None),
    delegate("confirm-before", Some("confirm")),
    plain("copy-mode", None),
    plain("customize-mode", None),
    plain("delete-buffer", Some("deleteb")),
    plain("detach-client", Some("detach")),
    delegate("display-menu", Some("menu")),
    plain("display-message", Some("display")),
    launch(
        "display-popup",
        Some("popup"),
        Launch {
            caller_directory: false,
            waits: Waits::With("E"),
            ..pane(POPUP)
        },
    ),
    // It runs its tmux command once a pane is chosen.
    delegate("display-panes", Some("displayp")),
    plain("find-window", Some("findw")),
    plain("has-session", Some("has")),
    launch(
        "if-shell",
        Some("if"),
        Launch {
            format_with: &["F"],
            delegates: true,
            ..job(IF_SHELL)
        },
    ),
    plain("join-pane", Some("joinp")),
    plain("kill-pane", Some("killp")),
    plain("kill-server", None),
    plain("kill-session", None),
    plain("kill-window", Some("killw")),
    plain("last-pane", Some("lastp")),
    plain("last-window", Some("last")),
    plain("link-window", Some("linkw")),
    plain("list-buffers", Some("lsb")),
    plain("list-clients", Some("lsc")),
    plain("list-commands", Some("lscm")),
    plain("list-keys", Some("lsk")),
    plain("list-panes", Some("lsp")),
    plain("list-sessions", Some("ls")),
    plain("list-windows", Some("lsw")),
    plain("load-buffer", Some("loadb")),
    plain("lock-client", Some("lockc")),
    plain("lock-server", Some("lock")),
    plain("lock-session", Some("locks")),
    plain("move-pane", Some("movep")),
    plain("move-window", Some("movew")),
    launch("new-pane", Some("newp"), pane(NEW_PANE)),
    launch("new-session", Some("new"), pane(NEW_SESSION)),
    launch("new-window", Some("neww"), pane(NEW_WINDOW)),
    plain("next-layout", Some("nextl")),
    plain("next-window", Some("next")),
    delegate("paste-buffer", Some("pasteb")),
    // pipe-pane expands its shell command as a format and with strftime.
    launch(
        "pipe-pane",
        Some("pipep"),
        Launch {
            unread: &["I"],
            expands: &['#', '%'],
            caller_directory: false,
            waits: Waits::Never,
            ..job(PIPE_PANE)
        },
    ),
    plain("previous-layout", Some("prevl")),
    plain("previous-window", Some("prev")),
    plain("refresh-client", Some("refresh")),
    plain("rename-session", Some("rename")),
    plain("rename-window", Some("renamew")),
    plain("resize-pane", Some("resizep")),
    plain("resize-window", Some("resizew")),
    launch("respawn-pane", Some("respawnp"), respawn()),
    launch("respawn-window", Some("respawnw"), respawn()),
    plain("rotate-window", Some("rotatew")),
    launch(
        "run-shell",
        Some("run"),
        Launch {
            unread: &["C"],
            ..job(RUN_SHELL)
        },
    ),
    plain("save-buffer", Some("saveb")),
    plain("select-layout", Some("selectl")),
    plain("select-pane", Some("selectp")),
    plain("select-window", Some("selectw")),
    delegate("send-keys", Some("send")),
    plain("send-prefix", None),
    plain("server-access", None),
    plain("set-buffer", Some("setb")),
    plain("set-environment", Some("setenv")),
    delegate("set-hook", None),
    plain("set-option", Some("set")),
    plain("set-window-option", Some("setw")),
    plain("show-buffer", Some("showb")),
    plain("show-environment", Some("showenv")),
    plain("show-hooks", None),
    plain("show-messages", Some("showmsgs")),
    plain("show-options", Some("show")),
    plain("show-prompt-history", Some("showphist")),
    plain("show-window-options", Some("showw")),
    delegate("source-file", Some("source")),
    launch("split-window", Some("splitw"), pane(SPLIT_WINDOW)),
    plain("start-server", Some("start")),
    plain("suspend-client", Some("suspendc")),
    plain("swap-pane", Some("swapp")),
    plain("swap-window", Some("swapw")),
    plain("switch-client", Some("switchc")),
    plain("switch-mode", None),
    plain("unbind-key", Some("unbind")),
    plain("unlink-window", Some("unlinkw")),
    plain("wait-for", Some("wait")),
];

/// How a command that starts a pane or a job reads and runs its shell command.
#[derive(Clone, Copy)]
struct Launch {
    options: &'static [Opt],
    /// The options the model does not read: an environment for the command, or a mode that runs
    /// tmux commands or types the command's output into a pane.
    unread: &'static [&'static str],
    /// The options that make the operand a format rather than shell code, which then runs none.
    format_with: &'static [&'static str],
    /// Whether it also runs tmux commands.
    delegates: bool,
    /// Whether `default-shell` runs one operand, rather than `/bin/sh`.
    user_shell: bool,
    /// Whether several operands are a command and its arguments, which tmux runs without a
    /// shell.
    argv: bool,
    /// The characters with which tmux rewrites the shell command before it runs it.
    expands: &'static [char],
    /// Whether the command starts in the caller's directory unless `-c` names another, which
    /// tmux leaves for the home directory when it is missing.
    caller_directory: bool,
    /// Whether it runs the pane's previous command when given none.
    reruns: bool,
    waits: Waits,
}

/// Whether a call waits for the command it starts.
#[derive(Clone, Copy)]
enum Waits {
    Never,
    /// Unless this option is given.
    Unless(&'static str),
    /// Only with this option.
    With(&'static str),
}

/// A command that starts a pane, which runs one operand with `default-shell` and several as a
/// command, in the caller's directory, and keeps running once the call returns.
const fn pane(options: &'static [Opt]) -> Launch {
    Launch {
        options,
        unread: &["e"],
        format_with: &[],
        delegates: false,
        user_shell: true,
        argv: true,
        expands: &[],
        caller_directory: true,
        reruns: false,
        waits: Waits::Never,
    }
}

/// A command that restarts a pane where it was.
const fn respawn() -> Launch {
    Launch {
        caller_directory: false,
        reruns: true,
        ..pane(RESPAWN)
    }
}

/// A command that runs a job with `/bin/sh`, after expanding it as a format, and waits for it
/// unless `-b` puts it in the background.
const fn job(options: &'static [Opt]) -> Launch {
    Launch {
        options,
        unread: &[],
        format_with: &[],
        delegates: false,
        user_shell: false,
        argv: false,
        expands: &['#'],
        caller_directory: true,
        reruns: false,
        waits: Waits::Unless("b"),
    }
}

/// How a word names a command.
enum Named {
    /// By its name or its alias.
    Exactly(&'static Command),
    /// By a prefix of its name, which names no other command.
    Prefix(&'static Command),
    /// By a prefix of several names, which tmux refuses, though another version may not.
    Ambiguous,
    /// Not at all, which makes tmux refuse the whole call.
    Nothing,
}

/// Looks a word up as tmux does: as a name or an alias, then as a unique prefix of a name.
fn lookup(word: &str) -> Named {
    if let Some(command) = COMMANDS
        .iter()
        .find(|command| command.name == word || command.alias == Some(word))
    {
        return Named::Exactly(command);
    }
    let mut prefixed = COMMANDS
        .iter()
        .filter(|command| command.name.starts_with(word));
    match (prefixed.next(), prefixed.next()) {
        (Some(command), None) => Named::Prefix(command),
        (Some(_), Some(_)) => Named::Ambiguous,
        (None, _) => Named::Nothing,
    }
}

const fn flag(letter: char) -> Opt {
    short(letter, Takes::Nothing)
}

const fn value(letter: char) -> Opt {
    short(letter, Takes::Value)
}

/// `new-session`'s options: `AdDEPXc:e:F:f:n:s:t:x:y:`.
const NEW_SESSION: &[Opt] = &[
    flag('A'),
    flag('d'),
    flag('D'),
    flag('E'),
    flag('P'),
    flag('X'),
    value('c'),
    value('e'),
    value('F'),
    value('f'),
    value('n'),
    value('s'),
    value('t'),
    value('x'),
    value('y'),
];

// spellcheck:ignore-next-line
/// `new-window`'s options: `abdEkPSc:e:F:n:t:`.
const NEW_WINDOW: &[Opt] = &[
    flag('a'),
    flag('b'),
    flag('d'),
    flag('E'),
    flag('k'),
    flag('P'),
    flag('S'),
    value('c'),
    value('e'),
    value('F'),
    value('n'),
    value('t'),
];

/// `split-window`'s options: `bdEfhIkPvWZB:c:e:F:l:m:p:s:S:R:T:t:`.
const SPLIT_WINDOW: &[Opt] = &[
    flag('b'),
    flag('d'),
    flag('E'),
    flag('f'),
    flag('h'),
    flag('I'),
    flag('k'),
    flag('P'),
    flag('v'),
    flag('W'),
    flag('Z'),
    value('B'),
    value('c'),
    value('e'),
    value('F'),
    value('l'),
    value('m'),
    value('p'),
    value('s'),
    value('S'),
    value('R'),
    value('T'),
    value('t'),
];

/// `new-pane`'s options: `AbCDdEfhIkKLMOPvWZB:c:e:F:l:m:p:s:S:R:T:x:y:X:Y:t:`.
const NEW_PANE: &[Opt] = &[
    flag('A'),
    flag('b'),
    flag('C'),
    flag('D'),
    flag('d'),
    flag('E'),
    flag('f'),
    flag('h'),
    flag('I'),
    flag('k'),
    flag('K'),
    flag('L'),
    flag('M'),
    flag('O'),
    flag('P'),
    flag('v'),
    flag('W'),
    flag('Z'),
    value('B'),
    value('c'),
    value('e'),
    value('F'),
    value('l'),
    value('m'),
    value('p'),
    value('s'),
    value('S'),
    value('R'),
    value('T'),
    value('x'),
    value('y'),
    value('X'),
    value('Y'),
    value('t'),
];

/// `respawn-pane`'s and `respawn-window`'s options: `Ekc:e:t:`.
const RESPAWN: &[Opt] = &[flag('E'), flag('k'), value('c'), value('e'), value('t')];

/// `display-popup`'s options: `BCEkb:c:d:e:h:s:S:t:T:w:x:y:`.
const POPUP: &[Opt] = &[
    flag('B'),
    flag('C'),
    flag('E'),
    flag('k'),
    value('b'),
    value('c'),
    value('d'),
    value('e'),
    value('h'),
    value('s'),
    value('S'),
    value('t'),
    value('T'),
    value('w'),
    value('x'),
    value('y'),
];

/// `run-shell`'s options: `bCEc:d:t:`.
const RUN_SHELL: &[Opt] = &[
    flag('b'),
    flag('C'),
    flag('E'),
    value('c'),
    value('d'),
    value('t'),
];

/// `if-shell`'s options: `bFt:`.
const IF_SHELL: &[Opt] = &[flag('b'), flag('F'), value('t')];

/// `pipe-pane`'s options: `IOot:`.
const PIPE_PANE: &[Opt] = &[flag('I'), flag('O'), flag('o'), value('t')];

/// What a tmux call does.
pub(super) fn behavior(args: &[Arg]) -> Behavior {
    let parsed = parse(
        args,
        &Syntax {
            style: Style::Gnu,
            options: GLOBAL,
            stop_at_operand: true,
        },
    );
    let mut behavior = fallback(args);
    // Every word from the first command on is an operand of its own.
    let words = if parsed.uncertain() {
        Vec::new()
    } else {
        parsed.operands()
    };
    let sequence = split(&words);
    // The global options come before the first command, which a rule names as the subcommand;
    // the command's own options are left to the policy's `[options]` table.
    let first = parsed
        .items
        .iter()
        .position(|item| matches!(item, Item::Operand(_)));
    match first {
        Some(first) if !parsed.uncertain() => {
            let command = args.len() - (parsed.items.len() - first);
            behavior.subcommand = sequence.subject();
            let items = parsed.items.get(..first).unwrap_or_default().to_vec();
            behavior.leading = Leading {
                options: Parsed {
                    items,
                    ..Parsed::default()
                },
                words: command + 1,
            };
        }
        // An unknown word may hold the command.
        _ if parsed.uncertain() => {
            behavior.subcommand = Subcommand::Partial(Vec::new());
            behavior.options = Reading::Unknown;
        }
        // Options alone, such as `tmux -V`, read with no command.
        _ => {
            behavior.subcommand = Subcommand::Known(Vec::new());
            behavior.options = Reading::Known(vec![parsed.clone()]);
        }
    }
    // The shell commands the call runs: `-c`'s, which the client runs itself, and those of each
    // command in the sequence.
    let mut unread = false;
    let mut delegates = false;
    if !parsed.uncertain() {
        for word in parsed.values("c") {
            behavior
                .children
                .push(code(word, Shell::User, Spawn::INHERIT));
        }
        for command in &sequence.commands {
            match command.does() {
                Does::Nothing => {}
                Does::Delegates => delegates = true,
                Does::Launches(launch) => {
                    delegates |= launch.delegates;
                    match launched(&launch, &command.args) {
                        Some(children) => behavior.children.extend(children),
                        None => unread = true,
                    }
                }
            }
        }
    }
    // A call that may run a command it does not name, through a word the walk cannot read, a
    // sequence, a command that runs others, a launch the model does not read, a format,
    // control mode or a config file other than the user's, is opaque.
    let formats = words
        .iter()
        .any(|word| word.literal().is_none_or(runs_formats));
    let partial = matches!(behavior.subcommand, Subcommand::Partial(_));
    if partial || delegates || unread || formats || parsed.has("C") || parsed.has("f") {
        behavior.children.push(Child::Opaque(
            "tmux runs commands the call does not spell out",
        ));
    }
    behavior
}

/// Returns whether a word holds a format that may run a shell command: `#()`, or any `#{…}`
/// other than a plain variable such as `#{session_name}`, since a modifier may expand a value
/// as a format again.
fn runs_formats(text: &str) -> bool {
    text.contains("#(")
        || text.match_indices("#{").any(|(at, _)| {
            let rest = text.get(at + 2..).unwrap_or_default();
            rest.find('}')
                .and_then(|end| rest.get(..end))
                .is_none_or(|name| {
                    name.is_empty()
                        || !name
                            .chars()
                            .all(|character| character.is_ascii_alphanumeric() || character == '_')
                })
        })
}

/// A call's commands, from its first on, split as tmux splits them.
struct Sequence {
    /// The commands that hold a word, in order.
    commands: Vec<Invoked>,
    /// Whether a word whose text is unknown may end a command, where a later word may name
    /// another, or hold several words.
    unsure: bool,
}

/// One command of a call, as its words name it.
struct Invoked {
    /// What its first word names, or `None` when the word is not literal.
    named: Option<(String, Named)>,
    args: Vec<Arg>,
}

impl Invoked {
    /// Returns what the command does, which is nothing for one tmux refuses or the model
    /// cannot name, since that makes the call opaque or tmux refuse it.
    fn does(&self) -> Does {
        match &self.named {
            Some((_, Named::Exactly(command) | Named::Prefix(command))) => command.does,
            Some((_, Named::Ambiguous | Named::Nothing)) | None => Does::Nothing,
        }
    }

    /// Returns whether tmux may run the command, rather than refuse the call for its name.
    fn may_run(&self) -> bool {
        !matches!(self.named, Some((_, Named::Nothing)))
    }
}

/// Splits the words from the first command on into commands, as tmux does: at a `;` word or a
/// word that ends in `;`, which it drops, while a word that ends in `\;` keeps a `;` instead.
///
/// A word whose text is unknown stays a word, which makes the call opaque.
fn split(words: &[&Arg]) -> Sequence {
    let mut commands = vec![Vec::new()];
    let mut unsure = false;
    // Whether the word before is one of unknown text, which may be `;`.
    let mut after_unknown = false;
    for &word in words {
        let Some(text) = word.literal() else {
            unsure |= after_unknown || !word.is_one_word();
            after_unknown = true;
            if let Some(command) = commands.last_mut() {
                command.push(word.clone());
            }
            continue;
        };
        let (kept, ends) = match text.strip_suffix(';') {
            Some(text) => match text.strip_suffix('\\') {
                Some(escaped) => (Some(literal(&format!("{escaped};"))), false),
                None => ((!text.is_empty()).then(|| literal(text)), true),
            },
            None => (Some(word.clone()), false),
        };
        if after_unknown {
            let name = kept.as_ref().and_then(Arg::literal).unwrap_or_default();
            unsure |= !matches!(lookup(name), Named::Nothing);
            after_unknown = false;
        }
        if let Some(command) = commands.last_mut() {
            command.extend(kept);
        }
        if ends {
            commands.push(Vec::new());
        }
    }
    let commands = commands
        .into_iter()
        .filter_map(|mut words| {
            let name = words
                .first()?
                .literal()
                .map(|name| (name.to_owned(), lookup(name)));
            words.remove(0);
            Some(Invoked {
                named: name,
                args: words,
            })
        })
        .collect();
    Sequence { commands, unsure }
}

impl Sequence {
    /// Returns the command a rule matches, which is the first, as written or by its full name
    /// for a prefix, unless the call may run another or tmux may read it as another.
    fn subject(&self) -> Subcommand {
        let Some((first, rest)) = self.commands.split_first() else {
            return Subcommand::Known(Vec::new());
        };
        if self.unsure || rest.iter().any(Invoked::may_run) {
            return Subcommand::Partial(Vec::new());
        }
        match &first.named {
            Some((written, Named::Exactly(_) | Named::Nothing)) => {
                Subcommand::Known(vec![written.clone()])
            }
            Some((_, Named::Prefix(command))) => Subcommand::Known(vec![command.name.to_owned()]),
            Some((_, Named::Ambiguous)) | None => Subcommand::Partial(Vec::new()),
        }
    }
}

/// Returns what a command that starts a pane or a job runs, given its arguments, or `None` when
/// the model cannot read that.
fn launched(launch: &Launch, args: &[Arg]) -> Option<Vec<Child>> {
    let parsed = parse(
        args,
        &Syntax {
            style: Style::Gnu,
            options: launch.options,
            stop_at_operand: true,
        },
    );
    if parsed.uncertain() || launch.unread.iter().any(|name| parsed.has(name)) {
        return None;
    }
    if launch.format_with.iter().any(|name| parsed.has(name)) {
        return Some(Vec::new());
    }
    let cwd = if launch.caller_directory && parsed.values("c").is_empty() {
        ChildCwd::Inherit
    } else {
        ChildCwd::Dir(Arg::unknown())
    };
    let detached = match launch.waits {
        Waits::Never => true,
        Waits::Unless(name) => parsed.has(name),
        Waits::With(name) => !parsed.has(name),
    };
    // A pane or a job gets the server's environment, so the walk knows none of its variables,
    // `PATH` among them.
    let spawn = Spawn {
        cwd,
        own_path: true,
        detached,
        environment_unknown: true,
    };
    // tmux's `default-shell` is `$SHELL` unless its configuration says otherwise.
    let shell = if launch.user_shell {
        Shell::User
    } else {
        Shell::Named(Dialect::Sh)
    };
    let operands: Vec<Arg> = parsed.operands().into_iter().cloned().collect();
    match operands.as_slice() {
        [] if launch.reruns => None,
        // The configured default command, or the shell, starts with no input from the call.
        [] => Some(Vec::new()),
        [word, ..] if !launch.argv || operands.len() == 1 => {
            let expanded = word
                .literal()
                .is_some_and(|text| text.contains(launch.expands));
            (!expanded).then(|| vec![code(word, shell, spawn)])
        }
        words => Some(vec![Child::Command {
            argv: words.to_vec(),
            stdin: Stream::Unknown,
            spawn,
        }]),
    }
}

#[cfg(test)]
mod tests {
    use super::{behavior, split};
    use crate::execution::{Arg, Subcommand};
    use crate::models::Child;

    fn subcommand(words: &[&str]) -> Subcommand {
        let args: Vec<Arg> = words
            .iter()
            .map(|word| Arg::Literal((*word).to_owned()))
            .collect();
        behavior(&args).subcommand
    }

    /// Returns whether a call is opaque, given its words, where `None` is a word of unknown text.
    fn opaque(words: &[Option<&str>]) -> bool {
        let args: Vec<Arg> = words
            .iter()
            .map(|word| match word {
                Some(text) => Arg::Literal((*text).to_owned()),
                None => Arg::Unknown {
                    prefix: String::new(),
                    one_word: true,
                },
            })
            .collect();
        behavior(&args)
            .children
            .iter()
            .any(|child| matches!(child, Child::Opaque(_)))
    }

    /// Only a call that names one command, which runs no other, is not opaque.
    #[test]
    fn a_call_that_may_run_another_command_is_opaque() {
        assert!(!opaque(&[Some("kill-server")]));
        assert!(!opaque(&[Some("-L"), Some("agent-x"), Some("ls")]));
        assert!(!opaque(&[Some("-V")]));
        assert!(!opaque(&[Some("run-shell"), Some("tmux kill-server")]));
        assert!(opaque(&[
            Some("run-shell"),
            Some("-C"),
            Some("kill-server")
        ]));
        assert!(opaque(&[Some("send-keys"), Some("ls"), Some("Enter")]));
        assert!(opaque(&[Some("-L"), Some("agent-x"), None]));
        assert!(opaque(&[
            Some("display-message"),
            Some("ready;"),
            Some("run")
        ]));
        // A unique prefix names its command, and an ambiguous one may name any.
        assert!(!opaque(&[Some("kill-serv")]));
        assert!(opaque(&[Some("kill-")]));
    }

    fn known(name: &str) -> Subcommand {
        Subcommand::Known(vec![name.to_owned()])
    }

    /// A call's command is the one it runs, after the global options, by its full name for a
    /// prefix, and unknown wherever the call may run another: through a sequence or a prefix of
    /// several names.
    #[test]
    fn reads_the_command_a_call_runs() {
        let unknown = Subcommand::Partial(Vec::new());
        // One command, by its name or an alias
        assert_eq!(subcommand(&["kill-server"]), known("kill-server"));
        assert_eq!(
            subcommand(&["-L", "agent-x", "kill-server"]),
            known("kill-server")
        );
        assert_eq!(subcommand(&["ls"]), known("ls"));
        assert_eq!(subcommand(&["new", "-d"]), known("new"));
        assert_eq!(
            subcommand(&["send-keys", "-t", "x", "a;b", "Enter"]),
            known("send-keys")
        );
        assert_eq!(
            subcommand(&["display-message", "ready\\;", "kill-server"]),
            known("display-message")
        );
        // A word after a separator that is no command
        assert_eq!(
            subcommand(&["display-message", "ready;", "Enter"]),
            known("display-message")
        );
        // A prefix, which tmux expands
        assert_eq!(
            subcommand(&["-NLdefault", "--", "kill-ser"]),
            known("kill-server")
        );
        assert_eq!(subcommand(&["kill-"]), unknown);
        assert_eq!(subcommand(&["kill-server;"]), known("kill-server"));
        // A sequence
        assert_eq!(
            subcommand(&["display-message", "ready", ";", "kill-server"]),
            unknown
        );
        assert_eq!(
            subcommand(&["display-message", "ready;", "kill-ser"]),
            unknown
        );
        assert_eq!(subcommand(&["-x", "kill-server"]), unknown);
    }

    /// A word of unknown text may be `;`, so a command after it may run, or hold several words.
    #[test]
    fn an_unknown_word_may_separate() {
        let args = |middle: Arg, last: &str| {
            vec![
                Arg::Literal("send-keys".to_owned()),
                middle,
                Arg::Literal(last.to_owned()),
            ]
        };
        let unknown = Subcommand::Partial(Vec::new());
        let one = Arg::Unknown {
            prefix: String::new(),
            one_word: true,
        };
        assert_eq!(
            behavior(&args(one.clone(), "Enter")).subcommand,
            known("send-keys")
        );
        assert_eq!(
            behavior(&args(one.clone(), "kill-server")).subcommand,
            unknown
        );
        // A second word of unknown text may name a command after the first.
        let both = vec![Arg::Literal("send-keys".to_owned()), one.clone(), one];
        assert_eq!(behavior(&both).subcommand, unknown);
    }

    /// tmux ends a command at a `;` word or a word that ends in `;`, and keeps the `;` of a
    /// word that ends in `\;`.
    #[test]
    fn splits_a_sequence_as_tmux_does() {
        let split = |texts: &[&str]| -> Vec<Vec<String>> {
            let args: Vec<Arg> = texts
                .iter()
                .map(|text| Arg::Literal((*text).to_owned()))
                .collect();
            let args: Vec<&Arg> = args.iter().collect();
            split(&args)
                .commands
                .iter()
                .map(|command| {
                    let name = command.named.iter().map(|(name, _)| name.clone());
                    let args = command.args.iter().filter_map(Arg::literal);
                    name.chain(args.map(str::to_owned)).collect()
                })
                .collect()
        };
        assert_eq!(
            split(&["neww", "a", ";", "splitw", "b"]),
            [vec!["neww", "a"], vec!["splitw", "b"]]
        );
        assert_eq!(
            split(&["neww", "a;", "splitw"]),
            [vec!["neww", "a"], vec!["splitw"]]
        );
        assert_eq!(split(&["neww", r"a\;", r"\;"]), [vec!["neww", "a;", ";"]]);
        assert_eq!(split(&[";", "neww", ";"]), [vec!["neww"]]);
    }
}
