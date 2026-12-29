//! Wrappers: programs that run another command, sometimes changing how it runs.
//!
//! A wrapper that only changes priority, time limits or buffering is transparent, so the
//! wrapped command alone decides.
//! A wrapper that changes the command's environment says so of the command it starts, and one that
//! starts further programs the model cannot see adds an opaque child. Either keeps the call from an
//! allow, while the command still gets its own rules.

use super::options::{Item, Opt, Parsed, Style, Syntax, Takes, both, long, parse, short};
use super::{Behavior, Child, ChildCwd, Environment, Invocation, Shell, Spawn, code, literal};
use crate::execution::{Arg, EffectKind, Operation, Recursion, Stream};
use crate::request::Dialect;
use crate::shell::Value;
use crate::truth::Truth;

/// Returns the behavior of a wrapper, or `None` when the name is not one.
pub(super) fn behavior(invocation: &Invocation<'_>) -> Option<Behavior> {
    let args = invocation.args;
    let stdin = invocation.stdin;
    let behavior = match invocation.name {
        "timeout" => timeout(args, stdin),
        "nice" => nice(args, stdin),
        "chrt" => chrt(args, stdin),
        "taskset" => taskset(args, stdin),
        "ionice" => ionice(args, stdin),
        "prlimit" => prlimit(args, stdin),
        "choom" => choom(args, stdin),
        // `setarch ARCH` names the architecture that `linux32` and `linux64` are named after.
        "setarch" => setarch(after_arch(args), stdin),
        "linux32" | "linux64" => setarch(args, stdin),
        "systemd-inhibit" => systemd_inhibit(args, stdin),
        "perf" => return perf(args, stdin),
        "mise" => return mise(args, stdin),
        "nohup" => nohup(args, stdin),
        "env" => env(args, stdin),
        "sudo" => sudo(args, stdin),
        "stdbuf" => stdbuf(args, stdin),
        "watch" => watch(args),
        "strace" => strace(args, stdin),
        "time" => time(args, stdin),
        "setsid" => setsid(args, stdin),
        "flock" => flock(args, stdin),
        "systemd-run" => systemd_run(args),
        "screen" => screen(args),
        "script" => script(args),
        "micromux" => return micromux(args, stdin),
        _ => return None,
    };
    Some(behavior)
}

