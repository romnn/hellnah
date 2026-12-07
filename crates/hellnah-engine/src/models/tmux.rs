//! tmux: whether a call asks to kill the default server.
//!
//! `kills_default_server` is yes when the call reaches the default server, through `-L default`
//! or neither `-L` nor `-S`, and some command of its sequence is `kill-server` or an unambiguous
//! prefix of it, and unknown for every other call. Commands are separated by a `;` word or a
//! word that ends in an unescaped `;`. Inside a tmux session, `TMUX` picks that session's
//! server, which may be an agent's own; the fact still reads such a call as reaching the
//! default server, so it is denied rather than let through.
//!
//! No call is known not to kill it: a configured alias, a config file, a command that runs
//! other commands or types into a pane, or the end of the last session can stop a server, and
//! a socket path or another label may lead to the default socket. So a call to an agent's own
//! server, such as `tmux -L agent-x kill-server`, is left to the harness.
//!
//! A call may make its socket directory, `tmux-<uid>` in `$TMUX_TMPDIR` or `/tmp`, before it
//! reaches a server: a path below `/tmp`, since the uid is unknown, or anywhere when
//! `TMUX_TMPDIR` may be set. Only a call that names its socket with `-S`, or asks for the
//! version or usage with `-V` or `-h`, surely makes none.

use super::options::{Item, Opt, Parsed, Reading, Style, Syntax, Takes, parse, short};
use super::{Behavior, Invocation, Leading, fallback};
use crate::execution::{Arg, EffectKind, Recursion, Subcommand};
use crate::truth::Truth;

/// The fact the model defines.
const KILLS_DEFAULT_SERVER: &str = "kills_default_server";

/// The facts the model defines.
pub(super) fn facts(_subcommand: &[String]) -> &'static [&'static str] {
    &[KILLS_DEFAULT_SERVER]
}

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

/// The shortest prefix of `kill-server` no other command shares, past `kill-session`.
const KILL_SERVER_PREFIX: &str = "kill-ser";

/// What a tmux call does, with whether it asks to kill the default server.
pub(super) fn behavior(invocation: &Invocation<'_>) -> Behavior {
    let args = invocation.args;
    let parsed = parse(
        args,
        &Syntax {
            style: Style::Gnu,
            options: GLOBAL,
            stop_at_operand: true,
        },
    );
    let default_server = !parsed.uncertain()
        && parsed.values("S").is_empty()
        && parsed
            .values("L")
            .last()
            .is_none_or(|label| label.literal() == Some("default"));
    let kills = if default_server && names_kill_server(&parsed.operands()) {
        Truth::Yes
    } else {
        Truth::Unknown
    };
    let mut behavior = fallback(args);
    behavior.facts = vec![(KILLS_DEFAULT_SERVER, kills)];
    let no_directory = Truth::any(["-S", "-V", "-h"].map(|spelling| parsed.gives(spelling)));
    if no_directory != Truth::Yes {
        let tmpdir = |name: &String| name == "TMUX_TMPDIR";
        let directory = if invocation.environment_changed
            || invocation.assigned.iter().any(tmpdir)
            || invocation.exported.iter().any(tmpdir)
        {
            Arg::unknown()
        } else {
            Arg::Below {
                root: "/tmp".to_owned(),
            }
        };
        // tmux checks with `lstat` that what it made is a directory, so a link there is not
        // followed.
        behavior = behavior.on_each_link(EffectKind::Write, [&directory], Recursion::No);
    }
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
            behavior.subcommand = Subcommand::Known(
                args.get(command)
                    .and_then(Arg::literal)
                    .map(str::to_owned)
                    .into_iter()
                    .collect(),
            );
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
    behavior
}

