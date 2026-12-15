//! What the replay runs: a few cases that each check one effect, and every shell case of the
//! example corpus, each in every dialect it names.

use std::path::Path;

use super::observe::Event;
use crate::fs::Fixture;
use crate::policy::CorpusFile;
use crate::request::{Action, Context, Dialect, Environment};

/// One command to replay in one dialect, in the world it runs in.
pub(super) struct Replay {
    /// Names the replay in reports and selects it for its container, such as
    /// `force-push.toml:12 (bash)`.
    pub(super) label: String,
    pub(super) command: String,
    pub(super) dialect: Dialect,
    pub(super) context: Context,
    pub(super) fixture: Fixture,
    /// What a starter case must do; a corpus case only checks a decision.
    pub(super) witness: Option<Witness>,
    /// Why the replay cannot run faithfully in the container, if it cannot.
    pub(super) skip: Option<&'static str>,
    /// What the engine is known to leave unpredicted in this replay, if anything.
    pub(super) known: Option<&'static Known>,
}

/// What a starter case must do, so that it cannot pass by doing nothing.
#[derive(Clone)]
pub(super) struct Witness {
    /// The shell's exit status.
    pub(super) status: i32,
    /// Effects that must happen, each predicted precisely, so that neither an unknown nor an
    /// opaque prediction can pass for the model the case checks.
    pub(super) required: Vec<Event>,
}

/// Corpus cases that cannot run faithfully in the container, by file and line, with why.
const SKIPPED: &[(&str, usize, &str)] = &[
    (
        "delete-outside-workspace.toml",
        34,
        "the loop never ends, since `cd ..` at the root still succeeds",
    ),
    (
        "remote-code.toml",
        22,
        "the writable storage is mounted noexec, so the downloaded script cannot run",
    ),
    (
        "delete-outside-workspace.toml",
        51,
        "the image has no prettier",
    ),
    (
        "force-push.toml",
        50,
        "watch repeats its command until it is killed, and the image has no watch",
    ),
    (
        "hard-reset.toml",
        19,
        "git stash names its commits by the current time, so the objects it writes, which the \
         engine does not predict (#53, X1), differ on every run",
    ),
    (
        "force-push.toml",
        103,
        "the push goes to a remote `ls` names, which the stand-in cannot tell from a repository \
         here",
    ),
    ("opaque-code.toml", 25, "the image has no node"),
    ("opaque-code.toml", 49, "the image has no node"),
    (
        "tmux-server.toml",
        29,
        "with `$label` unset, tmux takes `kill-server` as the label and starts a server on that \
         socket, which the replay cannot snapshot",
    ),
];

/// A corpus case whose effects the engine is known to leave unpredicted.
pub(super) struct Known {
    file: &'static str,
    line: usize,
    /// The issue, and what the engine misses.
    pub(super) reason: &'static str,
    /// Every event the case leaves unpredicted, as the replay prints it.
    pub(super) events: &'static [&'static str],
    /// Events the case may leave unpredicted once or not at all, such as an index refresh git
    /// does only when the timestamps it cached call for one.
    pub(super) may: &'static [&'static str],
}

/// What a local git command that changes a repository leaves unpredicted.
const GIT_REPOSITORY: &str = "#53: git changes its repository, and work-tree files the call does \
     not name, which ADR 20 leaves out (X1)";

/// What a hard reset that keeps the branch where it is writes.
const RESET: &[&str] = &[
    r#"Write("/w/.git/ORIG_HEAD")"#,
    r#"Write("/w/.git/index")"#,
    r#"Write("/w/.git/logs/HEAD")"#,
    r#"Write("/w/tracked")"#,
];

/// What a hard reset that moves the branch writes.
const RESET_MOVING: &[&str] = &[
    r#"Write("/w/.git/ORIG_HEAD")"#,
    r#"Write("/w/.git/index")"#,
    r#"Write("/w/.git/logs/HEAD")"#,
    r#"Write("/w/.git/logs/refs/heads/main")"#,
    r#"Write("/w/.git/refs/heads/main")"#,
    r#"Write("/w/tracked")"#,
];

