//! The regression corpus: inputs with the reference shells' verdicts stored next to them, so
//! that a normal test checks brush against them without docker.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::compare::{Finding, Oracle};
use crate::printer::Fragments;

/// A file of cases, such as the regression corpus or a fuzz run's findings.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cases {
    /// The cases in input order.
    #[serde(default, rename = "case")]
    pub cases: Vec<Case>,
}

/// One input with everything needed to judge brush's reading of it offline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Case {
    /// The shell text.
    pub input: String,
    /// How brush's reading differed from the reference shells when the case was recorded;
    /// empty when it agreed.
    #[serde(default)]
    pub findings: Vec<Finding>,
    /// The reference shells' verdicts.
    pub oracle: Oracle,
    /// bash-oracle's reprint of every fragment the printer needs for this input.
    #[serde(default, rename = "fragment")]
    pub fragments: Vec<Fragment>,
}

/// bash-oracle's reprint of one word fragment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fragment {
    /// The fragment as brush read it.
    pub text: String,
    /// bash-oracle's reprint, absent when bash rejected the fragment.
    pub reprint: Option<String>,
}

impl Case {
    /// The fragments as the printer takes them.
    #[must_use]
    pub fn fragments(&self) -> Fragments {
        self.fragments
            .iter()
            .map(|fragment| (fragment.text.clone(), fragment.reprint.clone()))
            .collect()
    }
}

/// An error reading or writing a cases file.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The file could not be read or written.
    #[error("failed to access {path}")]
    Io {
        /// The file.
        path: String,
        /// The cause.
        #[source]
        source: std::io::Error,
    },
    /// The file is not a valid cases file.
    #[error("failed to parse {path}")]
    Parse {
        /// The file.
        path: String,
        /// The cause.
        #[source]
        source: toml::de::Error,
    },
    /// The cases could not be serialized.
    #[error("failed to serialize cases")]
    Serialize(#[from] toml::ser::Error),
}

impl Cases {
    /// Reads a cases file; a missing file reads as no cases.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Io`] when the file exists but cannot be read, and [`Error::Parse`] when
    /// it is not a valid cases file.
    pub fn load(path: &Path) -> Result<Self, Error> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(source) => {
                return Err(Error::Io {
                    path: path.display().to_string(),
                    source,
                });
            }
        };
        toml::from_str(&text).map_err(|source| Error::Parse {
            path: path.display().to_string(),
            source,
        })
    }

    /// Writes the cases to a file.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Serialize`] when the cases cannot be serialized, and [`Error::Io`] when
    /// the file cannot be written.
    pub fn save(&self, path: &Path) -> Result<(), Error> {
        let text = toml::to_string(self)?;
        std::fs::write(path, text).map_err(|source| Error::Io {
            path: path.display().to_string(),
            source,
        })
    }
}
