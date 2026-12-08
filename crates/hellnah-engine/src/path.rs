//! Absolute POSIX paths and the places an operation may act on.
//!
//! Shell commands name POSIX paths whatever the host is, so paths are strings with `/`
//! separators rather than [`std::path::Path`].

use std::fmt;

/// An absolute POSIX path without `.`, `..`, empty components or a trailing slash.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AbsPath(String);

impl AbsPath {
    /// The filesystem root.
    #[must_use]
    pub fn root() -> Self {
        Self("/".to_owned())
    }

    /// Parses an absolute path, applying `..` lexically, or returns `None` for a relative one.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        text.starts_with('/')
            .then(|| Self::root().join_lexically(text))
    }

    /// Returns the path's text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Returns the components after the root, in order.
    pub fn components(&self) -> impl DoubleEndedIterator<Item = &str> {
        self.0.split('/').filter(|component| !component.is_empty())
    }

    /// Returns the parent directory, or the root itself for the root.
    #[must_use]
    pub fn parent(&self) -> Self {
        match self.0.rfind('/') {
            Some(0) | None => Self::root(),
            Some(index) => Self(self.0.get(..index).unwrap_or("/").to_owned()),
        }
    }

    /// Returns the last component, or `None` for the root.
    #[must_use]
    pub fn file_name(&self) -> Option<&str> {
        self.components().next_back()
    }

    /// Appends one component, which must not contain `/`.
    #[must_use]
    pub fn child(&self, name: &str) -> Self {
        if self.0 == "/" {
            Self(format!("/{name}"))
        } else {
            Self(format!("{}/{name}", self.0))
        }
    }

    /// Joins a relative or absolute path text, applying `.` and `..` lexically.
    ///
    /// This is how a path's name is formed, never how the kernel resolves it: symlinks are
    /// resolved by [`crate::fs`].
    #[must_use]
    pub fn join_lexically(&self, text: &str) -> Self {
        let mut path = if text.starts_with('/') {
            Self::root()
        } else {
            self.clone()
        };
        for component in text.split('/') {
            match component {
                "" | "." => {}
                ".." => path = path.parent(),
                name => path = path.child(name),
            }
        }
        path
    }

    /// Returns whether `self` is `other` or lies below it.
    #[must_use]
    pub fn is_at_or_below(&self, other: &Self) -> bool {
        other.0 == "/"
            || self.0 == other.0
            || (self.0.starts_with(&other.0) && self.0.as_bytes().get(other.0.len()) == Some(&b'/'))
    }
    /// Returns whether `self` may name `other` or a path below it on some filesystem, which
    /// may take two names for one, as one that folds case does.
    #[must_use]
    pub fn may_be_at_or_below(&self, other: &Self) -> bool {
        let mut names = self.components();
        other
            .components()
            .all(|theirs| names.next().is_some_and(|ours| !distinct(ours, theirs)))
    }
}

/// Returns whether two names surely name different entries of one directory on every
/// filesystem: both are printable ASCII without `~` and without a trailing dot or space, and
/// they differ ignoring ASCII case.
///
/// Any other pair may name one entry, as through case folding, Unicode normalization, the
/// trailing dots and spaces FAT drops, or a short name such as `PROGRA~1` it gives.
#[must_use]
pub fn distinct(a: &str, b: &str) -> bool {
    let plain = |name: &str| {
        // Printable ASCII up to `}`, the last before `~`.
        !name.ends_with(['.', ' ']) && name.bytes().all(|byte| matches!(byte, b' '..=b'}'))
    };
    plain(a) && plain(b) && !a.eq_ignore_ascii_case(b)
}

impl fmt::Debug for AbsPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.0, formatter)
    }
}

impl fmt::Display for AbsPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Where an operation acts, as far as it is known.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Place {
    /// Exactly this path.
    Exact(AbsPath),
    /// Some path at or below this one, such as a match `find` reports.
    Below(AbsPath),
    /// Anywhere.
    Unknown,
}

impl Place {
    /// Returns the place in words, a path as the shell reads it back.
    pub(crate) fn described(&self) -> String {
        match self {
            Self::Exact(path) => crate::execution::quoted(path.as_str()),
            Self::Below(path) => {
                format!(
                    "somewhere below {}",
                    crate::execution::quoted(path.as_str())
                )
            }
            Self::Unknown => "an unknown path".to_owned(),
        }
    }

    /// Returns the exact path, if known.
    #[must_use]
    pub const fn exact(&self) -> Option<&AbsPath> {
        match self {
            Self::Exact(path) => Some(path),
            Self::Below(_) | Self::Unknown => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{AbsPath, distinct};

    /// Lexical joining applies `..` per component and never climbs above the root.
    #[test]
    fn joins_lexically() {
        let workspace = AbsPath::parse("/w").unwrap();
        assert_eq!(workspace.join_lexically("../x").as_str(), "/x");
        assert_eq!(workspace.join_lexically("./a//b/").as_str(), "/w/a/b");
        assert_eq!(workspace.join_lexically("/tmp/../").as_str(), "/");
        assert_eq!(workspace.join_lexically("../../..").as_str(), "/");
        assert_eq!(AbsPath::parse("relative"), None);
    }

    /// A path is at or below its ancestors, not below a sibling sharing a prefix.
    #[test]
    fn containment_respects_components() {
        let path = AbsPath::parse("/w/build").unwrap();
        assert!(path.is_at_or_below(&AbsPath::parse("/w").unwrap()));
        assert!(path.is_at_or_below(&AbsPath::root()));
        assert!(path.is_at_or_below(&path));
        assert!(!path.is_at_or_below(&AbsPath::parse("/w/b").unwrap()));
        assert!(
            !AbsPath::parse("/wx")
                .unwrap()
                .is_at_or_below(&AbsPath::parse("/w").unwrap())
        );
    }

    /// Plain ASCII names that differ ignoring case are distinct; every other pair may name one
    /// entry.
    #[test]
    fn names_are_distinct_only_when_plain() {
        assert!(distinct("bin", "lib"));
        assert!(distinct("a.txt", "a-txt"));
        assert!(!distinct("bin", "BIN"));
        assert!(!distinct("bin", "bin"));
        assert!(!distinct("café", "cafe\u{301}"));
        assert!(!distinct("progra~1", "Program Files"));
        assert!(!distinct("a.", "a"));
        assert!(!distinct("a ", "a"));
        assert!(distinct("https:", ".ssh"));
        assert!(distinct("my notes.txt", "other"));
    }

    /// A path may be below another whose names may be its own.
    #[test]
    fn containment_may_hold_through_another_name() {
        let path = AbsPath::parse("/w/BIN/tool").unwrap();
        assert!(path.may_be_at_or_below(&AbsPath::parse("/w/bin").unwrap()));
        assert!(path.may_be_at_or_below(&AbsPath::root()));
        assert!(!path.may_be_at_or_below(&AbsPath::parse("/w/lib").unwrap()));
        assert!(!path.may_be_at_or_below(&AbsPath::parse("/w/BIN/tool/x").unwrap()));
    }
}
