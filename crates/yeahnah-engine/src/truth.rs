//! The three-valued answer every match in the engine gives.

/// Whether something holds: definitely, definitely not, or not established.
///
/// The engine never guesses, so every question about a command, a path or a rule has this
/// third answer.
/// [`Truth::Unknown`] is a value like the other two, never a sentinel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Truth {
    /// Definitely does not hold.
    No,
    /// Could not be established either way.
    Unknown,
    /// Definitely holds.
    Yes,
}

impl Truth {
    /// Returns `Yes` or `No` for a known boolean.
    #[must_use]
    pub const fn from_bool(value: bool) -> Self {
        if value { Self::Yes } else { Self::No }
    }

    /// Returns whether both hold: `No` wins over `Unknown`, which wins over `Yes`.
    #[must_use]
    pub fn and(self, other: Self) -> Self {
        self.min(other)
    }

    /// Returns whether either holds: `Yes` wins over `Unknown`, which wins over `No`.
    #[must_use]
    pub fn or(self, other: Self) -> Self {
        self.max(other)
    }

    /// Returns the negation, which keeps `Unknown` unknown.
    #[must_use]
    pub const fn not(self) -> Self {
        match self {
            Self::No => Self::Yes,
            Self::Unknown => Self::Unknown,
            Self::Yes => Self::No,
        }
    }

    /// Returns whether any of the values holds, `No` for none.
    pub fn any(values: impl IntoIterator<Item = Self>) -> Self {
        values.into_iter().fold(Self::No, Self::or)
    }
}

#[cfg(test)]
mod tests {
    use super::Truth::{No, Unknown, Yes};

    /// A definite answer on one side decides `and` and `or` whatever the other side is.
    #[test]
    fn definite_answers_dominate() {
        assert_eq!(No.and(Unknown), No);
        assert_eq!(Yes.and(Unknown), Unknown);
        assert_eq!(Yes.or(Unknown), Yes);
        assert_eq!(No.or(Unknown), Unknown);
        assert_eq!(Unknown.not(), Unknown);
    }
}
