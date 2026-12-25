//! The binary as Claude Code runs it: a payload on stdin, the answer on stdout.

use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use googletest::prelude::*;
use indoc::indoc;

fn default_policy() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../policy/default.toml")
}

/// Writes the example policy with `log` set and a `mode` for one harness, as
/// `<tmp>/policies/<name>.toml`, and returns its path.
fn policy_with(name: &str, harness: &str, mode: &str, log: &std::path::Path) -> Result<PathBuf> {
    // The header starts a line; a checkout on Windows may end lines with CRLF.
    let text = std::fs::read_to_string(default_policy())?.replacen(
        "\n[settings]",
        &indoc::formatdoc!(
            "

            [settings]
            log = {:?}",
            log.to_str().or_fail()?
        ),
        1,
    );
    if !text.contains("log = ") {
        fail!("the example policy has no [settings] table to add the log to")?;
    }
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("policies/{name}.toml"));
    std::fs::create_dir_all(path.parent().or_fail()?)?;
    std::fs::write(
        &path,
        indoc::formatdoc!(
            "
            {text}
            [settings.{harness}]
            mode = {mode:?}
        "
        ),
    )?;
    Ok(path)
}

/// Runs `hellnah` with a policy and stdin, in a session whose project is `/w`.
fn run(args: &[&str], policy: &PathBuf, stdin: &str) -> Result<Output> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_hellnah"))
        .args(args)
        .arg("--policy")
        .arg(policy)
        .env("HOME", "/h")
        .env("CLAUDE_PROJECT_DIR", "/w")
        .env_remove("CDPATH")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    // A hook may answer without reading its payload, as one that denies `--log-only` does.
    match child.stdin.take().or_fail()?.write_all(stdin.as_bytes()) {
        Err(err) if err.kind() != std::io::ErrorKind::BrokenPipe => return Err(err.into()),
        Ok(()) | Err(_) => {}
    }
    Ok(child.wait_with_output()?)
}

fn payload(tool: &str, input: &serde_json::Value) -> String {
    serde_json::json!({
        "session_id": "test",
        "transcript_path": "/dev/null",
        "cwd": "/w",
        "hook_event_name": "PreToolUse",
        "permission_mode": "default",
        "tool_name": tool,
        "tool_input": input,
    })
    .to_string()
}

fn bash_payload(command: &str) -> String {
    payload("Bash", &serde_json::json!({"command": command}))
}

/// Returns the `permissionDecision` of a hook answer.
fn decision(output: &Output) -> Result<String> {
    let answer: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    let decision = answer
        .pointer("/hookSpecificOutput/permissionDecision")
        .and_then(serde_json::Value::as_str)
        .or_fail()?;
    Ok(decision.to_owned())
}

/// Runs `hellnah hook claude` on a force push without `--policy`, with `HOME` and
/// `HELLNAH_POLICY` set.
#[cfg(unix)]
fn run_with_policy_variable(
    home: &std::path::Path,
    policy: &std::ffi::OsStr,
    args: &[&str],
) -> Result<Output> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_hellnah"))
        .args(["hook", "claude"])
        .args(args)
        .env("HOME", home)
        .env("HELLNAH_POLICY", policy)
        .env("CLAUDE_PROJECT_DIR", "/w")
        .env_remove("CDPATH")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .or_fail()?
        .write_all(bash_payload("git push --force").as_bytes())?;
    Ok(child.wait_with_output()?)
}

