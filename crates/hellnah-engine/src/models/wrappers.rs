//! Wrappers: programs that run another command, sometimes changing how it runs.
//!
//! A wrapper that only changes priority, time limits or buffering is transparent, so the
//! wrapped command alone decides.
//! A wrapper that changes the command's environment or user, or starts further programs the
//! model cannot see, adds an opaque child, while its command still gets its own rules.

use super::options::{Item, Opt, Parsed, Style, Syntax, Takes, both, long, parse, short};
use super::{Behavior, Child, ChildCwd, Invocation, literal};
use crate::execution::{Arg, EffectKind, Operation, Recursion, Stream};
use crate::request::Dialect;
use crate::truth::Truth;

/// Returns the behavior of a wrapper, or `None` when the name is not one.
pub(super) fn behavior(invocation: &Invocation<'_>) -> Option<Behavior> {
    let args = invocation.args;
    let stdin = invocation.stdin;
    let behavior = match invocation.name {
        "timeout" => timeout(args, stdin),
        "nice" => nice(args, stdin),
        "nohup" => nohup(args, stdin),
        "env" => env(args, stdin),
        "sudo" => sudo(args, stdin),
        "stdbuf" => stdbuf(args, stdin),
        "watch" => watch(args),
        "strace" => strace(args, stdin),
        "time" => time(args, stdin),
        _ => return None,
    };
    Some(behavior)
}

/// Returns the behavior of `uv`, which may build and run project code of its own before the
/// command it runs, so it is no plain wrapper.
pub(super) fn uv(args: &[Arg], stdin: &Stream) -> Behavior {
    // The model reads only `uv run`, though it owns every other form too.
    if args.first().and_then(Arg::literal) == Some("run") {
        uv_run(args.get(1..).unwrap_or_default(), stdin)
    } else {
        super::unread(args)
    }
}

const HELP: Opt = long("help", Takes::Nothing);
const VERSION: Opt = long("version", Takes::Nothing);

/// Reads a wrapper's options, which end at its first operand, or returns `None` when the
/// reading is uncertain.
fn wrapper_options(args: &[Arg], options: &'static [Opt]) -> Option<Parsed> {
    let parsed = parse(
        args,
        &Syntax {
            style: Style::Gnu,
            options,
            stop_at_operand: true,
        },
    );
    (!parsed.uncertain()).then_some(parsed)
}

/// Returns whether a reading only asks for help or the version, which runs nothing.
fn informational(parsed: &Parsed) -> bool {
    parsed.has("help") || parsed.has("version")
}

fn opaque(reason: &'static str) -> Behavior {
    Behavior::wrapper(vec![Child::Opaque(reason)])
}

/// Returns the operands, which are the command and its arguments.
fn command(parsed: &Parsed) -> Vec<Arg> {
    parsed.operands().into_iter().cloned().collect()
}

/// Runs the command, or does nothing when there is none.
fn run(command: Vec<Arg>, stdin: &Stream) -> Behavior {
    if command.is_empty() {
        return Behavior::nothing();
    }
    Behavior::wrapper(vec![Child::command(command, stdin)])
}