/// The options of `uv run`, uv's own among them, which it also takes before `run`.
const UV_RUN: &[Opt] = &[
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

/// Returns the behavior of `uv`, which may build and run project code of its own before the
/// command it runs, so it is no plain wrapper.
pub(super) fn uv(args: &[Arg], stdin: &Stream) -> Behavior {
    let run = wrapper_options(args, UV_RUN)
        .and_then(|parsed| parsed.operands_at.first().copied())
        .filter(|&at| args.get(at).and_then(Arg::literal) == Some("run"));
    if let Some(at) = run {
        let mut words = args.to_vec();
        words.remove(at);
        return uv_run(&words, stdin);
    }
    // Only `run`, as in `uv tool run`, makes uv run a command, and a first word of unknown text
    // may be `run`.
    let may_run = args.first().is_some_and(|word| word.literal().is_none())
        || args.iter().any(|word| word.literal() == Some("run"));
    if may_run {
        opaque(args, "uv may run a command the model does not place")
    } else {
        super::unread(args)
    }
}

const HELP: Opt = long("help", Takes::Nothing);
const VERSION: Opt = long("version", Takes::Nothing);

/// Reads a wrapper's options, which end at its first operand, or returns `None` when the
/// reading is uncertain.
fn wrapper_options(args: &[Arg], options: &'static [Opt]) -> Option<Parsed> {
    options_until(args, options, true)
}

/// Reads options that end at `--` alone, as GNU's getopt permutes them, or returns `None` when
/// the reading is uncertain.
fn permuted_options(args: &[Arg], options: &'static [Opt]) -> Option<Parsed> {
    options_until(args, options, false)
}

fn options_until(args: &[Arg], options: &'static [Opt], stop_at_operand: bool) -> Option<Parsed> {
    let parsed = parse(
        args,
        &Syntax {
            style: Style::Gnu,
            options,
            stop_at_operand,
        },
    );
    (!parsed.uncertain()).then_some(parsed)
}

/// Returns whether `words` are surely one word, as a process id alone is, and not a list an
/// expansion may split into several.
fn one_operand(words: &[Arg]) -> bool {
    matches!(words, [word] if word.is_one_word())
}

/// What a launcher does when it acts on running processes instead of running a command: it
/// prints what it shows, or `sets` something the model does not read.
fn on_processes(sets: bool, args: &[Arg]) -> Behavior {
    if sets {
        super::unread(args)
    } else {
        Behavior::complete()
    }
}

/// Returns whether a reading only asks for help or the version, which runs nothing.
fn informational(parsed: &Parsed) -> bool {
    parsed.has("help") || parsed.has("version")
}

fn opaque(args: &[Arg], reason: &'static str) -> Behavior {
    Behavior {
        transparent: true,
        ..super::opaque(args, reason)
    }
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
    let Some(parsed) = wrapper_options(args, UV_RUN) else {
        return opaque(args, "uv run options the model does not read");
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
            ..opaque(args, "uv run downloads a script and runs it")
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
            stdin: stdin.clone(),
            spawn: Spawn {
                cwd,
                own_path: true,
                ..Spawn::INHERIT
            },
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
    // A duration of unknown text quoted to one word, as `timeout "$t" git push` writes it, is
    // the operand before the command.
    if let [
        Arg::Unknown {
            prefix,
            one_word: true,
            ..
        },
        command @ ..,
    ] = args
        && !prefix.starts_with('-')
    {
        return run(command.to_vec(), stdin);
    }
    let Some(parsed) = wrapper_options(args, OPTIONS) else {
        return opaque(args, "timeout options the model does not read");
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
        return opaque(args, "nice options the model does not read");
    };
    if informational(&parsed) {
        return Behavior::nothing();
    }
    run(command(&parsed), stdin)
}

/// `chrt [POLICY] [PRIORITY] [--] COMMAND`, which runs the command under a scheduling policy,
/// with the priority a number before it. `chrt -p PID` shows a process's policy, and sets it
/// given a policy or a priority, and `-m` shows the priorities.
fn chrt(args: &[Arg], stdin: &Stream) -> Behavior {
    const POLICIES: &[&str] = &["batch", "deadline", "ext", "fifo", "idle", "other", "rr"];
    const OPTIONS: &[Opt] = &[
        both('b', "batch", Takes::Nothing),
        both('d', "deadline", Takes::Nothing),
        both('e', "ext", Takes::Nothing),
        both('f', "fifo", Takes::Nothing),
        both('i', "idle", Takes::Nothing),
        both('o', "other", Takes::Nothing),
        both('r', "rr", Takes::Nothing),
        both('R', "reset-on-fork", Takes::Nothing),
        both('T', "sched-runtime", Takes::Value),
        both('P', "sched-period", Takes::Value),
        both('D', "sched-deadline", Takes::Value),
        both('a', "all-tasks", Takes::Nothing),
        both('m', "max", Takes::Nothing),
        both('p', "pid", Takes::Nothing),
        both('v', "verbose", Takes::Nothing),
        both('h', "help", Takes::Nothing),
        both('V', "version", Takes::Nothing),
    ];
    let Some(parsed) = wrapper_options(args, OPTIONS) else {
        return opaque(args, "chrt options the model does not read");
    };
    let words = command(&parsed);
    if informational(&parsed) {
        return Behavior::nothing();
    }
    if parsed.has("max") {
        return Behavior::complete();
    }
    if parsed.has("pid") {
        let policy = POLICIES.iter().any(|name| parsed.has(name));
        return on_processes(policy || !one_operand(&words), args);
    }
    match words.split_first() {
        Some((first, rest)) => match first.literal() {
            Some(word) if word.bytes().all(|byte| byte.is_ascii_digit()) => {
                let rest = match rest.split_first() {
                    Some((Arg::Literal(separator), command)) if separator == "--" => command,
                    _ => rest,
                };
                run(rest.to_vec(), stdin)
            }
            Some(_) => run(words, stdin),
            None => opaque(args, "chrt's first word may be a priority or the command"),
        },
        None => Behavior::nothing(),
    }
}

/// `taskset MASK COMMAND`, which runs the command on the CPUs the mask, or with `-c` the list,
/// names. `taskset -p PID` shows a process's CPUs, and `taskset -p MASK PID` sets them.
fn taskset(args: &[Arg], stdin: &Stream) -> Behavior {
    const OPTIONS: &[Opt] = &[
        both('a', "all-tasks", Takes::Nothing),
        both('p', "pid", Takes::Nothing),
        both('c', "cpu-list", Takes::Nothing),
        both('h', "help", Takes::Nothing),
        both('V', "version", Takes::Nothing),
    ];
    let Some(parsed) = wrapper_options(args, OPTIONS) else {
        return opaque(args, "taskset options the model does not read");
    };
    let words = command(&parsed);
    if informational(&parsed) {
        return Behavior::nothing();
    }
    if parsed.has("pid") {
        return on_processes(!one_operand(&words), args);
    }
    run(words.get(1..).unwrap_or_default().to_vec(), stdin)
}

/// `ionice [-c CLASS] [-n LEVEL] COMMAND`, which runs the command in an I/O scheduling class,
/// and alone shows its own. With `-p`, `-P` or `-u` it acts on running processes, which it
/// shows, and sets given a class or a level.
fn ionice(args: &[Arg], stdin: &Stream) -> Behavior {
    const OPTIONS: &[Opt] = &[
        both('c', "class", Takes::Value),
        both('n', "classdata", Takes::Value),
        both('p', "pid", Takes::Value),
        both('P', "pgid", Takes::Value),
        both('u', "uid", Takes::Value),
        both('t', "ignore", Takes::Nothing),
        both('h', "help", Takes::Nothing),
        both('V', "version", Takes::Nothing),
    ];
    let Some(parsed) = wrapper_options(args, OPTIONS) else {
        return opaque(args, "ionice options the model does not read");
    };
    if informational(&parsed) {
        return Behavior::nothing();
    }
    if ["pid", "pgid", "uid"].iter().any(|name| parsed.has(name)) {
        return on_processes(parsed.has("class") || parsed.has("classdata"), args);
    }
    let words = command(&parsed);
    if words.is_empty() && parsed.items.is_empty() {
        return Behavior::complete();
    }
    run(words, stdin)
}

/// `prlimit [--RESOURCE=LIMIT]... COMMAND`, which runs the command under the limits it names.
/// With `-p` it acts on a running process, whose limits it shows, and sets those given a
/// value.
fn prlimit(args: &[Arg], stdin: &Stream) -> Behavior {
    const OPTIONS: &[Opt] = &[
        both('c', "core", Takes::Optional),
        both('d', "data", Takes::Optional),
        both('e', "nice", Takes::Optional),
        both('f', "fsize", Takes::Optional),
        both('i', "sigpending", Takes::Optional),
        both('l', "memlock", Takes::Optional),
        both('m', "rss", Takes::Optional),
        both('n', "nofile", Takes::Optional),
        both('q', "msgqueue", Takes::Optional),
        both('r', "rtprio", Takes::Optional),
        both('s', "stack", Takes::Optional),
        both('t', "cpu", Takes::Optional),
        both('u', "nproc", Takes::Optional),
        both('v', "as", Takes::Optional),
        both('x', "locks", Takes::Optional),
        both('y', "rttime", Takes::Optional),
        both('p', "pid", Takes::Value),
        both('o', "output", Takes::Value),
        long("noheadings", Takes::Nothing),
        long("raw", Takes::Nothing),
        long("verbose", Takes::Nothing),
        both('h', "help", Takes::Nothing),
        both('V', "version", Takes::Nothing),
    ];
    let Some(parsed) = wrapper_options(args, OPTIONS) else {
        return opaque(args, "prlimit options the model does not read");
    };
    if informational(&parsed) {
        return Behavior::nothing();
    }
    if parsed.has("pid") {
        // Only a resource takes an optional value.
        let limits = parsed.items.iter().any(|item| {
            matches!(item, Item::Flag { option, value: Some(_), .. }
                if matches!(option.takes, Takes::Optional))
        });
        return on_processes(limits, args);
    }
    run(command(&parsed), stdin)
}
/// `choom -n SCORE [--] COMMAND`, which runs the command with an OOM-killer score adjustment.
/// Its options may follow the command's first word, as GNU's getopt permutes them. With `-p`
/// it shows a process's score, and sets it with `-n`.
fn choom(args: &[Arg], stdin: &Stream) -> Behavior {
    const OPTIONS: &[Opt] = &[
        both('n', "adjust", Takes::Value),
        both('p', "pid", Takes::Value),
        both('h', "help", Takes::Nothing),
        both('V', "version", Takes::Nothing),
    ];
    let Some(parsed) = permuted_options(args, OPTIONS) else {
        return opaque(args, "choom options the model does not read");
    };
    if informational(&parsed) {
        return Behavior::nothing();
    }
    if parsed.has("pid") {
        return on_processes(parsed.has("adjust"), args);
    }
    run(command(&parsed), stdin)
}

/// Returns the words after `setarch`'s architecture, which is its first word unless that is an
/// option.
fn after_arch(args: &[Arg]) -> &[Arg] {
    match args.split_first() {
        Some((Arg::Literal(arch), rest)) if !arch.starts_with('-') => rest,
        _ => args,
    }
}

/// `setarch [ARCH] [FLAGS] PROGRAM`, given the words after the architecture, which runs the
/// program with a changed personality, or a shell without one; `--list` and `--show` print.
fn setarch(args: &[Arg], stdin: &Stream) -> Behavior {
    const OPTIONS: &[Opt] = &[
        both('B', "32bit", Takes::Nothing),
        both('F', "fdpic-funcptrs", Takes::Nothing),
        both('I', "short-inode", Takes::Nothing),
        both('L', "addr-compat-layout", Takes::Nothing),
        both('R', "addr-no-randomize", Takes::Nothing),
        both('S', "whole-seconds", Takes::Nothing),
        both('T', "sticky-timeouts", Takes::Nothing),
        both('X', "read-implies-exec", Takes::Nothing),
        both('Z', "mmap-page-zero", Takes::Nothing),
        both('3', "3gb", Takes::Nothing),
        long("4gb", Takes::Nothing),
        long("uname-2.6", Takes::Nothing),
        both('v', "verbose", Takes::Nothing),
        long("list", Takes::Nothing),
        long("show", Takes::Optional),
        both('p', "pid", Takes::Value),
        both('h', "help", Takes::Nothing),
        both('V', "version", Takes::Nothing),
    ];
    let Some(parsed) = wrapper_options(args, OPTIONS) else {
        return opaque(args, "setarch options the model does not read");
    };
    let words = command(&parsed);
    if informational(&parsed) {
        return Behavior::nothing();
    }
    if parsed.has("list") || parsed.has("show") {
        return Behavior::complete();
    }
    if words.is_empty() {
        return opaque(args, "setarch without a program runs a shell");
    }
    run(words, stdin)
}

/// `systemd-inhibit COMMAND`, which runs the command while it holds a lock that delays
/// shutdown, sleep or idling, so an allow needs it allowed too; `--list` shows the locks.
fn systemd_inhibit(args: &[Arg], stdin: &Stream) -> Behavior {
    const OPTIONS: &[Opt] = &[
        long("what", Takes::Value),
        long("who", Takes::Value),
        long("why", Takes::Value),
        long("mode", Takes::Value),
        long("no-ask-password", Takes::Nothing),
        long("no-pager", Takes::Nothing),
        long("no-legend", Takes::Nothing),
        long("list", Takes::Nothing),
        both('h', "help", Takes::Nothing),
        VERSION,
    ];
    let Some(parsed) = wrapper_options(args, OPTIONS) else {
        return opaque(args, "systemd-inhibit options the model does not read");
    };
    let words = command(&parsed);
    if parsed.has("list") {
        return Behavior::complete();
    }
    if informational(&parsed) || words.is_empty() {
        return Behavior::nothing();
    }
    Behavior {
        transparent: false,
        ..run(words, stdin)
    }
}

/// perf's commands that run no command of the call's.
const PERF_READS: &[&str] = &[
    "--help",
    "--version",
    "-h",
    "-v",
    "annotate",
    "archive",
    "buildid-cache",
    "buildid-list",
    "config",
    "data",
    "diff",
    "evlist",
    "help",
    "kallsyms",
    "list",
    "report",
    "top",
    "version",
];

/// The options that name a program for perf to run.
const PERF_PROGRAMS: &[&str] = &["--objdump", "--addr2line"];

/// The options with which `perf script` only prints a recording.
const PERF_SCRIPT: &[Opt] = &[
    both('i', "input", Takes::Value),
    both('F', "fields", Takes::Value),
    both('G', "hide-call-graph", Takes::Nothing),
    both('c', "comms", Takes::Value),
    both('C', "cpu", Takes::Value),
    both('S', "symbols", Takes::Value),
    both('D', "dump-raw-trace", Takes::Nothing),
    both('f', "force", Takes::Nothing),
    both('v', "verbose", Takes::Nothing),
    both('l', "list", Takes::Nothing),
    long("header", Takes::Nothing),
    long("header-only", Takes::Nothing),
    long("inline", Takes::Nothing),
    long("no-inline", Takes::Nothing),
    long("max-stack", Takes::Value),
    long("ns", Takes::Nothing),
    long("pid", Takes::Value),
    long("tid", Takes::Value),
    long("time", Takes::Value),
];

/// The options of `perf stat`.
const PERF_STAT: &[Opt] = &[
    both('e', "event", Takes::Value),
    both('r', "repeat", Takes::Value),
    both('d', "detailed", Takes::Nothing),
    both('a', "all-cpus", Takes::Nothing),
    both('A', "no-aggr", Takes::Nothing),
    both('x', "field-separator", Takes::Value),
    both('o', "output", Takes::Value),
    long("append", Takes::Nothing),
    both('I', "interval-print", Takes::Value),
    both('C', "cpu", Takes::Value),
    both('p', "pid", Takes::Value),
    both('t', "tid", Takes::Value),
    both('B', "big-num", Takes::Nothing),
    both('j', "json-output", Takes::Nothing),
    both('M', "metrics", Takes::Value),
    long("per-core", Takes::Nothing),
    long("per-socket", Takes::Nothing),
    long("per-thread", Takes::Nothing),
    both('q', "quiet", Takes::Nothing),
    both('v', "verbose", Takes::Nothing),
    both('h', "help", Takes::Nothing),
];

/// The options of `perf record`.
const PERF_RECORD: &[Opt] = &[
    both('e', "event", Takes::Value),
    long("filter", Takes::Value),
    both('a', "all-cpus", Takes::Nothing),
    both('C', "cpu", Takes::Value),
    both('c', "count", Takes::Value),
    both('F', "freq", Takes::Value),
    both('o', "output", Takes::Value),
    short('g', Takes::Nothing),
    long("call-graph", Takes::Value),
    both('b', "branch-any", Takes::Nothing),
    both('j', "branch-filter", Takes::Value),
    both('m', "mmap-pages", Takes::Value),
    both('D', "delay", Takes::Value),
    both('p', "pid", Takes::Value),
    both('t', "tid", Takes::Value),
    both('u', "uid", Takes::Value),
    both('R', "raw-samples", Takes::Nothing),
    both('s', "stat", Takes::Nothing),
    both('d', "data", Takes::Nothing),
    both('T', "timestamp", Takes::Nothing),
    both('P', "period", Takes::Nothing),
    both('i', "no-inherit", Takes::Nothing),
    both('B', "no-buildid", Takes::Nothing),
    both('N', "no-buildid-cache", Takes::Nothing),
    both('k', "clockid", Takes::Value),
    long("per-thread", Takes::Nothing),
    long("all-kernel", Takes::Nothing),
    long("all-user", Takes::Nothing),
    both('q', "quiet", Takes::Nothing),
    both('v', "verbose", Takes::Nothing),
    both('h', "help", Takes::Nothing),
];

/// `perf stat COMMAND` and `perf record COMMAND`, which run the command and measure it, so an
/// allow needs perf allowed too, and write what they measure to the last `-o FILE`, or for
/// `record` to `perf.data`.
///
/// The commands that run nothing, `perf script` where it only prints a recording, both of these
/// without a command and `perf stat report` have no model, so the result is `None` for them,
/// unless an option names a program to run.
/// Any other, such as `perf trace COMMAND`, is opaque.
fn perf(args: &[Arg], stdin: &Stream) -> Option<Behavior> {
    let (name, rest) = args.split_first()?;
    let names_program = rest
        .iter()
        .any(|word| super::options::word_gives(word, PERF_PROGRAMS) != Truth::No);
    let prints_recording =
        || wrapper_options(rest, PERF_SCRIPT).is_some_and(|parsed| command(&parsed).is_empty());
    let (options, default_output) = match name.literal() {
        Some("stat") => (PERF_STAT, None),
        Some("record") => (PERF_RECORD, Some(literal("perf.data"))),
        Some(name) if PERF_READS.contains(&name) && !names_program => return None,
        Some("script") if prints_recording() => return None,
        _ => {
            return Some(opaque(
                args,
                "perf may run a command the model does not place",
            ));
        }
    };
    let Some(parsed) = wrapper_options(rest, options) else {
        return Some(opaque(args, "perf options the model does not read"));
    };
    if informational(&parsed) {
        return Some(Behavior::nothing());
    }
    let words = command(&parsed);
    // `perf stat` takes a prefix of three letters or more for its own commands.
    if name.literal() == Some("stat")
        && let Some(word) = words.first().and_then(Arg::literal)
        && word.len() >= 3
    {
        if "record".starts_with(word) {
            return Some(opaque(
                args,
                "perf stat record runs a command the model does not place",
            ));
        }
        if "report".starts_with(word) {
            return None;
        }
    }
    if words.is_empty() {
        return None;
    }
    let outputs = parsed
        .values("output")
        .last()
        .copied()
        .or(default_output.as_ref())
        .filter(|output| output.literal() != Some("-"));
    Some(Behavior {
        transparent: false,
        ..run(words, stdin).on_each_operation(EffectKind::Write, Operation::Open, outputs)
    })
}

/// `mise exec [TOOL@VERSION]... -- COMMAND` and `mise exec -c CODE`, or `mise x`, which may
/// install the tools and run the command, or the code with the user's shell, with the
/// environment the project's config sets. `-C DIR`, before or after `exec`, runs it in that
/// directory.
///
/// mise's other commands have no model, so the result is `None` for them.
fn mise(args: &[Arg], stdin: &Stream) -> Option<Behavior> {
    const GLOBAL: &[Opt] = &[
        both('C', "cd", Takes::Value),
        both('E', "env", Takes::Value),
        both('j', "jobs", Takes::Value),
        both('q', "quiet", Takes::Nothing),
        both('v', "verbose", Takes::Nothing),
        both('y', "yes", Takes::Nothing),
        long("no-config", Takes::Nothing),
        long("no-env", Takes::Nothing),
        long("no-hooks", Takes::Nothing),
        long("raw", Takes::Nothing),
        long("locked", Takes::Nothing),
        long("silent", Takes::Nothing),
    ];
    const EXEC: &[Opt] = &[
        both('c', "command", Takes::Value),
        both('j', "jobs", Takes::Value),
        long("raw", Takes::Nothing),
        long("fresh-env", Takes::Nothing),
        long("no-deps", Takes::Nothing),
        long("locked", Takes::Nothing),
        both('C', "cd", Takes::Value),
        both('E', "env", Takes::Value),
        both('q', "quiet", Takes::Nothing),
        both('v', "verbose", Takes::Nothing),
        both('y', "yes", Takes::Nothing),
        both('h', "help", Takes::Nothing),
    ];
    // Options before another mise command are not this model's to read.
    let global = wrapper_options(args, GLOBAL)?;
    let words = command(&global);
    let (Some("exec" | "x"), [_, rest @ ..]) =
        (words.first().and_then(Arg::literal), words.as_slice())
    else {
        return None;
    };
    let Some(parsed) = permuted_options(rest, EXEC) else {
        return Some(opaque(args, "mise exec options the model does not read"));
    };
    if informational(&parsed) {
        return Some(Behavior::nothing());
    }
    let cwd = [&parsed, &global]
        .iter()
        .find_map(|options| options.values("cd").last().copied())
        .map_or(ChildCwd::Inherit, |directory| {
            ChildCwd::Dir(directory.clone())
        });
    // mise adds what its config sets.
    let spawn = Spawn {
        cwd,
        own_path: true,
        environment: Environment::Configured,
        ..Spawn::INHERIT
    };
    let (_, words) = parsed.split_operands();
    let child = match (parsed.values("command").as_slice(), words.as_slice()) {
        ([word], []) => code(word, Shell::User, spawn),
        ([], [_, ..]) => Child::Command {
            argv: words.into_iter().cloned().collect(),
            stdin: stdin.clone(),
            spawn,
        },
        // mise refuses both, and needs one.
        _ => return Some(Behavior::nothing()),
    };
    Some(Behavior::wrapper(vec![child]))
}

/// `nohup COMMAND`, which writes the command's output to `nohup.out` when that is a terminal.
fn nohup(args: &[Arg], stdin: &Stream) -> Behavior {
    let Some(parsed) = wrapper_options(args, &[HELP, VERSION]) else {
        return opaque(args, "nohup options the model does not read");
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
/// `-S` splits a string into further words the model does not read.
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
        return opaque(args, "env options the model does not read");
    };
    if informational(&parsed) {
        return Behavior::nothing();
    }
    let mut words = command(&parsed);
    let empties = words.first().and_then(Arg::literal) == Some("-");
    if empties {
        words.remove(0);
    }
    let unset = parsed.values("unset");
    let environment = if empties
        || parsed.has("ignore-environment")
        || unset.iter().any(|name| name.literal().is_none())
    {
        Environment::Configured
    } else {
        Environment::Inherited
    };
    let unset = (unset.iter())
        .filter_map(|name| name.literal().map(str::to_owned))
        .collect();
    let (set, words) = split_assignments(words);
    if words.first().is_some_and(|word| word.literal().is_none()) {
        return opaque(args, "env runs a command whose name is not literal");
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
    Behavior::wrapper(vec![Child::Command {
        argv: words,
        stdin: stdin.clone(),
        spawn: Spawn {
            cwd,
            environment,
            unset,
            set,
            ..Spawn::INHERIT
        },
    }])
}

/// Splits the `NAME=VALUE` words `env` and `sudo` take before a command off its own words.
fn split_assignments(mut words: Vec<Arg>) -> (Vec<(String, Value)>, Vec<Arg>) {
    let set: Vec<_> = words
        .iter()
        .map_while(assignment)
        // A path may hold a `=` too, as `/opt/version=2/bin/tool` does.
        .take_while(|(name, _)| !name.starts_with('/'))
        .collect();
    let command = words.split_off(set.len());
    (set, command)
}

/// Returns the variable a word given to `env` surely sets, and its value.
///
/// A word that may be several, as an unquoted `D=$x` is, may name the program too.
fn assignment(word: &Arg) -> Option<(String, Value)> {
    match word {
        Arg::Literal(text) => {
            let (name, value) = text.split_once('=')?;
            Some((name.to_owned(), Value::Literal(value.to_owned())))
        }
        Arg::Unknown {
            prefix,
            one_word: true,
            ..
        } => {
            let (name, _) = prefix.split_once('=')?;
            Some((name.to_owned(), Value::Unknown))
        }
        Arg::Unknown { .. } | Arg::Below { .. } | Arg::Pipe(_) => None,
    }
}

/// `sudo [NAME=VALUE]... COMMAND`, which runs it as another user with another environment.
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
        return opaque(args, "sudo options the model does not read");
    };
    let words = command(&parsed);
    if parsed.has("edit") {
        return Behavior::nothing().on_each(EffectKind::Write, &words, &Recursion::No);
    }
    let (set, words) = split_assignments(words);
    let mut children = Vec::new();
    if parsed.has("login") || parsed.has("shell") {
        children.push(Child::Opaque(
            "sudo starts a shell, which runs its startup files",
        ));
    }
    if !words.is_empty() {
        let cwd = parsed
            .values("chdir")
            .last()
            .map_or(ChildCwd::Inherit, |directory| {
                ChildCwd::Dir((*directory).clone())
            });
        children.push(Child::Command {
            argv: words,
            stdin: stdin.clone(),
            // sudo finds the command in the `secure_path` of its configuration, and gives it the
            // environment that says.
            spawn: Spawn {
                cwd,
                own_path: true,
                environment: Environment::Configured,
                set,
                ..Spawn::INHERIT
            },
        });
    } else if children.is_empty() {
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
        return opaque(args, "stdbuf options the model does not read");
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
        return opaque(args, "watch options the model does not read");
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
        arguments: Vec::new(),
        shell: Shell::Named(Dialect::Sh),
        spawn: Spawn::INHERIT,
        errexit: false,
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
        return opaque(args, "time options the model does not read");
    };
    if informational(&parsed) {
        return Behavior::nothing();
    }
    run(command(&parsed), stdin).on_each(EffectKind::Write, parsed.values("output"), &Recursion::No)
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
        return opaque(args, "strace options the model does not read");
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
        return opaque(args, "strace -ff writes files whose names hold process ids");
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
        return opaque(
            args,
            "strace runs the command differently or pipes its trace to a program",
        );
    }
    run(words, stdin).on_each(EffectKind::Write, outputs, &Recursion::No)
}

