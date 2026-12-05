//! The binary as Claude Code runs it: a payload on stdin, the answer on stdout.

use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use googletest::prelude::*;
use indoc::indoc;

fn default_policy() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../policy/default.toml")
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
        "[[rule]]\ndecision = \"ask_user\"\nrun = \"git push\"\nreason = \"From home.\"\n",
    )?;
    let named = run_with_policy_variable(&temporary, policy.as_os_str(), &[])?;
    expect_that!(named.status.code(), some(eq(0)));
    expect_that!(reason(&named)?, contains_substring("Force pushes"));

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
        "[[rule]]\ndecision = \"ask_user\"\nrun = \"git push\"\nreason = \"From the variable.\"\n",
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
    let hook = ["hook", "claude", "--log-only", log.to_str().or_fail()?];
    let hooks = 8;
    let outputs = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..hooks)
            .map(|index| {
                let command = format!("echo {index} {}", "x".repeat(64 * 1024));
                let hook = &hook;
                scope.spawn(move || run(hook, &default_policy(), &bash_payload(&command)))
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
        .filter_map(|record| record["action"]["command"].as_str()?.split(' ').nth(1))
        .collect();
    indexes.sort_unstable();
    expect_that!(indexes, eq(&["0", "1", "2", "3", "4", "5", "6", "7"]));
    // A hook that holds the lock and is stopped keeps no other hook from its record. Windows
    // locks keep every other handle from the file, so there the record is lost instead.
    #[cfg(unix)]
    {
        let held = std::fs::OpenOptions::new().append(true).open(&log)?;
        held.lock()?;
        let output = run(&hook, &default_policy(), &bash_payload("echo held"))?;
        expect_that!(output.status.code(), some(eq(0)));
        expect_that!(
            std::fs::read_to_string(&log)?.lines().last(),
            some(contains_substring("echo held"))
        );
    }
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
    let hook = ["hook", "claude", "--log-only", log.to_str().or_fail()?];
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
        call("WebFetch", serde_json::json!({})),
    ] {
        let output = run(&hook, &default_policy(), &input)?;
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
        push["action"]["command"].as_str(),
        some(eq("git push --force"))
    );
    expect_that!(push["decision"].as_str(), some(eq("always_deny")));
    expect_that!(write["action"]["path"].as_str(), some(eq("/w/a")));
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
        let output = run(&hook, &default_policy(), &push)?;
        expect_that!(output.status.code(), some(eq(0)));
        expect_that!(
            String::from_utf8_lossy(&output.stderr).into_owned(),
            contains_substring("others can read it")
        );
        expect_that!(std::fs::read_to_string(&log)?, eq(&text));
    }
    // Answering never reads the ids, so a repeated one of another type changes nothing.
    let numbered = r#"{"tool_use_id": 7, "tool_use_id": {"x": 1}, "cwd": "/w",
        "tool_name": "Bash", "tool_input": {"command": "git push --force"}}"#;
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
        indoc! {r#"
            [locations]
            secrets = ["~/.ssh/**"]
        "#},
    )?;
    let rule = indoc! {r#"
        [[path]]
        decision = "ask_user"
        effect = "read"
        inside = "secrets"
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
        [locations]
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
            [locations]
            secrets = ["~/.ssh/**"]

            [[path]]
            decision = "ask_user"
            effect = "read"
            inside = "secrets"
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
        cases = [
          { read = "/h/.ssh/Config", expect = "ask_user" },
          { read = "/w/README.md", expect = "ask_user" },
        ]
    "#};
    std::fs::write(corpus.join("reads.toml"), cases)?;
    let output = run(&["test"], &directory, "")?;
    expect_that!(output.status.code(), some(eq(1)));
    let report = String::from_utf8_lossy(&output.stdout).into_owned();
    expect_that!(
        report,
        contains_substring(
            "reads.toml:6: read \"/w/README.md\": expected ask_user, got let_harness_decide"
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
    let deny = run(&hook, &policy, &bash_payload("timeout 5 git push --force"))?;
    expect_that!(decision(&deny)?, eq("deny"));
    let ask = run(&hook, &policy, &bash_payload("git reset --hard"))?;
    expect_that!(decision(&ask)?, eq("deny"));
    expect_that!(reason(&ask)?, contains_substring("a human must run this"));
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
    expect_that!(decision(&patched)?, eq("deny"));
    // A malformed payload exits with status 2, which Codex reads as a deny.
    let malformed = run(
        &hook,
        &policy,
        &payload("apply_patch", &serde_json::json!({})),
    )?;
    expect_that!(malformed.status.code(), some(eq(2)));
    expect_that!(malformed.stdout, is_empty());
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

/// The shims always get one answer: the decision by its policy name, `let_harness_decide`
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
    expect_that!(answer(&deny)?, eq("always_deny"));
    let status = call("bash", serde_json::json!({"command": "git status"}));
    let silent = run(&["hook", "pi"], &default_policy(), &status)?;
    expect_that!(answer(&silent)?, eq("let_harness_decide"));
    let malformed = run(&["hook", "pi"], &default_policy(), "not json")?;
    expect_that!(malformed.status.code(), some(eq(2)));
    expect_that!(malformed.stdout, is_empty());

    let log = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("log-only/shims.jsonl");
    let hook = ["hook", "opencode", "--log-only", log.to_str().or_fail()?];
    for input in [push.as_str(), "not json"] {
        let output = run(&hook, &default_policy(), input)?;
        expect_that!(output.status.code(), some(eq(0)));
        expect_that!(answer(&output)?, eq("defer"));
    }
    Ok(())
}

/// A hook whose payload never ends blocks the call before the harness's timeout, instead of
/// leaving the call to a harness that may let it through.
#[gtest]
fn a_hook_that_cannot_finish_blocks_in_time() -> Result<()> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_hellnah"))
        .args(["hook", "claude", "--policy"])
        .arg(default_policy())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    // The payload never ends while this end of the pipe stays open.
    let _stdin = child.stdin.take().or_fail()?;
    let started = std::time::Instant::now();
    let output = child.wait_with_output()?;
    expect_that!(started.elapsed().as_secs(), lt(9));
    expect_that!(output.status.code(), some(eq(2)));
    expect_that!(
        String::from_utf8_lossy(&output.stderr).into_owned(),
        contains_substring("did not decide within")
    );
    Ok(())
}

/// A payload too long to read safely blocks the call before it is parsed.
#[gtest]
fn an_oversized_payload_blocks() -> Result<()> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_hellnah"))
        .args(["hook", "claude", "--policy"])
        .arg(default_policy())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdin = child.stdin.take().or_fail()?;
    // The hook stops reading at its limit, so the rest of the write may fail.
    let writer = std::thread::spawn(move || {
        stdin
            .write_all(&bash_payload(&"a".repeat(17 << 20)).into_bytes())
            .ok();
    });
    let output = child.wait_with_output()?;
    writer.join().ok();
    expect_that!(output.status.code(), some(eq(2)));
    expect_that!(output.stdout, is_empty());
    expect_that!(
        String::from_utf8_lossy(&output.stderr).into_owned(),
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
            "*", "$(", ")", "`", "'", "\"", "${", "}", "|", "||", "&&", ";", "&", "\n", "(", "{",
            "[[", "]]", "$((", "))", ">", ">>", "<", "2>&1", "<<EOF\n", "EOF", "\\", "eval",
            "bash", "-c", "sh", "sudo", "env", "for", "in", "do", "done", "if", "then", "fi",
            "case", "esac", "<(", ">(", "$", "#", "!", "=", "x=1", "\u{0}", "é", "\t",
        ];
        let words = self.below(40);
        (0..words)
            .map(|_| self.pick(WORDS))
            .collect::<Vec<_>>()
            .join(if self.below(2) == 0 { " " } else { "" })
    }

    /// Returns a JSON value of any shape, down to `depth` levels.
    fn value(&mut self, depth: usize) -> serde_json::Value {
        match self.below(if depth == 0 { 4 } else { 6 }) {
            0 => serde_json::Value::Null,
            1 => serde_json::json!(self.next() % 1000),
            2 => serde_json::json!(self.command()),
            3 => serde_json::json!(self.below(2) == 0),
            4 => (0..self.below(4)).map(|_| self.value(depth - 1)).collect(),
            _ => {
                const KEYS: &[&str] = &["command", "file_path", "path", "cwd", "workdir", "x"];
                (0..self.below(4))
                    .map(|_| (self.pick(KEYS).to_owned(), self.value(depth - 1)))
                    .collect::<serde_json::Map<_, _>>()
                    .into()
            }
        }
    }

    /// Returns a payload for `harness`: often well formed with an odd command, sometimes odd
    /// throughout, sometimes not JSON at all.
    fn payload(&mut self, harness: &str) -> Vec<u8> {
        const TOOLS: &[&str] = &[
            "Bash",
            "Read",
            "Write",
            "Edit",
            "Grep",
            "WebFetch",
            "mcp__x__y",
            "shell",
            "bash",
            "read",
            "write",
            "edit",
            "apply_patch",
            "run_command",
        ];
        let input = match self.below(3) {
            0 => serde_json::json!({ "command": self.command() }),
            1 => serde_json::json!({ "file_path": self.command(), "path": self.command() }),
            _ => self.value(3),
        };
        let tool = self.pick(TOOLS);
        let cwd = if self.below(4) == 0 {
            self.command()
        } else {
            "/w".to_owned()
        };
        let json = if matches!(harness, "opencode" | "pi") {
            serde_json::json!({ "tool": tool, "input": input, "cwd": cwd, "workspace": ["/w"] })
        } else {
            serde_json::json!({
                "session_id": "fuzz",
                "transcript_path": "/dev/null",
                "cwd": cwd,
                "hook_event_name": "PreToolUse",
                "permission_mode": "default",
                "tool_name": tool,
                "tool_input": input,
            })
        };
        match self.below(8) {
            0 => (0..self.below(64))
                .map(|_| (self.next() & 0xff) as u8)
                .collect(),
            1 => {
                let text = json.to_string();
                let cut = self.below(text.len().max(1));
                text.as_bytes().get(..cut).unwrap_or_default().to_vec()
            }
            2 => self.value(4).to_string().into_bytes(),
            _ => json.to_string().into_bytes(),
        }
    }
}

