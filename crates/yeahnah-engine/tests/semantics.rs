//! The plan's semantics, case by case: the walk, paths, dialects, file tools and allow.

use std::collections::BTreeMap;

use googletest::prelude::*;
use yeahnah_engine::{
    AbsPath, Action, Context, Decision, Dialect, Entry, FileAccess, Filesystem, Policy, Request,
    Truth,
};

/// A policy with one rule per kind of protection the tests below exercise.
const POLICY: &str = r#"
[locations]
git_dirs = ["**/.git", "**/.git/**"]
secrets = ["**/.env"]
irreplaceable = ["/", "~"]
programs = ["/usr/bin/*"]

[fixture]
paths = ["/w/.git/HEAD", "/w/build/out.o", "/w/settings", "/w/config/", "/etc/hosts"]
executables = ["/usr/bin/ls", "/usr/bin/git", "/usr/bin/timeout"]
links = { "/w/.env" = "settings", "/w/out" = "/etc" }
devices = ["/dev/null"]

[[rule]]
decision = "always_deny"
run = "git push"
if_any = ["force"]

[[rule]]
decision = "always_deny"
run = "git clean"
if_any = ["force"]

[[rule]]
decision = "allow"
run = "ls"

[[rule]]
decision = "allow"
run = "git status"

[[path]]
decision = "ask_user"
effect = ["write", "delete"]
inside = "git_dirs"

[[path]]
decision = "ask_user"
effect = "read"
inside = "secrets"

[[path]]
decision = "ask_user"
effect = ["write", "delete"]
outside = ["workspace", "tmp"]

[[path]]
decision = "always_deny"
effect = "delete"
inside = "irreplaceable"
"#;

fn policy() -> Result<Policy> {
    Ok(Policy::parse(POLICY)?)
}

