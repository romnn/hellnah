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
        checkout,
    }))
}

/// Returns the worktree a probe's directory is in, its git directory and the one its
/// repository's worktrees share.
fn locate(probe: &Probe, deadline: Instant) -> Option<[AbsPath; 3]> {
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
    paths(&output).try_into().ok()
}

/// Runs read-only git in the probe's directory and returns its output, which a few paths keep
/// well within a pipe's capacity, or `None` when it fails or is still running at `deadline`.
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
            // Waiting on a child stuck in the kernel could outlast the hook's own deadline, so
            // another thread reaps it.
            Ok(None) => {
                child.kill().ok();
                std::thread::spawn(move || child.wait());
                return None;
            }
            Ok(Some(_)) | Err(_) => return None,
        }
    }
    child.wait_with_output().ok().map(|output| output.stdout)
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

    use super::{paths, probe};
    use crate::execution::Probe;
    use crate::path::AbsPath;

    fn path(text: &str) -> AbsPath {
        AbsPath::parse(text).unwrap()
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