/// `setsid COMMAND`, which runs the command in a new session, in the background unless `-w`
/// waits for it.
///
/// Without `-f`, setsid forks only when it leads a process group, which the model does not know.
fn setsid(args: &[Arg], stdin: &Stream) -> Behavior {
    const OPTIONS: &[Opt] = &[
        both('c', "ctty", Takes::Nothing),
        both('f', "fork", Takes::Nothing),
        both('w', "wait", Takes::Nothing),
        both('h', "help", Takes::Nothing),
        both('V', "version", Takes::Nothing),
    ];
    let Some(parsed) = wrapper_options(args, OPTIONS) else {
        return opaque(args, "setsid options the model does not read");
    };
    if informational(&parsed) {
        return Behavior::nothing();
    }
    run(command(&parsed), stdin)
}

/// `flock FILE COMMAND` and `flock FILE -c CODE`, which open the lock file, creating it when it
/// is missing, and run the command while they hold the lock, while `flock FD` locks a
/// descriptor and runs nothing.
///
/// flock reads `-c` only after the file and runs its code with `$SHELL -c`.
fn flock(args: &[Arg], stdin: &Stream) -> Behavior {
    const OPTIONS: &[Opt] = &[
        both('s', "shared", Takes::Nothing),
        both('x', "exclusive", Takes::Nothing),
        short('e', Takes::Nothing),
        both('u', "unlock", Takes::Nothing),
        both('n', "nonblocking", Takes::Nothing).alias("nb"),
        both('w', "timeout", Takes::Value).alias("wait"),
        both('E', "conflict-exit-code", Takes::Value),
        both('o', "close", Takes::Nothing),
        both('F', "no-fork", Takes::Nothing),
        long("verbose", Takes::Nothing),
        both('h', "help", Takes::Nothing),
        both('V', "version", Takes::Nothing),
    ];
    let Some(parsed) = wrapper_options(args, OPTIONS) else {
        return opaque(args, "flock options the model does not read");
    };
    if informational(&parsed) {
        return Behavior::nothing();
    }
    let operands = command(&parsed);
    let Some((file, rest)) = operands.split_first() else {
        return Behavior::nothing();
    };
    let Some((first, arguments)) = rest.split_first() else {
        return Behavior::nothing();
    };
    let behavior = match (first.literal(), arguments) {
        (Some("-c" | "--command"), [word]) => {
            Behavior::wrapper(vec![code(word, Shell::User, Spawn::INHERIT)])
        }
        // flock refuses any other number of words after `-c`.
        (Some("-c" | "--command"), _) if arguments.iter().all(Arg::is_one_word) => {
            return Behavior::nothing();
        }
        (Some("-c" | "--command") | None, _) => {
            return opaque(args, "flock may run words the model cannot place as code");
        }
        (Some(_), _) => run(rest.to_vec(), stdin),
    };
    behavior.on_each_operation(EffectKind::Write, Operation::Open, [file])
}

