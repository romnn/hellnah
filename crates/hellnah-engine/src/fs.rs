//! Reading the filesystem the way the operations will, and what an earlier command changed.
//!
//! The engine reads the filesystem only through [`Filesystem`], so policy examples and tests run
//! against a fixture while the hook reads the real disk.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

use crate::path::AbsPath;
use crate::pattern::{Glob, PathPattern};
use crate::truth::Truth;

/// What a path names, without following a final symlink.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    /// Nothing exists there.
    Missing,
    /// A directory.
    Directory,
    /// A character device, such as `/dev/null`.
    Device,
    /// Anything else that is not a symlink, such as a regular file.
    File {
        /// Whether the user the engine runs as, which is the shell's, may execute it.
        executable: Truth,
    },
    /// A symlink with its target as written.
    Symlink(String),
}

/// Read access to a filesystem.
pub trait Filesystem {
    /// Returns what `path` names, without following its final component, or `None` when that
    /// cannot be read.
    fn entry(&self, path: &AbsPath) -> Option<Entry>;

    /// Returns the names in a directory, following symlinks, or `None` when it cannot be listed
    /// or holds more than `limit` names.
    fn list(&self, path: &AbsPath, limit: usize) -> Option<Vec<String>>;
}

/// The host's filesystem.
#[derive(Clone, Copy, Debug, Default)]
pub struct RealFilesystem;

impl Filesystem for RealFilesystem {
    fn entry(&self, path: &AbsPath) -> Option<Entry> {
        match std::fs::symlink_metadata(path.as_str()) {
            Ok(metadata) if metadata.is_symlink() => std::fs::read_link(path.as_str())
                .ok()
                .and_then(|target| target.to_str().map(|text| Entry::Symlink(text.to_owned()))),
            Ok(metadata) if metadata.is_dir() => Some(Entry::Directory),
            Ok(metadata) if is_character_device(&metadata) => Some(Entry::Device),
            Ok(_) => Some(Entry::File {
                executable: executable(path),
            }),
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                Some(Entry::Missing)
            }
            Err(_) => None,
        }
    }

    fn list(&self, path: &AbsPath, limit: usize) -> Option<Vec<String>> {
        let entries = match std::fs::read_dir(path.as_str()) {
            Ok(entries) => entries,
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                return Some(Vec::new());
            }
            Err(_) => return None,
        };
        let mut names = Vec::new();
        for entry in entries {
            if names.len() == limit {
                return None;
            }
            names.push(entry.ok()?.file_name().into_string().ok()?);
        }
        Some(names)
    }
}

#[cfg(unix)]
fn is_character_device(metadata: &std::fs::Metadata) -> bool {
    std::os::unix::fs::FileTypeExt::is_char_device(&metadata.file_type())
}

#[cfg(not(unix))]
const fn is_character_device(_: &std::fs::Metadata) -> bool {
    false
}

/// Returns whether this process may execute a file, as the kernel decides for its effective
/// user with ACLs and mount options, the way the shell's `PATH` search asks.
#[cfg(unix)]
fn executable(path: &AbsPath) -> Truth {
    use rustix::fs::{Access, AtFlags, CWD, accessat};
    match accessat(CWD, path.as_str(), Access::EXEC_OK, AtFlags::EACCESS) {
        Ok(()) => Truth::Yes,
        Err(rustix::io::Errno::ACCESS) => Truth::No,
        Err(_) => Truth::Unknown,
    }
}

#[cfg(not(unix))]
const fn executable(_: &AbsPath) -> Truth {
    Truth::Unknown
}

/// An in-memory filesystem for policy examples and tests.
///
/// Every ancestor of a listed path is a directory.
#[derive(Clone, Debug, Default)]
pub(crate) struct Fixture {
    entries: BTreeMap<AbsPath, Entry>,
}

impl Fixture {
    /// Adds a file the shell may not execute, or a directory when the text ends with `/`.
    pub(crate) fn add_path(&mut self, text: &str) -> Option<()> {
        let path = AbsPath::parse(text)?;
        let entry = if text.ends_with('/') {
            Entry::Directory
        } else {
            Entry::File {
                executable: Truth::No,
            }
        };
        self.entries.insert(path, entry);
        Some(())
    }

    /// Adds a file the shell may execute.
    pub(crate) fn add_executable(&mut self, text: &str) -> Option<()> {
        let entry = Entry::File {
            executable: Truth::Yes,
        };
        self.entries.insert(AbsPath::parse(text)?, entry);
        Some(())
    }

