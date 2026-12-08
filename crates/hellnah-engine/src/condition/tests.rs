//! Conditions checked, and evaluated against what the walk makes of real commands.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use googletest::prelude::*;
use indoc::indoc;

use super::names::Instead;
use super::{Condition, ConditionError, Subject, View};
use crate::execution::{EffectKind, Execution, Run};
use crate::fs::{Changes, Entry, Filesystem, FsView};
use crate::path::{AbsPath, Place};
use crate::policy::{Evaluator, Locations, Named, Policy, World};
use crate::request::Dialect;
use crate::truth::Truth;

const POLICY: &str = indoc! {r#"
    [fixture]
    paths = ["/w/.env", "/w/README.md"]
"#};

/// The subject `command = "<program> <subcommand…>"`.
fn command(words: &str) -> Subject {
    let mut words = words.split(' ').map(str::to_owned);
    let program = words.next().unwrap_or_default();
    Subject::Commands(vec![Named {
        program,
        subcommand: words.collect(),
    }])
}

fn lets(entries: &[(&str, &[&str])]) -> BTreeMap<String, Vec<String>> {
    entries
        .iter()
        .map(|(name, values)| {
            (
                (*name).to_owned(),
                values.iter().map(|&value| value.to_owned()).collect(),
            )
        })
        .collect()
}

/// Returns why a condition does not load for a subject.
fn refused(source: &str, subject: &Subject) -> ConditionError {
    match Condition::compile(source, subject, &lets(&[("near", &["workspace"])])) {
        Ok(_) => ConditionError {
            line: 0,
            column: 0,
            message: format!("{source:?} loaded"),
        },
        Err(err) => err,
    }
}

/// Returns every run the walk makes of a bash command in the examples' world.
fn runs(command: &str) -> Vec<Run> {
    runs_in(&Policy::parse(POLICY).unwrap(), command)
}

/// Returns every run the walk makes of a bash command in the examples' world of a policy.
fn runs_in(policy: &Policy, command: &str) -> Vec<Run> {
    let world = World::example(policy);
    let locations = Locations::new(policy, &world.context, &world.filesystem);
    let mut evaluator = Evaluator::new(policy, &locations, None).traced();
    let cwd = AbsPath::parse("/w").map_or(Place::Unknown, Place::Exact);
    crate::shell::analyze(
        command,
        &Dialect::Bash,
        &cwd,
        &world.context,
        &world.filesystem,
        &mut evaluator,
        &std::rc::Rc::default(),
    );
    evaluator
        .trace
        .into_iter()
        .flatten()
        .filter_map(|traced| match traced.execution {
            Execution::Run(run) => Some(*run),
            Execution::Opaque { .. } => None,
        })
        .collect()
}

/// Evaluates a condition on the first run of the subject's program, or for `"*"` of the
/// command's last program, that a bash command makes.
fn truth(
    source: &str,
    subject_words: &str,
    lists: &BTreeMap<String, Vec<String>>,
    shell: &str,
) -> std::result::Result<Truth, String> {
    truth_in(POLICY, source, subject_words, lists, shell)
}

/// Evaluates a condition as [`truth`] does, in the examples' world of a policy.
fn truth_in(
    policy: &str,
    source: &str,
    subject_words: &str,
    lists: &BTreeMap<String, Vec<String>>,
    shell: &str,
) -> std::result::Result<Truth, String> {
    let subject = if subject_words == "*" {
        Subject::Every
    } else {
        command(subject_words)
    };
    let condition = Condition::compile(source, &subject, lists).map_err(|err| err.message)?;
    let policy = Policy::parse(policy).map_err(|err| err.to_string())?;
    let program = subject_words.split(' ').next().unwrap_or_default();
    let mut found = runs_in(&policy, shell).into_iter().filter(|run| {
        run.program
            .as_ref()
            .is_some_and(|actual| program == "*" || actual.name == program)
    });
    let run = if program == "*" {
        found.next_back()
    } else {
        found.next()
    }
    .ok_or_else(|| format!("no run of {program} in {shell:?}"))?;
    let named = match &subject {
        Subject::Commands(commands) => commands.first(),
        Subject::Every | Subject::Access(_) => None,
    };
    let changes = crate::fs::Changes::default();
    let work = std::cell::Cell::new(0);
    let trace = crate::fs::Trace::default();
    let fs = crate::fs::FsView {
        fs: &crate::fs::Fixture::default(),
        changes: &changes,
        work: &work,
        trace: &trace,
    };
    condition.evaluate(&View::Run {
        run: &run,
        named,
        surely: true,
        policy: &policy,
        fs: &fs,
    })
}

/// Names, predicates, constructs and types the subset leaves out fail to load with a message
/// that says what to write instead.
#[gtest]
fn conditions_outside_the_subset_do_not_load() {
    let push = command("git push");
    for (source, subject, problem) in [
        (
            "git.forced",
            &push,
            "does not provide `git.forced`; it provides dynamic_code, args, flags, read_only, \
             git.config, git.env, git.checkout, git.rebasing, git.force, git.pushed, git.deleted, \
             git.remote_default, git.pinned_lease, git.repo",
        ),
        (
            "git.force",
            &command("git status"),
            "`git status` does not provide `git.force`",
        ),
        (
            "read_only",
            &command("tailscale"),
            "`tailscale` has no model; use `command = \"*\"`",
        ),
        (
            "git.read_only",
            &push,
            "does not provide `git.read_only`; it provides dynamic_code, args, flags, read_only,",
        ),
        (
            "git.force",
            &Subject::Every,
            "name them in the rule's `command`",
        ),
        ("nonsense", &push, "knows no name `nonsense`"),
        (
            "has(git.force)",
            &push,
            "`has()` is not part of a condition",
        ),
        (
            "args[0] == \"x\"",
            &push,
            "indexing is not part of a condition",
        ),
        ("git.force ? true : false", &push, "instead of `?:`"),
        ("\"a\" + \"b\" == \"ab\"", &push, "arithmetic"),
        ("args", &push, "it must be true or false"),
        (
            "args == \"--force\"",
            &push,
            "this is a string, where a list of strings belongs",
        ),
        (
            "args.exists(a, a.matches(\"(\"))",
            &push,
            "the pattern does not compile",
        ),
        (
            "args.map(a, a).exists(a, a == \"x\")",
            &push,
            "only `all` and `exists`",
        ),
        ("inside(workspace)", &push, "use it in an `access` rule"),
        (
            "flag(\"-f\")",
            &Subject::Access(vec![EffectKind::Read]),
            "an `access` rule is about a path",
        ),
        (
            "args.exists(git, git.force)",
            &push,
            "`git` is a string, which has no fields",
        ),
        ("args.exists(a, flag(a))", &push, "changes with the list"),
        (
            "git.config == []",
            &command("gh pr merge"),
            "`gh pr merge` does not provide `git.config`; it provides dynamic_code, args, flags, \
             read_only, gh.repo",
        ),
        (
            "inside(near)",
            &Subject::Access(vec![EffectKind::Read]),
            "must start with `/`, `~` or `**`",
        ),
    ] {
        expect_that!(
            refused(source, subject).message,
            contains_substring(problem),
            "{source}"
        );
    }
}

/// A retired name fails to load with what a rule on its subject writes instead: only the
/// conditions the subject loads, or else each condition with a command it loads on.
#[gtest]
fn retired_names_suggest_what_the_subject_loads() {
    let access = Subject::Access(vec![EffectKind::Read]);
    let unmodeled = Subject::Commands(vec![
        Named {
            program: "gh".to_owned(),
            subcommand: vec!["api".to_owned()],
        },
        Named {
            program: "tailscale".to_owned(),
            subcommand: Vec::new(),
        },
    ]);
    for (source, subject, replacement) in [
        // A subject that loads the replacement
        (
            "gh.delete_branch",
            &command("gh pr merge"),
            r#"write `flag("--delete-branch")`"#,
        ),
        (
            "gh.watch",
            &command("gh pr checks"),
            r#"write `flag("--watch")`, or `command = "gh run watch"`"#,
        ),
        (
            "git.interactive",
            &command("git add"),
            r#"write `flag("--interactive", "--patch")`"#,
        ),
        (
            "git.abort",
            &command("git rebase"),
            r#"write `flag("--abort")`"#,
        ),
        (
            "git.unpinned_lease",
            &command("git push"),
            "write `git.force && !git.pinned_lease`",
        ),
        (
            "git.sets_identity",
            &command("git commit"),
            r#"write `"user.name" in git.config || git.env.exists(v, v.startsWith("GIT_AUTHOR_"))`, or `flag("--author")`"#,
        ),
        ("gh.read_only", &command("gh api"), "write `read_only`"),
        ("kubectl.read_only", &Subject::Every, "write `read_only`"),
        (
            "repo.checkout",
            &command("git commit"),
            "write `git.checkout`",
        ),
        (
            "repo.rebasing",
            &command("git checkout"),
            "write `git.rebasing`",
        ),
        // Of two replacements, only the one the subject loads
        ("repo.name", &command("git push"), "write `git.repo`"),
        ("repo.name", &command("gh pr merge 7"), "write `gh.repo`"),
        // A subject that loads no replacement, which a message points elsewhere
        (
            "git.unpinned_lease",
            &command("git clean"),
            r#"write `git.force && !git.pinned_lease`, which loads on `command = "git push"`"#,
        ),
        (
            "gh.read_only",
            &unmodeled,
            r#"write `read_only`, which loads on `command = "*"`"#,
        ),
        (
            "gh.read_only",
            &access,
            r#"write `read_only`, which loads on `command = "*"`"#,
        ),
        (
            "repo.checkout",
            &command("git clone"),
            r#"write `git.checkout`, which loads on `command = "git status"`"#,
        ),
        (
            "repo.name",
            &command("git"),
            r#"write `git.repo`, which loads on `command = "git push"`, or `gh.repo`, which loads on `command = "gh pr merge"`"#,
        ),
        (
            "gh.watch",
            &access,
            r#"write `flag("--watch")`, which loads on `command = "gh pr checks"`, or `command = "gh run watch"`"#,
        ),
        // A replacement that is a rule of its own, whatever the subject
        (
            "tmux.kills_default_server",
            &command("tmux"),
            r#"write `command = "tmux kill-server"` with `when = 'value("-L") in ["", "default"] && value("-S") == ""'`"#,
        ),
    ] {
        expect_that!(
            refused(source, subject).message,
            eq(&format!("`{source}` is retired; {replacement}")),
            "{source} on {subject:?}"
        );
    }
}

/// Each replacement a retired name suggests loads on the command its message names, so the
/// message never points at a rule that fails to load.
#[gtest]
fn retired_replacements_load_where_they_say() {
    for retired in super::names::RETIRED {
        for instead in retired.instead {
            let (source, words) = match *instead {
                Instead::When {
                    condition,
                    loads_on,
                } => (condition, loads_on),
                Instead::Rule { command, condition } => (condition.unwrap_or("true"), command),
            };
            let subject = if words == "*" {
                Subject::Every
            } else {
                command(words)
            };
            // Compared with itself, an expression of any type makes a condition.
            let compared = format!("({source}) == ({source})");
            expect_that!(
                Condition::compile(&compared, &subject, &BTreeMap::new()).map(|_| ()),
                ok(anything()),
                "{} on {words}",
                retired.name
            );
        }
    }
}

/// The condition that replaces `tmux.kills_default_server` holds where a `kill-server` reaches
/// the default server, by default or by name, and not for a server a label names.
#[gtest]
fn the_default_server_replacement_reads_the_socket_options() {
    let none = BTreeMap::new();
    let condition = r#"value("-L") in ["", "default"] && value("-S") == """#;
    for (shell, expected) in [
        ("tmux kill-server", Truth::Yes),
        ("tmux -L default kill-server", Truth::Yes),
        ("tmux -L agent-x kill-server", Truth::No),
        ("tmux -S /tmp/s kill-server", Truth::No),
    ] {
        expect_that!(
            truth(condition, "tmux kill-server", &none, shell),
            ok(eq(&expected)),
            "{shell}"
        );
    }
}

/// A name loads only on the commands that provide it, and a load on any other lists what that
/// command provides.
#[gtest]
fn names_load_only_where_they_are_provided() {
    let none = BTreeMap::new();
    for (name, provider, other) in [
        ("git.checkout", "git status", "git clone"),
        // An alias may run anything, so only git's own subcommands provide repository state.
        ("git.checkout", "git status", "git co"),
        ("git.rebasing", "git checkout", "git version"),
        ("git.rebasing", "git push", "git help"),
        // A rule on `git` itself covers `git clone` too.
        ("git.checkout", "git push", "git"),
        ("git.pushed", "git push", "git fetch"),
        ("git.deleted", "git push", "git fetch"),
        ("git.remote_default", "git push", "git fetch"),
        ("git.pinned_lease", "git push", "git fetch"),
        ("git.repo", "git push", "git fetch"),
        ("gh.repo", "gh pr merge", "gh issue list"),
        ("gh.repo", "gh pr merge 7", "gh pr"),
        // Each published field loads only on the commands that publish it.
        ("git.message", "git commit", "git push"),
        ("git.message", "git tag", "git merge"),
        ("git.message", "git commit", "git"),
        ("gh.title", "gh pr create", "gh pr comment"),
        ("gh.title", "gh issue edit", "gh pr review"),
        ("gh.title", "gh release create", "gh release edit"),
        ("gh.body", "gh pr edit", "gh release create"),
        ("gh.body", "gh issue comment", "gh pr merge"),
        ("gh.body", "gh pr review", "gh"),
        ("gh.notes", "gh release create", "gh pr create"),
        ("git.force", "git push", "git clean"),
        ("git.clean_deletes", "git clean", "git push"),
        (
            "kubectl.reads_secrets",
            "kubectl get",
            "kubectl view-secret",
        ),
        // `kubectl create foo` runs the plugin `kubectl-create-foo`.
        (
            "kubectl.reads_secrets",
            "kubectl create secret",
            "kubectl create example",
        ),
    ] {
        // Compared with itself, a name of any type makes a condition.
        let compared = format!("{name} == {name}");
        let loads = Condition::compile(&compared, &command(provider), &none).map(|_| ());
        expect_that!(loads, ok(anything()), "{name} on {provider}");
        expect_that!(
            refused(name, &command(other)).message,
            contains_substring(format!("`{other}` does not provide `{name}`")),
            "{name} on {other}"
        );
    }
    // Every git call provides its lists, which are all a call without a repository adds to the
    // names every call has.
    expect_that!(
        refused("git.checkout", &command("git clone")).message,
        ends_with("it provides dynamic_code, args, flags, read_only, git.config, git.env")
    );
    expect_that!(
        refused("gh.repo", &command("gh issue list")).message,
        ends_with("it provides dynamic_code, args, flags, read_only")
    );
    // A program without a model provides no `read_only`.
    expect_that!(
        refused("git.force", &command("tailscale")).message,
        ends_with("it provides dynamic_code, args, flags")
    );
}

/// `git.clean_deletes` is yes when `git clean` deletes, no for a dry run, and unknown where
/// `clean.requireForce` decides.
#[gtest]
fn git_clean_deletes_with_force() {
    let none = BTreeMap::new();
    for (shell, expected) in [
        ("git clean -fd", Truth::Yes),
        ("git clean -fn", Truth::No),
        ("git clean -d", Truth::Unknown),
        // The prompt decides what an interactive clean deletes.
        ("git clean -fi", Truth::Unknown),
    ] {
        expect_that!(
            truth("git.clean_deletes", "git clean", &none, shell),
            ok(eq(&expected)),
            "{shell}"
        );
    }
}

/// `flag()`, `value()`, `flags` and `args` read every option of a call, those before its
/// subcommand too.
#[gtest]
fn options_read_one_scope() {
    let none = BTreeMap::new();
    let shell = "git -C . reset --soft";
    for (source, expected) in [
        ("flag(\"-C\")", Truth::Yes),
        ("value(\"-C\") == \".\"", Truth::Yes),
        ("\"-C\" in flags", Truth::Yes),
        ("args == [\"-C\", \".\", \"--soft\"]", Truth::Yes),
        ("args == [\"--soft\"]", Truth::No),
    ] {
        expect_that!(
            truth(source, "git reset", &none, shell),
            ok(eq(&expected)),
            "{source}"
        );
    }
    // The verb an option comes before is the only word of its text, so `args` keeps the rest.
    expect_that!(
        truth(
            "args == [\"-n\", \"default\", \"pods\"]",
            "kubectl get",
            &none,
            "kubectl -n default get pods"
        ),
        ok(eq(&Truth::Yes))
    );
    // A word of the same text elsewhere leaves unclear which one is the verb.
    expect_that!(
        truth(
            "args == [\"-n\", \"get\", \"pods\"]",
            "kubectl get",
            &none,
            "kubectl -n get --context x get pods"
        ),
        ok(eq(&Truth::Unknown))
    );
}

/// Conditions read the options gh api and kubectl parse, as their models do.
#[gtest]
fn models_publish_their_parse() {
    let none = BTreeMap::new();
    for (source, subject, shell, expected) in [
        (
            "value(\"--method\") == \"GET\"",
            "gh api",
            "gh api -X GET repos/o/r",
            Truth::Yes,
        ),
        (
            "value(\"--method\") == \"GET\"",
            "gh api",
            "gh api --method POST repos/o/r",
            Truth::No,
        ),
        (
            "flag(\"--paginate\")",
            "gh api",
            "gh api --paginate repos/o/r",
            Truth::Yes,
        ),
        (
            "flags == [\"--jq\"]",
            "gh api",
            "gh api -q .x repos/o/r",
            Truth::Yes,
        ),
        (
            "arg(\"repos/o/r\")",
            "gh api",
            "gh api -X GET repos/o/r",
            Truth::Yes,
        ),
        (
            "arg(\"pods\")",
            "kubectl get",
            "kubectl get pods",
            Truth::Yes,
        ),
        (
            "arg(\"pods\")",
            "kubectl get",
            "kubectl -n default get pods",
            Truth::Yes,
        ),
        (
            "arg(\"default\")",
            "kubectl get",
            "kubectl -n default get pods",
            Truth::No,
        ),
        (
            "value(\"--namespace\") == \"default\"",
            "kubectl get",
            "kubectl -n default get pods",
            Truth::Yes,
        ),
        (
            "flag(\"--watch\")",
            "kubectl get",
            "kubectl get pods -w",
            Truth::Yes,
        ),
        (
            "flag(\"--watch\")",
            "kubectl get",
            "kubectl get pods",
            Truth::No,
        ),
        // A verb without a table of the model's own keeps its raw words, since a short option
        // of its own may read as a global one: `-l` is `--labels` here, not `--selector`.
        (
            "flag(\"--selector\")",
            "kubectl expose",
            "kubectl expose deployment demo -l app=demo",
            Truth::Unknown,
        ),
        // cobra looks for no verb after `--`.
        (
            "arg(\"pods\")",
            "kubectl get",
            "kubectl -- get pods",
            Truth::Unknown,
        ),
        // An option placed before a word the parse cannot read stays given.
        (
            "flag(\"--method\")",
            "gh api",
            "gh api -X GET \"$endpoint\"",
            Truth::Yes,
        ),
        (
            "flag(\"--namespace\")",
            "kubectl get",
            "kubectl -n default get pods \"$flag\"",
            Truth::Yes,
        ),
    ] {
        expect_that!(
            truth(source, subject, &none, shell),
            ok(eq(&expected)),
            "{source} on {shell}"
        );
    }
}

/// Text the command makes reaches `dynamic_code` through a child whose code or name the walk
/// cannot read, the environment a child inherits, and a descriptor above 2, while stdin read by
/// name stays the stream it is.
#[gtest]
fn made_text_reaches_dynamic_code() {
    let none = BTreeMap::new();
    for (subject, shell, expected) in [
        ("watch", "watch -- date \"$x\"", Truth::Unknown),
        ("watch", "watch date", Truth::No),
        // The environment, inherited by the programs a program starts too.
        ("mytool", "export X=\"$(cat f)\"; mytool", Truth::Unknown),
        (
            "mytool",
            "export X=\"$(cat f)\"; timeout 1 mytool",
            Truth::Unknown,
        ),
        ("mytool", "X=\"$(cat f)\" timeout 1 mytool", Truth::Unknown),
        (
            "mytool",
            "export n; : \"$((n=1+2))\"; mytool",
            Truth::Unknown,
        ),
        ("mytool", "X=\"$(cat f)\"; mytool", Truth::No),
        ("mytool", "export X=1; mytool", Truth::No),
        (
            "mytool",
            "export x=old; unset x; x=\"$(cat f)\"; mytool",
            Truth::No,
        ),
        // A descriptor above 2 the command fills with made text.
        ("bash", "bash /dev/fd/3 3<<<\"$(cat f)\"", Truth::Unknown),
        ("bash", "bash -s 3<<<\"$(cat f)\" <&3", Truth::Unknown),
        (
            "bash",
            "bash --rcfile /dev/fd/3 -ic 'echo main' 3<<<\"$(cat f)\"",
            Truth::Unknown,
        ),
        (
            "source",
            "source /dev/fd/3 3<<<\"$(cat f)\"",
            Truth::Unknown,
        ),
        ("bash", "bash /dev/fd/3 3<<'EOF'\necho x\nEOF", Truth::No),
        ("bash", "bash ./build.sh", Truth::No),
        // Stdin read by name is the stream it is.
        ("bash", "cat f | bash /dev/stdin", Truth::Yes),
        ("bash", "bash /dev/stdin <<< 'echo hi'", Truth::No),
        ("jq", "jq -r . /dev/stdin <<< '{}'", Truth::No),
        ("bash", "cat f | bash < \"/dev/stdin\"", Truth::Yes),
        ("python3", "cat f | python3 /dev/stdin", Truth::Yes),
        ("bash", "bash /dev/fd/2 2<<<\"$(cat f)\"", Truth::Unknown),
        ("bash", "bash /dev/fd/1 1<<<\"$(cat f)\"", Truth::Unknown),
        // A function's `local` and `unset` end with it, and the export comes back.
        (
            "mytool",
            "export x=\"$(cat f)\"; f() { local x=literal; unset x; }; f; mytool",
            Truth::Unknown,
        ),
    ] {
        expect_that!(
            truth("dynamic_code", subject, &none, shell),
            ok(eq(&expected)),
            "{shell}"
        );
    }
}

/// A word of the rule's command found only by its text is placed only when the run surely is
/// that command, since otherwise the word may be an operand.
#[gtest]
fn command_words_found_by_text_need_a_sure_match() {
    let words = ["-n", "default", "get", "pods"];
    let skip = ["get".to_owned()];
    expect_that!(super::named_at(&words, &skip, 0, true), some(eq(&vec![2])));
    expect_that!(super::named_at(&words, &skip, 0, false), none());
    // A literal prefix and the model's own position need no sure match.
    let skip = ["-n".to_owned()];
    expect_that!(super::named_at(&words, &skip, 0, false), some(eq(&vec![0])));
}

/// `dynamic_code` is unknown for a program without a model, one that runs something its model
/// does not spell out, or a file the policy does not trust, when it gets text the command makes,
/// and `no` otherwise.
#[gtest]
fn dynamic_code_is_unknown_where_no_model_rules_it_out() {
    let none = BTreeMap::new();
    for (shell, expected) in [
        ("tmux run-shell \"$script\"", Truth::Unknown),
        ("curl -s x | mytool", Truth::Unknown),
        ("mytool \"$x\"", Truth::Unknown),
        ("mytool build", Truth::No),
        // No file here is trusted, so cat's model may not describe the file that runs.
        ("cat \"$file\"", Truth::Unknown),
        ("cat file", Truth::No),
        ("sh -c \"$script\"", Truth::Yes),
    ] {
        expect_that!(
            truth("dynamic_code", "*", &none, shell),
            ok(eq(&expected)),
            "{shell}"
        );
    }
}

/// A world whose programs under `/usr/bin` the policy trusts, so that each model there describes
/// the file that runs.
const TRUSTED: &str = indoc! {r#"
    [settings]
    programs = ["/usr/bin/*"]

    [fixture]
    executables = [
        "/usr/bin/cat",
        "/usr/bin/git",
        "/usr/bin/jq",
        "/usr/bin/kubectl",
        "/usr/bin/rg",
        "/usr/bin/sort",
        "/usr/bin/tmux",
        "/usr/bin/uv",
    ]
"#};

/// A model that does not read what a call runs leaves `dynamic_code` unknown, as a program
/// without a model does, when the call gets text the command makes, and `no` otherwise.
#[gtest]
fn unread_calls_leave_dynamic_code_unknown() {
    let none = BTreeMap::new();
    for (subject, shell, expected) in [
        // uv's forms other than `run`, through a word or stdin
        ("uv", "uv pip install \"$x\"", Truth::Unknown),
        (
            "uv",
            "cat input.txt | uv pip install requests",
            Truth::Unknown,
        ),
        ("uv", "uv pip install requests", Truth::No),
        // A script uv reads from stdin or downloads
        ("uv", "cat script.py | uv run -", Truth::Unknown),
        ("python", "cat script.py | uv run -", Truth::Yes),
        ("python", "cat script.py | uv run --script -", Truth::Yes),
        ("uv", "uv run https://example.com/script.py", Truth::Yes),
        // uv's own `PATH` finds a file the policy does not trust, which cat's model may not
        // describe, so neither run rules out made code.
        ("cat", "uv run cat \"$x\"", Truth::Unknown),
        ("uv", "uv run cat \"$x\"", Truth::Unknown),
        ("uv", "uv run pytest", Truth::No),
        ("cat", "cat \"$x\"", Truth::No),
        // A setting git's own options give, and subcommands that run what their words name
        (
            "git",
            "git -c \"core.editor=$editor\" commit",
            Truth::Unknown,
        ),
        ("git", "git rebase -x \"$check\" main", Truth::Unknown),
        ("git", "git submodule foreach \"$script\"", Truth::Unknown),
        ("git", "git commit -m x", Truth::No),
        ("git", "git rebase main", Truth::No),
        // jq's filter, which is code
        ("jq", "jq -n --args \"$filter\"", Truth::Unknown),
        ("jq", "jq -n \"$filter\"", Truth::Unknown),
        ("jq", "jq -n -- \"$filter\"", Truth::Unknown),
        ("jq", "jq -n '1+1'", Truth::No),
        ("jq", "cat f.json | jq .", Truth::No),
        // Options the table does not hold, which may name a program
        (
            "rg",
            "rg --pre \"$filter\" --pre-glob '*.pdf' needle .",
            Truth::Unknown,
        ),
        ("rg", "rg needle .", Truth::No),
        (
            "sort",
            "sort --compress-program \"$helper\" -S 1K input.txt",
            Truth::Unknown,
        ),
        ("sort", "sort input.txt", Truth::No),
        // The command a container runs
        (
            "kubectl",
            "kubectl exec pod -- sh -c \"$x\"",
            Truth::Unknown,
        ),
        ("kubectl", "kubectl exec pod -- ls", Truth::No),
        (
            "kubectl",
            "cat run.sh | kubectl exec -i pod -- sh",
            Truth::Unknown,
        ),
        // The keys tmux types into a pane
        ("tmux", "tmux send-keys \"$x\" Enter", Truth::Unknown),
        ("tmux", "tmux -L agent-x kill-server", Truth::No),
    ] {
        expect_that!(
            truth_in(TRUSTED, "dynamic_code", subject, &none, shell),
            ok(eq(&expected)),
            "{shell}"
        );
    }
}

/// `git.config` lists the keys a git call sets, from its own options and a `git config` that
/// writes one, as git writes them, and `git.env` the variables the command line sets for it.
#[gtest]
fn git_lists_the_keys_and_variables_it_sets() {
    let none = BTreeMap::new();
    for (source, shell, expected) in [
        // Keys from `-c` and `--config-env`, with the section and variable in lowercase
        (
            "git.config == [\"user.name\"]",
            "git -c User.Name=a commit -m x",
            Truth::Yes,
        ),
        (
            "git.config == [\"url.Foo.insteadof\"]",
            "git -c url.Foo.insteadOf=x fetch",
            Truth::Yes,
        ),
        (
            "git.config == [\"core.pager\", \"user.email\"]",
            "git -c core.pager -c core.pager=cat --config-env=user.email=E commit",
            Truth::No,
        ),
        (
            "git.config == [\"core.pager\", \"user.email\"]",
            "git -c core.pager --config-env=user.email=E commit",
            Truth::Yes,
        ),
        ("git.config == []", "git commit -m x", Truth::Yes),
        // An included file may set any key.
        (
            "\"user.name\" in git.config",
            "git -c include.path=/tmp/x commit -m x",
            Truth::Unknown,
        ),
        (
            "\"user.name\" in git.config",
            "git config includeIf.gitdir:/w/.path /tmp/x",
            Truth::Unknown,
        ),
        // The keys `git config` writes or removes, and none for a read
        (
            "git.config == [\"user.email\"]",
            "git config --global user.email a",
            Truth::Yes,
        ),
        (
            "git.config == [\"user.name\"]",
            "git config set --file f user.name a",
            Truth::Yes,
        ),
        (
            "git.config == [\"user.name\"]",
            "git config --add user.name a",
            Truth::Yes,
        ),
        (
            "git.config == [\"user.name\"]",
            "git config --unset user.name",
            Truth::Yes,
        ),
        (
            "git.config == [\"user.name\"]",
            "git config unset user.name",
            Truth::Yes,
        ),
        ("git.config == []", "git config user.email", Truth::Yes),
        (
            "git.config == []",
            "git config --get user.email",
            Truth::Yes,
        ),
        ("git.config == []", "git config list", Truth::Yes),
        // An option leads git's config `set` to be a key, which git refuses.
        (
            "git.config == [\"set\"]",
            "git config --file f set user.name a",
            Truth::Yes,
        ),
        // Unknown where a key's text is, or a form names no single key
        ("git.config == []", "git -c \"$k\" commit", Truth::Unknown),
        (
            "git.config == []",
            "git config user.name $v",
            Truth::Unknown,
        ),
        (
            "git.config == []",
            "git config --rename-section user x",
            Truth::Unknown,
        ),
        (
            "git.config == []",
            "git config remove-section user",
            Truth::Unknown,
        ),
        (
            "git.config == []",
            "GIT_CONFIG_COUNT=1 git commit",
            Truth::Unknown,
        ),
        // The variables set for the call, whose names are always known
        (
            "git.env == [\"GIT_AUTHOR_NAME\"]",
            "GIT_AUTHOR_NAME=a git commit -m x",
            Truth::Yes,
        ),
        (
            "git.env == [\"GIT_CONFIG_COUNT\"]",
            "GIT_CONFIG_COUNT=1 git commit",
            Truth::Yes,
        ),
        ("git.env == []", "git commit -m x", Truth::Yes),
        // A rule on the identity a commit carries
        (
            "\"user.name\" in git.config || git.env.exists(v, v.startsWith(\"GIT_AUTHOR_\"))",
            "GIT_AUTHOR_NAME=a git commit -m x",
            Truth::Yes,
        ),
        (
            "\"user.name\" in git.config || git.env.exists(v, v.startsWith(\"GIT_AUTHOR_\"))",
            "git commit -m x",
            Truth::No,
        ),
    ] {
        expect_that!(
            truth(source, "git", &none, shell),
            ok(eq(&expected)),
            "{source} on {shell}"
        );
    }
}

/// `flag()` reads git's options where the retired `git.abort` and `git.interactive` were: yes
/// where the call gives the option, no where it does not, and unknown where a word may be one.
#[gtest]
fn flag_reads_aborts_and_prompts() {
    let none = BTreeMap::new();
    for (source, subject, shell, expected) in [
        (
            "flag(\"--abort\")",
            "git rebase",
            "git rebase --abort",
            Truth::Yes,
        ),
        (
            "flag(\"--abort\")",
            "git rebase",
            "git rebase --abo",
            Truth::Yes,
        ),
        (
            "flag(\"--abort\")",
            "git rebase",
            "git rebase -i main",
            Truth::No,
        ),
        (
            "flag(\"--abort\")",
            "git rebase",
            "git rebase --frobnicate --abort",
            Truth::Unknown,
        ),
        (
            "flag(\"--abort\")",
            "git merge",
            "git merge --abort",
            Truth::Yes,
        ),
        (
            "flag(\"--abort\")",
            "git merge",
            "git merge --no-ff x",
            Truth::No,
        ),
        (
            "flag(\"--abort\")",
            "git cherry-pick",
            "git cherry-pick --abort",
            Truth::Yes,
        ),
        (
            "flag(\"--abort\")",
            "git cherry-pick",
            "git cherry-pick -x abc",
            Truth::No,
        ),
        (
            "flag(\"--abort\")",
            "git revert",
            "git revert --abort",
            Truth::Yes,
        ),
        (
            "flag(\"--abort\")",
            "git revert",
            "git revert HEAD",
            Truth::No,
        ),
        ("flag(\"--abort\")", "git am", "git am --abort", Truth::Yes),
        (
            "flag(\"--abort\")",
            "git am",
            "git am -3 x.patch",
            Truth::No,
        ),
        ("flag(\"--patch\")", "git add", "git add -p", Truth::Yes),
        ("flag(\"--patch\")", "git add", "git add .", Truth::No),
        (
            "flag(\"--patch\")",
            "git commit",
            "git commit -p",
            Truth::Yes,
        ),
        (
            "flag(\"--patch\")",
            "git commit",
            "git commit -am x",
            Truth::No,
        ),
        ("flag(\"--patch\")", "git reset", "git reset -p", Truth::Yes),
        (
            "flag(\"--patch\")",
            "git reset",
            "git reset --hard",
            Truth::No,
        ),
        (
            "flag(\"--patch\")",
            "git checkout",
            "git checkout -p",
            Truth::Yes,
        ),
        (
            "flag(\"--patch\")",
            "git checkout",
            "git checkout main",
            Truth::No,
        ),
        (
            "flag(\"--patch\")",
            "git restore",
            "git restore -p .",
            Truth::Yes,
        ),
        (
            "flag(\"--patch\")",
            "git restore",
            "git restore x",
            Truth::No,
        ),
        ("flag(\"--patch\")", "git stash", "git stash -p", Truth::Yes),
        ("flag(\"--patch\")", "git stash", "git stash", Truth::No),
        (
            "flag(\"--patch\")",
            "git stash",
            "git stash pop --index",
            Truth::No,
        ),
        // `show` and `list` hand their options to diff and log, which the model does not read.
        (
            "flag(\"--patch\")",
            "git stash",
            "git stash show -p",
            Truth::Unknown,
        ),
        (
            "flag(\"--patch\")",
            "git stash",
            "git stash list",
            Truth::No,
        ),
        (
            "flag(\"--patch\")",
            "git stash",
            "git stash show --frobnicate",
            Truth::Unknown,
        ),
        (
            "flag(\"--interactive\", \"--patch\")",
            "git clean",
            "git clean -i",
            Truth::Yes,
        ),
        (
            "flag(\"--interactive\", \"--patch\")",
            "git clean",
            "git clean -fd",
            Truth::No,
        ),
        (
            "flag(\"--interactive\", \"--patch\")",
            "git commit",
            "git commit --interactive",
            Truth::Yes,
        ),
        (
            "flag(\"--interactive\")",
            "git rebase",
            "git rebase -i main",
            Truth::Yes,
        ),
        (
            "flag(\"--delete-branch\")",
            "gh pr merge",
            "gh pr merge 5 -d",
            Truth::Yes,
        ),
        (
            "flag(\"--watch\")",
            "gh pr checks",
            "gh pr checks 5 --watch",
            Truth::Yes,
        ),
        (
            "flag(\"--watch\")",
            "gh pr checks",
            "gh pr checks 5",
            Truth::No,
        ),
    ] {
        expect_that!(
            truth(source, subject, &none, shell),
            ok(eq(&expected)),
            "{source} on {shell}"
        );
    }
}

/// A message points at the part of the expression at fault.
#[gtest]
fn errors_point_at_the_part_at_fault() {
    let error = refused("flag(\"--squash\")\n  && git.nope", &command("git push"));
    expect_that!((error.line, error.column), eq((2, 6)));
    let error = refused("git.force )", &command("git push"));
    expect_that!((error.line, error.column), eq((1, 11)));
}

/// A fact reads yes, no or unknown from the model, and `&&`, `||` and `!` treat unknown as
/// CEL treats an error.
#[gtest]
fn facts_read_yes_no_and_unknown() {
    let none = BTreeMap::new();
    for (source, shell, expected) in [
        ("git.force", "git push -f origin main", Truth::Yes),
        ("git.force", "git push --dry-run origin main", Truth::No),
        ("git.force", "git push $options origin main", Truth::Unknown),
        (
            "!git.force",
            "git push $options origin main",
            Truth::Unknown,
        ),
        (
            "git.force || true",
            "git push $options origin main",
            Truth::Yes,
        ),
        (
            "false && git.force",
            "git push $options origin main",
            Truth::No,
        ),
        ("git.force == true", "git push $options", Truth::Unknown),
        (
            "git.force != git.pinned_lease",
            "git push -f origin main",
            Truth::Yes,
        ),
        // The model leaves out a list it cannot establish, which stays unknown.
        (
            "!(\"user.name\" in git.config)",
            "git $options commit",
            Truth::Unknown,
        ),
    ] {
        expect_that!(
            truth(
                source,
                if source.contains("git.config") {
                    "git"
                } else {
                    "git push"
                },
                &none,
                shell
            ),
            ok(eq(&expected)),
            "{source} on {shell}"
        );
    }
}

/// `flag()` reads the options the model places, and `args`, `[let]` lists, `in`, `all`,
/// `exists`, `startsWith` and `matches` work on the words.
#[gtest]
fn options_and_words_are_read_from_the_parse() {
    let repos = lets(&[("numbers", &["12", "13"])]);
    let merge = "gh pr merge";
    for (source, shell, expected) in [
        // gh's parse places the options: a value is not an option, and a short name is.
        (
            "flag(\"--squash\")",
            "gh pr merge 12 --body --squash",
            Truth::No,
        ),
        ("flag(\"--squash\")", "gh pr merge 12 -s", Truth::Yes),
        ("flag(\"--squash\")", "gh pr merge 12", Truth::No),
        (
            "args == [\"12\", \"--squash\"]",
            "gh pr merge 12 --squash",
            Truth::Yes,
        ),
        ("args == [\"12\"]", "gh pr merge $n", Truth::Unknown),
        ("args.exists(a, a in numbers)", "gh pr merge 12", Truth::Yes),
        (
            "args.all(a, a.startsWith(\"1\"))",
            "gh pr merge 12 14",
            Truth::Yes,
        ),
        (
            "args.all(a, a.matches(\"^[0-9]+$\"))",
            "gh pr merge 12 --squash",
            Truth::No,
        ),
        (
            "args.exists(a, a == \"12\")",
            "gh pr merge $n",
            Truth::Unknown,
        ),
        ("\"12\" in args", "gh pr merge $n", Truth::Unknown),
    ] {
        expect_that!(
            truth(source, merge, &repos, shell),
            ok(eq(&expected)),
            "{source} on {shell}"
        );
    }
}

/// `value()` and `flags` read the options as `flag()` does, and are unknown wherever a word may
/// be an option the parse cannot place.
#[gtest]
fn values_and_flags_are_read_from_the_parse() {
    let none = lets(&[]);
    for (source, subject, shell, expected) in [
        (
            "value(\"-L\") == \"agent-x\"",
            "tmux kill-server",
            "tmux -L agent-x kill-server",
            Truth::Yes,
        ),
        (
            "value(\"-L\") == \"\"",
            "tmux kill-server",
            "tmux kill-server",
            Truth::Yes,
        ),
        (
            "value(\"-L\") == \"\"",
            "tmux kill-server",
            "tmux -L \"$l\" kill-server",
            Truth::Unknown,
        ),
        (
            "flags == [\"--squash\"]",
            "gh pr merge",
            "gh pr merge 12 -s",
            Truth::Yes,
        ),
        (
            "flags.all(f, f in [\"--body\"])",
            "gh pr merge",
            "gh pr merge 12 --body x --bogus",
            Truth::Unknown,
        ),
        // A negation is its own option, which an allow names itself.
        (
            "flags == [\"--no-patch\"]",
            "git add",
            "git add --no-patch x",
            Truth::Yes,
        ),
        (
            "\"-C\" in flags",
            "git branch",
            "git -C . branch",
            Truth::Yes,
        ),
        // An option placed before a word that may be `--` stays given.
        (
            "flag(\"--patch\")",
            "git add",
            "git add -p \"$f\"",
            Truth::Yes,
        ),
        (
            "flag(\"--patch\")",
            "git add",
            "git add \"$f\" -p",
            Truth::Unknown,
        ),
        // Without a model or a table, `--help` may be another option's value.
        (
            "flag(\"--help\")",
            "claude",
            "claude -p x --append-system-prompt --help",
            Truth::Unknown,
        ),
        // git's `-C` and `git branch -C` are two options.
        (
            "flags.all(f, f in [\"-C\"])",
            "git branch",
            "git -C . branch -C a b",
            Truth::Unknown,
        ),
        // A value given, even an empty one, is not one left out.
        (
            "value(\"-C\") == \"HEAD\"",
            "git commit",
            "git -C '' commit -C HEAD",
            Truth::Unknown,
        ),
        // An abbreviation names its option, and a switch has no value to read.
        (
            "value(\"--col\") == \"always\"",
            "grep",
            "grep --col=always x notes.txt",
            Truth::Yes,
        ),
        (
            "value(\"--watch\") == \"\"",
            "gh pr checks",
            "gh pr checks 12 --watch=true",
            Truth::Unknown,
        ),
        (
            "flag(\"--quiet\")",
            "grep",
            "grep -q \"$p\" notes.txt",
            Truth::Yes,
        ),
        // Two spellings or a negation of one option are that option given twice.
        (
            "value(\"--col\") == \"always\"",
            "grep",
            "grep --col=always --color=never x notes.txt",
            Truth::Unknown,
        ),
        (
            "value(\"--color\") == \"always\"",
            "git branch",
            "git branch --color=always --no-color --list",
            Truth::Unknown,
        ),
        (
            "value(\"-w\") == \"\"",
            "gh pr checks",
            "gh pr checks 12 --web=false",
            Truth::Unknown,
        ),
        (
            "value(\"--no-web\") == \"\"",
            "gh pr checks",
            "gh pr checks 12 --web=false",
            Truth::Unknown,
        ),
        ("flags == []", "ls", "ls -l", Truth::Unknown),
        ("flags == []", "ls", "ls src", Truth::Yes),
    ] {
        expect_that!(
            truth(source, subject, &none, shell),
            ok(eq(&expected)),
            "{source} on {shell}"
        );
    }
}

/// `flag()` reads the options a model places, written in quotes or as `[let]` lists.
#[gtest]
fn flag_reads_the_options_a_model_places() {
    let force = lets(&[("forcing", &["--force"])]);
    for (source, shell, expected) in [
        (
            "flag(\"--force\", \"-f\")",
            "git push -f origin main",
            Truth::Yes,
        ),
        ("flag(forcing)", "git push --force origin main", Truth::Yes),
        ("flag(forcing)", "git push --dry-run origin main", Truth::No),
    ] {
        expect_that!(
            truth(source, "git push", &force, shell),
            ok(eq(&expected)),
            "{source} on {shell}"
        );
    }
}

/// `dynamic_code` is a name every execution has.
#[gtest]
fn every_execution_has_dynamic_code() {
    let none = BTreeMap::new();
    expect_that!(truth("dynamic_code", "*", &none, "ls"), ok(eq(&Truth::No)));
    expect_that!(
        truth("dynamic_code", "*", &none, "sh -c \"$(curl -s x)\""),
        ok(eq(&Truth::Yes))
    );
}

/// `inside()` reads an access's path, by the name it is written as and the file it leads to.
#[gtest]
fn inside_reads_the_path_of_an_access() -> Result<()> {
    let policy = Policy::parse(POLICY)?;
    let world = World::example(&policy);
    let locations = Locations::new(&policy, &world.context, &world.filesystem);
    let condition = Condition::compile(
        "inside(secrets)",
        &Subject::Access(vec![EffectKind::Read]),
        &lets(&[("secrets", &["**/.env"])]),
    )
    .map_err(|err| err.message)
    .or_fail()?;
    let changes = Changes::default();
    let work = Cell::new(0);
    let trace = crate::fs::Trace::default();
    let fs = FsView {
        fs: &world.filesystem,
        changes: &changes,
        work: &work,
        trace: &trace,
    };
    let both = Condition::compile(
        "inside(secrets) && inside(workspace)",
        &Subject::Access(vec![EffectKind::Read]),
        &lets(&[("secrets", &["/elsewhere/**"])]),
    )
    .map_err(|err| err.message)
    .or_fail()?;
    let run = runs("cat README.md").into_iter().next().or_fail()?;
    let answer = both.evaluate(&View::Access {
        effect: run.effects.first().or_fail()?,
        locations: &locations,
        fs: &fs,
    });
    expect_that!(answer, ok(eq(&Truth::No)), "each call keeps its own answer");
    for (shell, expected) in [("cat .env", Truth::Yes), ("cat README.md", Truth::No)] {
        let run = runs(shell).into_iter().next().or_fail()?;
        let effect = run.effects.first().or_fail()?;
        let answer = condition.evaluate(&View::Access {
            effect,
            locations: &locations,
            fs: &fs,
        });
        expect_that!(answer, ok(eq(&expected)), "{shell}");
    }
    Ok(())
}

/// A filesystem that records the directories read from it.
struct Counting<'a> {
    inner: &'a dyn Filesystem,
    listed: RefCell<Vec<String>>,
}

impl Filesystem for Counting<'_> {
    fn entry(&self, path: &AbsPath) -> Option<Entry> {
        self.inner.entry(path)
    }

    fn head(&self, path: &AbsPath, limit: usize) -> Option<Vec<u8>> {
        self.inner.head(path, limit)
    }

    fn list(&self, path: &AbsPath, limit: usize) -> Option<Vec<String>> {
        self.listed.borrow_mut().push(path.as_str().to_owned());
        self.inner.list(path, limit)
    }
}

