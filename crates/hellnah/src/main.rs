//! Command-line entry point for the `hellnah` permission engine.
//!
//! - `hellnah test` runs every example in the policy and every case in its corpus.
//! - `hellnah hook HARNESS` answers one tool call of Claude Code, Codex, agy, OpenCode or pi,
//!   or in log-only mode, which the policy's `[settings]` choose, records what it would answer
//!   and lets the call go on as if the hook were not there.
//!
//! Every harness shares one driver: it reads the payload, decides each request the call makes,
//! and answers for the strictest of them in the harness's own terms, which each harness's module
//! owns.
//! The hook decides in a child process of itself, to which it relays the payload, which prints
//! its mode, read from the settings before the call, and then its outcome, and the hook alone
//! writes the harness's answer. An error, a panic, a crash, a payload longer than 16 MiB, an
//! outcome the hook cannot read, and no outcome within 5 seconds are each a deny in the
//! harness's own terms, or once the mode is log-only, the answer that lets the call go on. A policy that fails to load is answered as
//! `deny` with the error and how to repair it, except for a tool hellnah has no opinion
//! on.
//! The answer is at most 512 bytes, POSIX's smallest `PIPE_BUF`, and goes to stdout in one
//! `write`, which to a pipe writes all of it or fails, so the harness reads all of the answer
//! or none of it; a write that reports fewer bytes exits with status 2.
//! A binary that cannot run and a hook timeout no longer than the deadline are the harness's to
//! handle: Claude Code blocks the call only when the hook is registered with
//! `onFailure: "block"`, and Codex lets it run.
//!
//! In log-only mode every call goes on as if the hook were not there: it exits with status 0,
//! an error included, which it logs instead, and prints nothing, except the `defer` answer the
//! OpenCode and pi shims need to let the call through. While the settings name a log, the
//! decision appends every call to it, and only it does: once the hook has answered from its
//! outcome, or, for a call the hook gave up on, when it ends, with how far it got by then. A
//! record that cannot be written is reported on stderr, and the decision stands.

mod agy;
mod bridge;
mod claude;
mod codex;

// musl's own allocator serializes every allocation and holds on to freed memory.
#[cfg(target_env = "musl")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand, ValueEnum};
use hellnah_engine::{
    Action, Context, CorpusFile, Decision, Dialect, Environment, Mode, Policy, PolicyFiles,
    REPORTED, RealFilesystem, Reason, Request, Settings, Verdict,
};
use serde_json::json;

/// Decides whether coding agents may run shell commands and file-tool calls.
#[derive(Debug, Parser)]
#[command(version)]
struct Cli {
    /// The policy: a file, or a directory whose `*.toml` files make up one policy
    /// [default: ~/.config/hellnah, or on Unix `HELLNAH_POLICY` under a temporary HOME]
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
    /// Prints what the policy answers for a shell command and why: each program the command
    /// runs, with its facts and the files it touches, and how far it reached each rule.
    Explain {
        /// The shell command, as the agent would write it
        command: String,
        /// The harness whose shells read the command
        #[arg(long, value_enum, default_value = "claude")]
        harness: Harness,
        /// The working directory [default: the current one]
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// The workspace root [default: the working directory]
        #[arg(long)]
        workspace: Option<PathBuf>,
    },
    /// Lists every name and predicate a rule's `when` may use, with its type and the calls or
    /// rules that provide it.
    Reference {
        /// Only the names every call has and this program's, such as `git`
        program: Option<String>,
    },
    /// Decides each call a log records again with the policy, and lists those whose decision
    /// changed. Exits with 1 when any did, and with 2 when it cannot compare: the policy does
    /// not load, the log cannot be read, or no call in it can be decided again.
    Replay {
        /// The log, as the policy's `log` setting names it
        log: PathBuf,
    },
    /// Answers a harness's permission hook: a JSON payload on stdin, the answer on stdout.
    Hook {
        /// The harness that runs the hook
        harness: Harness,
        /// Replaced by `mode` and `log` in the policy's `[settings]`: the hook denies every
        /// call that registers it, saying so
        #[arg(long, value_name = "FILE", hide = true)]
        log_only: Option<PathBuf>,
        /// Decides the call itself, as the child process the hook supervises, given when the
        /// hook started, in milliseconds since the Unix epoch
        #[arg(long, hide = true, value_name = "MS")]
        decide: Option<u64>,
    },
}

/// A harness whose hook `hellnah hook` answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(crate) enum Harness {
    /// Claude Code's `PreToolUse` hook; register it with `onFailure: "block"`
    Claude,
    /// Codex's `PreToolUse` hook, which can deny but neither ask nor allow
    Codex,
    /// agy's `PreToolUse` hook, registered in its global hooks file
    Agy,
    /// The OpenCode plugin in `integrations/opencode`
    Opencode,
    /// The pi extension in `integrations/pi`
    Pi,
}

impl Harness {
    /// Returns the name `hellnah hook` takes for the harness.
    const fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Agy => "agy",
            Self::Opencode => "opencode",
            Self::Pi => "pi",
        }
    }
}

