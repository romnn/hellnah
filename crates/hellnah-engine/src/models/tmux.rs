//! tmux: whether a call kills a server, and whether that server is other than the default one.
//!
//! tmux reads its global options, then a sequence of commands separated by a `;` word or a word
//! that ends in `;`. `kills_server` is yes when some command is `kill-server` or an unambiguous
//! prefix of it, and unknown otherwise: a server's configured alias, a config file, a command
//! that runs other commands or types into a pane, and the end of its last session can all stop
//! it, so no call is known to leave the server running.
//!
//! `private_server` is yes when `-L` names a label other than `default`, and no when the call
//! reaches the default server: `-L default`, or neither `-L` nor `-S` outside a tmux session.
//! A socket path given with `-S` may be a link to any server, a label holding a `/` may lead to
//! the default socket, and inside a session `TMUX` selects that session's server, so each of
//! those leaves it unknown.

use super::options::{Opt, Style, Syntax, Takes, parse, short};
use super::{Behavior, Invocation, fallback, leading_words};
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
    short('q', Takes::Nothing),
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
    if parsed.uncertain {
        return Behavior::unknown(leading_words(args), facts(&[]), args);
    }
    let kills = if names_kill_server(&parsed.operands()) {
        Truth::Yes
    } else {
        Truth::Unknown
    };
    let private = match (parsed.values("S").last(), parsed.values("L").last()) {
        (Some(_), _) => Truth::Unknown,
        (None, Some(label)) => match label.literal() {
            Some(label) if !label.contains('/') => Truth::from_bool(label != "default"),
            Some(_) | None => Truth::Unknown,
        },
        (None, None) if invocation.exported.contains("TMUX") => Truth::Unknown,
        (None, None) => Truth::No,
    };
    let mut behavior = fallback(args);
    behavior.facts = vec![("kills_server", kills), ("private_server", private)];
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
        let name = text.strip_suffix(';').unwrap_or(text);
        if at_command && name.len() >= KILL_SERVER_PREFIX.len() && "kill-server".starts_with(name) {
            return true;
        }
        at_command = text == ";" || (text.ends_with(';') && !text.ends_with("\\;"));
    }
    false
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::behavior;
    use crate::execution::{Arg, Stream};
    use crate::models::Invocation;
    use crate::truth::Truth;

    /// Returns `kills_server` and `private_server` for an argv, with `exported` set.
    fn facts(words: &[&str], exported: &[&str]) -> (Truth, Truth) {
        let args: Vec<Arg> = words
            .iter()
            .map(|word| Arg::Literal((*word).to_owned()))
            .collect();
        let exported: BTreeSet<String> = exported.iter().map(|name| (*name).to_owned()).collect();
        let behavior = behavior(&Invocation {
            name: "tmux",
            args: &args,
            stdin: &Stream::Unknown,
            exported: &exported,
            assigned: &[],
        });
        let fact = |name: &str| {
            behavior
                .facts
                .iter()
                .find(|(fact, _)| *fact == name)
                .map_or(Truth::No, |&(_, truth)| truth)
        };
        (fact("kills_server"), fact("private_server"))
    }

    /// Only a named `kill-server` is known to kill the server; any other call may.
    #[test]
    fn kill_server_in_a_sequence() {
        let kills = |words: &[&str]| facts(words, &[]).0;
        assert_eq!(kills(&["kill-server"]), Truth::Yes);
        assert_eq!(kills(&["kill-ser"]), Truth::Yes);
        assert_eq!(kills(&["-q", "kill-server"]), Truth::Yes);
        assert_eq!(kills(&["new", "-d", ";", "kill-server"]), Truth::Yes);
        assert_eq!(kills(&["new", "-d;", "kill-server"]), Truth::Yes);
        assert_eq!(kills(&["kill-se"]), Truth::Unknown);
        assert_eq!(kills(&["new", "-d", "kill-server"]), Truth::Unknown);
        assert_eq!(kills(&["kill-session", "-t", "x"]), Truth::Unknown);
        assert_eq!(kills(&["source-file", "x.conf"]), Truth::Unknown);
    }

    /// Only a plain label other than `default` is known to name another server.
    #[test]
    fn private_servers() {
        let private = |words: &[&str], exported: &[&str]| facts(words, exported).1;
        assert_eq!(private(&["kill-server"], &[]), Truth::No);
        assert_eq!(private(&["-L", "default", "kill-server"], &[]), Truth::No);
        assert_eq!(
            private(&["-L", "agent-fix", "kill-server"], &[]),
            Truth::Yes
        );
        assert_eq!(private(&["-Lagent-fix", "kill-server"], &[]), Truth::Yes);
        assert_eq!(
            private(&["-L", "agent-fix", "-L", "default", "ls"], &[]),
            Truth::No
        );
        assert_eq!(
            private(&["-L", "./default", "kill-server"], &[]),
            Truth::Unknown
        );
        assert_eq!(
            private(&["-S", "/tmp/agent.sock", "kill-server"], &[]),
            Truth::Unknown
        );
        assert_eq!(private(&["kill-server"], &["TMUX"]), Truth::Unknown);
        assert_eq!(private(&["-L", "agent-fix", "ls"], &["TMUX"]), Truth::Yes);
        assert_eq!(
            facts(&["-x", "kill-server"], &[]),
            (Truth::Unknown, Truth::Unknown)
        );
    }
}
