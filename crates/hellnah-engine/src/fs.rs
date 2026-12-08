//! Reading the filesystem the way the operations will, and what an earlier command changed.
//!
//! The engine reads the filesystem only through [`Filesystem`], so policy examples and tests run
//! against a fixture while the hook reads the real disk.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use crate::execution::Probe;
use crate::path::AbsPath;
use crate::pattern::{Glob, PathPattern};
use crate::repo::{self, Lookups, PushState, Repo};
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

/// Which file a path names, the same through each of its hard links.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileId {
    /// The device that holds the file.
    pub device: u64,
    /// The file's number on its device.
    pub inode: u64,
}

/// A file a path names, with how many hard links it has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inode {
    /// Which file it is.
    pub file: FileId,
    /// How many names the file has, its own included.
    pub links: u64,
}

/// Read access to a filesystem.
pub trait Filesystem {
    /// Returns what `path` names, without following its final component, or `None` when that
    /// cannot be read.
    fn entry(&self, path: &AbsPath) -> Option<Entry>;

    /// Returns the names in a directory, following symlinks, or `None` when it cannot be listed
    /// or holds more than `limit` names.
    fn list(&self, path: &AbsPath, limit: usize) -> Option<Vec<String>>;

    /// Returns which file `path` names, without following its final component, with its link
    /// count, or `None` when the filesystem cannot tell, which leaves every existing entry
    /// unknown, since what the walk records by name then cannot hold.
    fn identity(&self, path: &AbsPath) -> Option<Inode>;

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
}

/// The host's filesystem.
#[derive(Clone, Copy, Debug, Default)]
pub struct RealFilesystem;

impl Filesystem for RealFilesystem {
    fn identity(&self, path: &AbsPath) -> Option<Inode> {
        identity(path)
    }

    fn head(&self, path: &AbsPath, limit: usize) -> Option<Vec<u8>> {
        head(path, limit)
    }

    fn searchable(&self, path: &AbsPath) -> Truth {
        executable(path)
    }

    fn repository(&self, probe: &Probe, deadline: Instant) -> Option<Arc<Repo>> {
        repo::probe(probe, deadline)
    }

    fn push(&self, probe: &Probe, names: &[String], deadline: Instant) -> Option<Arc<PushState>> {
        repo::push(probe, names, deadline)
    }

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

#[cfg(unix)]
fn identity(path: &AbsPath) -> Option<Inode> {
    use std::os::unix::fs::MetadataExt as _;
    let metadata = std::fs::symlink_metadata(path.as_str()).ok()?;
    Some(Inode {
        file: FileId {
            device: metadata.dev(),
            inode: metadata.ino(),
        },
        links: metadata.nlink(),
    })
}

#[cfg(not(unix))]
const fn identity(_: &AbsPath) -> Option<Inode> {
    None
}

/// Reads only a regular file: opening a FIFO, a device or a socket may block or act on
/// hardware, so the type is checked before the open, and the open file must be the one checked.
#[cfg(unix)]
fn head(path: &AbsPath, limit: usize) -> Option<Vec<u8>> {
    use std::io::Read as _;
    use std::os::unix::fs::MetadataExt as _;

    use rustix::fs::{Mode, OFlags, open};
    let checked = std::fs::symlink_metadata(path.as_str()).ok()?;
    if !checked.is_file() {
        return None;
    }
    // Should the path change kind after the check, the open neither follows a link nor waits.
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let file = std::fs::File::from(open(path.as_str(), flags, Mode::empty()).ok()?);
    let opened = file.metadata().ok()?;
    if !opened.is_file() || (opened.dev(), opened.ino()) != (checked.dev(), checked.ino()) {
        return None;
    }
    let mut head = Vec::new();
    file.take(u64::try_from(limit).ok()?)
        .read_to_end(&mut head)
        .ok()?;
    Some(head)
}

#[cfg(not(unix))]
const fn head(_: &AbsPath, _: usize) -> Option<Vec<u8>> {
    None
}

/// An in-memory filesystem for policy examples and tests.
///
/// Every ancestor of a listed path is a directory.
#[derive(Clone, Debug, Default)]
pub(crate) struct Fixture {
    entries: BTreeMap<AbsPath, Entry>,
    /// The hard links it declares, each with the name of the file it links.
    hardlinks: BTreeMap<AbsPath, AbsPath>,
    /// What each file that has content holds, by the file's name.
    contents: BTreeMap<AbsPath, String>,
    /// The FIFOs it declares, which name files that are not regular.
    fifos: BTreeSet<AbsPath>,
    /// The repositories it declares; a directory in none is in no repository.
    repositories: Vec<(Arc<Repo>, Arc<PushState>)>,
    /// Whether a name finds the entry whose name differs from it in ASCII case alone.
    fold_case: bool,
}

impl Fixture {
    /// Declares a repository, with what a push from it reads.
    pub(crate) fn add_repository(&mut self, repository: Repo, push: PushState) {
        self.repositories
            .push((Arc::new(repository), Arc::new(push)));
    }

