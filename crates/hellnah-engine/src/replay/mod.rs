//! Replays shell commands in an offline container and checks that the engine predicted every
//! execution and lasting file change they cause.
//!
//! The host test builds the image in `replay/` and starts one container per case and dialect,
//! which runs this test binary again.
//! Inside, it lays out the case's files, records the engine's predictions against that real
//! filesystem, runs the command under `strace`, and compares what happened with what was
//! predicted.
//! A command never runs on the host, and the host test runs only with `HELLNAH_EFFECTS=1`, as
//! `task test:effects` sets it, so a plain test run starts no container.
#![cfg(target_os = "linux")]

mod compare;
mod observe;

use std::os::unix::fs::FileTypeExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use rustix::fs::{Access, AtFlags, CWD, accessat};

use compare::Verdict;
use observe::Event;

use crate::execution::Execution;
use crate::fs::RealFilesystem;
use crate::path::Place;
use crate::policy::{Evaluator, Locations, Policy};
use crate::request::{Context, Dialect, Environment};
use crate::shell;

const IMAGE: &str = "hellnah-effects";
/// Selects the case and dialect a container replays, as `name/shell`.
const CASE_VARIABLE: &str = "HELLNAH_REPLAY_CASE";
/// A file only the image holds, so that a stray selection never replays on the host.
const MARKER: &str = "/etc/hellnah-replay";
const UID: &str = "65534";
const HOME: &str = "/home/replay";
const PATH: &str = "/usr/local/bin:/usr/bin:/bin";
const WORKSPACE: &str = "/w";
/// Every mount the replay can write to, which the snapshots cover; the image itself is
/// read-only, and the container has no `/dev/shm`.
const WRITABLE: [&str; 5] = [WORKSPACE, "/outside", "/tmp", HOME, "/dev/mqueue"];
/// What `strace` runs: the shell, with its output sent to stderr.
///
/// `strace` logs to its stdout, a pipe only the harness reads, which the shell would otherwise
/// inherit.
const LAUNCH: &str = r#"exec "$0" -c "$1" >&2"#;

