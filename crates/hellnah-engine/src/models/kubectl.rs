//! kubectl: its command path, whether a command only reads from the cluster, and whether it
//! prints a secret's data.
//!
//! The path is the verb after kubectl's global options, and for `auth`, `config` and
//! `rollout` the word after the verb.
//! Its operands and option values get the fallback's unknown effects, since `-f`, `cp` and
//! `--kubeconfig` name local files.

use std::sync::LazyLock;

use super::options::{Opt, Parsed, Style, Syntax, Takes, both, long, parse, short};
use super::{Behavior, Child, fallback, leading_words};
use crate::execution::{Arg, Subcommand};
use crate::truth::Truth;

/// Returns the facts a kubectl command defines.
pub(super) fn facts(_subcommand: &[String]) -> &'static [&'static str] {
    &["read_only", "reads_secrets"]
}

/// kubectl's own commands; any other verb is a plugin, a program on `PATH`.
const COMMANDS: &str = "\
    alpha annotate api-resources api-versions apply attach auth autoscale certificate \
    cluster-info completion config cordon cp create debug delete describe diff drain edit \
    events exec explain expose get help kuberc kustomize label logs options patch plugin \
    port-forward proxy replace rollout run scale set taint top uncordon version wait";

/// The options of every command, from `kubectl options`.
///
/// The selector and output options of most commands are here too: cobra reads any option
/// before the verb as taking a value, so they work there.
const GLOBAL: &[Opt] = &[
    long("as", Takes::Value),
    long("as-group", Takes::Value),
    long("as-uid", Takes::Value),
    long("as-user-extra", Takes::Value),
    long("cache-dir", Takes::Value),
    long("certificate-authority", Takes::Value),
    long("client-certificate", Takes::Value),
    long("client-key", Takes::Value),
    long("cluster", Takes::Value),
    long("context", Takes::Value),
    long("disable-compression", Takes::Nothing),
    long("insecure-skip-tls-verify", Takes::Nothing),
    long("kubeconfig", Takes::Value),
    long("kuberc", Takes::Value),
    long("log-flush-frequency", Takes::Value),
    long("match-server-version", Takes::Nothing),
    both('n', "namespace", Takes::Value),
    long("password", Takes::Value),
    long("profile", Takes::Value),
    long("profile-output", Takes::Value),
    long("proxy-url", Takes::Value),
    long("request-timeout", Takes::Value),
    both('s', "server", Takes::Value),
    long("tls-server-name", Takes::Value),
    long("token", Takes::Value),
    long("user", Takes::Value),
    long("username", Takes::Value),
    both('v', "v", Takes::Value),
    long("vmodule", Takes::Value),
    long("warnings-as-errors", Takes::Nothing),
    both('l', "selector", Takes::Value),
    both('o', "output", Takes::Value),
];

/// The options of `kubectl get`, from its help, with the global ones.
static GET: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    let local = [
        both('A', "all-namespaces", Takes::Nothing),
        long("allow-missing-template-keys", Takes::Nothing),
        long("chunk-size", Takes::Value),
        long("field-selector", Takes::Value),
        both('f', "filename", Takes::Value),
        long("ignore-not-found", Takes::Nothing),
        both('k', "kustomize", Takes::Value),
        both('L', "label-columns", Takes::Value),
        long("no-headers", Takes::Nothing),
        long("output-watch-events", Takes::Nothing),
        long("raw", Takes::Value),
        both('R', "recursive", Takes::Nothing),
        long("server-print", Takes::Nothing),
        long("show-kind", Takes::Nothing),
        long("show-labels", Takes::Nothing),
        long("show-managed-fields", Takes::Nothing),
        long("sort-by", Takes::Value),
        long("subresource", Takes::Value),
        long("template", Takes::Value),
        both('w', "watch", Takes::Nothing),
        long("watch-only", Takes::Nothing),
        short('h', Takes::Nothing),
        long("help", Takes::Nothing),
    ];
    [GLOBAL, &local].concat()
});

/// The options of `kubectl config view`, from its help, with the global ones.
static CONFIG_VIEW: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    let local = [
        long("allow-missing-template-keys", Takes::Nothing),
        long("flatten", Takes::Nothing),
        long("merge", Takes::Nothing),
        long("minify", Takes::Nothing),
        long("raw", Takes::Nothing),
        long("show-managed-fields", Takes::Nothing),
        long("template", Takes::Value),
        short('h', Takes::Nothing),
        long("help", Takes::Nothing),
    ];
    [GLOBAL, &local].concat()
});

/// Reads a command's options, before its verb and after it, as cobra takes both, or returns
/// `None` when the reading is uncertain.
fn command_options(rest: &[Arg], options: &'static [Opt]) -> Option<Parsed> {
    let parsed = parse(
        rest,
        &Syntax {
            style: Style::Pflag,
            options,
            stop_at_operand: false,
        },
    );
    (!parsed.uncertain).then_some(parsed)
}

/// Returns the path `kubectl get --raw` requests, unless the last `--raw` is empty, which
/// leaves the ordinary output.
fn raw_path(parsed: &Parsed) -> Option<&Arg> {
    parsed
        .values("raw")
        .last()
        .copied()
        .filter(|path| path.literal() != Some(""))
}

