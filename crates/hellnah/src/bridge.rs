//! The adapter for the OpenCode plugin and the pi extension, which have no command hook and
//! run `hellnah hook opencode|pi` themselves.
//!
//! The shim writes one JSON object to stdin:
//!
//! ```text
//! {"tool": "...", "input": {...}, "cwd": "...", "workspace": ["..."], "session": "...", "id": "..."}
//! ```
//!
//! `tool` and `input` are the harness's own tool call, `cwd` its session directory, and
//! `workspace` the roots the shim trusts; `session` and `id` only name the call in the log.
//! hellnah answers with exactly one JSON object, `{"decision": "...", "reason": "..."}`, whose
//! decision is the policy's name for it, or `defer` in log-only mode, which lets the call
//! through.
//! The shim blocks the call on anything else: no answer, one it cannot read, a non-zero exit,
//! or a timeout.
//! How the shim turns each decision into its harness's answer is up to the shim.

use std::path::Path;

use hellnah_engine::{Action, Context, Dialect, Environment, FileAccess, Request, Verdict};
use serde::Deserialize;
use serde_json::json;

use crate::{Call, Harness, Read};

/// The answer in log-only mode, which lets the call go on as if hellnah were not there.
pub(crate) const DEFER: &str = "{\"decision\":\"defer\"}\n";

/// The parts of a shim's payload the adapter reads.
#[derive(Debug, Deserialize)]
struct Payload {
    tool: String,
    #[serde(default)]
    input: serde_json::Value,
    cwd: String,
    #[serde(default)]
    workspace: Vec<String>,
}

/// Reads a shim's payload, or says why it is none.
pub(crate) fn read(
    harness: Harness,
    input: &str,
    environment: &Environment,
) -> Result<Read, String> {
    let payload: Payload = serde_json::from_str(input)
        .map_err(|err| format!("hellnah: the payload is not a hellnah shim payload: {err}"))?;
    Ok(Read {
        call: Call::new(&payload.tool, &payload.cwd, "/session", "/id"),
        requests: requests(harness, &payload, environment),
    })
}

/// Returns the requests a call makes, none for a tool the engine has no opinion on, or why the
/// input of a tool it knows is malformed.
///
/// OpenCode and pi share the tools `read`, `write`, `edit` and `grep`, each with a `path`
/// argument; every other tool is only the one harness's.
fn requests(
    harness: Harness,
    payload: &Payload,
    environment: &Environment,
) -> Result<Vec<Request>, String> {
    let input = &payload.input;
    let optional = |key: &str| {
        input
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    };
    let required = |key: &str| {
        optional(key).ok_or_else(|| {
            format!(
                "hellnah: the {} payload has no string `{key}`",
                payload.tool
            )
        })
    };
    let file = |access, path| vec![Action::File { access, path }];
    let bash = |command| {
        vec![Action::Shell {
            command,
            shells: vec![Dialect::Bash],
        }]
    };
    let mut cwd = payload.cwd.clone();
    let actions = match (harness, payload.tool.as_str()) {
        // OpenCode names the shell `/bin/bash` and runs it in the call's `workdir`.
        (Harness::Opencode, "shell") => {
            if let Some(workdir) = optional("workdir") {
                cwd = workdir;
            }
            bash(required("command")?)
        }
        // pi runs bash when it finds it, in the session directory.
        (Harness::Pi, "bash") => bash(required("command")?),
        (_, "read") => {
            let path = required("path")?;
            // OpenCode's `read` lists a directory, a symlink to one included; pi's reads files.
            let lists = harness == Harness::Opencode && Path::new(&cwd).join(&path).is_dir();
            let access = if lists {
                FileAccess::List
            } else {
                FileAccess::Read
            };
            file(access, path)
        }
        (_, "write" | "edit") => file(FileAccess::Write, required("path")?),
        (Harness::Opencode, "patch") => crate::codex::patch_actions(&required("patchText")?)?,
        (_, "grep") => file(
            FileAccess::Search,
            optional("path").unwrap_or_else(|| payload.cwd.clone()),
        ),
        (Harness::Opencode, "glob") | (Harness::Pi, "find" | "ls") => file(
            FileAccess::List,
            optional("path").unwrap_or_else(|| payload.cwd.clone()),
        ),
        _ => return Ok(Vec::new()),
    };
    let mut context = Context::reported(cwd, environment);
    context.workspace.clone_from(&payload.workspace);
    Ok(actions
        .into_iter()
        .map(|action| Request {
            action,
            context: context.clone(),
        })
        .collect())
}

/// Returns the answer to print for a verdict, with its final newline.
pub(crate) fn answer(verdict: &Verdict) -> String {
    crate::bounded(
        format!("hellnah: {}", crate::reasons(verdict)),
        |reason| json!({ "decision": verdict.decision.name(), "reason": reason }),
    )
}

#[cfg(test)]
mod tests {
    use super::{DEFER, Payload, answer, requests};
    use crate::Harness;
    use hellnah_engine::{Action, Decision, Dialect, Environment, FileAccess, Verdict};