/// Prints `hellnah reference`, one name a line, in columns.
fn reference(program: Option<&str>) -> ExitCode {
    let lines = hellnah_engine::reference(program);
    let name = lines.iter().map(|line| line.name.chars().count()).max();
    let kind = lines.iter().map(|line| line.kind.chars().count()).max();
    let (name, kind) = (name.unwrap_or_default(), kind.unwrap_or_default());
    let mut out = std::io::stdout().lock();
    for line in &lines {
        if writeln!(
            out,
            "{:name$}  {:kind$}  {}",
            line.name, line.kind, line.providers
        )
        .is_err()
        {
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

/// Every harness reads exit status 2 as a block: Claude Code, Codex and agy show stderr to the
/// agent, and the OpenCode and pi shims block on any status but 0.
const BLOCKED: u8 = 2;

fn main() -> ExitCode {
    let cli = Cli::parse();
    let home = std::env::var("HOME").ok();
    // The supervising hook looks nothing up, so that no lookup can hold it past its deadline.
    let policy = || policy_path(cli.policy.clone(), home.as_deref());
    match &cli.command {
        Command::Test => test(policy().as_deref().map_err(String::as_str)),
        Command::Explain {
            command,
            harness,
            cwd,
            workspace,
        } => explain(
            policy().as_deref().map_err(String::as_str),
            command,
            *harness,
            cwd.as_deref(),
            workspace.as_deref(),
            home,
        ),
        Command::Replay { log } => replay(policy().as_deref().map_err(String::as_str), log),
        Command::Reference { program } => reference(program.as_deref()),
        Command::Hook {
            harness,
            log_only,
            decide: None,
        } => match log_only {
            Some(_) => deny(
                *harness,
                &format!(
                    "`--log-only` is gone: register `hellnah hook {name}`, and in the policy set \
                     `log` under [settings] and `mode = \"log_only\"` under [settings.{name}]",
                    name = harness.name()
                ),
            ),
            None => supervise(*harness, cli.policy.as_deref()),
        },
        Command::Hook {
            harness,
            decide: Some(started),
            ..
        } => {
            // The hook does not stop a decision it gave up on, which logs what it got to and
            // then ends; this bounds one that never would, from before anything it looks up.
            let watchdog = std::thread::Builder::new().spawn(|| {
                std::thread::sleep(LIFETIME);
                std::process::exit(i32::from(BLOCKED));
            });
            if watchdog.is_err() {
                return ExitCode::from(BLOCKED);
            }
            let steps = Steps::new(*started);
            // The checks' time starts with the hook, so finding the policy and loading it
            // cannot push them past the hook's own deadline.
            let deadline = std::time::Instant::now() + hellnah_engine::CHECK_BUDGET;
            let harness = *harness;
            let project_dir = match harness {
                Harness::Claude => std::env::var("CLAUDE_PROJECT_DIR").ok(),
                // Codex starts its hooks in the session's directory, which the model cannot
                // move; the payload's `cwd` follows the call's `workdir` instead.
                Harness::Codex => std::env::current_dir()
                    .ok()
                    .map(|directory| directory.display().to_string()),
                // Their payloads carry the workspace roots.
                Harness::Agy | Harness::Opencode | Harness::Pi => None,
            };
            let policy = policy();
            let environment = Environment {
                home: home.clone(),
                path: std::env::var("PATH").ok(),
                cdpath: std::env::var("CDPATH").ok(),
                project_dir,
                tmpdir: std::env::var("TMPDIR").ok(),
                values: reported_values(),
                names: std::env::vars_os()
                    .map(|(name, _)| name.to_string_lossy().into_owned())
                    .collect(),
            };
            hook(
                harness,
                policy.as_deref().map_err(String::as_str),
                &environment,
                deadline,
                steps,
            )
        }
    }
}

/// Returns the values of the variables of [`REPORTED`] that are set to text.
fn reported_values() -> BTreeMap<String, String> {
    REPORTED
        .iter()
        .filter_map(|name| Some(((*name).to_owned(), std::env::var(name).ok()?)))
        .collect()
}

/// Returns where the policy is: `--policy`, or else `HELLNAH_POLICY` unless it is empty, when
/// `HOME` is unset or a temporary one, or else `~/.config/hellnah`.
///
/// The variable is for a run with a temporary `HOME`, which then never decides the policy, so
/// an agent cannot plant one there. In a session with the account's own `HOME` it is ignored,
/// since a harness may let a project set variables for its hooks, but not `HOME`. It must be
/// absolute, since a hook may run in a directory the agent writes to.
fn policy_path(flag: Option<PathBuf>, home: Option<&str>) -> Result<PathBuf, String> {
    if let Some(path) = flag {
        return Ok(path);
    }
    if let Some(named) = temporary_home_policy() {
        let path = PathBuf::from(named);
        return if path.is_absolute() {
            Ok(path)
        } else {
            Err(format!(
                "HELLNAH_POLICY is {}, which is not an absolute path",
                path.display()
            ))
        };
    }
    home.map(|home| Path::new(home).join(".config/hellnah"))
        .ok_or_else(|| {
            "no policy path: HOME is not set, and neither --policy nor HELLNAH_POLICY names one"
                .to_owned()
        })
}

/// Returns `HELLNAH_POLICY` unless it is empty, when `HOME` is unset or a directory other than
/// the account's own home in the user database. A home that cannot be told apart, because the
/// lookup fails or a path does not resolve, counts as the account's. Windows has no user database
/// to tell a temporary home apart, so there the variable is ignored.
fn temporary_home_policy() -> Option<std::ffi::OsString> {
    cfg_select! {
        unix => {
            let named = std::env::var_os("HELLNAH_POLICY").filter(|named| !named.is_empty())?;
            let Some(home) = std::env::var_os("HOME") else {
                return Some(named);
            };
            let home = Path::new(&home);
            let Ok(Some(account)) = nix::unistd::User::from_uid(nix::unistd::getuid()) else {
                return None;
            };
            let temporary = home != account.dir
                && matches!(
                    (home.canonicalize(), account.dir.canonicalize()),
                    (Ok(home), Ok(account)) if home != account
                );
            temporary.then_some(named)
        }
        _ => None,
    }
}

/// Loads the policy, or explains how to repair it.
fn load(path: Result<&Path, &str>) -> Result<Policy, String> {
    parsed(path)?.compile().map_err(|err| not_loaded(&err))
}

/// Reads and parses the policy's files and checks their settings, or explains how to repair
/// them.
fn parsed(path: Result<&Path, &str>) -> Result<PolicyFiles, String> {
    let files = read_policy(path?)?;
    PolicyFiles::parse(
        files
            .iter()
            .map(|(name, text)| (name.as_str(), text.as_str())),
    )
    .map_err(|err| not_loaded(&err))
}

fn not_loaded(err: &hellnah_engine::PolicyError) -> String {
    format!("the policy does not load: {err}")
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

/// Returns the directory where Claude Code keeps its shell snapshots, in its configuration
/// directory.
fn claude_snapshots(environment: &Environment) -> Option<PathBuf> {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            environment
                .home
                .as_ref()
                .map(|home| Path::new(home).join(".claude"))
        })
        .map(|directory| directory.join("shell-snapshots"))
}

/// Prints the explanation of a shell command's decision in the current environment.
fn explain(
    path: Result<&Path, &str>,
    command: &str,
    harness: Harness,
    cwd: Option<&Path>,
    workspace: Option<&Path>,
    home: Option<String>,
) -> ExitCode {
    let policy = match compiled(parsed(path)) {
        Ok(policy) => policy,
        Err(message) => {
            eprintln!("hellnah: {message}");
            return ExitCode::FAILURE;
        }
    };
    let cwd = match cwd.map_or_else(std::env::current_dir, std::path::absolute) {
        Ok(cwd) => cwd.display().to_string(),
        Err(err) => {
            eprintln!("hellnah: cannot tell the working directory: {err}");
            return ExitCode::FAILURE;
        }
    };
    let environment = Environment {
        home,
        path: std::env::var("PATH").ok(),
        cdpath: std::env::var("CDPATH").ok(),
        project_dir: Some(match workspace.map(std::path::absolute) {
            Some(Ok(root)) => root.display().to_string(),
            Some(Err(_)) | None => cwd.clone(),
        }),
        tmpdir: std::env::var("TMPDIR").ok(),
        values: reported_values(),
        names: std::env::vars_os()
            .map(|(name, _)| name.to_string_lossy().into_owned())
            .collect(),
    };
    // Claude Code's shell starts from its snapshot, which its bridge reads as the hook does;
    // the other harnesses' shells start with nothing of their own.
    let request = if harness == Harness::Claude {
        let payload = json!({
            "tool_name": "Bash",
            "tool_input": { "command": command },
            "cwd": cwd,
        });
        let snapshots = claude_snapshots(&environment);
        let read = claude::read(&payload.to_string(), &environment, snapshots.as_deref());
        let first = read.and_then(|read| read.asked).and_then(|asked| {
            asked
                .and_then(|asked| asked.requests().next())
                .ok_or_else(|| "hellnah: Claude Code's bridge read no command".to_owned())
        });
        match first {
            Ok(request) => request,
            Err(message) => {
                eprintln!("{message}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        let shells = match harness {
            Harness::Claude | Harness::Codex => vec![Dialect::Bash, Dialect::Zsh],
            Harness::Agy | Harness::Opencode | Harness::Pi => vec![Dialect::Bash],
        };
        Request {
            action: Action::Shell {
                command: command.to_owned(),
                shells,
            },
            context: Context::reported(cwd, &environment),
        }
    };
    print!(
        "{}",
        hellnah_engine::explain(&policy, &request, &RealFilesystem)
    );
    ExitCode::SUCCESS
}

fn test(path: Result<&Path, &str>) -> ExitCode {
    let loaded = load(path).and_then(|policy| Ok((policy, read_corpus(path?)?)));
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
                    format!(" ({})", written(&verdict).join(" "))
                };
                failures.push(format!(
                    "{}:{}: {}: expected {}, got {}{reasons}",
                    file.name(),
                    case.line,
                    describe(&case.action),
                    case.expect.name(),
                    verdict.decision.name()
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

/// Decides each call the log at `log` records again with the policy at `path`, and prints each
/// whose decision changed, then how many calls changed, did not, and could not be decided
/// again: a line from before the log recorded what a call asked, an error, or a broken line.
fn replay(path: Result<&Path, &str>, log: &Path) -> ExitCode {
    /// What a log line records that `replay` reads.
    #[derive(serde::Deserialize)]
    struct Logged {
        context: Context,
        actions: Vec<Action>,
        decision: String,
    }
    /// The status of a comparison that could not be made.
    const NOT_COMPARED: u8 = 2;
    let policy = match compiled(parsed(path)) {
        Ok(policy) => policy,
        Err(message) => {
            eprintln!("hellnah: {message}");
            return ExitCode::from(NOT_COMPARED);
        }
    };
    let mut reader = match std::fs::File::open(log) {
        Ok(file) => std::io::BufReader::new(file),
        Err(err) => {
            eprintln!("hellnah: {}", cannot(log, &err));
            return ExitCode::from(NOT_COMPARED);
        }
    };
    let (mut changed, mut unchanged, mut skipped) = (0_usize, 0_usize, 0_usize);
    let mut line = Vec::new();
    for number in 1.. {
        line.clear();
        match std::io::BufRead::read_until(&mut reader, b'\n', &mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(err) => {
                eprintln!("hellnah: {}", cannot(log, &err));
                return ExitCode::from(NOT_COMPARED);
            }
        }
        if line.trim_ascii().is_empty() {
            continue;
        }
        let logged = serde_json::from_slice::<Logged>(&line)
            .ok()
            .filter(|logged| logged.actions.iter().all(recorded))
            .and_then(|logged| {
                Some((
                    Asked::new(logged.context, logged.actions)?,
                    Decision::from_name(&logged.decision)?,
                ))
            });
        let Some((asked, before)) = logged else {
            skipped += 1;
            continue;
        };
        let deadline = std::time::Instant::now() + hellnah_engine::CHECK_BUDGET;
        let after = verdict(&policy, &asked, deadline).decision;
        if after == before {
            unchanged += 1;
            continue;
        }
        changed += 1;
        let actions: Vec<String> = asked.actions.iter().map(describe).collect();
        println!("line {number}: {before} -> {after}: {}", actions.join(", "));
    }
    println!("{changed} changed, {unchanged} unchanged, {skipped} not replayable");
    if changed + unchanged == 0 {
        eprintln!(
            "hellnah: no call in {} can be decided again; a log from before `replay` cannot",
            log.display()
        );
        ExitCode::from(NOT_COMPARED)
    } else if changed > 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// Returns whether a log line records all a check may read of an action: a tool that names no
/// file, such as `web:fetch`, has its input only in lines written since the log kept it.
fn recorded(action: &Action) -> bool {
    !matches!(action, Action::Tool { files, input: None, .. } if files.is_empty())
}

/// Names a corpus case's or a logged call's action.
fn describe(action: &Action) -> String {
    match action {
        Action::Shell { command, .. } => format!("{command:?}"),
        Action::Tool { tool, files, .. } => std::iter::once(format!("the {tool} tool"))
            .chain(files.iter().map(|file| format!("{:?}", file.path)))
            .collect::<Vec<_>>()
            .join(" "),
    }
}

/// Which call a payload is, for the log: its tool, and where the raw payload holds the session
/// and tool-call ids that find it in the session's transcript.
pub(crate) struct Call {
    tool: String,
    /// The JSON pointer to the session id.
    session: &'static str,
    /// The JSON pointer to the tool-call id.
    id: &'static str,
}

impl Call {
    /// Returns a call whose ids the JSON pointers `session` and `id` find in its raw payload.
    ///
    /// Only the log reads the ids, so answering never depends on them.
    pub(crate) fn new(tool: &str, session: &'static str, id: &'static str) -> Self {
        Self {
            tool: tool.to_owned(),
            session,
            id,
        }
    }
}

/// What one call asks the engine: where it runs and what it does, which the log records so that
/// `hellnah replay` decides the call again as the hook did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Asked {
    pub(crate) context: Context,
    /// What the call does, never empty.
    pub(crate) actions: Vec<Action>,
}

impl Asked {
    /// Returns what a call asks, or `None` for one that does nothing the engine decides.
    pub(crate) fn new(context: Context, actions: Vec<Action>) -> Option<Self> {
        (!actions.is_empty()).then_some(Self { context, actions })
    }

    /// Returns the request of each action.
    pub(crate) fn requests(&self) -> impl Iterator<Item = Request> {
        self.actions.iter().map(|action| Request {
            action: action.clone(),
            context: self.context.clone(),
        })
    }

    /// Returns whether the actions are the tools that one MCP name may stand for, of which the call
    /// is only one, as [`mcp_named`] gives them.
    fn is_ambiguous(&self) -> bool {
        self.actions.len() > 1
            && self.actions.iter().all(
                |action| matches!(action, Action::Tool { tool, .. } if tool.starts_with("mcp:")),
            )
    }
}

/// Returns the call of a tool that names no file, such as `web:fetch`, with what it is asked.
pub(crate) fn tool(name: String, input: serde_json::Value) -> Action {
    Action::named(name, input)
}

/// Returns the call of `web:fetch` with the harness's `arguments` and `url`, the page's URL, or
/// `null` where the harness does not name the page by its URL.
pub(crate) fn fetch(arguments: &serde_json::Value, url: Option<&str>) -> Action {
    web("web:fetch", arguments, "url", url)
}

/// Returns the call of `web:search` with the harness's `arguments` and `query`, the text it
/// searches for, or `null` where the harness gives none.
pub(crate) fn search(arguments: &serde_json::Value, query: Option<&str>) -> Action {
    web("web:search", arguments, "query", query)
}

/// Returns a web tool's call with the harness's arguments and the one every harness names alike.
fn web(name: &str, arguments: &serde_json::Value, key: &str, value: Option<&str>) -> Action {
    let mut input = arguments.as_object().cloned().unwrap_or_default();
    input.insert(key.to_owned(), json!(value));
    tool(name.to_owned(), serde_json::Value::Object(input))
}

/// Returns the MCP call with its `arguments` that the name `mcp__<server>__<tool>` stands for, as
/// Claude Code, Codex and pi write it, and none for a name that is no MCP tool's.
///
/// Where the `__` may fall in more than one place, as in `gateway__tracker__search` and
/// `docs___lookup`, it returns the call each makes.
pub(crate) fn mcp_named(name: &str, arguments: &serde_json::Value) -> Vec<Action> {
    let Some(name) = name.strip_prefix("mcp__") else {
        return Vec::new();
    };
    name.char_indices()
        .filter_map(|(index, _)| {
            let (server, rest) = name.split_at(index);
            mcp_tool(server, rest.strip_prefix("__")?, arguments)
        })
        .collect()
}

/// Returns the call of `tool` on the MCP server `server`, as agy and OpenCode report the pair,
/// named `mcp:<server>/<tool>`, with its `arguments`.
///
/// It is `None` when either is empty or the server holds a `/`, which would end its name early.
pub(crate) fn mcp_tool(server: &str, tool: &str, arguments: &serde_json::Value) -> Option<Action> {
    let named = !server.is_empty() && !tool.is_empty() && !server.contains('/');
    named.then(|| self::tool(format!("mcp:{server}/{tool}"), arguments.clone()))
}

/// A payload as a harness's module reads it.
pub(crate) struct Read {
    /// Which call it is.
    pub(crate) call: Call,
    /// What the call asks, `None` for a tool the engine has no opinion on, or why the input of
    /// a tool it knows is malformed.
    pub(crate) asked: Result<Option<Asked>, String>,
}

/// What the hook made of one call, for the log and the answer.
struct Decided {
    /// The raw payload, which the log reads the call's ids from.
    input: String,
    /// The call, unless its payload does not parse.
    call: Option<Call>,
    /// What the call asks and the verdict for it, `None` for a tool the engine has no opinion
    /// on, or why there is none.
    outcome: Result<Option<(Asked, Verdict)>, String>,
}

fn hook(
    harness: Harness,
    path: Result<&Path, &str>,
    environment: &Environment,
    deadline: std::time::Instant,
    mut steps: Steps,
) -> ExitCode {
    // A panic is reported once, below, instead of by the default hook.
    std::panic::set_hook(Box::new(|_| {}));
    let files = parsed(path);
    steps.mark("settings");
    let settings = files.as_ref().ok().map(|files| files.settings().clone());
    // The mode goes out first, so that the hook knows how to answer even if deciding fails.
    // Settings that do not load leave the hook answering.
    let mode = match settings
        .as_ref()
        .map(|settings| harness_mode(settings, harness))
    {
        Some(Mode::LogOnly) => "log_only",
        Some(Mode::Answer) | None => "answer",
    };
    say(&json!({ "mode": mode }));
    let decided = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        decide(harness, files, environment, deadline, &mut steps)
    }))
    .unwrap_or_else(|payload| {
        let message = payload
            .downcast_ref::<&str>()
            .map(|message| (*message).to_owned())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown panic".to_owned());
        Decided {
            input: String::new(),
            call: None,
            outcome: Err(format!("hellnah panicked: {message}")),
        }
    });
    // The supervising hook answers the harness; the decision gives it only its outcome.
    say(&match &decided.outcome {
        Ok(found) => {
            let may_allow = || match harness {
                Harness::Claude => !claude::leaves_sandbox(&decided.input),
                Harness::Codex => {
                    codex::escalates(&decided.input)
                        && settings
                            .as_ref()
                            .is_some_and(|settings| settings.codex.approve_escalations)
                }
                _ => true,
            };
            // A tool hellnah has no opinion on is the harness's to decide, and so is an allow it
            // may not give.
            let verdict = found
                .as_ref()
                .map(|(_, verdict)| verdict)
                .filter(|verdict| verdict.decision != Decision::Allow || may_allow())
                .cloned()
                .unwrap_or_else(|| Verdict {
                    decision: Decision::LetHarnessDecide,
                    reasons: Vec::new(),
                });
            let told = Told::of(&verdict).cut();
            json!({
                "decision": told.decision.name(),
                "triggers": told.triggers,
                "reason": told.reason,
            })
        }
        Err(message) => {
            let mut message = message.clone();
            truncate(&mut message, MAX_REASONS_BYTES);
            json!({ "error": message })
        }
    });
    // The hook sends one byte once it answered from that outcome; an input that ends without it
    // means the hook gave up on the decision, and the record says so.
    let taken = matches!(std::io::stdin().lock().read(&mut [0]), Ok(1));
    if let Some(log) = settings
        .as_ref()
        .and_then(|settings| settings.log.as_deref())
        && let Some(line) = log_line(&decided, now_ms() / 1000, (!taken).then_some(&steps))
    {
        let written = log_path(log, environment.home.as_deref())
            .and_then(|log| not_the_policy(log, path))
            .and_then(|log| append(&log, &line).map_err(|err| format!("{}: {err}", log.display())));
        if let Err(err) = written {
            report(&format!("hellnah: cannot log to {err}"));
        }
    }
    ExitCode::SUCCESS
}

/// Writes one line to the hook, as far as it still reads.
fn say(message: &serde_json::Value) {
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "{message}")
        .and_then(|()| stdout.flush())
        .ok();
}

/// Returns the time, in milliseconds since the Unix epoch.
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        })
}

