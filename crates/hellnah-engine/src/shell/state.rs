//! What the walk tracks along one path through a script, and the outcomes of a step.

use std::collections::{BTreeMap, BTreeSet};

use crate::execution::{Arg, Content, Variables};
use crate::fs::Changes;
use crate::path::Place;
use crate::policy::PlainVariables;
use crate::truth::Truth;

/// A function the shell defines.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Function {
    /// One the command defines, by its id in the walker's arena.
    Defined(usize),
    /// One the shell defined at its start, such as from the user's startup files, whose body
    /// is unknown.
    Startup,
}

/// The variables with names in lower case that zsh or bash reads for itself: zsh's special
/// parameters with every module loaded, its hook arrays, and bash's `auto_resume`.
///
/// Assigning `path` changes where zsh finds programs, and `functions[ls]` defines a function.
const LOWER_CASE_SPECIALS: &str = "\
    _ aliases argv auto_resume builtins cdpath chpwd_functions commands dirstack dis_aliases \
    dis_builtins dis_functions dis_functions_source dis_galiases dis_patchars dis_reswords \
    dis_saliases epochtime errnos fignore fpath funcfiletrace funcsourcetrace funcstack \
    functions functions_source functrace galiases histchars history historywords jobdirs \
    jobstates jobtexts keymaps langinfo mailpath manpath mapfile module_path modules nameddirs \
    options parameters patchars path periodic_functions pipestatus precmd_functions \
    preexec_functions prompt psvar reswords saliases signals status sysparams termcap terminfo \
    userdirs usergroups watch widgets zsh_directory_name_functions zsh_eval_context \
    zsh_scheduled_events zshaddhistory_functions zshexit_functions";

/// The variables with names in upper case that bash, POSIX sh or zsh reads for itself, from
/// their manuals, beside the families [`UPPER_CASE_PREFIXES`] names. bash reads `BASH_ENV` and
/// `PS4`, POSIX sh `ENV`, and zsh runs `STTY` before every command and `READNULLCMD` for a lone
/// redirection.
const UPPER_CASE_SPECIALS: &str = "\
    ARGC BASH BASHOPTS BASHPID BAUD CHILD_MAX COLUMNS COMPREPLY COPROC CPUTYPE \
    CORRECT_IGNORE CORRECT_IGNORE_FILE DIRSTACK DIRSTACKSIZE EGID EMACS ENV EPOCHREALTIME \
    EPOCHSECONDS ERRNO EUID EXECIGNORE FCEDIT FIGNORE FPATH FUNCNAME FUNCNEST GID GLOBIGNORE \
    GLOBSORT GROUPS HISTCHARS HISTCMD HISTCONTROL HISTFILE HISTFILESIZE HISTIGNORE \
    HISTORY_IGNORE HISTSIZE HISTTIMEFORMAT HOST HOSTFILE HOSTNAME HOSTTYPE IGNOREEOF INPUTRC \
    INSIDE_EMACS KEYBOARD_HACK KEYTIMEOUT LANG LANGUAGE LINENO LINES LISTMAX LOGCHECK LOGNAME \
    MACHTYPE MAIL MAILCHECK MAILPATH MANPATH MAPFILE MODULE_PATH NULLCMD OPTARG OPTERR OPTIND \
    OSTYPE PIPESTATUS POSIXLY_CORRECT POSTEDIT PPID PROMPT PROMPT2 PROMPT3 PROMPT4 \
    PROMPT_COMMAND PROMPT_DIRTRIM PS0 PS1 PS2 PS3 PS4 PSVAR RANDOM READNULLCMD REPLY \
    REPORTMEMORY REPORTTIME RPROMPT RPROMPT2 RPS1 RPS2 SAVEHIST SECONDS SHELL SHELLOPTS SHLVL \
    SPROMPT SRANDOM STTY TERM TERMINFO TERMINFO_DIRS TIMEFMT TIMEFORMAT TMOUT TMPDIR TMPPREFIX \
    TMPSUFFIX TTY TTYIDLE UID USERNAME VENDOR WATCH WATCHFMT WORDCHARS ZBEEP ZDOTDIR";