    /// Adds a character device.
    pub(crate) fn add_device(&mut self, text: &str) -> Option<()> {
        self.entries.insert(AbsPath::parse(text)?, Entry::Device);
        Some(())
    }

    /// Adds a directory.
    pub(crate) fn add_directory(&mut self, path: AbsPath) {
        self.entries.entry(path).or_insert(Entry::Directory);
    }

    /// Returns every entry the fixture lists, by path, without the directories it implies.
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn entries(&self) -> impl Iterator<Item = (&AbsPath, &Entry)> {
        self.entries.iter()
    }

    /// Adds a symlink at `link` pointing to `target` as written.
    pub(crate) fn add_link(&mut self, link: &str, target: &str) -> Option<()> {
        self.entries
            .insert(AbsPath::parse(link)?, Entry::Symlink(target.to_owned()));
        Some(())
    }

    /// Resolves every symlink in `path`, the final component included.
    fn follow(&self, path: &AbsPath) -> Option<AbsPath> {
        let mut current = AbsPath::root();
        let mut pending: Vec<String> = path.components().rev().map(str::to_owned).collect();
        let mut hops = 0;
        while let Some(component) = pending.pop() {
            match component.as_str() {
                "." => continue,
                ".." => {
                    current = current.parent();
                    continue;
                }
                _ => {}
            }
            let next = current.child(&component);
            match self.entries.get(&next) {
                Some(Entry::Symlink(target)) => {
                    hops += 1;
                    if hops > MAX_SYMLINK_HOPS {
                        return None;
                    }
                    if target.starts_with('/') {
                        current = AbsPath::root();
                    }
                    for part in target.split('/').rev().filter(|part| !part.is_empty()) {
                        pending.push(part.to_owned());
                    }
                }
                _ => current = next,
            }
        }
        Some(current)
    }
}

impl Filesystem for Fixture {
    fn entry(&self, path: &AbsPath) -> Option<Entry> {
        let parent = self.follow(&path.parent())?;
        let path = match path.file_name() {
            Some(name) => parent.child(name),
            None => return Some(Entry::Directory),
        };
        if let Some(entry) = self.entries.get(&path) {
            return Some(entry.clone());
        }
        let has_descendant = self
            .entries
            .keys()
            .any(|key| key != &path && key.is_at_or_below(&path));
        Some(if has_descendant || path == AbsPath::root() {
            Entry::Directory
        } else {
            Entry::Missing
        })
    }

    fn list(&self, path: &AbsPath, limit: usize) -> Option<Vec<String>> {
        let directory = self.follow(path)?;
        let names: BTreeSet<String> = self
            .entries
            .keys()
            .filter(|key| key.is_at_or_below(&directory) && **key != directory)
            .filter_map(|key| {
                let depth = directory.components().count();
                key.components().nth(depth).map(str::to_owned)
            })
            .collect();
        (names.len() <= limit).then(|| names.into_iter().collect())
    }
}

/// How many symlinks one resolution may follow, as Linux allows.
const MAX_SYMLINK_HOPS: u32 = 40;

/// How many directory entries one decision may read, beyond which a search is unknown.
const MAX_ENTRIES_READ: u32 = 4096;

/// Paths that earlier commands on the same path of the walk may have changed.
///
/// A write, delete or unknown effect on a path changes that path, everything below it and the
/// listing of its parent; an opaque execution changes everything.
/// An effect that only opens a path for output writes it instead: what the path names keeps
/// its kind, an absent path may now be a regular file, and its parent may list it.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Changes {
    everything: bool,
    paths: BTreeSet<AbsPath>,
    /// Paths an open for output may have written, whose kind it left as it was.
    written: BTreeSet<AbsPath>,
    /// Symlinks the command made, by path, with their targets as written, which is all that
    /// is known at those changed paths.
    links: BTreeMap<AbsPath, String>,
}

impl Changes {
    /// Records a change to `path` and everything below it.
    pub(crate) fn record(&mut self, path: &AbsPath) {
        if !self.everything {
            self.paths.insert(path.clone());
            self.links.retain(|link, _| !link.is_at_or_below(path));
        }
    }

    /// Records that an open for output may have written `path`.
    pub(crate) fn write(&mut self, path: &AbsPath) {
        if !self.everything {
            self.written.insert(path.clone());
        }
    }

