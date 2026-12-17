//! The text a call publishes, such as a commit message or a pull request's body, which a rule
//! matches as `git.message`, `gh.title`, `gh.body` and `gh.notes`.
//!
//! A field is known only in full: from text in the command, or from the one file or stdin that
//! holds all of it.

use std::rc::Rc;

use crate::execution::{Arg, Stream};

/// The message of a commit or an annotated tag.
pub(crate) const MESSAGE: &str = "message";

/// The title of a pull request, an issue or a release.
pub(crate) const TITLE: &str = "title";

/// The body of a pull request, an issue, a comment or a review.
pub(crate) const BODY: &str = "body";

/// The notes of a release.
pub(crate) const NOTES: &str = "notes";

/// The fields a call publishes, by name, each `None` where its text is unknown.
pub(crate) type Fields<Path> = Vec<(&'static str, Option<Published<Path>>)>;

/// A field a call publishes: where its text comes from, and how the program cleans it up.
#[derive(Clone, Debug)]
pub(crate) struct Published<Path> {
    pub(crate) source: Source<Path>,
    pub(crate) cleanup: Cleanup,
}

/// Where a field's text comes from.
#[derive(Clone, Debug)]
pub(crate) enum Source<Path> {
    /// Exactly this text.
    Text(String),
    /// All of a file: as the argv names it in a model, and resolved once the walk places it.
    File(Path),
}

/// How git cleans a message up before it stores it, as its `--cleanup` modes do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cleanup {
    /// None, as gh sends its text.
    Verbatim,
    /// git's `whitespace` mode, the default of `git commit` without an editor.
    Whitespace,
    /// git's `strip` mode, the default of `git tag`, which also drops comment lines.
    Strip,
}

impl Published<Arg> {
    /// Returns the field with its text as given.
    pub(crate) const fn text(text: String, cleanup: Cleanup) -> Self {
        Self {
            source: Source::Text(text),
            cleanup,
        }
    }

    /// Returns the field read from the file an option names, or from stdin for `-`, which is
    /// known only when stdin is text the command holds; `None` where it is unknown.
    pub(crate) fn file(path: &Arg, stdin: &Stream, cleanup: Cleanup) -> Option<Self> {
        let source = match (path.literal()?, stdin) {
            ("-", Stream::Literal(text)) => Source::Text(text.clone()),
            ("-", _) => return None,
            _ => Source::File(path.clone()),
        };
        Some(Self { source, cleanup })
    }
}

impl<Path> Published<Path> {
    /// Returns the field with its file placed by `place`, or `None` where it cannot be.
    pub(crate) fn placed<Placed>(
        self,
        place: impl FnOnce(Path) -> Option<Placed>,
    ) -> Option<Published<Placed>> {
        let source = match self.source {
            Source::Text(text) => Source::Text(text),
            Source::File(path) => Source::File(place(path)?),
        };
        Some(Published {
            source,
            cleanup: self.cleanup,
        })
    }

    /// Returns the text the field publishes, reading its file with `read`, or `None` where it
    /// is unknown.
    pub(crate) fn published(&self, read: impl FnOnce(&Path) -> Option<Rc<str>>) -> Option<String> {
        let file;
        let text = match &self.source {
            Source::Text(text) => text.as_str(),
            Source::File(path) => {
                file = read(path)?;
                &*file
            }
        };
        match self.cleanup {
            Cleanup::Verbatim => Some(text.to_owned()),
            // The comment character is `core.commentChar`, which hellnah does not read, so a
            // line git may keep or drop leaves the message unknown.
            Cleanup::Strip if text.lines().any(|line| line.starts_with('#')) => None,
            Cleanup::Whitespace | Cleanup::Strip => Some(strip_space(text)),
        }
    }
}

/// Cleans up a message as git's `strbuf_stripspace` does: it drops the whitespace at the end of
/// each line, the empty lines at the start and the end, and all but one of the empty lines
/// between two others, and ends each line it keeps with a line break.
///
/// git counts only space, tab, line feed and carriage return as whitespace.
fn strip_space(text: &str) -> String {
    let mut stripped = String::new();
    let mut gap = false;
    for line in text.split_inclusive('\n') {
        let kept = line.trim_end_matches([' ', '\t', '\n', '\r']);
        if kept.is_empty() {
            gap = true;
            continue;
        }
        if gap && !stripped.is_empty() {
            stripped.push('\n');
        }
        gap = false;
        stripped.push_str(kept);
        stripped.push('\n');
    }
    stripped
}

#[cfg(test)]
mod tests {
    use super::strip_space;

    /// Trailing whitespace goes, runs of empty lines become one, and the ends lose theirs.
    #[test]
    fn strips_space_as_git_does() {
        assert_eq!(strip_space("a"), "a\n");
        assert_eq!(
            // The input is the whitespace git strips, which only escapes show.
            // ast-grep-ignore: rust-multiline-string-needs-indoc
            strip_space("\n\na  \t\r\n\n\n\nb\n\n"),
            indoc::indoc! {"
                a

                b
            "}
        );
        // A tab and a line of spaces, which only escapes show.
        // ast-grep-ignore: rust-multiline-string-needs-indoc
        assert_eq!(strip_space("  a\n \n\tb"), "  a\n\n\tb\n");
        assert_eq!(strip_space("a\x0b\n"), "a\x0b\n");
        assert_eq!(strip_space(" \n"), "");
    }
}
