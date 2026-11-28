//! Loading the example policy and its corpus, for the tests that check them.

use std::path::PathBuf;

use hellnah_engine::{CorpusFile, Policy};

fn policy_directory() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../policy")
}

/// The example policy.
pub fn default_policy() -> Result<Policy, String> {
    let text = std::fs::read_to_string(policy_directory().join("default.toml"))
        .map_err(|err| err.to_string())?;
    Policy::parse(&text).map_err(|err| err.to_string())
}

/// Every `*.toml` file directly in the example policy's corpus, in sorted order, as
/// `hellnah test` reads it.
pub fn corpus() -> Result<Vec<CorpusFile>, String> {
    let entries =
        std::fs::read_dir(policy_directory().join("corpus")).map_err(|err| err.to_string())?;
    let mut paths = Vec::new();
    for entry in entries {
        let path = entry.map_err(|err| err.to_string())?.path();
        if path.is_file()
            && path
                .extension()
                .is_some_and(|extension| extension == "toml")
        {
            paths.push(path);
        }
    }
    paths.sort();
    paths
        .iter()
        .map(|path| {
            let text = std::fs::read_to_string(path).map_err(|err| err.to_string())?;
            CorpusFile::parse(&path.display().to_string(), &text).map_err(|err| err.to_string())
        })
        .collect()
}