    /// Records that anything may have changed.
    pub(crate) fn record_everything(&mut self) {
        self.everything = true;
        self.paths.clear();
        self.written.clear();
        self.links.clear();
    }

    /// Records a symlink the command made at a path it changed.
    pub(crate) fn link(&mut self, path: AbsPath, target: String) {
        if !self.everything {
            self.links.insert(path, target);
        }
    }

    /// Adds the changes another path of the walk made, keeping only the links both made.
    pub(crate) fn merge(&mut self, other: &Self) {
        let links: BTreeMap<AbsPath, String> = self
            .links
            .iter()
            .filter(|&(path, target)| other.links.get(path) == Some(target))
            .map(|(path, target)| (path.clone(), target.clone()))
            .collect();
        if other.everything {
            self.record_everything();
        } else {
            for path in &other.paths {
                self.record(path);
            }
            for path in &other.written {
                self.write(path);
            }
            self.links = links;
        }
    }

    /// Records every change `other` holds as one whose result is not known, as a step that may
    /// run before or after this one leaves it.
    pub(crate) fn unknown(&mut self, other: &Self) {
        if other.everything {
            self.record_everything();
            return;
        }
        for path in other.paths.iter().chain(other.links.keys()) {
            self.record(path);
        }
        for path in &other.written {
            self.write(path);
        }
    }

    /// Returns what this records beyond `before`, which it grew from.
    pub(crate) fn since(&self, before: &Self) -> Self {
        if self.everything {
            let mut all = Self::default();
            if !before.everything {
                all.record_everything();
            }
            return all;
        }
        // A link `before` knew that this no longer has, as one removed or replaced, is a change
        // too, though its path was already recorded.
        let unlinked = before
            .links
            .iter()
            .filter(|&(path, target)| self.links.get(path) != Some(target))
            .map(|(path, _)| path);
        Self {
            everything: false,
            paths: self
                .paths
                .difference(&before.paths)
                .chain(unlinked)
                .cloned()
                .collect(),
            written: self.written.difference(&before.written).cloned().collect(),
            links: self
                .links
                .iter()
                .filter(|&(path, target)| before.links.get(path) != Some(target))
                .map(|(path, target)| (path.clone(), target.clone()))
                .collect(),
        }
    }

    /// Returns whether this records a change to some path that `other` leaves alone.
    pub(crate) fn reaches_beyond(&self, other: &Self) -> bool {
        if other.everything {
            return false;
        }
        let covered = |path: &AbsPath| {
            other
                .paths
                .iter()
                .any(|changed| path.is_at_or_below(changed))
                || other.written.contains(path)
                || other.links.contains_key(path)
        };
        self.everything
            || self.paths.iter().any(|path| !covered(path))
            || self.written.iter().any(|path| !covered(path))
            || self.links.keys().any(|path| !covered(path))
    }

    /// Returns whether `path` itself may have changed.
    fn path_changed(&self, path: &AbsPath) -> bool {
        self.everything
            || self
                .paths
                .iter()
                .any(|changed| path.is_at_or_below(changed))
    }

    /// Returns whether a directory may list names other than the filesystem shows: names a
    /// change created or removed in it, or a write may have created.
    fn listing_changed(&self, directory: &AbsPath) -> bool {
        self.everything
            || self
                .paths
                .iter()
                .any(|changed| changed.parent() == *directory || directory.is_at_or_below(changed))
            || self
                .written
                .iter()
                .any(|written| written.parent() == *directory)
    }

    /// Returns whether an open for output may have written `path`.
    fn written(&self, path: &AbsPath) -> bool {
        self.written.contains(path)
    }
}

/// The filesystem as one point of the walk sees it.
#[derive(Clone, Copy)]
pub(crate) struct FsView<'a> {
    pub(crate) fs: &'a dyn Filesystem,
    pub(crate) changes: &'a Changes,
    /// Directory entries read so far in this decision.
    pub(crate) work: &'a Cell<u32>,
}

