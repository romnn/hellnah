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
//!
//! Claude Code sources a snapshot of the user's interactive shell before each Bash command, so
//! the names it defines as functions or aliases are opaque to the walk; see [`snapshot_names`].

use std::collections::BTreeSet;
use std::path::Path;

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
///
/// A Bash call's shell starts with what Claude Code's shell snapshots in `snapshots` define.
pub(crate) fn request(
    payload: &Payload,
    environment: &Environment,
    snapshots: Option<&Path>,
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
    let mut context = Context::reported(payload.cwd.clone(), environment);
    if payload.tool_name == "Bash"
        && let Some(directory) = snapshots
    {
        let startup = snapshot_names(directory);
        context.functions = startup.functions;
        context.aliases = startup.aliases;
    }
    Ok(Some(Request { action, context }))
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

/// Returns the log line for a call, with its final newline, or `None` for a tool the engine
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
    Some(format!("{}\n", serde_json::Value::Object(line)))
}

/// Claude Code's own wrapper functions, which a snapshot defines after the user's and which
/// replace a function or alias of the user's with the same name: each passes its arguments on
/// to the program of its name, or to the copy of it Claude Code embeds, so it is read as that
/// program, an approximation, since some add options or refuse a call.
const WRAPPERS: &[&str] = &["find", "grep", "pkill", "rg"];

/// The names a shell defines at its start.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Startup {
    pub(crate) functions: BTreeSet<String>,
    pub(crate) aliases: BTreeSet<String>,
}

/// Returns the functions and aliases the shell snapshots in `directory` define, but Claude
/// Code's own wrappers.
///
/// The payload does not say which snapshot a call sources, so every one counts; one that
/// cannot be read, and a function that no snapshot holds, are missed.
pub(crate) fn snapshot_names(directory: &Path) -> Startup {
    let mut names = Startup::default();
    let Ok(entries) = std::fs::read_dir(directory) else {
        return names;
    };
    for entry in entries.flatten() {
        // A pipe or a device could block the hook until it times out.
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(entry.path()) {
            let snapshot = defined_names(&text);
            names.functions.extend(snapshot.functions);
            names.aliases.extend(snapshot.aliases);
        }
    }
    names
}

/// Returns the functions and aliases one snapshot leaves defined, reading its lines in order.
///
/// The user's functions are written as `eval $'name () …'` or `name () {`, and aliases as
/// `alias name=…`; Claude Code writes its wrappers as `function name {`, after an `unalias`
/// of the same name.
fn defined_names(text: &str) -> Startup {
    let mut names = Startup::default();
    // Whether a single-quoted alias value runs on past the line before, whose lines are text.
    let mut in_alias = false;
    for line in text.lines() {
        if in_alias {
            in_alias = ends_quoted(line, true);
            continue;
        }
        in_alias = line.starts_with("alias ") && ends_quoted(line, false);
        let name = |rest: &str, end: &[char]| {
            rest.split(end)
                .next()
                .filter(|name| !name.is_empty() && !name.contains('\''))
                .map(str::to_owned)
        };
        if let Some(rest) = line.strip_prefix("unalias ") {
            if rest.starts_with("-a") {
                names.aliases.clear();
            } else if let Some(alias) = name(rest, &[' ']) {
                names.aliases.remove(&alias);
            }
        } else if let Some(rest) = line.strip_prefix("alias ") {
            names
                .aliases
                .extend(name(rest.trim_start_matches("-- "), &['=']));
        } else if let Some(rest) = line.strip_prefix("function ") {
            if let Some(function) = name(rest, &[' ', '(', '{']) {
                if WRAPPERS.contains(&function.as_str()) {
                    names.functions.remove(&function);
                } else {
                    names.functions.insert(function);
                }
            }
        } else if let Some(rest) = line
            .strip_prefix("eval $'")
            .or_else(|| line.strip_prefix("eval -- $'"))
        {
            // bash quotes a name with `$'…'`, escaping bytes outside the locale's characters, and
            // writes `function` before a name that is a reserved word.
            let rest = rest
                .strip_prefix("function ")
                .filter(|name| !name.starts_with("()"))
                .unwrap_or(rest);
            names
                .functions
                .extend(name(rest, &[' ']).and_then(|function| unescape(&function)));
        } else if let Some(rest) = line
            .strip_suffix(" () {")
            .or_else(|| line.strip_suffix(" ()"))
        {
            names.functions.extend(name(rest, &[' ']));
        }
    }
    names
}

