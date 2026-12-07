//! The git repository a command acts on, as read-only git plumbing reports it.
//!
//! The answer is a snapshot taken when the call is decided, so another process can change it
//! before the call runs, as it can any file. Any doubt gives no answer, never a guess.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::execution::Probe;
use crate::fs::Filesystem;
use crate::path::AbsPath;

/// A repository, with where git keeps the state of the worktree a directory is in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
    /// The working tree the directory is in: a linked worktree's own, if it is one.
    pub(crate) worktree: AbsPath,
    /// The worktree's own git directory, which holds its `HEAD` and rebase state.
    pub(crate) git_dir: AbsPath,
    /// The repository's main checkout, which a linked worktree shares; `None` when git names
    /// none, as for a bare repository.
    pub(crate) checkout: Option<AbsPath>,
}

/// How long all of a decision's lookups may take together, after which each gives no answer.
const BUDGET: Duration = Duration::from_secs(1);

/// The repositories a decision has looked up, across every shell reading of its command, so
/// that each is asked once and all of them within one budget.
#[derive(Default)]
pub(crate) struct Lookups {
    answers: RefCell<BTreeMap<Probe, Option<Arc<Repo>>>>,
    /// When the lookups give up, set by the first.
    deadline: Cell<Option<Instant>>,
}

impl Lookups {
    /// Returns which repository a git run acts on, asking `fs` the first time.
    pub(crate) fn repository(&self, fs: &dyn Filesystem, probe: &Probe) -> Option<Arc<Repo>> {
        if let Some(answer) = self.answers.borrow().get(probe) {
            return answer.clone();
        }
        let deadline = self
            .deadline
            .get()
            .unwrap_or_else(|| Instant::now() + BUDGET);
        self.deadline.set(Some(deadline));
        let answer = fs.repository(probe, deadline);
        self.answers
            .borrow_mut()
            .insert(probe.clone(), answer.clone());
        answer
    }
}

/// Asks git which repository a directory is in, and gives up at `deadline`.
pub(crate) fn probe(probe: &Probe, deadline: Instant) -> Option<Arc<Repo>> {
    let output = run(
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
    let [worktree, git_dir, common_dir] = paths(&output, b'\n')?.try_into().ok()?;
    let checkout = if git_dir == common_dir {
        Some(worktree.clone())
    } else {
        run(probe, &["worktree", "list", "--porcelain", "-z"], deadline)
            .and_then(|output| main_worktree(&output))
    };
    Some(Arc::new(Repo {
        worktree,
        git_dir,
        checkout,
    }))
}

/// Runs read-only git in the probe's directory and returns its output, or `None` when it fails
/// or is still running at `deadline`, when it is left to end on its own.
///
/// git sees only `HOME` and a fixed `PATH` from the environment, and writes no trace or lock.
fn run(probe: &Probe, args: &[&str], deadline: Instant) -> Option<Vec<u8>> {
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
    let mut child = command.spawn().ok()?;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(2)),
            // Waiting on a child stuck in the kernel could outlast the hook's own deadline.
            Ok(None) => {
                child.kill().ok();
                return None;
            }
            Ok(Some(_)) | Err(_) => return None,
        }
    }
    child.wait_with_output().ok().map(|output| output.stdout)
}

/// Splits git's output into the absolute paths it holds, each ended by `end`, or `None` unless
/// every one is valid UTF-8 and absolute.
fn paths(output: &[u8], end: u8) -> Option<Vec<AbsPath>> {
    let body = output.strip_suffix(&[end])?;
    body.split(|&byte| byte == end)
        .map(|field| AbsPath::parse(std::str::from_utf8(field).ok()?))
        .collect()
}

/// Returns the main worktree from `git worktree list --porcelain -z`, the first record, unless
/// the repository is bare.
fn main_worktree(output: &[u8]) -> Option<AbsPath> {
    let mut fields = output.split(|&byte| byte == 0);
    let path = fields.next()?.strip_prefix(b"worktree ")?;
    let path = AbsPath::parse(std::str::from_utf8(path).ok()?)?;
    let bare = fields
        .take_while(|field| !field.is_empty())
        .any(|field| field == b"bare");
    (!bare).then_some(path)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{main_worktree, paths, probe};
    use crate::execution::Probe;
    use crate::path::AbsPath;

    fn path(text: &str) -> AbsPath {
        AbsPath::parse(text).unwrap()
    }

    /// Output that holds anything but whole absolute UTF-8 paths is no answer.
    #[test]
    fn reads_paths_exactly() {
        assert_eq!(
            paths(b"/w\n/w/.git\n", b'\n'),
            Some(vec![path("/w"), path("/w/.git")])
        );
        assert_ne!(
            paths(b"/w/project\r\n", b'\n'),
            Some(vec![path("/w/project")])
        );
        assert_eq!(paths(b"/w/\xff\n", b'\n'), None);
        assert_eq!(paths(b"/w", b'\n'), None);
        assert_eq!(paths(b"w\n", b'\n'), None);
    }

    /// The first worktree git lists is the main one, unless it is bare.
    #[test]
    fn finds_the_main_worktree() {
        let listed = b"worktree /w\0HEAD 0123\0branch refs/heads/main\0\0worktree /wt/x\0HEAD 0123\0detached\0\0";
        assert_eq!(main_worktree(listed), Some(path("/w")));
        assert_eq!(main_worktree(b"worktree /g\0bare\0\0worktree /wt/x\0\0"), None);
        assert_eq!(main_worktree(b""), None);
    }

    /// git itself says which repository a directory is in, and a directory outside any, or a
    /// lookup past its deadline, gives no answer.
    #[test]
    fn asks_git() {
        let Some(git) = std::env::var("PATH")
            .unwrap_or_default()
            .split(':')
            .map(|directory| format!("{directory}/git"))
            .find(|candidate| std::path::Path::new(candidate).is_file())
            .and_then(|candidate| AbsPath::parse(&candidate))
        else {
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
        };
        let later = Instant::now() + Duration::from_secs(10);
        let repository = probe(&at(&checkout), later).expect("a repository");
        assert_eq!(repository.worktree, checkout);
        assert_eq!(repository.git_dir, checkout.child(".git"));
        assert_eq!(repository.checkout, Some(checkout.clone()));
        assert_eq!(probe(&at(&checkout), Instant::now()), None);
        let outside = probe(&at(&absolute(&root)), later);
        std::fs::remove_dir_all(&root).ok();
        assert_eq!(outside, None);
    }
}