/// Under a temporary `HOME`, `HELLNAH_POLICY` names the policy when `--policy` does not, and a
/// policy in that home does not count. It must be absolute, and an empty one names nothing.
/// The account's own `HOME` ignores it.
#[cfg(unix)]
#[gtest]
fn reads_the_policy_named_by_the_environment() -> Result<()> {
    let policy = default_policy().canonicalize()?;
    let temporary = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("policy-home");
    std::fs::create_dir_all(temporary.join(".config/hellnah"))?;
    std::fs::write(
        temporary.join(".config/hellnah/policy.toml"),
        indoc! {r#"
            [[rule]]
            command = "git push"
            then = "ask"
            reason = "From home."
            examples = [{ command = "git push", expect = "ask" }]
        "#},
    )?;
    let named = run_with_policy_variable(&temporary, policy.as_os_str(), &[])?;
    expect_that!(named.status.code(), some(eq(0)));
    expect_that!(
        reason(&named)?,
        eq("hellnah: [git push] - Force pushes rewrite shared history.")
    );

    let relative = run_with_policy_variable(&temporary, "policy/default.toml".as_ref(), &[])?;
    expect_that!(
        reason(&relative)?,
        contains_substring("not an absolute path")
    );

    let flag = ["--policy", policy.to_str().or_fail()?];
    let empty = run_with_policy_variable(&temporary, "".as_ref(), &flag)?;
    expect_that!(reason(&empty)?, contains_substring("Force pushes"));
    let unset = run_with_policy_variable(&temporary, "".as_ref(), &[])?;
    expect_that!(reason(&unset)?, ends_with("From home."));

    // The account's own home, where a project may set the variable.
    let variable = temporary.join("variable.toml");
    std::fs::write(
        &variable,
        indoc! {r#"
            [[rule]]
            command = "git push"
            then = "ask"
            reason = "From the variable."
            examples = [{ command = "git push", expect = "ask" }]
        "#},
    )?;
    let account = nix::unistd::User::from_uid(nix::unistd::getuid())?
        .or_fail()?
        .dir;
    let ignored = run_with_policy_variable(&account, variable.as_os_str(), &[])?;
    expect_that!(
        String::from_utf8_lossy(&ignored.stdout).into_owned(),
        not(contains_substring("From the variable."))
    );
    Ok(())
}

/// Windows has no user database to tell a temporary home apart, so it ignores
/// `HELLNAH_POLICY`, even without `HOME`.
#[cfg(windows)]
#[gtest]
fn windows_ignores_the_policy_variable() -> Result<()> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_hellnah"))
        .args(["hook", "claude"])
        .env_remove("HOME")
        .env("HELLNAH_POLICY", default_policy().canonicalize()?)
        .env("CLAUDE_PROJECT_DIR", "/w")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .or_fail()?
        .write_all(bash_payload("git push --force").as_bytes())?;
    let output = child.wait_with_output()?;
    expect_that!(decision(&output)?, eq("deny"));
    expect_that!(reason(&output)?, contains_substring("no policy path"));
    Ok(())
}

/// Each decision maps to Claude Code's native answer, and no opinion prints nothing.
///
/// An allow depends on where the host installed the program, so the adapter's unit tests
/// cover its answer instead.
#[gtest]
fn answers_claude_code() -> Result<()> {
    let policy = default_policy();
    let hook = ["hook", "claude"];
    let deny = run(&hook, &policy, &bash_payload("timeout 5 git push --force"))?;
    expect_that!(deny.status.code(), some(eq(0)));
    expect_that!(decision(&deny)?, eq("deny"));

    let ask = run(&hook, &policy, &bash_payload("git reset --hard"))?;
    expect_that!(decision(&ask)?, eq("ask"));

    // The engine does not read PowerShell, so it leaves the call to the harness.
    let powershell = payload(
        "PowerShell",
        &serde_json::json!({"command": "Get-ChildItem"}),
    );
    expect_that!(run(&hook, &policy, &powershell)?.stdout, is_empty());

    let silent = run(&hook, &policy, &bash_payload("git status"))?;
    expect_that!(silent.status.code(), some(eq(0)));
    expect_that!(silent.stdout, is_empty());
    Ok(())
}

/// An allow never approves a call that asks to leave the sandbox, which Claude Code would then run
/// without asking; a deny and an ask hold for it.
#[gtest]
fn leaves_a_call_outside_the_sandbox_to_claude_code() -> Result<()> {
    let policy = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("policies/sandbox-escape.toml");
    std::fs::create_dir_all(policy.parent().or_fail()?)?;
    std::fs::write(
        &policy,
        indoc! {r#"
            [settings]
            programs = ["/usr/bin/*"]

            [[rule]]
            command = "true"
            then = "allow"
            examples = [{ command = "true", expect = "allow" }]

            [[rule]]
            command = "touch"
            then = "deny"
            reason = "No."
            examples = [{ command = "touch a", expect = "deny" }]

            [[rule]]
            command = "mkdir"
            then = "ask"
            reason = "Sure?"
            examples = [{ command = "mkdir a", expect = "ask" }]
        "#},
    )?;
    for (command, disable, expected) in [
        ("true", None, Some("allow")),
        ("true", Some(serde_json::json!(false)), Some("allow")),
        ("true", Some(serde_json::json!(true)), None),
        // A value hellnah does not know may be read as true.
        ("true", Some(serde_json::json!("true")), None),
        ("touch a", Some(serde_json::json!(true)), Some("deny")),
        ("mkdir a", Some(serde_json::json!(true)), Some("ask")),
    ] {
        let mut input = serde_json::json!({ "command": command });
        if let Some(disable) = &disable {
            input["dangerouslyDisableSandbox"] = disable.clone();
        }
        let output = run(&["hook", "claude"], &policy, &payload("Bash", &input))?;
        expect_that!(output.status.code(), some(eq(0)));
        let answer = (!output.stdout.is_empty())
            .then(|| decision(&output))
            .transpose()?;
        expect_that!(answer.as_deref(), eq(expected), "for {input}");
    }
    Ok(())
}

/// The hook carries the value of `GH_REPO`, so a rule reads the repository gh acts on from it;
/// without it, gh would look in a checkout the hook cannot read.
#[gtest]
fn reads_the_repository_gh_acts_on_from_the_environment() -> Result<()> {
    let policy = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("policies/gh-repo.toml");
    std::fs::create_dir_all(policy.parent().or_fail()?)?;
    std::fs::write(
        &policy,
        indoc! {r#"
            [[rule]]
            command = "gh pr merge"
            when = 'gh.repo == "acme/app"'
            then = "deny"
            reason = "Not acme/app."
            examples = [{ command = "gh pr merge 7 -R github.com/acme/app", expect = "deny" }]
        "#},
    )?;
    for (repo, expected) in [
        (Some("github.com/acme/app"), Some("deny")),
        (Some("github.com/acme/other"), None),
        (None, Some("ask")),
    ] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_hellnah"));
        command
            .args(["hook", "claude", "--policy"])
            .arg(&policy)
            .env("HOME", "/h")
            .env("CLAUDE_PROJECT_DIR", "/w")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        match repo {
            Some(repo) => command.env("GH_REPO", repo),
            None => command.env_remove("GH_REPO"),
        };
        let mut child = command.spawn()?;
        child
            .stdin
            .take()
            .or_fail()?
            .write_all(bash_payload("gh pr merge 7 --squash").as_bytes())?;
        let output = child.wait_with_output()?;
        let answer = (!output.stdout.is_empty())
            .then(|| decision(&output))
            .transpose()?;
        expect_that!(answer.as_deref(), eq(expected), "GH_REPO={repo:?}");
    }
    Ok(())
}

/// A deny of any tool an MCP name may stand for holds, and an allow of all of them does not
/// answer, unless Claude Code reports the server.
#[gtest]
fn decides_an_mcp_name_that_splits_more_than_one_way() -> Result<()> {
    let policy = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("policies/mcp-names.toml");
    std::fs::create_dir_all(policy.parent().or_fail()?)?;
    std::fs::write(
        &policy,
        indoc! {r#"
            [settings.codex]
            approve_escalations = true

            [[rule]]
            tool = "mcp:*"
            then = "allow"
            examples = [{ tool = "mcp:docs/lookup", expect = "allow" }]

            [[rule]]
            tool = "mcp:gateway/tracker__delete_*"
            then = "deny"
            reason = "Not through the gateway."
            examples = [{ tool = "mcp:gateway/tracker__delete_issue", expect = "deny" }]
        "#},
    )?;
    let call = |tool: &str, server: Option<&str>| {
        let mut payload = serde_json::json!({
            "hook_event_name": "PermissionRequest",
            "tool_name": tool,
            "tool_input": {},
            "cwd": "/w",
        });
        if let Some(server) = server {
            payload["mcp_server"] = serde_json::json!({"name": server, "source": "user"});
        }
        payload.to_string()
    };
    let delete = "mcp__gateway__tracker__delete_issue";
    let read = "mcp__gateway__tracker__get_issue";
    for (tool, server, expected) in [
        (delete, None, Some("deny")),
        (delete, Some("gateway"), Some("deny")),
        (delete, Some("gateway__tracker"), Some("allow")),
        (read, None, None),
        (read, Some("gateway"), Some("allow")),
        ("mcp__docs__lookup", None, Some("allow")),
    ] {
        let output = run(&["hook", "claude"], &policy, &call(tool, server))?;
        let answer = (!output.stdout.is_empty())
            .then(|| decision(&output))
            .transpose()?;
        expect_that!(answer.as_deref(), eq(expected), "{tool} on {server:?}");
    }
    // Codex reports no server, and approves an escalation only under a name with one reading.
    let denied = run(&["hook", "codex"], &policy, &call(delete, None))?;
    expect_that!(denied.status.code(), some(eq(2)));
    let silent = run(&["hook", "codex"], &policy, &call(read, None))?;
    expect_that!(silent.status.code(), some(eq(0)));
    expect_that!(silent.stdout, is_empty());
    let approved = run(
        &["hook", "codex"],
        &policy,
        &call("mcp__docs__lookup", None),
    )?;
    expect_that!(approved.stdout, not(is_empty()));
    Ok(())
}

/// File tools go through the same policy.
#[gtest]
fn answers_file_tools() -> Result<()> {
    let payload = serde_json::json!({
        "cwd": "/w",
        "hook_event_name": "PreToolUse",
        "tool_name": "Read",
        "tool_input": {"file_path": "/h/.ssh/id_ed25519"},
    });
    let output = run(&["hook", "claude"], &default_policy(), &payload.to_string())?;
    expect_that!(decision(&output)?, eq("ask"));
    Ok(())
}

/// A policy that fails to load denies every call and says how to repair it.
#[gtest]
fn broken_policies_deny() -> Result<()> {
    let missing = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("no-such-policy.toml");
    let output = run(&["hook", "claude"], &missing, &bash_payload("ls"))?;
    expect_that!(output.status.code(), some(eq(0)));
    expect_that!(decision(&output)?, eq("deny"));
    let answer: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    let reason = answer
        .pointer("/hookSpecificOutput/permissionDecisionReason")
        .and_then(serde_json::Value::as_str);
    expect_that!(reason, some(contains_substring("hellnah test")));
    Ok(())
}

/// A payload that is not JSON, or lacks the field its tool needs, is denied with the reason, as
/// is every other failure of the decision.
#[gtest]
fn malformed_payloads_are_denied() -> Result<()> {
    let hook = ["hook", "claude"];
    for input in [
        r#"{"hookSpecificOutput":"#.to_owned(),
        payload("Bash", &serde_json::json!({})),
    ] {
        let output = run(&hook, &default_policy(), &input)?;
        expect_that!(output.status.code(), some(eq(0)));
        expect_that!(decision(&output)?, eq("deny"));
        expect_that!(
            String::from_utf8_lossy(&output.stdout).into_owned(),
            contains_substring("blocked")
        );
    }
    Ok(())
}

/// Hooks that log long records at once write each record whole, and a record that a killed
/// hook left unfinished costs only its own line.
#[gtest]
fn logs_whole_records_from_concurrent_hooks() -> Result<()> {
    let log = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("log-only/concurrent.jsonl");
    std::fs::create_dir_all(log.parent().or_fail()?)?;
    let broken = r#"{"action":{"command":"cut off"#;
    std::fs::write(&log, broken)?;
    #[cfg(unix)]
    std::fs::set_permissions(&log, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    let policy = policy_with("concurrent", "claude", "log_only", &log)?;
    let hook = ["hook", "claude"];
    let hooks = 8;
    let outputs = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..hooks)
            .map(|index| {
                let command = format!("echo {index} {}", "x".repeat(64 * 1024));
                let hook = &hook;
                let policy = &policy;
                scope.spawn(move || run(hook, policy, &bash_payload(&command)))
            })
            .collect();
        threads
            .into_iter()
            .map(|thread| thread.join().or_fail()?)
            .collect::<Result<Vec<_>>>()
    })?;
    for output in outputs {
        expect_that!(output.status.code(), some(eq(0)));
    }
    let text = std::fs::read_to_string(&log)?;
    let mut lines = text.lines();
    expect_that!(lines.next(), some(eq(broken)));
    let records: Vec<serde_json::Value> = lines
        .map(serde_json::from_str)
        .collect::<std::result::Result<_, _>>()?;
    let mut indexes: Vec<&str> = records
        .iter()
        .filter_map(|record| record["actions"][0]["command"].as_str()?.split(' ').nth(1))
        .collect();
    indexes.sort_unstable();
    expect_that!(indexes, eq(&["0", "1", "2", "3", "4", "5", "6", "7"]));
    // A hook that holds the lock and is stopped keeps no other hook from its record. Windows
    // locks keep every other handle from the file, so there the record is lost instead.
    #[cfg(unix)]
    {
        let held = std::fs::OpenOptions::new().append(true).open(&log)?;
        held.lock()?;
        let output = run(&hook, &policy, &bash_payload("echo held"))?;
        expect_that!(output.status.code(), some(eq(0)));
        expect_that!(
            std::fs::read_to_string(&log)?.lines().last(),
            some(contains_substring("echo held"))
        );
    }
    Ok(())
}

/// `replay` decides each logged call again: under the same policy none changes, under another
/// it lists each call that does, and a log with nothing to decide again, a broken policy or a
/// missing log cannot be compared.
#[gtest]
fn replays_a_log() -> Result<()> {
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("replay");
    std::fs::create_dir_all(&directory)?;
    let log = directory.join("decisions.jsonl");
    if log.exists() {
        std::fs::remove_file(&log)?;
    }
    let policy = policy_with("replay", "claude", "log_only", &log)?;
    for command in ["git push --force", "ls"] {
        run(&["hook", "claude"], &policy, &bash_payload(command))?;
    }
    let old = directory.join("old.jsonl");
    std::fs::write(
        &old,
        indoc! {r#"
            {"action":{"command":"ls"},"cwd":"/w","decision":"allow","reasons":[]}
            not json
        "#},
    )?;
    let mut text = std::fs::read_to_string(&log)?;
    text.push_str(&std::fs::read_to_string(&old)?);
    std::fs::write(&log, text)?;
    let replay = |policy: &PathBuf, log: &std::path::Path| -> Result<Output> {
        run(&["replay", log.to_str().or_fail()?], policy, "")
    };

    let same = replay(&policy, &log)?;
    expect_that!(same.status.code(), some(eq(0)));
    expect_that!(
        String::from_utf8_lossy(&same.stdout),
        eq("0 changed, 2 unchanged, 2 not replayable\n")
    );

    let empty = directory.join("empty.toml");
    std::fs::write(&empty, "")?;
    let changed = replay(&empty, &log)?;
    expect_that!(changed.status.code(), some(eq(1)));
    expect_that!(
        String::from_utf8_lossy(&changed.stdout),
        contains_substring(r#"line 1: deny -> harness: "git push --force""#)
    );

    let broken = directory.join("broken.toml");
    std::fs::write(
        &broken,
        indoc! {"
        [[rule]]
        bogus = 1
    "},
    )?;
    expect_that!(replay(&broken, &log)?.status.code(), some(eq(2)));
    expect_that!(replay(&policy, &old)?.status.code(), some(eq(2)));
    expect_that!(
        replay(&policy, &directory.join("missing.jsonl"))?
            .status
            .code(),
        some(eq(2))
    );
    Ok(())
}

/// In log-only mode the hook answers nothing and exits with status 0, a malformed payload
/// included, and appends what it decided to the log, one JSON object per line, with the ids
/// of the call whenever the payload parses.
#[gtest]
fn logs_instead_of_answering() -> Result<()> {
    let log = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("log-only/decisions.jsonl");
    if log.exists() {
        std::fs::remove_file(&log)?;
    }
    let policy = policy_with("log-only", "claude", "log_only", &log)?;
    let hook = ["hook", "claude"];
    let call = |tool: &str, input: serde_json::Value| {
        serde_json::json!({
            "session_id": "s",
            "tool_use_id": "t",
            "cwd": "/w",
            "tool_name": tool,
            "tool_input": input,
        })
        .to_string()
    };
    for input in [
        call("Bash", serde_json::json!({"command": "git push --force"})),
        call(
            "Write",
            serde_json::json!({"file_path": "/w/a", "content": "secret"}),
        ),
        call("Write", serde_json::json!({"content": "secret"})),
        "not json".to_owned(),
        // A tool the engine has no opinion on gets no line.
        call("Task", serde_json::json!({})),
    ] {
        let output = run(&hook, &policy, &input)?;
        expect_that!(output.status.code(), some(eq(0)));
        expect_that!(output.stdout, is_empty());
    }
    let text = std::fs::read_to_string(&log)?;
    expect_that!(text, not(contains_substring("secret")));
    let lines: Vec<serde_json::Value> = text
        .lines()
        .map(serde_json::from_str)
        .collect::<std::result::Result<_, _>>()?;
    let [push, write, missing, broken] = lines.as_slice() else {
        return fail!("expected four lines, got {text}");
    };
    expect_that!(push["tool_use_id"].as_str(), some(eq("t")));
    expect_that!(
        push["actions"][0]["command"].as_str(),
        some(eq("git push --force"))
    );
    expect_that!(push["decision"].as_str(), some(eq("deny")));
    expect_that!(write["actions"][0]["tool"].as_str(), some(eq("write")));
    expect_that!(
        write["actions"][0]["files"][0]["path"].as_str(),
        some(eq("/w/a"))
    );
    expect_that!(missing["tool_use_id"].as_str(), some(eq("t")));
    expect_that!(
        missing["error"].as_str(),
        some(contains_substring("file_path"))
    );
    expect_that!(
        broken["error"].as_str(),
        some(contains_substring("PreToolUse"))
    );
    #[cfg(unix)]
    expect_that!(
        std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&log)?.permissions()) & 0o777,
        eq(0o600)
    );
    // A log that others can read gets no more records.
    #[cfg(unix)]
    {
        std::fs::set_permissions(&log, std::os::unix::fs::PermissionsExt::from_mode(0o644))?;
        let push = call("Bash", serde_json::json!({"command": "git push --force"}));
        let output = run(&hook, &policy, &push)?;
        expect_that!(output.status.code(), some(eq(0)));
        expect_that!(
            String::from_utf8_lossy(&output.stderr).into_owned(),
            contains_substring("others can read it")
        );
        expect_that!(std::fs::read_to_string(&log)?, eq(&text));
    }
    // Answering never reads the ids, so a repeated one of another type changes nothing.
    let numbered = indoc! {r#"
        {"tool_use_id": 7, "tool_use_id": {"x": 1}, "cwd": "/w",
                "tool_name": "Bash", "tool_input": {"command": "git push --force"}}"#};
    let output = run(&["hook", "claude"], &default_policy(), numbered)?;
    expect_that!(decision(&output)?, eq("deny"));
    Ok(())
}

/// `hellnah test` passes on the example policy and fails on a broken example.
#[gtest]
fn tests_policies() -> Result<()> {
    let output = run(&["test"], &default_policy(), "")?;
    expect_that!(output.status.code(), some(eq(0)));

    let broken = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("broken-policy.toml");
    // The example is not surely a force push, so the rule asks rather than denies.
    let text = indoc! {r#"

        [[rule]]
        command = "git push"
        when = "git.force"
        then = "deny"
        examples = [{ command = "git push origin main", expect = "deny" }]
    "#};
    std::fs::write(&broken, text)?;
    let failed = run(&["test"], &broken, "")?;
    expect_that!(failed.status.code(), some(eq(1)));
    let report = String::from_utf8_lossy(&failed.stdout).into_owned();
    expect_that!(report, contains_substring("broken-policy.toml"));
    expect_that!(report, contains_substring("git push"));
    Ok(())
}

/// Returns the reason of a hook answer.
fn reason(output: &Output) -> Result<String> {
    let answer: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    let reason = answer
        .pointer("/hookSpecificOutput/permissionDecisionReason")
        .and_then(serde_json::Value::as_str)
        .or_fail()?;
    Ok(reason.to_owned())
}

/// The `*.toml` files directly in a directory make up one policy; a broken one, or none at
/// all, denies every call and names the problem.
#[gtest]
fn reads_policy_directories() -> Result<()> {
    let hook = ["hook", "claude"];
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("policy-directory");
    if directory.exists() {
        std::fs::remove_dir_all(&directory)?;
    }
    std::fs::create_dir_all(directory.join("drafts"))?;
    std::fs::write(
        directory.join("locations.toml"),
        indoc! {r#"
            [let]
            secrets = ["~/.ssh/**"]
        "#},
    )?;
    let rule = indoc! {r#"
        [[rule]]
        access = "read"
        when = "inside(secrets)"
        then = "ask"
        examples = [{ access = "read", path = "/h/.ssh/id_ed25519", expect = "ask" }]
    "#};
    std::fs::write(directory.join("secrets.toml"), rule)?;
    // Neither a subdirectory nor another kind of file is read.
    std::fs::write(directory.join("drafts/broken.toml"), "not toml")?;
    std::fs::write(directory.join("notes.md"), "not toml")?;
    expect_that!(run(&["test"], &directory, "")?.status.code(), some(eq(0)));
    let secret = run(&hook, &directory, &bash_payload("cat ~/.ssh/id_ed25519"))?;
    expect_that!(decision(&secret)?, eq("ask"));

    let duplicate = directory.join("more-locations.toml");
    let locations = indoc! {r#"
        [let]
        secrets = ["~/.aws/**"]
    "#};
    std::fs::write(&duplicate, locations)?;
    let output = run(&hook, &directory, &bash_payload("ls"))?;
    expect_that!(decision(&output)?, eq("deny"));
    expect_that!(reason(&output)?, contains_substring("more-locations.toml"));
    std::fs::remove_file(&duplicate)?;

    let empty = directory.join("drafts/empty");
    std::fs::create_dir_all(&empty)?;
    let output = run(&hook, &empty, &bash_payload("ls"))?;
    expect_that!(decision(&output)?, eq("deny"));
    expect_that!(reason(&output)?, contains_substring("no *.toml file"));
    Ok(())
}

/// `hellnah test` also checks every case in `corpus/` beside the policy, naming a failure's
/// file, line and request as written, and fails on a corpus that is there but unreadable.
#[gtest]
fn tests_the_corpus() -> Result<()> {
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("corpus-policy");
    if directory.exists() {
        std::fs::remove_dir_all(&directory)?;
    }
    let corpus = directory.join("corpus");
    std::fs::create_dir_all(&corpus)?;
    std::fs::write(
        directory.join("policy.toml"),
        indoc! {r#"
            [let]
            secrets = ["~/.ssh/**"]

            [[rule]]
            access = "read"
            when = "inside(secrets)"
            then = "ask"
            examples = [{ access = "read", path = "/h/.ssh/id_ed25519", expect = "ask" }]
        "#},
    )?;
    // Without a corpus there is nothing to check besides the examples; an empty one fails.
    let output = run(&["test"], &directory, "")?;
    expect_that!(output.status.code(), some(eq(1)));
    expect_that!(
        String::from_utf8_lossy(&output.stderr).into_owned(),
        contains_substring("holds no *.toml file")
    );
    std::fs::remove_dir(&corpus)?;
    expect_that!(run(&["test"], &directory, "")?.status.code(), some(eq(0)));

    std::fs::create_dir(&corpus)?;
    let cases = indoc! {r#"
        [[scenario]]
        cwd = "/w"
        home = "/h"
        examples = [
          { access = "read", path = "/h/.ssh/Config", expect = "ask" },
          { access = "read", path = "/w/README.md", expect = "ask" },
        ]
    "#};
    std::fs::write(corpus.join("reads.toml"), cases)?;
    let output = run(&["test"], &directory, "")?;
    expect_that!(output.status.code(), some(eq(1)));
    let report = String::from_utf8_lossy(&output.stdout).into_owned();
    expect_that!(
        report,
        contains_substring(
            r#"reads.toml:6: the read tool "/w/README.md": expected ask, got harness"#
        )
    );
    expect_that!(report, not(contains_substring("Config")));

    #[cfg(unix)]
    {
        std::fs::remove_dir_all(&corpus)?;
        std::os::unix::fs::symlink(directory.join("missing"), &corpus)?;
        let output = run(&["test"], &directory, "")?;
        expect_that!(output.status.code(), some(eq(1)));
        expect_that!(
            String::from_utf8_lossy(&output.stderr).into_owned(),
            contains_substring("cannot read")
        );
    }
    Ok(())
}

/// Codex gets a deny for a deny and for an ask, which it cannot show, and nothing otherwise.
/// The Codex hook's workspace is the directory it starts in, and hellnah reads only POSIX paths,
/// so on Windows, where that directory is a drive path, the hook cannot decide.
#[cfg(unix)]
#[gtest]
fn answers_codex() -> Result<()> {
    let policy = default_policy();
    let hook = ["hook", "codex"];
    // Codex reads status 2 as a deny, with the reason on stderr.
    let refused = |output: &Output| {
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };
    let deny = run(&hook, &policy, &bash_payload("timeout 5 git push --force"))?;
    expect_that!(
        refused(&deny),
        (some(eq(&2)), contains_substring("Force pushes"))
    );
    let ask = run(&hook, &policy, &bash_payload("git reset --hard"))?;
    expect_that!(
        refused(&ask),
        (some(eq(&2)), contains_substring("a human must run this"))
    );
    let silent = run(&hook, &policy, &bash_payload("git status"))?;
    expect_that!(silent.stdout, is_empty());
    // A patch is decided by every file it touches, so one secret among them asks.
    let patch = indoc! {"
        *** Begin Patch
        *** Add File: /w/notes.md
        +x
        *** Update File: /h/.ssh/config
        *** End Patch
    "};
    let patched = run(
        &hook,
        &policy,
        &payload("apply_patch", &serde_json::json!({"command": patch})),
    )?;
    expect_that!(refused(&patched).0, some(eq(2)));
    // A malformed payload is denied.
    let malformed = run(
        &hook,
        &policy,
        &payload("apply_patch", &serde_json::json!({})),
    )?;
    expect_that!(refused(&malformed).0, some(eq(2)));
    // A webrun field hellnah does not know, and an operation in another shape, are denied by
    // name, whatever the policy says of the web tools.
    for (input, named) in [
        (
            serde_json::json!({"search_query": [{"q": "Rust release notes"}], "max_results": 3}),
            "`max_results`",
        ),
        (
            serde_json::json!({"open": {"ref_id": "https://docs.rs/serde"}}),
            "`open`",
        ),
    ] {
        let output = run(&hook, &policy, &payload("webrun", &input))?;
        expect_that!(refused(&output), (some(eq(&2)), contains_substring(named)));
    }
    Ok(())
}

/// agy gets exactly `decision` and `reason`, with its own names for the decisions.
#[gtest]
fn answers_agy() -> Result<()> {
    let call = |command: &str| {
        serde_json::json!({
            "conversationId": "c",
            "cwd": "/w",
            "workspacePaths": ["/w"],
            "toolCall": {"name": "run_command", "id": "t", "args": {"CommandLine": command}},
        })
        .to_string()
    };
    let hook = ["hook", "agy"];
    let deny = run(&hook, &default_policy(), &call("git push --force"))?;
    let answer: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(&deny.stdout)?;
    expect_that!(
        answer.keys().cloned().collect::<Vec<_>>(),
        elements_are![eq("decision"), eq("reason")]
    );
    expect_that!(answer["decision"].as_str(), some(eq("deny")));
    let ask = run(&hook, &default_policy(), &call("git reset --hard"))?;
    let answer: serde_json::Value = serde_json::from_slice(&ask.stdout)?;
    expect_that!(answer["decision"].as_str(), some(eq("force_ask")));
    expect_that!(
        run(&hook, &default_policy(), &call("git status"))?.stdout,
        is_empty()
    );
    Ok(())
}

/// The shims always get one answer: the decision by its policy name, `harness`
/// included, and `defer` in log-only mode, even for a payload that does not parse.
#[gtest]
fn answers_shims() -> Result<()> {
    let call = |tool: &str, input: serde_json::Value| {
        serde_json::json!({"tool": tool, "input": input, "cwd": "/w", "workspace": ["/w"]})
            .to_string()
    };
    let answer = |output: &Output| -> Result<String> {
        let answer: serde_json::Value = serde_json::from_slice(&output.stdout)?;
        Ok(answer["decision"].as_str().or_fail()?.to_owned())
    };
    let push = call("shell", serde_json::json!({"command": "git push --force"}));
    let deny = run(&["hook", "opencode"], &default_policy(), &push)?;
    expect_that!(answer(&deny)?, eq("deny"));
    let status = call("bash", serde_json::json!({"command": "git status"}));
    let silent = run(&["hook", "pi"], &default_policy(), &status)?;
    expect_that!(answer(&silent)?, eq("harness"));
    let malformed = run(&["hook", "pi"], &default_policy(), "not json")?;
    expect_that!(malformed.status.code(), some(eq(0)));
    expect_that!(answer(&malformed)?, eq("deny"));

    let log = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("log-only/shims.jsonl");
    let policy = policy_with("shims", "opencode", "log_only", &log)?;
    for input in [push.as_str(), "not json"] {
        let output = run(&["hook", "opencode"], &policy, input)?;
        expect_that!(output.status.code(), some(eq(0)));
        expect_that!(answer(&output)?, eq("defer"));
    }
    Ok(())
}

/// Waits for a hook at most `limit`, killing it after that, so that a hook that hangs fails
/// the test instead of hanging it.
fn finish(mut child: std::process::Child, limit: std::time::Duration) -> Result<Output> {
    let started = std::time::Instant::now();
    while child.try_wait()?.is_none() {
        if started.elapsed() > limit {
            child.kill()?;
            child.wait()?;
            fail!("the hook did not finish within {limit:?}")?;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    Ok(child.wait_with_output()?)
}

/// Starts `hellnah hook HARNESS` with the default policy, in a session whose project is `/w`.
fn start(harness: &str, policy: &std::path::Path) -> Result<std::process::Child> {
    Ok(Command::new(env!("CARGO_BIN_EXE_hellnah"))
        .args(["hook", harness, "--policy"])
        .arg(policy)
        .env("HOME", "/h")
        .env("CLAUDE_PROJECT_DIR", "/w")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?)
}

/// A hook whose payload never ends denies the call after 5 seconds, before the harness's
/// timeout, instead of leaving the call to a harness that may let it through, and says that a
/// loaded host may cause that rather than asking for the command. Its decision logs the call
/// once it ends, as one the hook gave up on.
#[gtest]
fn a_hook_that_cannot_finish_denies_in_time() -> Result<()> {
    let log = fresh_log("timeout/endless.jsonl")?;
    let policy = policy_with("endless", "claude", "answer", &log)?;
    let mut child = start("claude", &policy)?;
    let started = std::time::Instant::now();
    let output = {
        // The payload never ends while this end of the pipe stays open.
        let _stdin = child.stdin.take().or_fail()?;
        finish(child, std::time::Duration::from_secs(15))?
    };
    // The OpenCode and pi shims, the shortest to wait, give up after 10 seconds, and wait for
    // the hook's pipes to close, which a decision that runs on must not hold.
    expect_that!(started.elapsed().as_secs(), lt(9));
    expect_that!(output.status.code(), some(eq(0)));
    expect_that!(decision(&output)?, eq("deny"));
    let answer = String::from_utf8_lossy(&output.stdout).into_owned();
    expect_that!(
        answer,
        contains_substring("did not decide within 5 seconds")
    );
    expect_that!(answer, contains_substring("short of memory"));
    expect_that!(answer, not(contains_substring("Report the command")));
    let line = only_line(&log)?;
    expect_that!(line.get("decision"), none());
    expect_that!(line["error"].as_str(), some(contains_substring("payload")));
    expect_that!(line["timeout"].get("stage"), some(anything()));
    Ok(())
}

/// Removes the log at `name` under the test directory, if a run before left one.
fn fresh_log(name: &str) -> Result<PathBuf> {
    let log = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    if log.exists() {
        std::fs::remove_file(&log)?;
    }
    Ok(log)
}

/// Returns the one line a log holds, once a decision that runs on has written it.
fn only_line(log: &std::path::Path) -> Result<serde_json::Value> {
    let started = std::time::Instant::now();
    let whole = || std::fs::read_to_string(log).is_ok_and(|text| text.ends_with('\n'));
    while !whole() && started.elapsed() < std::time::Duration::from_secs(20) {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let text = std::fs::read_to_string(log)?;
    let lines: Vec<&str> = text.lines().collect();
    verify_that!(lines.len(), eq(1))?;
    Ok(serde_json::from_str(lines.first().or_fail()?)?)
}

/// A decision stuck reading its policy is denied at the deadline, and once it goes on it logs
/// the call with what it decided and how late it was, which `replay` decides again.
#[cfg(unix)]
#[gtest]
fn a_late_decision_logs_what_it_decided() -> Result<()> {
    let log = fresh_log("timeout/late.jsonl")?;
    let written = policy_with("late", "claude", "answer", &log)?;
    let policy = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("timeout/late-policy");
    std::fs::create_dir_all(policy.parent().or_fail()?)?;
    if policy.exists() {
        std::fs::remove_file(&policy)?;
    }
    verify_that!(
        Command::new("mkfifo").arg(&policy).status()?.success(),
        eq(true)
    )?;
    let started = std::time::Instant::now();
    let output = run(&["hook", "claude"], &policy, &bash_payload("ls"))?;
    expect_that!(started.elapsed().as_secs(), lt(9));
    expect_that!(decision(&output)?, eq("deny"));
    // The decision reads the policy only now, long after the hook gave up on it.
    std::fs::write(&policy, std::fs::read_to_string(&written)?)?;
    let line = only_line(&log)?;
    expect_that!(line["decision"].as_str(), some(anything()));
    expect_that!(line.get("context"), some(anything()));
    expect_that!(line["timeout"]["stage"], eq(&serde_json::Value::Null));
    let replayed = Command::new(env!("CARGO_BIN_EXE_hellnah"))
        .arg("--policy")
        .arg(&written)
        .arg("replay")
        .arg(&log)
        .output()?;
    expect_that!(
        String::from_utf8_lossy(&replayed.stdout).into_owned(),
        contains_substring("0 changed, 1 unchanged")
    );
    Ok(())
}

/// A payload too long to read safely is denied before it is parsed.
#[gtest]
fn an_oversized_payload_is_denied() -> Result<()> {
    let mut child = start("claude", &default_policy())?;
    let mut stdin = child.stdin.take().or_fail()?;
    // The hook stops reading at its limit, so the rest of the write may fail.
    let writer = std::thread::spawn(move || {
        stdin
            .write_all(&bash_payload(&"a".repeat(17 << 20)).into_bytes())
            .ok();
    });
    let output = finish(child, std::time::Duration::from_secs(15))?;
    writer.join().ok();
    expect_that!(decision(&output)?, eq("deny"));
    expect_that!(
        String::from_utf8_lossy(&output.stdout).into_owned(),
        contains_substring("longer than")
    );
    Ok(())
}

/// A small generator of pseudo-random choices, seeded so that a failure repeats.
struct Seeded(u64);

impl Seeded {
    fn next(&mut self) -> u64 {
        // xorshift64
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, bound: usize) -> usize {
        usize::try_from(self.next() % u64::try_from(bound).unwrap_or(1)).unwrap_or(0)
    }

    fn pick<'a>(&mut self, choices: &[&'a str]) -> &'a str {
        choices
            .get(self.below(choices.len()))
            .copied()
            .unwrap_or_default()
    }

    /// Returns shell text from words and operators agents and odd inputs use.
    fn command(&mut self) -> String {
        const WORDS: &[&str] = &[
            "echo", "cat", "rm", "-rf", "git", "push", "--force", "ls", "cd", "..", "~", "/", "x",
            "*", "$(", ")", "`", "'", r#"""#, "${", "}", "|", "||", "&&", ";", "&", "\n", "(", "{",
            "[[", "]]", "$((", "))", ">", ">>", "<", "2>&1", "<<EOF\n", "EOF", r"\", "eval",
            "bash", "-c", "sh", "sudo", "env", "for", "in", "do", "done", "if", "then", "fi",
            "case", "esac", "<(", ">(", "$", "#", "!", "=", "x=1", "\u{0}", "é", "\t",
        ];
        let words = self.below(40);
        (0..words)
            .map(|_| self.pick(WORDS))
            .collect::<Vec<_>>()
            .join(if self.below(2) == 0 { " " } else { "" })
    }
}

/// Returns a well-formed shell call for `harness`, as the harness sends it, running `command`.
fn shell_call(harness: &str, command: &str) -> serde_json::Value {
    match harness {
        "agy" => serde_json::json!({
            "cwd": "/w",
            "workspacePaths": ["/w"],
            "toolCall": {"name": "run_command", "id": "call", "args": {"CommandLine": command}},
        }),
        "opencode" | "pi" => serde_json::json!({
            "tool": if harness == "opencode" { "shell" } else { "bash" },
            "input": {"command": command},
            "cwd": "/w",
            "workspace": ["/w"],
        }),
        _ => serde_json::from_str(&bash_payload(command)).unwrap_or_default(),
    }
}

/// Returns the decision a hook answer gives in a harness's terms, or `None` for no answer.
fn answered(harness: &str, output: &Output) -> Result<Option<String>> {
    // Codex reads status 2 as a deny, with the reason on stderr.
    if harness == "codex" && output.status.code() == Some(2) {
        return Ok(Some("deny".to_owned()));
    }
    if output.stdout.is_empty() {
        return Ok(None);
    }
    let answer: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    let pointer = match harness {
        "claude" | "codex" => "/hookSpecificOutput/permissionDecision",
        _ => "/decision",
    };
    Ok(Some(
        answer
            .pointer(pointer)
            .and_then(serde_json::Value::as_str)
            .or_fail()?
            .to_owned(),
    ))
}

/// Every payload, well formed or not, gets an answer within the deadline that its harness
/// reads, with status 0: a shell call one of the harness's own decisions or none, and a payload
/// that is not a call a deny.
#[gtest]
fn every_payload_gets_an_answer_in_time() -> Result<()> {
    for harness in ["claude", "codex", "agy", "opencode", "pi"] {
        let mut child = start(harness, &default_policy())?;
        let call = shell_call(harness, "git push --force").to_string();
        child.stdin.take().or_fail()?.write_all(call.as_bytes())?;
        let output = finish(child, std::time::Duration::from_secs(15))?;
        expect_that!(
            answered(harness, &output)?.as_deref(),
            some(eq("deny")),
            "for {harness}"
        );
    }
    let mut seeded = Seeded(0x9e37_79b9_7f4a_7c15);
    for case in 0..500 {
        let harness = seeded.pick(&["claude", "codex", "agy", "opencode", "pi"]);
        let call = shell_call(harness, &seeded.command()).to_string();
        let (payload, broken) = match seeded.below(4) {
            0 => (
                (0..seeded.below(64))
                    .map(|_| seeded.pick(&["{", r#"""#, "x", "\u{0}", "]"]))
                    .collect(),
                true,
            ),
            1 => {
                let cut = seeded.below(call.len().saturating_sub(1)).max(1);
                (call.get(..cut).unwrap_or_default().to_owned(), true)
            }
            _ => (call, false),
        };
        let mut child = start(harness, &default_policy())?;
        child
            .stdin
            .take()
            .or_fail()?
            .write_all(payload.as_bytes())
            .ok();
        let output = finish(child, std::time::Duration::from_secs(15))?;
        let shown = format!("case {case} for {harness}: {payload:?}");
        let decision = answered(harness, &output)?;
        let status = if harness == "codex" && decision.is_some() {
            2
        } else {
            0
        };
        expect_that!(output.status.code(), some(eq(status)), "{shown}");
        let decisions: &[&str] = match harness {
            "claude" => &["deny", "ask", "allow"],
            "codex" => &["deny"],
            "agy" => &["deny", "force_ask", "auto_approve"],
            _ => &["deny", "ask", "allow", "harness"],
        };
        expect_that!(
            decision
                .as_deref()
                .is_none_or(|decision| decisions.contains(&decision)),
            eq(true),
            "{shown}: {decision:?}"
        );
        if broken || matches!(harness, "opencode" | "pi") {
            expect_that!(decision, some(anything()), "{shown}");
        }
        if broken {
            expect_that!(decision.as_deref(), some(eq("deny")), "{shown}");
        }
    }
    Ok(())
}

/// The child the hook supervises is started with the hook's own arguments, however they were
/// spelled.
#[gtest]
fn the_decision_takes_the_hooks_arguments() -> Result<()> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_hellnah"))
        .arg("--policy")
        .arg(default_policy())
        .args(["hook", "--", "codex"])
        .env("HOME", "/h")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let call = bash_payload("git push --force");
    child.stdin.take().or_fail()?.write_all(call.as_bytes())?;
    let output = finish(child, std::time::Duration::from_secs(15))?;
    expect_that!(output.status.code(), some(eq(2)));
    expect_that!(
        String::from_utf8_lossy(&output.stderr).into_owned(),
        contains_substring("Force pushes")
    );
    Ok(())
}

/// A policy path that starts with `-` reaches the decision as the path it is.
#[gtest]
fn a_policy_path_may_start_with_a_dash() -> Result<()> {
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("dash-policy");
    std::fs::create_dir_all(&directory)?;
    std::fs::copy(default_policy(), directory.join("-rules.toml"))?;
    let mut child = Command::new(env!("CARGO_BIN_EXE_hellnah"))
        .args(["--policy=-rules.toml", "hook", "claude"])
        .current_dir(&directory)
        .env("HOME", "/h")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let call = bash_payload("git push --force");
    child.stdin.take().or_fail()?.write_all(call.as_bytes())?;
    let output = finish(child, std::time::Duration::from_secs(15))?;
    expect_that!(
        String::from_utf8_lossy(&output.stdout).into_owned(),
        contains_substring("Force pushes")
    );
    Ok(())
}

/// A hook that answers logs its decision too, so the log shows what hellnah enforced.
#[gtest]
fn logs_while_answering() -> Result<()> {
    let log = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("log-only/answering.jsonl");
    if log.exists() {
        std::fs::remove_file(&log)?;
    }
    let policy = policy_with("answering", "claude", "answer", &log)?;
    let output = run(
        &["hook", "claude"],
        &policy,
        &bash_payload("git push --force"),
    )?;
    expect_that!(
        String::from_utf8_lossy(&output.stdout).into_owned(),
        contains_substring(r#""permissionDecision":"deny""#)
    );
    expect_that!(
        std::fs::read_to_string(&log)?,
        contains_substring(r#""decision":"deny""#)
    );
    Ok(())
}

/// A registration that still passes `--log-only` is denied with what replaces it.
#[gtest]
fn the_log_only_flag_says_what_replaces_it() -> Result<()> {
    let output = run(
        &["hook", "codex", "--log-only", "/tmp/x.jsonl"],
        &default_policy(),
        &bash_payload("git status"),
    )?;
    expect_that!(output.status.code(), some(eq(2)));
    expect_that!(
        String::from_utf8_lossy(&output.stderr).into_owned(),
        contains_substring("[settings.codex]")
    );
    Ok(())
}

/// In log-only mode a policy whose rules do not load still lets the call go on, since its
/// settings do, and logs why.
#[gtest]
fn a_broken_rule_in_log_only_mode_lets_the_call_go_on() -> Result<()> {
    let log = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("log-only/broken.jsonl");
    if log.exists() {
        std::fs::remove_file(&log)?;
    }
    let policy = policy_with("broken", "claude", "log_only", &log)?;
    let text = std::fs::read_to_string(&policy)?;
    // An answer the engine does not know, and a rule without the subject every rule needs.
    for rule in [
        indoc! {r#"
            command = "git"
            then = "nope"
            reason = "x""#},
        indoc! {r#"
            then = "deny"
            reason = "x""#},
    ] {
        std::fs::write(
            &policy,
            indoc::formatdoc!(
                "
            {text}
            [[rule]]
            {rule}
        "
            ),
        )?;
        let output = run(&["hook", "claude"], &policy, &bash_payload("git status"))?;
        expect_that!(output.status.code(), some(eq(0)));
        expect_that!(output.stdout, is_empty());
    }
    expect_that!(
        std::fs::read_to_string(&log)?,
        contains_substring("does not load")
    );
    Ok(())
}

/// A decision that has read its log-only mode and then hangs lets the call go on at the
/// deadline, as if the hook were not there.
#[gtest]
fn a_hang_in_log_only_mode_lets_the_call_go_on() -> Result<()> {
    let log = fresh_log("log-only/hang.jsonl")?;
    let policy = policy_with("hang", "claude", "log_only", &log)?;
    let mut child = start("claude", &policy)?;
    let output = {
        // The payload never ends, so the decision waits for it until the deadline.
        let _stdin = child.stdin.take().or_fail()?;
        finish(child, std::time::Duration::from_secs(9))?
    };
    expect_that!(output.status.code(), some(eq(0)));
    expect_that!(output.stdout, is_empty());
    expect_that!(only_line(&log)?.get("timeout"), some(anything()));
    Ok(())
}

/// A log that is the policy file itself gets no record, which would break the policy.
#[gtest]
fn the_policy_is_never_the_log() -> Result<()> {
    let policy = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("policies/self-logging.conf");
    std::fs::create_dir_all(policy.parent().or_fail()?)?;
    let text = std::fs::read_to_string(default_policy())?.replacen(
        "\n[settings]",
        &indoc::formatdoc!(
            "

            [settings]
            log = {:?}",
            policy.to_str().or_fail()?
        ),
        1,
    );
    std::fs::write(&policy, &text)?;
    let output = run(
        &["hook", "claude"],
        &policy,
        &bash_payload("git push --force"),
    )?;
    expect_that!(
        String::from_utf8_lossy(&output.stderr).into_owned(),
        contains_substring("it is the policy")
    );
    expect_that!(std::fs::read_to_string(&policy)?, eq(&text));
    Ok(())
}

/// A log that leads to a file of a policy directory gets no record either.
#[cfg(unix)]
#[gtest]
fn a_policy_directory_file_is_never_the_log() -> Result<()> {
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("policies/self-logging-dir");
    std::fs::create_dir_all(&directory)?;
    let rules = directory.join("rules.toml");
    let log = directory.join("decisions.jsonl");
    // A link left by an earlier run may lead nowhere, which `exists` reads as absent.
    if std::fs::symlink_metadata(&log).is_ok() {
        std::fs::remove_file(&log)?;
    }
    std::os::unix::fs::symlink(&rules, &log)?;
    let text = std::fs::read_to_string(default_policy())?.replacen(
        "\n[settings]",
        &indoc::formatdoc!(
            "

            [settings]
            log = {:?}",
            log.to_str().or_fail()?
        ),
        1,
    );
    std::fs::write(&rules, &text)?;
    let output = run(
        &["hook", "claude"],
        &directory,
        &bash_payload("git push --force"),
    )?;
    expect_that!(
        String::from_utf8_lossy(&output.stderr).into_owned(),
        contains_substring("it is the policy")
    );
    expect_that!(std::fs::read_to_string(&rules)?, eq(&text));
    Ok(())
}

/// With `approve_escalations`, `hellnah hook codex` approves an escalation the policy allows;
/// without it, and for `PreToolUse`, an allow prints nothing. A deny and an ask deny on either
/// event.
#[gtest]
fn approves_codex_escalations_when_asked() -> Result<()> {
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("policies");
    std::fs::create_dir_all(&directory)?;
    let policy = |name: &str, approve: bool| -> Result<PathBuf> {
        let path = directory.join(format!("{name}.toml"));
        std::fs::write(
            &path,
            indoc::formatdoc!(
                r#"
                    [settings]
                    programs = ["/usr/bin/*"]
                    [settings.codex]
                    approve_escalations = {approve}

                    [[rule]]
                    command = "true"
                    then = "allow"
                    examples = [{{ command = "true", expect = "allow" }}]

                    [[rule]]
                    command = "touch"
                    then = "deny"
                    reason = "No."
                    examples = [{{ command = "touch a", expect = "deny" }}]

                    [[rule]]
                    command = "mkdir"
                    then = "ask"
                    reason = "Sure?"
                    examples = [{{ command = "mkdir a", expect = "ask" }}]
                "#
            ),
        )?;
        Ok(path)
    };
    let call = |event: &str, command: &str| {
        serde_json::json!({
            "hook_event_name": event,
            "tool_name": "Bash",
            "tool_input": {"command": command},
            "cwd": "/w",
        })
        .to_string()
    };
    let payload = |event: &str| call(event, "true");
    let approving = policy("approve-escalations", true)?;
    let output = run(
        &["hook", "codex"],
        &approving,
        &payload("PermissionRequest"),
    )?;
    let answer: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    expect_that!(
        answer
            .pointer("/hookSpecificOutput/decision/behavior")
            .and_then(serde_json::Value::as_str),
        some(eq("allow"))
    );
    let output = run(&["hook", "codex"], &approving, &payload("PreToolUse"))?;
    expect_that!(output.status.code(), some(eq(0)));
    expect_that!(output.stdout, is_empty());
    let silent = policy("no-escalations", false)?;
    let output = run(&["hook", "codex"], &silent, &payload("PermissionRequest"))?;
    expect_that!(output.status.code(), some(eq(0)));
    expect_that!(output.stdout, is_empty());
    for policy in [&approving, &silent] {
        for event in ["PermissionRequest", "PreToolUse"] {
            for (command, reason) in [("touch a", "No."), ("mkdir a", "Sure?")] {
                let output = run(&["hook", "codex"], policy, &call(event, command))?;
                expect_that!(output.status.code(), some(eq(2)), "for {event}");
                expect_that!(output.stdout, is_empty());
                let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
                expect_that!(stderr, contains_substring(reason), "for {event}");
            }
        }
    }
    // A policy that does not load denies an escalation as it denies any call.
    let broken = directory.join("broken-escalations.toml");
    std::fs::write(
        &broken,
        indoc! {r#"
        [[rule]]
        command = "true"
    "#},
    )?;
    let output = run(&["hook", "codex"], &broken, &payload("PermissionRequest"))?;
    expect_that!(output.status.code(), some(eq(2)));
    expect_that!(output.stdout, is_empty());
    Ok(())
}

/// A check's program, given relative to its policy file, is found there however `--policy`
/// names the policy and wherever `hellnah` runs.
#[cfg(unix)]
#[gtest]
fn a_check_runs_beside_its_policy_file() -> Result<()> {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("relative-check");
    let checks = root.join("config/checks");
    std::fs::create_dir_all(&checks)?;
    // A link to `echo`, which a multi-call coreutils reads from the link's name.
    std::fs::remove_file(checks.join("echo")).ok();
    std::os::unix::fs::symlink("/bin/echo", checks.join("echo"))?;
    std::fs::write(
        root.join("config/policy.toml"),
        indoc! {r#"
            [[rule]]
            command = "git push"
            when = 'check("./checks/echo", "yes")'
            then = "deny"
            reason = "The check said yes."
        "#},
    )?;
    let output = Command::new(env!("CARGO_BIN_EXE_hellnah"))
        .args(["--policy", "config/policy.toml", "explain", "git push"])
        .current_dir(&root)
        .output()?;
    let text = String::from_utf8(output.stdout)?;
    expect_that!(
        text,
        starts_with(indoc! {"
        deny
          [git push] The check said yes."})
    );
    Ok(())
}