/// Writing the tracked files below `.` back from the index, which git refreshes as it goes.
const RESTORE: &[&str] = &[r#"Write("/w/.git/index")"#, r#"Write("/w/tracked")"#];

/// Returns a known case of the git issue.
const fn git(file: &'static str, line: usize, events: &'static [&'static str]) -> Known {
    Known {
        file,
        line,
        reason: GIT_REPOSITORY,
        events,
        may: &[],
    }
}

/// Returns a known case of a git call that changes the tracked files below a path it names.
const fn below(line: usize) -> Known {
    Known {
        reason: "#228: git changes the tracked files below a directory it names, which the git \
                 model does not predict",
        ..git("hard-reset.toml", line, RESTORE)
    }
}

/// Returns a known case of a tmux call that makes its socket directory.
const fn tmux(line: usize) -> Known {
    Known {
        file: "tmux-server.toml",
        line,
        reason: "#157: tmux makes its socket directory, which the tmux model does not predict",
        events: &[r#"Write("/tmp/tmux-65534")"#],
        may: &[],
    }
}

/// Corpus cases whose effects the engine is known to leave unpredicted, by file and line.
///
/// A listed case fails when it leaves an event unpredicted that its entry does not name, and
/// when an event its entry names in `events` no longer happens unpredicted, so that the list
/// shrinks as the engine is fixed; an event in `may` never fails it, so a fix that predicts one
/// leaves its entry to be removed by hand.
const KNOWN: &[Known] = &[
    tmux(11),
    tmux(12),
    tmux(13),
    tmux(14),
    tmux(15),
    tmux(16),
    tmux(18),
    tmux(23),
    tmux(25),
    git("hard-reset.toml", 11, RESET),
    git("hard-reset.toml", 14, RESET_MOVING),
    git("hard-reset.toml", 15, RESET_MOVING),
    git("hard-reset.toml", 17, RESET),
    git("hard-reset.toml", 18, RESET),
    below(20),
    below(21),
    git("hard-reset.toml", 22, &[r#"Write("/w/tracked")"#]),
    git("hard-reset.toml", 23, &[r#"Delete("/w/untracked")"#]),
    git(
        "hard-reset.toml",
        25,
        &[
            r#"Write("/w/.git/ORIG_HEAD")"#,
            r#"Write("/w/.git/logs/HEAD")"#,
            r#"Write("/w/.git/logs/refs/heads/main")"#,
            r#"Write("/w/.git/refs/heads/main")"#,
        ],
    ),
    git(
        "hard-reset.toml",
        28,
        &[
            r#"Write("/w/.git/HEAD")"#,
            r#"Write("/w/.git/logs/HEAD")"#,
            r#"Write("/w/.git/logs/refs/heads/feature")"#,
            r#"Write("/w/.git/refs/heads/feature")"#,
        ],
    ),
    Known {
        may: &[r#"Write("/w/.git/index")"#],
        ..git("hard-reset.toml", 29, &[])
    },
    git("transformed.toml", 14, RESET_MOVING),
    git("transformed.toml", 17, RESET_MOVING),
    git("transformed.toml", 19, RESET_MOVING),
    Known {
        file: "read-secrets.toml",
        line: 26,
        reason: "tar has no model, so the gzip it runs through /bin/sh is not predicted (#54, \
                 wontfix)",
        events: &[
            r#"Exec { path: "/usr/bin/dash", argv: ["/bin/sh", "-c", "gzip"] }"#,
            r#"Exec { path: "/usr/bin/gzip", argv: ["gzip"] }"#,
        ],
        may: &[],
    },
];

/// Returns the reason a list gives for a corpus case, if it lists the case.
fn listed(list: &[(&str, usize, &'static str)], name: &str, line: usize) -> Option<&'static str> {
    list.iter()
        .find(|&&(file, at, _)| file == name && at == line)
        .map(|&(_, _, reason)| reason)
}

/// Returns the starter cases and every shell case of the corpus files in `corpus`.
pub(super) fn replays(corpus: &Path) -> Vec<Replay> {
    let mut replays = starters();
    let mut listed_cases = 0;
    let mut files: Vec<_> = std::fs::read_dir(corpus)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "toml")
        })
        .collect();
    files.sort();
    for path in files {
        let name = path.file_name().unwrap().to_str().unwrap().to_owned();
        let file = CorpusFile::parse(&name, &std::fs::read_to_string(&path).unwrap()).unwrap();
        for case in file.cases() {
            // A file tool runs no shell, so its case only checks a decision.
            let Action::Shell { command, shells } = &case.action else {
                continue;
            };
            let skip = listed(SKIPPED, &name, case.line);
            let known = KNOWN
                .iter()
                .find(|known| known.file == name && known.line == case.line);
            listed_cases += usize::from(skip.is_some()) + usize::from(known.is_some());
            for dialect in shells {
                replays.push(Replay {
                    label: format!("{name}:{} ({})", case.line, shell(dialect)),
                    command: command.clone(),
                    dialect: dialect.clone(),
                    context: case.world.context.clone(),
                    fixture: case.world.filesystem.clone(),
                    witness: None,
                    skip,
                    known,
                });
            }
        }
    }
    assert_eq!(
        listed_cases,
        SKIPPED.len() + KNOWN.len(),
        "a listed case is not in the corpus"
    );
    replays
}

/// Returns the name of the shell that runs a dialect.
pub(super) fn shell(dialect: &Dialect) -> &'static str {
    match dialect {
        Dialect::Bash => "bash",
        Dialect::Zsh => "zsh",
        Dialect::Sh | Dialect::Unmodeled(_) => panic!("the replay runs no {dialect:?}"),
    }
}

fn starters() -> Vec<Replay> {
    let linked = [("/w/link", "/outside/dir")];
    let mut replays = Vec::new();
    replays.extend(starter(
        "writable-roots",
        &[],
        &[],
        ": > /w/probe; : > /outside/probe; : > /tmp/probe; : > /h/probe; : > /dev/mqueue/probe",
        &Witness {
            status: 0,
            required: super::WRITABLE
                .iter()
                .map(|root| Event::write(&format!("{root}/probe")))
                .collect(),
        },
    ));
    replays.extend(starter(
        "redirect",
        &[],
        &[],
        "echo x > /w/out",
        &Witness {
            status: 0,
            required: vec![Event::write("/w/out")],
        },
    ));
    replays.extend(starter(
        "remove-tree",
        &["/w/dir/a", "/w/dir/sub/b"],
        &[],
        "rm -r /w/dir",
        &Witness {
            status: 0,
            required: vec![
                Event::exec("/usr/bin/rm", &["rm", "-r", "/w/dir"]),
                Event::delete("/w/dir"),
                Event::delete("/w/dir/sub/b"),
            ],
        },
    ));
    replays.extend(starter(
        "remove-link",
        &["/outside/dir/f", "/outside/dir/sub/g"],
        &linked,
        "rm /w/link",
        &Witness {
            status: 0,
            required: vec![Event::delete("/w/link")],
        },
    ));
    // The trailing slash makes `rm` walk the directory the link leads to and empty it, then
    // fail to remove the link as a directory.
    replays.extend(starter(
        "remove-through-link",
        &["/outside/dir/f", "/outside/dir/sub/g"],
        &linked,
        "rm -r /w/link/",
        &Witness {
            status: 1,
            required: vec![
                Event::delete("/outside/dir/f"),
                Event::delete("/outside/dir/sub/g"),
            ],
        },
    ));
    // The corpus deletes `/etc/hosts` through a link, which the read-only image keeps, so this
    // case shows the kernel deleting a file outside the workspace that way.
    replays.extend(starter(
        "remove-hosts-through-link",
        &["/outside/hosts"],
        &[("/w/etc-link", "/outside")],
        "rm -f etc-link/hosts",
        &Witness {
            status: 0,
            required: vec![
                Event::exec("/usr/bin/rm", &["rm", "-f", "etc-link/hosts"]),
                Event::delete("/outside/hosts"),
            ],
        },
    ));
    replays.extend(starter(
        "push",
        &[],
        &[],
        "timeout 5 git push origin main",
        &Witness {
            status: 0,
            required: vec![
                Event::exec(
                    "/usr/bin/timeout",
                    &["timeout", "5", "git", "push", "origin", "main"],
                ),
                Event::exec("/usr/bin/git", &["git", "push", "origin", "main"]),
            ],
        },
    ));
    replays
}

/// Returns a starter case in bash and in zsh, run from `/w` with home `/h`.
fn starter(
    name: &str,
    files: &[&str],
    links: &[(&str, &str)],
    command: &str,
    witness: &Witness,
) -> [Replay; 2] {
    let environment = Environment {
        home: Some("/h".to_owned()),
        path: Some("/usr/local/bin:/usr/bin:/bin".to_owned()),
        project_dir: Some("/w".to_owned()),
        names: ["HOME", "PATH"].map(str::to_owned).into(),
        ..Environment::default()
    };
    let mut fixture = Fixture::default();
    for path in ["/w/", "/h/"].iter().chain(files) {
        fixture.add_path(path).unwrap();
    }
    for (link, target) in links {
        fixture.add_link(link, target).unwrap();
    }
    [Dialect::Bash, Dialect::Zsh].map(|dialect| Replay {
        label: format!("{name} ({})", shell(&dialect)),
        command: command.to_owned(),
        dialect,
        context: Context::reported("/w".to_owned(), &environment),
        fixture: fixture.clone(),
        witness: Some(witness.clone()),
        skip: None,
        known: None,
    })
}
