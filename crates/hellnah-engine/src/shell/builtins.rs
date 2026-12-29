//! Builtins: which names a dialect runs in the shell itself, and what the ones that change the
//! shell's own state do, such as `cd`, `eval`, `source`, assignments and options.
//!
//! A builtin runs in the shell, so a builtin the walk does not model may change anything the
//! walk tracks, and is opaque.

use super::command::{is_declaration, logical_place, physical_place};
use super::misread::is_name;
use super::state::{Cwd, Outcomes, State, Value};
use super::walk::{Ran, Walker};
use crate::execution::{Arg, Content, EffectKind, Operation, Recursion, Stream};
use crate::models::{
    EffectSpec, READ_ONLY, is_plain_letter, is_plain_option, is_plain_shopt_option, names_option,
};
use crate::path::Place;
use crate::request::Dialect;
use crate::truth::Truth;

/// The builtins of bash 5.2, as `compgen -b` lists them.
const BASH: &str = "\
    . : [ alias bg bind break builtin caller cd command compgen complete compopt continue \
    declare dirs disown echo enable eval exec exit export false fc fg getopts hash help \
    history jobs kill let local logout mapfile popd printf pushd pwd read readarray readonly \
    return set shift shopt source suspend test times trap true type typeset ulimit umask \
    unalias unset wait";

/// The builtins of zsh 5.9, as `${(k)builtins}` lists them.
const ZSH: &str = "\
    - . : [ alias autoload bg bindkey break builtin bye cd chdir command compadd \
    comparguments compcall compctl compdescribe compfiles compgroups compquote compset \
    comptags comptry compvalues continue declare dirs disable disown echo echotc echoti \
    emulate enable eval exec exit export false fc fg float functions getln getopts hash \
    history integer jobs kill let limit local log logout noglob popd print printf private \
    pushd pushln pwd r read readonly rehash return sched set setopt shift source suspend test \
    times trap true ttyctl type typeset ulimit umask unalias unfunction unhash unlimit unset \
    unsetopt vared wait whence where which zcompile zformat zle zmodload zparseopts \
    zregexparse zstyle";

/// Builtins that change nothing the walk tracks and run no code, so their models give their
/// effects as for a program.
const PLAIN: &str = "\
    : [ test true false echo printf print pwd exit bye logout times type which whence \
    where ulimit unlimit limit umask kill jobs disown suspend fg bg dirs history log ttyctl \
    echotc echoti rehash help caller bind complete compopt";

fn listed(list: &str, name: &str) -> bool {
    list.split_whitespace().any(|listed| listed == name)
}

/// The forms of `cd` with a known target.
enum CdTarget {
    /// `cd` alone, which enters `$HOME`.
    Home,
    /// `cd DIR`, `cd -- DIR`, or either after `-L` or, with `physical`, `-P`.
    Dir { text: String, physical: bool },
}

/// Returns the target of a `cd` argv, or `None` for any form but `cd`, `cd DIR`, `cd -- DIR`
/// and those after one `-L` or `-P`.
///
/// `-` is `$OLDPWD`, even after `--`, which bash enters as a `DIR` written out and zsh keeps
/// as its previous directory; `oldpwd` is its text where it is known and not empty. zsh reads
/// any other name starting with `+` or `-` as a directory stack entry even after `--`, so that
/// is no known target.
fn cd_target(args: &[Arg], dialect: &Dialect, oldpwd: Option<String>) -> Option<CdTarget> {
    let words: Vec<&str> = args.iter().map(Arg::literal).collect::<Option<_>>()?;
    let (physical, rest) = match words.as_slice() {
        [] => return Some(CdTarget::Home),
        ["-P", rest @ ..] => (true, rest),
        ["-L", rest @ ..] | rest => (false, rest),
    };
    let (text, ended) = match rest {
        [text] => (*text, false),
        ["--", text] => (*text, true),
        _ => return None,
    };
    if text == "-" {
        return oldpwd.map(|text| CdTarget::Dir { text, physical });
    }
    let stack = *dialect == Dialect::Zsh && text.starts_with(['+', '-']);
    let option = !ended && text.starts_with('-');
    if text.is_empty() || stack || option {
        return None;
    }
    Some(CdTarget::Dir {
        text: text.to_owned(),
        physical,
    })
}

