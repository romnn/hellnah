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
//! The hook decides in a child process of itself, which prints its mode, read from the settings
//! before the call, and then its verdict, and the hook alone writes the harness's answer. An
//! error, a panic, a crash, a payload longer than 16 MiB, a verdict the hook cannot read, and
//! no verdict within 5 seconds are each a deny in the harness's own terms, or once the mode is
//! log-only, the answer that lets the call go on. A policy that fails to load is answered as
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
//! OpenCode and pi shims need to let the call through. While the settings name a log, every
//! decision is appended to it; a record that cannot be written is reported on stderr, and the
//! decision stands.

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
        /// Decides the call itself, as the child process the hook supervises
        #[arg(long, hide = true)]
        decide: bool,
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
            decide: false,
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
        Command::Hook { harness, .. } => {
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

/// Returns an MCP tool's call with its `arguments` from the name `mcp__<server>__<tool>` that
/// Claude Code, Codex and pi give it.
///
/// It is `None` when the name is no MCP tool's, or when its `__` could fall in more than one
/// place, as in `docs___lookup`.
pub(crate) fn mcp_named(name: &str, arguments: &serde_json::Value) -> Option<Action> {
    let (server, tool) = name.strip_prefix("mcp__")?.split_once("__")?;
    if server.ends_with('_') || tool.starts_with('_') || tool.contains("__") {
        return None;
    }
    mcp_tool(server, tool, arguments)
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
) -> ExitCode {
    // A panic is reported once, below, instead of by the default hook.
    std::panic::set_hook(Box::new(|_| {}));
    let files = parsed(path);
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
    let mut stdout = std::io::stdout();
    if writeln!(stdout, "{}", json!({ "mode": mode }))
        .and_then(|()| stdout.flush())
        .is_err()
    {
        return ExitCode::from(BLOCKED);
    }
    let decided = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        decide(harness, files, environment, deadline)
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
    if let Some(log) = settings
        .as_ref()
        .and_then(|settings| settings.log.as_deref())
    {
        let time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        if let Some(line) = log_line(&decided, time) {
            let written = log_path(log, environment.home.as_deref())
                .and_then(|log| not_the_policy(log, path))
                .and_then(|log| {
                    append(&log, &line).map_err(|err| format!("{}: {err}", log.display()))
                });
            if let Err(err) = written {
                report(&format!("hellnah: cannot log to {err}"));
            }
        }
    }
    // The supervising hook answers the harness; the decision gives it only the verdict.
    let verdict = match decided.outcome {
        Ok(Some((_, verdict))) => verdict,
        Ok(None) => Verdict {
            decision: Decision::LetHarnessDecide,
            reasons: Vec::new(),
        },
        Err(message) => {
            report(&message);
            return ExitCode::from(BLOCKED);
        }
    };
    let verdict = match harness {
        Harness::Codex => codex::for_event(
            verdict,
            &decided.input,
            settings
                .as_ref()
                .is_some_and(|settings| settings.codex.approve_escalations),
        ),
        _ => verdict,
    };
    let told = Told::of(&verdict).cut();
    let told = json!({
        "decision": told.decision.name(),
        "triggers": told.triggers,
        "reason": told.reason,
    });
    if writeln!(std::io::stdout(), "{told}").is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(BLOCKED)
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

/// How long the hook takes at most before it blocks the call. The harnesses' default hook
/// timeouts are longer: 600 seconds in Claude Code and Codex, 30 in agy, and 10 in the OpenCode
/// and pi shims.
const DEADLINE: Duration = Duration::from_secs(5);

/// Answers a hook call by running the decision in a child process of this program, so that
/// every way the decision can fail, a crash, an abort, running out of memory or time, or an
/// answer the harness cannot read included, ends in an answer this process gives: a deny in
/// the harness's own terms, or in log-only mode the answer that lets the call go on.
///
/// The decision prints the mode first, as soon as it has read the settings, and then its
/// verdict. A failure before the mode arrives is a deny.
fn supervise(harness: Harness, policy: Option<&Path>) -> ExitCode {
    let mode = std::sync::Arc::new(std::sync::OnceLock::new());
    let logging = || mode.get() == Some(&Mode::LogOnly);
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
        .arg("--decide")
        .stdin(std::process::Stdio::inherit())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(err) => {
            return fail(harness, false, &format!("cannot start the decision: {err}"));
        }
    };
    let readers = (
        child
            .stdout
            .take()
            .map(|pipe| drain(pipe, MAX_DECISION_BYTES + 1, Some(mode.clone()))),
        child
            .stderr
            .take()
            .map(|pipe| drain(pipe, MAX_REPORT_BYTES, None)),
    );
    let (Some(Ok(stdout)), Some(Ok(stderr))) = readers else {
        child.kill().ok();
        return fail(harness, false, "cannot read the decision");
    };
    let started = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < DEADLINE => {
                std::thread::sleep(Duration::from_millis(5));
            }
            // The answer goes out at once: a child stuck in the kernel may not end when killed.
            Ok(None) | Err(_) => {
                child.kill().ok();
                let reason = format!("did not decide within {} seconds", DEADLINE.as_secs());
                return fail(harness, logging(), &reason);
            }
        }
    };
    let (Ok(Ok(stdout)), Ok(Ok(stderr))) = (stdout.join(), stderr.join()) else {
        return fail(harness, logging(), "cannot read the decision");
    };
    // What a decision reports beside its answer, such as a log it could not write, passes on
    // as far as stderr takes it.
    if status.success() || logging() {
        std::io::stderr().write_all(&stderr).ok();
    }
    match status.code() {
        // A call in log-only mode goes on, as if the hook were not there.
        Some(0) if logging() => let_go(harness),
        Some(0) => match after_mode(&stdout).and_then(printed_told) {
            Some(told) => respond(harness, told),
            None => fail(harness, logging(), "gave a verdict the hook cannot read"),
        },
        Some(BLOCKED_CODE) => {
            let message = String::from_utf8_lossy(&stderr);
            let message = message.trim();
            let message = message.strip_prefix("hellnah: ").unwrap_or(message);
            fail(harness, logging(), message)
        }
        _ => fail(harness, logging(), &format!("failed: {status}")),
    }
}