/// `uv run COMMAND`, which runs the command in the project's environment once it is in sync:
/// a Python module with `--module`, a Python script with `--script`, and in the directory
/// `--directory` names.
///
/// A command `-` is a Python script read from stdin, and a URL one uv downloads, so either is
/// opaque, and a download is code the command makes.
/// Unlike the other wrappers it is a run of its own, which an allow must cover.
fn uv_run(args: &[Arg], stdin: &Stream) -> Behavior {
    const OPTIONS: &[Opt] = &[
        both('w', "with", Takes::Value),
        both('p', "python", Takes::Value),
        long("project", Takes::Value),
        long("directory", Takes::Value),
        long("frozen", Takes::Nothing),
        long("locked", Takes::Nothing),
        long("no-sync", Takes::Nothing),
        long("isolated", Takes::Nothing),
        long("active", Takes::Nothing),
        long("no-project", Takes::Nothing),
        long("exact", Takes::Nothing),
        long("no-env-file", Takes::Nothing),
        long("extra", Takes::Value),
        long("all-extras", Takes::Nothing),
        long("no-dev", Takes::Nothing),
        long("group", Takes::Value),
        long("only-group", Takes::Value),
        long("all-groups", Takes::Nothing),
        long("package", Takes::Value),
        long("all-packages", Takes::Nothing),
        both('m', "module", Takes::Nothing),
        both('s', "script", Takes::Nothing),
        both('q', "quiet", Takes::Nothing),
        both('v', "verbose", Takes::Nothing),
        long("offline", Takes::Nothing),
        long("no-progress", Takes::Nothing),
        long("color", Takes::Value),
        both('n', "no-cache", Takes::Nothing),
        both('h', "help", Takes::Nothing),
    ];
    let Some(parsed) = wrapper_options(args, OPTIONS) else {
        return opaque("uv run options the model does not read");
    };
    if parsed.has("help") {
        return Behavior::nothing();
    }
    let mut words = command(&parsed);
    let Some(first) = words.first() else {
        return Behavior::nothing();
    };
    if first.literal().is_some_and(|word| word.contains("://")) {
        return Behavior {
            facts: vec![(super::DYNAMIC_CODE, Truth::Yes)],
            ..opaque("uv run downloads a script and runs it")
        };
    }
    if parsed.has("module") {
        words.splice(0..0, [literal("python"), literal("-m")]);
    } else if parsed.has("script") || words.first().and_then(Arg::literal) == Some("-") {
        // uv runs `-` as a Python script read from stdin, as `--script` runs its file.
        words.insert(0, literal("python"));
    }
    let cwd = parsed
        .values("directory")
        .last()
        .map_or(ChildCwd::Inherit, |directory| {
            ChildCwd::Dir((*directory).clone())
        });
    // The project's environment comes first on `PATH`, so a name may find another program,
    // and an allow needs `uv run` itself allowed too, which may sync that environment first.
    Behavior {
        transparent: false,
        other_changes: Truth::Unknown,
        ..Behavior::wrapper(vec![Child::Command {
            argv: words,
            cwd,
            stdin: stdin.clone(),
            own_path: true,
        }])
    }
}

/// `timeout DURATION COMMAND`.
fn timeout(args: &[Arg], stdin: &Stream) -> Behavior {
    const OPTIONS: &[Opt] = &[
        both('s', "signal", Takes::Value),
        both('k', "kill-after", Takes::Value),
        long("preserve-status", Takes::Nothing),
        long("foreground", Takes::Nothing),
        both('v', "verbose", Takes::Nothing),
        HELP,
        VERSION,
    ];
    let Some(parsed) = wrapper_options(args, OPTIONS) else {
        return opaque("timeout options the model does not read");
    };
    if informational(&parsed) {
        return Behavior::nothing();
    }
    let words = command(&parsed);
    run(words.get(1..).unwrap_or_default().to_vec(), stdin)
}

/// `nice [-n N] COMMAND`, which also takes the old `-N` form.
fn nice(args: &[Arg], stdin: &Stream) -> Behavior {
    const OPTIONS: &[Opt] = &[both('n', "adjustment", Takes::Value), HELP, VERSION];
    let args = match args.split_first() {
        Some((Arg::Literal(first), rest))
            if first.len() > 1
                && first.starts_with('-')
                && first
                    .trim_start_matches('-')
                    .chars()
                    .all(|character| character.is_ascii_digit()) =>
        {
            rest
        }
        _ => args,
    };
    let Some(parsed) = wrapper_options(args, OPTIONS) else {
        return opaque("nice options the model does not read");
    };
    if informational(&parsed) {
        return Behavior::nothing();
    }
    run(command(&parsed), stdin)
}

/// `nohup COMMAND`, which writes the command's output to `nohup.out` when that is a terminal.
fn nohup(args: &[Arg], stdin: &Stream) -> Behavior {
    let Some(parsed) = wrapper_options(args, &[HELP, VERSION]) else {
        return opaque("nohup options the model does not read");
    };
    let words = command(&parsed);
    if informational(&parsed) || words.is_empty() {
        return Behavior::nothing();
    }
    // nohup appends to `nohup.out` only when its output is a terminal, an open of unknown kind.
    run(words, stdin).on_each_operation(
        EffectKind::Unknown,
        Operation::Open,
        [&literal("nohup.out")],
    )
}

