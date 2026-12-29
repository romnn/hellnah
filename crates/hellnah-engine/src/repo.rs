//! The git repository a command acts on, as read-only git plumbing reports it.
//!
//! The answer is a snapshot taken when the call is decided, so another process can change it
//! before the call runs, as it can any file. Any doubt gives no answer, never a guess.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::execution::Probe;
use crate::fs::{Entry, Filesystem, MAX_NAMES_LISTED};
use crate::path::AbsPath;

/// A repository, with where git keeps the state of the worktree a directory is in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
    /// The working tree the directory is in: a linked worktree's own, if it is one.
    pub(crate) worktree: AbsPath,
    /// The worktree's own git directory, which holds its `HEAD` and rebase state.
    pub(crate) git_dir: AbsPath,
    /// The git directory its worktrees share, which holds the refs and the config: the
    /// worktree's own unless it is a linked one.
    pub(crate) common_dir: AbsPath,
    /// The repository's main checkout, which a linked worktree shares; `None` when git names
    /// none, as for a bare repository.
    pub(crate) checkout: Option<AbsPath>,
}

/// What git reads to work out what a push asks for, from one repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PushState {
    /// The branch `HEAD` names, as a full ref, or `None` when it is detached.
    pub(crate) head: Option<String>,
    /// The settings that bear on a push, in the order git reads them, repeated keys included.
    pub(crate) config: Vec<(String, String)>,
    /// Local refs, each with the ref it points to when it is symbolic: at least those a source
    /// of the push may name, `HEAD`'s branch and every remote's `HEAD`.
    pub(crate) refs: Vec<(String, Option<String>)>,
    /// How many hex digits a full object id has in the repository's storage format.
    pub(crate) id_length: usize,
}

/// What `git checkout NAME` reads to tell whether NAME is a revision or a pathspec, from one
/// repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckoutState {
    /// Whether git resolves NAME as a commit: a ref under one of the names git tries for it,
    /// or a commit's object id.
    pub(crate) revision: bool,
    /// Whether `checkout.guess` turns guessing on or off, unless it is unset.
    pub(crate) guess: Option<bool>,
    /// Whether the remotes' fetch mappings give NAME exactly one remote-tracking branch that is
    /// there, from which git makes a new branch NAME.
    pub(crate) tracked: bool,
}

impl CheckoutState {
    /// Reads what a checkout of `name` finds in a repository's fetch mappings, `config`, and
    /// its refs, of which `refs` holds at least those named after `name`.
    pub(crate) fn read(
        name: &str,
        config: &[(String, String)],
        refs: &[String],
        guess: Option<bool>,
    ) -> Self {
        let there = |name: &String| refs.contains(name);
        let tracked = tracking_refs(name, config)
            .is_some_and(|tracking| tracking.iter().filter(|name| there(name)).count() == 1);
        Self {
            revision: revision_refs(name).iter().any(there),
            guess,
            tracked,
        }
    }
}

/// Returns the refs git tries for a revision `name` under `refs/`, as `git checkout` does
/// before it reads the word as a pathspec: `name` itself when it is a full ref name.
fn revision_refs(name: &str) -> Vec<String> {
    let mut refs = vec![
        format!("refs/{name}"),
        format!("refs/tags/{name}"),
        format!("refs/heads/{name}"),
        format!("refs/remotes/{name}"),
        format!("refs/remotes/{name}/HEAD"),
    ];
    if name.starts_with("refs/") {
        refs.push(name.to_owned());
    }
    refs
}

/// Returns the remote-tracking branch each remote's fetch mappings, `remote.*.fetch` in
/// `config`, give a branch `name`: the first mapping that matches it, as git takes. `None`
/// when a mapping is one this does not read: a mapping of every branch,
/// `refs/heads/*:DESTINATION/*`, and one of a single branch are read.
fn tracking_refs(name: &str, config: &[(String, String)]) -> Option<Vec<String>> {
    let branch = format!("refs/heads/{name}");
    let mut tracking: Vec<(&str, Option<String>)> = Vec::new();
    for (key, mapping) in config {
        let Some(remote) = key
            .strip_prefix("remote.")
            .and_then(|rest| rest.strip_suffix(".fetch"))
        else {
            continue;
        };
        let mapping = mapping.strip_prefix('+').unwrap_or(mapping);
        let (source, destination) = mapping.split_once(':')?;
        let mapped = match (source.strip_suffix('*'), destination.strip_suffix('*')) {
            (Some("refs/heads/"), Some(prefix)) if !prefix.contains('*') => {
                Some(format!("{prefix}{name}"))
            }
            (None, None) if !source.contains('*') && !destination.contains('*') => {
                (source == branch).then(|| destination.to_owned())
            }
            _ => return None,
        };
        match tracking.iter_mut().find(|(known, _)| *known == remote) {
            Some((_, first)) => {
                if first.is_none() {
                    *first = mapped;
                }
            }
            None => tracking.push((remote, mapped)),
        }
    }
    Some(
        tracking
            .into_iter()
            .filter_map(|(_, mapped)| mapped)
            .collect(),
    )
}

/// Returns whether git looks a word that names no ref up as an object id, full or abbreviated: all
/// but the all-zero one, which names no object.
pub(crate) fn is_object_id(word: &str) -> bool {
    (4..=64).contains(&word.len())
        && word.bytes().all(|byte| byte.is_ascii_hexdigit())
        && word.bytes().any(|byte| byte != b'0')
}

/// Returns whether a ref name is plain: no option, glob, escape, space or NUL.
fn plain(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('-') && !name.contains(['*', '?', '[', '\\', ' ', '\0'])
}

