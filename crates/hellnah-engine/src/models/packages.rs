//! Models for the package managers' queries of the local package database: `dpkg` and
//! `dpkg-query` with a query action, and `apt-cache show`, `policy` and `depends`.
//!
//! A query names packages and patterns, not files, and reads only the database, so it is
//! complete with no effects. Any other action, option or word leaves the argv to the fallback,
//! since the same programs install and remove packages, and apt's `-o` and `-c` can point it at
//! other programs. `dpkg -l` starts a pager only when its output is a terminal, as git does.

use super::files::{HELP, VERSION, gnu, informational};
use super::options::{Opt, Takes, both};
use super::{Behavior, fallback};
use crate::execution::Arg;

/// Returns the behavior of a package manager's query, or `None` when the name is not one.
pub(super) fn behavior(name: &str, args: &[Arg]) -> Option<Behavior> {
    let behavior = match name {
        "dpkg" => query(args, DPKG),
        "dpkg-query" => query(args, DPKG_QUERY),
        "apt-cache" => apt_cache(args),
        _ => return None,
    };
    Some(behavior)
}

/// dpkg's query actions, which it hands to dpkg-query; its `-f` is dpkg-deb's, which reads a
/// package file.
const DPKG: &[Opt] = &[
    both('l', "list", Takes::Nothing),
    both('s', "status", Takes::Nothing),
    both('L', "listfiles", Takes::Nothing),
    both('S', "search", Takes::Nothing),
    HELP,
    VERSION,
];

const DPKG_QUERY: &[Opt] = &[
    both('l', "list", Takes::Nothing),
    both('s', "status", Takes::Nothing),
    both('L', "listfiles", Takes::Nothing),
    both('S', "search", Takes::Nothing),
    both('W', "show", Takes::Nothing),
    both('f', "showformat", Takes::Value),
    HELP,
    VERSION,
];

/// The actions that query the database.
const ACTIONS: &[&str] = &["list", "status", "listfiles", "search", "show"];

/// `dpkg` or `dpkg-query` with a query action.
fn query(args: &[Arg], options: &'static [Opt]) -> Behavior {
    match gnu(args, options) {
        Some(parsed) if informational(&parsed) => Behavior::nothing(),
        Some(parsed) if ACTIONS.iter().any(|action| parsed.has(action)) => Behavior::complete(),
        Some(_) | None => fallback(args),
    }
}

/// `apt-cache` with a query that reads only the local cache, and no option.
fn apt_cache(args: &[Arg]) -> Behavior {
    const QUERIES: &[&str] = &["show", "policy", "depends"];
    let queries = args
        .first()
        .and_then(Arg::literal)
        .is_some_and(|word| QUERIES.contains(&word));
    let packages = args.iter().skip(1).all(|word| {
        word.literal()
            .is_some_and(|word| !word.is_empty() && !word.starts_with('-'))
    });
    if queries && packages {
        Behavior::complete()
    } else {
        fallback(args)
    }
}