/// `env [-i] [-u NAME] [-C DIR] [-] [NAME=VALUE]... COMMAND`, where a lone `-` is `-i`.
///
/// Any change to the environment can change what the command runs, so it adds an opaque
/// child; `-S` splits a string into further words the model does not read.
fn env(args: &[Arg], stdin: &Stream) -> Behavior {
    const OPTIONS: &[Opt] = &[
        both('i', "ignore-environment", Takes::Nothing),
        both('0', "null", Takes::Nothing),
        both('u', "unset", Takes::Value),
        both('C', "chdir", Takes::Value),
        both('v', "debug", Takes::Nothing),
        HELP,
        VERSION,
    ];
    let Some(parsed) = wrapper_options(args, OPTIONS) else {
        return opaque("env options the model does not read");
    };
    if informational(&parsed) {
        return Behavior::nothing();
    }
    let mut words = command(&parsed);
    let empties = words.first().and_then(Arg::literal) == Some("-");
    if empties {
        words.remove(0);
    }
    let assignments = words
        .iter()
        .take_while(|word| word.literal().is_some_and(|text| text.contains('=')))
        .count();
    let words = words.get(assignments..).unwrap_or_default();
    if words.first().is_some_and(|word| word.literal().is_none()) {
        return opaque("env runs a command whose name is not literal");
    }
    if words.is_empty() {
        return Behavior::nothing();
    }
    let cwd = parsed
        .values("chdir")
        .last()
        .map_or(ChildCwd::Inherit, |directory| {
            ChildCwd::Dir((*directory).clone())
        });
    let mut children = vec![Child::Command {
        argv: words.to_vec(),
        cwd,
        stdin: stdin.clone(),
        own_path: false,
    }];
    if assignments > 0
        || empties
        || parsed.has("ignore-environment")
        || !parsed.values("unset").is_empty()
    {
        children.push(Child::Opaque("env changes the command's environment"));
    }
    Behavior::wrapper(children)
}

/// `sudo COMMAND`, which runs it as another user with another environment.
fn sudo(args: &[Arg], stdin: &Stream) -> Behavior {
    const OPTIONS: &[Opt] = &[
        both('A', "askpass", Takes::Nothing),
        both('b', "background", Takes::Nothing),
        both('C', "close-from", Takes::Value),
        both('D', "chdir", Takes::Value),
        both('E', "preserve-env", Takes::Optional),
        both('e', "edit", Takes::Nothing),
        both('g', "group", Takes::Value),
        both('H', "set-home", Takes::Nothing),
        both('i', "login", Takes::Nothing),
        both('K', "remove-timestamp", Takes::Nothing),
        both('k', "reset-timestamp", Takes::Nothing),
        both('l', "list", Takes::Nothing),
        both('n', "non-interactive", Takes::Nothing),
        both('P', "preserve-groups", Takes::Nothing),
        both('p', "prompt", Takes::Value),
        both('R', "chroot", Takes::Value),
        both('r', "role", Takes::Value),
        both('S', "stdin", Takes::Nothing),
        both('s', "shell", Takes::Nothing),
        both('t', "type", Takes::Value),
        both('T', "command-timeout", Takes::Value),
        both('U', "other-user", Takes::Value),
        both('u', "user", Takes::Value),
        both('V', "version", Takes::Nothing),
        both('v', "validate", Takes::Nothing),
        both('h', "help", Takes::Nothing),
    ];
    let Some(parsed) = wrapper_options(args, OPTIONS) else {
        return opaque("sudo options the model does not read");
    };
    let words = command(&parsed);
    if parsed.has("edit") {
        return Behavior::nothing().on_each(EffectKind::Write, &words, Recursion::No);
    }
    let mut children = vec![Child::Opaque(
        "sudo runs the command as another user, with another environment",
    )];
    if !words.is_empty() {
        let cwd = parsed
            .values("chdir")
            .last()
            .map_or(ChildCwd::Inherit, |directory| {
                ChildCwd::Dir((*directory).clone())
            });
        // The opaque child already leaves everything unknown, the lookup included.
        children.push(Child::Command {
            argv: words,
            cwd,
            stdin: stdin.clone(),
            own_path: false,
        });
    } else if !parsed.has("login") && !parsed.has("shell") {
        // Listing, validating or forgetting credentials runs nothing.
        return Behavior::nothing();
    }
    Behavior {
        children,
        ..Behavior::nothing()
    }
}

/// `stdbuf -oL COMMAND`, which only changes the command's buffering.
fn stdbuf(args: &[Arg], stdin: &Stream) -> Behavior {
    const OPTIONS: &[Opt] = &[
        both('i', "input", Takes::Value),
        both('o', "output", Takes::Value),
        both('e', "error", Takes::Value),
        HELP,
        VERSION,
    ];
    let Some(parsed) = wrapper_options(args, OPTIONS) else {
        return opaque("stdbuf options the model does not read");
    };
    if informational(&parsed) {
        return Behavior::nothing();
    }
    run(command(&parsed), stdin)
}

