//! The parser fuzzer: compares brush-parser's reading of shell text with bash, dash, zsh and
//! bash-oracle, which run only in an offline container.
//!
//! `run` compares the seeds, then generated, mutated and derived inputs, minimizes the
//! disagreements it finds and writes them as cases; `record` re-records the regression corpus
//! with fresh verdicts, adding such cases.
//! `task fuzz` and `task fuzz:record` build the image and the binary and run these.
//!
//! Run the binary directly, not through `cargo run`: Cargo's configuration on a developer
//! machine may point `DOCKER_HOST` at a daemon without the oracle image.

mod generate;
mod minimize;
mod oracle;
mod session;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Parser as _;
use color_eyre::eyre::{self, WrapErr as _};
use hellnah_parser_fuzz::compare::{self, Class, Finding, Reading};
use hellnah_parser_fuzz::printer::Fragments;
use hellnah_parser_fuzz::regressions::Cases;
use serde::Deserialize;

use crate::generate::{Grammar, Rng};
use crate::session::{Evaluation, Session};

const REGRESSIONS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/regressions.toml");
const SEEDS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/seeds.toml");

#[derive(clap::Parser)]
struct Options {
    /// The image built from `oracle/Dockerfile`.
    #[arg(long, global = true, default_value = "hellnah-parser-oracle")]
    image: String,
    /// How many oracle containers run at once.
    #[arg(long, global = true, default_value_t = 16)]
    jobs: usize,
    /// The regression corpus.
    #[arg(long, global = true, default_value = REGRESSIONS)]
    regressions: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(clap::Subcommand)]
enum Command {
    /// Generates and mutates inputs, compares them, and minimizes every disagreement.
    ///
    /// Exits with 1 when it finds a bug-class disagreement the regression corpus lacks.
    Run(RunOptions),
    /// Re-records the regression corpus with fresh oracle verdicts, adding the given findings
    /// files and inputs.
    Record {
        /// Findings files written by `run`.
        #[arg(long = "findings")]
        findings: Vec<PathBuf>,
        /// Further inputs to add.
        inputs: Vec<String>,
    },
    /// Prints brush's and bash-oracle's readings of each input.
    Show { inputs: Vec<String> },
}

#[derive(clap::Args)]
struct RunOptions {
    /// The generator's seed; the same seed generates the same inputs.
    #[arg(long, default_value_t = 0)]
    seed: u64,
    /// How many generated and mutated inputs to compare.
    #[arg(long, default_value_t = 20_000)]
    inputs: usize,
    /// How many inputs go to the oracle at once.
    #[arg(long, default_value_t = 4_000)]
    batch: usize,
    /// How many inputs per kind of disagreement to minimize, each of another signature.
    #[arg(long, default_value_t = 12)]
    minimize: usize,
    /// Where to write the minimized findings.
    #[arg(long, default_value = "target/parser-fuzz/findings.toml")]
    out: PathBuf,
    /// The inputs to seed mutation with.
    #[arg(long, default_value = SEEDS)]
    seeds: PathBuf,
}