/// Returns whether `pushd` or `popd` with these words surely changes directory, and so sets
/// `OLDPWD`: with directories, `--`, a `pushd` rotation such as `+1`, or `popd +0`, which pops
/// the top. An option such as `-n` may edit the stack alone, or be one the shell rejects, and
/// `popd` of another entry edits the stack alone.
fn stack_moves(name: &str, args: &[Arg]) -> bool {
    args.iter().all(|arg| match arg.literal() {
        None => false,
        Some("--" | "+0") => true,
        Some(text) => match text.strip_prefix(['+', '-']) {
            None => true,
            Some(digits) => {
                name == "pushd"
                    && !digits.is_empty()
                    && digits.bytes().all(|byte| byte.is_ascii_digit())
            }
        },
    })
}

/// Returns whether `CDPATH` is skipped for a `cd` target, as for a name that starts with `/`,
/// `./` or `../`, or is `.` or `..`.
fn skips_cdpath(text: &str) -> bool {
    text.starts_with('/')
        || matches!(text, "." | "..")
        || text.starts_with("./")
        || text.starts_with("../")
}

impl Walker<'_, '_> {
    /// Returns whether a name is a builtin of the dialect, which runs ahead of any program of
    /// that name.
    ///
    /// `sh` may be dash or bash, so both shells' builtins count there: bash's, and dash's
    /// `chdir`.
    pub(super) fn is_builtin(&self, name: &str) -> bool {
        match &self.dialect {
            Dialect::Bash => listed(BASH, name),
            Dialect::Sh => listed(BASH, name) || name == "chdir",
            Dialect::Zsh => listed(ZSH, name),
            Dialect::Unmodeled(_) => false,
        }
    }

    /// Returns whether a name is a keyword of zsh that brush reads as a command name, such as
    /// `repeat 3 git push -f`.
    pub(super) fn is_unread_keyword(&self, name: &str) -> bool {
        self.dialect == Dialect::Zsh
            && matches!(name, "repeat" | "foreach" | "end" | "select" | "always")
    }