    /// Returns the innermost declared repository whose worktree holds a probe's directory.
    fn declared(&self, probe: &Probe) -> Option<&(Arc<Repo>, Arc<PushState>)> {
        self.repositories
            .iter()
            .filter(|(repository, _)| probe.dir.is_at_or_below(&repository.worktree))
            .max_by_key(|(repository, _)| repository.worktree.as_str().len())
    }

    /// Makes a name find the entry whose name differs from it in ASCII case alone, as APFS
    /// does by default.
    pub(crate) const fn fold_case(&mut self) {
        self.fold_case = true;
    }

    /// Returns the path a directory's entry `name` has as the fixture stores it: the name of a
    /// declared entry, or of a directory one implies, that differs in ASCII case alone where
    /// the fixture folds case, and `name` otherwise.
    fn stored(&self, directory: &AbsPath, name: &str) -> AbsPath {
        let written = directory.child(name);
        if !self.fold_case {
            return written;
        }
        let depth = directory.components().count();
        self.entries
            .keys()
            .filter(|key| key.is_at_or_below(directory))
            .filter_map(|key| key.components().nth(depth))
            .find(|stored| stored.eq_ignore_ascii_case(name))
            .map_or(written, |stored| directory.child(stored))
    }

    /// Returns the path a path's entry has as the fixture stores it, following the symlinks
    /// above it but not one at its end.
    fn lookup(&self, path: &AbsPath) -> Option<AbsPath> {
        let parent = self.follow(&path.parent())?;
        Some(match path.file_name() {
            Some(name) => self.stored(&parent, name),
            None => AbsPath::root(),
        })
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

    /// Adds a file the shell may execute whose first line is `line`, such as `#!/bin/sh`.
    pub(crate) fn add_script(&mut self, text: &str, line: &str) -> Option<()> {
        self.add_executable(text)?;
        self.contents
            .insert(AbsPath::parse(text)?, format!("{line}\n"));
        Some(())
    }

    /// Adds a file the shell may not execute that holds `content`.
    pub(crate) fn add_file(&mut self, text: &str, content: &str) -> Option<()> {
        self.add_path(text)?;
        self.contents
            .insert(AbsPath::parse(text)?, content.to_owned());
        Some(())
    }

    /// Adds `link` as another name of the file the fixture declares at `file`.
    pub(crate) fn add_hardlink(&mut self, file: &str, link: &str) -> Option<()> {
        let file = AbsPath::parse(file)?;
        let file = self.hardlinks.get(&file).cloned().unwrap_or(file);
        let entry = self.entries.get(&file)?.clone();
        if !matches!(entry, Entry::File { .. }) {
            return None;
        }
        let link = AbsPath::parse(link)?;
        self.entries.insert(link.clone(), entry);
        self.hardlinks.insert(link, file);
        Some(())
    }

    /// Returns the name the fixture declares the file at `path` under, through its hard links.
    fn file<'a>(&'a self, path: &'a AbsPath) -> &'a AbsPath {
        self.hardlinks.get(path).unwrap_or(path)
    }

    /// Adds a character device.
    pub(crate) fn add_device(&mut self, text: &str) -> Option<()> {
        self.entries.insert(AbsPath::parse(text)?, Entry::Device);
        Some(())
    }

    /// Adds a FIFO, which nobody may execute.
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
            let next = self.stored(&current, &component);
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
    /// A declared path, numbered among them, on device 0, or a directory a declared path
    /// implies, numbered by its name on device 1, with as many links as its hard link group has
    /// names.
    fn identity(&self, path: &AbsPath) -> Option<Inode> {
        let path = self.lookup(path)?;
        let file = self.file(&path);
        let (device, inode) = match self.entries.keys().position(|key| key == file) {
            Some(index) => (0, u64::try_from(index).ok()?),
            None if self.entry(&path)? == Entry::Directory => {
                let mut hasher = std::hash::DefaultHasher::new();
                std::hash::Hash::hash(&path, &mut hasher);
                (1, std::hash::Hasher::finish(&hasher))
            }
            None => return None,
        };
        let links = 1 + self
            .hardlinks
            .values()
            .filter(|linked| *linked == file)
            .count();
        Some(Inode {
            file: FileId { device, inode },
            links: u64::try_from(links).ok()?,
        })
    }

    /// A declared file's content, empty unless the fixture gives it.
    fn head(&self, path: &AbsPath, limit: usize) -> Option<Vec<u8>> {
        let path = self.lookup(path)?;
        let file = self.file(&path);
        let Some(Entry::File { .. }) = self.entries.get(file) else {
            return None;
        };
        if self.fifos.contains(file) {
            return None;
        }
        let content = self.contents.get(file).map_or(&[][..], String::as_bytes);
        Some(content.get(..limit).unwrap_or(content).to_vec())
    }

    /// Every directory of a fixture is searchable.
    fn searchable(&self, _path: &AbsPath) -> Truth {
        Truth::Yes
    }

    /// The innermost declared repository whose worktree holds the directory.
    fn repository(&self, probe: &Probe, _deadline: Instant) -> Option<Arc<Repo>> {
        self.declared(probe)
            .map(|(repository, _)| Arc::clone(repository))
    }

    /// Every ref the repository declares, of which the push reads those it needs.
    fn push(&self, probe: &Probe, _names: &[String], _deadline: Instant) -> Option<Arc<PushState>> {
        self.declared(probe).map(|(_, push)| Arc::clone(push))
    }

    fn entry(&self, path: &AbsPath) -> Option<Entry> {
        let path = self.lookup(path)?;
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

/// How many bytes of a file Linux reads for its `#!` line.
const SHEBANG_LIMIT: usize = 256;

/// Paths that earlier commands on the same path of the walk may have changed.
///
/// A write, delete or unknown effect on a path changes that path, everything below it and the
/// listing of its parent; an opaque execution changes everything.
/// An effect that only opens a path for output writes it instead: what the path names keeps
/// its kind, an absent path may now be a regular file, and its parent may list it.
///
/// A change that may rewrite an existing file's bytes or mode is recorded by the file as well,
/// since every hard link to it reads the change.
/// One the walk cannot place reaches every file that has another name, while a file with one
/// link is changed only through its own path, unless a step before may have given it another
/// name.
///
/// What it records lives on the heap, and only once something changed: the walk's recursion
/// keeps many states on the stack, which every byte of this grows.
#[derive(Clone, Debug, Default)]
pub(crate) struct Changes(Option<Box<Recorded>>);

const _: () = assert!(std::mem::size_of::<Changes>() == std::mem::size_of::<usize>());

/// What [`Changes`] records, which it reads as nothing until a first change.
static NOTHING: Recorded = Recorded {
    everything: false,
    paths: BTreeSet::new(),
    files: BTreeSet::new(),
    shared: false,
    unplaced: false,
    named: false,
    written: BTreeSet::new(),
    links: BTreeMap::new(),
    programs: false,
    repositories: false,
};

impl std::ops::Deref for Changes {
    type Target = Recorded;

    fn deref(&self) -> &Recorded {
        self.0.as_deref().unwrap_or(&NOTHING)
    }
}

impl std::ops::DerefMut for Changes {
    fn deref_mut(&mut self) -> &mut Recorded {
        self.0.get_or_insert_with(Box::default)
    }
}

impl PartialEq for Changes {
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}

impl Eq for Changes {}

impl PartialOrd for Changes {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Changes {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (**self).cmp(&**other)
    }
}

impl std::hash::Hash for Changes {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        (**self).hash(state);
    }
}

/// The changes a command made, as [`Changes`] holds them.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Recorded {
    everything: bool,
    paths: BTreeSet<AbsPath>,
    /// Files a change may have rewritten, through whichever name.
    files: BTreeSet<FileId>,
    /// Whether a change may have rewritten a file the walk cannot name through a name the file
    /// had when the command started.
    shared: bool,
    /// Whether a change may have rewritten a file the walk cannot name, which may be any.
    unplaced: bool,
    /// Whether a step may have given an existing file another name, a hard link.
    named: bool,
    /// Paths an open for output may have written, whose kind it left as it was.
    written: BTreeSet<AbsPath>,
    /// Symlinks the command made, by path, with their targets as written, which is all that
    /// is known at those changed paths.
    links: BTreeMap<AbsPath, String>,
    /// Whether a program ran, which may have changed paths beyond those recorded.
    programs: bool,
    /// Whether a program ran that may have changed a git repository's state beyond the paths
    /// recorded, as an unmodeled program or a `git checkout` may.
    repositories: bool,
}

impl Recorded {
    /// Records that a program ran.
    pub(crate) fn ran_program(&mut self) {
        self.programs = true;
    }

