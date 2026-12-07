//! The Codex adapter: a `PreToolUse` payload in, the native answer out.
//!
//! | Decision | Answer |
//! | --- | --- |
//! | `always_deny` | `permissionDecision: "deny"` with the reason |
//! | `ask_user` | `permissionDecision: "deny"`, saying that a human must run it, since Codex cannot ask |
//! | `allow` | no output, since a `PreToolUse` allow changes nothing in Codex |
//! | `let_harness_decide` | no output |
//!
//! Codex lets a call run when its hook times out or crashes, and `write_stdin` reaches no
//! hook, so here hellnah adds denies to Codex's own rules and sandbox and replaces neither.

use hellnah_engine::{
    Action, Context, Decision, Dialect, Environment, FileAccess, Request,
};
use serde::Deserialize;

use crate::{Call, Read};

/// The parts of a `PreToolUse` payload the adapter reads.
#[derive(Debug, Deserialize)]
struct Payload {
    tool_name: String,
    #[serde(default)]
    tool_input: serde_json::Value,
    cwd: String,
}

/// Reads a `PreToolUse` payload, or says why it is none.
///
/// The workspace is the environment's project directory, which the caller takes from the
/// hook's own working directory; the payload's `cwd` only resolves relative paths.
pub(crate) fn read(input: &str, environment: &Environment) -> Result<Read, String> {
    let payload: Payload = serde_json::from_str(input)
        .map_err(|err| format!("hellnah: the hook payload is not a PreToolUse payload: {err}"))?;
    Ok(Read {
        call: Call::new(
            &payload.tool_name,
            &payload.cwd,
            "/session_id",
            "/tool_use_id",
        ),
        requests: requests(&payload, environment),
    })
}

/// Returns the requests a call makes, none for a tool the engine has no opinion on, or why the
/// input of a tool it knows is malformed.
fn requests(payload: &Payload, environment: &Environment) -> Result<Vec<Request>, String> {
    let command = payload
        .tool_input
        .get("command")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| {
            format!(
                "hellnah: the {} payload has no string `command`",
                payload.tool_name
            )
        });
    let actions = match payload.tool_name.as_str() {
        // Codex runs the command with the user's shell, which was `bash -lc` in every probe but
        // may be zsh, so both are candidates.
        "Bash" => vec![Action::Shell {
            command: command?.to_owned(),
            shells: vec![Dialect::Bash, Dialect::Zsh],
        }],
        "apply_patch" => patch_actions(command?)?,
        _ => return Ok(Vec::new()),
    };
    let context = Context::reported(payload.cwd.clone(), environment);
    Ok(actions
        .into_iter()
        .map(|action| Request {
            action,
            context: context.clone(),
        })
        .collect())
}

/// Returns the file actions of a patch in the format of Codex's `apply_patch`, which OpenCode's
/// `patch` tool shares, or why it has none.
///
/// A file the patch adds or updates is written, a deleted one is deleted, and a moved one is
/// written at its new path and deleted at its old one.
/// Each line is trimmed and its marker, with the one space after it, cut off, as Codex reads
/// it, so a path keeps any further leading space; the OpenCode plugin trims a path, as OpenCode
/// reads it, before it sends the patch.
/// A marker counts however its line is indented; a hunk's line that reads as one only adds a
/// request, which never loosens the verdict.
pub(crate) fn patch_actions(patch: &str) -> Result<Vec<Action>, String> {
    let file = |access, path: &str| Action::File {
        access,
        path: path.to_owned(),
    };
    let mut actions = Vec::new();
    // The file the last `Update File` names, which a `Move to` right after it moves.
    let mut updated: Option<&str> = None;
    for line in patch.lines().map(str::trim) {
        if let Some(path) = line.strip_prefix("*** Add File: ") {
            actions.push(file(FileAccess::Write, path));
            updated = None;
        } else if let Some(path) = line.strip_prefix("*** Update File: ") {
            actions.push(file(FileAccess::Write, path));
            updated = Some(path);
        } else if let Some(path) = line.strip_prefix("*** Delete File: ") {
            actions.push(file(FileAccess::Delete, path));
            updated = None;
        } else if let Some(path) = line.strip_prefix("*** Move to: ") {
            actions.push(file(FileAccess::Write, path));
            if let Some(source) = updated.take() {
                actions.push(file(FileAccess::Delete, source));
            }
        }
    }
    if actions.is_empty() {
        return Err("hellnah: the patch names no file to add, update or delete".to_owned());
    }
    Ok(actions)
}