    fn payload(tool: &str, input: serde_json::Value) -> Payload {
        Payload {
            tool: tool.to_owned(),
            input,
            cwd: "/w".to_owned(),
            workspace: vec!["/w".to_owned()],
        }
    }

    fn actions(harness: Harness, tool: &str, input: serde_json::Value) -> Vec<Action> {
        requests(harness, &payload(tool, input), &Environment::default())
            .unwrap()
            .into_iter()
            .map(|request| request.action)
            .collect()
    }

    fn file(access: FileAccess, path: &str) -> Vec<Action> {
        vec![Action::File {
            access,
            path: path.to_owned(),
        }]
    }

    /// Each harness's shell runs in bash, OpenCode's in its `workdir`, and the workspace is
    /// what the shim reports.
    #[test]
    fn reads_shell_calls() {
        let environment = Environment::default();
        for (harness, tool) in [(Harness::Opencode, "shell"), (Harness::Pi, "bash")] {
            let input = serde_json::json!({"command": "ls", "workdir": "/w/sub"});
            let shell = requests(harness, &payload(tool, input), &environment).unwrap();
            let [shell] = shell.as_slice() else {
                panic!("expected one request, got {shell:?}");
            };
            assert_eq!(
                shell.action,
                Action::Shell {
                    command: "ls".to_owned(),
                    shells: vec![Dialect::Bash]
                }
            );
            assert_eq!(shell.context.workspace, vec!["/w".to_owned()]);
            // pi's bash has no `workdir`, so one in its input changes nothing.
            let cwd = if harness == Harness::Opencode {
                "/w/sub"
            } else {
                "/w"
            };
            assert_eq!(shell.context.cwd, cwd);
        }
        // The other harness's shell tool is one the engine has no opinion on.
        let input = serde_json::json!({"command": "ls"});
        assert_eq!(actions(Harness::Pi, "shell", input.clone()), []);
        assert_eq!(actions(Harness::Opencode, "bash", input), []);
    }

    /// File tools carry their path and access, a search or listing defaults to the session
    /// directory, and OpenCode's patch asks about every file it touches.
    #[test]
    fn reads_file_tools() {
        let path = serde_json::json!({"path": "/w/a"});
        // OpenCode's read lists a directory and reads anything else, a missing path included,
        // while pi's always reads.
        let crate_dir = env!("CARGO_MANIFEST_DIR");
        let manifest = format!("{crate_dir}/Cargo.toml");
        let missing = format!("{crate_dir}/no-such-file");
        for (harness, target, access) in [
            (Harness::Opencode, crate_dir, FileAccess::List),
            (Harness::Opencode, manifest.as_str(), FileAccess::Read),
            (Harness::Opencode, missing.as_str(), FileAccess::Read),
            (Harness::Pi, crate_dir, FileAccess::Read),
        ] {
            assert_eq!(
                actions(harness, "read", serde_json::json!({ "path": target })),
                file(access, target)
            );
        }
        for harness in [Harness::Opencode, Harness::Pi] {
            assert_eq!(
                actions(harness, "edit", path.clone()),
                file(FileAccess::Write, "/w/a")
            );
            assert_eq!(
                actions(harness, "grep", serde_json::json!({"pattern": "x"})),
                file(FileAccess::Search, "/w")
            );
        }
        assert_eq!(
            actions(
                Harness::Opencode,
                "glob",
                serde_json::json!({"pattern": "*"})
            ),
            file(FileAccess::List, "/w")
        );
        assert_eq!(
            actions(Harness::Pi, "ls", path.clone()),
            file(FileAccess::List, "/w/a")
        );
        let deletion = "*** Begin Patch\n*** Delete File: /w/a\n*** End Patch\n";
        assert_eq!(
            actions(
                Harness::Opencode,
                "patch",
                serde_json::json!({"patchText": deletion})
            ),
            file(FileAccess::Delete, "/w/a")
        );
        assert_eq!(actions(Harness::Pi, "webfetch", serde_json::json!({})), []);
        // A tool the adapter knows, without the field it needs, is a malformed payload.
        let missing = payload("write", serde_json::json!({"content": "x"}));
        assert!(requests(Harness::Pi, &missing, &Environment::default()).is_err());
    }

    /// Every decision, letting the harness decide included, gets one JSON object with the
    /// policy's name for it, and log-only mode defers.
    #[test]
    fn always_answers() {
        for decision in [
            Decision::AlwaysDeny,
            Decision::AskUser,
            Decision::Allow,
            Decision::LetHarnessDecide,
        ] {
            let verdict = Verdict {
                triggers: Vec::new(),
                decision,
                reasons: Vec::new(),
            };
            let parsed: serde_json::Value = serde_json::from_str(&answer(&verdict)).unwrap();
            assert_eq!(parsed["decision"], decision.name());
            assert_eq!(parsed["reason"], format!("hellnah: {}", decision.name()));
        }
        let defer: serde_json::Value = serde_json::from_str(DEFER).unwrap();
        assert_eq!(defer["decision"], "defer");
    }
}
