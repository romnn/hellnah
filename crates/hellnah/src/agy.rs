//! The agy adapter: a `PreToolUse` payload in, the native answer out.
//!
//! | Decision | Answer |
//! | --- | --- |
//! | `always_deny` | `{"decision": "deny"}` with the reason |
//! | `ask_user` | `{"decision": "force_ask"}`, which headless agy turns into a deny |
//! | `allow` | `{"decision": "auto_approve"}` |
//! | `let_harness_decide` | no output |
//!
//! agy rejects an answer with a field it does not know, so the answer holds `decision` and
//! `reason` and nothing else.
//! It blocks a call whose hook fails in any way, a non-zero exit included.

use hellnah_engine::{Action, Context, Decision, Dialect, Environment, FileAccess};
use serde::Deserialize;
use serde_json::json;

use crate::{Asked, Call, Read};

/// The parts of a `PreToolUse` payload the adapter reads.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Payload {
    tool_call: ToolCall,
    cwd: String,
    /// The workspace roots, `--add-dir` directories included.
    #[serde(default)]
    workspace_paths: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct ToolCall {
    name: String,
    #[serde(default)]
    args: serde_json::Value,
}

/// Reads a `PreToolUse` payload, or says why it is none.
pub(crate) fn read(input: &str, environment: &Environment) -> Result<Read, String> {
    let payload: Payload = serde_json::from_str(input).map_err(|err| {
        format!("hellnah: the hook payload is not an agy PreToolUse payload: {err}")
    })?;
    Ok(Read {
        call: Call::new(&payload.tool_call.name, "/conversationId", "/toolCall/id"),
        asked: request(&payload, environment),
    })
}

/// Returns what a call asks, `None` for a tool the engine has no opinion on, or why the input
/// of a tool it knows is malformed.
fn request(payload: &Payload, environment: &Environment) -> Result<Option<Asked>, String> {
    let args = &payload.tool_call.args;
    let optional = |key: &str| {
        args.get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    };
    let required = |key: &str| {
        optional(key).ok_or_else(|| {
            format!(
                "hellnah: the {} payload has no string `{key}`",
                payload.tool_call.name
            )
        })
    };
    // The model may set a command's directory; it only resolves relative paths.
    let (action, cwd) = match payload.tool_call.name.as_str() {
        "run_command" => (
            Action::Shell {
                command: required("CommandLine")?,
                shells: vec![Dialect::Bash],
            },
            optional("Cwd").unwrap_or_else(|| payload.cwd.clone()),
        ),
        "read_file" => (
            Action::file("read", FileAccess::Read, required("Path")?),
            payload.cwd.clone(),
        ),
        "write_file" => (
            Action::file("write", FileAccess::Write, required("Path")?),
            payload.cwd.clone(),
        ),
        "edit_file" => (Action::edit(required("Path")?), payload.cwd.clone()),
        "search_web" => (
            crate::search(args, optional("query").as_deref()),
            payload.cwd.clone(),
        ),
        // agy calls every MCP tool through this one tool, by its server and its name.
        "call_mcp_tool" => {
            let arguments = args.get("Arguments").unwrap_or(&serde_json::Value::Null);
            match crate::mcp_tool(&required("ServerName")?, &required("ToolName")?, arguments) {
                Some(action) => (action, payload.cwd.clone()),
                None => return Ok(None),
            }
        }
        _ => return Ok(None),
    };
    let mut context = Context::reported(cwd, environment);
    context.workspace.clone_from(&payload.workspace_paths);
    Ok(Asked::new(context, vec![action]))
}

/// Returns the answer to print for what a verdict tells, with its final newline, or `None` to
/// stay silent.
pub(crate) fn answer(told: crate::Told) -> Option<String> {
    let decision = match told.decision {
        Decision::AlwaysDeny => "deny",
        Decision::AskUser => "force_ask",
        Decision::Allow => "auto_approve",
        Decision::LetHarnessDecide => return None,
    };
    Some(crate::bounded(
        told,
        |reason| json!({ "decision": decision, "reason": reason }),
    ))
}

#[cfg(test)]
mod tests {
    use super::{Payload, answer, request};
    use hellnah_engine::{Action, Decision, Dialect, Environment, FileAccess, Reason, Verdict};

    fn payload(json: &serde_json::Value) -> Payload {
        serde_json::from_value(json.clone()).unwrap()
    }