/// The families of upper-case variables bash or zsh reads for itself, by the start of their
/// names, as `BASH_ENV` and `LC_ALL`.
const UPPER_CASE_PREFIXES: &[&str] = &[
    "BASH_",
    "COMP_",
    "LC_",
    "READLINE_",
    "TRY_BLOCK_",
    "ZLE_",
    "ZSH_",
];

fn is_upper_case_special(name: &str) -> bool {
    UPPER_CASE_SPECIALS
        .split_whitespace()
        .any(|special| special == name)
        || UPPER_CASE_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix))
}

/// Returns whether the walk reads a variable as the shell does.
fn is_followed(name: &str) -> bool {
    matches!(name, "CDPATH" | "HOME" | "IFS" | "OLDPWD" | "PATH" | "PWD")
}

fn is_lower_case_special(name: &str) -> bool {
    LOWER_CASE_SPECIALS
        .split_whitespace()
        .any(|special| special == name)
}

/// Returns whether the shell may read a variable for itself in a way the walk does not follow,
/// as it reads `PS4` or zsh's `path`; any other variable it leaves to the programs it exports
/// it to.
fn may_be_special(name: &str) -> bool {
    !is_followed(name) && (is_upper_case_special(name) || is_lower_case_special(name))
}

/// Returns whether a variable set before a program's name may change how the shell finds or
/// starts it, as `PATH` and zsh's `path` do, rather than only what the program sees.
pub(crate) fn shell_reads(name: &str) -> bool {
    is_followed(name) || is_lower_case_special(name)
}

/// The value of a shell variable.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Value {
    /// Definitely unset.
    Unset,
    /// Exactly this text.
    Literal(String),
    /// Unknown text of which this is known, as a number is what arithmetic leaves behind.
    Holds(Content),
    /// Anything.
    Unknown,
}

impl Value {
    /// Returns the value one word gives a variable or a parameter.
    pub(crate) fn of(word: &Arg) -> Self {
        match word {
            Arg::Literal(text) => Self::Literal(text.clone()),
            word => word.content().map_or(Self::Unknown, Self::Holds),
        }
    }

    /// Returns whether the value may be code the command makes while it runs.
    pub(crate) const fn may_be_code(&self) -> bool {
        matches!(self, Self::Holds(Content::Edits) | Self::Unknown)
    }
}

/// What `$0`, `$1` and those after it hold.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Parameters {
    /// `$0`, the name the shell or its code runs under.
    zero: Value,
    /// `$1` and those after it, as far as the walk knows which word each one is.
    known: Vec<Value>,
    /// What every later one holds: nothing, or anything where the walk lost count.
    rest: Value,
}

impl Parameters {
    /// Parameters that may hold anything.
    const fn unknown() -> Self {
        Self {
            zero: Value::Unknown,
            known: Vec::new(),
            rest: Value::Unknown,
        }
    }

    /// Returns what `-c` code gets from the words after it, the first of them as `$0`.
    pub(crate) fn of_code(words: &[Arg]) -> Self {
        let mut parameters = Self::unknown();
        match words.split_first() {
            Some((name, arguments)) if name.is_one_word() => {
                parameters.zero = Value::of(name);
                parameters.set(arguments);
            }
            // The first word may be none or several, so any word may be any parameter.
            Some(_) => {}
            None => parameters.set(&[]),
        }
        parameters
    }

    /// Makes these words `$1` and those after it, as `set --` and a function call do.
    pub(crate) fn set(&mut self, words: &[Arg]) {
        let single = words
            .iter()
            .position(|word| !word.is_one_word())
            .unwrap_or(words.len());
        self.known = words.iter().take(single).map(Value::of).collect();
        self.rest = if single == words.len() {
            Value::Unset
        } else {
            Value::Unknown
        };
    }