/// Asks git what `git checkout NAME` from a probe's directory finds, and gives up at
/// `deadline`. A name that is no plain ref name gives no answer.
pub(crate) fn checkout(probe: &Probe, name: &str, deadline: Instant) -> Option<Arc<CheckoutState>> {
    if !plain(name) {
        return None;
    }
    let config = match run(
        probe,
        &["config", "-z", "--get-regexp", r"^remote\..*\.fetch$"],
        deadline,
    )? {
        (0, output) => settings(&output)?,
        (1, _) => Vec::new(),
        _ => return None,
    };
    let mut args = vec!["for-each-ref".to_owned(), "--format=%(refname)".to_owned()];
    args.extend(revision_refs(name));
    args.extend(tracking_refs(name, &config).unwrap_or_default());
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let refs: Vec<String> = std::str::from_utf8(&query(probe, &args, deadline)?)
        .ok()?
        .lines()
        .map(str::to_owned)
        .collect();
    let mut state = CheckoutState::read(name, &config, &refs, None);
    // git resolves a word that is an object id, full or abbreviated, on its own, and switches
    // where that is a commit; an abbreviation of several objects is no revision.
    if !state.revision && is_object_id(name) {
        state.revision = match run(probe, &["rev-parse", "--verify", "--quiet", name], deadline)? {
            (0, output) => {
                let commit = format!("{}^{{commit}}", line(&output)?);
                match run(
                    probe,
                    &["rev-parse", "--verify", "--quiet", &commit],
                    deadline,
                )? {
                    (0, _) => true,
                    (1, _) => false,
                    _ => return None,
                }
            }
            (1, _) => false,
            _ => return None,
        };
    }
    if state.revision || !state.tracked {
        return Some(Arc::new(state));
    }
    let guess = match run(
        probe,
        &["config", "--type=bool", "--get", "checkout.guess"],
        deadline,
    )? {
        (0, output) => Some(line(&output)? == "true"),
        (1, _) => None,
        _ => return None,
    };
    Some(Arc::new(CheckoutState { guess, ..state }))
}

impl PushState {
    /// Returns every value of a setting, in order. git compares section and key names without
    /// regard to case, and a subsection, such as a branch's name, exactly.
    pub(crate) fn values(&self, key: &str) -> Vec<&str> {
        self.config
            .iter()
            .filter(|(name, _)| same_setting(name, key))
            .map(|(_, value)| value.as_str())
            .collect()
    }

    /// Returns the last value of a setting, which is the one git uses.
    pub(crate) fn value(&self, key: &str) -> Option<&str> {
        self.values(key).last().copied()
    }

    /// Returns the one local ref a refspec's source names, with the ref it points to when it is
    /// symbolic, or `None` where it names none, or several, which git refuses.
    pub(crate) fn local_ref(&self, source: &str) -> Option<(&str, Option<&str>)> {
        match self.local_refs(source).as_slice() {
            [(name, target)] => Some((name.as_str(), target.as_deref())),
            _ => None,
        }
    }

    /// Returns the local refs a refspec's source names, as git's `count_refspec_match` finds
    /// them: the source as a full name, or under `refs/`, `refs/tags/`, `refs/heads/`,
    /// `refs/remotes/` or as `refs/remotes/NAME/HEAD`. A match outside `refs/heads/` and
    /// `refs/tags/` that spells less than the name is weak, and counts only when there is no
    /// other. A ref one level below `refs/`, such as `refs/stash`, is no local ref.
    fn local_refs(&self, source: &str) -> Vec<&(String, Option<String>)> {
        let names = [
            source.to_owned(),
            format!("refs/{source}"),
            format!("refs/tags/{source}"),
            format!("refs/heads/{source}"),
            format!("refs/remotes/{source}"),
            format!("refs/remotes/{source}/HEAD"),
        ];
        let (strong, weak): (Vec<_>, Vec<_>) = self
            .refs
            .iter()
            .filter(|(name, _)| {
                names.contains(name)
                    && name
                        .strip_prefix("refs/")
                        .is_some_and(|rest| rest.contains('/'))
            })
            .partition(|(name, _)| {
                name.len() == source.len()
                    || name.len() == source.len() + "refs/".len()
                    || name.starts_with("refs/heads/")
                    || name.starts_with("refs/tags/")
            });
        if strong.is_empty() { weak } else { strong }
    }

    /// Returns whether a push's source is `HEAD` or one local branch, which a fetch or a push
    /// that only adds and moves refs keeps: a ref it adds can only make the name ambiguous,
    /// where git refuses the push.
    pub(crate) fn names_branch(&self, source: &str) -> bool {
        source == "HEAD"
            || self
                .local_ref(source)
                .is_some_and(|(found, _)| found.starts_with("refs/heads/"))
    }

    /// Returns whether a push's source is an object id, which no local ref goes by.
    pub(crate) fn names_object(&self, source: &str) -> bool {
        is_object_id(source) && self.local_refs(source).is_empty()
    }
}

/// Returns whether two setting names name one setting: `section.subsection.key`, where only the
/// subsection's case counts.
fn same_setting(one: &str, other: &str) -> bool {
    let split = |name: &str| {
        let (section, rest) = name.split_once('.')?;
        let (subsection, key) = rest.rsplit_once('.').unwrap_or(("", rest));
        Some((section.to_owned(), subsection.to_owned(), key.to_owned()))
    };
    match (split(one), split(other)) {
        (Some((section, subsection, key)), Some((section2, subsection2, key2))) => {
            section.eq_ignore_ascii_case(&section2)
                && subsection == subsection2
                && key.eq_ignore_ascii_case(&key2)
        }
        _ => false,
    }
}

