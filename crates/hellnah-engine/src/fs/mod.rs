//! Reading the filesystem the way the operations will, and what an earlier command changed.
//!
//! The engine reads the filesystem only through [`Filesystem`], so policy examples and tests run
//! against a fixture while the hook reads the real disk.

mod filter;

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use crate::execution::{Probe, Recursion};
use crate::path::{AbsPath, Place};
use crate::pattern::{Glob, PathPattern, PatternSearch};
use crate::repo::{self, CheckoutState, Lookups, PushState, Repo};
use crate::truth::Truth;

pub(crate) use filter::{Filter, last_components};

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

    /// Returns the names in a directory, following symlinks, or `None` when it cannot be
    /// listed. A directory with more than `limit` names gives only the first `limit + 1`, so
    /// that a caller can tell it from one that holds `limit`.
    fn list(&self, path: &AbsPath, limit: usize) -> Option<Vec<String>>;

    /// Returns the first bytes of the regular file at `path`, at most `limit` of them: unknown
    /// unless the filesystem can tell.
    fn head(&self, _path: &AbsPath, _limit: usize) -> Option<Vec<u8>> {
        None
    }

    /// Returns whether the user may search the directory at `path`, so that `cd` into it
    /// works: unknown unless the filesystem can tell.
    fn searchable(&self, _path: &AbsPath) -> Truth {
        Truth::Unknown
    }

    /// Returns which repository a git run would act on, giving up at `deadline`: unknown
    /// unless the filesystem can tell.
    fn repository(&self, _probe: &Probe, _deadline: Instant) -> Option<Arc<Repo>> {
        None
    }

    /// Returns what a push from a git run's directory reads, with the local refs its sources
    /// `names` may stand for, giving up at `deadline`: unknown unless the filesystem can tell.
    fn push(
        &self,
        _probe: &Probe,
        _names: &[String],
        _deadline: Instant,
    ) -> Option<Arc<PushState>> {
        None
    }

    /// Returns the files git reads settings from in a git run's directory, as git spells them,
    /// giving up at `deadline`: unknown unless the filesystem can tell.
    fn origins(&self, _probe: &Probe, _deadline: Instant) -> Option<Arc<Vec<String>>> {
        None
    }

    /// Returns what `git checkout NAME` from a git run's directory finds of `name`, giving up
    /// at `deadline`: unknown unless the filesystem can tell.
    fn checkout(
        &self,
        _probe: &Probe,
        _name: &str,
        _deadline: Instant,
    ) -> Option<Arc<CheckoutState>> {
        None
    }

    /// Returns the text both `HEAD` and the index have for the file `name` in a git run's
    /// directory, giving up at `deadline`: unknown unless the filesystem can tell.
    fn committed(&self, _probe: &Probe, _name: &str, _deadline: Instant) -> Option<String> {
        None
    }
}

/// The host's filesystem.
#[derive(Clone, Copy, Debug, Default)]
pub struct RealFilesystem;

impl Filesystem for RealFilesystem {
    fn head(&self, path: &AbsPath, limit: usize) -> Option<Vec<u8>> {
        platform::head(path, limit)
    }

    fn searchable(&self, path: &AbsPath) -> Truth {
        platform::executable(path)
    }

    fn repository(&self, probe: &Probe, deadline: Instant) -> Option<Arc<Repo>> {
        repo::probe(probe, deadline)
    }

    fn push(&self, probe: &Probe, names: &[String], deadline: Instant) -> Option<Arc<PushState>> {
        repo::push(probe, names, deadline)
    }

    fn checkout(&self, probe: &Probe, name: &str, deadline: Instant) -> Option<Arc<CheckoutState>> {
        repo::checkout(probe, name, deadline)
    }

    fn committed(&self, probe: &Probe, name: &str, deadline: Instant) -> Option<String> {
        repo::committed(probe, name, deadline)
    }

    fn origins(&self, probe: &Probe, deadline: Instant) -> Option<Arc<Vec<String>>> {
        repo::origins(probe, deadline)
    }

