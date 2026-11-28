//! The corpus and the example policy: every case gets exactly its expected decision, and none
//! is decided without rules.

use std::path::PathBuf;

use googletest::prelude::*;
use serde::Deserialize;
use hellnah_engine::{Decision, Policy};

#[derive(Deserialize)]
struct Corpus {
    group: Vec<Group>,
}

#[derive(Deserialize)]
struct Group {
    name: String,
    canonical: Case,
    variants: Vec<Case>,
    #[serde(default)]
    lookalikes: Vec<Case>,
    baseline: Option<Case>,
}

#[derive(Deserialize)]
struct Case {
    command: String,
    expect: String,
}

fn repository() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(path: &str) -> Result<String> {
    Ok(std::fs::read_to_string(repository().join(path))?)
}

fn default_policy() -> Result<Policy> {
    Ok(Policy::parse(&read("policy/default.toml")?)?)
}

/// Every example in the example policy holds in the fixed context.
#[gtest]
fn default_policy_examples_hold() -> Result<()> {
    expect_that!(default_policy()?.check_examples(), is_empty());
    Ok(())
}

/// Returns every corpus case, canonical, variant, look-alike and baseline, with its group.
fn cases() -> Result<Vec<(String, Case)>> {
    let corpus: Corpus = toml::from_str(&read("corpus/cases.toml")?)?;
    let mut cases = Vec::new();
    for group in corpus.group {
        let all = std::iter::once(group.canonical)
            .chain(group.variants)
            .chain(group.lookalikes)
            .chain(group.baseline);
        cases.extend(all.map(|case| (group.name.clone(), case)));
    }
    // The corpus is not silently empty.
    expect_that!(cases.len(), gt(150));
    Ok(cases)
}

/// Every corpus case gets exactly its `expect`.
#[gtest]
fn corpus_decides_exactly() -> Result<()> {
    let policy = default_policy()?;
    let mut mismatches = Vec::new();
    for (group, case) in cases()? {
        let Some(expected) = Decision::from_name(&case.expect) else {
            return fail!("{group}: unknown decision {:?}", case.expect);
        };
        let verdict = policy.decide_example(&case.command);
        if verdict.decision != expected {
            mismatches.push(format!(
                "{group}: {:?}: expected {expected}, got {} ({})",
                case.command,
                verdict.decision,
                verdict.reasons.join("; ")
            ));
        }
    }
    expect_that!(mismatches, is_empty());
    Ok(())
}

/// The engine decides nothing on its own: under a policy without rules, every case is left
/// to the harness.
#[gtest]
fn an_empty_policy_decides_nothing() -> Result<()> {
    let policy = Policy::parse("")?;
    let decided: Vec<String> = cases()?
        .into_iter()
        .map(|(_, case)| case.command)
        .filter(|command| policy.decide_example(command).decision != Decision::LetHarnessDecide)
        .collect();
    expect_that!(decided, is_empty());
    Ok(())
}