/// How many bytes of text one file may hold for a field a call publishes, beyond which the
/// field is unknown.
const TEXT_LIMIT: usize = 64 * 1024;

/// How many bytes of files a decision may read, beyond which a read gives no answer.
const MAX_BYTES_READ: usize = 1024 * 1024;

/// How long all of a decision's lookups may take together, after which each gives no answer.
const BUDGET: Duration = Duration::from_secs(1);

/// A push lookup: where git starts, and the names the push's sources give.
type PushQuery = (Probe, Vec<String>);

/// A lookup of a name: where git starts, and the name a checkout gives or a file has.
type NameQuery = (Probe, String);

/// The repositories and files a decision has looked up, across every shell reading of its
/// command, so that each is asked once and all of them within one budget.
#[derive(Default)]
pub(crate) struct Lookups {
    answers: RefCell<BTreeMap<Probe, Option<Arc<Repo>>>>,
    /// What a push reads, by probe and the names its sources give.
    pushes: RefCell<BTreeMap<PushQuery, Option<Arc<PushState>>>>,
    /// The files git reads settings from, by probe.
    origins: RefCell<BTreeMap<Probe, Option<Arc<Vec<String>>>>>,
    /// What a checkout of a name finds, by probe and name.
    checkouts: RefCell<BTreeMap<NameQuery, Option<Arc<CheckoutState>>>>,
    /// The text both `HEAD` and the index have for a file, by the file's directory and name.
    committed: RefCell<BTreeMap<NameQuery, Option<Rc<str>>>>,
    /// The text of each file read, by its resolved path.
    texts: RefCell<BTreeMap<AbsPath, Option<Rc<str>>>>,
    /// How many bytes the reads of files have taken.
    bytes_spent: Cell<usize>,
    /// What each path names, by the path.
    entries: RefCell<HashMap<AbsPath, Option<Entry>>>,
    /// The names in each directory listed, by its path.
    listings: RefCell<HashMap<AbsPath, Option<Rc<[String]>>>>,
    /// When the lookups give up, set by the first.
    deadline: Cell<Option<Instant>>,
}

impl Lookups {
    /// Returns which repository a git run acts on, asking `fs` the first time.
    pub(crate) fn repository(&self, fs: &dyn Filesystem, probe: &Probe) -> Option<Arc<Repo>> {
        if let Some(answer) = self.answers.borrow().get(probe) {
            return answer.clone();
        }
        let answer = fs.repository(probe, self.deadline());
        self.answers
            .borrow_mut()
            .insert(probe.clone(), answer.clone());
        answer
    }

    /// Returns what a push from a probe's directory reads, with the local refs its sources
    /// `names` may stand for, asking `fs` the first time.
    pub(crate) fn push(
        &self,
        fs: &dyn Filesystem,
        probe: &Probe,
        names: &[String],
    ) -> Option<Arc<PushState>> {
        let key = (probe.clone(), names.to_vec());
        if let Some(answer) = self.pushes.borrow().get(&key) {
            return answer.clone();
        }
        let answer = fs.push(probe, names, self.deadline());
        self.pushes.borrow_mut().insert(key, answer.clone());
        answer
    }

    /// Returns the files git reads settings from in a probe's directory, asking `fs` the first
    /// time.
    pub(crate) fn origins(&self, fs: &dyn Filesystem, probe: &Probe) -> Option<Arc<Vec<String>>> {
        if let Some(answer) = self.origins.borrow().get(probe) {
            return answer.clone();
        }
        let answer = fs.origins(probe, self.deadline());
        self.origins
            .borrow_mut()
            .insert(probe.clone(), answer.clone());
        answer
    }

    /// Returns what `git checkout NAME` from a probe's directory finds, asking `fs` the first
    /// time.
    pub(crate) fn checkout(
        &self,
        fs: &dyn Filesystem,
        probe: &Probe,
        name: &str,
    ) -> Option<Arc<CheckoutState>> {
        let key = (probe.clone(), name.to_owned());
        if let Some(answer) = self.checkouts.borrow().get(&key) {
            return answer.clone();
        }
        let answer = fs.checkout(probe, name, self.deadline());
        self.checkouts.borrow_mut().insert(key, answer.clone());
        answer
    }

    /// Returns the text both `HEAD` and the index have for the file `name` in a probe's directory,
    /// asking `fs` the first time.
    pub(crate) fn committed(
        &self,
        fs: &dyn Filesystem,
        probe: &Probe,
        name: &str,
    ) -> Option<Rc<str>> {
        let key = (probe.clone(), name.to_owned());
        if let Some(answer) = self.committed.borrow().get(&key) {
            return answer.clone();
        }
        let answer = fs.committed(probe, name, self.deadline()).map(Rc::from);
        self.committed.borrow_mut().insert(key, answer.clone());
        answer
    }

    /// Returns the text of the regular file at a resolved path, when it holds at most
    /// [`TEXT_LIMIT`] bytes of UTF-8, asking `fs` the first time, or `None` once the reads would
    /// take more than [`MAX_BYTES_READ`].
    pub(crate) fn text(&self, fs: &dyn Filesystem, path: &AbsPath) -> Option<Rc<str>> {
        if let Some(text) = self.texts.borrow().get(path) {
            return text.clone();
        }
        let spent = self.bytes_spent.get();
        if spent + TEXT_LIMIT >= MAX_BYTES_READ {
            return None;
        }
        let head = fs.head(path, TEXT_LIMIT + 1);
        self.bytes_spent
            .set(spent + head.as_ref().map_or(0, Vec::len));
        let text = head
            .filter(|head| head.len() <= TEXT_LIMIT)
            .and_then(|head| String::from_utf8(head).ok())
            .map(Rc::from);
        self.texts.borrow_mut().insert(path.clone(), text.clone());
        text
    }