    /// Drops the first `count` parameters, or loses track of all where there may be fewer, since
    /// bash then drops none and dash stops.
    pub(crate) fn shift(&mut self, count: Option<usize>) {
        match count {
            Some(count) if count <= self.known.len() => {
                self.known.drain(..count);
            }
            Some(_) | None => self.set(&[Arg::unknown()]),
        }
    }

    /// Makes `$0` unknown.
    pub(crate) fn forget_name(&mut self) {
        self.zero = Value::Unknown;
    }

    /// Returns `$0` for 0, `$1` for 1, and so on.
    pub(crate) fn get(&self, position: usize) -> &Value {
        match position.checked_sub(1) {
            None => &self.zero,
            Some(index) => self.known.get(index).unwrap_or(&self.rest),
        }
    }

    /// Returns `$1` and all after it, or `None` when the walk does not know how many there are.
    pub(crate) fn all(&self) -> Option<&[Value]> {
        (self.rest == Value::Unset).then_some(&self.known)
    }
}

/// A shell's working directory, as it names it and as the kernel holds it.
///
/// They differ after a `cd` through a symlink: `$PWD` keeps the link, while a relative path
/// starts from the directory the link leads to.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Cwd {
    /// The name, as `cd` keeps it in `$PWD`.
    pub(crate) logical: Place,
    /// The directory itself, with every symlink resolved.
    pub(crate) physical: Place,
}

impl Cwd {
    /// A working directory the walk cannot establish.
    pub(crate) const fn unknown() -> Self {
        Self {
            logical: Place::Unknown,
            physical: Place::Unknown,
        }
    }
}

/// The state of one shell along one path of the walk.
///
/// Paths that reach the same point with equal states merge, so everything here is ordered.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct State {
    pub(crate) cwd: Cwd,
    vars: BTreeMap<String, Value>,
    pub(crate) parameters: Parameters,
    /// Whether code the engine could not analyze ran in this shell, so any variable not in
    /// `vars` may hold anything.
    clobbered: bool,
    /// Whether every variable `vars` does not hold is unknown, rather than the one the harness reports.
    others_unknown: bool,
    /// Whether a launcher changed the environment this process gets in ways the walk does not
    /// follow, so that its variables are only read as inherited.
    pub(crate) environment_configured: bool,
    /// Variables the walk exported, which every program it starts receives.
    exported: BTreeSet<String>,
    /// Variables `unset` removed, which lose the export they had until exported again.
    unexported: BTreeSet<String>,
    /// Whether the process may have got text the command makes through its environment or a
    /// descriptor above 2, which the walk does not follow.
    made_input: bool,
    /// The functions the shell defines, by name.
    pub(crate) functions: BTreeMap<String, Function>,
    /// The aliases the shell defined at its start, which replace a command's name.
    pub(crate) aliases: BTreeSet<String>,
    /// Paths earlier commands may have changed.
    pub(crate) changes: Changes,
    /// Whether a command changed how the shell parses or expands the commands after it, which
    /// makes every later one opaque.
    pub(crate) parser_changed: bool,
    /// Variables declared `local` in the function call that is running.
    pub(crate) locals: BTreeSet<String>,
    /// Whether errexit is surely on, so a command that fails ends the shell, outside the places
    /// the shell exempts; `false` where it is off or the walk cannot tell.
    pub(crate) errexit: bool,
}

impl State {
    /// Returns the state of a new shell process in `cwd`, which inherits the filesystem changes
    /// made so far but no shell variables or functions.
    pub(crate) fn process(cwd: Cwd, changes: Changes) -> Self {
        Self {
            cwd,
            vars: BTreeMap::new(),
            parameters: Parameters::unknown(),
            clobbered: false,
            others_unknown: false,
            environment_configured: false,
            exported: BTreeSet::new(),
            unexported: BTreeSet::new(),
            made_input: false,
            functions: BTreeMap::new(),
            aliases: BTreeSet::new(),
            changes,
            parser_changed: false,
            locals: BTreeSet::new(),
            errexit: false,
        }
    }

