//! Models for shells and interpreters, which run code from an argument, a file or stdin.
//!
//! Shell code is walked in the shell's dialect.
//! An interpreter's code is never read: only a script named by a path is modeled, as an execute
//! effect, and every other way of giving an interpreter code is opaque.
//! Startup files are the user's own configuration, as for the shell the harness runs.

use super::{Behavior, Child, ChildCwd, Invocation, fallback};
use crate::execution::{Arg, EffectKind, Recursion, Stream};
use crate::request::Dialect;

/// Returns the behavior of a shell or interpreter, or `None` when the name is not one.
pub(super) fn behavior(invocation: &Invocation<'_>) -> Option<Behavior> {
    let args = invocation.args;
    let stdin = invocation.stdin;
    let name = invocation.name;
    let behavior = match name {
        "bash" => shell(args, stdin, &Dialect::Bash),
        "sh" | "dash" => shell(args, stdin, &Dialect::Sh),
        "zsh" => shell(args, stdin, &Dialect::Zsh),
        "ksh" | "mksh" | "yash" | "fish" | "csh" | "tcsh" | "nu" | "pwsh" | "powershell" => {
            shell(args, stdin, &Dialect::Unmodeled(name.to_owned()))
        }
        _ if is_python(name) => interpreter(args, &["-V", "--version", "-h", "--help"]),
        "node" | "nodejs" | "perl" | "ruby" => {
            interpreter(args, &["-v", "--version", "-h", "--help"])
        }
        _ => return None,
    };
    Some(behavior)
}

/// Returns whether a name is a Python interpreter, such as `python3.12`.
fn is_python(name: &str) -> bool {
    name.strip_prefix("python").is_some_and(|version| {
        version
            .chars()
            .all(|character| character.is_ascii_digit() || character == '.')
    })
}

/// A shell: `-c` runs its first operand, a script operand runs a file, and otherwise the
/// shell runs what reaches its stdin.
///
/// Only options that trace, stop early, restrict or select the mode are followed, with `-o`
/// and `-O` values from [`is_plain_option`] and [`is_plain_shopt_option`]; any other option is
/// opaque.
fn shell(args: &[Arg], stdin: &Stream, dialect: &Dialect) -> Behavior {
    let mut command_mode = false;
    let mut read_stdin = false;
    let mut startup_files = Vec::new();
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        let Arg::Literal(text) = arg else {
            if may_be_option(arg) {
                return opaque("a shell option is not literal");
            }
            break;
        };
        match text.as_str() {
            "-" | "--" => {
                index += 1;
                break;
            }
            "--rcfile" | "--init-file" => {
                startup_files.extend(args.get(index + 1).cloned());
                index += 2;
                continue;
            }
            "--login" | "--noprofile" | "--norc" | "--verbose" | "--version" | "--help"
            | "--noediting" => {}
            text if text.starts_with("--") => return opaque("a shell option is not modeled"),
            text if text.starts_with(['-', '+']) && text.len() > 1 => {
                let enable = text.starts_with('-');
                for option in text.chars().skip(1) {
                    match option {
                        'c' => command_mode = true,
                        's' | 'i' => read_stdin = true,
                        'o' | 'O' => {
                            index += 1;
                            let plain = match args.get(index).and_then(Arg::literal) {
                                Some(name) if option == 'o' => is_plain_option(name),
                                Some(name) => is_plain_shopt_option(name),
                                None => false,
                            };
                            if !plain {
                                return opaque("a shell option changes how its code runs");
                            }
                        }
                        option if is_plain_letter(option, dialect, enable) => {}
                        _ => return opaque("a shell option is not modeled"),
                    }
                }
            }
            _ => break,
        }
        index += 1;
    }
    let operands = args.get(index..).unwrap_or_default();
    let mut behavior =
        Behavior::nothing().on_each(EffectKind::Execute, &startup_files, Recursion::No);
    let code = if command_mode {
        match operands.first() {
            Some(Arg::Literal(code)) => Some(Stream::Literal(code.clone())),
            Some(_) => Some(Stream::Unknown),
            None => None,
        }
    } else if read_stdin {
        Some(stdin.clone())
    } else {
        match operands.split_first() {
            // A process substitution's content is the script.
            Some((Arg::Pipe(content), _)) => Some(content.clone()),
            Some((script, arguments)) => {
                behavior = behavior.on_each(EffectKind::Execute, [script], Recursion::No);
                behavior.effects.extend(fallback(arguments).effects);
                None
            }
            None => Some(stdin.clone()),
        }
    };
    if let Some(code) = code {
        let child = match dialect {
            Dialect::Unmodeled(_) => Child::Opaque("code for a shell the engine does not model"),
            Dialect::Bash | Dialect::Zsh | Dialect::Sh => Child::Code {
                code,
                dialect: dialect.clone(),
                cwd: ChildCwd::Inherit,
            },
        };
        behavior.children.push(child);
    }
    behavior
}

