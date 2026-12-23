//! Models for shells and interpreters, which run code from an argument, a file or stdin.
//!
//! Shell code is walked in the shell's dialect.
//! An interpreter's code is never read: only a script named by a path is modeled, as an execute
//! effect, and every other way of giving an interpreter code is opaque.
//! Startup files are the user's own configuration, as for the shell the harness runs.

use super::{Behavior, Child, DYNAMIC_CODE, Invocation, Shell, Spawn, fallback};
use crate::execution::{Arg, EffectKind, Recursion, Stream};
use crate::request::Dialect;
use crate::truth::Truth;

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
        _ if is_python(name) => python(args, stdin),
        "node" | "nodejs" => interpreter(
            args,
            stdin,
            &["-e", "--eval", "-p", "--print"],
            &["-v", "--version", "-h", "--help"],
        ),
        "perl" | "ruby" => interpreter(
            args,
            stdin,
            &["-e", "-E"],
            &["-v", "--version", "-h", "--help"],
        ),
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

/// What a shell reads from its options: its mode, its startup files, and whether it runs the
/// code at all.
#[derive(Default)]
struct ShellOptions {
    command_mode: bool,
    read_stdin: bool,
    /// A login or interactive shell runs its startup files, which may hold anything.
    startup: bool,
    interactive: bool,
    noexec: bool,
    errexit: bool,
    startup_files: Vec<Arg>,
    /// Where the operands start.
    index: usize,
}

/// Reads a shell's options, or returns why the walk cannot follow them, with whether the shell
/// then runs code the command makes.
fn shell_options(args: &[Arg], dialect: &Dialect) -> Result<ShellOptions, (&'static str, Truth)> {
    let mut options = ShellOptions::default();
    while let Some(arg) = args.get(options.index) {
        let Arg::Literal(text) = arg else {
            if may_be_option(arg) {
                // After `-c` the word is the code, or more options before it.
                let dynamic = if options.command_mode {
                    Truth::Yes
                } else {
                    Truth::Unknown
                };
                return Err(("a shell option is not literal", dynamic));
            }
            break;
        };
        match text.as_str() {
            "-" | "--" => {
                options.index += 1;
                break;
            }
            "--rcfile" | "--init-file" => {
                options
                    .startup_files
                    .extend(args.get(options.index + 1).cloned());
                options.index += 2;
                continue;
            }
            "--login" => options.startup = true,
            "--noprofile" | "--norc" | "--verbose" | "--version" | "--help" | "--noediting" => {}
            // zsh reads a dash in a long option's name as an underscore.
            text if text.strip_prefix("--").is_some_and(|name| {
                *dialect == Dialect::Zsh && names_option(&name.replace('-', "_"), "noexec", dialect)
            }) =>
            {
                options.noexec = true;
            }
            text if text.starts_with("--") => {
                return Err(("a shell option is not modeled", Truth::Unknown));
            }
            text if text.starts_with(['-', '+']) && text.len() > 1 => {
                let enable = text.starts_with('-');
                for option in text.chars().skip(1) {
                    match option {
                        // With `+` these turn a mode off, which dash reads and bash may not.
                        'c' if enable => options.command_mode = true,
                        's' if enable => options.read_stdin = true,
                        'i' if enable => {
                            options.read_stdin = true;
                            options.startup = true;
                            options.interactive = true;
                        }
                        'n' if !matches!(dialect, Dialect::Unmodeled(_)) => options.noexec = enable,
                        'e' if !matches!(dialect, Dialect::Unmodeled(_)) => {
                            options.errexit = enable;
                        }
                        'l' if enable => options.startup = true,
                        'o' | 'O' => {
                            options.index += 1;
                            let plain = match args.get(options.index).and_then(Arg::literal) {
                                Some(name)
                                    if option == 'o' && names_option(name, "noexec", dialect) =>
                                {
                                    options.noexec = enable;
                                    true
                                }
                                Some(name)
                                    if option == 'o' && names_option(name, "errexit", dialect) =>
                                {
                                    options.errexit = enable;
                                    true
                                }
                                Some(name) if option == 'o' => is_plain_option(name),
                                Some(name) => is_plain_shopt_option(name),
                                None => false,
                            };
                            if !plain {
                                return Err((
                                    "a shell option changes how its code runs",
                                    Truth::Unknown,
                                ));
                            }
                        }
                        option if is_plain_letter(option, dialect, enable) => {}
                        _ => return Err(("a shell option is not modeled", Truth::Unknown)),
                    }
                }
            }
            _ => break,
        }
        options.index += 1;
    }
    Ok(options)
}