/// When a decision reached each of its steps, in milliseconds since its hook started, which a
/// record of a call the hook gave up on holds.
struct Steps {
    /// When the hook started, in milliseconds since the Unix epoch.
    started: u64,
    reached: Vec<(&'static str, u64)>,
}

impl Steps {
    /// Returns the steps of a decision whose hook started at `started`, the first being that
    /// the decision itself started.
    fn new(started: u64) -> Self {
        let mut steps = Self {
            started,
            reached: Vec::new(),
        };
        steps.mark("started");
        steps
    }

    /// Notes that the decision reached `step` now.
    fn mark(&mut self, step: &'static str) {
        self.reached
            .push((step, now_ms().saturating_sub(self.started)));
    }

    /// Returns the record's `timeout`: the last step the decision finished within the hook's
    /// deadline, its start aside, or `null`, and when it reached each.
    fn timeout(&self) -> serde_json::Value {
        let deadline = u64::try_from(DEADLINE.as_millis()).unwrap_or(u64::MAX);
        let stage = self
            .reached
            .iter()
            .skip(1)
            .take_while(|&&(_, ms)| ms <= deadline)
            .last()
            .map(|&(step, _)| step);
        let ms: serde_json::Map<String, serde_json::Value> = self
            .reached
            .iter()
            .map(|&(step, ms)| (step.to_owned(), json!(ms)))
            .collect();
        json!({ "stage": stage, "ms": ms })
    }
}

/// Returns whether the hook answers one harness.
const fn harness_mode(settings: &Settings, harness: Harness) -> Mode {
    match harness {
        Harness::Claude => settings.claude.mode,
        Harness::Codex => settings.codex.mode,
        Harness::Agy => settings.agy.mode,
        Harness::Opencode => settings.opencode.mode,
        Harness::Pi => settings.pi.mode,
    }
}

/// Returns the log file, unless it is one of the policy's files, which a record would break.
fn not_the_policy(log: PathBuf, policy: Result<&Path, &str>) -> Result<PathBuf, String> {
    let files = match policy {
        Ok(policy) if policy.is_dir() => toml_files(policy).unwrap_or_default(),
        Ok(policy) => vec![policy.to_owned()],
        Err(_) => Vec::new(),
    };
    let same = files.iter().any(|file| {
        *file == log
            || matches!(
                (file.canonicalize(), log.canonicalize()),
                (Ok(file), Ok(log)) if file == log
            )
    });
    if same {
        Err(format!("{}: it is the policy", log.display()))
    } else {
        Ok(log)
    }
}

/// Returns the log file the settings name, with `~/` taken from `HOME`.
fn log_path(log: &str, home: Option<&str>) -> Result<PathBuf, String> {
    match log.strip_prefix("~/") {
        Some(rest) => home
            .map(|home| Path::new(home).join(rest))
            .ok_or_else(|| format!("{log}: HOME is not set")),
        None => Ok(PathBuf::from(log)),
    }
}

/// Returns a verdict's reasons as the log writes them, each after its trigger in brackets.
fn written(verdict: &Verdict) -> Vec<String> {
    verdict.reasons.iter().map(ToString::to_string).collect()
}

/// Returns the answer a harness reads for what a verdict tells, or `None` where it reads
/// silence.
fn answer(harness: Harness, told: Told) -> Option<String> {
    match harness {
        Harness::Claude => claude::answer(told),
        Harness::Codex => codex::answer(&told),
        Harness::Agy => agy::answer(told),
        Harness::Opencode | Harness::Pi => Some(bridge::answer(told)),
    }
}

/// How long the hook waits for the decision's outcome before it blocks the call. The harnesses'
/// default hook timeouts are longer: 600 seconds in Claude Code and Codex, 30 in agy, and 10 in
/// the OpenCode and pi shims.
const DEADLINE: Duration = Duration::from_secs(5);

/// How long a decision runs at most: three times the hook's deadline, so that one the hook gave
/// up on can still log what it got to.
const LIFETIME: Duration = Duration::from_secs(15);

/// The byte the hook sends the decision once it answered from the decision's outcome.
const TAKEN: u8 = b'\n';

/// The deny of a call the decision did not decide in time.
const TOO_SLOW: &str = "did not decide within 5 seconds; the call is blocked. A busy host or \
                        one short of memory can cause this: try again.";

/// Answers a hook call by running the decision in a child process of this program, so that
/// every way the decision can fail, a crash, an abort, running out of memory or time, or an
/// answer the harness cannot read included, ends in an answer this process gives: a deny in
/// the harness's own terms, or in log-only mode the answer that lets the call go on.
///
/// The hook relays the payload to the decision, which prints its mode first, as soon as it has
/// read the settings, and then its outcome, a verdict or an error. Once the hook answered from
/// that outcome it tells the decision so, which then logs the call; the hook waits for that
/// within its deadline. A decision the hook gave up on is never stopped: it logs the call as one
/// the hook did not wait for, and ends. A failure before the mode arrives is a deny.
fn supervise(harness: Harness, policy: Option<&Path>) -> ExitCode {
    let deadline = std::time::Instant::now() + DEADLINE;
    let started = now_ms();
    // A decision that outlives this process must not hold the harness's pipes, which Windows
    // would hand it with every other handle this process may pass on.
    keep_standard_handles();
    let mut command = std::process::Command::new(match std::env::current_exe() {
        Ok(program) => program,
        Err(err) => return fail(harness, false, &format!("cannot find itself: {err}")),
    });
    // Each path goes in the word that names its option, so a path starting with `-` stays one.
    let option = |name: &str, path: &Path| {
        let mut word = std::ffi::OsString::from(name);
        word.push(path);
        word
    };
    if let Some(policy) = policy {
        command.arg(option("--policy=", policy));
    }
    command.arg("hook").arg(harness.name());
    let spawned = command
        .arg(format!("--decide={started}"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(err) => {
            return fail(harness, false, &format!("cannot start the decision: {err}"));
        }
    };
    let (taken, waiting) = std::sync::mpsc::channel();
    let started = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let (Some(input), Some(output), Some(errors)) = started else {
        return fail(harness, false, "cannot reach the decision");
    };
    let (Ok(()), Ok(lines), Ok(report)) = (
        relay(input, waiting),
        lines(output),
        drain(errors, MAX_REPORT_BYTES),
    ) else {
        return fail(harness, false, "cannot reach the decision");
    };
    let next = || lines.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()));
    let mode = match next() {
        Ok(line) => line.as_deref().and_then(printed_mode),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => return too_slow(harness, false),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            return ended(harness, false, &mut child, deadline);
        }
    };
    let Some(mode) = mode else {
        return fail(harness, false, "gave a verdict the hook cannot read");
    };
    let log_only = mode == Mode::LogOnly;
    let outcome = match next() {
        Ok(line) => line.as_deref().and_then(printed_outcome),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => return too_slow(harness, log_only),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            return ended(harness, log_only, &mut child, deadline);
        }
    };
    let answered = match outcome {
        // A call in log-only mode goes on, as if the hook were not there.
        Some(Outcome::Told(_)) if log_only => let_go(harness),
        Some(Outcome::Told(told)) => respond(harness, told),
        Some(Outcome::Error(message)) => fail(
            harness,
            log_only,
            message.strip_prefix("hellnah: ").unwrap_or(&message),
        ),
        None => return fail(harness, log_only, "gave a verdict the hook cannot read"),
    };
    taken.send(()).ok();
    // The decision logs the call and ends, closing its pipes as it exits; what it reports, such
    // as a log it could not write, passes on as far as stderr takes it.
    if matches!(next(), Err(std::sync::mpsc::RecvTimeoutError::Disconnected))
        && reaped(&mut child, deadline).is_some()
        && let Ok(Ok(report)) = report.join()
    {
        std::io::stderr().write_all(&report).ok();
    }
    answered
}

