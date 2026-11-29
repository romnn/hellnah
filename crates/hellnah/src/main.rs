//! Command-line entry point for the `hellnah` permission engine.
//!
//! - `hellnah test` runs every example in the policy and every case in its corpus.
//! - `hellnah hook claude` answers a Claude Code `PreToolUse` hook.
//! - `hellnah hook claude --log-only FILE` records what it would answer, and answers nothing.
//!
//! A policy that fails to load is answered as `always_deny` with the error and how to repair
//! it, and an internal error or panic exits with status 2 and a message on stderr, which Claude
//! Code also treats as a deny.
//! The answer is at most 512 bytes, POSIX's smallest `PIPE_BUF`, and goes to stdout in one
//! `write`, which to a pipe writes all of it or fails, so Claude Code reads all of the answer
//! or none of it; a write that reports fewer bytes exits with status 2.
//! A crash the process cannot catch, such as an abort or a timeout, blocks the call only when
//! the hook is registered with `onFailure: "block"`.
//!
//! In log-only mode every call goes on as if the hook were not there: it prints nothing and
//! exits with status 0, an error included, which it logs instead.

mod claude;

// musl's own allocator serializes every allocation and holds on to freed memory.
#[cfg(target_env = "musl")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use hellnah_engine::{Action, CorpusFile, Decision, Policy, RealFilesystem, Verdict};

/// Decides whether coding agents may run shell commands and file-tool calls.
#[derive(Debug, Parser)]
#[command(version)]
struct Cli {
    /// The policy: a file, or a directory whose `*.toml` files make up one policy
    /// [default: ~/.config/hellnah]
    #[arg(long, global = true)]
    policy: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Runs every example in the policy, and every case in the `corpus/` directory beside
    /// it, and reports those that fail.
    Test,
    /// Answers a harness's permission hook.
    Hook {
        #[command(subcommand)]
        harness: Harness,
    },
}

#[derive(Debug, Subcommand)]
enum Harness {
    /// Claude Code's `PreToolUse` hook: a JSON payload on stdin, the answer on stdout.
    ///
    /// Register it with `onFailure: "block"`, so that a timeout or crash blocks the call.
    Claude {
        /// Appends what each call would be answered to FILE, one JSON object per line, and
        /// answers nothing, so the session runs as if the hook were not there
        #[arg(long, value_name = "FILE")]
        log_only: Option<PathBuf>,
    },
}

/// Claude Code reads exit status 2 as a deny and shows stderr to the agent.
const BLOCKED: u8 = 2;

fn main() -> ExitCode {
    let cli = Cli::parse();
    let home = std::env::var("HOME").ok();
    let policy_path = cli.policy.clone().or_else(|| {
        home.as_ref()
            .map(|home| Path::new(home).join(".config/hellnah"))
    });
    match cli.command {
        Command::Test => test(policy_path.as_deref()),
        Command::Hook {
            harness: Harness::Claude { log_only },
        } => {
            // Claude Code keeps its shell snapshots in its configuration directory.
            let snapshots = std::env::var_os("CLAUDE_CONFIG_DIR")
                .map(PathBuf::from)
                .or_else(|| home.as_ref().map(|home| Path::new(home).join(".claude")))
                .map(|directory| directory.join("shell-snapshots"));
            let environment = hellnah_engine::Environment {
                home,
                path: std::env::var("PATH").ok(),
                cdpath: std::env::var("CDPATH").ok(),
                project_dir: std::env::var("CLAUDE_PROJECT_DIR").ok(),
                tmpdir: std::env::var("TMPDIR").ok(),
                names: std::env::vars_os()
                    .map(|(name, _)| name.to_string_lossy().into_owned())
                    .collect(),
            };
            hook_claude(
                policy_path.as_deref(),
                &environment,
                snapshots.as_deref(),
                log_only.as_deref(),
            )
        }
    }
}

/// Loads the policy, or explains how to repair it.
fn load(path: Option<&Path>) -> Result<Policy, String> {
    let Some(path) = path else {
        return Err("no policy path: HOME is not set and --policy was not given".to_owned());
    };
    let files = read_policy(path)?;
    Policy::parse_files(
        files
            .iter()
            .map(|(name, text)| (name.as_str(), text.as_str())),
    )
    .map_err(|err| format!("the policy does not load: {err}"))
}