/// A predicate in a branch CEL skips lists nothing, and each query has a budget of its own, so
/// a walk over a large tree cannot leave a later query unknown.
#[gtest]
fn queries_neither_run_when_skipped_nor_share_a_budget() -> Result<()> {
    // Small directories, each listed within the budget, so a walk over all of them spends it.
    let files: Vec<String> = (0..5000)
        .map(|index| format!("\"/w/big/d{}/f{index}\"", index / 50))
        .collect();
    let policy = Policy::parse(&format!(
        "[fixture]\npaths = [\"/w/.env\", {}]\n",
        files.join(", ")
    ))?;
    let world = World::example(&policy);
    let locations = Locations::new(&policy, &world.context, &world.filesystem);
    let run = runs_in(&policy, "grep -r x .")
        .into_iter()
        .next()
        .or_fail()?;
    let effect = run.effects.first().or_fail()?;
    // A pattern that may match anywhere below, so a query on it lists the large directory.
    let lists = lets(&[("broad", &["**/never-there"]), ("secrets", &["**/.env"])]);
    for (source, lists_big) in [
        ("(false && inside(broad)) || inside(secrets)", false),
        ("inside(workspace) || inside(broad)", false),
        ("inside(broad) || true", false),
        ("inside(broad) || inside(secrets)", true),
    ] {
        let counting = Counting {
            inner: &world.filesystem,
            listed: RefCell::new(Vec::new()),
        };
        let changes = Changes::default();
        let work = Cell::new(0);
        let trace = crate::fs::Trace::default();
        let fs = FsView {
            fs: &counting,
            changes: &changes,
            work: &work,
            trace: &trace,
        };
        let condition =
            Condition::compile(source, &Subject::Access(vec![EffectKind::Read]), &lists)
                .map_err(|err| err.message)
                .or_fail()?;
        let answer = condition.evaluate(&View::Access {
            effect,
            locations: &locations,
            fs: &fs,
        });
        expect_that!(answer, ok(eq(&Truth::Yes)), "{source}");
        let listed = counting
            .listed
            .borrow()
            .iter()
            .any(|path| path.starts_with("/w/big"));
        expect_that!(listed, eq(lists_big), "{source} lists /w/big");
        expect_that!(work.get(), eq(0), "{source} leaves the walk's budget alone");
    }
    Ok(())
}

