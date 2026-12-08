//! tmux: the command a call runs, after tmux's global options, such as `-L`.
//!
//! A call runs a sequence of commands, separated by a `;` word or a word that ends in an
//! unescaped `;`, and tmux expands a prefix of a command's name, as `kill-ser` names
//! `kill-server`.
//! So the call's command is known only when it is the one command the call may run, written as
//! its name or an alias, and otherwise a rule's command matches it as unknown.
//! Configuration can still change what any call does: an alias, a config file, a command that
//! runs other commands or types into a pane, or the end of the last session can stop a server.
//!
//! The commands that start a pane or a job run their shell command as `sh -c` does, in every
//! command of a sequence, and `tmux -c` runs its own.
//! Their command keeps running beside whatever the command line runs next.
//! Any other way a call may run a shell command makes it opaque: a format, whose `#()` runs
//! one, a word whose text is unknown, which may be such a format, or control mode, which reads
//! commands from stdin.

use super::options::{Item, Opt, Parsed, Reading, Style, Syntax, Takes, parse, short};
use super::{Behavior, Child, ChildCwd, Leading, fallback, literal, sh_code};
use crate::execution::{Arg, Stream, Subcommand};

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

/// tmux's commands and their aliases, from tmux 3.6, each of which names its command exactly.
const COMMANDS: &str = "\
    attach-session attach bind-key bind break-pane breakp capture-pane capturep choose-buffer \
    choose-client choose-tree clear-history clearhist clear-prompt-history clearphist \
    clock-mode command-prompt confirm-before confirm copy-mode customize-mode delete-buffer \
    deleteb detach-client detach display-menu menu display-message display display-popup \
    popup display-panes displayp find-window findw has-session has if-shell if join-pane \
    joinp kill-pane killp kill-server kill-session kill-window killw last-pane lastp \
    last-window last link-window linkw list-buffers lsb list-clients lsc list-commands lscm \
    list-keys lsk list-panes lsp list-sessions ls list-windows lsw load-buffer loadb \
    lock-client lockc lock-server lock lock-session locks move-pane movep move-window movew \
    new-pane newp new-session new new-window neww next-layout nextl next-window next \
    paste-buffer pasteb pipe-pane pipep previous-layout prevl previous-window prev \
    refresh-client refresh rename-session rename rename-window renamew resize-pane resizep \
    resize-window resizew respawn-pane respawnp respawn-window respawnw rotate-window rotatew \
    run-shell run save-buffer saveb select-layout selectl select-pane selectp select-window \
    selectw send-keys send send-prefix server-access set-buffer setb set-environment setenv \
    set-hook set-option set set-window-option setw show-buffer showb show-environment showenv \
    show-hooks show-messages showmsgs show-options show show-prompt-history showphist \
    show-window-options showw source-file source split-window splitw start-server start \
    suspend-client suspendc swap-pane swapp swap-window swapw switch-client switchc \
    switch-mode unbind-key unbind unlink-window unlinkw wait-for wait";

/// The commands that run other tmux commands, from a file, a key, a prompt, a hook or a
/// binding, or that type into a pane, with their built-in aliases.
const DELEGATES: &[&str] = &[
    "source-file",
    "source",
    "if-shell",
    "if",
    "confirm-before",
    "confirm",
    "command-prompt",
    "display-menu",
    "menu",
    "send-keys",
    "send",
    "paste-buffer",
    "pasteb",
    "set-hook",
    "bind-key",
    "bind",
];

/// How a command that starts a pane or a job reads its shell command.
struct Launcher {
    options: &'static [Opt],
    /// The options the model does not read: an environment for the command, or a mode that runs
    /// tmux commands or types the command's output into a pane.
    unread: &'static [&'static str],
    /// Whether several operands are a command and its arguments, which tmux runs without a
    /// shell.
    argv: bool,
    /// Whether tmux expands the shell command as a format first.
    formats: bool,
    /// Whether the command starts in the caller's directory unless `-c` names another, which
    /// tmux leaves for the home directory when it is missing.
    caller_directory: bool,
    /// Whether it runs the pane's previous command when given none.
    reruns: bool,
}