/// Asserts the decision for each command in the example context.
fn assert_decisions(cases: &[(&str, Decision)]) -> Result<()> {
    let policy = policy()?;
    for &(command, expected) in cases {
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

/// Each path through a fork is decided on its own, so one bad branch is enough.
#[gtest]
fn forks_keep_choices_together() -> Result<()> {
    assert_decisions(&[
        (
            "if p; then t=build; else t=.git; fi; rm -rf \"$t\"",
            Decision::AskUser,
        ),
        // The shell writes a redirection itself, so the assignment reaches no program.
        ("t=build; : > \"$t/x\"", Decision::LetHarnessDecide),
        ("t=.git; : > \"$t/x\"", Decision::AskUser),
        (
            "case $x in a) t=.git;; *) t=build;; esac; rm -rf \"$t\"",
            Decision::AskUser,
        ),
    ])?;
    Ok(())
}

/// `&&` runs the next command only where the first worked; `;` runs it either way.
#[gtest]
fn sequencing_follows_success() -> Result<()> {
    assert_decisions(&[
        ("cd .. && rm -rf w2", Decision::AskUser),
        // `nowhere` does not exist, so the delete never runs.
        ("cd nowhere && rm -rf ../x", Decision::LetHarnessDecide),
        ("cd nowhere; rm -rf ../x", Decision::AskUser),
        // Even an existing directory may refuse entry, so `cd` can always fail.
        ("cd build || rm -rf /", Decision::AlwaysDeny),
    ])?;
    Ok(())
}

/// The kernel resolves a relative path from the directory a `cd` entered, while `cd ..` goes
/// back along the name.
#[gtest]
fn cd_keeps_the_name_and_the_directory() -> Result<()> {
    assert_decisions(&[
        // `out` leads to `/etc`, so `../hosts` from there is `/hosts`.
        ("cd out && rm -f ../hosts", Decision::AskUser),
        ("cd out && cd .. && rm -f hosts", Decision::LetHarnessDecide),
        ("cd -P out && cd .. && rm -f hosts", Decision::AskUser),
    ])?;
    Ok(())
}

/// A subshell's directory change stays inside it, while the last pipeline stage may run in the
/// current shell.
#[gtest]
fn scopes_isolate_state() -> Result<()> {
    assert_decisions(&[
        ("(cd ..); rm -rf x", Decision::LetHarnessDecide),
        ("echo $(cd ..); rm -rf x", Decision::LetHarnessDecide),
        ("echo | cd ..; rm -rf x", Decision::AskUser),
    ])?;
    Ok(())
}

/// A function body counts where it is called, and a non-literal command name is opaque.
#[gtest]
fn functions_run_at_their_calls() -> Result<()> {
    assert_decisions(&[
        ("f() { rm -rf /; }", Decision::LetHarnessDecide),
        ("f() { rm -rf /; }; f", Decision::AlwaysDeny),
        ("$f", Decision::AskUser),
        (
            "d=build; f() { local d=.git; }; f; : > \"$d/x\"",
            Decision::LetHarnessDecide,
        ),
        ("f() { f; }; f", Decision::AskUser),
        // Two definitions that print alike are still two functions.
        (
            "if p; then f() { true >.git1 >y; }; else f() { true >.git 1>y; }; fi; f",
            Decision::AskUser,
        ),
    ])?;
    Ok(())
}

/// Loops run in order over a literal list, and any other loop is opaque.
#[gtest]
fn loops_follow_literal_lists() -> Result<()> {
    assert_decisions(&[
        (
            "for d in build .git; do rm -rf \"$d\"; done",
            Decision::AskUser,
        ),
        (
            "for x in .git build; do :; done; : > \"$x/y\"",
            Decision::LetHarnessDecide,
        ),
        (
            "for x in build .git; do :; done; : > \"$x/y\"",
            Decision::AskUser,
        ),
        // A jump out of the loop leaves `x` at a value the walk did not follow to the end.
        (
            "for x in .git build; do break; done; : > \"$x/y\"",
            Decision::AskUser,
        ),
        ("while true; do rm -rf build; done", Decision::AskUser),
        // The commands inside an opaque loop still get their rules.
        ("while p; do git push -f; done", Decision::AlwaysDeny),
    ])?;
    Ok(())
}

/// A `case` pattern expands only after the bodies before it, and a short-circuit test runs
/// its right side only on some paths.
#[gtest]
fn conditional_expansions_run_in_order() -> Result<()> {
    assert_decisions(&[
        (
            "case $x in a) rm -rf \"$d\";; ${d:=/}) ;; esac",
            Decision::AskUser,
        ),
        (
            "unset d; [[ -n $x && ${d:=build} ]]; rm -rf \"${d:-.git}\"",
            Decision::AskUser,
        ),
        // Each path's here-string feeds its own shell.
        (
            "if p; then c='git push -f'; else c=true; fi; { sh; } <<< \"$c\"",
            Decision::AlwaysDeny,
        ),
    ])?;
    Ok(())
}

/// The shell performs redirections whatever the command, globbing their targets, and only a
/// device the filesystem shows is no file.
#[gtest]
fn redirections_act_on_their_own() -> Result<()> {
    assert_decisions(&[
        ("command -v ls > ../x", Decision::AskUser),
        ("echo hi > .gi*", Decision::AskUser),
        ("echo hi > /dev/null", Decision::LetHarnessDecide),
        ("echo hi > /dev/nul*", Decision::LetHarnessDecide),
    ])?;
    Ok(())
}

/// Environment changes reach the programs a command runs, which no model covers, and a
/// trap runs later in a state the walk cannot see.
#[gtest]
fn hidden_code_is_opaque() -> Result<()> {
    assert_decisions(&[
        ("FOO=1 ls", Decision::AskUser),
        ("export FOO=1; ls", Decision::AskUser),
        // The shell may read `FOO` for itself, while `CDPATH` is not in the environment and
        // the walk reads it as the shell does.
        ("FOO=1; ls", Decision::AskUser),
        ("CDPATH=x; ls", Decision::Allow),
        // A temporary assignment reaches only the function's own programs.
        ("f() { ls; }; CDPATH=x f", Decision::AskUser),
        ("f() { CDPATH=y; }; CDPATH=x f; ls", Decision::Allow),
        ("trap 'rm -rf build' EXIT", Decision::AskUser),
        ("readonly d=build; d=/; rm -rf \"$d\"", Decision::AskUser),
    ])?;
    Ok(())
}

/// brush reads these differently from bash, so they are opaque rather than trusted.
#[gtest]
fn parser_misreads_are_opaque() -> Result<()> {
    assert_decisions(&[
        ("ls<(:)", Decision::AskUser),
        // The whole command is opaque, so even a force push only asks.
        ("{fd}>/dev/null git push --force", Decision::AskUser),
        ("{fd}>/dev/null ls", Decision::AskUser),
        ("a=()./x", Decision::AskUser),
        ("a[ 0 ]=1 ls", Decision::AskUser),
    ])?;
    Ok(())
}

/// Literal assignments propagate; everything else is unknown.
#[gtest]
fn variables_are_literal_or_unknown() -> Result<()> {
    assert_decisions(&[
        ("d=/; rm -rf \"$d\"", Decision::AlwaysDeny),
        ("rm -rf \"$d\"", Decision::AskUser),
        ("rm -rf \"$HOME\"", Decision::AlwaysDeny),
        ("d=${d:-/}; rm -rf \"$d\"", Decision::AlwaysDeny),
    ])?;
    Ok(())
}

/// A variable the shell did not start with stays in the shell until it is exported, unless the
/// shell reads it for itself, as it may read any name with an upper-case letter and zsh reads
/// `path`.
#[gtest]
fn plain_variables_stay_in_the_shell() -> Result<()> {
    assert_decisions(&[
        ("x=build; rm -rf \"$x\"", Decision::LetHarnessDecide),
        ("x=../o; rm -rf \"$x\"", Decision::AskUser),
        (
            "for f in a b; do wc -l \"$f\"; done",
            Decision::LetHarnessDecide,
        ),
        ("x=1; ls", Decision::Allow),
        ("export x=1; ls", Decision::AskUser),
        ("PATH=/w; ls", Decision::AskUser),
        ("X=1; ls", Decision::AskUser),
        ("path=/w; ls", Decision::AskUser),
    ])?;
    Ok(())
}

/// grep and rg read the trees below the directories they search, and an argv their models
/// cannot read may reach any tree, as `--directories=recurse` makes grep do.
#[gtest]
fn searches_read_trees() -> Result<()> {
    assert_decisions(&[
        ("grep -rn TODO .", Decision::AskUser),
        ("grep -rn TODO config", Decision::LetHarnessDecide),
        ("grep --directories=recurse TODO .", Decision::AskUser),
        ("rg TODO config", Decision::LetHarnessDecide),
        ("rg TODO", Decision::AskUser),
        ("rg --search-zip TODO config", Decision::AskUser),
    ])?;
    Ok(())
}

/// sed's argv is read as GNU and BSD read it, so `-i ''` may be BSD's empty suffix, and its
/// script is read only as far as the model lists its commands.
#[gtest]
fn sed_reads_both_ways() -> Result<()> {
    assert_decisions(&[
        ("sed -i s/a/b/ ../x", Decision::AskUser),
        ("sed -i.bak s/a/b/ build/out.o", Decision::LetHarnessDecide),
        ("sed -i '' 's/a/b/w ../x' settings", Decision::AskUser),
        ("sed -n '1i\\header' settings", Decision::LetHarnessDecide),
        ("sed 'r ../x' settings", Decision::LetHarnessDecide),
        ("sed -f script.sed settings", Decision::AskUser),
        ("sed 'v' settings", Decision::AskUser),
    ])?;
    Ok(())
}

/// A recursive effect reaches what is inside the directory.
#[gtest]
fn recursive_effects_reach_inside() -> Result<()> {
    assert_decisions(&[
        ("rm -rf .", Decision::AskUser),
        ("rm -rf build", Decision::LetHarnessDecide),
        ("rm build/out.o", Decision::LetHarnessDecide),
    ])?;
    Ok(())
}

/// A location rule matches a path by its name or by what it resolves to, and a restricting
/// one ignores case.
#[gtest]
fn names_and_objects_both_match() -> Result<()> {
    assert_decisions(&[
        // `.env` links to `settings`, and reading it still matches the `.env` rule.
        ("cat .env", Decision::AskUser),
        ("cat .ENV", Decision::AskUser),
        // `cp` into a directory writes the name inside it, through a link there.
        ("cp settings out", Decision::AskUser),
        // `out` links to `/etc`, so a delete through it lands outside the workspace.
        ("rm -f out/hosts", Decision::AskUser),
        // `rm` acts on the link itself.
        ("rm -f out", Decision::LetHarnessDecide),
        ("rm -f out/", Decision::AskUser),
    ])?;
    Ok(())
}

/// A later path through something an earlier command changed is unknown.
#[gtest]
fn changes_invalidate_later_resolution() -> Result<()> {
    assert_decisions(&[
        ("ln -sfn /etc link && rm -f link/hosts", Decision::AskUser),
        ("rm -f link/hosts", Decision::LetHarnessDecide),
        ("touch config/.env && cat config/.*", Decision::AskUser),
        ("cat config/.*", Decision::LetHarnessDecide),
        // A glob lists the directory a link leads to, which a change through another name
        // may have changed.
        ("touch /etc/.env; cat out/.*", Decision::AskUser),
    ])?;
    Ok(())
}

/// The commands before a syntax error run; the rest is opaque, and so is every command after
/// one that changed how the shell parses or expands, from the next command on.
#[gtest]
fn parse_errors_and_parser_state() -> Result<()> {
    assert_decisions(&[
        ("git push -f\nif", Decision::AlwaysDeny),
        ("echo ok; if", Decision::AskUser),
        // bash's reading is opaque after the change, while zsh has no `shopt` and pushes.
        ("shopt -s extglob\nrm -rf build", Decision::AskUser),
        ("shopt -s extglob\ngit push -f", Decision::AlwaysDeny),
        // `*` matches `.env` once dotglob is on, from the next command in the same list.
        ("shopt -s dotglob; cat *", Decision::AskUser),
        ("set -f; rm *", Decision::AskUser),
        // An option that only stops early changes nothing.
        ("set -eu; cat *", Decision::LetHarnessDecide),
    ])?;
    Ok(())
}

/// Substitutions inside words, operators and arithmetic run.
#[gtest]
fn words_and_arithmetic_run_code() -> Result<()> {
    assert_decisions(&[
        ("echo $(( $(git push -f) ))", Decision::AlwaysDeny),
        ("echo ${x:-$(git push -f)}", Decision::AlwaysDeny),
        ("echo ${x#$(git push -f)}", Decision::AlwaysDeny),
        ("(( a[$(git push -f)] ))", Decision::AlwaysDeny),
        ("echo ${ git push -f; }", Decision::AskUser),
        ("(( n + 1 ))", Decision::AskUser),
        ("n=2; (( n + 1 ))", Decision::LetHarnessDecide),
        // The subscript runs before bash looks at the operand, whatever the operand.
        (
            "echo \"${a[$(git push -f)]:-$(printf x)}\"",
            Decision::AlwaysDeny,
        ),
        (
            "echo \"${a[$(git push -f)]:+$(printf x)}\"",
            Decision::AlwaysDeny,
        ),
        (
            "echo \"${a[$(git push -f)]:?$(printf x)}\"",
            Decision::AlwaysDeny,
        ),
        ("echo \"${a[$(git push -f)]:=x}\"", Decision::AlwaysDeny),
        // An indirect expansion may evaluate a subscript the value names.
        ("echo \"${!x}\"", Decision::AskUser),
        // A plain-text operand is followed exactly, and any other is an unknown word.
        (": > \"${CDPATH-build}/x\"", Decision::LetHarnessDecide),
        (": > \"${CDPATH-$PWD}/x\"", Decision::AskUser),
    ])?;
    Ok(())
}

/// A shell started without a script runs its stdin, which is code when it is literal.
#[gtest]
fn programs_on_stdin() -> Result<()> {
    assert_decisions(&[
        ("sh", Decision::AskUser),
        ("sh < script.sh", Decision::AskUser),
        ("echo 'git push -f' | sh", Decision::AlwaysDeny),
        ("printf 'git push -f' | sh", Decision::AskUser),
    ])?;
    Ok(())
}

/// Exceeding a budget is opaque.
#[gtest]
fn bounds_are_opaque() -> Result<()> {
    let long = "true; ".repeat(5000);
    let nested = format!("{}true{}", "(".repeat(70), ")".repeat(70));
    let prefixes = format!("{}ls", "command ".repeat(5000));
    assert_decisions(&[
        (long.as_str(), Decision::AskUser),
        (nested.as_str(), Decision::AskUser),
        (prefixes.as_str(), Decision::Allow),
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
        "x='{inner}'; {}eval \"$x\"{}",
        "( ".repeat(half),
        " )".repeat(half)
    );
    expect_that!(
        policy()?.decide_example(&combined).decision,
        eq(Decision::Allow)
    );
    let deeper = format!("{}ls{}", "( ".repeat(70), " )".repeat(70));
    expect_that!(
        policy()?.decide_example(&deeper).decision,
        eq(Decision::AskUser)
    );
    Ok(())
}

/// A form outside what a step reads exactly is unknown, never a guess.
#[gtest]
fn unread_forms_are_unknown() -> Result<()> {
    assert_decisions(&[
        // `cd` with an option it does not read, or to `$OLDPWD`, enters an unknown directory.
        ("cd -e build && rm -rf x", Decision::AskUser),
        ("cd - && rm -rf x", Decision::AskUser),
        ("cd -- build && rm -rf x", Decision::LetHarnessDecide),
        // A bracket expression the matcher cannot represent may match anything.
        ("rm -rf [[:alpha:]]*", Decision::AskUser),
        ("rm -rf [b]uild", Decision::LetHarnessDecide),
        // A relative path from a directory `find` picks may lead anywhere through a symlink.
        ("find . -name x -execdir cat .env \\;", Decision::AskUser),
        // A value attached to a short option, or after `=`, may be a path.
        ("tool -o/etc/passwd", Decision::AskUser),
        ("make DESTDIR=/usr install", Decision::AskUser),
        // An unknown `-mindepth` may be zero, which deletes the start point too.
        ("find ~ -mindepth \"$n\" -delete", Decision::AskUser),
        ("find ~ -mindepth 0 -delete", Decision::AlwaysDeny),
        // The message of `${HOME:?…}` is not expanded, so `y` may or may not be assigned.
        (
            "unset y; : \"${HOME:?${y:=build}}\"; : > \"${y-.git}/x\"",
            Decision::AskUser,
        ),
        // An unknown word may be several, and so may hold the wrapper's command.
        ("nice $x --help", Decision::AskUser),
        // A lone `-` empties the environment of the command env runs.
        ("env - git push -f", Decision::AlwaysDeny),
        ("env - ls", Decision::AskUser),
        // Assignments before a builtin may stay after it, as in POSIX `sh`, or not.
        (
            "CDPATH=.git :; : > \"${CDPATH-build}/y\"",
            Decision::AskUser,
        ),
        (": > \"${CDPATH-build}/y\"", Decision::LetHarnessDecide),
        ("IFS=, read -r a b <<< x", Decision::AskUser),
        // zsh forms brush reads as text or as something else.
        ("rm -rf $PWD:h:h", Decision::AskUser),
        ("rm -rf $HOME[1]", Decision::AskUser),
        ("rm -rf ${(f)x}", Decision::AskUser),
        ("repeat 1 git push -f", Decision::AskUser),
        ("ls <1-3> x", Decision::AskUser),
        // brush keeps the escapes of a backquoted body in double quotes.
        ("echo \"`rm -rf \\\"$HOME\\\"`\"", Decision::AskUser),
    ])
}

/// The identity of a program is the file the shell runs: past any symlink, and past a file
/// in an earlier `PATH` directory that nobody may execute.
#[gtest]
fn identity_is_the_file_that_runs() -> Result<()> {
    let policy = Policy::parse(
        r#"
        [locations]
        programs = ["/usr/bin/*"]
        [fixture]
        paths = ["/usr/bin/cat"]
        executables = ["/bin/cat", "/w/ls", "/usr/bin/tool"]
        links = { "/usr/bin/ls" = "/w/ls" }
        [[rule]]
        decision = "allow"
        run = "ls"
        [[rule]]
        decision = "allow"
        run = "cat"
        [[rule]]
        decision = "allow"
        run = "tool"
        "#,
    )?;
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

/// `find` matches its start point unless a test before the action can rule it out.
#[gtest]
fn find_matches_its_start_point() -> Result<()> {
    assert_decisions(&[
        ("find / -delete", Decision::AlwaysDeny),
        ("find / -delete -name x", Decision::AlwaysDeny),
        ("find / -true -delete", Decision::AlwaysDeny),
        ("find / -name x -delete", Decision::AskUser),
        ("find ~ -mindepth 1 -delete", Decision::AskUser),
        ("find . -maxdepth 0 -exec rm -rf {} +", Decision::AskUser),
        // Through symlinks a match can be anywhere, and an operator is not modeled.
        ("find -L build -name x -delete", Decision::AskUser),
        ("find build -name x -o -name y -delete", Decision::AskUser),
    ])
}

/// A wrapper mode that starts programs the model cannot see is opaque.
#[gtest]
fn wrappers_hide_nothing() -> Result<()> {
    assert_decisions(&[
        ("echo / | xargs rm -rf", Decision::AlwaysDeny),
        ("echo build | xargs -n1 rm -rf", Decision::AskUser),
        ("env -S 'git push -f'", Decision::AskUser),
        ("strace -o '|rm -rf build' ls", Decision::AskUser),
        ("node --require ./x.js app.js", Decision::AskUser),
        ("grep -r x build", Decision::LetHarnessDecide),
        ("grep -R x .", Decision::AskUser),
    ])
}

/// Allow needs every execution allowed and nothing opaque; wrappers need no allow of their own.
#[gtest]
fn allow_needs_the_whole_call() -> Result<()> {
    assert_decisions(&[
        ("ls -la", Decision::Allow),
        ("timeout 5 ls", Decision::Allow),
        ("ls && git status", Decision::Allow),
        ("ls | wc -l", Decision::LetHarnessDecide),
        // A file named `ls` is not the program.
        ("./ls", Decision::LetHarnessDecide),
        ("ls; $x", Decision::AskUser),
        ("ls > ../x", Decision::AskUser),
        // A program found elsewhere through `PATH`, or not found, is not the trusted one, and
        // the changed `PATH` reaches what the program runs.
        ("PATH=/w ls", Decision::AskUser),
        ("PATH=/w; ls", Decision::AskUser),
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
    }
}

fn decide(action: Action) -> Result<Decision> {
    let request = Request {
        action,
        context: context(),
    };
    Ok(yeahnah_engine::decide(&policy()?, &request, &OneFile).decision)
}

fn shell(command: &str, shells: &[Dialect]) -> Action {
    Action::Shell {
        command: command.to_owned(),
        shells: shells.to_vec(),
    }
}

/// Each candidate shell reads the command; deny and ask take the union of the readings.
#[gtest]
fn dialects_are_read_separately() -> Result<()> {
    expect_that!(
        decide(shell("=git push --force", &[Dialect::Bash]))?,
        eq(Decision::LetHarnessDecide)
    );
    expect_that!(
        decide(shell("=git push --force", &[Dialect::Zsh]))?,
        eq(Decision::AskUser)
    );
    expect_that!(
        decide(shell("noglob git push --force", &[Dialect::Bash]))?,
        eq(Decision::LetHarnessDecide)
    );
    expect_that!(
        decide(shell("noglob git push --force", &[Dialect::Zsh]))?,
        eq(Decision::AlwaysDeny)
    );
    expect_that!(
        decide(shell(
            "noglob git push --force",
            &[Dialect::Bash, Dialect::Zsh]
        ))?,
        eq(Decision::AlwaysDeny)
    );
    expect_that!(
        decide(shell("ls", &[Dialect::Unmodeled("pwsh".to_owned())]))?,
        eq(Decision::AskUser)
    );
    expect_that!(
        decide(shell("ls", &[Dialect::Bash, Dialect::Sh]))?,
        eq(Decision::Allow)
    );
    Ok(())
}

/// What the context does not report stays unknown: `CDPATH` may send a relative `cd` anywhere,
/// and a device the filesystem does not show is a file.
#[gtest]
fn unreported_state_is_unknown() -> Result<()> {
    let bash = |command| shell(command, &[Dialect::Bash]);
    expect_that!(decide(bash("cd sub && rm -f x"))?, eq(Decision::AskUser));
    expect_that!(
        decide(bash("cd ./sub && rm -f x"))?,
        eq(Decision::LetHarnessDecide)
    );
    expect_that!(decide(bash("echo hi > /dev/null"))?, eq(Decision::AskUser));
    Ok(())
}

/// File tools go through the same path rules.
#[gtest]
fn file_tools_use_path_rules() -> Result<()> {
    let file = |access, path: &str| Action::File {
        access,
        path: path.to_owned(),
    };
    expect_that!(
        decide(file(FileAccess::Read, "/w/.env"))?,
        eq(Decision::AskUser)
    );
    expect_that!(
        decide(file(FileAccess::Read, "/w/README.md"))?,
        eq(Decision::LetHarnessDecide)
    );
    expect_that!(
        decide(file(FileAccess::Write, "/etc/hosts"))?,
        eq(Decision::AskUser)
    );
    expect_that!(
        decide(file(FileAccess::Write, "src/main.rs"))?,
        eq(Decision::LetHarnessDecide)
    );
    expect_that!(
        decide(file(FileAccess::Write, "/w/.git/config"))?,
        eq(Decision::AskUser)
    );
    // A content search reads every file below the directory, `.env` included.
    expect_that!(
        decide(file(FileAccess::Search, "/w"))?,
        eq(Decision::AskUser)
    );
    expect_that!(
        decide(file(FileAccess::List, "/w"))?,
        eq(Decision::LetHarnessDecide)
    );
    Ok(())
}

/// An unknown fact makes a deny rule ask, while a definite one decides whatever else is
/// unknown.
#[gtest]
fn definite_facts_win_over_unknown_ones() -> Result<()> {
    assert_decisions(&[
        // After `--` the unknown word can only be a refspec, so the force stands.
        ("git push -f -- origin \"$target\"", Decision::AlwaysDeny),
        // Before it, the word may be `--no-force`.
        ("git push -f \"$target\"", Decision::AskUser),
        ("git push \"$target\"", Decision::AskUser),
        ("git \"$sub\" --force", Decision::AskUser),
        // Configuration decides what a push without a refspec does, or with one without a
        // colon, which goes through the remote's push mapping, and whether clean needs -f.
        ("git push", Decision::AskUser),
        ("git push origin main", Decision::AskUser),
        ("git push origin main:main", Decision::LetHarnessDecide),
        ("git clean", Decision::AskUser),
        ("git clean -n", Decision::LetHarnessDecide),
        // Configuration from the command line can run programs.
        ("git -c core.pager=less status", Decision::AskUser),
    ])?;
    Ok(())
}

/// A policy split over files decides as one, in any order: each rule sees every file's
/// locations, and decisions combine by strength.
#[gtest]
fn files_combine_in_any_order() -> Result<()> {
    let locations = (
        "locations.toml",
        r#"
        [locations]
        secrets = ["**/.env"]
        programs = ["/usr/bin/*"]
        [fixture]
        executables = ["/usr/bin/cat", "/usr/bin/git"]
        "#,
    );
    let ask = (
        "ask.toml",
        r#"
        [[path]]
        decision = "ask_user"
        effect = "read"
        inside = "secrets"
        "#,
    );
    let rules = (
        "rules.toml",
        r#"
        [[rule]]
        decision = "allow"
        run = "cat"
        [[rule]]
        decision = "always_deny"
        run = "git push"
        if_any = ["force"]
        "#,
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

/// A configuration file that `RIPGREP_CONFIG_PATH` names can give rg any option, `--pre`
/// among them, so the run is opaque unless `--no-config` keeps rg from reading it.
#[gtest]
fn rg_reads_its_configuration() -> Result<()> {
    let mut context = context();
    context.exported.insert("RIPGREP_CONFIG_PATH".to_owned());
    let decide = |command: &str| -> Result<Decision> {
        let request = Request {
            action: shell(command, &[Dialect::Bash]),
            context: context.clone(),
        };
        Ok(yeahnah_engine::decide(&policy()?, &request, &OneFile).decision)
    };
    expect_that!(decide("rg x src")?, eq(Decision::AskUser));
    expect_that!(
        decide("rg --no-config x src")?,
        eq(Decision::LetHarnessDecide)
    );
    Ok(())
}

/// A negative example fails on a matching condition even where the program is not trusted,
/// so the allow would not apply.
#[gtest]
fn negative_examples_see_untrusted_matches() -> Result<()> {
    let policy = Policy::parse(
        r#"
        [locations]
        programs = ["/usr/bin/*"]
        [[rule]]
        decision = "allow"
        run = "ls"
        not_match = ["./ls", "cat x"]
        "#,
    )?;
    let failures: Vec<String> = policy
        .check_examples()
        .into_iter()
        .map(|failure| failure.command)
        .collect();
    expect_that!(failures, elements_are![eq(&"./ls")]);
    Ok(())
}

/// Examples catch a rule that does not decide what it claims.
#[gtest]
fn broken_examples_are_reported() -> Result<()> {
    let policy = Policy::parse(
        r#"
        [[rule]]
        decision = "always_deny"
        run = "git push"
        if_any = ["force"]
        match = ["git push origin main", { command = "git push $FLAGS", expect = "unknown" }]
        not_match = ["git push -f"]
        "#,
    )?;
    let failures: BTreeMap<String, String> = policy
        .check_examples()
        .into_iter()
        .map(|failure| (failure.command, failure.problem))
        .collect();
    expect_that!(
        failures.keys().collect::<Vec<_>>(),
        unordered_elements_are![eq(&"git push origin main"), eq(&"git push -f")]
    );
    Ok(())
}