impl FsView<'_> {
    /// Reads an entry, or returns `None` once the decision's budget is spent.
    fn entry(&self, path: &AbsPath) -> Option<Entry> {
        self.spend(1)?;
        self.fs.entry(path)
    }

    /// Lists a directory within what is left of the decision's budget, charged before the
    /// listing is read.
    fn list(&self, path: &AbsPath) -> Option<Vec<String>> {
        let left = MAX_ENTRIES_READ.saturating_sub(self.work.get());
        let names = self
            .fs
            .list(path, usize::try_from(left).unwrap_or(usize::MAX))?;
        self.spend(u32::try_from(names.len()).unwrap_or(u32::MAX))?;
        Some(names)
    }

    /// Returns whether the filesystem shows a device at a path, whatever the command changed.
    ///
    /// The lookup is outside the decision's budget, which a large search may have spent: the
    /// command text bounds how many devices it names.
    pub(crate) fn is_device(&self, path: &AbsPath) -> bool {
        self.fs.entry(path) == Some(Entry::Device)
    }

    /// Returns what a resolved path names, or `None` when that is unknown or changed.
    ///
    /// A written path names what it did, except that an absent one may now be a file, and that
    /// a file may now hold anything, so whether it runs as a program is unknown.
    pub(crate) fn entry_of(&self, path: &AbsPath) -> Option<Entry> {
        if let Some(target) = self.changes.links.get(path) {
            return Some(Entry::Symlink(target.clone()));
        }
        if self.changes.path_changed(path) {
            return None;
        }
        let entry = self.entry(path)?;
        if !self.changes.written(path) {
            return Some(entry);
        }
        match entry {
            Entry::Missing => None,
            Entry::File { .. } => Some(Entry::File {
                executable: Truth::Unknown,
            }),
            Entry::Directory | Entry::Device | Entry::Symlink(_) => Some(entry),
        }
    }

    /// Returns whether a resolved path names a regular file for certain.
    ///
    /// A path a command may have written but that was absent is not one: the write may not
    /// have happened, as `touch -c` leaves an absent path absent.
    pub(crate) fn is_regular_file(&self, path: &AbsPath) -> bool {
        matches!(self.entry_of(path), Some(Entry::File { .. }))
    }

    fn spend(&self, amount: u32) -> Option<()> {
        let total = self.work.get().saturating_add(amount);
        self.work.set(total);
        (total <= MAX_ENTRIES_READ).then_some(())
    }

    /// Resolves an absolute path text the way the kernel does, or returns `None` when that
    /// depends on something unknown.
    ///
    /// Symlinks are resolved component by component and `..` is applied after each one.
    /// The final component is followed only for `follow_final`, or when the text ends in `/`.
    pub(crate) fn resolve(&self, text: &str, follow_final: bool) -> Option<AbsPath> {
        let follow_final = follow_final || text.ends_with('/');
        let mut pending: Vec<String> = text
            .split('/')
            .rev()
            .filter(|component| !component.is_empty())
            .map(str::to_owned)
            .collect();
        let mut current = AbsPath::root();
        let mut hops = 0;
        while let Some(component) = pending.pop() {
            match component.as_str() {
                "." => continue,
                ".." => {
                    current = current.parent();
                    continue;
                }
                _ => {}
            }
            let next = current.child(&component);
            let link = self.changes.links.get(&next);
            if link.is_none() && self.changes.path_changed(&next) {
                return None;
            }
            if pending.is_empty() && !follow_final {
                current = next;
                continue;
            }
            let entry = match link {
                Some(target) => Entry::Symlink(target.clone()),
                None => self.entry(&next)?,
            };
            match entry {
                Entry::Symlink(target) => {
                    hops += 1;
                    if hops > MAX_SYMLINK_HOPS {
                        return None;
                    }
                    if target.starts_with('/') {
                        current = AbsPath::root();
                    }
                    for part in target.split('/').rev().filter(|part| !part.is_empty()) {
                        pending.push(part.to_owned());
                    }
                }
                Entry::Missing | Entry::Directory | Entry::Device | Entry::File { .. } => {
                    current = next;
                }
            }
        }
        Some(current)
    }

    /// Returns whether `path` is an existing directory, following symlinks.
    pub(crate) fn is_directory(&self, path: &AbsPath) -> Truth {
        match self.resolve(path.as_str(), true) {
            None => Truth::Unknown,
            Some(physical) => match self.entry(&physical) {
                Some(Entry::Directory) => Truth::Yes,
                Some(Entry::Missing | Entry::Device | Entry::File { .. } | Entry::Symlink(_)) => {
                    Truth::No
                }
                None => Truth::Unknown,
            },
        }
    }

    /// Returns whether some path strictly below `root` matches `pattern` on the filesystem.
    ///
    /// A walk that follows links, `follow_links`, can reach anywhere through a symlink inside
    /// the tree, so meeting one makes the answer unknown unless the link itself matches.
    pub(crate) fn subtree_matches(
        &self,
        root: &AbsPath,
        pattern: &PathPattern,
        fold: bool,
        follow_links: bool,
    ) -> Truth {
        let search = pattern.search_from(root, fold);
        if search.is_dead() && !follow_links {
            return Truth::No;
        }
        self.walk_subtree(root, search, follow_links)
    }

    /// Returns whether the tree below `root` holds a symlink, through which a walk that follows
    /// links may leave it.
    pub(crate) fn subtree_has_links(&self, root: &AbsPath) -> Truth {
        let Some(nothing) = PathPattern::parse("/") else {
            return Truth::Unknown;
        };
        let search = nothing.search_from(root, false);
        match self.walk_subtree(root, search, true) {
            Truth::No => Truth::No,
            Truth::Yes | Truth::Unknown => Truth::Unknown,
        }
    }

    fn walk_subtree(
        &self,
        root: &AbsPath,
        search: crate::pattern::PatternSearch<'_>,
        follow_links: bool,
    ) -> Truth {
        // A change reaches only the paths it names, so the rest of the tree still decides.
        if self.changes.path_changed(root) {
            return Truth::Unknown;
        }
        let mut result = Truth::No;
        let mut stack = vec![(root.clone(), search)];
        while let Some((directory, search)) = stack.pop() {
            let probed = if follow_links {
                None
            } else {
                search.literal_next()
            };
            let names = if let Some(names) = probed {
                names
            } else {
                if self.changes.listing_changed(&directory) {
                    result = Truth::Unknown;
                }
                let Some(names) = self.list(&directory) else {
                    result = Truth::Unknown;
                    continue;
                };
                names
            };
            for name in names {
                let next = search.step(&name);
                if next.is_dead() && !follow_links {
                    continue;
                }
                let child = directory.child(&name);
                let Some(entry) = self.entry_of(&child) else {
                    result = Truth::Unknown;
                    continue;
                };
                if entry == Entry::Missing {
                    continue;
                }
                if next.accepts() {
                    return Truth::Yes;
                }
                match entry {
                    Entry::Directory => stack.push((child, next)),
                    Entry::Symlink(_) if follow_links => result = Truth::Unknown,
                    Entry::Symlink(_) | Entry::Missing | Entry::Device | Entry::File { .. } => {}
                }
            }
        }
        result
    }

    /// Expands a shell glob whose components are each a literal name or a pattern.
    ///
    /// `prefix` is the word text before the first component, `/` for an absolute glob and empty
    /// for a relative one, and `start` is the physical directory it names.
    /// Each directory is resolved and checked for changes as the kernel will list it, after
    /// symlinks and `..`.
    /// `dot_entries` makes a pattern that starts with `.` match `.` and `..` too, as dash and
    /// bash before 5.2 do.
    pub(crate) fn expand_glob(
        &self,
        prefix: &str,
        start: &AbsPath,
        components: &[GlobComponent],
        dot_entries: bool,
    ) -> GlobExpansion {
        let mut candidates = vec![(prefix.to_owned(), start.clone())];
        let mut needs_existence_check = false;
        for component in components {
            let mut next = Vec::new();
            for (text, directory) in candidates {
                let joined = |name: &str| {
                    if text.is_empty() || text.ends_with('/') {
                        format!("{text}{name}")
                    } else {
                        format!("{text}/{name}")
                    }
                };
                match component {
                    GlobComponent::Literal(name) => {
                        let Some(physical) = self.resolve(&format!("{directory}/{name}"), true)
                        else {
                            return GlobExpansion::Unknown;
                        };
                        next.push((joined(name), physical));
                        needs_existence_check = true;
                    }
                    GlobComponent::Pattern(glob) => {
                        if self.changes.listing_changed(&directory) {
                            return GlobExpansion::Unknown;
                        }
                        let Some(mut names) = self.list(&directory) else {
                            return GlobExpansion::Unknown;
                        };
                        if dot_entries {
                            names.extend([".".to_owned(), "..".to_owned()]);
                        }
                        names.sort();
                        for name in names {
                            let hidden_allowed = glob.starts_with_dot() || !name.starts_with('.');
                            if !hidden_allowed || !glob.matches(&name, false) {
                                continue;
                            }
                            let Some(physical) = self.resolve(&format!("{directory}/{name}"), true)
                            else {
                                return GlobExpansion::Unknown;
                            };
                            next.push((joined(&name), physical));
                        }
                        needs_existence_check = false;
                    }
                }
            }
            candidates = next;
        }
        let mut words = Vec::new();
        for (text, path) in candidates {
            if needs_existence_check {
                match self.entry_of(&path) {
                    Some(Entry::Missing) => continue,
                    Some(_) => {}
                    None => return GlobExpansion::Unknown,
                }
            }
            words.push(text);
        }
        if words.is_empty() {
            GlobExpansion::NoMatch
        } else {
            GlobExpansion::Matches(words)
        }
    }
}