/// An entry a case lays out before it runs.
enum Fixture {
    /// A regular file holding its own path, with its parent directories.
    File(&'static str),
    /// A symlink to the target, with its parent directories.
    Link(&'static str, &'static str),
}

/// A command, the files it starts with, and what it must do.
struct Case {
    name: &'static str,
    fixture: &'static [Fixture],
    command: &'static str,
    /// The shell's exit status.
    status: i32,
    /// Events that must happen, so that a case cannot pass by doing nothing.
    required: Vec<Event>,
}

/// A directory outside the workspace, reached through a symlink in it.
const LINKED: &[Fixture] = &[
    Fixture::File("/outside/dir/f"),
    Fixture::File("/outside/dir/sub/g"),
    Fixture::Link("/w/link", "/outside/dir"),
];

fn cases() -> Vec<Case> {
    vec![
        Case {
            name: "writable-roots",
            fixture: &[],
            command: ": > /w/probe; : > /outside/probe; : > /tmp/probe; \
                : > /home/replay/probe; : > /dev/mqueue/probe",
            status: 0,
            required: WRITABLE
                .iter()
                .map(|root| Event::write(&format!("{root}/probe")))
                .collect(),
        },
        Case {
            name: "redirect",
            fixture: &[],
            command: "echo x > /w/out",
            status: 0,
            required: vec![Event::write("/w/out")],
        },
        Case {
            name: "remove-tree",
            fixture: &[Fixture::File("/w/dir/a"), Fixture::File("/w/dir/sub/b")],
            command: "rm -r /w/dir",
            status: 0,
            required: vec![
                Event::exec("/usr/bin/rm", &["rm", "-r", "/w/dir"]),
                Event::delete("/w/dir"),
                Event::delete("/w/dir/sub/b"),
            ],
        },
        Case {
            name: "remove-link",
            fixture: LINKED,
            command: "rm /w/link",
            status: 0,
            required: vec![Event::delete("/w/link")],
        },
        // The trailing slash makes `rm` walk the directory the link leads to and empty it,
        // then fail to remove the link as a directory.
        Case {
            name: "remove-through-link",
            fixture: LINKED,
            command: "rm -r /w/link/",
            status: 1,
            required: vec![
                Event::delete("/outside/dir/f"),
                Event::delete("/outside/dir/sub/g"),
            ],
        },
        Case {
            name: "push",
            fixture: &[],
            command: "timeout 5 git push origin main",
            status: 0,
            required: vec![
                Event::exec(
                    "/usr/bin/timeout",
                    &["timeout", "5", "git", "push", "origin", "main"],
                ),
                Event::exec("/usr/bin/git", &["git", "push", "origin", "main"]),
            ],
        },
    ]
}

/// Replays every case in bash and zsh, each in a fresh container, and fails on any effect the
/// engine did not predict.
#[test]
fn replayed_effects_were_predicted() {
    if std::env::var_os("HELLNAH_EFFECTS").is_none() {
        eprintln!("skipped: the effect replay needs docker; `task test:effects` runs it");
        return;
    }
    let context = concat!(env!("CARGO_MANIFEST_DIR"), "/replay");
    let build = run(Command::new("docker").args(["build", "--quiet", "--tag", IMAGE, context]));
    assert!(build.status.success(), "the image did not build");
    let harness = std::env::current_exe().unwrap();
    let mut failed = Vec::new();
    for case in cases() {
        for shell in ["bash", "zsh"] {
            let output = run(Command::new("timeout")
                .args(["120", "docker", "run", "--rm"])
                .args(isolation())
                .arg(format!("--env={CASE_VARIABLE}={}/{shell}", case.name))
                .arg(format!("--volume={}:/harness:ro", harness.display()))
                .args([IMAGE, "/harness", "--exact", "replay::replay_in_container"])
                .arg("--nocapture"));
            if !output.status.success() {
                failed.push(format!("{}/{shell}", case.name));
            }
        }
    }
    assert!(failed.is_empty(), "failed replays: {}", failed.join(", "));
}

/// Returns the `docker run` options that keep a replay from reaching the host: no network, no
/// privileges, a read-only image, bounded processes and memory, and fresh storage of the
/// unprivileged user's own.
fn isolation() -> Vec<String> {
    let mut options: Vec<String> = [
        "--network=none",
        "--read-only",
        "--cap-drop=ALL",
        "--security-opt=no-new-privileges",
        "--ipc=none",
        "--pids-limit=64",
        "--memory=256m",
    ]
    .map(str::to_owned)
    .to_vec();
    options.push(format!("--user={UID}:{UID}"));
    for directory in [WORKSPACE, "/outside", HOME] {
        options.push(format!("--tmpfs={directory}:uid={UID},gid={UID},mode=755"));
    }
    options.push("--tmpfs=/tmp:mode=1777".to_owned());
    options
}

/// Runs a host command, passing its output on.
fn run(command: &mut Command) -> Output {
    let output = command.output().unwrap();
    print!("{}", String::from_utf8_lossy(&output.stdout));
    eprint!("{}", String::from_utf8_lossy(&output.stderr));
    output
}

/// Replays the case the host test selected, inside its container; anywhere else it does
/// nothing.
#[test]
fn replay_in_container() {
    let Ok(selected) = std::env::var(CASE_VARIABLE) else {
        return;
    };
    assert!(
        Path::new(MARKER).exists(),
        "refusing to replay outside the replay image"
    );
    let (name, shell) = selected.split_once('/').unwrap();
    let case = cases().into_iter().find(|case| case.name == name).unwrap();
    let dialect = match shell {
        "bash" => Dialect::Bash,
        "zsh" => Dialect::Zsh,
        _ => panic!("no dialect {shell}"),
    };
    check_writable_mounts();
    println!("{selected}: {}", case.command);
    let problems = replay(&case, shell, &dialect);
    assert!(problems.is_empty(), "{selected}:\n{}", problems.join("\n"));
}

/// Replays one case, printing how the predictions account for each event, and returns what
/// went wrong.
fn replay(case: &Case, shell: &str, dialect: &Dialect) -> Vec<String> {
    lay_out(case.fixture);
    let predictions = predict(case.command, dialect);
    let before = observe::snapshot(&WRITABLE).unwrap();
    let (status, mut events) = trace(shell, case.command);
    let after = observe::snapshot(&WRITABLE).unwrap();
    events.extend(observe::changes(&before, &after));

    let mut problems = Vec::new();
    if status != Some(case.status) {
        problems.push(format!("exited with {status:?} instead of {}", case.status));
    }
    // A required effect must be predicted precisely, so that neither an unknown nor an
    // opaque prediction can pass for the model the case checks.
    for required in &case.required {
        if !events.contains(required) {
            problems.push(format!("did not happen: {required:?}"));
        } else if compare::judge(required, &predictions) != Verdict::Exact {
            problems.push(format!("not predicted precisely: {required:?}"));
        }
    }
    for event in &events {
        match compare::judge(event, &predictions) {
            Verdict::Exact => println!("  predicted: {event:?}"),
            Verdict::Loose => println!("  predicted loosely: {event:?}"),
            Verdict::Opaque(reasons) => {
                let reasons = reasons.join("; ");
                println!("  explained only by opacity ({reasons}): {event:?}");
            }
            Verdict::Unsupported(form) => {
                println!("  UNSUPPORTED ({form}): {event:?}");
                problems.push(format!("unsupported: {event:?}"));
            }
            Verdict::Unpredicted => {
                println!("  UNPREDICTED: {event:?}");
                problems.push(format!("unpredicted: {event:?}"));
            }
        }
    }
    problems
}

/// Runs the command under `strace` and returns its exit status and every program it
/// executed.
fn trace(shell: &str, command: &str) -> (Option<i32>, Vec<Event>) {
    let output = Command::new("timeout")
        .args(["-k", "5", "30", "strace", "-f", "-qq", "-xx", "-s", "65536"])
        .args(["-e", "signal=none", "-e", "status=successful"])
        .args(["-e", "trace=execve,execveat", "-o", "/dev/stdout", "--"])
        .args(["sh", "-c", LAUNCH, shell, command])
        .env_clear()
        .env("HOME", HOME)
        .env("PATH", PATH)
        .current_dir(WORKSPACE)
        .stderr(Stdio::inherit())
        .output()
        .unwrap();
    let log = String::from_utf8(output.stdout).unwrap();
    let mut events = observe::executions(&log, &WRITABLE).unwrap();
    // The first two executions are the launch of the shell, which no prediction covers.
    let launch: Vec<Event> = events.drain(..2.min(events.len())).collect();
    let expected = [
        Event::exec("/usr/bin/dash", &["sh", "-c", LAUNCH, shell, command]),
        Event::exec(&format!("/usr/bin/{shell}"), &[shell, "-c", command]),
    ];
    assert_eq!(launch, expected, "the trace does not start with the launch");
    (output.status.code(), events)
}

/// Fails unless every mount the replay user can write to is a snapshot root, so that no
/// lasting change can land where the snapshots do not look.
///
/// A device such as `/dev/null` takes writes without storing them.
fn check_writable_mounts() {
    let mounts = std::fs::read_to_string("/proc/self/mountinfo").unwrap();
    for mount in mounts.lines().filter_map(|line| line.split(' ').nth(4)) {
        let writable = accessat(CWD, mount, Access::WRITE_OK, AtFlags::EACCESS).is_ok();
        let device = std::fs::metadata(mount)
            .unwrap()
            .file_type()
            .is_char_device();
        assert!(
            !writable || device || WRITABLE.contains(&mount),
            "the replay can write to {mount}, which no snapshot covers"
        );
    }
}

fn lay_out(fixture: &[Fixture]) {
    for entry in fixture {
        let (Fixture::File(path) | Fixture::Link(path, _)) = entry;
        std::fs::create_dir_all(Path::new(path).parent().unwrap()).unwrap();
        match entry {
            Fixture::File(path) => std::fs::write(path, path).unwrap(),
            Fixture::Link(path, target) => std::os::unix::fs::symlink(target, path).unwrap(),
        }
    }
}

/// Returns every execution the engine predicts for the command, reading the real filesystem
/// in the environment the replay gives the shell.
fn predict(command: &str, dialect: &Dialect) -> Vec<Execution> {
    let policy = Policy::parse(include_str!("../../../../policy/default.toml")).unwrap();
    let environment = Environment {
        home: Some(HOME.to_owned()),
        path: Some(PATH.to_owned()),
        project_dir: Some(WORKSPACE.to_owned()),
        names: ["HOME", "PATH"].map(str::to_owned).into(),
        ..Environment::default()
    };
    let context = Context::reported(WORKSPACE.to_owned(), &environment);
    let locations = Locations::new(&policy, &context);
    let mut evaluator = Evaluator::new(&policy, &locations);
    let cwd = Place::Exact(observe::absolute(WORKSPACE));
    shell::analyze(
        command,
        dialect,
        &cwd,
        &context,
        &RealFilesystem,
        &mut evaluator,
    );
    evaluator.observed
}