/// Reads the policy at `path`: the file itself, or each `*.toml` file directly in the
/// directory, in sorted order, each with its path.
fn read_policy(path: &Path) -> Result<Vec<(String, String)>, String> {
    let metadata = std::fs::metadata(path).map_err(|err| cannot(path, &err))?;
    let files = if metadata.is_dir() {
        let files = toml_files(path)?;
        if files.is_empty() {
            return Err(format!(
                "the policy directory {} holds no *.toml file",
                path.display()
            ));
        }
        files
    } else {
        vec![path.to_owned()]
    };
    files
        .into_iter()
        .map(|file| {
            let text = std::fs::read_to_string(&file).map_err(|err| cannot(&file, &err))?;
            Ok((file.display().to_string(), text))
        })
        .collect()
}

fn cannot(path: &Path, err: &std::io::Error) -> String {
    format!("cannot read {}: {err}", path.display())
}

/// Returns the `*.toml` files directly in `directory`, in sorted order.
fn toml_files(directory: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(directory).map_err(|err| cannot(directory, &err))? {
        let entry = entry.map_err(|err| cannot(directory, &err))?;
        let path = entry.path();
        let is_dir = entry
            .file_type()
            .map_err(|err| cannot(&path, &err))?
            .is_dir();
        if !is_dir
            && path
                .extension()
                .is_some_and(|extension| extension == "toml")
        {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

/// Reads the corpus beside the policy at `path`: each `*.toml` file directly in `corpus/` in
/// the policy directory, or in the policy file's directory.
///
/// A policy without a `corpus` entry has no corpus. A `corpus` that is no readable directory,
/// such as a dangling link, or one that holds no `*.toml` file, is an error, so that a corpus
/// that went missing does not pass unnoticed.
fn read_corpus(path: &Path) -> Result<Vec<CorpusFile>, String> {
    let base = if path.is_dir() {
        path
    } else {
        path.parent().unwrap_or(Path::new("."))
    };
    let directory = base.join("corpus");
    match std::fs::symlink_metadata(&directory) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(cannot(&directory, &err)),
        Ok(_) => {}
    }
    let files = toml_files(&directory)?;
    if files.is_empty() {
        return Err(format!(
            "the corpus directory {} holds no *.toml file",
            directory.display()
        ));
    }
    files
        .into_iter()
        .map(|file| {
            let text = std::fs::read_to_string(&file).map_err(|err| cannot(&file, &err))?;
            CorpusFile::parse(&file.display().to_string(), &text)
                .map_err(|err| format!("the corpus does not load: {err}"))
        })
        .collect()
}

fn test(path: Option<&Path>) -> ExitCode {
    let loaded = load(path).and_then(|policy| {
        let corpus = match path {
            Some(path) => read_corpus(path)?,
            None => Vec::new(),
        };
        Ok((policy, corpus))
    });
    let (policy, corpus) = match loaded {
        Ok(loaded) => loaded,
        Err(message) => {
            eprintln!("hellnah: {message}");
            return ExitCode::FAILURE;
        }
    };
    let mut failures: Vec<String> = policy
        .check_examples()
        .iter()
        .map(ToString::to_string)
        .collect();
    let mut cases = 0;
    for file in &corpus {
        for case in file.cases() {
            cases += 1;
            let verdict = case.decide(&policy, &case.action);
            if verdict.decision != case.expect {
                let reasons = if verdict.reasons.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", verdict.reasons.join(" "))
                };
                failures.push(format!(
                    "{}:{}: {}: expected {}, got {}{reasons}",
                    file.name(),
                    case.line,
                    describe(&case.action),
                    case.expect,
                    verdict.decision
                ));
            }
        }
    }
    for failure in &failures {
        println!("{failure}");
    }
    let checked = if corpus.is_empty() {
        "the policy's examples, with no corpus beside the policy,".to_owned()
    } else {
        format!(
            "the policy's examples and {cases} corpus cases in {} files",
            corpus.len()
        )
    };
    if failures.is_empty() {
        println!("{checked} hold");
        ExitCode::SUCCESS
    } else {
        println!("{} failures in {checked}", failures.len());
        ExitCode::FAILURE
    }
}

/// Names a corpus case's action for a failure message.
fn describe(action: &Action) -> String {
    match action {
        Action::Shell { command, .. } => format!("{command:?}"),
        Action::File { access, path } => {
            format!("{} {path:?}", format!("{access:?}").to_lowercase())
        }
    }
}

fn hook_claude(
    path: Option<&Path>,
    environment: &hellnah_engine::Environment,
    snapshots: Option<&Path>,
    log_only: Option<&Path>,
) -> ExitCode {
    // A panic is reported once, below, instead of by the default hook.
    std::panic::set_hook(Box::new(|_| {}));
    let decided = std::panic::catch_unwind(|| decide_claude(path, environment, snapshots))
        .unwrap_or_else(|payload| {
            let message = payload
                .downcast_ref::<&str>()
                .map(|message| (*message).to_owned())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "unknown panic".to_owned());
            claude::Decided {
                call: None,
                outcome: Err(format!("hellnah panicked: {message}")),
            }
        });
    if let Some(log) = log_only {
        let time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        if let Some(line) = claude::log_line(&decided, time)
            && let Err(err) = append(log, &line)
        {
            eprintln!("hellnah: cannot log to {}: {err}", log.display());
        }
        return ExitCode::SUCCESS;
    }
    let answer = match decided.outcome {
        Ok(decided) => decided.and_then(|(_, verdict)| claude::answer(&verdict)),
        Err(message) => {
            eprintln!("{message}; the call is blocked. Report the command that caused this.");
            return ExitCode::from(BLOCKED);
        }
    };
    let Some(answer) = answer else {
        return ExitCode::SUCCESS;
    };
    match write_once(answer.as_bytes()) {
        Ok(written) if written == answer.len() => ExitCode::SUCCESS,
        Ok(written) => {
            eprintln!(
                "hellnah: wrote {written} of the answer's {} bytes; the call is blocked",
                answer.len()
            );
            ExitCode::from(BLOCKED)
        }
        Err(err) => {
            eprintln!("hellnah: cannot write the answer: {err}; the call is blocked");
            ExitCode::from(BLOCKED)
        }
    }
}

