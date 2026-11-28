//! The example policy and its corpus: every example holds, every case gets exactly its
//! expected decision, and none is decided without rules.

mod common;

use googletest::prelude::*;
use hellnah_engine::{CorpusFile, Decision, Policy};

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
    let cases = "cases = [\n\
                 \x20 { command = 'cat ~/.ssh/id_ed25519', expect = 'allow' },\n\
                 \x20 { command = 'cat /w/.e*', expect = 'allow' },\n\
                 ]\n";
    expect_that!(
        decide_all(&format!("[[scenario]]\ncwd = '/w'\n{cases}"))?,
        eq(&vec![
            Decision::LetHarnessDecide,
            Decision::LetHarnessDecide
        ])
    );
    let context = "[[scenario]]\ncwd = '/w'\nhome = '/h'\nfixture.paths = ['/w/.env']\n";
    expect_that!(
        decide_all(&format!("{context}{cases}"))?,
        eq(&vec![Decision::AskUser, Decision::AskUser])
    );
    Ok(())
}

/// A field a case gives replaces the file's whole, so a case can also take a variable out of
/// the environment.
#[gtest]
fn a_case_field_replaces_the_files() -> Result<()> {
    let text = "[[scenario]]\n\
                cwd = '/w'\n\
                path = '/usr/bin:/bin'\n\
                exported = ['pager']\n\
                fixture.executables = ['/usr/bin/gh']\n\
                cases = [\n\
                \x20 { command = 'pager=cat; gh api repos/o/r/pulls', expect = 'allow' },\n\
                \x20 { command = 'pager=cat; gh api repos/o/r/pulls', expect = 'allow', exported = [] },\n\
                ]\n";
    expect_that!(
        decide_all(text)?,
        eq(&vec![Decision::LetHarnessDecide, Decision::Allow])
    );
    Ok(())
}

/// Each scenario of a file runs its cases in its own world.
#[gtest]
fn each_scenario_has_its_own_world() -> Result<()> {
    let text = "[[scenario]]\n\
                cwd = '/w'\n\
                workspace = '/w'\n\
                home = '/h'\n\
                fixture.paths = ['/etc/hosts']\n\
                cases = [{ command = 'rm -rf ../etc', expect = 'ask_user' }]\n\
                [[scenario]]\n\
                cwd = '/w/src'\n\
                workspace = '/w'\n\
                home = '/h'\n\
                fixture.paths = ['/etc/hosts']\n\
                cases = [{ command = 'rm -rf ../etc', expect = 'let_harness_decide' }]\n";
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
    let one = "cases = [{ command = 'ls', expect = 'allow' }]";
    expect_that!(error(""), contains_substring("holds no [[scenario]]"));
    expect_that!(
        error("[[scenario]]\ncwd = '/w'"),
        all!(
            contains_substring("line 1"),
            contains_substring("holds no cases")
        )
    );
    expect_that!(
        error(
            "[[scenario]]\ncwd = '/w'\ncases = [\n  { command = 'ls', expect = 'allow' },\n  \
             { command = 'ls', read = '/w/a', expect = 'allow' },\n]"
        ),
        all!(
            contains_substring("test.toml"),
            contains_substring("line 5"),
            contains_substring("exactly one")
        )
    );
    expect_that!(
        error(&format!(
            "[[scenario]]\ncwd = '/w'\n{}",
            one.replace("allow", "deny")
        )),
        contains_substring("unknown decision \"deny\"")
    );
    expect_that!(
        error(
            "[[scenario]]\ncwd = '/w'\ncases = [{ command = 'ls', expect = 'allow', cdw = '/x' }]"
        ),
        contains_substring("unknown field `cdw`")
    );
    expect_that!(
        error(&format!(
            "[[scenario]]\ncwd = '/w'\nenv = {{ A = '1' }}\n{one}"
        )),
        all!(
            contains_substring("line 1"),
            contains_substring("unknown field `env`")
        )
    );
    expect_that!(
        error(&format!("context.cwd = '/w'\n{one}")),
        contains_substring("unknown field")
    );
    expect_that!(
        error(&format!("[[scenario]]\n{one}")),
        contains_substring("needs a cwd")
    );
    expect_that!(
        error(&format!("[[scenario]]\ncwd = 'w'\n{one}")),
        contains_substring("must be absolute")
    );
}
