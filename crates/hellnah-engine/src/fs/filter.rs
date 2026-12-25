//! What a recursive search surely leaves out of the tree it walks.
//!
//! A filter only ever says that a search does not read a name. Where it cannot tell, the search
//! may read it: a pattern the walk cannot represent leaves nothing out, and where it is one that
//! lets names back in, it lets every name in.

use std::rc::Rc;

use super::{Entry, FsView};
use crate::path::AbsPath;
use crate::pattern::Glob;

/// The names below its path a search surely does not read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Filter {
    /// `grep`'s: by the name alone.
    Grep {
        /// The `--include` globs, marked `true`, and the `--exclude` ones, in the order given.
        files: Vec<(bool, Glob)>,
        /// The `--exclude-dir` globs.
        directories: Vec<Glob>,
    },
    /// `rg`'s: hidden names and what the ignore files name, but for what a glob or a type takes,
    /// and with any of those every other file.
    Rg {
        /// Whether hidden names are left out.
        hidden: bool,
        /// Whether the ignore files leave names out.
        ignores: bool,
        /// The last components of what `-g`, `--iglob` and `-t` take.
        taken: Vec<Glob>,
    },
}

/// What the ignore files that hold in a directory say.
#[derive(Clone, Default)]
pub(super) struct Ignores {
    /// Whether the directory is in a repository, where `rg` reads `.gitignore`.
    repository: bool,
    ignored: Vec<Ignored>,
    /// The last components of the `!` patterns, which let a name back in.
    kept: Vec<Glob>,
}

/// A pattern of one component that leaves names out.
#[derive(Clone)]
struct Ignored {
    name: Glob,
    /// Whether it names only directories, as `target/` does.
    directory: bool,
    /// The one directory whose names it matches, as `/target` does.
    only_in: Option<AbsPath>,
    /// Whether it is a `.gitignore`'s, which a repository below does not read.
    git: bool,
}

impl Filter {
    /// Returns what the ignore files say in `directory`, given what they say in its parent.
    pub(super) fn enter(
        &self,
        view: &FsView<'_>,
        directory: &AbsPath,
        parent: &Rc<Ignores>,
    ) -> Rc<Ignores> {
        match self {
            Self::Rg {
                hidden: false,
                ignores: false,
                ..
            }
            | Self::Grep { .. } => Rc::clone(parent),
            Self::Rg { .. } => parent.enter(view, directory),
        }
    }

    /// Returns what the ignore files say above `directory`, whose patterns hold below them too.
    pub(super) fn above(&self, view: &FsView<'_>, directory: &AbsPath) -> Rc<Ignores> {
        if directory.file_name().is_none() {
            return Rc::default();
        }
        let parent = directory.parent();
        self.enter(view, &parent, &self.above(view, &parent))
    }

    /// Returns whether the search surely does not read what `directory` holds under `name`, or
    /// does not enter it, when it is a directory itself.
    pub(super) fn leaves_out(
        &self,
        directory: &AbsPath,
        name: &str,
        is_directory: bool,
        ignores: &Ignores,
    ) -> bool {
        match self {
            Self::Grep { directories, .. } if is_directory => {
                directories.iter().any(|glob| glob.matches(name, false))
            }
            // The last glob that matches decides. Where none does, the first says whether the
            // others name what to read or what to leave out.
            Self::Grep { files, .. } => {
                let last = files.iter().rfind(|(_, glob)| glob.matches(name, false));
                last.map_or_else(
                    || files.first().is_some_and(|&(include, _)| include),
                    |&(include, _)| !include,
                )
            }
            Self::Rg {
                hidden,
                ignores: honors,
                taken,
            } => {
                // `rg` tells cases apart but for `--iglob`, and folding narrows `[!a-z]`.
                let holds = |globs: &[Glob]| {
                    globs
                        .iter()
                        .any(|glob| glob.matches(name, false) || glob.matches(name, true))
                };
                if holds(taken) {
                    return false;
                }
                if !is_directory && !taken.is_empty() {
                    return true;
                }
                let left_out = (*hidden && name.starts_with('.'))
                    || (*honors && ignores.ignores(directory, name, is_directory));
                left_out && !holds(&ignores.kept)
            }
        }
    }
}

