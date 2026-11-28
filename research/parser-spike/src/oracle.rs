//! The real shells' verdicts, from `oracle/oracle.sh` run in an offline
//! container. No input is ever evaluated on the host.

use std::io::Write;
use std::process::{Command, Stdio};

use crate::inputs::Input;

/// The default image builds from `oracle/Dockerfile`; any image with bash
/// works, and a missing dash, zsh or bash-oracle reads as "absent".
const DEFAULT_IMAGE: &str = "hellnah-parser-oracle";

pub struct Oracle {
    pub bash_n: String,
    pub bash_n_message: String,
    pub dash_n: String,
    pub zsh_n: String,
    pub bash_oracle: String,
    pub bash_oracle_output: String,
    pub declare_f: String,
    pub declare_f_output: String,
    pub zsh_functions: String,
    pub zsh_functions_output: String,
}

impl Oracle {
    /// The body of bash's `declare -f` reprint, without the `__yn () {` and
    /// `}` lines that wrap it.
    pub fn reprint(&self) -> Option<String> {
        if self.declare_f != "0" {
            return None;
        }
        let lines: Vec<&str> = self.declare_f_output.lines().collect();
        let body = lines.get(2..lines.len().checked_sub(1)?)?;
        Some(body.join("\n"))
    }
}

pub fn run(inputs: &[Input]) -> Vec<Oracle> {
    let image = std::env::var("ORACLE_IMAGE").unwrap_or_else(|_| DEFAULT_IMAGE.to_owned());
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/oracle");
    let mut child = Command::new("docker")
        .args(["run", "--rm", "-i", "--network", "none", "-v"])
        .arg(format!("{dir}:/oracle:ro"))
        .args([image.as_str(), "bash", "/oracle/oracle.sh"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("docker starts");
    let mut stdin = child.stdin.take().expect("stdin is piped");
    for input in inputs {
        stdin
            .write_all(input.source.as_bytes())
            .expect("writes to the container");
        stdin.write_all(b"\0").expect("writes to the container");
    }
    drop(stdin);
    let output = child.wait_with_output().expect("the container finishes");
    assert!(output.status.success(), "the oracle container failed");
    let text = String::from_utf8_lossy(&output.stdout);
    let oracles: Vec<Oracle> = text
        .split('\x1e')
        .filter(|record| !record.is_empty())
        .map(|record| {
            let f: Vec<String> = record.split('\x1f').map(str::to_owned).collect();
            let field = |i: usize| f.get(i).cloned().unwrap_or_default();
            Oracle {
                bash_n: field(0),
                bash_n_message: field(1),
                dash_n: field(2),
                zsh_n: field(3),
                bash_oracle: field(4),
                bash_oracle_output: field(5),
                declare_f: field(6),
                declare_f_output: field(7),
                zsh_functions: field(8),
                zsh_functions_output: field(9),
            }
        })
        .collect();
    assert_eq!(oracles.len(), inputs.len(), "one oracle record per input");
    oracles
}
