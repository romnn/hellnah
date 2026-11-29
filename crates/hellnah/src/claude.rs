//! The Claude Code adapter: a `PreToolUse` payload in, the native answer out.
//!
//! | Decision | Answer |
//! | --- | --- |
//! | `always_deny` | `permissionDecision: "deny"` with the reason |
//! | `ask_user` | `permissionDecision: "ask"`, which headless Claude Code turns into a deny |
//! | `allow` | `permissionDecision: "allow"` |
//! | `let_harness_decide` | no output |
//!
//! In log-only mode it answers nothing and records each decision as one JSON line instead.

use hellnah_engine::{
    Action, Context, Decision, Dialect, Environment, FileAccess, Request, Verdict,
};
use serde::Deserialize;
use serde_json::json;

/// The longest answer, in bytes: POSIX's smallest `PIPE_BUF`, so that one write of it to the
/// hook's stdout pipe is atomic and Claude Code never reads part of it.
pub(crate) const MAX_ANSWER_BYTES: usize = 512;

/// The parts of a `PreToolUse` payload the adapter reads.
#[derive(Debug, Deserialize)]
pub(crate) struct Payload {
    tool_name: String,
    #[serde(default)]
    tool_input: serde_json::Value,
    cwd: String,
}

/// Which call a payload is, for the log: its tool and working directory, and the session and
/// tool-call ids that find it in the session's transcript.
pub(crate) struct Call {
    tool: String,
    cwd: String,
    session_id: Option<String>,
    tool_use_id: Option<String>,
}

impl Call {
    /// Returns the call a payload is, with the ids of its raw `input` when they are strings.
    ///
    /// The ids are read apart from the [`Payload`], so answering never depends on them.
    pub(crate) fn of(payload: &Payload, input: &str) -> Self {
        let raw: serde_json::Value = serde_json::from_str(input).unwrap_or_default();
        let id = |key: &str| {
            raw.get(key)
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        };
        Self {
            tool: payload.tool_name.clone(),
            cwd: payload.cwd.clone(),
            session_id: id("session_id"),
            tool_use_id: id("tool_use_id"),
        }
    }
}

/// What the hook made of one call, for the log.
pub(crate) struct Decided {
    /// The call, unless its payload does not parse.
    pub(crate) call: Option<Call>,
    /// The request and its verdict, `None` for a tool the engine has no opinion on, or why
    /// there is none.
    pub(crate) outcome: Result<Option<(Request, Verdict)>, String>,
}

/// Returns the request a payload asks about, `None` for a tool the engine has no opinion on,
/// or why the payload of a tool it knows is malformed.
pub(crate) fn request(
    payload: &Payload,
    environment: &Environment,
) -> Result<Option<Request>, String> {
    let input = &payload.tool_input;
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
                payload.tool_name
            )
        })
    };
    // Claude Code runs Bash commands with bash or zsh, whichever it settles on, so both are
    // candidates.
    let action = match payload.tool_name.as_str() {
        "Bash" => Action::Shell {
            command: required("command")?,
            shells: vec![Dialect::Bash, Dialect::Zsh],
        },
        "PowerShell" => Action::Shell {
            command: required("command")?,
            shells: vec![Dialect::Unmodeled("PowerShell".to_owned())],
        },
        "Read" => file(FileAccess::Read, required("file_path")?),
        "Write" | "Edit" | "MultiEdit" => file(FileAccess::Write, required("file_path")?),
        "NotebookEdit" => file(FileAccess::Write, required("notebook_path")?),
        "Grep" => file(
            FileAccess::Search,
            optional("path").unwrap_or_else(|| payload.cwd.clone()),
        ),
        "Glob" => file(
            FileAccess::List,
            optional("path").unwrap_or_else(|| payload.cwd.clone()),
        ),
        "LS" => file(FileAccess::List, required("path")?),
        _ => return Ok(None),
    };
    Ok(Some(Request {
        action,
        context: Context::reported(payload.cwd.clone(), environment),
    }))
}

const fn file(access: FileAccess, path: String) -> Action {
    Action::File { access, path }
}

/// The part of [`MAX_ANSWER_BYTES`] the answer's JSON keeps for the reason; the rest holds
/// the envelope and the final newline.
const MAX_REASON_BYTES: usize = MAX_ANSWER_BYTES - 128;

/// Returns the answer to print for a verdict, with its final newline, or `None` to stay
/// silent.
///
/// The reason is cut to [`MAX_REASON_BYTES`] before it is serialized; when escaping still
/// makes the answer longer than [`MAX_ANSWER_BYTES`], a short fixed reason replaces it.
pub(crate) fn answer(verdict: &Verdict) -> Option<String> {
    let decision = match verdict.decision {
        Decision::AlwaysDeny => "deny",
        Decision::AskUser => "ask",
        Decision::Allow => "allow",
        Decision::LetHarnessDecide => return None,
    };
    let mut reason = if verdict.reasons.is_empty() {
        format!("hellnah: {}", verdict.decision)
    } else {
        format!("hellnah: {}", verdict.reasons.join(" "))
    };
    if reason.len() > MAX_REASON_BYTES {
        let mut end = MAX_REASON_BYTES;
        while !reason.is_char_boundary(end) {
            end -= 1;
        }
        reason.truncate(end);
    }
    let output = |reason: &str| {
        let mut output = json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": decision,
                "permissionDecisionReason": reason,
            }
        })
        .to_string();
        output.push('\n');
        output
    };
    let full = output(&reason);
    if full.len() <= MAX_ANSWER_BYTES {
        return Some(full);
    }
    Some(output(&format!(
        "hellnah: {}; the reason is too long to show",
        verdict.decision
    )))
}

