//! The gh model: its command path, such as `pr merge`, the options of a few commands, the
//! commands that only read, and the proof that a `gh api` call only reads.
//!
//! The command path is the words before the first option, since gh's own options may stand
//! anywhere after it.
//!
//! The proof follows the dotfiles' `permissions/gh_api.py` hook rule for rule.
//! A call only reads when it is `gh api` with exactly one endpoint, only flags `gh api --help`
//! lists, and:
//!
//! - no method other than GET, and no field without an explicit GET, since a field turns the
//!   request into a POST;
//! - no `--input` body, no `-F key=@path` file field, and no graphql endpoint;
//! - no `--cache`, which writes to disk, and no `--hostname`;
//! - only headers that shape the response;
//! - no `--jq` that reads the environment, which holds the token;
//! - no endpoint that names another host, or that a placeholder could turn into one.

use std::sync::{Arc, LazyLock};

use super::options::{Item, Opt, Parsed, Reading, Style, Syntax, Takes, both, long, parse};
use super::published::{self, Cleanup, Published};
use super::{Behavior, Child, RepositoryChange, fallback, git, literal, opaque};
use crate::execution::{Arg, EffectKind, GhEnvironment, Recursion, Stream, Subcommand};
use crate::repo::PushState;
use crate::truth::Truth;

/// Why a call that may run an alias or an extension is opaque.
const DISPATCH: &str = "a gh alias or extension";

/// gh's own commands that take no subcommand, which no alias or extension can hide.
const LEAVES: &[&str] = &["api", "browse", "completion", "status", "version"];

/// gh's own commands with subcommands, and those subcommands, as gh 2.107 lists them, which no
/// alias or extension can hide either. Any other word may name an alias or an extension, which can run anything, and
/// so may `help`, which an extension of that name replaces. A group may hold another, named by
/// its path. `extension`'s `browse`, `create`, `exec`, `install` and `upgrade` are left out:
/// they run or fetch code no model reads.
const GROUPS: &[(&str, &str)] = &[
    ("agent-task", "create list view"),
    ("alias", "delete import list set"),
    ("attestation", "download trusted-root verify"),
    ("auth", "login logout refresh setup-git status switch token"),
    ("cache", "delete list"),
    (
        "codespace",
        "code cp create delete edit jupyter list logs ports rebuild select ssh stop view",
    ),
    ("config", "clear-cache get list set"),
    ("discussion", "comment create edit list view"),
    ("extension", "list remove search"),
    ("gist", "clone create delete edit list rename view"),
    ("gpg-key", "add delete list"),
    (
        "issue",
        "close comment create delete develop edit list lock pin reopen status transfer unlock \
         unpin view",
    ),
    ("label", "clone create delete edit list"),
    ("org", "list"),
    (
        "pr",
        "checkout checks close comment create diff edit list lock merge ready reopen revert \
         review status unlock update-branch view",
    ),
    (
        "project",
        "close copy create delete edit field-create field-delete field-list item-add \
         item-archive item-create item-delete item-edit item-list link list mark-template \
         unlink view",
    ),
    (
        "release",
        "create delete delete-asset download edit list upload verify verify-asset view",
    ),
    (
        "repo",
        "archive autolink clone create delete deploy-key edit fork gitignore license list \
         read-dir read-file rename set-default sync unarchive view",
    ),
    ("repo autolink", "create delete list view"),
    ("repo gitignore", "list view"),
    ("repo license", "list view"),
    ("repo deploy-key", "add delete list"),
    ("codespace ports", "forward visibility"),
    ("ruleset", "check list view"),
    ("run", "cancel delete download list rerun view watch"),
    ("search", "code commits issues prs repos"),
    ("secret", "delete list set"),
    ("skill", "install list preview publish search update"),
    ("ssh-key", "add delete list"),
    ("variable", "delete get list set"),
    ("workflow", "disable enable list run view"),
];

/// Returns whether a call may run an alias or an extension rather than one of gh's own
/// commands: unless its words name a command of gh's and, through each group, one of its
/// subcommands, or end at a group or with a request for its help.
fn dispatches(args: &[Arg], words: &[&str], partial: bool) -> bool {
    let Some(command) = words.first() else {
        return true;
    };
    if LEAVES.contains(command) {
        return false;
    }
    let mut path = (*command).to_owned();
    let mut depth = 1;
    while let Some((_, subcommands)) = GROUPS.iter().find(|(group, _)| *group == path) {
        match words.get(depth) {
            Some(word) if subcommands.split_whitespace().any(|known| known == *word) => {
                path = format!("{path} {word}");
                depth += 1;
            }
            Some(_) => return true,
            None => {
                return partial
                    && !matches!(
                        args.get(depth..),
                        Some([Arg::Literal(flag)]) if matches!(flag.as_str(), "--help" | "-h")
                    );
            }
        }
    }
    depth == 1
}

/// Returns what a gh call does, which runs the git its `PATH` finds to learn its repository,
/// and at its start to tell which of its installed extensions are official.
pub(super) fn behavior(args: &[Arg], stdin: &Stream) -> Behavior {
    let behavior = command(args, stdin);
    Behavior {
        path_git: true,
        repository_change: Some(behavior.repository_change.unwrap_or(RepositoryChange::Any)),
        ..behavior
    }
}

