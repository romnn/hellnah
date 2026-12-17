//! Replays shell commands in an offline container and checks that the engine predicted every
//! execution and lasting file change they cause.
//!
//! The host test builds the image in `replay/` and starts one container per case and dialect,
//! which runs this test binary again.
//! Inside, it lays out the case's files, records the engine's predictions against that real
//! filesystem, runs the command under `strace`, and compares what happened with what was
//! predicted.
//! A command never runs on the host, and the host test runs only in nextest's `integration` and
//! `ci` profiles, as `task test:integration` runs it, so neither `task test` nor plain
//! `cargo test` starts a container.
#![cfg(target_os = "linux")]

mod cases;
mod compare;
mod container;
mod observe;

use std::collections::BTreeMap;
use std::fmt;
use std::hash::{BuildHasher, RandomState};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

use cases::Replay;

const IMAGE: &str = "hellnah-effects";
/// Selects the replay a container runs, by its label.
const CASE_VARIABLE: &str = "HELLNAH_REPLAY_CASE";
/// Carries the token a container ends its report with.
const TOKEN_VARIABLE: &str = "HELLNAH_REPLAY_TOKEN";
/// Where a container finds the corpus.
const CORPUS: &str = "/corpus";
const UID: &str = "65534";
/// Every mount the replay can write to, which the snapshots cover; the image itself is
/// read-only, and the container has no `/dev/shm`.
const WRITABLE: [&str; 5] = ["/w", "/outside", "/tmp", "/h", "/dev/mqueue"];
/// How many containers run at once.
const WORKERS: usize = 8;

/// How the predictions accounted for the events of one replay or more.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Counts {
    exact: usize,
    loose: usize,
    opaque: usize,
    unsupported: usize,
    unpredicted: usize,
}

impl Counts {
    /// Reads the counts from the report line a container ends with.
    fn parse(line: &str) -> Option<Self> {
        let mut counts = Self::default();
        for pair in line.split_whitespace() {
            let (name, value) = pair.split_once('=')?;
            let value = value.parse().ok()?;
            match name {
                "exact" => counts.exact = value,
                "loose" => counts.loose = value,
                "opaque" => counts.opaque = value,
                "unsupported" => counts.unsupported = value,
                "unpredicted" => counts.unpredicted = value,
                _ => return None,
            }
        }
        Some(counts)
    }

    fn add(&mut self, other: Self) {
        self.exact += other.exact;
        self.loose += other.loose;
        self.opaque += other.opaque;
        self.unsupported += other.unsupported;
        self.unpredicted += other.unpredicted;
    }
}

impl fmt::Display for Counts {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            exact,
            loose,
            opaque,
            unsupported,
            unpredicted,
        } = self;
        write!(
            formatter,
            "exact={exact} loose={loose} opaque={opaque} unsupported={unsupported} \
             unpredicted={unpredicted}"
        )
    }
}

/// What came of one replay.
enum Outcome {
    Skipped(String),
    /// How the predictions accounted for its events, or `None` when it failed.
    Ran(Option<Counts>),
}

/// The replay itself, which needs docker and minutes, so only nextest's `integration` and `ci`
/// profiles run it.
mod integration_tests {
    use std::collections::BTreeSet;
    use std::process::Command;

    use super::{CORPUS, IMAGE, cases, in_parallel, launch, run, summarize};