    fn entry(&self, path: &AbsPath) -> Option<Entry> {
        match std::fs::symlink_metadata(path.as_str()) {
            Ok(metadata) if metadata.is_symlink() => std::fs::read_link(path.as_str())
                .ok()
                .and_then(|target| target.to_str().map(|text| Entry::Symlink(text.to_owned()))),
            Ok(metadata) if metadata.is_dir() => Some(Entry::Directory),
            Ok(metadata) if platform::is_character_device(&metadata) => Some(Entry::Device),
            Ok(_) => Some(Entry::File {
                executable: platform::executable(path),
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
        for entry in entries.take(limit.saturating_add(1)) {
            names.push(entry.ok()?.file_name().into_string().ok()?);
        }
        Some(names)
    }
}

cfg_select! {
    unix => {
        mod unix;
        use unix as platform;
    }
    _ => {
        mod other;
        use other as platform;
    }
}

/// An in-memory filesystem for policy examples and tests.
///
/// Every ancestor of a listed path is a directory.
#[derive(Clone, Debug, Default)]
pub(crate) struct Fixture {
    entries: BTreeMap<AbsPath, Entry>,
    /// What each file that has content holds, by the file's name.
    contents: BTreeMap<AbsPath, String>,
    /// The FIFOs it declares, which name files that are not regular.
    fifos: BTreeSet<AbsPath>,
    /// The repositories it declares, each with the object ids of its commits as a checkout
    /// names them; a directory in none is in no repository.
    repositories: Vec<(Arc<Repo>, Arc<PushState>, Vec<String>)>,
    /// The files whose contents are the ones `HEAD` of their repository has for them.
    committed: BTreeSet<AbsPath>,
}

impl Fixture {
    /// Declares a repository, with what a push from it reads and the object ids of its commits
    /// as a checkout names them.
    pub(crate) fn add_repository(
        &mut self,
        repository: Repo,
        push: PushState,
        commits: Vec<String>,
    ) {
        self.repositories
            .push((Arc::new(repository), Arc::new(push), commits));
    }

    /// Declares a file whose contents are the ones `HEAD` of its repository has for it.
    pub(crate) fn add_committed(&mut self, path: AbsPath) {
        self.entries.entry(path.clone()).or_insert(Entry::File {
            executable: Truth::No,
        });
        self.committed.insert(path);
    }

    /// Returns the innermost declared repository whose worktree holds a probe's directory.
    fn declared(&self, probe: &Probe) -> Option<&(Arc<Repo>, Arc<PushState>, Vec<String>)> {
        self.repositories
            .iter()
            .filter(|(repository, ..)| probe.dir.is_at_or_below(&repository.worktree))
            .max_by_key(|(repository, ..)| repository.worktree.as_str().len())
    }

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

    /// Adds a file the shell may not execute that holds `content`.
    pub(crate) fn add_file(&mut self, text: &str, content: &str) -> Option<()> {
        self.add_path(text)?;
        self.contents
            .insert(AbsPath::parse(text)?, content.to_owned());
        Some(())
    }

    /// Adds a character device.
    pub(crate) fn add_device(&mut self, text: &str) -> Option<()> {
        self.entries.insert(AbsPath::parse(text)?, Entry::Device);
        Some(())
    }

    /// Adds a FIFO, a file that is not a regular one.
    pub(crate) fn add_fifo(&mut self, text: &str) -> Option<()> {
        self.add_path(text)?;
        self.fifos.insert(AbsPath::parse(text)?);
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
    /// A declared file's content, empty unless the fixture gives it.
    fn head(&self, path: &AbsPath, limit: usize) -> Option<Vec<u8>> {
        let Some(Entry::File { .. }) = self.entries.get(path) else {
            return None;
        };
        if self.fifos.contains(path) {
            return None;
        }
        let content = self.contents.get(path).map_or(&[][..], String::as_bytes);
        Some(content.get(..limit).unwrap_or(content).to_vec())
    }

    /// Every directory of a fixture is searchable.
    fn searchable(&self, _path: &AbsPath) -> Truth {
        Truth::Yes
    }

    /// The innermost declared repository whose worktree holds the directory.
    fn repository(&self, probe: &Probe, _deadline: Instant) -> Option<Arc<Repo>> {
        self.declared(probe)
            .map(|(repository, ..)| Arc::clone(repository))
    }

    /// Every ref the repository declares, of which the push reads those it needs.
    fn push(&self, probe: &Probe, _names: &[String], _deadline: Instant) -> Option<Arc<PushState>> {
        self.declared(probe).map(|(_, push, _)| Arc::clone(push))
    }

    /// What a file declared as committed holds.
    fn committed(&self, probe: &Probe, name: &str, _deadline: Instant) -> Option<String> {
        let path = probe.dir.child(name);
        self.committed
            .contains(&path)
            .then(|| self.contents.get(&path).cloned().unwrap_or_default())
    }

    /// The repository's own config file and the files its settings include, and none outside a
    /// repository.
    fn origins(&self, probe: &Probe, _deadline: Instant) -> Option<Arc<Vec<String>>> {
        let mut files = Vec::new();
        if let Some((repository, push, _)) = self.declared(probe) {
            let config = repository.common_dir.child("config").to_string();
            for (key, value) in &push.config {
                if crate::repo::includes(key.as_bytes()) {
                    files.push(crate::repo::included(
                        value,
                        &config,
                        probe.home.as_deref(),
                    )?);
                }
            }
            files.push(config);
        }
        Some(Arc::new(files))
    }

    /// The refs, commits and fetch mappings the repository declares, with `checkout.guess` as
    /// git reads a boolean.
    fn checkout(
        &self,
        probe: &Probe,
        name: &str,
        _deadline: Instant,
    ) -> Option<Arc<CheckoutState>> {
        let (_, push, commits) = self.declared(probe)?;
        let refs: Vec<String> = push.refs.iter().map(|(name, _)| name.clone()).collect();
        let guess = push.value("checkout.guess").map(|value| {
            ["true", "yes", "on", "1"]
                .iter()
                .any(|word| value.eq_ignore_ascii_case(word))
        });
        let state = CheckoutState::read(name, &push.config, &refs, guess);
        Some(Arc::new(CheckoutState {
            revision: state.revision || commits.iter().any(|commit| commit == name),
            ..state
        }))
    }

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
        Some(names.into_iter().take(limit.saturating_add(1)).collect())
    }
}

/// How many symlinks one resolution may follow, as Linux allows.
const MAX_SYMLINK_HOPS: u32 = 40;

/// How many names one walk below a path may go through, and how many paths one glob expansion may
/// match, beyond which it is unknown: each may cost a look at the filesystem.
const MAX_PATHS_READ: usize = 4096;

/// How many names one glob expansion may go through, beyond which it is unknown. A name costs only
/// its place in a listing, and Cargo's registry holds thousands in one directory.
pub(crate) const MAX_NAMES_LISTED: usize = 32 * 1024;

/// How many paths below a directory [`FsView::matches_below`] gives, few enough for a condition to
/// ask git about each within the time a decision has for it.
const MAX_MATCHES: usize = 8;

/// Paths that earlier commands on the same path of the walk may have changed.
///
/// A write, delete or unknown effect on a path changes that path, everything below it and the
/// listing of its parent; an opaque execution changes everything.
/// An effect that only opens a path for output writes it instead: what the path names keeps
/// its kind, an absent path may now be a regular file, and its parent may list it.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Changes {
    everything: bool,
    /// The changed paths, each with what its change left there.
    paths: BTreeMap<AbsPath, Change>,
    /// Paths an open for output may have written, whose kind it left as it was.
    written: BTreeSet<AbsPath>,
    /// What the command made at paths it changed, which is all that is known there.
    made: BTreeMap<AbsPath, Made>,
    /// How far the git and gh calls that ran may have changed a repository's state beyond the
    /// paths recorded, as a `git checkout` may.
    repositories: Reach,
    /// Whether a git commit ran, which moves `HEAD` to another commit.
    commits: bool,
    /// The repository, by its common git directory, whose refs a change of [`Reach::Tracking`]
    /// added or moved; every other repository's are unknown after it.
    tracked: Option<Box<AbsPath>>,
}

/// Returns whether a path names what belongs to the process that opens it: `/proc/self`,
/// `/proc/thread-self` and what lies below them, and the descriptors below `/dev/fd`, which
/// is itself a link to `/proc/self/fd` on Linux and a directory elsewhere.
fn per_process(path: &AbsPath) -> bool {
    let path = path.as_str();
    path.strip_prefix("/dev/fd/").is_some()
        || ["/proc/self", "/proc/thread-self"].iter().any(|root| {
            path.strip_prefix(root)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
}

/// How far earlier git and gh calls may have changed a repository's state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Reach {
    /// Not at all.
    #[default]
    Nothing,
    /// Refs it adds or moves, as a fetch of named refs or a push does, and never `HEAD`, the
    /// config or a remote's `HEAD`.
    Tracking,
    /// Its refs, `HEAD`, worktrees, branch settings and identity, and none of its remotes.
    Local,
    /// Anything.
    Any,
}

/// What a change left at the path it changed and below it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Change {
    /// Anything, with whether a change resolved to the path, which alone may have made the
    /// directories on its way, as `mkdir -p a/b/c` makes `a/b`; a name as written may lead
    /// elsewhere.
    Unknown { resolved: bool },
    /// Nothing, where a removal succeeded, with whether an earlier change resolved to the path
    /// or below it, which may have made the directories above it.
    Removed { resolved: bool },
    /// A directory a `mkdir` made where nothing was, holding nothing.
    Directory,
}

impl Change {
    /// Returns what is left once something else may have changed the path too.
    const fn unknown(self) -> Self {
        Self::Unknown {
            resolved: self.resolved(),
        }
    }

    /// Returns whether a change resolved to the path, and may have made directories on its way.
    const fn resolved(self) -> bool {
        match self {
            Self::Unknown { resolved } | Self::Removed { resolved } => resolved,
            Self::Directory => true,
        }
    }
}

/// What the changes before a step left at a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Left {
    /// What the snapshot shows, since no change reached the path.
    Snapshot,
    /// Nothing.
    Nothing,
    /// An empty directory.
    Directory,
    /// Anything.
    Unknown,
}

/// Returns whether a change at `path` leaves what git reports of the checkout the command made
/// at `checkout` as it was: a change in its worktree outside its `.git`, where git keeps the
/// config of a repository it just made. Any other may change its config or the user's, where a
/// remote may be set for every repository.
fn keeps_checkout(checkout: &AbsPath, path: &AbsPath) -> bool {
    path != checkout
        && path.is_at_or_below(checkout)
        && !path.is_at_or_below(&checkout.child(".git"))
}

/// What the command made at a path it changed.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Made {
    /// A symlink, with its target as written.
    Link(String),
    /// The directory a `git clone` or `git init` made a checkout in, with what git reports of
    /// it, which holds until a later change may change it.
    Checkout(Checkout),
}

/// What git reports of a checkout the command made, each `None` where it is unknown.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Checkout {
    /// The github.com repository it took from its source, as `owner/name`.
    pub(crate) repository: Option<String>,
    /// The names of its remotes.
    pub(crate) remotes: Option<Vec<String>>,
}

impl Made {
    fn entry(&self) -> Entry {
        match self {
            Self::Link(target) => Entry::Symlink(target.clone()),
            Self::Checkout(_) => Entry::Directory,
        }
    }
}

impl Changes {
    /// Records that a git or gh call may have changed a repository's state.
    pub(crate) fn change_repositories(&mut self) {
        self.repositories = Reach::Any;
        self.forget_clones();
    }

    /// Records that a git call may have added or moved the refs of the repository whose common
    /// git directory is `repository`, as a fetch of named refs or a push does, and changed
    /// nothing else of it; a second repository's makes it a local change.
    pub(crate) fn change_tracking(&mut self, repository: AbsPath) {
        if self
            .tracked
            .as_ref()
            .is_some_and(|tracked| **tracked != repository)
        {
            self.change_refs();
        }
        self.tracked = Some(Box::new(repository));
        self.repositories = self.repositories.max(Reach::Tracking);
    }

