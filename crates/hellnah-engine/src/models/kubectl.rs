//! kubectl: its command path, whether a command only reads from the cluster, and whether it
//! prints a secret's data.
//!
//! The path is the verb after kubectl's global options, and for `auth`, `config` and
//! `rollout` the word after the verb.
//! Its operands and option values get the fallback's unknown effects, since `-f`, `cp` and
//! `--kubeconfig` name local files.
//! A call that may authenticate with a kubeconfig it chooses itself is opaque, since that
//! kubeconfig can make kubectl run a credential program.

use std::sync::LazyLock;

use super::options::{Item, Opt, Parsed, Style, Syntax, Takes, both, long, parse, short};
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
/// Every command that has them takes a value with each, and kubectl rejects an option its
/// command lacks before it loads a kubeconfig, so they read a command without a table of its
/// own right too.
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

/// Returns a command's table: the global options, `-h`, `--help` and the command's own, as its
/// help lists them.
fn command(local: &[Opt]) -> Vec<Opt> {
    let help = [short('h', Takes::Nothing), long("help", Takes::Nothing)];
    [GLOBAL, &help, local].concat()
}

static GET: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    command(&[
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
    ])
});

static CONFIG_VIEW: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    command(&[
        long("allow-missing-template-keys", Takes::Nothing),
        long("flatten", Takes::Nothing),
        long("merge", Takes::Nothing),
        long("minify", Takes::Nothing),
        long("raw", Takes::Nothing),
        long("show-managed-fields", Takes::Nothing),
        long("template", Takes::Value),
    ])
});

/// With these, `--` is known to start the remote command, whose options are not kubectl's.
static EXEC: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    command(&[
        both('c', "container", Takes::Value),
        both('f', "filename", Takes::Value),
        long("pod-running-timeout", Takes::Value),
        both('q', "quiet", Takes::Nothing),
        both('i', "stdin", Takes::Nothing),
        both('t', "tty", Takes::Nothing),
    ])
});

static LOGS: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    command(&[
        long("all-containers", Takes::Nothing),
        long("all-pods", Takes::Nothing),
        both('c', "container", Takes::Value),
        both('f', "follow", Takes::Nothing),
        long("ignore-errors", Takes::Nothing),
        long("insecure-skip-tls-verify-backend", Takes::Nothing),
        long("limit-bytes", Takes::Value),
        long("max-log-requests", Takes::Value),
        long("pod-running-timeout", Takes::Value),
        long("prefix", Takes::Nothing),
        both('p', "previous", Takes::Nothing),
        long("since", Takes::Value),
        long("since-time", Takes::Value),
        long("tail", Takes::Value),
        long("timestamps", Takes::Nothing),
    ])
});

static DESCRIBE: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    command(&[
        both('A', "all-namespaces", Takes::Nothing),
        long("chunk-size", Takes::Value),
        both('f', "filename", Takes::Value),
        both('k', "kustomize", Takes::Value),
        both('R', "recursive", Takes::Nothing),
        long("show-events", Takes::Nothing),
    ])
});

/// The options of `top pod` and `top node` together, which agree on every value they take,
/// while kubectl rejects one its command lacks before it loads a kubeconfig.
static TOP: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    command(&[
        both('A', "all-namespaces", Takes::Nothing),
        long("containers", Takes::Nothing),
        long("field-selector", Takes::Value),
        long("no-headers", Takes::Nothing),
        long("show-capacity", Takes::Nothing),
        long("show-swap", Takes::Nothing),
        long("sort-by", Takes::Value),
        long("sum", Takes::Nothing),
        long("use-protocol-buffers", Takes::Nothing),
    ])
});

static EVENTS: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    command(&[
        both('A', "all-namespaces", Takes::Nothing),
        long("allow-missing-template-keys", Takes::Nothing),
        long("chunk-size", Takes::Value),
        long("for", Takes::Value),
        long("no-headers", Takes::Nothing),
        long("show-managed-fields", Takes::Nothing),
        long("template", Takes::Value),
        long("types", Takes::Value),
        both('w', "watch", Takes::Nothing),
    ])
});

static VERSION: LazyLock<Vec<Opt>> = LazyLock::new(|| command(&[long("client", Takes::Nothing)]));

static ROLLOUT_STATUS: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    command(&[
        both('f', "filename", Takes::Value),
        both('k', "kustomize", Takes::Value),
        both('R', "recursive", Takes::Nothing),
        long("revision", Takes::Value),
        long("timeout", Takes::Value),
        both('w', "watch", Takes::Nothing),
    ])
});

static WAIT: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    command(&[
        long("all", Takes::Nothing),
        both('A', "all-namespaces", Takes::Nothing),
        long("allow-missing-template-keys", Takes::Nothing),
        long("field-selector", Takes::Value),
        both('f', "filename", Takes::Value),
        long("for", Takes::Value),
        long("local", Takes::Nothing),
        both('R', "recursive", Takes::Nothing),
        long("show-managed-fields", Takes::Nothing),
        long("template", Takes::Value),
        long("timeout", Takes::Value),
    ])
});

static AUTH_CAN_I: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    command(&[
        both('A', "all-namespaces", Takes::Nothing),
        long("list", Takes::Nothing),
        long("no-headers", Takes::Nothing),
        both('q', "quiet", Takes::Nothing),
        long("subresource", Takes::Value),
    ])
});

static API_RESOURCES: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    command(&[
        long("api-group", Takes::Value),
        long("cached", Takes::Nothing),
        long("categories", Takes::Value),
        long("namespaced", Takes::Nothing),
        long("no-headers", Takes::Nothing),
        long("show-managed-fields", Takes::Nothing),
        long("sort-by", Takes::Value),
        long("verbs", Takes::Value),
    ])
});