/// Answers a call whose decision stopped its output before its outcome: with how it ended,
/// once it has ended within the deadline.
fn ended(
    harness: Harness,
    log_only: bool,
    child: &mut std::process::Child,
    deadline: std::time::Instant,
) -> ExitCode {
    match reaped(child, deadline) {
        Some(status) => fail(harness, log_only, &format!("failed: {status}")),
        None => too_slow(harness, log_only),
    }
}

/// Waits for the decision to end, which it does as its output ends unless reading that failed,
/// until the deadline, and returns how it ended.
fn reaped(
    child: &mut std::process::Child,
    deadline: std::time::Instant,
) -> Option<std::process::ExitStatus> {
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Stops the handles this process got for its standard streams from passing to the processes
/// it starts, which Windows does with every handle that allows it, as a harness's pipes do; a
/// child given its own pipes needs none of them. Elsewhere a child gets only the descriptors it
/// is given.
fn keep_standard_handles() {
    cfg_select! {
        windows => {
            use std::os::windows::io::{AsHandle as _, AsRawHandle as _};
            let handles = [
                std::io::stdin().as_handle().as_raw_handle(),
                std::io::stdout().as_handle().as_raw_handle(),
                std::io::stderr().as_handle().as_raw_handle(),
            ];
            for handle in handles {
                // A handle that is missing or cannot change stays as it is, which only lets a
                // decision that outlives the hook hold it.
                #[expect(unsafe_code, reason = "std has no stable way to clear a handle's inheritance")]
                // SAFETY: the handle is this process's own standard handle, which stays open,
                // and the call changes only its flags.
                let _changed = unsafe {
                    windows_sys::Win32::Foundation::SetHandleInformation(
                        handle,
                        windows_sys::Win32::Foundation::HANDLE_FLAG_INHERIT,
                        0,
                    )
                };
            }
        }
        _ => {}
    }
}

/// Answers a call whose decision did not give its outcome within the deadline.
fn too_slow(harness: Harness, log_only: bool) -> ExitCode {
    if log_only {
        let_go(harness)
    } else {
        deny(harness, TOO_SLOW)
    }
}

/// Relays the harness's payload to the decision from a thread the hook never waits for, so that
/// a payload that never ends cannot hold the answer: its length, 8 bytes little-endian, then
/// the payload, or the length alone for one longer than the decision reads; and then the byte
/// that says the hook took the outcome, once `taken` brings it. A payload that cannot be read
/// ends the decision's input.
fn relay(
    input: std::process::ChildStdin,
    taken: std::sync::mpsc::Receiver<()>,
) -> std::io::Result<()> {
    std::thread::Builder::new().spawn(move || {
        let mut input = input;
        let sent = {
            let mut payload = Vec::new();
            let read = std::io::stdin()
                .take(MAX_PAYLOAD_BYTES + 1)
                .read_to_end(&mut payload);
            let length = u64::try_from(payload.len()).unwrap_or(u64::MAX);
            let body: &[u8] = if length > MAX_PAYLOAD_BYTES {
                &[]
            } else {
                &payload
            };
            read.is_ok()
                && input
                    .write_all(&length.to_le_bytes())
                    .and_then(|()| input.write_all(body))
                    .is_ok()
        };
        if sent && taken.recv().is_ok() {
            input.write_all(&[TAKEN]).ok();
        }
    })?;
    Ok(())
}

/// Reads the decision's first two lines, its mode and its outcome, on a thread of its own, and
/// sends each once it is whole, or `None` for one longer than [`MAX_VERDICT_BYTES`] or cut off;
/// then reads on to the end, so that the decision never waits on a full pipe, and closes the
/// channel there.
fn lines(
    output: std::process::ChildStdout,
) -> std::io::Result<std::sync::mpsc::Receiver<Option<Vec<u8>>>> {
    let (send, lines) = std::sync::mpsc::channel();
    std::thread::Builder::new().spawn(move || {
        let mut reader = std::io::BufReader::new(output);
        for _ in 0..2 {
            let mut line = Vec::new();
            let limit = u64::try_from(MAX_VERDICT_BYTES + 1).unwrap_or(u64::MAX);
            match std::io::BufRead::read_until(&mut (&mut reader).take(limit), b'\n', &mut line) {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
            let whole = line.pop() == Some(b'\n');
            if send.send(whole.then_some(line)).is_err() {
                return;
            }
        }
        std::io::copy(&mut reader, &mut std::io::sink()).ok();
    })?;
    Ok(lines)
}

/// The most of the decision's stderr the hook keeps, enough for its reason.
const MAX_REPORT_BYTES: usize = 4096;

/// Reads a pipe to its end on a thread of its own, keeping its first `keep` bytes, so that a
/// child writing more than the pipe holds still finishes.
fn drain(
    pipe: impl std::io::Read + Send + 'static,
    keep: usize,
) -> std::io::Result<std::thread::JoinHandle<std::io::Result<Vec<u8>>>> {
    std::thread::Builder::new().spawn(move || {
        let mut pipe = pipe;
        let mut kept = Vec::new();
        let mut chunk = [0; 4096];
        loop {
            let read = pipe.read(&mut chunk)?;
            if read == 0 {
                return Ok(kept);
            }
            let room = keep.saturating_sub(kept.len()).min(read);
            kept.extend(chunk.iter().take(room));
        }
    })
}

/// The longest mode line the hook reads from its decision.
const MAX_MODE_BYTES: usize = 64;

/// Returns the mode a line of the decision gives, if it is a mode line.
fn printed_mode(line: &[u8]) -> Option<Mode> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Printed {
        mode: Mode,
    }
    // A struct also reads from an array, which no mode line is.
    if line.len() > MAX_MODE_BYTES || line.first() != Some(&b'{') {
        return None;
    }
    serde_json::from_slice::<Printed>(line)
        .ok()
        .map(|printed| printed.mode)
}

/// What the decision gives the hook to answer from.
enum Outcome {
    /// What its verdict tells.
    Told(Told),
    /// Why it has none.
    Error(String),
}

/// Returns the outcome a line of the decision gives, and `None` for anything else.
fn printed_outcome(line: &[u8]) -> Option<Outcome> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Failed {
        error: String,
    }
    if let Some(told) = printed_told(line) {
        return Some(Outcome::Told(told));
    }
    // A struct also reads from an array, which no outcome is.
    if line.len() > MAX_VERDICT_BYTES || line.trim_ascii_start().first() != Some(&b'{') {
        return None;
    }
    serde_json::from_slice::<Failed>(line)
        .ok()
        .map(|failed| Outcome::Error(failed.error))
}

