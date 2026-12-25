//! The Claude Code adapter: a `PreToolUse` payload in, the native answer out.
//!
//! | Decision | Answer |
//! | --- | --- |
//! | `deny` | `permissionDecision: "deny"` with the reason |
//! | `ask` | `permissionDecision: "ask"`, which headless Claude Code turns into a deny |
//! | `allow` | `permissionDecision: "allow"`, or no output for a call that leaves the sandbox |
//! | `harness` | no output |
//!
//! In log-only mode it answers nothing and records each decision as one JSON line instead.
//!
//! Claude Code sources a snapshot of the user's interactive shell before each Bash command, so
//! the names it defines as functions or aliases are opaque to the walk; see [`snapshot_names`].

use std::collections::BTreeSet;
use std::path::Path;

use hellnah_engine::{Action, Context, Decision, Dialect, Environment, FileAccess};
use serde::Deserialize;
use serde_json::json;

use crate::{Asked, Call, Read};

/// The parts of a `PreToolUse` payload the adapter reads.
#[derive(Debug, Deserialize)]
pub(crate) struct Payload {
    tool_name: String,
    #[serde(default)]
    tool_input: serde_json::Value,
    cwd: String,
    /// The server of an MCP tool, which Claude Code reports since 2.1.274.
    mcp_server: Option<McpServer>,
}

/// An MCP server as Claude Code reports it.
#[derive(Debug, Deserialize)]
struct McpServer {
    /// The name the user gave it, of which a tool's name writes every character but letters,
    /// digits, `_` and `-` as `_`.
    name: String,
}

/// Reads a payload, or says why it is none.
pub(crate) fn read(
    input: &str,
    environment: &Environment,
    snapshots: Option<&Path>,
) -> Result<Read, String> {
    let payload: Payload = serde_json::from_str(input)
        .map_err(|err| format!("hellnah: the hook payload is not a PreToolUse payload: {err}"))?;
    Ok(Read {
        call: Call::new(&payload.tool_name, "/session_id", "/tool_use_id"),
        asked: request(&payload, environment, snapshots),
    })
}

/// Returns what a payload asks, `None` for a tool the engine has no opinion on, or why the
/// payload of a tool it knows is malformed.
///
/// A Bash call's shell starts with what Claude Code's shell snapshots in `snapshots` define.
pub(crate) fn request(
    payload: &Payload,
    environment: &Environment,
    snapshots: Option<&Path>,
) -> Result<Option<Asked>, String> {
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
    let file = |tool, access, path| vec![Action::file(tool, access, path)];
    // Claude Code runs Bash commands with bash or zsh, whichever it settles on, so both are
    // candidates.
    let actions = match payload.tool_name.as_str() {
        "Bash" => vec![Action::Shell {
            command: required("command")?,
            shells: vec![Dialect::Bash, Dialect::Zsh],
        }],
        "PowerShell" => vec![Action::Shell {
            command: required("command")?,
            shells: vec![Dialect::Unmodeled("PowerShell".to_owned())],
        }],
        "Read" => file("read", FileAccess::Read, required("file_path")?),
        "Write" => file("write", FileAccess::Write, required("file_path")?),
        "Edit" | "MultiEdit" => vec![Action::edit(required("file_path")?)],
        "NotebookEdit" => vec![Action::edit(required("notebook_path")?)],
        "Grep" => file(
            "search",
            FileAccess::Search,
            optional("path").unwrap_or_else(|| payload.cwd.clone()),
        ),
        "Glob" => file(
            "list",
            FileAccess::List,
            optional("path").unwrap_or_else(|| payload.cwd.clone()),
        ),
        "LS" => file("list", FileAccess::List, required("path")?),
        "WebFetch" => vec![crate::fetch(input, optional("url").as_deref())],
        "WebSearch" => vec![crate::search(input, optional("query").as_deref())],
        name => match reported_mcp(payload, name) {
            Some(call) => vec![call],
            None => crate::mcp_named(name, input),
        },
    };
    let mut context = Context::reported(payload.cwd.clone(), environment);
    if payload.tool_name == "Bash"
        && let Some(directory) = snapshots
    {
        let startup = snapshot_names(directory);
        context.functions = startup.functions;
        context.aliases = startup.aliases;
    }
    Ok(Asked::new(context, actions))
}

/// Returns the call of the MCP tool `name` on the server the payload reports, or `None` when it
/// reports none that `name` starts with.
fn reported_mcp(payload: &Payload, name: &str) -> Option<Action> {
    let kept = |character: char| character.is_ascii_alphanumeric() || "_-".contains(character);
    let server = payload
        .mcp_server
        .as_ref()?
        .name
        .replace(|character| !kept(character), "_");
    let tool = name
        .strip_prefix("mcp__")?
        .strip_prefix(server.as_str())?
        .strip_prefix("__")?;
    crate::mcp_tool(&server, tool, &payload.tool_input)
}

/// Returns whether a call asks to run outside the sandbox, which an allow would approve without
/// Claude Code asking the user: with any `dangerouslyDisableSandbox` but `false`.
pub(crate) fn leaves_sandbox(payload: &str) -> bool {
    serde_json::from_str::<Payload>(payload).is_ok_and(|payload| {
        payload
            .tool_input
            .get("dangerouslyDisableSandbox")
            .is_some_and(|disable| *disable != json!(false))
    })
}

