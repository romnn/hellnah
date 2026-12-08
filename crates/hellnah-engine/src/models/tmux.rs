//! tmux: the command a call runs, after tmux's global options, such as `-L`.
//!
//! A call runs a sequence of commands, separated by a `;` word or a word that ends in an
//! unescaped `;`, and tmux expands a prefix of a command's name, as `kill-ser` names
//! `kill-server`.
//! So the call's command is known only when it is the one command the call may run, written as
//! its name or an alias, and otherwise a rule's command matches it as unknown.
//! Configuration can still change what any call does: an alias, a config file, a command that
//! runs other commands or types into a pane, or the end of the last session can stop a server.
//! The model does not read what a command runs, such as the shell command of `new-window` or
//! the keys `send-keys` types, so every call is unread.

use super::options::{Item, Opt, Parsed, Reading, Style, Syntax, Takes, parse, short};
use super::{Behavior, Child, Leading, unread};
use crate::execution::{Arg, Subcommand};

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

/// The commands that run other tmux commands, from a file, a shell's output, a key or a prompt,
/// with their built-in aliases.
const DELEGATES: &[&str] = &[
    "source-file",
    "source",
    "run-shell",
    "run",
    "if-shell",
    "if",
    "confirm-before",
    "confirm",
    "command-prompt",
    "display-menu",
    "menu",
    "display-popup",
    "popup",
];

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
    let mut behavior = unread(args);
    // The global options come before the first command, which a rule names as the subcommand;
    // the command's own options are left to the policy's `[options]` table.
    let first = parsed
        .items
        .iter()
        .position(|item| matches!(item, Item::Operand(_)));
    match first {
        Some(first) if !parsed.uncertain() => {
            // Every word from the first command on is an operand of its own.
            let command = args.len() - (parsed.items.len() - first);
            let words = parsed.operands();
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
            behavior.options = Reading::Known(vec![parsed]);
        }
    }
    // A call that may run a command it does not name, through a word the walk cannot read, a
    // sequence, or a command that runs others, is opaque.
    let named = match &behavior.subcommand {
        Subcommand::Known(name) => name
            .first()
            .is_none_or(|name| !DELEGATES.contains(&name.as_str())),
        Subcommand::Partial(_) => false,
    };
    if !named {
        behavior.children.push(Child::Opaque(
            "tmux runs commands the call does not spell out",
        ));
    }
    behavior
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
    use super::behavior;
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
        assert!(opaque(&[Some("run-shell"), Some("tmux kill-server")]));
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
}