/// Returns how a command, by its name or alias, starts a pane or a job, or `None` for a command
/// that runs no shell command.
///
/// The options are those of tmux 3.9, a superset of older versions', which refuse an option they
/// lack before any command of the call runs.
fn launcher(name: &str) -> Option<Launcher> {
    let pane = |options| Launcher {
        options,
        unread: &["e"],
        argv: true,
        formats: false,
        caller_directory: true,
        reruns: false,
    };
    let job = |options, unread| Launcher {
        options,
        unread,
        argv: false,
        formats: true,
        caller_directory: true,
        reruns: false,
    };
    let launcher = match name {
        "new-session" | "new" => pane(NEW_SESSION),
        "new-window" | "neww" => pane(NEW_WINDOW),
        "split-window" | "splitw" => pane(SPLIT_WINDOW),
        "new-pane" | "newp" => pane(NEW_PANE),
        "respawn-pane" | "respawnp" | "respawn-window" | "respawnw" => Launcher {
            caller_directory: false,
            reruns: true,
            ..pane(RESPAWN)
        },
        // Whether tmux expands a popup's shell command as a format is unconfirmed, so the model
        // takes it as one.
        "display-popup" | "popup" => Launcher {
            formats: true,
            caller_directory: false,
            ..pane(POPUP)
        },
        "run-shell" | "run" => job(RUN_SHELL, &["C"]),
        "if-shell" | "if" => job(IF_SHELL, &[]),
        "pipe-pane" | "pipep" => Launcher {
            caller_directory: false,
            ..job(PIPE_PANE, &["I"])
        },
        _ => return None,
    };
    Some(launcher)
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
    // The global options come before the first command, which a rule names as the subcommand;
    // the command's own options are left to the policy's `[options]` table.
    let first = parsed
        .items
        .iter()
        .position(|item| matches!(item, Item::Operand(_)));
    match first {
        Some(first) if !parsed.uncertain() => {
            let command = args.len() - (parsed.items.len() - first);
            behavior.subcommand = subcommand(&words);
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
    if !parsed.uncertain() {
        for code in parsed.values("c") {
            behavior.children.push(sh_code(code, ChildCwd::Inherit));
        }
        for command in sequence(&words) {
            match launched(&command) {
                Some(children) => behavior.children.extend(children),
                None => unread = true,
            }
        }
    }
    behavior.detached = !behavior.children.is_empty();
    // A call that may run a command it does not name, through a word the walk cannot read, a
    // sequence, a command that runs others, a launch the model does not read, a format or
    // control mode, is opaque.
    let named = match &behavior.subcommand {
        Subcommand::Known(name) => name
            .first()
            .is_none_or(|name| !DELEGATES.contains(&name.as_str())),
        Subcommand::Partial(_) => false,
    };
    let formats = words
        .iter()
        .any(|word| word.literal().is_none_or(|text| text.contains("#(")));
    if !named || unread || formats || parsed.has("C") {
        behavior.children.push(Child::Opaque(
            "tmux runs commands the call does not spell out",
        ));
    }
    behavior
}

/// Splits the words from the first command on into commands, as tmux does: at a `;` word or a
/// word that ends in `;`, which it drops, while a word that ends in `\;` keeps a `;` instead.
///
/// A word whose text is unknown stays a word, which makes the call opaque.
fn sequence(words: &[&Arg]) -> Vec<Vec<Arg>> {
    let mut commands = vec![Vec::new()];
    for &word in words {
        let (word, ends) = match word.literal().and_then(|text| text.strip_suffix(';')) {
            Some(text) => match text.strip_suffix('\\') {
                Some(escaped) => (Some(literal(&format!("{escaped};"))), false),
                None => ((!text.is_empty()).then(|| literal(text)), true),
            },
            None => (Some(word.clone()), false),
        };
        if let Some(command) = commands.last_mut() {
            command.extend(word);
        }
        if ends {
            commands.push(Vec::new());
        }
    }
    commands
}

/// Returns what one command runs as shell code or as a command, or `None` when the model cannot
/// read that.
fn launched(command: &[Arg]) -> Option<Vec<Child>> {
    let Some((name, args)) = command.split_first() else {
        return Some(Vec::new());
    };
    let Some(launcher) = name.literal().and_then(launcher) else {
        return Some(Vec::new());
    };
    let parsed = parse(
        args,
        &Syntax {
            style: Style::Gnu,
            options: launcher.options,
            stop_at_operand: true,
        },
    );
    if parsed.uncertain() || launcher.unread.iter().any(|name| parsed.has(name)) {
        return None;
    }
    let cwd = if launcher.caller_directory && parsed.values("c").is_empty() {
        ChildCwd::Inherit
    } else {
        ChildCwd::Dir(Arg::unknown())
    };
    let operands: Vec<Arg> = parsed.operands().into_iter().cloned().collect();
    let child = match operands.as_slice() {
        [] if launcher.reruns => return None,
        // The configured default command, or the shell, starts with no input from the call.
        [] => return Some(Vec::new()),
        [code, ..] if !launcher.argv || operands.len() == 1 => {
            let formatted = code.literal().is_some_and(|text| text.contains('#'));
            if launcher.formats && formatted {
                return None;
            }
            sh_code(code, cwd)
        }
        words => Child::Command {
            argv: words.to_vec(),
            cwd,
            stdin: Stream::Unknown,
            own_path: false,
        },
    };
    Some(vec![child])
}

/// Returns the command a call runs from its first command on, as a rule matches it: its name,
/// unless the call may run another command.
fn subcommand(words: &[&Arg]) -> Subcommand {
    let Some(name) = words.first().and_then(|word| word.literal()) else {
        return Subcommand::Partial(Vec::new());
    };
    let exact = COMMANDS.split_whitespace().any(|known| known == name);
    if (!exact && may_name_command(name)) || name.ends_with(';') || runs_more(words) {
        Subcommand::Partial(Vec::new())
    } else {
        Subcommand::Known(vec![name.to_owned()])
    }
}

/// Returns whether tmux may read a word as a command: a command's name or alias, or a prefix of
/// a name, which tmux expands.
fn may_name_command(name: &str) -> bool {
    !name.is_empty()
        && COMMANDS
            .split_whitespace()
            .any(|known| known.starts_with(name))
}

/// Returns whether a sequence of command words may run a command after its first, where a word
/// whose text is unknown may be `;` or hold several words.
///
/// A word after a separator that names no command makes tmux refuse the whole sequence.
fn runs_more(words: &[&Arg]) -> bool {
    let mut separated = false;
    for word in words {
        let Some(text) = word.literal() else {
            if separated || !word.is_one_word() {
                return true;
            }
            separated = true;
            continue;
        };
        if separated && may_name_command(text.strip_suffix(';').unwrap_or(text)) {
            return true;
        }
        separated = text.ends_with(';') && !text.ends_with("\\;");
    }
    false
}

#[cfg(test)]
mod tests {
    use super::{behavior, sequence};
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
        assert!(opaque(&[Some("kill-serv")]));
    }

    fn known(name: &str) -> Subcommand {
        Subcommand::Known(vec![name.to_owned()])
    }

    /// A call's command is the one it runs, after the global options, and unknown wherever the
    /// call may run another: through a prefix tmux expands, or a sequence.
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
        assert_eq!(subcommand(&["-NLdefault", "--", "kill-ser"]), unknown);
        assert_eq!(subcommand(&["kill-server;"]), unknown);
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
        assert_eq!(behavior(&args(one, "kill-server")).subcommand, unknown);
    }

    /// tmux ends a command at a `;` word or a word that ends in `;`, and keeps the `;` of a
    /// word that ends in `\;`.
    #[test]
    fn splits_a_sequence_as_tmux_does() {
        let words = |texts: &[&str]| -> Vec<Arg> {
            texts
                .iter()
                .map(|text| Arg::Literal((*text).to_owned()))
                .collect()
        };
        let split = |texts: &[&str]| {
            let args = words(texts);
            let args: Vec<&Arg> = args.iter().collect();
            sequence(&args)
        };
        assert_eq!(
            split(&["neww", "a", ";", "splitw", "b"]),
            vec![words(&["neww", "a"]), words(&["splitw", "b"])]
        );
        assert_eq!(
            split(&["neww", "a;", "splitw"]),
            vec![words(&["neww", "a"]), words(&["splitw"])]
        );
        assert_eq!(
            split(&["neww", r"a\;", r"\;"]),
            vec![words(&["neww", "a;", ";"])]
        );
    }
}