/// `watch COMMAND`, which runs its words joined by spaces as `sh -c`, or as an argv with `-x`.
fn watch(args: &[Arg]) -> Behavior {
    const OPTIONS: &[Opt] = &[
        both('b', "beep", Takes::Nothing),
        both('c', "color", Takes::Nothing),
        both('C', "no-color", Takes::Nothing),
        both('d', "differences", Takes::Optional),
        both('e', "errexit", Takes::Nothing),
        both('g', "chgexit", Takes::Nothing),
        both('n', "interval", Takes::Value),
        both('p', "precise", Takes::Nothing),
        both('q', "equexit", Takes::Value),
        both('r', "no-rerun", Takes::Nothing),
        both('t', "no-title", Takes::Nothing),
        both('w', "no-wrap", Takes::Nothing),
        both('x', "exec", Takes::Nothing),
        both('h', "help", Takes::Nothing),
        both('v', "version", Takes::Nothing),
    ];
    let Some(parsed) = wrapper_options(args, OPTIONS) else {
        return opaque("watch options the model does not read");
    };
    let words = command(&parsed);
    if informational(&parsed) || words.is_empty() {
        return Behavior::nothing();
    }
    if parsed.has("exec") {
        return run(words, &Stream::Unknown);
    }
    let texts: Option<Vec<&str>> = words.iter().map(Arg::literal).collect();
    let code = texts.map_or(Stream::Unknown, |texts| Stream::Literal(texts.join(" ")));
    Behavior::wrapper(vec![Child::Code {
        code,
        dialect: Dialect::Sh,
        cwd: ChildCwd::Inherit,
    }])
}

/// `time COMMAND`, the program rather than the shell keyword, which writes its report with
/// `-o FILE`.
///
/// brush reads `! time cmd` as this program, so the model keeps the command's rules.
fn time(args: &[Arg], stdin: &Stream) -> Behavior {
    const OPTIONS: &[Opt] = &[
        both('o', "output", Takes::Value),
        both('a', "append", Takes::Nothing),
        both('f', "format", Takes::Value),
        both('p', "portability", Takes::Nothing),
        both('v', "verbose", Takes::Nothing),
        both('q', "quiet", Takes::Nothing),
        HELP,
        both('V', "version", Takes::Nothing),
    ];
    let Some(parsed) = wrapper_options(args, OPTIONS) else {
        return opaque("time options the model does not read");
    };
    if informational(&parsed) {
        return Behavior::nothing();
    }
    run(command(&parsed), stdin).on_each(EffectKind::Write, parsed.values("output"), Recursion::No)
}

/// `strace COMMAND`, which writes its trace with `-o FILE`.
///
/// Options that change what the command sees, such as injected faults or environment
/// variables, and an `-o` that pipes to a command, are opaque.
fn strace(args: &[Arg], stdin: &Stream) -> Behavior {
    const OPTIONS: &[Opt] = &[
        short('f', Takes::Nothing),
        short('F', Takes::Nothing),
        short('c', Takes::Nothing),
        short('C', Takes::Nothing),
        short('q', Takes::Nothing),
        short('t', Takes::Nothing),
        short('T', Takes::Nothing),
        short('r', Takes::Nothing),
        short('i', Takes::Nothing),
        short('v', Takes::Nothing),
        short('x', Takes::Nothing),
        short('y', Takes::Nothing),
        short('s', Takes::Value),
        short('o', Takes::Value),
        short('e', Takes::Value),
        short('h', Takes::Nothing),
        short('V', Takes::Nothing),
    ];
    let Some(parsed) = wrapper_options(args, OPTIONS) else {
        return opaque("strace options the model does not read");
    };
    if parsed.has("h") || parsed.has("V") {
        return Behavior::nothing();
    }
    // `-ff` writes a file per process, named by `-o` and the process id.
    let per_process = parsed
        .items
        .iter()
        .filter(|item| matches!(item, Item::Flag { option, .. } if option.is("f")))
        .count()
        > 1;
    if per_process && !parsed.values("o").is_empty() {
        return opaque("strace -ff writes files whose names hold process ids");
    }
    let words = command(&parsed);
    let traces_only = parsed.values("e").iter().all(|expression| {
        expression.literal().is_some_and(|text| {
            [
                "trace=", "t=", "signal=", "status=", "abbrev=", "verbose=", "raw=",
            ]
            .iter()
            .any(|prefix| text.starts_with(prefix))
        })
    });
    let outputs = parsed.values("o");
    let pipes = outputs.iter().any(|output| {
        output
            .literal()
            .is_none_or(|text| text.starts_with(['|', '!']))
    });
    if !traces_only || pipes {
        return opaque("strace runs the command differently or pipes its trace to a program");
    }
    run(words, stdin).on_each(EffectKind::Write, outputs, Recursion::No)
}
