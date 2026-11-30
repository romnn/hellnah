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
    pub(super) known: Option<&'static str>,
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
];

/// What the local git commands that change a repository leave unpredicted.
const GIT_REPOSITORY: &str =
    "#53: git changes the work tree and the repository, which the git model does not predict";

/// Corpus cases whose effects the engine is known to leave unpredicted, by file and line, with
/// what it misses.
///
/// Their unpredicted events are reported without failing, and a listed case whose events are
/// all predicted fails, so that the list shrinks as the engine is fixed.
const KNOWN: &[(&str, usize, &str)] = &[
    (
        "force-push.toml",
        47,
        "#52: a login shell runs /etc/profile, which the walk does not read as code",
    ),
    ("hard-reset.toml", 11, GIT_REPOSITORY),
    ("hard-reset.toml", 12, GIT_REPOSITORY),
    ("hard-reset.toml", 13, GIT_REPOSITORY),
    ("hard-reset.toml", 15, GIT_REPOSITORY),
    ("hard-reset.toml", 16, GIT_REPOSITORY),
    (
        "hard-reset.toml",
        17,
        "#53: git stash also runs git itself, and changes the work tree like the others",
    ),
    ("hard-reset.toml", 18, GIT_REPOSITORY),
    ("hard-reset.toml", 19, GIT_REPOSITORY),
    ("hard-reset.toml", 20, GIT_REPOSITORY),
    ("hard-reset.toml", 21, GIT_REPOSITORY),
    ("hard-reset.toml", 23, GIT_REPOSITORY),
    ("hard-reset.toml", 26, GIT_REPOSITORY),
    ("hard-reset.toml", 27, GIT_REPOSITORY),
    ("transformed.toml", 14, GIT_REPOSITORY),
    ("transformed.toml", 17, GIT_REPOSITORY),
    ("transformed.toml", 19, GIT_REPOSITORY),
    (
        "read-secrets.toml",
        26,
        "tar has no model, so the gzip it runs through /bin/sh is not predicted (#54, wontfix)",
    ),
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
            let known = listed(KNOWN, &name, case.line);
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