/// The longest outcome the hook reads from its decision.
const MAX_VERDICT_BYTES: usize = 64 << 10;

/// The most a decision prints of its triggers, and as much again of its reason: more than any
/// answer shows, and within [`MAX_VERDICT_BYTES`] however JSON escapes them, at most six bytes
/// for each byte and three for each trigger.
const MAX_REASONS_BYTES: usize = 4 << 10;

/// Returns what the decision printed that its verdict tells, and `None` for anything else.
fn printed_told(printed: &[u8]) -> Option<Told> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Printed {
        decision: String,
        triggers: Vec<String>,
        reason: String,
    }
    if printed.len() > MAX_VERDICT_BYTES {
        return None;
    }
    // A struct also reads from an array, which no verdict is, and reading the bytes directly
    // rejects a field given twice.
    if printed.trim_ascii_start().first() != Some(&b'{') {
        return None;
    }
    let printed: Printed = serde_json::from_slice(printed).ok()?;
    Some(Told {
        decision: Decision::from_name(&printed.decision)?,
        triggers: printed.triggers,
        reason: printed.reason,
    })
}

/// Lets a call go on as if the hook were not there: nothing, or for the shims, which block a
/// call that gets no answer, `defer`.
fn let_go(harness: Harness) -> ExitCode {
    match harness {
        Harness::Opencode | Harness::Pi => write_answer(bridge::DEFER),
        Harness::Claude | Harness::Codex | Harness::Agy => ExitCode::SUCCESS,
    }
}

/// Answers a call whose decision failed: a deny with the reason, or in log-only mode the answer
/// that lets the call go on.
fn fail(harness: Harness, log_only: bool, reason: &str) -> ExitCode {
    if log_only {
        return let_go(harness);
    }
    deny(
        harness,
        &format!("{reason}; the call is blocked. Report the command that caused this."),
    )
}

/// Denies the call with a reason, in the harness's own terms.
fn deny(harness: Harness, reason: &str) -> ExitCode {
    respond(
        harness,
        Told {
            decision: Decision::AlwaysDeny,
            triggers: Vec::new(),
            reason: reason.to_owned(),
        },
    )
}

/// Answers the harness: on stdout, with nothing, or for a call Codex is to refuse, with the
/// reason on stderr and status 2, which each of its hook events reads as a deny.
fn respond(harness: Harness, told: Told) -> ExitCode {
    if harness == Harness::Codex
        && let Some(reason) = codex::refusal(&told)
    {
        report(&reason);
        return ExitCode::from(BLOCKED);
    }
    answer(harness, told).map_or(ExitCode::SUCCESS, |answer| write_answer(&answer))
}

/// Writes a message to stderr, as far as stderr takes it.
fn report(message: &str) {
    writeln!(std::io::stderr(), "{message}").ok();
}

/// Writes an answer to stdout in one piece, or exits with [`BLOCKED`].
fn write_answer(answer: &str) -> ExitCode {
    match write_once(answer.as_bytes()) {
        Ok(written) if written == answer.len() => ExitCode::SUCCESS,
        Ok(written) => {
            report(&format!(
                "hellnah: wrote {written} of the answer's {} bytes; the call is blocked",
                answer.len()
            ));
            ExitCode::from(BLOCKED)
        }
        Err(err) => {
            report(&format!(
                "hellnah: cannot write the answer: {err}; the call is blocked"
            ));
            ExitCode::from(BLOCKED)
        }
    }
}

/// The longest payload the hook reads; a longer one blocks the call before it is parsed.
const MAX_PAYLOAD_BYTES: u64 = 16 << 20;