    /// Returns the state of a process this shell starts in `cwd`: it gets the variables the shell
    /// exports, those in `exported` among them, and the filesystem changes made so far, but no
    /// function or alias.
    pub(crate) fn child(&self, cwd: Cwd, exported: &BTreeSet<String>) -> Self {
        Self {
            vars: self.passed_on(exported),
            others_unknown: self.others_unknown,
            environment_configured: self.environment_configured,
            exported: self.exported.clone(),
            unexported: self.unexported.clone(),
            made_input: self.made_input,
            ..Self::process(cwd, self.changes.clone())
        }
    }

    /// Returns the variables this shell set or removed as a process it starts gets them, given
    /// those in `exported` that it started with.
    fn passed_on(&self, exported: &BTreeSet<String>) -> BTreeMap<String, Value> {
        let mut passed = BTreeMap::new();
        for (name, value) in &self.vars {
            if self.unexported.contains(name) {
                passed.insert(name.clone(), Value::Unset);
            } else if self.exported.contains(name) || exported.contains(name) {
                passed.insert(name.clone(), value.clone());
            }
        }
        passed
    }

    /// Returns the environment variables of a program this shell starts, given those `assigned` for
    /// it: only the latter are known where a launcher changed the rest in ways the walk does not
    /// follow.
    pub(crate) fn variables(
        &self,
        exported: &BTreeSet<String>,
        assigned: &[(String, Value)],
    ) -> Variables {
        let mut changed = if self.environment_configured {
            BTreeMap::new()
        } else if self.others_unknown {
            // The process may not have got what the harness says is exported.
            self.passed_on(&BTreeSet::new())
        } else {
            self.passed_on(exported)
        };
        changed.extend(assigned.iter().cloned());
        Variables {
            changed,
            others_reported: !self.others_unknown && !self.environment_configured,
        }
    }

    /// Records that whatever starts this process sets a variable of its environment, or removes
    /// it where the value is unset.
    pub(crate) fn receives(&mut self, name: &str, value: Value) {
        if value == Value::Unset {
            self.unset(name);
        } else {
            self.set_var(name, value);
            self.export(name);
        }
    }

    /// Returns the value assigned in this shell or given to it, `None` when it is the one the
    /// harness reports, and `Unknown` after unanalyzable code ran.
    pub(crate) fn assigned(&self, name: &str) -> Option<Value> {
        match self.vars.get(name) {
            Some(value) => Some(value.clone()),
            None => self.others_unknown.then_some(Value::Unknown),
        }
    }

    /// Returns whether a variable the shell sets itself, as `PWD`, still holds what it set.
    pub(crate) fn keeps_own(&self, name: &str) -> bool {
        !self.clobbered && !self.vars.contains_key(name)
    }

    /// Makes `name` a variable a new shell sets itself, whatever it was given.
    pub(crate) fn resets(&mut self, name: &str) {
        self.vars.remove(name);
        self.exported.remove(name);
        self.unexported.remove(name);
    }

    /// Replaces the environment this process gets with one the walk does not know.
    pub(crate) fn starts_unknown(&mut self) {
        self.vars.clear();
        self.exported.clear();
        self.unexported.clear();
        self.set_var("PWD", Value::Unknown);
        self.others_unknown = true;
    }

    pub(crate) fn set_var(&mut self, name: &str, value: Value) {
        self.vars.insert(name.to_owned(), value);
    }

    /// Forgets an assignment, so the variable reads from the environment again.
    pub(crate) fn forget_var(&mut self, name: &str) {
        self.vars.remove(name);
    }

    /// Makes every variable and parameter unknown.
    pub(crate) fn clobber_vars(&mut self) {
        self.vars.clear();
        self.parameters = Parameters::unknown();
        self.clobbered = true;
        self.others_unknown = true;
    }

    /// Returns whether code the walk could not analyze ran in this shell, after which any
    /// variable may hold anything, read-only attributes included.
    pub(crate) const fn clobbered(&self) -> bool {
        self.clobbered
    }