/// One `/`-separated component of a shell glob.
#[derive(Clone, Debug)]
pub(crate) enum GlobComponent {
    Literal(String),
    Pattern(Glob),
}

/// The words a glob expands to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GlobExpansion {
    /// The matching paths, sorted, written relative to the glob's own prefix.
    Matches(Vec<String>),
    /// Nothing matched.
    NoMatch,
    /// The listing depends on something unknown.
    Unknown,
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::{Changes, Entry, Fixture, FsView, GlobComponent, GlobExpansion, MAX_ENTRIES_READ};
    use crate::path::AbsPath;
    use crate::pattern::{Glob, PathPattern};
    use crate::truth::Truth;

    fn fixture() -> Fixture {
        let mut fixture = Fixture::default();
        fixture.add_path("/w/.git/HEAD").unwrap();
        fixture.add_path("/w/build/out.o").unwrap();
        fixture.add_path("/h/.ssh/id_ed25519").unwrap();
        fixture.add_link("/w/link", "/etc").unwrap();
        fixture.add_link("/w/up", "../h").unwrap();
        fixture
    }

    fn path(text: &str) -> AbsPath {
        AbsPath::parse(text).unwrap()
    }

    /// Symlinks resolve component by component, with `..` applied after the link.
    /// A link the earlier state knew that the later one no longer has is a change, though its
    /// path was already recorded.
    #[test]
    fn a_removed_link_is_a_change_since() {
        let path = AbsPath::parse("/w/k").unwrap();
        let mut before = Changes::default();
        before.record(&path);
        before.link(path.clone(), "plain".to_owned());
        let mut after = before.clone();
        after.record(&path);
        let made = after.since(&before);
        assert!(made.path_changed(&path));
        assert_eq!(before.since(&before), Changes::default());
    }

    #[test]
    fn resolves_symlinks() {
        let fixture = fixture();
        let changes = Changes::default();
        let work = Cell::new(0);
        let view = FsView {
            fs: &fixture,
            changes: &changes,
            work: &work,
        };
        assert_eq!(view.resolve("/w/link/x", false), Some(path("/etc/x")));
        assert_eq!(view.resolve("/w/link", false), Some(path("/w/link")));
        assert_eq!(view.resolve("/w/link", true), Some(path("/etc")));
        assert_eq!(view.resolve("/w/up/.ssh", false), Some(path("/h/.ssh")));
        assert_eq!(view.resolve("/tmp/../", false), Some(AbsPath::root()));
    }

    /// A written path keeps its kind and its place in resolution, an absent one may now exist,
    /// and a written file is no longer known to run as the program it was.
    #[test]
    fn writes_keep_kinds_but_not_programs() {
        let mut fixture = fixture();
        fixture.add_executable("/w/tool").unwrap();
        let mut changes = Changes::default();
        changes.write(&path("/w/tool"));
        changes.write(&path("/w/new"));
        let work = Cell::new(0);
        let view = FsView {
            fs: &fixture,
            changes: &changes,
            work: &work,
        };
        assert_eq!(
            view.entry_of(&path("/w/tool")),
            Some(Entry::File {
                executable: Truth::Unknown
            })
        );
        assert_eq!(view.entry_of(&path("/w/new")), None);
        assert_eq!(view.resolve("/w/new", true), Some(path("/w/new")));
        assert!(view.changes.listing_changed(&path("/w")));
    }

    /// A device stays known after everything changed and a search spent the budget, while a
    /// link the command made is resolved through.
    #[test]
    fn devices_and_made_links_stay_known() {
        let mut fixture = fixture();
        fixture.add_device("/dev/null").unwrap();
        let mut changes = Changes::default();
        changes.record(&path("/w/new"));
        changes.link(path("/w/new"), "/etc".to_owned());
        let work = Cell::new(MAX_ENTRIES_READ);
        let view = FsView {
            fs: &fixture,
            changes: &changes,
            work: &work,
        };
        assert!(view.is_device(&path("/dev/null")));
        assert_eq!(view.resolve("/w/new/hosts", false), None);
        work.set(0);
        assert_eq!(
            view.resolve("/w/new/hosts", false),
            Some(path("/etc/hosts"))
        );
    }

    /// A path through a changed path cannot be resolved from the snapshot.
    #[test]
    fn changed_paths_are_unknown() {
        let fixture = fixture();
        let mut changes = Changes::default();
        changes.record(&path("/w/link"));
        let work = Cell::new(0);
        let view = FsView {
            fs: &fixture,
            changes: &changes,
            work: &work,
        };
        assert_eq!(view.resolve("/w/link/x", false), None);
        assert_eq!(
            view.resolve("/w/build/out.o", false),
            Some(path("/w/build/out.o"))
        );
    }

    /// A recursive effect finds protected locations inside its tree, and nothing else.
    #[test]
    fn searches_subtrees() {
        let fixture = fixture();
        let changes = Changes::default();
        let work = Cell::new(0);
        let view = FsView {
            fs: &fixture,
            changes: &changes,
            work: &work,
        };
        let git = PathPattern::parse("/**/.git").unwrap();
        assert_eq!(
            view.subtree_matches(&path("/w"), &git, false, false),
            Truth::Yes
        );
        assert_eq!(
            view.subtree_matches(&path("/w/build"), &git, false, false),
            Truth::No
        );
        let ssh = PathPattern::parse("/h/.ssh/**").unwrap();
        assert_eq!(
            view.subtree_matches(&AbsPath::root(), &ssh, false, false),
            Truth::Yes
        );
        assert_eq!(
            view.subtree_matches(&path("/w"), &ssh, false, false),
            Truth::No
        );
        // A walk that follows links can leave `/w` through its symlinks.
        assert_eq!(
            view.subtree_matches(&path("/w"), &ssh, false, true),
            Truth::Unknown
        );
        assert_eq!(view.subtree_has_links(&path("/w/build")), Truth::No);
        assert_eq!(view.subtree_has_links(&path("/w")), Truth::Unknown);
    }

    /// The kernel decides who may execute a file, so a file only its owner may execute is
    /// executable to its owner.
    #[cfg(unix)]
    #[test]
    fn asks_the_kernel_who_may_execute() {
        use std::os::unix::fs::PermissionsExt as _;

        use super::{Entry, Filesystem, RealFilesystem};

        let directory = std::env::temp_dir().join(format!("hellnah-exec-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let mut entries = Vec::new();
        for (name, mode) in [("owner", 0o700), ("nobody", 0o644)] {
            let file = directory.join(name);
            std::fs::write(&file, "").unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
            entries.push(RealFilesystem.entry(&path(file.to_str().unwrap())));
        }
        std::fs::remove_dir_all(&directory).unwrap();
        let file = |executable| Some(Entry::File { executable });
        assert_eq!(entries, vec![file(Truth::Yes), file(Truth::No)]);
    }

    /// Globs skip hidden names unless the pattern starts with a dot.
    #[test]
    fn expands_globs() {
        let fixture = fixture();
        let changes = Changes::default();
        let work = Cell::new(0);
        let view = FsView {
            fs: &fixture,
            changes: &changes,
            work: &work,
        };
        let star = [GlobComponent::Pattern(Glob::parse("*").unwrap())];
        assert_eq!(
            view.expand_glob("", &path("/w"), &star, false),
            GlobExpansion::Matches(vec!["build".into(), "link".into(), "up".into()])
        );
        let dot = [GlobComponent::Pattern(Glob::parse(".*").unwrap())];
        assert_eq!(
            view.expand_glob("", &path("/w"), &dot, false),
            GlobExpansion::Matches(vec![".git".into()])
        );
        let rooted = [GlobComponent::Pattern(Glob::parse("*").unwrap())];
        assert_eq!(
            view.expand_glob("/", &AbsPath::root(), &rooted, false),
            GlobExpansion::Matches(vec!["/h".into(), "/w".into()])
        );
    }
}