/// Returns what a gh call does apart from the git it runs.
///
/// gh reads its repository option before its command too, as `gh -R owner/repo pr merge 1`
/// writes it, so the command's words start after it, while its options, that one included,
/// are read from every word in order, as gh reads them.
fn command(args: &[Arg], stdin: &Stream) -> Behavior {
    let skipped = repository_words(args);
    let named = args.get(skipped..).unwrap_or_default();
    let Some((first, rest)) = named.split_first() else {
        return Behavior::nothing();
    };
    // A command gh may not read as its own may be an alias or an extension.
    let unread = || Behavior {
        subcommand: Subcommand::Partial(Vec::new()),
        ..opaque(args, DISPATCH)
    };
    let Some(command) = first.literal() else {
        return unread();
    };
    // gh reads no options before its command but help and the version.
    if command.starts_with('-') {
        return match named {
            [Arg::Literal(flag)] if matches!(flag.as_str(), "--help" | "-h" | "--version") => {
                Behavior::nothing()
            }
            _ => unread(),
        };
    }
    let subcommand = command_words(named);
    if command == "api" {
        // `gh api` takes no repository option, so gh refuses the call.
        if skipped > 0 {
            return unread();
        }
        return Behavior {
            subcommand,
            ..api(rest)
        };
    }
    let mut behavior = fallback(rest);
    let (Subcommand::Known(words) | Subcommand::Partial(words)) = &subcommand;
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    behavior.options = match words.as_slice() {
        ["pr", "merge", ..] => {
            // Without a repository named in the argv or the environment, gh reads it from the
            // checkout it runs in.
            behavior.repository = Some(literal("."));
            Reading::Known(vec![read_options(args, PR_MERGE)])
        }
        [command @ ("release" | "run"), "download", ..] => {
            let options = if *command == "release" {
                RELEASE_DOWNLOAD
            } else {
                RUN_DOWNLOAD
            };
            let parsed = read_options(args, options);
            if !parsed.uncertain() {
                behavior = downloads(behavior, &parsed);
            }
            Reading::Known(vec![parsed])
        }
        ["workflow", "run", ..] => {
            let (reading, files) = workflow_run(args);
            behavior = behavior.on_each(EffectKind::Read, &files, &Recursion::No);
            reading
        }
        words => match (publishing(words), view_options(words)) {
            (Some(command), _) => {
                let parsed = read_options(args, command.options);
                behavior.published = command
                    .fields
                    .iter()
                    .map(|field| (field.name, field.read(&parsed, stdin)))
                    .collect();
                Reading::Known(vec![parsed])
            }
            (None, Some(options)) => {
                let parsed = read_options(args, options);
                // `repo read-file -o` may write into a directory it names, unless it is empty,
                // standard output, and `skill list --dir` scans the tree it names.
                let output = parsed
                    .values("output")
                    .last()
                    .is_some_and(|output| output.literal() != Some(""));
                if output || !parsed.values("dir").is_empty() {
                    behavior.children.push(Child::Opaque(
                        "a gh output or directory below which the walk cannot follow",
                    ));
                } else if !parsed.uncertain() && !parsed.has("web") {
                    // `--web` opens a browser; the other options shape what gh prints.
                    behavior = Behavior::complete();
                }
                Reading::Known(vec![parsed])
            }
            (None, None) => Reading::Raw,
        },
    };
    if changes_github(&words) {
        behavior.other_changes = Truth::Yes;
    }
    if only_on_github(&words) {
        behavior.repository_change = Some(RepositoryChange::Nothing);
    }
    let partial = matches!(subcommand, Subcommand::Partial(_));
    let dispatches = dispatches(named, &words, partial);
    behavior.subcommand = subcommand;
    if dispatches {
        behavior.children.push(Child::Opaque(DISPATCH));
    }
    behavior
}

/// Returns the words a call starts with, as [`leading_words`](super::leading_words) does, past
/// the repository options between a group and its subcommand, as in
/// `gh pr -R owner/repo merge 1`, where gh looks for the subcommand too.
fn command_words(named: &[Arg]) -> Subcommand {
    let mut words: Vec<String> = Vec::new();
    let mut index = 0;
    loop {
        let path = words.join(" ");
        if GROUPS.iter().any(|(group, _)| *group == path) {
            index += repository_words(named.get(index..).unwrap_or_default());
        }
        match named.get(index).map(Arg::literal) {
            Some(Some(word)) if !word.starts_with('-') => words.push(word.to_owned()),
            Some(_) => return Subcommand::Partial(words),
            None => return Subcommand::Known(words),
        }
        index += 1;
    }
}

/// Returns how many words the repository options at the start of `args` take: two for `-R` or
/// `--repo` and a value that is one word, even of unknown text when quoted, and one for a
/// value attached to it, as in `-Rowner/repo` or `--repo="$repo"`.
///
/// A word that is `-R` and unknown text may be `-R` alone, which takes the next word as its
/// value, so it takes none.
fn repository_words(args: &[Arg]) -> usize {
    match repository_option(args) {
        0 => 0,
        taken => taken + repository_words(args.get(taken..).unwrap_or_default()),
    }
}

/// Returns how many words one repository option at the start of `args` takes.
fn repository_option(args: &[Arg]) -> usize {
    match args {
        [Arg::Literal(flag), value, ..]
            if (flag == "-R" || flag == "--repo") && value.is_one_word() =>
        {
            2
        }
        [Arg::Literal(flag), ..]
            if flag.starts_with("--repo=") || (flag.starts_with("-R") && flag.len() > 2) =>
        {
            1
        }
        [
            Arg::Unknown {
                prefix,
                one_word: true,
                ..
            },
            ..,
        ] if prefix.starts_with("--repo=") || (prefix.starts_with("-R") && prefix.len() > 2) => 1,
        _ => 0,
    }
}

/// The options of `gh pr merge`, and those every `gh pr` command takes.
const PR_MERGE: &[Opt] = &[
    long("admin", Takes::Nothing),
    both('A', "author-email", Takes::Value),
    long("auto", Takes::Nothing),
    both('b', "body", Takes::Value),
    both('F', "body-file", Takes::Value),
    both('d', "delete-branch", Takes::Nothing),
    long("disable-auto", Takes::Nothing),
    long("match-head-commit", Takes::Value),
    both('m', "merge", Takes::Nothing),
    both('r', "rebase", Takes::Nothing),
    both('s', "squash", Takes::Nothing),
    both('t', "subject", Takes::Value),
    both('R', "repo", Takes::Value),
    long("help", Takes::Nothing),
];

/// The options of `gh release download` in gh 2.107.
const RELEASE_DOWNLOAD: &[Opt] = &[
    long("allow-escape-sequences", Takes::Nothing),
    both('A', "archive", Takes::Value),
    long("clobber", Takes::Nothing),
    both('D', "dir", Takes::Value),
    both('O', "output", Takes::Value),
    both('p', "pattern", Takes::Value),
    long("skip-existing", Takes::Nothing),
    both('R', "repo", Takes::Value),
    long("help", Takes::Nothing),
];

/// The options of `gh run download` in gh 2.107.
const RUN_DOWNLOAD: &[Opt] = &[
    both('D', "dir", Takes::Value),
    both('n', "name", Takes::Value),
    both('p', "pattern", Takes::Value),
    both('R', "repo", Takes::Value),
    long("help", Takes::Nothing),
];