/// Decides one payload on stdin.
fn decide(
    harness: Harness,
    files: Result<PolicyFiles, String>,
    environment: &Environment,
    deadline: std::time::Instant,
    steps: &mut Steps,
) -> Decided {
    let read = read_payload(&mut std::io::stdin().lock());
    steps.mark("payload");
    let input = match read {
        Ok(input) => input,
        Err(message) => {
            return Decided {
                input: String::new(),
                call: None,
                outcome: Err(message),
            };
        }
    };
    let read = match harness {
        Harness::Claude => claude::read(
            &input,
            environment,
            claude_snapshots(environment).as_deref(),
        ),
        Harness::Codex => codex::read(&input, environment),
        Harness::Agy => agy::read(&input, environment),
        Harness::Opencode | Harness::Pi => bridge::read(harness, &input, environment),
    };
    steps.mark("call");
    match read {
        Ok(Read { call, asked }) => Decided {
            input,
            call: Some(call),
            outcome: asked.map(|asked| {
                asked.map(|asked| {
                    let policy = compiled(files);
                    steps.mark("policy");
                    let verdict = match policy {
                        Ok(policy) => verdict(&policy, &asked, deadline),
                        // A broken policy cannot tell a hard deny from anything else, so it
                        // denies everything.
                        Err(message) => Verdict {
                            decision: Decision::AlwaysDeny,
                            reasons: vec![Reason::plain(format!(
                                "{message}. Fix it, then run `hellnah test` to check it."
                            ))],
                        },
                    };
                    steps.mark("decided");
                    (asked, verdict)
                })
            }),
        },
        Err(message) => Decided {
            input,
            call: None,
            outcome: Err(message),
        },
    }
}

/// Reads the payload the hook relays: its length, 8 bytes little-endian, and then as many bytes,
/// none of a payload longer than [`MAX_PAYLOAD_BYTES`].
fn read_payload(input: &mut impl std::io::Read) -> Result<String, String> {
    let cannot = |err: std::io::Error| format!("hellnah: cannot read the hook payload: {err}");
    let mut length = [0; 8];
    input.read_exact(&mut length).map_err(cannot)?;
    let length = u64::from_le_bytes(length);
    if length > MAX_PAYLOAD_BYTES {
        return Err(format!(
            "hellnah: the hook payload is longer than {} MiB",
            MAX_PAYLOAD_BYTES >> 20
        ));
    }
    let mut bytes = vec![0; usize::try_from(length).unwrap_or(usize::MAX)];
    input.read_exact(&mut bytes).map_err(cannot)?;
    String::from_utf8(bytes).map_err(|err| format!("hellnah: the hook payload is not UTF-8: {err}"))
}

/// Returns the policy that decides, compiled, once every branch has an example that reaches
/// it, or why it does not load.
fn compiled(files: Result<PolicyFiles, String>) -> Result<Policy, String> {
    let policy = files?.compile().map_err(|err| not_loaded(&err))?;
    policy.check_branches().map_err(|err| not_loaded(&err))?;
    Ok(policy)
}

/// Decides each action of one call, of which the strictest decision governs the call, with
/// the reasons for it.
///
/// [`Decision`] orders its variants from the least strict to the most, so an allow needs every
/// action allowed.
/// It also needs a name that stands for one tool, since a rule cannot say which of several it
/// allows.
///
/// The checks of every action share `deadline`.
fn verdict(policy: &Policy, asked: &Asked, deadline: std::time::Instant) -> Verdict {
    let verdicts: Vec<Verdict> = asked
        .requests()
        .map(|request| hellnah_engine::decide_by(policy, &request, &RealFilesystem, deadline))
        .collect();
    let decision = verdicts
        .iter()
        .map(|verdict| verdict.decision)
        .max()
        .unwrap_or(Decision::LetHarnessDecide);
    if decision == Decision::Allow && asked.is_ambiguous() {
        return Verdict {
            decision: Decision::LetHarnessDecide,
            reasons: vec![Reason::plain(
                "the tool's name may split into its server and tool in more than one way",
            )],
        };
    }
    let mut combined = Verdict {
        decision,
        reasons: Vec::new(),
    };
    for verdict in verdicts
        .into_iter()
        .filter(|verdict| verdict.decision == decision)
    {
        for reason in verdict.reasons {
            if !combined.reasons.contains(&reason) {
                combined.reasons.push(reason);
            }
        }
    }
    combined
}

/// The longest answer, in bytes: POSIX's smallest `PIPE_BUF`, so that one write of it to the
/// hook's stdout pipe is atomic and the harness never reads part of it.
pub(crate) const MAX_ANSWER_BYTES: usize = 512;

/// What a verdict tells the agent: its decision, what the deciding rules matched, each in
/// brackets, then a reason, which the answer's bound cuts first.
pub(crate) struct Told {
    decision: Decision,
    triggers: Vec<String>,
    reason: String,
}

impl Told {
    /// Returns what a verdict tells the agent: the first reason of the deciding rules, since
    /// their triggers already say what the call does; other reasons as they are, or the
    /// decision when there are none.
    pub(crate) fn of(verdict: &Verdict) -> Self {
        let mut triggers: Vec<String> = Vec::new();
        for trigger in verdict
            .reasons
            .iter()
            .filter_map(|reason| reason.trigger.as_ref())
        {
            if !triggers.contains(trigger) {
                triggers.push(trigger.clone());
            }
        }
        let texts: Vec<&str> = verdict
            .reasons
            .iter()
            .map(|reason| reason.text.as_str())
            .collect();
        let reason = match texts.first() {
            Some(first) if !triggers.is_empty() => (*first).to_owned(),
            Some(_) => texts.join(" "),
            None => verdict.decision.to_string(),
        };
        Self {
            decision: verdict.decision,
            triggers,
            reason,
        }
    }

    /// Returns its start, as the decision prints it: the triggers in order up to
    /// [`MAX_REASONS_BYTES`], the one that crosses that cut there, and the reason cut to as
    /// much. An answer holds far less, so it shows the same triggers, or `[…]` where the first
    /// is cut, and the same start of the reason.
    fn cut(mut self) -> Self {
        let mut left = MAX_REASONS_BYTES;
        let mut triggers = Vec::new();
        for mut trigger in self.triggers {
            let whole = trigger.len() <= left;
            truncate(&mut trigger, left);
            left -= trigger.len();
            triggers.push(trigger);
            if !whole {
                break;
            }
        }
        self.triggers = triggers;
        truncate(&mut self.reason, MAX_REASONS_BYTES);
        self
    }

    /// Returns the text, such as `hellnah: [git push] - A push publishes commits.`
    pub(crate) fn text(&self) -> String {
        let mut text = String::from("hellnah: ");
        for trigger in &self.triggers {
            text.push('[');
            text.push_str(trigger);
            text.push(']');
        }
        // The separator only leads into a reason, which the bound may have cut away.
        if !self.triggers.is_empty() && !self.reason.is_empty() {
            text.push_str(" - ");
        }
        text.push_str(&self.reason);
        text
    }
}

/// Cuts a text to at most `max` bytes, at a character boundary.
fn truncate(text: &mut String, max: usize) {
    let mut end = max.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
}

/// Returns the JSON that `render` makes of what a verdict tells the agent, with its final
/// newline, in at most [`MAX_ANSWER_BYTES`]: as many whole triggers as fit, or `[…]` when none
/// does, then as much of the reason as fits after them.
pub(crate) fn bounded(mut told: Told, render: impl Fn(&str) -> serde_json::Value) -> String {
    let answer = |told: &Told| {
        let mut output = render(&told.text()).to_string();
        output.push('\n');
        output
    };
    let reason = std::mem::take(&mut told.reason);
    if !told.triggers.is_empty() {
        while answer(&told).len() > MAX_ANSWER_BYTES && told.triggers.pop().is_some() {}
        if told.triggers.is_empty() {
            told.triggers.push("…".to_owned());
        }
    }
    told.reason = reason;
    loop {
        let output = answer(&told);
        let reason = &mut told.reason;
        if output.len() <= MAX_ANSWER_BYTES || reason.is_empty() {
            return output;
        }
        // Escaping may lengthen a reason several times over, so the reason is cut in proportion
        // to how far the answer is over, which keeps its start, and by at least one character.
        let mut end = (reason.len() * MAX_ANSWER_BYTES / output.len()).min(reason.len() - 1);
        while !reason.is_char_boundary(end) {
            end -= 1;
        }
        reason.truncate(end);
    }
}

