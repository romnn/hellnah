//! Command-line entry point for the `yeahnah` permission engine.
//!
//! - `yeahnah test` runs every example in the policy.
//! - `yeahnah hook claude` answers a Claude Code `PreToolUse` hook.
//!
//! A policy that fails to load is answered as `always_deny` with the error and how to repair
//! it, and an internal error or panic exits with status 2 and a message on stderr, which Claude
//! Code also treats as a deny.
//! The answer is at most 512 bytes, POSIX's smallest `PIPE_BUF`, and goes to stdout in one
//! `write`, which to a pipe writes all of it or fails, so Claude Code reads all of the answer
//! or none of it; a write that reports fewer bytes exits with status 2.
//! A crash the process cannot catch, such as an abort or a timeout, blocks the call only when
//! the hook is registered with `onFailure: "block"`.

mod claude;

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use yeahnah_engine::{Decision, Policy, RealFilesystem, Verdict};

/// Decides whether coding agents may run shell commands and file-tool calls.
#[derive(Debug, Parser)]
#[command(version)]
struct Cli {
    /// The policy: a file, or a directory whose `*.toml` files make up one policy
    /// [default: ~/.config/yeahnah]
    #[arg(long, global = true)]
    policy: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Runs every example in the policy and reports those that fail.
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
    Claude,
}

/// Claude Code reads exit status 2 as a deny and shows stderr to the agent.
const BLOCKED: u8 = 2;

fn main() -> ExitCode {
    let cli = Cli::parse();
    let home = std::env::var("HOME").ok();
    let policy_path = cli.policy.clone().or_else(|| {
        home.as_ref()
            .map(|home| Path::new(home).join(".config/yeahnah"))
    });
    match cli.command {
        Command::Test => test(policy_path.as_deref()),
        Command::Hook {
            harness: Harness::Claude,
        } => {
            let environment = claude::Environment {
                home,
                path: std::env::var("PATH").ok(),
                cdpath: std::env::var("CDPATH").ok(),
                project_dir: std::env::var("CLAUDE_PROJECT_DIR").ok(),
                tmpdir: std::env::var("TMPDIR").ok(),
                names: std::env::vars_os()
                    .map(|(name, _)| name.to_string_lossy().into_owned())
                    .collect(),
            };
            hook_claude(policy_path.as_deref(), &environment)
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
    let cannot = |path: &Path, err: std::io::Error| {
        format!("cannot read the policy at {}: {err}", path.display())
    };
    let metadata = std::fs::metadata(path).map_err(|err| cannot(path, err))?;
    let mut files = Vec::new();
    if metadata.is_dir() {
        for entry in std::fs::read_dir(path).map_err(|err| cannot(path, err))? {
            let entry = entry.map_err(|err| cannot(path, err))?;
            let is_dir = entry
                .file_type()
                .map_err(|err| cannot(&entry.path(), err))?
                .is_dir();
            if !is_dir
                && entry
                    .path()
                    .extension()
                    .is_some_and(|extension| extension == "toml")
            {
                files.push(entry.path());
            }
        }
        files.sort();
        if files.is_empty() {
            return Err(format!(
                "the policy directory {} holds no *.toml file",
                path.display()
            ));
        }
    } else {
        files.push(path.to_owned());
    }
    files
        .into_iter()
        .map(|file| {
            let text = std::fs::read_to_string(&file).map_err(|err| cannot(&file, err))?;
            Ok((file.display().to_string(), text))
        })
        .collect()
}

fn test(path: Option<&Path>) -> ExitCode {
    let policy = match load(path) {
        Ok(policy) => policy,
        Err(message) => {
            eprintln!("yeahnah: {message}");
            return ExitCode::FAILURE;
        }
    };
    let failures = policy.check_examples();
    for failure in &failures {
        println!("{failure}");
    }
    if failures.is_empty() {
        println!("every example holds");
        ExitCode::SUCCESS
    } else {
        println!("{} examples fail", failures.len());
        ExitCode::FAILURE
    }
}

fn hook_claude(path: Option<&Path>, environment: &claude::Environment) -> ExitCode {
    // A panic is reported once, below, instead of by the default hook.
    std::panic::set_hook(Box::new(|_| {}));
    let outcome = std::panic::catch_unwind(|| answer_claude(path, environment));
    let result = match outcome {
        Ok(result) => result,
        Err(payload) => {
            let message = payload
                .downcast_ref::<&str>()
                .map(|message| (*message).to_owned())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "unknown panic".to_owned());
            Err(format!("yeahnah panicked: {message}"))
        }
    };
    match result {
        Ok(None) => ExitCode::SUCCESS,
        Ok(Some(answer)) => match write_once(answer.as_bytes()) {
            Ok(written) if written == answer.len() => ExitCode::SUCCESS,
            Ok(written) => {
                eprintln!(
                    "yeahnah: wrote {written} of the answer's {} bytes; the call is blocked",
                    answer.len()
                );
                ExitCode::from(BLOCKED)
            }
            Err(err) => {
                eprintln!("yeahnah: cannot write the answer: {err}; the call is blocked");
                ExitCode::from(BLOCKED)
            }
        },
        Err(message) => {
            eprintln!("{message}; the call is blocked. Report the command that caused this.");
            ExitCode::from(BLOCKED)
        }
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

/// Decides one Claude Code payload, returning the answer to print, if any.
fn answer_claude(
    path: Option<&Path>,
    environment: &claude::Environment,
) -> Result<Option<String>, String> {
    let mut input = String::new();
    std::io::stdin()
        .read_to_string(&mut input)
        .map_err(|err| format!("yeahnah: cannot read the hook payload: {err}"))?;
    let payload: claude::Payload = serde_json::from_str(&input)
        .map_err(|err| format!("yeahnah: the hook payload is not a PreToolUse payload: {err}"))?;
    let Some(request) = claude::request(&payload, environment)? else {
        return Ok(None);
    };
    let verdict = match load(path) {
        Ok(policy) => yeahnah_engine::decide(&policy, &request, &RealFilesystem),
        // A broken policy cannot tell a hard deny from anything else, so it denies everything.
        Err(message) => Verdict {
            decision: Decision::AlwaysDeny,
            reasons: vec![format!(
                "{message}. Fix it, then run `yeahnah test` to check it."
            )],
        },
    };
    Ok(claude::answer(&verdict))
}
