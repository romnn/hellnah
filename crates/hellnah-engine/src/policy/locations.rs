//! Locations: named sets of paths, and whether an effect acts inside or outside them.
//!
//! A location is a set of path patterns, where `**` matches zero or more components, so
//! `~/.cache/**` holds `~/.cache` and everything below it and `/` holds only the root.
//! A recursive effect on a directory acts on every path below it too, so `rm -rf ~` acts on a
//! location `~/.ssh/**` when that directory exists.
//!
//! Every answer errs toward the restriction a rule expresses.
//! A filesystem may not tell `.ENV` from `.env`, so a path is inside a location that restricts
//! it, the `inside` of a rule, when it matches ignoring case, and inside a location that lifts a
//! restriction, the `outside` of a rule, only when it matches exactly.
//! A recursive walk that may follow symlinks may leave any location through one.

use std::collections::BTreeMap;

use super::Policy;
use crate::execution::{Effect, Probe, Recursion};
use crate::fs::{Entry, Filesystem, FsView};
use crate::path::{AbsPath, Place};
use crate::pattern::PathPattern;
use crate::request::Context;
use crate::truth::Truth;

/// The location whose files are trusted programs, the only ones an allow may run.
pub(crate) const PROGRAMS: &str = "programs";

/// The locations of a policy, resolved for one request's context.
#[derive(Clone, Debug)]
pub(crate) struct Locations {
    by_name: BTreeMap<String, Location>,
}

/// A set of paths.
#[derive(Clone, Debug, Default)]
pub(crate) struct Location {
    patterns: Vec<PathPattern>,
    /// Whether some pattern could not be resolved, such as `~` without a known home, so the
    /// set may hold any path.
    unresolved: bool,
}

/// The location of the files whose contents are the ones `HEAD` has for them, which only
/// `outside()` reads: a file that may not be one counts as outside it.
pub(crate) const COMMITTED: &str = "committed";

impl Locations {
    /// Builds the locations of a request, reading `fs` for the system's aliases of the
    /// temporary directories.
    pub(crate) fn new(policy: &Policy, context: &Context, fs: &dyn Filesystem) -> Self {
        let home = context.home().and_then(AbsPath::parse);
        // Reported roots are directories, taken literally whatever characters they hold.
        let trees = |roots: &[String]| {
            let mut location = Location::default();
            for root in roots {
                match AbsPath::parse(root) {
                    Some(path) => location.patterns.push(PathPattern::tree(&path)),
                    None => location.unresolved = true,
                }
            }
            location
        };
        let mut by_name = BTreeMap::new();
        by_name.insert("workspace".to_owned(), trees(&context.workspace));
        let mut tmp = context.tmp.clone();
        tmp.extend(context.tmp.iter().filter_map(|root| system_alias(root, fs)));
        by_name.insert("tmp".to_owned(), trees(&tmp));
        let home_roots: Vec<String> = home.iter().map(|home| home.as_str().to_owned()).collect();
        let mut home_location = trees(&home_roots);
        home_location.unresolved |= home.is_none();
        by_name.insert("home".to_owned(), home_location);
        by_name.insert("root".to_owned(), trees(&["/".to_owned()]));
        for (name, written) in policy.location_patterns() {
            by_name.insert(name.clone(), patterns(written, home.as_ref()));
        }
        Self { by_name }
    }

    /// Returns the union of the named locations.
    pub(crate) fn of(&self, names: &[String]) -> Union<'_> {
        Union(
            names
                .iter()
                .filter_map(|name| self.by_name.get(name))
                .collect(),
        )
    }

    /// Returns whether a program file is one the policy trusts, matched exactly.
    pub(crate) fn trusts_program(&self, place: &Place) -> bool {
        let Some(programs) = self.by_name.get(PROGRAMS) else {
            return false;
        };
        match place {
            Place::Exact(path) => programs
                .patterns
                .iter()
                .any(|pattern| pattern.matches(path, false)),
            Place::Below(_) | Place::Unknown => false,
        }
    }
}

/// Returns whether a file is in [`COMMITTED`], as the git on the harness's `PATH` tells where the
/// policy trusts it.
pub(crate) fn is_committed(
    file: &Place,
    locations: &Locations,
    context: &Context,
    view: &FsView<'_>,
) -> bool {
    let (Place::Exact(path), Some(Some(directories))) = (file, context.environment.get("PATH"))
    else {
        return false;
    };
    let cwd = view
        .resolve(&context.cwd, true)
        .map_or(Place::Unknown, Place::Exact);
    let git = view.find_program(&cwd, directories, "git");
    let Place::Exact(program) = &git else {
        return false;
    };
    locations.trusts_program(&git)
        && Probe::new(path.parent(), program.clone(), context)
            .is_some_and(|probe| view.committed(&probe, path))
}