/// Returns the answer to print for what a verdict tells, with its final newline, or `None` to
/// stay silent.
pub(crate) fn answer(told: crate::Told) -> Option<String> {
    let decision = match told.decision {
        Decision::AlwaysDeny => "deny",
        Decision::AskUser => "ask",
        Decision::Allow => "allow",
        Decision::LetHarnessDecide => return None,
    };
    Some(pre_tool_use(decision, told))
}

/// Returns a `PreToolUse` answer with a permission decision and its reason, which Codex reads
/// as well.
pub(crate) fn pre_tool_use(decision: &str, told: crate::Told) -> String {
    crate::bounded(told, |reason| {
        json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": decision,
                "permissionDecisionReason": reason,
            }
        })
    })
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
    use super::{Environment, McpServer, Payload, answer, defined_names, request};
    use crate::MAX_ANSWER_BYTES;
    use hellnah_engine::{Action, Decision, Dialect, Reason, Verdict};

    fn payload(tool: &str, input: serde_json::Value) -> Payload {
        Payload {
            tool_name: tool.to_owned(),
            tool_input: input,
            cwd: "/w/sub".to_owned(),
            mcp_server: None,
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
            bash.actions,
            [Action::Shell {
                command: "ls".to_owned(),
                shells: vec![Dialect::Bash, Dialect::Zsh]
            }]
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
        assert_eq!(write.actions, [Action::edit("/w/a".to_owned())]);

        let powershell = request(
            &payload("PowerShell", serde_json::json!({"command": "ls"})),
            &environment,
            None,
        )
        .unwrap()
        .unwrap();
        assert!(matches!(
            powershell.actions.as_slice(),
            [Action::Shell { shells, .. }] if matches!(shells.as_slice(), [Dialect::Unmodeled(_)])
        ));

        // Web and MCP tools are named alike in every harness, and any other tool gets no answer.
        let input = serde_json::json!({"url": "https://example.com", "query": "rust"});
        let named = |tool: &str| {
            request(&payload(tool, input.clone()), &environment, None)
                .unwrap()
                .map(|asked| asked.actions)
        };
        let tool = |name: &str| Some(vec![crate::tool(name.to_owned(), input.clone())]);
        assert_eq!(named("WebFetch"), tool("web:fetch"));
        assert_eq!(named("WebSearch"), tool("web:search"));
        // A fetch without a URL says so.
        let bare = request(
            &payload("WebFetch", serde_json::json!({"prompt": "x"})),
            &environment,
            None,
        )
        .unwrap()
        .map(|asked| asked.actions);
        assert_eq!(
            bare,
            Some(vec![crate::tool(
                "web:fetch".to_owned(),
                serde_json::json!({"prompt": "x", "url": null})
            )])
        );
        assert_eq!(named("mcp__agentmux__prune"), tool("mcp:agentmux/prune"));
        assert_eq!(
            named("mcp__plugin_x_docs__lookup"),
            tool("mcp:plugin_x_docs/lookup"),
        );
        assert_eq!(named("Task"), None);
        assert_eq!(named("mcp__broken"), None);
    }

    /// The server Claude Code reports says where an MCP tool's name starts; without it, the name
    /// is every tool its `__` may split off.
    #[test]
    fn splits_an_mcp_name_at_the_reported_server() {
        let tools = |name: &str, server: Option<&str>| -> Vec<String> {
            let mut payload = payload(name, serde_json::json!({}));
            payload.mcp_server = server.map(|name| McpServer {
                name: name.to_owned(),
            });
            let asked = request(&payload, &Environment::default(), None).unwrap();
            asked
                .unwrap()
                .actions
                .into_iter()
                .map(|action| match action {
                    Action::Tool { tool, .. } => tool,
                    Action::Shell { command, .. } => command,
                })
                .collect()
        };
        let name = "mcp__gateway__tracker__search";
        assert_eq!(
            tools(name, Some("gateway")),
            ["mcp:gateway/tracker__search"]
        );
        assert_eq!(
            tools(name, Some("gateway__tracker")),
            ["mcp:gateway__tracker/search"]
        );
        // The tool's name writes the server's other characters as `_`.
        assert_eq!(
            tools("mcp__team_docs__a__b", Some("team docs")),
            ["mcp:team_docs/a__b"]
        );
        let either = ["mcp:gateway/tracker__search", "mcp:gateway__tracker/search"];
        assert_eq!(tools(name, None), either);
        assert_eq!(tools(name, Some("other")), either);
        assert_eq!(
            tools("mcp__docs___lookup", None),
            ["mcp:docs/_lookup", "mcp:docs_/lookup"],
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
        assert_eq!(answer(crate::Told::of(&silent)), None);
        let deny = Verdict {
            decision: Decision::AlwaysDeny,
            reasons: vec![Reason::plain("No.")],
        };
        let text = answer(crate::Told::of(&deny)).unwrap();
        assert!(text.ends_with('\n'));
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed["hookSpecificOutput"]["permissionDecision"], "deny");
        assert_eq!(
            parsed["hookSpecificOutput"]["permissionDecisionReason"],
            "hellnah: No."
        );
        // A long reason is cut, and one that escaping lengthens past the bound is replaced.
        for reason in ["x".repeat(2000), r#""quoted" "#.repeat(200)] {
            let long = Verdict {
                decision: Decision::AskUser,
                reasons: vec![Reason::plain(reason)],
            };
            let text = answer(crate::Told::of(&long)).unwrap();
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