    /// Runs a builtin that acts on the shell, or returns `None` for one that does not.
    pub(super) fn builtin(
        &mut self,
        mut state: State,
        name: &str,
        args: &[Arg],
        stdin: &Stream,
    ) -> Option<Ran> {
        let outcomes = match name {
            "cd" | "pushd" | "popd" | "chdir" => {
                self.emit_builtin(&state, name, args, &[], Vec::new());
                self.cd(state, name, args)
            }
            // Text that only sets and unsets variables, of names the walk does not know, where
            // `export` and `unset` are the builtins.
            "eval"
                if matches!(self.dialect, Dialect::Bash | Dialect::Zsh)
                    && matches!(args, [word] if word.content() == Some(Content::Edits))
                    && ["export", "unset"].iter().all(|name| {
                        !state.functions.contains_key(*name) && !state.aliases.contains(*name)
                    }) =>
            {
                self.emit_builtin(&state, name, args, &[], Vec::new());
                state.clobber_vars();
                Outcomes::both(vec![state])
            }
            "eval" => {
                let words: Option<Vec<&str>> = args.iter().map(Arg::literal).collect();
                match words {
                    // A first word with a dash may be an option or `--`, which bash drops.
                    Some(words) if !words.first().is_some_and(|word| word.starts_with('-')) => {
                        let dialect = self.dialect.clone();
                        return Some(self.run_code(&words.join(" "), &dialect, state, stdin));
                    }
                    Some(_) | None => {
                        self.emit_dynamic_code(&state, "eval", args);
                        self.stop(state, "eval of code that is not literal")
                            .outcomes
                    }
                }
            }
            "source" | "." => {
                // A name without a slash is searched in `PATH` first.
                let script = match args.first() {
                    Some(Arg::Literal(text)) if text.contains('/') => Arg::Literal(text.clone()),
                    Some(_) | None => Arg::unknown(),
                };
                let execute = EffectSpec {
                    kind: EffectKind::Execute,
                    path: script,
                    recursion: Recursion::No,
                    follow: true,
                    inside: false,
                    operation: Operation::Any,
                };
                // A script made while the command runs is made code, and one read through a
                // descriptor or the environment may be.
                let dynamic = if matches!(args.first(), Some(Arg::Pipe(Stream::Produced))) {
                    Truth::Yes
                } else if self.passes_made_text(&state) {
                    Truth::Unknown
                } else {
                    Truth::No
                };
                let facts = vec![(crate::models::DYNAMIC_CODE, dynamic)];
                self.emit_builtin(&state, name, args, &[execute], facts);
                // The script runs in this shell and can change anything in it.
                self.stop(state, "a script the walk does not read").outcomes
            }
            "exit" => {
                self.emit_builtin(&state, name, args, &[], Vec::new());
                if let Some(succeeded) = exit_status(args) {
                    Outcomes::ended(succeeded, state.changes)
                } else {
                    // bash goes on after `exit abc` or `exit 1 2` while dash exits, and they
                    // read a status beyond 255 differently.
                    self.stop(state, "an exit the shells read differently")
                        .outcomes
                }
            }
            "break" | "continue" | "return" => self.jump(state, name, args),
            "trap" if sets_trap(args) => {
                let reason = "a trap runs code later, in a state the walk cannot see";
                let mut outcomes = self.stop(state.clone(), reason).outcomes;
                // An action that runs when this shell ends comes after every step in it, so the
                // shell goes on, and only what runs after the shell sees what the action changed.
                if traps_only_exit(args) {
                    outcomes.ok.push(state);
                }
                outcomes
            }
            "hash" if args.iter().any(|arg| arg.literal() != Some("-r")) => {
                self.stop(state, "hash changes which program a name runs")
                    .outcomes
            }
            _ => {
                let before = state.clone();
                let adjusted = self.adjust(&mut state, name, args);
                if adjusted == Ok(false) {
                    return None;
                }
                // An assignment is no change a rule judges, and neither is what `read` sets.
                let facts = if name == "read" && variables_read(name, args).is_some() {
                    vec![(READ_ONLY, Truth::Yes)]
                } else {
                    Vec::new()
                };
                self.emit_builtin(&before, name, args, &[], facts);
                match adjusted {
                    Ok(_) => Outcomes::both(vec![state]),
                    Err(reason) => self.stop(state, reason).outcomes,
                }
            }
        };
        Some(Ran {
            outcomes,
            stdout: Stream::Unknown,
        })
    }

    /// Leaves the nearest loop, or its iteration, which takes the path up. The walk runs every
    /// command of a function to its end and does not count loops, so any other jump leaves a state
    /// it did not follow.
    fn jump(&mut self, state: State, name: &str, args: &[Arg]) -> Outcomes {
        if name == "return" || !args.is_empty() {
            return self
                .stop(state, "a jump out of a loop or function")
                .outcomes;
        }
        self.emit_builtin(&state, name, args, &[], vec![(READ_ONLY, Truth::Yes)]);
        let mut outcomes = Outcomes::default();
        if name == "break" {
            outcomes.breaks.push(state);
        } else {
            outcomes.continues.push(state);
        }
        outcomes
    }