    /// Records that a git commit ran, after which `HEAD` may hold other files.
    pub(crate) fn commit(&mut self) {
        self.commits = true;
    }

    /// Records that a git call may have changed a repository's refs, `HEAD`, worktrees, branch
    /// settings and identity, and none of its remotes, as a commit or a switch does: the
    /// checkouts the command made keep their remotes and repository, and so does every other
    /// repository.
    pub(crate) fn change_refs(&mut self) {
        self.repositories = self.repositories.max(Reach::Local);
    }

    /// Records the checkout a clone or init made at `path`, and what git reports of it.
    pub(crate) fn add_checkout(&mut self, path: AbsPath, checkout: Checkout) {
        if !self.everything {
            self.made.insert(path, Made::Checkout(checkout));
        }
    }

    /// Forgets the checkouts the command made, whose config any change may have changed.
    fn forget_clones(&mut self) {
        self.made.retain(|_, made| matches!(made, Made::Link(_)));
    }

    /// Returns whether the remotes git reads may be as they were, as far as the steps before
    /// show without placing each path they changed: they ran no git or gh call that may change
    /// remotes, and made no symlink, which may lead a file git read elsewhere.
    fn may_keep_remotes(&self) -> bool {
        !self.everything
            && self.repositories != Reach::Any
            && !self.made.values().any(|made| matches!(made, Made::Link(_)))
    }

    /// Returns whether the command may have changed anything git reports of a repository: it
    /// changed a path, or ran a git or gh call not shown to only read.
    fn reach_repositories(&self) -> bool {
        self.everything
            || self.repositories != Reach::Nothing
            || !self.paths.is_empty()
            || !self.written.is_empty()
            || !self.made.is_empty()
    }

    /// Records a change to `path` and everything below it.
    pub(crate) fn record(&mut self, path: &AbsPath) {
        self.record_name(path);
        self.made
            .retain(|made, what| matches!(what, Made::Link(_)) || keeps_checkout(made, path));
    }

    /// Records a change through `path` as written, which changes only what it resolves to: a
    /// checkout keeps what git reports of it unless that place may reach its config.
    pub(crate) fn record_name(&mut self, path: &AbsPath) {
        if !self.everything {
            self.paths
                .entry(path.clone())
                .and_modify(|change| *change = change.unknown())
                .or_insert(Change::Unknown { resolved: false });
            self.made.retain(|made, what| {
                matches!(what, Made::Checkout(_)) || !made.is_at_or_below(path)
            });
        }
    }

    /// Records a change at `path`, the place it resolved to.
    pub(crate) fn record_resolved(&mut self, path: &AbsPath) {
        self.record(path);
        if let Some(change) = self.paths.get_mut(path) {
            *change = Change::Unknown { resolved: true };
        }
    }

    /// Records that a removal of `path` succeeded: nothing is there or below it, whatever an
    /// earlier change left there.
    pub(crate) fn remove(&mut self, path: AbsPath) {
        if !self.everything {
            let mut resolved = false;
            self.paths.retain(|changed, change| {
                let below = changed.is_at_or_below(&path);
                resolved |= below && change.resolved();
                !below
            });
            self.paths.insert(path, Change::Removed { resolved });
        }
    }

    /// Records a directory a `mkdir` made at `path` where nothing was.
    pub(crate) fn make_directory(&mut self, path: AbsPath) {
        if !self.everything {
            self.paths.insert(path, Change::Directory);
        }
    }

    /// Returns what the changes left at `path`: what the nearest change at or above it left,
    /// unless a change at or above it left anything there.
    fn left(&self, path: &AbsPath) -> Left {
        if self.everything {
            return Left::Unknown;
        }
        if self.paths.is_empty() {
            return Left::Snapshot;
        }
        let mut left = Left::Snapshot;
        let mut current = path.clone();
        loop {
            match self.paths.get(&current) {
                Some(Change::Unknown { .. }) => return Left::Unknown,
                Some(Change::Directory) if left == Left::Snapshot && current == *path => {
                    left = Left::Directory;
                }
                Some(Change::Removed { .. } | Change::Directory) if left == Left::Snapshot => {
                    left = Left::Nothing;
                }
                Some(_) | None => {}
            }
            if current.as_str() == "/" {
                return left;
            }
            current = current.parent();
        }
    }

    /// Returns the places changes resolved to.
    fn resolved(&self) -> impl Iterator<Item = &AbsPath> {
        self.paths
            .iter()
            .filter(|&(_, change)| change.resolved())
            .map(|(path, _)| path)
    }

    /// Records that an open for output may have written `path`.
    pub(crate) fn write(&mut self, path: &AbsPath) {
        self.made
            .retain(|made, what| matches!(what, Made::Link(_)) || keeps_checkout(made, path));
        if !self.everything {
            self.written.insert(path.clone());
        }
    }

    /// Records that anything may have changed.
    pub(crate) fn record_everything(&mut self) {
        self.everything = true;
        self.paths.clear();
        self.written.clear();
        self.made.clear();
    }

    /// Records a symlink the command made at a path it changed.
    pub(crate) fn link(&mut self, path: AbsPath, target: String) {
        self.forget_clones();
        if !self.everything {
            self.made.insert(path, Made::Link(target));
        }
    }

    /// Adds the changes another path of the walk made, keeping only what both made, and what
    /// both left at a path.
    pub(crate) fn merge(&mut self, other: &Self) {
        let made: BTreeMap<AbsPath, Made> = self
            .made
            .iter()
            .filter(|&(path, made)| other.made.get(path) == Some(made))
            .map(|(path, made)| (path.clone(), made.clone()))
            .collect();
        self.repositories = self.repositories.max(other.repositories);
        self.commits |= other.commits;
        self.tracked = match (self.tracked.take(), &other.tracked) {
            (Some(mine), Some(theirs)) if mine != *theirs => {
                self.change_refs();
                None
            }
            (mine, theirs) => mine.or_else(|| theirs.clone()),
        };
        if other.everything {
            self.record_everything();
        } else if !self.everything {
            for (path, mine) in &mut self.paths {
                match other.paths.get(path) {
                    Some(theirs) if theirs == mine => {}
                    // Both removed it; either may have made the directories above it first.
                    Some(Change::Removed { resolved })
                        if matches!(mine, Change::Removed { .. }) =>
                    {
                        *mine = Change::Removed {
                            resolved: mine.resolved() || *resolved,
                        };
                    }
                    Some(theirs) => {
                        *mine = Change::Unknown {
                            resolved: mine.resolved() || theirs.resolved(),
                        };
                    }
                    None => *mine = mine.unknown(),
                }
            }
            for (path, theirs) in &other.paths {
                self.paths
                    .entry(path.clone())
                    .or_insert_with(|| theirs.unknown());
            }
            self.written.extend(other.written.iter().cloned());
            self.made = made;
        }
    }

    /// Returns whether `path` itself may have changed.
    fn path_changed(&self, path: &AbsPath) -> bool {
        self.everything
            || self
                .paths
                .keys()
                .any(|changed| path.is_at_or_below(changed))
    }

    /// Returns whether a directory may list names other than the filesystem shows: names a
    /// change created or removed in it, or a write may have created.
    fn listing_changed(&self, directory: &AbsPath) -> bool {
        self.everything
            || self
                .paths
                .keys()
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
    /// The decision's repository, file and directory lookups, which every shell reading and
    /// every query shares.
    pub(crate) lookups: &'a Lookups,
}

impl FsView<'_> {
    /// Returns what the snapshot shows at a resolved path, whatever the command changed, which
    /// is unknown at a name of the process's own, since hellnah's process would answer.
    pub(crate) fn entry(&self, path: &AbsPath) -> Option<Entry> {
        if per_process(path) {
            return None;
        }
        self.lookups.entry(self.fs, path)
    }

    /// Returns the names the snapshot lists in a directory, unknown in one of the process's
    /// own, as [`Self::entry`] is.
    fn list(&self, path: &AbsPath) -> Option<Rc<[String]>> {
        // What a directory lists lies below it, so `/dev/fd`'s list is the process's own too.
        if per_process(path) || path.as_str() == "/dev/fd" {
            return None;
        }
        self.lookups.list(self.fs, path)
    }