    /// Returns what a path names, without following its final component, asking `fs` the first
    /// time.
    pub(crate) fn entry(&self, fs: &dyn Filesystem, path: &AbsPath) -> Option<Entry> {
        if let Some(entry) = self.entries.borrow().get(path) {
            return entry.clone();
        }
        let entry = fs.entry(path);
        self.entries
            .borrow_mut()
            .insert(path.clone(), entry.clone());
        entry
    }

    /// Returns the names in a directory, asking `fs` the first time, or `None` when it cannot
    /// be listed; a directory with more than [`MAX_NAMES_LISTED`] names gives one more.
    pub(crate) fn list(&self, fs: &dyn Filesystem, path: &AbsPath) -> Option<Rc<[String]>> {
        if let Some(names) = self.listings.borrow().get(path) {
            return names.clone();
        }
        let names: Option<Rc<[String]>> = fs.list(path, MAX_NAMES_LISTED).map(Rc::from);
        self.listings
            .borrow_mut()
            .insert(path.clone(), names.clone());
        names
    }

    /// Returns when the decision's lookups give up, which the first sets.
    fn deadline(&self) -> Instant {
        let deadline = self
            .deadline
            .get()
            .unwrap_or_else(|| Instant::now() + BUDGET);
        self.deadline.set(Some(deadline));
        deadline
    }
}

/// Asks git for the text both `HEAD` and the index have for the file `name` in a probe's
/// directory, and gives up at `deadline`. The index counts since `git diff --cached` prints it.
/// git prints the objects as they are, so no filter the repository sets for the file runs.
pub(crate) fn committed(probe: &Probe, name: &str, deadline: Instant) -> Option<String> {
    let blob = |object: String| query(probe, &["cat-file", "blob", &object], deadline);
    let head = blob(format!("HEAD:./{name}"))?;
    if blob(format!(":./{name}"))? != head {
        return None;
    }
    String::from_utf8(head).ok()
}

/// The settings a push reads: its defaults, remotes and groups, branches' upstreams, URL
/// rewrites, and whether it pushes submodules.
const PUSH_SETTINGS: &str = r"^(push|remote|remotes|branch|url)\.|^submodule\.recurse$";