/// Adds what a download writes where its words name it: the file the last `--output` names,
/// unless it is `-`, standard output, or else the directory the last `--dir` names, and maybe
/// the tree below it, where gh writes under names GitHub gives.
fn downloads(behavior: Behavior, parsed: &Parsed) -> Behavior {
    let last = |name| parsed.values(name).last().copied().cloned();
    match last("output") {
        Some(file) if file.literal() == Some("-") => behavior,
        Some(file) => behavior.on_each(EffectKind::Write, [&file], &Recursion::No),
        None => behavior.on_each(
            EffectKind::Write,
            last("dir").as_slice(),
            &Recursion::Unknown,
        ),
    }
}

/// Returns the github.com repository `gh pr merge` acts on, as `owner/name`, or `None` where
/// gh's choice is not certain, with the settings of the repository it runs in from `local`.
///
/// gh takes the first of:
///
/// - the repository of a pull request URL, which this leaves unknown, as it does any selector
///   that may be one;
/// - `--repo`, unless its last value is empty, and then `GH_REPO`, unless it is empty;
/// - the remote that `gh repo set-default` marked with `gh-resolved`;
/// - when it cannot prompt, the remote `upstream`, `github` or `origin`, in that order, or else
///   the only remote; gh that can prompt asks the network instead.
///
/// gh drops each remote it cannot read and reads a marker's remote only up to a dot, so every
/// remote must be one plain github.com repository, with no dot in its name, for the choice to
/// be certain.
pub(crate) fn repository(
    parsed: &Parsed,
    environment: &GhEnvironment,
    local: impl FnOnce() -> Option<Arc<PushState>>,
) -> Option<String> {
    let operands = parsed.operands();
    let [pr, merge, selector @ ..] = operands.as_slice() else {
        return None;
    };
    if parsed.uncertain() || pr.literal() != Some("pr") || merge.literal() != Some("merge") {
        return None;
    }
    // A URL holds a scheme, and so a colon.
    match selector {
        [] => {}
        [selector] if selector.literal().is_some_and(|text| !text.contains(':')) => {}
        _ => return None,
    }
    let flag = match parsed.values("repo").last() {
        Some(value) => Some(value.literal()?),
        None => None,
    };
    if let Some(named) = flag
        .filter(|named| !named.is_empty())
        .or(environment.repo.as_deref())
    {
        return named_repository(named, environment.host.as_deref());
    }
    // gh drops every remote off the host `GH_HOST` names.
    if environment
        .host
        .as_deref()
        .is_some_and(|host| !host.eq_ignore_ascii_case("github.com"))
    {
        return None;
    }
    let state = local()?;
    let mut remotes = Vec::new();
    for name in git::remotes(&state) {
        if !name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "-_".contains(character))
        {
            return None;
        }
        remotes.push((name, git::github_remote(&state, name)?));
    }
    let marked: Vec<(&String, &str)> = remotes
        .iter()
        .filter_map(|(name, repository)| {
            Some((
                repository,
                state.value(&format!("remote.{name}.gh-resolved"))?,
            ))
        })
        .collect();
    match marked.as_slice() {
        [] => {}
        [(repository, "base")] => return Some((*repository).clone()),
        [(_, named)] => {
            let (owner, name) = named.split_once('/')?;
            return git::github_name(owner, name);
        }
        _ => return None,
    }
    if !environment.prompt_disabled {
        return None;
    }
    let rank = |name: &str| match name.to_ascii_lowercase().as_str() {
        "upstream" => 3,
        "github" => 2,
        "origin" => 1,
        _ => 0,
    };
    let best = remotes.iter().map(|(name, _)| rank(name)).max()?;
    match remotes
        .iter()
        .filter(|(name, _)| rank(name) == best)
        .collect::<Vec<_>>()
        .as_slice()
    {
        [(_, repository)] => Some(repository.clone()),
        _ => None,
    }
}

/// Returns the github.com repository `--repo` or `GH_REPO` names: a URL, `github.com/owner/name`,
/// or `owner/name`, which is on `GH_HOST`.
///
/// Without `GH_HOST`, gh puts a bare name on the only host its config names, if there is one,
/// which hellnah does not read, so such a name is unknown.
pub(crate) fn named_repository(named: &str, host: Option<&str>) -> Option<String> {
    if let Some(repository) = git::github_url(named) {
        return Some(repository);
    }
    match named.split('/').collect::<Vec<_>>().as_slice() {
        [host, owner, name] if host.eq_ignore_ascii_case("github.com") => {
            git::github_name(owner, name)
        }
        [owner, name] if host.is_some_and(|host| host.eq_ignore_ascii_case("github.com")) => {
            git::github_name(owner, name)
        }
        _ => None,
    }
}

/// Returns whether a command changes something on GitHub, as merging a pull request does.
fn changes_github(words: &[&str]) -> bool {
    only_on_github(words)
        || matches!(
            words,
            ["pr", "merge" | "create" | "close", ..] | ["agent-task", "create", ..]
        )
}

/// Returns whether a command changes nothing of the checkout it runs in, only GitHub, as
/// `gh pr edit` does, unlike `gh pr merge` and `close`, which may delete or switch a local
/// branch, `gh pr create`, which may push and add a remote, and `gh issue develop`, which may
/// make a branch.
fn only_on_github(words: &[&str]) -> bool {
    matches!(
        words,
        ["pr", "edit" | "ready" | "comment" | "review" | "reopen", ..]
            | [
                "issue",
                "create"
                    | "edit"
                    | "comment"
                    | "close"
                    | "reopen"
                    | "lock"
                    | "unlock"
                    | "pin"
                    | "unpin"
                    | "transfer"
                    | "delete",
                ..
            ]
            | ["workflow", "run", ..]
            | ["run", "rerun" | "cancel", ..]
            | ["discussion", "create" | "edit" | "comment", ..]
    )
}

/// A gh command that publishes text: the options it reads and the fields it publishes.
pub(crate) struct Publishing {
    /// Its command path, such as `pr create`.
    words: [&'static str; 2],
    options: &'static [Opt],
    pub(crate) fields: &'static [Field],
}

/// A field a gh command publishes, and the options that give it.
///
/// gh has no terminal, so it never prompts or opens an editor unless an option asks it to,
/// and a field the call does not give is published empty.
pub(crate) struct Field {
    /// The field, as `gh.<name>` names it.
    pub(crate) name: &'static str,
    /// The option that gives the text, of which gh takes the last.
    text: &'static str,
    /// The option that names a file holding the text, or `-` for stdin, if there is one.
    file: Option<&'static str>,
    /// The options that fill the field when the call does not give it, such as `--fill`.
    fills: &'static [&'static str],
    /// The options that make the field anything, such as `--editor`.
    replaces: &'static [&'static str],
    /// Whether GitHub fills the field when the call does not give it.
    derived: bool,
}