    /// Returns what the changes before left at a path, the snapshot's entry where they reached
    /// none at or above it, or `None` where that is unknown.
    fn left_entry(&self, path: &AbsPath) -> Option<Entry> {
        match self.changes.left(path) {
            Left::Snapshot => self.entry(path),
            Left::Nothing => Some(Entry::Missing),
            Left::Directory => Some(Entry::Directory),
            Left::Unknown => None,
        }
    }

    /// Returns the directories a `mkdir -p` of `path` makes where it succeeds: the path and those
    /// above it that are not there.
    pub(crate) fn new_directories(&self, path: &AbsPath) -> Vec<AbsPath> {
        let mut made = Vec::new();
        let mut current = path.clone();
        while current != AbsPath::root() && self.entry_of(&current) == Some(Entry::Missing) {
            let parent = current.parent();
            made.push(current);
            current = parent;
        }
        made
    }

    /// Returns whether the filesystem shows a device at a path, whatever the command changed.
    pub(crate) fn is_device(&self, path: &AbsPath) -> bool {
        self.entry(path) == Some(Entry::Device)
    }

    /// Returns which repository a git run acts on, or `None` when a step before it may have
    /// changed what git would report, as [`Self::state_kept`] tells.
    pub(crate) fn repository(&self, probe: &Probe) -> Option<Arc<Repo>> {
        if !self.state_kept(probe, Reach::Tracking) {
            return None;
        }
        self.lookups.repository(self.fs, probe)
    }

    /// Returns whether what git reports of the repository at a probe's directory, its refs,
    /// `HEAD`, settings and rebase state, is still what the snapshot shows, but for what a
    /// change within `reach` may have changed: no step before ran a git or gh call that may
    /// change more, or made a symlink, which may lead a file git reads elsewhere, and
    /// [`Self::untouched`] holds for it.
    fn state_kept(&self, probe: &Probe, reach: Reach) -> bool {
        let changes = self.changes;
        if !changes.reach_repositories() {
            return true;
        }
        changes.repositories <= reach
            && changes.may_keep_remotes()
            && self
                .lookups
                .repository(self.fs, probe)
                .is_some_and(|repository| self.untouched(probe, Some(&repository)))
    }

    /// Returns what git reports of the checkout a clone or init in the command made at `path`,
    /// if it made one there and nothing changed it since.
    pub(crate) fn made_checkout(&self, path: &AbsPath) -> Option<&Checkout> {
        match self.changes.made.get(path)? {
            Made::Checkout(checkout) => Some(checkout),
            Made::Link(_) => None,
        }
    }

    /// Returns what a push from a git run's directory reads, with the local refs its sources
    /// `names` may stand for, under the same conditions as [`Self::repository`], and after a
    /// fetch or a push only in the repository it acted in and where
    /// [`PushState::names_branches`] holds.
    pub(crate) fn push(&self, probe: &Probe, names: &[String]) -> Option<Arc<PushState>> {
        if !self.state_kept(probe, Reach::Tracking) {
            return None;
        }
        self.lookups.push(self.fs, probe, names).filter(|state| {
            self.changes.repositories == Reach::Nothing
                || (state.names_branches(names)
                    && self
                        .lookups
                        .repository(self.fs, probe)
                        .is_some_and(|repository| {
                            self.changes.tracked.as_deref() == Some(&repository.common_dir)
                        }))
        })
    }

    /// Returns the top of the worktree a git run acts on: the checkout a clone or init in the
    /// command made at its directory, or the one the snapshot shows, which holds while the
    /// command ran no git or gh call that may change anything and changed neither the worktree's
    /// `.git` nor a directory above it.
    pub(crate) fn worktree(&self, probe: &Probe) -> Option<AbsPath> {
        // A clone or init in the command made a checkout there.
        if self.made_checkout(&probe.dir).is_some() {
            return Some(probe.dir.clone());
        }
        let changes = self.changes;
        if changes.everything || changes.repositories == Reach::Any {
            return None;
        }
        let repository = self.lookups.repository(self.fs, probe)?;
        let marker = repository.worktree.child(".git");
        let moved = changes
            .paths
            .keys()
            .chain(&changes.written)
            .chain(changes.made.keys())
            .any(|changed| marker.is_at_or_below(changed));
        (!moved).then(|| repository.worktree.clone())
    }

    /// Returns the repository a git run acts on, while no call may have made it another and
    /// [`Self::untouched`] holds for it.
    pub(crate) fn kept_repository(&self, probe: &Probe) -> Option<Arc<Repo>> {
        if !self.changes.may_keep_remotes() {
            return None;
        }
        self.lookups
            .repository(self.fs, probe)
            .filter(|repository| self.untouched(probe, Some(repository)))
    }

    /// Returns the repository a git run acts on and the settings a push reads there, for the
    /// facts its remotes give. They hold as long as [`Self::kept_repository`] does.
    pub(crate) fn remote_settings(&self, probe: &Probe) -> Option<(Arc<Repo>, Arc<PushState>)> {
        let repository = self.kept_repository(probe)?;
        let settings = self.lookups.push(self.fs, probe, &[])?;
        Some((repository, settings))
    }

    /// Returns whether a repository a `git init` makes has no remotes but those its settings
    /// give it: [`Self::untouched`] holds at `root`, a directory outside any repository, where
    /// git reads the settings every repository shares.
    pub(crate) fn new_remotes_kept(&self, root: &Probe) -> bool {
        self.changes.may_keep_remotes() && self.untouched(root, None)
    }

    /// Returns whether no step changed or opened for output a place git reads `repository` from
    /// at a probe's directory: its git directory or the one its worktrees share, the `.git`
    /// that git looks for in the directory and each one above it up to the top of the worktree,
    /// a file git reads settings from or one their includes name, as git resolves it, or a
    /// directory above one. The rest of the worktree holds no state git reports. An open lands
    /// on the file the walk resolved, or changes everything.
    ///
    /// The user's config files count wherever git would read them, and an include's file
    /// whether git found it or not, since git names only files that hold a setting, and a step
    /// may make one.
    fn untouched(&self, probe: &Probe, repository: Option<&Repo>) -> bool {
        let changes = self.changes;
        let changed_paths = || {
            changes
                .paths
                .keys()
                .chain(&changes.written)
                .chain(changes.made.keys())
        };
        if changed_paths().next().is_none() {
            return true;
        }
        let Some(files) = self.settings_files(probe, repository) else {
            return false;
        };
        // git looks for a `.git` from the directory it runs in, as the kernel resolves it, and a
        // change inside one there may make it a repository.
        let mut trees = Vec::new();
        if let Some(repository) = repository {
            trees.extend([repository.git_dir.clone(), repository.common_dir.clone()]);
            let Some(mut directory) = self.resolve(probe.dir.as_str(), true) else {
                return false;
            };
            loop {
                trees.push(directory.child(".git"));
                if directory == repository.worktree || directory == AbsPath::root() {
                    break;
                }
                directory = directory.parent();
            }
        }
        !changed_paths().any(|changed| {
            trees
                .iter()
                .any(|tree| changed.is_at_or_below(tree) || tree.is_at_or_below(changed))
                || files.iter().any(|file| file.is_at_or_below(changed))
        })
    }

    /// Returns every file git reads settings from at a probe's directory, or may read them from
    /// once it is there, and each symlink git opens one through, or `None` where one has no known
    /// place.
    fn settings_files(&self, probe: &Probe, repository: Option<&Repo>) -> Option<Vec<AbsPath>> {
        let origins = self.lookups.origins(self.fs, probe)?;
        let home = probe.home.as_deref();
        // git takes an empty `XDG_CONFIG_HOME` as unset.
        let config_home = probe
            .config_home
            .clone()
            .filter(|dir| !dir.is_empty())
            .or_else(|| home.map(|home| format!("{home}/.config")));
        let user: Vec<String> = home
            .map(|home| format!("{home}/.gitconfig"))
            .into_iter()
            .chain(config_home.map(|dir| format!("{dir}/git/config")))
            .collect();
        let mut files = Vec::new();
        for origin in user.iter().chain(origins.iter()) {
            // git reads a relative one from the top of the worktree.
            let spelled = if origin.starts_with('/') {
                origin.clone()
            } else {
                format!("{}/{origin}", repository?.worktree)
            };
            let file = self.resolve_through(&spelled, true, &mut files)?;
            files.push(file);
        }
        Some(files)
    }

