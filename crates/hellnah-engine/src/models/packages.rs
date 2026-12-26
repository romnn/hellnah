//! Models for the package managers' queries of the local package database: `dpkg -l` and
//! `-S`, `dpkg-query -l`, `-S` and `-W`, and `apt-cache show`, `policy` and `depends`.
//!
//! A query names packages and patterns, not files, and reads only the database, so it is
//! complete with no effects. `dpkg -l` starts a pager only when its output is a terminal, as git
//! does. Any other action, option or word leaves the argv unread, since the same programs
//! install and remove packages, and opaque where it may be an option such as dpkg's
//! `--pre-invoke` or apt's `-o`, which can make them run another program.

use super::files::gnu;
use super::options::{Opt, Takes, both};
use super::{Behavior, unread_unless_given};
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
    both('S', "search", Takes::Nothing),
];

const DPKG_QUERY: &[Opt] = &[
    both('l', "list", Takes::Nothing),
    both('S', "search", Takes::Nothing),
    both('W', "show", Takes::Nothing),
    both('f', "showformat", Takes::Value),
];

/// dpkg's options that name a command it runs.
const INVOKES: &[&str] = &["--pre-invoke", "--post-invoke", "--status-logger"];

fn query(args: &[Arg], options: &'static [Opt]) -> Behavior {
    match gnu(args, options) {
        Some(parsed)
            if ["list", "search", "show"]
                .iter()
                .any(|action| parsed.has(action)) =>
        {
            Behavior::complete()
        }
        Some(_) | None => unread_unless_given(args, INVOKES),
    }
}

/// `apt-cache` with a query and package names; a word with a `/` may name a package file, which
/// apt reads.
fn apt_cache(args: &[Arg]) -> Behavior {
    let query = args
        .first()
        .and_then(Arg::literal)
        .is_some_and(|word| matches!(word, "show" | "policy" | "depends"));
    let packages = args.iter().skip(1).all(|word| {
        word.literal()
            .is_some_and(|word| !word.is_empty() && !word.starts_with('-') && !word.contains('/'))
    });
    if query && packages {
        Behavior::complete()
    } else {
        unread_unless_given(args, &["-o", "--option", "-c", "--config-file"])
    }
}