/// Returns whether the command may name a kubeconfig, which can run a credential program: a
/// `--kubeconfig` with a value that is not empty, or a word whose text may be one, before `--`,
/// after which the words are a remote command's.
///
/// The user's own kubeconfig can run one too, but that one is theirs.
fn names_kubeconfig(args: &[Arg]) -> bool {
    let flag = "--kubeconfig";
    let mut words = args
        .iter()
        .take_while(|arg| arg.literal() != Some("--"))
        .peekable();
    while let Some(arg) = words.next() {
        let names = match arg {
            Arg::Literal(word) if word == flag => {
                words.peek().is_none_or(|value| value.literal() != Some(""))
            }
            Arg::Literal(word) => word
                .strip_prefix("--kubeconfig=")
                .is_some_and(|value| !value.is_empty()),
            Arg::Unknown { prefix, .. } => {
                flag.starts_with(prefix.as_str()) || prefix.starts_with(flag)
            }
            Arg::Below { .. } | Arg::Pipe(_) => false,
        };
        if names {
            return true;
        }
    }
    false
}

pub(super) fn behavior(args: &[Arg]) -> Behavior {
    let mut behavior = fallback(args);
    if names_kubeconfig(args) {
        behavior.children.push(Child::Opaque(
            "a kubeconfig the command names can run a program",
        ));
    }
    let before = parse(
        args,
        &Syntax {
            style: Style::Pflag,
            options: GLOBAL,
            stop_at_operand: true,
        },
    );
    let operands: Vec<Arg> = before.operands().into_iter().cloned().collect();
    let verb = match operands.split_first() {
        Some((Arg::Literal(verb), rest)) if !before.uncertain => Some((verb.as_str(), rest)),
        Some(_) => None,
        None if before.uncertain => None,
        None => {
            behavior.subcommand = Subcommand::Known(Vec::new());
            behavior.facts = vec![("read_only", Truth::No), ("reads_secrets", Truth::No)];
            return behavior;
        }
    };
    let Some((verb, rest)) = verb else {
        behavior.subcommand = Subcommand::Partial(Vec::new());
        behavior.facts = vec![
            ("read_only", Truth::Unknown),
            ("reads_secrets", Truth::Unknown),
        ];
        return behavior;
    };
    behavior.subcommand = leading_words(&operands);
    if !COMMANDS.split_whitespace().any(|known| known == verb) {
        behavior.children.push(Child::Opaque("a kubectl plugin"));
    }
    let second = match rest.first() {
        Some(Arg::Literal(word)) if !word.starts_with('-') => Some(word.as_str()),
        _ => None,
    };
    behavior.facts = vec![
        ("read_only", read_only(verb, second, args)),
        ("reads_secrets", reads_secrets(verb, second, args)),
    ];
    behavior
}

/// Returns whether a command only reads from the cluster: one of a fixed list, where `get`
/// with `--raw` can send any request.
fn read_only(verb: &str, second: Option<&str>, args: &[Arg]) -> Truth {
    let among = |names: &[&str]| {
        second.map_or(Truth::Unknown, |word| {
            Truth::from_bool(names.contains(&word))
        })
    };
    match verb {
        "get" => {
            command_options(args, GET.as_slice()).map_or(Truth::Unknown, |parsed| {
                match parsed.values("raw").last().map(|path| path.literal()) {
                    None | Some(Some("")) => Truth::Yes,
                    Some(Some(_)) => Truth::No,
                    Some(None) => Truth::Unknown,
                }
            })
        }
        "describe" | "logs" | "top" | "events" | "explain" | "api-resources" | "api-versions"
        | "version" | "cluster-info" | "wait" => Truth::Yes,
        "auth" => among(&["can-i", "whoami"]),
        "config" => among(&["view", "get-contexts", "current-context"]),
        "rollout" => among(&["status", "history"]),
        _ => Truth::No,
    }
}

/// Returns whether a command prints a secret's data: `get` of secrets, or a `--raw` path to
/// them, in an output that shows the data.
///
/// `describe secret` prints only the size of each key, while `config view` prints the
/// credentials in the kubeconfig with `--raw` or `--flatten`, which skip their redaction.
fn reads_secrets(verb: &str, second: Option<&str>, args: &[Arg]) -> Truth {
    match (verb, second) {
        ("get", _) => {}
        ("config", Some("view")) => {
            return command_options(args, CONFIG_VIEW.as_slice())
                .map_or(Truth::Unknown, |parsed| {
                    Truth::from_bool(parsed.has("raw") || parsed.has("flatten"))
                });
        }
        ("config", None) => return Truth::Unknown,
        _ => return Truth::No,
    }
    let Some(parsed) = command_options(args, GET.as_slice()) else {
        return Truth::Unknown;
    };
    if let Some(path) = raw_path(&parsed) {
        return path.literal().map_or(Truth::Unknown, |path| {
            Truth::from_bool(path.contains("secrets"))
        });
    }
    // A file or kustomization may name secrets.
    let resources = if parsed.values("filename").is_empty() && parsed.values("kustomize").is_empty()
    {
        Truth::any(parsed.operands().into_iter().map(names_secrets))
    } else {
        Truth::Unknown
    };
    // The table, `wide` and `name` outputs show no data, and `--template` implies a template.
    let output = match parsed.values("output").last() {
        Some(format) => format.literal().map_or(Truth::Unknown, |format| {
            Truth::from_bool(!matches!(format, "wide" | "name"))
        }),
        None => Truth::from_bool(!parsed.values("template").is_empty()),
    };
    resources.and(output)
}

/// Returns whether an operand names secrets: `secret`, `secrets`, with a version or group, as
/// a list such as `secret,configmap`, or as `secret/NAME`.
fn names_secrets(operand: &Arg) -> Truth {
    let Some(text) = operand.literal() else {
        return Truth::Unknown;
    };
    Truth::from_bool(text.split(',').any(|resource| {
        let kind = resource.split('/').next().unwrap_or_default();
        let kind = kind
            .split('.')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        kind == "secret" || kind == "secrets"
    }))
}
