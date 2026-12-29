//! Conditions checked, and evaluated against what the walk makes of real commands.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

use googletest::prelude::*;
use indoc::indoc;

use super::names::Replacement;
use super::{Condition, ConditionError, Origin, Subject, View};
use crate::execution::{EffectKind, Execution, Run};
use crate::fs::{Changes, Entry, Filesystem, FsView};
use crate::path::{AbsPath, Place};
use crate::policy::{Evaluator, Locations, Named, Policy, World};
use crate::request::{Action, Dialect, Request};
use crate::truth::Truth;

const POLICY: &str = indoc! {r#"
    [fixture]
    paths = ["/w/.env", "/w/README.md"]
"#};

/// The subject `command = "<program> <subcommand…>"`.
fn command(words: &str) -> Subject {
    Subject::Commands(vec![named(words)])
}

/// The command `"<program> <subcommand…>"` a rule names.
fn named(words: &str) -> Named {
    let mut words = words.split(' ').map(str::to_owned);
    let program = words.next().unwrap_or_default();
    Named {
        program,
        subcommand: words.collect(),
    }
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

/// Returns a bash command as a request in the context of a world.
fn request(command: &str, world: &World) -> Request {
    Request {
        action: Action::Shell {
            command: command.to_owned(),
            shells: vec![Dialect::Bash],
        },
        context: world.context.clone(),
    }
}

/// Returns the call a condition is evaluated for, which only a check reads.
fn origin(request: &Request) -> Origin<'_> {
    Origin {
        request,
        shell: Some(&Dialect::Bash),
        deadline: std::time::Instant::now() + crate::CHECK_BUDGET,
    }
}

/// Returns why a condition does not load for a subject.
fn refused(source: &str, subject: &Subject) -> ConditionError {
    match Condition::compile(
        source,
        subject,
        &lets(&[("near", &["workspace"])]),
        &BTreeMap::new(),
        Path::new(""),
    ) {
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
    let request = request(command, &world);
    let origin = origin(&request);
    let mut evaluator = Evaluator::new(policy, &locations, &origin, None).traced();
    let cwd = AbsPath::parse("/w").map_or(Place::Unknown, Place::Exact);
    crate::shell::analyze(
        command,
        &Dialect::Bash,
        &cwd,
        &world.context,
        &world.filesystem,
        &mut evaluator,
        &crate::repo::Lookups::default(),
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
    let condition = Condition::compile(source, &subject, lists, &BTreeMap::new(), Path::new(""))
        .map_err(|err| err.message)?;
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
        Subject::Every | Subject::Access(_) | Subject::Tools(_) | Subject::Call => None,
    };
    let changes = crate::fs::Changes::default();
    let lookups = crate::repo::Lookups::default();
    let fs = crate::fs::FsView {
        fs: &crate::fs::Fixture::default(),
        changes: &changes,
        lookups: &lookups,
    };
    let request = request(shell, &World::example(&policy));
    condition.evaluate(&View::Run {
        run: &run,
        named,
        surely: true,
        policy: &policy,
        fs: &fs,
        dir: &Place::Unknown,
        origin: &origin(&request),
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
             git.config, git.env, git.checkout, git.rebasing, git.repo, git.remotes, git.force, git.pushed, \
             git.deleted, git.remote_default, git.pinned_lease, git.push_repo",
        ),
        (
            "git.force",
            &command("git status"),
            "`git status` does not provide `git.force`",
        ),
        (
            "read_only",
            &command("tailscale"),
            r#"`tailscale` has no model; use `command = "*"`"#,
        ),
        (
            "git.force",
            &Subject::Every,
            "name them in the rule's `command`",
        ),
        ("nonsense", &push, "knows no name `nonsense`"),
        // Only a program's namespace held `read_only` once.
        ("repo.read_only", &push, "knows no name `repo.read_only`"),
        (
            "has(git.force)",
            &push,
            "`has()` is not part of a condition",
        ),
        (
            r#"args[0] == "x""#,
            &push,
            "indexing is not part of a condition",
        ),
        ("git.force ? true : false", &push, "instead of `?:`"),
        (r#""a" + "b" == "ab""#, &push, "arithmetic"),
        ("args", &push, "it must be true or false"),
        (
            r#"args == "--force""#,
            &push,
            "this is a string, where a list of strings belongs",
        ),
        (
            r#"args.exists(a, a.matches("("))"#,
            &push,
            "the pattern does not compile",
        ),
        (
            r#"git.push_repo.matches_glob("[[:alpha:]]")"#,
            &push,
            "is no glob hellnah can read",
        ),
        (
            r#"git.push_repo.matches_glob("!acme/*")"#,
            &push,
            "needs a glob that says what matches",
        ),
        (
            "git.push_repo.matches_glob()",
            &push,
            "takes globs in quotes or `[let]` lists",
        ),
        (
            "args.all(a, a.matches_glob(a))",
            &push,
            "takes globs in quotes or `[let]` lists",
        ),
        (
            r#"args.matches_glob("a*")"#,
            &push,
            "this is a list of strings, where a string belongs",
        ),
        (
            r#"args.map(a, a).exists(a, a == "x")"#,
            &push,
            "only `all` and `exists`",
        ),
        ("inside(workspace)", &push, "use it in an `access` rule"),
        (
            r#"flag("-f")"#,
            &Subject::Access(vec![EffectKind::Read]),
            "an `access` rule is about a path",
        ),
        (
            r#"env("CI") == "1""#,
            &Subject::Access(vec![EffectKind::Read]),
            "an `access` rule is about a path",
        ),
        (
            r#"env("CI", "HOME") == "1""#,
            &push,
            "`env()` takes one argument",
        ),
        (
            r#"env("CI=1") == "1""#,
            &push,
            "`env()` takes the name of one variable in quotes",
        ),
        (
            "args.exists(git, git.force)",
            &push,
            "`git` is a name a condition reads; give the variable another",
        ),
        (
            r#"args.exists(read_only, read_only == "x")"#,
            &push,
            "`read_only` is a name a condition reads; give the variable another",
        ),
        (
            r#"args.exists(near, near.matches("^release/"))"#,
            &push,
            "`near` is a name a condition reads; give the variable another",
        ),
        (
            r#"args.exists(a, args.all(a, a != "x"))"#,
            &push,
            "`a` is a name a condition reads; give the variable another",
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

/// `inside()` and `outside()` are not each other's negation, so neither loads under a `!`, in
/// parentheses, under a double negation or deeper in a negated expression, nor compared with a
/// truth value (#419).
#[gtest]
fn negated_locations_do_not_load() {
    let access = Subject::Access(vec![EffectKind::Write]);
    for (source, advice) in [
        (
            "!inside(workspace)",
            "write `outside()` with the same locations",
        ),
        (
            "!outside(workspace, tmp)",
            "write `inside()` with the same locations",
        ),
        (
            "!(inside(workspace))",
            "write `outside()` with the same locations",
        ),
        (
            "!(!inside(workspace))",
            "write `outside()` with the same locations",
        ),
        (
            "!(outside(tmp) || inside(workspace))",
            "write `inside()` with the same locations",
        ),
        (
            "inside(workspace) == false",
            "write `outside()` with the same locations",
        ),
        (
            "!(inside(workspace) == true)",
            "write `outside()` with the same locations",
        ),
        (
            "true != (outside(tmp) || inside(workspace))",
            "write `inside()` with the same locations",
        ),
        (
            "inside(workspace, committed)",
            "`committed` is only for `outside()`, which holds unless git shows the file is in it",
        ),
    ] {
        expect_that!(
            refused(source, &access).message,
            ends_with(advice),
            "for {source:?}"
        );
    }
    // Written without the negation, both load; CEL reads `!!x` as `x`.
    for source in [
        "inside(workspace) && outside(tmp)",
        "!!inside(workspace)",
        "inside(workspace) == true",
        "false != outside(tmp)",
    ] {
        expect_that!(
            refused(source, &access).message,
            ends_with("loaded"),
            "for {source:?}"
        );
    }
}

/// A retired name that another name replaces suggests that name only where the rule's subject
/// provides it, and otherwise says where it is provided.
#[gtest]
fn retired_names_suggest_a_name_the_subject_provides() {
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
        // A subject that provides the name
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
        ("repo.name", &command("git push"), "write `git.push_repo`"),
        ("repo.name", &command("gh pr merge 7"), "write `gh.repo`"),
        ("gh.read_only", &command("gh api"), "write `read_only`"),
        ("kubectl.read_only", &Subject::Every, "write `read_only`"),
        ("git.read_only", &Subject::Every, "write `read_only`"),
        // A subject that does not, which the message points elsewhere
        (
            "repo.checkout",
            &command("git clone"),
            "write `git.checkout` in a rule on git's own subcommands but `init`, `clone`, \
             `version` and `help`",
        ),
        (
            "repo.name",
            &command("git"),
            r#"write `git.push_repo` in a rule on `command = "git push"`, or `gh.repo` in a rule on `command = "gh pr merge"`"#,
        ),
        (
            "gh.read_only",
            &access,
            r#"write `read_only` in a rule on a program hellnah models, or on `command = "*"`"#,
        ),
        (
            "git.read_only",
            &unmodeled,
            r#"write `read_only` in a rule on a program hellnah models, or on `command = "*"`"#,
        ),
    ] {
        expect_that!(
            refused(source, subject).message,
            eq(&format!("`{source}` is retired; {replacement}")),
            "{source} on {subject:?}"
        );
    }
}

/// Returns the conditions a retired name's message suggests, each with the commands of the rule
/// it belongs in.
fn recipe_conditions(message: &str) -> Vec<(String, Subject)> {
    let suggested =
        regex::Regex::new(r#"`([^`]+)`(?: reads)? in a rule on `command = (\[[^\]]*\]|"[^"]*")`"#)
            .unwrap();
    let quoted = regex::Regex::new(r#""([^"]*)""#).unwrap();
    suggested
        .captures_iter(message)
        .map(|found| {
            let commands = quoted
                .captures_iter(&found[2])
                .map(|word| named(&word[1]))
                .collect();
            (found[1].to_owned(), Subject::Commands(commands))
        })
        .collect()
}

/// A retired name that a condition or a rule replaces gets the recipe its table entry holds,
/// whatever the subject, and every condition the recipe suggests loads on the rule it names.
#[gtest]
fn retired_recipes_load_where_they_say() {
    let none = BTreeMap::new();
    for retired in super::names::RETIRED {
        let Replacement::Recipe(recipe) = retired.replacement else {
            continue;
        };
        for subject in [command("git"), Subject::Access(vec![EffectKind::Read])] {
            expect_that!(
                refused(retired.name, &subject).message,
                eq(&format!("`{}` is retired; {recipe}", retired.name)),
                "{} on {subject:?}",
                retired.name
            );
        }
        let message = refused(retired.name, &Subject::Every).message;
        let conditions = recipe_conditions(&message);
        expect_that!(conditions, not(is_empty()), "{}", retired.name);
        for (condition, subject) in conditions {
            expect_that!(
                Condition::compile(&condition, &subject, &none, &BTreeMap::new(), Path::new(""))
                    .map(|_| ()),
                ok(anything()),
                "{condition} on {subject:?}"
            );
        }
    }
}

/// The first condition a retired fact's recipe suggests says what the fact said for the calls
/// the recipe claims to cover.
#[gtest]
fn recipes_cover_what_the_retired_facts_said() {
    let none = BTreeMap::new();
    for (retired, subject, shell, expected) in [
        (
            "gh.delete_branch",
            "gh pr merge",
            "gh pr merge 7 -d",
            Truth::Yes,
        ),
        (
            "gh.watch",
            "gh pr checks",
            "gh pr checks 7 --watch",
            Truth::Yes,
        ),
        ("git.interactive", "git add", "git add -p", Truth::Yes),
        (
            "git.interactive",
            "git commit",
            "git commit --interactive",
            Truth::Yes,
        ),
        ("git.interactive", "git stash", "git stash -p", Truth::Yes),
        ("git.interactive", "git reset", "git reset -p", Truth::Yes),
        (
            "git.interactive",
            "git checkout",
            "git checkout -p",
            Truth::Yes,
        ),
        (
            "git.interactive",
            "git restore",
            "git restore -p",
            Truth::Yes,
        ),
        ("git.interactive", "git clean", "git clean -i", Truth::Yes),
        ("git.interactive", "git add", "git add .", Truth::No),
        ("git.abort", "git rebase", "git rebase --abort", Truth::Yes),
        ("git.abort", "git am", "git am --abort", Truth::Yes),
        ("git.abort", "git merge", "git merge main", Truth::No),
        (
            "git.sets_identity",
            "git",
            "git -c user.email=x commit -m m",
            Truth::Yes,
        ),
        (
            "git.sets_identity",
            "git",
            "git config user.name x",
            Truth::Yes,
        ),
        (
            "git.sets_identity",
            "git",
            "git -c author.name=x commit -m m",
            Truth::Yes,
        ),
        (
            "git.sets_identity",
            "git",
            "GIT_COMMITTER_NAME=x git commit -m m",
            Truth::Yes,
        ),
        ("git.sets_identity", "git", "git commit -m m", Truth::No),
    ] {
        let message = refused(retired, &command(subject)).message;
        let conditions = recipe_conditions(&message);
        let Some((condition, _)) = conditions.first() else {
            panic!("no condition in {message:?}");
        };
        expect_that!(
            truth(condition, subject, &none, shell),
            ok(eq(&expected)),
            "{retired}: {shell}"
        );
    }
}

/// The condition the message for `tmux.kills_default_server` suggests holds where a
/// `kill-server` reaches the default server, by default or by name, and not for a server a
/// label or a socket names.
#[gtest]
fn the_default_server_recipe_reads_the_socket_options() {
    let none = BTreeMap::new();
    let message = refused("tmux.kills_default_server", &command("tmux")).message;
    let conditions = recipe_conditions(&message);
    let [(condition, _)] = conditions.as_slice() else {
        panic!("one condition in {message:?}");
    };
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
        // A rule on every git call reads the checkout's names, unknown where a call has none; a
        // rule on a subcommand that has no checkout cannot.
        ("git.checkout", "git", "git init"),
        ("git.pushed", "git push", "git fetch"),
        ("git.deleted", "git push", "git fetch"),
        ("git.remote_default", "git push", "git fetch"),
        ("git.pinned_lease", "git push", "git fetch"),
        ("git.push_repo", "git push", "git fetch"),
        ("git.repo", "git", "git clone"),
        ("git.remotes", "git", "git help"),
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
        let loads = Condition::compile(
            &compared,
            &command(provider),
            &none,
            &BTreeMap::new(),
            Path::new(""),
        )
        .map(|_| ());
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
        (r#"flag("-C")"#, Truth::Yes),
        (r#"value("-C") == ".""#, Truth::Yes),
        (r#""-C" in flags"#, Truth::Yes),
        (r#"args == ["-C", ".", "--soft"]"#, Truth::Yes),
        (r#"args == ["--soft"]"#, Truth::No),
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
            r#"args == ["-n", "default", "pods"]"#,
            "kubectl get",
            &none,
            "kubectl -n default get pods"
        ),
        ok(eq(&Truth::Yes))
    );
    // A word of the same text elsewhere leaves unclear which one is the verb.
    expect_that!(
        truth(
            r#"args == ["-n", "get", "pods"]"#,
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
            r#"value("--method") == "GET""#,
            "gh api",
            "gh api -X GET repos/o/r",
            Truth::Yes,
        ),
        (
            r#"value("--method") == "GET""#,
            "gh api",
            "gh api --method POST repos/o/r",
            Truth::No,
        ),
        (
            r#"flag("--paginate")"#,
            "gh api",
            "gh api --paginate repos/o/r",
            Truth::Yes,
        ),
        (
            r#"flags == ["--jq"]"#,
            "gh api",
            "gh api -q .x repos/o/r",
            Truth::Yes,
        ),
        (
            r#"arg("repos/o/r")"#,
            "gh api",
            "gh api -X GET repos/o/r",
            Truth::Yes,
        ),
        (
            r#"arg("pods")"#,
            "kubectl get",
            "kubectl get pods",
            Truth::Yes,
        ),
        (
            r#"arg("pods")"#,
            "kubectl get",
            "kubectl -n default get pods",
            Truth::Yes,
        ),
        (
            r#"arg("default")"#,
            "kubectl get",
            "kubectl -n default get pods",
            Truth::No,
        ),
        (
            r#"value("--namespace") == "default""#,
            "kubectl get",
            "kubectl -n default get pods",
            Truth::Yes,
        ),
        (
            r#"flag("--watch")"#,
            "kubectl get",
            "kubectl get pods -w",
            Truth::Yes,
        ),
        (
            r#"flag("--watch")"#,
            "kubectl get",
            "kubectl get pods",
            Truth::No,
        ),
        // A verb without a table of the model's own keeps its raw words, since a short option
        // of its own may read as a global one: `-l` is `--labels` here, not `--selector`.
        (
            r#"flag("--selector")"#,
            "kubectl expose",
            "kubectl expose deployment demo -l app=demo",
            Truth::Unknown,
        ),
        // cobra looks for no verb after `--`.
        (
            r#"arg("pods")"#,
            "kubectl get",
            "kubectl -- get pods",
            Truth::Unknown,
        ),
        // An option placed before a word the parse cannot read stays given.
        (
            r#"flag("--method")"#,
            "gh api",
            r#"gh api -X GET "$endpoint""#,
            Truth::Yes,
        ),
        (
            r#"flag("--namespace")"#,
            "kubectl get",
            r#"kubectl -n default get pods "$flag""#,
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
        ("watch", r#"watch -- date "$x""#, Truth::Unknown),
        ("watch", "watch date", Truth::No),
        // The environment, inherited by the programs a program starts too.
        ("mytool", r#"export X="$(cat f)"; mytool"#, Truth::Unknown),
        (
            "mytool",
            r#"export X="$(cat f)"; timeout 1 mytool"#,
            Truth::Unknown,
        ),
        ("mytool", r#"X="$(cat f)" timeout 1 mytool"#, Truth::Unknown),
        // A number is no code.
        ("mytool", r#"export n; : "$((n=1+2))"; mytool"#, Truth::No),
        ("mytool", r#"X="$(cat f)"; mytool"#, Truth::No),
        ("mytool", "export X=1; mytool", Truth::No),
        (
            "mytool",
            r#"export x=old; unset x; x="$(cat f)"; mytool"#,
            Truth::No,
        ),
        // A descriptor above 2 the command fills with made text.
        ("bash", r#"bash /dev/fd/3 3<<<"$(cat f)""#, Truth::Unknown),
        ("bash", r#"bash -s 3<<<"$(cat f)" <&3"#, Truth::Unknown),
        (
            "bash",
            r#"bash --rcfile /dev/fd/3 -ic 'echo main' 3<<<"$(cat f)""#,
            Truth::Unknown,
        ),
        (
            "source",
            r#"source /dev/fd/3 3<<<"$(cat f)""#,
            Truth::Unknown,
        ),
        (
            "bash",
            indoc! {"
            bash /dev/fd/3 3<<'EOF'
            echo x
            EOF"},
            Truth::No,
        ),
        ("bash", "bash ./build.sh", Truth::No),
        // Stdin read by name is the stream it is.
        ("bash", "cat f | bash /dev/stdin", Truth::Yes),
        ("bash", "bash /dev/stdin <<< 'echo hi'", Truth::No),
        ("jq", "jq -r . /dev/stdin <<< '{}'", Truth::No),
        ("bash", r#"cat f | bash < "/dev/stdin""#, Truth::Yes),
        ("python3", "cat f | python3 /dev/stdin", Truth::Yes),
        ("bash", r#"bash /dev/fd/2 2<<<"$(cat f)""#, Truth::Unknown),
        ("bash", r#"bash /dev/fd/1 1<<<"$(cat f)""#, Truth::Unknown),
        // A function's `local` and `unset` end with it, and the export comes back.
        (
            "mytool",
            r#"export x="$(cat f)"; f() { local x=literal; unset x; }; f; mytool"#,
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
        (r#"tmux run-shell "$script""#, Truth::Unknown),
        ("curl -s x | mytool", Truth::Unknown),
        (r#"mytool "$x""#, Truth::Unknown),
        ("mytool build", Truth::No),
        // No file here is trusted, so cat's model may not describe the file that runs.
        (r#"cat "$file""#, Truth::Unknown),
        ("cat file", Truth::No),
        (r#"sh -c "$script""#, Truth::Yes),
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
        ("uv", r#"uv pip install "$x""#, Truth::Unknown),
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
        ("cat", r#"uv run cat "$x""#, Truth::Unknown),
        ("uv", r#"uv run cat "$x""#, Truth::Unknown),
        ("uv", "uv run pytest", Truth::No),
        ("cat", r#"cat "$x""#, Truth::No),
        // A setting git's own options give, and subcommands that run what their words name
        (
            "git",
            r#"git -c "core.editor=$editor" commit"#,
            Truth::Unknown,
        ),
        ("git", r#"git rebase -x "$check" main"#, Truth::Unknown),
        ("git", r#"git submodule foreach "$script""#, Truth::Unknown),
        ("git", "git commit -m x", Truth::No),
        ("git", "git rebase main", Truth::No),
        // jq's filter, which is code
        ("jq", r#"jq -n --args "$filter""#, Truth::Unknown),
        ("jq", r#"jq -n "$filter""#, Truth::Unknown),
        ("jq", r#"jq -n -- "$filter""#, Truth::Unknown),
        ("jq", "jq -n '1+1'", Truth::No),
        ("jq", "cat f.json | jq .", Truth::No),
        // Options the table does not hold, which may name a program
        (
            "rg",
            r#"rg --pre "$filter" --pre-glob '*.pdf' needle ."#,
            Truth::Unknown,
        ),
        ("rg", "rg needle .", Truth::No),
        (
            "sort",
            r#"sort --compress-program "$helper" -S 1K input.txt"#,
            Truth::Unknown,
        ),
        ("sort", "sort input.txt", Truth::No),
        // The command a container runs
        (
            "kubectl",
            r#"kubectl exec pod -- sh -c "$x""#,
            Truth::Unknown,
        ),
        ("kubectl", "kubectl exec pod -- ls", Truth::No),
        (
            "kubectl",
            "cat run.sh | kubectl exec -i pod -- sh",
            Truth::Unknown,
        ),
        // The keys tmux types into a pane
        ("tmux", r#"tmux send-keys "$x" Enter"#, Truth::Unknown),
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
            r#"git.config == ["user.name"]"#,
            "git -c User.Name=a commit -m x",
            Truth::Yes,
        ),
        (
            r#"git.config == ["url.Foo.insteadof"]"#,
            "git -c url.Foo.insteadOf=x fetch",
            Truth::Yes,
        ),
        (
            r#"git.config == ["core.pager", "user.email"]"#,
            "git -c core.pager -c core.pager=cat --config-env=user.email=E commit",
            Truth::No,
        ),
        (
            r#"git.config == ["core.pager", "user.email"]"#,
            "git -c core.pager --config-env=user.email=E commit",
            Truth::Yes,
        ),
        ("git.config == []", "git commit -m x", Truth::Yes),
        // An included file may set any key.
        (
            r#""user.name" in git.config"#,
            "git -c include.path=/tmp/x commit -m x",
            Truth::Unknown,
        ),
        (
            r#""user.name" in git.config"#,
            "git config includeIf.gitdir:/w/.path /tmp/x",
            Truth::Unknown,
        ),
        // The keys `git config` writes or removes, and none for a read
        (
            r#"git.config == ["user.email"]"#,
            "git config --global user.email a",
            Truth::Yes,
        ),
        (
            r#"git.config == ["user.name"]"#,
            "git config set --file f user.name a",
            Truth::Yes,
        ),
        (
            r#"git.config == ["user.name"]"#,
            "git config --add user.name a",
            Truth::Yes,
        ),
        (
            r#"git.config == ["user.name"]"#,
            "git config --unset user.name",
            Truth::Yes,
        ),
        (
            r#"git.config == ["user.name"]"#,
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
            r#"git.config == ["set"]"#,
            "git config --file f set user.name a",
            Truth::Yes,
        ),
        // Unknown where a key's text is, or a form names no single key
        ("git.config == []", r#"git -c "$k" commit"#, Truth::Unknown),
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
            r#"git.env == ["GIT_AUTHOR_NAME"]"#,
            "GIT_AUTHOR_NAME=a git commit -m x",
            Truth::Yes,
        ),
        (
            r#"git.env == ["GIT_CONFIG_COUNT"]"#,
            "GIT_CONFIG_COUNT=1 git commit",
            Truth::Yes,
        ),
        ("git.env == []", "git commit -m x", Truth::Yes),
        // A rule on the identity a commit carries
        (
            r#""user.name" in git.config || git.env.exists(v, v.startsWith("GIT_AUTHOR_"))"#,
            "GIT_AUTHOR_NAME=a git commit -m x",
            Truth::Yes,
        ),
        (
            r#""user.name" in git.config || git.env.exists(v, v.startsWith("GIT_AUTHOR_"))"#,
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
            r#"flag("--abort")"#,
            "git rebase",
            "git rebase --abort",
            Truth::Yes,
        ),
        (
            r#"flag("--abort")"#,
            "git rebase",
            "git rebase --abo",
            Truth::Yes,
        ),
        (
            r#"flag("--abort")"#,
            "git rebase",
            "git rebase -i main",
            Truth::No,
        ),
        (
            r#"flag("--abort")"#,
            "git rebase",
            "git rebase --frobnicate --abort",
            Truth::Unknown,
        ),
        (
            r#"flag("--abort")"#,
            "git merge",
            "git merge --abort",
            Truth::Yes,
        ),
        (
            r#"flag("--abort")"#,
            "git merge",
            "git merge --no-ff x",
            Truth::No,
        ),
        (
            r#"flag("--abort")"#,
            "git cherry-pick",
            "git cherry-pick --abort",
            Truth::Yes,
        ),
        (
            r#"flag("--abort")"#,
            "git cherry-pick",
            "git cherry-pick -x abc",
            Truth::No,
        ),
        (
            r#"flag("--abort")"#,
            "git revert",
            "git revert --abort",
            Truth::Yes,
        ),
        (
            r#"flag("--abort")"#,
            "git revert",
            "git revert HEAD",
            Truth::No,
        ),
        (r#"flag("--abort")"#, "git am", "git am --abort", Truth::Yes),
        (
            r#"flag("--abort")"#,
            "git am",
            "git am -3 x.patch",
            Truth::No,
        ),
        (r#"flag("--patch")"#, "git add", "git add -p", Truth::Yes),
        (r#"flag("--patch")"#, "git add", "git add .", Truth::No),
        (
            r#"flag("--patch")"#,
            "git commit",
            "git commit -p",
            Truth::Yes,
        ),
        (
            r#"flag("--patch")"#,
            "git commit",
            "git commit -am x",
            Truth::No,
        ),
        (
            r#"flag("--patch")"#,
            "git reset",
            "git reset -p",
            Truth::Yes,
        ),
        (
            r#"flag("--patch")"#,
            "git reset",
            "git reset --hard",
            Truth::No,
        ),
        (
            r#"flag("--patch")"#,
            "git checkout",
            "git checkout -p",
            Truth::Yes,
        ),
        (
            r#"flag("--patch")"#,
            "git checkout",
            "git checkout main",
            Truth::No,
        ),
        (
            r#"flag("--patch")"#,
            "git restore",
            "git restore -p .",
            Truth::Yes,
        ),
        (
            r#"flag("--patch")"#,
            "git restore",
            "git restore x",
            Truth::No,
        ),
        (
            r#"flag("--patch")"#,
            "git stash",
            "git stash -p",
            Truth::Yes,
        ),
        (r#"flag("--patch")"#, "git stash", "git stash", Truth::No),
        (
            r#"flag("--patch")"#,
            "git stash",
            "git stash pop --index",
            Truth::No,
        ),
        // `show` and `list` hand their options to diff and log, which the model does not read.
        (
            r#"flag("--patch")"#,
            "git stash",
            "git stash show -p",
            Truth::Unknown,
        ),
        (
            r#"flag("--patch")"#,
            "git stash",
            "git stash list",
            Truth::No,
        ),
        (
            r#"flag("--patch")"#,
            "git stash",
            "git stash show --frobnicate",
            Truth::Unknown,
        ),
        (
            r#"flag("--interactive", "--patch")"#,
            "git clean",
            "git clean -i",
            Truth::Yes,
        ),
        (
            r#"flag("--interactive", "--patch")"#,
            "git clean",
            "git clean -fd",
            Truth::No,
        ),
        (
            r#"flag("--interactive", "--patch")"#,
            "git commit",
            "git commit --interactive",
            Truth::Yes,
        ),
        (
            r#"flag("--interactive")"#,
            "git rebase",
            "git rebase -i main",
            Truth::Yes,
        ),
        (
            r#"flag("--delete-branch")"#,
            "gh pr merge",
            "gh pr merge 5 -d",
            Truth::Yes,
        ),
        (
            r#"flag("--watch")"#,
            "gh pr checks",
            "gh pr checks 5 --watch",
            Truth::Yes,
        ),
        (
            r#"flag("--watch")"#,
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
    let error = refused(
        indoc! {r#"
        flag("--squash")
          && git.nope"#},
        &command("git push"),
    );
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
            r#"!("user.name" in git.config)"#,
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
            r#"flag("--squash")"#,
            "gh pr merge 12 --body --squash",
            Truth::No,
        ),
        (r#"flag("--squash")"#, "gh pr merge 12 -s", Truth::Yes),
        (r#"flag("--squash")"#, "gh pr merge 12", Truth::No),
        (
            r#"args == ["12", "--squash"]"#,
            "gh pr merge 12 --squash",
            Truth::Yes,
        ),
        (r#"args == ["12"]"#, "gh pr merge $n", Truth::Unknown),
        ("args.exists(a, a in numbers)", "gh pr merge 12", Truth::Yes),
        (
            r#"args.all(a, a.startsWith("1"))"#,
            "gh pr merge 12 14",
            Truth::Yes,
        ),
        (
            r#"args.all(a, a.matches("^[0-9]+$"))"#,
            "gh pr merge 12 --squash",
            Truth::No,
        ),
        (
            r#"args.exists(a, a == "12")"#,
            "gh pr merge $n",
            Truth::Unknown,
        ),
        (r#""12" in args"#, "gh pr merge $n", Truth::Unknown),
    ] {
        expect_that!(
            truth(source, merge, &repos, shell),
            ok(eq(&expected)),
            "{source} on {shell}"
        );
    }
}

/// A repository name is compared only with text that can be one, so that a list with a name no
/// repository has, as in capitals, does not load rather than never match.
#[gtest]
fn a_repository_name_is_compared_with_repository_names() {
    for name in ["gh.repo", "git.repo", "git.push_repo"] {
        let subject = command(if name == "gh.repo" {
            "gh pr merge"
        } else {
            "git push"
        });
        let problem = |source: &str, lists: &BTreeMap<String, Vec<String>>| {
            Condition::compile(source, &subject, lists, &BTreeMap::new(), Path::new(""))
                .err()
                .map(|error| error.message)
        };
        for (entry, wanted) in [
            ("acme/tool", None),
            (
                "Acme/Tool",
                Some(r#"is equal to "Acme/Tool"; write "acme/tool""#),
            ),
            ("github.com/acme/tool", Some(r#"write "acme/tool""#)),
            ("acme/tool.git", Some(r#"write "acme/tool""#)),
            (
                "https://github.com/Acme/Tool.git",
                Some(r#"write "acme/tool""#),
            ),
            ("github.com/acme", Some("is no repository name")),
            ("tool", Some("is no repository name")),
            ("acme/*", Some("`matches_glob()` takes globs")),
        ] {
            let lists = lets(&[("repos", &["acme/app", entry])]);
            for source in [
                format!("{name} in repos"),
                format!("{name} in [{entry:?}]"),
                format!("{name} == {entry:?}"),
                format!("{entry:?} != {name}"),
            ] {
                let message = problem(&source, &lists);
                match wanted {
                    Some(wanted) => {
                        expect_that!(message, some(contains_substring(wanted)), "{source}");
                    }
                    None => expect_that!(message, none(), "{source}"),
                }
            }
            // The same list may hold anything where no repository name is looked for in it.
            expect_that!(problem("args.exists(a, a in repos)", &lists), none());
        }
        let none_listed = lets(&[]);
        for (source, wanted) in [
            (
                format!("{name} in args"),
                "is looked for in a `[let]` list or a list of names in quotes",
            ),
            (
                format!("args.exists(a, a == {name})"),
                "this is a string, where a repository name belongs",
            ),
            (
                format!("{name} == true"),
                "this is a boolean, where a repository name belongs",
            ),
        ] {
            expect_that!(
                problem(&source, &none_listed),
                some(contains_substring(wanted)),
                "{source}"
            );
        }
        // As text, a repository name is read as any other.
        for source in [
            format!(r#"{name}.startsWith("acme/")"#),
            format!(r#"{name}.endsWith("/tool")"#),
            format!(r#"{name}.matches("^acme/")"#),
            format!(r#"{name}.matches_glob("acme/*")"#),
        ] {
            expect_that!(problem(&source, &none_listed), none(), "{source}");
        }
    }
}

/// `matches_glob()` holds for a string that one of its globs matches and none after a `!` does,
/// in any order.
#[gtest]
fn a_string_matches_a_list_of_globs() {
    let lists = lets(&[
        ("repos", &["acme/*", "!acme/handbook"]),
        ("swapped", &["!acme/handbook", "acme/*"]),
        ("closed", &["!acme/secret"]),
        ("none", &[]),
    ]);
    for (repo, expected) in [
        ("github.com/acme/tool", Truth::Yes),
        ("github.com/acme/handbook", Truth::No),
        ("github.com/acme-labs/tool", Truth::No),
        (r#""$repo""#, Truth::Unknown),
    ] {
        let shell = format!("gh pr merge 1 --repo {repo}");
        for source in [
            "gh.repo.matches_glob(repos)",
            "gh.repo.matches_glob(swapped)",
            r#"gh.repo.matches_glob("acme/*", closed, "!acme/hand*")"#,
        ] {
            expect_that!(
                truth(source, "gh pr merge", &lists, &shell),
                ok(eq(&expected)),
                "{source} on {shell}"
            );
        }
    }
    for (source, expected) in [
        (r#"args.all(a, a.matches_glob("1*"))"#, Truth::Yes),
        (r#"args.all(a, a.matches_glob("1*", "!14"))"#, Truth::No),
        ("args.exists(a, a.matches_glob(none))", Truth::No),
    ] {
        expect_that!(
            truth(source, "gh pr merge", &lists, "gh pr merge 12 14"),
            ok(eq(&expected)),
            "{source}"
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
            r#"value("-L") == "agent-x""#,
            "tmux kill-server",
            "tmux -L agent-x kill-server",
            Truth::Yes,
        ),
        (
            r#"value("-L") == """#,
            "tmux kill-server",
            "tmux kill-server",
            Truth::Yes,
        ),
        (
            r#"value("-L") == """#,
            "tmux kill-server",
            r#"tmux -L "$l" kill-server"#,
            Truth::Unknown,
        ),
        (
            r#"flags == ["--squash"]"#,
            "gh pr merge",
            "gh pr merge 12 -s",
            Truth::Yes,
        ),
        (
            r#"flags.all(f, f in ["--body"])"#,
            "gh pr merge",
            "gh pr merge 12 --body x --bogus",
            Truth::Unknown,
        ),
        // A variable may take a predicate's name, which a call resolves apart.
        (
            r#"flags.all(flag, flag in ["--squash"])"#,
            "gh pr merge",
            "gh pr merge 12 --squash",
            Truth::Yes,
        ),
        // A negation is its own option, which an allow names itself.
        (
            r#"flags == ["--no-patch"]"#,
            "git add",
            "git add --no-patch x",
            Truth::Yes,
        ),
        (
            r#""-C" in flags"#,
            "git branch",
            "git -C . branch",
            Truth::Yes,
        ),
        // An option placed before a word that may be `--` stays given.
        (
            r#"flag("--patch")"#,
            "git add",
            r#"git add -p "$f""#,
            Truth::Yes,
        ),
        (
            r#"flag("--patch")"#,
            "git add",
            r#"git add "$f" -p"#,
            Truth::Unknown,
        ),
        // Without a model or a table, `--help` may be another option's value.
        (
            r#"flag("--help")"#,
            "claude",
            "claude -p x --append-system-prompt --help",
            Truth::Unknown,
        ),
        // git's `-C` and `git branch -C` are two options.
        (
            r#"flags.all(f, f in ["-C"])"#,
            "git branch",
            "git -C . branch -C a b",
            Truth::Unknown,
        ),
        // A value given, even an empty one, is not one left out.
        (
            r#"value("-C") == "HEAD""#,
            "git commit",
            "git -C '' commit -C HEAD",
            Truth::Unknown,
        ),
        // An abbreviation names its option, and a switch has no value to read.
        (
            r#"value("--col") == "always""#,
            "grep",
            "grep --col=always x notes.txt",
            Truth::Yes,
        ),
        (
            r#"value("--watch") == """#,
            "gh pr checks",
            "gh pr checks 12 --watch=true",
            Truth::Unknown,
        ),
        (
            r#"flag("--quiet")"#,
            "grep",
            r#"grep -q "$p" notes.txt"#,
            Truth::Yes,
        ),
        // Two spellings or a negation of one option are that option given twice.
        (
            r#"value("--col") == "always""#,
            "grep",
            "grep --col=always --color=never x notes.txt",
            Truth::Unknown,
        ),
        (
            r#"value("--color") == "always""#,
            "git branch",
            "git branch --color=always --no-color --list",
            Truth::Unknown,
        ),
        (
            r#"value("-w") == """#,
            "gh pr checks",
            "gh pr checks 12 --web=false",
            Truth::Unknown,
        ),
        (
            r#"value("--no-web") == """#,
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
            r#"flag("--force", "-f")"#,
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

/// `flag()` compares the known start of a value of unknown text.
#[gtest]
fn flag_compares_the_known_start_of_a_value() {
    let none = BTreeMap::new();
    for (source, shell, expected) in [
        (
            r#"flag("--namespace=prod")"#,
            r#"kubectl --namespace="team-${team}" get pods"#,
            Truth::No,
        ),
        (
            r#"flag("--namespace=")"#,
            r#"kubectl --namespace="team-${team}" get pods"#,
            Truth::No,
        ),
        (
            r#"flag("--namespace=prod")"#,
            r#"kubectl --namespace="prod${suffix}" get pods"#,
            Truth::Unknown,
        ),
    ] {
        expect_that!(
            truth(source, "kubectl get", &none, shell),
            ok(eq(&expected)),
            "{source} on {shell}"
        );
    }
}

/// A comparison of `value()` with a string, or `startsWith`, is settled by how a value of unknown
/// text starts where every value that starts so gives the same answer, and any other use of it
/// stays unknown.
#[gtest]
fn value_compares_the_known_start() {
    let none = BTreeMap::new();
    let team = r#"kubectl --namespace="team-${team}" get pods"#;
    for (source, expected) in [
        (r#"value("--namespace") == "prod""#, Truth::No),
        (r#""prod" == value("--namespace")"#, Truth::No),
        (r#"value("--namespace") != "prod""#, Truth::Yes),
        (r#"value("--namespace") == "team-prod""#, Truth::Unknown),
        (r#"!(value("--namespace") == "team-prod")"#, Truth::Unknown),
        (r#"value("--namespace").startsWith("team-")"#, Truth::Yes),
        (
            r#"value("--namespace").startsWith("team-a")"#,
            Truth::Unknown,
        ),
        (r#"value("--namespace").startsWith("prod")"#, Truth::No),
        (r#"value("--namespace") in ["prod"]"#, Truth::Unknown),
    ] {
        expect_that!(
            truth(source, "kubectl get", &none, team),
            ok(eq(&expected)),
            "{source}"
        );
    }
    expect_that!(
        truth(
            r#"value("--namespace") == "prod""#,
            "kubectl get",
            &none,
            "kubectl --namespace=prod get pods"
        ),
        ok(eq(&Truth::Yes))
    );
}

/// `dynamic_code` is a name every execution has.
#[gtest]
fn every_execution_has_dynamic_code() {
    let none = BTreeMap::new();
    expect_that!(truth("dynamic_code", "*", &none, "ls"), ok(eq(&Truth::No)));
    expect_that!(
        truth("dynamic_code", "*", &none, r#"sh -c "$(curl -s x)""#),
        ok(eq(&Truth::Yes))
    );
}

/// `inside()` reads an access's path, by the name it is written as and the file it leads to.
#[gtest]
fn inside_reads_the_path_of_an_access() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [fixture]
        paths = ["/w/.env", "/w/README.md"]

        [let]
        secrets = ["**/.env"]
        elsewhere = ["/elsewhere/**"]

        [[rule]]
        access = ["read"]
        when = "inside(secrets) || inside(elsewhere)"
        then = "deny"
    "#})?;
    let world = World::example(&policy);
    let locations = Locations::new(&policy, &world.context, &world.filesystem);
    let condition = Condition::compile(
        "inside(secrets)",
        &Subject::Access(vec![EffectKind::Read]),
        &lets(&[("secrets", &["**/.env"])]),
        &BTreeMap::new(),
        Path::new(""),
    )
    .map_err(|err| err.message)
    .or_fail()?;
    let changes = Changes::default();
    let fs = FsView {
        fs: &world.filesystem,
        changes: &changes,
        lookups: &crate::repo::Lookups::default(),
    };
    let run = runs("cat README.md").into_iter().next().or_fail()?;
    // Each call keeps its own answer: the first is false and the second true.
    for (source, expected) in [
        ("inside(elsewhere) && inside(workspace)", Truth::No),
        ("inside(elsewhere) || inside(workspace)", Truth::Yes),
    ] {
        let both = Condition::compile(
            source,
            &Subject::Access(vec![EffectKind::Read]),
            &lets(&[("elsewhere", &["/elsewhere/**"])]),
            &BTreeMap::new(),
            Path::new(""),
        )
        .map_err(|err| err.message)
        .or_fail()?;
        let answer = both.evaluate(&View::Access {
            effect: run.effects.first().or_fail()?,
            run: &run,
            policy: &policy,
            locations: &locations,
            fs: &fs,
            origin: &origin(&request("cat", &world)),
        });
        expect_that!(answer, ok(eq(&expected)), "for {source:?}");
    }
    for (shell, expected) in [("cat .env", Truth::Yes), ("cat README.md", Truth::No)] {
        let run = runs(shell).into_iter().next().or_fail()?;
        let effect = run.effects.first().or_fail()?;
        let answer = condition.evaluate(&View::Access {
            effect,
            run: &run,
            policy: &policy,
            locations: &locations,
            fs: &fs,
            origin: &origin(&request("cat", &world)),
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

    fn list(&self, path: &AbsPath, limit: usize) -> Option<Vec<String>> {
        self.listed.borrow_mut().push(path.as_str().to_owned());
        self.inner.list(path, limit)
    }
}

/// A predicate in a branch CEL skips lists nothing, and a decision lists each directory once,
/// however many patterns check the tree.
#[gtest]
fn queries_run_only_when_read_and_list_each_directory_once() -> Result<()> {
    let files: Vec<String> = (0..2000)
        .map(|index| format!(r#""/w/big/d{}/f{index}""#, index / 50))
        .collect();
    let policy = Policy::parse(&indoc::formatdoc!(
        r#"
            [fixture]
            paths = ["/w/.env", {}]

            [let]
            broad = ["**/never-there"]
            other = ["**/also-never-there"]
            secrets = ["**/.env"]

            [[rule]]
            access = ["read"]
            when = "inside(broad) || inside(other) || inside(secrets)"
            then = "deny"
        "#,
        files.join(", ")
    ))?;
    let world = World::example(&policy);
    let locations = Locations::new(&policy, &world.context, &world.filesystem);
    let run = runs_in(&policy, "grep -r x .")
        .into_iter()
        .next()
        .or_fail()?;
    let effect = run.effects.first().or_fail()?;
    // Patterns that may match anywhere below, so a query on one lists the large directory.
    let lists = lets(&[
        ("broad", &["**/never-there"]),
        ("other", &["**/also-never-there"]),
        ("secrets", &["**/.env"]),
    ]);
    for (source, expected, lists_big) in [
        (
            "(false && inside(broad)) || inside(secrets)",
            Truth::Yes,
            false,
        ),
        ("inside(workspace) || inside(broad)", Truth::Yes, false),
        ("inside(broad) || true", Truth::Yes, false),
        ("inside(broad) || inside(secrets)", Truth::Yes, true),
        ("inside(broad) || inside(other)", Truth::No, true),
    ] {
        let counting = Counting {
            inner: &world.filesystem,
            listed: RefCell::new(Vec::new()),
        };
        let changes = Changes::default();
        let fs = FsView {
            fs: &counting,
            changes: &changes,
            lookups: &crate::repo::Lookups::default(),
        };
        let condition = Condition::compile(
            source,
            &Subject::Access(vec![EffectKind::Read]),
            &lists,
            &BTreeMap::new(),
            Path::new(""),
        )
        .map_err(|err| err.message)
        .or_fail()?;
        let answer = condition.evaluate(&View::Access {
            effect,
            run: &run,
            policy: &policy,
            locations: &locations,
            fs: &fs,
            origin: &origin(&request("cat", &world)),
        });
        expect_that!(answer, ok(eq(&expected)), "{source}");
        let listed = counting.listed.borrow();
        let big = listed.iter().any(|path| path.starts_with("/w/big"));
        expect_that!(big, eq(lists_big), "{source} lists /w/big");
        let distinct: BTreeSet<&String> = listed.iter().collect();
        expect_that!(
            distinct.len(),
            eq(listed.len()),
            "{source} lists each directory once"
        );
    }
    Ok(())
}

/// A call that CEL meets only after an unknown name is still answered: `x || unknown` is true
/// when `x` is.
#[gtest]
fn calls_behind_an_unknown_are_answered() {
    let none = BTreeMap::new();
    for (source, expected) in [
        (r#"flag("-q") || git.force"#, Truth::Yes),
        (r#"git.force || flag("-q")"#, Truth::Yes),
        (r#"git.force && flag("--dry-run")"#, Truth::No),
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
        // BSD sed's options end at its script, GNU's do not, so where sed is BSD's the readings
        // disagree.
        (
            r#"arg("d")"#,
            "sed",
            "sed p -e d",
            if cfg!(any(target_os = "linux", target_os = "windows")) {
                Truth::No
            } else {
                Truth::Unknown
            },
        ),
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

/// `hellnah reference` lists each name with the calls that provide it, worked out from the
/// list the load checks a condition against, and the docs describe every name it lists.
#[gtest]
fn the_reference_lists_every_name_with_its_providers() {
    let lines = super::reference(None);
    let providers = |name: &str| {
        lines
            .iter()
            .find(|line| line.name == name)
            .map(|line| line.providers.as_str())
    };
    expect_that!(providers("git.force"), some(eq("git push")));
    expect_that!(providers("git.config"), some(eq("every git call")));
    expect_that!(
        providers("git.checkout"),
        some(eq(
            "`git` alone, and every git command hellnah knows but clone, help, init, version"
        ))
    );
    expect_that!(providers("gh.repo"), some(eq("gh pr merge")));
    expect_that!(
        providers("kubectl.reads_secrets"),
        some(eq(
            "`kubectl` alone, and every kubectl command hellnah knows"
        ))
    );
    expect_that!(providers("read_only"), some(contains_substring(r#""*""#)));
    expect_that!(providers("workspace"), some(eq("inside() and outside()")));
    let gh = super::reference(Some("gh"));
    expect_that!(
        gh.iter().any(|line| line.name.starts_with("git.")),
        eq(false)
    );
    let mut table = String::new();
    for line in &lines {
        writeln!(
            table,
            "| `{}` | {} | {} |",
            line.name, line.kind, line.providers
        )
        .expect("a String takes every write");
    }
    // A Windows checkout may end the page's lines with CRLF.
    let page = include_str!("../../../../docs/content/docs/reference.md").replace("\r\n", "\n");
    let generated = page.split_once("-->\n").map(|(_, generated)| generated);
    expect_that!(
        generated
            == Some(&indoc::formatdoc!(
                "
                    | Name | Type | Provided by |
                    | --- | --- | --- |
                    {table}"
            )),
        eq(true),
        indoc! {"
            docs/content/docs/reference.md differs from `hellnah reference`; its table is:
            {}"},
        table
    );
    let docs = [
        include_str!("../../../../docs/content/docs/policy.md"),
        include_str!("../../../../docs/content/docs/commands.md"),
    ]
    .concat();
    for line in lines.iter().filter(|line| line.name.contains('.')) {
        expect_that!(
            docs.contains(&format!("`{}`", line.name)),
            eq(true),
            "{} is not in the docs",
            line.name
        );
    }
}