impl Field {
    /// Returns the field a call publishes, or `None` where it is unknown, as when the call
    /// gives both its text and a file, which gh refuses.
    fn read(&self, parsed: &Parsed, stdin: &Stream) -> Option<Published<Arg>> {
        let given = |names: &[&str]| names.iter().any(|name| parsed.has(name));
        if parsed.uncertain() || given(self.replaces) {
            return None;
        }
        let files = self.file.map_or_else(Vec::new, |file| parsed.values(file));
        match (parsed.values(self.text).last(), files.last()) {
            (Some(text), None) => match text.literal()? {
                // gh leaves an empty field out, which GitHub then fills.
                "" if self.derived => None,
                text => Some(Published::text(text.to_owned(), Cleanup::Verbatim)),
            },
            (None, Some(path)) => Published::file(path, stdin, Cleanup::Verbatim),
            (None, None) if self.derived || given(self.fills) => None,
            (None, None) => Some(Published::text(String::new(), Cleanup::Verbatim)),
            (Some(_), Some(_)) => None,
        }
    }
}

/// Returns the command path of each of gh's own commands, such as `pr create`, and of each
/// group, such as `pr`.
pub(crate) fn commands() -> Vec<Vec<&'static str>> {
    let mut commands: Vec<Vec<&str>> = LEAVES.iter().map(|&leaf| vec![leaf]).collect();
    for &(group, subcommands) in GROUPS {
        let path: Vec<&str> = group.split(' ').collect();
        commands.push(path.clone());
        for subcommand in subcommands.split_whitespace() {
            commands.push([path.as_slice(), &[subcommand]].concat());
        }
    }
    commands.sort();
    commands.dedup();
    commands
}

/// Returns the gh command that publishes text a command path starts with, if any.
pub(crate) fn publishing(words: &[&str]) -> Option<&'static Publishing> {
    PUBLISHING
        .iter()
        .find(|command| words.starts_with(&command.words))
}

/// The options that fill a pull request's title and body from its commits.
const FILL: &[&str] = &["fill", "fill-first", "fill-verbose"];

/// The title and body of `gh pr create`.
const PR_CREATE_FIELDS: &[Field] = &[
    Field {
        name: published::TITLE,
        text: "title",
        file: None,
        fills: FILL,
        replaces: &["editor", "web", "recover"],
        derived: false,
    },
    Field {
        name: published::BODY,
        text: "body",
        file: Some("body-file"),
        fills: FILL,
        replaces: &["editor", "web", "recover", "template", "attach"],
        derived: false,
    },
];

/// The title and body of `gh issue create`.
const ISSUE_CREATE_FIELDS: &[Field] = &[
    Field {
        name: published::TITLE,
        text: "title",
        file: None,
        fills: &[],
        replaces: &["editor", "web", "recover"],
        derived: false,
    },
    Field {
        name: published::BODY,
        text: "body",
        file: Some("body-file"),
        fills: &[],
        replaces: &["editor", "web", "recover", "template", "attach"],
        derived: false,
    },
];

/// The title and body of `gh pr edit` and `gh issue edit`.
const EDIT_FIELDS: &[Field] = &[
    Field {
        name: published::TITLE,
        text: "title",
        file: None,
        fills: &[],
        replaces: &[],
        derived: false,
    },
    Field {
        name: published::BODY,
        text: "body",
        file: Some("body-file"),
        fills: &[],
        replaces: &["attach"],
        derived: false,
    },
];

/// The body of `gh pr comment` and `gh issue comment`.
const COMMENT_FIELDS: &[Field] = &[Field {
    name: published::BODY,
    text: "body",
    file: Some("body-file"),
    fills: &[],
    replaces: &["editor", "web", "attach"],
    derived: false,
}];

/// The body of `gh pr review`.
const REVIEW_FIELDS: &[Field] = &[Field {
    name: published::BODY,
    text: "body",
    file: Some("body-file"),
    fills: &[],
    replaces: &[],
    derived: false,
}];

/// The title and notes of `gh release create`, whose title GitHub takes from the tag or the
/// notes it generates when the call gives none.
const RELEASE_CREATE_FIELDS: &[Field] = &[
    Field {
        name: published::TITLE,
        text: "title",
        file: None,
        fills: &[],
        replaces: &[],
        derived: true,
    },
    Field {
        name: published::NOTES,
        text: "notes",
        file: Some("notes-file"),
        fills: &[],
        replaces: &["generate-notes", "notes-from-tag"],
        derived: false,
    },
];

/// The gh commands that publish text.
const PUBLISHING: &[Publishing] = &[
    Publishing {
        words: ["pr", "create"],
        options: PR_CREATE,
        fields: PR_CREATE_FIELDS,
    },
    Publishing {
        words: ["pr", "edit"],
        options: PR_EDIT,
        fields: EDIT_FIELDS,
    },
    Publishing {
        words: ["pr", "comment"],
        options: COMMENT,
        fields: COMMENT_FIELDS,
    },
    Publishing {
        words: ["pr", "review"],
        options: PR_REVIEW,
        fields: REVIEW_FIELDS,
    },
    Publishing {
        words: ["issue", "create"],
        options: ISSUE_CREATE,
        fields: ISSUE_CREATE_FIELDS,
    },
    Publishing {
        words: ["issue", "edit"],
        options: ISSUE_EDIT,
        fields: EDIT_FIELDS,
    },
    Publishing {
        words: ["issue", "comment"],
        options: COMMENT,
        fields: COMMENT_FIELDS,
    },
    Publishing {
        words: ["release", "create"],
        options: RELEASE_CREATE,
        fields: RELEASE_CREATE_FIELDS,
    },
];

/// `--repo`, which every publishing command takes.
const REPO: Opt = both('R', "repo", Takes::Value);

/// `--help`, which every publishing command takes.
const HELP: Opt = long("help", Takes::Nothing);