/// Returns the answer to print for what a verdict tells, with its final newline, or `None` to
/// stay silent.
pub(crate) fn answer(mut told: crate::Told) -> Option<String> {
    // What matched comes first, as for every harness, then why Codex denies an ask.
    let preamble = match told.decision {
        Decision::AlwaysDeny => "",
        Decision::AskUser => "a human must run this, since Codex cannot ask for approval: ",
        Decision::Allow | Decision::LetHarnessDecide => return None,
    };
    told.reason.insert_str(0, preamble);
    Some(crate::claude::pre_tool_use("deny", told))
}

#[cfg(test)]
mod tests {
    use super::{Payload, answer, patch_actions, requests};
    use hellnah_engine::{Action, Decision, Dialect, Environment, FileAccess, Reason, Verdict};
    use indoc::indoc;

    fn payload(tool: &str, input: serde_json::Value) -> Payload {
        Payload {
            tool_name: tool.to_owned(),
            tool_input: input,
            cwd: "/w/sub".to_owned(),
        }
    }

    fn file(access: FileAccess, path: &str) -> Action {
        Action::File {
            access,
            path: path.to_owned(),
        }
    }

    /// Bash commands run in bash or zsh, the workspace is the hook's project directory and not the
    /// call's `cwd`, and other tools get no opinion.
    #[test]
    fn reads_tool_calls() {
        let environment = Environment {
            project_dir: Some("/w".to_owned()),
            ..Environment::default()
        };
        let bash = requests(
            &payload("Bash", serde_json::json!({"command": "ls"})),
            &environment,
        )
        .unwrap();
        let [bash] = bash.as_slice() else {
            panic!("expected one request, got {bash:?}");
        };
        assert_eq!(
            bash.action,
            Action::Shell {
                command: "ls".to_owned(),
                shells: vec![Dialect::Bash, Dialect::Zsh]
            }
        );
        assert_eq!(bash.context.cwd, "/w/sub");
        assert_eq!(bash.context.workspace, vec!["/w".to_owned()]);

        let other = payload("web_search", serde_json::json!({}));
        assert_eq!(requests(&other, &environment).unwrap(), []);
        // A tool the adapter knows, without its command, is a malformed payload.
        assert!(requests(&payload("Bash", serde_json::json!({})), &environment).is_err());
    }

    /// A patch asks about every file it adds, updates, moves or deletes, each in the call's
    /// working directory.
    #[test]
    fn reads_patches() {
        let patch = indoc! {"
            *** Begin Patch
            *** Add File: /w/new.rs
            +fn main() {}
            *** Update File: src/old.rs
            *** Move to: src/moved.rs
            @@
            -a
            +b
            *** Delete File: /w/gone.rs
            *** Update File: kept.rs
            @@
             context
            *** End Patch
        "};
        let input = serde_json::json!({ "command": patch });
        let requests = requests(&payload("apply_patch", input), &Environment::default()).unwrap();
        let actions: Vec<Action> = requests
            .iter()
            .map(|request| request.action.clone())
            .collect();
        assert_eq!(
            actions,
            vec![
                file(FileAccess::Write, "/w/new.rs"),
                file(FileAccess::Write, "src/old.rs"),
                file(FileAccess::Write, "src/moved.rs"),
                file(FileAccess::Delete, "src/old.rs"),
                file(FileAccess::Delete, "/w/gone.rs"),
                file(FileAccess::Write, "kept.rs"),
            ]
        );
        assert!(
            requests
                .iter()
                .all(|request| request.context.cwd == "/w/sub")
        );
        // The path keeps the spaces after the marker's own one, as Codex reads it.
        assert_eq!(
            patch_actions("*** Add File:  spaced.rs  ").unwrap(),
            vec![file(FileAccess::Write, " spaced.rs")]
        );
        // A patch that names no file is malformed.
        assert!(patch_actions("*** Begin Patch\n*** End Patch\n").is_err());
    }

    /// A deny and an ask both deny, the ask saying that a human must run it, while an allow
    /// prints nothing, as Codex ignores it.
    #[test]
    fn answers_natively() {
        let verdict = |decision| Verdict {
            decision,
            reasons: vec![Reason::plain("Because.")],
        };
        assert_eq!(answer(crate::Told::of(&verdict(Decision::Allow))), None);
        assert_eq!(answer(crate::Told::of(&verdict(Decision::LetHarnessDecide))), None);
        for decision in [Decision::AlwaysDeny, Decision::AskUser] {
            let text = answer(crate::Told::of(&verdict(decision))).unwrap();
            let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(parsed["hookSpecificOutput"]["permissionDecision"], "deny");
            let reason = parsed["hookSpecificOutput"]["permissionDecisionReason"]
                .as_str()
                .unwrap();
            assert!(reason.ends_with("Because."));
            assert_eq!(
                reason.contains("a human must run this"),
                decision == Decision::AskUser
            );
        }
    }
}
