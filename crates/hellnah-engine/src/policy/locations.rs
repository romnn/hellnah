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
//! An execution is outside a location only by its object, the file the kernel or interpreter
//! opens, as a program is trusted by the file a link to it leads to.

use std::collections::BTreeMap;

use super::Policy;
use crate::execution::{Effect, EffectKind, Recursion};
use crate::fs::FsView;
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

impl Locations {
    pub(crate) fn new(policy: &Policy, context: &Context) -> Self {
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
        by_name.insert("tmp".to_owned(), trees(&context.tmp));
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
    pub(crate) fn union(&self, names: &[String]) -> Location {
        let mut union = Location::default();
        for name in names {
            if let Some(location) = self.by_name.get(name) {
                union.patterns.extend(location.patterns.iter().cloned());
                union.unresolved |= location.unresolved;
            }
        }
        union
    }

    /// Returns whether a program file is one the policy trusts, matched exactly.
    pub(crate) fn trusts_program(&self, place: &Place) -> bool {
        let Some(programs) = self.by_name.get(PROGRAMS) else {
            return false;
        };
        match place {
            Place::Exact(path) => programs.holds(path, false) == Truth::Yes,
            Place::Below(_) | Place::Unknown => false,
        }
    }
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

impl Location {
    /// Returns whether the definite answer of some pattern holds, and unknown when an
    /// unresolved pattern could still make it hold.
    fn any(&self, test: impl Fn(&PathPattern) -> bool) -> Truth {
        if self.patterns.iter().any(test) {
            Truth::Yes
        } else if self.unresolved {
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

    fn may_hold_at_or_below(&self, path: &AbsPath, fold: bool) -> Truth {
        self.any(|pattern| pattern.could_match_at_or_below(path, fold))
    }

    /// Returns whether the filesystem has a path strictly below `path` in this location,
    /// ignoring case, through symlinks when `follow_links` is set.
    fn holds_below(&self, path: &AbsPath, view: &FsView<'_>, follow_links: bool) -> Truth {
        let found = Truth::any(
            self.patterns
                .iter()
                .map(|pattern| view.subtree_matches(path, pattern, true, follow_links)),
        );
        if self.unresolved {
            found.or(Truth::Unknown)
        } else {
            found
        }
    }

    /// Returns whether the effect acts on a path in this location, by its name or its object.
    pub(crate) fn inside(&self, effect: &Effect, view: &FsView<'_>) -> Truth {
        let target = &effect.target;
        self.place_inside(&target.name, effect.recursion, view)
            .or(self.place_inside(&target.object, effect.recursion, view))
    }

    /// Returns whether the effect acts on a path not in this location, by its name or its
    /// object.
    ///
    /// What an execution runs is its object, so a script reached through a symlink into the
    /// location runs from inside it, as a program does.
    pub(crate) fn outside(&self, effect: &Effect, view: &FsView<'_>) -> Truth {
        let target = &effect.target;
        let object = self.place_outside(&target.object, effect.recursion, view);
        if effect.kind == EffectKind::Execute {
            return object;
        }
        self.place_outside(&target.name, effect.recursion, view)
            .or(object)
    }

    fn place_inside(&self, place: &Place, recursion: Recursion, view: &FsView<'_>) -> Truth {
        match place {
            Place::Exact(path) => {
                let direct = self.holds(path, true);
                if direct == Truth::Yes || recursion == Recursion::No {
                    return direct;
                }
                let below = self.holds_below(path, view, recursion.may_follow_links());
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

    fn place_outside(&self, place: &Place, recursion: Recursion, view: &FsView<'_>) -> Truth {
        match place {
            Place::Exact(path) => {
                let direct = self.holds(path, false).not();
                if direct == Truth::Yes || recursion == Recursion::No {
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