const PR_CREATE: &[Opt] = &[
    REPO,
    HELP,
    both('a', "assignee", Takes::Value),
    long("attach", Takes::Value),
    both('B', "base", Takes::Value),
    both('b', "body", Takes::Value),
    both('F', "body-file", Takes::Value),
    both('d', "draft", Takes::Nothing),
    long("dry-run", Takes::Nothing),
    both('e', "editor", Takes::Nothing),
    both('f', "fill", Takes::Nothing),
    long("fill-first", Takes::Nothing),
    long("fill-verbose", Takes::Nothing),
    both('H', "head", Takes::Value),
    both('l', "label", Takes::Value),
    both('m', "milestone", Takes::Value),
    long("no-maintainer-edit", Takes::Nothing),
    both('p', "project", Takes::Value),
    long("recover", Takes::Value),
    both('r', "reviewer", Takes::Value),
    both('T', "template", Takes::Value),
    both('t', "title", Takes::Value),
    both('w', "web", Takes::Nothing),
];

const PR_EDIT: &[Opt] = &[
    REPO,
    HELP,
    long("add-assignee", Takes::Value),
    long("add-label", Takes::Value),
    long("add-project", Takes::Value),
    long("add-reviewer", Takes::Value),
    long("attach", Takes::Value),
    both('B', "base", Takes::Value),
    both('b', "body", Takes::Value),
    both('F', "body-file", Takes::Value),
    both('m', "milestone", Takes::Value),
    long("remove-assignee", Takes::Value),
    long("remove-label", Takes::Value),
    long("remove-milestone", Takes::Nothing),
    long("remove-project", Takes::Value),
    long("remove-reviewer", Takes::Value),
    both('t', "title", Takes::Value),
];

/// The options of `gh pr comment` and `gh issue comment`.
const COMMENT: &[Opt] = &[
    REPO,
    HELP,
    long("attach", Takes::Value),
    both('b', "body", Takes::Value),
    both('F', "body-file", Takes::Value),
    long("create-if-none", Takes::Nothing),
    long("delete-last", Takes::Nothing),
    long("edit-last", Takes::Nothing),
    both('e', "editor", Takes::Nothing),
    both('w', "web", Takes::Nothing),
    long("yes", Takes::Nothing),
];

const PR_REVIEW: &[Opt] = &[
    REPO,
    HELP,
    both('a', "approve", Takes::Nothing),
    both('b', "body", Takes::Value),
    both('F', "body-file", Takes::Value),
    both('c', "comment", Takes::Nothing),
    both('r', "request-changes", Takes::Nothing),
];

const ISSUE_CREATE: &[Opt] = &[
    REPO,
    HELP,
    both('a', "assignee", Takes::Value),
    long("attach", Takes::Value),
    long("blocked-by", Takes::Value),
    long("blocking", Takes::Value),
    both('b', "body", Takes::Value),
    both('F', "body-file", Takes::Value),
    both('e', "editor", Takes::Nothing),
    both('l', "label", Takes::Value),
    both('m', "milestone", Takes::Value),
    long("parent", Takes::Value),
    both('p', "project", Takes::Value),
    long("recover", Takes::Value),
    both('T', "template", Takes::Value),
    both('t', "title", Takes::Value),
    long("type", Takes::Value),
    both('w', "web", Takes::Nothing),
];

const ISSUE_EDIT: &[Opt] = &[
    REPO,
    HELP,
    long("add-assignee", Takes::Value),
    long("add-blocked-by", Takes::Value),
    long("add-blocking", Takes::Value),
    long("add-label", Takes::Value),
    long("add-project", Takes::Value),
    long("add-sub-issue", Takes::Value),
    long("attach", Takes::Value),
    both('b', "body", Takes::Value),
    both('F', "body-file", Takes::Value),
    both('m', "milestone", Takes::Value),
    long("parent", Takes::Value),
    long("remove-assignee", Takes::Value),
    long("remove-blocked-by", Takes::Value),
    long("remove-blocking", Takes::Value),
    long("remove-label", Takes::Value),
    long("remove-milestone", Takes::Nothing),
    long("remove-parent", Takes::Nothing),
    long("remove-project", Takes::Value),
    long("remove-sub-issue", Takes::Value),
    long("remove-type", Takes::Nothing),
    both('t', "title", Takes::Value),
    long("type", Takes::Value),
];

const RELEASE_CREATE: &[Opt] = &[
    REPO,
    HELP,
    long("discussion-category", Takes::Value),
    both('d', "draft", Takes::Nothing),
    long("fail-on-no-commits", Takes::Nothing),
    long("generate-notes", Takes::Nothing),
    long("latest", Takes::Nothing),
    both('n', "notes", Takes::Value),
    both('F', "notes-file", Takes::Value),
    long("notes-from-tag", Takes::Nothing),
    long("notes-start-tag", Takes::Value),
    both('p', "prerelease", Takes::Nothing),
    long("target", Takes::Value),
    both('t', "title", Takes::Value),
    long("verify-tag", Takes::Nothing),
];

/// Returns the options of a command that only reads from GitHub, and only writes gh's own
/// caches, or `None` for any other command.
fn view_options(words: &[&str]) -> Option<&'static [Opt]> {
    Some(match words {
        ["pr" | "issue", "view", ..] => &VIEW,
        ["pr", "list", ..] => &PR_LIST,
        ["pr", "status", ..] => &PR_STATUS,
        ["pr", "checks", ..] => &PR_CHECKS,
        ["pr", "diff", ..] => &PR_DIFF,
        ["issue", "list", ..] => &ISSUE_LIST,
        // `--log` keeps the logs in gh's cache.
        ["run", "view", ..] => &RUN_VIEW,
        ["run", "list", ..] => &RUN_LIST,
        ["run", "watch", ..] => &RUN_WATCH,
        ["repo", "view", ..] => &REPO_VIEW,
        ["repo", "list", ..] => &REPO_LIST,
        ["release", "view", ..] => &RELEASE_VIEW,
        ["release", "list", ..] => &RELEASE_LIST,
        ["label", "list", ..] => &LABEL_LIST,
        ["workflow", "list", ..] => &WORKFLOW_LIST,
        ["search", "issues" | "prs", ..] => &SEARCH,
        ["repo", "read-file", ..] => &REPO_READ_FILE,
        ["repo", "read-dir", ..] => &REPO_READ_DIR,
        ["discussion", "list", ..] => &DISCUSSION_LIST,
        ["discussion", "view", ..] => &DISCUSSION_VIEW,
        ["agent-task", "list", ..] => &AGENT_TASK_LIST,
        ["agent-task", "view", ..] => &AGENT_TASK_VIEW,
        ["skill", "list", ..] => &SKILL_LIST,
        ["skill", "preview", ..] => &SKILL_PREVIEW,
        _ => return None,
    })
}

