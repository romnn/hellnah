//! kubectl: its command path, whether a command only reads from the cluster, and whether it
//! prints a secret's data.
//!
//! The path is the verb after kubectl's global options, and for `auth`, `cluster-info`,
//! `config` and `rollout` the word after the verb.
//! Its operands and option values get the fallback's unknown effects, since `-f`, `cp` and
//! `--kubeconfig` name local files.
//! A call that may authenticate with a kubeconfig it chooses itself is opaque, since that
//! kubeconfig can make kubectl run a credential program.
//! So is one that names a kuberc, which can give any option a default.
//! The model does not read the command `exec` has a container run.
//! The other commands that start a container, such as `run`, are opaque where only a table of
//! their own would place their options, since their words may name a command too.

use std::sync::LazyLock;

use super::options::{Item, Opt, Parsed, Reading, Style, Syntax, Takes, both, long, parse, short};
use super::{Behavior, Child, fallback, leading_words, literal};
use crate::execution::{Arg, EffectKind, Recursion, Subcommand};
use crate::truth::Truth;

/// Returns the facts a kubectl command defines; whether a plugin prints a secret's data, the
/// model cannot tell.
pub(super) fn facts(subcommand: &[String]) -> &'static [&'static str] {
    match subcommand.first() {
        Some(verb)
            if is_plugin(
                verb,
                subcommand
                    .get(1)
                    .map(|word| Arg::Literal(word.clone()))
                    .as_ref(),
            ) =>
        {
            &[]
        }
        Some(_) | None => &["reads_secrets"],
    }
}

/// The subcommands of `kubectl create` and their aliases; another word after `create` may name a
/// plugin, as `kubectl create foo` runs `kubectl-create-foo`.
const CREATE: &str = "\
    clusterrole clusterrolebinding configmap cm cronjob cj deployment deploy ingress ing job \
    namespace ns poddisruptionbudget pdb priorityclass pc quota resourcequota role rolebinding \
    secret service svc serviceaccount sa token";

/// Returns whether a call is a plugin rather than one of kubectl's own commands, from its verb
/// and the word after it, if any.
fn is_plugin(verb: &str, next: Option<&Arg>) -> bool {
    if !COMMANDS.split_whitespace().any(|known| known == verb) {
        return true;
    }
    verb == "create"
        && next.is_some_and(|word| {
            word.literal().is_none_or(|word| {
                !word.starts_with('-') && !CREATE.split_whitespace().any(|known| known == word)
            })
        })
}

/// kubectl's own commands; any other verb is a plugin, a program on `PATH`.
const COMMANDS: &str = "\
    alpha annotate api-resources api-versions apply attach auth autoscale certificate \
    cluster-info completion config cordon cp create debug delete describe diff drain edit \
    events exec explain expose get help kuberc kustomize label logs options patch plugin \
    port-forward proxy replace rollout run scale set taint top uncordon version wait";

/// Returns kubectl's own commands.
pub(crate) fn verbs() -> impl Iterator<Item = &'static str> {
    COMMANDS.split_whitespace()
}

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

/// The options of a command without a table of its own that name the files it reads, which every
/// command that has them spells alike.
static FILES: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    command(&[
        both('f', "filename", Takes::Value),
        long("from-file", Takes::Value),
        both('k', "kustomize", Takes::Value),
        both('R', "recursive", Takes::Nothing),
    ])
});

static CP: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    command(&[
        both('c', "container", Takes::Value),
        long("no-preserve", Takes::Nothing),
        long("retries", Takes::Value),
    ])
});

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

static ROLLOUT_HISTORY: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    command(&[
        long("allow-missing-template-keys", Takes::Nothing),
        both('f', "filename", Takes::Value),
        both('k', "kustomize", Takes::Value),
        both('R', "recursive", Takes::Nothing),
        long("revision", Takes::Value),
        long("show-managed-fields", Takes::Nothing),
        long("template", Takes::Value),
    ])
});

