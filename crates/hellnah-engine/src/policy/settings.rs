//! The `[settings]` table: how the hook runs, as opposed to what the rules decide.

use std::collections::BTreeSet;
use std::path::Path;

use serde::Deserialize;

use crate::shell::Value;

/// Whether the hook answers a harness, or only records what it would answer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// The hook answers the harness.
    #[default]
    Answer,
    /// The hook logs its decision and lets the call go on as if it were not there.
    LogOnly,
}

/// The settings for one harness.
#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessSettings {
    /// Whether the hook answers this harness.
    #[serde(default)]
    pub mode: Mode,
}

/// Codex's settings.
#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodexSettings {
    /// Whether the hook answers Codex.
    #[serde(default)]
    pub mode: Mode,
    /// Whether the hook approves an escalation the policy allows, so Codex's reviewer or the
    /// user is not asked about it.
    #[serde(default)]
    pub approve_escalations: bool,
}

/// The policy's settings, each with its default where the policy gives none.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// The file every decision is appended to, as written: absolute, or under `~/`.
    pub log: Option<String>,
    /// The files an allow may run, which become the built-in `programs` location.
    pub(super) programs: Option<Vec<String>>,
    /// Environment variables that change what no command does, such as `RUST_LOG`, whose
    /// assignment leaves a command as decidable as without it.
    #[serde(default)]
    pub(crate) plain_variables: PlainVariables,
    /// Claude Code's settings.
    #[serde(default)]
    pub claude: HarnessSettings,
    /// Codex's settings.
    #[serde(default)]
    pub codex: CodexSettings,
    /// agy's settings.
    #[serde(default)]
    pub agy: HarnessSettings,
    /// OpenCode's settings.
    #[serde(default)]
    pub opencode: HarnessSettings,
    /// pi's settings.
    #[serde(default)]
    pub pi: HarnessSettings,
}

/// The variables a policy calls plain: `NAME`, whatever its value, or `NAME=value`, with that
/// value alone.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(transparent)]
pub(crate) struct PlainVariables(BTreeSet<String>);

impl PlainVariables {
    /// Returns whether the policy calls a variable with this value plain.
    pub(crate) fn covers(&self, name: &str, value: &Value) -> bool {
        self.0.contains(name)
            || matches!(value, Value::Literal(text) if self.0.contains(&format!("{name}={text}")))
    }
}

impl Settings {
    /// Returns why the settings are not valid, if they are not.
    pub(super) fn check(&self) -> Result<(), String> {
        if let Some(log) = &self.log {
            if !(log.starts_with("~/") || Path::new(log).is_absolute()) {
                return Err(format!("log {log:?} must be absolute or start with `~/`"));
            }
            // The policy directory reads every `*.toml` file in it as policy.
            if Path::new(log)
                .extension()
                .is_some_and(|extension| extension == "toml")
            {
                return Err(format!("log {log:?} must not be a `*.toml` file"));
            }
        }
        let refused = |entry: &&String| match entry.split_once('=') {
            Some((name, _)) => !names_program(name) && !may_be_plain(name),
            None => !may_be_plain(entry),
        };
        if let Some(entry) = self.plain_variables.0.iter().find(refused) {
            return Err(format!(
                "plain_variables cannot hold {entry:?}: it names no variable, or one that the \
                 shell or the loader reads to decide what runs"
            ));
        }
        let harnesses = [
            ("claude", self.claude.mode),
            ("codex", self.codex.mode),
            ("agy", self.agy.mode),
            ("opencode", self.opencode.mode),
            ("pi", self.pi.mode),
        ];
        if self.log.is_none()
            && let Some((name, _)) = harnesses.iter().find(|(_, mode)| *mode == Mode::LogOnly)
        {
            return Err(format!(
                r#"{name}.mode = "log_only" needs a `log` file to write to"#
            ));
        }
        Ok(())
    }
}

/// Returns whether a variable only names a program for other programs to start, so that its value
/// settles what it does.
fn names_program(name: &str) -> bool {
    matches!(
        name,
        "BROWSER"
            | "EDITOR"
            | "GH_BROWSER"
            | "GH_EDITOR"
            | "GH_PAGER"
            | "GIT_EDITOR"
            | "GIT_PAGER"
            | "GIT_SEQUENCE_EDITOR"
            | "KUBE_EDITOR"
            | "PAGER"
            | "VISUAL"
    )
}

/// Returns whether a policy may declare a variable plain whatever its value: a variable name that
/// neither hellnah reads for itself nor the shell, the dynamic loader or a program reads to choose
/// what runs.
pub(crate) fn may_be_plain(name: &str) -> bool {
    // The names hellnah reads, which keep their meaning however a policy calls them.
    const READ: &[&str] = &["POSIXLY_CORRECT"];
    const READ_PREFIXES: &[&str] = &["GH_", "GIT_", "KUBE"];
    // The names that choose code: the shells', the loader's and that of ripgrep's config, which
    // may name a program to run.
    const RUNS: &[&str] = &[
        "BASH_CMDS",
        "BASH_ENV",
        "BASH_LOADABLES_PATH",
        "BASHOPTS",
        "ENV",
        "EXECIGNORE",
        "FCEDIT",
        "FIGNORE",
        "FPATH",
        "GCONV_PATH",
        "GLIBC_TUNABLES",
        "GLOBIGNORE",
        "LOCPATH",
        "MODULE_PATH",
        "NLSPATH",
        "NULLCMD",
        "PROMPT_COMMAND",
        "PS4",
        "READNULLCMD",
        "RIPGREP_CONFIG_PATH",
        "SHELLOPTS",
        "ZDOTDIR",
    ];
    const RUNS_PREFIXES: &[&str] = &["DYLD_", "LD_", "MALLOC_"];
    let mut characters = name.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
        && !names_program(name)
        && !crate::shell::shell_reads(name)
        && !crate::request::REPORTED.contains(&name)
        && !READ.contains(&name)
        && !RUNS.contains(&name)
        && !READ_PREFIXES
            .iter()
            .chain(RUNS_PREFIXES)
            .any(|prefix| name.starts_with(prefix))
}