    /// Marks a variable as exported to the programs this shell starts.
    pub(crate) fn export(&mut self, name: &str) {
        self.exported.insert(name.to_owned());
        self.unexported.remove(name);
    }

    /// Removes a variable together with its export.
    pub(crate) fn unset(&mut self, name: &str) {
        self.vars.insert(name.to_owned(), Value::Unset);
        self.unexported.insert(name.to_owned());
    }

    /// Returns whether `unset` removed a variable's export, which no `export` restored since.
    pub(crate) fn unexported(&self, name: &str) -> bool {
        self.unexported.contains(name)
    }

    /// Restores whether a variable is exported to what it was in `before`.
    pub(crate) fn restore_export(&mut self, name: &str, before: &Self) {
        if before.exported.contains(name) {
            self.exported.insert(name.to_owned());
        } else {
            self.exported.remove(name);
        }
        if before.unexported.contains(name) {
            self.unexported.insert(name.to_owned());
        } else {
            self.unexported.remove(name);
        }
    }

    /// Returns whether programs this shell starts may get an environment other than the one
    /// it started with, beyond `PWD` and `OLDPWD`, which follow the working directory, or may
    /// run after an assignment to a variable the shell reads for itself.
    ///
    /// The shell exports every variable it started with, those in `exported`, so assigning or
    /// unsetting one changes the environment, as exporting any variable does.
    /// Any other assignment stays in the shell, unless the name may be one the shell reads.
    /// A variable the policy calls plain changes nothing.
    pub(crate) fn environment_changed(
        &self,
        exported: &BTreeSet<String>,
        plain: &PlainVariables,
    ) -> bool {
        let inherited = |name: &&String| exported.contains(*name) || may_be_special(name);
        self.others_unknown
            || self
                .exported
                .iter()
                .chain(self.vars.keys().filter(inherited))
                .any(|name| {
                    let value = self.vars.get(name).unwrap_or(&Value::Unknown);
                    !matches!(name.as_str(), "PWD" | "OLDPWD") && !plain.covers(name, value)
                })
    }

    /// Returns whether programs this shell starts may get text the command makes, which they
    /// may run as code: through a descriptor above 2 or the environment, as a value the walk
    /// cannot read in a variable this shell exports.
    /// A variable the policy calls plain carries no code, whatever its value.
    pub(crate) fn passes_made_text(
        &self,
        exported: &BTreeSet<String>,
        plain: &PlainVariables,
    ) -> bool {
        let exports = |name: &String| {
            (self.exported.contains(name) || exported.contains(name))
                && !self.unexported.contains(name)
        };
        self.made_input
            || self.others_unknown
            || self.vars.iter().any(|(name, value)| {
                exports(name) && value.may_be_code() && !plain.covers(name, value)
            })
    }

    /// Records that the process may get text the command makes through its environment or a
    /// descriptor above 2.
    pub(crate) fn takes_made_input(&mut self) {
        self.made_input = true;
    }

    /// Records that code the engine could not analyze ran in this shell: it may have changed
    /// the directory, any variable and any file.
    pub(crate) fn clobber(&mut self) {
        self.cwd = Cwd::unknown();
        self.clobber_vars();
        self.changes.record_everything();
        self.errexit = false;
    }