/// Asks git what a push from a probe's directory reads, with the local refs `names` may stand
/// for, and gives up at `deadline`. A name that is no plain ref name gives no answer.
pub(crate) fn push(probe: &Probe, names: &[String], deadline: Instant) -> Option<Arc<PushState>> {
    if !names.iter().all(|name| plain(name)) {
        return None;
    }
    let head = match run(probe, &["symbolic-ref", "-q", "HEAD"], deadline)? {
        (0, output) => Some(line(&output)?),
        (1, _) => None,
        _ => return None,
    };
    let config = match run(
        probe,
        &["config", "-z", "--get-regexp", PUSH_SETTINGS],
        deadline,
    )? {
        (0, output) => settings(&output)?,
        (1, _) => Vec::new(),
        _ => return None,
    };
    // `HEAD`'s own branch too, whose absence shows an unborn `HEAD`, on which a commit makes it.
    let mut args = vec![
        "for-each-ref".to_owned(),
        "--format=%(refname)%00%(symref)".to_owned(),
        "refs/remotes/*/HEAD".to_owned(),
    ];
    args.extend(head.clone());
    for name in names {
        for prefix in ["refs/", "refs/tags/", "refs/heads/", "refs/remotes/"] {
            args.push(format!("{prefix}{name}"));
        }
        args.push(format!("refs/remotes/{name}/HEAD"));
        if name.starts_with("refs/") {
            args.push(name.clone());
        }
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let refs = query(probe, &args, deadline)?
        .split(|&byte| byte == b'\n')
        .filter(|record| !record.is_empty())
        .map(|record| {
            let text = std::str::from_utf8(record).ok()?;
            let (name, target) = text.split_once('\0')?;
            Some((
                name.to_owned(),
                (!target.is_empty()).then(|| target.to_owned()),
            ))
        })
        .collect::<Option<_>>()?;
    let id_length = match line(&query(
        probe,
        &["rev-parse", "--show-object-format"],
        deadline,
    )?)?
    .as_str()
    {
        "sha1" => 40,
        "sha256" => 64,
        _ => return None,
    };
    Some(Arc::new(PushState {
        head,
        config,
        refs,
        id_length,
    }))
}

/// Asks git which files it reads settings from in a probe's directory, includes among them,
/// and the files every include names, whether git found them or not, each once and as git
/// spells it, which may be relative to the top of the worktree, and gives up at `deadline`. The
/// command line holds only the settings the lookup gives git itself; an origin that is no file,
/// such as a blob, gives no answer. Only an include's value is read, so another may be any
/// bytes.
pub(crate) fn origins(probe: &Probe, deadline: Instant) -> Option<Arc<Vec<String>>> {
    let output = query(
        probe,
        &["config", "--list", "--show-origin", "-z"],
        deadline,
    )?;
    let mut files = Vec::new();
    let mut records = output.split(|&byte| byte == 0);
    while let Some(origin) = records.next() {
        if origin.is_empty() {
            continue;
        }
        let setting = records.next()?;
        if origin == b"command line:" {
            continue;
        }
        let file = std::str::from_utf8(origin).ok()?.strip_prefix("file:")?;
        let mut parts = setting.splitn(2, |&byte| byte == b'\n');
        let (key, value) = (
            parts.next().unwrap_or_default(),
            parts.next().unwrap_or_default(),
        );
        let mut add = |file: String| {
            if !files.contains(&file) {
                files.push(file);
            }
        };
        add(file.to_owned());
        if includes(key) {
            let value = std::str::from_utf8(value).ok()?;
            add(included(value, file, probe.home.as_deref())?);
        }
    }
    Some(Arc::new(files))
}

/// Returns whether a setting, by its key as git lists it, includes a file: `include.path`, or
/// `includeIf.<condition>.path` whatever the condition, which may hold any bytes.
pub(crate) fn includes(key: &[u8]) -> bool {
    key == b"include.path"
        || (key.starts_with(b"includeif.")
            && key.rsplit(|&byte| byte == b'.').next() == Some(b"path"))
}

/// Returns the file an include setting in the file `origin` names, as git spells it, or `None`
/// where hellnah cannot place it, as for `~user/` or `%(prefix)/`.
///
/// A relative path is relative to the directory of `origin`.
pub(crate) fn included(value: &str, origin: &str, home: Option<&str>) -> Option<String> {
    if let Some(rest) = value.strip_prefix("~/") {
        home.map(|home| format!("{home}/{rest}"))
    } else if value.starts_with('~') || value.starts_with("%(") || value.is_empty() {
        None
    } else if value.starts_with('/') {
        Some(value.to_owned())
    } else {
        Some(match origin.rsplit_once('/') {
            Some((directory, _)) => format!("{directory}/{value}"),
            None => value.to_owned(),
        })
    }
}

/// Returns the one line of git's output, without its newline.
fn line(output: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(output.strip_suffix(b"\n")?).ok()?;
    (!text.contains('\n')).then(|| text.to_owned())
}

/// Reads `git config -z` output: each setting is its key, a newline, its value and a NUL.
fn settings(output: &[u8]) -> Option<Vec<(String, String)>> {
    output
        .strip_suffix(b"\0")?
        .split(|&byte| byte == 0)
        .map(|record| {
            let text = std::str::from_utf8(record).ok()?;
            let (key, value) = text.split_once('\n').unwrap_or((text, ""));
            Some((key.to_owned(), value.to_owned()))
        })
        .collect()
}

/// Asks git which repository a directory is in, and gives up at `deadline`.
pub(crate) fn probe(probe: &Probe, deadline: Instant) -> Option<Arc<Repo>> {
    let [worktree, git_dir, common_dir] = locate(probe, deadline)?;
    // A linked worktree's main checkout is the worktree whose own git directory is the shared
    // one, which git confirms for the directory that holds it; a bare repository has none.
    let checkout = if git_dir == common_dir {
        Some(worktree.clone())
    } else {
        let holder = Probe {
            dir: common_dir.parent(),
            ..probe.clone()
        };
        locate(&holder, deadline).and_then(|[main, main_git_dir, main_common_dir]| {
            (main_git_dir == common_dir && main_common_dir == common_dir).then_some(main)
        })
    };
    Some(Arc::new(Repo {
        worktree,
        git_dir,
        common_dir,
        checkout,
    }))
}

/// Returns the worktree a probe's directory is in, its git directory and the one its
/// repository's worktrees share.
fn locate(probe: &Probe, deadline: Instant) -> Option<[AbsPath; 3]> {
    let output = query(
        probe,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--absolute-git-dir",
            "--git-common-dir",
        ],
        deadline,
    )?;
    paths(&output).try_into().ok()
}

/// The most output a query may give, past which it gives no answer.
const OUTPUT_CAP: u64 = 1 << 20;

/// Runs read-only git in the probe's directory and returns its exit code and output, or `None`
/// when it cannot start, gives more than [`OUTPUT_CAP`], or is still running at `deadline`.
///
/// git sees only `HOME` and a fixed `PATH` from the environment, and writes no trace or lock.
/// A thread reads the output while git runs, so a full pipe cannot stall it.
fn run(probe: &Probe, args: &[&str], deadline: Instant) -> Option<(i32, Vec<u8>)> {
    if Instant::now() >= deadline {
        return None;
    }
    let mut command = Command::new(probe.git.as_str());
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_TRACE2", "0")
        .env("GIT_TRACE2_EVENT", "0")
        .env("GIT_TRACE2_PERF", "0")
        // A partial clone may fetch an object a lookup touches, as listing refs checks them.
        .env("GIT_NO_LAZY_FETCH", "1")
        .args([
            "--no-pager",
            "--no-optional-locks",
            "-c",
            "core.fsmonitor=false",
            "-C",
        ])
        .arg(probe.dir.as_str())
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(home) = &probe.home {
        command.env("HOME", home);
    }
    if let Some(config_home) = &probe.config_home {
        command.env("XDG_CONFIG_HOME", config_home);
    }
    let mut child = command.spawn().ok()?;
    let stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut output = Vec::new();
        std::io::Read::read_to_end(
            &mut std::io::Read::take(stdout, OUTPUT_CAP + 1),
            &mut output,
        )
        .ok()
        .map(|_| output)
    });
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(2)),
            // Waiting on a child stuck in the kernel could outlast the hook's own deadline, so
            // another thread reaps it.
            Ok(None) => {
                child.kill().ok();
                std::thread::spawn(move || child.wait());
                return None;
            }
            Err(_) => return None,
        }
    };
    let output = reader.join().ok()??;
    let within = u64::try_from(output.len()).is_ok_and(|length| length <= OUTPUT_CAP);
    let code = status.code()?;
    within.then_some((code, output))
}