    /// Runs a builtin that only adjusts the shell's state, returning `false` for any other
    /// name, or why the walk cannot follow it.
    fn adjust(
        &mut self,
        state: &mut State,
        name: &str,
        args: &[Arg],
    ) -> Result<bool, &'static str> {
        match name {
            name if is_declaration(name) => declare(state, name, args)?,
            "unset" => unset(state, args)?,
            "set" => self.set(state, args)?,
            "shift" => {
                let count = match args {
                    [] => Some(1),
                    [count] => count.literal().and_then(|text| text.parse().ok()),
                    _ => None,
                };
                state.parameters.shift(count);
            }
            "shopt" => shopt(state, args),
            // zsh options can change globbing and parsing in many ways, but errexit only ends
            // the shell.
            "setopt" | "unsetopt" | "emulate" => {
                for arg in args {
                    let option = arg.literal().unwrap_or_default();
                    let on = names_option(option, "errexit", &self.dialect);
                    if name != "emulate" && (on || names_option(option, "noerrexit", &self.dialect))
                    {
                        state.errexit = on == (name == "setopt");
                    } else {
                        state.parser_changed = true;
                    }
                }
            }
            "alias" | "unalias" => {
                let defines = args.iter().any(|arg| {
                    arg.literal()
                        .is_none_or(|text| text.contains('=') || name == "unalias")
                });
                state.parser_changed |= defines;
            }
            "read" | "mapfile" | "readarray" | "getopts" | "vared" | "wait" => {
                read_into(state, name, args)?;
            }
            "printf" if args.first().and_then(Arg::literal) == Some("-v") => match args.get(1) {
                Some(Arg::Literal(variable)) => state.set_var(variable, Value::Unknown),
                Some(_) | None => state.clobber_vars(),
            },
            // zsh's `print -v` assigns, `-z` and `-s` feed the editor and the history.
            "print"
                if args.iter().any(|arg| {
                    arg.literal()
                        .is_none_or(|text| text.starts_with('-') && text.contains(['v', 'z', 's']))
                }) =>
            {
                return Err("print writes to a variable or the editor");
            }
            "functions" if args.iter().any(|arg| arg.literal().is_none_or(is_option)) => {
                return Err("functions changes or copies functions");
            }
            "let" => {
                for arg in args {
                    let Arg::Literal(text) = arg else {
                        return Err("arithmetic on a value that is not known");
                    };
                    self.arithmetic(state, text);
                }
            }
            // What is left of these only lists, resets or forgets the command hash.
            "trap" | "functions" | "hash" => {}
            name if listed(PLAIN, name) => return Ok(false),
            _ => return Err("a builtin the walk does not model"),
        }
        Ok(true)
    }

    /// `cd`, which surely works into a plain name, and otherwise forks into a path where it
    /// worked and one where it did not.
    ///
    /// A directory the snapshot lacks may be one an earlier step makes without naming it, as
    /// `git clone URL` or an archive's top directory, so a `cd` into it may still work.
    ///
    /// A plain name is written without `..` or `-P`, from a directory whose name holds no link,
    /// and leads through directories alone into one the user may search, as [`FsView::enters`]
    /// checks: bash and zsh then enter it alike, as the kernel follows it. A name with `..`,
    /// `-P`, `$HOME` and a link each bring in the shells' own lookups and fallbacks, which the
    /// walk does not follow. A redirection that may fail the `cd` gives the command a failed
    /// path of its own.
    ///
    /// [`FsView::enters`]: crate::fs::FsView::enters
    ///
    /// Only the forms [`cd_target`] reads have a known target; any other, and `pushd`, `popd`
    /// and `chdir`, leave the directory unknown where they worked.
    fn cd(&self, state: State, name: &str, args: &[Arg]) -> Outcomes {
        let oldpwd = match self.var(&state, "OLDPWD") {
            Value::Literal(text) if !text.is_empty() => Some(text),
            Value::Literal(_) | Value::Unset | Value::Holds(_) | Value::Unknown => None,
        };
        let target = if name == "cd" {
            cd_target(args, &self.dialect, oldpwd)
        } else {
            None
        };
        let cwd = match &target {
            Some(CdTarget::Home) => match self.var(&state, "HOME") {
                Value::Literal(home) if !home.is_empty() => self.entered(&state, &home, false),
                Value::Literal(_) | Value::Unset | Value::Holds(_) | Value::Unknown => {
                    Cwd::unknown()
                }
            },
            // `CDPATH` can send a relative name anywhere.
            Some(CdTarget::Dir { text, physical }) => {
                let searched = !skips_cdpath(text)
                    && !matches!(self.var(&state, "CDPATH"), Value::Unset)
                    && self.var(&state, "CDPATH") != Value::Literal(String::new());
                if searched {
                    Cwd::unknown()
                } else {
                    self.entered(&state, text, *physical)
                }
            }
            None => Cwd::unknown(),
        };
        let plain = matches!(
            &target,
            Some(CdTarget::Dir { text, physical: false })
                if !text.split('/').any(|part| part == "..")
        ) && cwd.logical == cwd.physical;
        let surely = plain
            && match &cwd.physical {
                Place::Exact(path) => self.view(&state).enters(path),
                Place::Below(_) | Place::Unknown => false,
            };
        let mut moved = state.clone();
        let sets_oldpwd = !matches!(name, "pushd" | "popd") || stack_moves(name, args);
        let left = state.cwd.logical.exact().filter(|_| sets_oldpwd);
        match left {
            Some(old) => moved.set_var("OLDPWD", Value::Literal(old.as_str().to_owned())),
            None => moved.set_var("OLDPWD", Value::Unknown),
        }
        moved.cwd = cwd;
        moved.forget_var("PWD");
        if surely {
            Outcomes::ok_only(vec![moved])
        } else {
            Outcomes {
                ok: vec![moved],
                fail: vec![state],
                ..Outcomes::default()
            }
        }
    }

    /// Returns the working directory `cd` enters for `text` where it works.
    ///
    /// With `-P` the kernel resolves the text from the directory itself.
    /// Otherwise bash enters the name it keeps, with `..` applied to it, and where that name
    /// leads to no directory it falls back to the text from the directory itself.
    ///
    /// Where it works into a directory the snapshot does not show, an earlier step made it, so
    /// where it leads is unknown. A name without `..` and the text from the directory itself
    /// lead to the same directory, so the shell keeps the name; with `..` the two may part,
    /// and the name is known only where they agree.
    fn entered(&self, state: &State, text: &str, physical: bool) -> Cwd {
        let view = self.view(state);
        let direct = physical_place(&view, &state.cwd, text, true);
        let shown = |place: &Place| matches!(place, Place::Exact(path) if view.is_directory(path) == Truth::Yes);
        let fallback = Cwd {
            logical: direct.clone(),
            physical: if shown(&direct) {
                direct.clone()
            } else {
                Place::Unknown
            },
        };
        if physical {
            return fallback;
        }
        let logical = logical_place(&state.cwd.logical, text);
        let Place::Exact(name) = &logical else {
            return Cwd::unknown();
        };
        let Some(through_name) = view.resolve(name.as_str(), true) else {
            return Cwd::unknown();
        };
        match view.is_directory(&through_name) {
            Truth::Yes => Cwd {
                logical,
                physical: Place::Exact(through_name),
            },
            Truth::Unknown if direct == Place::Exact(through_name.clone()) => Cwd {
                logical,
                physical: direct,
            },
            // Bash falls back to the text from the directory itself where that is a directory.
            Truth::No if shown(&direct) => fallback,
            // Otherwise an earlier step made one of them, which are the same place unless `..`
            // parts them.
            Truth::No if !text.split('/').any(|part| part == "..") || direct == logical => Cwd {
                logical,
                physical: Place::Unknown,
            },
            Truth::Unknown | Truth::No => Cwd::unknown(),
        }
    }

    /// `set`, whose options can change how the commands after it expand and run.
    ///
    /// `-e` and `-o errexit` turn errexit on, and with `+` off. Other options that only trace,
    /// stop early or guard are ignored; any other, `noglob` included, takes effect from the next
    /// command and makes every later one opaque.
    fn set(&self, state: &mut State, args: &[Arg]) -> Result<(), &'static str> {
        let mut index = 0;
        while let Some(arg) = args.get(index) {
            let Some(text) = arg.literal() else {
                return Err("a set option that is not literal");
            };
            let ends_options = text == "--";
            if ends_options || !text.starts_with(['-', '+']) {
                let words = args.get(index + usize::from(ends_options)..);
                state.parameters.set(words.unwrap_or_default());
                return Ok(());
            }
            index += 1;
            let enable = text.starts_with('-');
            for letter in text.chars().skip(1) {
                let plain = if letter == 'o' {
                    match args.get(index) {
                        // `set -o` alone prints the options.
                        None => return Ok(()),
                        Some(Arg::Literal(name)) => {
                            index += 1;
                            if names_option(name, "errexit", &self.dialect) {
                                state.errexit = enable;
                            }
                            // Only zsh ignores case and underscores; bash and sh reject
                            // another spelling and the options after it.
                            match self.dialect {
                                Dialect::Zsh => {
                                    is_plain_option(&name.to_lowercase().replace('_', ""))
                                }
                                Dialect::Bash | Dialect::Sh | Dialect::Unmodeled(_) => {
                                    is_plain_option(name)
                                }
                            }
                        }
                        Some(_) => return Err("a set option that is not literal"),
                    }
                } else {
                    if letter == 'e' {
                        state.errexit = enable;
                    }
                    is_plain_letter(letter, &self.dialect, enable)
                };
                if !plain {
                    state.parser_changed = true;
                    return Ok(());
                }
            }
        }
        Ok(())
    }
}

