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
//! The OpenCode plugin adds `"mcp": {"server": "...", "tool": "..."}` for a tool of a connected
//! MCP server, since OpenCode's own name for it, `<server>_<tool>`, splits more than one way.
//! hellnah answers with exactly one JSON object, `{"decision": "...", "reason": "..."}`, whose
//! decision is the policy's name for it, or `defer` in log-only mode, which lets the call
//! through.
//! The shim blocks the call on anything else: no answer, one it cannot read, a non-zero exit,
//! or a timeout.
//! How the shim turns each decision into its harness's answer is up to the shim.

use std::path::Path;

use hellnah_engine::{Action, Context, Dialect, Environment, FileAccess};
use serde::Deserialize;
use serde_json::json;

use crate::{Asked, Call, Harness, Read};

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
    mcp: Option<McpTool>,
}

/// An MCP tool as OpenCode registers it: the server, and the tool's name on it.
#[derive(Debug, Deserialize)]
struct McpTool {
    server: String,
    tool: String,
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
        call: Call::new(&payload.tool, "/session", "/id"),
        asked: requests(harness, &payload, environment),
    })
}

/// Returns what a call asks, `None` for a tool the engine has no opinion on, or why the input
/// of a tool it knows is malformed.
///
/// OpenCode and pi share the tools `read`, `write`, `edit` and `grep`, each with a `path`
/// argument; every other tool is only the one harness's.
fn requests(
    harness: Harness,
    payload: &Payload,
    environment: &Environment,
) -> Result<Option<Asked>, String> {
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
    let file = |tool, access, path| vec![Action::file(tool, access, path)];
    let bash = |command| {
        vec![Action::Shell {
            command,
            shells: vec![Dialect::Bash],
        }]
    };
    let mut cwd = payload.cwd.clone();
    let actions = match (harness, payload.tool.as_str()) {
        (Harness::Opencode, _) if let Some(mcp) = &payload.mcp => {
            match crate::mcp_tool(&mcp.server, &mcp.tool, input) {
                Some(action) => vec![action],
                None => return Ok(None),
            }
        }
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
            file("read", access, path)
        }
        (_, "write") => file("write", FileAccess::Write, required("path")?),
        (_, "edit") => vec![Action::edit(required("path")?)],
        (Harness::Opencode, "patch") => vec![crate::codex::patch(&required("patchText")?)?],
        (_, "grep") => file(
            "search",
            FileAccess::Search,
            optional("path").unwrap_or_else(|| payload.cwd.clone()),
        ),
        (Harness::Opencode, "glob") | (Harness::Pi, "find" | "ls") => file(
            "list",
            FileAccess::List,
            optional("path").unwrap_or_else(|| payload.cwd.clone()),
        ),
        (Harness::Opencode, "webfetch") => vec![crate::fetch(input, optional("url").as_deref())],
        (Harness::Opencode, "websearch") => {
            vec![crate::search(input, optional("query").as_deref())]
        }
        // pi names an MCP tool as Claude Code does, whether the model or a codemode script calls it.
        (Harness::Pi, name) => match crate::mcp_named(name, input) {
            Some(action) => vec![action],
            None => return Ok(None),
        },
        _ => return Ok(None),
    };
    let mut context = Context::reported(cwd, environment);
    context.workspace.clone_from(&payload.workspace);
    Ok(Asked::new(context, actions))
}

