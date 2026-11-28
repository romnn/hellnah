//! Evaluates batches of inputs: brush's reading, the oracle's verdicts, and the comparison.

use std::collections::BTreeSet;

use color_eyre::eyre;
use hellnah_parser_fuzz::compare::{self, Finding, Oracle, Reading};
use hellnah_parser_fuzz::printer::{self, Fragments};
use hellnah_parser_fuzz::regressions::{Case, Fragment};

use crate::oracle;

/// One input with every verdict on it.
pub struct Evaluation {
    pub input: String,
    pub oracle: Oracle,
    pub reading: Reading,
    pub findings: Vec<Finding>,
    /// The substitution bodies in brush's reading, which become inputs of their own.
    pub bodies: BTreeSet<String>,
}

impl Evaluation {
    /// The input as a reproducible case, with the fragments its printing needs.
    pub fn case(&self, fragments: &Fragments) -> Case {
        let needed = self
            .reading
            .printed()
            .map(|printed| printed.fragments.clone())
            .unwrap_or_default();
        Case {
            input: self.input.clone(),
            findings: self.findings.clone(),
            oracle: self.oracle.clone(),
            fragments: needed
                .into_iter()
                .map(|text| Fragment {
                    reprint: fragments.get(&text).cloned().flatten(),
                    text,
                })
                .collect(),
        }
    }
}

/// The oracle containers and the fragments bash-oracle has reprinted so far.
pub struct Session {
    pub image: String,
    pub jobs: usize,
    pub fragments: Fragments,
    /// How many inputs, fragment requests included, the oracle has judged.
    pub oracle_inputs: usize,
}

impl Session {
    /// Evaluates every input; inputs the oracle protocol cannot carry are skipped.
    pub fn evaluate(&mut self, inputs: Vec<String>) -> eyre::Result<Vec<Evaluation>> {
        let inputs: Vec<String> = inputs
            .into_iter()
            .filter(|input| oracle::can_carry(input))
            .collect();
        let oracles = self.oracle(&inputs)?;
        let mut readings = self.read(&inputs);
        // A second round asks bash-oracle for the fragments the printer has not seen yet.
        let missing: BTreeSet<String> = readings
            .iter()
            .filter_map(Reading::printed)
            .flat_map(|printed| &printed.fragments)
            .filter(|fragment| !self.fragments.contains_key(*fragment))
            .cloned()
            .collect();
        if !missing.is_empty() {
            let (carried, uncarried): (Vec<String>, Vec<String>) = missing
                .into_iter()
                .partition(|fragment| oracle::can_carry(fragment));
            let requests: Vec<String> = carried
                .iter()
                .map(|fragment| printer::fragment_request(fragment))
                .collect();
            let replies = self.oracle(&requests)?;
            for (fragment, reply) in carried.into_iter().zip(replies) {
                let reprint = (reply.oracle_status == 0)
                    .then(|| printer::fragment_reply(&reply.oracle_tree))
                    .flatten();
                self.fragments.insert(fragment, reprint);
            }
            for fragment in uncarried {
                self.fragments.insert(fragment, None);
            }
            readings = self.read(&inputs);
        }
        Ok(inputs
            .into_iter()
            .zip(oracles)
            .zip(readings)
            .map(|((input, oracle), reading)| {
                let bodies = reading
                    .printed()
                    .map(|printed| printed.bodies.clone())
                    .unwrap_or_default();
                let findings = compare::compare(&input, &reading, &oracle);
                Evaluation {
                    input,
                    oracle,
                    reading,
                    findings,
                    bodies,
                }
            })
            .collect())
    }

    fn oracle(&mut self, inputs: &[String]) -> eyre::Result<Vec<Oracle>> {
        self.oracle_inputs += inputs.len();
        oracle::run(&self.image, inputs, self.jobs)
    }

    fn read(&self, inputs: &[String]) -> Vec<Reading> {
        inputs
            .iter()
            .map(|input| Reading::new(input, &self.fragments))
            .collect()
    }
}
