//! What a harness asks about, independent of the harness.

use std::collections::{BTreeMap, BTreeSet};

/// One tool call a harness wants to run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    /// The operation itself.
    pub action: Action,
    /// Where it runs.
    pub context: Context,
}

/// The operation of a tool call, written in a log line as `{"command", "shells"}` or
/// `{"tool", "files", "input"}`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Action {
    /// A shell command line.
    Shell {
        /// The command text as the model wrote it.
        command: String,
        /// Every shell the harness may run it with.
        ///
        /// Each modeled candidate is analyzed, and an unmodeled one makes the call opaque.
        shells: Vec<Dialect>,
    },
    /// Any other tool: a file tool, an MCP tool or a web tool.
    Tool {
        /// Its name, the same in every harness: `read`, `write`, `edit`, `search` or `list` for
        /// a file tool, `mcp:<server>/<tool>` for an MCP tool, `web:fetch` or `web:search`.
        tool: String,
        /// The files it names, and what it does with each.
        files: Vec<FileUse>,
        /// What an MCP or web tool is asked: an MCP tool's arguments as the model wrote them,
        /// and a web tool's arguments with `url` for `web:fetch` and `query` for `web:search`,
        /// named alike in every harness and `null` where the harness does not give one.
        ///
        /// A file tool has none, since its files say what it acts on, so no file's content
        /// reaches a log or a check; `None` for any other tool is a log line from before the
        /// log kept the input.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input: Option<serde_json::Value>,
    },
}

/// One file a tool names, and what it does with it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileUse {
    /// What the tool does with the file.
    pub access: FileAccess,
    /// The path, absolute or relative to the working directory.
    pub path: String,
}

impl Action {
    /// Returns the call of a tool that names no file, such as an MCP tool, with what it is
    /// asked, where a web tool's input always holds the key every harness names alike: `url`
    /// for `web:fetch` and `query` for `web:search`, `null` when it gives none.
    #[must_use]
    pub fn named(tool: String, input: serde_json::Value) -> Self {
        let key = match tool.as_str() {
            "web:fetch" => Some("url"),
            "web:search" => Some("query"),
            _ => None,
        };
        let input = match (key, input) {
            (Some(key), serde_json::Value::Object(mut arguments)) => {
                arguments.entry(key).or_insert(serde_json::Value::Null);
                serde_json::Value::Object(arguments)
            }
            (_, input) => input,
        };
        Self::Tool {
            tool,
            files: Vec::new(),
            input: Some(input),
        }
    }

    /// Returns a file tool's call on one file.
    #[must_use]
    pub fn file(tool: &str, access: FileAccess, path: String) -> Self {
        Self::Tool {
            tool: tool.to_owned(),
            files: vec![FileUse { access, path }],
            input: None,
        }
    }

    /// Returns the `edit` tool's call on one file, which it reads to find what it replaces and
    /// then writes.
    #[must_use]
    pub fn edit(path: String) -> Self {
        Self::Tool {
            tool: "edit".to_owned(),
            files: vec![
                FileUse {
                    access: FileAccess::Read,
                    path: path.clone(),
                },
                FileUse {
                    access: FileAccess::Write,
                    path,
                },
            ],
            input: None,
        }
    }
}

/// What a file tool does with its path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileAccess {
    /// Reads one file.
    Read,
    /// Creates or changes one file.
    Write,
    /// Removes one file, or a symlink itself rather than what it points to.
    Delete,
    /// Reads every file below a directory, as a content search does.
    Search,
    /// Lists the names below a directory.
    List,
}

/// A shell the harness may run a command with.
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Dialect {
    /// GNU bash.
    Bash,
    /// zsh, read through the bash parser.
    Zsh,
    /// A POSIX `sh`, such as dash.
    Sh,
    /// A shell the engine does not model, such as PowerShell, named as the harness reported it.
    Unmodeled(String),
}