/// Returns the answer to print for what a verdict tells, with its final newline.
pub(crate) fn answer(told: crate::Told) -> String {
    let decision = told.decision.name();
    crate::bounded(
        told,
        |reason| json!({ "decision": decision, "reason": reason }),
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
            mcp: None,
        }
    }

    fn actions(harness: Harness, tool: &str, input: serde_json::Value) -> Vec<Action> {
        requests(harness, &payload(tool, input), &Environment::default())
            .unwrap()
            .map_or_else(Vec::new, |asked| asked.actions)
    }

    fn file(tool: &str, access: FileAccess, path: &str) -> Vec<Action> {
        vec![Action::file(tool, access, path.to_owned())]
    }

    /// Each harness's shell runs in bash, OpenCode's in its `workdir`, and the workspace is
    /// what the shim reports.
    #[test]
    fn reads_shell_calls() {
        let environment = Environment::default();
        for (harness, tool) in [(Harness::Opencode, "shell"), (Harness::Pi, "bash")] {
            let input = serde_json::json!({"command": "ls", "workdir": "/w/sub"});
            let shell = requests(harness, &payload(tool, input), &environment)
                .unwrap()
                .unwrap();
            assert_eq!(
                shell.actions,
                [Action::Shell {
                    command: "ls".to_owned(),
                    shells: vec![Dialect::Bash]
                }]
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
                file("read", access, target)
            );
        }
        for harness in [Harness::Opencode, Harness::Pi] {
            let input = serde_json::json!({"path": "/w/a", "content": "x"});
            assert_eq!(
                actions(harness, "write", input.clone()),
                file("write", FileAccess::Write, "/w/a")
            );
            assert_eq!(
                actions(harness, "edit", input),
                vec![Action::edit("/w/a".to_owned())]
            );
            assert_eq!(
                actions(harness, "grep", serde_json::json!({"pattern": "x"})),
                file("search", FileAccess::Search, "/w")
            );
        }
        assert_eq!(
            actions(
                Harness::Opencode,
                "glob",
                serde_json::json!({"pattern": "*"})
            ),
            file("list", FileAccess::List, "/w")
        );
        assert_eq!(
            actions(Harness::Pi, "ls", path.clone()),
            file("list", FileAccess::List, "/w/a")
        );
        let deletion = "*** Begin Patch\n*** Delete File: /w/a\n*** End Patch\n";
        assert_eq!(
            actions(
                Harness::Opencode,
                "patch",
                serde_json::json!({"patchText": deletion})
            ),
            file("edit", FileAccess::Delete, "/w/a")
        );
        assert_eq!(actions(Harness::Pi, "webfetch", serde_json::json!({})), []);
        // A tool the adapter knows, without the field it needs, is a malformed payload.
        let missing = payload("write", serde_json::json!({"content": "x"}));
        assert!(requests(Harness::Pi, &missing, &Environment::default()).is_err());
    }

    /// OpenCode's web tools and the MCP tool the plugin names, and pi's `mcp__` names, are
    /// named as in every harness; a tool OpenCode namespaces without the plugin's pair is not.
    #[test]
    fn names_mcp_and_web_tools() {
        let fetch = serde_json::json!({"url": "https://example.com", "format": "html"});
        assert_eq!(
            actions(Harness::Opencode, "webfetch", fetch),
            [crate::tool(
                "web:fetch".to_owned(),
                serde_json::json!({"url": "https://example.com", "format": "html"})
            )]
        );
        let search = serde_json::json!({"query": "rust"});
        assert_eq!(
            actions(Harness::Opencode, "websearch", search),
            [crate::tool(
                "web:search".to_owned(),
                serde_json::json!({"query": "rust"})
            )]
        );
        let arguments = serde_json::json!({"query": "x"});
        let tool = |name: &str| vec![crate::tool(name.to_owned(), arguments.clone())];

        // `team_docs_lookup` could be server `team` or `team_docs`; only the plugin's pair, as
        // it serializes it, settles it.
        let mcp = |pair: serde_json::Value| {
            let mut payload = serde_json::json!({
                "tool": "team_docs_lookup",
                "input": {"query": "x"},
                "cwd": "/w",
            });
            if !pair.is_null() {
                payload["mcp"] = pair;
            }
            let payload = serde_json::from_value(payload).unwrap();
            requests(Harness::Opencode, &payload, &Environment::default())
                .unwrap()
                .map(|asked| asked.actions)
        };
        assert_eq!(mcp(serde_json::Value::Null), None);
        let pair = serde_json::json!({"server": "team_docs", "tool": "lookup"});
        assert_eq!(mcp(pair), Some(tool("mcp:team_docs/lookup")));

        let pi = serde_json::json!({"query": "x"});
        assert_eq!(
            actions(Harness::Pi, "mcp__probe__lookup", pi),
            tool("mcp:probe/lookup")
        );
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
                decision,
                reasons: Vec::new(),
            };
            let parsed: serde_json::Value =
                serde_json::from_str(&answer(crate::Told::of(&verdict))).unwrap();
            assert_eq!(parsed["decision"], decision.name());
            assert_eq!(parsed["reason"], format!("hellnah: {}", decision.name()));
        }
        let defer: serde_json::Value = serde_json::from_str(DEFER).unwrap();
        assert_eq!(defer["decision"], "defer");
    }
}