/// Every payload, well formed or not, gets an answer the harness reads within the deadline:
/// nothing or a JSON answer with status 0, or a block with status 2 and a reason on stderr.
#[gtest]
fn every_payload_gets_an_answer_in_time() -> Result<()> {
    let mut seeded = Seeded(0x9e37_79b9_7f4a_7c15);
    for case in 0..500 {
        let harness = seeded.pick(&["claude", "codex", "agy", "opencode", "pi"]);
        let payload = seeded.payload(harness);
        let mut child = Command::new(env!("CARGO_BIN_EXE_hellnah"))
            .args(["hook", harness, "--policy"])
            .arg(default_policy())
            .env("HOME", "/h")
            .env("CLAUDE_PROJECT_DIR", "/w")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        child.stdin.take().or_fail()?.write_all(&payload).ok();
        let started = std::time::Instant::now();
        let output = child.wait_with_output()?;
        let shown = String::from_utf8_lossy(&payload).into_owned();
        expect_that!(
            started.elapsed().as_secs(),
            lt(7),
            "case {case} for {harness}: {shown:?}"
        );
        match output.status.code() {
            Some(0) if output.stdout.is_empty() => {}
            Some(0) => expect_that!(
                serde_json::from_slice::<serde_json::Value>(&output.stdout).is_ok(),
                eq(true),
                "case {case} for {harness}: {shown:?}"
            ),
            Some(2) => {
                expect_that!(output.stdout, is_empty(), "case {case} for {harness}");
                expect_that!(output.stderr, not(is_empty()), "case {case} for {harness}");
            }
            code => expect_that!(code, some(eq(0)), "case {case} for {harness}: {shown:?}"),
        }
    }
    Ok(())
}