    /// Commands run in bash in their own directory when they name one, and the workspace is
    /// every root agy reports.
    #[test]
    fn reads_tool_calls() {
        let environment = Environment::default();
        let command = |args: serde_json::Value| {
            payload(&serde_json::json!({
                "cwd": "/w",
                "workspacePaths": ["/w", "/extra"],
                "toolCall": {"name": "run_command", "id": "call_1", "args": args},
            }))
        };
        let plain = request(
            &command(serde_json::json!({"CommandLine": "ls"})),
            &environment,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            plain.actions,
            [Action::Shell {
                command: "ls".to_owned(),
                shells: vec![Dialect::Bash]
            }]
        );
        assert_eq!(plain.context.cwd, "/w");
        assert_eq!(
            plain.context.workspace,
            vec!["/w".to_owned(), "/extra".to_owned()]
        );
        let elsewhere = command(serde_json::json!({"CommandLine": "ls", "Cwd": "/w/sub"}));
        let elsewhere = request(&elsewhere, &environment).unwrap().unwrap();
        assert_eq!(elsewhere.context.cwd, "/w/sub");

        let write = payload(&serde_json::json!({
            "cwd": "/w",
            "toolCall": {"name": "write_file", "args": {"Path": "/w/a", "Content": "x"}},
        }));
        assert_eq!(
            request(&write, &environment).unwrap().unwrap().actions,
            [Action::file("write", FileAccess::Write, "/w/a".to_owned())]
        );

        let other = payload(&serde_json::json!({
            "cwd": "/w",
            "toolCall": {"name": "view_file", "args": {}},
        }));
        assert!(request(&other, &environment).unwrap().is_none());
        // A tool the adapter knows, without the field it needs, is a malformed payload.
        assert!(request(&command(serde_json::json!({})), &environment).is_err());
    }

    /// File, web and MCP tools are named as in every harness, from the arguments agy 1.5.30
    /// sent.
    #[test]
    fn names_file_web_and_mcp_tools() {
        let actions = |name: &str, args: serde_json::Value| {
            let call = payload(&serde_json::json!({
                "cwd": "/w",
                "toolCall": {"name": name, "args": args},
            }));
            request(&call, &Environment::default())
                .unwrap()
                .map(|asked| asked.actions)
        };
        assert_eq!(
            actions(
                "read_file",
                serde_json::json!({"Path": "/w/a", "StartLine": 1})
            ),
            Some(vec![Action::file(
                "read",
                FileAccess::Read,
                "/w/a".to_owned()
            )]),
        );
        assert_eq!(
            actions(
                "edit_file",
                serde_json::json!({"Path": "/w/a", "Target": "x", "Replacement": "y"}),
            ),
            Some(vec![Action::edit("/w/a".to_owned())]),
        );
        assert_eq!(
            actions(
                "search_web",
                serde_json::json!({"query": "rust", "domain": "rust-lang.org"})
            ),
            Some(vec![crate::tool(
                "web:search".to_owned(),
                serde_json::json!({"query": "rust", "domain": "rust-lang.org"})
            )]),
        );
        let mcp = serde_json::json!({
            "ServerName": "micromux",
            "ToolName": "list_sessions",
            "Arguments": {"session": "hellnah"},
        });
        assert_eq!(
            actions("call_mcp_tool", mcp),
            Some(vec![crate::tool(
                "mcp:micromux/list_sessions".to_owned(),
                serde_json::json!({"session": "hellnah"})
            )])
        );

        // A server name with a `/` would read as another server's tool.
        let slashed = serde_json::json!({"ServerName": "a/b", "ToolName": "c"});
        assert_eq!(actions("call_mcp_tool", slashed), None);
    }

    /// Each decision maps to agy's own, in an answer with exactly the two fields agy accepts.
    #[test]
    fn answers_strictly() {
        let verdict = |decision| Verdict {
            decision,
            reasons: vec![Reason::plain("Because.")],
        };
        assert_eq!(
            answer(crate::Told::of(&verdict(Decision::LetHarnessDecide))),
            None
        );
        for (decision, native) in [
            (Decision::AlwaysDeny, "deny"),
            (Decision::AskUser, "force_ask"),
            (Decision::Allow, "auto_approve"),
        ] {
            let text = answer(crate::Told::of(&verdict(decision))).unwrap();
            let parsed: serde_json::Map<String, serde_json::Value> =
                serde_json::from_str(&text).unwrap();
            let keys: Vec<&str> = parsed.keys().map(String::as_str).collect();
            assert_eq!(keys, ["decision", "reason"]);
            assert_eq!(parsed["decision"], native);
            assert_eq!(parsed["reason"], "hellnah: Because.");
        }
    }
}