/// Returns a reading command's table: the options that shape its output, `--repo`, `--help`
/// and its own.
fn reading(own: &[Opt]) -> Vec<Opt> {
    let shared = [
        both('q', "jq", Takes::Value),
        long("json", Takes::Value),
        both('t', "template", Takes::Value),
        both('R', "repo", Takes::Value),
        both('h', "help", Takes::Nothing),
    ];
    [&shared, own].concat()
}

static VIEW: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    reading(&[
        both('c', "comments", Takes::Nothing),
        both('w', "web", Takes::Nothing),
    ])
});

static PR_LIST: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    reading(&[
        long("app", Takes::Value),
        both('a', "assignee", Takes::Value),
        both('A', "author", Takes::Value),
        both('B', "base", Takes::Value),
        both('d', "draft", Takes::Nothing),
        both('H', "head", Takes::Value),
        both('l', "label", Takes::Value),
        both('L', "limit", Takes::Value),
        both('S', "search", Takes::Value),
        both('s', "state", Takes::Value),
        both('w', "web", Takes::Nothing),
    ])
});

static PR_STATUS: LazyLock<Vec<Opt>> =
    LazyLock::new(|| reading(&[both('c', "conflict-status", Takes::Nothing)]));

/// The options of `gh pr checks`, where `--watch` only polls.
static PR_CHECKS: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    reading(&[
        long("fail-fast", Takes::Nothing),
        both('i', "interval", Takes::Value),
        long("required", Takes::Nothing),
        long("watch", Takes::Nothing),
        both('w', "web", Takes::Nothing),
    ])
});

static PR_DIFF: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    reading(&[
        long("color", Takes::Value),
        both('e', "exclude", Takes::Value),
        long("name-only", Takes::Nothing),
        long("patch", Takes::Nothing),
        both('w', "web", Takes::Nothing),
    ])
});

static ISSUE_LIST: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    reading(&[
        long("app", Takes::Value),
        both('a', "assignee", Takes::Value),
        both('A', "author", Takes::Value),
        both('l', "label", Takes::Value),
        both('L', "limit", Takes::Value),
        long("mention", Takes::Value),
        both('m', "milestone", Takes::Value),
        both('S', "search", Takes::Value),
        both('s', "state", Takes::Value),
        both('w', "web", Takes::Nothing),
    ])
});

static REPO_READ_FILE: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    reading(&[
        long("allow-escape-sequences", Takes::Nothing),
        long("clobber", Takes::Nothing),
        both('o', "output", Takes::Value),
        long("ref", Takes::Value),
    ])
});

static REPO_READ_DIR: LazyLock<Vec<Opt>> = LazyLock::new(|| reading(&[long("ref", Takes::Value)]));

static DISCUSSION_LIST: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    reading(&[
        long("after", Takes::Value),
        long("answered", Takes::Nothing),
        both('A', "author", Takes::Value),
        both('c', "category", Takes::Value),
        both('l', "label", Takes::Value),
        both('L', "limit", Takes::Value),
        long("order", Takes::Value),
        both('S', "search", Takes::Value),
        long("sort", Takes::Value),
        both('s', "state", Takes::Value),
        both('w', "web", Takes::Nothing),
    ])
});

static DISCUSSION_VIEW: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    reading(&[
        long("after", Takes::Value),
        both('c', "comments", Takes::Nothing),
        both('L', "limit", Takes::Value),
        long("order", Takes::Value),
        both('w', "web", Takes::Nothing),
    ])
});

static AGENT_TASK_LIST: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    reading(&[
        both('L', "limit", Takes::Value),
        both('w', "web", Takes::Nothing),
    ])
});

/// The options of `gh agent-task view`, where `--follow` only polls the logs.
static AGENT_TASK_VIEW: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    reading(&[
        long("follow", Takes::Nothing),
        long("log", Takes::Nothing),
        both('w', "web", Takes::Nothing),
    ])
});

static SKILL_LIST: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    reading(&[
        long("agent", Takes::Value),
        long("dir", Takes::Value),
        long("scope", Takes::Value),
    ])
});

static SKILL_PREVIEW: LazyLock<Vec<Opt>> =
    LazyLock::new(|| reading(&[long("allow-hidden-dirs", Takes::Nothing)]));

static RUN_VIEW: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    reading(&[
        both('a', "attempt", Takes::Value),
        long("exit-status", Takes::Nothing),
        both('j', "job", Takes::Value),
        long("log", Takes::Nothing),
        long("log-failed", Takes::Nothing),
        both('v', "verbose", Takes::Nothing),
        both('w', "web", Takes::Nothing),
    ])
});

/// The options of `gh run list`, whose `-w` names a workflow.
static RUN_LIST: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    reading(&[
        both('a', "all", Takes::Nothing),
        both('b', "branch", Takes::Value),
        both('c', "commit", Takes::Value),
        long("created", Takes::Value),
        both('e', "event", Takes::Value),
        both('L', "limit", Takes::Value),
        both('s', "status", Takes::Value),
        both('u', "user", Takes::Value),
        both('w', "workflow", Takes::Value),
    ])
});

/// The options of `gh run watch`, which only polls.
static RUN_WATCH: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    reading(&[
        long("compact", Takes::Nothing),
        long("exit-status", Takes::Nothing),
        both('i', "interval", Takes::Value),
    ])
});

static REPO_LIST: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    reading(&[
        long("archived", Takes::Nothing),
        long("no-archived", Takes::Nothing),
        long("fork", Takes::Nothing),
        long("source", Takes::Nothing),
        both('l', "language", Takes::Value),
        both('L', "limit", Takes::Value),
        long("topic", Takes::Value),
        long("visibility", Takes::Value),
    ])
});

static RELEASE_VIEW: LazyLock<Vec<Opt>> =
    LazyLock::new(|| reading(&[both('w', "web", Takes::Nothing)]));

static RELEASE_LIST: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    reading(&[
        long("exclude-drafts", Takes::Nothing),
        long("exclude-pre-releases", Takes::Nothing),
        both('L', "limit", Takes::Value),
        both('O', "order", Takes::Value),
    ])
});

static LABEL_LIST: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    reading(&[
        both('L', "limit", Takes::Value),
        long("order", Takes::Value),
        both('S', "search", Takes::Value),
        long("sort", Takes::Value),
        both('w', "web", Takes::Nothing),
    ])
});

