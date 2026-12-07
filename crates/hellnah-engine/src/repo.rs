//! The git repository a command acts on, as read-only git plumbing reports it.
//!
//! The answer is a snapshot taken when the call is decided, so another process can change it
//! before the call runs, as it can any file. Any doubt gives [`Found::Unknown`], never a guess.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::path::AbsPath;

/// Whether a directory is in a repository, and which one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    /// The lookup failed, timed out, or the command may have changed what it reads.
    Unknown,
    /// The directory is in no repository.
    Outside,
    Inside(Arc<Repo>),
}

/// A repository, with where git keeps its state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
    /// The working tree the directory is in: a linked worktree's own, if it is one.
    pub(crate) worktree: AbsPath,
    /// The worktree's own git directory, which holds its `HEAD` and rebase state.
    pub(crate) git_dir: AbsPath,
    /// The git directory every worktree of the repository shares, which holds its config and
    /// refs.
    pub(crate) common_dir: AbsPath,
}

impl Repo {
    /// Returns the main checkout: the worktree itself, or for a linked worktree the directory
    /// that holds the shared `.git`, and `None` when the layout does not establish one.
    pub(crate) fn checkout(&self) -> Option<AbsPath> {
        if self.git_dir == self.common_dir {
            return Some(self.worktree.clone());
        }
        (self.common_dir.file_name() == Some(".git")).then(|| self.common_dir.parent())
    }

    /// Returns whether a change to `path` may change what git reports of the repository:
    /// anything outside the worktree, such as a config file in the home directory, and inside it
    /// the git directories and any `.git` entry.
    pub(crate) fn reaches(&self, path: &AbsPath) -> bool {
        let related = |dir: &AbsPath| path.is_at_or_below(dir) || dir.is_at_or_below(path);
        !path.is_at_or_below(&self.worktree)
            || related(&self.git_dir)
            || related(&self.common_dir)
            || path.components().any(|component| component == ".git")
    }
}

/// How long all of a decision's lookups may take together, after which each gives unknown.
pub(crate) const BUDGET: Duration = Duration::from_secs(1);

/// Asks git which repository `dir` is in, with only `home` from the environment, and gives up
/// at `deadline`.
pub(crate) fn probe(git: &AbsPath, dir: &AbsPath, home: Option<&str>, deadline: Instant) -> Found {
    if Instant::now() >= deadline {
        return Found::Unknown;
    }
    let mut command = std::process::Command::new(git.as_str());
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .args([
            "--no-pager",
            "--no-optional-locks",
            "-c",
            "core.fsmonitor=false",
            "-C",
        ])
        .arg(dir.as_str())
        .args([
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--absolute-git-dir",
            "--git-common-dir",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    if let Some(home) = home {
        command.env("HOME", home);
    }
    let Ok(mut child) = command.spawn() else {
        return Found::Unknown;
    };
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(2));
            }
            Ok(None) | Err(_) => {
                child.kill().ok();
                child.wait().ok();
                return Found::Unknown;
            }
        }
    };
    let Ok(output) = child.wait_with_output() else {
        return Found::Unknown;
    };
    if !status.success() {
        let outside = status.code() == Some(128)
            && String::from_utf8_lossy(&output.stderr).contains("not a git repository");
        return if outside {
            Found::Outside
        } else {
            Found::Unknown
        };
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let paths: Vec<Option<AbsPath>> = text.lines().map(AbsPath::parse).collect();
    match paths.as_slice() {
        [Some(worktree), Some(git_dir), Some(common_dir)] => Found::Inside(Arc::new(Repo {
            worktree: worktree.clone(),
            git_dir: git_dir.clone(),
            common_dir: common_dir.clone(),
        })),
        _ => Found::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{Found, Repo, probe};
    use crate::path::AbsPath;

    fn path(text: &str) -> AbsPath {
        AbsPath::parse(text).unwrap()
    }

    fn repo(worktree: &str, git_dir: &str, common_dir: &str) -> Repo {
        Repo {
            worktree: path(worktree),
            git_dir: path(git_dir),
            common_dir: path(common_dir),
        }
    }

    /// A main checkout is its own; a linked worktree's is the one holding the shared `.git`.
    #[test]
    fn finds_the_main_checkout() {
        let main = repo("/w", "/w/.git", "/w/.git");
        assert_eq!(main.checkout(), Some(path("/w")));
        let linked = repo("/wt/x", "/w/.git/worktrees/x", "/w/.git");
        assert_eq!(linked.checkout(), Some(path("/w")));
        let separate = repo("/wt/x", "/g/worktrees/x", "/g");
        assert_eq!(separate.checkout(), None);
    }

    /// Only work-tree files below the worktree leave what git reports alone.
    #[test]
    fn knows_what_reaches_the_repository() {
        let linked = repo("/wt/x", "/w/.git/worktrees/x", "/w/.git");
        assert!(!linked.reaches(&path("/wt/x/src/main.rs")));
        assert!(linked.reaches(&path("/wt/x/.git")));
        assert!(linked.reaches(&path("/w/.git/config")));
        assert!(linked.reaches(&path("/h/.gitconfig")));
        assert!(linked.reaches(&path("/wt/x/sub/.git/HEAD")));
        assert!(linked.reaches(&path("/")));
    }

    /// git itself says which repository a directory is in, that one outside any is in none, and
    /// that a lookup past its deadline knows nothing.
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
        let checkout = AbsPath::parse(&checkout.canonicalize().unwrap().to_string_lossy()).unwrap();
        let later = Instant::now() + Duration::from_secs(10);
        let Found::Inside(repository) = probe(&git, &checkout, None, later) else {
            panic!("{checkout:?} is a repository");
        };
        assert_eq!(repository.worktree, checkout);
        assert_eq!(repository.git_dir, checkout.child(".git"));
        assert_eq!(repository.checkout(), Some(checkout.clone()));
        assert_eq!(probe(&git, &checkout, None, Instant::now()), Found::Unknown);
        let outside = AbsPath::parse(&root.canonicalize().unwrap().to_string_lossy()).unwrap();
        let found = probe(&git, &outside, None, later);
        std::fs::remove_dir_all(&root).ok();
        assert_eq!(found, Found::Outside);
    }
}
