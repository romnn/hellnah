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

use super::options::{Opt, Style, Syntax, Takes, parse, short};
use super::{Behavior, fallback, leading_words};
use crate::execution::Arg;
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
pub(super) fn behavior(args: &[Arg]) -> Behavior {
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
    let default_server = parsed.values("S").is_empty()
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
    use crate::execution::Arg;
    use crate::truth::Truth;

    fn kills(words: &[&str]) -> Truth {
        let args: Vec<Arg> = words
            .iter()
            .map(|word| Arg::Literal((*word).to_owned()))
            .collect();
        behavior(&args).facts[0].1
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