/// Where a tool call runs, as the harness reports it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Context {
    /// The working directory, which must be absolute to be used.
    ///
    /// It only resolves relative paths; it is not a workspace root.
    pub cwd: String,
    /// The trusted workspace roots, which make up the `workspace` location.
    pub workspace: Vec<String>,
    /// The temporary directories, which make up the `tmp` location.
    pub tmp: Vec<String>,
    /// The variables whose value at the shell's start the harness reports, `None` for one it
    /// reports unset.
    ///
    /// `HOME` gives `~` and the `home` location, `PATH` finds programs and `CDPATH` steers
    /// `cd`, and the variables of [`REPORTED`] choose a repository or a shell; every variable not
    /// listed is unknown.
    pub environment: BTreeMap<String, Option<String>>,
    /// The names of the variables in the environment the shell starts with, which every
    /// program it runs inherits.
    ///
    /// A variable the command assigns outside this set, and never exports, stays in the shell,
    /// unless the shell gives its name a meaning of its own.
    pub exported: BTreeSet<String>,
    /// The functions the shell defines before the command runs, such as the user's startup
    /// files do, whose bodies are unknown; calling one is opaque.
    pub functions: BTreeSet<String>,
    /// The aliases the shell defines before the command runs; a command named by one is
    /// opaque.
    pub aliases: BTreeSet<String>,
}

/// What a harness reports about the shell a call runs in, besides its working directory.
///
/// Every field is `None` when the harness does not report it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Environment {
    /// `$HOME`; unknown when it is not reported.
    pub home: Option<String>,
    /// `$PATH`; unknown when it is not reported.
    pub path: Option<String>,
    /// `$CDPATH`; unset when it is not reported.
    pub cdpath: Option<String>,
    /// The directory the session started in, which is the workspace.
    pub project_dir: Option<String>,
    /// `$TMPDIR`, a temporary directory besides `/tmp`.
    pub tmpdir: Option<String>,
    /// The values of the variables of [`REPORTED`] that are set.
    pub values: BTreeMap<String, String>,
    /// The name of every variable in the environment the shell starts with, whose values are
    /// unknown but for the ones above.
    pub names: BTreeSet<String>,
}

/// The variables besides `HOME`, `PATH`, `CDPATH` and `TMPDIR` whose values a harness reports:
/// those that choose the repository gh acts on, where git reads its user config, and the user's
/// shell, which runs the code flock, script and tmux get.
pub const REPORTED: &[&str] = &[
    "GH_HOST",
    "GH_PROMPT_DISABLED",
    "GH_REPO",
    "SHELL",
    "XDG_CONFIG_HOME",
];

impl Context {
    /// Returns the context of a call that runs in `cwd`, in the environment a harness reports.
    ///
    /// `/tmp` is always a temporary directory, and the working directory is no workspace
    /// root, since it follows the agent's `cd`s.
    #[must_use]
    pub fn reported(cwd: String, environment: &Environment) -> Self {
        let mut tmp = vec!["/tmp".to_owned()];
        tmp.extend(
            environment
                .tmpdir
                .iter()
                .map(|directory| directory.trim_end_matches('/').to_owned())
                .filter(|directory| !directory.is_empty()),
        );
        let mut values = BTreeMap::new();
        if let Some(home) = &environment.home {
            values.insert("HOME".to_owned(), Some(home.clone()));
        }
        if let Some(path) = &environment.path {
            values.insert("PATH".to_owned(), Some(path.clone()));
        }
        values.insert("CDPATH".to_owned(), environment.cdpath.clone());
        for (name, value) in &environment.values {
            values.insert(name.clone(), Some(value.clone()));
        }
        Self {
            cwd,
            workspace: environment.project_dir.iter().cloned().collect(),
            tmp,
            environment: values,
            exported: environment.names.clone(),
            functions: BTreeSet::new(),
            aliases: BTreeSet::new(),
        }
    }

    /// Returns the functions every bash started in the environment defines: those a shell above
    /// it exported, which bash passes on as variables named `BASH_FUNC_NAME%%`.
    pub(crate) fn exported_functions(&self) -> impl Iterator<Item = &str> {
        self.exported
            .iter()
            .filter_map(|name| name.strip_prefix("BASH_FUNC_")?.strip_suffix("%%"))
    }

    /// Returns the home directory the environment reports.
    #[must_use]
    pub fn home(&self) -> Option<&str> {
        self.environment.get("HOME")?.as_deref()
    }
}
