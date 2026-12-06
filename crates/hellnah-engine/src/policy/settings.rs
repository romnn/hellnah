//! The `[settings]` table: how the hook runs, as opposed to what the rules decide.

use std::path::Path;

use serde::Deserialize;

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

/// The policy's settings, each with its default where the policy gives none.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// The file every decision is appended to, as written: absolute, or under `~/`.
    pub log: Option<String>,
    /// The files an allow may run, which become the built-in `programs` location.
    pub(super) programs: Option<Vec<String>>,
    /// Claude Code's settings.
    #[serde(default)]
    pub claude: HarnessSettings,
    /// Codex's settings.
    #[serde(default)]
    pub codex: HarnessSettings,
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
        let harnesses = [
            ("claude", self.claude),
            ("codex", self.codex),
            ("agy", self.agy),
            ("opencode", self.opencode),
            ("pi", self.pi),
        ];
        if self.log.is_none()
            && let Some((name, _)) = harnesses
                .iter()
                .find(|(_, settings)| settings.mode == Mode::LogOnly)
        {
            return Err(format!(
                "{name}.mode = \"log_only\" needs a `log` file to write to"
            ));
        }
        Ok(())
    }
}