static WORKFLOW_LIST: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    reading(&[
        both('a', "all", Takes::Nothing),
        both('L', "limit", Takes::Value),
    ])
});

/// The options of `gh search issues` and `gh search prs` together, which agree on every value
/// they take, while gh rejects one its command lacks.
static SEARCH: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    const VALUES: &[&str] = &[
        "app",
        "assignee",
        "author",
        "checks",
        "closed",
        "commenter",
        "comments",
        "created",
        "interactions",
        "involves",
        "label",
        "language",
        "match",
        "mentions",
        "merged-at",
        "milestone",
        "order",
        "owner",
        "project",
        "reactions",
        "review",
        "review-requested",
        "reviewed-by",
        "search-type",
        "sort",
        "state",
        "team-mentions",
        "updated",
        "visibility",
    ];
    const SWITCHES: &[&str] = &[
        "archived",
        "draft",
        "include-prs",
        "locked",
        "merged",
        "no-assignee",
        "no-label",
        "no-milestone",
        "no-project",
    ];
    let lettered = [
        both('B', "base", Takes::Value),
        both('H', "head", Takes::Value),
        both('L', "limit", Takes::Value),
        both('w', "web", Takes::Nothing),
    ];
    let values = VALUES.iter().map(|name| long(name, Takes::Value));
    let switches = SWITCHES.iter().map(|name| long(name, Takes::Nothing));
    let own: Vec<Opt> = lettered.into_iter().chain(values).chain(switches).collect();
    reading(&own)
});

static REPO_VIEW: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    reading(&[
        both('b', "branch", Takes::Value),
        both('w', "web", Takes::Nothing),
    ])
});

/// The options of `gh workflow run`, whose workflow `arg()` reads.
const WORKFLOW_RUN: &[Opt] = &[
    both('F', "field", Takes::Value),
    both('f', "raw-field", Takes::Value),
    long("json", Takes::Nothing),
    both('r', "ref", Takes::Value),
    both('R', "repo", Takes::Value),
    long("help", Takes::Nothing),
];

/// Reads `gh workflow run`, returning its options and the files its fields read, `-F key=@path`.
/// gh runs the workflow the first operand names and ignores any other, so a reading with
/// another is unknown.
fn workflow_run(args: &[Arg]) -> (Reading, Vec<Arg>) {
    let parsed = read_options(args, WORKFLOW_RUN);
    let files = parsed
        .values("field")
        .into_iter()
        .filter_map(|value| match value.literal() {
            Some(text) => {
                let path = text.split_once("=@")?.1;
                (path != "-").then(|| literal(path))
            }
            None => Some(Arg::unknown()),
        })
        .collect();
    // `workflow`, `run` and the workflow.
    let reading = if parsed.operands().len() > 3 {
        Reading::Unknown
    } else {
        Reading::Known(vec![parsed])
    };
    (reading, files)
}

/// Reads a command's argv with its options, as gh does.
fn read_options(args: &[Arg], options: &'static [Opt]) -> Parsed {
    parse(
        args,
        &Syntax {
            style: Style::Pflag,
            options,
            stop_at_operand: false,
        },
    )
}

/// `gh api`, with its read-only proof and the files it reads.
///
/// Its operand is an endpoint rather than a path, so only the files its options name are
/// effects.
fn api(args: &[Arg]) -> Behavior {
    const OPTIONS: &[Opt] = &[
        long("allow-escape-sequences", Takes::Nothing),
        long("cache", Takes::Value),
        both('F', "field", Takes::Value),
        both('H', "header", Takes::Value),
        long("hostname", Takes::Value),
        both('i', "include", Takes::Nothing),
        long("input", Takes::Value),
        both('q', "jq", Takes::Value),
        both('X', "method", Takes::Value),
        long("paginate", Takes::Nothing),
        both('p', "preview", Takes::Value),
        both('f', "raw-field", Takes::Value),
        long("silent", Takes::Nothing),
        long("slurp", Takes::Nothing),
        both('t', "template", Takes::Value),
        long("verbose", Takes::Nothing),
    ];
    let parsed = parse(
        args,
        &Syntax {
            style: Style::Pflag,
            options: OPTIONS,
            stop_at_operand: false,
        },
    );
    if parsed.uncertain() {
        // The options placed before a word it cannot read stay given.
        return Behavior {
            options: Reading::Known(vec![parsed]),
            ..super::unread(args)
        };
    }
    // `--cache` with a positive duration, or an `X-GH-CACHE-TTL` header, writes the response
    // into gh's cache directory.
    let header = parsed.values("header").iter().any(|header| {
        header
            .literal()
            .is_none_or(|header| header_name(header) == "x-gh-cache-ttl")
    });
    let caches = header
        || parsed.values("cache").last().is_some_and(|ttl| {
            ttl.literal().is_none_or(|ttl| {
                !ttl.starts_with('-') && ttl.contains(['1', '2', '3', '4', '5', '6', '7', '8', '9'])
            })
        });
    let cache = Arg::unknown();
    let mut behavior =
        Behavior::nothing().on_each(EffectKind::Write, caches.then_some(&cache), &Recursion::No);
    for input in parsed.values("input") {
        if input.literal() != Some("-") {
            behavior = behavior.on_each(EffectKind::Read, [input], &Recursion::No);
        }
    }
    // A typed field `key=@path` reads the file, so one whose text is unknown may read any.
    for field in parsed.values("field") {
        let path = match field.literal().map(|text| text.split_once("=@")) {
            Some(Some((_, "-")) | None) => continue,
            Some(Some((_, path))) => literal(path),
            None => Arg::unknown(),
        };
        behavior = behavior.on_each(EffectKind::Read, [&path], &Recursion::No);
    }
    // A request the guard cannot prove a read is a change only when it surely sends a method
    // that writes; a header or a `--jq` the guard refuses leaves it unknown.
    behavior.other_changes = match only_reads(&parsed) {
        Truth::Yes => Truth::No,
        Truth::No | Truth::Unknown if writes(&parsed) => Truth::Yes,
        Truth::No | Truth::Unknown => Truth::Unknown,
    };
    behavior.options = Reading::Known(vec![parsed]);
    behavior
}