/// `systemd-run COMMAND`, which starts the command in a transient unit, by default in the
/// background, with the service manager's environment and `PATH`.
fn systemd_run(args: &[Arg]) -> Behavior {
    const OPTIONS: &[Opt] = &[
        long("user", Takes::Nothing),
        long("scope", Takes::Nothing),
        both('u', "unit", Takes::Value),
        both('p', "property", Takes::Value),
        long("description", Takes::Value),
        long("slice", Takes::Value),
        long("no-block", Takes::Nothing),
        both('r', "remain-after-exit", Takes::Nothing),
        long("wait", Takes::Nothing),
        both('G', "collect", Takes::Nothing),
        both('q', "quiet", Takes::Nothing),
        both('t', "pty", Takes::Nothing),
        both('P', "pipe", Takes::Nothing),
        both('d', "same-dir", Takes::Nothing),
        long("working-directory", Takes::Value),
        both('E', "setenv", Takes::Value),
        both('h', "help", Takes::Nothing),
        VERSION,
    ];
    let Some(parsed) = wrapper_options(args, OPTIONS) else {
        return opaque(args, "systemd-run options the model does not read");
    };
    let words = command(&parsed);
    if informational(&parsed) || words.is_empty() {
        return Behavior::nothing();
    }
    // A service starts in `/` or the user's home unless told otherwise.
    let cwd = if parsed.has("same-dir") {
        ChildCwd::Inherit
    } else {
        ChildCwd::Dir(Arg::unknown())
    };
    // A service gets the service manager's environment.
    Behavior::wrapper(vec![Child::Command {
        argv: words,
        stdin: Stream::Unknown,
        spawn: Spawn {
            cwd,
            own_path: true,
            environment: Environment::Configured,
            ..Spawn::INHERIT
        },
    }])
}

