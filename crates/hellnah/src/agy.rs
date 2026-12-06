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

use hellnah_engine::{
    Action, Context, Decision, Dialect, Environment, FileAccess, Request, Verdict,
};
use serde::Deserialize;
use serde_json::json;

use crate::{Call, Read};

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
        call: Call::new(
            &payload.tool_call.name,
            &payload.cwd,
            "/conversationId",
            "/toolCall/id",
        ),
        requests: request(&payload, environment).map(|request| request.into_iter().collect()),
    })
}

/// Returns the request a call makes, `None` for a tool the engine has no opinion on, or why
/// the input of a tool it knows is malformed.
fn request(payload: &Payload, environment: &Environment) -> Result<Option<Request>, String> {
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
        "write_file" => (
            Action::File {
                access: FileAccess::Write,
                path: required("Path")?,
            },
            payload.cwd.clone(),
        ),
        _ => return Ok(None),
    };
    let mut context = Context::reported(cwd, environment);
    context.workspace.clone_from(&payload.workspace_paths);
    Ok(Some(Request { action, context }))
}

/// Returns the answer to print for a verdict, with its final newline, or `None` to stay
/// silent.
pub(crate) fn answer(verdict: &Verdict) -> Option<String> {
    let decision = match verdict.decision {
        Decision::AlwaysDeny => "deny",
        Decision::AskUser => "force_ask",
        Decision::Allow => "auto_approve",
        Decision::LetHarnessDecide => return None,
    };
    Some(crate::bounded(
        format!("hellnah: {}", crate::reasons(verdict)),
        |reason| json!({ "decision": decision, "reason": reason }),
    ))
}

#[cfg(test)]
mod tests {
    use super::{Payload, answer, request};
    use hellnah_engine::{Action, Decision, Dialect, Environment, FileAccess, Verdict};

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
            plain.action,
            Action::Shell {
                command: "ls".to_owned(),
                shells: vec![Dialect::Bash]
            }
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
            request(&write, &environment).unwrap().unwrap().action,
            Action::File {
                access: FileAccess::Write,
                path: "/w/a".to_owned()
            }
        );

        let other = payload(&serde_json::json!({
            "cwd": "/w",
            "toolCall": {"name": "view_file", "args": {}},
        }));
        assert!(request(&other, &environment).unwrap().is_none());
        // A tool the adapter knows, without the field it needs, is a malformed payload.
        assert!(request(&command(serde_json::json!({})), &environment).is_err());
    }

    /// Each decision maps to agy's own, in an answer with exactly the two fields agy accepts.
    #[test]
    fn answers_strictly() {
        let verdict = |decision| Verdict {
            triggers: Vec::new(),
            decision,
            reasons: vec!["Because.".to_owned()],
        };
        assert_eq!(answer(&verdict(Decision::LetHarnessDecide)), None);
        for (decision, native) in [
            (Decision::AlwaysDeny, "deny"),
            (Decision::AskUser, "force_ask"),
            (Decision::Allow, "auto_approve"),
        ] {
            let text = answer(&verdict(decision)).unwrap();
            let parsed: serde_json::Map<String, serde_json::Value> =
                serde_json::from_str(&text).unwrap();
            let keys: Vec<&str> = parsed.keys().map(String::as_str).collect();
            assert_eq!(keys, ["decision", "reason"]);
            assert_eq!(parsed["decision"], native);
            assert_eq!(parsed["reason"], "hellnah: Because.");
        }
    }
}