/// `export`, `declare`, `local` and their kin, without options.
///
/// Options set attributes such as read-only or integer, which change what later
/// assignments do, so they are opaque.
/// A name without a value keeps its value at the top level of bash, is unset in a bash
/// function and empty in zsh, so its value is unknown.
fn declare(state: &mut State, name: &str, args: &[Arg]) -> Result<(), &'static str> {
    let attribute = "a variable attribute the walk does not follow";
    if matches!(name, "readonly" | "integer" | "float") {
        return Err(attribute);
    }
    for arg in args {
        match arg {
            Arg::Literal(text) if text.starts_with(['-', '+']) => return Err(attribute),
            Arg::Literal(text) => {
                let (variable, value) = match text.split_once('=') {
                    Some((variable, value)) => (variable, Some(value)),
                    None => (text.as_str(), None),
                };
                let variable = variable.trim_end_matches('+');
                if name != "export" {
                    state.locals.insert(variable.to_owned());
                }
                match value {
                    Some(_) if text.contains("+=") => state.set_var(variable, Value::Unknown),
                    Some(value) => state.set_var(variable, Value::Literal(value.to_owned())),
                    None if name == "export" => {}
                    None => state.set_var(variable, Value::Unknown),
                }
                if name == "export" {
                    state.export(variable);
                }
            }
            Arg::Unknown {
                prefix,
                one_word,
                content,
            } if let Some((variable, start)) = prefix.split_once('=') => {
                let value = match content {
                    Some(content) if *one_word && start.is_empty() && !variable.ends_with('+') => {
                        Value::Holds(*content)
                    }
                    _ => Value::Unknown,
                };
                let variable = variable.trim_end_matches('+');
                if name != "export" {
                    state.locals.insert(variable.to_owned());
                }
                state.set_var(variable, value);
                if name == "export" {
                    state.export(variable);
                }
            }
            Arg::Unknown { .. } | Arg::Below { .. } | Arg::Pipe(_) => {
                return Err("a declaration of variables whose names are unknown");
            }
        }
    }
    Ok(())
}