    /// Returns one state that holds every given state, with whatever differs made unknown.
    ///
    /// The second value is whether function definitions differed, which a state cannot
    /// express as unknown.
    pub(crate) fn join(states: &[Self]) -> Option<(Self, bool)> {
        let (first, rest) = states.split_first()?;
        let mut joined = first.clone();
        let mut functions_differ = false;
        for state in rest {
            if joined.cwd.logical != state.cwd.logical {
                joined.cwd.logical = Place::Unknown;
            }
            if joined.cwd.physical != state.cwd.physical {
                joined.cwd.physical = Place::Unknown;
            }
            let names: BTreeSet<String> = joined
                .vars
                .keys()
                .chain(state.vars.keys())
                .cloned()
                .collect();
            for name in names {
                if joined.vars.get(&name) != state.vars.get(&name) {
                    joined.vars.insert(name, Value::Unknown);
                }
            }
            if joined.parameters != state.parameters {
                joined.parameters = Parameters::unknown();
            }
            joined.clobbered |= state.clobbered;
            joined.others_unknown |= state.others_unknown;
            joined.exported.extend(state.exported.iter().cloned());
            functions_differ |= joined.functions != state.functions;
            joined.changes.merge(&state.changes);
            joined.parser_changed |= state.parser_changed;
            joined.locals.extend(state.locals.iter().cloned());
            joined.errexit &= state.errexit;
        }
        Some((joined, functions_differ))
    }
}

/// The ways a step can finish its paths: by returning to this shell, split by its status, or
/// by ending the shell's walk.
///
/// A path ends where a step replaced or ended the shell, as `exec` and `exit` do, or where the
/// walk cannot follow a step to its end, as for `eval` of unknown code: on that path nothing
/// after the step runs in this shell, and only the files it changed reach the processes after
/// it.
#[derive(Clone, Debug, Default)]
pub(crate) struct Outcomes {
    pub(crate) ok: Vec<State>,
    pub(crate) fail: Vec<State>,
    /// Paths that returned from a child the walk stopped following, whose status is evidence
    /// for neither `&&` nor `||`.
    pub(crate) unknown: Vec<State>,
    /// Paths a `break` sent out of the nearest loop.
    pub(crate) breaks: Vec<State>,
    /// Paths a `continue` sent to the next iteration of the nearest loop.
    pub(crate) continues: Vec<State>,
    pub(crate) ended: Ended,
}

/// What the paths that ended changed, merged by the status they ended the shell with, which a
/// parent shell sees as the child's.
///
/// A path that may have ended either way counts under both `ok` and `fail`, while one the walk
/// stopped following counts under `unknown`. The changes are boxed, since every level of the walk's
/// recursion holds outcomes on the stack.
#[derive(Clone, Debug, Default)]
pub(crate) struct Ended {
    pub(crate) ok: Option<Box<Changes>>,
    pub(crate) fail: Option<Box<Changes>>,
    pub(crate) unknown: Option<Box<Changes>>,
}

impl Ended {
    /// Returns whether any path ended.
    pub(crate) const fn any(&self) -> bool {
        self.ok.is_some() || self.fail.is_some() || self.unknown.is_some()
    }

    fn add(&mut self, other: Self) {
        let slots = [
            (&mut self.ok, other.ok),
            (&mut self.fail, other.fail),
            (&mut self.unknown, other.unknown),
        ];
        for (slot, changes) in slots {
            if let Some(changes) = changes {
                merge_into(slot, changes);
            }
        }
    }

    fn iter(&self) -> impl Iterator<Item = &Changes> {
        [&self.ok, &self.fail, &self.unknown]
            .into_iter()
            .filter_map(Option::as_deref)
    }
}

/// Adds changes to a summary that may not hold any yet.
fn merge_into(slot: &mut Option<Box<Changes>>, changes: Box<Changes>) {
    match slot {
        Some(merged) => merged.merge(&changes),
        None => *slot = Some(changes),
    }
}

impl Outcomes {
    /// Returns outcomes where the step may have succeeded or failed in each state.
    pub(crate) fn both(states: Vec<State>) -> Self {
        Self {
            ok: states.clone(),
            fail: states,
            ..Self::default()
        }
    }

    /// Returns outcomes where the step succeeded in each state.
    pub(crate) fn ok_only(states: Vec<State>) -> Self {
        Self {
            ok: states,
            ..Self::default()
        }
    }