    /// Replays every case in each of its dialects, each in a fresh container, and fails on any
    /// effect the engine did not predict or any observation that broke.
    #[test]
    fn replayed_effects_were_predicted() {
        // Plain `cargo test` knows no nextest profile, so the replay leaves it alone and runs only
        // under nextest, whose default profile filters it out.
        if std::env::var_os("NEXTEST").is_none() {
            eprintln!(
                "skipped: the effect replay runs under nextest; `task test:integration` runs it"
            );
            return;
        }
        let context = concat!(env!("CARGO_MANIFEST_DIR"), "/replay");
        let build = run(Command::new("docker").args(["build", "--quiet", "--tag", IMAGE, context]));
        assert!(build.status.success(), "the image did not build");
        let corpus =
            std::fs::canonicalize(concat!(env!("CARGO_MANIFEST_DIR"), "/../../policy/corpus"))
                .unwrap();
        let replays = cases::replays(&corpus);
        let labels: BTreeSet<&str> = replays.iter().map(|replay| replay.label.as_str()).collect();
        assert_eq!(labels.len(), replays.len(), "two replays share a label");
        let mounts = [
            format!(
                "--volume={}:/harness:ro",
                std::env::current_exe().unwrap().display()
            ),
            format!("--volume={}:{CORPUS}:ro", corpus.display()),
        ];
        let outcomes = in_parallel(&replays, |replay| launch(replay, &mounts));
        summarize(&replays, &outcomes);
    }
}

/// Runs one replay in its container and reads what came of it.
fn launch(replay: &Replay, mounts: &[String]) -> Outcome {
    if let Some(reason) = replay.skip {
        return Outcome::Skipped(reason.to_owned());
    }
    let token = format!("{:016x}", RandomState::new().hash_one(&replay.label));
    let output = Command::new("timeout")
        .args(["120", "docker", "run", "--rm"])
        .args(isolation())
        .arg(format!("--env={CASE_VARIABLE}={}", replay.label))
        .arg(format!("--env={TOKEN_VARIABLE}={token}"))
        .args(mounts)
        .args([
            IMAGE,
            "/harness",
            "--exact",
            "replay::container::replay_in_container",
        ])
        .arg("--nocapture")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    print!("{stdout}{}", String::from_utf8_lossy(&output.stderr));
    // Only the harness knows the token, so the report is its own, whatever the replay printed.
    let report = format!("completed {token} ");
    let counts = stdout
        .lines()
        .find_map(|line| line.strip_prefix(&report))
        .and_then(Counts::parse);
    Outcome::Ran(counts.filter(|_| output.status.success()))
}

/// Runs `work` on every replay, a few at a time, and returns the outcomes in order.
fn in_parallel(replays: &[Replay], work: impl Fn(&Replay) -> Outcome + Sync) -> Vec<Outcome> {
    let next = AtomicUsize::new(0);
    // Each worker keeps its own outcomes, merged once every worker is done.
    let mut outcomes: BTreeMap<String, Outcome> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..WORKERS)
            .map(|_| {
                scope.spawn(|| {
                    let mut done = Vec::new();
                    while let Some(replay) = replays.get(next.fetch_add(1, Ordering::Relaxed)) {
                        done.push((replay.label.clone(), work(replay)));
                    }
                    done
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|worker| worker.join().unwrap())
            .collect()
    });
    replays
        .iter()
        .map(|replay| outcomes.remove(&replay.label).unwrap())
        .collect()
}

/// Prints the counts per corpus file, every skipped replay with its reason, and fails on any
/// replay that failed.
fn summarize(replays: &[Replay], outcomes: &[Outcome]) {
    let mut files: BTreeMap<&str, (usize, usize, Counts)> = BTreeMap::new();
    let mut failed = Vec::new();
    println!("\nskipped replays:");
    for (replay, outcome) in replays.iter().zip(outcomes) {
        let file = replay.label.split([':', ' ']).next().unwrap_or_default();
        let (ran, skipped, counts) = files.entry(file).or_default();
        match outcome {
            Outcome::Skipped(reason) => {
                *skipped += 1;
                println!("  {}: {reason}", replay.label);
            }
            Outcome::Ran(Some(replayed)) => {
                *ran += 1;
                counts.add(*replayed);
            }
            Outcome::Ran(None) => {
                *ran += 1;
                failed.push(replay.label.as_str());
            }
        }
    }
    println!("\nevents per file:");
    for (file, (ran, skipped, counts)) in &files {
        println!("  {file}: {ran} replayed, {skipped} skipped, {counts}");
    }
    assert!(
        failed.is_empty(),
        indoc::indoc! {"
        failed replays:
        {}"},
        failed.join("\n")
    );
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
    for directory in ["/w", "/outside", "/h"] {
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