/// The links macOS puts in `/`, which make `/private/tmp` and `/private/var` the names of the
/// temporary directories under `/tmp` and `/var`; elsewhere such a link may be anyone's.
const SYSTEM_ALIASES: &[(&str, &str)] = if cfg!(target_os = "macos") {
    &[("/tmp", "/private/tmp"), ("/var", "/private/var")]
} else {
    &[]
};

/// Returns the name a temporary directory has under one of the system's aliases, such as
/// `/private/tmp` for `/tmp`, or `None` when it has no other.
///
/// The alias counts only when the link leads where the system's does and the directory it
/// names is a directory, so that no link the agent may make, and no `..` that a link changes
/// the meaning of, widens `tmp`.
fn system_alias(root: &str, fs: &dyn Filesystem) -> Option<String> {
    if root
        .split('/')
        .any(|component| component == "." || component == "..")
    {
        return None;
    }
    let (link, target, rest) = SYSTEM_ALIASES.iter().find_map(|&(link, target)| {
        let rest = root.strip_prefix(link)?;
        (rest.is_empty() || rest.starts_with('/')).then_some((link, target, rest))
    })?;
    let Some(Entry::Symlink(written)) = fs.entry(&AbsPath::parse(link)?) else {
        return None;
    };
    if written.trim_end_matches('/') != target && written != target.get(1..)? {
        return None;
    }
    let alias = AbsPath::parse(&format!("{target}{rest}"))?;
    (fs.entry(&alias) == Some(Entry::Directory)).then(|| alias.as_str().to_owned())
}

/// Returns the location that patterns as a policy writes them name, with `~` for `home`.
///
/// A pattern that cannot be anchored, or that does not parse, leaves the location unresolved.
fn patterns(written: &[String], home: Option<&AbsPath>) -> Location {
    let mut location = Location::default();
    for pattern in written {
        let anchored = if let Some(rest) = pattern.strip_prefix('~') {
            home.and_then(|home| PathPattern::below_literal(home, rest))
        } else if pattern.starts_with("**") {
            PathPattern::parse(&format!("/{pattern}"))
        } else {
            PathPattern::parse(pattern)
        };
        match anchored {
            Some(anchored) => location.patterns.push(anchored),
            None => location.unresolved = true,
        }
    }
    location
}

/// The union of named locations, which borrows them.
pub(crate) struct Union<'a>(Vec<&'a Location>);

