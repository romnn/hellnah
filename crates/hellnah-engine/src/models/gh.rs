//! The gh model: its command path, such as `pr merge`, the facts of a few commands, and the
//! proof that a `gh api` call only reads.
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

use super::options::{Item, Opt, Parsed, Reading, Style, Syntax, Takes, both, long, parse};
use super::{Behavior, Child, fallback, leading_words, literal};
use crate::execution::{Arg, EffectKind, Recursion, Subcommand};
use crate::truth::Truth;

/// Returns the facts a gh command defines.
pub(super) fn facts(subcommand: &[String]) -> &'static [&'static str] {
    let words: Vec<&str> = subcommand.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["api", ..] => &["read_only"],
        ["pr", "merge", ..] => &["delete_branch"],
        ["pr", "checks", ..] | ["run", "watch", ..] => &["watch"],
        _ => &[],
    }
}

/// gh's own commands, which no alias can hide; any other name may be an alias or an
/// extension, which can run anything.
const COMMANDS: &str = "\
    alias api attestation auth browse cache codespace completion config extension gist \
    gpg-key help issue label org pr project release repo ruleset run search secret ssh-key \
    status variable version workflow";

pub(super) fn behavior(args: &[Arg]) -> Behavior {
    let Some((first, rest)) = args.split_first() else {
        return Behavior::nothing();
    };
    let Some(command) = first.literal() else {
        return Behavior::unknown(Subcommand::Partial(Vec::new()), &[], args);
    };
    // gh reads no options before its command but help and the version.
    if command.starts_with('-') {
        return match args {
            [Arg::Literal(flag)] if matches!(flag.as_str(), "--help" | "-h" | "--version") => {
                Behavior::nothing()
            }
            _ => Behavior::unknown(Subcommand::Partial(Vec::new()), &[], args),
        };
    }
    let subcommand = leading_words(args);
    if command == "api" {
        return Behavior {
            subcommand,
            ..api(rest)
        };
    }
    let mut behavior = fallback(rest);
    let (Subcommand::Known(words) | Subcommand::Partial(words)) = &subcommand;
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let read = |options, fact, name| {
        let parsed = read_options(args, options);
        let truth = switch(&parsed, name);
        (Reading::Known(vec![parsed]), vec![(fact, truth)])
    };
    let (options, facts) = match words.as_slice() {
        ["pr", "merge", ..] => read(PR_MERGE, "delete_branch", "delete-branch"),
        ["pr", "checks", ..] => read(PR_CHECKS, "watch", "watch"),
        ["run", "watch", ..] => (Reading::Raw, vec![("watch", Truth::Yes)]),
        ["workflow", "run", ..] => {
            let (reading, files) = workflow_run(args);
            behavior = behavior.on_each(EffectKind::Read, &files, Recursion::No);
            (reading, Vec::new())
        }
        _ => (Reading::Raw, Vec::new()),
    };
    behavior.options = options;
    behavior.facts = facts;
    behavior.subcommand = subcommand;
    if !COMMANDS.split_whitespace().any(|known| known == command) {
        behavior
            .children
            .push(Child::Opaque("a gh alias or extension"));
    }
    behavior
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

/// The options of `gh pr checks`, and those every `gh pr` command takes.
const PR_CHECKS: &[Opt] = &[
    long("fail-fast", Takes::Nothing),
    both('i', "interval", Takes::Value),
    both('q', "jq", Takes::Value),
    long("json", Takes::Value),
    long("required", Takes::Nothing),
    both('t', "template", Takes::Value),
    long("watch", Takes::Nothing),
    both('w', "web", Takes::Nothing),
    both('R', "repo", Takes::Value),
    long("help", Takes::Nothing),
];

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

/// Returns whether a command's argv turns the switch `name` on, or unknown when an option is
/// not in its options.
fn switch(parsed: &Parsed, name: &str) -> Truth {
    if parsed.uncertain() {
        Truth::Unknown
    } else {
        Truth::from_bool(parsed.has(name))
    }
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
        return Behavior::unknown(Subcommand::Known(Vec::new()), &["read_only"], args);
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
        Behavior::nothing().on_each(EffectKind::Write, caches.then_some(&cache), Recursion::No);
    for input in parsed.values("input") {
        if input.literal() != Some("-") {
            behavior = behavior.on_each(EffectKind::Read, [input], Recursion::No);
        }
    }
    // A typed field `key=@path` reads the file, so one whose text is unknown may read any.
    for field in parsed.values("field") {
        let path = match field.literal().map(|text| text.split_once("=@")) {
            Some(Some((_, "-")) | None) => continue,
            Some(Some((_, path))) => literal(path),
            None => Arg::unknown(),
        };
        behavior = behavior.on_each(EffectKind::Read, [&path], Recursion::No);
    }
    behavior.facts = vec![("read_only", only_reads(&parsed))];
    behavior
}

/// Returns whether the parsed request can only send a GET.
fn only_reads(parsed: &Parsed) -> Truth {
    let operands = parsed.operands();
    if parsed.ended_options() || operands.len() != 1 {
        return Truth::No;
    }
    let Some(endpoint) = operands.first().and_then(|operand| operand.literal()) else {
        return Truth::Unknown;
    };
    let path = endpoint
        .split('?')
        .next()
        .unwrap_or_default()
        .trim_matches('/')
        .to_lowercase();
    // A full URL can reach another host, and GraphQL is always a POST.
    if endpoint.contains("://") || path == "graphql" || !fixed_shape(endpoint) {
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
    let mut result = Truth::Yes;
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

/// Returns whether filling in the endpoint's placeholders keeps it a REST path.
///
/// gh fills placeholders anywhere in the endpoint before it checks for `://` and graphql.
/// A filled-in owner or repo holds no `/`, and a branch neither `:` nor `//`.
/// So with a literal first segment, placeholders that are whole later segments, none in the
/// query, and no literal `//`, the endpoint keeps its first segment and cannot become a URL.
fn fixed_shape(endpoint: &str) -> bool {
    let (path, query) = endpoint.split_once('?').unwrap_or((endpoint, ""));
    let mut segments = path.trim_matches('/').split('/');
    let first = segments.next().unwrap_or_default();
    if endpoint.contains("//") || has_placeholder(query) || has_placeholder(first) {
        return false;
    }
    segments.all(|segment| !has_placeholder(segment) || is_placeholder(segment))
}

/// Returns whether gh's placeholder pattern `:(owner|repo|branch)\b|\{[a-z]+\}` occurs.
fn has_placeholder(text: &str) -> bool {
    let bytes = text.as_bytes();
    (0..bytes.len()).any(|start| {
        let rest = text.get(start..).unwrap_or_default();
        let colon = ["owner", "repo", "branch"].iter().any(|name| {
            rest.strip_prefix(':')
                .and_then(|after| after.strip_prefix(name))
                .is_some_and(|after| {
                    !after.starts_with(|character: char| {
                        character.is_ascii_alphanumeric() || character == '_'
                    })
                })
        });
        colon || brace_placeholder_length(rest).is_some()
    })
}

/// Returns the length of a `{name}` placeholder at the start of `text`.
fn brace_placeholder_length(text: &str) -> Option<usize> {
    let inner = text.strip_prefix('{')?;
    let length = inner.find('}')?;
    let name = inner.get(..length)?;
    (!name.is_empty() && name.chars().all(|character| character.is_ascii_lowercase()))
        .then_some(length + 2)
}

/// Returns whether a whole segment is one placeholder.
fn is_placeholder(segment: &str) -> bool {
    matches!(segment, ":owner" | ":repo" | ":branch")
        || brace_placeholder_length(segment) == Some(segment.len())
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
    use super::{fixed_shape, reads_environment};

    /// Placeholders may only be whole segments after a literal first segment.
    #[test]
    fn endpoint_shapes() {
        assert!(fixed_shape("repos/:owner/:repo/pulls"));
        assert!(fixed_shape("repos/{owner}/{repo}/issues?per_page=5"));
        assert!(!fixed_shape(":owner/x"));
        assert!(!fixed_shape("repos/x:owner/y"));
        assert!(!fixed_shape("repos/a//b"));
        assert!(!fixed_shape("repos/a?ref={branch}"));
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
