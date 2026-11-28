//! The example policy and its corpus: every example holds, every case gets exactly its
//! expected decision, and none is decided without rules.

mod common;

use googletest::prelude::*;
use hellnah_engine::{CorpusFile, Decision, Policy};
use indoc::{formatdoc, indoc};

/// Every example in the example policy holds in the fixed context.
#[gtest]
fn default_policy_examples_hold() -> Result<()> {
    expect_that!(
        common::default_policy().or_fail()?.check_examples(),
        is_empty()
    );
    Ok(())
}

/// Every corpus case gets exactly its `expect`, and the corpus is not silently empty.
#[gtest]
fn corpus_decides_exactly() -> Result<()> {
    let policy = common::default_policy().or_fail()?;
    let mut cases = 0;
    let mut mismatches = Vec::new();
    for file in common::corpus().or_fail()? {
        for case in file.cases() {
            cases += 1;
            let verdict = case.decide(&policy, &case.action);
            if verdict.decision != case.expect {
                mismatches.push(format!(
                    "{}:{}: expected {}, got {} ({})",
                    file.name(),
                    case.line,
                    case.expect,
                    verdict.decision,
                    verdict.reasons.join(" ")
                ));
            }
        }
    }
    expect_that!(cases, gt(150));
    expect_that!(mismatches, is_empty());
    Ok(())
}

/// The engine decides nothing on its own: under a policy without rules, every case is left
/// to the harness, in the same world.
#[gtest]
fn an_empty_policy_decides_nothing() -> Result<()> {
    let empty = Policy::parse("")?;
    let mut decided = Vec::new();
    for file in common::corpus().or_fail()? {
        for case in file.cases() {
            if case.decide(&empty, &case.action).decision != Decision::LetHarnessDecide {
                decided.push(format!("{}:{}", file.name(), case.line));
            }
        }
    }
    expect_that!(decided, is_empty());
    Ok(())
}

/// Decides every case of a corpus file under the example policy.
fn decide_all(text: &str) -> Result<Vec<Decision>> {
    let policy = common::default_policy().or_fail()?;
    let file = CorpusFile::parse("test.toml", text)?;
    Ok(file
        .cases()
        .iter()
        .map(|case| case.decide(&policy, &case.action).decision)
        .collect())
}

/// Nothing is known that the context does not give: without a home, `~` is unknown, and
/// without a fixture, the filesystem holds only the directories the context names.
#[gtest]
fn nothing_is_known_unless_given() -> Result<()> {
    let cases = indoc! {r#"
        cases = [
          { command = "cat ~/.ssh/id_ed25519", expect = "allow" },
          { command = "cat /w/.e*", expect = "allow" },
        ]
    "#};
    let bare = formatdoc! {r#"
        [[scenario]]
        cwd = "/w"
        {cases}"#};
    expect_that!(
        decide_all(&bare)?,
        eq(&vec![
            Decision::LetHarnessDecide,
            Decision::LetHarnessDecide
        ])
    );
    let given = formatdoc! {r#"
        [[scenario]]
        cwd = "/w"
        home = "/h"
        fixture.paths = ["/w/.env"]
        {cases}"#};
    expect_that!(
        decide_all(&given)?,
        eq(&vec![Decision::AskUser, Decision::AskUser])
    );
    Ok(())
}

/// A field a case gives replaces the file's whole, so a case can also take a variable out of
/// the environment.
#[gtest]
fn a_case_field_replaces_the_files() -> Result<()> {
    let text = indoc! {r#"
        [[scenario]]
        cwd = "/w"
        path = "/usr/bin:/bin"
        exported = ["pager"]
        fixture.executables = ["/usr/bin/gh"]
        cases = [
          { command = "pager=cat; gh api repos/o/r/pulls", expect = "allow" },
          { command = "pager=cat; gh api repos/o/r/pulls", expect = "allow", exported = [] },
        ]
    "#};
    expect_that!(
        decide_all(text)?,
        eq(&vec![Decision::LetHarnessDecide, Decision::Allow])
    );
    Ok(())
}

/// Each scenario of a file runs its cases in its own world.
#[gtest]
fn each_scenario_has_its_own_world() -> Result<()> {
    let text = indoc! {r#"
        [[scenario]]
        cwd = "/w"
        workspace = "/w"
        home = "/h"
        fixture.paths = ["/etc/hosts"]
        cases = [{ command = "rm -rf ../etc", expect = "ask_user" }]

        [[scenario]]
        cwd = "/w/src"
        workspace = "/w"
        home = "/h"
        fixture.paths = ["/etc/hosts"]
        cases = [{ command = "rm -rf ../etc", expect = "let_harness_decide" }]
    "#};
    expect_that!(
        decide_all(text)?,
        eq(&vec![Decision::AskUser, Decision::LetHarnessDecide])
    );
    Ok(())
}

/// A malformed file fails to load, naming the file and the case's or scenario's line.
#[gtest]
fn malformed_files_name_the_problem() {
    let error = |text: &str| match CorpusFile::parse("test.toml", text) {
        Ok(_) => "loaded".to_owned(),
        Err(err) => err.to_string(),
    };
    let one = r#"cases = [{ command = "ls", expect = "allow" }]"#;
    expect_that!(error(""), contains_substring("holds no [[scenario]]"));
    expect_that!(
        error(indoc! {r#"
            [[scenario]]
            cwd = "/w"
        "#}),
        all!(
            contains_substring("line 1"),
            contains_substring("holds no cases")
        )
    );
    expect_that!(
        error(indoc! {r#"
            [[scenario]]
            cwd = "/w"
            cases = [
              { command = "ls", expect = "allow" },
              { command = "ls", read = "/w/a", expect = "allow" },
            ]
        "#}),
        all!(
            contains_substring("test.toml"),
            contains_substring("line 5"),
            contains_substring("exactly one")
        )
    );
    expect_that!(
        error(indoc! {r#"
            [[scenario]]
            cwd = "/w"
            cases = [{ command = "ls", expect = "deny" }]
        "#}),
        contains_substring("unknown decision \"deny\"")
    );
    expect_that!(
        error(indoc! {r#"
            [[scenario]]
            cwd = "/w"
            cases = [{ command = "ls", expect = "allow", cdw = "/x" }]
        "#}),
        contains_substring("unknown field `cdw`")
    );
    expect_that!(
        error(&formatdoc! {r#"
            [[scenario]]
            cwd = "/w"
            env = {{ A = "1" }}
            {one}"#}),
        all!(
            contains_substring("line 1"),
            contains_substring("unknown field `env`")
        )
    );
    expect_that!(
        error(&formatdoc! {r#"
            context.cwd = "/w"
            {one}"#}),
        contains_substring("unknown field")
    );
    expect_that!(
        error(&formatdoc! {"
            [[scenario]]
            {one}"}),
        contains_substring("needs a cwd")
    );
    expect_that!(
        error(&formatdoc! {r#"
            [[scenario]]
            cwd = "w"
            {one}"#}),
        contains_substring("must be absolute")
    );
}
