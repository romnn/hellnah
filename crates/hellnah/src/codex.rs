//! The Codex adapter: a `PreToolUse` or `PermissionRequest` payload in, the native answer out.
//!
//! | Decision | Answer |
//! | --- | --- |
//! | `always_deny` | the reason on stderr, with status 2 |
//! | `ask_user` | the same, saying that a human must run it, since Codex cannot ask |
//! | `allow` | an escalation's approval with `approve_escalations`, and otherwise no output |
//! | `let_harness_decide` | no output |
//!
//! Codex lets a call run when its hook times out or crashes, and `write_stdin` reaches no
//! hook, so here hellnah adds denies to Codex's own rules and sandbox and replaces neither.

use hellnah_engine::{
    Action, Context, Decision, Dialect, Environment, FileAccess, FileUse, Verdict,
};
use serde::Deserialize;

use crate::{Asked, Call, Read};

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
        call: Call::new(&payload.tool_name, "/session_id", "/tool_use_id"),
        asked: requests(&payload, environment),
    })
}

/// Returns what a call asks, `None` for a tool the engine has no opinion on, or why the input
/// of a tool it knows is malformed.
fn requests(payload: &Payload, environment: &Environment) -> Result<Option<Asked>, String> {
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
        "apply_patch" => vec![patch(command?)?],
        "webrun" => web_run(&payload.tool_input)?,
        name => match crate::mcp_named(name, &payload.tool_input) {
            Some(action) => vec![action],
            None => return Ok(None),
        },
    };
    let context = Context::reported(payload.cwd.clone(), environment);
    Ok(Asked::new(context, actions))
}

/// Returns the web tools a `webrun` call uses, one for each operation it batches: `web:search`
/// for a query of Codex's web service, `search_query`, `literature_search_query`, `image_query`,
/// `finance`, `weather`, `sports` and `time`, and `web:fetch` for `open`, `click`, `find` and
/// `screenshot`, which each read a page.
///
/// Each keeps its arguments, with the field it came from as `operation`, such as
/// `image_query`.
/// A search's query is its `q`, and a page's URL its `ref_id` where that is an `http` or
/// `https` URL rather than the id of an earlier result; a `click` follows a link the call does
/// not name.
/// An operation that is `null` or an empty list is absent, as Codex reads it.
///
/// # Errors
///
/// Names a field Codex 0.177 does not declare, which may be an operation hellnah cannot read,
/// and an operation that is no list of objects, so that the call is denied.
fn web_run(input: &serde_json::Value) -> Result<Vec<Action>, String> {
    fn text<'a>(operation: &'a serde_json::Value, key: &str) -> Option<&'a str> {
        operation.get(key)?.as_str()
    }
    let unread = |what: String| format!("hellnah: the webrun payload has {what}");
    let fields = input
        .as_object()
        .ok_or_else(|| unread("no object as its input".to_owned()))?;
    let mut actions = Vec::new();
    for (field, value) in fields {
        let searches = match field.as_str() {
            "search_query"
            | "literature_search_query"
            | "image_query"
            | "finance"
            | "weather"
            | "sports"
            | "time" => true,
            "open" | "click" | "find" | "screenshot" => false,
            "response_length" => continue,
            _ => return Err(unread(format!("a field `{field}` it does not know"))),
        };
        let operations = match value {
            serde_json::Value::Null => continue,
            serde_json::Value::Array(operations) => operations,
            _ => return Err(unread(format!("a `{field}` that is no list"))),
        };
        for operation in operations {
            let mut arguments = operation
                .as_object()
                .cloned()
                .ok_or_else(|| unread(format!("a `{field}` operation that is no object")))?;
            arguments.insert("operation".to_owned(), serde_json::json!(field));
            let arguments = serde_json::Value::Object(arguments);
            actions.push(if searches {
                crate::search(&arguments, text(operation, "q"))
            } else {
                let url = text(operation, "ref_id").filter(|id| {
                    ["http://", "https://"].iter().any(|scheme| {
                        id.get(..scheme.len())
                            .is_some_and(|head| head.eq_ignore_ascii_case(scheme))
                    })
                });
                crate::fetch(&arguments, url.filter(|_| field != "click"))
            });
        }
    }
    Ok(actions)
}

