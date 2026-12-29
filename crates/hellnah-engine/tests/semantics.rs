//! The plan's semantics, case by case: the walk, paths, dialects, file tools and allow.

use std::collections::BTreeSet;

use googletest::prelude::*;
use hellnah_engine::{
    AbsPath, Action, Context, CorpusFile, Decision, Dialect, Entry, FileAccess, FileUse,
    Filesystem, Mode, Policy, PolicyFiles, Request, Truth, Verdict,
};
use indoc::{formatdoc, indoc};

/// A policy with one rule per kind of protection the tests below exercise.
const POLICY: &str = indoc! {r#"

    [settings]
    programs = ["/usr/bin/*"]

    [let]
    git_dirs = ["**/.git", "**/.git/**"]
    secrets = ["**/.env"]
    irreplaceable = ["/", "~"]

    [fixture]
    paths = ["/w/.git/HEAD", "/w/build/out.o", "/w/settings", "/w/config/", "/etc/hosts"]
    executables = [
        "/usr/bin/ls",
        "/usr/bin/git",
        "/usr/bin/timeout",
        "/usr/bin/touch",
        "/usr/bin/tee",
        "/usr/bin/nohup",
        "/w/tee",
    ]
    links = { "/w/.env" = "settings", "/w/out" = "/etc" }
    devices = ["/dev/null"]

    [[rule]]
    command = "git push"
    when = "git.force"
    then = "deny"

    [[rule]]
    command = "git clean"
    when = "git.clean_deletes"
    then = "deny"

    [[rule]]
    command = "ls"
    then = "allow"

    [[rule]]
    command = "git status"
    then = "allow"

    [[rule]]
    access = ["write", "delete"]
    when = "inside(git_dirs)"
    then = "ask"

    [[rule]]
    access = "read"
    when = "inside(secrets)"
    then = "ask"

    [[rule]]
    access = ["write", "delete"]
    when = "outside(workspace, tmp)"
    then = "ask"

    [[rule]]
    access = "delete"
    when = "inside(irreplaceable)"
    then = "deny"
"#};

fn policy() -> Result<Policy> {
    Ok(Policy::parse(POLICY)?)
}

/// What a command is expected to get: a decision, or `Unknown`, left to the harness because a
/// rule matched it as unknown or part of it is opaque, where `Defer` is left to the harness
/// with nothing unknown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Expect {
    Deny,
    Ask,
    Allow,
    Defer,
    Unknown,
}

use Expect::{Allow, Ask, Defer, Deny, Unknown};

/// Returns what a verdict gives, in the terms of [`Expect`].
fn outcome(verdict: &hellnah_engine::Verdict) -> Expect {
    match verdict.decision {
        Decision::AlwaysDeny => Deny,
        Decision::AskUser => Ask,
        Decision::Allow => Allow,
        // A reason says why every call is not allowed; only these say hellnah could not tell.
        Decision::LetHarnessDecide
            if verdict.reasons.iter().any(|reason| {
                reason.text.starts_with("could not rule out: ")
                    || reason
                        .text
                        .starts_with("part of the command cannot be analyzed: ")
            }) =>
        {
            Unknown
        }
        Decision::LetHarnessDecide => Defer,
    }
}

/// Asserts what each command gets in the example context.
fn assert_decisions(cases: &[(&str, Expect)]) -> Result<()> {
    let policy = policy()?;
    for &(command, expected) in cases {
        let verdict = policy.decide_example(command);
        expect_that!(
            outcome(&verdict),
            eq(expected),
            "for {command:?}: {:?}",
            verdict.reasons
        );
    }
    Ok(())
}

/// Each path through a fork is decided on its own, so one bad branch is enough.
#[gtest]
fn forks_keep_choices_together() -> Result<()> {
    assert_decisions(&[
        (r#"if p; then t=build; else t=.git; fi; rm -rf "$t""#, Ask),
        // The shell writes a redirection itself, so the assignment reaches no program.
        (r#"t=build; : > "$t/x""#, Defer),
        (r#"t=.git; : > "$t/x""#, Ask),
        (
            r#"case $x in a) t=.git;; *) t=build;; esac; rm -rf "$t""#,
            Ask,
        ),
    ])?;
    Ok(())
}

/// `&&` runs the next command only where the first worked; `;` runs it either way.
#[gtest]
fn sequencing_follows_success() -> Result<()> {
    assert_decisions(&[
        ("cd .. && rm -rf w2", Ask),
        // `nowhere` may be made by an earlier step, from where `..` leads anywhere.
        ("cd nowhere && rm -rf ../x", Unknown),
        ("cd nowhere; rm -rf ../x", Ask),
        ("cd nowhere || rm -rf /", Deny),
        // `cd` into a directory the user may search works, so what runs only where it failed
        // never runs.
        ("cd build || rm -rf /", Defer),
    ])?;
    Ok(())
}

/// The kernel resolves a relative path from the directory a `cd` entered, while `cd ..` goes
/// back along the name.
#[gtest]
fn cd_keeps_the_name_and_the_directory() -> Result<()> {
    assert_decisions(&[
        // `out` leads to `/etc`, so `../hosts` from there is `/hosts`.
        ("cd out && rm -f ../hosts", Ask),
        ("cd out && cd .. && rm -f hosts", Defer),
        ("cd -P out && cd .. && rm -f hosts", Ask),
    ])?;
    Ok(())
}

/// `cd -` enters `$OLDPWD`, which a `cd`, `pushd` or `popd` before it sets and the shell hands
/// to the shells it starts, while `popd +1` and `pushd -n` leave it as it was.
#[gtest]
fn cd_dash_enters_the_previous_directory() -> Result<()> {
    assert_decisions(&[
        ("cd /w/config && cd / && cd - && rm -rf build", Defer),
        ("cd / && cd /w/config && cd -- - && rm -rf build", Ask),
        (
            "cd /w/config && cd / && sh -c 'cd - && rm -rf build'",
            Defer,
        ),
        (
            "cd /w/config && cd / && timeout 1 sh -c 'cd - && rm -rf build'",
            Defer,
        ),
        ("cd / && popd +1 && cd - && rm -rf build", Unknown),
        ("cd /w/config && pushd / && cd - && rm -rf build", Defer),
        ("cd /w/config && pushd -- / && cd - && rm -rf build", Defer),
        ("cd /w/config && popd +0 && cd - && rm -rf build", Defer),
        (
            "cd / && pushd -n /w/config && cd - && rm -rf build",
            Unknown,
        ),
        (
            "cd / && pushd -q /w/config && cd - && rm -rf build",
            Unknown,
        ),
    ])?;
    Ok(())
}

/// A program gets the `OLDPWD` the harness reported unchanged, which is no text the command
/// made, and the one a `cd` set, which is known.
#[gtest]
fn a_child_gets_oldpwd_as_no_made_text() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [[rule]]
        command = ["cd", "ls", "timeout", "unset"]
        then = "allow"

        [[rule]]
        command = "*"
        when = "dynamic_code"
        then = "ask"
    "#})?;
    let corpus = CorpusFile::parse(
        "oldpwd.toml",
        indoc! {r#"
            [[scenario]]
            cwd = "/w"
            workspace = "/w"
            path = "/usr/bin"
            exported = ["OLDPWD"]
            fixture.paths = ["/w/src/"]
            fixture.executables = ["/usr/bin/timeout", "/usr/bin/ls"]
            examples = [
              { command = "timeout 5 ls", expect = "allow" },
              { command = "cd /w/src && timeout 5 ls", expect = "allow" },
              { command = "unset OLDPWD && timeout 5 ls", expect = "allow" },
            ]
        "#},
    )?;
    for case in corpus.cases() {
        let verdict = case.decide(&policy, &case.action);
        expect_that!(
            verdict.decision,
            eq(case.expect),
            "line {}: {:?}",
            case.line,
            verdict.reasons
        );
    }
    Ok(())
}

/// A subshell's directory change stays inside it, while the last pipeline stage may run in the
/// current shell.
#[gtest]
fn scopes_isolate_state() -> Result<()> {
    assert_decisions(&[
        ("(cd ..); rm -rf x", Defer),
        ("echo $(cd ..); rm -rf x", Defer),
        ("echo | cd ..; rm -rf x", Ask),
    ])?;
    Ok(())
}

/// A function body counts where it is called, and a non-literal command name is opaque.
#[gtest]
fn functions_run_at_their_calls() -> Result<()> {
    assert_decisions(&[
        ("f() { rm -rf /; }", Defer),
        ("f() { rm -rf /; }; f", Deny),
        ("$f", Unknown),
        (r#"d=build; f() { local d=.git; }; f; : > "$d/x""#, Defer),
        ("f() { f; }; f", Unknown),
        // Two definitions that print alike are still two functions.
        (
            "if p; then f() { true >.git1 >y; }; else f() { true >.git 1>y; }; fi; f",
            Ask,
        ),
    ])?;
    Ok(())
}

/// Loops run in order over a literal list, and any other loop is opaque.
#[gtest]
fn loops_follow_literal_lists() -> Result<()> {
    assert_decisions(&[
        (r#"for d in build .git; do rm -rf "$d"; done"#, Ask),
        (r#"for x in .git build; do :; done; : > "$x/y""#, Defer),
        (r#"for x in build .git; do :; done; : > "$x/y""#, Ask),
        // A jump out of the loop leaves `x` at the value it had.
        (r#"for x in .git build; do break; done; : > "$x/y""#, Ask),
        ("while true; do rm -rf build; done", Unknown),
        ("while p; do git push -f; done", Deny),
    ])?;
    Ok(())
}

/// A `case` pattern expands only after the bodies before it, and a short-circuit test runs
/// its right side only on some paths.
#[gtest]
fn conditional_expansions_run_in_order() -> Result<()> {
    assert_decisions(&[
        (r#"case $x in a) rm -rf "$d";; ${d:=/}) ;; esac"#, Unknown),
        (
            r#"unset d; [[ -n $x && ${d:=build} ]]; rm -rf "${d:-.git}""#,
            Ask,
        ),
        // Each path's here-string feeds its own shell.
        (
            r#"if p; then c='git push -f'; else c=true; fi; { sh; } <<< "$c""#,
            Deny,
        ),
    ])?;
    Ok(())
}

/// The shell performs redirections whatever the command, globbing their targets, and only a
/// device the filesystem shows is no file.
#[gtest]
fn redirections_act_on_their_own() -> Result<()> {
    assert_decisions(&[
        ("command -v ls > ../x", Ask),
        ("echo hi > .gi*", Ask),
        ("echo hi > /dev/null", Defer),
        ("echo hi > /dev/nul*", Defer),
        // Only root may replace a node in `/dev`, so opaque code before does not reach it.
        (r#"eval "$x"; ls 2>/dev/null"#, Unknown),
    ])?;
    Ok(())
}

/// A variable the policy calls plain changes what no command does, so assigning it, before a
/// program's name or in the shell, leaves the command as decidable as without it, while any
/// other assignment keeps it from being allowed (#91).
#[gtest]
fn plain_variables_leave_a_command_decidable() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]
        plain_variables = ["RUST_LOG", "NO_COLOR"]

        [fixture]
        executables = [
          "/usr/bin/cargo", "/usr/bin/cat", "/usr/bin/env", "/usr/bin/git", "/usr/bin/ls",
          "/usr/bin/timeout",
        ]
        paths = ["/w/color.txt"]

        [[rule]]
        command = ["cargo test", "cat", "export", "printf", "timeout"]
        then = "allow"

        [[rule]]
        command = "ls"
        when = "!dynamic_code"
        then = "allow"

        [[rule]]
        command = "git status"
        when = '"RUST_LOG" in git.env'
        then = "ask"
        else = "allow"

        [[rule]]
        command = "gh pr merge"
        when = 'gh.repo == "o/r"'
        then = "allow"
    "#})?;
    for (command, expected) in [
        ("RUST_LOG=debug cargo test", Allow),
        ("NO_COLOR=1 RUST_LOG=debug cargo test", Allow),
        ("export RUST_LOG=debug; cargo test", Allow),
        ("RUST_LOG=debug; cargo test", Allow),
        ("NO_COLOR=1 timeout 5 ls", Allow),
        ("FOO=1 cargo test", Defer),
        ("RUST_LOG=debug FOO=1 cargo test", Defer),
        ("export FOO=1; cargo test", Unknown),
        // Not before a builtin, which may read any variable.
        ("RUST_LOG=debug printf ok", Unknown),
        // A plain variable carries no code, however it gets its value.
        (r#"RUST_LOG="$(cat color.txt)" ls"#, Allow),
        (r#"export RUST_LOG="$(cat color.txt)"; ls"#, Allow),
        (r#"export RUST_LOG+="$(cat color.txt)"; ls"#, Allow),
        (r#"FOO="$(cat color.txt)" ls"#, Defer),
        // What a call is given stays a fact a rule reads.
        ("RUST_LOG=debug git status", Ask),
        ("env RUST_LOG=debug git status", Ask),
        ("sudo RUST_LOG=debug git status", Ask),
        ("git status", Allow),
        // git's identity variables leave its facts as they are, but no allow holds.
        ("GIT_AUTHOR_NAME=t git status", Defer),
    ] {
        let verdict = policy.decide_example(command);
        expect_that!(
            outcome(&verdict),
            eq(expected),
            "for {command:?}: {:?}",
            verdict.reasons
        );
    }
    // gh still reads the repository the harness reported past a plain variable.
    let corpus = CorpusFile::parse(
        "gh.toml",
        indoc! {r#"
            [[scenario]]
            cwd = "/w"
            workspace = "/w"
            path = "/usr/bin"
            environment = { GH_REPO = "github.com/o/r" }
            fixture.executables = ["/usr/bin/gh", "/usr/bin/git"]
            examples = [
              { command = "NO_COLOR=1 gh pr merge 1", expect = "allow" },
              { command = "FOO=1 gh pr merge 1", expect = "harness" },
            ]
        "#},
    )?;
    for case in corpus.cases() {
        let verdict = case.decide(&policy, &case.action);
        expect_that!(
            verdict.decision,
            eq(case.expect),
            "line {}: {:?}",
            case.line,
            verdict.reasons
        );
    }
    // A variable the shell or the loader reads to decide what runs is never plain.
    for name in [
        "PATH",
        "IFS",
        "BASH_ENV",
        "LD_PRELOAD",
        "DYLD_INSERT_LIBRARIES",
        "path",
        "1X",
        "A-B",
        "SHELL",
        "GIT_DIR",
        "GH_REPO",
        "KUBECONFIG",
        "EDITOR",
        "GCONV_PATH",
        "EXECIGNORE",
    ] {
        let error = Policy::parse(&formatdoc!(
            "
            [settings]
            plain_variables = [{name:?}]
        "
        ))
        .err()
        .map(|error| error.to_string());
        expect_that!(
            error,
            some(contains_substring("plain_variables cannot hold")),
            "for {name}"
        );
    }
    Ok(())
}

/// An entry of `plain_variables` with a value covers the assignment of exactly that text, also of
/// a variable that names a program to run, and leaves every fact that reads the variable (#378).
#[gtest]
fn a_plain_variable_may_be_one_value() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]
        plain_variables = ["GIT_EDITOR=true", "GIT_PAGER=", "FLAGS=-a=b"]

        [fixture]
        executables = ["/usr/bin/cat", "/usr/bin/git", "/usr/bin/make", "/usr/bin/timeout"]

        [[rule]]
        command = ["git commit", "make", "timeout", "export"]
        then = "allow"

        [[rule]]
        command = "*"
        when = "read_only"
        then = "allow"

        [[rule]]
        command = "git rebase"
        when = '"GIT_EDITOR" in git.env'
        then = "ask"
    "#})?;
    for (command, expected) in [
        ("git commit --amend", Allow),
        ("GIT_EDITOR=true git commit --amend", Allow),
        (r#"GIT_EDITOR="true" git commit --amend"#, Allow),
        ("editor=true; GIT_EDITOR=$editor git commit --amend", Allow),
        ("GIT_EDITOR=true timeout 5 git commit --amend", Allow),
        ("export GIT_EDITOR=true; git commit --amend", Allow),
        ("GIT_PAGER= git log", Allow),
        ("FLAGS=-a=b make", Allow),
        // Any other value, or one the walk cannot read, is judged as without the entry.
        ("GIT_EDITOR=./edit.sh git commit --amend", Defer),
        ("GIT_EDITOR=true2 git commit --amend", Defer),
        ("GIT_EDITOR= git commit --amend", Defer),
        ("GIT_EDITOR=$x git commit --amend", Defer),
        (r#"GIT_EDITOR="$(cat e)" git commit --amend"#, Defer),
        ("GIT_EDITOR=true FOO=1 git commit --amend", Defer),
        ("export GIT_EDITOR=./edit.sh; git commit --amend", Unknown),
        (
            "export GIT_EDITOR=true; GIT_EDITOR=vi; git commit --amend",
            Unknown,
        ),
        ("GIT_PAGER=less git log", Defer),
        ("FLAGS=-a make", Defer),
        // The assignment stays a fact a rule reads.
        ("GIT_EDITOR=true git rebase --continue", Ask),
    ] {
        let verdict = policy.decide_example(command);
        expect_that!(
            outcome(&verdict),
            eq(expected),
            "for {command:?}: {:?}",
            verdict.reasons
        );
    }
    for (entry, loads) in [
        ("GIT_SEQUENCE_EDITOR=:", true),
        ("PAGER=cat", true),
        ("PKG_CONFIG=/usr/bin/pkg-config", true),
        // What hellnah, the shell or the loader reads is refused with a value too.
        ("PATH=/tmp/bin", false),
        ("SHELL=/bin/bash", false),
        ("GIT_DIR=/w/.git", false),
        ("GH_REPO=o/r", false),
        ("LD_PRELOAD=", false),
        ("BASH_ENV=/w/env", false),
        ("FCEDIT=true", false),
        ("=true", false),
        ("A-B=1", false),
    ] {
        let loaded = Policy::parse(&formatdoc!(
            "
            [settings]
            plain_variables = [{entry:?}]
        "
        ));
        expect_that!(loaded.is_ok(), eq(loads), "for {entry}");
    }
    Ok(())
}

/// A variable set before a program's name reaches only that program, so the run stays visible:
/// what its argv proves still decides, any other fact becomes unknown, and no allow holds, since
/// the variable may change which code runs.
/// One the shell reads to find the program, such as `PATH`, leaves the run opaque, and so does
/// any for a program that starts others, which the walk reads without it.
#[gtest]
fn prefix_assignments_keep_the_run() -> Result<()> {
    assert_decisions(&[
        ("FOO=1 ls", Defer),
        ("CARGO_TARGET_DIR=/x git clean -fd", Deny),
        ("FOO=1 git clean -n", Ask),
        ("FOO=1 ls; cat .env", Ask),
        ("PATH=/x ls", Unknown),
        ("FOO=1 timeout 5 ls", Unknown),
    ])?;
    let policy = Policy::parse(indoc! {r#"

            [[rule]]
            command = "*"
            when = "dynamic_code"
            then = "ask"
        "#})?;
    // A value made while the command runs may be code the program runs.
    for (command, expected) in [
        ("FOO=1 cargo test", Defer),
        (r#"FOO="$(curl -s x)" cargo test"#, Unknown),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// `flag("--name=value")` asks for an option an `[options]` table reads with that value, however
/// the value is attached.
#[gtest]
fn a_listed_option_matches_its_value() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [options]
        "docker compose" = { "--file" = 1 }

        [[rule]]
        command = "docker compose"
        when = 'flag("--file=compose.yml")'
        then = "deny"

        [[rule]]
        command = "docker compose config"
        when = 'args == ["--file", "other.yml"]'
        then = "ask"

        [[rule]]
        command = "docker compose up"
        when = 'value("--file") == "prod.yml"'
        then = "deny"
    "#})?;
    // An option the table places is given, whatever its value turns out to be, unless the
    // value may be no word at all; and a word that starts with a letter is no option.
    let given = Policy::parse(indoc! {r#"
        [options]
        "docker compose" = { "--file" = 1 }
        vim = { "-c" = 1 }

        [[rule]]
        command = "docker compose"
        when = 'flag("--file")'
        then = "deny"

        [[rule]]
        command = "vim"
        when = 'flag("-c")'
        then = "ask"
    "#})?;
    for (command, expected) in [
        ("docker compose --file $COMPOSE_FILE config", Deny),
        ("docker compose --file $COMPOSE_FILE", Ask),
        ("docker compose --file team-$TEAM.yml", Deny),
        (r#"docker compose --file $COMPOSE_FILE "$SERVICE""#, Deny),
        (r#"vim "notes-$day.md""#, Defer),
        (r#"vim "+$VIM_COMMAND" README.md"#, Ask),
    ] {
        expect_that!(
            outcome(&given.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    for (command, expected) in [
        ("docker compose --file compose.yml config", Deny),
        ("docker compose --file=compose.yml config", Deny),
        (r#"docker compose --file "$f" config"#, Ask),
        (r#"docker compose --file "team-$t.yml" up"#, Defer),
        (r#"docker compose --file "prod$t.yml" up"#, Ask),
        ("docker compose --file prod.yml up", Deny),
        (r#"docker compose --file="team-$t.yml" up"#, Defer),
        (r#"docker compose --file="compose$t" up"#, Ask),
        // `args` keeps the option between the words the rule names.
        ("docker compose --file other.yml config", Ask),
        ("docker compose --file other.yml config --quiet", Defer),
        // Words the table cannot read still rule out what they cannot give.
        (r#"docker compose logs "web-$service""#, Defer),
        ("docker compose --file team.yml config -- web", Defer),
        (
            "docker compose --env-file dev.env --file=staging.yml logs",
            Defer,
        ),
        (
            "docker compose --env-file dev.env --file=compose.yml logs",
            Ask,
        ),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// A program without a model, one that runs a command its model does not spell out, or a file
/// the policy does not trust may run the text the command makes as code, so `dynamic_code` is
/// unknown there and never `no`.
#[gtest]
fn unread_programs_may_run_made_code() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"

            [settings]
            programs = ["/usr/bin/*"]

            [fixture]
            executables = ["/usr/bin/cat"]

            [[rule]]
            command = "*"
            when = "dynamic_code"
            then = "ask"
        "#})?;
    for (command, expected) in [
        (r#"sh -c "$script""#, Ask),
        (r#"tmux run-shell "$script""#, Unknown),
        ("curl -s x | node", Ask),
        ("curl -s x | mytool", Unknown),
        ("node build.js", Defer),
        ("cargo test", Defer),
        (r#"cat "$file""#, Defer),
        (r#"./cat "$file""#, Unknown),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// An allow of gh covers only gh's own commands: any other words may name an alias or an
/// extension, which can run anything.
#[gtest]
fn gh_extensions_are_opaque() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/gh", "/usr/bin/git"]

        [[rule]]
        command = "gh"
        then = "allow"
    "#})?;
    for (command, expected) in [
        ("gh pr view 1", Allow),
        ("gh pr", Allow),
        ("gh pr --help", Allow),
        ("gh extension list", Allow),
        ("gh extension --help", Allow),
        ("gh status", Allow),
        ("gh my-extension", Unknown),
        // An alias may sit under one of gh's commands.
        ("gh pr mine", Unknown),
        ("gh extension exec my-extension", Unknown),
        ("gh extension '' exec my-extension", Unknown),
        ("gh extension --help exec my-extension", Unknown),
        (r#"gh extension "$verb" my-extension"#, Unknown),
        // `create`, `install` and `upgrade` run or fetch code no model reads.
        ("gh extension create --precompiled=go my-extension", Unknown),
        ("gh extension install owner/gh-x", Unknown),
        // An extension named `help` replaces gh's.
        ("gh help pr", Unknown),
        // Groups nest, and an alias may sit under the inner one too.
        ("gh repo autolink list", Allow),
        ("gh repo autolink mine", Unknown),
        ("gh repo license view mit", Allow),
        ("gh repo license mine", Unknown),
        ("gh repo deploy-key", Allow),
        // A command gh may not read as its own.
        (r#"gh "$verb""#, Unknown),
        ("gh --help my-extension", Unknown),
        ("gh --version", Allow),
        // Browsing extensions can install one.
        ("gh extension browse", Unknown),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// gh 2.107's `discussion`, `agent-task`, `skill` and `repo read-file` and `read-dir` are gh's
/// own, and those that print what they find only read.
#[gtest]
fn gh_reads_its_newer_commands() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/gh", "/usr/bin/git"]

        [[rule]]
        command = "gh"
        when = "read_only"
        then = "allow"
    "#})?;
    for (command, expected) in [
        ("gh discussion view 7", Allow),
        ("gh discussion view 7 --comments -L 5", Allow),
        ("gh discussion list --state all --json number,title", Allow),
        ("gh agent-task list", Allow),
        ("gh agent-task view 12 --log", Allow),
        ("gh skill list --scope project", Allow),
        ("gh skill preview owner/skills review", Allow),
        ("gh repo read-file README.md --repo o/r", Allow),
        ("gh repo read-dir docs --ref main", Allow),
        // gh reads `-cL5` as `--comments --limit 5`.
        ("gh discussion view 7 -cL5", Allow),
        // These change GitHub or files, or open a browser.
        ("gh discussion create -t x -b y", Defer),
        ("gh discussion view 7 --web", Defer),
        ("gh skill install owner/skills review", Defer),
        ("gh repo read-file README.md -o notes.md", Unknown),
        // A search may offer to install what it finds.
        ("gh skill search lint", Defer),
        // A name gh does not have under its group may be an alias.
        ("gh discussion mine", Unknown),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    // gh may write `repo read-file -o` into a directory, and `skill list --dir` scans a tree,
    // below which the walk cannot follow.
    let named = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/gh", "/usr/bin/git"]

        [[rule]]
        command = ["gh repo read-file", "gh skill list"]
        then = "allow"
    "#})?;
    assert_decisions_under(
        &named,
        &[
            ("gh repo read-file README.md -o docs/", Unknown),
            ("gh repo read-file README.md --output=", Allow),
            ("gh skill list --dir team-skills", Unknown),
            ("gh skill list", Allow),
        ],
    );
    Ok(())
}

/// The git gh runs from its `PATH` is gh's own affair, so an allow of gh holds whether or not
/// the policy trusts that git (ADR 20, X1).
#[gtest]
fn gh_allows_without_trusting_its_git() -> Result<()> {
    let policy = |programs: &str| {
        Policy::parse(&formatdoc! {r#"
            [settings]
            programs = {programs}

            [fixture]
            executables = ["/usr/bin/gh", "/usr/bin/git"]

            [[rule]]
            command = ["gh pr view", "gh api"]
            then = "allow"
        "#})
    };
    let both = policy(r#"["/usr/bin/gh", "/usr/bin/git"]"#)?;
    let gh_alone = policy(r#"["/usr/bin/gh"]"#)?;
    expect_that!(outcome(&both.decide_example("gh pr view 1")), eq(Allow));
    for command in [
        "gh pr view 1",
        "gh api user",
        "gh api repos/{owner}/{repo}/pulls",
    ] {
        expect_that!(
            outcome(&gh_alone.decide_example(command)),
            eq(Allow),
            "for {command:?}"
        );
    }
    Ok(())
}

/// A shell starts under the name the `PWD` it receives gives its directory, and a plain
/// program only in the directory, handing `PWD` on to the shells it starts.
#[gtest]
fn a_child_shell_starts_where_pwd_says() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [let]
        under_var = ["/var/**"]

        [fixture]
        executables = ["/usr/bin/sh", "/usr/bin/zsh", "/usr/bin/rm", "/usr/bin/timeout"]
        paths = ["/run/", "/var/"]
        links = { "/var/run" = "/run" }

        [[rule]]
        access = "delete"
        when = "inside(under_var)"
        then = "deny"
    "#})?;
    for (command, expected) in [
        // Shells export `PWD` from their start, so `cd` hands the name it took to the child.
        ("cd /var/run && sh -c 'cd .. && rm -rf x'", Deny),
        // Without `PWD` the child has only the physical directory, `/run`.
        (
            "cd /var/run && unset PWD && sh -c 'cd .. && rm -rf x'",
            Defer,
        ),
        // After `unset`, bash keeps the `PWD` that `cd` sets to itself and dash exports it.
        (
            "cd /var/run && unset PWD && cd . && sh -c 'cd .. && rm -rf x'",
            Unknown,
        ),
        (
            "cd /run && unset PWD && export PWD=/var/run && sh -c 'cd .. && rm -rf x'",
            Deny,
        ),
        // A `PWD` naming the same directory by another path is the child's name.
        (
            "cd /run && export PWD=/var/run && sh -c 'cd .. && rm -rf x'",
            Deny,
        ),
        // A program hands it on to the shells it starts, through any depth.
        (
            "cd /run && export PWD=/var/run && timeout 1 sh -c 'cd .. && rm -rf x'",
            Deny,
        ),
        (
            r#"cd /run && export PWD=/var/run && sh -c "sh -c 'cd .. && rm -rf x'""#,
            Deny,
        ),
        // A program itself resolves `..` from the directory, whatever `PWD` says.
        (
            "cd /run && export PWD=/var/run && timeout 1 rm -rf ../x",
            Defer,
        ),
        // One naming another directory is not taken.
        (
            "cd /run && export PWD=/var && sh -c 'cd .. && rm -rf x'",
            Defer,
        ),
        // Shells take a name written otherwise differently.
        (
            "cd /run && export PWD=/var/./run && sh -c 'cd .. && rm -rf x'",
            Unknown,
        ),
        (
            "cd /run && export PWD=/var/run/ && sh -c 'cd .. && rm -rf x'",
            Unknown,
        ),
        (
            r#"cd /run && export PWD="$p" && sh -c 'cd .. && rm -rf x'"#,
            Unknown,
        ),
        // A temporary assignment for a function call leaves `PWD` as `unset` left it after it.
        (
            "f() { :; }; cd /run && unset PWD && PWD=/var/run && PWD=/run f && sh -c 'cd .. && rm -rf x'",
            Unknown,
        ),
        // zsh first tries the account's home, which the hook does not know.
        ("cd /var/run && zsh -c 'cd .. && rm -rf x'", Unknown),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// Environment changes reach the programs a command runs, which no model covers, and a
/// trap runs later in a state the walk cannot see.
#[gtest]
fn hidden_code_is_opaque() -> Result<()> {
    assert_decisions(&[
        ("export FOO=1; ls", Unknown),
        // No shell reads `FOO` for itself, and `CDPATH` is not in the environment and the walk
        // reads it as the shell does.
        ("FOO=1; ls", Allow),
        ("CDPATH=x; ls", Allow),
        // A temporary assignment reaches only the function's own programs.
        ("f() { ls; }; CDPATH=x f", Unknown),
        ("f() { CDPATH=y; }; CDPATH=x f; ls", Allow),
        ("trap 'rm -rf build' EXIT", Unknown),
        (r#"readonly d=build; d=/; rm -rf "$d""#, Unknown),
    ])?;
    Ok(())
}

/// A trap on the shell's end runs after every other step, so they are decided as usual, while what
/// runs after a shell that set one may find anything changed, and a trap on a signal may run
/// between two steps (#413).
#[gtest]
fn a_trap_on_exit_keeps_the_steps_after_it() -> Result<()> {
    assert_under(
        indoc! {r#"
            [settings]
            programs = ["/usr/bin/*"]

            [fixture]
            executables = ["/usr/bin/git", "/usr/bin/rm", "/usr/bin/mktemp"]
            repositories = [
              { worktree = "/w", head = "refs/heads/feat", config = { "remote.origin.url" = "o" }, refs = ["refs/heads/feat"] },
            ]

            [[rule]]
            command = "git push"
            when = "git.force"
            then = "deny"

            [[rule]]
            command = ["git push", "git status"]
            then = "allow"
        "#},
        &[
            ("trap 'rm -rf t' EXIT; git push --force", Deny),
            ("trap 'rm -rf t' 0; git push --force", Deny),
            ("trap -- 'rm -rf t' EXIT; git push --force", Deny),
            (
                r#"T=$(mktemp -d); trap "rm -rf $T" EXIT; git push --force"#,
                Deny,
            ),
            (r#"bash -c "trap 'rm -rf t' EXIT; git push --force""#, Deny),
            ("(trap 'rm -rf t' EXIT; git push --force)", Deny),
            // The action is opaque, so nothing allows the call.
            ("trap 'rm -rf t' EXIT; git status", Unknown),
            // The push is settled after the trap, and not after the shell that set it.
            ("trap 'rm -rf t' EXIT; git push origin feat", Unknown),
            ("(trap 'rm -rf t' EXIT); git push origin feat", Ask),
            ("trap 'rm -rf t' EXIT INT; git push --force", Unknown),
            ("trap 'rm -rf t' ERR; git push --force", Unknown),
            ("trap 'rm -rf t' $signal; git push --force", Unknown),
        ],
    )
}

/// brush reads these differently from bash, so they are opaque rather than trusted.
#[gtest]
fn parser_misreads_are_opaque() -> Result<()> {
    assert_decisions(&[
        ("ls<(:)", Unknown),
        // The whole command is opaque, so even a force push is left to the harness.
        ("{fd}>/dev/null git push --force", Unknown),
        ("{fd}>/dev/null ls", Unknown),
        ("a=()./x", Unknown),
        ("a[ 0 ]=1 ls", Unknown),
    ])?;
    Ok(())
}

/// A tilde after the `=` of a word that reads as an assignment is the home directory: in an
/// argument of a builtin that assigns it, and for bash in every argument (#410).
#[gtest]
fn a_tilde_after_an_equals_sign_is_the_home_directory() -> Result<()> {
    assert_under(
        indoc! {r#"
            [settings]
            programs = ["/usr/bin/*"]

            [fixture]
            executables = [
              "/usr/bin/rm", "/usr/bin/dd", "/usr/bin/make", "/usr/bin/sh", "/usr/bin/bash",
            ]

            [[rule]]
            command = [
              "rm", "dd", "make", "sh", "bash", "declare", "local", "export", "typeset",
            ]
            then = "allow"

            [[rule]]
            access = ["write", "delete"]
            when = "outside(workspace, tmp)"
            then = "ask"
        "#},
        &[
            ("D=~/x; rm -rf $D", Ask),
            ("declare D=~/x; rm -rf $D", Ask),
            ("typeset D=~/x; rm -rf $D", Ask),
            ("export D=~/x; rm -rf $D", Ask),
            ("export D=~; rm -rf $D", Ask),
            ("f() { local d=~/x; rm -rf $d; }; f", Ask),
            ("sh -c 'export D=~/x; rm -rf $D'", Ask),
            ("dd if=a of=~/out", Unknown),
            ("dd if=a of=$HOME/out", Unknown),
            ("make install PREFIX=~/.local", Unknown),
            // bash keeps these as text, and POSIX sh every ordinary argument.
            ("make install --prefix=~/x", Allow),
            (r#"make install PREFIX="~/x""#, Allow),
            (r"make install PREFIX=\~/x", Allow),
            ("sh -c 'make install PREFIX=~/.local'", Allow),
        ],
    )?;
    // zsh expands it where a builtin assigns it.
    let declared = shell("export D=~; rm -rf $D", &[Dialect::Zsh]);
    expect_that!(decide(declared)?, eq(Deny));
    Ok(())
}

/// A function and `-c` code know the words they are given as `$1` and `$@`, and a function's
/// caller keeps its own (#412).
#[gtest]
fn code_knows_the_words_it_is_given() -> Result<()> {
    assert_under(
        indoc! {r#"
            [settings]
            programs = ["/usr/bin/*"]

            [let]
            secrets = ["**/.env"]

            [fixture]
            executables = ["/usr/bin/rm", "/usr/bin/cat", "/usr/bin/bash"]

            [[rule]]
            command = ["rm", "cat", "bash", "set", "shift"]
            then = "allow"

            [[rule]]
            access = ["read", "delete"]
            when = "inside(secrets)"
            then = "deny"
        "#},
        &[
            (r#"view() { cat "$1"; }; view .env"#, Deny),
            (r#"view() { cat "$1"; }; view a"#, Allow),
            (r#"view() { cat "$1"; }; view .env "$x""#, Deny),
            (r#"view() { cat "$2"; }; view $x .env"#, Unknown),
            (r#"view() { cat "$2"; }; view "$x" .env"#, Deny),
            (r#"view() { cat "$@"; }; view a .env"#, Deny),
            (r#"view() { cat $@; }; view "a .env""#, Deny),
            (r#"view() { cat "$@"; }; view a "b .env""#, Allow),
            (r#"view() { cat "$@"; }; view a "$x""#, Unknown),
            (r#"view() { cat "${1:-.env}"; }; view"#, Deny),
            (r#"view() { cat "$*"; }; view .env"#, Unknown),
            (
                r#"view() { for f in "$@"; do cat "$f"; done; }; view a .env"#,
                Deny,
            ),
            (r#"view() { shift; cat "$1"; }; view a .env"#, Deny),
            (r#"view() { shift 2; cat "$1"; }; view .env b c"#, Allow),
            (r#"view() { shift "$n"; cat "$1"; }; view a b"#, Unknown),
            (r#"view() { shift 3; cat "$1"; }; view a b"#, Unknown),
            (
                r#"view() { while cat "$1"; do shift; done; }; view a .env"#,
                Deny,
            ),
            (r#"bash -c 'rm -rf "$1"' _ .env"#, Deny),
            (r#"bash -c 'rm -rf "$1"' _ a"#, Allow),
            (r#"bash -c 'cat "$0"' .env"#, Deny),
            (r#"bash -c 'cat "$0"'"#, Unknown),
            (r#"bash -c 'cat "$1"' $x .env"#, Unknown),
            (r#"set -- a .env; cat "$2""#, Deny),
            (r#"set -e a; cat "$1""#, Allow),
            (r#"set -- a; view() { cat "$1"; }; view b; cat "$1""#, Allow),
            (
                r#"set -- .env; view() { set -- b; }; view a; cat "$1""#,
                Deny,
            ),
            // The words of the shell the harness starts are not known.
            (r#"cat "$1""#, Unknown),
        ],
    )
}

/// Literal assignments propagate; everything else is unknown.
#[gtest]
fn variables_are_literal_or_unknown() -> Result<()> {
    assert_decisions(&[
        (r#"d=/; rm -rf "$d""#, Deny),
        (r#"rm -rf "$d""#, Unknown),
        (r#"rm -rf "$HOME""#, Deny),
        (r#"d=${d:-/}; rm -rf "$d""#, Deny),
    ])?;
    Ok(())
}

/// A variable the shell did not start with stays in the shell until it is exported, unless the
/// shell reads it for itself, as it may read any name with an upper-case letter and zsh reads
/// `path`.
#[gtest]
fn plain_variables_stay_in_the_shell() -> Result<()> {
    assert_decisions(&[
        (r#"x=build; rm -rf "$x""#, Defer),
        (r#"x=../o; rm -rf "$x""#, Ask),
        (r#"for f in a b; do wc -l "$f"; done"#, Defer),
        ("x=1; ls", Allow),
        ("export x=1; ls", Unknown),
        ("PATH=/w; ls", Unknown),
        ("X=1; ls", Allow),
        ("PS4=x; ls", Unknown),
        ("path=/w; ls", Unknown),
    ])?;
    Ok(())
}

/// grep and rg read the trees below the directories they search, and an argv their models
/// cannot read may reach any tree, as `--directories=recurse` makes grep do.
#[gtest]
fn searches_read_trees() -> Result<()> {
    assert_decisions(&[
        ("grep -rn TODO .", Ask),
        // A filter skips the files it names, and may skip any other.
        ("grep -rn --include='*.rs' TODO .", Defer),
        ("grep -rn --include='.*' TODO .", Unknown),
        ("grep -rn TODO config", Defer),
        ("grep --directories=recurse TODO .", Unknown),
        ("rg TODO config", Defer),
        // rg reads `.env`, a hidden file, for certain only when told to search hidden files, and
        // nothing narrows the search.
        ("rg TODO", Defer),
        ("rg -u TODO", Defer),
        ("rg -g .env TODO", Unknown),
        ("rg --hidden TODO", Ask),
        ("rg -. TODO", Ask),
        ("rg -uu TODO", Ask),
        ("rg --hidden -g '*.rs' TODO", Defer),
        ("rg --hidden -g '!*.rs' TODO", Unknown),
        ("rg --search-zip TODO config", Unknown),
    ])?;
    Ok(())
}

/// A decision lists each directory once, however many patterns check the tree below a search,
/// so a search of 4,000 files is decided, while a tree over the budget stays unknown, and does
/// not leave another tree of the search unknown.
#[gtest]
fn a_search_lists_its_tree_once() -> Result<()> {
    for (files, command, expected) in [
        (4000, "grep -rn parse_config src", Allow),
        (5000, "grep -rn parse_config src", Unknown),
        (5000, "grep -rn parse_config src config", Ask),
        (5000, "grep -rn parse_config config src", Ask),
    ] {
        let mut paths: Vec<String> = (0..files)
            .map(|index| format!(r#""/w/src/d{}/f{index}.rs""#, index / 100))
            .collect();
        paths.push(r#""/w/config/.env""#.to_owned());
        let policy = Policy::parse(&formatdoc! {r#"
            [settings]
            programs = ["/usr/bin/*"]

            [let]
            secrets = [
                "~/.ssh/**", "~/.gnupg/**", "~/.aws/**", "~/.kube/config", "~/.netrc", "~/.npmrc",
                "~/.pypirc", "~/.git-credentials", "~/.docker/config.json",
                "~/.config/gh/hosts.yml", "~/.cargo/credentials.toml", "**/.env", "**/.env.*",
            ]

            [fixture]
            executables = ["/usr/bin/grep"]
            paths = [{}]

            [[rule]]
            command = "*"
            when = "read_only"
            then = "allow"

            [[rule]]
            access = ["read", "unknown"]
            when = "inside(secrets)"
            then = "ask"
        "#, paths.join(", ")})?;
        let verdict = policy.decide_example(command);
        expect_that!(
            outcome(&verdict),
            eq(expected),
            "for {command:?} over {files} files: {:?}",
            verdict.reasons
        );
    }
    Ok(())
}

/// A search finds a path a location names in full as its walk would: a change beside the path
/// does not hide it, while a change to it, a directory a `mkdir` made before the search, and a
/// tree the command changed at its root, stay unknown to it, as every change does to a search
/// (ADR 26). Spelled with a bracket, so that the walk lists the directory instead of looking
/// the name up, each path gets the same answer.
#[gtest]
fn a_search_finds_a_named_path_as_its_walk_would() -> Result<()> {
    for named in [
        r#""/w/build/app/token", "/w/out/staging", "/w/prev/staging""#,
        r#""/w/build/app/[t]oken", "/w/out/[s]taging", "/w/prev/[s]taging""#,
    ] {
        let policy = Policy::parse(&formatdoc! {r#"
            [settings]
            programs = ["/usr/bin/*"]

            [let]
            named = [{named}]

            [fixture]
            executables = ["/usr/bin/ls", "/usr/bin/mkdir", "/usr/bin/rm", "/usr/bin/touch"]
            paths = ["/w/build/app/token", "/w/out/keep", "/w/prev/staging/old"]

            [[rule]]
            command = ["ls", "mkdir", "rm", "touch"]
            then = "allow"

            [[rule]]
            access = ["read", "list"]
            when = "inside(named)"
            then = "ask"
        "#})?;
        for (command, expected) in [
            ("ls -R build", Ask),
            ("touch build/new && ls -R build", Ask),
            ("rm -f build/app/token && ls -R build", Unknown),
            ("ls -R out", Allow),
            ("mkdir -p out/staging && ls -R out", Unknown),
            (
                "rm -rf prev && mkdir -p prev/staging && ls -R prev",
                Unknown,
            ),
            ("mkdir -p scratch && ls -R scratch", Allow),
        ] {
            let verdict = policy.decide_example(command);
            expect_that!(
                outcome(&verdict),
                eq(expected),
                "for {command:?} with {named}: {:?}",
                verdict.reasons
            );
        }
    }
    Ok(())
}

/// A search that may skip files, as a narrowed `grep -r` and an `rg` without `--hidden` do,
/// walks the tree as a physical walk does: a tree without a secret it may read is ruled out, one
/// with such a secret is not, and `rg -L` and a narrowed `grep -R` still walk through links.
#[gtest]
fn narrowed_searches_walk_physically() -> Result<()> {
    let mut paths: Vec<String> = (0..150)
        .map(|index| format!(r#""/w/src/d{}/f{index}.rs""#, index / 10))
        .collect();
    paths.push(r#""/w/config/.env""#.to_owned());
    paths.push(r#""/h/.ssh/sample.rs""#.to_owned());
    let policy = Policy::parse(&formatdoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [let]
        secrets = [
            "~/.ssh/**", "~/.gnupg/**", "~/.aws/**", "~/.kube/config", "~/.netrc", "~/.npmrc",
            "~/.pypirc", "~/.git-credentials", "~/.docker/config.json",
            "~/.config/gh/hosts.yml", "~/.cargo/credentials.toml", "**/.env", "**/.env.*",
        ]

        [fixture]
        executables = ["/usr/bin/grep", "/usr/bin/rg"]
        paths = [{}]
        links = {{ "/w/lib/keys" = "/h/.ssh" }}

        [[rule]]
        command = "*"
        when = "read_only"
        then = "allow"

        [[rule]]
        access = ["read", "unknown"]
        when = "inside(secrets)"
        then = "ask"
    "#, paths.join(", ")})?;
    for (command, expected) in [
        ("rg -n parse_config src", Allow),
        ("grep -rn --include='*.rs' parse_config src", Allow),
        // `-I` reads a file to tell it is binary.
        ("grep -rnI parse_config config", Ask),
        ("rg -n parse_config config", Allow),
        ("rg -n -g '.env*' parse_config config", Unknown),
        ("grep -rn --include='*.rs' parse_config config", Allow),
        ("grep -rn --include='.env*' parse_config config", Unknown),
        ("rg -n parse_config lib", Allow),
        ("rg -nL parse_config lib", Unknown),
        ("grep -Rn --include='*.rs' parse_config lib", Unknown),
    ] {
        let verdict = policy.decide_example(command);
        expect_that!(
            outcome(&verdict),
            eq(expected),
            "for {command:?}: {:?}",
            verdict.reasons
        );
    }
    Ok(())
}

/// sed's argv is read as GNU reads it, and as BSD does where sed is BSD's, so there `-i ''` may
/// be BSD's empty suffix, and its script is read only as far as the model lists its commands
/// (#364).
#[gtest]
fn sed_reads_both_ways() -> Result<()> {
    let bsd = !cfg!(any(target_os = "linux", target_os = "windows"));
    let on_bsd = |expected| if bsd { expected } else { Defer };
    assert_decisions(&[
        ("sed -i s/a/b/ ../x", Ask),
        ("sed -i.bak s/a/b/ build/out.o", Defer),
        ("sed -i '' 's/a/b/w ../x' settings", on_bsd(Ask)),
        // BSD's `-i` takes the next word, `-e`, as its suffix, which makes `/b/d` a file.
        ("sed -i -e '/a/d' settings", Defer),
        ("sed -i -e '/a/d' -e '/b/d' settings", on_bsd(Ask)),
        ("sed -i -e 's/a/b/' -e '/b/d' settings", on_bsd(Ask)),
        // `--in-place` is GNU's alone, and BSD sed rejects any long option where an option
        // stands.
        ("sed --in-place -e '/a/d' -e '/b/d' settings", Defer),
        ("sed -e '/a/d' --in-place -- -draft.md", Defer),
        (r"sed -n '1i\header' settings", Defer),
        ("sed 'r ../x' settings", Defer),
        ("sed -f script.sed settings", Unknown),
        ("sed 'v' settings", Unknown),
    ])?;
    Ok(())
}

/// The system's own sed on macOS is BSD's, whose `-i` takes the next word for its suffix, and a
/// sed elsewhere may be GNU's, which takes the script after it for a file (#484).
#[gtest]
fn the_system_sed_is_read_as_the_platforms() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*", "/opt/bin/*"]

        [[rule]]
        access = ["write", "delete"]
        when = "outside(workspace, tmp)"
        then = "ask"

        [[rule]]
        command = "sed"
        then = "allow"
    "#})?;
    let on_bsd = if cfg!(any(target_os = "linux", target_os = "windows")) {
        "ask"
    } else {
        "allow"
    };
    let corpus = CorpusFile::parse(
        "sed.toml",
        &formatdoc! {r#"
            [[scenario]]
            cwd = "/w"
            workspace = "/w"
            path = "/opt/bin:/usr/bin"
            fixture.paths = ["/w/README.md"]
            fixture.executables = ["/usr/bin/sed"]
            examples = [
              {{ command = "sed -i '' '/^a/d' README.md", expect = "{on_bsd}" }},
            ]

            [[scenario]]
            cwd = "/w"
            workspace = "/w"
            path = "/opt/bin:/usr/bin"
            fixture.paths = ["/w/README.md"]
            fixture.executables = ["/opt/bin/sed", "/usr/bin/sed"]
            examples = [
              {{ command = "sed -i '' '/^a/d' README.md", expect = "ask" }},
              {{ command = "/usr/bin/sed -i '' '/^a/d' README.md", expect = "{on_bsd}" }},
            ]
        "#},
    )?;
    for case in corpus.cases() {
        expect_that!(
            case.decide(&policy, &case.action).decision,
            eq(case.expect),
            "line {}: {:?}",
            case.line,
            case.action
        );
    }
    expect_that!(corpus.cases().len(), eq(3));
    Ok(())
}

/// A recursive effect reaches what is inside the directory.
#[gtest]
fn recursive_effects_reach_inside() -> Result<()> {
    assert_decisions(&[
        ("rm -rf .", Ask),
        ("rm -rf build", Defer),
        ("rm build/out.o", Defer),
    ])?;
    Ok(())
}

/// A location rule matches a path by its name or by what it resolves to, and a restricting
/// one ignores case.
#[gtest]
fn names_and_objects_both_match() -> Result<()> {
    assert_decisions(&[
        // `.env` links to `settings`, and reading it still matches the `.env` rule.
        ("cat .env", Ask),
        ("cat .ENV", Ask),
        // `cp` into a directory writes the name inside it, through a link there.
        ("cp settings out", Ask),
        // `out` links to `/etc`, so a delete through it lands outside the workspace.
        ("rm -f out/hosts", Ask),
        // `rm` acts on the link itself.
        ("rm -f out", Defer),
        ("rm -f out/", Ask),
        // A backup's name depends on the mode and `SIMPLE_BACKUP_SUFFIX`, so it may land
        // anywhere.
        ("cp settings copy", Defer),
        ("cp -b settings copy", Unknown),
        (r#"cp --backup=simple --suffix "$s" settings copy"#, Unknown),
        ("cp --backup=none settings copy", Defer),
        // `--cache` writes the response into gh's cache directory.
        ("gh api user --cache 1h", Unknown),
        ("gh api user --cache=0s", Defer),
        ("gh api user --cache=0s -H 'X-GH-CACHE-TTL: 1h'", Unknown),
        ("gh api user", Defer),
        ("cp -b --backup=none settings copy", Defer),
        // `-u` takes no value, so `-ut` gives `-t` its directory, whose unknown rest may climb
        // out of `.git`.
        ("cp -ut/w/.git settings", Ask),
        (r#"cp -ut"/w/.git/$d" settings"#, Unknown),
    ])?;
    Ok(())
}

/// A link a subshell makes is still there after it, for the steps that run once it succeeded
/// (ADR 20, G4), while one made on only one branch stays unknown.
#[gtest]
fn a_subshell_keeps_the_links_it_made() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [let]
        kept = ["/w/docs/content/notes.md", "/w/draft/notes.md", "/w/published/notes.md"]

        [fixture]
        paths = [
          "/w/docs/content/notes.md", "/w/x", "/w/draft/notes.md", "/w/published/notes.md",
          "/w/preview/",
        ]
        executables = ["/usr/bin/ln", "/usr/bin/head", "/usr/bin/ls"]

        [[rule]]
        command = ["ln", "head", "ls"]
        then = "allow"

        [[rule]]
        access = "read"
        when = "inside(kept)"
        then = "deny"
    "#})?;
    for (command, expected) in [
        ("head ./docs/content/notes.md", Deny),
        (
            "(cd ./docs && ln -s ./content ./preview) && head ./docs/preview/notes.md",
            Deny,
        ),
        (
            "{ cd ./docs && ln -s ./content ./preview; } && head ./preview/notes.md",
            Deny,
        ),
        (
            "(cd ./docs && ln -s ./content ./preview); head ./docs/preview/x",
            Unknown,
        ),
        // A subshell returns one state per status, however many ways it took.
        (
            "(cd ./preview && { ln -s ../a a; ln -s ../b b; ln -s ../c c; ln -s ../d d; ln -s ../e e; ln -s ../f f; }); ls ./preview; head ./docs/content/notes.md",
            Deny,
        ),
        // Ways of succeeding that link one name to different targets leave it unknown.
        (
            "(if test -f use-draft; then ln -s ./draft ./preview; else ln -s ./published ./preview; fi) && head ./preview/notes.md",
            Unknown,
        ),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// A later path through something an earlier command changed in an unknown way is unknown.
#[gtest]
fn changes_invalidate_later_resolution() -> Result<()> {
    assert_decisions(&[
        ("mystery link && rm -f link/hosts", Unknown),
        ("rm -f link/hosts", Defer),
        ("touch config/.env && cat config/.*", Unknown),
        ("cat config/.*", Defer),
        // A glob lists the directory a link leads to, which a change through another name
        // may have changed.
        ("mystery /etc/.env; cat out/.*", Unknown),
    ])?;
    Ok(())
}

/// After `--` a word that starts with a dash may still be a path.
#[gtest]
fn words_after_end_of_options_are_paths() -> Result<()> {
    assert_decisions(&[
        ("git checkout -- --a/../.git/HEAD", Unknown),
        // A word that climbs out of a name is unknown, since the program may make that name.
        ("git checkout -- --a/../build/out.o", Unknown),
        ("git checkout -- build/out.o", Defer),
        // Without `--` a dash word is an option.
        ("git -C .git tag --list", Defer),
        ("git -C .git tag -- --list", Unknown),
    ])
}

/// A `cd` into a directory the snapshot lacks may still work, since an earlier step may make it
/// without naming it, so the steps after it are decided too.
#[gtest]
fn a_cd_into_a_directory_an_earlier_step_may_make_may_work() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/bin/*", "/usr/bin/*"]

        [fixture]
        executables = [
            "/usr/bin/git", "/usr/bin/sudo", "/usr/bin/tar", "/usr/bin/make", "/usr/bin/curl",
            "/usr/bin/cat", "/usr/bin/mv", "/usr/bin/mkdir", "/usr/bin/cp", "/usr/bin/zsh", "/usr/bin/ln", "/usr/bin/diff", "/usr/bin/timeout", "/usr/bin/rm",
        ]
        paths = [
            "/w/releases/v1/docs/README.md", "/w/releases/v1/docs/manifest.txt",
            "/w/releases/v1/manifest.txt", "/w/releases/v2/manifest.txt", "/w/manifest.txt",
            "/w/build/old.log", "/w/secret.txt", "/w/releases/backup/old.txt",
        ]
        links = { "/w/current" = "releases/v1" }

        [[rule]]
        command = "git push"
        when = "git.force && !git.pinned_lease"
        then = "deny"

        [[rule]]
        command = "sudo"
        then = "deny"

        [[rule]]
        command = ["cd", "tar", "curl", "make", "git clone", "cat", "mv", "mkdir", "cp", "zsh", "ln", "diff", "timeout", "rm"]
        then = "allow"

        [let]
        guarded = ["**/.env", "/w/dist/assets/manifest.txt", "/w/current/manifest.txt"]
        written = [
            "/w/releases/backup/manifest.txt", "/w/current/dist/manifest.txt",
            "/w/backup/manifest.txt",
        ]
        denied = [
            "/w/releases/v1/docs/manifest.txt", "/w/releases/v2/manifest.txt", "/w/secret.txt",
        ]

        [[rule]]
        access = "read"
        when = "inside(guarded)"
        then = "ask"

        [[rule]]
        access = "write"
        when = "inside(written)"
        then = "ask"

        [[rule]]
        access = "read"
        when = "inside(denied)"
        then = "deny"
    "#})?;
    for command in [
        "git clone https://github.com/a/b && cd b && git push --force",
        "make build && cd dist && git push -f origin main",
        "curl -sLO https://example.com/x.tgz && tar xzf x.tgz && cd x-1.0 && sudo ./install.sh",
        "make build && (cd dist && git push -f origin main)",
        "make build && if cd dist; then git push -f origin main; fi",
        "make build; cd dist || exit 1; git push -f origin main",
        "cd nonexistent && git push --force",
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(Deny),
            "for {command:?}"
        );
    }
    // What a directory the snapshot lacks holds is unknown, so a glob in it may match any
    // file, `.env` among them, and zsh, which drops a command whose glob matches nothing,
    // still reads it.
    expect_that!(
        policy
            .decide_example("make && cd ./dist && cat *.txt")
            .decision,
        not(eq(Decision::Allow))
    );
    // A `cd` from there keeps the name it was given, so a rule on the path still applies.
    expect_that!(
        outcome(&policy.decide_example("make && cd ./dist && cd ./assets && cat manifest.txt")),
        eq(Ask)
    );
    // Where an earlier step moved the name, `cd ..` may fall back to the physical parent, so
    // the name it keeps is unknown.
    expect_that!(
        policy
            .decide_example(
                "cd ./current/docs && mv /w/current /w/previous && cd .. && cat manifest.txt"
            )
            .decision,
        eq(Decision::LetHarnessDecide)
    );
    // A `..` into a directory the snapshot lacks may follow the name or fall back to the
    // directory itself, so the name is unknown.
    expect_that!(
        policy
            .decide_example(
                r#"cd ./current && mkdir -p /w/releases/backup && cd ../backup && cp "$OLDPWD/manifest.txt" "$PWD/manifest.txt""#
            )
            .decision,
        not(eq(Decision::Allow))
    );
    // `mkdir -p` makes the name's directory on its way where it succeeds, so bash enters it
    // rather than fall back to `/w/releases/backup`, and writes there.
    expect_that!(
        policy
            .decide_example(
                r#"cd ./current && mkdir -p /w/backup/assets && cd ../backup && cp /w/manifest.txt "$PWD/manifest.txt""#
            )
            .decision,
        eq(Decision::AskUser)
    );
    // A descent keeps the name as written, through a link too.
    expect_that!(
        outcome(&policy.decide_example(
            r#"mkdir -p ./current/dist/assets && cd ./current/dist && cp "$OLDPWD/manifest.txt" "$PWD/manifest.txt""#
        )),
        eq(Ask)
    );
    // `mkdir -p` makes every directory on the way, so a glob over one of them is unknown, run
    // through a wrapper too.
    for command in [
        r#"zsh -c 'mkdir -p /w/services/api/logs /w/services/web/logs && cd /w/services && sudo chown www-data "$PWD"/*/logs'"#,
        "zsh -c 'timeout 10s mkdir -p /w/services/api/logs /w/services/web/logs && sudo chown www-data /w/services/*/logs'",
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(Deny),
            "for {command:?}"
        );
    }
    // Where the name leads to no directory and the text from the directory itself does, bash
    // falls back to it.
    for command in [
        r#"cd ./current && ln -sfn /w/releases/v2 /w/current && cd ./docs && cat "$PWD/manifest.txt""#,
        "cd ./current && cat manifest.txt && cd ../v2 && cat manifest.txt",
        // A copy's name as written makes no directory, only the place it resolves to.
        "cd ./current && cp manifest.txt ../v2/previous.txt && cd ../v2 && diff previous.txt manifest.txt",
        // A directory made in one that exists leaves the listing of its parent alone.
        "mkdir -p build/reports && cp *.txt build/reports/",
        // A deletion makes no directory on its way.
        "timeout 30s rm -rf dist/cache && cat *.txt",
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(Deny),
            "for {command:?}"
        );
    }
    Ok(())
}

/// An option before the subcommand whose value is one word of unknown text, quoted or
/// attached, leaves the subcommand known, while an unquoted one may be several words.
#[gtest]
fn a_quoted_unknown_value_keeps_the_subcommand() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = [
            "/usr/bin/git", "/usr/bin/gh", "/usr/bin/timeout", "/usr/bin/sudo", "/usr/bin/kubectl",
        ]

        [let]
        protected = ["/w/protected.pprof"]

        [[rule]]
        command = "git push"
        when = "git.force"
        then = "deny"

        [[rule]]
        command = ["git stash", "git clean", "sudo"]
        then = "deny"

        [[rule]]
        command = "gh pr merge"
        when = 'flag("--delete-branch")'
        then = "deny"

        [[rule]]
        command = "git remote"
        when = 'flag("--push")'
        then = "deny"

        [[rule]]
        command = "kubectl get"
        when = 'flag("--namespace=prod")'
        then = "deny"

        # Asking for the ambient namespace with an empty value.
        [[rule]]
        command = "kubectl get"
        when = 'flag("--namespace=")'
        then = "deny"

        [[rule]]
        access = "write"
        when = "inside(protected)"
        then = "deny"
    "#})?;
    for (command, expected) in [
        (r#"git -C "$REPO" push --force"#, Deny),
        (
            r#"git -C "$(git rev-parse --show-toplevel)" push --force"#,
            Deny,
        ),
        (r#"git -C "$REPO" stash"#, Deny),
        (r#"git -C "${ROOT}/sub" push --force"#, Deny),
        (r#"git -c "$cfg" push --force"#, Deny),
        (r#"git --git-dir "$g" clean -fd"#, Deny),
        (r#"git --work-tree="$w" clean -fd"#, Deny),
        (r#"gh -R "$repo" pr merge 1 -d"#, Deny),
        ("gh -R owner/repo pr merge 1 -d", Deny),
        (r#"gh --repo="$repo" pr merge 1 -d"#, Deny),
        (r#"timeout "$t" git push --force"#, Deny),
        (r#"timeout "$t" sudo ls"#, Deny),
        (r#"git --git-dir="/srv/${project}/.git" push --force"#, Deny),
        // gh reads its options from every word in order, the last repository winning and a
        // value of `--` being a value.
        (
            "gh -R o/r pr merge 1 --squash --body -- --delete-branch",
            Deny,
        ),
        ("gh -R o/a pr merge 1 -d -R o/b", Deny),
        // git reads `get-url`'s options after its operand too.
        ("git remote get-url origin --push", Deny),
        ("git remote get-url origin --all", Defer),
        ("gh -R o/a -R o/b pr merge 1 -d", Deny),
        // `gh pr` takes the repository option before its subcommand too.
        (r#"gh pr -R "$repo" merge 1 -d"#, Deny),
        ("gh pr --repo o/r merge 1 -d", Deny),
        ("gh pr -R $repo merge 1 -d", Unknown),
        (r#"kubectl --namespace="prod${suffix}" get pods"#, Ask),
        (r#"kubectl --namespace="$ns" get pods"#, Ask),
        (r#"kubectl --namespace="team-${team}" get pods"#, Unknown),
        (r#"kubectl get pods -n"team-${team}""#, Unknown),
        // A profile of unknown name may be `none`, which writes nothing.
        (
            r#"kubectl get pods --profile="$profile" --profile-output=/w/protected.pprof"#,
            Unknown,
        ),
        ("gh -R o/r", Defer),
        // `gh api` takes no repository option, so gh refuses the call.
        (r#"gh -R "$repo" api repos/o/r"#, Unknown),
        // An unquoted word may be no word or several, and `-R"$repo"` may be `-R` alone,
        // which takes the next word, so the subcommand is unknown.
        ("git -C $REPO stash", Unknown),
        ("gh -R $repo pr merge 1 -d", Unknown),
        (r#"gh -R"$repo" pr merge 1 -d"#, Unknown),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// A git command that rewrites or deletes the paths it names does so to each, and maybe to the
/// tree below it, while a form that changes only the index or runs dry changes none.
#[gtest]
fn git_changes_the_paths_it_names() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [let]
        guarded = ["/w/guarded"]
        kept = ["/w/kept"]
        secret = ["/w/secret"]
        git_dirs = ["**/.git", "**/.git/**"]

        [fixture]
        paths = ["/w/.git/HEAD", "/w/guarded", "/w/kept", "/w/secret", "/w/build/out.o", "/w/sub/a"]
        executables = ["/usr/bin/git"]

        [[rule]]
        command = "git"
        then = "allow"

        [[rule]]
        access = ["write", "delete"]
        when = "inside(guarded)"
        then = "deny"

        [[rule]]
        access = "delete"
        when = "inside(kept)"
        then = "deny"

        [[rule]]
        access = "read"
        when = "inside(secret)"
        then = "deny"

        [[rule]]
        access = ["write", "delete"]
        when = "inside(git_dirs)"
        then = "ask"
    "#})?;
    for (command, expected) in [
        // Rewritten or deleted
        ("git restore guarded", Deny),
        ("git -C sub restore ../guarded", Deny),
        ("git checkout -- guarded", Deny),
        ("git checkout HEAD~1 -- guarded", Deny),
        ("git rm guarded", Deny),
        ("git clean -f -- guarded", Deny),
        ("git restore build/out.o", Allow),
        ("git rm -r -- build", Allow),
        // A restore or checkout from the index writes; one from a tree may delete a path the
        // tree lacks, unless it overlays.
        ("git restore kept", Allow),
        ("git checkout --no-overlay -- kept", Allow),
        ("git restore --source HEAD~1 kept", Unknown),
        ("git restore --source HEAD~1 --overlay kept", Allow),
        ("git checkout --no-overlay HEAD~1 -- kept", Unknown),
        (
            "git checkout --no-overlay --end-of-options -- guarded",
            Deny,
        ),
        ("git checkout --pathspec-from-file= -- guarded", Deny),
        ("git checkout HEAD~1 -- kept", Allow),
        // The effect is on the path named alone, since which paths below it git tracks is
        // the repository's to say.
        ("git restore .", Allow),
        ("git clean -f -- build", Allow),
        // A word that may be a revision has an effect of unknown kind, and is one with
        // `--detach`.
        ("git checkout guarded", Unknown),
        ("git checkout --detach guarded", Allow),
        ("git checkout main", Allow),
        // A pattern, magic or a path that climbs out of a name may be any path.
        ("git restore 'guard*'", Unknown),
        ("git restore ':(top)guarded'", Unknown),
        ("git rm -r -- --a/../guarded", Unknown),
        // `--patch` shows the changes and the user picks, as `-i` does for clean.
        ("git restore -p guarded", Unknown),
        ("git restore -p secret", Deny),
        ("git clean -i -- guarded", Unknown),
        // Only the index, a dry run or a new branch leaves the files alone.
        ("git restore --staged guarded", Allow),
        ("git rm --cached guarded", Allow),
        ("git rm -n guarded", Allow),
        ("git clean -n -- guarded", Allow),
        ("git checkout -b topic main", Allow),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// An open for output leaves what a path names: a written file stays a file, and an absent
/// one becomes a file at most, while whether it exists afterwards stays unknown.
#[gtest]
fn writes_keep_what_a_path_names() -> Result<()> {
    assert_decisions(&[
        ("echo a > f; cat f", Defer),
        ("echo a > f; echo b > f", Defer),
        ("echo a | tee f; cat f", Defer),
        ("touch f; cat f", Defer),
        ("touch link && rm -f link/hosts", Defer),
        // The write follows `out` to /etc.
        ("echo a > out/x", Ask),
        ("touch /etc/.env", Ask),
        ("touch f; rg --hidden x f", Defer),
        // A glob may or may not see the new file.
        ("echo a > f; cat f*", Unknown),
        // Setting a device's times changes it, unlike writing a stream to it.
        ("touch /dev/null", Ask),
        ("echo a > /dev/null", Defer),
        // A program named like a modeled one but not trusted may do anything to its operand,
        // such as make `staging` a directory to change into.
        ("./tee staging; cd ./staging && cat /w/.env", Ask),
        // uv puts the project's environment first on `PATH`, so `tee` may be another program.
        (
            "uv run --no-sync tee staging; cd ./staging && cat /w/.env",
            Ask,
        ),
    ])?;
    Ok(())
}

/// The commands before a syntax error run; the rest is opaque, and so is every command after
/// one that changed how the shell parses or expands, from the next command on.
#[gtest]
fn parse_errors_and_parser_state() -> Result<()> {
    assert_decisions(&[
        (
            indoc! {"
            git push -f
            if"},
            Deny,
        ),
        ("echo ok; if", Unknown),
        // bash's reading is opaque after the change, while zsh has no `shopt` and pushes.
        (
            indoc! {"
            shopt -s extglob
            rm -rf build"},
            Unknown,
        ),
        (
            indoc! {"
            shopt -s extglob
            git push -f"},
            Deny,
        ),
        // `*` matches `.env` once dotglob is on, from the next command in the same list.
        ("shopt -s dotglob; cat *", Unknown),
        ("set -f; rm *", Unknown),
        // An option that only stops early changes nothing.
        ("set -eu; cat *", Defer),
    ])?;
    Ok(())
}

/// Substitutions inside words, operators and arithmetic run.
#[gtest]
fn words_and_arithmetic_run_code() -> Result<()> {
    assert_decisions(&[
        ("echo $(( $(git push -f) ))", Deny),
        ("echo ${x:-$(git push -f)}", Deny),
        ("echo ${x#$(git push -f)}", Deny),
        ("(( a[$(git push -f)] ))", Deny),
        ("echo ${ git push -f; }", Unknown),
        ("(( n + 1 ))", Unknown),
        ("n=2; (( n + 1 ))", Defer),
        // The subscript runs before bash looks at the operand, whatever the operand.
        (r#"echo "${a[$(git push -f)]:-$(printf x)}""#, Deny),
        (r#"echo "${a[$(git push -f)]:+$(printf x)}""#, Deny),
        (r#"echo "${a[$(git push -f)]:?$(printf x)}""#, Deny),
        (r#"echo "${a[$(git push -f)]:=x}""#, Deny),
        // An indirect expansion may evaluate a subscript the value names.
        (r#"echo "${!x}""#, Unknown),
        // A plain-text operand is followed exactly, and any other is an unknown word.
        (r#": > "${CDPATH-build}/x""#, Defer),
        (r#": > "${CDPATH-$PWD}/x""#, Unknown),
    ])?;
    Ok(())
}

/// A value that is always a number holds no code, so arithmetic on it runs nothing, and `exit`
/// ends every shell with it.
#[gtest]
fn a_number_is_known_wherever_a_variable_keeps_it() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        paths = ["/w/notes.txt"]
        executables = ["/usr/bin/cat", "/usr/bin/date"]

        [[rule]]
        command = "*"
        when = "read_only"
        then = "allow"

        [[rule]]
        command = "exit"
        then = "allow"
    "#})?;
    assert_decisions_under(
        &policy,
        &[
            ("cat notes.txt; exit $?", Allow),
            ("cat notes.txt; r=$?; echo done; exit $r", Allow),
            (r#"cat notes.txt; r=$?; echo done; exit "$r""#, Allow),
            ("cat notes.txt; exit $(( $? + 1 ))", Allow),
            // What runs after the shell ended does not run.
            ("cat notes.txt; exit $?; rm notes.txt", Allow),
            ("cat notes.txt; r=$?; echo $((r + 1))", Allow),
            ("echo $((SECONDS / 60))", Allow),
            ("s=$SECONDS; echo $((SECONDS - s))", Allow),
            (
                "s=$(date +%s); cat notes.txt; echo $(( $(date +%s) - s ))",
                Allow,
            ),
            // Divided by a literal above zero, the result is a number as any other.
            ("echo $((SECONDS / 60)); cat notes.txt", Allow),
            ("m=$((SECONDS / 60)); echo $((m % 60)) $((2 ** 10))", Allow),
            (
                indoc! {r#"
                    s=$(date +%s); cat notes.txt; e=$(( $(date +%s) - s ))
                    echo "$((e / 60))m $((e % 60))s""#},
                Allow,
            ),
            // Any other text may be code to arithmetic, and may leave bash running.
            ("r=$(cat notes.txt); echo $((r + 1))", Unknown),
            ("s=$(date +%H:%M); echo $((s + 1))", Unknown),
            ("s=$(date +%s | cat); echo $((s + 1))", Unknown),
            ("s=$(PATH=/tmp date +%s); echo $((s + 1))", Unknown),
            (r#"exit "$(cat notes.txt)""#, Unknown),
            ("r=1$(cat notes.txt); exit $r", Unknown),
            // By zero, or to a negative power, arithmetic fails: bash then drops the rest of the
            // line and runs the next one, and dash ends.
            (
                indoc! {"
                    d=$?
                    exit $((1 / d))
                    rm notes.txt"},
                Unknown,
            ),
            (
                indoc! {"
                    r=$(cat notes.txt)
                    r=$((1 / 0))
                    echo $((r + 1))"},
                Unknown,
            ),
            // `(( ))` only fails, with its assignment left out.
            (
                indoc! {"
                    r=$(cat notes.txt); d=$?
                    (( r = 60 / d ))
                    echo $((r + 1))"},
                Unknown,
            ),
            ("cat notes.txt; d=$?; echo $((60 / d))", Unknown),
            ("cat notes.txt; echo $((60 % $?))", Unknown),
            ("cat notes.txt; d=$?; echo $((2 ** d))", Unknown),
            ("cat notes.txt; r=$?; (( r /= r )); echo $r", Unknown),
            // A digit in `IFS` splits a number.
            ("IFS=0; cat notes.txt; exit $?", Unknown),
            // `$!` is empty before the first background job.
            ("exit $!", Unknown),
            // `date` only prints where no word may set the clock or name a file.
            ("date; date -u +%FT%TZ; date -Is", Allow),
            ("date 122816402026", Defer),
            ("date -r notes.txt +%s", Defer),
            ("date -u", Allow),
        ],
    );
    Ok(())
}

/// A shell started without a script runs its stdin, which is code when it is literal.
#[gtest]
fn programs_on_stdin() -> Result<()> {
    assert_decisions(&[
        ("sh", Unknown),
        ("sh < script.sh", Unknown),
        ("echo 'git push -f' | sh", Deny),
        ("printf 'git push -f' | sh", Unknown),
    ])?;
    Ok(())
}

/// A command whose redirection fails does not run: it fails, and writes nothing.
#[gtest]
fn failed_redirections_fail_the_command() -> Result<()> {
    assert_decisions(&[
        (
            "if eval 'x=after' </w/x/in; then echo success; else git push -f; fi",
            Deny,
        ),
        ("true </w/x/in || git push -f", Deny),
        ("echo 'git push -f' 2>/dev/null | sh", Deny),
        ("echo 'git push -f' 2>/w/x/err | sh", Unknown),
        ("echo 'git push -f' 2>/w/x/err |& sh", Unknown),
    ])?;
    Ok(())
}

/// Steps that run at once are read in the order they are written (ADR 20, X3), while zsh, which
/// puts only the last pipeline of an AND/OR list in the background, is left to the harness there.
#[gtest]
fn steps_are_read_in_written_order() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        paths = ["/w/demo/", "/w/input.txt", "/w/a.txt"]
        executables = [
          "/usr/bin/cat", "/usr/bin/tee", "/usr/bin/head", "/usr/bin/grep", "/usr/bin/sort",
          "/usr/bin/uniq",
        ]

        [[rule]]
        command = "*"
        then = "allow"
    "#})?;
    for (command, decision) in [
        ("cat input.txt | tee log", Decision::Allow),
        ("grep x input.txt | sort | uniq -c", Decision::Allow),
        ("cat input.txt > copy.txt & cat a.txt", Decision::Allow),
        ("cd ./demo && : & cat ./a.txt", Decision::LetHarnessDecide),
    ] {
        expect_that!(
            policy.decide_example(command).decision,
            eq(decision),
            "{command}"
        );
    }
    Ok(())
}

/// A git call that only reads leaves the repository as it was only when nothing set for it may
/// change what it does, so a deny on a later git call's repository still holds.
#[gtest]
fn a_variable_set_for_a_reading_git_call_reaches_the_repository() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/git"]
        repositories = [{ worktree = "/w" }]

        [[rule]]
        command = "git push"
        when = 'git.checkout == "/w"'
        then = "deny"
    "#})?;
    for (command, expected) in [
        ("git status && git push", Deny),
        ("git log --format=%B -1 && git push", Deny),
        ("git remote get-url origin && git push", Deny),
        ("GIT_PAGER='' git log -1 && git push", Ask),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// `git checkout NAME` with NAME alone switches branches where git resolves NAME as a revision,
/// or guesses a new branch from a remote-tracking branch of that name, and otherwise reads it as
/// a pathspec. A revision keeps every change and names no path, even beside a file of its name.
#[gtest]
fn a_checkout_of_a_ref_keeps_changes() -> Result<()> {
    let policy_text = indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/git"]
        paths = ["/w/main", "/w/src/main.rs", "/w/notes"]
        repositories = [
          { worktree = "/w", head = "refs/heads/feature", config = { "remote.origin.url" = "o", "remote.origin.fetch" = "+refs/heads/*:refs/remotes/origin/*", "remote.up.url" = "u", "remote.up.fetch" = "+refs/heads/main:refs/remotes/up/main", "remote.solo.url" = "s", "remote.solo.fetch" = "+refs/heads/release:refs/remotes/solo/release", "remote.pair.url" = "p", "remote.pair.fetch" = "+refs/heads/*:refs/remotes/pair/*" }, refs = ["refs/heads/feature", "refs/heads/main", "refs/tags/v1.0.0", "refs/remotes/origin/topic", "refs/remotes/up/stale", "refs/remotes/solo/release", "refs/remotes/origin/shared", "refs/remotes/pair/shared"] },
        ]

        [let]
        kept = ["/w/main", "/w/notes"]

        [[rule]]
        command = "git checkout"
        when = "git.discards_changes"
        then = "ask"

        [[rule]]
        command = "git checkout"
        when = "!git.discards_changes"
        then = "allow"

        [[rule]]
        command = "git branch"
        then = "allow"

        [[rule]]
        access = ["write", "delete"]
        when = "inside(kept)"
        then = "deny"
    "#};
    let policy = Policy::parse(policy_text)?;
    for (command, expected) in [
        ("git checkout main", Allow),
        ("git checkout -q feature", Allow),
        ("git checkout v1.0.0", Allow),
        ("git -C /w checkout main", Allow),
        ("git checkout refs/heads/main", Allow),
        // git makes a local branch from the one remote-tracking branch of that name.
        ("git checkout topic", Allow),
        ("git checkout --no-guess topic", Ask),
        // A single-branch clone maps that branch alone.
        ("git checkout release", Allow),
        // A remote-tracking branch no fetch mapping gives that name is no guess, and an older
        // git reads a name that two remotes track as a pathspec.
        ("git checkout stale", Ask),
        ("git checkout shared", Ask),
        // A path, or a name the repository does not settle.
        ("git checkout src/main.rs", Ask),
        ("git checkout notes", Ask),
        ("git checkout main -- notes", Deny),
        // `--merge` may merge changes into the switch.
        ("git checkout --merge main", Ask),
        // An earlier step may change which refs there are.
        ("git branch -D main && git checkout main", Ask),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    // A word the repository does not settle may still be a path.
    let anywhere = Policy::parse(&policy_text.replace("git.discards_changes", "false"))?;
    for (command, expected) in [
        ("git checkout main", Allow),
        ("git checkout notes", Unknown),
    ] {
        expect_that!(
            outcome(&anywhere.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// A git call that changes the index, objects or files of the work tree leaves the repository known,
/// while a patch may change a settings file that lies there (#486).
#[gtest]
fn git_calls_on_files_keep_the_repository() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/git"]
        paths = ["/w/a", "/w/fix.patch", "/inc/a", "/inc/shared.inc", "/inc/fix.patch", "/link/fix.patch", "/shared/team.inc"]
        links = { "/etc/inc" = "/link/config", "/link/config" = "/shared" }
        repositories = [
          { worktree = "/w", head = "refs/heads/main", config = { "remote.origin.url" = "git@github.com:owner/tool.git" }, refs = ["refs/heads/main"] },
          { worktree = "/inc", head = "refs/heads/main", config = { "remote.origin.url" = "git@github.com:owner/tool.git", "include.path" = "../shared.inc" }, refs = ["refs/heads/main"] },
          { worktree = "/link", head = "refs/heads/main", config = { "remote.origin.url" = "git@github.com:owner/tool.git", "include.path" = "/etc/inc/team.inc" }, refs = ["refs/heads/main"] },
        ]

        [[rule]]
        command = "git checkout"
        when = 'git.discards_changes || git.repo != "owner/tool"'
        then = "ask"

        [[rule]]
        command = "git push"
        when = "git.force"
        then = "deny"
    "#})?;
    for (first, expected) in [
        ("git apply fix.patch", Defer),
        ("git apply --check fix.patch", Defer),
        ("git am fix.patch", Defer),
        ("git format-patch -1 -o out", Defer),
        ("git archive HEAD > a.tar", Defer),
        ("git hash-object a", Defer),
        ("git mv a b", Defer),
        ("git rm -q a", Defer),
        ("git read-tree HEAD", Defer),
        ("git update-index --refresh", Defer),
        ("git write-tree", Defer),
        ("git commit-tree -m x HEAD^{tree}", Defer),
        ("git merge-tree --write-tree main feat", Defer),
        ("git apply --unsafe-paths fix.patch", Ask),
        (r#"git apply "$patch""#, Ask),
        ("git archive --remote=origin --exec=./x HEAD", Ask),
        ("git gc", Ask),
        ("cd /inc && git hash-object a", Defer),
        ("cd /inc && git apply fix.patch", Ask),
        ("cd /inc && git am fix.patch", Ask),
        ("cd /link && git mv a b", Defer),
        // A patch may lead the symlink to the settings elsewhere.
        ("cd /link && git apply fix.patch", Ask),
        ("cd /inc && git mv shared.inc b", Ask),
    ] {
        let command = format!("{first}; git checkout -b feat");
        let verdict = policy.decide_example(&command);
        expect_that!(
            outcome(&verdict),
            eq(expected),
            "for {command:?}: {:?}",
            verdict.reasons
        );
    }
    // What only adds objects or changes the index leaves the refs a push reads, and `git am` does not.
    assert_decisions_under(
        &policy,
        &[
            ("git mv a b; git push origin main:main", Defer),
            ("git am fix.patch; git push origin main:main", Ask),
        ],
    );
    Ok(())
}

/// A variable the command exports leaves the repository known unless git, its shell or its loader may
/// read it, but keeps the call from an allow (#485).
#[gtest]
fn a_variable_git_does_not_read_keeps_the_repository() -> Result<()> {
    let policy = |git: &str| {
        Policy::parse(&formatdoc! {r#"
            [settings]
            programs = ["{git}"]

            [fixture]
            executables = ["{git}"]
            links = {{ "/bin/git" = "{git}" }}
            repositories = [
              {{ worktree = "/w", head = "refs/heads/main", config = {{ "remote.origin.url" = "git@github.com:owner/tool.git" }}, refs = ["refs/heads/main"] }},
            ]

            [[rule]]
            command = "git checkout"
            when = 'git.discards_changes || git.repo != "owner/tool"'
            then = "ask"

            [[rule]]
            command = "git push"
            when = "git.force"
            then = "deny"

            [[rule]]
            command = "git status"
            then = "allow"
        "#})
    };
    assert_decisions_under(
        &policy("/usr/bin/git")?,
        &[
            ("export X=1; git checkout -b feat", Unknown),
            ("export GIT_DIR=/x; git checkout -b feat", Ask),
            ("export HOME=/x; git checkout -b feat", Ask),
            ("export XDG_CONFIG_HOME=/x; git checkout -b feat", Ask),
            ("export PATH=/x:$PATH; git checkout -b feat", Ask),
            ("export LD_PRELOAD=/x.so; git checkout -b feat", Ask),
            ("export BASH_ENV=/x; git checkout -b feat", Ask),
            ("export DEVELOPER_DIR=/x; git checkout -b feat", Ask),
            ("export X=1; git push origin main:main", Unknown),
            ("git status", Allow),
            ("export X=1; git status", Unknown),
        ],
    );
    // Only macOS's own git starts the one of a developer directory.
    assert_decisions_under(
        &policy("/opt/homebrew/bin/git")?,
        &[("export DEVELOPER_DIR=/x; git checkout -b feat", Unknown)],
    );
    // The variable may choose which git a version manager starts.
    assert_decisions_under(
        &policy("/opt/shims/git")?,
        &[
            ("git checkout -b feat", Defer),
            ("export X=1; git checkout -b feat", Ask),
        ],
    );
    Ok(())
}

/// The reason a changed environment gives names the variables that count (#489).
#[gtest]
fn a_changed_environment_is_named() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]
        plain_variables = ["NO_COLOR"]

        [fixture]
        executables = ["/usr/bin/ls", "/usr/bin/env", "/usr/bin/timeout", "/usr/bin/mise"]

        [[rule]]
        command = "*"
        when = "read_only"
        then = "allow"
    "#})?;
    for (command, changed) in [
        ("export X=1 NO_COLOR=1; ls", "`X`"),
        ("export X=1; Y=2; export Z; ls", "`X`, `Z`"),
        ("env X=1 ls", "`X`"),
        ("env -u Y ls", "`Y`"),
        ("X=1 timeout 5 ls", "`X`"),
        (
            r#"eval "$(mise env -s bash)"; ls"#,
            "environment variables hellnah cannot name",
        ),
        ("env -i ls", "environment variables hellnah cannot name"),
    ] {
        let verdict = policy.decide_example(command);
        let reasons: Vec<&str> = (verdict.reasons.iter())
            .map(|reason| reason.text.as_str())
            .filter(|text| text.starts_with("part of the command"))
            .collect();
        let expected = format!(
            "part of the command cannot be analyzed: the command changes {changed}, which can change \
             what a program runs"
        );
        expect_that!(reasons, eq(&vec![expected.as_str()]), "for {command:?}");
    }
    Ok(())
}

/// A git call that changes no remote, as a switch, a merge, a fetch from a named remote, a
/// worktree removal or a branch deletion, leaves `git.repo` known for the steps after it, while
/// one that may change remotes, or a write to a file git reads its settings from, does not.
#[gtest]
fn git_calls_that_change_no_remote_keep_the_repository() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/git", "/usr/bin/ln", "/usr/bin/rm"]
        paths = ["/w/.git/", "/w/sub/", "/w/config.inc", "/w/release.bundle", "/repo-feature/", "/transfer/release.bundle"]
        repositories = [
          { worktree = "/w", head = "refs/heads/feature", config = { "remote.origin.url" = "git@github.com:owner/tool.git", "include.path" = "../config.inc" }, refs = ["refs/heads/main", "refs/heads/feature", "refs/remotes/origin/main"] },
        ]

        [let]
        agent_repos = ["owner/tool"]
        transfer = ["/transfer/release.bundle", "/w/release.bundle"]

        [[rule]]
        access = "read"
        when = "inside(transfer)"
        then = "ask"

        [[rule]]
        command = "git branch"
        when = "git.changes_branches && !(git.repo in agent_repos)"
        then = "ask"
    "#})?;
    for (command, expected) in [
        ("git branch -D feature", Defer),
        // A fetch reads the repository its first word names, which may be a bundle.
        ("git fetch -q ../transfer/release.bundle main", Ask),
        ("git fetch -q file:///transfer/release.bundle main", Ask),
        // git reads a word that names no remote as a path, and a URL names a repository
        // elsewhere.
        ("git fetch -q release.bundle main", Ask),
        // git reads a relative source from the top of the worktree, after a switch too.
        (
            "cd sub && git fetch -q ../transfer/release.bundle main",
            Ask,
        ),
        // A repository the command makes is the top a fetch in it reads from, and a top an
        // earlier step may have moved leaves the source's place unknown.
        (
            "git init -q /scratch && git -C /scratch fetch -q ../transfer/release.bundle main",
            Ask,
        ),
        (
            "git config x.y z && git fetch -q ../transfer/release.bundle main",
            Unknown,
        ),
        ("git -C sub fetch -q ../transfer/release.bundle main", Ask),
        (
            "git switch -q main && git fetch -q release.bundle main",
            Ask,
        ),
        ("git switch -q main && git fetch -q origin", Defer),
        ("git fetch -q origin", Defer),
        (
            "git fetch -q 'file:///transfer/release%2Ebundle' main",
            Unknown,
        ),
        ("git revert --no-edit HEAD && git branch -D feature", Defer),
        // A symlink the command makes may lead a config file git reads elsewhere.
        (
            "ln -sfn /profiles/shared.inc /h/project.inc && git branch -D feature",
            Ask,
        ),
        ("git fetch -q https://github.com/owner/tool.git main", Defer),
        // An open for output lands on the file the walk resolves: outside the git directories
        // and the files git reads settings from, it changes neither, in the worktree too; where
        // the walk cannot place it, it may (#352, #357).
        ("echo x > /tmp/notes && git branch -D feature", Defer),
        ("echo x > /w/notes && git branch -D feature", Defer),
        (r#"echo x > "$OUT" && git branch -D feature"#, Ask),
        (
            "git switch -q main && git merge -q --ff-only origin/main && git branch -D feature",
            Defer,
        ),
        (
            "git fetch -q origin && git worktree remove ../repo-feature && git branch -D feature",
            Defer,
        ),
        // A step that may change the remotes, or the file git reads them from.
        (
            "git remote set-url origin git@github.com:other/tool.git && git branch -D feature",
            Ask,
        ),
        (
            "git config remote.origin.url git@github.com:other/tool.git && git branch -D feature",
            Ask,
        ),
        ("echo >> .git/config && git branch -D feature", Ask),
        (
            "git fetch --upload-pack=x origin && git branch -D feature",
            Ask,
        ),
        // A config file an include names, whether it is there or not, and from below the top.
        ("rm -f config.inc && git branch -D feature", Ask),
        ("rm -f /w/other.inc && git branch -D feature", Defer),
        ("echo >> .git/config && git -C sub branch -D feature", Ask),
        // A worktree git may take by the end of its path removes a directory the walk cannot
        // place.
        (
            "git worktree remove repo-feature && git branch -D feature",
            Ask,
        ),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// The shell performs a command's redirections in order and stops at one that fails, so the
/// path where it failed writes none of those after it.
#[gtest]
fn a_failed_redirection_opens_none_after_it() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/git", "/usr/bin/sort"]
        repositories = [{ worktree = "/w" }]

        [[rule]]
        command = "git push"
        when = 'git.checkout == "/w"'
        then = "deny"

        [[rule]]
        command = "git status"
        then = "deny"
    "#})?;
    // Each command leaves paths with and without its write, which merge once they are too
    // many, keeping apart the path that wrote nothing. A write into `.git` is one the push
    // sees.
    let sorts = (1..=6)
        .map(|n| format!("sort {n}.txt > .git/{n}.out"))
        .collect::<Vec<_>>()
        .join("; ");
    for (command, expected) in [
        (
            "sort < unsorted.txt > .git/manifest || git push".to_owned(),
            Deny,
        ),
        (
            "sort < unsorted.txt > .git/manifest && git push".to_owned(),
            Ask,
        ),
        (
            "{ sort; } < unsorted.txt > .git/manifest || git push".to_owned(),
            Deny,
        ),
        (format!("{sorts}; git status"), Deny),
        (format!("{sorts} || git push"), Deny),
    ] {
        expect_that!(
            outcome(&policy.decide_example(&command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// A rule on every git call reads the checkout's remotes, which are unknown on a call with no
/// checkout, such as a clone or a subcommand hellnah does not know.
#[gtest]
fn a_rule_on_every_git_call_reads_the_remotes() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/git"]
        paths = ["/w/.git/", "/data/src/.git/"]
        repositories = [
          { worktree = "/w", head = "refs/heads/main", config = { "remote.origin.url" = "git@github.com:owner/tool.git" }, refs = ["refs/heads/main"] },
          { worktree = "/data/src", head = "refs/heads/main", refs = ["refs/heads/main"] },
        ]

        [[rule]]
        command = "git"
        when = 'git.config.exists(k, k in ["user.name", "user.email"]) && git.remotes != []'
        then = "ask"
        reason = "This overrides the git identity."
    "#})?;
    for (command, expected) in [
        (
            "git init -q /data/fixture && git -C /data/fixture -c user.name=t -c user.email=t@t commit -q --allow-empty -m base",
            Defer,
        ),
        ("git -c user.name=t commit -q -m x", Ask),
        ("git -c user.name=t ci -m x", Ask),
        ("git clone -c user.email=t@t /data/src /data/dst", Ask),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// A repository `git init` makes keeps its `[]` across the setup agents do around it: making
/// or clearing directories before it, an identity set in the call's environment, and an identity
/// written to its own config. A step that may add a remote, or leave an old repository in place,
/// still forgets it.
#[gtest]
fn a_throwaway_repository_keeps_its_remotes_across_its_setup() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/git", "/usr/bin/mkdir", "/usr/bin/rm", "/usr/bin/cp", "/usr/bin/chmod", "/usr/bin/test"]
        paths = ["/data/fx/.git/objects/", "/data/fx/cache/", "/data/tpl/", "/data/fixtures/"]
        links = { "/data/current" = "/data/fixtures" }
        repositories = [
          { worktree = "/data/fx", head = "refs/heads/main", config = { "remote.origin.url" = "/data/up" }, refs = ["refs/heads/main"] },
        ]

        [[rule]]
        command = "git"
        when = '(git.config.exists(k, k in ["user.name", "user.email"]) || git.env.exists(v, v.startsWith("GIT_AUTHOR_"))) && git.remotes != []'
        then = "ask"
        reason = "This overrides the git identity."

        [[rule]]
        command = "git checkout"
        when = "git.remotes != []"
        then = "ask"
        reason = "This checkout may reach a remote."
    "#})?;
    let new = "git -C /data/new -c user.name=t commit -q --allow-empty -m b";
    let old = "git -C /data/fx -c user.name=t commit -q --allow-empty -m b";
    let here = "git -c user.name=t commit -q --allow-empty -m b";
    for (command, expected) in [
        (format!("git init -q /data/new && {new}"), Defer),
        (format!("mkdir -p /data/other && git init -q /data/new && {new}"), Defer),
        (format!("set -e; mkdir -p /data/new/src; cd /data/new; git init -q -b main; git config user.name t; {here}"), Defer),
        // A removal that succeeded leaves nothing of the old repository.
        (format!("rm -rf /data/fx && git init -q /data/fx && {old}"), Defer),
        (format!("D=/data/fx && rm -rf $D && mkdir -p $D && cd $D && git init -q -b main && {here}"), Defer),
        (format!("rm -rf /data/fx && mkdir -p /data/fx/state /data/fx/work && cd /data/fx/work && git init -q && {here}"), Defer),
        (format!("rm -rf /data/fx && mkdir -p /data/fx && mkdir -p /data/fx/src && cd /data/fx && git init -q && {here}"), Defer),
        // Files written after the init are placed in it, so the checkout keeps its `[]`.
        ("D=/data/fx && rm -rf $D && mkdir -p $D && cd $D && git init -q -b main && echo 'fn a() {}' > a.rs && git add a.rs && git -c user.name=t -c user.email=t@t commit -qm base".to_owned(), Defer),
        (format!("rm -rf /data/fx && git init -q /data/fx && cd /data/fx && echo x > a.rs && {here}"), Defer),
        (format!("set -e; mkdir -p /data/new/src; cd /data/new; git init -q -b main; echo x > src/a.rs; {here}"), Defer),
        (format!("rm -rf /data/fx && mkdir -p /data/fx && cd /data/fx && git init -q && mkdir -p src && echo x > src/a.rs && {here}"), Defer),
        // A removal leaves nothing of what earlier steps changed below it, and `mkdir -p` leaves
        // a symlink to a directory as it is.
        (format!("chmod -R u+w /data/fx/.git/objects && rm -rf /data/fx && mkdir -p /data/fx && cd /data/fx && git init -q && {here}"), Defer),
        ("mkdir -p /data/current && git init -q /data/current/new && git -C /data/current/new -c user.name=t commit -q --allow-empty -m b".to_owned(), Defer),
        (format!("(if test -d /data/fx/cache; then chmod -R u+w /data/fx/cache; fi && rm -rf /data/fx) && mkdir -p /data/fx && cd /data/fx && git init -q && {here}"), Defer),
        // A removal of nothing changes nothing, even where it may fail.
        (format!("S=/data/new; rm -rf $S; mkdir -p $S/state $S/work && cd $S/work && git init -q && {here}"), Defer),
        ("git init -q /data/new && GIT_AUTHOR_NAME=t git -C /data/new commit -q --allow-empty -m b".to_owned(), Defer),
        // A copy or a write to a file outside the places git reads settings from (#352).
        (format!("cp -r /data/tpl /tmp/b && git init -q /data/new && {new}"), Defer),
        (format!("echo hi > /tmp/note && git init -q /data/new && {new}"), Defer),
        ("git init -q /data/new && git -C /data/new config user.email t@t && git -C /data/new checkout -qb x".to_owned(), Defer),
        // An init keeps the config of a repository that may still be there.
        (format!("git init -q /data/fx && {old}"), Ask),
        (format!("rm -rf /data/fx; git init -q /data/fx && {old}"), Ask),
        (format!("rm -rf /data/fx; mkdir -p /data/fx && cd /data/fx && git init -q && {here}"), Ask),
        (format!("rm -rf /data/fx && mkdir -p /data/fx && cd /data/fx && git init -q && cp -r /data/tpl/. . && {here}"), Ask),
        (format!("rm -ri /data/fx && git init -q /data/fx && {old}"), Ask),
        // Without `-f`, rm may prompt and skip the tree, and a `..` may climb out of a name that
        // is not there.
        (format!("rm -r /data/fx && git init -q /data/fx && {old}"), Ask),
        (format!("rm -rf /data/build/../fx && git init -q /data/fx && {old}"), Ask),
        (format!("rm -rf /data/fx/.git/config && git init -q /data/fx && {old}"), Ask),
        (format!("rm -rf /data/fx && cp -r /data/tpl /data/fx && git init -q /data/fx && {old}"), Ask),
        // A step that may change what git gives a new repository, or the repository itself.
        (format!(r#"echo '[remote "o"]' >> ~/.gitconfig && git init -q /data/new && {new}"#), Ask),
        (format!("git config --global user.name t && git init -q /data/new && {new}"), Ask),
        ("git init -q /data/new && GIT_DIR=/data/fx/.git git -C /data/new -c user.name=t commit -q --allow-empty -m b".to_owned(), Ask),
        (format!("git init -q /data/new && git -C /data/new config remote.origin.url /data/up && {new}"), Ask),
        (format!("git init -q /data/new && git -C /data/new config include.path /data/inc && {new}"), Ask),
    ] {
        expect_that!(
            outcome(&policy.decide_example(&command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// What a successful `mkdir` or removal leaves is known to the steps after it, only where every
/// path of the walk left it, and a symlink the command makes is still followed.
#[gtest]
fn made_directories_are_known_where_every_path_made_them() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/mkdir", "/usr/bin/rm", "/usr/bin/ln", "/usr/bin/cat", "/usr/bin/test"]
        paths = ["/data/reference/manifest.json", "/data/old/", "/data/probe/"]
        links = { "/data/old/lnk" = "/data/reference" }

        [let]
        manifest = ["/data/reference/manifest.json"]
        result = ["/data/result.txt"]

        [[rule]]
        command = ["mkdir", "rm", "ln", "cat", "test"]
        then = "allow"

        [[rule]]
        access = "read"
        when = "inside(manifest)"
        then = "deny"

        [[rule]]
        access = "write"
        when = "inside(result)"
        then = "ask"
    "#})?;
    for (command, expected) in [
        // `inputs` is a directory on one path only, so where the link lands is unknown.
        (
            "mkdir -p /data/job && (if test -d /data/reference; then mkdir -p /data/job/inputs; fi) && ln -s /data/reference /data/job/inputs && cat /data/job/inputs/reference/manifest.json",
            Unknown,
        ),
        (
            "mkdir -p /data/job && ln -s /data/reference /data/job/in && cat /data/job/in/manifest.json",
            Deny,
        ),
        // A directory the command made may not be one the user can enter.
        (
            "rm -rf /data/probe && mkdir -m 000 /data/probe && (cd /data/probe || printf 'cannot enter' > /data/result.txt)",
            Ask,
        ),
        // The removal took the old link with it.
        (
            "rm -rf /data/old && mkdir -p /data/old && cat /data/old/lnk/manifest.json",
            Allow,
        ),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// git runs `git SUBCOMMAND --help` as `git help SUBCOMMAND`, which acts on no checkout, so
/// the checkout's facts are unknown there as they are for `git help`, and one of its own commands
/// with `-h` alone prints its usage (#361).
#[gtest]
fn a_help_flag_first_is_git_help() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/git"]
        paths = ["/w/.git/rebase-merge/"]
        repositories = [{ worktree = "/w", head = "refs/heads/main", refs = ["refs/heads/main"] }]

        [[rule]]
        command = ["git status", "git grep"]
        when = "git.rebasing"
        then = "deny"

        [[rule]]
        command = ["git commit", "git add"]
        when = 'flag("--patch")'
        then = "ask"

        [[rule]]
        command = "git push"
        when = "git.force"
        then = "ask"
    "#})?;
    for (command, expected) in [
        ("git status", Deny),
        ("git status --help", Defer),
        ("git help status", Defer),
        // Only a first `--help` switches to help.
        ("git status -s --help", Deny),
        ("git status -h", Defer),
        ("git commit -h", Defer),
        ("git push -h", Defer),
        ("git add -h", Defer),
        ("git add -h; git commit -h", Defer),
        // git takes `-h` for help only as the one word, and grep's `-h` is an option of its own.
        ("git grep -h TODO", Deny),
        ("git commit -h -m x", Ask),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    // Usage and help alone only print, while help with a topic may open a viewer; its words
    // name topics, not paths, wherever it runs.
    let reads = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/git"]
        paths = ["/other/"]
        repositories = [{ worktree = "/w" }, { worktree = "/other" }]

        [let]
        other = ["/other/**"]

        [[rule]]
        command = "git"
        when = "read_only"
        then = "allow"

        [[rule]]
        access = "unknown"
        when = "inside(other)"
        then = "deny"
    "#})?;
    for (command, expected) in [
        ("git commit -h", Allow),
        ("git -C /other commit -h", Allow),
        ("git help", Allow),
        ("git version", Allow),
        ("git help commit", Defer),
        ("git -C /other help commit", Defer),
        ("git commit --help", Defer),
        ("git help --web commit", Defer),
    ] {
        expect_that!(
            outcome(&reads.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// A path whose last component a step does not follow names that component wherever the
/// directory above it is known, even one a clone in the command just filled, while a path through
/// a component the clone may have made a symlink stays unknown.
#[gtest]
fn a_path_in_a_new_clone_resolves_up_to_its_last_component() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [let]
        protected = ["/c/README.md", "/c/docs/guide.md"]

        [fixture]
        executables = ["/usr/bin/git", "/usr/bin/rm", "/usr/bin/mkdir"]
        paths = ["/w/.git/"]
        repositories = [
          { worktree = "/w", head = "refs/heads/main", refs = ["refs/heads/main"] },
        ]

        [[rule]]
        command = ["git clone", "rm", "mkdir"]
        then = "allow"

        [[rule]]
        access = ["delete", "write"]
        when = "inside(protected)"
        then = "deny"
    "#})?;
    for (command, expected) in [
        ("git clone -q /w /c && rm -f /c/README.md", Deny),
        ("git clone -q /w /c && rm -f /c/LICENSE", Allow),
        ("git clone -q /w /c && mkdir /c/build", Allow),
        ("git clone -q /w /c && rm -f /c/docs/guide.md", Deny),
        ("git clone -q /w /c && rm -f /c/docs/notes.md", Unknown),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// `git.remotes` names a checkout's remotes, `[]` for a repository without any, as the snapshot
/// shows them, and as a `git init` or a clone in the same command leaves them, until a later step
/// but a commit may change them.
#[gtest]
fn a_checkout_names_its_remotes() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/git", "/opt/git", "/usr/bin/mkdir", "/usr/bin/rm"]
        paths = ["/w/.git/", "/n/.git/", "/t/a.rs", "/d/"]
        links = { "/s" = "/d" }
        repositories = [
          { worktree = "/w", head = "refs/heads/main", config = { "remote.origin.url" = "git@github.com:owner/tool.git" }, refs = ["refs/heads/main"] },
          { worktree = "/n", head = "refs/heads/main", refs = ["refs/heads/main"] },
        ]

        [[rule]]
        command = ["git init", "git clone", "git remote", "git add", "git commit", "git config", "rm"]
        then = "allow"

        [[rule]]
        command = "git checkout"
        when = 'git.remotes == [] || git.remotes == ["fixture"]'
        then = "deny"

        [[rule]]
        command = "git checkout"
        when = 'git.remotes == ["origin"]'
        then = "allow"
    "#})?;
    for (command, expected) in [
        ("git checkout -qb feature", Allow),
        ("git -C /n checkout -qb feature", Deny),
        // A repository `git init` makes has no remotes, also after its first commit.
        (
            "cd /t && git init -q -b main && git add . && git commit -qm base && git checkout -qb feature",
            Deny,
        ),
        ("git init -q /t && git -C /t checkout -qb feature", Deny),
        // An identity set for one commit names no program, and one a setting names changes what
        // the call's words name.
        (
            "git init -q /t && git -C /t -c user.name=t -c user.email=t@t commit -q --allow-empty -m base && git -C /t checkout -qb feature",
            Deny,
        ),
        (
            "git init -q /t && git -C /t -c core.pager=less commit -q --allow-empty -m base && git -C /t checkout -qb feature",
            Deny,
        ),
        // A write in its worktree outside its `.git` leaves a new repository's remotes alone,
        // and one to its config or the user's does not.
        (
            r"git init -q /t && printf 'x\n' > /t/b.rs && git -C /t add . && git -C /t commit -qm base && git -C /t checkout -qb feature",
            Deny,
        ),
        (
            "git init -q /t && echo >> /t/.git/config && git -C /t checkout -qb feature",
            Ask,
        ),
        (
            "git init -q /t && echo >> /h/.gitconfig && git -C /t checkout -qb feature",
            Ask,
        ),
        // A change through a symlink is judged where it lands.
        (
            "git init -q /d && mkdir /s/src && git -C /d checkout -qb feature",
            Deny,
        ),
        // git enters a directory through a symlink to it.
        ("git init -q /s && git -C /d checkout -qb feature", Deny),
        ("git init -q /s && git -C /s checkout -qb feature", Deny),
        // A working directory the walk cannot place changes nothing.
        (
            r#"cd "$(git rev-parse --show-toplevel)" && git init -q /t && git -C /t checkout -qb feature"#,
            Deny,
        ),
        // A git the policy does not trust may change anything, and an earlier step may have
        // changed the setup a new repository takes.
        (
            "git init -q /t && /opt/git -C /t commit --allow-empty -qm base && git -C /t checkout -qb feature",
            Ask,
        ),
        (
            "git config --global init.templateDir /x && git init -q /t && git -C /t checkout -qb feature",
            Ask,
        ),
        (
            "echo >> /h/.gitconfig && git init -q /t && git -C /t checkout -qb feature",
            Ask,
        ),
        // An init may initialize a repository again, or take remotes from a template.
        ("git init -q && git checkout -qb feature", Ask),
        (
            "git init -q --template=/x /t && git -C /t checkout -qb feature",
            Ask,
        ),
        // A clone names its source's remote.
        (
            "git clone -q /w /c && git -C /c checkout -qb feature",
            Allow,
        ),
        // A file removed from the clone leaves its remotes alone.
        (
            "git clone -q /w /c && rm -f /c/README.md && git -C /c checkout -qb feature",
            Allow,
        ),
        (
            "git clone -q -o fixture /w /c && git -C /c checkout -qb feature",
            Deny,
        ),
        (
            "git clone -q /n /c && git -C /c checkout -qb feature",
            Allow,
        ),
        // A step that may change the remotes.
        (
            "git init -q /t && git -C /t remote add origin u && git -C /t checkout -qb feature",
            Ask,
        ),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// A git call the policy trusts knows the repository it acts on, a linked worktree's main
/// checkout and whether a rebase is in progress, unless a step before it may have changed what
/// git would report.
#[gtest]
fn git_calls_know_their_repository() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        paths = [
          "/w/src/main.rs", "/w/lib/.git/", "/wt/x/README.md", "/r/.git/rebase-merge/", "/tmp/",
          "/a/.git/rebase-apply/applying", "/a/.git/rebase-merge/", "/d/.git/",
        ]
        executables = [
          "/usr/bin/git", "/usr/bin/cat", "/usr/bin/cargo", "/usr/bin/mkdir", "/usr/bin/rm",
          "/usr/bin/ln", "/w/tools/git",
        ]
        links = { "/d/.git/rebase-merge" = "/gone" }
        repositories = [
          { worktree = "/w" },
          { worktree = "/wt/x", git_dir = "/w/.git/worktrees/x", checkout = "/w" },
          { worktree = "/r" },
          { worktree = "/a" },
          { worktree = "/d" },
        ]

        [[rule]]
        command = ["git push", "git config"]
        when = 'git.checkout == "/w"'
        then = "allow"

        [[rule]]
        command = "git checkout"
        when = "git.rebasing"
        then = "deny"

        [[rule]]
        command = [
          "git status", "git checkout", "git switch", "git commit", "git stash", "cat", "cargo",
          "echo", "mkdir", "rm", "ln",
        ]
        then = "allow"
    "#})?;
    for (command, decision) in [
        ("git push", Decision::Allow),
        ("git -C /wt/x push", Decision::Allow),
        ("git -C /r push", Decision::LetHarnessDecide),
        ("cd /tmp && git push", Decision::LetHarnessDecide),
        ("git -C /r checkout x", Decision::AlwaysDeny),
        ("git checkout x", Decision::Allow),
        // As git does, `rebase-apply` with `applying` is `git am`, and a marker is followed.
        ("git -C /a checkout x", Decision::Allow),
        ("git -C /d checkout x", Decision::AskUser),
        // A git the policy does not trust is never run to ask.
        ("./tools/git push", Decision::LetHarnessDecide),
        // A program changes only what its words name (ADR 20, X1), and a git call that only
        // reads changes nothing.
        ("cat src/main.rs && git push", Decision::Allow),
        ("git status && git push", Decision::Allow),
        ("cargo && git push", Decision::Allow),
        // A git call that may do more than read does not.
        (
            "git status --porcelain=$v && git push",
            Decision::LetHarnessDecide,
        ),
        ("git checkout main && git push", Decision::LetHarnessDecide),
        ("git switch main && git push", Decision::LetHarnessDecide),
        ("git commit -m x && git push", Decision::Allow),
        ("git stash && git push", Decision::LetHarnessDecide),
        ("git commit --amend --no-edit && git push", Decision::Allow),
        // A path a step changes leaves the repository known unless git reads it: the git
        // directories, the `.git` git finds from where it runs, a config file, or a directory
        // above one, or a symlink, which may lead one elsewhere (#357).
        ("cargo build && git push", Decision::Allow),
        ("echo x > notes.txt; git push", Decision::Allow),
        ("mkdir -p /tmp/n; git push", Decision::Allow),
        ("echo x > src/main.rs && git -C src push", Decision::Allow),
        ("echo x > /w/notes; git -C /wt/x push", Decision::Allow),
        ("echo x > .git/HEAD; git push", Decision::LetHarnessDecide),
        (
            "echo x >> .git/config; git push",
            Decision::LetHarnessDecide,
        ),
        (
            "echo x > /w/.git/refs/heads/x; git -C /wt/x push",
            Decision::LetHarnessDecide,
        ),
        (
            "mkdir -p src/.git && git -C src push",
            Decision::LetHarnessDecide,
        ),
        // A change inside a `.git` git passes on its way may make it a repository.
        (
            "echo x > lib/.git/HEAD && git -C lib push",
            Decision::LetHarnessDecide,
        ),
        ("rm -rf /w && git push", Decision::LetHarnessDecide),
        ("ln -s /tmp t && git push", Decision::LetHarnessDecide),
        // Steps that run at once are read in the order they are written (ADR 20, X3).
        ("git push | cat > notes.txt", Decision::Allow),
        // Something that points git elsewhere leaves the repository unknown.
        ("git --git-dir=/r/.git push", Decision::LetHarnessDecide),
        ("GIT_DIR=/r/.git git push", Decision::LetHarnessDecide),
        // A config call may act on a file other than the repository's own.
        ("git config --get a.b", Decision::Allow),
        ("git config --global --get a.b", Decision::LetHarnessDecide),
        (
            "git config --file ~/x --get a.b",
            Decision::LetHarnessDecide,
        ),
        ("git config -f/dev/null --list", Decision::LetHarnessDecide),
        (
            "git config --fil=/dev/null --list",
            Decision::LetHarnessDecide,
        ),
    ] {
        expect_that!(
            policy.decide_example(command).decision,
            eq(decision),
            "{command}"
        );
    }
    // Only a git call that acts on the repository it finds has one to ask about; `init` and
    // `clone` act on the one they name.
    for command in ["ls", "git init", "git clone"] {
        let error = Policy::parse(&formatdoc! {r#"
            [[rule]]
            command = "{command}"
            when = "git.rebasing"
            then = "deny"
        "#})
        .err()
        .map(|err| err.to_string());
        expect_that!(
            error,
            some(contains_substring(format!(
                "`{command}` does not provide `git.rebasing`"
            ))),
            "{command}"
        );
    }
    Ok(())
}

/// A push keeps the facts a rule on pushes reads across steps that change paths git does not
/// read, a program's operands among them, as `cargo test` names `./test`, while a write to the
/// git directory or a config file, one an include names too, leaves them unknown (#357).
#[gtest]
fn a_push_keeps_its_facts_across_changes_git_does_not_read() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        paths = ["/w/README.md", "/w/.git/", "/tmp/a"]
        executables = [
          "/usr/bin/git", "/usr/bin/cargo", "/usr/bin/cp", "/usr/bin/sed", "/usr/bin/mkdir",
          "/usr/bin/cat",
        ]
        repositories = [
          { worktree = "/w", head = "refs/heads/feat", config = { "remote.origin.url" = "o", "branch.feat.remote" = "origin", "branch.feat.merge" = "refs/heads/feat", "include.path" = "../shared.inc" }, refs = ["refs/heads/feat", "refs/heads/main", "refs/remotes/origin/feat", "refs/remotes/origin/HEAD -> refs/remotes/origin/main"] },
        ]

        [[rule]]
        command = "git push"
        when = 'git.force || git.deleted != [] || git.pushed.exists(r, !r.startsWith("refs/heads/") || r == git.remote_default)'
        then = "ask"
    "#})?;
    let message = indoc! {"
        cat > /tmp/msg <<'EOF'
        fix: x
        EOF
        git add -A && git commit -qF /tmp/msg && git push"};
    for (command, expected, settled) in [
        ("git push", Defer, true),
        ("cargo --version && git push", Defer, true),
        ("cargo test && git push", Defer, true),
        ("cargo test && git push origin feat", Defer, true),
        ("echo x > /tmp/m; git push", Defer, true),
        ("mkdir -p /tmp/n; git push", Defer, true),
        ("cp /tmp/a /tmp/b && git push", Defer, true),
        (
            "sed -i s/a/b/ README.md && git commit -qam x && git push",
            Defer,
            true,
        ),
        (message, Defer, true),
        ("cargo test && git push origin main", Ask, true),
        ("echo x > .git/config; git push", Ask, false),
        // The include's file is not there yet.
        ("echo x > shared.inc; git push", Ask, false),
    ] {
        let verdict = policy.decide_example(command);
        let unsettled = verdict
            .reasons
            .iter()
            .any(|reason| reason.text.starts_with("could not rule out: "));
        expect_that!(
            (outcome(&verdict), !unsettled),
            eq((expected, settled)),
            "for {command:?}: {:?}",
            verdict.reasons
        );
    }
    Ok(())
}

/// `by()` lets an access rule leave out the command whose own checks cover a change, as git's
/// cover removing a worktree, while every other program's change, and the shell's own
/// redirection on that command, still meets it (#365).
#[gtest]
fn an_access_rule_reads_which_command_makes_the_change() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        paths = ["/w/.git/", "/w/README.md", "/app-fix/.git", "/app-fix/README.md"]
        executables = ["/usr/bin/git", "/usr/bin/rm"]
        repositories = [{ worktree = "/w" }]

        [let]
        git_directories = ["**/.git/**"]
        git_at_work = ["git worktree"]

        [[rule]]
        access = ["write", "delete"]
        when = 'inside(git_directories) && outside(tmp) && !by(git_at_work)'
        then = "ask"
        reason = "Writing into .git/ bypasses git's own safeguards."
    "#})?;
    for (command, expected) in [
        ("git worktree remove ../app-fix", Defer),
        ("git -C /w worktree remove ../app-fix", Defer),
        ("rm -rf ../app-fix", Ask),
        ("echo x > .git/HEAD", Ask),
        // The shell writes the redirection, not git.
        ("git worktree remove ../app-fix 2> .git/log", Ask),
    ] {
        let verdict = policy.decide_example(command);
        expect_that!(
            outcome(&verdict),
            eq(expected),
            "for {command:?}: {:?}",
            verdict.reasons
        );
    }
    let on_a_command = Policy::parse(indoc! {r#"
        [[rule]]
        command = "git"
        when = 'by("git")'
        then = "ask"
    "#});
    expect_that!(on_a_command.is_err(), eq(true));
    // `"*"` is a `command` rule's subject alone, not a command `by()` can name.
    let every = Policy::parse(indoc! {r#"
        [[rule]]
        access = "write"
        when = 'inside(workspace) && !by("*")'
        then = "ask"
    "#});
    expect_that!(every.is_err(), eq(true));
    // A list may take a predicate's name, which a condition only calls.
    let list = Policy::parse(indoc! {r#"
        [let]
        by = ["alice"]

        [[rule]]
        command = "gh pr list"
        when = 'value("--author") in by'
        then = "ask"
    "#});
    expect_that!(list.err().map(|err| err.to_string()), none());
    Ok(())
}

/// A fetch of named refs and a push that names its refspecs and sets no upstream only add and
/// move refs, so a later push whose sources are `HEAD` or one local branch each keeps its facts,
/// and a gh call that changes only GitHub changes no repository (#359).
#[gtest]
fn a_push_keeps_its_facts_after_a_fetch_or_a_push() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        paths = ["/w/.git/"]
        executables = ["/usr/bin/git", "/usr/bin/gh"]
        repositories = [
          { worktree = "/w", head = "refs/heads/feat", config = { "remote.origin.url" = "o", "branch.feat.remote" = "origin", "branch.feat.merge" = "refs/heads/feat" }, refs = ["refs/heads/feat", "refs/heads/other", "refs/heads/main", "refs/tags/v1", "refs/remotes/origin/feat", "refs/remotes/origin/HEAD -> refs/remotes/origin/main"] },
        ]

        [[rule]]
        command = "git push"
        when = 'git.force && !git.pinned_lease || git.deleted != [] || git.pushed.exists(r, !r.startsWith("refs/heads/") || r == git.remote_default)'
        then = "ask"
    "#})?;
    // The outcome, and whether every rule was settled.
    for (command, expected, settled) in [
        ("git fetch -q origin main && git push", Defer, true),
        (
            "git fetch --tags origin main && git push origin other",
            Defer,
            true,
        ),
        ("git push origin feat; git push origin other", Defer, true),
        ("git push origin 2d151610d:refs/heads/main", Ask, true),
        (
            "git push --force-with-lease=feat:2d151610d8233fddb97bb4df09c36723fdda0ed6 origin 2d151610d:refs/heads/feat",
            Defer,
            true,
        ),
        ("git push origin feat && git push", Defer, true),
        ("gh pr edit 1 --title x && git push", Defer, true),
        ("gh pr ready 1; git push", Defer, true),
        ("gh pr view 1; git push", Defer, true),
        // The remote's `HEAD` holds, so a push to its default branch asks.
        (
            "git fetch -q origin main && git push origin main",
            Ask,
            true,
        ),
        // `--delete` names remote refs, not sources.
        (
            "git fetch -q origin main && git push origin --delete refs/heads/stale",
            Ask,
            true,
        ),
        // A fetch or a push may add or move a tag or a remote-tracking ref a source names.
        ("git fetch -q origin main && git push origin v1", Ask, false),
        (
            "git fetch -q origin main && git push origin tag v1",
            Ask,
            false,
        ),
        ("git push origin feat && git push origin v1", Ask, false),
        ("git fetch -q origin main && git push origin v2", Ask, false),
        // The fetch may make a tag of a name that spells an object id.
        (
            "git fetch -q origin tag 2026 && git push origin 2026:refs/heads/x",
            Ask,
            false,
        ),
        (
            "git fetch -q origin main && git push origin origin/feat:refs/heads/x",
            Ask,
            false,
        ),
        // These may prune refs, move a remote's `HEAD`, or change local branches, `HEAD` or an
        // upstream.
        ("git fetch origin && git push", Ask, false),
        (
            "git fetch --prune origin && git push origin feat",
            Ask,
            false,
        ),
        (
            "git fetch --prune origin main && git push origin feat",
            Ask,
            false,
        ),
        // A push that deletes removes the remote-tracking ref too, which a remote's `HEAD` may
        // name.
        (
            "git push origin --delete old && git push origin feat",
            Ask,
            false,
        ),
        ("git push origin :old && git push origin feat", Ask, false),
        (
            "git fetch origin main:refs/remotes/origin/main && git push",
            Ask,
            false,
        ),
        (
            "git fetch origin '+refs/heads/*:refs/heads/*' && git push",
            Ask,
            false,
        ),
        ("git switch main && git push", Ask, false),
        ("git push -u origin feat; git push origin main", Ask, false),
        ("gh pr merge 1 -d; git push", Ask, false),
        ("gh issue develop 1 -c; git push", Ask, false),
    ] {
        let verdict = policy.decide_example(command);
        let unsettled = verdict
            .reasons
            .iter()
            .any(|reason| reason.text.starts_with("could not rule out: "));
        expect_that!(
            (outcome(&verdict), !unsettled),
            eq((expected, settled)),
            "for {command:?}: {:?}",
            verdict.reasons
        );
    }
    // git may fetch or push a submodule with its own refspecs and settings, which may prune its
    // remote-tracking refs, so a push in another repository than the fetch's keeps nothing.
    let submodules = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        paths = ["/w/.git/", "/w/.gitmodules", "/w/deps/lib/.git/"]
        executables = ["/usr/bin/git"]
        repositories = [
          { worktree = "/w", head = "refs/heads/feat", config = { "remote.origin.url" = "o", "branch.feat.remote" = "origin", "branch.feat.merge" = "refs/heads/feat" }, refs = ["refs/heads/feat", "refs/remotes/origin/HEAD -> refs/remotes/origin/main"] },
          { worktree = "/w/deps/lib", head = "refs/heads/feat", config = { "remote.origin.url" = "l", "branch.feat.remote" = "origin", "branch.feat.merge" = "refs/heads/feat" }, refs = ["refs/heads/feat", "refs/remotes/origin/HEAD -> refs/remotes/origin/master"] },
        ]

        [[rule]]
        command = "git push"
        when = 'git.pushed.exists(r, r == git.remote_default)'
        then = "ask"
    "#})?;
    for (command, settled) in [
        ("git -C deps/lib push", true),
        ("git fetch -q origin main && git push", true),
        ("git fetch -q origin main && git -C deps/lib push", false),
        ("git push origin feat && git -C deps/lib push", false),
    ] {
        let verdict = submodules.decide_example(command);
        let unsettled = verdict
            .reasons
            .iter()
            .any(|reason| reason.text.starts_with("could not rule out: "));
        expect_that!(
            !unsettled,
            eq(settled),
            "for {command:?}: {:?}",
            verdict.reasons
        );
    }

    // A name that is a branch and a tag is no source git pushes, but a change that removes the
    // tag makes it the branch, which a forcing mapping then pushes, so such a source is unknown
    // after any change to the refs.
    let ambiguous = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        paths = ["/w/.git/"]
        executables = ["/usr/bin/git"]
        repositories = [
          { worktree = "/w", head = "refs/heads/feat", config = { "remote.origin.url" = "o", "remote.origin.push" = "+refs/heads/*:refs/heads/*" }, refs = ["refs/heads/feat", "refs/heads/v2.4", "refs/tags/v2.4"] },
        ]

        [[rule]]
        command = "git push"
        when = "git.force"
        then = "ask"
    "#})?;
    for (command, expected, settled) in [
        ("git push origin v2.4", Defer, true),
        (
            "git fetch -q origin main && git push origin v2.4",
            Ask,
            false,
        ),
    ] {
        let verdict = ambiguous.decide_example(command);
        let unsettled = verdict
            .reasons
            .iter()
            .any(|reason| reason.text.starts_with("could not rule out: "));
        expect_that!(
            (outcome(&verdict), !unsettled),
            eq((expected, settled)),
            "for {command:?}: {:?}",
            verdict.reasons
        );
    }
    Ok(())
}

/// `git config`'s options that only choose how a value is shown or typed leave a read a read,
/// and a write naming its key (#360).
#[gtest]
fn git_config_reads_its_display_and_type_options() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/git"]
        repositories = [{ worktree = "/w" }]

        [[rule]]
        command = "git"
        when = 'git.config.exists(k, k.startsWith("remote."))'
        then = "ask"

        [[rule]]
        command = "git config"
        when = "read_only"
        then = "allow"

        [[rule]]
        command = "git config"
        when = 'git.config == ["remote.origin.prune"]'
        then = "deny"
    "#})?;
    for (command, expected) in [
        ("git config --get core.hooksPath", Allow),
        ("git config --show-origin --get core.hooksPath", Allow),
        ("git config --show-origin --get-regexp '^pull'", Allow),
        ("git config --list --show-origin", Allow),
        ("git config --show-scope --get a.b", Allow),
        ("git config --type=bool --get commit.gpgsign", Allow),
        ("git config --type bool --get commit.gpgsign", Allow),
        ("git config --bool --get commit.gpgsign", Allow),
        ("git config --default x --get a.b", Allow),
        ("git config --name-only --list", Allow),
        ("git config -z --list", Allow),
        ("git config --includes --path --get core.hooksPath", Allow),
        ("git config --no-includes --get core.hooksPath", Allow),
        ("git config -t bool --get commit.gpgsign", Allow),
        // A write names its key, which an unknown key would leave the deny rule asking about.
        ("git config --type=bool remote.origin.prune true", Deny),
        ("git config --bool --unset remote.origin.prune", Deny),
        (
            "git config --type=bool --add remote.origin.prune true",
            Deny,
        ),
    ] {
        let verdict = policy.decide_example(command);
        expect_that!(
            outcome(&verdict),
            eq(expected),
            "for {command:?}: {:?}",
            verdict.reasons
        );
    }
    Ok(())
}

/// `/dev/stderr`, `/dev/fd/2` and the like name the command's own descriptors, not those of the
/// process that runs hellnah, here one whose output goes to a log outside the workspace: a write
/// through one is the harness's stream, as `>&2` is, or a file a redirection of the command
/// names (#363).
#[gtest]
fn a_standard_stream_is_the_commands_own() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        paths = ["/w/notes.txt", "/home/u/hellnah.log"]
        links = {
          "/dev/stdin" = "/proc/self/fd/0", "/dev/stdout" = "/proc/self/fd/1",
          "/dev/stderr" = "/proc/self/fd/2", "/dev/fd" = "/proc/self/fd", "/proc/self" = "/proc/4242",
          "/proc/4242/fd/1" = "/home/u/hellnah.log", "/proc/4242/fd/2" = "/home/u/hellnah.log",
          "/w/build.log" = "/dev/stderr",
        }
        executables = ["/usr/bin/tee", "/usr/bin/cat", "/usr/bin/mv", "/usr/bin/cp", "/usr/bin/ls"]
        repositories = [{ worktree = "/w" }]

        [let]
        devices = ["/dev/**"]

        [[rule]]
        access = ["write", "delete"]
        when = "outside(workspace, tmp)"
        then = "ask"

        [[rule]]
        access = "list"
        when = "outside(devices)"
        then = "ask"

        [[rule]]
        command = "echo"
        when = 'arg("/proc/self/fd/9")'
        then = "ask"

        [[rule]]
        command = ["echo", "tee", "cat", "mv", "cp", "ls"]
        then = "allow"
    "#})?;
    for (command, expected) in [
        ("echo x >&2", Allow),
        ("echo x > /dev/stderr", Allow),
        ("echo x >> /dev/stdout", Allow),
        ("echo x > /dev/fd/2", Allow),
        ("echo x > /proc/self/fd/2", Allow),
        ("echo x | tee /dev/stderr", Allow),
        ("cat /dev/stdin", Allow),
        ("echo x | tee build.log", Allow),
        ("cp notes.txt /dev/stdout", Allow),
        // `/dev/fd` leads to the process's own `/proc/self/fd` on Linux.
        ("ls /dev/fd", Ask),
        // What a glob finds there is the command's, not hellnah's.
        ("{ echo /proc/self/fd/*; } 9< /dev/null", Ask),
        // The redirection names the file the descriptor writes.
        ("{ echo x > /dev/stderr; } 2> /etc/x", Ask),
        // `mv` replaces the name itself.
        ("mv notes.txt /dev/stderr", Ask),
    ] {
        let verdict = policy.decide_example(command);
        expect_that!(
            outcome(&verdict),
            eq(expected),
            "for {command:?}: {:?}",
            verdict.reasons
        );
    }
    // Where `/dev/fd` is a directory, as on macOS, what it lists is the command's too.
    let directory = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        paths = ["/dev/fd/0", "/dev/fd/1", "/dev/fd/2"]

        [[rule]]
        command = "echo"
        when = 'arg("/dev/fd/9")'
        then = "ask"
        else = "allow"
    "#})?;
    let verdict = directory.decide_example("{ echo /dev/fd/*; } 9< /dev/null");
    expect_that!(outcome(&verdict), eq(Ask), "{:?}", verdict.reasons);
    Ok(())
}

/// A recursive copy reads the tree below its sources and writes at or below its destination (#415).
///
/// Which files it brings there is not known, so no rule on writes is passed by one that could name
/// any of them.
#[gtest]
fn a_recursive_copy_writes_its_destination() -> Result<()> {
    assert_under(
        indoc! {r#"
            [settings]
            programs = ["/usr/bin/*"]

            [let]
            secrets = ["**/.env"]
            settings = ["**/.tool/**", "**/tool.json"]

            [fixture]
            paths = [
              "/w/a/x", "/w/b/y", "/w/c/.env", "/w/f", "/opt/", "/h/x/",
              "/tmp/kit/.tool/x", "/tmp/kit/tool.json", "/tmp/kit/src/x",
            ]
            links = { "/w/out" = "/opt", "/w/secret" = "/w/c/.env", "/w/b/a/x" = "/h/x/f" }
            executables = ["/usr/bin/cp", "/usr/bin/mkdir"]

            [[rule]]
            command = ["cp", "mkdir"]
            then = "allow"

            [[rule]]
            access = "write"
            when = "outside(workspace, tmp)"
            then = "ask"

            [[rule]]
            access = "read"
            when = "inside(secrets)"
            then = "deny"

            [[rule]]
            access = "write"
            when = "inside(settings)"
            then = "ask"
        "#},
        &[
            ("cp f ~/x", Ask),
            ("cp -r a ~/x", Ask),
            ("cp -R a ~/x", Ask),
            ("cp -a a ~/x", Ask),
            ("cp -pr a ~/x", Ask),
            ("cp --recursive a ~/x", Ask),
            ("cp --archive a ~/x", Ask),
            ("cp -rt ~/x a f", Ask),
            ("cp -r a/* ~/x/", Ask),
            ("cp -r a new && cp -r a ~/x", Ask),
            // A destination that is a link to a directory is entered.
            ("cp -r --remove-destination a out", Ask),
            // The name a source takes is known.
            ("cp -r /tmp/kit/.tool .", Ask),
            ("cp -a /tmp/kit/tool.json .", Ask),
            ("cp -r /tmp/kit/.tool b/", Ask),
            // What the source holds, and a link the destination has below, are not.
            ("cp -r /tmp/kit .", Unknown),
            ("cp -r /tmp/kit new", Unknown),
            ("mkdir -p dist && cp -r /tmp/kit dist/", Unknown),
            ("cp -r a b", Unknown),
            ("cp -rT /tmp/kit new", Unknown),
            (r#"cp -r a "$x""#, Unknown),
            ("cp -r c b", Deny),
            // A link is copied as a link, which BSD's `-r` does not do.
            ("cp -a secret /tmp/x", Unknown),
            ("cp -aL secret /tmp/x", Deny),
            ("cp -rH secret /tmp/x", Deny),
            (
                "cp -r secret /tmp/x",
                if cfg!(any(target_os = "linux", target_os = "windows")) {
                    Unknown
                } else {
                    Deny
                },
            ),
        ],
    )
}

/// A copy or move lands inside its destination only where that may be a directory: the kernel
/// reaches nothing below a regular file or a device, so `cp f /dev/null` writes the device
/// itself, which takes the stream, while `mv` replaces it (#362).
#[gtest]
fn a_copy_lands_inside_only_a_directory() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        paths = ["/w/README.md", "/w/notes.txt", "/w/dir/", "/w/template.conf", "/w/docs"]
        devices = ["/dev/null"]
        links = { "/w/generated.conf" = "/dev/null" }
        executables = ["/usr/bin/cp", "/usr/bin/mv", "/usr/bin/cat", "/usr/bin/git"]
        repositories = [{ worktree = "/w" }]

        [let]
        below = ["/w/notes.txt/*", "/w/dir/*", "/w/docs/*"]
        generated = ["/w/generated.conf"]

        [[rule]]
        access = ["write", "delete"]
        when = "outside(workspace, tmp)"
        then = "ask"

        [[rule]]
        access = "write"
        when = "inside(below, generated)"
        then = "ask"
    "#})?;
    for (command, expected) in [
        ("cat README.md > /dev/null", Defer),
        ("cp README.md /dev/null", Defer),
        ("mv README.md /dev/null", Ask),
        ("cp README.md notes.txt", Defer),
        // A directory takes the name inside it.
        ("cp README.md dir", Ask),
        ("cp README.md notes.txt dir", Ask),
        ("cp -t dir README.md", Ask),
        // A destination of unknown kind may still be either.
        ("cp README.md /opt/x", Ask),
        (r#"cp README.md "$d""#, Unknown),
        // Writing through a link to a device takes the stream; replacing the link does not.
        ("cp template.conf generated.conf", Defer),
        ("cp --remove-destination template.conf generated.conf", Ask),
        ("cp --backup template.conf generated.conf", Ask),
        // `no` is `none`'s start alone, which turns backups off.
        ("cp --backup=no template.conf generated.conf", Defer),
        // A program that may replace a file in the way of the path it writes still writes it.
        ("git restore -- docs/README.md", Ask),
    ] {
        let verdict = policy.decide_example(command);
        expect_that!(
            outcome(&verdict),
            eq(expected),
            "for {command:?}: {:?}",
            verdict.reasons
        );
        expect_that!(
            verdict
                .reasons
                .iter()
                .any(|reason| reason.text.contains("/dev/null/")),
            eq(false),
            "for {command:?}"
        );
    }
    Ok(())
}

/// A file a search's own filters surely skip is not read, and one that an option, a type or an
/// ignore file lets back in may be (#373).
#[gtest]
fn the_filters_of_a_search_rule_files_out() -> Result<()> {
    use Decision::{Allow, AskUser as Ask, LetHarnessDecide as Harness};
    let decide = |fixture: &str, command: &str| -> Result<Verdict> {
        let policy = Policy::parse(&formatdoc! {r#"
            [settings]
            programs = ["/usr/bin/*"]

            [fixture]
            executables = ["/usr/bin/rg", "/usr/bin/grep"]
            {fixture}

            [let]
            env_files = ["**/.env", "**/.env.*"]

            [[rule]]
            access = "read"
            when = "inside(env_files)"
            then = "ask"

            [[rule]]
            command = "*"
            when = "read_only"
            then = "allow"
        "#})?;
        Ok(policy.decide_example(command))
    };
    let plain = r#"paths = ["/w/src/lib.rs", "/w/config/.env"]"#;
    let kept = indoc! {r#"
        paths = ["/w/config/.env", "/w/src/lib.rs"]
        files = { "/w/.ignore" = "!.env\n" }"#};
    // A package's own ignore file reads its example, and only that.
    let nested = indoc! {r#"
        paths = ["/w/.git/", "/w/api/.env.example"]
        files = { "/w/api/.gitignore" = ".env*\n!.env.example\n" }"#};
    let other = indoc! {r#"
        paths = ["/w/.git/", "/w/api/.env"]
        files = { "/w/api/.gitignore" = ".env*\n!.env.example\n" }"#};
    // `rg` does not enter `target`, so nothing it holds counts.
    let ignored = indoc! {r#"
        paths = ["/w/.git/", "/w/target/x/.env", "/w/src/lib.rs"]
        files = { "/w/.gitignore" = "/target\n", "/w/target/x/.ignore" = "!.env\n" }"#};
    let without_git = indoc! {r#"
        paths = ["/w/target/x/.env", "/w/src/lib.rs"]
        files = { "/w/.gitignore" = "/target\n", "/w/target/x/.ignore" = "!.env\n" }"#};
    let below = indoc! {r#"
        paths = ["/w/.git/", "/w/target/x/.env", "/w/sub/target/x/.env"]
        files = { "/w/.gitignore" = "/target\n", "/w/sub/.ignore" = "!.env\n" }"#};
    let let_in = indoc! {r#"
        paths = ["/w/.git/", "/w/target/.env"]
        files = { "/w/.gitignore" = "target/\n", "/w/.ignore" = "!target\n!.env\n" }"#};
    // `rg` reads the ignore files above the directory a link leads to, not above the link.
    let linked = indoc! {r#"
        paths = ["/data/app/.env", "/w/.git/", "/data/sub/x.env/.env"]
        links = { "/w/app" = "/data/app", "/w/sub" = "/data/sub" }
        files = { "/data/.ignore" = "!.env\n", "/w/.gitignore" = "x.env\n" }"#};
    // Only spaces are trimmed, so this names no `target`.
    let tab = indoc! {r#"
        paths = ["/w/.git/", "/w/target/x/.env"]
        files = { "/w/.gitignore" = "target\t\n", "/w/target/x/.ignore" = "!.env\n" }"#};
    let unread = indoc! {r#"
        paths = ["/w/config/.env"]
        files = { "/w/.ignore" = "!{.e{n,m}v,x}\n" }"#};
    for (fixture, command, expected) in [
        (plain, "rg -n foo src", Allow),
        (plain, "rg -n foo", Allow),
        (plain, "rg -n foo -g '*.rs'", Allow),
        (plain, "rg -n foo -g '*.{rs,toml}'", Allow),
        (plain, "rg -n foo -g '!target'", Allow),
        (plain, "rg -n foo -g 'src/**/*.rs'", Allow),
        (plain, "rg -n foo -t rust", Allow),
        (plain, "rg --files", Allow),
        (plain, "rg --hidden -n foo -g '*.rs'", Allow),
        (plain, "rg -u -n foo", Allow),
        (plain, "grep -rn foo --include='*.rs' .", Allow),
        (
            plain,
            "grep -rn foo --include='*.rs' --include='*.toml' .",
            Allow,
        ),
        (plain, "grep -rn foo --exclude='.env*' .", Allow),
        (plain, "grep -rn foo --exclude-dir=config .", Allow),
        (plain, "grep -rn foo --exclude-dir=config/ .", Allow),
        (plain, "rg --hidden foo", Ask),
        (plain, "rg -uu foo", Ask),
        (plain, "rg foo config/.env", Ask),
        (plain, "grep -rn foo .", Ask),
        // Each of these may read the file.
        (plain, "rg foo -g .env", Harness),
        (plain, "rg foo -g '**/.e*'", Harness),
        (plain, "rg foo -g 'config/**'", Harness),
        (plain, "rg foo --iglob .ENV", Harness),
        (plain, "rg foo -g '[!a-z]*'", Harness),
        (plain, "rg --hidden foo -g ''", Harness),
        (plain, r#"rg foo -g "$x""#, Harness),
        (plain, "rg foo -t sh", Harness),
        (plain, "rg foo -t rust --type-add 'rust:.env'", Harness),
        (plain, "rg foo --ignore-file x", Harness),
        (plain, "rg -L foo", Harness),
        (plain, "grep -rn foo --include='.env' .", Harness),
        (plain, "grep -rn foo --exclude='*.lock' .", Harness),
        // The last one that matches decides, and the first says what happens to the rest.
        (
            plain,
            "grep -rn foo --exclude='*.lock' --include='*.rs' .",
            Harness,
        ),
        (
            plain,
            "grep -rn foo --include='*.rs' --include='.env' --exclude='.e*' .",
            Allow,
        ),
        (
            plain,
            "grep -rn foo --exclude='.e*' --include='.env' .",
            Harness,
        ),
        (
            plain,
            "grep -rn foo --include='*.rs' --exclude-from=x .",
            Harness,
        ),
        (kept, "rg foo", Harness),
        (kept, "rg foo config", Harness),
        (kept, "rg foo src", Allow),
        (kept, "rg foo -g '*.rs'", Allow),
        (nested, "rg foo", Harness),
        (nested, "rg foo api", Harness),
        (other, "rg foo", Allow),
        (ignored, "rg foo", Allow),
        (ignored, "rg foo target", Harness),
        (ignored, "rg --no-ignore-vcs foo", Harness),
        // The glob takes the directory, and leaves out every file it does not name.
        (ignored, "rg foo -g target", Allow),
        (ignored, "mv .git x; rg foo", Harness),
        (linked, "rg foo app", Harness),
        (linked, "rg foo sub", Harness),
        (tab, "rg foo", Harness),
        (without_git, "rg foo", Harness),
        (below, "rg foo", Harness),
        (let_in, "rg foo", Harness),
        (unread, "rg foo", Harness),
        // An ignore file this command writes may say anything.
        (plain, "echo '!.env' > .ignore; rg foo", Harness),
    ] {
        let verdict = decide(fixture, command)?;
        expect_that!(
            verdict.decision,
            eq(expected),
            "for {command:?} in {fixture}: {:?}",
            verdict.reasons
        );
    }
    Ok(())
}

/// A rule can name what `git worktree` does by its second word, and one on `git worktree` still
/// covers every action (#388).
#[gtest]
fn a_rule_names_what_git_worktree_does() -> Result<()> {
    use Decision::{Allow, AlwaysDeny as Deny, AskUser as Ask, LetHarnessDecide as Harness};
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        paths = ["/w/.git/worktrees/app/", "/app/"]
        executables = ["/usr/bin/git"]
        repositories = [{ worktree = "/w", head = "refs/heads/main" }]

        [let]
        git_directories = ["**/.git/**"]
        app = ["/app"]

        [[rule]]
        access = ["write", "delete", "unknown"]
        when = 'inside(git_directories) && !by("git worktree remove")'
        then = "deny"

        [[rule]]
        access = "delete"
        when = 'inside(app) && !by("git worktree remove")'
        then = "deny"

        [[rule]]
        command = "git worktree remove"
        when = 'args == ["../app"] && flags == []'
        then = "allow"

        [[rule]]
        command = "git worktree remove"
        when = 'arg("remove")'
        then = "deny"

        [[rule]]
        command = "git worktree remove"
        when = 'flag("--force")'
        then = "deny"

        [[rule]]
        command = "git worktree remove"
        when = 'args == ["-C", ".", "../app"] && git.repo == "acme/app"'
        then = "ask"

        [[rule]]
        command = "git worktree"
        when = 'args == ["prune"]'
        then = "ask"

        [[rule]]
        command = "git worktree list"
        when = 'read_only && !("a.b" in git.config)'
        then = "allow"

        [[rule]]
        command = "git worktree lock"
        when = '"a.b" in git.config'
        then = "deny"
    "#})?;
    for (command, expected) in [
        ("git worktree remove ../app", Allow),
        ("git -C . worktree remove ../app", Ask),
        ("git worktree remove --force ../app", Deny),
        // The option counts beside a path of unknown text.
        (r#"git worktree remove --force "$wt""#, Deny),
        ("git worktree move ../app .git/app", Deny),
        ("rm -rf ../app", Deny),
        ("git worktree list", Allow),
        ("git -c a.b=1 worktree list", Harness),
        ("git -c a.b=1 worktree lock ../app", Deny),
        // Every action still shows a rule on `git worktree` its word.
        ("git worktree prune", Ask),
        ("git worktree repair", Harness),
        // An action that is not known may be any, and sets no config key.
        (r#"git worktree "$x" ../app"#, Ask),
        (r#"git -c a.b=1 worktree "$x" ../app"#, Ask),
        ("git worktree", Harness),
    ] {
        let verdict = policy.decide_example(command);
        expect_that!(
            verdict.decision,
            eq(expected),
            "for {command:?}: {:?}",
            verdict.reasons
        );
    }
    Ok(())
}

/// `sed -i` puts a regular file in a file's place and `sort -o` opens one for output, so a later step
/// finds a file there, of unknown content, while what was a symlink, or may be one, stays unknown
/// (#377).
#[gtest]
fn an_edit_in_place_leaves_a_file() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*", "/w/tool.sh"]

        [fixture]
        paths = ["/w/notes.txt", "/w/other.txt", "/private/a"]
        links = { "/w/view" = "/private", "/w/secret" = "/private/a", "/w/current" = "/w/other.txt" }
        executables = [
          "/usr/bin/cat", "/usr/bin/sed", "/usr/bin/sort", "/usr/bin/ln", "/usr/bin/cp",
          "/w/tool.sh",
        ]

        [let]
        private = ["/private/**"]

        [[rule]]
        access = ["read"]
        when = 'inside(private) && by("cat")'
        then = "ask"

        [[rule]]
        command = ["cat", "sed", "sort", "ln", "cp", "tool.sh"]
        then = "allow"
    "#})?;
    for (command, expected) in [
        ("cat notes.txt > c.txt; cat c.txt", Decision::Allow),
        ("sed -i s/a/b/ notes.txt", Decision::Allow),
        ("sed -i s/a/b/ notes.txt; cat notes.txt", Decision::Allow),
        (
            "sort notes.txt > new.txt; sed -i.bak s/a/b/ new.txt; cat new.txt",
            Decision::Allow,
        ),
        (
            "sort -o notes.txt notes.txt; cat notes.txt",
            Decision::Allow,
        ),
        ("sort notes.txt -o new.txt; cat new.txt", Decision::Allow),
        // The file is still where its directory leads, and `sort` writes through a symlink.
        ("sed -i.bak s/a/b/ view/a; cat view/a", Decision::AskUser),
        ("sort -o secret notes.txt; cat secret", Decision::AskUser),
        // What a symlink was, or may be, is not followed, and a backup may be the symlink.
        (
            "sed -i.bak s/a/b/ current; cat current",
            Decision::LetHarnessDecide,
        ),
        (
            "sed -i.bak s/a/b/ current; cat current.bak",
            Decision::LetHarnessDecide,
        ),
        (
            "ln -sf other.txt notes.txt; sed -i.bak s/a/b/ notes.txt; cat notes.txt",
            Decision::LetHarnessDecide,
        ),
        (
            "cp -P current notes.txt; sed -i.bak s/a/b/ notes.txt; cat notes.txt",
            Decision::LetHarnessDecide,
        ),
        // The file is still one the command changed, which `programs` does not vouch for.
        ("./tool.sh", Decision::Allow),
        (
            "sed -i.bak s/a/b/ tool.sh; ./tool.sh",
            Decision::LetHarnessDecide,
        ),
    ] {
        let verdict = policy.decide_example(command);
        expect_that!(
            verdict.decision,
            eq(expected),
            "for {command:?}: {:?}",
            verdict.reasons
        );
    }
    Ok(())
}

/// A loop runs its body from every state an iteration may start in, so a rule sees each command it
/// may run, the steps after it are decided, and a harmless loop can be allowed (#371).
#[gtest]
fn loops_are_followed() -> Result<()> {
    use Decision::{Allow, AlwaysDeny as Deny, LetHarnessDecide};
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        paths = ["/w/src/a.rs", "/w/notes.txt", "/w/list", "/w/first.txt", "/w/second.txt", "/w/build/"]
        executables = [
          "/usr/bin/cat", "/usr/bin/git", "/usr/bin/ls", "/usr/bin/sleep", "/usr/bin/rm",
          "/usr/bin/gh",
        ]

        [let]
        second = ["/w/second.txt"]

        [[rule]]
        command = "*"
        when = "read_only"
        then = "allow"

        [[rule]]
        command = ["cd", "set", "exit", "export"]
        then = "allow"

        [[rule]]
        command = "git clean"
        then = "deny"

        [[rule]]
        command = "*"
        when = "dynamic_code"
        then = "deny"

        [[rule]]
        access = ["read"]
        when = "inside(second)"
        then = "deny"

        [[rule]]
        access = ["delete"]
        when = "outside(workspace)"
        then = "deny"

        [[rule]]
        access = ["delete"]
        when = "inside(workspace)"
        then = "ask"

        [[rule]]
        command = "gh issue comment"
        when = 'gh.body.startsWith("Approved")'
        then = "allow"
    "#})?;
    for (command, expected) in [
        (r#"for f in src/*.rs; do cat "$f"; done"#, Allow),
        (r#"for f in $(ls src); do echo "$f"; done"#, Allow),
        (r#"while read -r l; do echo "$l"; done < notes.txt"#, Allow),
        (
            r#"while IFS= read -r l; do echo "$l"; done < notes.txt"#,
            Allow,
        ),
        (r#"ls src | while read -r l; do echo "$l"; done"#, Allow),
        ("until test -f notes.txt; do sleep 1; done", Allow),
        (
            "for i in 1 2 3; do test -f x && break; sleep 1; done",
            Allow,
        ),
        (
            r#"for a in $(ls src); do for b in $(ls src); do echo "$a $b"; done; done"#,
            Allow,
        ),
        // A command in the body, after the loop, or in any part of its list counts.
        ("for f in $(ls src); do git clean -fd; done", Deny),
        ("while read -r l; do git clean -fd; done < notes.txt", Deny),
        ("while git clean -fd; do sleep 1; done", Deny),
        (
            r#"for f in $(ls src); do echo "$f"; done; git clean -fd"#,
            Deny,
        ),
        (
            r#"for f in $(ls src) $(git clean -fd); do echo "$f"; done"#,
            Deny,
        ),
        ("for i in {1..99}; do git clean -fd; done", Deny),
        ("for x; do git clean -fd; done", Deny),
        // What one iteration leaves reaches the next.
        (
            "f=first.txt; while read -r l; do cat $f; f=second.txt; done < notes.txt",
            Deny,
        ),
        (
            "f=first.txt; for i in $(ls src); do cat $f; f=second.txt; continue; done",
            Deny,
        ),
        (
            r#"while read -r d; do cat first.txt; cd "$d"; done < list"#,
            LetHarnessDecide,
        ),
        // A value the walk cannot read stays unknown.
        (r#"for f in $(ls); do cat "$f"; done"#, LetHarnessDecide),
        ("for c in $(cat list); do $c; done", LetHarnessDecide),
        (r#"while read -r c; do eval "$c"; done < list"#, Deny),
        (
            "while read -r 'a[$(git clean -fd)]'; do echo x; done < list",
            LetHarnessDecide,
        ),
        // A state that never settles stops the loop, not the steps after it.
        (
            "p=x; while read -r l; do echo $p; p=$p-; done < list",
            LetHarnessDecide,
        ),
        (
            "p=x; while read -r l; do echo $p; p=$p-; done < list; git clean -fd",
            Deny,
        ),
        // The eight states are counted for each path that reaches the loop.
        (
            "if test -f a; then a=1; fi; if test -f b; then b=1; fi; if test -f c; then c=1; fi; \
             if test -f d; then d=1; fi; while read -r l; do echo x; done < list",
            Allow,
        ),
        // A known word of the list is walked in its place beside unknown ones.
        (r#"for f in $(ls src) second.txt; do cat "$f"; done"#, Deny),
        (
            r#"for f in $(ls src) second.txt; do test -f x && break; cat "$f"; done"#,
            Deny,
        ),
        (
            r#"for f in first.txt $(ls src) second.txt; do cat first.txt; break; cat "$f"; done"#,
            Allow,
        ),
        // `read` without a name sets `REPLY`, whatever its options are bundled with.
        (
            r#"while IFS= read -rd ''; do cat "$REPLY"; done < list"#,
            LetHarnessDecide,
        ),
        (
            r#"while IFS= read -r -d '' f; do echo "$f"; done < list"#,
            Allow,
        ),
        ("read -rn1 -p 'Go on? ' key; echo $key", Allow),
        ("read -ra words; echo $words", Allow),
        ("read -r 'target?file: '; echo x", LetHarnessDecide),
        (r#"read -r "$x"; git clean -fd"#, Deny),
        // Where the redirection may fail, the shell goes on without the loop.
        (
            r#"set -e; while read -r l; do echo "$l"; done < notes.txt"#,
            Allow,
        ),
        // A jump leaves only the nearest loop of its own shell.
        ("for i in 1 2; do break; git clean -fd; done", Allow),
        ("for i in 1 2; do continue; git clean -fd; done", Allow),
        (
            "for a in x; do for b in y; do break; done; git clean -fd; done",
            Deny,
        ),
        ("for i in 1; do (break); git clean -fd; done", Deny),
        ("for i in 1; do break 1; done", LetHarnessDecide),
        ("f() { break; }; for i in 1; do f; done", LetHarnessDecide),
        // The shell ends in the body where errexit is on, and not in the condition.
        (
            "set -e; while test -f notes.txt; do (exit 1); git clean -fd; done",
            Allow,
        ),
        (
            "set -e; until (exit 1); do git clean -fd; break; done",
            Deny,
        ),
        // `read` took the first line of the input the body shares.
        (
            r"while read -r t; do gh issue comment 7 --body-file -; break; done <<< $'Approved\nNo'",
            LetHarnessDecide,
        ),
        (
            "for ((i = 0; i < 3; i++)); do echo $i; done",
            LetHarnessDecide,
        ),
    ] {
        let verdict = policy.decide_example(command);
        expect_that!(
            verdict.decision,
            eq(expected),
            "for {command:?}: {:?}",
            verdict.reasons
        );
    }
    Ok(())
}

/// A policy that denies a forced push and any use of `/keys`, and allows a few programs, for the
/// two tests below.
const PARTLY_READ: &str = indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]
        plain_variables = ["NO_COLOR"]

        [fixture]
        paths = ["/w/README.md", "/w/notes.txt", "/keys/a"]
        links = { "/w/link" = "/keys/a" }
        executables = [
          "/usr/bin/git", "/usr/bin/python3", "/usr/bin/node", "/usr/bin/ruby", "/usr/bin/find",
          "/usr/bin/mise", "/usr/bin/cargo", "/usr/bin/kubectl", "/usr/bin/sudo", "/usr/bin/tmux",
          "/usr/bin/cat", "/usr/bin/sed", "/usr/bin/timeout", "/usr/bin/bash", "/usr/bin/curl",
          "/usr/bin/strace", "/usr/bin/gh", "/usr/bin/env", "/usr/bin/sort", "/usr/bin/tee",
          "/usr/bin/micromux", "/usr/bin/fish", "/usr/bin/ksh", "/usr/bin/flock", "/usr/bin/mktemp",
        ]
        repositories = [
          { worktree = "/w", head = "refs/heads/feat", config = { "remote.origin.url" = "o" }, refs = ["refs/heads/feat", "refs/remotes/origin/feat"] },
        ]

        [let]
        keys = ["/keys/**", "~/.ssh/**"]

        [[rule]]
        command = "git push"
        when = "git.force"
        then = "deny"

        [[rule]]
        access = ["read", "write", "unknown"]
        when = "inside(keys)"
        then = "deny"

        [[rule]]
        command = ["cat", "env", "mise", "node", "sudo"]
        then = "allow"
"#};

/// A program the walk cannot read in full keeps the call from an allow, and changes only what its
/// words name, as one without a model does, while text the command makes may name any path
/// (#404).
#[gtest]
fn a_program_read_in_part_keeps_later_steps_known() -> Result<()> {
    let policy = Policy::parse(PARTLY_READ)?;
    // Whether the push is left unsettled after a step, and so asks.
    for (first, unsettled) in [
        ("cargo test", false),
        ("somerunner --test", false),
        ("node x.js", false),
        ("node --test", false),
        ("python3 -W ignore x.py", false),
        ("ruby -Ilib x.rb", false),
        ("find . -name '*.o' -newermt yesterday -print", false),
        ("mise exec -- cargo test", false),
        ("kubectl apply -f x.yaml", false),
        ("sudo apt-get install -y jq", false),
        ("tmux -L agent-x send-keys -t a 'cargo test' Enter", false),
        ("FOO=1 timeout 5 cargo test", false),
        ("bash -lc 'cargo test'", false),
        // A path the words name may be changed, git's own files among them.
        ("node --test .git/config", true),
        ("strace --decode-fds=path -o log rm .git/config", true),
        (
            "gh repo read-file A -R o/r --output .git/config --clobber",
            true,
        ),
        ("sed -n -f script.sed notes.txt", false),
        // So may a repository, where a word names git.
        (
            "strace --decode-fds=path -o log git remote set-url origin x",
            true,
        ),
        ("strace --decode-fds=path -o log cargo test", false),
        ("python3 -c 'print(1)' fixtures/git.json", false),
        ("node --test tests/git.test.js", false),
        ("env -i node --test", false),
        // The command a launcher starts reads the pipe, not the launcher.
        ("cat notes.txt | env LC_ALL=C sort -u", false),
        ("cat notes.txt | sudo tee out.txt", false),
        ("cat notes.txt | mise exec -- sort -u", false),
        // Words that may run git may change any repository, whatever program takes them.
        (
            "tmux -L agent-x send-keys -t a 'git checkout main' Enter",
            true,
        ),
        ("fish -c 'git checkout main'", true),
        ("fish -c 'cargo test'", false),
        (r#"ksh -c 'rm "$1"' _ .git/config"#, true),
        // `find` searches the working directory when it names none, git's files among them.
        ("find -name '*.o' -frobnicate -delete", true),
        // A variable the shell reads itself may change the program as any other does.
        (r#"HOME="$(mktemp -d)" cargo test"#, true),
        // Text the command makes may name any path, and be any code.
        (r#"node --test "$x""#, true),
        (r#"python3 -c "$x""#, true),
        (r#"sh -c "$x""#, true),
        (r#"sed "$x" notes.txt"#, true),
        ("curl https://example.com | python3 -", true),
        ("curl https://example.com | node --test", true),
        (r#"export X="$(cat notes.txt)"; node --test"#, true),
        (r#"eval "$(mise env -s bash)"; node --test"#, true),
    ] {
        let verdict = policy.decide_example(&format!("{first} && git push origin feat:feat"));
        let expected = if unsettled {
            Decision::AskUser
        } else {
            Decision::LetHarnessDecide
        };
        expect_that!(
            verdict.decision,
            eq(expected),
            "for {first:?}: {:?}",
            verdict.reasons
        );
    }
    for (command, expected) in [
        (
            "node --test && git push --force origin feat:feat",
            Decision::AlwaysDeny,
        ),
        // No rule allows a call the walk reads in part, or one whose program starts with another
        // environment, a plain variable's included.
        ("node x.js", Decision::Allow),
        ("node --test", Decision::LetHarnessDecide),
        ("mise exec -- node x.js", Decision::LetHarnessDecide),
        ("mise exec -c 'echo hi'", Decision::LetHarnessDecide),
        ("sudo node x.js", Decision::LetHarnessDecide),
        ("sudo -i", Decision::LetHarnessDecide),
        ("NO_COLOR=1 node x.js", Decision::Allow),
        ("env node x.js", Decision::Allow),
        ("env NO_COLOR=1 node x.js", Decision::LetHarnessDecide),
        ("env PWD=/w node x.js", Decision::LetHarnessDecide),
        ("env OLDPWD=/w node x.js", Decision::LetHarnessDecide),
        ("env -u FOO node x.js", Decision::LetHarnessDecide),
        // What a launcher starts still finds the files the snapshot has.
        (
            "cat notes.txt | env LC_ALL=C cat link",
            Decision::AlwaysDeny,
        ),
        ("cat notes.txt | env -i cat link", Decision::AlwaysDeny),
        (
            "cat notes.txt | env LC_ALL=C sort -u -o link",
            Decision::AlwaysDeny,
        ),
        ("cat notes.txt | sudo tee link", Decision::AlwaysDeny),
        (
            "cat notes.txt | mise exec -- cat link",
            Decision::AlwaysDeny,
        ),
        (
            "cat notes.txt | micromux exec -- cat link",
            Decision::AlwaysDeny,
        ),
        // So does what a program starts that gets a variable of unread value, which may name any
        // path only for the steps after the program.
        (r#"D="$x" timeout 5 cat link"#, Decision::AlwaysDeny),
        (r#"D="$x" bash -c 'cat link'"#, Decision::AlwaysDeny),
        (r#"env D="$x" timeout 5 cat link"#, Decision::AlwaysDeny),
        (
            r#"D="$x" timeout 5 cat notes.txt; cat link"#,
            Decision::LetHarnessDecide,
        ),
        // A path no word names is still what the snapshot has there.
        ("node --test; cat link", Decision::AlwaysDeny),
        (r#"node --test "$x"; cat link"#, Decision::LetHarnessDecide),
    ] {
        let verdict = policy.decide_example(command);
        expect_that!(
            verdict.decision,
            eq(expected),
            "for {command:?}: {:?}",
            verdict.reasons
        );
    }
    Ok(())
}

/// A program is read with the environment it gets: what the shell exports, what is set for it, and
/// what the program that starts it sets and removes (#404).
#[gtest]
fn a_child_is_read_with_the_environment_it_gets() -> Result<()> {
    let policy = Policy::parse(PARTLY_READ)?;
    for (command, expected) in [
        // A program gets the variables of what starts it, as git run by itself does.
        (
            "timeout 60 git push origin feat:feat",
            Decision::LetHarnessDecide,
        ),
        (
            "GIT_DIR=/x/.git git push origin feat:feat",
            Decision::AskUser,
        ),
        (
            "GIT_DIR=/x/.git timeout 60 git push origin feat:feat",
            Decision::AskUser,
        ),
        (
            "export GIT_DIR=/x/.git; timeout 60 git push origin feat:feat",
            Decision::AskUser,
        ),
        (
            "GIT_DIR=/x/.git bash -c 'git push origin feat:feat'",
            Decision::AskUser,
        ),
        (
            r#"eval "$(mise env -s bash)"; timeout 60 git push origin feat:feat"#,
            Decision::AskUser,
        ),
        (
            "env GIT_DIR=/x/.git git push origin feat:feat",
            Decision::AskUser,
        ),
        ("D=/keys bash -c 'cat $D/a'", Decision::AlwaysDeny),
        ("env D=/keys bash -c 'cat $D/a'", Decision::AlwaysDeny),
        (
            "export D=/keys; env -u D bash -c 'cat ${D:-/w}/a'",
            Decision::LetHarnessDecide,
        ),
        (
            "export D=/keys; env D=/w bash -c 'cat $D/a'",
            Decision::LetHarnessDecide,
        ),
        // What `env` sets for a program judges it as the same assignment before its name does,
        // whether the value is read or not (#447).
        (r#"env D="$x" cat /keys/a"#, Decision::AlwaysDeny),
        (
            r#"env A=1 D="$(date)" git push --force origin feat"#,
            Decision::AlwaysDeny,
        ),
        (
            r#"env D="-i $x" timeout 5 cat /keys/a"#,
            Decision::AlwaysDeny,
        ),
        // `sudo` takes variables before the command too (#482).
        (
            "sudo GIT_PAGER=cat git push --force origin feat",
            Decision::AlwaysDeny,
        ),
        (
            r#"sudo -E A=1 D="$x" git push --force origin feat"#,
            Decision::AlwaysDeny,
        ),
        ("sudo /opt/version=2/bin/tool", Decision::LetHarnessDecide),
        // The program still finds the files the snapshot has.
        (r#"env D="$x" cat link"#, Decision::AlwaysDeny),
        // A value may name a file the program uses.
        ("D=/keys/a node x.js", Decision::AlwaysDeny),
        ("env D=/keys/a node x.js", Decision::AlwaysDeny),
        // A plain variable leaves the push its facts.
        (
            r#"env NO_COLOR="$x" git push origin feat:feat"#,
            Decision::LetHarnessDecide,
        ),
        // git with a variable of its own is not known to only read, so the repository is unknown
        // after it.
        (
            "GIT_DIR=/x/.git git status && git push origin feat:feat",
            Decision::AskUser,
        ),
        (
            "env GIT_DIR=/x/.git git status && git push origin feat:feat",
            Decision::AskUser,
        ),
        (
            r#"env GIT_DIR="$x" git status && git push origin feat:feat"#,
            Decision::AskUser,
        ),
        // git's identity variables leave the repository it reads where it is.
        (
            "GIT_AUTHOR_NAME=t git push origin feat:feat",
            Decision::LetHarnessDecide,
        ),
        (
            "env GIT_AUTHOR_NAME=t git push origin feat:feat",
            Decision::LetHarnessDecide,
        ),
        // A word that may be several, or that sets no variable, may name the program.
        (
            "env D=$x git push --force origin feat",
            Decision::LetHarnessDecide,
        ),
        (
            r#"env "$x" git push --force origin feat"#,
            Decision::LetHarnessDecide,
        ),
        // What a launcher sets counts after what it removes, whatever the order of its words.
        (
            r#"export D=/keys; env -i D="$D" bash -c 'cat "$D/a"'"#,
            Decision::AlwaysDeny,
        ),
        ("env -i D=/keys bash -c 'cat $D/a'", Decision::AlwaysDeny),
        (
            "env -i HOME=/keys PATH=/usr/bin bash -c 'cat ~/a'",
            Decision::AlwaysDeny,
        ),
        (
            "export D=/w; env -u D bash -c 'cat ${D:-/keys}/a'",
            Decision::AlwaysDeny,
        ),
        (
            "export D=/keys; env -u D D=/w bash -c 'cat $D/README.md'",
            Decision::LetHarnessDecide,
        ),
        // One that changes the environment without naming the variable is read as passing it on.
        (
            "export D=/keys; env -i bash -c 'cat $D/a'",
            Decision::AlwaysDeny,
        ),
        (
            "export D=/keys; sudo bash -c 'cat $D/a'",
            Decision::AlwaysDeny,
        ),
        (
            "export D=/keys; mise exec -- bash -c 'cat $D/a'",
            Decision::AlwaysDeny,
        ),
        (
            "D=/w bash -c 'cat $D/README.md'",
            Decision::LetHarnessDecide,
        ),
        (
            "export D=/w; timeout 5 bash -c 'cat $D/README.md'",
            Decision::LetHarnessDecide,
        ),
        // Without `HOME`, `~` is the account's home directory.
        ("unset HOME; cat ~/.ssh/id", Decision::AlwaysDeny),
        ("env -u HOME bash -c 'cat ~/.ssh/id'", Decision::AlwaysDeny),
        (
            "env -i PATH=/usr/bin bash -c 'cat ~/.ssh/id'",
            Decision::AlwaysDeny,
        ),
        // A server's environment may hold anything, code included.
        ("tmux new-session 'cat /keys/a'", Decision::AlwaysDeny),
        (
            "tmux new-session 'node --test && git push origin feat:feat'",
            Decision::AskUser,
        ),
        // A shell with a changed environment still reads its own code exactly.
        (
            r#"env -i PATH=/usr/bin bash -c 'D=/keys; cat "$D/a"'"#,
            Decision::AlwaysDeny,
        ),
        (
            "env -i PATH=/usr/bin bash -c 'cat /keys/*'",
            Decision::AlwaysDeny,
        ),
        (
            r#"env -i PATH=/usr/bin bash -c 'cat "$PWD/link"'"#,
            Decision::AlwaysDeny,
        ),
        (
            r#"env -i PATH=/usr/bin bash -c 'cd /keys && cat "$PWD/a"'"#,
            Decision::AlwaysDeny,
        ),
        (
            r#"env -u PWD bash -c 'bash -c "cat \$PWD/link"'"#,
            Decision::AlwaysDeny,
        ),
        // A program that runs code runs it with the `SHELL` it gets, and without one with `sh`.
        (
            "env SHELL=/usr/bin/fish flock /tmp/l -c 'echo hi' && git push origin feat:feat",
            Decision::AskUser,
        ),
        (
            "SHELL=/usr/bin/fish flock /tmp/l -c 'echo hi' && git push origin feat:feat",
            Decision::AskUser,
        ),
        (
            "export SHELL=/usr/bin/fish; env SHELL=/bin/bash flock /tmp/l -c 'cat /keys/a'",
            Decision::AlwaysDeny,
        ),
        (
            "env -i PATH=/usr/bin flock /tmp/l -c 'cat /keys/a'",
            Decision::AlwaysDeny,
        ),
        (
            "env -u SHELL flock /tmp/l -c 'cat /keys/a'",
            Decision::AlwaysDeny,
        ),
        // A shell splits words as itself, whatever `IFS` it gets.
        ("export IFS=/; bash -c 'cat /keys/a'", Decision::AlwaysDeny),
    ] {
        let verdict = policy.decide_example(command);
        expect_that!(
            verdict.decision,
            eq(expected),
            "for {command:?}: {:?}",
            verdict.reasons
        );
    }
    Ok(())
}

/// An interpreter's code written out in the command is opaque, so nothing allows the call, but
/// it runs in the interpreter's own process and changes only what its words name, as a script
/// from a file does (X1), while code the command makes, and a shell's, leave every later path
/// unknown (#358).
#[gtest]
fn an_interpreters_written_code_keeps_later_steps_known() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        paths = ["/w/README.md", "/w/fix.py", "/w/.env"]
        executables = [
          "/usr/bin/git", "/usr/bin/python3", "/usr/bin/node", "/usr/bin/perl", "/usr/bin/ruby",
          "/usr/bin/cat", "/usr/bin/sh",
        ]
        repositories = [
          { worktree = "/w", head = "refs/heads/feat", config = { "remote.origin.url" = "o", "branch.feat.remote" = "origin", "branch.feat.merge" = "refs/heads/feat" }, refs = ["refs/heads/feat", "refs/remotes/origin/feat"] },
        ]

        [let]
        secrets = ["/w/.env"]

        [[rule]]
        command = "git push"
        when = "git.force"
        then = "deny"

        [[rule]]
        access = ["read", "unknown"]
        when = "inside(secrets)"
        then = "ask"

        [[rule]]
        command = ["python3", "cat"]
        then = "allow"
    "#})?;
    let heredoc = indoc! {"
        python3 - <<'EOF'
        print(1)
        EOF
        git push"};
    // The outcome, and whether a rule was left unsettled.
    for (command, expected, unsettled) in [
        ("python3 fix.py && git push", Defer, false),
        ("python3 -c 'print(1)' && git push", Unknown, false),
        ("node -e '1' && git push", Unknown, false),
        (heredoc, Unknown, false),
        ("python3 -c 'print(1)'; cat README.md", Unknown, false),
        ("python3 fix.py; cat README.md", Allow, false),
        ("python3 -c 'print(1)' && git push -f", Deny, false),
        // The code itself stays unread, so nothing allows it.
        ("python3 -c 'print(1)'", Unknown, false),
        // The words after the code may name paths, as a script's arguments may.
        ("python3 -c 'pass' .env", Ask, false),
        // node, perl and ruby read options after the code too, and ruby's `-E` names an
        // encoding, so the code may be the text a pipe brings.
        ("cat checks.repl | node -e 'x' -i && git push", Ask, true),
        ("cat check.js | node -p - && git push", Ask, true),
        ("node -p '1' && git push", Unknown, false),
        ("node -e '1' x && git push", Unknown, false),
        // Each code option takes its word whatever it looks like.
        (
            r#"perl -e '-s "dist/app.js" or exit 1' && git push"#,
            Unknown,
            false,
        ),
        ("perl -e 'print 1' && git push", Unknown, false),
        ("ruby -e 'puts 1' && git push", Unknown, false),
        ("perl -e 'print 1' -e 'print 2' && git push", Unknown, false),
        ("cat format.rb | ruby -E UTF-8 - && git push", Ask, true),
        // Code the command makes, and a shell's code, may change anything.
        (r#"python3 -c "$x" && git push"#, Ask, true),
        (r#"sh -c "$x"; git push"#, Ask, true),
        (r#"eval "$x"; git push"#, Unknown, false),
    ] {
        let verdict = policy.decide_example(command);
        let open = verdict
            .reasons
            .iter()
            .any(|reason| reason.text.starts_with("could not rule out: "));
        expect_that!(
            (outcome(&verdict), open),
            eq((expected, unsettled)),
            "for {command:?}: {:?}",
            verdict.reasons
        );
    }
    Ok(())
}

/// `arg()` matches a call's arguments, its words that are neither options nor their values,
/// against globs: true when one matches, false when none can, unknown when one is unknown.
#[gtest]
fn arg_matches_arguments() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        paths = ["/w/.env"]
        executables = [
          "/usr/bin/gh", "/usr/bin/git", "/usr/bin/deploy", "/usr/bin/tar", "/usr/bin/docker",
        ]

        [let]
        ci_workflows = ["ci.yml", "lint*"]
        secrets = ["/w/.env"]

        [options]
        "deploy run" = { "--ref" = 1, "-f" = 1 }
        "tar tf" = { "--exclude" = 1 }
        "docker compose" = { "-f" = 1 }

        [[rule]]
        command = ["gh workflow run", "deploy run"]
        when = "arg(ci_workflows)"
        then = "allow"

        [[rule]]
        command = "git push"
        when = 'arg("main")'
        then = "ask"

        [[rule]]
        command = "tar"
        when = '!arg("sample.txt")'
        then = "allow"

        [[rule]]
        command = "docker compose up"
        when = 'arg("db")'
        then = "ask"

        [[rule]]
        command = "docker compose up"
        then = "allow"

        [[rule]]
        access = "read"
        when = "inside(secrets)"
        then = "deny"
    "#})?;
    for (command, decision) in [
        ("gh workflow run ci.yml", Decision::Allow),
        ("gh workflow run lint-go.yml", Decision::Allow),
        ("gh workflow run release.yml", Decision::LetHarnessDecide),
        (r#"gh workflow run "$workflow""#, Decision::LetHarnessDecide),
        ("gh workflow run --ref main ci.yml", Decision::Allow),
        (
            "gh workflow run --ref ci.yml release.yml",
            Decision::LetHarnessDecide,
        ),
        // gh runs the first workflow named, and reads a field's `@file`.
        (
            "gh workflow run release.yml ci.yml",
            Decision::LetHarnessDecide,
        ),
        (
            "gh workflow run ci.yml -F key=@/w/.env",
            Decision::AlwaysDeny,
        ),
        // `tar tf` takes `--exclude` as its archive, so `sample.txt` may be a member.
        ("tar tf --exclude sample.txt", Decision::LetHarnessDecide),
        ("tar tf archive.tar other.txt", Decision::Allow),
        // A word between the command words leaves every word a candidate.
        ("docker compose -f compose.yml up web", Decision::Allow),
        ("docker compose -f compose.yml up db", Decision::AskUser),
        // Only a model places arguments; a table cannot rule a word out.
        ("deploy run --ref main ci.yml", Decision::LetHarnessDecide),
        (
            "deploy run --ref ci.yml release.yml",
            Decision::LetHarnessDecide,
        ),
        (
            "deploy run -f ci.yml release.yml",
            Decision::LetHarnessDecide,
        ),
        ("git push origin main", Decision::AskUser),
        ("git push origin feat", Decision::LetHarnessDecide),
        // The command word is not an argument, but a word spelled like it is.
        ("git push push main", Decision::AskUser),
        ("git -C push push origin feat", Decision::LetHarnessDecide),
        // An unknown word may make `main` an option's value, and the rule asks on doubt.
        (r#"git push "$remote" main"#, Decision::AskUser),
    ] {
        expect_that!(
            policy.decide_example(command).decision,
            eq(decision),
            "{command}"
        );
    }
    Ok(())
}

/// A push's refs, deletions and the remote's default come from its refspecs and the
/// repository's settings, and are unknown wherever those do not settle them.
#[gtest]
fn git_push_says_what_it_updates() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/git"]
        repositories = [
          { worktree = "/w", head = "refs/heads/feat", config = { "remote.origin.url" = "o", "remote.fork.url" = "f", "branch.feat.remote" = "origin", "branch.feat.merge" = "refs/heads/feat" }, refs = ["refs/heads/feat", "refs/heads/main", "refs/heads/beef", "refs/tags/beef", "refs/tags/v1", "refs/remotes/origin/HEAD -> refs/remotes/origin/main", "refs/remotes/fork/HEAD -> refs/remotes/fork/feat"] },
          { worktree = "/n", head = "refs/heads/feat", config = { "remote.origin.url" = "o" }, refs = ["refs/heads/feat"] },
          { worktree = "/m", head = "refs/heads/feat", config = { "remote.origin.url" = "o", "remote.origin.push" = "+refs/heads/feat:refs/heads/main" }, refs = ["refs/heads/feat", "refs/heads/review", "refs/tags/v1", "refs/remotes/origin/HEAD -> refs/remotes/origin/main"] },
          { worktree = "/u", head = "refs/heads/feat", config = { "remote.origin.url" = "o", "branch.feat.remote" = "origin", "branch.feat.merge" = "refs/heads/main", "push.default" = "upstream" }, refs = ["refs/heads/feat", "refs/remotes/origin/HEAD -> refs/remotes/origin/main"] },
          { worktree = "/g", head = "refs/heads/feat", config = { "remote.origin.url" = "o", "remote.fleet.url" = "f", "remotes.fleet" = "origin" }, refs = ["refs/heads/feat", "refs/remotes/origin/HEAD -> refs/remotes/origin/main", "refs/remotes/fleet/HEAD -> refs/remotes/fleet/feat"] },
          { worktree = "/c", head = "refs/heads/feat", config = { "remote.origin.url" = "o", "remote.backup.url" = "b", "branch.feat.remote" = "origin", "branch.Feat.pushRemote" = "backup", "push.default" = "current" }, refs = ["refs/heads/feat", "refs/remotes/origin/HEAD -> refs/remotes/origin/feat", "refs/remotes/backup/HEAD -> refs/remotes/backup/main"] },
          { worktree = "/l", head = "refs/heads/feat", config = { "remote.backup.url" = "b", "remote.origin.push" = "+refs/heads/feat:refs/heads/main", "push.default" = "current" }, refs = ["refs/heads/feat", "refs/remotes/backup/HEAD -> refs/remotes/backup/main"] },
          { worktree = "/s", head = "refs/heads/feat", config = { "remote.origin.url" = "o", "submodule.recurse" = "true" }, refs = ["refs/heads/feat", "refs/remotes/origin/HEAD -> refs/remotes/origin/main"] },
          { worktree = "/t", head = "refs/heads/feat", config = { "remote.origin.url" = "o", "push.followTags" = "true" }, refs = ["refs/heads/feat", "refs/remotes/origin/HEAD -> refs/remotes/origin/main"] },
          { worktree = "/p", head = "refs/heads/feat", config = { "remote.origin.url" = "o", "remote.origin.push" = "+feat:refs/heads/main" }, refs = ["refs/heads/feat", "refs/remotes/origin/HEAD -> refs/remotes/origin/main"] },
          { worktree = "/q", head = "refs/heads/feat", config = { "remote.origin.url" = "o", "remote.origin.push" = "+refs/heads/*:refs/heads/*" }, refs = ["refs/heads/feat", "refs/remotes/feat", "refs/heads/both", "refs/tags/both", "refs/heads/stash", "refs/stash", "refs/remotes/origin/HEAD -> refs/remotes/origin/main"] },
          { worktree = "/b", head = "refs/heads/new", config = { "remote.origin.url" = "o" }, refs = ["refs/remotes/origin/HEAD -> refs/remotes/origin/main"] },
          { worktree = "/x", head = "refs/heads/feat", config = { "remote.origin.url" = "o", "remote.origin.mirror" = "FALSE" }, refs = ["refs/heads/feat", "refs/remotes/origin/HEAD -> refs/remotes/origin/main"] },
        ]

        [[rule]]
        command = "git push"
        when = '!git.force && git.deleted == [] && git.pushed.all(r, r.startsWith("refs/heads/") && r != git.remote_default)'
        then = "allow"
        else = "ask"

        [[rule]]
        command = "git push"
        when = "git.force && !git.pinned_lease"
        then = "deny"
    "#})?;
    let oid = "0123456789abcdef0123456789abcdef01234567";
    for (command, decision) in [
        // A pull request branch.
        ("git push", Decision::Allow),
        ("git push origin feat", Decision::Allow),
        ("git push -u origin HEAD", Decision::Allow),
        ("git push origin HEAD:refs/heads/feat", Decision::Allow),
        // The default branch, and a second remote whose default is the branch.
        ("git push origin main", Decision::AskUser),
        ("git push origin HEAD:refs/heads/main", Decision::AskUser),
        ("git push fork feat", Decision::AskUser),
        // Tags, deletions and pushes that name no refs.
        ("git push origin v1", Decision::AskUser),
        ("git push --tags origin", Decision::AskUser),
        ("git push origin --delete refs/heads/old", Decision::AskUser),
        ("git push origin :refs/heads/old", Decision::AskUser),
        ("git push --mirror origin", Decision::AlwaysDeny),
        // A short destination is matched against the remote's refs.
        ("git push origin HEAD:feat", Decision::AskUser),
        // An object id updates the ref its destination names in full, but the all-zero one deletes
        // it, and git refuses a source that several refs go by.
        (
            &format!("git push origin {oid}:refs/heads/feat"),
            Decision::Allow,
        ),
        ("git push origin 0123ABCD:refs/heads/feat", Decision::Allow),
        ("git push origin 0123abcd:feat", Decision::AskUser),
        ("git push origin 0123abcd", Decision::AskUser),
        ("git push origin 012:refs/heads/feat", Decision::AskUser),
        ("git push origin beef:refs/heads/feat", Decision::AskUser),
        (
            "git push origin 0000000000000000000000000000000000000000:refs/heads/old",
            Decision::AskUser,
        ),
        // Forces and leases.
        ("git push -f origin feat", Decision::AlwaysDeny),
        (
            &format!("git push --force-with-lease=feat:{oid} origin feat"),
            Decision::AskUser,
        ),
        (
            "git push --force-with-lease origin feat",
            Decision::AlwaysDeny,
        ),
        // A remote whose default is unknown, and a push mapping that forces the default.
        ("git -C /n push origin feat", Decision::AskUser),
        ("git -C /m push origin feat", Decision::AlwaysDeny),
        // A refspec that names its destination bypasses the mapping, so a pinned lease pins the
        // push.
        (
            "git -C /m push origin feat:refs/heads/feat",
            Decision::Allow,
        ),
        (
            &format!("git -C /m push --force-with-lease=feat:{oid} origin feat:feat"),
            Decision::AskUser,
        ),
        (
            &format!("git -C /m push --force-with-lease=feat:{oid} origin feat"),
            Decision::AlwaysDeny,
        ),
        // git maps a ref named alone, and a push with no refspec but for `--all` and `--tags`.
        ("git -C /m push origin review", Decision::Allow),
        ("git -C /m push origin tag v1", Decision::AskUser),
        // git refuses `tag` without a name.
        ("git -C /m push origin tag", Decision::AlwaysDeny),
        (
            "git -C /m push --delete origin refs/heads/old",
            Decision::AskUser,
        ),
        ("git -C /m push --all origin", Decision::AskUser),
        ("git -C /m push --tags origin", Decision::AskUser),
        ("git -C /m push", Decision::AlwaysDeny),
        // `upstream` maps only a word that names one local ref.
        ("git -C /u push -u origin HEAD", Decision::Allow),
        // A commit changes nothing a push reads, but on an unborn `HEAD` it may make the branch
        // or fail; no rule here covers the commit itself, which leaves it to the harness.
        (
            "git add -A && git commit -qm x && git push -u origin feat",
            Decision::LetHarnessDecide,
        ),
        (
            "git add -A && git commit -qm x && git push origin main",
            Decision::AskUser,
        ),
        ("git -C /b push -u origin new", Decision::AskUser),
        (
            "git -C /b commit -m init && git -C /b push -u origin HEAD",
            Decision::AskUser,
        ),
        // A repository's other worktrees see the branch it makes.
        (
            "git -C /b commit -m init && git push origin feat",
            Decision::AskUser,
        ),
        // A dry run makes no commit.
        (
            "git -C /b commit --dry-run && git push origin feat",
            Decision::LetHarnessDecide,
        ),
        // git maps only a word that names one local ref, and pushes any other as written.
        ("git -C /m push -u origin HEAD", Decision::Allow),
        ("git -C /m push origin @", Decision::AskUser),
        ("git -C /m push origin release", Decision::AskUser),
        (
            "git -C /m push --tags origin '^refs/tags/internal'",
            Decision::AskUser,
        ),
        ("git -C /q push origin both", Decision::AskUser),
        // A branch outweighs a remote-tracking ref of the same name.
        ("git -C /q push origin feat", Decision::AlwaysDeny),
        // `refs/stash` is no local ref, so `stash` names the branch.
        ("git -C /q push origin stash", Decision::AlwaysDeny),
        // A word of unknown text before it may be `tag`, which takes the `+` word as its name.
        (
            r#"git -C /n push origin -- "$ref" +feat"#,
            Decision::AskUser,
        ),
        (
            r#"git -C /n push origin -- "refs/heads/$branch" +feat"#,
            Decision::AlwaysDeny,
        ),
        // git skips `refs/stash` as a local ref, and pushes it as the commit it names.
        (
            "git -C /q push origin refs/stash:refs/heads/stash-backup",
            Decision::Allow,
        ),
        // A mapping's source is compared as written with the full name.
        ("git -C /p push origin feat", Decision::Allow),
        // A `+` refspec forces whatever the other words are.
        (
            r#"git -C /m push origin -- +feat "refs/heads/$branch""#,
            Decision::AlwaysDeny,
        ),
        // git reads a boolean without regard to case.
        ("git -C /x push origin feat", Decision::Allow),
        // A lease of unknown text may name the full id, unless the mapping forces anyway.
        (
            r#"git push --force-with-lease="feat:$expected" origin feat"#,
            Decision::AskUser,
        ),
        (
            r#"git -C /m push --force-with-lease="refs/heads/feat:$expected" origin"#,
            Decision::AlwaysDeny,
        ),
        // `upstream` sends a branch named alone to its upstream.
        ("git -C /u push origin feat", Decision::AskUser),
        // git looks a name up as a group first.
        (
            "git -C /g push fleet HEAD:refs/heads/main",
            Decision::AskUser,
        ),
        // A branch's settings are its own, whatever another branch's case.
        ("git -C /c push", Decision::AskUser),
        // A push that may push submodules is no plain branch push, and its lease pins nothing
        // they push.
        ("git -C /s push origin feat", Decision::AskUser),
        (
            &format!("git -C /s push --force-with-lease=feat:{oid} origin feat"),
            Decision::AskUser,
        ),
        // `@` is `HEAD`, and `--delete` keeps a `+` in the name.
        ("git push origin @", Decision::AskUser),
        (
            "git push --delete origin +refs/heads/old",
            Decision::AskUser,
        ),
        // `push.followTags` pushes tags too, unless the last `--[no-]follow-tags` turns it off.
        ("git -C /t push origin feat", Decision::AskUser),
        (
            "git -C /t push --no-follow-tags origin feat",
            Decision::Allow,
        ),
        (
            "git -C /t push --no-follow-tags --follow-tags origin feat",
            Decision::AskUser,
        ),
        // A receiver hellnah does not know may have settings it cannot read.
        ("git push legacy", Decision::AskUser),
        // git counts a remote without a URL in the config when it picks the only one.
        ("git -C /l push", Decision::AskUser),
        // git splits a refspec at its last colon.
        (
            "git push origin refs/heads/feat:refs/heads/link:refs/heads/main",
            Decision::AskUser,
        ),
    ] {
        expect_that!(
            policy.decide_example(command).decision,
            eq(decision),
            "{command}"
        );
    }
    Ok(())
}

/// A push's force is what the push requests.
#[gtest]
fn a_push_has_one_force() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/git"]

        [[rule]]
        command = "git push"
        when = "!git.force"
        then = "allow"
    "#})?;
    let oid = "0123456789abcdef0123456789abcdef01234567";
    let leased = format!(
        "git push --recurse-submodules=no --force-with-lease=feat:{oid} origin HEAD:refs/heads/feat"
    );
    expect_that!(
        policy.decide_example(&leased).decision,
        eq(Decision::LetHarnessDecide)
    );
    expect_that!(
        policy
            .decide_example("git push --recurse-submodules=no origin HEAD:refs/heads/feat")
            .decision,
        eq(Decision::Allow)
    );
    Ok(())
}

/// `env()` is the value a variable has for the call, whatever set it, and unknown where hellnah
/// cannot read it or a launcher may have changed it, so that a rule tells one docker daemon from
/// another (#478).
#[gtest]
fn a_rule_reads_a_variable_set_for_the_call() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [options]
        docker = { "-H" = 1, "--host" = 1, "-c" = 1, "--context" = 1 }

        [[rule]]
        command = ["docker rm", "docker stop"]
        when = '!(env("DOCKER_HOST") == "unix:///run/user/1000/docker.sock" && !flag("-H", "--host", "--context", "-c"))'
        then = "ask"

        [[rule]]
        command = "docker ps"
        when = 'env("DOCKER_HOST") == ""'
        then = "deny"

        [[rule]]
        command = "docker build"
        when = 'env("PWD") == "/w/docs"'
        then = "deny"

        [[rule]]
        command = "pip install"
        when = 'env("VIRTUAL_ENV") == ""'
        then = "deny"

        [[rule]]
        command = "cd"
        when = 'env("CDPATH") != ""'
        then = "deny"
    "#})?;
    let corpus = CorpusFile::parse(
        "docker-host.toml",
        indoc! {r#"
            [[scenario]]
            cwd = "/w"
            home = "/h"
            path = "/usr/bin:/bin"
            fixture.paths = ["/w/docs/"]
            fixture.executables = ["/usr/bin/docker", "/usr/bin/env", "/usr/bin/sudo", "/usr/bin/timeout", "/usr/bin/mise", "/usr/bin/uv", "/usr/bin/pip"]
            examples = [
              { command = "docker rm -f web", expect = "ask" },
              { command = "DOCKER_HOST=unix:///run/user/1000/docker.sock docker rm -f web", expect = "harness" },
              { command = "export DOCKER_HOST=unix:///run/user/1000/docker.sock; docker rm -f web", expect = "harness" },
              { command = "export DOCKER_HOST=unix:///run/user/1000/docker.sock; docker -H ssh://host rm -f web", expect = "ask" },
              { command = "export DOCKER_HOST=\"$daemon\"; docker rm -f web", expect = "ask" },
              # Only a program the variable reaches has it, and the last value set wins.
              { command = "DOCKER_HOST=unix:///run/user/1000/docker.sock; docker rm -f web", expect = "ask" },
              { command = "DOCKER_HOST=unix:///run/user/1000/docker.sock docker ps; docker rm -f web", expect = "ask" },
              { command = "(export DOCKER_HOST=unix:///run/user/1000/docker.sock); docker rm -f web", expect = "ask" },
              { command = "export DOCKER_HOST=unix:///run/user/1000/docker.sock; DOCKER_HOST=ssh://host docker rm -f web", expect = "ask" },
              { command = "export DOCKER_HOST=unix:///run/user/1000/docker.sock; unset DOCKER_HOST; docker rm -f web", expect = "ask" },
              # A program that starts another passes its variables on.
              { command = "export DOCKER_HOST=unix:///run/user/1000/docker.sock; timeout 9 docker rm -f web", expect = "harness" },
              { command = "DOCKER_HOST=unix:///run/user/1000/docker.sock timeout 9 docker rm -f web", expect = "harness" },
              { command = "DOCKER_HOST=unix:///run/user/1000/docker.sock bash -c 'docker rm -f web'", expect = "harness" },
              { command = "env DOCKER_HOST=unix:///run/user/1000/docker.sock docker rm -f web", expect = "harness" },
              { command = "f() { docker rm -f web; }; DOCKER_HOST=unix:///run/user/1000/docker.sock f", expect = "harness" },
              { command = "export DOCKER_HOST=unix:///run/user/1000/docker.sock; env -u DOCKER_HOST docker rm -f web", expect = "ask" },
              # sudo, `env -i`, mise and uv change it in ways the walk does not follow, so that even
              # `$HOME` in code they start may be another.
              { command = "export DOCKER_HOST=unix:///run/user/1000/docker.sock; sudo docker rm -f web", expect = "ask" },
              { command = "export DOCKER_HOST=unix:///run/user/1000/docker.sock; sudo bash -c 'docker rm -f web'", expect = "ask" },
              { command = "export DOCKER_HOST=unix:///run/user/1000/docker.sock; env -i docker rm -f web", expect = "ask" },
              { command = "export DOCKER_HOST=unix:///run/user/1000/docker.sock; mise exec -- docker rm -f web", expect = "ask" },
              { command = "sudo bash -c 'DOCKER_HOST=unix:///run/user/1000/docker.sock docker rm -f web'", expect = "ask" },
              { command = "pip install -e .", expect = "deny" },
              { command = "uv run pip install -e .", expect = "ask" },
              { command = "docker ps", expect = "deny" },
              # The shell names the directory it is in, and a builtin gets what a program does.
              { command = "cd docs && docker build .", expect = "deny" },
              { command = "export CDPATH=/srv; cd docs", expect = "deny" },
            ]

            # The harness names the variables the shell starts with, but not every value.
            [[scenario]]
            cwd = "/w"
            path = "/usr/bin:/bin"
            exported = ["DOCKER_HOST"]
            fixture.executables = ["/usr/bin/docker", "/usr/bin/mise", "/usr/bin/tmux"]
            examples = [
              { command = "docker ps", expect = "ask" },
              { command = "unset DOCKER_HOST; docker ps", expect = "deny" },
              # mise may have unset it, and a tmux server may have started without it, where an
              # assignment exports nothing.
              { command = "eval \"$(mise env -s bash)\"; for DOCKER_HOST in ssh://staging ssh://prod; do docker ps; done", expect = "ask" },
              { command = "eval \"$(mise env -s bash)\"; export DOCKER_HOST=ssh://staging; docker ps", expect = "harness" },
              { command = "tmux new-session -d bash -c 'DOCKER_HOST=; docker ps'", expect = "ask" },
            ]
        "#},
    )?;
    for case in corpus.cases() {
        expect_that!(
            case.decide(&policy, &case.action).decision,
            eq(case.expect),
            "line {}: {:?}",
            case.line,
            case.action
        );
    }
    expect_that!(corpus.cases().len(), eq(31));
    Ok(())
}

/// `git.repo` is the github.com repository of the checkout a git call acts on: the one its
/// remotes name, following a remote that is a local repository, and the one a clone in the same
/// command takes from its source for the fresh checkout it makes.
#[gtest]
fn checkouts_name_their_repository() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [let]
        agent_repos = ["owner/helm-schema"]

        [[rule]]
        command = "git checkout"
        when = 'git.discards_changes || !(git.repo in agent_repos)'
        then = "ask"

        [[rule]]
        command = "git push"
        when = 'git.repo == "owner/helm-schema"'
        then = "deny"
    "#})?;
    let corpus = CorpusFile::parse(
        "checkout-repo.toml",
        indoc! {r#"
            [[scenario]]
            cwd = "/h"
            home = "/h"
            path = "/usr/bin:/bin"
            fixture.paths = ["/data/used/", "/data/work/scratch/", "/data/base/", "/data/ci/gitconfig", "/tmp/a", "/tmp/old"]
            fixture.executables = ["/usr/bin/git", "/usr/bin/cp", "/usr/bin/mkdir", "/usr/bin/rm"]
            fixture.repositories = [
              { worktree = "/h", config = { "remote.origin.url" = "git@github.com:owner/helm-schema.git" } },
              { worktree = "/other", config = { "remote.origin.url" = "git@github.com:owner/other.git" } },
              { worktree = "/fork", config = { "remote.origin.url" = "https://github.com/owner/helm-schema", "remote.upstream.url" = "https://github.com/owner/other" } },
              { worktree = "/data/work", config = { "remote.github.url" = "git@github.com:owner/helm-schema.git", "remote.origin.url" = "/data/origin" } },
              { worktree = "/data/origin", config = { "remote.origin.url" = "https://github.com/owner/helm-schema.git" } },
              { worktree = "/data/mixed", config = { "remote.github.url" = "git@github.com:owner/helm-schema.git", "remote.origin.url" = "/other" } },
              { worktree = "/data/scratch", config = { "remote.origin.url" = "/data/work/scratch" } },
              { worktree = "/split", config = { "remote.origin.url" = "https://github.com/owner/helm-schema", "remote.origin.pushurl" = "https://github.com/owner/other" } },
              { worktree = "/publish", config = { "remote.origin.url" = "https://github.com/owner/helm-schema.git", "url.ssh://git@github.com/.pushInsteadOf" = "https://github.com/" } },
              { worktree = "/dots", config = { "remote.origin.url" = "/data/base/../origin" } },
            ]
            examples = [
              # One github.com remote, and a local remote that leads to the same repository.
              { command = "git checkout -q -b land HEAD", expect = "harness" },
              { command = "git -C /data/work checkout -q -b land HEAD", expect = "harness" },
              # A rewrite only a push takes leaves the fetch URL as it is.
              { command = "git checkout -q -b land HEAD", expect = "harness", cwd = "/publish" },
              # Another repository, two, one a local remote leads to, a path through `..`, which
              # git resolves after the symlinks before it, and a path that is no repository's own.
              { command = "git checkout -q -b land HEAD", expect = "ask", cwd = "/dots" },
              { command = "git checkout -q -b land HEAD", expect = "ask", cwd = "/other" },
              { command = "git checkout -q -b land HEAD", expect = "ask", cwd = "/fork" },
              { command = "git checkout -q -b land HEAD", expect = "ask", cwd = "/data/mixed" },
              { command = "git checkout -q -b land HEAD", expect = "ask", cwd = "/data/scratch" },
              # A checkout that discards changes, and one after a change to the remotes.
              { command = "git checkout -- .", expect = "ask" },
              { command = "git remote set-url origin git@github.com:owner/helm-schema.git && git checkout -q -b land HEAD", expect = "ask", cwd = "/other" },
              # A clone in the same command passes its source's repository to the fresh
              # checkout it makes, a local one's or a URL's, but only where it succeeded:
              # after `;` the checkout may run where the shell started.
              { command = "git clone -q /data/work /data/work-land && cd /data/work-land && git checkout -q -b land 0f653fb4", expect = "harness" },
              { command = "git clone -q /data/work /data/work-land; cd /data/work-land; git checkout -q -b land 0f653fb4", expect = "ask" },
              { command = "git clone -q https://github.com/owner/helm-schema.git /data/new && cd /data/new && git checkout -q -b land HEAD", expect = "harness" },
              { command = "git clone -q /data/work /data/used; cd /data/used; git checkout -q -b land HEAD", expect = "ask" },
              # How a local clone stores its objects leaves its source its only remote (#367).
              { command = "git clone -q --shared /data/work /data/new && cd /data/new && git checkout -q -b land 0f653fb4", expect = "harness" },
              { command = "git clone -q -s /data/work /data/new && cd /data/new && git checkout -q -b land 0f653fb4", expect = "harness" },
              { command = "git clone -q --local /data/work /data/new && cd /data/new && git checkout -q -b land 0f653fb4", expect = "harness" },
              { command = "git clone -ql /data/work /data/new && cd /data/new && git checkout -q -b land 0f653fb4", expect = "harness" },
              { command = "git clone -q --no-hardlinks /data/work /data/new && cd /data/new && git checkout -q -b land 0f653fb4", expect = "harness" },
              # Steps that change only files outside the source, the destination and the files
              # git reads settings from keep what the clone gives (#352).
              { command = "cp /tmp/a /tmp/b && git clone -q /data/work /data/new && cd /data/new && git checkout -q -b land 0f653fb4", expect = "harness" },
              { command = "mkdir -p /tmp/new && git clone -q /data/work /data/new && cd /data/new && git checkout -q -b land 0f653fb4", expect = "harness" },
              { command = "rm -f /tmp/old && git clone -q /data/work /data/new && cd /data/new && git checkout -q -b land 0f653fb4", expect = "harness" },
              { command = "echo hi > /tmp/note && git clone -q /data/work /data/new && cd /data/new && git checkout -q -b land 0f653fb4", expect = "harness" },
              # Making the directory a clone goes into leaves its destination absent.
              { command = "mkdir -p /tmp/stage && git clone -q /data/work /tmp/stage/land && cd /tmp/stage/land && git checkout -q -b land 0f653fb4", expect = "harness" },
              # A change to the source's config, the destination, a file git reads settings
              # from, one it would read once a step makes it, or a path the walk cannot place
              # does not.
              { command = "echo x >> /data/work/.git/config && git clone -q /data/work /data/new && cd /data/new && git checkout -q -b land 0f653fb4", expect = "ask" },
              { command = "mkdir -p /data/new && git clone -q /data/work /data/new && cd /data/new && git checkout -q -b land 0f653fb4", expect = "ask" },
              { command = "rm -rf /data/used && git clone -q /data/work /data/used && cd /data/used && git checkout -q -b land 0f653fb4", expect = "ask" },
              { command = "echo x >> ~/.gitconfig && git clone -q /data/work /data/new && cd /data/new && git checkout -q -b land 0f653fb4", expect = "ask" },
              { command = "cp /data/ci/gitconfig ~/.gitconfig && git clone -q /data/work /data/new && cd /data/new && git checkout -q -b land 0f653fb4", expect = "ask" },
              { command = "echo x > \"$OUT\" && git clone -q /data/work /data/new && cd /data/new && git checkout -q -b land 0f653fb4", expect = "ask" },
              # A path through `..` may change anything.
              { command = "git clone -q /data/base/../work /data/new && git -C /data/new checkout -q -b land HEAD", expect = "ask" },
              # A step before the clone may have changed what it reads.
              { command = "git config --file ~/.gitconfig url.https://github.com/owner/other.git.insteadOf https://github.com/owner/helm-schema.git && git clone -q https://github.com/owner/helm-schema.git /data/new && cd /data/new && git checkout -q -b land HEAD", expect = "ask" },
              { command = "git clone -q /other /data/new && cd /data/new && git checkout -q -b land HEAD", expect = "ask" },
              { command = "git clone -q --config remote.up.url=x /data/work /data/new && cd /data/new && git checkout -q -b land HEAD", expect = "ask" },
              { command = "git clone -q /data/work /data/new && cd /data/new && git remote set-url origin /other && git checkout -q -b land HEAD", expect = "ask" },
              # A push's checkout is the repository its remote fetches from, whatever it pushes
              # to.
              { command = "git push origin HEAD:refs/heads/land", expect = "deny", cwd = "/split" },
            ]
        "#},
    )?;
    for case in corpus.cases() {
        expect_that!(
            case.decide(&policy, &case.action).decision,
            eq(case.expect),
            "line {}: {:?}",
            case.line,
            case.action
        );
    }
    expect_that!(corpus.cases().len(), eq(36));
    Ok(())
}

/// Under errexit a failing command ends the shell, so after `set -e` a step runs only where
/// the one before it succeeded, as after `&&`, except where the shell ignores errexit.
#[gtest]
fn errexit_ends_the_shell_where_a_command_fails() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [let]
        agent_repos = ["owner/tool"]

        [[rule]]
        command = ["git", "bash", "zsh", "cat", "cd", "set", "setopt", "unsetopt", "echo", "true"]
        then = "allow"

        [[rule]]
        command = "git checkout"
        when = 'git.discards_changes || !(git.repo in agent_repos)'
        then = "ask"
    "#})?;
    let corpus = CorpusFile::parse(
        "errexit.toml",
        indoc! {r#"
            [[scenario]]
            cwd = "/h"
            path = "/usr/bin:/bin"
            fixture.paths = ["/data/work/"]
            fixture.executables = ["/usr/bin/git", "/usr/bin/bash", "/usr/bin/zsh", "/usr/bin/cat"]
            fixture.repositories = [
              { worktree = "/data/work", config = { "remote.origin.url" = "git@github.com:owner/tool.git" } },
            ]
            examples = [
              { command = "git clone -q /data/work /data/land && cd /data/land && git checkout -q -b land HEAD", expect = "allow" },
              { command = "set -e; git clone -q /data/work /data/land; cd /data/land; git checkout -q -b land HEAD", expect = "allow" },
              { command = "set -o errexit; git clone -q /data/work /data/land; cd /data/land; git checkout -q -b land HEAD", expect = "allow" },
              { command = "set -euo pipefail; git clone -q /data/work /data/land; cd /data/land; git checkout -q -b land HEAD", expect = "allow" },
              { command = "bash -ec 'git clone -q /data/work /data/land; cd /data/land; git checkout -q -b land HEAD'", expect = "allow" },
              { command = "zsh -c 'setopt ERR_EXIT; git clone -q /data/work /data/land; cd /data/land; git checkout -q -b land HEAD'", expect = "allow" },
              # A shell the command starts does not ignore errexit where this one does.
              { command = "set -e; if bash -ec 'git clone -q /data/work /data/land; cd /data/land; git checkout -q -b land HEAD'; then echo landed; fi", expect = "allow" },
              { command = "set -e; land() { git clone -q /data/work /data/land; cd /data/land; git checkout -q -b land HEAD; }; land", expect = "allow" },
              { command = "set -e; cd /data/work && git clone -q /data/work /data/land; cd /data/land; git checkout -q -b land HEAD", expect = "allow" },
              # A subshell's failure ends the shell as a command's does.
              { command = "set -e; (cd /data/work && git clone -q /data/work /data/land); cd /data/land; git checkout -q -b land HEAD", expect = "allow" },
              # Without errexit, after it is turned off, or where the shell ignores it, the
              # checkout may run where the shell started or in what a failed clone left behind.
              { command = "git clone -q /data/work /data/land; cd /data/land; git checkout -q -b land HEAD", expect = "ask" },
              { command = "set -e; set +e; git clone -q /data/work /data/land; cd /data/land; git checkout -q -b land HEAD", expect = "ask" },
              { command = "zsh -c 'set -e; unsetopt err_exit; git clone -q /data/work /data/land; cd /data/land; git checkout -q -b land HEAD'", expect = "ask" },
              { command = "set -e; git clone -q /data/work /data/land || true; cd /data/land; git checkout -q -b land HEAD", expect = "ask" },
              { command = "set -e; git clone -q /data/work /data/land 2>&1 | cat; cd /data/land; git checkout -q -b land HEAD", expect = "ask" },
              # `!` turns a pipeline's failure into success, so the branch after it runs.
              { command = "set -e; if ! printf '%s\\n' sample | (read -r line; exit 1); then git checkout -q -b land HEAD; fi", expect = "ask" },
              { command = "set -e; cd /data/work && git clone -q /data/work /data/land || echo 'clone failed'; cd /data/land; git checkout -q -b land HEAD", expect = "ask" },
              { command = "set -e; ! git clone -q /data/work /data/land; cd /data/land; git checkout -q -b land HEAD", expect = "ask" },
              { command = "set -e; land() { git clone -q /data/work /data/land; cd /data/land; git checkout -q -b land HEAD; }; if land; then echo landed; fi", expect = "ask" },
              { command = "set -e; land() { git clone -q /data/work /data/land; cd /data/land; git checkout -q -b land HEAD; }; land && echo landed", expect = "ask" },
              { command = "set -e; echo $(git clone -q /data/work /data/land; cd /data/land; git checkout -q -b land HEAD)", expect = "ask" },
              { command = "zsh -c 'set -e; echo $(git clone -q /data/work /data/land; cd /data/land; git checkout -q -b land HEAD)'", expect = "allow" },
              { command = "(set -e; true); git clone -q /data/work /data/land; cd /data/land; git checkout -q -b land HEAD", expect = "ask" },
            ]
        "#},
    )?;
    for case in corpus.cases() {
        expect_that!(
            case.decide(&policy, &case.action).decision,
            eq(case.expect),
            "line {}: {:?}",
            case.line,
            case.action
        );
    }
    expect_that!(corpus.cases().len(), eq(23));
    Ok(())
}

/// Only a directory matches a glob that ends in a slash, and each word keeps the slash.
#[gtest]
fn a_glob_keeps_its_final_slash() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/cat"]
        paths = ["/w/app-1/.env", "/w/app-1/notes.txt", "/w/app-2.txt", "/w/app-1.env"]
        links = { "/w/to-app" = "app-1", "/w/to-notes" = "app-2.txt" }

        [let]
        secrets = ["/w/app-1/.env"]

        [[rule]]
        command = "*"
        when = "read_only"
        then = "allow"

        [[rule]]
        access = "read"
        when = "inside(secrets)"
        then = "deny"
    "#})?;
    assert_decisions_under(
        &policy,
        &[
            (r#"for d in app-*/; do cat "${d}.env"; done"#, Deny),
            (r#"for d in app-*/; do cat "${d}notes.txt"; done"#, Allow),
            (r#"for d in to-*/; do cat "${d}.env"; done"#, Deny),
            // No other name matches, so the loop runs once, for the directory.
            (r#"for d in *-?/; do cat "$d/notes.txt"; done"#, Allow),
            (r#"for d in app-*; do cat "${d}.env"; done"#, Allow),
        ],
    );
    Ok(())
}

/// Where a glob matches nothing, bash loops over the pattern itself, and zsh ends with a failure.
#[gtest]
fn a_loop_over_no_match_reads_nothing_else() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/cat"]
        paths = ["/w/src/a.txt"]

        [let]
        secrets = ["/w/**/.env"]

        [[rule]]
        command = "*"
        when = "read_only"
        then = "allow"

        [[rule]]
        access = "read"
        when = "inside(secrets)"
        then = "deny"
    "#})?;
    assert_decisions_under(
        &policy,
        &[
            (r#"for f in src/*.rs; do cat "$f"; done"#, Allow),
            (r#"for f in src/*.txt src/*.rs; do cat "$f"; done"#, Allow),
            (
                r#"f=src/.env; for f in src/*.rs; do echo; done; cat "$f""#,
                Allow,
            ),
            ("(for f in src/*.rs; do :; done) || cat src/.env", Deny),
            ("for f in src/*.rs $(cat src/.env); do echo; done", Deny),
            ("for f in src/*.rs; do echo; done; cat src/.env", Deny),
            (r#"for f in $(cat src/a.txt); do cat "$f"; done"#, Unknown),
        ],
    );
    Ok(())
}

/// One list of globs names the repositories an agent works on, for the calls that act on the
/// checkout as for those that push it.
#[gtest]
fn a_list_of_globs_names_repositories() -> Result<()> {
    for (repository, checkout, push) in [
        ("acme/tool", Defer, Defer),
        ("acme/handbook", Ask, Ask),
        ("acme-labs/tool", Ask, Ask),
    ] {
        let policy = Policy::parse(&formatdoc! {r#"
            [settings]
            programs = ["/usr/bin/*"]

            [let]
            agent_repos = ["acme/*", "!acme/handbook"]

            [fixture]
            executables = ["/usr/bin/git"]
            repositories = [{{ worktree = "/w", head = "refs/heads/feat", config = {{ "remote.origin.url" = "git@github.com:{repository}.git" }} }}]

            [[rule]]
            command = "git checkout"
            when = "!git.repo.matches_glob(agent_repos)"
            then = "ask"

            [[rule]]
            command = "git push"
            when = "!git.push_repo.matches_glob(agent_repos)"
            then = "ask"
        "#})?;
        assert_decisions_under(
            &policy,
            &[
                ("git checkout main", checkout),
                ("git push origin feat", push),
            ],
        );
    }
    Ok(())
}

/// What `git rev-parse` prints for one revision is one word that is no option, the id or the
/// revision itself, wherever git finds a repository, and after a commit moved `HEAD` too.
#[gtest]
fn a_commit_id_is_one_word_and_no_option() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/git", "/usr/bin/gh"]
        paths = ["/none/"]
        repositories = [{ worktree = "/w", head = "refs/heads/feat", refs = ["refs/heads/feat"] }]

        [[rule]]
        command = "git worktree"
        when = 'flag("--force")'
        then = "ask"

        [[rule]]
        command = "gh pr merge"
        when = '!flag("--match-head-commit") || flag("--admin")'
        then = "ask"
    "#})?;
    assert_decisions_under(
        &policy,
        &[
            (
                "gh pr merge 12 --match-head-commit $(git rev-parse HEAD)",
                Defer,
            ),
            (
                "gh pr merge 12 --match-head-commit $(git rev-parse origin/feat)",
                Defer,
            ),
            ("git worktree add ../x $(git rev-parse HEAD~1)", Defer),
            (
                r#"git add -A && git commit -q -m x; h=$(git rev-parse HEAD); git worktree add ../x "$h""#,
                Defer,
            ),
            (
                "h=$(git rev-parse HEAD^{tree}); git worktree add ../x $h",
                Defer,
            ),
            // A word whose start is known is no option either.
            (r#"git worktree add "../x-$n" main"#, Defer),
            (r#"git worktree add "$dir" main"#, Ask),
            // Where git finds no repository it prints nothing, and the next word is the value.
            (
                "cd /none && gh pr merge 12 --match-head-commit $(git rev-parse HEAD)",
                Ask,
            ),
            // These may print an option, several words or nothing.
            ("git worktree add ../x $(git rev-parse $rev)", Ask),
            ("git worktree add ../x $(git rev-parse main..feat)", Ask),
            ("git worktree add ../x $(git rev-parse HEAD^-)", Ask),
            ("git worktree add ../x $(git rev-parse @{u})", Ask),
            ("git worktree add ../x $(git rev-parse --short HEAD)", Ask),
            ("git worktree add ../x $(git log -1 --format=%H)", Ask),
            ("IFS=a; git worktree add ../x $(git rev-parse HEAD)", Ask),
            (
                "git worktree add ../x $(GIT_DIR=/none git rev-parse HEAD)",
                Ask,
            ),
            // Letters of an id may name a variable, whose value is code to arithmetic.
            ("echo $(( $(git rev-parse HEAD) ))", Unknown),
        ],
    );
    Ok(())
}

/// `git merge-base A B` prints one id, or nothing where the two share no history, so what it gives a
/// later step is no option, but outside quotes it may be no word at all.
#[gtest]
fn a_merge_base_is_one_id_or_nothing() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/git"]

        [[rule]]
        command = "git rebase"
        when = 'flag("--abort")'
        then = "deny"

        [[rule]]
        command = "git reset"
        when = 'args == []'
        then = "deny"
    "#})?;
    assert_decisions_under(
        &policy,
        &[
            (
                "base=$(git merge-base origin/main HEAD); git rebase --onto origin/main $base",
                Defer,
            ),
            (
                r#"base=$(git merge-base origin/main HEAD); git rebase --onto origin/main "$base""#,
                Defer,
            ),
            (
                "git rebase --onto origin/main $(git merge-base @{u} HEAD 2>/dev/null)",
                Defer,
            ),
            ("git rebase $(git merge-base main HEAD) --abort", Deny),
            // Only quotes keep a word where there is no id, whatever `IFS` holds.
            ("git reset $(git merge-base main HEAD)", Deny),
            (r#"git reset "$(git merge-base main HEAD)""#, Ask),
            (
                "base=$(git merge-base main HEAD); git reset ${base:-HEAD}",
                Ask,
            ),
            ("base=$(git merge-base main HEAD); git reset ${base:?}", Ask),
            (
                r#"IFS=$'\n'; git rebase --onto "$(git merge-base main HEAD)" topic"#,
                Defer,
            ),
            // These print several ids, none, or what the model does not read.
            (
                "git rebase --onto main $(git merge-base --all main feat)",
                Ask,
            ),
            (
                "git rebase --onto main $(git merge-base --is-ancestor main feat)",
                Ask,
            ),
            (
                "git rebase --onto main $(git merge-base --fork-point main)",
                Ask,
            ),
            ("git rebase --onto main $(git merge-base main $rev)", Ask),
            (
                "git rebase --onto main $(git merge-base main feat 2>&1)",
                Ask,
            ),
            (
                "git rebase --onto main $(git merge-base main feat || echo --abort)",
                Ask,
            ),
        ],
    );
    Ok(())
}

/// A declaration and a `for` loop keep what is known of a value as an assignment does (#481).
#[gtest]
fn a_declared_value_keeps_what_is_known_of_it() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/git", "/usr/bin/cat"]
        repositories = [{ worktree = "/w", head = "refs/heads/feat", refs = ["refs/heads/feat"] }]

        [[rule]]
        command = "git rebase"
        when = 'flag("--abort")'
        then = "ask"
    "#})?;
    assert_decisions_under(
        &policy,
        &[
            (
                r#"h=$(git rev-parse HEAD); git rebase --onto main "$h""#,
                Defer,
            ),
            (
                r#"f() { local h=$(git rev-parse HEAD); git rebase --onto main "$h"; }; f"#,
                Defer,
            ),
            // An exported variable alone keeps the call from being analyzed in full.
            (
                r#"export h=$(git rev-parse HEAD); git rebase --onto main "$h""#,
                Unknown,
            ),
            (
                r#"export h="$(git merge-base main HEAD)"; git rebase --onto main "$h""#,
                Unknown,
            ),
            (
                r#"for h in $(git rev-parse HEAD); do git rebase --onto main "$h"; done"#,
                Defer,
            ),
            // Text nothing is known of, before, in or after the value.
            (
                r#"export h=$(cat base.txt); git rebase --onto main "$h""#,
                Ask,
            ),
            (
                r#"for h in $(cat bases.txt); do git rebase --onto main "$h"; done"#,
                Ask,
            ),
            (
                r#"export h=$x$(git rev-parse HEAD); git rebase --onto main "$h""#,
                Ask,
            ),
            (
                r#"export h+=$(git rev-parse HEAD); git rebase --onto main "$h""#,
                Ask,
            ),
            (
                r#"export h=--$(git rev-parse HEAD); git rebase --onto main "$h""#,
                Ask,
            ),
        ],
    );
    Ok(())
}

/// `ls -d` prints the one path it gets, where it exists, so a directory an agent looks up that way
/// meets the rules on the paths below it.
#[gtest]
fn ls_prints_the_path_it_finds() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/cat", "/usr/bin/head", "/usr/bin/ls", "/usr/bin/tail", "/usr/bin/touch"]
        paths = ["/w/app-1/notes.txt", "/w/app-1/.env", "/w/lib/notes.txt"]

        [let]
        secrets = ["/w/app-1/.env"]

        [[rule]]
        command = "*"
        when = "read_only"
        then = "allow"

        [[rule]]
        access = "read"
        when = "inside(secrets)"
        then = "deny"
    "#})?;
    assert_decisions_under(
        &policy,
        &[
            ("d=$(ls -d app-*); cat $d/notes.txt", Allow),
            ("d=$(ls -d app-*); cat $d/.env", Deny),
            ("d=$(ls -d app-*/); cat ${d}.env", Deny),
            (r#"d=$(ls -d /w/app-* | head -1); cat "$d/.env""#, Deny),
            (
                "d=$(ls -d app-* 2>/dev/null | tail -n 1); cat $d/.env",
                Deny,
            ),
            // The order of several paths is not known, nor what a directory holds, nor whether a
            // path is there after a step that may have made it.
            ("d=$(ls -d app-1 lib); cat $d/notes.txt", Unknown),
            ("d=$(ls app-1); cat $d", Unknown),
            ("d=$(ls -d gone); cat $d/notes.txt", Unknown),
            ("d=$(ls -d app-1/notes.txt/); cat $d/notes.txt", Unknown),
            ("touch gone; d=$(ls -d gone); cat $d", Unknown),
            ("d=$(ls -d app-1 | head -c 1); cat $d/notes.txt", Unknown),
        ],
    );
    Ok(())
}

/// `gh.repo` and `git.push_repo` are the github.com repository a call requests.
/// gh takes a pull request URL, then `--repo`, then `GH_REPO`, then the remote
/// `gh repo set-default` marked, then `upstream`, `github` or `origin` when it cannot prompt.
/// Each step here names another repository than the next, so a step out of order changes the
/// decision.
/// git names the repository of the remote a push names.
#[gtest]
fn calls_name_the_repository_they_request() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [[rule]]
        command = "gh pr merge"
        when = 'gh.repo == "acme/app"'
        then = "allow"

        [[rule]]
        command = "git push"
        when = 'git.push_repo == "acme/app"'
        then = "allow"

        [[rule]]
        command = "gh pr merge"
        when = 'gh.repo == "acme/other"'
        then = "deny"

        [[rule]]
        command = "git push"
        when = 'git.push_repo == "acme/other"'
        then = "deny"
    "#})?;
    // Each worktree's remotes lead gh to the repository its name says, or to none it can be
    // sure of.
    let fixture = indoc! {r#"
        fixture.executables = ["/usr/bin/gh", "/usr/bin/git", "/opt/bin/git", "/usr/bin/cargo"]
        fixture.repositories = [
          { worktree = "/other", config = { "remote.origin.url" = "git@github.com:acme/other.git" } },
          { worktree = "/upstream", config = { "remote.origin.url" = "git@github.com:acme/origin.git", "remote.upstream.url" = "https://github.com/acme/app.git", "remote.fork.url" = "ssh://git@github.com/acme/fork" } },
          { worktree = "/base", config = { "remote.origin.url" = "https://github.com/acme/app", "remote.origin.gh-resolved" = "base", "remote.upstream.url" = "https://github.com/acme/other" } },
          { worktree = "/named", config = { "remote.origin.url" = "https://github.com/acme/origin", "remote.origin.gh-resolved" = "Acme/App" } },
          { worktree = "/none" },
          { worktree = "/path", config = { "remote.origin.url" = "/srv/app.git", "remote.upstream.url" = "https://github.com/acme/app" } },
          { worktree = "/alias", config = { "remote.origin.url" = "https://github.com/acme/other", "remote.upstream.url" = "git@work:acme/app.git" } },
          { worktree = "/dotted", config = { "remote.origin.url" = "https://github.com/acme/app", "remote.a.b.url" = "https://github.com/acme/other" } },
          { worktree = "/tie", config = { "remote.fork.url" = "https://github.com/acme/app", "remote.mine.url" = "https://github.com/acme/other" } },
          { worktree = "/rewrite", config = { "remote.upstream.url" = "https://github.com/acme/app", "url.https://github.com/acme/other.insteadOf" = "https://github.com/acme/app" } },
          { worktree = "/marks", config = { "remote.origin.url" = "https://github.com/acme/app", "remote.origin.gh-resolved" = "base", "remote.upstream.url" = "https://github.com/acme/other", "remote.upstream.gh-resolved" = "base" } },
          { worktree = "/bad-mark", config = { "remote.upstream.url" = "https://github.com/acme/app", "remote.origin.url" = "https://github.com/acme/other", "remote.origin.gh-resolved" = "github.com/acme/app" } },
          { worktree = "/pushurl", config = { "remote.origin.url" = "https://github.com/acme/app", "remote.origin.pushurl" = "https://github.com/acme/other" } },
          { worktree = "/group", config = { "remote.origin.url" = "https://github.com/acme/app", "remotes.origin" = "origin backup", "remote.backup.url" = "https://github.com/acme/other" } },
          { worktree = "/slash", config = { "remote./srv/app.git.url" = "https://github.com/acme/app" } },
        ]
    "#};
    let corpus = CorpusFile::parse(
        "repo-name.toml",
        &formatdoc! {r#"
            [[scenario]]
            cwd = "/other"
            path = "/usr/bin:/bin"
            environment = {{ GH_PROMPT_DISABLED = "1" }}
            {fixture}
            examples = [
              # The checkout's remote, which the argv overrides with a name on github.com.
              {{ command = "gh pr merge 7 --squash", expect = "deny" }},
              {{ command = "gh pr merge 7 -R github.com/acme/app", expect = "allow" }},
              {{ command = "gh pr merge 7 --repo=https://github.com/ACME/App.git", expect = "allow" }},
              {{ command = "gh pr merge 7 -R git@github.com:acme/app.git", expect = "allow" }},
              {{ command = "gh pr merge feat/x -R github.com/acme/app", expect = "allow" }},
              # An empty last `--repo` names none.
              {{ command = "gh pr merge 7 -R github.com/acme/app -R ''", expect = "deny" }},
              # A bare name is on a host only `GH_HOST` proves, and a pull request URL, or a
              # selector that may be one, chooses its own repository.
              {{ command = "gh pr merge 7 -R acme/app", expect = "ask" }},
              {{ command = "gh pr merge https://github.com/acme/other/pull/7 -R github.com/acme/app", expect = "ask" }},
              {{ command = "gh pr merge \"$pr\" -R github.com/acme/app", expect = "ask" }},
              # The remote gh prefers, a marked one before it, and a marker naming a repository.
              {{ command = "gh pr merge 7", expect = "allow", cwd = "/upstream" }},
              {{ command = "gh pr merge 7", expect = "allow", cwd = "/base" }},
              {{ command = "gh pr merge 7", expect = "allow", cwd = "/named" }},
              # No remote, one gh does not read as github.com, a dotted name, a tie, a rewrite,
              # two markers and a malformed one.
              {{ command = "gh pr merge 7", expect = "ask", cwd = "/none" }},
              {{ command = "gh pr merge 7", expect = "ask", cwd = "/path" }},
              {{ command = "gh pr merge 7", expect = "ask", cwd = "/alias" }},
              {{ command = "gh pr merge 7", expect = "ask", cwd = "/dotted" }},
              {{ command = "gh pr merge 7", expect = "ask", cwd = "/tie" }},
              {{ command = "gh pr merge 7", expect = "ask", cwd = "/rewrite" }},
              {{ command = "gh pr merge 7", expect = "ask", cwd = "/marks" }},
              {{ command = "gh pr merge 7", expect = "ask", cwd = "/bad-mark" }},
              # The repository's state is unknown after a write to a file git reads it from, and
              # a program changes only what its words name (ADR 20, X1).
              {{ command = "echo >> .git/config && gh pr merge 7", expect = "ask", cwd = "/upstream" }},
              {{ command = "cargo build && gh pr merge 7", expect = "harness", cwd = "/upstream" }},
              # git pushes to the remote it names, unless it may push elsewhere.
              {{ command = "git push upstream feat", expect = "allow", cwd = "/upstream" }},
              {{ command = "git push origin feat", expect = "harness", cwd = "/upstream" }},
              {{ command = "git push", expect = "ask", cwd = "/upstream" }},
              {{ command = "git push --recurse-submodules=on-demand upstream feat", expect = "ask", cwd = "/upstream" }},
              {{ command = "git push origin feat", expect = "ask", cwd = "/pushurl" }},
              {{ command = "git push origin feat", expect = "ask", cwd = "/group" }},
              {{ command = "git push upstream feat", expect = "ask", cwd = "/rewrite" }},
              {{ command = "git push upstream feat", expect = "ask", cwd = "/alias" }},
              # git reads an operand with a slash as a path, whatever the config says of it.
              {{ command = "git push /srv/app.git HEAD", expect = "ask", cwd = "/slash" }},
              # gh compares hosts without regard to case.
              {{ command = "gh pr merge 7 -R GitHub.com/acme/app", expect = "allow" }},
            ]

            # `GH_REPO` comes after `--repo`, and an empty `--repo` falls through to it.
            [[scenario]]
            cwd = "/other"
            path = "/usr/bin:/bin"
            environment = {{ GH_PROMPT_DISABLED = "1", GH_REPO = "https://github.com/acme/app" }}
            {fixture}
            examples = [
              {{ command = "gh pr merge 7", expect = "allow" }},
              {{ command = "gh pr merge 7 -R github.com/acme/other", expect = "deny" }},
              {{ command = "gh pr merge 7 -R ''", expect = "allow" }},
              {{ command = "export GH_REPO=github.com/acme/other; gh pr merge 7", expect = "ask" }},
            ]

            # `GH_REPO` comes before a marker, and `GH_HOST` puts a bare name on github.com.
            [[scenario]]
            cwd = "/base"
            path = "/usr/bin:/bin"
            environment = {{ GH_HOST = "github.com", GH_REPO = "acme/other" }}
            {fixture}
            examples = [
              {{ command = "gh pr merge 7", expect = "deny" }},
              {{ command = "gh pr merge 7 -R acme/app", expect = "allow" }},
            ]

            # Another host's bare name is unknown, and a full one is not.
            [[scenario]]
            cwd = "/other"
            path = "/usr/bin:/bin"
            environment = {{ GH_HOST = "ghe.example" }}
            {fixture}
            examples = [
              {{ command = "gh pr merge 7 -R acme/app", expect = "ask" }},
              {{ command = "gh pr merge 7 -R github.com/acme/app", expect = "allow" }},
              # gh drops every remote off `GH_HOST`, marked or not.
              {{ command = "gh pr merge 7", expect = "ask", cwd = "/base" }},
            ]

            # gh that may prompt may ask the network instead of taking `upstream`, while it
            # takes a marked remote.
            [[scenario]]
            cwd = "/upstream"
            path = "/usr/bin:/bin"
            {fixture}
            examples = [
              {{ command = "gh pr merge 7", expect = "ask" }},
              {{ command = "gh pr merge 7", expect = "allow", cwd = "/base" }},
            ]

            # gh runs the git on its `PATH`, which only runs to ask when `programs` trusts it.
            [[scenario]]
            cwd = "/upstream"
            path = "/opt/bin:/usr/bin"
            environment = {{ GH_PROMPT_DISABLED = "1" }}
            {fixture}
            examples = [
              {{ command = "gh pr merge 7", expect = "ask" }},
            ]

            # git reads its user config under `HOME`, whose value must be known.
            [[scenario]]
            cwd = "/upstream"
            path = "/usr/bin:/bin"
            exported = ["HOME"]
            environment = {{ GH_PROMPT_DISABLED = "1" }}
            {fixture}
            examples = [
              {{ command = "gh pr merge 7", expect = "ask" }},
              {{ command = "git push upstream feat", expect = "ask" }},
            ]

            # gh refuses a git that a relative `PATH` entry may find.
            [[scenario]]
            cwd = "/upstream"
            path = "bin:/usr/bin"
            environment = {{ GH_PROMPT_DISABLED = "1" }}
            {fixture}
            examples = [
              {{ command = "gh pr merge 7", expect = "ask" }},
            ]
        "#},
    )?;
    for case in corpus.cases() {
        expect_that!(
            case.decide(&policy, &case.action).decision,
            eq(case.expect),
            "line {}: {:?}",
            case.line,
            case.action
        );
    }
    expect_that!(corpus.cases().len(), eq(47));
    Ok(())
}

/// Exceeding a budget is opaque.
#[gtest]
fn bounds_are_opaque() -> Result<()> {
    let long = "true; ".repeat(5000);
    let nested = format!("{}true{}", "(".repeat(70), ")".repeat(70));
    let prefixes = format!("{}ls", "command ".repeat(5000));
    assert_decisions(&[(long.as_str(), Unknown), (nested.as_str(), Unknown)])?;
    // zsh's options decide `command command`, so only bash walks the whole chain.
    expect_that!(decide(shell(&prefixes, &[Dialect::Bash]))?, eq(Allow));
    Ok(())
}

/// A flat script is read whole, however many blocks it has, so a deny on its last step holds
/// (#416).
#[gtest]
fn a_flat_script_is_read_whole() -> Result<()> {
    let blocks: String = (0..100)
        .map(|index| {
            formatdoc! {"
                if [ -f f{index} ]; then
                  ls f{index}
                fi
                test -f f{index} && ls f{index}
            "}
        })
        .collect();
    assert_decisions(&[
        (blocks.as_str(), Defer),
        (format!("{blocks}git push --force").as_str(), Deny),
    ])
}

/// The deepest nesting the bounds admit is walked within a test thread's stack, a quarter of
/// a main thread's, and one level more is opaque.
#[gtest]
fn nesting_within_the_bounds_fits_the_stack() -> Result<()> {
    let depth = 60;
    let parens = format!("{}ls{}", "( ".repeat(depth), " )".repeat(depth));
    let ifs = format!("{}ls{}", "if ls; then ".repeat(depth), "; fi".repeat(depth));
    let nots = format!("[[ {}a ]] && ls", "! ".repeat(depth));
    let chained = format!("[[ a{} ]] && ls", " && a".repeat(depth / 2));
    let negations = format!("ls $(( {}1 ))", "- ".repeat(depth));
    let defaults = format!("ls {}x{}", "${HOME:-".repeat(30), "}".repeat(30));
    for command in [&parens, &ifs, &nots, &chained, &negations, &defaults] {
        let verdict = policy()?.decide_example(command);
        expect_that!(verdict.decision, eq(Decision::Allow), "{command:?}");
    }
    // The innermost `eval` parses its nesting while the walk is as deep as the rest, and still
    // fits.
    let half = depth / 2;
    let inner = format!("{}ls{}", "( ".repeat(half), " )".repeat(half));
    let combined = format!(
        r#"x='{inner}'; {}eval "$x"{}"#,
        "( ".repeat(half),
        " )".repeat(half)
    );
    expect_that!(outcome(&policy()?.decide_example(&combined)), eq(Allow));
    let deeper = format!("{}ls{}", "( ".repeat(70), " )".repeat(70));
    expect_that!(outcome(&policy()?.decide_example(&deeper)), eq(Unknown));
    Ok(())
}

/// A form outside what a step reads exactly is unknown, never a guess.
#[gtest]
fn unread_forms_are_unknown() -> Result<()> {
    assert_decisions(&[
        // `cd` with an option it does not read, or with no known previous directory, enters an
        // unknown directory.
        ("cd -e build && rm -rf x", Unknown),
        ("cd - && rm -rf x", Unknown),
        ("cd -- build && rm -rf x", Defer),
        // A bracket expression the matcher cannot represent may match anything.
        ("rm -rf [[:alpha:]]*", Unknown),
        ("rm -rf [b]uild", Defer),
        // A relative path from a directory `find` picks may lead anywhere through a symlink.
        (r"find . -name x -execdir cat .env \;", Unknown),
        // A value attached to a short option, or after `=`, may be a path.
        ("tool -o/etc/passwd", Unknown),
        ("make DESTDIR=/usr install", Unknown),
        // An unknown `-mindepth` may be zero, which deletes the start point too.
        (r#"find ~ -mindepth "$n" -delete"#, Ask),
        ("find ~ -mindepth 0 -delete", Deny),
        // The message of `${HOME:?…}` is not expanded, so `y` may or may not be assigned.
        (
            r#"unset y; : "${HOME:?${y:=build}}"; : > "${y-.git}/x""#,
            Ask,
        ),
        // An unknown word may be several, and so may hold the wrapper's command.
        ("nice $x --help", Unknown),
        // A lone `-` empties the environment of the command env runs.
        ("env - git push -f", Deny),
        ("env - ls", Unknown),
        // Assignments before a builtin may stay after it, as in POSIX `sh`, or not.
        (r#"CDPATH=.git :; : > "${CDPATH-build}/y""#, Unknown),
        (r#": > "${CDPATH-build}/y""#, Defer),
        ("LC_ALL=C read -r a b <<< x", Unknown),
        // `IFS` only splits what `read` reads.
        ("IFS=, read -r a b <<< x", Defer),
        // zsh forms brush reads as text or as something else.
        ("rm -rf $PWD:h:h", Ask),
        ("rm -rf $HOME[1]", Ask),
        ("rm -rf ${(f)x}", Unknown),
        ("repeat 1 git push -f", Unknown),
        ("ls <1-3> x", Unknown),
        // brush keeps the escapes of a backquoted body in double quotes.
        (r#"echo "`rm -rf \"$HOME\"`""#, Unknown),
    ])
}

/// The identity of a program is the file the shell runs: past any symlink, and past a file
/// in an earlier `PATH` directory that nobody may execute.
#[gtest]
fn identity_is_the_file_that_runs() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"

            [settings]
            programs = ["/usr/bin/*"]

            [let]
            [fixture]
            paths = ["/usr/bin/cat"]
            executables = ["/bin/cat", "/w/ls", "/usr/bin/tool"]
            links = { "/usr/bin/ls" = "/w/ls" }
            [[rule]]
            command = "ls"
            then = "allow"
            [[rule]]
            command = "cat"
            then = "allow"
            [[rule]]
            command = "tool"
            then = "allow"
        "#})?;
    for (command, expected) in [
        ("tool", Decision::Allow),
        ("ls", Decision::LetHarnessDecide),
        ("cat", Decision::LetHarnessDecide),
    ] {
        expect_that!(
            policy.decide_example(command).decision,
            eq(expected),
            "{command}"
        );
    }
    Ok(())
}

/// `programs` trusts a script an interpreter runs by the file its path resolves to, as it
/// trusts a program, so a skill reached through a link into it runs from there. A script, like
/// any program, changes only what its words name (ADR 20, X1).
#[gtest]
fn a_script_runs_from_where_its_path_leads() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*", "~/skills/**"]

        [let]
        secrets = ["~/.ssh/**"]

        [fixture]
        executables = ["/usr/bin/python3", "/usr/bin/bash", "/usr/bin/cat"]
        paths = [
          "/h/skills/wait-ci/scripts/wait_ci.py",
          "/h/Downloads/run.sh",
          "/h/.ssh/id_ed25519",
          "/w/a.py",
          "/w/plain",
        ]
        links = { "/h/.agents/skills" = "/h/skills", "/usr/bin/run.sh" = "/h/Downloads/run.sh", "/w/k" = "/w/plain" }

        [[rule]]
        command = ["python3", "bash", "cat"]
        then = "allow"

        [[rule]]
        access = "execute"
        when = "outside(workspace, programs)"
        then = "ask"

        [[rule]]
        access = "read"
        when = "inside(secrets)"
        then = "ask"
    "#})?;
    for (command, expected) in [
        ("python3 ~/skills/wait-ci/scripts/wait_ci.py", Allow),
        ("python3 ~/.agents/skills/wait-ci/scripts/wait_ci.py", Allow),
        // Python runs a directory's `__main__.py`, which may lead anywhere, and node applies
        // `..` before it follows a link.
        ("python3 ~/.agents/skills/wait-ci", Ask),
        (
            "python3 ~/.agents/skills/wait-ci/scripts/../scripts/wait_ci.py",
            Ask,
        ),
        // A link in `programs` to a file outside it runs that file.
        ("bash /usr/bin/run.sh", Ask),
        ("bash ~/Downloads/run.sh", Ask),
        // The command may have replaced the link before the script runs.
        (
            "ln -sfn ~/Downloads ~/.agents/skills; python3 ~/.agents/skills/run.sh",
            Ask,
        ),
        ("python3 a.py", Allow),
        (
            "python3 a.py; python3 ~/.agents/skills/wait-ci/scripts/wait_ci.py",
            Allow,
        ),
        ("python3 a.py; cat k", Allow),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// A path rule with both `inside` and `outside` covers what is inside the one and outside the
/// other, so `outside` exempts a scratch repository in `/tmp` from a rule on `.git`, but only
/// where the whole effect is in `/tmp` for certain.
#[gtest]
fn outside_exempts_locations_from_inside() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [let]
        git_directories = ["**/.git/**"]

        [fixture]
        executables = ["/usr/bin/rm"]
        paths = ["/w/.git/HEAD", "/tmp/t.x/repo/.git/HEAD", "/w/sub/.git/HEAD"]
        links = { "/tmp/t.x/out" = "/w" }

        [[rule]]
        command = "rm"
        then = "allow"

        [[rule]]
        access = ["write", "delete"]
        when = "inside(git_directories) && outside(tmp)"
        then = "ask"
        reason = "This edits a repository's internals."
    "#})?;
    for (command, expected) in [
        ("rm -rf /tmp/t.x/repo", Allow),
        ("rm -rf /tmp/t.x/repo/.git", Allow),
        ("rm -rf .git", Ask),
        ("rm -rf sub", Ask),
        ("rm .git/HEAD", Ask),
        // Through the link the files are the workspace's.
        ("rm -rf /tmp/t.x/out/.git", Ask),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// git reads a relative `--git-dir` or `--work-tree` in the directory every `-C` leads to,
/// whichever comes first.
#[gtest]
fn repository_paths_follow_the_c_directory() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [let]
        other = ["/other/**"]

        [fixture]
        executables = ["/usr/bin/git"]

        [[rule]]
        command = "git"
        then = "allow"

        [[rule]]
        access = "unknown"
        when = "inside(other)"
        then = "deny"
    "#})?;
    for (command, expected) in [
        ("git --git-dir=.git -C ../other status", Deny),
        ("git -C ../other --work-tree . status", Deny),
        ("git --git-dir=.git status", Allow),
        ("git --git-dir=/w/.git -C ../other log", Allow),
        // git skips an empty `-C`, and `init` enters its directory before it reads the path.
        ("git --git-dir=../other/.git -C '' status", Deny),
        ("git --git-dir=.git init /tmp/x", Unknown),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// `readelf` and `nm` read the object files they name, or `nm` its `a.out`, and are read-only,
/// while an option that loads code or a file of options leaves the argv to the fallback.
#[gtest]
fn object_readers_read_their_files() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [let]
        guarded = ["/w/x.o", "/w/a.out", "/w/-x.o"]

        [fixture]
        executables = ["/usr/bin/readelf", "/usr/bin/nm", "/usr/bin/llvm-nm"]
        paths = ["/usr/lib/x86_64-linux-gnu/libz.so.1", "/w/x.o", "/w/a.out", "/w/-x.o"]

        [[rule]]
        command = "*"
        when = "read_only"
        then = "allow"

        [[rule]]
        access = ["write", "delete"]
        when = "outside(workspace, tmp)"
        then = "ask"

        [[rule]]
        access = "read"
        when = "inside(guarded)"
        then = "ask"
    "#})?;
    for (command, expected) in [
        ("readelf -d /usr/lib/x86_64-linux-gnu/libz.so.1", Allow),
        ("nm --version", Allow),
        (
            "nm -D --undefined-only /usr/lib/x86_64-linux-gnu/libz.so.1",
            Allow,
        ),
        // nm's short options only choose what it prints, bundled or not, so nm reads its
        // operand rather than the guarded `a.out`.
        ("nm -u /usr/lib/x86_64-linux-gnu/libz.so.1", Allow),
        ("nm -aoAgjnprP /usr/lib/x86_64-linux-gnu/libz.so.1", Allow),
        // GNU nm 2.38 to 2.41 take the word after `-U` as its value.
        ("nm -gU /usr/lib/x86_64-linux-gnu/libz.so.1", Unknown),
        ("readelf -Ws --dyn-syms x.o", Ask),
        ("llvm-nm -C x.o", Ask),
        ("nm -- -x.o", Ask),
        // nm reads `a.out` when it names no file.
        ("nm -D", Ask),
        (r#"f=; llvm-nm "$f""#, Ask),
        (r#"f=; llvm-nm "$f" --undefined-only"#, Ask),
        // `--plugin` loads code, and `@args` is a file of more options.
        (
            "nm --plugin p.so /usr/lib/x86_64-linux-gnu/libz.so.1",
            Unknown,
        ),
        ("readelf -d -- @args", Defer),
        ("nm -u @args", Defer),
        (
            r#"readelf -p "@$s" /usr/lib/x86_64-linux-gnu/libz.so.1"#,
            Unknown,
        ),
    ] {
        let verdict = policy.decide_example(command);
        expect_that!(
            outcome(&verdict),
            eq(expected),
            "for {command:?}: {:?}",
            verdict.reasons
        );
    }
    Ok(())
}

/// `test` and `[` only read where the words are certain in number and an operator that evaluates
/// nothing stands in its place, whatever the operands hold (#487).
#[gtest]
fn a_test_of_unknown_text_only_reads() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/cat", "/usr/bin/ls"]
        paths = ["/w/README.md"]

        [[rule]]
        command = "*"
        when = "read_only"
        then = "allow"
    "#})?;
    assert_decisions_under(
        &policy,
        &[
            (r#"r=$(cat README.md); [ "$r" = done ] && ls"#, Allow),
            (r#"[ "$(cat README.md)" != done ] && ls"#, Allow),
            (r#"[ "$x" != 0 ] && ls"#, Allow),
            (r#"[ -n "$x" ] && ls"#, Allow),
            (r#"[ "$x" ] && ls"#, Allow),
            (r#"[ ! -f "$x" ] && ls"#, Allow),
            (r#"[ ! "$x" = done ] && ls"#, Allow),
            (r#"[ "$x" -ge 1 ] && ls"#, Allow),
            (r#"test "$x" = "$y" && ls"#, Allow),
            // `-v` evaluates an array subscript, and zsh's `-t` arithmetic, which may run code.
            (r#"[ "$op" "$x" ] && ls"#, Defer),
            (r#"[ -v "$x" ] && ls"#, Defer),
            (r#"[ ! -v "$x" ] && ls"#, Defer),
            (r#"[ -t "$x" ] && ls"#, Defer),
            ("[ -t 1 ] && ls", Allow),
            // Unquoted, a value may be several words, which moves the operator.
            ("[ -n $x ] && ls", Defer),
            ("[ $x = done ] && ls", Defer),
            (r#"[ -f README.md -a "$x" = 1 ] && ls"#, Defer),
        ],
    );
    Ok(())
}

/// A package manager's query of its database is read-only, while an action that changes
/// packages, an option that points it elsewhere, a package file, or a word the model cannot read
/// is not.
#[gtest]
fn package_queries_only_read() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [let]
        guarded = ["/w/build/widget.deb"]

        [fixture]
        executables = ["/usr/bin/dpkg", "/usr/bin/dpkg-query", "/usr/bin/apt-cache"]
        paths = ["/w/build/widget.deb"]

        [[rule]]
        command = "*"
        when = "read_only"
        then = "allow"

        [[rule]]
        access = "read"
        when = "inside(guarded)"
        then = "ask"
    "#})?;
    for (command, expected) in [
        ("dpkg -l", Allow),
        ("dpkg -l 'libfuse2*' 2>/dev/null", Allow),
        ("dpkg -S /etc/libvirt/qemu.conf", Allow),
        ("dpkg-query -W dash zsh", Allow),
        ("dpkg-query -W -f '${Version}' libavutil-dev", Allow),
        ("dpkg-query -S '*/libgstvideoparsersbad.so'", Allow),
        ("apt-cache policy libgstreamer1.0-dev", Allow),
        ("apt-cache depends gstreamer1.0-plugins-good", Allow),
        ("apt-cache show gstreamer1.0-plugins-bad", Allow),
        ("dpkg -i x.deb", Defer),
        // dpkg's `-f` is dpkg-deb's, which reads a package file.
        ("dpkg -f x.deb Version", Defer),
        ("dpkg --root=/x -l", Defer),
        // An apt setting may name a program.
        ("apt-cache show -o Dir::Cache=/x foo", Unknown),
        ("apt-cache gencaches", Defer),
        // apt reads a package file a word with a `/` names.
        ("apt-cache show ./build/widget.deb", Unknown),
    ] {
        let verdict = policy.decide_example(command);
        expect_that!(
            outcome(&verdict),
            eq(expected),
            "for {command:?}: {:?}",
            verdict.reasons
        );
    }
    // A word the model cannot read may be an option that runs a program, so made text there
    // may be code.
    let dynamic = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/apt-cache", "/usr/bin/cat"]

        [[rule]]
        command = "apt-cache"
        when = "dynamic_code"
        then = "ask"

        [[rule]]
        command = ["apt-cache", "cat"]
        then = "allow"
    "#})?;
    for (command, expected) in [
        ("apt-cache policy curl", Allow),
        (r#"apt-cache policy "$(cat ./package-name)""#, Ask),
    ] {
        let verdict = dynamic.decide_example(command);
        expect_that!(
            outcome(&verdict),
            eq(expected),
            "for {command:?}: {:?}",
            verdict.reasons
        );
    }
    Ok(())
}

/// Programs that only read what they name read it and change nothing, so a step after them
/// is decided on the same files, while the forms that read more, write or run code are left to
/// the fallback or are opaque.
#[gtest]
fn readers_change_nothing() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [let]
        secrets = ["~/.ssh/**"]

        [fixture]
        executables = [
          "/usr/bin/cat", "/usr/bin/nl", "/usr/bin/stat", "/usr/bin/du", "/usr/bin/awk",
          "/usr/bin/sha256sum", "/usr/bin/basename", "/usr/bin/which", "/usr/bin/column",
          "/usr/bin/shasum", "/usr/bin/md5", "/usr/bin/cmp",
        ]
        paths = ["/w/README.md", "/w/src/a.rs", "/h/.ssh/id_ed25519"]

        [[rule]]
        command = [
          "cat", "nl", "stat", "du", "awk", "sha256sum", "basename", "which", "column", "shasum",
          "md5", "cmp",
        ]
        then = "allow"

        [[rule]]
        access = ["read", "list"]
        when = "inside(secrets)"
        then = "ask"
    "#})?;
    for (command, expected) in [
        ("nl -b a README.md; cat README.md", Allow),
        ("stat README.md && cat README.md", Allow),
        ("du -sh src; cat src/a.rs", Allow),
        // BSD's `stat` takes a format with `-f` and `-t`, and GNU's reads the word as a file (#488).
        ("stat -f %Sm -t %T README.md; cat README.md", Allow),
        ("stat -f %z ~/.ssh/id_ed25519", Ask),
        (
            "cd ~/.ssh && stat -f %Sm -t %T /w/README.md",
            if cfg!(any(target_os = "linux", target_os = "windows")) {
                Ask
            } else {
                Defer
            },
        ),
        ("cmp -s README.md src/a.rs && cat README.md", Allow),
        ("cmp README.md ~/.ssh/id_ed25519", Ask),
        ("sha256sum README.md; cat README.md", Allow),
        // `shasum` and `md5` read the files they name (#368), but `-s` sums its value as
        // text, and Perl's options may follow a file, so `-a 256` there names none and only
        // `cd` is left to the harness.
        ("shasum -a 256 README.md; cat README.md", Allow),
        ("md5 README.md; cat README.md", Allow),
        ("md5 -q -s ~/.ssh/id_ed25519", Allow),
        ("cd ~/.ssh && shasum /w/README.md -a 256", Defer),
        ("shasum -a 256 ~/.ssh/id_ed25519", Ask),
        ("md5 -r ~/.ssh/id_ed25519", Ask),
        ("shasum -c sums.txt", Unknown),
        // An option the table does not read leaves the fallback, whose effect is unknown.
        ("md5 -x ~/.ssh/id_ed25519", Unknown),
        ("basename /w/README.md; cat README.md", Allow),
        ("which cat; cat README.md", Allow),
        ("awk '{print $1}' README.md; cat README.md", Allow),
        ("nl ~/.ssh/id_ed25519", Ask),
        ("which ~/.ssh/id_ed25519", Ask),
        // BSD's options end at the first operand, so later words are files to it.
        ("stat README.md -L ~/.ssh/id_ed25519", Ask),
        ("du src --help ~/.ssh", Ask),
        // A `-` may be a file.
        ("cd ~/.ssh && column -- -", Ask),
        // awk's options end at its program, so `-F` there is a file.
        ("awk '{print}' -F ~/.ssh/id_ed25519", Unknown),
        ("awk '{print}' n=1 README.md", Allow),
        // `--check` reads the files a checksum list names.
        ("sha256sum -c sums.txt", Unknown),
        // `>` compares outside `print`, `||` is an operator, and strings and regular
        // expressions hold text (#375).
        ("awk 'NR>5' README.md", Allow),
        ("awk 'NR>=5 && NR<=9' README.md", Allow),
        ("awk '$1 == 3 || $2 == 4' README.md", Allow),
        ("awk '$2 ~ /a|b/' README.md", Allow),
        (r#"awk '{ print "a > b" }' README.md"#, Allow),
        ("awk '{ print ($1 > 3) }' README.md", Allow),
        ("awk '{ n = $1 / 2; print n }' README.md", Allow),
        // A newline ends a `print` unless a comma continues it.
        (
            indoc! {"
                awk '{
                  print $1
                  over += $2 > 5
                }' README.md"},
            Allow,
        ),
        (
            indoc! {"
                awk '{
                  print $1 # first
                  over += $2 > 5
                }' README.md"},
            Allow,
        ),
        (
            indoc! {"
                awk '{
                  print
                  over += $2 > 5
                }' README.md"},
            Allow,
        ),
        ("awk '/[[:space:]]x/' README.md", Allow),
        // An awk program that may run something or read another file is opaque, as is one
        // from a file.
        (r#"awk '{ print > "out" }' README.md"#, Unknown),
        (r#"awk '{ print | "sh" }' README.md"#, Unknown),
        ("awk '{ print $1 > $2 }' README.md", Unknown),
        (r#"awk '{ printf "%s", $1 >> "x" }' README.md"#, Unknown),
        (r#"awk '{ printf("%s", $1) > "x" }' README.md"#, Unknown),
        (r#"awk '"date" | getline d' README.md"#, Unknown),
        (r#"awk 'BEGIN { system("ls") }' README.md"#, Unknown),
        ("awk '{ x++ / 2 }' README.md", Unknown),
        // A continued line, a class in a bracket expression and a `case` hide no output.
        (
            indoc! {r#"
            awk '{ r = $2 \
                 / $3
                 print $1, r > "out" }' README.md"#},
            Unknown,
        ),
        (
            r#"awk '/[[:space:]/#]/ { print > "x" }' README.md"#,
            Unknown,
        ),
        (
            r#"awk '{ switch ($0) { case /^#/: print > "x" } }' README.md"#,
            Unknown,
        ),
        (
            indoc! {r#"
                awk '{ print $1,
                  $2 > "x" }' README.md"#},
            Unknown,
        ),
        // A newline continues a statement after anything but an operand, a comment included.
        (
            indoc! {r#"
                awk '{ print $1, # first
                  $3 > "out" }' README.md"#},
            Unknown,
        ),
        (
            indoc! {r#"
                awk '{ print NF ?
                  $0 :
                  "x" > "f" }' README.md"#},
            Unknown,
        ),
        (
            indoc! {r#"
                awk '{ print $1 +
                  $2 > "out" }' README.md"#},
            Unknown,
        ),
        (
            r#"awk '{ print $1, case / $3 > ("x" int(n / 1000)) }' README.md"#,
            Unknown,
        ),
        ("awk '{system($0)}' README.md", Unknown),
        ("awk -v f=x '{ARGV[1] = f} 1' README.md", Unknown),
        ("awk -f prog.awk README.md", Unknown),
        // A file whose name looks like an assignment may still be read.
        ("cd ~/.ssh && awk '{print}' print=x", Ask),
        // An option `du` cannot read leaves it walking an unknown tree.
        ("cd ~ && du --inodes", Unknown),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    // An awk operand of unknown text may be an option that writes, so the call is opaque even
    // where only writes are guarded.
    let writes = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [let]

        [fixture]
        executables = ["/usr/bin/awk"]

        [[rule]]
        command = "awk"
        then = "allow"

        [[rule]]
        access = "write"
        when = "outside(tmp)"
        then = "ask"
    "#})?;
    for (command, expected) in [
        ("awk '{print}' README.md", Allow),
        (r#"awk '{print}' "$f""#, Unknown),
    ] {
        expect_that!(
            outcome(&writes.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// On macOS a temporary directory is temporary under the name the system's own links give it
/// too, such as `/private/tmp` for `/tmp`, but a link below it may lead anywhere.
#[gtest]
fn tmp_holds_the_system_aliases() -> Result<()> {
    const ON_MACOS: Expect = if cfg!(target_os = "macos") {
        Allow
    } else {
        Ask
    };
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [let]

        [fixture]
        executables = ["/usr/bin/touch"]
        paths = ["/private/tmp/t.x/a"]
        links = { "/tmp" = "private/tmp", "/private/tmp/t.x/out" = "/h" }

        [[rule]]
        command = "touch"
        then = "allow"

        [[rule]]
        access = "write"
        when = "outside(workspace, tmp)"
        then = "ask"
    "#})?;
    for (command, expected) in [
        ("touch /tmp/t.x/a", ON_MACOS),
        ("touch /private/tmp/b", ON_MACOS),
        ("touch /private/b", Ask),
        ("touch /tmp/t.x/out/b", Ask),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// An interpreter runs the file its operand names only when that is a regular file: a shell
/// runs a script missing from the working directory from `PATH`, Python runs a directory's
/// `__main__.py`, and node tries `x.js` for a missing `x`.
#[gtest]
fn a_script_runs_where_the_interpreter_finds_it() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*", "~/tools/*"]

        [let]

        [fixture]
        executables = [
          "/usr/bin/python3", "/usr/bin/bash", "/usr/bin/sh", "/usr/bin/node", "/usr/bin/mkdir",
          "/usr/bin/cat",
        ]
        paths = ["/h/tools/app/__main__.py", "/h/tools/run.py", "/w/run.sh", "/w/index.js"]

        [[rule]]
        command = ["python3", "bash", "sh", "node", "mkdir", "cat"]
        then = "allow"

        [[rule]]
        access = "execute"
        when = "outside(workspace, programs)"
        then = "ask"
    "#})?;
    for (command, expected) in [
        ("python3 ~/tools/run.py", Allow),
        ("bash run.sh", Allow),
        ("node index.js", Allow),
        // `~/tools/*` holds the directory but not its `__main__.py`.
        ("python3 ~/tools/app", Unknown),
        ("bash deploy.sh", Unknown),
        ("node tool", Unknown),
        // A file the command may write may still be absent, and a directory it makes is not
        // a file.
        ("cat run.sh > new.sh; bash new.sh", Unknown),
        ("cat run.sh > run.sh; bash run.sh", Allow),
        ("mkdir app; python3 app", Unknown),
        // dash reads `+s` as turning stdin mode off, so the operand is a script.
        ("sh -s ~/x.sh <<< 'cat run.sh'", Allow),
        ("sh +s ~/x.sh <<< 'cat run.sh'", Unknown),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// A program a step's words rewrite is no longer the file `programs` trusts, while a write to
/// another path leaves it trusted (ADR 20, G4).
#[gtest]
fn a_named_write_untrusts_a_program() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*", "/w/bin/*"]

        [fixture]
        executables = ["/usr/bin/bash", "/usr/bin/cp", "/w/bin/tool"]
        paths = ["/w/x", "/w/notes.txt"]

        [[rule]]
        command = "*"
        then = "allow"

        [[rule]]
        access = "execute"
        when = "outside(programs)"
        then = "ask"
    "#})?;
    for (command, expected) in [
        ("./bin/tool", Allow),
        ("bash ./bin/tool", Allow),
        ("printf x > ./bin/tool && bash ./bin/tool", Unknown),
        ("printf x > ./notes.txt; ./bin/tool", Allow),
        ("cp ./x ./bin/tool && ./bin/tool", Unknown),
        ("printf x > ./bin/tool; ./bin/tool", Unknown),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// A link a failed `ln` was to make may not be there, so after a failure what its path names is
/// unknown, while after success it is the link.
#[gtest]
fn a_failed_ln_leaves_its_link_unknown() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [let]
        secrets = ["~/.ssh/**"]

        [fixture]
        executables = ["/usr/bin/cat", "/usr/bin/ln", "/usr/bin/timeout", "/usr/bin/mv"]
        paths = ["/w/plain/hosts", "/h/.ssh/hosts"]
        links = { "/w/k" = "/h/.ssh" }

        [[rule]]
        command = ["cat", "ln", "timeout", "mv"]
        then = "allow"

        [[rule]]
        access = "read"
        when = "inside(secrets)"
        then = "ask"
    "#})?;
    for (command, expected) in [
        ("ln -sfn plain k && cat k/hosts", Allow),
        ("ln -sfn plain k; cat k/hosts", Unknown),
        ("ln -sfn plain k || cat k/hosts", Unknown),
        // What a program a wrapper runs changes reaches both outcomes.
        ("timeout 5 ln -sfn plain k; cat k/hosts", Unknown),
        ("timeout 5 mv ~/.ssh k2 || cat k2/hosts", Unknown),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// `find` matches its start point unless a test before the action can rule it out.
#[gtest]
fn find_matches_its_start_point() -> Result<()> {
    assert_decisions(&[
        ("find / -delete", Deny),
        ("find / -delete -name x", Deny),
        ("find / -true -delete", Deny),
        ("find / -name x -delete", Unknown),
        ("find ~ -mindepth 1 -delete", Ask),
        ("find . -maxdepth 0 -exec rm -rf {} +", Ask),
        // Through symlinks a match can be anywhere, and an operator is not modeled.
        ("find -L build -name x -delete", Unknown),
        ("find build -name x -o -name y -delete", Unknown),
        // A test against a reference file reads it.
        ("find build -newer .env -name x", Ask),
        (r"find build -newer .env \( -name x -o -name y \)", Ask),
    ])
}

/// A wrapper mode that starts programs the model cannot see is opaque.
#[gtest]
fn wrappers_hide_nothing() -> Result<()> {
    assert_decisions(&[
        ("echo / | xargs rm -rf", Deny),
        ("echo build | xargs -n1 rm -rf", Unknown),
        ("env -S 'git push -f'", Unknown),
        ("strace -o '|rm -rf build' ls", Unknown),
        ("node --require ./x.js app.js", Unknown),
        ("grep -r x build", Defer),
        ("grep -R x .", Ask),
    ])
}

/// A launcher that only changes scheduling, limits or placement is transparent, one that does
/// more needs an allow of its own, and a form that acts on a running process runs nothing and
/// reads only where it shows what it finds (#370).
#[gtest]
fn scheduling_launchers_read_their_forms() -> Result<()> {
    let policy = indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        paths = ["/w/notes.txt"]
        executables = [
          "/usr/bin/cat", "/usr/bin/nice", "/usr/bin/chrt", "/usr/bin/taskset",
          "/usr/bin/ionice", "/usr/bin/prlimit", "/usr/bin/choom", "/usr/bin/setarch",
          "/usr/bin/systemd-inhibit", "/usr/bin/perf", "/usr/bin/mise",
        ]

        [[rule]]
        command = "*"
        when = "read_only"
        then = "allow"
    "#};
    assert_under(
        policy,
        &[
            ("nice -n 19 cat notes.txt", Allow),
            ("chrt -i 0 nice -n 19 cat notes.txt", Allow),
            ("chrt -i 0 -- cat notes.txt", Allow),
            ("taskset 03 ionice -c 3 cat notes.txt", Allow),
            ("prlimit --nofile=64 cat notes.txt", Allow),
            ("systemd-inhibit cat notes.txt", Defer),
            ("perf stat -- cat notes.txt", Defer),
            // An environment the model cannot read, or a shell, is opaque.
            ("mise exec -- cat notes.txt", Unknown),
            ("setarch x86_64", Unknown),
            ("chrt -p 1234", Allow),
            ("taskset -p 1234", Allow),
            ("ionice -p 1234", Allow),
            ("prlimit -p 1234", Allow),
            ("choom -p 1234", Allow),
            (r#"taskset -p -- "$pid""#, Allow),
            ("prlimit -p 1234 --nofile", Allow),
            ("ionice", Allow),
            ("chrt -m", Allow),
            ("systemd-inhibit --list", Allow),
            ("setarch --show", Allow),
            // An expansion may split into several words, the last of them a process id.
            ("taskset -p -- $pids", Defer),
            ("chrt -i -p 0 1234", Defer),
            ("taskset -p 03 1234", Defer),
            ("ionice -c 3 -p 1234", Defer),
            ("prlimit -p 1234 --nofile=64", Defer),
            ("choom -n 100 -p 1234", Defer),
        ],
    )
}

/// A model of some of a program's forms leaves the others as they are without one, so a policy
/// that allows the program still allows them (#370).
#[gtest]
fn partial_models_leave_other_forms_alone() -> Result<()> {
    let policy = indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/mise", "/usr/bin/perf", "/usr/bin/cargo"]

        [[rule]]
        command = ["mise", "perf"]
        then = "allow"
    "#};
    assert_under(
        policy,
        &[
            ("mise --version", Allow),
            ("mise --silent run build", Allow),
            ("mise --help exec -- cargo build", Allow),
            ("perf stat -p 1234", Allow),
            ("perf stat rep -i p.data", Allow),
            ("perf report -i p.data", Allow),
            ("mise exec -- cargo build", Unknown),
            ("perf stat -- cargo build", Defer),
            ("perf record -g -o p.data -- cargo build", Defer),
            ("perf stat record -o p.data -- cargo build", Unknown),
        ],
    )
}

/// A call whose words name a command it runs gets the rules of that command, or is opaque where
/// the model cannot read it, so an allow of the program never covers it, while the everyday
/// forms that name none keep their allow (#417).
#[gtest]
fn an_allow_never_covers_a_command_the_words_name() -> Result<()> {
    let policy = indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        paths = ["/w/a"]
        executables = [
          "/usr/bin/git", "/usr/bin/perf", "/usr/bin/rg", "/usr/bin/sort", "/usr/bin/dpkg",
          "/usr/bin/apt-cache", "/usr/bin/cat", "/usr/bin/uv",
        ]

        [[rule]]
        command = ["git", "perf", "rg", "sort", "dpkg", "apt-cache", "uv"]
        then = "allow"

        [[rule]]
        command = "git push"
        when = "git.force"
        then = "deny"

        [[rule]]
        access = "delete"
        when = "inside(home)"
        then = "deny"
    "#};
    assert_under(
        policy,
        &[
            ("git submodule foreach 'git push -f origin main'", Deny),
            ("git submodule foreach 'rm -rf ~/x'", Deny),
            (
                "git submodule -q foreach --recursive 'git push -f origin main'",
                Deny,
            ),
            // Several words are a program's own, which git runs without a shell.
            ("git submodule foreach -q git push -f origin main", Deny),
            ("git submodule foreach git fetch origin", Allow),
            // git sets `$toplevel` for the command.
            ("git submodule foreach 'cat $toplevel/x'", Defer),
            ("git submodule foreach --frob 'git status'", Unknown),
            (r#"git submodule "$command""#, Unknown),
            ("git bisect run git push -f origin main", Deny),
            ("git bisect run rm -rf ~/x", Deny),
            ("git bisect run git diff --exit-code", Allow),
            ("git bisect visualize tig", Unknown),
            ("perf stat -- git push -f origin main", Deny),
            ("perf record -g -- git push -f origin main", Deny),
            ("perf record --frob -- git push -f origin main", Unknown),
            ("perf trace -- git push -f origin main", Unknown),
            ("perf sched record -- git push -f origin main", Unknown),
            ("perf report --objdump=./x", Unknown),
            ("perf list", Allow),
            ("perf script -i p.data -F comm,ip", Allow),
            ("perf script -s x.py", Unknown),
            ("perf script record x git push -f origin main", Unknown),
            (
                "git bisect run --reset-when-found git push -f origin main",
                Deny,
            ),
            (
                "git bisect run --reset-when-found=old git diff --exit-code",
                Allow,
            ),
            ("uv run --directory api git push -f origin main", Deny),
            ("uv --directory api run git push -f origin main", Deny),
            ("uv -q --project api run git push -f origin main", Deny),
            ("uv --frob run git push -f origin main", Unknown),
            ("uv tool run ruff check", Unknown),
            ("uv tool -q run ruff check", Unknown),
            ("uv tool install ruff", Allow),
            ("uv pip install x", Allow),
            ("uv --directory api sync", Allow),
            ("uv --cache-dir c -q pip install x", Allow),
            ("uv --version", Allow),
            ("rg --pre ./to-text.sh --pre-glob '*.pdf' foo", Unknown),
            ("sort --compress-program=./z a", Unknown),
            ("sort --compress ./z a", Unknown),
            ("git pull -s custom origin feat", Unknown),
            ("git pull --upload-pack ./pack origin feat", Unknown),
            ("git fetch --upload-pack=./pack origin", Unknown),
            ("git clone -u ./pack URL", Unknown),
            ("git clone -c core.sshCommand=./ssh URL", Unknown),
            ("git ls-remote --exec=./pack origin", Unknown),
            ("git archive --remote=origin --exec=./pack HEAD", Unknown),
            ("git grep -O./pager foo", Unknown),
            ("dpkg --pre-invoke=./hook -i a.deb", Unknown),
            ("apt-cache -o Dir::Bin::methods=./m show jq", Unknown),
            ("git submodule", Allow),
            ("git submodule update --init --recursive", Allow),
            ("git bisect start HEAD v1", Allow),
            ("git bisect good", Allow),
            ("git pull --ff-only", Allow),
            ("git pull --rebase --autostash origin main", Allow),
            ("git pull -s ours origin main", Allow),
            ("git pull --rebase -Xtheirs origin main", Allow),
            ("git fetch --tags origin", Allow),
            ("git fetch --recurse-submodules --jobs 4", Allow),
            ("git clone URL DIR", Allow),
            ("git clone --recurse-submodules URL", Allow),
            ("git ls-remote --heads origin", Allow),
            ("git archive -o a.tar HEAD", Allow),
            ("git grep -n foo", Allow),
            ("git clone -bfeature ../project checkout", Allow),
            ("sort --files0-from=list", Allow),
            ("rg --mmap foo", Allow),
            ("dpkg -i a.deb", Allow),
            ("apt-cache search jq", Allow),
        ],
    )
}

/// A call a model gives up on still touches the paths its words name, as the same call of a
/// program without a model does (#417).
#[gtest]
fn a_call_a_model_gives_up_on_keeps_its_paths() -> Result<()> {
    let policy = indoc! {r#"
        [let]
        secrets = ["**/.env"]

        [fixture]
        paths = ["/w/.env", "/w/x.js"]

        [[rule]]
        access = ["read", "unknown"]
        when = "inside(secrets)"
        then = "ask"
    "#};
    assert_under(
        policy,
        &[
            ("someprog --env-file=.env x.js", Ask),
            ("node --env-file=.env x.js", Ask),
            ("perl -ne print .env", Ask),
            ("python3 -W ignore x.py .env", Ask),
            (r#"python3 -c "$code" .env"#, Ask),
            ("bash --posix x.sh .env", Ask),
            ("fish -c 'cat $argv' .env", Ask),
            ("sed --debug 's/a/b/' .env", Ask),
            ("xargs -L1 cat .env", Ask),
            ("find .env -frob -exec cat {} +", Ask),
            ("timeout --frob 5 cat .env", Ask),
            ("env -S 'cat -n' .env", Ask),
        ],
    )
}

/// git's and gh's commands that only read, `git worktree list`, `git merge-base`,
/// `gh release view` and others, are `read_only` and keep what a later push reads, while the forms
/// that write or run something are neither (#372, #402).
#[gtest]
fn git_reads_keep_the_repository() -> Result<()> {
    let policy = indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        paths = ["/w/a"]
        executables = ["/usr/bin/git", "/usr/bin/gh"]
        repositories = [
          { worktree = "/w", head = "refs/heads/feature", config = { "remote.origin.url" = "o" }, refs = ["refs/heads/feature", "refs/heads/main"] },
        ]

        [[rule]]
        command = "git push"
        when = "git.force"
        then = "ask"

        [[rule]]
        command = "*"
        when = "read_only"
        then = "allow"
    "#};
    let reads = [
        "git worktree list",
        "git worktree list --porcelain",
        "git check-ignore -v a",
        "git check-attr -a -- a",
        "git show-ref",
        "git show-ref --verify -q refs/heads/main",
        "git symbolic-ref HEAD",
        "git symbolic-ref --short -q HEAD",
        "git reflog -3",
        "git reflog show main",
        "git reflog show --grep-reflog=checkout -1 HEAD",
        "git diff-tree HEAD",
        "git diff-tree -r --name-only HEAD",
        "git cherry main",
        "git range-diff main~1 main feature",
        "git range-diff --no-notes --no-dual-color main~1 main feature",
        "git count-objects -v",
        "git merge-base main HEAD",
        "git merge-base --is-ancestor main HEAD",
        "git rev-list --count HEAD",
        "git rev-list --no-merges main..HEAD",
        "git describe --tags --always",
        "git blame README.md",
        "git blame -L 1,20 -w README.md",
        "git tag",
        "git tag -l",
        "git tag -l 'v*' --sort=-v:refname",
        "git tag --points-at HEAD",
        "git grep foo",
        "git grep -n -e foo -- '*.rs' src",
        "git shortlog -sn",
        "git ls-tree -r --name-only HEAD",
        "git cat-file -p HEAD",
        "git cat-file --batch-check",
        "git for-each-ref --format='%(refname:short) %(objectname)' refs/heads",
        "git stash list",
        "git stash show -p",
        "git --version",
        "git diff --no-ext-diff",
        "git show --format= --stat HEAD",
        "gh run watch 1",
        "gh release view v1",
        "gh release list -L 5",
        "gh repo list",
        "gh label list",
        "gh workflow list",
        "gh search issues foo --state open",
    ];
    for read in reads {
        assert_under(
            policy,
            &[
                (read, Allow),
                (&format!("{read}; git push origin feature"), Defer),
            ],
        )?;
    }
    // A form that writes is not `read_only`, and leaves the repository unknown.
    for write in [
        "git worktree add ../x",
        "git reflog expire --all",
        "git reflog delete HEAD@{1}",
        "git symbolic-ref HEAD refs/heads/main",
        "git symbolic-ref -d HEAD",
        "git symbolic-ref -- $names",
        "git diff-tree --output=x HEAD",
        "git range-diff --ext-diff main~1 main feature",
        "git tag v1",
        "git tag -d v1",
        "git tag -v v1",
        "git tag -l --format='%(signature)'",
        "git for-each-ref --format='%(signature:grade)'",
        "git for-each-ref --sort=signature",
        "git rev-list --format=%G? HEAD",
        "git shortlog --group=format:%GS",
        "git cat-file --textconv HEAD:a",
        "git cat-file --filters HEAD:a",
        "git grep -O foo",
        "git grep --textconv foo",
        "git diff --ext-diff",
        "git ls-remote --upload-pack=./x origin",
        "gh release view v1 --web",
    ] {
        let verdict =
            Policy::parse(policy)?.decide_example(&format!("{write}; git push origin feature"));
        expect_that!(
            verdict
                .reasons
                .iter()
                .any(|reason| reason.text.starts_with("could not rule out: ")),
            eq(true),
            "for {write:?}: {:?}",
            verdict.reasons
        );
    }
    // A dry run changes nothing, but it is a push.
    assert_under(
        policy,
        &[
            ("git push --dry-run; git push origin feature", Defer),
            (
                "git push -nu origin feature; git push origin feature",
                Defer,
            ),
            ("git push -u origin feature; git push origin feature", Ask),
        ],
    )
}

/// The branch `git branch --show-current` and `git rev-parse --abbrev-ref HEAD` print is the one
/// `HEAD` names, until a step may switch it (#403).
#[gtest]
fn the_current_branch_is_known_where_git_prints_it() -> Result<()> {
    let policy = |head: &str| {
        formatdoc! {r#"
            [settings]
            programs = ["/usr/bin/*"]

            [let]
            tagged = ["/w/v2"]

            [fixture]
            executables = ["/usr/bin/git", "/usr/bin/cat"]
            repositories = [
              {{ worktree = "/w", {head} config = {{ "remote.origin.url" = "o" }}, refs = ["refs/heads/feat", "refs/heads/main", "refs/heads/v2", "refs/tags/v2"] }},
            ]

            [[rule]]
            command = "git push"
            when = 'git.force || "refs/heads/main" in git.pushed'
            then = "deny"

            [[rule]]
            access = "read"
            when = "inside(tagged)"
            then = "deny"
        "#}
    };
    let at = |branch: &str| policy(&format!(r#"head = "refs/heads/{branch}","#));
    assert_under(
        &at("feat"),
        &[
            ("git push -u origin feat", Defer),
            (
                r#"git push -u origin "$(git branch --show-current)""#,
                Defer,
            ),
            (
                r#"git push -u origin "$(git rev-parse --abbrev-ref HEAD)""#,
                Defer,
            ),
            ("git push -u origin $(git branch --show-current)", Defer),
            (
                r#"b=$(git branch --show-current); git push -u origin "$b""#,
                Defer,
            ),
            (r#"git push -f origin "$(git branch --show-current)""#, Deny),
            (
                r#"git switch main; git push -u origin "$(git branch --show-current)""#,
                Ask,
            ),
            (
                r#"git push -u origin "$(git branch --show-current | cat)""#,
                Defer,
            ),
            (
                r#"git push -u origin "$(git -c x.y=z branch --show-current)""#,
                Ask,
            ),
            (r#"git push -u origin "$(git branch)""#, Ask),
        ],
    )?;
    assert_under(
        &at("main"),
        &[(r#"git push -u origin "$(git branch --show-current)""#, Deny)],
    )?;
    // A detached `HEAD` names no branch.
    assert_under(
        &policy(""),
        &[(r#"git push -u origin "$(git branch --show-current)""#, Ask)],
    )?;
    // A tag of the same name makes `git rev-parse` print `heads/v2`.
    assert_under(
        &at("v2"),
        &[(r#"cat "$(git rev-parse --abbrev-ref HEAD)""#, Unknown)],
    )
}

/// `git grep` reads the tracked files below the paths it names, so a rule on a file there holds
/// (#402).
#[gtest]
fn git_grep_reads_the_files_it_searches() -> Result<()> {
    assert_under(
        indoc! {r#"
            [settings]
            programs = ["/usr/bin/*"]

            [let]
            secrets = ["**/.env"]

            [fixture]
            paths = ["/w/src/a.rs", "/w/config/.env"]
            executables = ["/usr/bin/git"]

            [[rule]]
            command = "*"
            when = "read_only"
            then = "allow"

            [[rule]]
            access = "read"
            when = "inside(secrets)"
            then = "ask"
        "#},
        &[
            ("git grep foo -- src", Allow),
            ("git grep foo -- config/.env", Ask),
            ("git grep foo", Unknown),
            ("git grep foo config", Unknown),
            ("git grep foo -- '*.env'", Unknown),
            ("git grep foo -- ':/'", Unknown),
            ("git grep -e foo -e bar -- src", Allow),
            // Without a `--` before it, a word may be a revision, whose whole tree git searches.
            ("git grep foo HEAD", Unknown),
            ("git grep -- foo HEAD", Unknown),
            // Before one, it is a revision, and git searches no file.
            ("git grep foo HEAD --", Allow),
            ("git grep foo HEAD -- config/.env", Allow),
            ("git grep foo $words -- config/.env", Unknown),
            // An exclusion only narrows the search.
            ("git grep foo -- src ':!*.lock' ':(exclude)src/b'", Allow),
            ("git grep foo -- ':!vendor'", Unknown),
            ("cd src; git grep foo -- '/w/config/*'", Unknown),
        ],
    )
}

/// Returns a `cat` of a here-document with a delimiter as it is written.
fn here_document(delimiter: &str, body: &str) -> String {
    formatdoc! {"
        cat <<{delimiter}
        {body}
        END"}
}

/// The text of a message counts toward no bound on how deeply code nests, in quotes or in a
/// here-document, so a long one keeps the call readable, while code that does nest that deep, in a
/// `bash -c` string too, stays opaque (#376, #399).
#[gtest]
fn quoted_text_nests_nothing() -> Result<()> {
    let policy = indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/git", "/usr/bin/bash", "/usr/bin/cat"]

        [[rule]]
        command = "git clean"
        then = "deny"

        [[rule]]
        command = ["git commit", "cat"]
        then = "allow"

        [[rule]]
        command = "git commit"
        when = 'flag("--no-verify") || git.message.matches("^WIP")'
        then = "deny"
    "#};
    let message = "(x) ".repeat(65);
    let notes = "- see [the notes](docs/n1.md) if `it` fails for you!\n".repeat(70);
    let commit = |subject: &str, after: &str| {
        formatdoc! {r#"
            git commit -m "$(cat <<'END'
            {subject}
            {notes}END
            {after})""#}
    };
    let nested = format!("{}git clean -fd{}", "( ".repeat(65), " )".repeat(65));
    // Files whose first line looks like the name of an array's element, or starts with a bracket.
    let settings = formatdoc! {"
        [settings]
        {notes}"};
    let script = formatdoc! {"
        items[0] = 1
        {notes}"};
    assert_under(
        policy,
        &[
            (&format!("git commit -m '{message}'"), Allow),
            (&format!("git clean -fd; git commit -m '{message}'"), Deny),
            (
                &format!(r#"git clean -fd; git commit -m "{message}""#),
                Deny,
            ),
            (
                &commit("fix ${x}, ${user.name} and ${{ matrix.os }}", ""),
                Allow,
            ),
            (&commit(r#"fix { "a": 1 }"#, ""), Allow),
            (&commit("WIP", ""), Deny),
            (&format!("git clean -fd && {}", commit("fix", "")), Deny),
            (&here_document("'END'", &notes), Allow),
            (&here_document("'END'", &script), Allow),
            (
                &format!("git clean -fd && {}", here_document("'END'", &settings)),
                Deny,
            ),
            (
                &here_document("END", &format!("${{x}} {}", notes.replace('`', ""))),
                Allow,
            ),
            (&format!("bash -c '{nested}'"), Unknown),
            (&commit("fix", &nested), Unknown),
        ],
    )
}

/// git prints history without opening the files its words name, so a rule on reading a file holds
/// only for a command that may open it, and may hold for one that prints what is staged (#445).
#[gtest]
fn history_reads_no_file_it_names() -> Result<()> {
    let policy = indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        paths = ["/w/.env", "/w/app/.env"]
        executables = ["/usr/bin/git"]

        [let]
        env_files = ["**/.env"]

        [[rule]]
        command = "*"
        when = "read_only"
        then = "allow"

        [[rule]]
        access = ["read", "unknown"]
        when = "inside(env_files)"
        then = "ask"
    "#};
    assert_under(
        policy,
        &[
            ("git log --oneline -- .env", Allow),
            ("git log -p --follow .env", Allow),
            ("git show HEAD -- .env", Allow),
            ("git show HEAD:app/.env", Allow),
            ("git cat-file -p HEAD:app/.env", Allow),
            ("git reflog show -- .env", Allow),
            ("git diff-tree -p HEAD -- .env", Allow),
            ("git range-diff main~1 main feature -- .env", Allow),
            ("git check-ignore -v .env", Allow),
            ("git diff -- .env", Ask),
            ("git diff HEAD -- .env", Ask),
            ("git status --short .env", Ask),
            ("git show :.env", Unknown),
            ("git show :2:app/.env", Unknown),
            ("git cat-file -p :.env", Unknown),
            ("echo :.env | git cat-file --batch", Defer),
            (r#"git show ":$file""#, Unknown),
            ("git diff :2:.env :3:.env", Unknown),
            // Words that leave out a path, and paths after `--`, name no staged file.
            ("git show HEAD -- ':!app/.env'", Allow),
            ("git diff HEAD ':!package-lock.json'", Allow),
            (r#"git show HEAD -- "$file""#, Allow),
            // What an unread word names, or an option not known to only read does, stays unknown.
            (r#"git show "$object""#, Unknown),
            ("git show --format=%GS HEAD -- .env", Ask),
            ("git blame .env", Ask),
            ("git blame ^HEAD~3 -- .env", Ask),
            ("git blame HEAD -- .env", Allow),
        ],
    )
}

/// zsh reads `:` after `$name` as text unless a character that starts a modifier follows it (#468).
#[gtest]
fn a_colon_after_a_variable_is_text_where_it_starts_no_modifier() -> Result<()> {
    let policy = indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/git"]

        [let]
        env_files = ["**/.env"]

        [[rule]]
        command = "*"
        when = "read_only"
        then = "allow"

        [[rule]]
        access = ["read", "unknown"]
        when = "inside(env_files)"
        then = "ask"
    "#};
    assert_under(
        policy,
        &[
            (r#"rev=HEAD; file=src/lib.rs; git show "$rev:$file""#, Allow),
            ("rev=HEAD; file=src/lib.rs; git show $rev:$file", Allow),
            (r#"rev=HEAD; git show "$rev:README.md""#, Allow),
            (r#"rev=HEAD; git show "$rev:.github/lint.yaml""#, Allow),
            (r#"rev=HEAD; git show "$rev:docs/index.md""#, Allow),
            (
                r#"show() { git show "$1:$2"; }; show HEAD src/lib.rs"#,
                Allow,
            ),
            (r#"rev=HEAD; git show "${rev}:src/lib.rs""#, Allow),
            // `$rev:s…` substitutes, and `$rev:c…` looks a command up.
            (r#"rev=HEAD; git show "$rev:src/lib.rs""#, Unknown),
            (r#"rev=HEAD; git show "$rev:crates/x.rs""#, Unknown),
            (r#"rev=HEAD; git show "$rev[1]""#, Unknown),
        ],
    )
}

/// The walk reads what a word runs however many alternatives its braces make, and gives brush's
/// word grammar no text that nests past the bound, also where a brace sequence or an array
/// element moves a quote (#376, #407) or in a here-document whose expansions run (#398).
#[gtest]
fn words_are_read_within_the_bound() -> Result<()> {
    let policy = indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/git", "/usr/bin/cat"]

        [[rule]]
        command = "git clean"
        then = "deny"

        [[rule]]
        command = ["echo", "cat"]
        then = "allow"
    "#};
    let arithmetic = format!("$(({}1{}))", "(".repeat(70), ")".repeat(70));
    let subscripts = format!("$(({}1{}))", "a[".repeat(70), "]".repeat(70));
    let defaults = format!("{}1{}", "${x:-".repeat(70), "}".repeat(70));
    let braces = format!("{}{}", "{a,".repeat(70), "}".repeat(70));
    assert_under(
        policy,
        &[
            ("echo {1..10}$(git clean -fd)", Deny),
            ("echo {1..100}$(git clean -fd)", Deny),
            ("echo {1..100}-{a,b}`git clean -fd`", Deny),
            ("echo {a,b}{1..60}$(git clean -fd)", Deny),
            ("echo {1..100}", Allow),
            ("echo {1..100}'$(git clean -fd)'", Allow),
            (&format!("echo '{arithmetic}'"), Allow),
            (&format!("echo {{Z..a}}'{arithmetic}'"), Unknown),
            (&format!("a=(['x]={arithmetic}'); echo"), Unknown),
            (&format!(r#"a=(["x]={braces}"); echo"#), Unknown),
            (&format!("echo {arithmetic}"), Unknown),
            (&format!("echo {subscripts}"), Unknown),
            (&format!(r#"echo "{defaults}""#), Unknown),
            (&here_document("END", &arithmetic), Unknown),
            (&here_document("END", &subscripts), Unknown),
            (&here_document("END", &defaults), Unknown),
            (
                &here_document("'END'", &format!("{arithmetic}{defaults}")),
                Allow,
            ),
        ],
    )
}

/// A command's assignments are set from left to right, each seeing the ones before it, while its
/// words and redirections see none of them (#406).
#[gtest]
fn assignments_see_the_ones_before_them() -> Result<()> {
    let policy = indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]
        plain_variables = ["D", "F"]

        [fixture]
        paths = ["/w/src/a.txt", "/w/keys/a.txt"]
        executables = ["/usr/bin/cat"]

        [let]
        keys = ["/w/keys/**"]

        [[rule]]
        command = "*"
        when = "read_only"
        then = "allow"

        [[rule]]
        access = ["read", "write"]
        when = "inside(keys)"
        then = "ask"
    "#};
    assert_under(
        policy,
        &[
            ("D=src F=$D/a.txt; cat $F", Allow),
            ("D=keys F=$D/a.txt; cat $F", Ask),
            ("D=src; D=keys F=$D/a.txt; cat $F", Ask),
            ("D=keys; D=src F=$D/a.txt; cat $F", Allow),
            ("D=sr D+=c F=$D/a.txt; cat $F", Allow),
            ("D=keys F=$(cat $D/a.txt); cat src/a.txt", Ask),
            // The command's own words and redirections see the values from before it.
            ("D=src; D=keys cat $D/a.txt", Allow),
            ("D=keys; D=src cat $D/a.txt", Ask),
            ("D=keys; D=src cat src/a.txt > $D/b.txt", Ask),
            // Only the command gets them: the shell keeps its own.
            ("D=src; D=keys cat src/a.txt; cat $D/a.txt", Allow),
            ("D=keys; D=src cat src/a.txt; cat $D/a.txt", Ask),
            // A variable a later expansion sets is no longer the shell's old one.
            (
                "D=src; D= F=${D:=keys} cat src/a.txt; cat $D/a.txt",
                Unknown,
            ),
        ],
    )
}

/// A reading that runs nothing, as zsh's does where a glob matches no file, leaves the answer to
/// the others, and one that a rule or an unread step holds back does not (#374).
#[gtest]
fn a_reading_that_runs_nothing_leaves_the_answer() -> Result<()> {
    let policy = indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        paths = ["/w/src/main.c", "/w/notes.txt"]
        executables = [
          "/usr/bin/cat", "/usr/bin/env", "/usr/bin/git", "/usr/bin/grep", "/usr/bin/ls",
          "/usr/bin/rm",
        ]

        [[rule]]
        command = "*"
        when = "read_only"
        then = "allow"

        [[rule]]
        command = "rm"
        then = "deny"

        [[rule]]
        command = ["echo", "exit"]
        then = "allow"

        [[rule]]
        access = ["read", "write"]
        when = "inside(guarded)"
        then = "ask"

        [let]
        guarded = ["/w/out.txt", "/w/notes.txt secret"]
    "#};
    assert_under(
        policy,
        &[
            ("grep -rn --include='*.rs' foo src", Allow),
            ("grep -rn --include=*.rs foo src", Allow),
            ("ls *.nomatch", Allow),
            ("cat notes.txt; ls *.nomatch", Allow),
            ("command -v git", Allow),
            ("command -V git", Allow),
            ("command -v git && cat notes.txt", Allow),
            // The reading that runs something decides, whatever it answers.
            ("cd /tmp; rm -rf *.nomatch", Deny),
            ("rm *.nomatch", Deny),
            ("git push *.nomatch", Defer),
            // The rules on writes judge a redirection, as they do with the glob in quotes.
            ("ls *.nomatch > out.txt", Ask),
            ("ls '*.nomatch' > notes.txt", Allow),
            ("ls *.nomatch > notes.txt", Allow),
            ("> notes.txt", Defer),
            // An opaque step in one reading counts, as zsh's options decide `command echo`.
            ("command echo ready", Unknown),
            // A variable the lookup reads keeps it from an allow.
            ("PATH=/opt/tools command -v git", Defer),
            ("grep -rn --include=*.rs foo src > notes.txt", Allow),
            ("echo *.nomatch > notes.txt", Allow),
            // zsh goes on after a program's glob, and reads the unquoted `$f` as one name.
            ("f='notes.txt secret'; ls *.nomatch; cat $f", Ask),
            ("f='notes.txt secret'; command ls *.nomatch; cat $f", Ask),
            ("f='notes.txt secret'; env ls *.nomatch; cat $f", Ask),
            ("f='notes.txt secret'; echo *.nomatch | cat; cat $f", Ask),
            ("ls *.nomatch || rm notes.txt", Deny),
            // It ends the shell after a builtin's, a function's and `exec`'s.
            ("f='notes.txt secret'; echo *.nomatch; cat $f", Allow),
            (
                "f='notes.txt secret'; g() { ls; }; g *.nomatch; cat $f",
                Allow,
            ),
            ("f='notes.txt secret'; exec ls *.nomatch; cat $f", Allow),
            ("(echo *.nomatch; exit 0) || cat 'notes.txt secret'", Ask),
            // Where every reading runs nothing, or only wrappers, nothing is allowed.
            ("X=1", Defer),
            ("env", Defer),
        ],
    )
}

/// Allow needs every execution allowed and nothing opaque; wrappers need no allow of their own.
#[gtest]
fn allow_needs_the_whole_call() -> Result<()> {
    assert_decisions(&[
        ("ls -la", Allow),
        ("timeout 5 ls", Allow),
        ("ls && git status", Allow),
        ("ls | wc -l", Defer),
        // A file named `ls` is not the program.
        ("./ls", Defer),
        ("ls; $x", Unknown),
        ("ls > ../x", Ask),
        // A program found elsewhere through `PATH`, or not found, is not the trusted one, and
        // the changed `PATH` reaches what the program runs.
        ("PATH=/w ls", Unknown),
        ("PATH=/w; ls", Unknown),
    ])?;
    Ok(())
}

/// A filesystem that holds only `/w/.env`, for requests outside the example context.
struct OneFile;

impl Filesystem for OneFile {
    fn entry(&self, path: &AbsPath) -> Option<Entry> {
        Some(match path.as_str() {
            "/" | "/w" | "/usr" | "/usr/bin" => Entry::Directory,
            "/w/.env" => Entry::File {
                executable: Truth::No,
            },
            "/usr/bin/ls" => Entry::File {
                executable: Truth::Yes,
            },
            _ => Entry::Missing,
        })
    }

    fn list(&self, path: &AbsPath, _limit: usize) -> Option<Vec<String>> {
        Some(match path.as_str() {
            "/" => vec!["w".to_owned(), "usr".to_owned()],
            "/w" => vec![".env".to_owned()],
            "/usr" => vec!["bin".to_owned()],
            "/usr/bin" => vec!["ls".to_owned()],
            _ => Vec::new(),
        })
    }
}

/// A context that reports `PATH` and leaves `CDPATH` unknown.
fn context() -> Context {
    Context {
        cwd: "/w".to_owned(),
        workspace: vec!["/w".to_owned()],
        tmp: vec!["/tmp".to_owned()],
        environment: [("HOME", "/h"), ("PATH", "/usr/bin")]
            .into_iter()
            .map(|(name, value)| (name.to_owned(), Some(value.to_owned())))
            .collect(),
        exported: ["HOME", "PATH"].into_iter().map(str::to_owned).collect(),
        functions: BTreeSet::new(),
        aliases: BTreeSet::new(),
    }
}

/// [`OneFile`] with three directories in `/w`: `open`, which the user may search, `locked`,
/// which the user may not, and `maybe`, which the filesystem cannot tell about; and `link`, a
/// link to `open`. `/dev/null` is a device.
struct Searchable;

impl Filesystem for Searchable {
    fn entry(&self, path: &AbsPath) -> Option<Entry> {
        match path.as_str() {
            "/w/open" | "/w/locked" | "/w/maybe" | "/dev" => Some(Entry::Directory),
            "/w/link" => Some(Entry::Symlink("/w/open".to_owned())),
            "/dev/null" => Some(Entry::Device),
            _ => OneFile.entry(path),
        }
    }

    fn list(&self, path: &AbsPath, limit: usize) -> Option<Vec<String>> {
        OneFile.list(path, limit)
    }

    fn searchable(&self, path: &AbsPath) -> Truth {
        match path.as_str() {
            "/w/open" => Truth::Yes,
            "/w/locked" => Truth::No,
            _ => Truth::Unknown,
        }
    }
}

/// `cd` surely works into a directory the user may search, by a plain name. Otherwise it may do
/// either: into a directory the filesystem cannot tell about or calls unsearchable, which a
/// shell may still enter another way, through `..`, `-P` or a link, which the shells look up
/// their own ways, or where a redirection or a restricted shell can fail it.
#[gtest]
fn cd_works_into_a_searchable_directory() -> Result<()> {
    // The context leaves `CDPATH` unknown, which may lead a relative name anywhere.
    for (command, expected) in [
        ("cd /w/open || rm -rf /", Defer),
        ("cd /w/locked && rm -rf /", Deny),
        ("cd /w/maybe && rm -rf /", Deny),
        ("cd /w/maybe || rm -rf /", Deny),
        ("cd /w/open/../open || rm -rf /", Deny),
        ("cd /w/link || rm -rf /", Deny),
        ("cd -P /w/open || rm -rf /", Deny),
        ("ls; cd /w/open || rm -rf /", Defer),
        ("cd /w/open < /nowhere || rm -rf /", Deny),
        ("{ cd /w/open; } < /nowhere || rm -rf /", Deny),
        // From /w, `../x` is outside the workspace.
        ("{ cd /w/open; false; } < /nowhere || rm -rf ../x", Ask),
        ("f() { cd /w/open; } < /nowhere; f || rm -rf /", Deny),
        ("set -r; cd /w/open || rm -rf /", Unknown),
    ] {
        let request = Request {
            action: shell(command, &[Dialect::Bash]),
            context: context(),
        };
        let decided = outcome(&hellnah_engine::decide(&policy()?, &request, &Searchable));
        expect_that!(decided, eq(expected), "{command}");
    }
    Ok(())
}

fn decide(action: Action) -> Result<Expect> {
    let request = Request {
        action,
        context: context(),
    };
    Ok(outcome(&hellnah_engine::decide(
        &policy()?,
        &request,
        &OneFile,
    )))
}

fn shell(command: &str, shells: &[Dialect]) -> Action {
    Action::Shell {
        command: command.to_owned(),
        shells: shells.to_vec(),
    }
}

/// A login or interactive shell's startup files are opaque, while its code still decides.
#[gtest]
fn login_shells_run_opaque_startup_files() -> Result<()> {
    for (command, expected) in [
        ("bash -lc ls", Unknown),
        ("bash -ic ls", Unknown),
        ("bash --login -c ls", Unknown),
        ("bash -c ls", Defer),
        ("bash -lc 'git push --force'", Deny),
    ] {
        expect_that!(
            decide(shell(command, &[Dialect::Bash]))?,
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// `sh` is bash on some systems, which expands braces as `sh` too (#472).
#[gtest]
fn sh_expands_braces() -> Result<()> {
    let policy = indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        paths = ["/w/notes.txt"]
        executables = ["/usr/bin/cat", "/usr/bin/find", "/usr/bin/sh"]

        [let]
        secrets = ["**/.env"]

        [[rule]]
        command = ["cat", "find", "sh"]
        then = "allow"

        [[rule]]
        access = "read"
        when = "inside(secrets)"
        then = "ask"
    "#};
    assert_under(
        policy,
        &[
            ("sh -c 'cat {.env,notes.txt}'", Ask),
            (r"find . -name x -exec sh -c 'cat {.env,a}' \;", Ask),
            (r#"sh -c 'for f in {.env,a}; do cat "$f"; done'"#, Ask),
            (r#"sh -c 'for f in {a,b}.txt; do cat "$f"; done'"#, Allow),
            ("sh -c 'cat {a,b} {c,d} {e,f} {g,h} {i,j}'", Allow),
            (r#"sh -c 'cat "{.env,notes.txt}"'"#, Allow),
        ],
    )
}

/// A shell that runs code written out in the command only wraps the commands in it (#469).
#[gtest]
fn a_shell_needs_no_allow_for_code_it_is_given() -> Result<()> {
    let policy = indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        paths = ["/w/notes.txt", "/w/script.sh"]
        executables = ["/usr/bin/bash", "/usr/bin/cat", "/usr/bin/head", "/usr/bin/sh", "/usr/bin/timeout", "/usr/bin/zsh"]

        [let]
        secrets = ["**/.env"]

        [[rule]]
        command = "*"
        when = "read_only"
        then = "allow"

        [[rule]]
        access = "read"
        when = "inside(secrets)"
        then = "ask"
    "#};
    assert_under(
        policy,
        &[
            ("bash -c 'cat notes.txt | head -5'", Allow),
            ("sh -c 'cat notes.txt'", Allow),
            ("zsh -c pwd", Allow),
            ("timeout 12 bash -c 'cat notes.txt; pwd'", Allow),
            (r#"bash -c 'cat "$1"' _ notes.txt"#, Allow),
            (
                indoc! {"
                    bash <<'EOF'
                    cat notes.txt
                    EOF
                "},
                Allow,
            ),
            // The commands in the code get their own rules.
            ("bash -c 'cat .env'", Ask),
            ("bash -c 'cat notes.txt; make'", Defer),
            // A script is a program of its own, and code nobody can read stays unknown.
            ("bash script.sh", Defer),
            (r#"bash -c "$code""#, Unknown),
            ("cat script.sh | bash", Unknown),
            ("bash -lc 'cat notes.txt'", Unknown),
            // The shell itself may run more than its code.
            ("BASH_ENV=env.sh bash -c 'cat notes.txt'", Unknown),
            (
                "cat() { make; }; export -f cat; bash -c 'cat notes.txt'",
                Unknown,
            ),
            ("./bash -c 'cat notes.txt'", Defer),
        ],
    )
}

/// A POSIX shell, as `sh` is, exits when a special builtin's redirection fails, so a step
/// after `exec PROGRAM` never runs there, while bash goes on.
#[gtest]
fn a_failed_special_builtin_redirection_ends_sh() -> Result<()> {
    let policy = policy()?;
    let decide = |command: &str, dialect: Dialect| {
        let request = Request {
            action: shell(command, &[dialect]),
            context: context(),
        };
        outcome(&hellnah_engine::decide(&policy, &request, &OneFile))
    };
    for (dialect, command, expected) in [
        (
            Dialect::Sh,
            "exec ls < missing.txt; git push --force",
            Allow,
        ),
        (
            Dialect::Bash,
            "exec ls < missing.txt; git push --force",
            Deny,
        ),
        (
            Dialect::Zsh,
            "exec ls < missing.txt; git push --force",
            Deny,
        ),
        // Where the redirection cannot fail, `:` goes on, and `command` takes the builtin's
        // special properties away.
        (Dialect::Sh, ": > /dev/null; git push --force", Deny),
        // A pipeline's last stage may run in a child, where ending it ends only the child.
        (Dialect::Sh, "ls | { ls; : > missing/x; }; ls", Defer),
        (
            Dialect::Sh,
            "ls | { ls; : > missing/x; }; git push --force",
            Deny,
        ),
        (
            Dialect::Sh,
            "command exec ls < missing.txt; git push --force",
            Deny,
        ),
    ] {
        expect_that!(
            decide(command, dialect.clone()),
            eq(expected),
            "for {command:?} in {dialect:?}"
        );
    }
    Ok(())
}

/// A variable the command does not export reaches no program, unless the shell reads it for
/// itself, as bash reads `BASH_ENV`, sh `ENV` and zsh `STTY`, or `set -a` exports it.
#[gtest]
fn upper_case_variables_stay_in_the_shell() -> Result<()> {
    let policy = policy()?;
    let decide = |command: &str, dialect: Dialect| {
        let request = Request {
            action: shell(command, &[dialect]),
            context: context(),
        };
        outcome(&hellnah_engine::decide(&policy, &request, &OneFile))
    };
    for (dialect, special) in [
        (Dialect::Bash, "BASH_ENV"),
        (Dialect::Sh, "ENV"),
        (Dialect::Zsh, "STTY"),
    ] {
        for (command, expected) in [
            ("S=/tmp/x; ls".to_owned(), Allow),
            ("OUT=/tmp/x && ls".to_owned(), Allow),
            ("PSQL_HOST=db HISTORY_FILE=h; ls".to_owned(), Allow),
            ("export S=/tmp/x; ls".to_owned(), Unknown),
            ("set -a; S=x; ls".to_owned(), Unknown),
            ("PS4='$(id)'; set -x; ls".to_owned(), Unknown),
            (format!("{special}=/tmp/x; ls"), Unknown),
        ] {
            expect_that!(
                decide(&command, dialect.clone()),
                eq(expected),
                "for {command:?} in {dialect:?}"
            );
        }
    }
    // A match sets the variables it reports in, whatever the command assigned before.
    expect_that!(decide("[[ $v =~ ^v ]] && ls", Dialect::Bash), eq(Allow));
    expect_that!(
        decide(r#"MATCH=build; rm -rf "$MATCH""#, Dialect::Zsh),
        eq(Defer)
    );
    expect_that!(
        decide(
            r#"MATCH=build; [[ b =~ . ]]; rm -rf "$MATCH""#,
            Dialect::Zsh
        ),
        eq(Unknown)
    );
    // bash never sets it.
    expect_that!(
        decide(
            r#"MATCH=build; [[ $MATCH =~ . ]] && rm -rf "$MATCH""#,
            Dialect::Bash
        ),
        eq(Defer)
    );
    Ok(())
}

/// An option that names the file or directory a command writes gives it a write there: the
/// `--output` of the diff family, `git format-patch -o` and the `--dir` and `--output` of gh's
/// downloads.
#[gtest]
fn options_that_name_an_output_write_it() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [let]
        git_dirs = ["**/.git", "**/.git/**"]

        [fixture]
        executables = ["/usr/bin/git", "/usr/bin/gh"]
        paths = ["/w/.git/HEAD"]

        [[rule]]
        command = [
            "git diff",
            "git log",
            "git show",
            "git format-patch",
            "gh release download",
            "gh run download",
        ]
        then = "allow"

        [[rule]]
        access = ["write", "delete"]
        when = "outside(workspace, tmp)"
        then = "ask"

        [[rule]]
        access = ["write", "delete"]
        when = "inside(git_dirs)"
        then = "ask"
    "#})?;
    assert_decisions_under(
        &policy,
        &[
            (r#"git diff --output="$HOME/review.patch" HEAD"#, Ask),
            ("git diff --output ~/review.patch", Ask),
            ("git log -p --output=../log.patch", Ask),
            ("git diff --output=review.patch HEAD", Allow),
            (
                r#"git show --format='%h %s' --output="$HOME/review.patch" HEAD"#,
                Ask,
            ),
            (r#"git diff --output="$x" HEAD"#, Unknown),
            ("git format-patch -o ~/patches HEAD~1", Ask),
            ("git format-patch --output-directory=patches -3", Allow),
            // git writes the patches into the directory, not into `.git` below it.
            ("git format-patch -o . -1", Allow),
            (r#"git format-patch -o "$dir" -1"#, Unknown),
            ("git format-patch --binary -p -o ~/patches -1", Ask),
            // `--stdout` prints the patches, and `-s` signs them off.
            ("git format-patch --stdout -s -1", Allow),
            (r#"gh release download v1.0.0 --dir "$HOME/Downloads""#, Ask),
            ("gh release download v1.0.0 -O ~/app.zip", Ask),
            ("gh release download v1.0.0 -O - -p app.zip", Allow),
            (r#"gh release download v1.0.0 -D "$dir""#, Unknown),
            ("gh run download 123 --dir ~/artifacts", Ask),
            ("gh run download 123 -D artifacts -n dist", Allow),
            // gh may write anywhere below the directory, under names GitHub gives.
            ("gh release download v1.0.0 -D .git -p app.zip", Ask),
            ("gh release download v1.0.0 -D . -p app.zip", Unknown),
            // With `--output`, gh writes only there.
            ("gh release download v1.0.0 -D . -O - -p app.zip", Allow),
        ],
    );
    // A command that writes a file does not only read.
    let read_only = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/git", "/usr/bin/gh"]

        [[rule]]
        command = "*"
        when = "read_only"
        then = "allow"
    "#})?;
    for command in [
        "git diff --output=review.patch HEAD",
        "git format-patch -o patches -1",
        "gh release download v1.0.0 -D artifacts",
        "gh run download 123 -D artifacts",
    ] {
        expect_that!(
            outcome(&read_only.decide_example(command)),
            not(eq(Allow)),
            "for {command:?}"
        );
    }
    Ok(())
}

/// Each precommand modifier sets how the name after it is looked up, and a name whose lookup
/// zsh's options decide, or that may be a builtin a module adds, is left to the harness.
#[gtest]
fn modifiers_set_the_next_lookup() -> Result<()> {
    let policy = policy()?;
    let decide = |command: &str, dialect: Dialect| {
        let request = Request {
            action: shell(command, &[dialect]),
            context: context(),
        };
        outcome(&hellnah_engine::decide(&policy, &request, &OneFile))
    };
    for (dialect, command, expected) in [
        (Dialect::Bash, "builtin exec git push --force", Deny),
        (Dialect::Bash, "builtin command git push --force", Deny),
        (Dialect::Bash, "builtin /usr/bin/git push --force", Unknown),
        (Dialect::Bash, "exec git push --force", Deny),
        (Dialect::Zsh, "command git push --force", Deny),
        (Dialect::Zsh, "command cd /w", Unknown),
        (
            Dialect::Zsh,
            "f() { git push --force; }; command noglob f",
            Unknown,
        ),
        (Dialect::Zsh, "f() { git push --force; }; exec f", Unknown),
        (Dialect::Zsh, "builtin exec git push --force", Deny),
        (Dialect::Sh, "builtin cd /w", Unknown),
        // zsh looks up `--` as the builtin's name, and a `noglob` after another modifier comes
        // after the walk expanded the words.
        (Dialect::Zsh, "builtin -- eval 'git push --force'", Unknown),
        (
            Dialect::Zsh,
            "f() { git push --force; }; builtin noglob f",
            Unknown,
        ),
    ] {
        expect_that!(
            decide(command, dialect.clone()),
            eq(expected),
            "for {command:?} in {dialect:?}"
        );
    }
    // A hook from the shell's start that can run between commands leaves nothing known, one
    // that runs as the shell exits leaves a definite deny, and `precmd` never runs.
    for (hook, command, expected) in [
        ("chpwd", "git status", Unknown),
        // A failed `cd` skips the push, so even a deny would claim too much.
        ("chpwd", "cd /w/.env && git push --force", Unknown),
        ("zshexit", "git push --force", Deny),
        ("zshexit", "git status", Unknown),
        ("precmd", "git status", Defer),
    ] {
        let request = Request {
            action: shell(command, &[Dialect::Zsh]),
            context: Context {
                functions: [hook.to_owned()].into(),
                ..context()
            },
        };
        expect_that!(
            outcome(&hellnah_engine::decide(&policy, &request, &OneFile)),
            eq(expected),
            "for {hook} with {command:?}"
        );
    }
    Ok(())
}

/// The walk goes on in a shell only where the shell does: `exec` with a command replaces it and
/// `exit` ends it, while after a step the walk cannot follow, the commands after it are left to
/// the harness. A child process ends only itself, with the status it ends with.
#[gtest]
fn walk_ends_where_the_shell_does() -> Result<()> {
    let policy = policy()?;
    let decide = |command: &str, dialect: Dialect| {
        let request = Request {
            action: shell(command, &[dialect]),
            context: context(),
        };
        outcome(&hellnah_engine::decide(&policy, &request, &OneFile))
    };
    let both = [
        ("exec git status; git push --force", Defer),
        ("exec ls; git push --force", Allow),
        // A redirection that fails keeps `exec` from running, and bash goes on to the push.
        ("exec ls </missing; git push --force", Deny),
        ("exec git push --force", Deny),
        ("(exec true); git push --force", Deny),
        // Without a command, `exec` only applies its redirections to the shell.
        ("exec >log; git push --force", Deny),
        ("exec -a x git status", Unknown),
        ("exit; git push --force", Defer),
        ("f() { exit 1; }; f; git push --force", Defer),
        ("(exit); git push --force", Deny),
        // `exit 0` ends the subshell with success, so the read after `||` never runs.
        (r#"(exit 0; eval "$x") || : </w/.env"#, Defer),
        ("(exit 1) || : </w/.env", Ask),
        // dash fails an `exit` beyond 255, while bash exits, so the status is unknown.
        ("(exit 2147483648) || git push --force", Unknown),
        // A child the walk stopped following gives neither `&&` nor `||` its status, while
        // the command after `;` runs either way.
        (r#"(eval "$x") || git push --force"#, Unknown),
        ("(for (( ; ; )); do :; done) || git push --force", Unknown),
        (r#"if (eval "$x"); then git push --force; fi"#, Unknown),
        (r#"(eval "$x"); git push --force"#, Deny),
        (
            r#"dst=/var/marker; (eval "$x") && dst=/tmp/marker || dst=/tmp/marker; : > "$dst""#,
            Unknown,
        ),
        // A loop's list expands in full before its body, which `exec` ends.
        (
            r#"for i in "$x" "$(git push --force)"; do exec ls; done; ls"#,
            Deny,
        ),
        ("for i in $x; do exec ls; git push --force; done", Allow),
        // A loop whose body never runs succeeds, and one without an end has nothing after it.
        (
            "while false; do : > /var/marker; done || : > /var/marker",
            Defer,
        ),
        ("while true; do ls; done; : > /var/marker", Defer),
        ("while true; do ls && break; done; : > /var/marker", Ask),
        ("for (( ; 0; )); do : > /var/marker; done", Unknown),
        (
            // More words than the walk counts may be any number of them, none included.
            r#"dst=/var/marker; for i in {1..33}; do dst=/tmp/marker; done; : > "$dst""#,
            Ask,
        ),
        // The opaque step may have made `.env` a directory, or never reach the `cd`.
        (r#"eval "$x"; cd "$PWD/.env" && git push --force"#, Unknown),
        ("source ./x; git push --force", Unknown),
    ]
    .map(|(command, expected)| {
        [
            (Dialect::Bash, command, expected),
            (Dialect::Zsh, command, expected),
        ]
    });
    // bash runs the last stage of a pipeline in a subshell, unless `lastpipe`, which it may
    // inherit, runs it in the shell itself, and `sh` may be bash, so the walk goes on both from the
    // shell as it was and as the stage leaves it.
    let last_stage = [
        (": | ls; git push --force", Deny),
        (": | cd /; ls > marker", Ask),
        (": | cd /; ls > /var/marker", Ask),
        ("ls | exec ls; git push --force", Deny),
        ("x=ls; : | x='git clean'; $x -fd", Deny),
        ("x='git clean'; : | x=ls; $x -fd", Deny),
    ]
    .map(|(command, expected)| {
        [
            (Dialect::Bash, command, expected),
            (Dialect::Sh, command, expected),
        ]
    });
    let bash = [
        (
            Dialect::Bash,
            r#"shopt -s lastpipe; : | { exit 0; eval "$x"; }; : </w/.env"#,
            Unknown,
        ),
        // With `execfail`, a failed `exec` leaves the shell running.
        (
            Dialect::Bash,
            "shopt -s execfail; exec ls; git push --force",
            Unknown,
        ),
    ];
    let zsh = [
        // zsh runs the last stage of a pipeline in the shell itself.
        (Dialect::Zsh, "ls | exec ls; git push --force", Allow),
        // zsh runs an `exec`'d builtin and then exits, so nothing writes `/marker`.
        (Dialect::Zsh, "exec cd /; : > /marker", Unknown),
        (
            Dialect::Zsh,
            r#"builtin -- :; cd "$PWD/.env" && git push --force"#,
            Unknown,
        ),
    ];
    for (dialect, command, expected) in both
        .into_iter()
        .chain(last_stage)
        .flatten()
        .chain(bash)
        .chain(zsh)
    {
        expect_that!(
            decide(command, dialect.clone()),
            eq(expected),
            "for {command:?} in {dialect:?}"
        );
    }
    Ok(())
}

/// `--receive-pack`, abbreviated too, names a program a push runs, which leaves an allowed push
/// to the harness.
#[gtest]
fn receive_pack_runs_a_program() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [let]

        [fixture]
        executables = ["/usr/bin/git"]

        [[rule]]
        command = "git push"
        then = "allow"
    "#})?;
    for (command, expected) in [
        ("git push origin HEAD:refs/heads/x", Allow),
        ("git push --receive-p x origin HEAD:refs/heads/x", Unknown),
        // Pushing submodules runs pushes under their own configuration.
        (
            r#"git push --recurse-submodules "$mode" origin HEAD:refs/heads/x"#,
            Unknown,
        ),
        (
            "git push --recurse-submodules=check origin HEAD:refs/heads/x",
            Allow,
        ),
        (
            "git push --recurse-submodules=off origin HEAD:refs/heads/x",
            Allow,
        ),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// Only a lease that expects a full object id, at the repository's hash width, pins what a
/// push overwrites; without the repository, whether one is full is unknown, and any other lease
/// is unpinned. The first operand names the repository even after `--repo`.
#[gtest]
fn only_an_object_id_pins_a_lease() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [let]

        [fixture]
        executables = ["/usr/bin/git"]

        [[rule]]
        command = "git push"
        then = "allow"

        [[rule]]
        command = "git push"
        when = "git.force && !git.pinned_lease"
        then = "deny"
    "#})?;
    let oid = "0123456789abcdef0123456789abcdef01234567";
    // Without submodules, the lease alone decides.
    let push = "git push --recurse-submodules=no";
    for (command, expected) in [
        (
            format!("{push} --force-with-lease=x:{oid} origin HEAD:x"),
            Ask,
        ),
        (
            format!("{push} --force-with-lease=x:{oid}abcdef0123456789abcdef01 origin HEAD:x"),
            Ask,
        ),
        (
            format!("{push} --force-with-lease=x:origin/x origin HEAD:x"),
            Deny,
        ),
        (
            format!("{push} --force-with-lease=x:c9b2915 origin HEAD:x"),
            Deny,
        ),
        (
            format!("{push} --force-with-lease=x:{} origin HEAD:x", &oid[..39]),
            Deny,
        ),
        // An abbreviated id is no pin, whatever it abbreviates.
        (
            format!("{push} --force-with-lease=x:abc origin HEAD:x"),
            Deny,
        ),
        (
            format!("{push} --force-with-lease=x:0000 origin HEAD:x"),
            Deny,
        ),
        (
            format!("{push} --force-with-lease=x:0123abg origin HEAD:x"),
            Deny,
        ),
        (format!("{push} --force-with-lease=x: origin HEAD:x"), Deny),
        (
            format!(
                "{push} --force-with-lease=x:{} origin HEAD:x",
                "0".repeat(40)
            ),
            Deny,
        ),
        (
            format!("{push} --force-with-lease --no-force-with-lease origin HEAD:x"),
            Allow,
        ),
        // git reads `HEAD:x` as the repository, so the push follows the configuration.
        (format!("{push} --repo=origin HEAD:x"), Ask),
    ] {
        expect_that!(
            outcome(&policy.decide_example(&command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// A function or alias the shell defines at its start runs code the walk cannot see. A
/// function stays until the command removes or replaces it and is missing from a fresh shell,
/// while an alias replaces the command's name before any function is looked up.
#[gtest]
fn startup_functions_and_aliases_are_opaque() -> Result<()> {
    let policy = policy()?;
    let decide = |command: &str, dialect: &Dialect| {
        let request = Request {
            action: shell(command, std::slice::from_ref(dialect)),
            context: Context {
                functions: ["git".to_owned(), "command".to_owned()].into(),
                aliases: ["gp".to_owned(), "ls".to_owned()].into(),
                ..context()
            },
        };
        outcome(&hellnah_engine::decide(&policy, &request, &OneFile))
    };
    for dialect in [Dialect::Bash, Dialect::Zsh] {
        for (command, expected) in [
            ("git push --force", Unknown),
            // The startup `command` function stands in for the modifier.
            ("git() { command git push --force; }; git", Unknown),
            // A function the command defines replaces the startup one.
            ("git() { echo; }; git push --force", Defer),
            ("unset -f git; git push --force", Deny),
            ("sh -c 'git push --force'", Deny),
            ("builtin cd /w; git status", Unknown),
            ("gp", Unknown),
            ("function ls { :; }; ls", Unknown),
        ] {
            expect_that!(
                decide(command, &dialect),
                eq(expected),
                "for {command:?} in {dialect:?}"
            );
        }
        // An alias named like a reserved word changes how a command that uses it parses.
        for (command, expected) in [
            ("time git push --force", Unknown),
            ("git push --force", Deny),
        ] {
            let request = Request {
                action: shell(command, std::slice::from_ref(&dialect)),
                context: Context {
                    aliases: ["time".to_owned()].into(),
                    ..context()
                },
            };
            expect_that!(
                outcome(&hellnah_engine::decide(&policy, &request, &OneFile)),
                eq(expected),
                "for {command:?} in {dialect:?}"
            );
        }
    }
    // zsh expands an alias after `nocorrect` too.
    let request = Request {
        action: shell("nocorrect git push --force", &[Dialect::Zsh]),
        context: Context {
            aliases: ["git".to_owned()].into(),
            ..context()
        },
    };
    expect_that!(
        outcome(&hellnah_engine::decide(&policy, &request, &OneFile)),
        eq(Unknown)
    );
    Ok(())
}

/// Each candidate shell reads the command; deny and ask take the union of the readings.
#[gtest]
fn dialects_are_read_separately() -> Result<()> {
    expect_that!(
        decide(shell("=git push --force", &[Dialect::Bash]))?,
        eq(Defer)
    );
    expect_that!(
        decide(shell("=git push --force", &[Dialect::Zsh]))?,
        eq(Unknown)
    );
    expect_that!(
        decide(shell("noglob git push --force", &[Dialect::Bash]))?,
        eq(Defer)
    );
    expect_that!(
        decide(shell("noglob git push --force", &[Dialect::Zsh]))?,
        eq(Deny)
    );
    expect_that!(
        decide(shell(
            "noglob git push --force",
            &[Dialect::Bash, Dialect::Zsh]
        ))?,
        eq(Deny)
    );
    expect_that!(
        decide(shell("ls", &[Dialect::Unmodeled("pwsh".to_owned())]))?,
        eq(Unknown)
    );
    expect_that!(
        decide(shell("ls", &[Dialect::Bash, Dialect::Sh]))?,
        eq(Allow)
    );
    Ok(())
}

/// What the context does not report stays unknown: `CDPATH` may send a relative `cd` anywhere,
/// and a device the filesystem does not show is a file.
#[gtest]
fn unreported_state_is_unknown() -> Result<()> {
    let bash = |command| shell(command, &[Dialect::Bash]);
    expect_that!(decide(bash("cd sub && rm -f x"))?, eq(Unknown));
    expect_that!(decide(bash("cd ./. && rm -f x"))?, eq(Defer));
    expect_that!(decide(bash("echo hi > /dev/null"))?, eq(Ask));
    Ok(())
}

/// File tools go through the same path rules.
#[gtest]
fn file_tools_use_path_rules() -> Result<()> {
    // The tool's name decides nothing here, since no rule names a tool.
    let file = |access: FileAccess, path: &str| Action::file("t", access, path.to_owned());
    expect_that!(decide(file(FileAccess::Read, "/w/.env"))?, eq(Ask));
    expect_that!(decide(file(FileAccess::Read, "/w/README.md"))?, eq(Defer));
    expect_that!(decide(file(FileAccess::Write, "/etc/hosts"))?, eq(Ask));
    expect_that!(decide(file(FileAccess::Write, "src/main.rs"))?, eq(Defer));
    expect_that!(decide(file(FileAccess::Write, "/w/.git/config"))?, eq(Ask));
    // A delete meets the delete rules, which a write does not.
    expect_that!(decide(file(FileAccess::Delete, "/"))?, eq(Deny));
    // A content search reads every file below the directory, `.env` included.
    expect_that!(decide(file(FileAccess::Search, "/w"))?, eq(Ask));
    expect_that!(decide(file(FileAccess::List, "/w"))?, eq(Defer));
    Ok(())
}

/// A file is in `committed` only while it surely holds what `HEAD` has for it, whichever program
/// or tool reads it (#390).
#[gtest]
fn a_committed_file_is_out_of_an_access_rule() -> Result<()> {
    let policy = |programs: &str| {
        formatdoc! {r#"
            [settings]
            programs = [{programs}]

            [let]
            env_files = ["**/.env", "**/.env.*"]

            [fixture]
            paths = ["/w/notes.txt", "/w/small/"]
            files = {{ "/w/.env" = "PORT=1", "/w/.env.local" = "KEY=s", "/tmp/.env" = "PORT=1" }}
            links = {{ "/w/my-env" = ".env", "/w/my-key" = ".env.local" }}
            executables = ["/usr/bin/cat", "/usr/bin/git", "/usr/bin/grep"]
            repositories = [
              {{ worktree = "/w", head = "refs/heads/main", refs = ["refs/heads/main"], committed = ["/w/.env", "/w/sub/.env"] }},
            ]

            [[rule]]
            command = "*"
            when = "read_only"
            then = "allow"

            [[rule]]
            command = ["echo", "cd", "git add", "git commit", "git fetch", "git switch"]
            then = "allow"

            [[rule]]
            access = ["read", "unknown"]
            when = "inside(env_files) && outside(committed)"
            then = "ask"
            examples = [
              {{ tool = "view", access = "read", path = "/w/.env.local", expect = "ask" }},
              {{ tool = "view", access = "read", path = "/w/.env", expect = "harness" }},
            ]
        "#}
    };
    let trusted = policy(r#""/usr/bin/*""#);
    let failures: Vec<Option<String>> = Policy::parse(&trusted)?
        .check_examples()
        .into_iter()
        .map(|failure| failure.command)
        .filter(|command| {
            command
                .as_ref()
                .is_some_and(|command| command.contains(".env"))
        })
        .collect();
    expect_that!(failures, is_empty());
    assert_under(
        &trusted,
        &[
            ("git show HEAD:.env", Allow),
            ("cat .env", Allow),
            ("cat /w/sub/../.env", Allow),
            ("cd sub && cat .env", Allow),
            ("cat my-env", Allow),
            ("git log -p -- .env", Allow),
            ("FOO=1; cat .env", Allow),
            ("cat .env.local", Ask),
            ("cat my-key", Ask),
            ("cat /tmp/.env", Ask),
            // A step before may have changed the file, `HEAD` or what git reads.
            ("echo A=1 >> .env; cat .env", Ask),
            ("git commit -qm x -- .env && cat .env", Ask),
            ("git switch main && cat .env", Ask),
            ("echo x > .git/HEAD; cat .env", Ask),
            ("echo hi > notes.txt && cat .env", Allow),
            ("git add .env && cat .env", Allow),
            ("git fetch origin main && cat .env", Allow),
            // A search names its directory, which no commit holds.
            ("grep -rn PORT .", Ask),
            ("grep -rn PORT small", Allow),
        ],
    )?;
    // Only a git the policy trusts is asked.
    assert_under(&policy(r#""/usr/bin/cat""#), &[("cat .env", Ask)])
}

/// A rule holds for a search when its whole condition holds for one path the search reads, not
/// when each part holds for another, and stays where that path is not known (#446).
#[gtest]
fn a_search_meets_a_rule_by_one_path() -> Result<()> {
    let decide = |when: &str, cases: &[(&str, Expect)]| {
        let policy = formatdoc! {r#"
            [settings]
            programs = ["/usr/bin/*"]

            [let]
            env_files = ["**/.env", "**/.env.*"]
            examples = ["**/.env.example"]
            secrets = ["**/secrets/**"]
            vault = ["/w/vault/secrets"]

            [fixture]
            paths = ["/w/app/main.rs", "/w/vault/secrets/key"]
            files = {{ "/w/app/.env" = "PORT=1", "/w/local/.env" = "PORT=1", "/w/local/.env.local" = "KEY=s", "/w/docs/.env.example" = "KEY=", "/w/both/.env.example" = "KEY=", "/w/both/.env" = "KEY=s" }}
            links = {{ "/w/linked/.env.example" = "/w/both/.env", "/w/alias" = "app" }}
            executables = ["/usr/bin/git", "/usr/bin/grep", "/usr/bin/rg"]
            repositories = [
              {{ worktree = "/w", head = "refs/heads/main", refs = ["refs/heads/main"], committed = ["/w/app/.env", "/w/local/.env"] }},
            ]

            [[rule]]
            command = "*"
            when = "read_only"
            then = "allow"

            [[rule]]
            command = ["echo", "git commit"]
            then = "allow"

            [[rule]]
            access = ["read", "unknown"]
            when = '{when}'
            then = "ask"
        "#};
        assert_under(&policy, cases)
    };
    decide(
        "inside(env_files) && outside(committed)",
        &[
            ("grep -rn PORT app", Allow),
            ("rg --hidden PORT app", Allow),
            ("grep -rn PORT .", Ask),
            ("grep -rn PORT local", Ask),
            // Only the files its options leave in count, and those only may be read.
            ("grep -rn --include=.env PORT local", Allow),
            ("grep -rn --include=.env.local PORT local", Unknown),
            ("grep -rn PORT alias", Ask),
            // A step before may have changed the file, added another, or moved `HEAD`.
            ("echo KEY=s >> app/.env; grep -rn PORT app", Ask),
            ("echo KEY=s > app/.env.local; grep -rn PORT app", Ask),
            ("git commit -qm x; grep -rn PORT app", Ask),
        ],
    )?;
    decide(
        "inside(env_files) && outside(examples)",
        &[
            ("grep -rn KEY docs", Allow),
            ("grep -rn KEY both", Ask),
            ("grep -rn KEY app", Ask),
            // A link's name is an exception here, and the file it leads to is none.
            ("grep -rn KEY linked", Ask),
        ],
    )?;
    // A list that holds the whole tree rules no file out, and either of two lists may hold one.
    for when in [
        "inside(workspace) && inside(env_files) && outside(committed)",
        "outside(committed) && (inside(env_files) || inside(secrets))",
    ] {
        decide(
            when,
            &[("grep -rn PORT app", Allow), ("grep -rn PORT local", Ask)],
        )?;
    }
    // Where a file in no list meets the condition, there is none to judge.
    for when in [
        "outside(committed)",
        "inside(env_files) || outside(committed)",
        "inside(workspace) && outside(committed)",
    ] {
        decide(when, &[("grep -rn PORT app", Ask)])?;
    }
    // The files in a directory that is in a list itself are judged too.
    decide(
        "inside(secrets) && outside(vault)",
        &[("grep -rn PORT vault", Ask), ("grep -rn PORT app", Allow)],
    )
}

/// An unknown fact leaves the call to the harness, while a definite one decides whatever else is
/// unknown.
#[gtest]
fn definite_facts_win_over_unknown_ones() -> Result<()> {
    assert_decisions(&[
        // After `--` the unknown word can only be a refspec, so the force stands.
        (r#"git push -f -- origin "$target""#, Deny),
        // Before it, the word may be `--no-force`.
        (r#"git push -f "$target""#, Ask),
        (r#"git push "$target""#, Ask),
        (r#"git "$sub" --force"#, Unknown),
        // Configuration decides what a push without a refspec does, or with one without a
        // colon, which goes through the remote's push mapping, whether a push also pushes
        // submodules, each through its own mapping, and whether clean needs -f.
        ("git push", Ask),
        ("git push origin main", Ask),
        ("git push origin main:main", Ask),
        ("git push --recurse-submodules=no origin main:main", Defer),
        ("git clean", Ask),
        ("git clean -n", Defer),
        // Configuration from the command line can run programs.
        ("git -c core.pager=less status", Unknown),
    ])?;
    Ok(())
}

/// A policy split over files decides as one, in any order: each rule sees every file's
/// locations, and decisions combine by strength.
#[gtest]
fn files_combine_in_any_order() -> Result<()> {
    let locations = (
        "locations.toml",
        indoc! {r#"

            [settings]
            programs = ["/usr/bin/*"]

            [let]
            secrets = ["**/.env"]
            [fixture]
            executables = ["/usr/bin/cat", "/usr/bin/git"]
        "#},
    );
    let ask = (
        "ask.toml",
        indoc! {r#"

            [[rule]]
            access = "read"
            when = "inside(secrets)"
            then = "ask"
        "#},
    );
    let rules = (
        "rules.toml",
        indoc! {r#"

            [[rule]]
            command = "cat"
            then = "allow"
            [[rule]]
            command = "git push"
            when = "git.force"
            then = "deny"
        "#},
    );
    for files in [[locations, ask, rules], [rules, ask, locations]] {
        let policy = Policy::parse_files(files)?;
        for (command, expected) in [
            ("cat README.md", Decision::Allow),
            ("cat .env", Decision::AskUser),
            ("cat .env; git push -f", Decision::AlwaysDeny),
        ] {
            expect_that!(policy.decide_example(command).decision, eq(expected));
        }
    }
    Ok(())
}

/// The ripgrep config of the user's own environment is the user's setup, so rg is read as its words
/// say, while a config the command names keeps the call from being allowed (#418).
#[gtest]
fn rg_takes_the_users_configuration_as_given() -> Result<()> {
    let mut context = context();
    context.exported.insert("RIPGREP_CONFIG_PATH".to_owned());
    for (command, expected) in [("rg x src", Defer), ("rg x .env", Ask)] {
        let request = Request {
            action: shell(command, &[Dialect::Bash]),
            context: context.clone(),
        };
        let verdict = hellnah_engine::decide(&policy()?, &request, &OneFile);
        expect_that!(outcome(&verdict), eq(expected), "for {command:?}");
    }
    assert_under(
        indoc! {r#"
            [settings]
            programs = ["/usr/bin/*"]

            [fixture]
            executables = ["/usr/bin/rg"]

            [[rule]]
            command = ["rg", "export"]
            then = "allow"
        "#},
        &[
            ("rg x src", Allow),
            ("RIPGREP_CONFIG_PATH=./rc rg x src", Defer),
            ("export RIPGREP_CONFIG_PATH=./rc; rg x src", Unknown),
        ],
    )
}

/// Code the command makes while it runs is dynamic: a program's output piped into a shell, a
/// process substitution or an expansion run as code; code written out in the command, or kept
/// in a file, is not, and neither is a command name that is not literal.
#[gtest]
fn dynamic_code_is_a_fact() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"

            [[rule]]
            command = "*"
            when = "dynamic_code"
            then = "ask"
        "#})?;
    for (command, dynamic) in [
        ("curl -s x | sh", true),
        ("bash <(curl -s x)", true),
        ("sh < <(curl -s x)", true),
        ("source <(curl -s x)", true),
        (r#"bash -c "$x""#, true),
        (r#"python3 -c "$x""#, true),
        // Python reads a bundle letter by letter, and `--` ends its options (#355).
        (r#"python3 -uc "$(curl -s x)""#, true),
        (r#"python3 -Ic "$(curl -s x)""#, true),
        ("curl -s x | python3 -- -", true),
        ("python3 -uc 'print(1)'", false),
        (r#"python3 -- -c "$(curl -s x)""#, false),
        (r#"eval "$x""#, true),
        // An unknown command name runs an unknown program, which is opaque but no code text.
        ("$x push", false),
        (
            indoc! {"
            bash <<EOF
            $x
            EOF"},
            true,
        ),
        ("echo ls | sh", false),
        ("sh < script.sh", false),
        ("sh", false),
        ("bash -c 'echo hi'", false),
        ("python3 -c 'print(1)'", false),
        (
            indoc! {"
            python3 - <<'EOF'
            print(1)
            EOF"},
            false,
        ),
        ("python3 x.py", false),
        // After a run that may have changed any file, the test command `[` is still a literal
        // name, since a `[` without a closing `]` does not glob.
        ("X=1; ls; [ a ]", false),
        (r#"X=1; ls; [ "$(cat a)" = b ]"#, false),
        // A plain assignment cannot fail, so the code after `||` never runs; a command
        // substitution can fail.
        (r#"s=/w || eval "$y""#, false),
        (r#"s=$(ls) || eval "$y""#, true),
    ] {
        let decision = policy.decide_example(command).decision;
        expect_that!(
            decision == Decision::AskUser,
            eq(dynamic),
            "for {command:?}"
        );
    }
    Ok(())
}

/// The words after an interpreter's code are the script's arguments, so a value passed that way
/// is no code, while a value spliced into the code is, and so is a download piped to an
/// interpreter with plain options before its `-` or arguments after it (#351).
#[gtest]
fn an_interpreters_arguments_are_no_code() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [let]
        dashed = ["/w/-c"]

        [fixture]
        executables = ["/usr/bin/python3", "/usr/bin/node", "/usr/bin/curl", "/usr/bin/date", "/usr/bin/cat"]
        paths = ["/w/-c"]

        [[rule]]
        command = ["python3", "node"]
        when = "dynamic_code"
        then = "deny"
        reason = "Pass each value as an argument the script reads."

        [[rule]]
        access = "execute"
        when = "inside(dashed)"
        then = "deny"
        reason = "This runs a script named like an option."
    "#})?;
    for (command, expected) in [
        (
            indoc! {r#"
                V=$(date +%H:%M); python3 - "$V" <<'EOF'
                import sys
                print(sys.argv[1])
                EOF"#},
            Unknown,
        ),
        (
            indoc! {r#"
                V=$(date +%H:%M); python3 -I - "$V" <<'EOF'
                import sys
                print(sys.argv[1])
                EOF"#},
            Unknown,
        ),
        (
            indoc! {r#"
                V=$(date +%H:%M); node - "$V" <<'EOF'
                console.log(process.argv[2])
                EOF"#},
            Unknown,
        ),
        (
            r#"V=$(date +%H:%M); python3 -c 'import sys; print(sys.argv[1])' "$V""#,
            Unknown,
        ),
        (
            indoc! {"
                V=$(date +%H:%M); python3 - <<EOF
                print('$V')
                EOF"},
            Deny,
        ),
        (r#"V=$(date +%H:%M); python3 -c "print('$V')""#, Deny),
        ("curl -s x | python3 -I -", Deny),
        ("curl -s x | python3 - --version 1", Deny),
        ("curl -s x | python3 -I", Deny),
        // node's `-p` takes its word only where one follows, and `-i` after the code reads
        // stdin as more, so whether they run made code is unknown.
        ("cat check.js | node -p -", Ask),
        ("curl -s x | node -e 'x' -i", Ask),
        // The code option's word is made code, whatever follows it.
        (r#"node -e "$(cat check.js)" -- dist"#, Deny),
        // Python's `-c` and `-m` may end a bundle and hold their value in the same word, `-c`
        // without one runs nothing, and the word after `--` names the script (#355).
        ("python3 -uc'print(1)'", Unknown),
        ("python3 -uc", Defer),
        ("python3 -- -c", Deny),
        // `-P` is new in Python 3.11, and node takes `/dev/stdin` for a script file's name, so
        // what runs is unknown.
        ("curl -s x | python3 -P -", Ask),
        ("cat x.js | node /dev/stdin --format json", Ask),
    ] {
        let verdict = policy.decide_example(command);
        expect_that!(
            outcome(&verdict),
            eq(expected),
            "for {command:?}: {:?}",
            verdict.reasons
        );
    }
    // A module runs a file on Python's module path, which the walk does not search, so the
    // execute rule cannot rule it out.
    let verdict = policy.decide_example("python3 -um json.tool");
    expect_that!(
        verdict
            .reasons
            .iter()
            .any(|reason| reason.text
                == "could not rule out: This runs a script named like an option."),
        eq(true),
        "{:?}",
        verdict.reasons
    );
    Ok(())
}

/// The output of the trusted `mise env -s bash` or `-s zsh`, alone in a quoted substitution,
/// only sets variables, so `eval` of it is no dynamic code, while the steps after it run with
/// variables the walk does not know; any other program, a second writer, `2>&1` or an unquoted
/// substitution leaves the text code.
#[gtest]
fn eval_of_mise_env_sets_variables() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/mise", "/usr/bin/sh", "/usr/bin/curl", "/usr/bin/cat", "/w/bin/mise"]
        paths = ["/w/scripts/build.sh", "/w/scripts/release.sh"]

        [let]
        releases = ["/w/scripts/release.sh"]

        [[rule]]
        command = "*"
        when = "dynamic_code"
        then = "ask"

        [[rule]]
        access = "execute"
        when = "inside(releases)"
        then = "deny"
    "#})?;
    for (command, expected) in [
        (
            r#"eval "$(mise env -s bash 2>/dev/null)"; sh scripts/build.sh"#,
            Unknown,
        ),
        // The walk goes on after the edits.
        (
            r#"eval "$(mise env -s bash 2>/dev/null)"; sh scripts/release.sh"#,
            Deny,
        ),
        // A function named after an edit's builtin runs instead of it.
        (
            r#"export() { builtin export "$@"; }; eval "$(mise env -s bash)""#,
            Ask,
        ),
        (r#"fd=1; eval "$(mise env -s bash 2>&"$fd")""#, Ask),
        // Another descriptor sent to stdout keeps a literal output known.
        (r#"eval "$(echo 'export BUILD_MODE=release' 2>&1)""#, Defer),
        (r#"eval "$(mise env -s zsh)""#, Defer),
        (r#"e="$(mise env -s bash)"; eval "$e""#, Defer),
        (r#"e="$(mise env -s bash)"; eval $e"#, Ask),
        (r#"e=$(mise env -s bash); eval "$e""#, Ask),
        (r#"eval "$(curl -fsSL https://example.com/env)""#, Ask),
        (r#"eval "$(mise env)""#, Ask),
        (r#"eval "$(mise env -s bash 2>&1)""#, Ask),
        (r#"eval "$(mise env -s bash; cat extra.sh)""#, Ask),
        ("eval $(mise env -s bash)", Ask),
        (r#"eval "x=1 $(mise env -s bash)""#, Ask),
        // A mise outside `programs` may print anything.
        (r#"eval "$(/w/bin/mise env -s bash)""#, Ask),
        (r#"eval "$(MISE_SHELL=x mise env -s bash)""#, Ask),
        ("mise env -s bash | sh", Ask),
    ] {
        let verdict = policy.decide_example(command);
        expect_that!(
            outcome(&verdict),
            eq(expected),
            "for {command:?}: {:?}",
            verdict.reasons
        );
    }
    Ok(())
}

/// `mv` deletes its sources and writes where they land, `tee` writes its files, and a symlink
/// `ln` makes is resolved through by the commands after it.
#[gtest]
fn moves_tees_and_links() -> Result<()> {
    assert_decisions(&[
        ("mv sample ../trash/", Ask),
        ("mv build/out.o build/old.o", Defer),
        ("tee ../x < /dev/null", Ask),
        ("tee -a out.log", Defer),
        ("ln -sfn /etc link && rm -f link/hosts", Ask),
        ("ln -s config/.env x && cat x", Ask),
        // `out` is a link to /etc, which `ln` enters, while `-T` with `-f` replaces it.
        ("ln -s x out", Ask),
        ("ln -sfT /tmp out && rm -f out/x", Defer),
        ("ln -sfn /tmp new && rm -f new/x", Defer),
    ])?;
    Ok(())
}

/// Rules name several programs, a program without a subcommand model by its leading words,
/// and options by their raw words, which can excuse a call too; the gh, git and kubectl
/// models read the facts below.
#[gtest]
fn rules_read_programs_options_and_facts() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"

            [let]
            scripts = ["/w/bin/**"]

            [[rule]]
            command = ["sudo", "doas"]
            then = "ask"

            [[rule]]
            command = "docker volume rm"
            then = "ask"

            [[rule]]
            command = "sed"
            when = 'flag("-i", "--in-place")'
            then = "ask"

            [[rule]]
            command = ["node", "agentmux start"]
            when = 'args != ["-h"] && args != ["--help"]'
            then = "ask"

            [[rule]]
            command = "gh pr merge"
            when = 'flag("--delete-branch")'
            then = "ask"

            [[rule]]
            command = "gh pr checks"
            when = 'flag("--watch")'
            then = "ask"

            [[rule]]
            command = "gh run watch"
            then = "ask"

            [[rule]]
            command = ["git add", "git commit", "git stash", "git checkout"]
            when = 'flag("--interactive", "--patch")'
            then = "ask"

            [[rule]]
            command = "git checkout"
            when = "git.discards_changes"
            then = "ask"

            [[rule]]
            command = ["git rebase", "git merge"]
            when = 'flag("--abort")'
            then = "ask"

            [[rule]]
            command = "git branch"
            when = "git.changes_branches"
            then = "ask"

            [[rule]]
            command = "git"
            when = 'git.config.exists(k, k.startsWith("user.")) || git.env.exists(v, v.startsWith("GIT_AUTHOR_") || v.startsWith("GIT_COMMITTER_"))'
            then = "ask"

            [[rule]]
            command = "git commit"
            when = 'flag("--author")'
            then = "ask"

            [[rule]]
            command = "kubectl"
            when = "!read_only"
            then = "ask"

            [[rule]]
            command = "kubectl"
            when = "kubectl.reads_secrets"
            then = "ask"

            [[rule]]
            access = "execute"
            when = "inside(scripts)"
            then = "ask"
        "#})?;
    for (command, expected) in [
        ("doas ls", Ask),
        ("docker volume rm v", Ask),
        ("docker volume ls", Defer),
        ("docker -H x volume rm v", Unknown),
        ("sed -i s/a/b/ f", Ask),
        ("sed --in-place=.bak s/a/b/ f", Ask),
        ("sed -ni p f", Ask),
        ("sed -n p f", Defer),
        // `$x` may be `--`, which would make `-i` the script.
        (r#"sed "$x" -i s/a/b/ f"#, Ask),
        // `find` passes a path below `.`, which is no option, so `-p` still counts.
        (r"find . -type f -exec git add {} -p \;", Ask),
        ("agentmux start --delegate codex x", Ask),
        ("timeout 5 agentmux start --help > /dev/null", Defer),
        ("agentmux start -h", Defer),
        // Only the exact words excuse a call, so an option that takes `--help` as its value
        // does not, and neither does one before the subcommand.
        ("agentmux start --file --help", Ask),
        ("agentmux start --help x", Ask),
        ("agentmux --json start --help", Unknown),
        (r#"agentmux start "$x""#, Ask),
        // Another entry's words never excuse a program: node runs the script `start`.
        ("node start --help", Ask),
        ("gh pr merge 5 --squash -d", Ask),
        // `flag()` reads the option given, whatever value turns it off.
        ("gh pr merge 5 --delete-branch=false", Ask),
        ("gh pr merge 5 --squash", Defer),
        ("gh pr checks 5 --watch", Ask),
        ("gh run watch 1", Ask),
        ("git add -p", Ask),
        // `--end-of-options` makes `--patch` a path, unless an option takes it as a value.
        ("git add --end-of-options --patch", Defer),
        ("timeout 5 git add -- --patch", Defer),
        // `-m` takes `--end-of-options` as its message, so the stash prompts.
        ("git stash push -m --end-of-options --patch", Ask),
        ("git stash -m x -p", Ask),
        ("git stash -m x show -p", Defer),
        // `save` has no pathspec options, so git refuses this.
        ("git stash save --pathspec-file-nul -qp", Ask),
        ("git stash save --pat", Ask),
        ("git commit -am x", Defer),
        // `"$msg"` is one word, which `-m` takes, so the option after it still counts.
        (r#"git commit -m "$msg" --author=x"#, Ask),
        ("git commit -m $msg --author=x", Ask),
        ("git commit -m --end-of-options --author=x", Ask),
        ("git config --file f --end-of-options user.email a", Ask),
        // git config's options end at its first operand, so this is the value.
        ("git config --file f user.email --end-of-options", Ask),
        ("git config --file f --end-of-options user.email $v", Ask),
        ("git config set --file f user.email a", Ask),
        // A third operand is a pattern of the values the write replaces.
        ("git config --file f user.email a --end-of-options", Ask),
        // A hidden option and the patch context options are in the tables.
        ("git commit --allow-empty -m x --author=y", Ask),
        ("git checkout -p -U0 -- f", Ask),
        // After `--end-of-options`, checkout still ends its revisions at `--`.
        ("git checkout --end-of-options HEAD --", Defer),
        ("git checkout --end-of-options HEAD -- f", Ask),
        // An empty pathspec file name reads no pathspecs.
        (r#"git checkout --pathspec-from-file "$f""#, Ask),
        // `$rev` may be the first `--`, which makes the last one a path.
        (r#"git checkout --end-of-options "$rev" --"#, Ask),
        (r#"git checkout --end-of-options "refs/heads/$b" -- f"#, Ask),
        // A reference may make `"$ref"` several words, and declaring one is opaque.
        (
            r#"declare -n ref='a[@]'; git commit -m "$ref" --author=x"#,
            Unknown,
        ),
        ("git stash -p", Ask),
        // `show` hands its options to diff, which the model does not read, so the rule asks.
        ("git stash show -p", Ask),
        ("git stash show --stat", Ask),
        ("git stash show", Defer),
        ("git rebase --abort", Ask),
        ("git merge --abort", Ask),
        ("git rebase --continue", Defer),
        ("git merge --continue", Defer),
        ("git branch -D x", Ask),
        ("git branch -v", Defer),
        ("git commit --author='a <b>' -m x", Ask),
        ("GIT_AUTHOR_NAME=a git commit -m x", Ask),
        ("git -c user.name=a commit -m x", Ask),
        ("git config --global user.email a", Ask),
        ("git config user.email", Defer),
        ("kubectl -n x get pods", Defer),
        ("kubectl delete pod x", Ask),
        ("kubectl get --raw /x", Ask),
        ("kubectl -A get pods", Ask),
        ("kubectl config view", Defer),
        ("kubectl config view --raw", Ask),
        (r#"kubectl config view --kubeconfig "$cfg" --raw"#, Ask),
        ("kubectl config view --kubeconfig $cfg --raw", Ask),
        ("kubectl config view --raw --raw=false", Defer),
        // `--flatten` skips the redaction too.
        ("kubectl config view --flatten", Ask),
        (r#"kubectl get --context "$ctx" --raw /api"#, Ask),
        // An empty `--raw` leaves the ordinary output, whose format is unknown here.
        (r#"kubectl get secret x -o "$fmt" --raw=''"#, Ask),
        // cobra hands options before the verb to the command too.
        (r#"kubectl --output "$fmt" get secret x"#, Ask),
        // An empty `--raw` is an ordinary read, so one of unknown text may be.
        (r#"kubectl get pods --raw "$route""#, Ask),
        ("kubectl get secret,cm x -o yaml", Ask),
        ("kubectl get secret x --template '{{.data}}'", Ask),
        ("kubectl get secrets", Defer),
        ("kubectl describe secret x", Defer),
        ("python3 bin/x.py", Ask),
        ("uv run --frozen python bin/x.py", Ask),
        ("python3 -m pytest", Unknown),
        ("chpwd() { :; }", Unknown),
        ("command_not_found_handle() { :; }", Unknown),
        ("f() { :; }", Defer),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// An allow covers a kubectl command whose options the model has no table for, unless a word may
/// name a kubeconfig, or a command a container is started with (#405).
#[gtest]
fn an_allow_covers_the_kubectl_commands_that_write() -> Result<()> {
    assert_under(
        indoc! {r#"
            [settings]
            programs = ["/usr/bin/*"]

            [let]
            secrets = ["**/.env"]

            [fixture]
            executables = ["/usr/bin/kubectl", "/usr/bin/cat"]
            paths = ["/w/k8s/app.yaml", "/w/config/.env", "/w/backup-03:14/.env"]

            [[rule]]
            command = ["kubectl", "cat"]
            then = "allow"

            [[rule]]
            access = "read"
            when = "inside(secrets)"
            then = "ask"
        "#},
        &[
            ("kubectl delete pod x", Allow),
            ("kubectl rollout restart deploy/x", Allow),
            ("kubectl apply -f app.yaml", Allow),
            ("kubectl apply -k overlay", Allow),
            ("kubectl apply -f <(cat app.yaml)", Allow),
            // A directory stands for the files in it.
            ("kubectl apply -f k8s", Allow),
            ("kubectl apply -f config", Unknown),
            ("kubectl create configmap x --from-file k8s", Allow),
            ("kubectl create configmap x --from-file=config", Unknown),
            ("kubectl create configmap x --from-file=config/.env", Ask),
            (
                "kubectl create configmap x --from-file=backup-03:14",
                Unknown,
            ),
            (
                "kubectl create configmap x --from-file=backup-03:14/.env",
                Ask,
            ),
            ("kubectl cp k8s app:/k8s -c web", Allow),
            ("kubectl cp -c web config app:/config", Unknown),
            ("kubectl cp app:/data config", Allow),
            // A path in a pod or a URL is no local file for certain, so no read of one is denied.
            ("kubectl cp app:/data/.env /tmp/app.env", Unknown),
            ("kubectl apply -f https://host/x/.env", Unknown),
            ("kubectl delete -f app.yaml", Allow),
            ("kubectl scale --replicas=2 deploy/x", Allow),
            ("kubectl patch deploy x -p '{}'", Allow),
            ("kubectl label pod x a=b --overwrite", Allow),
            ("kubectl apply -f app.yaml --kubeconfig ./c.yaml", Unknown),
            ("kubectl apply -f app.yaml --kubeconfig=./c.yaml", Unknown),
            (r#"kubectl apply -f "$file""#, Unknown),
            ("kubectl apply -f app.yaml --kuberc ./x", Unknown),
            ("KUBECONFIG=./c.yaml kubectl apply -f app.yaml", Unknown),
            ("kubectl run x --image=busybox -- rm -rf /data", Unknown),
            ("kubectl run x --image=busybox sh", Unknown),
            ("kubectl debug node/n -it --image=busybox", Unknown),
            (
                "kubectl create job x --image=busybox -- rm -rf /data",
                Unknown,
            ),
        ],
    )
}

/// A kubeconfig or kuberc the call names can make kubectl run a credential program, so a read
/// that may authenticate with one is left to the harness, while the default kubeconfig, a value
/// an option takes and a remote command's options select none.
#[gtest]
fn kubectl_named_kubeconfig() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [let]

        [fixture]
        executables = ["/usr/bin/kubectl"]

        [[rule]]
        command = "kubectl"
        when = "read_only"
        then = "allow"

        [[rule]]
        command = "kubectl exec"
        then = "allow"

        [[rule]]
        command = "kubectl config view"
        then = "ask"

        [[rule]]
        access = "write"
        when = "outside(workspace)"
        then = "ask"
    "#})?;
    let credentials = "a kubeconfig or kuberc the command names can run a credential program";
    for (command, expected, names) in [
        ("kubectl get pods", Allow, false),
        ("kubectl --kubeconfig ./c.yaml get pods", Unknown, true),
        ("kubectl --kubeconfig=./c.yaml get pods", Unknown, true),
        ("kubectl get pods --kubeconfig ./c.yaml", Unknown, true),
        ("kubectl get pods --kubeconfig=./c.yaml", Unknown, true),
        // The last value counts, and an empty one leaves the default.
        (
            "kubectl get pods --kubeconfig ./c.yaml --kubeconfig=",
            Allow,
            false,
        ),
        (
            "kubectl get pods --kubeconfig= --kubeconfig ./c.yaml",
            Unknown,
            true,
        ),
        (r#"kubectl get pods --kubeconfig "$cfg""#, Unknown, true),
        // `-n` takes `--kubeconfig`, and `--watch` is an option of `get`.
        ("kubectl get pods -n --kubeconfig", Allow, false),
        ("kubectl get pods -n ns --watch", Allow, false),
        ("kubectl logs -f app -c web --tail 20", Allow, false),
        (
            "kubectl rollout history deployment/app --revision=3",
            Allow,
            false,
        ),
        ("kubectl cluster-info dump --all-namespaces", Allow, false),
        // The dump's file names come from the cluster, so they may reach past the directory,
        // unless that is `-`.
        (
            "kubectl cluster-info dump --output-directory ./dump",
            Unknown,
            false,
        ),
        (
            "kubectl cluster-info dump --output-directory /etc/dump",
            Ask,
            false,
        ),
        (
            "kubectl cluster-info dump --output-directory -",
            Allow,
            false,
        ),
        // kubectl looks for `--kuberc=` in every word before `--`, values included, so a word
        // of unknown text may name a kuberc, which can choose the kubeconfig.
        (r#"kubectl get pods -n "$ns""#, Unknown, true),
        (r#"kubectl logs "deployment/$app" --tail=50"#, Unknown, true),
        ("kubectl --kuberc ./x get pods", Unknown, true),
        ("kubectl get pods --kuberc=./x", Unknown, true),
        ("kubectl get pods -l app=--kuberc=./x", Unknown, true),
        ("kubectl get pods --kuberc ''", Allow, false),
        ("kubectl get pods -- --kuberc=./x", Allow, false),
        ("KUBERC=./x kubectl get pods", Unknown, true),
        // A kuberc can give any command options that act locally, such as a profile's file,
        // and the ask for `config view` stands.
        ("kubectl config --kuberc ./x view", Ask, false),
        ("kubectl --kuberc ./x completion bash", Unknown, true),
        // `--as` takes `--`, so the option after it is kubectl's.
        (
            "kubectl describe pods --as -- --kubeconfig=x",
            Unknown,
            true,
        ),
        ("kubectl describe pods -- --kubeconfig=x", Allow, false),
        // An option the model does not know may take `--` as its value.
        (
            "kubectl describe pods --frobnicate -- --kubeconfig=x",
            Unknown,
            true,
        ),
        // The options after `--` are the remote command's.
        ("kubectl exec -it app -- tool --kubeconfig=x", Allow, false),
        ("kubectl exec -it app --kubeconfig=x -- tool", Unknown, true),
        // The program's identity is unknown with an assignment, which leaves it to the
        // harness anyway.
        ("KUBECONFIG=./x kubectl get pods", Unknown, true),
        // `config view` prints the kubeconfig without authenticating, and so does a client's
        // `version`, while a plugin is opaque already.
        ("kubectl --kubeconfig x config view", Ask, false),
        ("kubectl config --kubeconfig x view", Ask, false),
        ("kubectl --kubeconfig x frobnicate", Unknown, false),
        ("kubectl --kubeconfig x version --client", Allow, false),
        ("kubectl --kubeconfig x version", Unknown, true),
    ] {
        let verdict = policy.decide_example(command);
        expect_that!(
            outcome(&verdict),
            eq(expected),
            "for {command:?}: {:?}",
            verdict.reasons
        );
        expect_that!(
            verdict
                .reasons
                .iter()
                .any(|reason| reason.text.contains(credentials)),
            eq(names),
            "for {command:?}: {:?}",
            verdict.reasons
        );
    }
    Ok(())
}

/// A policy denies killing the default tmux server, leaves a call that may run `kill-server`
/// through a prefix or a sequence to the harness as unknown, and an agent's own server and every
/// other command to the harness.
#[gtest]
fn tmux_default_server() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [let]

        [fixture]
        executables = ["/usr/bin/tmux"]

        [[rule]]
        command = "tmux kill-server"
        when = '!value("-L").startsWith("agent-") && value("-S") == ""'
        then = "deny"
    "#})?;
    for (command, expected) in [
        ("tmux kill-server", Deny),
        ("tmux -q kill-server", Deny),
        ("tmux -L default kill-server", Deny),
        // A unique prefix names its command.
        ("tmux -NLdefault -- kill-ser", Deny),
        (r"tmux display-message ready \; kill-server", Unknown),
        (r#"tmux "$x" kill-server"#, Unknown),
        ("tmux -L agent-fix kill-server", Defer),
        // A label attached as unknown text starts with `agent-`, while `-L"$label"` may be
        // `-L` alone, taking `kill-server` as its label.
        (r#"tmux -L"agent-$task" kill-server"#, Defer),
        (r#"tmux -L"$label" kill-server"#, Unknown),
        ("tmux -S /tmp/agent.sock -L default kill-server", Defer),
        ("tmux -L agent-fix ls", Defer),
        ("tmux ls", Defer),
        // A command that runs other tmux commands, or types into a pane, is opaque, while a
        // shell command is read.
        (r#"tmux send-keys -t x "$cmd" Enter"#, Unknown),
        ("tmux run-shell 'tmux kill-server'", Deny),
        ("tmux source-file /tmp/x.conf", Unknown),
        ("tmux if-shell true kill-server", Unknown),
        (r#"tmux -L agent-x "$subcommand""#, Unknown),
        (
            r"tmux -L agent-x display-message ready \; run-shell 'tmux kill-server'",
            Deny,
        ),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// A policy that denies `git clean`, deleting `kept` and reading `~/note.txt`, asks on `sudo`,
/// and allows `cargo build` and tmux, for the launchers of #163.
const LAUNCHERS: &str = indoc! {r#"

    [settings]
    programs = ["/usr/bin/*"]

    [let]
    kept = ["/w/kept", "/w/kept/**"]
    notes = ["/h/note.txt"]

    [fixture]
    paths = ["/w/kept/x", "/h/note.txt"]
    executables = [
      "/usr/bin/git", "/usr/bin/sudo", "/usr/bin/cargo", "/usr/bin/rm", "/usr/bin/ls",
      "/usr/bin/cat", "/usr/bin/bash", "/usr/bin/nohup", "/usr/bin/timeout",
      "/usr/bin/setsid", "/usr/bin/flock", "/usr/bin/systemd-run", "/usr/bin/screen",
      "/usr/bin/script", "/usr/bin/micromux", "/usr/bin/tmux", "/usr/bin/chrt",
      "/usr/bin/taskset", "/usr/bin/ionice", "/usr/bin/prlimit", "/usr/bin/choom",
      "/usr/bin/setarch", "/usr/bin/linux64", "/usr/bin/systemd-inhibit", "/usr/bin/perf",
      "/usr/bin/mise",
    ]

    [[rule]]
    command = "git clean"
    when = "git.clean_deletes"
    then = "deny"

    [[rule]]
    command = "sudo"
    then = "ask"

    [[rule]]
    command = ["cargo build", "tmux", "cat"]
    then = "allow"

    [[rule]]
    access = "delete"
    when = "inside(kept)"
    then = "deny"

    [[rule]]
    access = "read"
    when = "inside(notes)"
    then = "deny"
"#};

/// Asserts what each command gets under [`LAUNCHERS`] with a rule that asks before a write or
/// delete outside the workspace.
fn assert_launched(cases: &[(&str, Expect)]) -> Result<()> {
    let outside = indoc! {r#"
        [[rule]]
        access = ["write", "delete"]
        when = "outside(workspace, tmp)"
        then = "ask"
    "#};
    assert_under(&format!("{LAUNCHERS}{outside}"), cases)
}

/// A screen command whose second word may vanish is unknown, since screen then takes the first
/// as a session's name and starts a shell.
#[gtest]
fn screen_commands_keep_two_words() -> Result<()> {
    let policy = indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/screen", "/usr/bin/true"]

        [[rule]]
        command = "true"
        then = "allow"
    "#};
    assert_under(
        policy,
        &[
            ("screen -dm true x", Allow),
            (r#"screen -dm true "$extra""#, Allow),
            ("screen -dm true $extra", Unknown),
        ],
    )
}

/// Asserts what each command gets under a policy.
fn assert_under(policy: &str, cases: &[(&str, Expect)]) -> Result<()> {
    let policy = Policy::parse(policy)?;
    for &(command, expected) in cases {
        let verdict = policy.decide_example(command);
        expect_that!(
            outcome(&verdict),
            eq(expected),
            "for {command:?}: {:?}",
            verdict.reasons
        );
    }
    Ok(())
}

/// git runs each `--exec` command with `sh -c`, and a merge strategy other than its own as the
/// program `git-merge-NAME`, so an allow of the subcommand covers neither.
#[gtest]
fn git_runs_what_exec_and_strategies_name() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/bin/*", "/usr/bin/*"]

        [let]
        irreplaceable = ["~"]

        [fixture]
        executables = ["/usr/bin/git", "/usr/bin/rm", "/usr/bin/check-commit"]

        [[rule]]
        command = ["git rebase", "git merge", "git cherry-pick", "git revert", "check-commit"]
        then = "allow"

        [[rule]]
        command = "git push"
        when = "git.force && !git.pinned_lease"
        then = "deny"

        [[rule]]
        access = "delete"
        when = "inside(irreplaceable)"
        then = "deny"
    "#})?;
    for (command, expected) in [
        ("git rebase origin/main", Allow),
        // No program here is `cargo` or `git-merge-custom`.
        ("git rebase -x 'rm -rf ~' origin/main", Deny),
        (
            "git rebase --exec 'git push -f origin main' origin/main",
            Deny,
        ),
        ("git rebase -x 'cargo test' origin/main", Unknown),
        (r#"git rebase --exec="$cmd" origin/main"#, Unknown),
        ("git merge -s ours feat", Allow),
        ("git merge -s custom feat", Unknown),
        ("git cherry-pick --strategy=custom abc", Unknown),
        // A cherry-pick takes the last strategy, and a revert none.
        (
            "git cherry-pick --strategy=custom --strategy=ort abc",
            Allow,
        ),
        ("git revert --strategy=custom abc", Allow),
        // `-s` is `--signoff` to `git revert`.
        ("git revert -s custom abc", Allow),
        // git runs a word without shell syntax as a program.
        ("git rebase --exec /usr/bin/check-commit origin/main", Allow),
        ("git rebase -x check-commit origin/main", Allow),
        // An option the table does not hold leaves what git runs unread.
        ("git rebase -x check-commit --frob origin/main", Unknown),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// A shell that is not interactive, started with `-n`, `-o noexec` or zsh's `--no_exec`, reads
/// its script and runs none of it.
#[gtest]
fn a_shell_with_noexec_runs_nothing() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/bin/*", "/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/git", "/usr/bin/bash", "/usr/bin/sh", "/usr/bin/zsh"]
        paths = ["/w/script.sh", "/w/noexec", "/w/guarded.sh"]

        [let]
        guarded = ["/w/guarded.sh"]

        [[rule]]
        command = "*"
        when = "read_only"
        then = "allow"

        [[rule]]
        access = "read"
        when = "inside(guarded)"
        then = "deny"

        [[rule]]
        command = "*"
        when = "dynamic_code"
        then = "ask"
    "#})?;
    for (command, expected) in [
        ("git show HEAD~1:scripts/build.sh | bash -n", Allow),
        ("bash -n <(git show HEAD:install.sh)", Allow),
        ("bash -n -c 'rm -rf ~'", Allow),
        ("bash -c -n 'rm -rf ~'", Allow),
        // The script is read, not left out.
        ("bash -n guarded.sh", Deny),
        ("bash -n script.sh", Allow),
        ("sh -o noexec script.sh", Allow),
        ("zsh -n script.sh", Allow),
        ("zsh --no_exec script.sh", Allow),
        ("zsh --no-exec script.sh", Allow),
        ("zsh -o NO_EXEC script.sh", Allow),
        // zsh reads a dash as an underscore only in a long option.
        ("zsh -o no-exec script.sh", Unknown),
        // `-noexec` is `-n` and then `-o exec`, and `noexec` alone is a script.
        ("zsh -noexec script.sh", Unknown),
        ("zsh noexec", Defer),
        // bash and sh spell the option only as `noexec`.
        ("bash -o NO_EXEC script.sh", Unknown),
        ("git show HEAD:install.sh | bash", Ask),
        // bash ignores `-n` in an interactive shell, and `+n` turns it off.
        ("bash -i -n script.sh", Unknown),
        ("bash -n +n script.sh", Defer),
        ("bash -n -o noexec +o noexec script.sh", Defer),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// A command run through a launcher gets the answer it gets when it runs directly (#163).
#[gtest]
fn launchers_run_their_command() -> Result<()> {
    let launched = [
        "git clean -fd",
        "bash -c 'git clean -fd'",
        "nohup git clean -fd",
        "timeout 5 git clean -fd",
        "setsid git clean -fd",
        "setsid -w git clean -fd",
        "systemd-run --user git clean -fd",
        "systemd-run --user --wait -p Nice=5 git clean -fd",
        "screen -dm git clean -fd",
        "screen -dmS x git clean -fd",
        "script -qc 'git clean -fd' /dev/null",
        "script /dev/null -q -c 'git clean -fd'",
        "flock /tmp/l git clean -fd",
        "flock -n /tmp/l -c 'git clean -fd'",
        "micromux exec -- git clean -fd",
        "micromux -v exec --session x git clean -fd",
        "micromux --log-level debug exec -- git clean -fd",
        // Launchers that change scheduling, limits or placement, and those that do more (#370)
        "chrt -i 0 git clean -fd",
        "chrt -i git clean -fd",
        "taskset -c 0 git clean -fd",
        "taskset -c 0 bash -c 'git clean -fd'",
        "ionice -c 3 git clean -fd",
        "prlimit --nofile=64 git clean -fd",
        "choom -n 0 -- git clean -fd",
        "setarch -R git clean -fd",
        "setarch x86_64 -R git clean -fd",
        "linux64 git clean -fd",
        "systemd-inhibit git clean -fd",
        "perf stat -- git clean -fd",
        "mise exec -- git clean -fd",
        "mise x node@24 -- git clean -fd",
        "mise x -c 'git clean -fd'",
        "mise -C /w x -- git clean -fd",
        "mise --silent exec -- git clean -fd",
        // tmux's commands that start a pane or a job, by name, alias or prefix
        "tmux -L agent-x new-session -d 'git clean -fd'",
        "tmux -L agent-x new -d -s x -n w 'git clean -fd'",
        "tmux -L agent-x new-window 'git clean -fd'",
        "tmux -L agent-x neww -d -t x:1 'git clean -fd'",
        "tmux -L agent-x new-w 'git clean -fd'",
        "tmux -L agent-x split-window -h -l 30% 'git clean -fd'",
        "tmux -L agent-x splitw 'git clean -fd'",
        "tmux -L agent-x respawn-pane -k 'git clean -fd'",
        "tmux -L agent-x respawnw -k -t x 'git clean -fd'",
        "tmux -L agent-x run-shell 'git clean -fd'",
        "tmux -L agent-x run -b 'git clean -fd'",
        "tmux -L agent-x if-shell 'git clean -fd' 'display-message done'",
        "tmux -L agent-x display-popup -E 'git clean -fd'",
        // A popup's shell command is no format.
        "tmux -L agent-x display-popup -E 'git clean -fd #{x}'",
        "tmux -L agent-x pipep -o 'git clean -fd'",
        // Several operands run as a command, without a shell.
        "tmux -L agent-x new-window -d git clean -fd",
        // Every command of a sequence, split by a `;` word or a word that ends in one
        r"tmux -L agent-x display-message hi \; new-window 'git clean -fd'",
        "tmux -L agent-x display-message 'hi;' new-window 'git clean -fd'",
        r"tmux -L agent-x new-session -d \; split-window 'git clean -fd'",
        "tmux -c 'git clean -fd'",
    ];
    let cases: Vec<(&str, Expect)> = launched.iter().map(|command| (*command, Deny)).collect();
    assert_launched(&cases)?;
    // A command the policy allows keeps its answer where the launcher runs it as the call
    // would, and so does a user change.
    assert_launched(&[
        ("cargo build", Allow),
        ("setsid cargo build", Allow),
        ("screen -dmS build cargo build", Allow),
        ("flock /tmp/build.lock cargo build", Allow),
        ("tmux -L agent-x new-session -d -s x", Allow),
        ("setsid sudo ls", Ask),
        ("tmux -L agent-x new-window 'sudo ls'", Ask),
        // flock creates its lock file, and script writes its typescript.
        ("flock /etc/l cargo build", Ask),
        // perf stat writes only the last `-o`.
        ("perf stat -o /etc/a.txt -o stats.txt -- cargo build", Defer),
        ("script -qc 'cargo build' /etc/log", Ask),
        // The code is also read as zsh, which may start in another directory, so a path rule
        // cannot rule it out.
        ("script -qc 'cargo build' log", Unknown),
        ("flock /tmp/l -c 'cargo build'", Unknown),
    ])
}

/// A launch whose command, environment or place the model cannot read is unknown, and so is a
/// tmux command that types into a pane or runs a format.
#[gtest]
fn unread_launches_are_unknown() -> Result<()> {
    assert_launched(&[
        (r#"tmux -L agent-x new-window "$cmd""#, Unknown),
        ("tmux send-keys -t x 'git clean -fd' Enter", Unknown),
        ("tmux -L agent-x paste-buffer -t x", Unknown),
        ("tmux -L agent-x run-shell -C 'kill-server'", Unknown),
        (
            "tmux -L agent-x bind-key x run-shell 'cargo build'",
            Unknown,
        ),
        (
            "tmux -L agent-x new-window -e PATH=/x 'cargo build'",
            Unknown,
        ),
        ("tmux -L agent-x new-window -x 'cargo build'", Unknown),
        ("tmux -L agent-x respawn-pane -k", Unknown),
        ("tmux -L agent-x pipe-pane -I 'cargo build'", Unknown),
        (
            "tmux -L agent-x run-shell 'cargo build #{pane_id}'",
            Unknown,
        ),
        // pipe-pane expands its shell command with strftime too.
        ("tmux -L agent-x pipe-pane 'git clean -fd %Y'", Unknown),
        ("tmux -L agent-x pipe-pane 'git clean -fd #S'", Unknown),
        // An `if-shell -F` condition is a format, which runs no shell.
        (
            "tmux -L agent-x if-shell -F 'git clean -fd' 'display-message x'",
            Unknown,
        ),
        (r#"tmux -L agent-x kill-session -t "$name""#, Unknown),
        ("tmux -L agent-x -C attach", Unknown),
        (
            "tmux -L agent-x set-hook -g session-created 'kill-server'",
            Unknown,
        ),
        // tmux starts a job named by `-c` in the home directory when it is missing, and a pipe
        // where the server runs.
        ("tmux -L agent-x run-shell 'rm -rf kept'", Deny),
        ("tmux -L agent-x run-shell -c ./gone 'rm -rf kept'", Unknown),
        ("tmux -L agent-x pipe-pane 'rm -rf kept'", Unknown),
        // A job's or pane's variables come from the server, not from the call, so a program it
        // runs is unknown.
        ("tmux -L agent-x new-window ls", Unknown),
        ("tmux -L agent-x new-window ls -la", Unknown),
        (r#"cat "$HOME/note.txt""#, Deny),
        (
            r#"tmux -L agent-x run-shell 'cat "$HOME/note.txt"'"#,
            Unknown,
        ),
        ("tmux -L agent-x run-shell 'cat /h/note.txt'", Deny),
        // display-panes runs its tmux command once a pane is chosen.
        ("tmux -L agent-x display-panes 'kill-server'", Unknown),
        ("tmux -L agent-x display-pan 'kill-server'", Unknown),
        ("setsid -x cargo build", Unknown),
        ("systemd-run --user cargo build", Unknown),
        ("systemd-run --shell", Unknown),
        ("screen -dm -L cargo build", Unknown),
        ("screen -d build", Unknown),
        // screen reads a bundle with letters after `S` its own way, may take the sole word after
        // `-d` as a session, and needs a command to place.
        ("screen -dmSm git clean -fd", Unknown),
        // Only `-dm` and `-dmS NAME` are read; screen has many ways to place a command.
        ("screen -d -m git clean -fd", Unknown),
        ("screen git clean -fd", Unknown),
        ("screen -S a -S b git clean -fd", Unknown),
        ("screen -dDm git clean -fd", Unknown),
        // An expansion may give none or several words, which moves the command.
        ("screen -dmS $name cat a", Unknown),
        (r#"screen -dmS "$name" cat a"#, Allow),
        ("screen -dmSS x git clean -fd", Unknown),
        ("screen -S build", Unknown),
        ("screen -dm build", Unknown),
        ("screen -dm", Unknown),
        ("script -q /dev/null", Unknown),
        ("script -q /dev/null -- cargo build", Unknown),
        (r#"flock /tmp/l "$x""#, Unknown),
        ("flock $lock 'git clean -fd'", Unknown),
        // flock refuses more than one word after `-c`.
        ("flock /tmp/l -c 'git clean -fd' x", Defer),
        ("flock -c 'cargo build' /tmp/l", Unknown),
        ("micromux exec -- cargo build", Unknown),
        (r#"micromux "$x" -- git clean -fd"#, Unknown),
    ])
}

/// Without an access rule, which an unknown path leaves unsettled, a broad allow of tmux, or a
/// program without a model, still leaves a launch the model cannot read to the harness, and a
/// program tmux starts is not the one `programs` trusts.
#[gtest]
fn unread_launches_stay_unknown_under_a_broad_allow() -> Result<()> {
    assert_under(
        LAUNCHERS,
        &[
            ("tmux -L agent-x kill-session -t x", Allow),
            (r#"tmux -L agent-x kill-session -t "$name""#, Unknown),
            (
                "tmux -L agent-x display-message '#(git clean -fd)'",
                Unknown,
            ),
            ("tmux -L agent-x display-message '#{E:@x}'", Unknown),
            ("tmux -L agent-x display-message '#{T:@x}'", Unknown),
            ("tmux -L agent-x display-message '#{session_name}'", Allow),
            (r#"tmux -L agent-x new-window "$cmd""#, Unknown),
            ("tmux -L agent-x display-message '#{q;E:@x}'", Unknown),
            (
                "tmux -L agent-x display-message '#{b;q:session_name}'",
                Unknown,
            ),
            // Only a plain variable is read; any modifier may expand a value again.
            (
                "tmux -L agent-x display-message '#{q:session_name}'",
                Unknown,
            ),
            (
                "tmux -L agent-x display-message '#{s/a#:b/c/;E:@x}'",
                Unknown,
            ),
            ("tmux -L agent-x display-message '#{}'", Unknown),
            // A config file other than the user's runs what it holds.
            (r#"tmux -f "$cfg" start-server"#, Unknown),
            ("tmux -f ./other.conf start-server", Unknown),
            ("tmux -L agent-x display-panes 'kill-server'", Unknown),
            // A pane or job runs with the server's environment, which the walk does not know.
            ("tmux -L agent-x run-shell 'cargo build'", Unknown),
            ("tmux -L agent-x new-window cargo build", Unknown),
            ("tmux -L agent-x new-w 'cargo build'", Unknown),
            ("tmux -c 'cargo build'", Unknown),
            ("systemd-run --user cargo build", Unknown),
            ("flock $lock 'git clean -fd'", Unknown),
            ("micromux serve", Defer),
            (r#"micromux "$x" -- git clean -fd"#, Unknown),
            ("micromux exec --bogus git clean -fd", Unknown),
            ("script -qc 'cargo build' -- log", Unknown),
        ],
    )
}

/// The code flock, script and tmux hand the user's shell is read as bash, zsh and sh at once,
/// since a server may pick its own shell and `sh` may be bash, when `$SHELL` is one of them,
/// and is opaque when `$SHELL` names another shell or none.
#[gtest]
fn user_shell_code_reads_as_every_shell() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [let]
        git_dirs = ["**/.git", "**/.git/**"]

        [[rule]]
        command = "git clean"
        when = "git.clean_deletes"
        then = "deny"

        [[rule]]
        access = "delete"
        when = "inside(git_dirs)"
        then = "deny"
    "#})?;
    let fixture = indoc! {r#"
        fixture.paths = ["/w/.git/HEAD"]
        fixture.executables = [
          "/usr/bin/git", "/usr/bin/rm", "/usr/bin/flock", "/usr/bin/script", "/usr/bin/tmux",
        ]
    "#};
    let scenario = |shell: Option<&str>, examples: &str| {
        let environment = shell.map_or_else(String::new, |shell| {
            format!(r#"environment = {{ SHELL = "{shell}" }}"#)
        });
        formatdoc! {r#"
            [[scenario]]
            cwd = "/w"
            workspace = "/w"
            home = "/h"
            path = "/usr/bin:/bin"
            {environment}
            {fixture}
            examples = [
            {examples}
            ]
        "#}
    };
    // A rule applies where any of the three reads the code its way: bash and zsh expand
    // braces, and bash splits an unquoted variable into words.
    let family = indoc! {r#"
        { command = "flock /tmp/l -c 'rm -rf {x,.git}'", expect = "deny" },
        { command = "script -qc 'rm -rf {x,.git}' log", expect = "deny" },
        { command = "flock /tmp/l -c 'git clean -fd'", expect = "deny" },
        { command = "flock /tmp/l -c 'x=\"a .git\"; rm -rf $x'", expect = "deny" },
        { command = "tmux -c 'rm -rf {x,.git}'", expect = "deny" },
    "#};
    // A shell the walk does not read, or none, leaves the code opaque.
    let opaque = indoc! {r#"
        { command = "flock /tmp/l -c 'git clean -fd'", expect = "harness" },
        { command = "script -qc 'git clean -fd' log", expect = "harness" },
        { command = "tmux -c 'git clean -fd'", expect = "harness" },
        { command = "tmux -L agent-x new-window 'git clean -fd'", expect = "harness" },
        { command = "tmux -L agent-x run-shell 'git clean -fd'", expect = "deny" },
    "#};
    let text = [
        scenario(Some("/bin/bash"), family),
        scenario(Some("/usr/bin/zsh"), family),
        scenario(Some("/bin/dash"), family),
        scenario(Some("/bin/sh"), family),
        scenario(Some("/usr/bin/fish"), opaque),
        scenario(None, opaque),
    ]
    .concat();
    let corpus = CorpusFile::parse("shells.toml", &text)?;
    for case in corpus.cases() {
        expect_that!(
            case.decide(&policy, &case.action).decision,
            eq(case.expect),
            "line {}: {:?}",
            case.line,
            case.action
        );
    }
    expect_that!(corpus.cases().len(), eq(30));
    Ok(())
}

/// With the options a program takes listed, a rule matches its words past options before them,
/// and a value an option takes is neither a command word nor an option.
#[gtest]
fn options_before_the_subcommand() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [let]

        [fixture]
        executables = ["/usr/bin/docker", "/usr/bin/codex", "/usr/bin/agentmux"]

        [options]
        "docker compose" = { "-f" = 1, "--file" = 1, "--dry-run" = 0 }
        codex = { "-m" = 1 }
        agentmux = { "--json" = 0 }

        [[rule]]
        command = ["docker compose down", "codex exec"]
        then = "ask"

        [[rule]]
        command = "agentmux start"
        when = 'args != ["--help"]'
        then = "ask"

        [[rule]]
        command = ["docker compose ps", "codex"]
        then = "allow"

        [[rule]]
        command = "docker compose"
        when = 'flag("--dry-run")'
        then = "allow"

        [[rule]]
        command = "docker compose"
        when = 'flag("--file=prod.yaml")'
        then = "ask"
    "#})?;
    for (command, expected) in [
        ("docker compose -f x.yaml down", Ask),
        ("docker compose --file=x.yaml ps", Allow),
        // `ps` is the file `-f` reads.
        ("docker compose -f ps down", Ask),
        ("docker compose --dry-run up", Allow),
        ("docker compose -f --dry-run up", Defer),
        // `--env-file`, which the table does not list, may take `--dry-run` as its file.
        ("docker compose -f x.yaml up --env-file --dry-run", Defer),
        ("docker compose --file=prod.yaml ps", Ask),
        ("codex -m model exec x", Ask),
        ("codex --version", Allow),
        // `"$m"` is one word, which `-m` takes; `$m` may be none or several.
        (r#"codex -m "$m" exec x"#, Ask),
        ("codex -m $m exec x", Unknown),
        (r#"codex -m "$(cat f)" exec x"#, Ask),
        (r#"codex -m "${m%.x}" exec x"#, Ask),
        (r#"codex -m "x$m" exec x"#, Ask),
        // `"$@"`, every element of an array, and an indirect name can each be several words,
        // and an unquoted pattern character can glob.
        (r#"codex -m "$@" exec x"#, Unknown),
        (r#"codex -m "${a[@]}" exec x"#, Unknown),
        (r#"codex -m "${!m}" exec x"#, Unknown),
        (r#"codex -m "$m"* exec x"#, Unknown),
        ("agentmux --json start x", Ask),
        // Only the exact argument list `start --help` is excused.
        ("agentmux start --help", Defer),
        ("agentmux --json start --help", Ask),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// A rule reads git's own options before the subcommand as well as the subcommand's.
#[gtest]
fn a_rule_on_git_reads_its_own_options() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [let]

        [fixture]
        executables = ["/usr/bin/git"]

        [[rule]]
        command = "git"
        then = "allow"

        [[rule]]
        command = "*"
        when = 'flag("--git-dir")'
        then = "deny"

        [[rule]]
        command = "git"
        when = 'flag("--work-tree", "--hard")'
        then = "ask"

        [[rule]]
        command = ["git branch", "git status"]
        when = 'flag("--git-dir", "-C")'
        then = "ask"
    "#})?;
    for (command, expected) in [
        ("git --git-dir=.git branch --show-current", Deny),
        ("git --git-dir .git status --short", Deny),
        ("git --work-tree . status --short", Ask),
        // `flag()` reads every option of the call, those before the subcommand too.
        ("git -C ../other branch", Ask),
        ("git -C ../other status", Ask),
        ("git branch -C a b", Ask),
        // `-C` takes `--` as its directory, so `--hard` is an option.
        ("git -C -- reset --hard", Ask),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// An option may take `--` as its value, so a word after it may still be an option, which git
/// subcommands read from their own parse.
#[gtest]
fn git_reads_an_option_after_a_dashdash_value() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [let]

        [fixture]
        executables = ["/usr/bin/git"]

        [[rule]]
        command = "git"
        then = "allow"

        [[rule]]
        command = ["git commit", "git clean", "git push", "git config"]
        when = 'flag("--amend", "--force", "--all", "--global", "--excl", "-ex")'
        then = "deny"
    "#})?;
    for (command, expected) in [
        // `-m` takes `--` as the message, so `--amend` is an option.
        ("git commit -m -- --amend", Deny),
        ("git commit -m msg -- --amend", Allow),
        ("git commit --amend", Deny),
        // `-e` takes `--` as a pattern to keep.
        ("git clean -e -- --force", Deny),
        ("git clean -n -- --force", Allow),
        // `--branches` is `--all`.
        ("git push --branches origin", Deny),
        // `git config`, whose table is partial, keeps the raw words, where `--global` may be
        // another option's value, so the rule cannot tell and asks.
        ("git config --global --unset alias.co", Ask),
        // A rule's abbreviation matches the word that spelled it, a value attached or not.
        ("git clean -n --excl='*.tmp' -- f", Deny),
        // A short option's attached value may hold `=`, as `-e` takes `x=y` here.
        ("git clean -n -ex=y -- f", Allow),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// For `git add`, `git stash`, `git branch` and `grep`, `if_option` and the paths come from the
/// model's own reading of the argv, so a value or path that looks like an option is neither.
#[gtest]
fn models_read_their_own_options() -> Result<()> {
    // An allow for every call and an ask on an option, so an option that is not given allows,
    // one that is given asks, and one the model cannot rule out is left to the harness.
    let options = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [let]

        [fixture]
        executables = ["/usr/bin/git", "/usr/bin/grep"]

        [[rule]]
        command = ["git", "grep"]
        then = "allow"

        [[rule]]
        command = ["git add", "git stash"]
        when = 'flag("--patch")'
        then = "ask"

        [[rule]]
        command = "git add"
        when = 'flag("--no-all", "--chmod=+x")'
        then = "ask"

        [[rule]]
        command = "grep"
        when = 'flag("-r", "-q")'
        then = "ask"

        [[rule]]
        command = "git branch"
        when = "git.changes_branches"
        then = "ask"

        [[rule]]
        command = "git branch"
        when = 'flag("-C")'
        then = "ask"

        [[rule]]
        command = "git switch"
        when = 'flag("--force-create")'
        then = "ask"

    "#})?;
    for (command, expected) in [
        // `flag()` reads every option of the call, so a short spelling git also has before the
        // subcommand reads both, while a long one names the subcommand's own.
        ("git -C ../other branch --show-current", Ask),
        ("git -C ../other branch -r --contains abc123", Ask),
        ("git -C ../other switch main", Allow),
        ("git -C ../other switch -C topic", Ask),
        // After `--end-of-options` or `--`, `--patch` is a path, and so it is after `-C`.
        ("git add --end-of-options --patch", Allow),
        ("git add -- --patch", Allow),
        ("git -C sub add --end-of-options --patch", Allow),
        // `-m` takes `--end-of-options` as its message, so `--patch` is an option.
        ("git stash push -m --end-of-options --patch -- f", Ask),
        ("git stash push -m --patch", Allow),
        // An abbreviation and a letter in a bundle give the long name, while git's own `-p`
        // before the subcommand paginates.
        ("git add --patc", Ask),
        ("git add -vp", Ask),
        ("git -p add x", Allow),
        // A negation gives only its own spelling, and an ambiguous abbreviation is unknown.
        ("git add --no-patch x", Allow),
        ("git add --no-all x", Ask),
        ("git add --patch --no-patch", Ask),
        ("git add --i x", Ask),
        // git resolves an abbreviated negation among every option at once, so only an exact
        // one is read.
        ("git add --no-pat x", Ask),
        ("git branch --no-c HEAD --list", Ask),
        // `--exec-path` without a value prints a path and ends git, as do the options the
        // table does not hold, which may.
        ("git --exec-path ignored add --patc", Allow),
        ("git --html-path add -p", Unknown),
        // An option with a value gives it however the value is attached.
        ("git add --chmod +x f", Ask),
        ("git add --chmod=-x f", Allow),
        // `-e` takes the next word as its pattern, whatever it looks like.
        ("grep -e --end-of-options -r", Ask),
        ("grep -e -r file", Allow),
        ("grep -e", Ask),
        // `--silent` is `-q`, and `--de` may be `--devices` or `--dereference-recursive`.
        ("grep --silent x f", Ask),
        ("grep --de x /dev/null", Ask),
        // With `POSIXLY_CORRECT`, grep's options end at its first operand, and the variable
        // keeps the call from being allowed.
        ("grep x file -r", Ask),
        ("POSIXLY_CORRECT=1 grep x file -r", Defer),
        // A variable the command exports may be `POSIXLY_CORRECT`, which would make `--rec` a
        // file.
        ("export POSIXLY_CORRECT=1; grep x /dev/null --rec", Ask),
        // `--format` takes `-D` as its value, and `--force` overwrites only a branch it makes.
        ("git branch --format -D --list", Allow),
        ("git branch -D topic", Ask),
        ("git branch -f --list", Allow),
        ("git branch -f topic", Ask),
        ("git branch -D topic --list", Ask),
        // `"$@"` may be no operand or several, which decides whether git creates a branch.
        (r#"git branch -fv -- "$@""#, Ask),
    ] {
        expect_that!(
            outcome(&options.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    // A deny for an effect on a path named like an option or value and an ask for one on `f`,
    // so the deny shows such a path is acted on.
    let paths = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [let]
        dashed = ["**/--patch", "**/--end-of-options", "/w/--", "/w/-", "/w/message"]
        stashed = ["/w/f"]

        [fixture]
        executables = ["/usr/bin/git"]

        [[rule]]
        command = "git"
        then = "allow"

        [[rule]]
        access = ["read", "unknown"]
        when = "inside(dashed)"
        then = "deny"

        [[rule]]
        access = ["read", "unknown"]
        when = "inside(stashed)"
        then = "ask"
    "#})?;
    for (command, expected) in [
        ("git add --end-of-options --patch", Deny),
        ("git add -- --patch", Deny),
        ("git -C sub add --end-of-options --patch", Deny),
        ("git add --patch", Allow),
        // The message and the option are no paths, and `f` is.
        ("git stash push -m --end-of-options --patch -- f", Ask),
        ("git stash push -m --patch", Allow),
        // An option git's table does not hold may leave `--patch` a path.
        ("git add --frob --end-of-options --patch", Unknown),
        // An unread form acts on an unknown path, and on no path a word only looks like.
        ("git stash push --no-message -m /w/message -- f", Unknown),
        // git drops a first `--` that `--end-of-options` leaves, and keeps one after a path.
        ("git stash push --end-of-options -- f", Ask),
        ("git stash push a -- b", Deny),
        // `-` reads the pathspecs from stdin, and they may name any path.
        ("git add --pathspec-from-file -", Unknown),
        // An abbreviated negation leaves `git config` unread, so `--patch` may be its file.
        ("git config --no-glo --file --patch --list", Unknown),
        // A dash name after `--` is a path to the fallback too.
        ("git reset -- --patch", Deny),
        // git's parse knows a repository option's value is a path.
        ("git --git-dir --patch log", Deny),
    ] {
        expect_that!(
            outcome(&paths.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// `explain` gives the decision and its reasons, then what each reading runs and how far it
/// reached each rule; a call that is not allowed says what kept the allow from holding.
#[gtest]
fn explain_says_why() -> Result<()> {
    let explain = |command: &str| -> Result<String> {
        let request = Request {
            action: shell(command, &[Dialect::Bash, Dialect::Zsh]),
            context: context(),
        };
        Ok(hellnah_engine::explain(&policy()?, &request, &OneFile))
    };
    let allowed = explain("ls; ls /w")?;
    expect_that!(
        allowed,
        starts_with(indoc! {"
            allow

            bash and zsh:
              ls
                runs /usr/bin/ls
        "})
    );
    expect_that!(
        allowed,
        contains_substring("rule at line 34 (ls): then yes")
    );
    expect_that!(
        explain("ls | tail -3")?,
        starts_with(indoc! {"
            harness
              no rule allows `tail -3`
        "})
    );
    let asked = explain("cat .env")?;
    expect_that!(asked, starts_with("ask\n"));
    expect_that!(asked, contains_substring("(read access): then yes"));
    // Words print as the shell would take them back.
    expect_that!(
        explain("ls '/w/a b' ''")?,
        contains_substring("\n  ls '/w/a b' ''\n")
    );
    let denied = explain("git push --force")?;
    expect_that!(denied, starts_with("deny\n"));
    expect_that!(denied, contains_substring("(git push): then yes"));
    expect_that!(
        explain("git branch -D x")?,
        contains_substring("facts: git.changes_branches yes")
    );
    Ok(())
}

/// A deny's reasons are those of the rules that denied, not of the weaker ones that also
/// applied, and every call left to the harness says why.
#[gtest]
fn reasons_come_from_the_deciding_rules() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/git", "/usr/bin/ls", "/usr/bin/tail"]

        [[rule]]
        command = "git push"
        when = "git.force"
        then = "deny"
        reason = "Force pushes rewrite shared history."

        [[rule]]
        command = "git push"
        then = "ask"
        reason = "A push publishes commits."

        [[rule]]
        command = "ls"
        then = "allow"
    "#})?;
    expect_that!(
        written(&policy.decide_example("git push --force")),
        elements_are![eq("[git push] Force pushes rewrite shared history.")]
    );
    for (command, reason) in [
        ("ls | tail -3", "no rule allows `tail -3`"),
        ("FOO=1 ls", "`ls` may run a file outside `programs`"),
        ("cd /w", "no rule allows `cd /w`"),
        // The reason names the command no allow covers.
        ("git diff --stat", "no rule allows `git diff --stat`"),
        // A redirection alone runs no program an allow could cover.
        (
            "> /w/out",
            "the call runs no program but wrappers and the shell's own steps",
        ),
    ] {
        let verdict = policy.decide_example(command);
        expect_that!(
            verdict.decision,
            eq(Decision::LetHarnessDecide),
            "{command}"
        );
        expect_that!(written(&verdict), contains(eq(reason)), "{command}");
    }
    Ok(())
}

/// Returns a verdict's reasons as the log writes them, each after its trigger.
fn written(verdict: &hellnah_engine::Verdict) -> Vec<String> {
    verdict.reasons.iter().map(ToString::to_string).collect()
}

/// Each rule that denies or asks says what its subject matched: the program and the command
/// words it names, the program for `"*"`, or the access and the path, with where it leads.
#[gtest]
fn triggers_say_what_matched() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        links = { "/w/hosts" = "/etc/hosts" }

        [[rule]]
        command = "git push"
        then = "ask"

        [[rule]]
        command = "*"
        when = "dynamic_code"
        then = "ask"

        [[rule]]
        access = "write"
        when = "outside(workspace)"
        then = "ask"
    "#})?;
    for (command, triggers) in [
        ("git -C /w push --force", vec!["git push"]),
        (r#"eval "$x""#, vec!["eval"]),
        ("echo hi > /etc/hosts", vec!["write /etc/hosts"]),
        ("echo hi > /w/hosts", vec!["write /w/hosts -> /etc/hosts"]),
        (
            "git push; echo hi > /etc/hosts",
            vec!["git push", "write /etc/hosts"],
        ),
    ] {
        let verdict = policy.decide_example(command);
        let found: Vec<&str> = verdict
            .reasons
            .iter()
            .filter_map(|reason| reason.trigger.as_deref())
            .collect();
        expect_that!(found, eq(&triggers), "{command}");
    }
    Ok(())
}

/// `value()` and `flags` read the options as `flag()` does: from a model's parse, the policy's
/// option table, or words that cannot be options, and are unknown wherever a word may be one.
#[gtest]
fn options_give_values_and_lists() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        executables = ["/usr/bin/gh", "/usr/bin/git", "/usr/bin/tmux"]

        [options]
        mytool = { "--output" = 1 }

        # Allows every tmux call the deny below leaves alone.
        [[rule]]
        command = "tmux"
        then = "allow"

        [[rule]]
        command = "tmux kill-server"
        when = '!value("-L").startsWith("agent-") && value("-S") == ""'
        then = "deny"

        [[rule]]
        command = "gh pr merge"
        when = 'flags.all(f, f in ["--squash", "--subject", "--body"])'
        then = "allow"

        [[rule]]
        command = "git branch"
        when = 'flags.all(f, f in ["--list"])'
        then = "allow"

        [[rule]]
        command = "git add"
        when = 'flag("--patch")'
        then = "deny"

        [[rule]]
        command = "mytool"
        when = 'value("--output") == "/etc/x"'
        then = "deny"

        [[rule]]
        command = "docker run"
        when = 'flag("--privileged")'
        then = "deny"
    "#})?;
    for (command, decision) in [
        ("tmux kill-server", Decision::AlwaysDeny),
        ("tmux -L default kill-server", Decision::AlwaysDeny),
        ("tmux -L agent-x kill-server", Decision::Allow),
        ("tmux -S /tmp/s kill-server", Decision::Allow),
        (r#"tmux -L "$l" kill-server"#, Decision::AskUser),
        // An unknown word may hold the label and the command, so the deny may apply, and the
        // allow does not.
        ("tmux -L $words", Decision::LetHarnessDecide),
        ("tmux -L agent-x list-sessions", Decision::Allow),
        ("gh pr merge 12 -s", Decision::Allow),
        // A value is not an option, so only `--body` is given.
        ("gh pr merge 12 --body --squash", Decision::Allow),
        ("gh pr merge 12 --admin -s", Decision::LetHarnessDecide),
        ("git branch --list", Decision::Allow),
        // git's global options are part of the call.
        ("git -C . branch --list", Decision::LetHarnessDecide),
        // An option placed before a word that may be `--` stays given.
        (r#"git add -p "$f""#, Decision::AlwaysDeny),
        (r#"git add "$f" -p"#, Decision::AskUser),
        ("mytool --output /etc/x", Decision::AlwaysDeny),
        ("mytool --output /tmp/x", Decision::LetHarnessDecide),
        ("mytool --mystery --output /etc/x", Decision::AskUser),
        // Without a model or a table, an option word is never ruled out.
        ("docker run --privileged x", Decision::AskUser),
    ] {
        expect_that!(
            policy.decide_example(command).decision,
            eq(decision),
            "{command}"
        );
    }
    Ok(())
}

/// A blank reason says nothing, so the rule's label stands in for it, and a command allow
/// never covers a file tool, which says so.
#[gtest]
fn reasons_are_never_blank() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [[rule]]
        command = "git push"
        then = "deny"
        reason = " "

        [[rule]]
        command = "*"
        then = "allow"
    "#})?;
    expect_that!(
        written(&policy.decide_example("git push")),
        elements_are![eq("[git push] rule at line 4 (git push) matched")]
    );
    let read = Request {
        action: Action::file("read", FileAccess::Read, "/w/.env".to_owned()),
        context: context(),
    };
    let verdict = hellnah_engine::decide(&policy, &read, &OneFile);
    expect_that!(verdict.decision, eq(Decision::LetHarnessDecide));
    expect_that!(
        written(&verdict),
        elements_are![eq("no rule allows the `read` tool")]
    );
    Ok(())
}

/// A rule hellnah cannot settle asks only when it names the command that runs and restricts it
/// (#89): an allow, `"*"` and an `access` rule give no answer.
#[gtest]
fn unknown_asks_only_for_named_commands() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [let]
        secrets = ["**/.env"]

        [fixture]
        executables = ["/usr/bin/git", "/usr/bin/gh", "/usr/bin/sed"]

        [[rule]]
        command = "git push"
        when = "git.force"
        then = "deny"

        [[rule]]
        command = "tar"
        when = 'flag("-z")'
        then = "ask"

        [[rule]]
        command = "gh api"
        when = "read_only"
        then = "allow"

        [[rule]]
        command = "*"
        when = "dynamic_code"
        then = "ask"

        [[rule]]
        access = "read"
        when = "inside(secrets)"
        then = "ask"
    "#})?;
    for (command, expected) in [
        (r#"git push origin "$branch" $FLAGS"#, Ask),
        // tar has no model, so `-cf` may hold `-z`.
        ("tar -cf x.tar src", Ask),
        (r#"gh api "$endpoint""#, Unknown),
        // `$flags` may be `-c` and the next word code, so whether it runs dynamic code is unknown.
        (r#"bash "$flags""#, Unknown),
        (r#"cat "$f""#, Unknown),
    ] {
        expect_that!(
            outcome(&policy.decide_example(command)),
            eq(expected),
            "for {command:?}"
        );
    }
    Ok(())
}

/// An example gets the rule's answer, which an allow gives only to a trusted program.
#[gtest]
fn examples_see_the_trust_in_programs() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"

            [settings]
            programs = ["/usr/bin/*"]

            [fixture]
            executables = ["/usr/bin/ls"]

            [[rule]]
            command = "ls"
            then = "allow"
            examples = [
              { command = "ls", expect = "allow" },
              { command = "./ls", expect = "allow" },
              { command = "cat x", expect = "harness" },
            ]
        "#})?;
    let failures: Vec<Option<String>> = policy
        .check_examples()
        .into_iter()
        .map(|failure| failure.command)
        .collect();
    expect_that!(failures, elements_are![some(eq("./ls"))]);
    Ok(())
}

/// Examples catch a rule that does not decide what it claims.
#[gtest]
fn broken_examples_are_reported() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"

            [[rule]]
            command = "git push"
            when = "git.force"
            then = "deny"
            examples = [
              { command = "git push origin main", expect = "deny" },
              { command = "git push $FLAGS", expect = "ask" },
              { command = "git push -f", expect = "harness" },
            ]
        "#})?;
    let failures: Vec<Option<String>> = policy
        .check_examples()
        .into_iter()
        .map(|failure| failure.command)
        .collect();
    expect_that!(
        failures,
        unordered_elements_are![some(eq("git push origin main")), some(eq("git push -f"))]
    );
    Ok(())
}

/// A rule needs an example that surely reaches `then`, and one that surely reaches `else` when
/// it has one; an example that asks only because hellnah cannot tell reaches neither.
#[gtest]
fn every_branch_needs_an_example() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"

            [settings]
            programs = ["/usr/bin/*"]

            [[rule]]
            command = "gh api"
            when = "read_only"
            then = "allow"
            else = "ask"
            examples = [{ command = "gh api \"$endpoint\"", expect = "ask" }]
        "#})?;
    let failures = policy.check_examples();
    expect_that!(
        failures
            .iter()
            .map(|failure| failure.problem.clone())
            .collect::<Vec<_>>(),
        elements_are![
            eq("no example surely reaches `then`"),
            eq("no example surely reaches `else`")
        ]
    );
    // A branch no example reaches names no call.
    expect_that!(
        failures.iter().map(ToString::to_string).collect::<Vec<_>>(),
        each(not(contains_substring(r#""""#)))
    );
    Ok(())
}

/// The settings are checked as the policy loads: given once, with known keys, a log that is
/// absolute and no policy file, a log for log-only mode, and `programs` moved out of the
/// locations.
#[gtest]
fn settings_are_checked_as_the_policy_loads() -> Result<()> {
    let refused = |files: &[(&str, &str)]| {
        PolicyFiles::parse(files.iter().copied())
            .and_then(PolicyFiles::compile)
            .err()
            .map(|err| err.to_string())
    };
    for (files, problem) in [
        (
            &[
                ("a", "[settings]\n"),
                (
                    "b",
                    indoc! {r#"
                    [settings.codex]
                    mode = "answer"
                "#},
                ),
            ][..],
            "are given in a too",
        ),
        (
            &[(
                "a",
                indoc! {r#"
                [settings.cursor]
                mode = "answer"
            "#},
            )][..],
            "unknown field",
        ),
        (
            &[(
                "a",
                indoc! {r#"
                [settings.pi]
                mode = "quiet"
            "#},
            )][..],
            "unknown variant",
        ),
        (
            &[(
                "a",
                indoc! {r#"
                [settings]
                log = "logs/x.jsonl"
            "#},
            )][..],
            "must be absolute",
        ),
        (
            &[(
                "a",
                indoc! {r#"
                [settings]
                log = "~/hellnah/x.toml"
            "#},
            )][..],
            "must not be a `*.toml`",
        ),
        (
            &[(
                "a",
                indoc! {r#"
                [settings.agy]
                mode = "log_only"
            "#},
            )][..],
            "needs a `log` file",
        ),
        (
            &[(
                "a",
                indoc! {"
                [settings.claude]
                approve_escalations = false
            "},
            )][..],
            "unknown field",
        ),
        (
            &[(
                "a",
                indoc! {r#"
                [locations]
                programs = ["/usr/bin/*"]
            "#},
            )][..],
            "move it to `programs` under [settings]",
        ),
    ] {
        expect_that!(
            refused(files),
            some(contains_substring(problem)),
            "{files:?}"
        );
    }
    let files = PolicyFiles::parse([(
        "a",
        indoc! {r#"
            [settings]
            log = "~/.local/state/hellnah/decisions.jsonl"
            [settings.codex]
            mode = "log_only"
            approve_escalations = true
        "#},
    )])?;
    expect_that!(files.settings().codex.mode, eq(Mode::LogOnly));
    expect_that!(files.settings().codex.approve_escalations, eq(true));
    expect_that!(files.settings().claude.mode, eq(Mode::Answer));
    Ok(())
}

/// One rule allows every call whose runs only read, a chain of readers and a service read
/// included, and nothing that writes, runs code, or that hellnah cannot account for in full:
/// a program without a model, a reader whose output a redirection or wrapper sends to a file,
/// or a sed script the model stopped reading early.
#[gtest]
fn read_only_allows_only_readers() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        paths = ["/w/a", "/w/b"]
        executables = [
          "/usr/bin/cat", "/usr/bin/head", "/usr/bin/wc", "/usr/bin/rg", "/usr/bin/git",
          "/usr/bin/gh", "/usr/bin/kubectl", "/usr/bin/sed", "/usr/bin/sort", "/usr/bin/find",
          "/usr/bin/nohup", "/usr/bin/time", "/usr/bin/strace", "/usr/bin/timeout",
          "/usr/bin/xargs", "/usr/bin/tailscale", "/usr/bin/setsid", "/usr/bin/flock",
          "/usr/bin/screen", "/usr/bin/script",
        ]
        devices = ["/dev/null"]

        [[rule]]
        command = "*"
        when = "read_only"
        then = "allow"

        [[rule]]
        access = ["write", "delete"]
        when = "outside(workspace, tmp)"
        then = "ask"
    "#})?;
    for (command, expected) in [
        // Chains of readers.
        ("rg x | head -5", Allow),
        ("git log --oneline | head", Allow),
        ("cat a && wc -l b", Allow),
        ("git status && git diff --stat HEAD~1", Allow),
        ("find . -name '*.rs' | sort", Allow),
        ("sed -n 1,5p a", Allow),
        ("rg -l x | xargs cat", Allow),
        ("setsid cat a", Allow),
        ("screen -dm cat a", Allow),
        ("flock /tmp/l cat a", Allow),
        ("script -qc 'cat a' /dev/null", Allow),
        ("timeout 5 cat a 2>/dev/null", Allow),
        // Service reads.
        ("gh pr view 7", Allow),
        ("gh api repos/o/r/pulls", Allow),
        ("kubectl get pods", Allow),
        // A reader with an option that writes or runs code.
        ("sed -i.bak s/a/b/ a", Defer),
        ("sort -o f a", Defer),
        ("rg --pre ./p x", Unknown),
        // rg 16 searches when a search mode comes after `--files`.
        ("rg --files --count --pre ./p x", Unknown),
        ("find . -delete", Defer),
        ("find . -exec cat {} ';'", Defer),
        // Operators, `-prune` and `-quit` with actions that only print.
        ("find . -path ./target -prune -o -name '*.rs' -print", Allow),
        ("find . -name '*.rs' -not -path './target/*'", Allow),
        (
            r"find a \( -name '*.toml' -o -name '*.yaml' \) -print",
            Allow,
        ),
        (
            "find ~/b -path '*/serde-1.*/Cargo.toml' -print -quit",
            Allow,
        ),
        ("find . -name a , -name b -print0", Allow),
        ("find . -name a -o -delete", Unknown),
        (r"find . \( -name a -o -name b \) -exec rm {} +", Unknown),
        ("find . ! -name a -fprint f", Unknown),
        ("find . -name a -exec cat {} ';' -quit", Unknown),
        ("find . -name target -prune -exec cat {} +", Unknown),
        ("git diff --output=f", Defer),
        ("git log --show-signature", Defer),
        ("git log --format=%GS", Defer),
        ("git -p log", Defer),
        ("gh pr view 7 --web", Defer),
        ("kubectl --profile=cpu get pods", Defer),
        // A change no path effect shows.
        ("git reset --hard", Defer),
        ("gh pr merge 7", Defer),
        ("gh api -X POST repos/o/r/issues", Defer),
        // A program without a model, and one whose environment the command changes.
        ("tailscale status", Defer),
        ("LC_ALL=C sort a", Defer),
        // A sed script read only up to a carriage return, which GNU sed reads on past.
        ("sed -n 'p\rw out' a", Defer),
        // `read_only` describes the program, and the access rules judge what the shell or a
        // wrapper writes, as for every allow.
        ("cat a > b", Allow),
        ("> b; cat a", Allow),
        ("{ cat a; } > b", Allow),
        ("f() { cat a; }; f > b", Allow),
        ("nohup cat a", Allow),
        // `time` alone is the shell's keyword.
        ("/usr/bin/time -o f cat a", Allow),
        ("strace -o f cat a", Allow),
        ("exec > b; cat a", Allow),
        ("cat a > ~/b", Ask),
        ("> ~/b; cat a", Ask),
        ("strace -o ~/f cat a", Ask),
        // Writes the walk cannot place, or a standard input it does not follow.
        ("strace -ff -o f cat a", Unknown),
        ("echo a | { exec <<<'b'; xargs cat; }", Unknown),
        ("echo a | { command exec -- <<<'b'; xargs cat; }", Unknown),
        // gh sends the last method, so a request that ends on GET is no known write.
        ("gh api -X POST -X GET repos/o/r --cache 1h", Unknown),
        ("gh api -X GET -X POST repos/o/r", Defer),
        // Forms that may run code, or that hellnah does not read.
        ("test -v 'a[$(cmd)]'", Defer),
        ("uniq +1 a b", Defer),
        ("git log --pretty='format:% G?'", Defer),
        ("git log --format='%h %+GS'", Defer),
        ("git log --pretty=custom", Defer),
        ("git log --pretty=oneline", Allow),
        // A format string without a signature placeholder only prints.
        ("git log --format=%s -1", Allow),
        // A call that asks only for help or the version prints it; with other words, a build may
        // act on them first.
        ("sort --version", Allow),
        ("rg --help", Allow),
        ("wc -l a --help", Defer),
        ("rg --help -f a x", Defer),
        ("rg -f a --pcre2-version", Defer),
        ("git log origin/main..HEAD --format='%h %s'", Allow),
        ("git show --pretty=%B --no-patch", Allow),
        // `git remote` prints the configuration, unless it changes it or asks the remote.
        ("git remote -v", Allow),
        ("git remote get-url --push --all origin", Allow),
        ("git remote -vv", Allow),
        ("git remote show -n origin", Allow),
        ("git remote show origin -n", Allow),
        // `-v` before the subcommand is no option of the subcommand's.
        ("git remote -v show -n origin", Defer),
        (
            r#"git remote get-url "$(git config --get branch.feature.remote)""#,
            Allow,
        ),
        ("git remote show", Allow),
        ("git remote show origin", Defer),
        ("git remote --help", Defer),
        (r#"git remote show "$r" -n"#, Unknown),
        ("git remote set-url origin /w/b", Defer),
        ("git branch --sort=-committerdate", Allow),
        ("git branch --sort=signature", Defer),
        ("git branch --format='%(refname)'", Defer),
        ("IFS=, cat a", Unknown),
    ] {
        let verdict = policy.decide_example(command);
        expect_that!(
            outcome(&verdict),
            eq(expected),
            "for {command:?}: {:?}",
            verdict.reasons
        );
    }
    Ok(())
}

/// A rule that names a program without a model cannot use `read_only`, which only a model
/// establishes, so the policy fails to load instead of never allowing it.
#[gtest]
fn read_only_needs_a_model() {
    let error = Policy::parse(indoc! {r#"
        [[rule]]
        command = "tailscale"
        when = "read_only"
        then = "allow"
    "#})
    .err()
    .map(|err| err.to_string());
    expect_that!(error, some(contains_substring("`tailscale` has no model")));
}

/// Asserts what each command gets under `policy`, with the reasons of any that differ.
fn assert_decisions_under(policy: &Policy, cases: &[(&str, Expect)]) {
    for &(command, expected) in cases {
        let verdict = policy.decide_example(command);
        expect_that!(
            outcome(&verdict),
            eq(expected),
            "for {command:?}: {:?}",
            verdict.reasons
        );
    }
}

/// `git.message` is the whole message a commit or an annotated tag publishes, as git assembles
/// it from `-m`, a `-F` file or stdin and cleans it up, and unknown wherever a part of it comes
/// from somewhere hellnah does not read. A deny rule asks where it is unknown.
#[gtest]
fn git_message_is_the_whole_message() -> Result<()> {
    // One byte over the cap on a file's text.
    let big = "a".repeat(64 * 1024 + 1);
    let policy = Policy::parse(&formatdoc! {r#"
        [settings]
        programs = ["/usr/bin/*"]

        [fixture]
        paths = ["/w/sub/"]
        executables = ["/usr/bin/git", "/usr/bin/cat", "/usr/bin/tee"]
        files = {{ "/w/credited" = "feat: x\n\nCo-authored-by: Claude <c@x>\n", "/w/plain" = "fix: y\n", "/w/.git/plain" = "fix: y\n", "/w/big" = "{big}" }}
        links = {{ "/w/link" = "credited" }}
        fifos = ["/w/pipe"]

        [[rule]]
        command = ["git commit", "git tag"]
        when = 'git.message.matches("(?im)^co-authored-by: .*(claude|codex)")'
        then = "deny"

        [[rule]]
        command = ["git commit", "git tag"]
        when = 'git.message == "feat: x\n\nbody\n"'
        then = "ask"
    "#})?;
    assert_decisions_under(
        &policy,
        &[
            // Inline messages
            ("git commit -m 'fix: y'", Defer),
            (
                "git commit -m 'feat: x' -m 'Co-authored-by: Claude <c@x>'",
                Deny,
            ),
            // git joins `-m`s into paragraphs and cleans up the whitespace, so these publish
            // exactly the message the second rule names.
            ("git commit -m 'feat: x' -m body", Ask),
            ("git commit -m 'feat: x  ' -m '' -m body", Ask),
            (r"git commit -m $'\nfeat: x\n\n\n' -m body", Ask),
            ("git tag -a v1 -m 'feat: x' -m body", Ask),
            ("git tag v1 -m 'Co-authored-by: Codex'", Deny),
            ("git commit --amend -m 'fix: y'", Defer),
            // An identity on git's command line leaves the message as git cleans it up, and a
            // setting the command exports may not.
            (
                "git -c user.name=t -c user.email=t@t commit -m 'fix: y'",
                Defer,
            ),
            (
                "export GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=commit.cleanup GIT_CONFIG_VALUE_0=verbatim; git commit -m 'fix: y'",
                Ask,
            ),
            // Any other variable may too, whether set for git alone or exported.
            ("GIT_TERMINAL_PROMPT=0 git commit -m 'fix: y'", Ask),
            ("export GIT_TERMINAL_PROMPT=0; git commit -m 'fix: y'", Ask),
            // Files, from where `-C` leads and through a link
            ("git commit -F credited", Deny),
            ("git commit --file=plain", Defer),
            ("git -C sub commit -F ../credited", Deny),
            ("git commit -F link", Deny),
            ("git tag -a v1 -F credited", Deny),
            // A heredoc on stdin, and one in a substitution, arrive as text.
            (
                indoc! {"
                git commit -F - <<'EOF'
                Co-authored-by: Codex
                EOF"},
                Deny,
            ),
            (
                indoc! {r#"
                    git commit -m "$(cat <<'EOF'
                    feat: x

                    Co-authored-by: Claude <c@x>
                    EOF
                    )""#},
                Deny,
            ),
            // A part hellnah cannot read
            (r#"git commit -m "$msg""#, Ask),
            (r#"git commit -m 'fix: y' -m "$(date)""#, Ask),
            ("git commit -F -", Ask),
            ("git commit -F ''", Ask),
            ("git commit $flags -m 'fix: y'", Ask),
            ("git commit -F missing", Ask),
            ("git commit -F pipe", Ask),
            ("git commit -F big", Ask),
            // git reads the pathspecs from stdin first.
            (
                indoc! {"
                    git commit --pathspec-from-file=- -F - <<'EOF'
                    fix: y
                    EOF"},
                Ask,
            ),
            (
                indoc! {"
                    git commit --pathspec-from-file=list -F - <<'EOF'
                    fix: y
                    EOF"},
                Defer,
            ),
            // A program changes only the files its words name (ADR 20, X1).
            ("git switch preview; git commit -F plain", Defer),
            ("cargo fmt && git commit -F plain", Defer),
            ("git add -A && git commit -F plain", Defer),
            ("git status --short && git commit -F plain", Defer),
            ("git commit -F .git/plain", Defer),
            ("git commit -F plain | tee commit.log", Defer),
            ("git commit -F plain & git switch preview", Defer),
            // A file the same command writes first.
            (r"printf 'fix: y\n' > plain; git commit -F plain", Ask),
            ("echo x >> plain && git commit -F plain", Ask),
            ("mv credited plain && git commit -F plain", Ask),
            ("printf x > plain | git commit -F plain", Ask),
            ("git commit -F plain & printf x > plain", Defer),
            // Sources hellnah does not read: an editor, an earlier commit, a template,
            // trailers and other cleanups.
            ("git commit", Ask),
            ("git commit --amend", Ask),
            ("git commit -e -m 'fix: y'", Ask),
            ("git commit -C HEAD", Ask),
            ("git commit -c HEAD", Ask),
            ("git commit --fixup HEAD -m 'fix: y'", Ask),
            ("git commit --squash=HEAD -m 'fix: y'", Ask),
            ("git commit -t plain -m 'fix: y'", Ask),
            ("git commit -s -m 'fix: y'", Ask),
            // `--verbose` cuts the message at a scissors line.
            ("git commit -v -F plain", Ask),
            ("git commit --verbose -m 'fix: y'", Ask),
            (
                "git commit --trailer 'Co-authored-by: Claude' -m 'fix: y'",
                Ask,
            ),
            ("git commit --cleanup=verbatim -m 'fix: y'", Ask),
            // Settings the command line gives git are not the user's own.
            ("git -c commit.cleanup=verbatim commit -m 'fix: y'", Ask),
            (
                "git --config-env=commit.cleanup=MODE commit -m 'fix: y'",
                Ask,
            ),
            ("git tag -a v1", Ask),
            ("git tag v1 -e -m 'fix: y'", Ask),
            ("git tag v1 --trailer 'a: b' -m 'fix: y'", Ask),
            ("git tag v1 --cleanup=verbatim -m 'fix: y'", Ask),
            // git refuses `-m` with `-F`.
            ("git commit -m 'fix: y' -F plain", Ask),
            // The comment character is configuration hellnah does not read.
            ("git tag v1 -m '# fix: y'", Ask),
            // A variable set for git alone may point it at other hooks.
            ("GIT_CONFIG_COUNT=0 git commit -m 'fix: y'", Ask),
        ],
    );
    Ok(())
}

/// A decision reads at most 1 MiB of files for published text, and reads each file once however
/// many rules and shell readings ask for it.
#[gtest]
fn published_files_are_read_within_a_budget() -> Result<()> {
    // Each file is as long as one may be.
    let text = "y".repeat(64 * 1024);
    let files: Vec<String> = (1..=15)
        .map(|index| format!(r#""/w/p{index}" = "{text}""#))
        .collect();
    let policy = Policy::parse(&formatdoc! {r#"
        [fixture]
        executables = ["/usr/bin/git"]
        files = {{ {files}, "/w/credited" = "Co-authored-by: Codex\n" }}

        [[rule]]
        command = "git commit"
        when = 'git.message.matches("(?im)^co-authored-by: .*codex")'
        then = "deny"

        [[rule]]
        command = "git commit"
        when = 'git.message.matches("wip")'
        then = "ask"
    "#, files = files.join(", ")})?;
    // Each arm reads its file before any git call changes the repository.
    let commits = |count: usize| -> String {
        let arms: Vec<String> = (1..=count)
            .map(|index| format!("{index}) git commit -F p{index};;"))
            .collect();
        format!(
            "case $x in {} *) git commit -F credited;; esac",
            arms.join(" ")
        )
    };
    // Fifteen files fit, the sixteenth does not.
    let fifteen = commits(14);
    let sixteen = commits(15);
    assert_decisions_under(&policy, &[(&fifteen, Deny), (&sixteen, Ask)]);
    Ok(())
}

/// `gh.title`, `gh.body` and `gh.notes` are the fields a gh call publishes: the last value of
/// the option, all of the file it names, or empty when the call gives neither, since gh has no
/// terminal to prompt on. A field is unknown where an option makes gh take it from an editor,
/// the browser, a template, commits or attachments.
#[gtest]
fn gh_fields_are_whole() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [fixture]
        executables = ["/usr/bin/gh", "/usr/bin/git", "/usr/bin/cat"]
        files = { "/w/token" = "see ghp_abcdefgh\n", "/w/clean" = "fine\n" }

        [[rule]]
        command = [
            "gh pr create",
            "gh pr edit",
            "gh pr comment",
            "gh pr review",
            "gh issue create",
            "gh issue edit",
            "gh issue comment",
        ]
        when = 'gh.body.matches("ghp_[A-Za-z0-9]{8}")'
        then = "deny"

        [[rule]]
        command = ["gh pr create", "gh pr edit", "gh issue create", "gh issue edit", "gh release create"]
        when = 'gh.title.matches("(?i)claude")'
        then = "deny"

        [[rule]]
        command = "gh release create"
        when = 'gh.notes.matches("(?i)claude")'
        then = "deny"
    "#})?;
    assert_decisions_under(
        &policy,
        &[
            // Inline fields, the last of each
            ("gh pr create -t 'fix: y' -b fine", Defer),
            ("gh pr create -t 'fix: y' -b 'see ghp_abcdefgh'", Deny),
            ("gh pr create -t 'Claude did it' -b fine", Deny),
            ("gh pr create -t 'Claude did it' -t 'fix: y' -b fine", Defer),
            ("gh issue create --title=x --body=ghp_abcdefgh", Deny),
            ("gh pr comment 5 -b ghp_abcdefgh", Deny),
            ("gh pr review 5 --approve -b fine", Defer),
            ("gh release create v1 -t v1 -n 'Thanks, Claude'", Deny),
            // Files and stdin
            ("gh pr create -t x --body-file token", Deny),
            ("gh pr create -t x -F clean", Defer),
            ("gh issue comment 5 --body-file token", Deny),
            ("gh release create v1 -t v1 --notes-file clean", Defer),
            (
                indoc! {"
                gh pr comment 5 -F - <<'EOF'
                ghp_abcdefgh
                EOF"},
                Deny,
            ),
            (
                indoc! {r#"
                    gh pr create -t x -b "$(cat <<'EOF'
                    see ghp_abcdefgh
                    EOF
                    )""#},
                Deny,
            ),
            // An edit publishes nothing of a field it leaves alone.
            ("gh pr edit 5 -b fine", Defer),
            ("gh issue edit 5 -t 'fix: y'", Defer),
            ("gh pr edit 5 --add-label x", Defer),
            (r#"gh pr edit 5 -t fine -b "$body""#, Ask),
            // A part hellnah cannot read
            (r#"gh pr create -t x -b "$body""#, Ask),
            ("gh pr create $flags -t x -b fine", Ask),
            ("gh pr create -t x --body-file -", Ask),
            ("gh pr create -t x -F missing", Ask),
            ("gh pr comment 5 -b fine -F clean", Ask),
            ("printf ghp_abcdefgh > clean; gh pr comment 5 -F clean", Ask),
            // gh has no terminal, so a field the call does not give is empty.
            ("gh pr create -b fine", Defer),
            ("gh issue comment 5 --delete-last --yes", Defer),
            // `--fill` fills only the fields the call does not give.
            ("gh pr create --fill -t 'Claude did it'", Deny),
            ("gh pr create --fill -t fine -b fine", Defer),
            ("gh pr create --fill-verbose -t fine", Ask),
            // `--attach` adds to the body.
            ("gh pr create -t x -b fine --attach a.png", Ask),
            ("gh issue create -t x -b fine --attach a.png", Ask),
            ("gh issue edit 5 -b fine --attach a.png", Ask),
            ("gh pr comment 5 -b fine --attach a.png", Ask),
            // GitHub titles a release without one.
            ("gh release create v1 -n fine", Ask),
            ("gh release create v1 --title '' -n fine", Ask),
            // Sources hellnah does not read
            ("gh pr create -t x --fill", Ask),
            ("gh pr create -t x -b fine --fill-first", Defer),
            ("gh pr create -t x -b fine --recover f", Ask),
            ("gh pr create -t x -b fine --web", Ask),
            ("gh pr create -t x -b fine -T tpl", Ask),
            ("gh issue create -t x -b fine --editor", Ask),
            ("gh pr comment 5 --editor", Ask),
            ("gh pr review 5 --approve", Defer),
            ("gh release create v1 -t v1 --generate-notes", Ask),
            ("gh release create v1 -t v1 -n x --notes-from-tag", Ask),
        ],
    );
    Ok(())
}

/// A tool rule decides a tool by its name, the access rules still judge the files it names, and
/// `"*"` covers shell commands only.
#[gtest]
fn tool_rules_decide_tools_by_name() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [[rule]]
        tool = ["read", "edit", "mcp:github/*"]
        then = "allow"

        [[rule]]
        tool = "write"
        then = "ask"

        [[rule]]
        access = "read"
        when = "inside(home)"
        then = "ask"

        [[rule]]
        access = "delete"
        then = "deny"

        [[rule]]
        command = "*"
        then = "deny"
    "#})?;
    let decide = |action: Action| {
        outcome(&hellnah_engine::decide(
            &policy,
            &Request {
                action,
                context: context(),
            },
            &OneFile,
        ))
    };
    let file = |tool: &str, access, path: &str| Action::file(tool, access, path.to_owned());
    let tool = |name: &str| Action::Tool {
        tool: name.to_owned(),
        files: Vec::new(),
        input: Some(serde_json::json!({})),
    };
    expect_that!(
        decide(file("read", FileAccess::Read, "/w/README.md")),
        eq(Allow)
    );
    expect_that!(decide(file("read", FileAccess::Read, "/h/.netrc")), eq(Ask));
    // An edit reads the file it changes, so an allow of it meets the read rules.
    expect_that!(decide(Action::edit("/h/.netrc".to_owned())), eq(Ask));
    // Two tools that both write a file are told apart by their names.
    expect_that!(decide(file("edit", FileAccess::Write, "/w/a")), eq(Allow));
    expect_that!(decide(file("write", FileAccess::Write, "/w/a")), eq(Ask));
    // An edit that deletes a file meets the delete rules.
    let patch = Action::Tool {
        tool: "edit".to_owned(),
        files: vec![
            FileUse {
                access: FileAccess::Write,
                path: "/w/a".to_owned(),
            },
            FileUse {
                access: FileAccess::Delete,
                path: "/w/b".to_owned(),
            },
        ],
        input: None,
    };
    expect_that!(decide(patch), eq(Deny));
    expect_that!(decide(tool("mcp:github/search")), eq(Allow));
    expect_that!(decide(tool("mcp:agentmux/prune")), eq(Defer));
    expect_that!(decide(file("search", FileAccess::Search, "/w")), eq(Defer));
    Ok(())
}

/// An example names every access a tool makes to its file, so an edit's example reads and
/// writes as the edit itself does.
#[gtest]
fn tool_examples_name_each_access() -> Result<()> {
    let policy = Policy::parse(indoc! {r#"
        [[rule]]
        access = "read"
        when = "inside(home)"
        then = "ask"
        examples = [
          { tool = "edit", access = ["read", "write"], path = "/h/.netrc", expect = "ask" },
          { tool = "edit", access = "write", path = "/h/.netrc", expect = "harness" },
        ]
    "#})?;
    let failures: Vec<Option<String>> = policy
        .check_examples()
        .into_iter()
        .map(|failure| failure.command)
        .collect();
    expect_that!(failures, is_empty());
    Ok(())
}
