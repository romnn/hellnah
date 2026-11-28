//! Runs the reference shells on batches of inputs inside the offline oracle container.

use std::io::{Read as _, Write as _};
use std::process::{Command, Stdio};
use std::thread;

use color_eyre::eyre::{self, WrapErr as _};
use hellnah_parser_fuzz::compare::Oracle;

/// The script the container runs; it reads NUL-terminated inputs on stdin.
const SCRIPT: &str = include_str!("../oracle/oracle.sh");

/// Whether the oracle protocol can carry an input: NUL ends an input, and `\x1e` and `\x1f`
/// separate the fields of a record.
#[must_use]
pub fn can_carry(input: &str) -> bool {
    !input.contains(['\0', '\x1e', '\x1f'])
}

/// Runs the oracle on every input, split over `jobs` containers, and returns one verdict per
/// input in order.
pub fn run(image: &str, inputs: &[String], jobs: usize) -> eyre::Result<Vec<Oracle>> {
    // Starting a container costs about as much as judging a hundred inputs, so a small batch
    // goes to fewer containers.
    let chunk_size = inputs.len().div_ceil(jobs.max(1)).max(100);
    thread::scope(|scope| {
        let handles: Vec<_> = inputs
            .chunks(chunk_size)
            .map(|chunk| scope.spawn(move || run_container(image, chunk)))
            .collect();
        let mut oracles = Vec::with_capacity(inputs.len());
        for handle in handles {
            let chunk = handle
                .join()
                .map_err(|_| eyre::eyre!("an oracle thread panicked"))??;
            oracles.extend(chunk);
        }
        Ok(oracles)
    })
}

/// Runs one container over a chunk of inputs.
fn run_container(image: &str, inputs: &[String]) -> eyre::Result<Vec<Oracle>> {
    // The shells only parse, but the container still gets no network, no writable root and no
    // privileges, so that an input that did run could reach nothing.
    let mut child = Command::new("docker")
        .args([
            "run",
            "--rm",
            "-i",
            "--network",
            "none",
            "--read-only",
            "--cap-drop",
            "ALL",
            "--security-opt",
            "no-new-privileges",
            "--pids-limit",
            "256",
            "--user",
            "65534:65534",
            image,
            "bash",
            "-c",
            SCRIPT,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        // zsh crashes on some inputs, and bash reports each crash on stderr.
        .stderr(Stdio::null())
        .spawn()
        .wrap_err("failed to start docker")?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| eyre::eyre!("docker has no stdin"))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| eyre::eyre!("docker has no stdout"))?;
    let mut payload = Vec::new();
    for input in inputs {
        payload.extend_from_slice(input.as_bytes());
        payload.push(0);
    }
    // Write from another thread so that a full stdout pipe cannot block the input.
    let writer = thread::spawn(move || stdin.write_all(&payload));
    let mut output = Vec::new();
    stdout
        .read_to_end(&mut output)
        .wrap_err("failed to read the oracle's output")?;
    writer
        .join()
        .map_err(|_| eyre::eyre!("the oracle writer panicked"))?
        .wrap_err("failed to send inputs to the oracle")?;
    let status = child.wait().wrap_err("failed to wait for docker")?;
    if !status.success() {
        eyre::bail!("the oracle container exited with {status}");
    }
    let oracles = String::from_utf8_lossy(&output)
        .split_terminator('\x1e')
        .map(parse_record)
        .collect::<eyre::Result<Vec<_>>>()?;
    if oracles.len() != inputs.len() {
        eyre::bail!(
            "the oracle returned {} records for {} inputs",
            oracles.len(),
            inputs.len()
        );
    }
    Ok(oracles)
}

fn parse_record(record: &str) -> eyre::Result<Oracle> {
    let fields: Vec<&str> = record.split('\x1f').collect();
    let [bash, message, dash, zsh, oracle, tree] = fields.as_slice() else {
        eyre::bail!("malformed oracle record {record:?}");
    };
    let status = |field: &str| {
        field
            .parse::<i32>()
            .wrap_err_with(|| format!("malformed status {field:?}"))
    };
    Ok(Oracle {
        bash_status: status(bash)?,
        bash_message: (*message).to_owned(),
        dash_status: status(dash)?,
        zsh_status: status(zsh)?,
        oracle_status: status(oracle)?,
        oracle_tree: (*tree).to_owned(),
    })
}