    /// Records that a program may have changed a git repository's state.
    pub(crate) fn change_repositories(&mut self) {
        self.repositories = true;
    }

    /// Returns whether a step may have changed a repository's state, and so any file in its
    /// worktree.
    fn changed_repositories(&self) -> bool {
        self.everything || self.repositories
    }

    /// Returns whether the command may have changed what git reports of any repository: it
    /// changed a path, which may be a config file or a symlink to one, or ran a program not
    /// known to leave repository state alone.
    fn reach_repositories(&self) -> bool {
        self.everything
            || self.repositories
            || !self.paths.is_empty()
            || !self.written.is_empty()
            || !self.links.is_empty()
    }

    /// Records a change to `path` and everything below it.
    pub(crate) fn record(&mut self, path: &AbsPath) {
        if !self.everything {
            self.paths.insert(path.clone());
            self.links.retain(|link, _| !link.may_be_at_or_below(path));
        }
    }

    /// Records that a change may have rewritten the bytes or mode of a file.
    pub(crate) fn rewrite(&mut self, rewritten: Rewritten) {
        match rewritten {
            Rewritten::File(file) => {
                self.files.insert(file);
            }
            Rewritten::Shared => self.shared = true,
            Rewritten::Any => self.unplaced = true,
        }
    }

    /// Records that a step may have given an existing file another name, a hard link.
    pub(crate) fn add_names(&mut self) {
        self.named = true;
    }