    /// Returns whether git may read settings from a file of the work tree a git run acts on, which
    /// any change to the work tree may then change; outside a repository, it may.
    pub(crate) fn worktree_holds_settings(&self, probe: &Probe) -> bool {
        let Some(repository) = self.lookups.repository(self.fs, probe) else {
            return true;
        };
        self.settings_files(probe, Some(&repository))
            .is_none_or(|files| {
                files.iter().any(|file| {
                    file.is_at_or_below(&repository.worktree)
                        && !file.is_at_or_below(&repository.git_dir)
                        && !file.is_at_or_below(&repository.common_dir)
                })
            })
    }

    /// Returns what `git checkout NAME` from a git run's directory finds, under the same
    /// conditions as [`Self::repository`].
    pub(crate) fn checkout(&self, probe: &Probe, name: &str) -> Option<Arc<CheckoutState>> {
        if !self.state_kept(probe, Reach::Nothing) {
            return None;
        }
        self.lookups.checkout(self.fs, probe, name)
    }

    /// Returns what a resolved path names, or `None` when that is unknown or changed.
    ///
    /// A written path names what it did, except that an absent one may now be a file, and that
    /// a file may now hold anything, so whether it runs as a program is unknown.
    /// Returns whether a directory may list names other than the filesystem shows: those
    /// [`Changes`] says a change made, and the directory a change below it made on its way,
    /// as `mkdir -p a/b/c` makes `b` in `a` where the filesystem shows no `b`.
    fn listing_changed(&self, directory: &AbsPath) -> bool {
        let depth = directory.components().count();
        self.changes.listing_changed(directory)
            || self.changes.resolved().any(|changed| {
                changed != directory
                    && changed.is_at_or_below(directory)
                    && changed.components().nth(depth).is_none_or(|name| {
                        self.entry_of(&directory.child(name))
                            .is_none_or(|entry| entry == Entry::Missing)
                    })
            })
    }

    /// Returns whether what is at a path is surely no symlink, whatever else or nothing it may be.
    pub(crate) fn holds_no_link(&self, path: &AbsPath) -> bool {
        !matches!(self.changes.made.get(path), Some(Made::Link(_)))
            && self
                .left_entry(path)
                .is_some_and(|entry| !matches!(entry, Entry::Symlink(_)))
    }

