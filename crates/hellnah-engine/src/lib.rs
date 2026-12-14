//! Classifies coding-agent shell commands and file-tool calls as permission decisions.
//!
//! A [`Request`] names a shell command or file operation and where it runs.
//! [`decide`] walks every reading of it under a [`Policy`] and answers one of the four
//! [`Decision`]s, treating anything it cannot establish as unknown rather than harmless.
//!
//! ```
//! use hellnah_engine::{Decision, Policy};
//!
//! let policy = Policy::parse(r#"
//!     [[rule]]
//!     command = "git push"
//!     when = "git.force && !git.pinned_lease"
//!     then = "deny"
//!     reason = "Force pushes rewrite shared history."
//! "#)?;
//! let verdict = policy.decide_example("timeout 5 git push -fu origin main");
//! assert_eq!(verdict.decision, Decision::AlwaysDeny);
//! # Ok::<_, hellnah_engine::PolicyError>(())
//! ```

mod check;
mod condition;
mod decision;
mod engine;
mod execution;
mod explain;
mod fs;
mod models;
mod path;
mod pattern;
mod policy;
#[cfg(test)]
mod replay;
mod repo;
mod request;
mod shell;
mod truth;

pub use check::CHECK_BUDGET;
pub use condition::{Reference, reference};
pub use decision::{Decision, Reason, Verdict};
pub use engine::{decide, decide_by};
pub use explain::explain;
pub use fs::{Entry, Filesystem, RealFilesystem};
pub use path::AbsPath;
pub use policy::{
    Case, CodexSettings, CorpusFile, ExampleFailure, HarnessSettings, Mode, Policy, PolicyError,
    PolicyFiles, Settings,
};
pub use request::{Action, Context, Dialect, Environment, FileAccess, FileUse, REPORTED, Request};
pub use shell::misread::misread;
pub use truth::Truth;