/// [`BLOCKED`] as a process's status code.
const BLOCKED_CODE: i32 = BLOCKED as i32;

/// The most of the decision's stderr the hook keeps, enough for its reason.
const MAX_REPORT_BYTES: usize = 4096;

/// Reads a pipe to its end on a thread of its own, keeping its first `keep` bytes, so that a
/// child writing more than the pipe holds still finishes.
fn drain(
    pipe: impl std::io::Read + Send + 'static,
    keep: usize,
    mode: Option<std::sync::Arc<std::sync::OnceLock<Mode>>>,
) -> std::io::Result<std::thread::JoinHandle<std::io::Result<Vec<u8>>>> {
    std::thread::Builder::new().spawn(move || {
        let mut pipe = pipe;
        let mut kept = Vec::new();
        let mut chunk = [0; 4096];
        let mut mode = mode;
        loop {
            let read = pipe.read(&mut chunk)?;
            if read == 0 {
                return Ok(kept);
            }
            let room = keep.saturating_sub(kept.len()).min(read);
            kept.extend(chunk.iter().take(room));
            // The mode is published as soon as its line is whole, for a decision that then
            // fails to finish, and its line is read once.
            if kept.contains(&b'\n')
                && let Some(mode) = mode.take()
                && let Some(printed) = printed_mode(&kept)
            {
                mode.set(printed).ok();
            }
        }
    })
}

/// The longest mode line the hook reads from its decision.
const MAX_MODE_BYTES: usize = 64;

/// The most the hook reads from its decision: the mode line, its newline and the verdict.
const MAX_DECISION_BYTES: usize = MAX_MODE_BYTES + 1 + MAX_VERDICT_BYTES;

/// Returns the mode the decision printed as its first line, if that line is whole and a mode.
fn printed_mode(printed: &[u8]) -> Option<Mode> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Printed {
        mode: Mode,
    }
    let (line, _) = printed.split_at_checked(printed.iter().position(|&byte| byte == b'\n')?)?;
    // A struct also reads from an array, which no mode line is.
    if line.len() > MAX_MODE_BYTES || line.first() != Some(&b'{') {
        return None;
    }
    serde_json::from_slice::<Printed>(line)
        .ok()
        .map(|printed| printed.mode)
}

/// Returns what the decision printed after its mode line, or `None` without one.
fn after_mode(printed: &[u8]) -> Option<&[u8]> {
    printed_mode(printed)?;
    let end = printed.iter().position(|&byte| byte == b'\n')?;
    printed.get(end + 1..)
}

/// The longest verdict the hook reads from its decision.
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
) -> Decided {
    let mut bytes = Vec::new();
    let read = std::io::stdin()
        .take(MAX_PAYLOAD_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| format!("hellnah: cannot read the hook payload: {err}"))
        .and_then(|read| {
            if u64::try_from(read).unwrap_or(u64::MAX) > MAX_PAYLOAD_BYTES {
                return Err(format!(
                    "hellnah: the hook payload is longer than {} MiB",
                    MAX_PAYLOAD_BYTES >> 20
                ));
            }
            String::from_utf8(std::mem::take(&mut bytes))
                .map_err(|err| format!("hellnah: the hook payload is not UTF-8: {err}"))
        });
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
    match read {
        Ok(Read { call, asked }) => Decided {
            input,
            call: Some(call),
            outcome: asked.map(|asked| {
                asked.map(|asked| {
                    let verdict = match compiled(files) {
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
/// has no opinion on: when it ran, `time` in seconds since the Unix epoch, which call it was,
/// and what the hook decided or why it could not.
///
/// The `context` and `actions` are what the call asked, all that its decision read besides the
/// policy and the filesystem, so that `hellnah replay` can decide it again.
/// A file tool's line holds its path, never the content it writes.
fn log_line(decided: &Decided, time: u64) -> Option<String> {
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
        Ok(None) => return None,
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
        Call, Decided, Decision, MAX_REASONS_BYTES, MAX_VERDICT_BYTES, Mode, Reason, Told, Verdict,
        after_mode, bounded, log_line, printed_mode, printed_told,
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
            serde_json::from_str(&log_line(&decided, 0).unwrap()).unwrap();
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

    /// The hook reads the mode only from a whole first line, and the verdict after it.
    #[test]
    fn reads_the_mode_line_first() {
        let printed = b"{\"mode\":\"log_only\"}\n{\"decision\":\"allow\"}";
        assert_eq!(printed_mode(printed), Some(Mode::LogOnly));
        assert_eq!(after_mode(printed), Some(&b"{\"decision\":\"allow\"}"[..]));
        assert_eq!(printed_mode(b"{\"mode\":\"log_only\"}"), None);
        assert_eq!(printed_mode(b"[\"log_only\"]\n"), None);
        // A verdict without its mode line is not read.
        let verdict = b"{\"decision\":\"allow\",\"reasons\":[]}\n";
        assert_eq!(after_mode(verdict), None);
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