impl Ignores {
    /// Returns what the ignore files say in `directory`, whose parent these hold in.
    fn enter(self: &Rc<Self>, view: &FsView<'_>, directory: &AbsPath) -> Rc<Self> {
        let entry = |name: &str| view.entry_of(&directory.child(name));
        let files: Vec<&str> = [".gitignore", ".ignore", ".rgignore"]
            .into_iter()
            .filter(|file| entry(file) != Some(Entry::Missing))
            .collect();
        let git = entry(".git");
        if files.is_empty() && git == Some(Entry::Missing) {
            return Rc::clone(self);
        }
        let mut ignores = Self::clone(self);
        // A `.git` that may be there may end the repository above, and only one that is there
        // makes `rg` read `.gitignore`.
        if git != Some(Entry::Missing) {
            ignores.ignored.retain(|ignored| !ignored.git);
            ignores.repository = matches!(git, Some(Entry::Directory | Entry::File { .. }));
        }
        for file in files {
            let Some(text) = view.text(&directory.child(file)) else {
                ignores.kept.push(Glob::any());
                continue;
            };
            let git = file == ".gitignore";
            let text = text.strip_prefix('\u{FEFF}').unwrap_or(&text);
            for line in text.lines().map(|line| line.trim_end_matches(' ')) {
                if let Some(pattern) = line.strip_prefix('!') {
                    ignores.kept.extend(last_components(pattern));
                } else if !line.starts_with('#') && (ignores.repository || !git) {
                    ignores.ignored.extend(ignored(line, directory, git));
                }
            }
        }
        Rc::new(ignores)
    }

    fn ignores(&self, directory: &AbsPath, name: &str, is_directory: bool) -> bool {
        self.ignored.iter().any(|ignored| {
            (is_directory || !ignored.directory)
                && ignored
                    .only_in
                    .as_ref()
                    .is_none_or(|only| only == directory)
                && ignored.name.matches(name, false)
        })
    }
}

/// Reads a pattern of an ignore file in `directory` that names one component there or, unless it
/// starts with `/`, anywhere below; `None` for any other.
fn ignored(line: &str, directory: &AbsPath, git: bool) -> Option<Ignored> {
    let pattern = line.strip_suffix('/').unwrap_or(line);
    let anchored = pattern.strip_prefix('/');
    let name = anchored
        .or_else(|| pattern.strip_prefix("**/"))
        .unwrap_or(pattern);
    // An escaped character may be a space the line ends in, and braces hold alternatives.
    if name.is_empty() || name.contains(['/', '\\', '{']) {
        return None;
    }
    Some(Ignored {
        name: Glob::parse(name)?,
        directory: line.ends_with('/'),
        only_in: anchored.map(|_| directory.clone()),
        git,
    })
}

/// Returns globs that together match the last component of every path a pattern of `rg` takes, as
/// `-g` and an ignore file write it.
pub(crate) fn last_components(pattern: &str) -> Vec<Glob> {
    let alternatives = match pattern.split_once('{') {
        None => vec![pattern.to_owned()],
        Some((before, rest)) => match rest.split_once('}') {
            Some((choices, after)) if !choices.contains('{') && !after.contains('{') => choices
                .split(',')
                .map(|choice| format!("{before}{choice}{after}"))
                .collect(),
            _ => return vec![Glob::any()],
        },
    };
    alternatives
        .iter()
        .map(|path| {
            // An empty glob names nothing, and leaves `rg` to read what it would without it.
            let name = path.trim_end_matches('/').rsplit('/').next();
            name.filter(|name| !name.is_empty())
                .and_then(Glob::parse)
                .unwrap_or_else(Glob::any)
        })
        .collect()
}