/// Returns whether some command of a sequence is `kill-server`, by name or unambiguous prefix.
///
/// A word whose text is unknown may end a command, so the word after it is not read as one.
fn names_kill_server(words: &[&Arg]) -> bool {
    let mut at_command = true;
    for word in words {
        let Some(text) = word.literal() else {
            at_command = false;
            continue;
        };
        let ends_command = text.ends_with(';') && !text.ends_with("\\;");
        let name = if ends_command {
            &text[..text.len() - 1]
        } else {
            text
        };
        if at_command && name.len() >= KILL_SERVER_PREFIX.len() && "kill-server".starts_with(name) {
            return true;
        }
        at_command = ends_command;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::behavior;
    use crate::execution::{Arg, EffectKind, Stream};
    use crate::models::{Behavior, Invocation};
    use crate::truth::Truth;

    /// What tmux does with these words, with `exported` in its environment.
    fn run(words: &[&str], exported: &[&str]) -> Behavior {
        let args: Vec<Arg> = words
            .iter()
            .map(|word| Arg::Literal((*word).to_owned()))
            .collect();
        behavior(&Invocation {
            name: "tmux",
            args: &args,
            stdin: &Stream::Unknown,
            exported: &exported.iter().map(|name| (*name).to_owned()).collect(),
            assigned: &[],
            environment_changed: false,
        })
    }

    fn kills(words: &[&str]) -> Truth {
        run(words, &[]).facts[0].1
    }

    /// A call makes its socket directory below `/tmp`, anywhere with `TMUX_TMPDIR`, unless
    /// `-S` names the socket or `-V` or `-h` ends tmux first.
    #[test]
    fn makes_its_socket_directory() {
        // The socket directory's write, the last effect when there is one.
        let directory = |words: &[&str], exported: &[&str]| {
            run(words, exported)
                .effects
                .pop()
                .filter(|effect| matches!(effect.path, Arg::Below { .. } | Arg::Unknown { .. }))
        };
        let made = directory(&["-L", "agent-x", "ls"], &[]).unwrap();
        assert_eq!(made.kind, EffectKind::Write);
        assert_eq!(
            made.path,
            Arg::Below {
                root: "/tmp".to_owned()
            }
        );
        assert!(!made.follow);
        assert!(directory(&["kill-server"], &[]).is_some());
        assert_eq!(
            directory(&["kill-server"], &["TMUX_TMPDIR"]).unwrap().path,
            Arg::unknown()
        );
        assert!(directory(&["-S", "/w/s", "ls"], &[]).is_none());
        assert!(directory(&["-V"], &[]).is_none());
        assert!(directory(&["-2", "-h"], &[]).is_none());
    }

    /// A named `kill-server` on the default server is a kill; nothing else is known either way.
    #[test]
    fn kills_the_default_server() {
        assert_eq!(kills(&["kill-server"]), Truth::Yes);
        assert_eq!(kills(&["-NLdefault", "--", "kill-ser"]), Truth::Yes);
        assert_eq!(
            kills(&["-L", "agent-x", "-L", "default", "kill-server"]),
            Truth::Yes
        );
        assert_eq!(
            kills(&["display-message", "ready", ";", "kill-server"]),
            Truth::Yes
        );
        assert_eq!(
            kills(&["display-message", "ready;", "kill-server"]),
            Truth::Yes
        );
        assert_eq!(
            kills(&["display-message", "ready\\;", "kill-server"]),
            Truth::Unknown
        );
        assert_eq!(kills(&["display-message", "kill-server"]), Truth::Unknown);
        assert_eq!(kills(&["kill-se"]), Truth::Unknown);
        assert_eq!(kills(&["-L", "agent-x", "kill-server"]), Truth::Unknown);
        assert_eq!(
            kills(&["-L", "default", "-L", "agent-x", "kill-server"]),
            Truth::Unknown
        );
        assert_eq!(
            kills(&["-S", "/tmp/s", "-L", "default", "kill-server"]),
            Truth::Unknown
        );
        assert_eq!(kills(&["-L", "./default", "kill-server"]), Truth::Unknown);
        assert_eq!(kills(&["source-file", "x.conf"]), Truth::Unknown);
        assert_eq!(kills(&["-x", "kill-server"]), Truth::Unknown);
    }
}