    /// Returns whether a step may have given an existing file another name.
    pub(crate) fn added_names(&self) -> bool {
        self.everything || self.named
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
        self.programs |= other.programs;
        self.repositories |= other.repositories;
        self.files.extend(&other.files);
        self.shared |= other.shared;
        self.unplaced |= other.unplaced;
        self.named |= other.named;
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

    /// Returns whether `path` itself may have changed.
    fn path_changed(&self, path: &AbsPath) -> bool {
        self.everything
            || self
                .paths
                .iter()
                .any(|changed| path.is_at_or_below(changed))
    }

    /// Returns whether a change may have made the missing `path`, or a directory above it,
    /// under another name the filesystem may take for the same one. A change under the same
    /// name is what the rest of the record answers.
    fn may_have_made(&self, path: &AbsPath) -> bool {
        self.paths
            .iter()
            .chain(&self.written)
            .chain(self.links.keys())
            .any(|made| {
                path.may_be_at_or_below(made) && !path.is_at_or_below(made)
                    || made.may_be_at_or_below(path) && !made.is_at_or_below(path)
            })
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

/// A file a change may have rewritten, which every name of it reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Rewritten {
    /// The file with this identity.
    File(FileId),
    /// A file the walk cannot name, through a name the file had when the command started,
    /// which only a file with more than one link has besides its own path.
    Shared,
    /// Any file, as through a name a step before may have given it.
    Any,
}

impl Rewritten {
    /// Returns whether the change may have reached the file a run read, or one the walk could
    /// not name.
    pub(crate) fn reaches(self, run: Option<Inode>) -> bool {
        match (self, run) {
            (Self::File(file), Some(run)) => file == run.file,
            (Self::Shared, Some(run)) => run.links != 1,
            (Self::File(_) | Self::Shared | Self::Any, None) | (Self::Any, Some(_)) => true,
        }
    }
}

/// What one part of a command did with a path, as [`Trace`] records it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Touched {
    /// Read what the path names, and found it.
    Entry(AbsPath),
    /// Read what the path names, and found nothing, which a change below it may create.
    Missing(AbsPath),
    /// Listed the directory.
    Listing(AbsPath),
    /// Wrote the file, which keeps what the path names, and made it where it `creates` it.
    Content { path: AbsPath, creates: bool },
    /// Changed what the path, or a path below it, names.
    Names(AbsPath),
    /// May have rewritten the bytes or mode of a file.
    Rewrite(Rewritten),
    /// Read a file to run as a program, or a file it cannot name.
    Runs(Option<Inode>),
    /// May have changed any path.
    Everything,
    /// Read which repository a git run acts on.
    Repository,
    /// Read a file in a worktree, which a change to a repository's state may rewrite.
    Worktree,
    /// May have changed a git repository's state beyond the paths it reports.
    Repositories,
}

/// What each part of a command read of the filesystem and changed, in the order the walk met
/// it, so that the walk can tell when a step that runs beside another depends on what that
/// one changes.
#[derive(Default)]
pub(crate) struct Trace {
    /// The part of the command the walk is in, which the walk numbers.
    pub(crate) part: Cell<usize>,
    pub(crate) touched: RefCell<Vec<(usize, Touched)>>,
    /// The decision's repository lookups, which every shell reading shares.
    pub(crate) lookups: Rc<Lookups>,
}

impl Trace {
    /// Records what the current part did with a path.
    pub(crate) fn touch(&self, touched: Touched) {
        self.touched.borrow_mut().push((self.part.get(), touched));
    }
}

/// The filesystem as one point of the walk sees it.
#[derive(Clone, Copy)]
pub(crate) struct FsView<'a> {
    pub(crate) fs: &'a dyn Filesystem,
    pub(crate) changes: &'a Changes,
    /// Directory entries read so far in this decision.
    pub(crate) work: &'a Cell<u32>,
    /// Where each read is recorded.
    pub(crate) trace: &'a Trace,
}

impl FsView<'_> {
    /// Reads an entry, or returns `None` once the decision's budget is spent.
    ///
    /// What the walk records holds by name, so an entry the filesystem shows under two names is
    /// unknown, and so is a missing name a change may have made under another.
    fn entry(&self, path: &AbsPath) -> Option<Entry> {
        self.spend(1)?;
        let entry = self.fs.entry(path);
        self.trace.touch(if entry == Some(Entry::Missing) {
            Touched::Missing(path.clone())
        } else {
            Touched::Entry(path.clone())
        });
        match entry? {
            Entry::Missing => (!self.changes.may_have_made(path)).then_some(Entry::Missing),
            entry => self.one_name(path, &entry).then_some(entry),
        }
    }