impl Union<'_> {
    fn patterns(&self) -> impl Iterator<Item = &PathPattern> {
        self.0.iter().flat_map(|location| &location.patterns)
    }

    fn unresolved(&self) -> bool {
        self.0.iter().any(|location| location.unresolved)
    }

    /// Returns whether the definite answer of some pattern holds, and unknown when an
    /// unresolved pattern could still make it hold.
    fn any(&self, test: impl Fn(&PathPattern) -> bool) -> Truth {
        if self.patterns().any(test) {
            Truth::Yes
        } else if self.unresolved() {
            Truth::Unknown
        } else {
            Truth::No
        }
    }

    fn holds(&self, path: &AbsPath, fold: bool) -> Truth {
        self.any(|pattern| pattern.matches(path, fold))
    }

    fn holds_subtree(&self, path: &AbsPath, fold: bool) -> Truth {
        self.any(|pattern| pattern.covers_subtree(path, fold))
    }

    /// Returns whether `inside` may hold for some paths at or below `path` and not for others.
    pub(crate) fn divides(&self, path: &AbsPath) -> bool {
        self.holds_subtree(path, true) == Truth::No
    }

    /// Returns the paths strictly below `path` in this location that a walk of `recursion` may
    /// reach, or `None` where they are not surely all known.
    pub(crate) fn paths_below(
        &self,
        path: &AbsPath,
        view: &FsView<'_>,
        recursion: &Recursion,
    ) -> Option<Vec<AbsPath>> {
        let patterns: Vec<&PathPattern> = self.patterns().collect();
        view.matches_below(path, &patterns, recursion)
    }

    fn may_hold_at_or_below(&self, path: &AbsPath, fold: bool) -> Truth {
        self.any(|pattern| pattern.could_match_at_or_below(path, fold))
    }

    /// Returns whether the filesystem has a path strictly below `path` in this location,
    /// ignoring case, that a walk of `recursion` reaches.
    fn holds_below(&self, path: &AbsPath, view: &FsView<'_>, recursion: &Recursion) -> Truth {
        let patterns: Vec<&PathPattern> = self.patterns().collect();
        let found = view.subtree_matches(path, &patterns, true, recursion);
        if self.unresolved() {
            found.or(Truth::Unknown)
        } else {
            found
        }
    }

    /// Returns whether the effect acts on a path in this location, by its name or its object.
    pub(crate) fn inside(&self, effect: &Effect, view: &FsView<'_>) -> Truth {
        let target = &effect.target;
        let by_name = self.place_inside(&target.name, &effect.recursion, view);
        if by_name == Truth::Yes || target.name == target.object {
            return by_name;
        }
        by_name.or(self.place_inside(&target.object, &effect.recursion, view))
    }

    /// Returns whether the effect acts on a path not in this location, by its name or its
    /// object.
    pub(crate) fn outside(&self, effect: &Effect, view: &FsView<'_>) -> Truth {
        let target = &effect.target;
        let by_name = self.place_outside(&target.name, &effect.recursion, view);
        if by_name == Truth::Yes || target.name == target.object {
            return by_name;
        }
        by_name.or(self.place_outside(&target.object, &effect.recursion, view))
    }

    fn place_inside(&self, place: &Place, recursion: &Recursion, view: &FsView<'_>) -> Truth {
        match place {
            Place::Exact(path) => {
                let direct = self.holds(path, true);
                if direct == Truth::Yes || *recursion == Recursion::No {
                    return direct;
                }
                let below = self.holds_below(path, view, recursion);
                direct.or(below.and(recursion.reaches_below()))
            }
            Place::Below(path) => {
                if self.holds_subtree(path, true) == Truth::Yes {
                    Truth::Yes
                } else if self.may_hold_at_or_below(path, true) == Truth::No {
                    Truth::No
                } else {
                    Truth::Unknown
                }
            }
            Place::Unknown => Truth::Unknown,
        }
    }

    fn place_outside(&self, place: &Place, recursion: &Recursion, view: &FsView<'_>) -> Truth {
        match place {
            Place::Exact(path) => {
                let direct = self.holds(path, false).not();
                if direct == Truth::Yes || *recursion == Recursion::No {
                    return direct;
                }
                // The path is in the location, but the tree below it may reach further:
                // lexically, or through a symlink when the walk follows them.
                let below = if self.holds_subtree(path, false) != Truth::Yes {
                    Truth::Unknown
                } else if recursion.may_follow_links() {
                    view.subtree_has_links(path)
                } else {
                    Truth::No
                };
                direct.or(below.and(recursion.reaches_below()))
            }
            Place::Below(path) => {
                if self.holds_subtree(path, false) == Truth::Yes {
                    Truth::No
                } else if self.may_hold_at_or_below(path, false) == Truth::No {
                    Truth::Yes
                } else {
                    Truth::Unknown
                }
            }
            Place::Unknown => Truth::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::Fixture;
    use crate::request::Environment;

    /// `TMPDIR` takes the system's alias only on macOS, and only for a directory, named
    /// without `..`, under a link that leads where the system's does.
    #[test]
    fn tmpdir_takes_only_the_system_alias() {
        let mut fixture = Fixture::default();
        fixture.add_link("/var", "private/var").unwrap();
        fixture.add_link("/private/var/folders/x/L", "/h").unwrap();
        fixture.add_path("/private/var/folders/x/F").unwrap();
        fixture.add_directory(AbsPath::parse("/private/var/folders/x/T").unwrap());
        fixture.add_link("/tmp", "/h").unwrap();
        for (tmpdir, alias) in [
            ("/var/folders/x/T/", Some("/private/var/folders/x/T")),
            ("/var/folders/x/L", None),
            ("/var/folders/x/F", None),
            ("/var/folders/x/L/../T", None),
            ("/tmp", None),
        ] {
            let environment = Environment {
                tmpdir: Some(tmpdir.to_owned()),
                ..Environment::default()
            };
            let context = Context::reported("/w".to_owned(), &environment);
            let root = context.tmp.get(1).unwrap();
            assert_eq!(
                system_alias(root, &fixture).as_deref(),
                alias.filter(|_| cfg!(target_os = "macos")),
                "for {tmpdir:?}"
            );
        }
    }
}