/// Returns the variables `read` and its kin name, or `None` where a word is unknown, or `read` gets
/// one that is no plain name, as `a[$(id)]`, whose subscript runs code.
fn variables_read<'a>(name: &str, args: &'a [Arg]) -> Option<Vec<&'a str>> {
    let takes_value = match name {
        "read" => "uptNnida",
        "mapfile" | "readarray" => "dnOsuc",
        _ => "",
    };
    let mut variables = Vec::new();
    let mut words = args.iter();
    while let Some(word) = words.next() {
        let word = word.literal()?;
        let Some(letters) = word.strip_prefix('-') else {
            variables.push(word);
            continue;
        };
        // In `-rd ''` the last letter takes the next word, and in `-d,` the rest of its own.
        let Some(at) = letters.find(|letter| takes_value.contains(letter)) else {
            continue;
        };
        let (_, option) = letters.split_at(at);
        let next = match option.get(1..) {
            Some("") | None => Some(words.next().filter(|value| value.is_one_word())?),
            Some(_) => None,
        };
        if option.starts_with('a') {
            variables.push(match next {
                Some(value) => value.literal()?,
                None => option.get(1..)?,
            });
        }
    }
    (name != "read" || variables.iter().all(|variable| is_name(variable))).then_some(variables)
}

/// `read` and its kin, which set the variables they name to input the engine cannot see.
///
/// Every word that is not an option may name a variable, which only makes more variables
/// unknown; a callback option of `mapfile` runs code.
fn read_into(state: &mut State, name: &str, args: &[Arg]) -> Result<(), &'static str> {
    let has_callback = |arg: &Arg| {
        arg.literal()
            .is_some_and(|word| word.starts_with('-') && word.contains('C'))
    };
    if matches!(name, "mapfile" | "readarray") && args.iter().any(has_callback) {
        return Err("mapfile -C runs a callback");
    }
    let Some(mut variables) = variables_read(name, args) else {
        state.clobber_vars();
        return Ok(());
    };
    if variables.is_empty() {
        variables = vec!["REPLY", "MAPFILE"];
    }
    for variable in variables {
        state.set_var(variable, Value::Unknown);
    }
    if name == "getopts" {
        state.set_var("OPTARG", Value::Unknown);
        state.set_var("OPTIND", Value::Holds(Content::Number));
    }
    Ok(())
}