/// Returns the name a `$'…'` quoted text stands for, as bash's `%q` writes it: three octal
/// digits for a byte outside the locale, such as `\303\251` for `é`, or a named escape such as
/// `\a`; `None` when it is no UTF-8 text.
fn unescape(text: &str) -> Option<String> {
    let mut bytes = Vec::new();
    let mut rest = text.as_bytes();
    while let Some((&byte, tail)) = rest.split_first() {
        rest = tail;
        if byte != b'\\' {
            bytes.push(byte);
            continue;
        }
        let (&escaped, tail) = rest.split_first()?;
        rest = tail;
        let named = match escaped {
            b'a' => 0x07,
            b'b' => 0x08,
            b'e' | b'E' => 0x1b,
            b'f' => 0x0c,
            b'n' => b'\n',
            b'r' => b'\r',
            b't' => b'\t',
            b'v' => 0x0b,
            // Three octal digits, of which this is the first.
            b'0'..=b'7' => {
                let (more, tail) = rest.split_at_checked(2)?;
                rest = tail;
                let digits = [escaped, *more.first()?, *more.get(1)?];
                u8::from_str_radix(std::str::from_utf8(&digits).ok()?, 8).ok()?
            }
            other => other,
        };
        bytes.push(named);
    }
    String::from_utf8(bytes).ok()
}

/// Returns whether a line of shell text ends inside single quotes, starting inside them when
/// `quoted`.
fn ends_quoted(line: &str, mut quoted: bool) -> bool {
    let mut characters = line.chars();
    while let Some(character) = characters.next() {
        match character {
            '\'' => quoted = !quoted,
            '\\' if !quoted => {
                characters.next();
            }
            _ => {}
        }
    }
    quoted
}

#[cfg(test)]
mod tests {
    use super::{Environment, MAX_ANSWER_BYTES, Payload, answer, defined_names, request};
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
            None,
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
            None,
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
            None,
        )
        .unwrap()
        .unwrap();
        assert!(matches!(
            powershell.action,
            Action::Shell { shells, .. } if matches!(shells.as_slice(), [Dialect::Unmodeled(_)])
        ));

        assert!(
            request(
                &payload("WebFetch", serde_json::json!({})),
                &environment,
                None
            )
            .unwrap()
            .is_none()
        );
    }

    /// A tool the adapter knows, without the field it needs, is a malformed payload.
    #[test]
    fn rejects_missing_fields() {
        let environment = Environment::default();
        assert!(request(&payload("Bash", serde_json::json!({})), &environment, None).is_err());
        assert!(
            request(
                &payload("Read", serde_json::json!({"path": "x"})),
                &environment,
                None,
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

    /// The user's functions and aliases count, while Claude Code's wrappers are read as their
    /// programs and replace a user's `find`, `grep` or `pkill`, but not `rg`.
    #[test]
    fn reads_snapshot_names() {
        let snapshot = indoc::indoc! {r#"
            unalias -a 2>/dev/null || true
            shopt -s expand_aliases
            eval $'gco () \n{ \n    printf \'%s\\n\' ok;\n    git checkout "$@"\n}' > /dev/null 2>&1
            eval $'grep () \n{ \n    command grep --color "$@"\n}' > /dev/null 2>&1
            eval $'rg () \n{ \n    command rg -S "$@"\n}' > /dev/null 2>&1
            alias ll='ls -l'
            alias -- g=git
            alias zz='echo one
            unalias -a
            ls () {
            echo two'
            alias q='it'\''s'
            unalias grep 2>/dev/null || true
            ls () {
              command ls -F "$@"
            }
            function find {
              command find ${1+"$@"}
            }
            function grep {
              command grep ${1+"$@"}
            }
            function pkill {
              command pkill ${1+"$@"}
            }
            function newwrap {
              :
            }
            export PATH=/usr/bin
        "#};
        let names = defined_names(snapshot);
        let functions: Vec<&str> = names.functions.iter().map(String::as_str).collect();
        assert_eq!(functions, ["gco", "ls", "newwrap", "rg"]);
        let aliases: Vec<&str> = names.aliases.iter().map(String::as_str).collect();
        // An alias's lines are its value, even one that reads `unalias -a`.
        assert_eq!(aliases, ["g", "ll", "q", "zz"]);
        // bash writes a name with a dash after `--`, and escapes bytes under `LC_ALL=C`.
        let odd = defined_names(indoc::indoc! {r"
            eval -- $'-date () \n{ \n    :\n}' > /dev/null 2>&1
            eval $'\303\251 () \n{ \n    :\n}' > /dev/null 2>&1
            eval $'pre\apost () \n{ \n    :\n}' > /dev/null 2>&1
            eval $'function time () \n{ \n    :\n}' > /dev/null 2>&1
        "});
        let functions: Vec<&str> = odd.functions.iter().map(String::as_str).collect();
        assert_eq!(functions, ["-date", "pre\u{7}post", "time", "é"]);
        // Without Claude Code's wrapper, the user's `grep` stands.
        let alone = defined_names("eval $'grep () \\n{ \\n    :\\n}' > /dev/null 2>&1\n");
        assert!(alone.functions.contains("grep"));
    }
}