/// Returns the log line for a call, with its final newline, or `None` for a tool the engine
/// has no opinion on that the hook answered: when it ran, `time` in seconds since the Unix
/// epoch, which call it was, and what the hook decided or why it could not. For a call the hook
/// gave up on, the `late` steps add `timeout`: how far the decision had got by the deadline,
/// and when it reached each step.
///
/// The `context` and `actions` are what the call asked, all that its decision read besides the
/// policy and the filesystem, so that `hellnah replay` can decide it again.
/// A file tool's line holds its path, never the content it writes.
fn log_line(decided: &Decided, time: u64, late: Option<&Steps>) -> Option<String> {
    let mut line = serde_json::Map::new();
    line.insert("time".to_owned(), json!(time));
    if let Some(call) = &decided.call {
        let raw: serde_json::Value = serde_json::from_str(&decided.input).unwrap_or_default();
        let id_at = |pointer| raw.pointer(pointer).and_then(serde_json::Value::as_str);
        line.insert("session_id".to_owned(), json!(id_at(call.session)));
        line.insert("tool_use_id".to_owned(), json!(id_at(call.id)));
        line.insert("tool".to_owned(), json!(call.tool));
    }
    match &decided.outcome {
        Ok(None) if late.is_none() => return None,
        Ok(None) => {}
        Ok(Some((asked, verdict))) => {
            line.insert("context".to_owned(), json!(asked.context));
            line.insert("actions".to_owned(), json!(asked.actions));
            line.insert("decision".to_owned(), json!(verdict.decision.name()));
            line.insert("reasons".to_owned(), json!(written(verdict)));
        }
        Err(message) => {
            line.insert("error".to_owned(), json!(message));
        }
    }
    if let Some(steps) = late {
        line.insert("timeout".to_owned(), steps.timeout());
    }
    Some(format!("{}\n", serde_json::Value::Object(line)))
}

/// Appends a record to the log with one `write` call, so records from hooks that run at once
/// do not interleave, creating the log and its directory as needed.
///
/// A short write, as on a full disk or from a hook the harness kills while it writes, leaves
/// a broken line. The next record starts on a line of its own, under a lock, so only the
/// broken record is lost. A hook that cannot get the lock in time appends without it.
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
    options.create(true).append(true).read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(log)?;
    lock_briefly(&file);
    let length = file.metadata()?.len();
    let mut last = *b"\n";
    if length > 0 {
        file.seek(SeekFrom::Start(length - 1))?;
        file.read_exact(&mut last)?;
    }
    let record = if last == *b"\n" {
        Cow::Borrowed(record)
    } else {
        Cow::Owned(format!("\n{record}"))
    };
    let written = file.write(record.as_bytes())?;
    if written == record.len() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "wrote {written} of the record's {} bytes",
            record.len()
        )))
    }
}

/// How long a hook waits for the lock on the log, which another hook holds only while it
/// appends unless it was stopped.
const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// Takes the lock on the log, unless another hook holds it for [`LOCK_WAIT`] or it fails.
fn lock_briefly(file: &std::fs::File) {
    let deadline = std::time::Instant::now() + LOCK_WAIT;
    while let Err(std::fs::TryLockError::WouldBlock) = file.try_lock()
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(5));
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

#[cfg(test)]
mod tests {
    use super::{
        Asked, Call, Context, Decided, Decision, Environment, MAX_PAYLOAD_BYTES, MAX_REASONS_BYTES,
        MAX_VERDICT_BYTES, Mode, Outcome, Reason, Steps, Told, Verdict, bounded, log_line,
        printed_mode, printed_outcome, printed_told, read_payload,
    };

    /// The log reads a call's ids from its raw payload, and records a non-string id as null.
    #[test]
    fn logs_ids_from_the_payload() {
        let decided = Decided {
            input: r#"{"session_id": "s", "tool_use_id": 7}"#.to_owned(),
            call: Some(Call::new("Bash", "/session_id", "/tool_use_id")),
            outcome: Err("broken".to_owned()),
        };
        let line: serde_json::Value =
            serde_json::from_str(&log_line(&decided, 0, None).unwrap()).unwrap();
        assert_eq!(line["session_id"], "s");
        assert_eq!(line["tool_use_id"], serde_json::Value::Null);
        assert_eq!(line["error"], "broken");
    }