/// `unset`, which removes variables or, with `-f`, functions.
///
/// Only `-f`, `-v` and `-n` and literal names are followed; unsetting a variable the shell
/// keeps read-only fails.
fn unset(state: &mut State, args: &[Arg]) -> Result<(), &'static str> {
    let mut functions = false;
    for arg in args {
        match arg.literal() {
            Some("-f") => functions = true,
            Some("-v" | "-n") => functions = false,
            Some(name) if is_option(name) => {
                return Err("an unset option the walk does not follow");
            }
            Some(name) if functions => {
                state.functions.remove(name);
            }
            Some(name) if super::command::is_read_only(name) => {}
            Some(name) => state.unset(name),
            None => return Err("an unset of names that are not known"),
        }
    }
    Ok(())
}

/// `shopt`, which only prints or tests unless `-s` or `-u` sets an option that
/// [`is_plain_shopt_option`] rejects, which takes effect from the next command and makes every
/// later one opaque.
fn shopt(state: &mut State, args: &[Arg]) {
    let words: Option<Vec<&str>> = args.iter().map(Arg::literal).collect();
    let Some(words) = words else {
        state.parser_changed = true;
        return;
    };
    let (flags, names): (Vec<&str>, Vec<&str>) =
        words.into_iter().partition(|word| word.starts_with('-'));
    let sets = flags.iter().any(|flag| flag.contains(['s', 'u']));
    let set_o = flags.iter().any(|flag| flag.contains('o'));
    if sets && (set_o || !names.iter().all(|name| is_plain_shopt_option(name))) {
        state.parser_changed = true;
    }
}