    /// Returns whether the decision read the existing entry at `path` under that name alone,
    /// which only an entry whose identity the filesystem tells can show.
    fn one_name(&self, path: &AbsPath, entry: &Entry) -> bool {
        self.fs.identity(path).is_some_and(|inode| {
            self.trace
                .lookups
                .one_name(inode.file, path, *entry == Entry::Directory)
        })
    }

    /// Lists a directory within what is left of the decision's budget, charged before the
    /// listing is read.
    fn list(&self, path: &AbsPath) -> Option<Vec<String>> {
        self.trace.touch(Touched::Listing(path.clone()));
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
        self.trace.touch(Touched::Entry(path.clone()));
        self.fs.entry(path) == Some(Entry::Device)
    }

    /// Returns whether a write to a resolved path may create it: unless the filesystem shows a
    /// file or device there that the command left alone.
    ///
    /// The lookup is outside the decision's budget, as [`Self::is_device`]'s is, so that how a
    /// write is recorded never changes what the walk can still read.
    pub(crate) fn may_create(&self, path: &AbsPath) -> bool {
        self.changes.links.contains_key(path)
            || self.changes.path_changed(path)
            || !matches!(
                self.fs.entry(path),
                Some(Entry::File { .. } | Entry::Device)
            )
    }

    /// Returns which repository a git run acts on, or `None` when a step before it may have
    /// changed what git would report, and records the read.
    pub(crate) fn repository(&self, probe: &Probe) -> Option<Arc<Repo>> {
        if self.changes.reach_repositories() {
            return None;
        }
        let repository = self.trace.lookups.repository(self.fs, probe)?;
        self.trace.touch(Touched::Repository);
        Some(repository)
    }