/// Returns whether an unknown word may be an option rather than the code or script.
fn may_be_option(arg: &Arg) -> bool {
    match arg {
        Arg::Unknown { prefix } => prefix.is_empty() || prefix.starts_with(['-', '+']),
        Arg::Literal(_) | Arg::Below { .. } | Arg::Pipe(_) => false,
    }
}

/// Returns whether a single-letter shell option, for the shell or for `set`, only traces, stops
/// early or restricts.
///
/// zsh gives most letters other meanings, such as `-T` for `CDABLE_VARS`, and `+B` turns
/// brace expansion off.
pub(crate) fn is_plain_letter(letter: char, dialect: &Dialect, enable: bool) -> bool {
    match dialect {
        Dialect::Zsh => "euxvnlf".contains(letter),
        Dialect::Bash | Dialect::Sh | Dialect::Unmodeled(_) => {
            "euxvnlrphbmCETH".contains(letter) || (enable && letter == 'B')
        }
    }
}

/// `set -o` options the walk can ignore, because they only trace, stop early, guard, or act
/// on interactive use, and the walk already follows every path.
const PLAIN_OPTIONS: &str = "\
    errexit nounset xtrace verbose pipefail noclobber noexec errtrace functrace hashall \
    monitor notify ignoreeof histexpand history interactive-comments emacs vi privileged \
    onecmd";

/// `shopt` options the walk can ignore, for the same reasons.
const PLAIN_SHOPT_OPTIONS: &str = "\
    checkwinsize cmdhist histappend histreedit histverify lithist checkhash checkjobs \
    huponexit hostcomplete progcomp progcomp_alias promptvars mailwarn \
    no_empty_cmd_completion interactive_comments shift_verbose gnu_errfmt inherit_errexit \
    lastpipe nocasematch execfail sourcepath";

/// Returns whether a `set -o` option leaves how later code parses, expands, changes
/// directory and reaches the environment as the walk reads it.
pub(crate) fn is_plain_option(name: &str) -> bool {
    PLAIN_OPTIONS.split_whitespace().any(|plain| plain == name)
}

/// Returns whether a `shopt` option leaves later code as the walk reads it.
pub(crate) fn is_plain_shopt_option(name: &str) -> bool {
    PLAIN_SHOPT_OPTIONS
        .split_whitespace()
        .any(|plain| plain == name)
}

/// An interpreter for a language the engine does not read.
///
/// `interpreter script args…` executes the script, whose own effects are unknown, and a lone
/// flag from `info` only prints; any other command line gives the interpreter code another way,
/// from an option, a module or stdin, and is opaque.
fn interpreter(args: &[Arg], info: &[&str]) -> Behavior {
    match args.split_first() {
        Some((Arg::Literal(flag), [])) if info.contains(&flag.as_str()) => Behavior::nothing(),
        Some((script @ Arg::Literal(text), arguments)) if !text.starts_with('-') => Behavior {
            effects: fallback(arguments).effects,
            ..Behavior::nothing()
        }
        .on_each(EffectKind::Execute, [script], Recursion::No),
        _ => opaque("an interpreter runs code from an option, a module or stdin"),
    }
}

fn opaque(reason: &'static str) -> Behavior {
    Behavior {
        children: vec![Child::Opaque(reason)],
        ..Behavior::nothing()
    }
}
