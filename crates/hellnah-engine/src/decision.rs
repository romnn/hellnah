//! The four answers and how the answers for parts of a call combine.

use std::fmt;

/// The engine's answer for one tool call.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Decision {
    /// Runs without asking anyone; requires positive evidence for the whole call.
    Allow,
    /// No opinion: the harness's own rules, classifier and sandbox decide.
    LetHarnessDecide,
    /// A human confirms.
    AskUser,
    /// Blocked, with the reason going back to the agent.
    AlwaysDeny,
}

impl Decision {
    /// Returns the name a policy writes: a rule's answer, or `harness` in an example that
    /// expects the call left to the harness.
    #[must_use]
    pub const fn policy_name(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::LetHarnessDecide => "harness",
            Self::AskUser => "ask",
            Self::AlwaysDeny => "deny",
        }
    }

    /// Parses the name a policy writes.
    #[must_use]
    pub fn from_policy_name(name: &str) -> Option<Self> {
        [
            Self::Allow,
            Self::LetHarnessDecide,
            Self::AskUser,
            Self::AlwaysDeny,
        ]
        .into_iter()
        .find(|decision| decision.policy_name() == name)
    }

    /// Returns the name the hook's answer and its log use.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::LetHarnessDecide => "let_harness_decide",
            Self::AskUser => "ask_user",
            Self::AlwaysDeny => "always_deny",
        }
    }

    /// Parses the name the hook's answer and its log use.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        [
            Self::Allow,
            Self::LetHarnessDecide,
            Self::AskUser,
            Self::AlwaysDeny,
        ]
        .into_iter()
        .find(|decision| decision.name() == name)
    }
}

impl fmt::Display for Decision {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

/// A decision with the reasons the agent gets back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verdict {
    /// The decision for the whole call.
    pub decision: Decision,
    /// Why, one line per rule or analysis gap that led to the decision.
    pub reasons: Vec<String>,
    /// What each rule that denied or asked matched, such as `git push` or `write /etc/hosts`,
    /// once each; empty for any other decision.
    pub triggers: Vec<String>,
}