/// A call that CEL meets only after an unknown name is still answered: `x || unknown` is true
/// when `x` is.
#[gtest]
fn calls_behind_an_unknown_are_answered() {
    let none = BTreeMap::new();
    for (source, expected) in [
        ("flag(\"-q\") || git.force", Truth::Yes),
        ("git.force || flag(\"-q\")", Truth::Yes),
        ("git.force && flag(\"--dry-run\")", Truth::No),
    ] {
        expect_that!(
            truth(source, "git push", &none, "git push -q origin main"),
            ok(eq(&expected)),
            "{source}"
        );
    }
}

/// Only a git the policy trusts is run to look its repository up, since the lookup runs it
/// before the call is decided.
#[gtest]
fn probes_only_a_trusted_git() {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/git", "/w/tools/git"]
    "#})
    .unwrap();
    let probed: Vec<bool> = runs_in(&policy, "./tools/git push; git push")
        .iter()
        .map(|run| run.repository.is_some())
        .collect();
    expect_that!(probed, elements_are![eq(&false), eq(&true)]);
}

/// `arg()` finds a call's arguments where a reading of its options places them: true when one
/// placed there matches, false when no word can, and unknown when a word only seems to be one.
#[gtest]
fn arg_reads_placed_arguments() {
    let lists = lets(&[("empty", &[])]);
    for (source, subject, shell, expected) in [
        (
            r#"arg("main")"#,
            "git push",
            "git push origin main",
            Truth::Yes,
        ),
        // An unknown word may be an option that takes the next as its value.
        (
            r#"arg("main")"#,
            "git push",
            r#"git push "$r" main"#,
            Truth::Unknown,
        ),
        (
            r#"arg("feat")"#,
            "git push",
            "git push origin main",
            Truth::No,
        ),
        // The subcommand is an argument of a rule that does not name it.
        (r#"arg("status")"#, "*", "git -C . status", Truth::Yes),
        (r#"arg("status")"#, "git", "git -C . status", Truth::Yes),
        // An option's value is no argument.
        (
            r#"arg("main")"#,
            "gh workflow run",
            "gh workflow run --ref main ci.yml",
            Truth::No,
        ),
        (
            r#"arg("ci.yml")"#,
            "gh workflow run",
            "gh workflow run --ref main ci.yml",
            Truth::Yes,
        ),
        // gh runs only the first workflow named.
        (
            r#"arg("ci.yml")"#,
            "gh workflow run",
            "gh workflow run --ref main release.yml ci.yml",
            Truth::Unknown,
        ),
        // Without a reading, a word may be a value, as `f`'s is in `tar tf`.
        (
            r#"arg("sample.tar")"#,
            "tar",
            "tar tf sample.tar",
            Truth::Unknown,
        ),
        (r#"arg("x")"#, "tar", "tar tf sample.tar", Truth::No),
        // BSD sed's options end at its script, GNU's do not.
        (r#"arg("d")"#, "sed", "sed p -e d", Truth::Unknown),
        // No glob matches anything.
        (
            "arg(empty)",
            "grep",
            r#"grep -- needle "$input""#,
            Truth::No,
        ),
    ] {
        expect_that!(
            truth(source, subject, &lists, shell),
            ok(eq(&expected)),
            "{source} on {shell}"
        );
    }
}