/// `screen -dm COMMAND` and `screen -dmS NAME COMMAND`, which start a detached session that
/// runs the command, the only forms the model reads.
///
/// screen also runs its startup files, `/etc/screenrc` and `~/.screenrc`, which are trusted as
/// the user's own configuration, as tmux's are.
fn screen(args: &[Arg]) -> Behavior {
    // screen places its command in many ways, so the model reads only the two forms agents
    // write. With `-d`, screen takes a sole word as a session to act on, so a command has two
    // words or more. The name and the command's second word surely stay one word each, since
    // an expansion that gives none or several moves the command.
    let words = match args {
        [Arg::Literal(flag), rest @ ..] if flag == "-dm" => rest,
        [Arg::Literal(flag), name, rest @ ..] if flag == "-dmS" && name.is_one_word() => rest,
        _ => return opaque(args, "screen runs a command the model cannot place"),
    };
    match words {
        [Arg::Literal(first), second, ..] if !first.starts_with('-') && second.is_one_word() => {
            // The command's input is the session's terminal, and it runs detached.
            run(words.to_vec(), &Stream::Unknown)
        }
        _ => opaque(args, "screen runs a command the model cannot place"),
    }
}

/// `script -c CODE [FILE]`, which runs the code in a new terminal and writes what it shows to
/// FILE, `typescript` unless named.
///
/// script runs the code with `$SHELL -c`.
/// Without `-c` it starts an interactive shell, which reads its input, and after `--` it joins
/// its words into code, both of which are opaque.
fn script(args: &[Arg]) -> Behavior {
    const OPTIONS: &[Opt] = &[
        both('a', "append", Takes::Nothing),
        both('c', "command", Takes::Value),
        both('e', "return", Takes::Nothing),
        both('f', "flush", Takes::Nothing),
        both('q', "quiet", Takes::Nothing),
        both('E', "echo", Takes::Value),
        both('h', "help", Takes::Nothing),
        both('V', "version", Takes::Nothing),
    ];
    // script reads options after the file too.
    let parsed = parse(
        args,
        &Syntax {
            style: Style::Gnu,
            options: OPTIONS,
            stop_at_operand: false,
        },
    );
    if parsed.uncertain() || parsed.ended_options() {
        return opaque(args, "script options the model does not read");
    }
    if informational(&parsed) {
        return Behavior::nothing();
    }
    let operands = parsed.operands();
    let codes = parsed.values("command");
    let (Some(word), [] | [_]) = (codes.last(), operands.as_slice()) else {
        return opaque(
            args,
            "script runs an interactive shell or words the model does not read",
        );
    };
    let typescript = literal("typescript");
    let file = operands.first().copied().unwrap_or(&typescript);
    Behavior::wrapper(vec![code(word, Shell::User, Spawn::INHERIT)]).on_each_operation(
        EffectKind::Write,
        Operation::Open,
        [file],
    )
}

