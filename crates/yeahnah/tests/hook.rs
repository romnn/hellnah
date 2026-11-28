//! The binary as Claude Code runs it: a payload on stdin, the answer on stdout.

use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use googletest::prelude::*;

fn default_policy() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../policy/default.toml")
}

/// Runs `yeahnah` with a policy and stdin, in a session whose project is `/w`.
fn run(args: &[&str], policy: &PathBuf, stdin: &str) -> Result<Output> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_yeahnah"))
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
    child.stdin.take().or_fail()?.write_all(stdin.as_bytes())?;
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

    // The engine does not read PowerShell.
    let powershell = payload(
        "PowerShell",
        &serde_json::json!({"command": "Get-ChildItem"}),
    );
    expect_that!(decision(&run(&hook, &policy, &powershell)?)?, eq("ask"));

    let silent = run(&hook, &policy, &bash_payload("git status"))?;
    expect_that!(silent.status.code(), some(eq(0)));
    expect_that!(silent.stdout, is_empty());
    Ok(())
}

/// A variable in the hook's environment is one the Bash tool's shell exports, so assigning it
/// changes what later programs get.
#[gtest]
fn exports_the_hook_environment() -> Result<()> {
    let hook = ["hook", "claude"];
    let policy = default_policy();
    let mut child = Command::new(env!("CARGO_BIN_EXE_yeahnah"))
        .args(hook)
        .arg("--policy")
        .arg(&policy)
        .env("HOME", "/h")
        .env("CLAUDE_PROJECT_DIR", "/w")
        .env("exported_name", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .or_fail()?
        .write_all(bash_payload("exported_name=2; ls").as_bytes())?;
    expect_that!(decision(&child.wait_with_output()?)?, eq("ask"));
    let plain = run(&hook, &policy, &bash_payload("plain_name=2; ls"))?;
    expect_that!(plain.stdout, is_empty());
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
    expect_that!(reason, some(contains_substring("yeahnah test")));
    Ok(())
}

/// A payload that is not JSON, or lacks the field its tool needs, exits with status 2 and
/// nothing on stdout, which Claude Code reads as a block.
///
/// Panics take the same exit; aborts and timeouts are the harness's `onFailure` to handle.
#[gtest]
fn malformed_payloads_block() -> Result<()> {
    let hook = ["hook", "claude"];
    for input in [
        "{\"hookSpecificOutput\":".to_owned(),
        payload("Bash", &serde_json::json!({})),
    ] {
        let output = run(&hook, &default_policy(), &input)?;
        expect_that!(output.status.code(), some(eq(2)));
        expect_that!(output.stdout, is_empty());
        expect_that!(
            String::from_utf8_lossy(&output.stderr).into_owned(),
            contains_substring("blocked")
        );
    }
    Ok(())
}

/// `yeahnah test` passes on the example policy and fails on a broken example.
#[gtest]
fn tests_policies() -> Result<()> {
    let output = run(&["test"], &default_policy(), "")?;
    expect_that!(output.status.code(), some(eq(0)));

    let broken = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("broken-policy.toml");
    // The example is not a force push, so the rule does not decide it.
    let text = r#"
        [[rule]]
        decision = "always_deny"
        run = "git push"
        if_any = ["force"]
        match = ["git push origin main"]
    "#;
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
        "[locations]\nsecrets = [\"~/.ssh/**\"]\n",
    )?;
    let rule = "[[path]]\ndecision = \"ask_user\"\neffect = \"read\"\ninside = \"secrets\"\n";
    std::fs::write(directory.join("secrets.toml"), rule)?;
    // Neither a subdirectory nor another kind of file is read.
    std::fs::write(directory.join("drafts/broken.toml"), "not toml")?;
    std::fs::write(directory.join("notes.md"), "not toml")?;
    expect_that!(run(&["test"], &directory, "")?.status.code(), some(eq(0)));
    let secret = run(&hook, &directory, &bash_payload("cat ~/.ssh/id_ed25519"))?;
    expect_that!(decision(&secret)?, eq("ask"));

    let duplicate = directory.join("more-locations.toml");
    std::fs::write(&duplicate, "[locations]\nsecrets = [\"~/.aws/**\"]\n")?;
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