/// Appends a record to the log with one `write` call, so records from hooks that run at once
/// do not interleave, creating the log and its directory as needed. A short write, as on a
/// full disk, leaves a broken line.
///
/// Only its owner may read the log, since commands can hold secrets: a new one is private,
/// and an existing one must be a regular file only its owner can read, or nothing is written.
fn append(log: &Path, record: &str) -> std::io::Result<()> {
    if let Some(directory) = log.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        std::fs::create_dir_all(directory)?;
    }
    match std::fs::metadata(log) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
        Ok(metadata) if !metadata.is_file() => {
            return Err(std::io::Error::other("it is not a regular file"));
        }
        #[cfg(unix)]
        Ok(metadata)
            if std::os::unix::fs::PermissionsExt::mode(&metadata.permissions()) & 0o077 != 0 =>
        {
            return Err(std::io::Error::other(
                "others can read it; log to a new file instead",
            ));
        }
        Ok(_) => {}
    }
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options.open(log)?.write(record.as_bytes())?;
    if written == record.len() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "wrote {written} of the record's {} bytes",
            record.len()
        )))
    }
}

/// Writes bytes to stdout with one `write` call, returning how many it wrote.
///
/// Rust's stdout buffers lines and retries a short write, so the call goes to a duplicate of
/// its descriptor instead.
fn write_once(bytes: &[u8]) -> std::io::Result<usize> {
    let mut file = std::fs::File::from(stdout_handle()?);
    file.write(bytes)
}

#[cfg(unix)]
fn stdout_handle() -> std::io::Result<std::os::fd::OwnedFd> {
    std::os::fd::AsFd::as_fd(&std::io::stdout()).try_clone_to_owned()
}

#[cfg(windows)]
fn stdout_handle() -> std::io::Result<std::os::windows::io::OwnedHandle> {
    std::os::windows::io::AsHandle::as_handle(&std::io::stdout()).try_clone_to_owned()
}

/// Decides one Claude Code payload.
fn decide_claude(
    path: Option<&Path>,
    environment: &hellnah_engine::Environment,
    snapshots: Option<&Path>,
) -> claude::Decided {
    let mut input = String::new();
    let payload = std::io::stdin()
        .read_to_string(&mut input)
        .map_err(|err| format!("hellnah: cannot read the hook payload: {err}"))
        .and_then(|_| {
            serde_json::from_str::<claude::Payload>(&input).map_err(|err| {
                format!("hellnah: the hook payload is not a PreToolUse payload: {err}")
            })
        });
    let payload = match payload {
        Ok(payload) => payload,
        Err(message) => {
            return claude::Decided {
                call: None,
                outcome: Err(message),
            };
        }
    };
    let outcome = claude::request(&payload, environment, snapshots).map(|request| {
        request.map(|request| {
            let verdict = match load(path) {
                Ok(policy) => hellnah_engine::decide(&policy, &request, &RealFilesystem),
                // A broken policy cannot tell a hard deny from anything else, so it denies
                // everything.
                Err(message) => Verdict {
                    decision: Decision::AlwaysDeny,
                    reasons: vec![format!(
                        "{message}. Fix it, then run `hellnah test` to check it."
                    )],
                },
            };
            (request, verdict)
        })
    });
    claude::Decided {
        call: Some(claude::Call::of(&payload, &input)),
        outcome,
    }
}