/// `micromux exec COMMAND`, which runs the command in place with a running session's
/// environment over its own.
///
/// micromux's other commands have no model, so the result is `None` for them.
fn micromux(args: &[Arg], stdin: &Stream) -> Option<Behavior> {
    const GLOBAL: &[Opt] = &[
        both('c', "config", Takes::Value),
        long("strict", Takes::Value),
        long("color", Takes::Value),
        both('v', "verbose", Takes::Nothing),
        both('q', "quiet", Takes::Nothing),
        long("log", Takes::Value).alias("log-level"),
        long("log-file", Takes::Value),
        long("no-pretty-json-logs", Takes::Nothing),
        long("mouse", Takes::Value),
        long("copy-on-select", Takes::Value),
        long("no-control", Takes::Nothing),
        long("proxy-port", Takes::Value),
        both('h', "help", Takes::Nothing),
        both('V', "version", Takes::Nothing),
    ];
    const EXEC: &[Opt] = &[
        both('c', "config", Takes::Value),
        long("session", Takes::Value),
        long("service", Takes::Value),
        long("if-running", Takes::Nothing),
        both('v', "verbose", Takes::Nothing),
        both('q', "quiet", Takes::Nothing),
        long("mouse", Takes::Value),
        long("copy-on-select", Takes::Value),
        long("proxy-port", Takes::Value),
        both('h', "help", Takes::Nothing),
    ];
    // A word the model cannot place may name `exec`.
    let Some(global) = wrapper_options(args, GLOBAL) else {
        return Some(opaque(args, "micromux options the model does not read"));
    };
    let words = command(&global);
    let (Some("exec"), [_, rest @ ..]) = (words.first().and_then(Arg::literal), words.as_slice())
    else {
        return None;
    };
    if informational(&global) {
        return None;
    }
    let Some(parsed) = wrapper_options(rest, EXEC) else {
        return Some(opaque(
            args,
            "micromux exec options the model does not read",
        ));
    };
    let words = command(&parsed);
    if parsed.has("help") || words.is_empty() {
        return Some(Behavior::nothing());
    }
    // The command gets the session's environment.
    let children = vec![Child::Command {
        argv: words,
        stdin: stdin.clone(),
        spawn: Spawn {
            own_path: true,
            environment: Environment::Configured,
            ..Spawn::INHERIT
        },
    }];
    Some(Behavior::wrapper(children))
}