static EXPLAIN: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    command(&[
        long("api-version", Takes::Value),
        long("max-depth", Takes::Value),
        both('R', "recursive", Takes::Nothing),
    ])
});

/// Returns the options of a command, which only the global ones stand for when the model has
/// no table for it, so that its own options make the parse uncertain.
fn table(verb: &str, second: Option<&str>) -> &'static [Opt] {
    match (verb, second) {
        ("get", _) => &GET,
        ("config", Some("view")) => &CONFIG_VIEW,
        ("exec", _) => &EXEC,
        ("logs", _) => &LOGS,
        ("describe", _) => &DESCRIBE,
        ("top", _) => &TOP,
        ("events", _) => &EVENTS,
        ("version", _) => &VERSION,
        ("rollout", Some("status")) => &ROLLOUT_STATUS,
        ("wait", _) => &WAIT,
        ("auth", Some("can-i")) => &AUTH_CAN_I,
        ("api-resources", _) => &API_RESOURCES,
        ("explain", _) => &EXPLAIN,
        _ => GLOBAL,
    }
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

/// Why a call that may load a kubeconfig of its own choosing is opaque: the kubeconfig's user
/// entry can name an exec credential plugin, which kubectl runs to authenticate.
const CREDENTIALS: &str = "a kubeconfig the command names can run a credential program";

pub(super) fn behavior(args: &[Arg], assigned: &[String]) -> Behavior {
    let mut behavior = fallback(args);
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
        behavior.children.push(Child::Opaque(CREDENTIALS));
        return behavior;
    };
    behavior.subcommand = leading_words(&operands);
    if !COMMANDS.split_whitespace().any(|known| known == verb) {
        behavior.children.push(Child::Opaque("a kubectl plugin"));
    }
    let second = second_word(rest);
    let second = second.as_deref();
    // cobra hands every option, before the verb and after it, to the command it chose.
    let parsed = parse(
        args,
        &Syntax {
            style: Style::Pflag,
            options: table(verb, second),
            stop_at_operand: false,
        },
    );
    let certain = (!parsed.uncertain).then_some(&parsed);
    behavior.facts = vec![
        ("read_only", read_only(verb, second, certain)),
        ("reads_secrets", reads_secrets(verb, second, certain)),
    ];
    if authenticates(verb, certain) && may_name_kubeconfig(certain, assigned) {
        behavior.children.push(Child::Opaque(CREDENTIALS));
    }
    behavior
}

/// Returns the word after the verb that names its subcommand, past the global options before
/// it and short of a `--`, after which cobra looks for none, or `None` when there is no such
/// word or it is uncertain which word it is.
fn second_word(rest: &[Arg]) -> Option<String> {
    let parsed = parse(
        rest,
        &Syntax {
            style: Style::Pflag,
            options: GLOBAL,
            stop_at_operand: true,
        },
    );
    if parsed.uncertain {
        return None;
    }
    match parsed
        .items
        .iter()
        .find(|item| !matches!(item, Item::Flag { .. }))?
    {
        Item::Operand(Arg::Literal(word)) => Some(word.clone()),
        Item::Operand(_) | Item::Flag { .. } | Item::EndOfOptions => None,
    }
}

/// Returns whether a command may authenticate to a cluster: any but those that only work on
/// local files or print help, and `version --client`.
fn authenticates(verb: &str, certain: Option<&Parsed>) -> bool {
    match verb {
        "completion" | "config" | "help" | "kustomize" | "options" | "plugin" => false,
        "version" => !certain.is_some_and(|parsed| parsed.has("client")),
        _ => true,
    }
}

/// Returns whether the call may choose its kubeconfig: with a `--kubeconfig` that is not empty
/// or whose text is unknown, or with `KUBECONFIG` set for it when the option leaves the choice
/// to the environment.
///
/// The default kubeconfig is the user's own, and so is one the shell started with.
/// An uncertain parse may hide a `--kubeconfig`.
fn may_name_kubeconfig(certain: Option<&Parsed>, assigned: &[String]) -> bool {
    let Some(parsed) = certain else {
        return true;
    };
    match parsed
        .values("kubeconfig")
        .last()
        .map(|path| path.literal())
    {
        None | Some(Some("")) => assigned.iter().any(|name| name == "KUBECONFIG"),
        Some(_) => true,
    }
}

/// Returns whether a command only reads from the cluster: one of a fixed list, where `get`
/// with `--raw` can send any request.
fn read_only(verb: &str, second: Option<&str>, certain: Option<&Parsed>) -> Truth {
    let among = |names: &[&str]| {
        second.map_or(Truth::Unknown, |word| {
            Truth::from_bool(names.contains(&word))
        })
    };
    match verb {
        "get" => certain.map_or(Truth::Unknown, |parsed| {
            match parsed.values("raw").last().map(|path| path.literal()) {
                None | Some(Some("")) => Truth::Yes,
                Some(Some(_)) => Truth::No,
                Some(None) => Truth::Unknown,
            }
        }),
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
fn reads_secrets(verb: &str, second: Option<&str>, certain: Option<&Parsed>) -> Truth {
    match (verb, second) {
        ("get", _) => {}
        ("config", Some("view")) => {
            return certain.map_or(Truth::Unknown, |parsed| {
                Truth::from_bool(parsed.has("raw") || parsed.has("flatten"))
            });
        }
        ("config", None) => return Truth::Unknown,
        _ => return Truth::No,
    }
    let Some(parsed) = certain else {
        return Truth::Unknown;
    };
    if let Some(path) = raw_path(parsed) {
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