/// A shell: `-c` runs its first operand, a script operand runs a file, and otherwise the
/// shell runs what reaches its stdin. With `-n`, `-o noexec` or zsh's `--no_exec`, a shell that
/// is not interactive reads that code and runs none of it, and with `-e` or `-o errexit` it
/// runs it with errexit on.
///
/// Only options that trace, stop early, restrict or select the mode are followed, with `-o`
/// and `-O` values from [`is_plain_option`] and [`is_plain_shopt_option`]; any other option is
/// opaque.
fn shell(args: &[Arg], stdin: &Stream, dialect: &Dialect) -> Behavior {
    let options = match shell_options(args, dialect) {
        Ok(options) => options,
        Err((reason, dynamic)) => return opaque(reason, dynamic),
    };
    let ShellOptions {
        command_mode,
        read_stdin,
        startup,
        interactive,
        noexec,
        errexit,
        startup_files,
        index,
    } = options;
    let operands = args.get(index..).unwrap_or_default();
    // An interactive shell runs its startup files, and may ignore `-n`.
    let noexec = noexec && !interactive;
    let mut behavior =
        Behavior::nothing().on_each(EffectKind::Execute, &startup_files, Recursion::No);
    let code = if command_mode {
        match operands.first() {
            Some(Arg::Literal(code)) => Some(Stream::Literal(code.clone())),
            Some(_) => Some(Stream::Produced),
            None => None,
        }
    } else if read_stdin {
        Some(stdin.clone())
    } else {
        match operands.split_first() {
            // A process substitution's content is the script, and so is stdin read by name.
            Some((Arg::Pipe(content), _)) => Some(content.clone()),
            Some((Arg::Literal(path), _)) if super::is_stdin(path) => Some(stdin.clone()),
            Some((script, arguments)) => {
                let kind = if noexec {
                    EffectKind::Read
                } else {
                    EffectKind::Execute
                };
                behavior = behavior.on_each(kind, [script], Recursion::No);
                behavior.effects.extend(fallback(arguments).effects);
                None
            }
            None => Some(stdin.clone()),
        }
    };
    if noexec {
        behavior.facts.push((DYNAMIC_CODE, Truth::No));
        behavior.other_changes = Truth::No;
    } else if let Some(code) = code {
        behavior.facts.push((DYNAMIC_CODE, dynamic(&code)));
        behavior.children.push(code_child(code, dialect, errexit));
    }
    if startup {
        behavior.children.push(Child::Opaque(
            "a login or interactive shell runs its startup files",
        ));
    }
    behavior
}

/// Returns the child that runs a shell's code, in this shell's dialect.
fn code_child(code: Stream, dialect: &Dialect, errexit: bool) -> Child {
    match dialect {
        Dialect::Unmodeled(_) => Child::Opaque("code for a shell the engine does not model"),
        Dialect::Bash | Dialect::Zsh | Dialect::Sh => Child::Code {
            code,
            shell: Shell::Named(dialect.clone()),
            spawn: Spawn::INHERIT,
            errexit,
        },
    }
}

/// Returns whether an unknown word may be an option rather than the code or script.
fn may_be_option(arg: &Arg) -> bool {
    match arg {
        Arg::Unknown { prefix, .. } => prefix.is_empty() || prefix.starts_with(['-', '+']),
        Arg::Literal(_) | Arg::Below { .. } | Arg::Pipe(_) => false,
    }
}