    /// Returns the outcome of a step that ended its path with these file changes, with the
    /// status `succeeded` says.
    pub(crate) fn ended(succeeded: Truth, changes: Changes) -> Self {
        let changes = Box::new(changes);
        let ended = Ended {
            ok: (succeeded != Truth::No).then(|| changes.clone()),
            fail: (succeeded != Truth::Yes).then_some(changes),
            unknown: None,
        };
        Self {
            ended,
            ..Self::default()
        }
    }

    /// Returns the outcome of a step the walk stopped following, with these file changes.
    pub(crate) fn stopped(changes: Changes) -> Self {
        let ended = Ended {
            unknown: Some(Box::new(changes)),
            ..Ended::default()
        };
        Self {
            ended,
            ..Self::default()
        }
    }

    pub(crate) fn add(&mut self, other: Self) {
        self.ok.extend(other.ok);
        self.fail.extend(other.fail);
        self.unknown.extend(other.unknown);
        self.breaks.extend(other.breaks);
        self.continues.extend(other.continues);
        self.ended.add(other.ended);
    }

    /// Takes the states that go on to the next command in this shell, deduplicated, and
    /// leaves only the paths that ended.
    pub(crate) fn take_returning(&mut self) -> Vec<State> {
        let mut states = std::mem::take(&mut self.ok);
        states.append(&mut self.fail);
        states.append(&mut self.unknown);
        dedup(&mut states);
        states
    }

    /// Returns the states that go on to the next command in this shell.
    pub(crate) fn returning(&self) -> impl Iterator<Item = &State> {
        self.ok.iter().chain(&self.fail).chain(&self.unknown)
    }

    /// Returns the files changed on every path, which reach the processes after this shell
    /// however it ended.
    pub(crate) fn changes(&self) -> impl Iterator<Item = &Changes> {
        self.returning()
            .chain(&self.breaks)
            .chain(&self.continues)
            .map(|state| &state.changes)
            .chain(self.ended.iter())
    }

    /// Returns how a child process that started from `parent` ends in the parent shell, by the
    /// status it finished with: every file it changed on the ways it ended that way, which
    /// already hold what the parent changed before it, merged into one state.
    pub(crate) fn in_parent(&self, parent: &State) -> Self {
        let returns = |states: &[State], ended: &Option<Box<Changes>>| {
            let ended = ended.as_deref();
            let mut changes = states.iter().map(|state| &state.changes).chain(ended);
            let mut merged = changes.next()?.clone();
            for other in changes {
                merged.merge(other);
            }
            Some(State {
                changes: merged,
                ..parent.clone()
            })
        };
        Self {
            ok: returns(&self.ok, &self.ended.ok).into_iter().collect(),
            fail: returns(&self.fail, &self.ended.fail).into_iter().collect(),
            unknown: returns(&self.unknown, &self.ended.unknown)
                .into_iter()
                .collect(),
            ..Self::default()
        }
    }

    /// Swaps success and failure, as `!` does, which leaves an unknown status, and one the
    /// shell ended with, as it was.
    pub(crate) fn negate(self) -> Self {
        Self {
            ok: self.fail,
            fail: self.ok,
            ..self
        }
    }
}

/// Sorts and deduplicates states, which merges paths that reached the same state.
pub(crate) fn dedup(states: &mut Vec<State>) {
    states.sort();
    states.dedup();
}

/// Merges states that differ only in the files their paths changed, keeping a state that
/// changed none apart, so that a point holds fewer paths at the cost of knowing which path
/// changed which file.
pub(crate) fn merge_changes(states: Vec<State>) -> Vec<State> {
    let mut merged: Vec<(State, Changes)> = Vec::new();
    for mut state in states {
        let changes = std::mem::take(&mut state.changes);
        let unchanged = changes == Changes::default();
        let same = merged
            .iter_mut()
            .find(|(shell, kept)| *shell == state && (*kept == Changes::default()) == unchanged);
        match same {
            Some((_, kept)) => kept.merge(&changes),
            None => merged.push((state, changes)),
        }
    }
    merged
        .into_iter()
        .map(|(mut state, changes)| {
            state.changes = changes;
            state
        })
        .collect()
}