/// Returns the `edit` tool's call for a patch in the format of Codex's `apply_patch`, which
/// OpenCode's `patch` tool shares, or why it names no file.
///
/// A file the patch adds is written, one it updates is read for the lines it replaces and
/// written, a deleted one is deleted, and a moved one is written at its new path and deleted at
/// its old one.
/// Each line is trimmed and its marker, with the one space after it, cut off, as Codex reads
/// it, so a path keeps any further leading space; the OpenCode plugin trims a path, as OpenCode
/// reads it, before it sends the patch.
/// A marker counts however its line is indented; a hunk's line that reads as one only adds a
/// request, which never loosens the verdict.
pub(crate) fn patch(patch: &str) -> Result<Action, String> {
    let file = |access, path: &str| FileUse {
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
            actions.push(file(FileAccess::Read, path));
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
    Ok(Action::Tool {
        tool: "edit".to_owned(),
        files: actions,
        input: None,
    })
}

/// Returns the verdict to answer for the hook event the payload names.
///
/// Neither event can allow a call but by approving an escalation: `PermissionRequest`, which
/// fires when a call leaves the sandbox, approves it only when the policy allows it and
/// `approve` says to. Any other allow says nothing, and a deny or an ask denies on either event.
pub(crate) fn for_event(verdict: Verdict, payload: &str, approve: bool) -> Verdict {
    #[derive(Deserialize)]
    struct Event {
        hook_event_name: Option<String>,
    }
    let escalation = serde_json::from_str::<Event>(payload)
        .is_ok_and(|event| event.hook_event_name.as_deref() == Some("PermissionRequest"));
    if verdict.decision == Decision::Allow && !(escalation && approve) {
        Verdict {
            decision: Decision::LetHarnessDecide,
            reasons: Vec::new(),
        }
    } else {
        verdict
    }
}

/// Returns why a call is refused, for stderr with status 2, which both of Codex's hook events
/// read as a deny, or `None` for a call that is not.
pub(crate) fn refusal(told: &crate::Told) -> Option<String> {
    let preamble = match told.decision {
        Decision::AlwaysDeny => "",
        Decision::AskUser => "a human must run this, since Codex cannot ask for approval: ",
        Decision::Allow | Decision::LetHarnessDecide => return None,
    };
    let mut text = told.text();
    // What matched comes first, as for every harness, then why Codex denies an ask.
    text.insert_str("hellnah: ".len(), preamble);
    Some(text)
}

/// Returns the answer to print for an escalation the policy allows, with its final newline, or
/// `None` for any other call.
pub(crate) fn answer(told: &crate::Told) -> Option<String> {
    (told.decision == Decision::Allow).then(|| {
        format!(
            "{}\n",
            serde_json::json!({
                "hookSpecificOutput": {
                    "hookEventName": "PermissionRequest",
                    "decision": { "behavior": "allow" },
                },
            })
        )
    })
}

#[cfg(test)]
mod tests {
    use super::{Payload, answer, patch, refusal, requests};
    use hellnah_engine::{
        Action, Decision, Dialect, Environment, FileAccess, FileUse, Reason, Verdict,
    };
    use indoc::indoc;

    fn payload(tool: &str, input: serde_json::Value) -> Payload {
        Payload {
            tool_name: tool.to_owned(),
            tool_input: input,
            cwd: "/w/sub".to_owned(),
        }
    }

    fn file(access: FileAccess, path: &str) -> FileUse {
        FileUse {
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
        .unwrap()
        .unwrap();
        assert_eq!(
            bash.actions,
            [Action::Shell {
                command: "ls".to_owned(),
                shells: vec![Dialect::Bash, Dialect::Zsh]
            }]
        );
        assert_eq!(bash.context.cwd, "/w/sub");
        assert_eq!(bash.context.workspace, vec!["/w".to_owned()]);

        let other = payload("web_search", serde_json::json!({}));
        assert_eq!(requests(&other, &environment).unwrap(), None);
        // A tool the adapter knows, without its command, is a malformed payload.
        assert!(requests(&payload("Bash", serde_json::json!({})), &environment).is_err());
    }

    /// Returns the actions of a call of `tool` with `input`.
    fn named(tool: &str, input: serde_json::Value) -> Option<Vec<Action>> {
        requests(&payload(tool, input), &Environment::default())
            .unwrap()
            .map(|asked| asked.actions)
    }

    /// MCP calls carry Claude Code's `mcp__<server>__<tool>` names and their arguments, and
    /// `webrun` searches with `search_query` and opens a page with `open`, as Codex 0.177 sent
    /// them, one call for each operation with its own arguments.
    #[test]
    fn names_mcp_and_web_calls() {
        let arguments = serde_json::json!({"query": "x"});
        assert_eq!(
            named("mcp__probe__lookup", arguments.clone()),
            Some(vec![crate::tool("mcp:probe/lookup".to_owned(), arguments)]),
        );
        let search = serde_json::json!({
            "search_query": [{"q": "rust stable", "domains": ["rust-lang.org"]}, {"q": "rust beta"}],
            "response_length": "short",
        });
        let searched = |input| crate::tool("web:search".to_owned(), input);
        assert_eq!(
            named("webrun", search),
            Some(vec![
                searched(serde_json::json!({
                    "q": "rust stable",
                    "domains": ["rust-lang.org"],
                    "operation": "search_query",
                    "query": "rust stable",
                })),
                searched(serde_json::json!({
                    "q": "rust beta",
                    "operation": "search_query",
                    "query": "rust beta",
                })),
            ])
        );
        // A page is named by its URL, whatever the case of its scheme, or by an earlier
        // result's id, which names no URL.
        let open = serde_json::json!({"open": [
            {"ref_id": "HTTPS://docs.rs/serde"},
            {"ref_id": "turn0search5"},
        ]});
        let fetched = |input| crate::tool("web:fetch".to_owned(), input);
        assert_eq!(
            named("webrun", open),
            Some(vec![
                fetched(serde_json::json!({
                    "ref_id": "HTTPS://docs.rs/serde",
                    "operation": "open",
                    "url": "HTTPS://docs.rs/serde",
                })),
                fetched(serde_json::json!({
                    "ref_id": "turn0search5",
                    "operation": "open",
                    "url": null,
                })),
            ])
        );
    }

    /// Every operation Codex 0.177 declares for `webrun` is named by what it does and keeps
    /// which it is, a click follows a link whatever page it is on, and an operation that is
    /// `null`, empty or undeclared is told apart.
    #[test]
    fn names_every_web_operation() {
        let only = |field: &str, operation: serde_json::Value| {
            let actions = named("webrun", serde_json::json!({ field: [operation] }))?;
            match actions.as_slice() {
                [Action::Tool { tool, input, .. }] => Some((tool.clone(), input.clone()?)),
                _ => None,
            }
        };
        for (field, tool, key, value) in [
            (
                "search_query",
                "web:search",
                "query",
                serde_json::json!("rust"),
            ),
            (
                "literature_search_query",
                "web:search",
                "query",
                serde_json::json!("rust"),
            ),
            (
                "image_query",
                "web:search",
                "query",
                serde_json::json!("rust"),
            ),
            ("finance", "web:search", "query", serde_json::json!("rust")),
            ("weather", "web:search", "query", serde_json::json!("rust")),
            ("sports", "web:search", "query", serde_json::json!("rust")),
            ("time", "web:search", "query", serde_json::json!("rust")),
            (
                "open",
                "web:fetch",
                "url",
                serde_json::json!("https://docs.rs"),
            ),
            (
                "find",
                "web:fetch",
                "url",
                serde_json::json!("https://docs.rs"),
            ),
            (
                "screenshot",
                "web:fetch",
                "url",
                serde_json::json!("https://docs.rs"),
            ),
            ("click", "web:fetch", "url", serde_json::Value::Null),
        ] {
            let operation = serde_json::json!({"q": "rust", "ref_id": "https://docs.rs"});
            let (named_tool, input) = only(field, operation).unwrap();
            assert_eq!(named_tool, tool, "{field}");
            assert_eq!(input["operation"], field, "{field}");
            assert_eq!(input[key], value, "{field}");
        }

        // A lookup without a `q` searches for no text the call gives.
        let (_, input) = only("weather", serde_json::json!({"location": "Berlin"})).unwrap();
        assert_eq!(input["query"], serde_json::Value::Null);

        // An operation that is `null` or empty is absent, so this call only searches.
        let search = serde_json::json!({
            "search_query": [{"q": "Rust release notes"}],
            "find": null,
            "open": [],
        });
        assert_eq!(
            named("webrun", search).map(|actions| actions.len()),
            Some(1)
        );

        // A field Codex does not declare, and an operation in another shape, fail the call.
        for input in [
            serde_json::json!({"search_query": [{"q": "x"}], "maps": [{"q": "y"}]}),
            serde_json::json!({"search_query": [{"q": "x"}], "max_results": 3}),
            serde_json::json!({"open": {"ref_id": "https://docs.rs/serde"}}),
            serde_json::json!({"open": ["https://docs.rs/serde"]}),
        ] {
            assert!(
                requests(&payload("webrun", input.clone()), &Environment::default()).is_err(),
                "{input}"
            );
        }
    }

    /// A patch asks about every file it adds, updates, moves or deletes, each in the call's
    /// working directory.
    #[test]
    fn reads_patches() {
        let text = indoc! {"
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
        let input = serde_json::json!({ "command": text });
        let asked = requests(&payload("apply_patch", input), &Environment::default())
            .unwrap()
            .unwrap();
        assert_eq!(
            asked.actions,
            vec![Action::Tool {
                tool: "edit".to_owned(),
                files: vec![
                    file(FileAccess::Write, "/w/new.rs"),
                    file(FileAccess::Read, "src/old.rs"),
                    file(FileAccess::Write, "src/old.rs"),
                    file(FileAccess::Write, "src/moved.rs"),
                    file(FileAccess::Delete, "src/old.rs"),
                    file(FileAccess::Delete, "/w/gone.rs"),
                    file(FileAccess::Read, "kept.rs"),
                    file(FileAccess::Write, "kept.rs"),
                ],
                input: None,
            }]
        );
        assert_eq!(asked.context.cwd, "/w/sub");
        // The path keeps the spaces after the marker's own one, as Codex reads it.
        assert_eq!(
            patch("*** Add File:  spaced.rs  ").unwrap(),
            Action::Tool {
                tool: "edit".to_owned(),
                files: vec![file(FileAccess::Write, " spaced.rs")],
                input: None,
            }
        );
        // A patch that names no file is malformed.
        assert!(patch("*** Begin Patch\n*** End Patch\n").is_err());
    }

    /// A deny and an ask both deny, the ask saying that a human must run it, while an allow
    /// prints nothing, as Codex ignores it.
    #[test]
    fn answers_natively() {
        let verdict = |decision| Verdict {
            decision,
            reasons: vec![Reason::plain("Because.")],
        };
        // Only an escalation's allow reaches the answer, as a `PermissionRequest` approval.
        let allow = answer(&crate::Told::of(&verdict(Decision::Allow))).unwrap();
        let allow: serde_json::Value = serde_json::from_str(&allow).unwrap();
        assert_eq!(
            allow["hookSpecificOutput"]["decision"]["behavior"],
            serde_json::json!("allow")
        );
        let silent = crate::Told::of(&verdict(Decision::LetHarnessDecide));
        assert_eq!(answer(&silent), None);
        assert_eq!(refusal(&silent), None);
        for decision in [Decision::AlwaysDeny, Decision::AskUser] {
            let told = crate::Told::of(&verdict(decision));
            assert_eq!(answer(&told), None);
            let reason = refusal(&told).unwrap();
            assert!(reason.starts_with("hellnah: "));
            assert!(reason.ends_with("Because."));
            assert_eq!(
                reason.contains("a human must run this"),
                decision == Decision::AskUser
            );
        }
    }

    /// An escalation is approved only when the policy allows it and the setting says to, any
    /// other allow says nothing, and a deny or an ask denies on either event.
    #[test]
    fn approves_only_allowed_escalations() {
        let verdict = |decision| Verdict {
            decision,
            reasons: vec![Reason::plain("Because.")],
        };
        let escalation = r#"{"hook_event_name": "PermissionRequest", "tool_name": "Bash"}"#;
        let pre = r#"{"hook_event_name": "PreToolUse", "tool_name": "Bash"}"#;
        for (payload, decision, approve, expected) in [
            (escalation, Decision::Allow, true, Decision::Allow),
            (
                escalation,
                Decision::Allow,
                false,
                Decision::LetHarnessDecide,
            ),
            (
                escalation,
                Decision::AlwaysDeny,
                false,
                Decision::AlwaysDeny,
            ),
            (escalation, Decision::AskUser, true, Decision::AskUser),
            (pre, Decision::Allow, true, Decision::LetHarnessDecide),
            (pre, Decision::AlwaysDeny, true, Decision::AlwaysDeny),
            (pre, Decision::AskUser, false, Decision::AskUser),
        ] {
            assert_eq!(
                super::for_event(verdict(decision), payload, approve).decision,
                expected,
                "{payload} {decision:?} approve={approve}"
            );
        }
    }
}