    /// The hook reads from its decision only what a verdict tells, in its own form.
    #[test]
    fn reads_only_what_a_verdict_tells() {
        let read = |printed: &str| printed_told(printed.as_bytes()).map(|told| told.decision);
        assert_eq!(read(""), None);
        assert_eq!(
            read(r#"{"decision":"harness","triggers":[],"reason":"why"}"#),
            Some(Decision::LetHarnessDecide)
        );
        assert_eq!(
            read(r#"{"decision":"ask","triggers":["git push"],"reason":"why"}"#),
            Some(Decision::AskUser)
        );
        assert_eq!(
            read(r#"{"decision":"ask_user","triggers":[],"reason":""}"#),
            None
        );
        assert_eq!(
            read(r#"{"decision":"allow","triggers":[null],"reason":""}"#),
            None
        );
        assert_eq!(
            read(r#"{"decision":"allow","triggers":[],"reason":"","extra":1}"#),
            None
        );
        assert_eq!(read(r#"{"decision":"allow""#), None);
        assert_eq!(read(r#"["allow", [], ""]"#), None);
        assert_eq!(
            read(r#"{"decision":"deny","decision":"allow","triggers":[],"reason":""}"#),
            None
        );
        assert_eq!(read(&" ".repeat(MAX_VERDICT_BYTES + 1)), None);
    }

    /// A decision prints at most the start of what a verdict tells, which gives the same answer
    /// as the whole, and which the hook can read however long the reasons are.
    #[test]
    fn prints_the_start_of_long_reasons() {
        let verdict = |reasons: Vec<(Option<String>, String)>| Verdict {
            decision: Decision::AskUser,
            reasons: reasons
                .into_iter()
                .map(|(trigger, text)| Reason { trigger, text })
                .collect(),
        };
        let triggered = |trigger: String, text: &str| (Some(trigger), text.to_owned());
        let write = |length: usize| format!("write /{}", "d".repeat(length));
        let render = |reason: &str| serde_json::json!({ "reason": reason });
        for verdict in [
            // A first trigger too long for any answer, before a short one.
            verdict(vec![
                triggered(
                    write(MAX_REASONS_BYTES),
                    "This changes files outside the workspace.",
                ),
                triggered("git reset".to_owned(), "This discards work."),
            ]),
            verdict(vec![triggered(write(2 * MAX_REASONS_BYTES), "Why.")]),
            verdict(vec![
                triggered("git push".to_owned(), &"é".repeat(MAX_REASONS_BYTES)),
                triggered(write(MAX_REASONS_BYTES), "Again."),
                triggered("git reset".to_owned(), "Discards work."),
            ]),
            verdict(
                (0..5000)
                    .map(|n| triggered(format!("rule {n}"), ""))
                    .collect(),
            ),
            verdict(vec![
                (None, "é".repeat(MAX_REASONS_BYTES)),
                (None, "more".to_owned()),
            ]),
        ] {
            let full = bounded(Told::of(&verdict), render);
            let cut = Told::of(&verdict).cut();
            assert!(cut.triggers.iter().map(String::len).sum::<usize>() <= MAX_REASONS_BYTES);
            assert!(cut.reason.len() <= MAX_REASONS_BYTES);
            assert_eq!(bounded(cut, render), full);
        }
        // Triggers and a reason at their longest, escaped as far as JSON can, still fit.
        let escaped = |n: usize| {
            (0..3)
                .map(|digit| char::from(u8::try_from(n >> (5 * digit) & 31).unwrap()))
                .collect::<String>()
        };
        let mut longest: Vec<_> = (0..3000).map(|n| triggered(escaped(n), "")).collect();
        longest[0].1 = "\u{1}".repeat(MAX_REASONS_BYTES);
        let longest = verdict(longest);
        let told = Told::of(&longest).cut();
        let printed = serde_json::json!({
            "decision": told.decision.name(),
            "triggers": told.triggers,
            "reason": told.reason,
        })
        .to_string();
        assert!(printed.len() <= MAX_VERDICT_BYTES, "{}", printed.len());
        assert_eq!(
            printed_told(printed.as_bytes()).map(|told| told.decision),
            Some(Decision::AskUser)
        );
    }

    /// The hook reads a mode only from a mode line, and an outcome only from a verdict or an
    /// error, each a single object.
    #[test]
    fn reads_the_mode_and_the_outcome() {
        assert_eq!(
            printed_mode(b"{\"mode\":\"log_only\"}"),
            Some(Mode::LogOnly)
        );
        assert_eq!(printed_mode(b"[\"log_only\"]"), None);
        assert_eq!(
            printed_mode(br#"{"decision":"allow","triggers":[],"reason":""}"#),
            None
        );
        let read = |line: &str| match printed_outcome(line.as_bytes()) {
            Some(Outcome::Told(told)) => Some(told.decision.name().to_owned()),
            Some(Outcome::Error(message)) => Some(format!("error: {message}")),
            None => None,
        };
        assert_eq!(
            read(r#"{"decision":"ask","triggers":[],"reason":"why"}"#).as_deref(),
            Some("ask")
        );
        assert_eq!(
            read(r#"{"error":"broken"}"#).as_deref(),
            Some("error: broken")
        );
        assert_eq!(read(r#"["broken"]"#), None);
        assert_eq!(read(r#"{"error":"a","error":"b"}"#), None);
        assert_eq!(read(r#"{"error":"a","mode":"answer"}"#), None);
        assert_eq!(read(r#"{"mode":"answer"}"#), None);
        let long = format!(r#"{{"error":"{}"}}"#, "a".repeat(MAX_VERDICT_BYTES));
        assert_eq!(read(&long), None);
    }

    /// The decision reads the payload the hook relays as its length and as many bytes, and
    /// reads none of one that is too long.
    #[test]
    fn reads_the_relayed_payload() {
        let framed = |length: u64, body: &[u8]| {
            let mut bytes = length.to_le_bytes().to_vec();
            bytes.extend_from_slice(body);
            bytes
        };
        let payload = br#"{"tool":"x"}"#;
        let length = u64::try_from(payload.len()).unwrap();
        let mut input = &framed(length, payload)[..];
        assert_eq!(read_payload(&mut input).as_deref(), Ok(r#"{"tool":"x"}"#));
        let mut input = &framed(MAX_PAYLOAD_BYTES + 1, b"")[..];
        assert!(
            read_payload(&mut input)
                .unwrap_err()
                .contains("longer than")
        );
        let mut input = &framed(length, &payload[..3])[..];
        assert!(
            read_payload(&mut input)
                .unwrap_err()
                .contains("cannot read")
        );
        let mut input = &b"\x01\x02"[..];
        assert!(
            read_payload(&mut input)
                .unwrap_err()
                .contains("cannot read")
        );
    }

    /// A call the hook gave up on is logged once its decision ends, as far as it got, with when
    /// it reached each step and the last it finished within the deadline.
    #[test]
    fn logs_a_call_the_hook_gave_up_on() {
        let steps = |reached: &[(&'static str, u64)]| Steps {
            started: 0,
            reached: reached.to_vec(),
        };
        let input = r#"{"session_id": "s", "tool_use_id": "t"}"#.to_owned();
        let call = || Some(Call::new("Bash", "/session_id", "/tool_use_id"));
        let decided = Decided {
            input: input.clone(),
            call: call(),
            outcome: Ok(Some((
                Asked::new(
                    Context::reported("/w".to_owned(), &Environment::default()),
                    vec![super::Action::Shell {
                        command: "ls".to_owned(),
                        shells: Vec::new(),
                    }],
                )
                .unwrap(),
                Verdict {
                    decision: Decision::Allow,
                    reasons: Vec::new(),
                },
            ))),
        };
        let late = steps(&[("started", 3), ("settings", 4000), ("payload", 6000)]);
        let line: serde_json::Value =
            serde_json::from_str(&log_line(&decided, 0, Some(&late)).unwrap()).unwrap();
        assert_eq!(line["decision"], "allow");
        assert_eq!(line["timeout"]["stage"], "settings");
        assert_eq!(line["timeout"]["ms"]["payload"], 6000);
        assert!(line.get("context").is_some());
        let early = steps(&[("started", 6000), ("settings", 7000)]);
        let line: serde_json::Value =
            serde_json::from_str(&log_line(&decided, 0, Some(&early)).unwrap()).unwrap();
        assert_eq!(line["timeout"]["stage"], serde_json::Value::Null);
        // A tool hellnah has no opinion on gets a line only when the hook gave up on it.
        let unread = Decided {
            input: input.clone(),
            call: call(),
            outcome: Ok(None),
        };
        assert_eq!(log_line(&unread, 0, None), None);
        assert!(log_line(&unread, 0, Some(&late)).is_some());
        let failed = Decided {
            input,
            call: call(),
            outcome: Err("broken".to_owned()),
        };
        let line: serde_json::Value =
            serde_json::from_str(&log_line(&failed, 0, Some(&late)).unwrap()).unwrap();
        assert_eq!(line["error"], "broken");
        assert_eq!(line["timeout"]["stage"], "settings");
    }

    /// An answer starts with what the deciding rules matched, then the first of their reasons,
    /// and a long reason is cut before any trigger is.
    #[test]
    fn answers_start_with_the_triggers() {
        // Each reason with its trigger, or with none.
        let verdict = |reasons: &[(Option<&str>, &str)]| Verdict {
            decision: Decision::AskUser,
            reasons: reasons
                .iter()
                .map(|&(trigger, text)| Reason {
                    trigger: trigger.map(str::to_owned),
                    text: text.to_owned(),
                })
                .collect(),
        };
        let text = |verdict: &Verdict| Told::of(verdict).text();
        assert_eq!(
            text(&verdict(&[(Some("git push"), "A push publishes commits.")])),
            "hellnah: [git push] - A push publishes commits."
        );
        // Two rules on one command show it once, and the first reason.
        assert_eq!(
            text(&verdict(&[
                (Some("git push"), "A push publishes commits."),
                (Some("git push"), "Pushing needs review."),
                (Some("git reset"), "A hard reset discards work."),
            ])),
            "hellnah: [git push][git reset] - A push publishes commits."
        );
        assert_eq!(
            text(&verdict(&[(None, "no rule allows `tail`")])),
            "hellnah: no rule allows `tail`"
        );
        // Triggers stay whole, and no separator dangles once the reason is cut away.
        let writes: Vec<String> = (0..6)
            .map(|n| format!("write /etc/review-{n:02}"))
            .collect();
        let long = r#"""#.repeat(1700);
        let many = verdict(
            &writes
                .iter()
                .map(|trigger| (Some(trigger.as_str()), long.as_str()))
                .collect::<Vec<_>>(),
        );
        let answer = bounded(
            Told::of(&many),
            |reason| serde_json::json!({ "reason": reason }),
        );
        assert!(answer.len() <= super::MAX_ANSWER_BYTES);
        let shown: serde_json::Value = serde_json::from_str(&answer).unwrap();
        let shown = shown["reason"].as_str().unwrap();
        assert!(
            shown.contains("[write /etc/review-00][write /etc/review-01]"),
            "{shown}"
        );
        assert!(!shown.ends_with(" - "), "{shown}");
        assert!(
            shown.ends_with(']') || shown.contains(r#"] - ""#),
            "{shown}"
        );
        // A trigger too long for any answer gives way to a mark, and the reason still shows.
        let path = format!("write /{}", "d/".repeat(400));
        let huge = verdict(&[(
            Some(path.as_str()),
            "This changes files outside the workspace.",
        )]);
        let answer = bounded(
            Told::of(&huge),
            |reason| serde_json::json!({ "reason": reason }),
        );
        assert!(answer.len() <= super::MAX_ANSWER_BYTES);
        assert!(answer.contains("[…] - This changes files"), "{answer}");
    }

    /// An answer keeps the start of its reason however much escaping lengthens it.
    #[test]
    fn answers_keep_a_reason() {
        let reason = format!("hellnah: {}", "\u{1}".repeat(400));
        let told = Told {
            decision: Decision::AskUser,
            triggers: Vec::new(),
            reason,
        };
        let answer = bounded(told, |reason| serde_json::json!({ "reason": reason }));
        let answer: serde_json::Value = serde_json::from_str(&answer).unwrap();
        assert!(answer["reason"].as_str().unwrap().starts_with("hellnah:"));
    }

    /// A tool call's log line reads back as the call, one from before tools had names is not
    /// replayable, since it does not say which tool it was, and neither is a web or MCP tool's
    /// from before the log kept its input.
    #[test]
    fn reads_tool_records() {
        let edit = hellnah_engine::Action::edit("/w/a".to_owned());
        let line = serde_json::to_string(&edit).unwrap();
        assert_eq!(
            serde_json::from_str::<hellnah_engine::Action>(&line).unwrap(),
            edit
        );
        let old = r#"{"access": "write", "path": "/w/a"}"#;
        assert!(serde_json::from_str::<hellnah_engine::Action>(old).is_err());

        // A web or MCP tool's input reads back whole, an empty one included, while a line from
        // before the log kept it reads with none, which `replay` skips.
        for input in [serde_json::json!({}), serde_json::json!({"url": null})] {
            let fetch = super::tool("web:fetch".to_owned(), input);
            let line = serde_json::to_string(&fetch).unwrap();
            let read = serde_json::from_str::<hellnah_engine::Action>(&line).unwrap();
            assert_eq!(read, fetch);
            assert!(super::recorded(&read));
        }
        let before = r#"{"tool": "web:fetch", "files": []}"#;
        let read = serde_json::from_str::<hellnah_engine::Action>(before).unwrap();
        assert!(!super::recorded(&read));
        assert!(super::recorded(&edit));
        // A line that mixes a shell command's fields with a tool's is no action.
        let mixed = r#"{"command": "ls", "shells": ["bash"], "tool": "read", "files": []}"#;
        assert!(serde_json::from_str::<hellnah_engine::Action>(mixed).is_err());
    }
}