static CLUSTER_INFO_DUMP: LazyLock<Vec<Opt>> = LazyLock::new(|| {
    command(&[
        both('A', "all-namespaces", Takes::Nothing),
        long("allow-missing-template-keys", Takes::Nothing),
        long("namespaces", Takes::Value),
        long("output-directory", Takes::Value),
        long("pod-running-timeout", Takes::Value),
        long("show-managed-fields", Takes::Nothing),
        long("template", Takes::Value),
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

/// Returns the options of a command, or `None` when the model has no table for it, where [`FILES`]
/// stands for them, so that its other options make the parse uncertain, though a short one may be
/// read as one of those.
fn table(verb: &str, second: Option<&str>) -> Option<&'static [Opt]> {
    Some(match (verb, second) {
        ("get", _) => &GET,
        ("config", Some("view")) => &CONFIG_VIEW,
        ("cp", _) => &CP,
        ("exec", _) => &EXEC,
        ("logs", _) => &LOGS,
        ("describe", _) => &DESCRIBE,
        ("top", _) => &TOP,
        ("events", _) => &EVENTS,
        ("version", _) => &VERSION,
        ("rollout", Some("status")) => &ROLLOUT_STATUS,
        ("rollout", Some("history")) => &ROLLOUT_HISTORY,
        ("cluster-info", Some("dump")) => &CLUSTER_INFO_DUMP,
        ("wait", _) => &WAIT,
        ("auth", Some("can-i")) => &AUTH_CAN_I,
        ("api-resources", _) => &API_RESOURCES,
        ("explain", _) => &EXPLAIN,
        _ => return None,
    })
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
///
/// A kuberc the call names can choose the kubeconfig, as a default for `--kubeconfig`.
const CREDENTIALS: &str = "a kubeconfig or kuberc the command names can run a credential program";

/// Why a call that may start a container is opaque where its options are not read.
const CONTAINER: &str = "kubectl may run a command in a container that the model does not read";

pub(super) fn behavior(args: &[Arg], assigned: &[String]) -> Behavior {
    let mut behavior = fallback(args);
    let before = globals(args);
    let operands: Vec<Arg> = before.operands().into_iter().cloned().collect();
    let verb = match operands.split_first() {
        // cobra looks for no command after `--`.
        Some((Arg::Literal(verb), rest)) if !before.uncertain() && !ended(&before) => {
            Some((verb.as_str(), rest))
        }
        Some(_) => None,
        None if before.uncertain() => None,
        None => {
            behavior.subcommand = Subcommand::Known(Vec::new());
            behavior.facts = vec![("reads_secrets", Truth::No)];
            return behavior;
        }
    };
    let Some((verb, rest)) = verb else {
        behavior.subcommand = Subcommand::Partial(Vec::new());
        behavior.facts = vec![("reads_secrets", Truth::Unknown)];
        behavior.children.push(Child::Opaque(CREDENTIALS));
        return behavior;
    };
    let plugin = is_plugin(verb, rest.first());
    if plugin {
        behavior.children.push(Child::Opaque("a kubectl plugin"));
    }
    let second = if matches!(verb, "auth" | "cluster-info" | "config" | "rollout") {
        second_word(rest)
    } else {
        None
    };
    let second = second.as_deref();
    behavior.subcommand = match (leading_words(&operands), second) {
        // Options between the verb and its subcommand end the leading words early.
        (Subcommand::Partial(words), Some(second)) if words.len() < 2 => {
            Subcommand::Partial(vec![verb.to_owned(), second.to_owned()])
        }
        (subcommand, _) => subcommand,
    };
    // cobra hands every option, before the verb and after it, to the command it chose.
    let own = table(verb, second);
    let parsed = parse(
        args,
        &Syntax {
            style: Style::Pflag,
            options: own.unwrap_or(&FILES),
            stop_at_operand: false,
        },
    );
    let certain = (!parsed.uncertain()).then_some(&parsed);
    let mut only_reads = only_reads(verb, second, certain);
    let mut secrets = reads_secrets(verb, second, certain);
    let kuberc = may_name_kuberc(args, assigned);
    // A kuberc can give an option the call leaves out a default, such as `--raw`, but cannot
    // undo one the call gives, and a kustomization may fetch and build what it names.
    let kustomizes = certain.is_some_and(|parsed| !parsed.values("kustomize").is_empty());
    if kuberc || kustomizes {
        only_reads = only_reads.and(Truth::Unknown);
    }
    if kuberc {
        secrets = secrets.or(Truth::Unknown);
    }
    behavior.facts = if plugin {
        Vec::new()
    } else {
        vec![("reads_secrets", secrets)]
    };
    behavior.other_changes = only_reads.not();
    behavior.unread = verb == "exec";
    // Each may be a directory, of which kubectl may read only some files.
    behavior = behavior.on_each(EffectKind::Read, files(verb, &parsed), &Recursion::Unknown);
    if let Some(parsed) = certain {
        // A command that only reads may still read the files its words name, as `-f` does.
        if only_reads == Truth::Yes {
            for effect in &mut behavior.effects {
                effect.kind = EffectKind::Read;
            }
        }
        if let Some((kind, output)) = profile(parsed) {
            behavior = behavior.on_each(kind, [&output], &Recursion::No);
        }
        // The discovery cache is bookkeeping, unless the call puts it elsewhere.
        behavior = behavior.on_each(
            EffectKind::Write,
            parsed.values("cache-dir"),
            &Recursion::Physical,
        );
    }
    // A kuberc can also give options that act locally, such as a profile's output file, on
    // every command; a plugin is opaque already.
    if !plugin
        && (kuberc || authenticates(verb, certain) && may_name_kubeconfig(args, certain, assigned))
    {
        behavior.children.push(Child::Opaque(CREDENTIALS));
    }
    // `run` and `debug` take the container's command after their operands, and every command that
    // starts one takes it after `--`.
    if certain.is_none()
        && (matches!(verb, "run" | "debug") || args.iter().any(|arg| arg.literal() == Some("--")))
    {
        behavior.children.push(Child::Opaque(CONTAINER));
    }
    // The dump writes below its directory, and since the cluster's answer names most of the
    // files, they may reach past it.
    if (verb, second) == ("cluster-info", Some("dump")) && dumps_files(certain) {
        let directory =
            certain.and_then(|parsed| parsed.values("output-directory").last().copied());
        behavior = behavior
            .on_each(EffectKind::Write, directory, &Recursion::Following)
            .on_each(EffectKind::Write, [&Arg::unknown()], &Recursion::No);
    }
    behavior.options = reading(parsed, own.is_some() && !plugin);
    behavior
}

/// Returns the local files and directories a call names for kubectl to read: not a manifest's
/// URL, nor a path in a pod, which `cp` takes as `POD:PATH`.
fn files<'a>(verb: &str, parsed: &'a Parsed) -> Vec<&'a Arg> {
    let lacks = |word: &Arg, mark: &str| word.literal().is_none_or(|text| !text.contains(mark));
    let mut files = parsed.values("from-file");
    let manifests = ["filename", "kustomize"]
        .iter()
        .flat_map(|option| parsed.values(option));
    files.extend(manifests.filter(|word| lacks(word, "://")));
    if verb == "cp" {
        // The verb comes first, then the source, and kubectl only writes the destination.
        let source = parsed.operands().get(1).copied();
        files.extend(source.filter(|word| lacks(word, ":")));
    }
    files
}

/// Returns how conditions read a call's options: as the model parsed them, where it has the
/// command's own table, as far as the parse is certain, and otherwise as raw words.
fn reading(parsed: Parsed, published: bool) -> Reading {
    if published {
        Reading::Known(vec![parsed])
    } else {
        Reading::Raw
    }
}

/// Reads the global options up to the first operand, which names the command.
fn globals(args: &[Arg]) -> Parsed {
    parse(
        args,
        &Syntax {
            style: Style::Pflag,
            options: GLOBAL,
            stop_at_operand: true,
        },
    )
}

/// Returns whether `--` comes before the first operand of a parse.
fn ended(parsed: &Parsed) -> bool {
    parsed
        .items
        .iter()
        .find(|item| !matches!(item, Item::Flag { .. }))
        .is_some_and(|item| matches!(item, Item::EndOfOptions))
}

/// Returns whether `cluster-info dump` writes files: unless the last `--output-directory` is
/// empty or `-`, which print them instead, or none is given.
///
/// Returns what `--profile` does: write the profile, to `profile.pprof` unless
/// `--profile-output` names another file, or maybe nothing, for a profile of unknown name that
/// may be `none`.
fn profile(parsed: &Parsed) -> Option<(EffectKind, Arg)> {
    let profile = parsed.values("profile").last().copied()?;
    if profile.literal() == Some("none") {
        return None;
    }
    let output = parsed
        .values("profile-output")
        .last()
        .map_or_else(|| literal("profile.pprof"), |output| (*output).clone());
    let kind = if profile.literal().is_some() {
        EffectKind::Write
    } else {
        EffectKind::Unknown
    };
    Some((kind, output))
}

/// An uncertain parse may hide one.
fn dumps_files(certain: Option<&Parsed>) -> bool {
    certain.is_none_or(|parsed| {
        parsed
            .values("output-directory")
            .last()
            .is_some_and(|directory| !matches!(directory.literal(), Some("" | "-")))
    })
}

/// Returns whether the call may name a kuberc: with `KUBERC` set for it, or in the first word
/// before `--` that is `--kuberc`, with a next word that is not empty, or that holds
/// `--kuberc=`, with text between its first and second `=`.
///
/// kubectl finds the kuberc by this scan of the raw words before it parses its options, so a
/// value such as `-l a=--kuberc=x` names one too.
/// A word whose text is unknown may be either, or `--`.
/// A word that names an empty kuberc makes kubectl fail or load the user's own.
fn may_name_kuberc(args: &[Arg], assigned: &[String]) -> bool {
    if assigned.iter().any(|name| name == "KUBERC") {
        return true;
    }
    let mut words = args.iter();
    while let Some(arg) = words.next() {
        let word = match arg {
            Arg::Literal(word) => word,
            Arg::Pipe(_) => continue,
            Arg::Unknown { .. } | Arg::Below { .. } => return true,
        };
        if word == "--" {
            return false;
        }
        if word == "--kuberc" {
            return words.next().is_some_and(|path| path.literal() != Some(""));
        }
        if word.contains("--kuberc=") {
            return word.split('=').nth(1).is_some_and(|path| !path.is_empty());
        }
    }
    false
}

/// Returns the word after the verb that names its subcommand, past the global options before
/// it and short of a `--`, after which cobra looks for none, or `None` when there is no such
/// word or it is uncertain which word it is.
fn second_word(rest: &[Arg]) -> Option<String> {
    let parsed = globals(rest);
    if parsed.uncertain() {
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
/// kubectl takes no abbreviated options, so an uncertain parse hides a `--kubeconfig` only where a
/// word starts with it or is of unknown text.
fn may_name_kubeconfig(args: &[Arg], certain: Option<&Parsed>, assigned: &[String]) -> bool {
    let given = match certain {
        Some(parsed) => parsed
            .values("kubeconfig")
            .last()
            .is_some_and(|path| path.literal() != Some("")),
        None => args.iter().any(|arg| match arg {
            Arg::Literal(word) => word.starts_with("--kubeconfig"),
            Arg::Pipe(_) => false,
            Arg::Unknown { .. } | Arg::Below { .. } => true,
        }),
    };
    given || assigned.iter().any(|name| name == "KUBECONFIG")
}

/// Returns whether a command only reads from the cluster: one of a fixed list, where `get`
/// with `--raw` can send any request, and whose options are read with certainty, since an
/// option the parse cannot place may write, as `--profile` does.
fn only_reads(verb: &str, second: Option<&str>, certain: Option<&Parsed>) -> Truth {
    let among = |names: &[&str]| {
        second.map_or(Truth::Unknown, |word| {
            Truth::from_bool(names.contains(&word))
        })
    };
    let listed = match verb {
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
    };
    if certain.is_some() {
        listed
    } else {
        listed.and(Truth::Unknown)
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
