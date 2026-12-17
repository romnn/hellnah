//! Checks: programs of the user's that a condition asks, with what they read and how their
//! failures deny.
#![cfg(unix)]

use googletest::prelude::*;
use std::time::{Duration, Instant};

use hellnah_engine::{
    Action, CHECK_BUDGET, Context, Decision, Dialect, Environment, Policy, PolicyError,
    RealFilesystem, Request, Verdict,
};
use indoc::{formatdoc, indoc};

const PUSH: &str = r#"command = "git push""#;
const CALL: &str = r#"call = "shell""#;

/// Returns a policy of `rules`, under which `/usr/bin/git` may be allowed.
fn policy(rules: &str) -> std::result::Result<Policy, PolicyError> {
    Policy::parse(&formatdoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/git"]

        {rules}
    "#})
}

/// Returns a rule on `subject` whose condition is `when` and which answers `then`.
fn rule(subject: &str, when: &str, then: &str) -> String {
    formatdoc! {r#"
        [[rule]]
        {subject}
        when = '{when}'
        then = "{then}"
        reason = "The check said so."
    "#}
}

/// Returns each input a check read for `command` under a rule on `subject`, in a policy with
/// `fixture`, one for each reading of the command.
fn input(subject: &str, command: &str, fixture: &str) -> Result<Vec<serde_json::Value>> {
    let file = std::env::temp_dir().join(format!(
        "hellnah-check-input-{}-{}.json",
        std::process::id(),
        command.len()
    ));
    let saved = file.display();
    let policy = Policy::parse(&formatdoc! {r#"
        {fixture}

        [[rule]]
        {subject}
        when = 'check("sh", "-c", "cat >> \"$0\"; echo >> \"$0\"; echo yes", "{saved}")'
        then = "deny"
    "#})
    .or_fail()?;
    verify_that!(
        policy.decide_example(command).decision,
        eq(Decision::AlwaysDeny)
    )?;
    let text = std::fs::read_to_string(&file).or_fail()?;
    std::fs::remove_file(&file).or_fail()?;
    text.lines()
        .map(|line| serde_json::from_str(line).or_fail())
        .collect()
}

fn reasons(verdict: &Verdict) -> String {
    verdict
        .reasons
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

/// A rule answers where its check says `yes`, and not where it says `no`.
#[gtest]
fn a_check_answers_the_condition() -> Result<()> {
    let yes = policy(&rule(PUSH, r#"check("sh", "-c", "echo yes")"#, "deny"))?;
    let verdict = yes.decide_example("git push origin main");
    expect_that!(verdict.decision, eq(Decision::AlwaysDeny));
    expect_that!(reasons(&verdict), eq("[git push] The check said so."));
    let no = policy(&rule(PUSH, r#"check("sh", "-c", "echo no")"#, "deny"))?;
    expect_that!(
        no.decide_example("git push origin main").decision,
        eq(Decision::LetHarnessDecide)
    );
    Ok(())
}

/// A check that answers `unknown` leaves the condition unknown: an allow does not allow, a deny
/// of the command the rule names asks, and a `call` rule, which names none, gives no answer
/// but keeps an allow of the command from applying.
#[gtest]
fn an_unknown_check_leaves_the_condition_unknown() -> Result<()> {
    let allow = formatdoc!(
        r#"
        [[rule]]
        {PUSH}
        then = "allow"

    "#
    );
    for (also, subject, then, yes, unknown) in [
        (
            "",
            PUSH,
            "allow",
            Decision::Allow,
            Decision::LetHarnessDecide,
        ),
        ("", PUSH, "deny", Decision::AlwaysDeny, Decision::AskUser),
        (
            &*allow,
            CALL,
            "deny",
            Decision::AlwaysDeny,
            Decision::LetHarnessDecide,
        ),
    ] {
        for (answer, decision) in [("yes", yes), ("unknown", unknown)] {
            let when = format!(r#"check("sh", "-c", "echo {answer}")"#);
            let rules = format!("{also}{}", rule(subject, &when, then));
            expect_that!(
                policy(&rules)?
                    .decide_example("git push origin main")
                    .decision,
                eq(decision),
                "{rules}"
            );
        }
    }
    Ok(())
}

/// An `unknown` answer matters only where it decides the condition: what the other checks
/// settle stands on either side of it.
#[gtest]
fn an_unknown_check_matters_only_where_it_decides() -> Result<()> {
    let answers = |answer: &str| format!(r#"check("sh", "-c", "echo {answer}")"#);
    let (unknown, yes, no) = (answers("unknown"), answers("yes"), answers("no"));
    for (when, then, decision) in [
        (format!("{unknown} || {yes}"), "allow", Decision::Allow),
        (format!("{unknown} || {yes}"), "deny", Decision::AlwaysDeny),
        (
            format!("{unknown} && {no}"),
            "deny",
            Decision::LetHarnessDecide,
        ),
    ] {
        let verdict = policy(&rule(PUSH, &when, then))?.decide_example("git push origin main");
        expect_that!(verdict.decision, eq(decision), "{when} {then}");
        expect_that!(
            reasons(&verdict),
            not(contains_substring("could not rule out")),
            "{when} {then}"
        );
    }
    Ok(())
}

/// A check runs only where its answer could change the result, whatever the other checks the
/// condition still needs answer, so a check that would fail never starts where the rest settles
/// the condition without it, whichever side of it the rest is on.
#[gtest]
fn a_check_runs_only_where_the_rest_cannot_settle() -> Result<()> {
    let missing = r#"check("/nonexistent/check")"#;
    let (yes, also_yes) = (
        r#"check("sh", "-c", "echo yes")"#,
        r#"check("echo", "yes")"#,
    );
    let no = r#"check("sh", "-c", "echo no")"#;
    let main = "git push origin main";
    // A branch hellnah cannot read may force, and may push anything.
    let branch = r#"git push origin "$branch""#;
    let (deny, none, unknown) = (
        Decision::AlwaysDeny,
        Decision::LetHarnessDecide,
        Decision::AskUser,
    );
    for (command, when, decision) in [
        (main, format!(r#"{missing} || arg("main")"#), deny),
        (
            main,
            format!(r#"{missing} || args == ["origin", "main"]"#),
            deny,
        ),
        (main, format!(r#"arg("main") || {missing}"#), deny),
        (main, format!(r#"flag("--force") && {missing}"#), none),
        (
            main,
            format!(r#"({missing} || arg("main")) && {yes}"#),
            deny,
        ),
        (
            main,
            format!(r#"args.exists(a, a == "main" || {missing}) && {yes}"#),
            deny,
        ),
        (
            main,
            format!(r#"({missing} && flag("--force")) || {no}"#),
            none,
        ),
        (main, format!("{yes} == {also_yes}"), deny),
        (main, format!(r#"{yes} == arg("main")"#), deny),
        (main, format!(r#"arg("main") == {yes}"#), deny),
        (main, format!(r#"{yes} != arg("dev")"#), deny),
        (main, format!(r#"arg("dev") != {yes}"#), deny),
        (main, format!("{no} && {missing}"), none),
        (
            branch,
            format!(r#"({missing} || git.force) && "main" in git.pushed"#),
            unknown,
        ),
    ] {
        let verdict = policy(&rule(PUSH, &when, "deny"))?.decide_example(command);
        expect_that!(verdict.decision, eq(decision), "{when}");
        expect_that!(
            reasons(&verdict),
            not(contains_substring("failed")),
            "{when}"
        );
    }
    Ok(())
}

/// A check reads the call, its context, the shell and the run the rule is about, as JSON on
/// stdin, once for each shell that may run the command.
#[gtest]
fn a_check_reads_the_run() -> Result<()> {
    let fixture = indoc! {r#"
        [fixture]
        paths = ["/w/sub/"]
        executables = ["/usr/bin/git"]
    "#};
    let command = "cd sub && git push -f origin main";
    let readings = input(PUSH, command, fixture)?;
    // The examples read a command for bash and zsh.
    let shells: Vec<&serde_json::Value> = readings.iter().map(|read| &read["shell"]).collect();
    expect_that!(
        shells,
        unordered_elements_are![
            eq(&&serde_json::json!("bash")),
            eq(&&serde_json::json!("zsh"))
        ]
    );
    for read in &readings {
        expect_that!(read["version"], eq(&serde_json::json!(1)));
        expect_that!(read["call"]["command"], eq(&serde_json::json!(command)));
        expect_that!(read["context"]["cwd"], eq(&serde_json::json!("/w")));
        expect_that!(
            read["run"],
            eq(&serde_json::json!({
                "program": "git",
                "path": "/usr/bin/git",
                "args": ["push", "-f", "origin", "main"],
                "dir": "/w/sub",
            }))
        );
        expect_that!(read.get("access"), none());
    }
    Ok(())
}

/// A word hellnah cannot read leaves the run's arguments `null`, since it may stand for any
/// number of words.
#[gtest]
fn an_unknown_word_leaves_the_arguments_unknown() -> Result<()> {
    for read in input(PUSH, "git push $remote main", "")? {
        expect_that!(read["run"]["args"], eq(&serde_json::Value::Null));
    }
    Ok(())
}

/// An access rule's check reads the path as written and the file it leads to.
#[gtest]
fn a_check_reads_the_access() -> Result<()> {
    let fixture = indoc! {r#"
        [fixture]
        links = { "/w/notes.md" = "/elsewhere/notes.md" }
    "#};
    for read in input(r#"access = "read""#, "cat notes.md", fixture)? {
        expect_that!(
            read["access"],
            eq(&serde_json::json!({
                "kind": "read",
                "name": "/w/notes.md",
                "path": "/elsewhere/notes.md",
            }))
        );
        expect_that!(read.get("run"), none());
    }
    Ok(())
}

/// A `call` rule's check reads the call alone.
#[gtest]
fn a_call_check_reads_the_call() -> Result<()> {
    for read in input(CALL, "while true; do sleep 1; done", "")? {
        expect_that!(
            read["call"]["command"],
            eq(&serde_json::json!("while true; do sleep 1; done"))
        );
        expect_that!((read.get("run"), read.get("access")), (none(), none()));
    }
    Ok(())
}

/// A check that gives no answer denies the call, naming itself, however the condition reads
/// its answer: neither `!` nor `||` nor the rule's `else` turns the failure into an answer.
#[gtest]
fn a_failed_check_denies() -> Result<()> {
    let crash = r#"check("sh", "-c", "exit 3")"#;
    for (when, then, otherwise) in [
        (crash.to_owned(), "deny", ""),
        (format!("!{crash}"), "deny", ""),
        (crash.to_owned(), "deny", r#"else = "allow""#),
        (
            r#"check("sh", "-c", "echo maybe") || arg("dev")"#.to_owned(),
            "ask",
            "",
        ),
        (r#"check("/nonexistent/check")"#.to_owned(), "allow", ""),
        // The predicate the comparison hides from the first pass decides that the failing check
        // is needed before the later one could settle the condition.
        (
            r#"(check("sh", "-c", "exit 3") == arg("main")) || check("sh", "-c", "echo yes")"#
                .to_owned(),
            "allow",
            "",
        ),
        // Of the checks it needs, a condition runs the first first.
        (
            r#"check("/nonexistent/check") && check("sh", "-c", "echo no")"#.to_owned(),
            "deny",
            "",
        ),
    ] {
        let rules = format!("{}{otherwise}\n", rule(PUSH, &when, then));
        let verdict = policy(&rules)?.decide_example("git push origin main");
        expect_that!(verdict.decision, eq(Decision::AlwaysDeny), "{rules}");
        expect_that!(
            reasons(&verdict),
            contains_substring("failed to evaluate: the check `"),
            "{rules}"
        );
    }
    Ok(())
}

/// A `call` rule reads the command as a whole, once, even where the walk cannot follow it,
/// as in a loop.
#[gtest]
fn a_call_rule_reads_the_whole_command() -> Result<()> {
    let polls = r#"check("sh", "-c", "grep -q \"while gh pr checks\" && echo yes || echo no")"#;
    let policy = policy(&rule(CALL, polls, "deny"))?;
    let verdict = policy.decide_example("while gh pr checks 12; do sleep 10; done");
    expect_that!(verdict.decision, eq(Decision::AlwaysDeny));
    expect_that!(reasons(&verdict), eq("[the command] The check said so."));
    expect_that!(
        policy.decide_example("gh pr checks 12").decision,
        eq(Decision::LetHarnessDecide)
    );
    Ok(())
}

/// A `call` rule only restricts, and reads the command only through `check()`.
#[gtest]
fn a_call_rule_takes_only_checks_and_restricts() {
    for (rules, problem) in [
        (
            rule(CALL, r#"check("true")"#, "allow"),
            "a call rule answers deny or ask",
        ),
        (rule(CALL, "read_only", "deny"), "only `check()` reads"),
        (
            rule(r#"call = "edit""#, r#"check("true")"#, "deny"),
            r#"`call` is "edit""#,
        ),
    ] {
        expect_that!(
            policy(&rules).err().map(|err| err.to_string()),
            some(contains_substring(problem)),
            "{rules}"
        );
    }
}

/// Returns the decision for `web:fetch` with `input` under `policy`.
fn fetch(policy: &Policy, input: serde_json::Value) -> Verdict {
    let request = Request {
        action: Action::Tool {
            tool: "web:fetch".to_owned(),
            files: Vec::new(),
            input: Some(input),
        },
        context: Context::reported("/".to_owned(), &Environment::default()),
    };
    hellnah_engine::decide_by(
        policy,
        &request,
        &RealFilesystem,
        Instant::now() + CHECK_BUDGET,
    )
}

/// A tool rule asks a check about what the call is asked, such as `web:fetch`'s URL, which its
/// examples give, and a page the harness names no URL for leaves the check unknown, which
/// never allows; an example without a `url` has it `null`, as such a call does.
#[gtest]
fn a_tool_rule_asks_a_check_about_the_input() -> Result<()> {
    let policy = policy(indoc! {r#"
        [checks.docs]
        run = ["sh", "-c", 'case "$(cat)" in *\"url\":\"https://docs.example/*) echo yes;; *\"url\":null*) echo unknown;; *) echo no;; esac']

        [[rule]]
        tool = "web:fetch"
        when = "check(docs)"
        then = "allow"
        else = "deny"
        reason = "Only the docs."
        examples = [
          { tool = "web:fetch", input = { url = "https://docs.example/guide" }, expect = "allow" },
          { tool = "web:fetch", input = { url = "https://other.example/" }, expect = "deny" },
          { tool = "web:fetch", input = { ref_id = "turn0search5" }, expect = "ask" },
        ]
    "#})
    .or_fail()?;
    expect_that!(policy.check_examples(), is_empty());

    let docs = serde_json::json!({"url": "https://docs.example/guide", "prompt": "x"});
    expect_that!(fetch(&policy, docs).decision, eq(Decision::Allow));
    let other = fetch(
        &policy,
        serde_json::json!({"url": "https://other.example/"}),
    );
    expect_that!(other.decision, eq(Decision::AlwaysDeny));
    expect_that!(reasons(&other), contains_substring("[the web:fetch tool]"));
    let unnamed = serde_json::json!({"ref_id": "turn0search5", "url": null});
    expect_that!(fetch(&policy, unnamed).decision, eq(Decision::AskUser));
    Ok(())
}

/// A tool rule's check reads the call with its input, and neither a run nor an access.
#[gtest]
fn a_tool_check_reads_the_call() -> Result<()> {
    let file = std::env::temp_dir().join(format!("hellnah-tool-input-{}.json", std::process::id()));
    let saved = file.display();
    let policy = policy(&formatdoc! {r#"
        [[rule]]
        tool = "web:*"
        when = 'check("sh", "-c", "cat > \"$0\"; echo yes", "{saved}")'
        then = "deny"
    "#})
    .or_fail()?;
    let input = serde_json::json!({"url": "https://docs.example/", "prompt": "x"});
    verify_that!(
        fetch(&policy, input.clone()).decision,
        eq(Decision::AlwaysDeny)
    )?;
    let read: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&file).or_fail()?).or_fail()?;
    std::fs::remove_file(&file).or_fail()?;
    expect_that!(read["version"], eq(&serde_json::json!(1)));
    expect_that!(read["call"]["tool"], eq(&serde_json::json!("web:fetch")));
    expect_that!(read["call"]["input"], eq(&input));
    expect_that!(read["shell"], eq(&serde_json::Value::Null));
    expect_that!(read.get("run"), none());
    expect_that!(read.get("access"), none());
    Ok(())
}

/// The load does not run a check rule's examples, which `hellnah test` runs instead.
#[gtest]
fn examples_of_a_check_rule_run_in_tests_only() -> Result<()> {
    let policy = policy(&format!(
        "{}examples = [{{ command = \"git push\", expect = \"deny\" }}]\n",
        rule(PUSH, r#"check("sh", "-c", "echo no")"#, "deny")
    ))?;
    expect_that!(policy.check_branches(), ok(anything()));
    let failures = policy.check_examples();
    expect_that!(failures.len(), eq(2));
    Ok(())
}

/// The checks of a call share its time: a check that starts late gets only what the ones
/// before it left, and one still running when that is up denies the call, naming the check.
#[gtest]
fn checks_share_the_calls_time() -> Result<()> {
    let policy = policy(&formatdoc!(
        "
            {}
            {}",
        indoc! {r#"
            [checks.first]
            run = ["sh", "-c", "sleep 1.8; echo no"]

            [checks.second]
            run = ["sh", "-c", "sleep 1.8; echo no"]
        "#},
        rule(PUSH, "check(first) || check(second)", "deny")
    ))?;
    let request = Request {
        action: Action::Shell {
            command: "git push origin main".to_owned(),
            shells: vec![Dialect::Bash],
        },
        context: Context::reported("/".to_owned(), &Environment::default()),
    };
    let started = Instant::now();
    let deadline = started + CHECK_BUDGET;
    let verdict = hellnah_engine::decide_by(&policy, &request, &RealFilesystem, deadline);
    expect_that!(verdict.decision, eq(Decision::AlwaysDeny));
    expect_that!(
        reasons(&verdict),
        contains_substring("the check `second` did not answer in time")
    );
    expect_that!(
        started.elapsed(),
        lt(CHECK_BUDGET + Duration::from_millis(500))
    );
    Ok(())
}

/// A check named in `[checks]` answers a rule in another file, and runs beside the file that
/// declares it rather than the rule's.
#[gtest]
fn a_named_check_runs_beside_its_declaration() -> Result<()> {
    let checks = indoc! {r#"
        [checks.at_root]
        run = ["sh", "-c", "[ \"$(pwd)\" = / ] && echo yes || echo no"]
    "#};
    let rules = rule(PUSH, "check(at_root)", "deny");
    let policy = Policy::parse_files([
        ("/checks.toml", checks),
        ("/nonexistent/rules.toml", &rules),
    ])
    .or_fail()?;
    let verdict = policy.decide_example("git push origin main");
    expect_that!(verdict.decision, eq(Decision::AlwaysDeny));
    expect_that!(reasons(&verdict), eq("[git push] The check said so."));
    Ok(())
}

/// A policy file named by a relative path runs its checks beside it, and a relative program
/// path starts there, once, whatever the directory the program starts in.
#[gtest]
fn a_relative_policy_file_runs_its_checks_beside_it() -> Result<()> {
    let tests = std::env::current_dir().or_fail()?.join("tests");
    // From the tests directory up to the root, and down to the shell.
    let shell = format!("{}bin/sh", "../".repeat(tests.components().count() - 1));
    let expected = tests.canonicalize().or_fail()?;
    let when = format!(
        r#"check("{shell}", "-c", "[ \"$(pwd -P)\" = \"$0\" ] && echo yes || echo no", "{}")"#,
        expected.display()
    );
    let rules = rule(PUSH, &when, "deny");
    let policy = Policy::parse_files([("tests/rules.toml", rules.as_str())]).or_fail()?;
    let verdict = policy.decide_example("git push origin main");
    expect_that!(verdict.decision, eq(Decision::AlwaysDeny));
    expect_that!(reasons(&verdict), eq("[git push] The check said so."));
    Ok(())
}

/// A check name no entry declares, a name with more arguments, and an entry without a program,
/// with a timeout that could never take effect or with an unknown key fail the load.
#[gtest]
fn a_wrong_named_check_fails_to_load() {
    let program = r#"run = ["true"]"#;
    for (entry, when, problem) in [
        (
            program,
            "check(missing)",
            "no entry in `[checks]` is named `missing`",
        ),
        (
            program,
            r#"check(c, "x")"#,
            "takes the name of a `[checks]` entry alone",
        ),
        ("run = []", "check(c)", "`run` names no program"),
        (
            indoc! {r#"
            run = ["true"]
            timeout = "0ms""#},
            "check(c)",
            "is zero",
        ),
        (
            indoc! {r#"
                run = ["true"]
                timeout = "4s""#},
            "check(c)",
            "longer than the 3s all of a call's checks share",
        ),
        (
            indoc! {r#"
            run = ["true"]
            retries = 2"#},
            "check(c)",
            "unknown field",
        ),
        (
            program,
            &["check(c)"; 9].join(" || "),
            "a condition runs at most 8 checks",
        ),
    ] {
        let rules = formatdoc!(
            "
            [checks.c]
            {entry}

            {}",
            rule(PUSH, when, "deny")
        );
        expect_that!(
            policy(&rules).err().map(|err| err.to_string()),
            some(contains_substring(problem)),
            "{rules}"
        );
    }
}

/// A named check still running at its own timeout denies the call, naming the check, well
/// before the call's time for checks is up.
#[gtest]
fn a_named_check_out_of_time_denies() -> Result<()> {
    let policy = policy(&formatdoc!(
        r#"
            [checks.slow]
            run = ["sleep", "5"]
            timeout = "200ms"

            {}"#,
        rule(PUSH, "check(slow)", "deny")
    ))?;
    let started = Instant::now();
    let verdict = policy.decide_example("git push origin main");
    expect_that!(verdict.decision, eq(Decision::AlwaysDeny));
    expect_that!(
        reasons(&verdict),
        contains_substring("the check `slow` did not answer in time")
    );
    expect_that!(started.elapsed(), lt(Duration::from_secs(2)));
    Ok(())
}