fn is_option(text: &str) -> bool {
    text.starts_with(['-', '+'])
}

/// Returns whether the shell ends with success for `exit` with these words, or `None` for a
/// form the shells read differently: `exit` ends it alike without a status, with one from 0
/// to 255 in plain digits, or with a number the walk does not know.
fn exit_status(args: &[Arg]) -> Option<Truth> {
    match args {
        // The status of the last command, which the walk does not keep.
        [] => Some(Truth::Unknown),
        [Arg::Literal(status)] if status.bytes().all(|byte| byte.is_ascii_digit()) => {
            match status.parse::<u8>().ok()? {
                0 => Some(Truth::Yes),
                _ => Some(Truth::No),
            }
        }
        [word] if word.content() == Some(Content::Number) => Some(Truth::Unknown),
        _ => None,
    }
}

/// Returns whether `trap` sets an action, rather than listing, resetting or ignoring signals.
///
/// A word whose text is unknown may be an action, so it sets one.
fn sets_trap(args: &[Arg]) -> bool {
    if args.iter().any(|arg| arg.literal().is_none()) {
        return true;
    }
    match trap_operands(args) {
        [] | [_] => false,
        [Arg::Literal(action), ..] => !(action.is_empty() || action == "-"),
        [_, ..] => true,
    }
}

/// Returns whether every condition of a `trap` that sets an action is the end of the shell.
fn traps_only_exit(args: &[Arg]) -> bool {
    match trap_operands(args) {
        [action, conditions @ ..] => {
            action.is_one_word()
                && conditions
                    .iter()
                    .all(|condition| matches!(condition.literal(), Some("EXIT" | "0")))
        }
        [] => false,
    }
}

/// Returns the words of a `trap` after its options: an action and its conditions.
fn trap_operands(args: &[Arg]) -> &[Arg] {
    let options = args
        .iter()
        .take_while(|arg| {
            arg.literal()
                .is_some_and(|text| text.starts_with('-') && text != "-")
        })
        .count();
    args.get(options..).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::{CdTarget, cd_target};
    use crate::execution::Arg;
    use crate::request::Dialect;

    fn target(text: &str, dialect: &Dialect) -> Option<String> {
        let args: Vec<Arg> = text
            .split_whitespace()
            .map(|word| Arg::Literal(word.to_owned()))
            .collect();
        match cd_target(&args, dialect, Some("/old".to_owned()))? {
            CdTarget::Home => Some("~".to_owned()),
            CdTarget::Dir { text, physical } => {
                Some(format!("{}{text}", if physical { "-P " } else { "" }))
            }
        }
    }

    /// Only the exact forms have a target: `--` makes a dashed name a directory in bash, while
    /// zsh reads it as a stack entry, and `-` is `$OLDPWD` in both, where it is known.
    #[test]
    fn cd_forms() {
        let bash = Dialect::Bash;
        assert_eq!(target("", &bash).as_deref(), Some("~"));
        assert_eq!(target("-", &bash).as_deref(), Some("/old"));
        assert_eq!(target("-P -- -", &Dialect::Zsh).as_deref(), Some("-P /old"));
        let previous = [Arg::Literal("-".to_owned())];
        assert!(cd_target(&previous, &bash, None).is_none());
        assert_eq!(target("src", &bash).as_deref(), Some("src"));
        assert_eq!(target("-P src", &bash).as_deref(), Some("-P src"));
        assert_eq!(target("-L -- -x", &bash).as_deref(), Some("-x"));
        assert_eq!(target("-- -x", &Dialect::Zsh), None);
        assert_eq!(target("+1", &Dialect::Zsh), None);
        assert_eq!(target("+1", &bash).as_deref(), Some("+1"));
        for form in ["-P", "-x", "-e src", "-LP src", "a b", "-P -L src"] {
            assert_eq!(target(form, &bash), None, "{form}");
        }
    }
}