/// Runs a query that must succeed, and returns its output.
fn query(probe: &Probe, args: &[&str], deadline: Instant) -> Option<Vec<u8>> {
    run(probe, args, deadline).and_then(|(code, output)| (code == 0).then_some(output))
}

/// Splits git's output into the absolute paths it holds, one per line, or none unless every
/// one is valid UTF-8 and absolute.
fn paths(output: &[u8]) -> Vec<AbsPath> {
    let Some(body) = output.strip_suffix(b"\n") else {
        return Vec::new();
    };
    body.split(|&byte| byte == b'\n')
        .map(|field| AbsPath::parse(std::str::from_utf8(field).ok()?))
        .collect::<Option<_>>()
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{PushState, included, includes, paths, probe};
    use crate::execution::Probe;
    use crate::path::AbsPath;

    fn path(text: &str) -> AbsPath {
        AbsPath::parse(text).unwrap()
    }

    /// Only `HEAD`, a name that is one local branch and an object id are sources a fetch or a push
    /// leaves alone: a tag may move, a missing name may become a ref, and one that is two may become
    /// one.
    #[test]
    fn a_source_is_a_branch_or_an_object() {
        let state = PushState {
            head: Some("refs/heads/feat".to_owned()),
            config: Vec::new(),
            refs: [
                "refs/heads/feat",
                "refs/heads/v2",
                "refs/tags/v2",
                "refs/tags/v1",
                "refs/heads/cafe",
                "refs/heads/beef",
                "refs/tags/beef",
            ]
            .map(|name| (name.to_owned(), None))
            .to_vec(),
            id_length: 40,
        };
        for (source, branch, object) in [
            ("HEAD", true, false),
            ("feat", true, false),
            ("refs/heads/feat", true, false),
            ("v2", false, false),
            ("v1", false, false),
            ("absent", false, false),
            ("0123abcd", false, true),
            ("0123ABCD", false, true),
            // git reads no fewer than four digits as an id.
            ("abc", false, false),
            ("0000000", false, false),
            // A ref of that name comes first.
            ("cafe", true, false),
            ("beef", false, false),
        ] {
            let named = (state.names_branch(source), state.names_object(source));
            assert_eq!(named, (branch, object), "{source}");
        }
    }

    /// An include names its file as git reads it, relative to the file that holds it, and one
    /// hellnah cannot place gives up; any other setting includes nothing.
    #[test]
    fn includes_name_their_files() {
        for (key, include) in [
            ("include.path", true),
            ("includeif.gitdir:~/work/.path", true),
            ("includeif.onbranch:a.b.path", true),
            ("remote.origin.url", false),
            ("includeif.gitdir:x.url", false),
            ("include.paths", false),
        ] {
            assert_eq!(includes(key.as_bytes()), include, "{key}");
        }
        assert!(includes(b"includeif.onbranch:r\xe9sum\xe9.path"));
        let home = Some("/h");
        for (value, origin, file) in [
            ("../shared.inc", ".git/config", Some(".git/../shared.inc")),
            ("x.inc", "/h/.gitconfig", Some("/h/x.inc")),
            ("/etc/x.inc", ".git/config", Some("/etc/x.inc")),
            ("~/x.inc", ".git/config", Some("/h/x.inc")),
            ("~other/x.inc", ".git/config", None),
            ("%(prefix)/x.inc", ".git/config", None),
        ] {
            assert_eq!(
                included(value, origin, home),
                file.map(str::to_owned),
                "{value} in {origin}"
            );
        }
        assert_eq!(included("~/x.inc", ".git/config", None), None);
    }

    /// Output that holds anything but whole absolute UTF-8 paths is no answer.
    #[test]
    fn reads_paths_exactly() {
        assert_eq!(paths(b"/w\n/w/.git\n"), vec![path("/w"), path("/w/.git")]);
        assert_ne!(paths(b"/w/project\r\n"), vec![path("/w/project")]);
        assert_eq!(paths(b"/w/\xff\n"), Vec::new());
        assert_eq!(paths(b"/w"), Vec::new());
        assert_eq!(paths(b"w\n"), Vec::new());
    }

    /// Returns the git on `PATH`, if there is one.
    fn installed_git() -> Option<AbsPath> {
        std::env::var("PATH")
            .unwrap_or_default()
            .split(':')
            .map(|directory| format!("{directory}/git"))
            .find(|candidate| std::path::Path::new(candidate).is_file())
            .and_then(|candidate| AbsPath::parse(&candidate))
    }

    /// A push reads the current branch, its settings and the refs its sources may name, and
    /// gives no answer for a name that is no plain ref name.
    #[test]
    fn reads_what_a_push_needs() {
        let Some(git) = installed_git() else {
            return;
        };
        let root = std::env::temp_dir().join(format!("hellnah-push-{}", std::process::id()));
        let git_in = |args: &[&str]| {
            std::process::Command::new(git.as_str())
                .args(args)
                .status()
                .is_ok_and(|status| status.success())
        };
        let text = root.to_string_lossy().into_owned();
        assert!(git_in(&["init", "-q", &text]));
        assert!(git_in(&["-C", &text, "config", "remote.origin.url", "o"]));
        // An include whose file is not there, and a value that is no UTF-8.
        assert!(git_in(&[
            "-C",
            &text,
            "config",
            "include.path",
            "../absent.inc"
        ]));
        #[cfg(unix)]
        assert!(
            std::process::Command::new(git.as_str())
                .args(["-C", &text, "config", "x.y"])
                .arg(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"\xff"))
                .status()
                .is_ok_and(|status| status.success())
        );
        let at = Probe {
            dir: AbsPath::parse(&root.canonicalize().unwrap().to_string_lossy()).unwrap(),
            git: git.clone(),
            home: None,
            config_home: None,
        };
        // A tag on a blob is a ref that needs no commit.
        let blob = std::process::Command::new(git.as_str())
            .args(["-C", &text, "hash-object", "-w", "--stdin"])
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let blob = String::from_utf8(blob.stdout).unwrap();
        assert!(git_in(&[
            "-C",
            &text,
            "update-ref",
            "refs/tags/t",
            blob.trim()
        ]));
        let later = Instant::now() + Duration::from_secs(10);
        let full = super::push(&at, &["refs/tags/t".to_owned()], later);
        let short = super::push(&at, &["t".to_owned()], later);
        let unplain = super::push(&at, &["-x".to_owned()], later);
        let origins = super::origins(&at, later).expect("origins");
        std::fs::remove_dir_all(&root).ok();
        let tag = vec![("refs/tags/t".to_owned(), None)];
        let full = full.expect("push state");
        assert!(
            full.head
                .as_deref()
                .is_some_and(|head| head.starts_with("refs/heads/"))
        );
        assert_eq!(full.value("remote.origin.url"), Some("o"));
        assert!(origins.iter().any(|origin| origin.ends_with(".git/config")));
        assert!(
            origins
                .iter()
                .any(|origin| origin.ends_with(".git/../absent.inc"))
        );
        assert_eq!(full.id_length, 40);
        assert_eq!(full.refs, tag);
        assert_eq!(short.expect("push state").refs, tag);
        assert_eq!(unplain, None);
    }

    /// git takes the first fetch mapping of each remote that matches a branch.
    #[test]
    fn takes_each_remotes_first_mapping() {
        let config = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
            pairs
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect()
        };
        let two = config(&[
            (
                "remote.origin.fetch",
                "+refs/heads/topic:refs/remotes/origin/review/topic",
            ),
            ("remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"),
            ("remote.up.fetch", "+refs/heads/main:refs/remotes/up/main"),
        ]);
        assert_eq!(
            super::tracking_refs("topic", &two),
            Some(vec!["refs/remotes/origin/review/topic".to_owned()])
        );
        let odd = config(&[("remote.origin.fetch", "refs/tags/*:refs/tags/*")]);
        assert_eq!(super::tracking_refs("topic", &odd), None);
    }

    /// A checkout of a name finds whether a ref git tries for it is there, and the one
    /// remote-tracking branch a fetch mapping gives it, from which git guesses a new branch.
    #[test]
    fn reads_what_a_checkout_finds() {
        let Some(git) = installed_git() else {
            return;
        };
        let root = std::env::temp_dir().join(format!("hellnah-checkout-{}", std::process::id()));
        let text = root.to_string_lossy().into_owned();
        let git_in = |args: &[&str]| {
            std::process::Command::new(git.as_str())
                .args(["-C", &text])
                .args(args)
                .stdout(std::process::Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
        };
        std::fs::create_dir_all(&root).unwrap();
        assert!(git_in(&["init", "-q", "-b", "main"]));
        assert!(git_in(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "base"
        ]));
        assert!(git_in(&["tag", "v1"]));
        assert!(git_in(&["branch", "2026"]));
        assert!(git_in(&["remote", "add", "origin", "o"]));
        assert!(git_in(&["update-ref", "refs/remotes/origin/topic", "HEAD"]));
        let at = Probe {
            dir: AbsPath::parse(&root.canonicalize().unwrap().to_string_lossy()).unwrap(),
            git: git.clone(),
            home: None,
            config_home: None,
        };
        let later = Instant::now() + Duration::from_secs(10);
        let found = |name: &str| super::checkout(&at, name, later).map(|state| (*state).clone());
        let (branch, tag, number, guessed, absent) = (
            found("main"),
            found("v1"),
            found("2026"),
            found("topic"),
            found("nope"),
        );
        let (head, caret) = (found("HEAD"), found("^main"));
        let short = |revision: &str| {
            let id = std::process::Command::new(git.as_str())
                .args(["-C", &text, "rev-parse", "--short", revision])
                .output()
                .unwrap();
            String::from_utf8(id.stdout).unwrap().trim().to_owned()
        };
        let (commit, tree) = (found(&short("HEAD")), found(&short("HEAD^{tree}")));
        assert!(git_in(&["config", "checkout.guess", "off"]));
        let unguessed = found("topic");
        std::fs::remove_dir_all(&root).ok();
        let state = |revision, guess, tracked| {
            Some(super::CheckoutState {
                revision,
                guess,
                tracked,
            })
        };
        assert_eq!(branch, state(true, None, false));
        assert_eq!(tag, state(true, None, false));
        assert_eq!(number, state(true, None, false));
        assert_eq!(guessed, state(false, None, true));
        assert_eq!(absent, state(false, None, false));
        assert_eq!(commit, state(true, None, false));
        assert_eq!(tree, state(false, None, false));
        assert_eq!(unguessed, state(false, Some(false), true));
        // A root ref, which another git call may change, and revision syntax are not read.
        assert_eq!(head, state(false, None, false));
        assert_eq!(caret, state(false, None, false));
    }

    /// `HEAD` and the index have a committed file's text whatever the working tree holds, from the
    /// file's own directory, and git runs no filter to tell it. A change that is only staged gives
    /// no answer.
    #[test]
    fn reads_what_head_has_for_a_file() {
        let Some(git) = installed_git() else {
            return;
        };
        let root = std::env::temp_dir().join(format!("hellnah-committed-{}", std::process::id()));
        let text = root.to_string_lossy().into_owned();
        let git_in = |args: &[&str]| {
            std::process::Command::new(git.as_str())
                .args(["-C", &text, "-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .status()
                .is_ok_and(|status| status.success())
        };
        let write = |name: &str, content: &str| std::fs::write(root.join(name), content).unwrap();
        std::fs::create_dir_all(root.join("sub")).unwrap();
        assert!(git_in(&["init", "-q", "-b", "main"]));
        let at = |dir: &std::path::Path| Probe {
            dir: AbsPath::parse(&dir.canonicalize().unwrap().to_string_lossy()).unwrap(),
            git: git.clone(),
            home: None,
            config_home: None,
        };
        let later = Instant::now() + Duration::from_secs(10);
        let head = |dir: &str, name: &str| super::committed(&at(&root.join(dir)), name, later);
        write(".env", "A=1\n");
        let unborn = head("", ".env");
        write("sub/- .env", "B=1\n");
        assert!(git_in(&["add", "."]));
        assert!(git_in(&["commit", "-q", "-m", "base"]));
        // A filter that ran would leave a file behind.
        write(".gitattributes", ".env filter=mark\n");
        let mark = format!("touch '{text}/ran'; cat");
        assert!(git_in(&["config", "filter.mark.clean", &mark]));
        assert!(git_in(&["config", "filter.mark.smudge", &mark]));
        write(".env", "A=2\n");
        write(".env.local", "KEY=s\n");
        let answers = [
            head("", ".env"),
            head("sub", "- .env"),
            head("", ".env.local"),
            head("", "sub"),
            head(".git", "config"),
            super::committed(&at(&root), ".env", Instant::now()),
        ];
        let ran = root.join("ran").exists();
        assert!(git_in(&["add", ".env"]));
        let staged = head("", ".env");
        std::fs::remove_dir_all(&root).ok();
        assert_eq!((unborn, staged), (None, None));
        let some = |text: &str| Some(text.to_owned());
        assert_eq!(
            answers,
            [some("A=1\n"), some("B=1\n"), None, None, None, None]
        );
        assert!(!ran, "a filter ran");
    }

    /// git itself says which repository a directory is in, and a directory outside any, or a
    /// lookup past its deadline, gives no answer.
    #[test]
    fn asks_git() {
        let Some(git) = installed_git() else {
            return;
        };
        let root = std::env::temp_dir().join(format!("hellnah-repo-{}", std::process::id()));
        let checkout = root.join("main");
        std::fs::create_dir_all(&checkout).unwrap();
        let initialized = std::process::Command::new(git.as_str())
            .args(["init", "-q"])
            .arg(&checkout)
            .status()
            .unwrap();
        assert!(initialized.success());
        let absolute = |path: &std::path::Path| {
            AbsPath::parse(&path.canonicalize().unwrap().to_string_lossy()).unwrap()
        };
        let checkout = absolute(&checkout);
        let at = |dir: &AbsPath| Probe {
            dir: dir.clone(),
            git: git.clone(),
            home: None,
            config_home: None,
        };
        let later = Instant::now() + Duration::from_secs(10);
        let repository = probe(&at(&checkout), later).expect("a repository");
        assert_eq!(repository.worktree, checkout);
        assert_eq!(repository.git_dir, checkout.child(".git"));
        assert_eq!(repository.checkout, Some(checkout.clone()));
        assert_eq!(probe(&at(&checkout), Instant::now()), None);
        assert_eq!(probe(&at(&absolute(&root)), later), None);
        // A linked worktree's main checkout is the worktree of the git directory it shares, even
        // when that directory is kept apart; git older than 2.42 cannot add one without a
        // commit.
        let git_in = |args: &[&str]| {
            std::process::Command::new(git.as_str())
                .args(args)
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
        };
        let text = |path: &std::path::Path| path.to_string_lossy().into_owned();
        let separate = root.join("separate");
        let store = root.join("store");
        let linked = root.join("linked");
        let separate_linked = root.join("separate-linked");
        std::fs::create_dir_all(&store).unwrap();
        let steps: [&[&str]; 4] = [
            &[
                "-C",
                &text(&root.join("main")),
                "worktree",
                "add",
                "-q",
                "--orphan",
                "-b",
                "a",
                &text(&linked),
            ],
            &[
                "init",
                "-q",
                "--separate-git-dir",
                &text(&store.join(".git")),
                &text(&separate),
            ],
            &[
                "--git-dir",
                &text(&store.join(".git")),
                "config",
                "core.worktree",
                &text(&separate),
            ],
            &[
                "-C",
                &text(&separate),
                "worktree",
                "add",
                "-q",
                "--orphan",
                "-b",
                "b",
                &text(&separate_linked),
            ],
        ];
        if steps.iter().all(|args| git_in(args)) {
            let main_of = |dir: &std::path::Path| {
                probe(&at(&absolute(dir)), later).and_then(|repository| repository.checkout.clone())
            };
            assert_eq!(main_of(&linked), Some(checkout.clone()));
            assert_eq!(main_of(&separate_linked), Some(absolute(&separate)));
        }
        std::fs::remove_dir_all(&root).ok();
    }
}