/// Returns whether a request surely sends a method other than GET, as gh picks it: the last
/// `--method`, or without one a POST when a field or `--input` gives a body.
fn writes(parsed: &Parsed) -> bool {
    match parsed.values("method").last() {
        Some(method) => method
            .literal()
            .is_some_and(|method| !method.eq_ignore_ascii_case("GET")),
        None => ["field", "raw-field", "input"]
            .iter()
            .any(|name| !parsed.values(name).is_empty()),
    }
}

/// Returns whether the parsed request can only send a GET.
fn only_reads(parsed: &Parsed) -> Truth {
    let operands = parsed.operands();
    let [endpoint] = operands.as_slice() else {
        return Truth::No;
    };
    if parsed.ended_options() {
        return Truth::No;
    }
    let present = |name: &str| {
        parsed.items.iter().any(|item| match item {
            Item::Flag { option, .. } => option.is(name),
            Item::Operand(_) | Item::EndOfOptions => false,
        })
    };
    // `--input` sends a body whatever the method, `--hostname` can hand a token to another
    // host, and `--cache` writes the response to disk.
    if present("input") || present("hostname") || present("cache") {
        return Truth::No;
    }
    let mut result = is_rest(endpoint);
    for item in &parsed.items {
        let Item::Flag { option, value, .. } = item else {
            continue;
        };
        let value = value.as_ref().and_then(Arg::literal);
        let check = match (option.long.unwrap_or_default(), value) {
            ("method" | "field" | "header" | "jq", None) => Truth::Unknown,
            ("method", Some(method)) => {
                Truth::from_bool(method.is_ascii() && method.eq_ignore_ascii_case("GET"))
            }
            ("field", Some(field)) => Truth::from_bool(
                !field
                    .split_once('=')
                    .is_some_and(|(_, value)| value.starts_with('@')),
            ),
            ("header", Some(header)) => {
                Truth::from_bool(SAFE_HEADERS.contains(&header_name(header).as_str()))
            }
            ("jq", Some(filter)) => Truth::from_bool(!reads_environment(filter)),
            _ => Truth::Yes,
        };
        result = result.and(check);
    }
    // gh switches to POST when it sees a field, unless a method was passed.
    if (present("field") || present("raw-field")) && !present("method") {
        return Truth::No;
    }
    result
}

/// Headers that only shape the response; any other may ask the server for another method.
const SAFE_HEADERS: &[&str] = &[
    "accept",
    "if-modified-since",
    "if-none-match",
    "x-github-api-version",
];

/// Returns whether gh reads an endpoint as a path of its own host's REST API, or sends nothing.
///
/// The first segment settles it, so the rest may be unknown or hold placeholders, which gh fills
/// before it reads the endpoint. gh sends a GraphQL query only where the whole endpoint is
/// `graphql`. It takes an endpoint with `://` anywhere as a URL, whose scheme ends in the first
/// `:` before any `/` or `?`; without a scheme it sends nothing.
fn is_rest(endpoint: &Arg) -> Truth {
    let (start, complete) = match endpoint {
        Arg::Literal(endpoint) => (endpoint, true),
        Arg::Unknown {
            prefix,
            one_word: true,
            ..
        } => (prefix, false),
        _ => return Truth::Unknown,
    };
    let start = start.trim_start_matches('/');
    let first = start.split(['/', '?']).next().unwrap_or_default();
    if !complete && first.len() == start.len() {
        return Truth::Unknown;
    }
    // A placeholder is `{owner}` or `:owner`, and may become any name.
    Truth::from_bool(first != "graphql" && !first.contains([':', '{']))
}

/// Returns whether a jq filter reads the environment through `$ENV` or `env`.
///
/// gh evaluates `--jq` with the process environment, which holds tokens such as `GH_TOKEN`.
/// A field named env, read as `.env`, is not the builtin.
fn reads_environment(filter: &str) -> bool {
    let is_word = |character: char| character.is_ascii_alphanumeric() || character == '_';
    let boundary_after = |end: usize| {
        filter
            .get(end..)
            .and_then(|rest| rest.chars().next())
            .is_none_or(|next| !is_word(next))
    };
    filter
        .match_indices("$ENV")
        .any(|(start, matched)| boundary_after(start + matched.len()))
        || filter.match_indices("env").any(|(start, matched)| {
            let before = filter
                .get(..start)
                .and_then(|text| text.chars().next_back());
            let free_before = before.is_none_or(|character| {
                !is_word(character) && character != '.' && character != '$'
            });
            free_before && boundary_after(start + matched.len())
        })
}

/// Returns the name of a `-H NAME:VALUE` header, lowercase.
fn header_name(header: &str) -> String {
    header
        .split(':')
        .next()
        .unwrap_or_default()
        .trim()
        .to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::{is_rest, reads_environment};
    use crate::execution::{Arg, Content};
    use crate::truth::Truth;

    /// The first segment settles where gh sends a request, whether or not the rest is known.
    #[test]
    fn endpoints_go_to_the_rest_api() {
        let known = |text: &str| Arg::Literal(text.to_owned());
        let starts = |text: &str| Arg::Unknown {
            prefix: text.to_owned(),
            one_word: true,
            content: Content::Anything,
        };
        for (endpoint, expected) in [
            (known("user"), Truth::Yes),
            (known("repos/:owner/:repo/pulls"), Truth::Yes),
            (known("repos/{owner}/x{repo}?ref={branch}"), Truth::Yes),
            (known("search/issues?q=https://example.com"), Truth::Yes),
            (starts("repos/"), Truth::Yes),
            (starts("/user?page="), Truth::Yes),
            (known("graphql"), Truth::No),
            (known("{owner}"), Truth::No),
            (known(":owner/x"), Truth::No),
            (known("https://example.com/repos"), Truth::No),
            (starts("https://api.github.com/"), Truth::No),
            (starts("{owner}/"), Truth::No),
            (starts("https:"), Truth::Unknown),
            (starts("repos"), Truth::Unknown),
            (starts("/"), Truth::Unknown),
            (starts(""), Truth::Unknown),
        ] {
            assert_eq!(is_rest(&endpoint), expected, "{endpoint:?}");
        }
    }

    /// `$ENV` and the `env` builtin read the environment; a field named env does not.
    #[test]
    fn jq_environment() {
        assert!(reads_environment("env"));
        assert!(reads_environment("$ENV.GH_TOKEN"));
        assert!(reads_environment(".a | env"));
        assert!(!reads_environment(".env"));
        assert!(!reads_environment(".environment"));
        assert!(!reads_environment(".[].name"));
    }
}
