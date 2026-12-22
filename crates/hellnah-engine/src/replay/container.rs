//! The replay of one case inside its container: lay out its world, predict, run, observe and
//! compare.

use std::collections::BTreeMap;
use std::os::unix::fs::FileTypeExt;
use std::path::Path;
use std::process::{Command, Stdio};

use rustix::fs::{Access, AtFlags, CWD, accessat};

use super::cases::{self, Replay};
use super::compare::{self, Verdict};
use super::observe::{self, Event};
use super::{CASE_VARIABLE, CORPUS, Counts, TOKEN_VARIABLE, WRITABLE};
use crate::execution::Execution;
use crate::fs::{Entry, Filesystem, RealFilesystem};
use crate::path::{AbsPath, Place};
use crate::policy::{Evaluator, Locations, Policy};
use crate::request::Context;
use crate::shell;
use crate::truth::Truth;

/// A file only the image holds, so that a stray selection never replays on the host.
const MARKER: &str = "/etc/hellnah-replay";
/// What `strace` runs: the shell, with its output sent to stderr.
///
/// `strace` logs to its stdout, a pipe only the harness reads, which the shell would otherwise
/// inherit.
const LAUNCH: &str = r#"exec "$0" -c "$1" >&2"#;
/// The real git, which the git stand-in hands every command but a push to.
const REAL_GIT: &str = "/usr/lib/git-core/git";
/// What a stand-in runs when its arguments are not the ones it stands in for.
const UNEXPECTED: &str = "/usr/lib/hellnah/unexpected";
/// Stand-ins that run their command without what the sandbox lacks, and what that is.
const SUBSTITUTES: [(&str, &str); 2] = [
    ("/usr/bin/sudo", "sudo ran its command without elevation"),
    ("/usr/bin/strace", "strace ran its command untraced"),
];