/// Returns whether a `-o` name is the option `option`: as bash and sh spell it, or in zsh in
/// any case and with any underscores, as `NO_EXEC` is `noexec`.
pub(crate) fn names_option(name: &str, option: &str, dialect: &Dialect) -> bool {
    match dialect {
        Dialect::Zsh => name.to_lowercase().replace('_', "") == option,
        Dialect::Bash | Dialect::Sh => name == option,
        Dialect::Unmodeled(_) => false,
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
            // `-r` makes the shell restricted, which refuses every `cd`.
            "euxvnlphbmCETH".contains(letter) || (enable && letter == 'B')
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
///
/// `lastpipe` and `execfail` are not among them: they move a pipeline's last stage into the
/// shell and keep it running after a failed `exec`.
const PLAIN_SHOPT_OPTIONS: &str = "\
    checkwinsize cmdhist histappend histreedit histverify lithist checkhash checkjobs \
    huponexit hostcomplete progcomp progcomp_alias promptvars mailwarn \
    no_empty_cmd_completion interactive_comments shift_verbose gnu_errfmt inherit_errexit \
    nocasematch sourcepath";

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

/// Python's options that take no value and add no source of code, alone or bundled, as in
/// `-IB`, which may come before the script or `-c`.
const PYTHON_FLAGS: &str = "BEIOSqsu";

/// Python, which also runs a module with `-m`: a file on its module path, which the walk does
/// not search, so the file it executes is unknown.
fn python(args: &[Arg], stdin: &Stream) -> Behavior {
    let flags = args
        .iter()
        .take_while(|arg| {
            matches!(arg, Arg::Literal(word) if word.strip_prefix('-').is_some_and(|flags| {
                !flags.is_empty() && flags.chars().all(|flag| PYTHON_FLAGS.contains(flag))
            }))
        })
        .count();
    let args = args.get(flags..).unwrap_or_default();
    if let Some((Arg::Literal(flag), [_, arguments @ ..])) = args.split_first()
        && flag == "-m"
    {
        return Behavior {
            effects: fallback(arguments).effects,
            ..Behavior::nothing()
        }
        .on_each(EffectKind::Execute, [&Arg::unknown()], Recursion::No);
    }
    interpreter(args, stdin, &["-c"], &["-V", "--version", "-h", "--help"])
}

/// An interpreter for a language the engine does not read.
///
/// `interpreter script args…` executes the script, whose own effects are unknown, and a lone
/// flag from `info` only prints; any other command line gives the interpreter code another way,
/// an option from `code` or stdin among them, and is opaque. The words after the code are the
/// script's arguments, which are no code. An empty operand is node's stdin.
fn interpreter(args: &[Arg], stdin: &Stream, code: &[&str], info: &[&str]) -> Behavior {
    let reason = "an interpreter runs code from an option, a module or stdin";
    match args.split_first() {
        Some((Arg::Literal(flag), [])) if info.contains(&flag.as_str()) => Behavior::nothing(),
        Some((script @ Arg::Literal(text), arguments))
            if !text.is_empty() && !text.starts_with('-') && !super::is_stdin(text) =>
        {
            Behavior {
                effects: fallback(arguments).effects,
                ..Behavior::nothing()
            }
            .on_each(EffectKind::Execute, [script], Recursion::No)
        }
        Some((Arg::Literal(flag), rest)) if code.contains(&flag.as_str()) => {
            let code = match rest.first() {
                Some(Arg::Literal(code)) => Stream::Literal(code.clone()),
                _ => Stream::Produced,
            };
            opaque(reason, dynamic(&code))
        }
        // node takes a path such as `/dev/stdin` for a script file's name, and the words after
        // it for options.
        Some((Arg::Literal(dash), rest))
            if dash == "-" || (super::is_stdin(dash) && rest.is_empty()) =>
        {
            opaque(reason, dynamic(stdin))
        }
        None => opaque(reason, dynamic(stdin)),
        _ => opaque(reason, Truth::Unknown),
    }
}

/// Returns whether code is made while the command runs.
fn dynamic(code: &Stream) -> Truth {
    Truth::from_bool(*code == Stream::Produced)
}

fn opaque(reason: &'static str, dynamic: Truth) -> Behavior {
    Behavior {
        facts: vec![(DYNAMIC_CODE, dynamic)],
        children: vec![Child::Opaque(reason)],
        ..Behavior::nothing()
    }
}