    pub(crate) fn entry_of(&self, path: &AbsPath) -> Option<Entry> {
        if let Some(made) = self.changes.made.get(path) {
            return Some(made.entry());
        }
        let entry = self.left_entry(path)?;
        // A change below a path the filesystem lacks may have made it on its way, as
        // `mkdir -p a/b/c` makes `a/b`.
        if entry == Entry::Missing
            && self
                .changes
                .resolved()
                .any(|changed| changed != path && changed.is_at_or_below(path))
        {
            return None;
        }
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

    /// Returns whether the file at a resolved path surely holds the text `HEAD` and the index have
    /// for it in its repository, where no step before may have changed the file or `HEAD`.
    pub(crate) fn committed(&self, probe: &Probe, path: &AbsPath) -> bool {
        let Some(text) = self.text(path) else {
            return false;
        };
        !self.changes.commits
            && self.state_kept(probe, Reach::Tracking)
            && path
                .file_name()
                .and_then(|name| self.lookups.committed(self.fs, probe, name))
                == Some(text)
    }

    /// Looks a program's name up in the directories of a `PATH`, relative ones from `cwd`, and
    /// returns the object of the first file there that every user may execute, or unknown when
    /// that depends on something unknown or there is none.
    ///
    /// A file nobody may execute is passed over, as a directory is.
    pub(crate) fn find_program(&self, cwd: &Place, directories: &str, name: &str) -> Place {
        for directory in directories.split(':') {
            // An empty entry is the working directory.
            let candidate = match cwd {
                _ if directory.starts_with('/') => format!("{directory}/{name}"),
                Place::Exact(cwd) => format!("{cwd}/{directory}/{name}"),
                Place::Below(_) | Place::Unknown => return Place::Unknown,
            };
            let Some(physical) = self.resolve(&candidate, true) else {
                return Place::Unknown;
            };
            match self.entry_of(&physical) {
                Some(Entry::File {
                    executable: Truth::Yes,
                }) => return Place::Exact(physical),
                Some(
                    Entry::Missing
                    | Entry::Directory
                    | Entry::File {
                        executable: Truth::No,
                    },
                ) => {}
                Some(
                    Entry::Device
                    | Entry::Symlink(_)
                    | Entry::File {
                        executable: Truth::Unknown,
                    },
                )
                | None => return Place::Unknown,
            }
        }
        Place::Unknown
    }

    /// Returns the text of the regular file at a resolved path, as [`Lookups::text`] reads it,
    /// when no earlier step named the path.
    pub(crate) fn text(&self, path: &AbsPath) -> Option<Rc<str>> {
        if !self.unchanged(path) || per_process(path) {
            return None;
        }
        self.lookups.text(self.fs, path)
    }

    /// Returns whether no earlier step named the path, so that its file is as the filesystem
    /// shows it.
    pub(crate) fn unchanged(&self, path: &AbsPath) -> bool {
        !self.changes.path_changed(path) && !self.changes.written(path)
    }

    /// Returns whether a resolved path names a regular file for certain.
    ///
    /// A path a command may have written but that was absent is not one: the write may not
    /// have happened, as `touch -c` leaves an absent path absent.
    pub(crate) fn is_regular_file(&self, path: &AbsPath) -> bool {
        matches!(self.entry_of(path), Some(Entry::File { .. }))
    }

    /// Resolves an absolute path text the way the kernel does, or returns `None` when that
    /// depends on something unknown.
    ///
    /// Symlinks are resolved component by component and `..` is applied after each one.
    /// The final component is followed only for `follow_final`, or when the text ends in `/`.
    /// A path through `/proc/self`, `/proc/thread-self` or into `/dev/fd` is the name as
    /// written from there on: what lies there is the opening process's own, the command's.
    pub(crate) fn resolve(&self, text: &str, follow_final: bool) -> Option<AbsPath> {
        self.resolve_through(text, follow_final, &mut Vec::new())
    }

    /// Resolves a path as [`Self::resolve`] does, and adds each symlink it follows to `links`.
    fn resolve_through(
        &self,
        text: &str,
        follow_final: bool,
        links: &mut Vec<AbsPath>,
    ) -> Option<AbsPath> {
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
            // A last component that is not followed is itself, whatever it is now.
            if (pending.is_empty() && !follow_final) || per_process(&next) {
                current = next;
                continue;
            }
            let entry = match self.changes.made.get(&next) {
                Some(made) => made.entry(),
                None => self.left_entry(&next)?,
            };
            match entry {
                Entry::Symlink(target) => {
                    hops += 1;
                    if hops > MAX_SYMLINK_HOPS {
                        return None;
                    }
                    links.push(next);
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
            Some(physical) => match self.entry_of(&physical) {
                Some(Entry::Directory) => Truth::Yes,
                Some(Entry::Missing | Entry::Device | Entry::File { .. } | Entry::Symlink(_)) => {
                    Truth::No
                }
                None => Truth::Unknown,
            },
        }
    }

    /// Returns whether `cd` into `path` surely works: every component is a directory, none of
    /// them a link or changed by the command, so that the kernel follows the path as written;
    /// and the user may search it. Any other answer is unknown, since a shell may still enter it another way.
    pub(crate) fn enters(&self, path: &AbsPath) -> bool {
        if self.changes.path_changed(path) {
            return false;
        }
        let mut prefix = AbsPath::root();
        for component in std::iter::once(None).chain(path.components().map(Some)) {
            if let Some(name) = component {
                prefix = prefix.child(name);
            }
            if self.entry_of(&prefix) != Some(Entry::Directory) {
                return false;
            }
        }
        self.fs.searchable(path) == Truth::Yes
    }

    /// Returns whether some path strictly below `root` matches one of `patterns` on the
    /// filesystem.
    ///
    /// The patterns with no wildcard left take a walk of their own, which looks up each name it
    /// needs and so never runs out of names; the others share one walk for all of them.
    /// A walk that follows links, as `recursion` may, can reach anywhere through a symlink inside
    /// the tree, so meeting one makes the answer unknown unless the link itself matches. One that
    /// leaves names out does not find them, nor anything below them.
    pub(crate) fn subtree_matches(
        &self,
        root: &AbsPath,
        patterns: &[&PathPattern],
        fold: bool,
        recursion: &Recursion,
    ) -> Truth {
        let follow_links = recursion.may_follow_links();
        // No pattern matches nothing, wherever the links lead.
        if patterns.is_empty() {
            return Truth::No;
        }
        let (literal, wild): (Vec<_>, Vec<_>) = patterns
            .iter()
            .map(|pattern| pattern.search_from(root, fold))
            .filter(|search| !search.is_dead())
            .partition(PatternSearch::is_literal);
        let mut found = Truth::No;
        // The other walk finds the links, which would make this one list every directory.
        if !literal.is_empty() {
            found = self.walk_subtree(root, literal, false, recursion.filter(), |_, _| true);
        }
        if found != Truth::Yes && (!wild.is_empty() || follow_links) {
            found = found.or(self.walk_subtree(
                root,
                wild,
                follow_links,
                recursion.filter(),
                |_, _| true,
            ));
        }
        found
    }

    /// Returns the paths strictly below `root` that match one of `patterns`, ignoring case, and
    /// that a walk of `recursion` may reach.
    ///
    /// Gives `None` where the walk may have missed one, where one is a symlink, which stands for
    /// two paths, and where there are more than [`MAX_MATCHES`].
    pub(crate) fn matches_below(
        &self,
        root: &AbsPath,
        patterns: &[&PathPattern],
        recursion: &Recursion,
    ) -> Option<Vec<AbsPath>> {
        let searches = (patterns.iter())
            .map(|pattern| pattern.search_from(root, true))
            .filter(|search| !search.is_dead())
            .collect();
        let follow_links = recursion.may_follow_links();
        let mut paths = Vec::new();
        let walk = self.walk_subtree(
            root,
            searches,
            follow_links,
            recursion.filter(),
            |path, entry| {
                paths.push(path.clone());
                paths.len() > MAX_MATCHES || matches!(entry, Entry::Symlink(_))
            },
        );
        (walk == Truth::No).then_some(paths)
    }

    /// Returns whether the tree below `root` holds a symlink, through which a walk that follows
    /// links may leave it.
    pub(crate) fn subtree_has_links(&self, root: &AbsPath) -> Truth {
        self.walk_subtree(root, Vec::new(), true, None, |_, _| true)
    }

    /// Walks the tree below `root` once, with the part of each pattern still to match, until a
    /// match for which `stops` holds.
    ///
    /// A directory where no search has a wildcard left is not listed: the walk looks up the
    /// names they need, which count toward no limit, and nothing below it is listed either, so
    /// the order it takes them in cannot spend the limit elsewhere. A walk that follows links
    /// lists every directory, to find them.
    fn walk_subtree(
        &self,
        root: &AbsPath,
        searches: Vec<PatternSearch<'_>>,
        follow_links: bool,
        filter: Option<&Filter>,
        mut stops: impl FnMut(&AbsPath, &Entry) -> bool,
    ) -> Truth {
        // The patterns are matched against the name as written, and the tree is the one it leads
        // to, whose changes and ignore files are found under its own.
        let Some(root) = self.resolve(root.as_str(), true) else {
            return Truth::Unknown;
        };
        // A change reaches only the paths it names, so the rest of the tree still decides.
        if self.changes.path_changed(&root) {
            return Truth::Unknown;
        }
        let mut result = Truth::No;
        let mut left = MAX_PATHS_READ;
        let above = filter
            .map(|filter| filter.above(self, &root))
            .unwrap_or_default();
        let mut stack = vec![(root, searches, above)];
        while let Some((directory, searches, above)) = stack.pop() {
            let ignores = match filter {
                Some(filter) => filter.enter(self, &directory, &above),
                None => above,
            };
            if self.listing_changed(&directory) {
                result = Truth::Unknown;
            }
            let names: Rc<[String]> =
                if !follow_links && searches.iter().all(PatternSearch::is_literal) {
                    let named: BTreeSet<String> = searches
                        .iter()
                        .flat_map(PatternSearch::next_names)
                        .collect();
                    // A listing gives only the names the filesystem shows.
                    named
                        .into_iter()
                        .filter(|name| self.entry(&directory.child(name)) != Some(Entry::Missing))
                        .collect()
                } else {
                    let Some(names) = self.list(&directory) else {
                        result = Truth::Unknown;
                        continue;
                    };
                    // The walk stops at the listing that takes it over its limit.
                    let Some(rest) = left.checked_sub(names.len()) else {
                        return Truth::Unknown;
                    };
                    left = rest;
                    names
                };
            for name in names.iter() {
                let next: Vec<PatternSearch<'_>> = searches
                    .iter()
                    .map(|search| search.step(name))
                    .filter(|search| !search.is_dead())
                    .collect();
                if next.is_empty() && !follow_links {
                    continue;
                }
                let child = directory.child(name);
                let entry = self.entry_of(&child);
                let left_out = |is_directory| {
                    filter.is_some_and(|filter| {
                        filter.leaves_out(&directory, name, is_directory, &ignores)
                    })
                };
                let skipped = match entry {
                    Some(Entry::Directory) => left_out(true),
                    Some(_) => left_out(false),
                    None => left_out(true) && left_out(false),
                };
                if skipped {
                    continue;
                }
                let Some(entry) = entry else {
                    result = Truth::Unknown;
                    continue;
                };
                if entry == Entry::Missing {
                    continue;
                }
                if next.iter().any(PatternSearch::accepts) && stops(&child, &entry) {
                    return Truth::Yes;
                }
                match entry {
                    Entry::Directory => stack.push((child, next, Rc::clone(&ignores))),
                    Entry::Symlink(_) if follow_links => result = Truth::Unknown,
                    Entry::Symlink(_) | Entry::Missing | Entry::Device | Entry::File { .. } => {}
                }
            }
        }
        result
    }

    /// Returns whether a path written as `text`, which leads to `path`, is there. Only a directory
    /// is where the text ends in a slash.
    pub(crate) fn is_there(&self, text: &str, path: &AbsPath) -> Truth {
        match self.entry_of(path) {
            Some(Entry::Directory) => Truth::Yes,
            Some(entry) => Truth::from_bool(entry != Entry::Missing && !text.ends_with('/')),
            None => Truth::Unknown,
        }
    }

    /// Expands a shell glob whose components are each a literal name or a pattern. An empty name
    /// at the end stands for a final slash, which each word keeps and only a directory matches.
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
        let mut names_left = MAX_NAMES_LISTED;
        let mut matches_left = MAX_PATHS_READ;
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
                        if self.listing_changed(&directory) {
                            return GlobExpansion::Unknown;
                        }
                        let Some(listed) = self
                            .list(&directory)
                            .filter(|names| names.len() <= names_left)
                        else {
                            return GlobExpansion::Unknown;
                        };
                        names_left -= listed.len();
                        let dots: &[&str] = if dot_entries { &[".", ".."] } else { &[] };
                        let mut names: Vec<&str> = listed
                            .iter()
                            .map(String::as_str)
                            .chain(dots.iter().copied())
                            .filter(|name| glob.starts_with_dot() || !name.starts_with('.'))
                            .filter(|name| glob.matches(name, false))
                            .collect();
                        let Some(rest) = matches_left.checked_sub(names.len()) else {
                            return GlobExpansion::Unknown;
                        };
                        matches_left = rest;
                        names.sort_unstable();
                        for name in names {
                            let Some(physical) = self.resolve(&format!("{directory}/{name}"), true)
                            else {
                                return GlobExpansion::Unknown;
                            };
                            next.push((joined(name), physical));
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
                match self.is_there(&text, &path) {
                    Truth::Yes => {}
                    Truth::No => continue,
                    Truth::Unknown => return GlobExpansion::Unknown,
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
    use super::{Changes, Entry, Fixture, FsView, GlobComponent, GlobExpansion};
    use crate::execution::Recursion;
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
    #[test]
    fn resolves_symlinks() {
        let fixture = fixture();
        let changes = Changes::default();
        let view = FsView {
            fs: &fixture,
            changes: &changes,
            lookups: &crate::repo::Lookups::default(),
        };
        assert_eq!(view.resolve("/w/link/x", false), Some(path("/etc/x")));
        assert_eq!(view.resolve("/w/link", false), Some(path("/w/link")));
        assert_eq!(view.resolve("/w/link", true), Some(path("/etc")));
        assert_eq!(view.resolve("/w/up/.ssh", false), Some(path("/h/.ssh")));
        assert_eq!(view.resolve("/tmp/../", false), Some(AbsPath::root()));
    }

    /// A removal that succeeded leaves nothing below its path, and a `mkdir` after it an empty
    /// directory, whatever was there before.
    #[test]
    fn a_removal_leaves_nothing_and_a_mkdir_an_empty_directory() {
        let fixture = fixture();
        let mut changes = Changes::default();
        changes.make_directory(path("/w/n/a"));
        changes.remove(path("/w/n"));
        changes.make_directory(path("/w/n"));
        let view = FsView {
            fs: &fixture,
            changes: &changes,
            lookups: &crate::repo::Lookups::default(),
        };
        assert_eq!(view.entry_of(&path("/w/n")), Some(Entry::Directory));
        assert_eq!(view.entry_of(&path("/w/n/a")), Some(Entry::Missing));
    }

    /// Paths of the walk that join keep what a change left only where both left it.
    #[test]
    fn a_join_keeps_only_what_both_paths_left() {
        let fixture = fixture();
        let mut changes = Changes::default();
        changes.make_directory(path("/w/n"));
        let mut other = changes.clone();
        other.make_directory(path("/w/n/a"));
        changes.merge(&other);
        let view = FsView {
            fs: &fixture,
            changes: &changes,
            lookups: &crate::repo::Lookups::default(),
        };
        assert_eq!(view.entry_of(&path("/w/n")), Some(Entry::Directory));
        assert_eq!(view.entry_of(&path("/w/n/a")), None);
        assert_eq!(view.entry_of(&path("/w/n/b")), Some(Entry::Missing));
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
        let view = FsView {
            fs: &fixture,
            changes: &changes,
            lookups: &crate::repo::Lookups::default(),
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

    /// A device stays known, and a link the command made is resolved through.
    #[test]
    fn devices_and_made_links_stay_known() {
        let mut fixture = fixture();
        fixture.add_device("/dev/null").unwrap();
        let mut changes = Changes::default();
        changes.record(&path("/w/new"));
        changes.link(path("/w/new"), "/etc".to_owned());
        let view = FsView {
            fs: &fixture,
            changes: &changes,
            lookups: &crate::repo::Lookups::default(),
        };
        assert!(view.is_device(&path("/dev/null")));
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
        let view = FsView {
            fs: &fixture,
            changes: &changes,
            lookups: &crate::repo::Lookups::default(),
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
        let view = FsView {
            fs: &fixture,
            changes: &changes,
            lookups: &crate::repo::Lookups::default(),
        };
        let git = PathPattern::parse("/**/.git").unwrap();
        assert_eq!(
            view.subtree_matches(&path("/w"), &[&git], false, &Recursion::Physical),
            Truth::Yes
        );
        assert_eq!(
            view.subtree_matches(&path("/w/build"), &[&git], false, &Recursion::Physical),
            Truth::No
        );
        let ssh = PathPattern::parse("/h/.ssh/**").unwrap();
        assert_eq!(
            view.subtree_matches(&AbsPath::root(), &[&ssh], false, &Recursion::Physical),
            Truth::Yes
        );
        assert_eq!(
            view.subtree_matches(&path("/w"), &[&ssh], false, &Recursion::Physical),
            Truth::No
        );
        // A walk that follows links can leave `/w` through its symlinks.
        assert_eq!(
            view.subtree_matches(&path("/w"), &[&ssh], false, &Recursion::Following),
            Truth::Unknown
        );
        // No pattern matches nothing, even through the links in `/w`.
        assert_eq!(
            view.subtree_matches(&path("/w"), &[], false, &Recursion::Following),
            Truth::No
        );
        // A path named in full is found through a walk that follows links, while one not there
        // may still be reached through a link in `/w`.
        let out = PathPattern::parse("/w/build/out.o").unwrap();
        assert_eq!(
            view.subtree_matches(&path("/w"), &[&out], false, &Recursion::Following),
            Truth::Yes
        );
        let gone = PathPattern::parse("/w/build/gone.o").unwrap();
        assert_eq!(
            view.subtree_matches(&path("/w"), &[&gone], false, &Recursion::Following),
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
        let view = FsView {
            fs: &fixture,
            changes: &changes,
            lookups: &crate::repo::Lookups::default(),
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

    /// The user's config files count wherever git would read them, even before a step makes
    /// one, and git reads `~/.config/git/config` where `XDG_CONFIG_HOME` is empty.
    #[test]
    fn user_config_files_count_before_they_exist() {
        let fixture = Fixture::default();
        let lookups = crate::repo::Lookups::default();
        let root = |config_home: Option<&str>| crate::execution::Probe {
            dir: AbsPath::root(),
            git: path("/usr/bin/git"),
            home: Some("/h".to_owned()),
            config_home: config_home.map(str::to_owned),
        };
        for (written, config_home, kept) in [
            ("/tmp/note", None, true),
            ("/h/.gitconfig", None, false),
            ("/h/.config/git/config", None, false),
            ("/h/.config/git/config", Some(""), false),
            ("/h/.config/git/config", Some("/x"), true),
            ("/x/git/config", Some("/x"), false),
        ] {
            let mut changes = Changes::default();
            changes.write(&path(written));
            let view = FsView {
                fs: &fixture,
                changes: &changes,
                lookups: &lookups,
            };
            assert_eq!(
                view.new_remotes_kept(&root(config_home)),
                kept,
                "{written} with {config_home:?}"
            );
        }
    }

    /// A walk stops at the listing that takes it over [`super::MAX_PATHS_READ`] names, a
    /// directory that holds more included, and lists nothing after it.
    #[test]
    fn walks_stop_at_their_limit() {
        struct Counting(Fixture, std::cell::RefCell<Vec<AbsPath>>);
        impl super::Filesystem for Counting {
            fn entry(&self, path: &AbsPath) -> Option<Entry> {
                self.0.entry(path)
            }
            fn list(&self, path: &AbsPath, limit: usize) -> Option<Vec<String>> {
                self.1.borrow_mut().push(path.clone());
                self.0.list(path, limit)
            }
        }
        let mut fixture = Fixture::default();
        for directory in ["a", "b", "c"] {
            for index in 0..3000 {
                fixture
                    .add_path(&format!("/big/{directory}/f{index}"))
                    .unwrap();
            }
        }
        let counting = Counting(fixture, std::cell::RefCell::default());
        let changes = Changes::default();
        let view = FsView {
            fs: &counting,
            changes: &changes,
            lookups: &crate::repo::Lookups::default(),
        };
        let env = PathPattern::parse("/**/.env").unwrap();
        assert_eq!(
            view.subtree_matches(&path("/big"), &[&env], true, &Recursion::Physical),
            Truth::Unknown
        );
        assert_eq!(counting.1.borrow().len(), 3, "{:?}", counting.1.borrow());
        // A directory with more names than the limit ends the walk by itself.
        let mut fixture = Fixture::default();
        fixture.add_path("/huge/a/.env").unwrap();
        for index in 0..5000 {
            fixture.add_path(&format!("/huge/z/f{index}")).unwrap();
        }
        let counting = Counting(fixture, std::cell::RefCell::default());
        let view = FsView {
            fs: &counting,
            changes: &changes,
            lookups: &crate::repo::Lookups::default(),
        };
        assert_eq!(
            view.subtree_matches(&path("/huge"), &[&env], true, &Recursion::Physical),
            Truth::Unknown
        );
        assert_eq!(counting.1.borrow().len(), 2, "{:?}", counting.1.borrow());
    }

    /// A location check walks the tree once for all its patterns, so their names count toward
    /// one limit: two trees that each fit alone do not fit together.
    #[test]
    fn one_walk_serves_every_pattern() {
        let mut fixture = Fixture::default();
        for directory in ["a", "b"] {
            for index in 0..3000 {
                fixture
                    .add_path(&format!("/w/{directory}/f{index}"))
                    .unwrap();
            }
        }
        let changes = Changes::default();
        let view = FsView {
            fs: &fixture,
            changes: &changes,
            lookups: &crate::repo::Lookups::default(),
        };
        let a = PathPattern::parse("/w/a/**/.env").unwrap();
        let b = PathPattern::parse("/w/b/**/.env").unwrap();
        let root = path("/w");
        assert_eq!(
            view.subtree_matches(&root, &[&a], true, &Recursion::Physical),
            Truth::No
        );
        assert_eq!(
            view.subtree_matches(&root, &[&b], true, &Recursion::Physical),
            Truth::No
        );
        assert_eq!(
            view.subtree_matches(&root, &[&a, &b], true, &Recursion::Physical),
            Truth::Unknown
        );
    }

    /// A directory with a wildcard left to match below it is listed, even where each search
    /// names the next component, so the walk takes its children in the listing's order, the last
    /// one listed first: here `config`, which holds the match, before `vendor`, which would spend
    /// the limit.
    #[test]
    fn wildcard_walks_keep_the_listing_order() {
        struct Reversed(Fixture);
        impl super::Filesystem for Reversed {
            fn entry(&self, path: &AbsPath) -> Option<Entry> {
                self.0.entry(path)
            }
            fn list(&self, path: &AbsPath, limit: usize) -> Option<Vec<String>> {
                let mut names = self.0.list(path, usize::MAX)?;
                names.reverse();
                names.truncate(limit.saturating_add(1));
                Some(names)
            }
        }
        let mut fixture = Fixture::default();
        fixture.add_path("/w/config/.env").unwrap();
        for index in 0..5000 {
            fixture.add_path(&format!("/w/vendor/f{index}")).unwrap();
        }
        let reversed = Reversed(fixture);
        let changes = Changes::default();
        let view = FsView {
            fs: &reversed,
            changes: &changes,
            lookups: &crate::repo::Lookups::default(),
        };
        let config = PathPattern::parse("/w/config/**/.env").unwrap();
        let vendor = PathPattern::parse("/w/vendor/**/.env").unwrap();
        assert_eq!(
            view.subtree_matches(&path("/w"), &[&config, &vendor], true, &Recursion::Physical),
            Truth::Yes
        );
    }

    /// A path a location names in full is looked up, so the walk its other patterns need can
    /// run out of names, in `zcache` here, before it would reach the path.
    #[test]
    fn literal_paths_do_not_wait_on_the_walk() {
        let mut fixture = Fixture::default();
        fixture.add_path("/h/.config/app/token").unwrap();
        fixture.add_path("/h/.config/zcache/key").unwrap();
        for index in 0..=super::MAX_PATHS_READ {
            fixture
                .add_path(&format!("/h/.config/zcache/f{index}"))
                .unwrap();
        }
        let changes = Changes::default();
        let view = FsView {
            fs: &fixture,
            changes: &changes,
            lookups: &crate::repo::Lookups::default(),
        };
        let token = PathPattern::parse("/h/.config/app/token").unwrap();
        let env = PathPattern::parse("/**/.env").unwrap();
        let root = path("/h/.config");
        assert_eq!(
            view.subtree_matches(&root, &[&env], true, &Recursion::Physical),
            Truth::Unknown
        );
        assert_eq!(
            view.subtree_matches(&root, &[&env, &token], true, &Recursion::Physical),
            Truth::Yes
        );
        let other = PathPattern::parse("/h/.config/app/other").unwrap();
        assert_eq!(
            view.subtree_matches(&root, &[&other], true, &Recursion::Physical),
            Truth::No
        );
        assert_eq!(
            view.subtree_matches(&root, &[&env, &other], true, &Recursion::Physical),
            Truth::Unknown
        );
        let key = PathPattern::parse("/h/.config/zcache/key").unwrap();
        assert_eq!(
            view.subtree_matches(&root, &[&env, &key], true, &Recursion::Physical),
            Truth::Yes
        );
    }

    /// A glob expansion matches at most [`super::MAX_PATHS_READ`] paths, however often symlinks
    /// lead it through the same directory.
    #[test]
    fn glob_expansions_are_bounded() {
        let mut fixture = Fixture::default();
        for index in 0..50 {
            fixture.add_path(&format!("/t/f{index}")).unwrap();
        }
        for index in 0..100 {
            fixture.add_link(&format!("/w/a{index}"), "/t").unwrap();
        }
        let changes = Changes::default();
        let view = FsView {
            fs: &fixture,
            changes: &changes,
            lookups: &crate::repo::Lookups::default(),
        };
        let star = || GlobComponent::Pattern(Glob::parse("*").unwrap());
        assert!(matches!(
            view.expand_glob("", &path("/w"), &[star(), star()], false),
            GlobExpansion::Unknown
        ));
        let one = [GlobComponent::Literal("a0".into()), star()];
        assert!(matches!(
            view.expand_glob("", &path("/w"), &one, false),
            GlobExpansion::Matches(_)
        ));
    }

    /// Names that do not match cost a glob little, so it finds a few among more than it may match
    /// paths, up to [`super::MAX_NAMES_LISTED`] names.
    #[test]
    fn a_glob_finds_a_few_names_among_many() {
        /// A directory of this many directories, each of which holds the same again.
        struct Crates(usize);
        impl super::Filesystem for Crates {
            fn entry(&self, _: &AbsPath) -> Option<Entry> {
                Some(Entry::Directory)
            }
            fn list(&self, _: &AbsPath, limit: usize) -> Option<Vec<String>> {
                let names = 0..self.0.min(limit.saturating_add(1));
                Some(names.map(|index| format!("crate-{index}")).collect())
            }
        }
        let expand = |count: usize, glob: &str| {
            let view = FsView {
                fs: &Crates(count),
                changes: &Changes::default(),
                lookups: &crate::repo::Lookups::default(),
            };
            let components = [GlobComponent::Pattern(Glob::parse(glob).unwrap())];
            view.expand_glob("", &path("/src"), &components, false)
        };
        let most = super::MAX_NAMES_LISTED;
        assert!(
            matches!(expand(most, "crate-9999*"), GlobExpansion::Matches(words) if words == ["crate-9999"])
        );
        assert!(matches!(expand(most, "other-*"), GlobExpansion::NoMatch));
        assert!(matches!(expand(most, "*"), GlobExpansion::Unknown));
        assert!(matches!(
            expand(most + 1, "crate-9999*"),
            GlobExpansion::Unknown
        ));
    }

    /// The start of a FIFO is never read, since opening one waits for a writer.
    #[cfg(target_os = "linux")]
    #[test]
    fn heads_skip_fifos() {
        use rustix::fs::{CWD, FileType, Mode, mknodat};

        use super::{Filesystem, RealFilesystem};

        let fifo = std::env::temp_dir().join(format!("hellnah-fifo-{}", std::process::id()));
        mknodat(CWD, &fifo, FileType::Fifo, Mode::RUSR | Mode::WUSR, 0).unwrap();
        let head = RealFilesystem.head(&path(fifo.to_str().unwrap()), 4);
        std::fs::remove_file(&fifo).unwrap();
        assert_eq!(head, None);
    }
}