    /// Returns what a push from a git run's directory reads, with the local refs its sources
    /// `names` may stand for, under the same conditions as [`Self::repository`].
    pub(crate) fn push(&self, probe: &Probe, names: &[String]) -> Option<Arc<PushState>> {
        if self.changes.reach_repositories() {
            return None;
        }
        let push = self.trace.lookups.push(self.fs, probe, names)?;
        self.trace.touch(Touched::Repository);
        Some(push)
    }

    /// Returns what a resolved path names, or `None` when that is unknown or changed.
    ///
    /// A written path names what it did, except that an absent one may now be a file, and that
    /// a file may now hold anything, so whether it runs as a program is unknown.
    pub(crate) fn entry_of(&self, path: &AbsPath) -> Option<Entry> {
        if let Some(target) = self.changes.links.get(path) {
            self.trace.touch(Touched::Entry(path.clone()));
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

    /// Returns whether the program file at a resolved path runs as the filesystem shows it when
    /// the kernel runs it: the file is unchanged, and so is the interpreter its `#!` line names.
    /// Where the line's argument is a plain program name, every file of that name on `PATH`,
    /// which `path_files` lists as the walk reads `PATH`, must be unchanged too, and so must
    /// `/bin/sh` when there is one.
    ///
    /// A file whose start cannot be read is unknown, and so is an interpreter other than an
    /// absolute path to a file that is not a script itself, which the kernel would run through
    /// yet another interpreter, and any argument but one plain program name.
    pub(crate) fn runs_as_shown(
        &self,
        path: &AbsPath,
        path_files: &dyn Fn(&str) -> Option<Vec<AbsPath>>,
    ) -> bool {
        if !self.unchanged(path) {
            return false;
        }
        let Some(head) = self.fs.head(path, SHEBANG_LIMIT) else {
            return false;
        };
        let Some(line) = head.strip_prefix(b"#!") else {
            return true;
        };
        let Some(shebang) = Shebang::parse(line) else {
            return false;
        };
        let Some(interpreter) = self.resolve(shebang.interpreter, true) else {
            return false;
        };
        if !self.plain_program(&interpreter) {
            return false;
        }
        // Kernels and interpreters read an argument differently, and an option may take the
        // script's own path as its value, as env's `-a` does, so the walk knows only one: a
        // plain program name, which any interpreter may run from `PATH` as env does.
        let Some(argument) = shebang.argument else {
            return true;
        };
        let plain_name = argument.starts_with(|first: char| first.is_ascii_alphanumeric())
            && argument
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || "._+".contains(character));
        if !plain_name {
            return false;
        }
        // `execvp` may go on to a later file of the name, and runs one it cannot run itself
        // with `/bin/sh`.
        let Some(programs) = path_files(argument) else {
            return false;
        };
        programs.iter().all(|program| self.plain_program(program))
            && (programs.is_empty() || self.fallback_shell_unchanged())
    }

    /// Returns whether `/bin/sh`, through which `execvp` runs a file it cannot run itself, is
    /// unchanged or absent.
    fn fallback_shell_unchanged(&self) -> bool {
        let Some(shell) = self.resolve("/bin/sh", true) else {
            return false;
        };
        match self.entry_of(&shell) {
            Some(Entry::Missing) => true,
            Some(Entry::File { .. }) => self.unchanged(&shell),
            Some(Entry::Directory | Entry::Device | Entry::Symlink(_)) | None => false,
        }
    }

    /// Returns whether the file at a resolved path is a regular file that no change the
    /// command made reached through any of its names, so that a program reading it reads what
    /// the filesystem shows.
    pub(crate) fn reads_as_shown(&self, path: &AbsPath) -> bool {
        self.fs.head(path, 0).is_some() && self.unchanged(path)
    }

    /// Returns the text of the regular file at a resolved path, as [`Lookups::text`] reads it,
    /// when no change the command made may have reached the file and no earlier step may have
    /// changed a repository's state, as a `git switch` rewrites files outside the paths it names.
    pub(crate) fn text(&self, path: &AbsPath) -> Option<Rc<str>> {
        self.trace.touch(Touched::Worktree);
        // Git updates files under its own directory as bookkeeping, even on a call that only
        // reads, as its textconv cache does.
        let in_git = path.components().any(|component| component == ".git");
        if in_git || self.changes.changed_repositories() || !self.unchanged(path) {
            return None;
        }
        self.trace.lookups.text(self.fs, path)
    }

    /// Returns whether a resolved path names an unchanged file the kernel runs itself, rather
    /// than through an interpreter its `#!` line names.
    fn plain_program(&self, path: &AbsPath) -> bool {
        matches!(self.entry_of(path), Some(Entry::File { .. }))
            && self
                .fs
                .head(path, 2)
                .is_some_and(|head| !head.starts_with(b"#!"))
            && self.unchanged(path)
    }

    /// Returns whether no change the command made may have rewritten the bytes or mode of the
    /// file at a resolved path, through any of its names, and records the read.
    pub(crate) fn unchanged(&self, path: &AbsPath) -> bool {
        let run = self.fs.identity(path);
        self.trace.touch(Touched::Runs(run));
        let changes = self.changes;
        let reached = |rewritten: Rewritten| rewritten.reaches(run);
        !(changes.unplaced && reached(Rewritten::Any)
            || changes.shared && reached(Rewritten::Shared)
            || changes
                .files
                .iter()
                .any(|&file| reached(Rewritten::File(file))))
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
                // The final name is left as written, but must be the one name of its entry, so
                // that a change recorded at it holds there alone.
                if link.is_none()
                    && let Some(entry) = self.fs.entry(&next)
                    && !match entry {
                        Entry::Missing => !self.changes.may_have_made(&next),
                        entry => self.one_name(&next, &entry),
                    }
                {
                    return None;
                }
                current = next;
                continue;
            }
            let entry = match link {
                Some(target) => {
                    self.trace.touch(Touched::Entry(next.clone()));
                    Entry::Symlink(target.clone())
                }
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

    /// Returns whether `cd` into `path` surely works: no program ran before, which may have
    /// changed what the filesystem shows; every component is a directory, none of them a link
    /// or changed by the command, so that the kernel follows the path as written; and the user
    /// may search it. Any other answer is unknown, since a shell may still enter it another way.
    pub(crate) fn enters(&self, path: &AbsPath) -> bool {
        if self.changes.programs {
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

/// A script's `#!` line, as the kernel reads it.
struct Shebang<'a> {
    /// The program that runs the script, the first word.
    interpreter: &'a str,
    /// The rest of the line without its surrounding blanks, which the kernel passes as one
    /// argument.
    argument: Option<&'a str>,
}

impl<'a> Shebang<'a> {
    /// Reads what follows the `#!`.
    ///
    /// A line that does not end within what the kernel reads is unknown, and so is a relative
    /// interpreter, which the kernel looks up from the working directory.
    fn parse(line: &'a [u8]) -> Option<Self> {
        let end = line.iter().position(|&byte| byte == b'\n')?;
        let line = std::str::from_utf8(line.get(..end)?)
            .ok()?
            .trim_matches([' ', '\t']);
        let (interpreter, argument) = line.split_once([' ', '\t']).unwrap_or((line, ""));
        let argument = argument.trim_matches([' ', '\t']);
        interpreter.starts_with('/').then_some(Self {
            interpreter,
            argument: (!argument.is_empty()).then_some(argument),
        })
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

    use super::{
        Changes, Entry, Fixture, FsView, GlobComponent, GlobExpansion, MAX_ENTRIES_READ, Trace,
    };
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
        let work = Cell::new(0);
        let trace = Trace::default();
        let view = FsView {
            fs: &fixture,
            changes: &changes,
            work: &work,
            trace: &trace,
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
        let trace = Trace::default();
        let view = FsView {
            fs: &fixture,
            changes: &changes,
            work: &work,
            trace: &trace,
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

    /// A change under another name a filesystem may take for a link the command made drops
    /// the link, which may no longer be there.
    #[test]
    fn a_change_under_another_name_drops_a_made_link() {
        let fixture = fixture();
        let mut changes = Changes::default();
        changes.record(&path("/w/new"));
        changes.link(path("/w/new"), "/etc".to_owned());
        changes.record(&path("/w/NEW"));
        let work = Cell::new(0);
        let trace = Trace::default();
        let view = FsView {
            fs: &fixture,
            changes: &changes,
            work: &work,
            trace: &trace,
        };
        assert_eq!(view.resolve("/w/new/hosts", false), None);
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
        let trace = Trace::default();
        let view = FsView {
            fs: &fixture,
            changes: &changes,
            work: &work,
            trace: &trace,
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
        let trace = Trace::default();
        let view = FsView {
            fs: &fixture,
            changes: &changes,
            work: &work,
            trace: &trace,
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
        let trace = Trace::default();
        let view = FsView {
            fs: &fixture,
            changes: &changes,
            work: &work,
            trace: &trace,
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

    /// Hard links name one file and a copy another, so a change through one link reaches a run
    /// of the other alone, and the start of a file is read but a directory's is not.
    #[cfg(unix)]
    #[test]
    fn hard_links_name_one_file() {
        use super::{Filesystem, RealFilesystem, Rewritten};

        let directory = std::env::temp_dir().join(format!("hellnah-links-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let name = |file: &str| path(directory.join(file).to_str().unwrap());
        std::fs::write(directory.join("tool"), "#!/bin/sh\necho ok\n").unwrap();
        std::fs::hard_link(directory.join("tool"), directory.join("tool-copy")).unwrap();
        std::fs::copy(directory.join("tool"), directory.join("other")).unwrap();
        let identity = |file: &str| RealFilesystem.identity(&name(file));
        let (tool, copy, other) = (identity("tool"), identity("tool-copy"), identity("other"));
        let links = (tool.map(|tool| tool.links), other.map(|other| other.links));
        let head = RealFilesystem.head(&name("tool"), 4);
        let listing = RealFilesystem.head(&path(directory.to_str().unwrap()), 4);
        let mut changes = Changes::default();
        changes.rewrite(Rewritten::File(copy.unwrap().file));
        let work = Cell::new(0);
        let trace = Trace::default();
        let view = FsView {
            fs: &RealFilesystem,
            changes: &changes,
            work: &work,
            trace: &trace,
        };
        let nowhere = |_: &str| None;
        let runs = (
            view.runs_as_shown(&name("tool"), &nowhere),
            view.runs_as_shown(&name("other"), &nowhere),
        );
        std::fs::remove_dir_all(&directory).unwrap();
        assert!(tool.is_some());
        assert_eq!(tool, copy);
        assert_ne!(tool.map(|tool| tool.file), other.map(|other| other.file));
        assert_eq!(links, (Some(2), Some(1)));
        assert_eq!(head, Some(b"#!/b".to_vec()));
        assert_eq!(listing, None);
        assert_eq!(runs, (false, true));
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

    /// Globs skip hidden names unless the pattern starts with a dot.
    #[test]
    fn expands_globs() {
        let fixture = fixture();
        let changes = Changes::default();
        let work = Cell::new(0);
        let trace = Trace::default();
        let view = FsView {
            fs: &fixture,
            changes: &changes,
            work: &work,
            trace: &trace,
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