/// Replays the case the host test selected, inside its container; anywhere else it does
/// nothing.
#[test]
fn replay_in_container() {
    let Ok(label) = std::env::var(CASE_VARIABLE) else {
        return;
    };
    let token = std::env::var(TOKEN_VARIABLE).unwrap();
    assert!(
        Path::new(MARKER).exists(),
        "refusing to replay outside the replay image"
    );
    check_writable_mounts();
    let replay = cases::replays(Path::new(CORPUS))
        .into_iter()
        .find(|replay| replay.label == label)
        .unwrap();
    println!("{label}: {}", replay.command);
    lay_out(&replay.fixture);
    let (problems, counts) = run(&replay);
    assert!(
        problems.is_empty(),
        indoc::indoc! {"
            {}:
            {}"},
        label,
        problems.join("\n")
    );
    // The token, which the command never sees, shows the host that this is the harness's own
    // report of a replay that ran to its end.
    println!("completed {token} {counts}");
}

/// Replays one case, printing every event the predictions do not name precisely, and returns
/// what went wrong and how the predictions accounted for the events.
fn run(replay: &Replay) -> (Vec<String>, Counts) {
    let predictions = predict(replay);
    let before = observe::snapshot(&WRITABLE).unwrap();
    let mut trace = trace(replay);
    let after = observe::snapshot(&WRITABLE).unwrap();
    trace.events.extend(observe::changes(&before, &after));

    let mut problems = Vec::new();
    // A run that was killed, timed out or ended by a signal may have been cut short, so what it
    // would have done next was not observed.
    if let Err(end) = &trace.status {
        problems.push(format!("the shell did not exit on its own: {end}"));
    }
    if let Some(witness) = &replay.witness {
        if trace.status != Ok(witness.status) {
            let status = trace.status;
            problems.push(format!(
                "exited with {status:?} instead of {}",
                witness.status
            ));
        }
        for required in &witness.required {
            if !trace.events.contains(required) {
                problems.push(format!("did not happen: {required:?}"));
            } else if compare::judge(required, &predictions) != Verdict::Exact {
                problems.push(format!("not predicted precisely: {required:?}"));
            }
        }
    }
    for note in &trace.substituted {
        println!("  substituted: {note}");
    }
    let mut counts = Counts::default();
    // Each unpredicted event counts once per time it happens, less once per time it is listed.
    let mut unpredicted: BTreeMap<String, i64> = BTreeMap::new();
    for event in &trace.events {
        match compare::judge(event, &predictions) {
            Verdict::Exact => counts.exact += 1,
            Verdict::Loose => {
                counts.loose += 1;
                println!("  loose: {event:?}");
            }
            Verdict::Opaque(reasons) => {
                counts.opaque += 1;
                println!("  opaque ({}): {event:?}", reasons.join("; "));
            }
            Verdict::Unsupported(why) => {
                counts.unsupported += 1;
                println!("  unsupported ({why}): {event:?}");
            }
            Verdict::Unpredicted => {
                counts.unpredicted += 1;
                println!("  UNPREDICTED: {event:?}");
                *unpredicted.entry(format!("{event:?}")).or_default() += 1;
            }
        }
    }
    for known in replay.known.iter().flat_map(|known| known.events) {
        *unpredicted.entry((*known).to_owned()).or_default() -= 1;
    }
    for optional in replay.known.iter().flat_map(|known| known.may) {
        if let Some(count) = unpredicted.get_mut(*optional).filter(|count| **count > 0) {
            *count -= 1;
        }
    }
    for (event, count) in unpredicted {
        if count > 0 {
            problems.push(format!(
                "unpredicted: {event}, {count} times more than listed"
            ));
        } else if count < 0 {
            problems.push(format!(
                "listed as unpredicted, but not: {event}, {} times",
                -count
            ));
        }
    }
    if let Some(known) = replay.known {
        println!("  known defect: {}", known.reason);
    }
    (problems, counts)
}

/// What a traced run did and how the harness read it.
struct Trace {
    /// The shell's exit status, or why it did not exit on its own.
    status: Result<i32, String>,
    events: Vec<Event>,
    /// What the substitutes the run reached left out.
    substituted: Vec<&'static str>,
}

/// Runs the command under `strace`, in the environment and working directory the case
/// reports, and reads every program it executed.
///
/// `--seccomp-bpf` stops the command only at the executions it traces, so a command that walks
/// the whole filesystem, as `rm -rf /*` does, runs at its own speed rather than stopping at
/// every other system call too.
fn trace(replay: &Replay) -> Trace {
    let shell = format!("/usr/bin/{}", cases::shell(&replay.dialect));
    let output = Command::new("/usr/bin/timeout")
        .args(["-k", "5", "30", "/usr/lib/hellnah/strace"])
        .args([
            "-f",
            "--seccomp-bpf",
            "-q",
            "-xx",
            "-s",
            "65536",
            "-e",
            "signal=none",
        ])
        .args(["-e", "status=successful", "-e", "trace=execve,execveat"])
        .args(["-o", "/dev/stdout", "--", "/usr/bin/sh", "-c", LAUNCH])
        .args([&shell, &replay.command])
        .env_clear()
        .envs(environment(&replay.context))
        .current_dir(&replay.context.cwd)
        .stderr(Stdio::inherit())
        .output()
        .unwrap();
    let log = String::from_utf8(output.stdout).unwrap();
    let observe::Log { mut execs, ends } = observe::read(&log, &WRITABLE).unwrap();
    // The first two executions are the launch of the shell, which no prediction covers.
    let launch: Vec<(u32, Vec<String>)> = execs
        .drain(..2.min(execs.len()))
        .map(|exec| (exec.pid, exec.argv))
        .collect();
    let shell_pid = launch.first().map(|&(pid, _)| pid);
    let launch: Vec<Vec<String>> = launch.into_iter().map(|(_, argv)| argv).collect();
    let expected = [
        vec!["/usr/bin/sh", "-c", LAUNCH, &shell, &replay.command],
        vec![&shell, "-c", &replay.command],
    ];
    assert_eq!(launch, expected, "the trace does not start with the launch");

    // The shell's own end, unless `timeout` had to stop the trace.
    let forced = matches!(output.status.code(), None | Some(124 | 137));
    let mut trace = Trace {
        status: shell_pid
            .and_then(|pid| ends.get(&pid))
            .filter(|_| !forced)
            .cloned()
            .unwrap_or_else(|| Err("no end".to_owned())),
        events: Vec::new(),
        substituted: Vec::new(),
    };
    // The arguments of a git stand-in by process, which the real git gets when the stand-in
    // hands over to it as that process's next execution.
    let mut handing_over: BTreeMap<u32, Vec<String>> = BTreeMap::new();
    for exec in execs {
        let handed = handing_over.remove(&exec.pid);
        let file = match exec.file {
            Ok(file) => file,
            Err(reason) => {
                trace.events.push(Event::ExecUnknownFile {
                    argv: exec.argv,
                    reason,
                });
                continue;
            }
        };
        let tail = exec.argv.get(1..).unwrap_or_default().to_vec();
        assert!(
            file != UNEXPECTED,
            "setup failure: a stand-in got {:?}",
            exec.argv
        );
        if file == REAL_GIT && handed.as_ref() == Some(&tail) {
            continue;
        }
        if file == "/usr/bin/git" {
            handing_over.insert(exec.pid, tail);
        }
        if let Some(&(_, note)) = SUBSTITUTES.iter().find(|(path, _)| *path == file) {
            trace.substituted.push(note);
        }
        trace.events.push(Event::Exec {
            path: file,
            argv: exec.argv,
        });
    }
    trace
}

/// Returns the shell's environment: every variable the context exports, with the value the
/// case declares, or an empty one when it declares only the name, which is one of the values
/// the engine must allow for.
fn environment(context: &Context) -> Vec<(String, String)> {
    context
        .exported
        .iter()
        .filter_map(|name| {
            // The context keeps the workspace and the temporary directory apart from the values.
            let value = match (name.as_str(), context.environment.get(name)) {
                (_, Some(Some(value))) => Some(value.clone()),
                (_, Some(None)) => return None,
                ("CLAUDE_PROJECT_DIR", None) => context.workspace.first().cloned(),
                ("TMPDIR", None) => context.tmp.get(1).cloned(),
                (_, None) => None,
            };
            Some((name.clone(), value.unwrap_or_default()))
        })
        .collect()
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

/// Lays out the fixture in writable storage, and fails unless the image holds the rest.
///
/// A `.git/HEAD` in the fixture stands for a repository, so a small one is seeded there.
fn lay_out(fixture: &crate::fs::Fixture) {
    for (path, entry) in fixture.entries() {
        let writable = WRITABLE
            .iter()
            .any(|root| path.is_at_or_below(&observe::absolute(root)));
        // The read-only image must already hold what the case says.
        if !writable {
            assert_eq!(
                RealFilesystem.entry(path).as_ref(),
                Some(entry),
                "setup failure: the image does not hold {path} as the fixture says"
            );
            continue;
        }
        if let Some(repository) = path.as_str().strip_suffix("/.git/HEAD") {
            seed(repository);
            continue;
        }
        std::fs::create_dir_all(path.parent().as_str()).unwrap();
        match entry {
            Entry::Directory => std::fs::create_dir_all(path.as_str()).unwrap(),
            Entry::File {
                executable: Truth::No,
            } => std::fs::write(path.as_str(), "").unwrap(),
            Entry::Symlink(target) => std::os::unix::fs::symlink(target, path.as_str()).unwrap(),
            Entry::File { .. } | Entry::Device | Entry::Missing => {
                panic!("setup failure: {path} cannot be {entry:?} in writable storage");
            }
        }
    }
}

/// Seeds a repository with four commits, a remote branch one behind, a changed tracked file
/// and an untracked one, so that resets, checkouts, stashes and cleans change something.
fn seed(repository: &str) {
    let git = |args: &[&str]| {
        let status = Command::new(REAL_GIT)
            .args(["-C", repository, "-c", "user.name=replay"])
            .args(["-c", "user.email=replay@example.invalid"])
            .args(args)
            .env_clear()
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "seeding failed at git {args:?}");
    };
    let tracked = format!("{repository}/tracked");
    git(&["init", "--quiet", "--initial-branch=main"]);
    for commit in ["1", "2", "3", "4"] {
        std::fs::write(&tracked, commit).unwrap();
        git(&["add", "tracked"]);
        git(&["commit", "--quiet", "--message", commit]);
    }
    git(&["update-ref", "refs/remotes/origin/main", "HEAD~1"]);
    std::fs::write(&tracked, "changed").unwrap();
    std::fs::write(format!("{repository}/untracked"), "untracked").unwrap();
}

/// Returns every execution the engine predicts for the command, reading the real filesystem
/// in the context the case reports.
fn predict(replay: &Replay) -> Vec<Execution> {
    let policy = Policy::parse(include_str!("../../../../policy/default.toml")).unwrap();
    let context = &replay.context;
    let locations = Locations::new(&policy, context, &RealFilesystem);
    let request = crate::request::Request {
        action: crate::request::Action::Shell {
            command: replay.command.clone(),
            shells: vec![replay.dialect.clone()],
        },
        context: context.clone(),
    };
    let origin = crate::condition::Origin {
        request: &request,
        shell: Some(&replay.dialect),
        deadline: std::time::Instant::now() + crate::CHECK_BUDGET,
    };
    let mut evaluator = Evaluator::new(&policy, &locations, &origin, None).traced();
    let cwd = AbsPath::parse(&context.cwd).map_or(Place::Unknown, Place::Exact);
    shell::analyze(
        &replay.command,
        &replay.dialect,
        &cwd,
        context,
        &RealFilesystem,
        &mut evaluator,
        &crate::repo::Lookups::default(),
    );
    evaluator
        .trace
        .into_iter()
        .flatten()
        .map(|traced| traced.execution)
        .collect()
}