/// Returns the log line for a call, starting with a newline, or `None` for a tool the engine
/// has no opinion on: when it ran, `time` in seconds since the Unix epoch, which call it was,
/// and what the hook decided or why it could not.
///
/// A file tool's line holds its path, never the content it writes.
pub(crate) fn log_line(decided: &Decided, time: u64) -> Option<String> {
    let mut line = serde_json::Map::new();
    line.insert("time".to_owned(), json!(time));
    if let Some(call) = &decided.call {
        line.insert("session_id".to_owned(), json!(call.session_id));
        line.insert("tool_use_id".to_owned(), json!(call.tool_use_id));
        line.insert("tool".to_owned(), json!(call.tool));
        line.insert("cwd".to_owned(), json!(call.cwd));
    }
    match &decided.outcome {
        Ok(None) => return None,
        Ok(Some((request, verdict))) => {
            let action = match &request.action {
                Action::Shell { command, .. } => json!({ "command": command }),
                Action::File { access, path } => {
                    json!({ "access": format!("{access:?}").to_lowercase(), "path": path })
                }
            };
            line.insert("action".to_owned(), action);
            line.insert("decision".to_owned(), json!(verdict.decision.to_string()));
            line.insert("reasons".to_owned(), json!(verdict.reasons));
        }
        Err(message) => {
            line.insert("error".to_owned(), json!(message));
        }
    }
    // The record starts its own line, so one after an earlier record's fragment stays whole.
    Some(format!("\n{}", serde_json::Value::Object(line)))
}

#[cfg(test)]
mod tests {
    use super::{Environment, MAX_ANSWER_BYTES, Payload, answer, request};
    use hellnah_engine::{Action, Decision, Dialect, FileAccess, Verdict};

    fn payload(tool: &str, input: serde_json::Value) -> Payload {
        Payload {
            tool_name: tool.to_owned(),
            tool_input: input,
            cwd: "/w/sub".to_owned(),
        }
    }

    /// Bash commands may run in bash or zsh, and file tools carry their path and access.
    #[test]
    fn reads_tool_calls() {
        let environment = Environment {
            project_dir: Some("/w".to_owned()),
            names: ["CI".to_owned()].into(),
            ..Environment::default()
        };
        let bash = request(
            &payload("Bash", serde_json::json!({"command": "ls"})),
            &environment,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            bash.action,
            Action::Shell {
                command: "ls".to_owned(),
                shells: vec![Dialect::Bash, Dialect::Zsh]
            }
        );
        // The working directory resolves paths, while only the project is the workspace.
        assert_eq!(bash.context.cwd, "/w/sub");
        assert_eq!(bash.context.workspace, vec!["/w".to_owned()]);
        // The hook's environment is the one the Bash tool's shell starts with.
        assert!(bash.context.exported.contains("CI"));

        let write = request(
            &payload("Edit", serde_json::json!({"file_path": "/w/a"})),
            &environment,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            write.action,
            Action::File {
                access: FileAccess::Write,
                path: "/w/a".to_owned()
            }
        );

        let powershell = request(
            &payload("PowerShell", serde_json::json!({"command": "ls"})),
            &environment,
        )
        .unwrap()
        .unwrap();
        assert!(matches!(
            powershell.action,
            Action::Shell { shells, .. } if matches!(shells.as_slice(), [Dialect::Unmodeled(_)])
        ));

        assert!(
            request(&payload("WebFetch", serde_json::json!({})), &environment)
                .unwrap()
                .is_none()
        );
    }

    /// A tool the adapter knows, without the field it needs, is a malformed payload.
    #[test]
    fn rejects_missing_fields() {
        let environment = Environment::default();
        assert!(request(&payload("Bash", serde_json::json!({})), &environment).is_err());
        assert!(
            request(
                &payload("Read", serde_json::json!({"path": "x"})),
                &environment
            )
            .is_err()
        );
    }

    /// Letting the harness decide prints nothing; the other decisions print one JSON object,
    /// short enough for one atomic write.
    #[test]
    fn answers_natively() {
        let silent = Verdict {
            decision: Decision::LetHarnessDecide,
            reasons: Vec::new(),
        };
        assert_eq!(answer(&silent), None);
        let deny = Verdict {
            decision: Decision::AlwaysDeny,
            reasons: vec!["No.".to_owned()],
        };
        let text = answer(&deny).unwrap();
        assert!(text.ends_with('\n'));
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed["hookSpecificOutput"]["permissionDecision"], "deny");
        assert_eq!(
            parsed["hookSpecificOutput"]["permissionDecisionReason"],
            "hellnah: No."
        );
        // A long reason is cut, and one that escaping lengthens past the bound is replaced.
        for reason in ["x".repeat(2000), "\"quoted\" ".repeat(200)] {
            let long = Verdict {
                decision: Decision::AskUser,
                reasons: vec![reason],
            };
            let text = answer(&long).unwrap();
            assert!(text.len() <= MAX_ANSWER_BYTES);
            assert!(serde_json::from_str::<serde_json::Value>(&text).is_ok());
        }
    }
}
