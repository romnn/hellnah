//! tmux: which server a call talks to, and whether it kills that server.
//!
//! tmux reads its global options, then a sequence of commands, each its name or an unambiguous
//! prefix of it with its own arguments, separated by a `;` word or a word that ends in `;`. The
//! model reads only what a policy needs to keep agents off the user's own server; what each
//! command does is left to the fallback, which gives every word an effect of unknown kind.
//! `kills_server` is whether some command kills the server, and `private_server` whether that
//! server is one other than the default: `-S` names a socket not called `default`, or, without
//! `-S`, `-L` names a server other than `default`. Inside a tmux session, a call without either
//! talks to that session's server, which the model reads as the default one.

use super::options::{Opt, Style, Syntax, Takes, parse, short};
use super::{Behavior, fallback};
use crate::execution::Arg;
use crate::truth::Truth;

/// The facts the model defines.
pub(super) fn facts(_subcommand: &[String]) -> &'static [&'static str] {
    &["kills_server", "private_server"]
}

/// tmux's global options, before its first command.
const GLOBAL: &[Opt] = &[
    short('2', Takes::Nothing),
    short('C', Takes::Nothing),
    short('D', Takes::Nothing),
    short('h', Takes::Nothing),
    short('l', Takes::Nothing),
    short('N', Takes::Nothing),
    short('u', Takes::Nothing),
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

/// What a tmux call does, with the facts read from its options and command sequence.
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
    behavior.facts = if parsed.uncertain {
        vec![
            ("kills_server", Truth::Unknown),
            ("private_server", Truth::Unknown),
        ]
    } else {
        let server = match (parsed.values("S").last(), parsed.values("L").last()) {
            (Some(socket), _) => {
                names_other_than_default(socket, |path| path.rsplit('/').next().unwrap_or(path))
            }
            (None, Some(name)) => names_other_than_default(name, |name| name),
            (None, None) => Truth::No,
        };
        vec![
            ("kills_server", kills_server(&parsed.operands())),
            ("private_server", server),
        ]
    };
    behavior
}

/// Returns whether a socket or server name, as `name` reduces it, is other than `default`.
fn names_other_than_default(arg: &Arg, name: impl Fn(&str) -> &str) -> Truth {
    match arg.literal() {
        Some(text) => Truth::from_bool(name(text) != "default"),
        None => Truth::Unknown,
    }
}

/// Returns whether a command sequence holds `kill-server`.
///
/// A word whose text is unknown may hold a `;` and start another command, so after one a later
/// command only may kill the server.
fn kills_server(words: &[&Arg]) -> Truth {
    let mut result = Truth::No;
    let mut at_command = true;
    for word in words {
        let Some(text) = word.literal() else {
            result = result.or(Truth::Unknown);
            at_command = false;
            continue;
        };
        let ends_command = text == ";" || (text.ends_with(';') && !text.ends_with("\\;"));
        if at_command {
            let name = text.strip_suffix(';').unwrap_or(text);
            let kills = name.len() >= KILL_SERVER_PREFIX.len() && "kill-server".starts_with(name);
            result = result.or(Truth::from_bool(kills));
        }
        at_command = ends_command;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::behavior;
    use crate::execution::Arg;
    use crate::truth::Truth;

    fn facts(words: &[&str]) -> (Truth, Truth) {
        let args: Vec<Arg> = words
            .iter()
            .map(|word| Arg::Literal((*word).to_owned()))
            .collect();
        let behavior = behavior(&args);
        let fact = |name: &str| {
            behavior
                .facts
                .iter()
                .find(|(fact, _)| *fact == name)
                .map(|&(_, truth)| truth)
        };
        (
            fact("kills_server").unwrap_or(Truth::Unknown),
            fact("private_server").unwrap_or(Truth::Unknown),
        )
    }

    /// A command kills the server by name or unambiguous prefix, anywhere in a sequence.
    #[test]
    fn kill_server_in_a_sequence() {
        assert_eq!(facts(&["kill-server"]).0, Truth::Yes);
        assert_eq!(facts(&["kill-ser"]).0, Truth::Yes);
        assert_eq!(facts(&["kill-se"]).0, Truth::No);
        assert_eq!(facts(&["kill-session", "-t", "x"]).0, Truth::No);
        assert_eq!(facts(&["new", "-d", ";", "kill-server"]).0, Truth::Yes);
        assert_eq!(facts(&["new", "-d;", "kill-server"]).0, Truth::Yes);
        assert_eq!(facts(&["new", "-d", "kill-server"]).0, Truth::No);
        assert_eq!(facts(&["ls"]).0, Truth::No);
        assert_eq!(facts(&[]).0, Truth::No);
    }

    /// `-S` names the server by its socket, ahead of `-L`, and `default` is the user's own.
    #[test]
    fn private_servers() {
        assert_eq!(facts(&["kill-server"]).1, Truth::No);
        assert_eq!(
            facts(&["-L", "agent-fix", "kill-server"]),
            (Truth::Yes, Truth::Yes)
        );
        assert_eq!(facts(&["-L", "default", "kill-server"]).1, Truth::No);
        assert_eq!(
            facts(&["-S", "/tmp/tmux-1000/default", "kill-server"]).1,
            Truth::No
        );
        assert_eq!(
            facts(&["-S", "/tmp/agent.sock", "-L", "default", "ls"]).1,
            Truth::Yes
        );
        assert_eq!(facts(&["-Lagent-fix", "kill-server"]).1, Truth::Yes);
        assert_eq!(
            facts(&["-x", "kill-server"]),
            (Truth::Unknown, Truth::Unknown)
        );
    }
}