fn main() -> eyre::Result<ExitCode> {
    color_eyre::install()?;
    // brush panics on some inputs; each panic is reported as a finding instead.
    std::panic::set_hook(Box::new(|_| {}));
    let options = Options::parse();
    let mut session = Session {
        image: options.image,
        jobs: options.jobs,
        fragments: Fragments::new(),
        oracle_inputs: 0,
    };
    match options.command {
        Command::Run(run_options) => run(&mut session, &run_options, &options.regressions),
        Command::Record { findings, inputs } => {
            record(&mut session, &options.regressions, &findings, inputs)?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Show { inputs } => {
            for evaluation in session.evaluate(inputs)? {
                show(&evaluation);
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn run(session: &mut Session, options: &RunOptions, regressions: &Path) -> eyre::Result<ExitCode> {
    let known = Cases::load(regressions)?;
    // The regression corpus stays out of the seeds, so that recording a run's findings does not
    // change which inputs the same seed generates.
    let seeds = seed_inputs(&options.seeds)?;
    let exploration = explore(session, options, seeds)?;

    // Minimize the shortest input of each signature, the most frequent signatures first.
    let targets: Vec<(String, Finding)> = exploration
        .found
        .iter()
        .flat_map(|(finding, signatures)| {
            let mut groups: Vec<&Vec<String>> = signatures.values().collect();
            groups.sort_by_key(|inputs| std::cmp::Reverse(inputs.len()));
            groups
                .into_iter()
                .take(options.minimize)
                .filter_map(|inputs| inputs.iter().min_by_key(|input| input.len()))
                .map(|input| (input.clone(), *finding))
        })
        .collect();
    let minimized = minimize::minimize(session, targets)?;
    let mut cases = Cases::default();
    let mut inputs = BTreeSet::new();
    for evaluation in &minimized {
        if inputs.insert(evaluation.input.clone()) {
            cases.cases.push(evaluation.case(&session.fragments));
        }
    }
    if let Some(parent) = options.out.parent() {
        std::fs::create_dir_all(parent)
            .wrap_err_with(|| format!("failed to create {}", parent.display()))?;
    }
    cases.save(&options.out)?;

    // Report
    println!(
        "seed {}: compared {} inputs, {} agree with every shell",
        options.seed, exploration.compared, exploration.agreed
    );
    println!(
        "oracle inputs, fragment requests and minimization included: {}",
        session.oracle_inputs
    );
    for (finding, count) in &exploration.tally {
        println!(
            "{count:>7} {:?} ({:?})",
            finding.disagreement, finding.class
        );
    }
    println!(
        "\n{} minimized cases in {}:",
        cases.cases.len(),
        options.out.display()
    );
    let known_inputs: HashSet<&str> = known.cases.iter().map(|case| case.input.as_str()).collect();
    let mut new_bugs = 0;
    for case in &cases.cases {
        let is_new = !known_inputs.contains(case.input.as_str());
        let bug = case
            .findings
            .iter()
            .any(|finding| finding.class == Class::Bug);
        if bug && is_new {
            new_bugs += 1;
        }
        let primary = case.findings.first();
        println!(
            "{} {:?} {:?}",
            if is_new { "new  " } else { "known" },
            primary.map(|finding| (finding.disagreement, finding.class)),
            case.input
        );
    }
    Ok(if new_bugs > 0 {
        println!("\n{new_bugs} new bug-class disagreements");
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

/// What comparing the generated, mutated and derived inputs found.
struct Exploration {
    compared: usize,
    agreed: usize,
    /// How often each finding occurred, counting every finding of an input.
    tally: BTreeMap<Finding, usize>,
    /// The inputs of each finding, by the input's most severe finding and its signature.
    found: BTreeMap<Finding, BTreeMap<String, Vec<String>>>,
}

fn explore(
    session: &mut Session,
    options: &RunOptions,
    mut seeds: Vec<String>,
) -> eyre::Result<Exploration> {
    let mut rng = Rng::new(options.seed);
    let mut seen: HashSet<String> = HashSet::new();
    let mut derived: Vec<String> = Vec::new();
    let mut exploration = Exploration {
        compared: 0,
        agreed: 0,
        tally: BTreeMap::new(),
        found: BTreeMap::new(),
    };
    // The seeds go first, then generated, mutated and derived inputs.
    let mut batch: Vec<String> = seeds.clone();
    let total = options.inputs + seeds.len();
    while exploration.compared < total {
        // Substitution bodies are parsed again by the walk, so they are inputs of their own.
        let derived_share = derived.len().min(options.batch / 10);
        batch.extend(derived.drain(..derived_share));
        while batch.len() < options.batch {
            let input = if rng.below(2) == 0 {
                Grammar::program(&mut rng)
            } else {
                let parent = seeds.get(rng.below(seeds.len())).cloned();
                let donor = seeds.get(rng.below(seeds.len())).cloned();
                generate::mutate(
                    &mut rng,
                    &parent.unwrap_or_default(),
                    &donor.unwrap_or_default(),
                )
            };
            if input.len() <= 1_000 && seen.insert(input.clone()) {
                batch.push(input);
            }
        }
        for evaluation in session.evaluate(std::mem::take(&mut batch))? {
            exploration.compared += 1;
            for body in &evaluation.bodies {
                if seen.insert(body.clone()) {
                    derived.push(body.clone());
                }
            }
            // Mutating generated inputs as well widens what the seeds reach.
            if exploration.compared.is_multiple_of(10) && seeds.len() < 20_000 {
                seeds.push(evaluation.input.clone());
            }
            let Some(primary) = evaluation.findings.first() else {
                exploration.agreed += 1;
                continue;
            };
            for finding in &evaluation.findings {
                *exploration.tally.entry(*finding).or_default() += 1;
            }
            let signature = compare::signature(primary, &evaluation.reading, &evaluation.oracle);
            exploration
                .found
                .entry(*primary)
                .or_default()
                .entry(signature)
                .or_default()
                .push(evaluation.input);
        }
        eprintln!(
            "compared {}, agreed {}, oracle inputs {}",
            exploration.compared, exploration.agreed, session.oracle_inputs
        );
    }
    Ok(exploration)
}

fn record(
    session: &mut Session,
    regressions: &Path,
    findings: &[PathBuf],
    extra: Vec<String>,
) -> eyre::Result<()> {
    let mut inputs: Vec<String> = Cases::load(regressions)?
        .cases
        .into_iter()
        .map(|case| case.input)
        .collect();
    for path in findings {
        inputs.extend(Cases::load(path)?.cases.into_iter().map(|case| case.input));
    }
    inputs.extend(extra);
    let mut seen = HashSet::new();
    inputs.retain(|input| seen.insert(input.clone()));
    let evaluations = session.evaluate(inputs)?;
    let cases = Cases {
        cases: evaluations
            .iter()
            .map(|evaluation| evaluation.case(&session.fragments))
            .collect(),
    };
    cases.save(regressions)?;
    println!(
        "recorded {} cases in {}",
        cases.cases.len(),
        regressions.display()
    );
    Ok(())
}

fn show(evaluation: &Evaluation) {
    let oracle = &evaluation.oracle;
    println!("input: {:?}", evaluation.input);
    println!(
        "bash -n {} {:?} | dash -n {} | zsh -n {} | bash-oracle {}",
        oracle.bash_status,
        oracle.bash_message,
        oracle.dash_status,
        oracle.zsh_status,
        oracle.oracle_status
    );
    println!("bash:  {}", oracle.oracle_tree);
    match &evaluation.reading {
        Reading::Accepted(printed) => println!("brush: {}", printed.text.trim_end()),
        Reading::Rejected { error, recovered } => {
            println!(
                "brush: rejected ({error}); recovered {:?}",
                recovered.text.trim_end()
            );
        }
        Reading::Panicked => println!("brush: panicked"),
    }
    println!("findings: {:?}\n", evaluation.findings);
}

/// A file of seed inputs.
#[derive(Deserialize)]
struct Seeds {
    inputs: Vec<String>,
}

fn seed_inputs(path: &Path) -> eyre::Result<Vec<String>> {
    let text = std::fs::read_to_string(path)
        .wrap_err_with(|| format!("failed to read {}", path.display()))?;
    let seeds: Seeds =
        toml::from_str(&text).wrap_err_with(|| format!("failed to parse {}", path.display()))?;
    Ok(seeds.inputs)
}
