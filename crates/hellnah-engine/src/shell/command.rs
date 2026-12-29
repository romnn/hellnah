//! Simple commands: expansion, redirections, and dispatch to functions, builtins and models.

use std::collections::BTreeSet;

use brush_parser::ast;

use super::misread;
use super::parse;
use super::state::{Cwd, Function, Outcomes, Parameters, State, Value, shell_reads};
use super::walk::{MAX_DEPTH, Ran, Walker, merge_streams};
use super::words::Mode;
use crate::execution::{
    Arg, Content, Effect, EffectKind, Execution, GhEnvironment, Identity, Operation, Probe,
    Program, Recursion, Run, Stream, Subcommand, Target,
};
use crate::fs::{Checkout, Entry, FsView};
use crate::models::git::{checkout_repository, github_url, switches};
use crate::models::options::{Leading, Reading};
use crate::models::published::Fields;
use crate::models::{
    self, Child, ChildCwd, Cloned, EffectSpec, Environment, Invocation, Link, Output,
    RepositoryChange, Revision, Shell, Spawn, fallback, literal,
};
use crate::path::{AbsPath, Place};
use crate::policy::may_be_plain;
use crate::request::Dialect;
use crate::truth::Truth;

/// How many argv readings one simple command may have before it is opaque.
const MAX_ARGVS: usize = 16;

/// The effects and streams a command's redirections give it.
#[derive(Default)]
pub(super) struct Redirected {
    /// What the shell opens, in order: an entry for each file, with each kind of access it
    /// opens it for, and an empty one for a redirection that opens no file, which may still
    /// fail.
    pub(super) opens: Vec<Vec<EffectSpec>>,
    /// The stdin a here-document, here-string or input file supplies.
    pub(super) stdin: Option<Stream>,
    /// Whether stdout no longer reaches a pipe as the command wrote it.
    pub(super) stdout_moved: bool,
    /// Whether another descriptor writes where stdout goes.
    pub(super) stdout_shared: bool,
}

impl Redirected {
    /// Records that descriptor `fd` holds `content` from now on: stdin and stdout as the walk
    /// follows them, and another, which it does not, as input the command may have made when a
    /// program `reads` it.
    fn holds(&mut self, state: &mut State, fd: i32, content: Stream, reads: bool) {
        if fd == 0 {
            self.stdin = Some(content);
            return;
        }
        if fd == 1 {
            self.stdout_moved = true;
        }
        if reads && !matches!(content, Stream::Literal(_)) {
            state.takes_made_input();
        }
    }
}

/// Returns why a program that starts with another environment than the shell's keeps a call from an
/// allow, given the variables that differ, or `None` where the walk cannot name them all.
fn environment_reason(names: Option<BTreeSet<&str>>) -> String {
    let changed = match names {
        Some(names) => {
            let names: Vec<String> = names.iter().map(|name| format!("`{name}`")).collect();
            names.join(", ")
        }
        None => "environment variables hellnah cannot name".to_owned(),
    };
    format!("the command changes {changed}, which can change what a program runs")
}

/// Returns whether a name is one of POSIX's special builtins.
fn is_special_builtin(name: &str) -> bool {
    matches!(
        name,
        "break"
            | ":"
            | "."
            | "continue"
            | "eval"
            | "exec"
            | "exit"
            | "export"
            | "readonly"
            | "return"
            | "set"
            | "shift"
            | "times"
            | "trap"
            | "unset"
    )
}

/// The builtins whose `NAME=value` arguments are assignments.
pub(super) fn is_declaration(name: &str) -> bool {
    matches!(
        name,
        "export" | "declare" | "typeset" | "local" | "readonly" | "integer" | "float"
    )
}

/// Variables the shell keeps read-only from the start, so assigning one fails and leaves it
/// as it was.
pub(super) fn is_read_only(name: &str) -> bool {
    matches!(
        name,
        "BASHOPTS" | "BASH_VERSINFO" | "EUID" | "PPID" | "SHELLOPTS" | "UID"
    )
}

/// How a command's name is looked up, which each precommand modifier sets for the name after
/// it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lookup {
    /// A function, a builtin or a program.
    Anything,
    /// A builtin or a program, after `command` outside zsh.
    NoFunctions,
    /// Only a builtin, after `builtin`.
    Builtins,
    /// Only a program, after `exec` outside zsh.
    Programs,
    /// After zsh's `command`: a program, or with `POSIX_BUILTINS` a builtin too.
    ZshCommand,
    /// After zsh's `exec`: anything, or with `POSIX_BUILTINS` only a program.
    ZshExec,
}

impl Lookup {
    /// Returns how the name after the modifier `command`, `builtin` or `exec` is looked up, or
    /// `None` for any other word, and for `builtin` in POSIX `sh`, which dash lacks and bash's
    /// POSIX mode has.
    fn after(modifier: &str, dialect: &Dialect) -> Option<Self> {
        Some(match (modifier, dialect) {
            ("command", Dialect::Zsh) => Self::ZshCommand,
            ("exec", Dialect::Zsh) => Self::ZshExec,
            ("command", _) => Self::NoFunctions,
            ("exec", _) => Self::Programs,
            ("builtin", Dialect::Sh) => return None,
            ("builtin", _) => Self::Builtins,
            _ => return None,
        })
    }

    /// Returns whether the name may be a builtin, which a precommand modifier outside zsh is.
    const fn finds_builtins(self) -> bool {
        matches!(self, Self::Anything | Self::NoFunctions | Self::Builtins)
    }
}

impl Walker<'_, '_> {
    /// Walks a simple command in each state.
    pub(super) fn simple(
        &mut self,
        command: &ast::SimpleCommand,
        states: Vec<State>,
        stdin: &Stream,
    ) -> Ran {
        let mut outcomes = Outcomes::default();
        let mut streams = Vec::new();
        for state in states {
            let ran = self.simple_in(command, state, stdin);
            outcomes.add(ran.outcomes);
            streams.push(ran.stdout);
        }
        Ran {
            outcomes: self.limit_outcomes(outcomes),
            stdout: merge_streams(streams),
        }
    }

    fn simple_in(&mut self, command: &ast::SimpleCommand, mut state: State, stdin: &Stream) -> Ran {
        if !self.step() {
            return self.stop(state, "the command is too large to analyze");
        }
        let name_text = command
            .word_or_name
            .as_ref()
            .map(|word| word.value.as_str());
        let declaration = name_text.is_some_and(is_declaration);
        if let Some(reason) = misread::misread(command, &self.source) {
            return self.stop(state, reason);
        }
        // zsh's `noglob` turns off globbing for the words after it.
        let word_mode = if self.dialect == Dialect::Zsh && name_text == Some("noglob") {
            Mode::FieldsWithoutGlob
        } else {
            Mode::Fields
        };
        let mut assigned = Vec::new();
        let mut words: Vec<Vec<Vec<Arg>>> = Vec::new();
        let mut redirects = Vec::new();
        let prefix = command.prefix.iter().flat_map(|prefix| &prefix.0);
        let suffix = command.suffix.iter().flat_map(|suffix| &suffix.0);
        for item in prefix {
            match item {
                ast::CommandPrefixOrSuffixItem::AssignmentWord(assignment, _) => {
                    assigned.push(assignment);
                }
                other => self.item(&mut state, other, word_mode, &mut words, &mut redirects),
            }
        }
        if let Some(name) = &command.word_or_name {
            words.push(self.expand(&mut state, &name.value, Mode::Fields));
        }
        for item in suffix {
            match item {
                ast::CommandPrefixOrSuffixItem::AssignmentWord(_, word) if declaration => {
                    words.push(self.expand(&mut state, &word.value, Mode::Assignment));
                }
                other => self.item(&mut state, other, word_mode, &mut words, &mut redirects),
            }
        }
        if let Some(unmatched) = words.iter().position(Vec::is_empty) {
            words.truncate(unmatched);
            return self.unmatched(&state, words);
        }
        // Whether every assignment is certain to succeed, which makes a command of only
        // assignments succeed: a failed command substitution, a read-only variable or an
        // array subscript can make it fail.
        let assignments_succeed = !state.clobbered()
            && assigned
                .iter()
                .all(|assignment| match (&assignment.name, &assignment.value) {
                    (
                        ast::AssignmentName::VariableName(name),
                        ast::AssignmentValue::Scalar(word),
                    ) => !is_read_only(name) && !word.value.contains(['`', '$']),
                    _ => false,
                });
        let assignments = self.assignments(&mut state, &assigned);
        // The shell performs redirections itself, before and whatever the command does.
        let redirected = self.redirects(&mut state, &redirects);
        let input = redirected.stdin.clone().unwrap_or_else(|| stdin.clone());
        let (state, failed) = self.apply_redirects(&state, &redirected);
        let (Some(readings), Some(argvs)) = (product(assignments), product(words)) else {
            return self.stop(state, "a command with too many possible readings");
        };
        let mut outcomes = Outcomes::default();
        let mut streams = Vec::new();
        for argv in &argvs {
            for chosen in &readings {
                let moved = redirected.stdin.is_some();
                let ran = self.dispatch(state.clone(), argv, chosen, &input, moved);
                outcomes.add(ran.outcomes);
                streams.push(ran.stdout);
            }
        }
        if command.word_or_name.is_none() && redirects.is_empty() && assignments_succeed {
            outcomes.fail.clear();
        }
        outcomes = self.after_failed_redirects(outcomes, failed, &argvs);
        // A redirection that fails keeps the command from running, so that it writes nothing;
        // only a duplicated descriptor, which opens no file, and `/dev/null` never fail.
        let may_fail = redirected
            .opens
            .iter()
            .flatten()
            .any(|effect| effect.path.literal() != Some("/dev/null"));
        let stdout = match merge_streams(streams) {
            _ if redirected.stdout_moved || may_fail => Stream::Unknown,
            // What else goes there may be any text.
            Stream::Holds(_) if redirected.stdout_shared => Stream::Unknown,
            stdout => stdout,
        };
        Ran { outcomes, stdout }
    }

    /// Expands one word, process substitution or redirection of a simple command.
    fn item<'item>(
        &mut self,
        state: &mut State,
        item: &'item ast::CommandPrefixOrSuffixItem,
        mode: Mode,
        words: &mut Vec<Vec<Vec<Arg>>>,
        redirects: &mut Vec<&'item ast::IoRedirect>,
    ) {
        match item {
            // An assignment after the command name is an ordinary argument.
            ast::CommandPrefixOrSuffixItem::Word(word)
            | ast::CommandPrefixOrSuffixItem::AssignmentWord(_, word) => {
                words.push(self.expand(state, &word.value, mode));
            }
            ast::CommandPrefixOrSuffixItem::IoRedirect(redirect) => redirects.push(redirect),
            ast::CommandPrefixOrSuffixItem::ProcessSubstitution(_, subshell) => {
                let content = self.process_substitution(state, subshell).produced();
                words.push(vec![vec![Arg::Pipe(content)]]);
            }
        }
    }

    /// Runs a process substitution in a subshell and returns what its pipe carries.
    fn process_substitution(
        &mut self,
        state: &mut State,
        subshell: &ast::SubshellCommand,
    ) -> Stream {
        let ran = self.list(&subshell.list, vec![state.clone()], &Stream::Unknown);
        for changes in self.confine(ran.outcomes).changes() {
            state.changes.merge(changes);
        }
        ran.stdout
    }

    /// Expands a command's assignments from left to right, each with the ones before it set, and
    /// returns the values each may set. The variables are then as they were, since only the
    /// command the assignments come before gets them.
    fn assignments(
        &mut self,
        state: &mut State,
        assigned: &[&ast::Assignment],
    ) -> Vec<Vec<Vec<(String, Value)>>> {
        let mut assignments = Vec::new();
        let mut before = Vec::new();
        for assignment in assigned {
            let (name, values) = self.assignment(state, assignment);
            let value = match values.as_slice() {
                [value] => value.clone(),
                _ => Value::Unknown,
            };
            before.push((name.clone(), state.assigned(&name), value.clone()));
            state.set_var(&name, value);
            let values = values.into_iter().map(|value| vec![(name.clone(), value)]);
            assignments.push(values.collect());
        }
        for (name, value, set) in before.into_iter().rev() {
            if state.clobbered() || state.assigned(&name) != Some(set) {
                // A later expansion set the variable too, as `${x:=y}` does, which bash keeps.
                state.set_var(&name, Value::Unknown);
            } else if let Some(value) = value {
                state.set_var(&name, value);
            } else {
                state.forget_var(&name);
            }
        }
        assignments
    }

    /// Expands an assignment and returns the variable name and the values it may set.
    fn assignment(
        &mut self,
        state: &mut State,
        assignment: &ast::Assignment,
    ) -> (String, Vec<Value>) {
        let name = match &assignment.name {
            ast::AssignmentName::VariableName(name) => name.clone(),
            ast::AssignmentName::ArrayElementName(name, index) => {
                // An indexed array's subscript is arithmetic, which can run code.
                self.arithmetic(state, index);
                name.clone()
            }
        };
        let values = match &assignment.value {
            ast::AssignmentValue::Scalar(word) => self
                .expand(state, &word.value, Mode::Single)
                .iter()
                .map(|alternative| match alternative.as_slice() {
                    [word] => Value::of(word),
                    _ => Value::Unknown,
                })
                .collect(),
            ast::AssignmentValue::Array(elements) => {
                for (key, value) in elements {
                    if let Some(key) = key {
                        self.expand(state, &key.value, Mode::Single);
                    }
                    self.expand(state, &value.value, Mode::Fields);
                }
                vec![Value::Unknown]
            }
        };
        // An assignment to a read-only variable fails and leaves it as it was.
        if is_read_only(&name) || state.clobbered() {
            return (name, vec![Value::Unknown]);
        }
        let existing = self.var(state, &name);
        let mut values: Vec<Value> = values
            .into_iter()
            .map(|value| match (&assignment.name, assignment.append, value) {
                (ast::AssignmentName::ArrayElementName(..), _, _) => Value::Unknown,
                (_, true, Value::Literal(appended)) => match &existing {
                    Value::Literal(existing) => Value::Literal(format!("{existing}{appended}")),
                    Value::Unset => Value::Literal(appended),
                    Value::Holds(_) | Value::Unknown => Value::Unknown,
                },
                (_, true, _) => Value::Unknown,
                (_, false, value) => value,
            })
            .collect();
        values.sort();
        values.dedup();
        (name, values)
    }

    /// Evaluates redirections into effects and the streams they supply.
    pub(super) fn redirects(
        &mut self,
        state: &mut State,
        redirects: &[&ast::IoRedirect],
    ) -> Redirected {
        let mut redirected = Redirected::default();
        for redirect in redirects.iter().copied() {
            let opened = match redirect {
                ast::IoRedirect::File(fd, kind, target) => {
                    let reads = matches!(
                        kind,
                        ast::IoFileRedirectKind::Read
                            | ast::IoFileRedirectKind::ReadAndWrite
                            | ast::IoFileRedirectKind::DuplicateInput
                    );
                    let default_fd = i32::from(!reads);
                    let fd = fd.unwrap_or(default_fd);
                    let mut content = Stream::Unknown;
                    let paths = match target {
                        ast::IoFileRedirectTarget::Filename(word) => {
                            self.redirect_targets(state, &word.value)
                        }
                        ast::IoFileRedirectTarget::Fd(_) => Vec::new(),
                        // `>&word` with a word that is not a number writes to that file.
                        ast::IoFileRedirectTarget::Duplicate(word) => {
                            let arg = self.single_arg(state, &word.value);
                            // Another descriptor sent where stdout goes, as `2>&1` sends stderr,
                            // writes there too.
                            redirected.stdout_shared |=
                                fd != 1 && arg.literal().is_none_or(|text| text == "1");
                            match arg.literal() {
                                Some(text)
                                    if text == "-"
                                        || text
                                            .chars()
                                            .all(|character| character.is_ascii_digit()) =>
                                {
                                    Vec::new()
                                }
                                Some(_) | None => vec![arg],
                            }
                        }
                        ast::IoFileRedirectTarget::ProcessSubstitution(_, subshell) => {
                            content = self.process_substitution(state, subshell).produced();
                            Vec::new()
                        }
                    };
                    // Whatever the target, the descriptor no longer carries what it did, but for
                    // stdin read from itself.
                    let itself = fd == 0
                        && matches!(
                            paths.as_slice(),
                            [Arg::Literal(path)] if models::is_stdin(path)
                        );
                    if !itself {
                        redirected.holds(state, fd, content, reads);
                    }
                    let kinds: &[EffectKind] = match kind {
                        ast::IoFileRedirectKind::Read => &[EffectKind::Read],
                        ast::IoFileRedirectKind::ReadAndWrite => {
                            &[EffectKind::Read, EffectKind::Write]
                        }
                        ast::IoFileRedirectKind::Write
                        | ast::IoFileRedirectKind::Append
                        | ast::IoFileRedirectKind::Clobber
                        | ast::IoFileRedirectKind::DuplicateInput
                        | ast::IoFileRedirectKind::DuplicateOutput => &[EffectKind::Write],
                    };
                    opens(paths, kinds)
                }
                ast::IoRedirect::HereDocument(fd, document) => {
                    let content = self.here_document(state, document);
                    redirected.holds(state, fd.unwrap_or(0), content, true);
                    vec![Vec::new()]
                }
                ast::IoRedirect::HereString(fd, word) => {
                    let content = match self.single_arg(state, &word.value) {
                        Arg::Literal(text) => Stream::Literal(format!("{text}\n")),
                        Arg::Unknown { .. } | Arg::Below { .. } | Arg::Pipe(_) => Stream::Produced,
                    };
                    redirected.holds(state, fd.unwrap_or(0), content, true);
                    vec![Vec::new()]
                }
                ast::IoRedirect::OutputAndError(word, _) => {
                    redirected.stdout_moved = true;
                    opens(
                        self.redirect_targets(state, &word.value),
                        &[EffectKind::Write],
                    )
                }
            };
            redirected.opens.extend(opened);
        }
        redirected
    }

    /// Emits the effects of redirections, which the shell performs itself, and returns the
    /// state where they all worked and, for each open, the state where it failed.
    ///
    /// The shell opens in order and stops at an open that fails, so that state holds the
    /// changes of the opens before it alone.
    pub(super) fn apply_redirects(
        &mut self,
        state: &State,
        redirected: &Redirected,
    ) -> (State, Vec<State>) {
        let mut effects = Vec::new();
        let mut failed = Vec::new();
        let mut worked = state.clone();
        for opens in &redirected.opens {
            failed.push(worked.clone());
            let opened = self.resolve_all(state, opens);
            record_changes(&mut worked, &opened, true);
            effects.extend(opened);
        }
        if !effects.is_empty() {
            self.emit_redirects(state, effects);
        }
        (worked, failed)
    }

    /// Emits the files redirections open, as a run of no program.
    fn emit_redirects(&mut self, state: &State, effects: Vec<Effect>) {
        let run = Run {
            tool: None,
            program: None,
            facts: Vec::new(),
            lists: Vec::new(),
            effects,
            transparent: true,
            repository: None,
            gh: None,
            published: Vec::new(),
        };
        self.emit(state, &Execution::Run(Box::new(run)));
    }

    /// Adds to the outcomes of a simple command the paths where one of its redirections failed, one
    /// for each state of `failed`, which kept it from running.
    fn after_failed_redirects(
        &mut self,
        mut outcomes: Outcomes,
        failed: Vec<State>,
        argvs: &[Vec<Arg>],
    ) -> Outcomes {
        let special = argvs.iter().all(|argv| {
            argv.first()
                .and_then(Arg::literal)
                .is_some_and(is_special_builtin)
        });
        // A POSIX shell, which `sh` is as dash and as bash, exits when a special builtin's
        // redirection fails, while bash and zsh go on, even after `exec` or `exit`.
        if special && self.dialect == Dialect::Sh {
            for state in failed {
                outcomes.add(Outcomes::ended(Truth::No, state.changes));
            }
            return outcomes;
        }
        // `stop` records every change, so any failed state serves.
        if let Some(state) = failed.first()
            && outcomes.ended.any()
        {
            let reason = "a redirection that may fail and leave the shell running";
            outcomes.add(self.stop(state.clone(), reason).outcomes);
        }
        outcomes.fail.extend(failed);
        outcomes
    }

    /// Resolves effect specs from the state's working directory, dropping those on no file.
    fn resolve_all(&self, state: &State, specs: &[EffectSpec]) -> Vec<Effect> {
        let view = self.view(state);
        specs
            .iter()
            .filter_map(|spec| resolve_effect(&view, &state.cwd, spec))
            .collect()
    }

    /// Expands a redirection target: bash and zsh glob it, and each word it may become is a
    /// possible target, while POSIX `sh` takes it as one word.
    fn redirect_targets(&mut self, state: &mut State, text: &str) -> Vec<Arg> {
        let mode = if self.dialect == Dialect::Sh {
            Mode::Single
        } else {
            Mode::Fields
        };
        let mut targets: Vec<Arg> = self
            .expand(state, text, mode)
            .into_iter()
            .flatten()
            .collect();
        if targets.is_empty() {
            targets.push(Arg::unknown());
        }
        targets
    }

    /// Returns a here-document's content; an unquoted delimiter means its expansions run.
    fn here_document(&mut self, state: &mut State, document: &ast::IoHereDocument) -> Stream {
        let body = if document.remove_tabs {
            document
                .doc
                .value
                .split_inclusive('\n')
                .map(|line| line.trim_start_matches('\t'))
                .collect()
        } else {
            document.doc.value.clone()
        };
        if !document.requires_expansion {
            return Stream::Literal(body);
        }
        let Some(pieces) = parse::here_document(&body, &self.dialect) else {
            self.opaque_here(state, "a here-document brush cannot read");
            return Stream::Produced;
        };
        match self.literal_text(state, &pieces) {
            Some(text) => Stream::Literal(text),
            None => Stream::Produced,
        }
    }

    /// Expands a word into exactly one argument, as a here-string.
    pub(super) fn single_arg(&mut self, state: &mut State, text: &str) -> Arg {
        let alternatives = self.expand(state, text, Mode::Single);
        match alternatives.as_slice() {
            [single] => match single.as_slice() {
                [arg] => arg.clone(),
                _ => Arg::unknown(),
            },
            _ => Arg::unknown(),
        }
    }

    /// Returns the value of a variable in `state`.
    pub(super) fn var(&self, state: &State, name: &str) -> Value {
        match name {
            "PWD" if state.keeps_own(name) => {
                state.cwd.logical.exact().map_or(Value::Unknown, |cwd| {
                    Value::Literal(cwd.as_str().to_owned())
                })
            }
            "IFS" if state.keeps_own(name) => Value::Literal(" \t\n".to_owned()),
            // The seconds since the shell started, whatever its environment holds.
            "SECONDS" if state.keeps_own(name) && self.dialect != Dialect::Sh => {
                Value::Holds(Content::Number)
            }
            _ => state
                .assigned(name)
                .unwrap_or_else(|| match self.context.environment.get(name) {
                    Some(Some(value)) => Value::Literal(value.clone()),
                    Some(None) => Value::Unset,
                    None => Value::Unknown,
                }),
        }
    }

    /// Runs one argv reading of a simple command.
    fn dispatch(
        &mut self,
        mut state: State,
        argv: &[Arg],
        assignments: &[(String, Value)],
        stdin: &Stream,
        stdin_moved: bool,
    ) -> Ran {
        if argv.is_empty() {
            // Only assignments and redirections: they act on the shell itself.
            for (name, value) in assignments {
                state.set_var(name, value.clone());
            }
            return Ran::both(vec![state]);
        }
        self.run_named(state, argv, assignments, stdin, stdin_moved)
    }

    /// Runs the command its words name; `stdin_moved` says whether the command's own redirections
    /// replace its standard input.
    fn run_named(
        &mut self,
        state: State,
        words: &[Arg],
        assignments: &[(String, Value)],
        stdin: &Stream,
        stdin_moved: bool,
    ) -> Ran {
        let found = match self.find(&state, words) {
            Ok(found) => found,
            Err(reason) => return self.stop(state, reason),
        };
        let (run, replaces) = match found {
            Found::Function(id, args) => {
                return self.call_function(state, id, args, assignments, stdin);
            }
            Found::Nothing { replaces } => {
                // `exec` without a command only applies its redirections to the shell, where one of
                // standard input changes what every later command reads, which the walk does not
                // follow.
                if replaces && stdin_moved {
                    return self.stop(state, "exec changes the shell's standard input");
                }
                return Ran::both(vec![state]);
            }
            Found::LookupOnly(args) => {
                let run = self.run_program(state, "command", args, true, assignments, stdin);
                (run, false)
            }
            Found::Builtin(name, args) => {
                // Assignments before a builtin last while it runs, or after it before a special
                // builtin in POSIX `sh`, which the walk does not follow, even of a plain variable,
                // which a builtin may read, as `printf -v 'a[i=VAR]'` does. `IFS` only decides how
                // `read` splits what it reads, which the walk does not know anyway.
                let only_splits =
                    name == "read" && assignments.iter().all(|(name, _)| name == "IFS");
                if !assignments.is_empty() && !only_splits {
                    return self.stop(state, "assignments before a builtin");
                }
                if let Some(ran) = self.builtin(state.clone(), name, args, stdin) {
                    return ran;
                }
                // A builtin that changes nothing the walk tracks, whose model gives its effects.
                let (mut outcomes, stdout) = self
                    .run_program(state, name, args, true, &[], stdin)
                    .outcomes();
                match name {
                    ":" | "true" => outcomes.fail.clear(),
                    "false" => outcomes.ok.clear(),
                    _ => {}
                }
                return Ran { outcomes, stdout };
            }
            Found::Program {
                name,
                args,
                replaces,
            } => {
                let run = self.run_program(state, name, args, false, assignments, stdin);
                (run, replaces)
            }
        };
        // The program replaces the shell, or the shell exits when it cannot start it, so
        // nothing after it runs.
        if replaces {
            return Ran {
                outcomes: Outcomes::ended(Truth::Unknown, run.failed.changes),
                stdout: run.stdout,
            };
        }
        let (outcomes, stdout) = run.outcomes();
        Ran { outcomes, stdout }
    }

    /// Looks up what the shell runs for a command's words: after any precommand modifiers, a
    /// function, builtin or program; or returns why the walk cannot tell.
    fn find<'words>(
        &self,
        state: &State,
        words: &'words [Arg],
    ) -> Result<Found<'words>, &'static str> {
        // An unknown name runs an unknown program with its words, which is opaque; expansion
        // alone makes words, not shell syntax, so it runs no code the command made.
        let Some((Arg::Literal(name), mut args)) = words.split_first() else {
            return Err("the command name is not a literal word");
        };
        if self.is_unread_keyword(name) {
            return Err("a zsh keyword brush reads as a command name");
        }
        let zsh = self.dialect == Dialect::Zsh;
        let mut name = name;
        let mut lookup = Lookup::Anything;
        let mut nested = false;
        // Whether an `exec` replaces the shell with the command.
        let mut replaces = false;
        // Strip `command`, `builtin`, `exec` and zsh's modifiers, which run the rest of the
        // words as a command, unless an alias or a function of that name stands in for one.
        // Each sets how the name after it is looked up.
        loop {
            // An alias replaces a command's first word before anything else reads it, and zsh
            // expands one after a modifier too.
            if state.aliases.contains(name) {
                return Err("an alias the shell defined at its start");
            }
            let modifier = match name.as_str() {
                "command" | "builtin" | "exec" => zsh || lookup.finds_builtins(),
                "noglob" | "nocorrect" | "-" => zsh,
                _ => false,
            };
            if let Some(reason) = self.unfollowed(state, lookup, name, modifier, nested, args) {
                return Err(reason);
            }
            if lookup == Lookup::Anything
                && let Some(&function) = state.functions.get(name)
            {
                return match function {
                    Function::Defined(id) => Ok(Found::Function(id, args)),
                    Function::Startup => Err("a function the shell defined at its start"),
                };
            }
            if !modifier {
                break;
            }
            match name.as_str() {
                "command" | "builtin" | "exec" => {
                    match modifier_options(name, args) {
                        Some(Modified::Run(rest)) => args = rest,
                        Some(Modified::LookupOnly) => return Ok(Found::LookupOnly(args)),
                        None => {
                            return Err("a precommand modifier option the walk does not follow");
                        }
                    }
                    let Some(next) = Lookup::after(name, &self.dialect) else {
                        return Err("a modifier some shells lack");
                    };
                    lookup = next;
                    replaces |= name == "exec";
                }
                "noglob" | "-" => lookup = Lookup::Anything,
                _ => {}
            }
            let Some((first, tail)) = args.split_first() else {
                return Ok(Found::Nothing { replaces });
            };
            let Arg::Literal(next) = first else {
                return Err("the command name is not a literal word");
            };
            name = next;
            args = tail;
            nested = true;
        }
        let builtin = self.is_builtin(name);
        // A name the walk does not list may still be a builtin a module adds, such as zsh's
        // `zpty`, so it is neither a program nor known to fail.
        if lookup == Lookup::Builtins && !builtin {
            return Err("a builtin the walk does not know");
        }
        Ok(if lookup.finds_builtins() && builtin {
            Found::Builtin(name, args)
        } else {
            Found::Program {
                name,
                args,
                replaces,
            }
        })
    }

    /// Returns how a command ends that does not run, since a glob after `words` matches no file
    /// under zsh.
    ///
    /// zsh names the command from its leading words, then globs, and opens its redirections
    /// last. The error ends the process that globs, which is the child for a program, and the
    /// shell itself for a builtin, a function or a glob in the name's place.
    fn unmatched(&mut self, state: &State, words: Vec<Vec<Vec<Arg>>>) -> Ran {
        let Some(argvs) = product(words) else {
            return self.stop(state.clone(), "a command with too many possible readings");
        };
        let mut outcomes = Outcomes::default();
        for argv in &argvs {
            let found = (!argv.is_empty()).then(|| self.find(state, argv));
            match found {
                Some(Err(reason)) => outcomes.add(self.stop(state.clone(), reason).outcomes),
                Some(Ok(Found::Program {
                    replaces: false, ..
                })) => outcomes.fail.push(state.clone()),
                Some(Ok(_)) | None => {
                    outcomes.add(Outcomes::ended(Truth::No, state.changes.clone()));
                }
            }
        }
        Ran {
            outcomes,
            stdout: Stream::Unknown,
        }
    }

    /// Returns why the walk cannot follow how the shell looks `name` up under `lookup`, if it
    /// cannot: zsh's `POSIX_BUILTINS` option decides it, zsh takes a `--` after `builtin` as the
    /// builtin's name, or a `noglob` after another modifier comes after the walk expanded the
    /// words.
    fn unfollowed(
        &self,
        state: &State,
        lookup: Lookup,
        name: &str,
        modifier: bool,
        nested: bool,
        args: &[Arg],
    ) -> Option<&'static str> {
        let options_decide = match lookup {
            Lookup::ZshCommand => modifier || self.is_builtin(name),
            Lookup::ZshExec => {
                modifier || self.is_builtin(name) || state.functions.contains_key(name)
            }
            Lookup::Anything | Lookup::NoFunctions | Lookup::Builtins | Lookup::Programs => false,
        };
        let zsh = self.dialect == Dialect::Zsh;
        if options_decide {
            Some("a name zsh's options decide how to look up")
        } else if zsh && name == "builtin" && args.first().and_then(Arg::literal) == Some("--") {
            Some("a builtin named `--`")
        } else if zsh && name == "noglob" && nested {
            Some("a `noglob` after another modifier")
        } else {
            None
        }
    }

    /// Calls a shell function, whose body runs in this shell.
    fn call_function(
        &mut self,
        mut state: State,
        id: usize,
        args: &[Arg],
        assignments: &[(String, Value)],
        stdin: &Stream,
    ) -> Ran {
        let Some((definition, source)) = self.functions.get(id).cloned() else {
            return self.stop(state, "a function the walk lost track of");
        };
        if self.depth >= MAX_DEPTH {
            return self.stop(state, "functions call each other too deeply to analyze");
        }
        let before = state.clone();
        let outer_locals = std::mem::take(&mut state.locals);
        state.parameters.set(args);
        if self.dialect == Dialect::Zsh {
            // zsh gives a function its own name as `$0`.
            state.parameters.forget_name();
        }
        // Assignments before a function reach the programs it runs.
        for (name, value) in assignments {
            state.set_var(name, value.clone());
            state.export(name);
        }
        self.depth += 1;
        let saved_source = std::mem::replace(&mut self.source, source);
        let ast::FunctionBody(body, redirects) = &definition.body;
        let outcomes = match redirects {
            Some(redirects) => {
                let redirected =
                    self.redirects(&mut state, &redirects.0.iter().collect::<Vec<_>>());
                let input = redirected.stdin.clone().unwrap_or_else(|| stdin.clone());
                let (entry, failed) = self.apply_redirects(&state, &redirected);
                let mut outcomes = self.compound(body, vec![entry], &input);
                outcomes.fail.extend(failed);
                outcomes
            }
            None => self.compound(body, vec![state], stdin),
        };
        let outcomes = self.confine(outcomes);
        self.source = saved_source;
        self.depth -= 1;
        // Locals, parameters and temporary assignments end with the call.
        let restore = |mut after: State| {
            let names: Vec<String> = after
                .locals
                .iter()
                .cloned()
                .chain(assignments.iter().map(|(name, _)| name.clone()))
                .collect();
            for name in names {
                match before.assigned(&name) {
                    Some(value) => after.set_var(&name, value),
                    None => after.forget_var(&name),
                }
                after.restore_export(&name, &before);
            }
            after.locals.clone_from(&outer_locals);
            after.parameters.clone_from(&before.parameters);
            after
        };
        Ran {
            outcomes: Outcomes {
                ok: outcomes.ok.into_iter().map(restore).collect(),
                fail: outcomes.fail.into_iter().map(restore).collect(),
                unknown: outcomes.unknown.into_iter().map(restore).collect(),
                ..outcomes
            },
            stdout: Stream::Unknown,
        }
    }

    /// Runs a program, or a builtin that changes nothing the walk tracks, through its model and
    /// returns the state after it and its output.
    ///
    /// `assigned` holds the variables set for the program alone: by the command line before its
    /// name, or by the launcher that starts it.
    pub(super) fn run_program(
        &mut self,
        mut state: State,
        word: &str,
        args: &[Arg],
        builtin: bool,
        assigned: &[(String, Value)],
        stdin: &Stream,
    ) -> ProgramRun {
        let name = word.rsplit('/').next().unwrap_or(word);
        // The assignments that may change what the program does: all but those of variables
        // the policy or the program's model calls plain, which still reach the models and facts
        // that read them.
        let unplain = self.unplain(name, assigned);
        let identity = self.identity(&state, word, builtin, &unplain);
        let names: Vec<String> = assigned.iter().map(|(name, _)| name.clone()).collect();
        let behavior = models::behavior(&Invocation {
            name,
            args,
            identity: &identity,
            stdin,
            exported: &self.context.exported,
            assigned: &names,
            environment_changed: self.environment_changed(&state),
        });
        let mut specs = behavior.effects.clone();
        let mut facts = behavior.facts.clone();
        specs.extend(executes(word));
        let mut value_specs = Vec::new();
        if !unplain.is_empty() {
            // A variable may change what the program does, so only what the argv proves still
            // holds, and a value may name a file it uses.
            let produced = unplain.iter().any(|(_, value)| value.may_be_code());
            facts = open_facts(name, &behavior.subcommand, &facts, produced);
            value_specs = fallback(&words(unplain.iter().map(|(_, value)| value))).effects;
        }
        // A model describes the program it is named after, which only a trusted file is, so
        // another file may run as code the text the command makes.
        let vouched = self.trusted(&identity);
        let gets_made_text = models::gets_made_text(args, stdin);
        if (!vouched && gets_made_text) || (!builtin && self.passes_made_text(&state)) {
            may_run_made_text(&mut facts);
        }
        // A variable set for the program alone may change what it does.
        let unset = Truth::from_bool(unplain.is_empty()).or(Truth::Unknown);
        // A call that only reads, as `git status` does, leaves every repository as it was.
        let read_only = behavior.read_only().and(unset);
        facts.push((models::READ_ONLY, read_only));
        let program = Program {
            name: name.to_owned(),
            subcommand: behavior.subcommand.clone(),
            args: args.to_vec(),
            options: behavior.options,
            leading: behavior.leading,
            identity,
            unlisted: self.unlisted_variable(assigned),
            variables: self.process(&state, assigned).into_variables(),
        };
        // Only the program a model describes looks its repository up as the model says.
        let repository = behavior.repository.as_ref().filter(|_| vouched);
        // gh looks its repository up with the git its `PATH` finds, and git with itself.
        let path_git = behavior.path_git.then(|| self.path_program(&state, "git"));
        let lookup = path_git.as_ref().unwrap_or(&program.identity);
        // A variable the command exported, or set for git alone, may pass git settings, such as
        // `commit.cleanup`, or point it at other hooks.
        let plain = unplain.is_empty() && !self.environment_changed(&state);
        let published = self.place_published(&state, &behavior.published, plain);
        let probe = self.repository_lookup(&state, repository, lookup);
        let trusted = probe.as_ref().filter(|_| vouched && unplain.is_empty());
        if let Some(revision) = &behavior.revision {
            self.settle_revision(&state, revision, trusted, &mut facts, &mut specs);
        }
        self.place_from_top(&state, &behavior.from_top, trusted, &mut specs);
        let stdout = self.printed(&state, behavior.stdout, probe.as_ref(), vouched && plain);
        let mut effects = self.resolve_all(&state, &specs);
        let value_effects = self.resolve_all(&state, &value_specs);
        let changes_repositories = self.changes_repositories(
            &state,
            behavior.repository_change,
            vouched,
            read_only,
            probe.as_ref(),
        );
        // What a clone or init makes is read before it changes anything.
        let made = (behavior.cloned, behavior.initialized);
        let made_checkout = vouched
            .then(|| self.made_checkout(&state, made, lookup))
            .flatten();
        let execution = Execution::Run(Box::new(Run {
            tool: None,
            repository: probe,
            gh: self.gh_environment(&state, name, &unplain),
            program: Some(program),
            facts,
            lists: behavior.lists,
            effects: [effects.as_slice(), &value_effects].concat(),
            transparent: behavior.transparent,
            published,
        }));
        self.emit(&state, &execution);
        let links: Vec<(AbsPath, String)> = behavior
            .links
            .iter()
            .filter_map(|link| self.new_link(&state, link))
            .collect();
        let mut known = self.settle_paths(&state, &mut effects, vouched);
        known.checkout = made_checkout;
        record_changes(&mut state, &effects, vouched);
        self.record_repository_change(&mut state, changes_repositories, &execution);
        let made: Vec<AbsPath> = links.iter().map(|(path, _)| path.clone()).collect();
        for (path, target) in links {
            state.changes.link(path, target);
        }
        // A builtin runs in the shell, which no environment variable redirects.
        if !builtin {
            self.note_environment(&state, assigned, &unplain, &behavior.children);
        }
        for child in behavior.children {
            self.run_child(&mut state, child, assigned, gets_made_text);
        }
        // A file a variable's value names changes for the steps after the program, so that what
        // the program starts is still read from the snapshot.
        record_changes(&mut state, &value_effects, vouched);
        ProgramRun::new(state, stdout, &made, known)
    }

    /// Keeps the effects of a program that change what is there, and returns what is known to be
    /// there where it succeeds: the paths a removal leaves empty and the directories a `mkdir`
    /// makes, read before the program changes anything. A removal of nothing and a `mkdir` of a
    /// directory that is there change nothing, and a file that replaces anything but a symlink
    /// changes what an open for output does.
    fn settle_paths(&self, state: &State, effects: &mut Vec<Effect>, vouched: bool) -> Succeeded {
        let view = self.view(state);
        let mut known = Succeeded::default();
        effects.retain_mut(|effect| {
            let (true, Place::Exact(path)) = (vouched, &effect.target.object) else {
                return true;
            };
            match effect.operation {
                Operation::Remove if view.entry_of(path) == Some(Entry::Missing) => false,
                Operation::Remove => {
                    known.removed.push(path.clone());
                    true
                }
                // `mkdir -p` leaves a directory, or a symlink to one, as it is.
                Operation::MakeDirectory if view.is_directory(path) == Truth::Yes => false,
                Operation::MakeDirectory => {
                    known.directories.extend(view.new_directories(path));
                    true
                }
                Operation::Replace => {
                    if view.holds_no_link(path) {
                        effect.operation = Operation::Open;
                    }
                    true
                }
                Operation::Any | Operation::Open | Operation::Touch => true,
            }
        });
        known
    }

    /// Places the effects git resolves from the top of the worktree there, as the repository
    /// the `probe` of a git the model describes reaches shows it, and a relative one at a path
    /// of unknown place where it does not.
    fn place_from_top(
        &self,
        state: &State,
        effects: &[EffectSpec],
        probe: Option<&Probe>,
        specs: &mut Vec<EffectSpec>,
    ) {
        let top = || probe.and_then(|probe| self.view(state).worktree(probe));
        for effect in effects {
            let path = match effect.path.literal() {
                Some(path) if path.starts_with('/') => effect.path.clone(),
                Some(path) => {
                    top().map_or_else(Arg::unknown, |top| Arg::Literal(format!("{top}/{path}")))
                }
                None => Arg::unknown(),
            };
            specs.push(EffectSpec {
                path,
                ..effect.clone()
            });
        }
    }

    /// Settles a `git checkout` of one word that may be a revision or a pathspec: where the
    /// repository the `probe` of a git the model describes reaches shows git reads it as a
    /// revision, it switches branches, which keeps every change, and names no path; otherwise
    /// the word has its effect as a path.
    fn settle_revision(
        &self,
        state: &State,
        revision: &Revision,
        probe: Option<&Probe>,
        facts: &mut [(&'static str, Truth)],
        specs: &mut Vec<EffectSpec>,
    ) {
        let switches = probe
            .and_then(|probe| self.view(state).checkout(probe, &revision.name))
            .is_some_and(|found| switches(revision, &found));
        if !switches {
            specs.push(revision.effect.clone());
            return;
        }
        for (name, truth) in facts {
            if *name == "discards_changes" {
                *truth = Truth::No;
            }
        }
    }

    /// Returns the checkout a `git clone` or `git init` makes, with what git reports of it, unless
    /// a step before may have changed what git gives it.
    fn made_checkout(
        &self,
        state: &State,
        (cloned, initialized): (Option<Cloned>, Option<Arg>),
        git: &Identity,
    ) -> Option<(AbsPath, Checkout)> {
        let checkout = if cloned.is_some() {
            self.clone_checkout(state, cloned, git)?
        } else {
            self.init_checkout(state, initialized.as_ref())?
        };
        // An earlier step may have changed the settings git gives every repository, those it
        // reads outside any.
        let root = self.repository_lookup(state, Some(&literal("/")), git)?;
        self.view(state).new_remotes_kept(&root).then_some(checkout)
    }

    /// Returns the checkout a `git clone` makes, with the remote it gives the source and the
    /// github.com repository it takes from it: the one a github.com URL names, or the one a
    /// local repository's remotes name, read before the clone. It is `None` unless the
    /// checkout's path is absent in the snapshot and after the steps before, since a clone into
    /// a directory that is there may fail and leave it as it was.
    fn clone_checkout(
        &self,
        state: &State,
        cloned: Option<Cloned>,
        git: &Identity,
    ) -> Option<(AbsPath, Checkout)> {
        let cloned = cloned?;
        let view = self.view(state);
        let Place::Exact(destination) =
            physical_place(&view, &state.cwd, cloned.destination.literal()?, false)
        else {
            return None;
        };
        if view.entry(&destination) != Some(Entry::Missing)
            || view.entry_of(&destination) != Some(Entry::Missing)
        {
            return None;
        }
        // A local source's remotes hold while no step changed the source or its settings, and
        // only a repository's own path stands for them.
        let repository = cloned.source.literal().and_then(github_url).or_else(|| {
            let probe = self.repository_lookup(state, Some(&cloned.source), git)?;
            checkout_repository(&probe, |probe| {
                let (source, settings) = view.remote_settings(probe)?;
                (source.worktree == probe.dir || source.git_dir == probe.dir)
                    .then_some((source, settings))
            })
        });
        let checkout = Checkout {
            repository,
            remotes: cloned.remote.map(|remote| vec![remote]),
        };
        Some((destination, checkout))
    }

    /// Returns the checkout a `git init` makes in `directory`, which has no remotes where its
    /// `.git` is not there yet: git keeps the config of a repository it initializes again.
    fn init_checkout(&self, state: &State, directory: Option<&Arg>) -> Option<(AbsPath, Checkout)> {
        let view = self.view(state);
        // git enters the directory, through a symlink to it.
        let Place::Exact(directory) =
            physical_place(&view, &state.cwd, directory?.literal()?, true)
        else {
            return None;
        };
        if view.entry_of(&directory.child(".git")) != Some(Entry::Missing) {
            return None;
        }
        let checkout = Checkout {
            repository: None,
            remotes: Some(Vec::new()),
        };
        Some((directory, checkout))
    }

    /// Records how far a git or gh call that may do more than read may have changed a
    /// repository's state beyond the paths it names, as `git checkout` rewrites the worktree. A
    /// fetch or a push that only adds and moves refs does so in the repository its run acts in,
    /// by its common git directory, and only there: a submodule git fetches or pushes with it is
    /// another repository.
    fn record_repository_change(
        &self,
        state: &mut State,
        change: Option<RepositoryChange>,
        execution: &Execution,
    ) {
        let probe = match execution {
            Execution::Run(run) => run.repository.as_ref(),
            Execution::Opaque { .. } => None,
        };
        match change {
            Some(RepositoryChange::Tracking) => match probe
                .and_then(|probe| self.view(state).repository(probe))
                .map(|repository| repository.common_dir.clone())
            {
                Some(repository) => state.changes.change_tracking(repository),
                None => state.changes.change_refs(),
            },
            Some(RepositoryChange::HeadBranch | RepositoryChange::Local) => {
                state.changes.change_refs();
            }
            Some(RepositoryChange::Any | RepositoryChange::Patch) => {
                state.changes.change_repositories();
            }
            Some(RepositoryChange::Head) => state.changes.commit(),
            Some(RepositoryChange::Nothing) | None => {}
        }
    }

    /// Returns what a program that acts on `repository` prints. Text a model spells out, as for
    /// `echo`, is taken as it is. What else a model knows of it holds only where the program is
    /// `vouched` for: trusted, and run with the environment the shell started with.
    fn printed(
        &self,
        state: &State,
        output: Output,
        repository: Option<&Probe>,
        vouched: bool,
    ) -> Stream {
        let probe = repository.filter(|_| vouched);
        let known = match output {
            Output::Stream(Stream::Holds(_)) if !vouched => None,
            Output::Stream(stream) => Some(stream),
            Output::Branch => probe
                .and_then(|probe| self.head_branch(state, probe))
                .map(Stream::Literal),
            // git prints nothing where it finds no repository.
            Output::Revision => probe
                .and_then(|probe| self.view(state).kept_repository(probe))
                .map(|_| Stream::Holds(Content::Plain)),
            Output::Path(path) => {
                let view = self.view(state);
                let place = physical_place(&view, &state.cwd, &path, false);
                let there = place
                    .exact()
                    .is_some_and(|object| view.is_there(&path, object) == Truth::Yes);
                (vouched && there).then(|| Stream::Literal(format!("{path}\n")))
            }
        };
        known.unwrap_or(Stream::Unknown)
    }

    /// Returns the branch `HEAD` names where a git run acts, or `None` where the walk cannot tell
    /// and where git does not print it as its name alone: on a detached `HEAD`, on an unborn
    /// branch, and where another ref has the branch's name.
    fn head_branch(&self, state: &State, probe: &Probe) -> Option<String> {
        let view = self.view(state);
        let push = view.push(probe, &[])?;
        let branch = push
            .head
            .as_deref()?
            .strip_prefix("refs/heads/")?
            .to_owned();
        let names = [branch];
        let unambiguous = view.push(probe, &names)?.names_branches(&names);
        let [branch] = names;
        unambiguous.then_some(branch)
    }

    /// Returns what a git or gh call may change of repository state a later step reads, beyond
    /// the paths it names, or `None` for nothing. Only the git or gh a model describes is known
    /// to change no more than the model says: nothing when it only reads, and for a commit
    /// only where `HEAD` leads when the branch it names is there or it is detached; on an unborn
    /// `HEAD` a commit may make the branch, which every worktree of the repository sees, and
    /// changes no config.
    /// A patch makes a local change, unless git reads settings from the work tree, which it may
    /// hold.
    /// Any other call may change anything.
    fn changes_repositories(
        &self,
        state: &State,
        change: Option<RepositoryChange>,
        vouched: bool,
        read_only: Truth,
        probe: Option<&Probe>,
    ) -> Option<RepositoryChange> {
        let change = change?;
        if !vouched {
            return Some(RepositoryChange::Any);
        }
        if read_only == Truth::Yes || change == RepositoryChange::Nothing {
            return None;
        }
        if change == RepositoryChange::Patch
            && probe.is_some_and(|probe| !self.view(state).worktree_holds_settings(probe))
        {
            return Some(RepositoryChange::Local);
        }
        let keeps_refs = change == RepositoryChange::HeadBranch
            && probe
                .and_then(|probe| self.view(state).push(probe, &[]))
                .is_some_and(|push| {
                    push.head
                        .as_ref()
                        .is_none_or(|head| push.refs.iter().any(|(name, _)| name == head))
                });
        Some(if keeps_refs {
            RepositoryChange::Head
        } else {
            change
        })
    }

    /// Returns the fields a program publishes, each file resolved as opening it resolves the
    /// path.
    ///
    /// A field is unknown where its file's place is.
    /// Every field is unknown without a `plain_environment`, since a variable the command line
    /// sets for the program alone may point git at other hooks.
    fn place_published(
        &self,
        state: &State,
        fields: &Fields<Arg>,
        plain_environment: bool,
    ) -> Fields<AbsPath> {
        let view = self.view(state);
        let place = |path: Arg| match physical_place(&view, &state.cwd, path.literal()?, true) {
            Place::Exact(path) => Some(path),
            Place::Below(_) | Place::Unknown => None,
        };
        fields
            .iter()
            .map(|(name, field)| {
                let placed = field
                    .clone()
                    .filter(|_| plain_environment)
                    .and_then(|field| field.placed(place));
                (*name, placed)
            })
            .collect()
    }

    /// Returns where a symlink a program is about to make lands, when nothing it would keep or
    /// enter is there yet.
    fn new_link(&self, state: &State, link: &Link) -> Option<(AbsPath, String)> {
        let view = self.view(state);
        let Place::Exact(path) = physical_place(&view, &state.cwd, link.path.literal()?, false)
        else {
            return None;
        };
        match view.entry_of(&path)? {
            Entry::Missing => {}
            Entry::Symlink(_) if link.replaces_symlink => {}
            Entry::Symlink(_) | Entry::Directory | Entry::Device | Entry::File { .. } => {
                return None;
            }
        }
        Some((path, link.target.clone()))
    }

    /// Returns the file a path-named command runs: the object the path resolves to, when it
    /// is a file every user may execute.
    fn executable(&self, state: &State, word: &str) -> Place {
        let view = self.view(state);
        match physical_place(&view, &state.cwd, word, true) {
            Place::Exact(physical)
                if view.entry_of(&physical)
                    == Some(Entry::File {
                        executable: Truth::Yes,
                    }) =>
            {
                Place::Exact(physical)
            }
            Place::Exact(_) | Place::Below(_) | Place::Unknown => Place::Unknown,
        }
    }

    /// Returns what runs for a command named `word`, given the variables set for it that may change
    /// which code it loads.
    fn identity(
        &self,
        state: &State,
        word: &str,
        builtin: bool,
        unplain: &[(String, Value)],
    ) -> Identity {
        if !unplain.is_empty() {
            Identity::File(Place::Unknown)
        } else if builtin {
            Identity::Builtin
        } else if word.contains('/') {
            Identity::File(self.executable(state, word))
        } else {
            Identity::File(self.locate(state, word))
        }
    }

    /// Returns the file a program finds as `name` on its `PATH`, unknown where an entry is
    /// empty, relative or holds `.` or `..`, which a program's own lookup may read apart from
    /// the walk's.
    fn path_program(&self, state: &State, name: &str) -> Identity {
        let plain = |entry: &str| {
            entry.starts_with('/') && !entry.split('/').any(|part| matches!(part, "." | ".."))
        };
        let plain = matches!(
            self.var(state, "PATH"),
            Value::Literal(path) if path.split(':').all(plain)
        );
        Identity::File(if plain {
            self.locate(state, name)
        } else {
            Place::Unknown
        })
    }

    /// Returns how to ask which repository a run acts on: in the directory its model names,
    /// with the git that runs the lookup, and only where the policy trusts that git and nothing
    /// in the environment points it elsewhere.
    fn repository_lookup(
        &self,
        state: &State,
        directory: Option<&Arg>,
        identity: &Identity,
    ) -> Option<Probe> {
        /// The variables git reads that leave which repository it acts on, and its config, alone.
        const HARMLESS: &[&str] = &[
            "GIT_EDITOR",
            "GIT_PAGER",
            "GIT_SEQUENCE_EDITOR",
            "GIT_TERMINAL_PROMPT",
        ];
        let directory = directory?.literal()?;
        if !self.trusted(identity) {
            return None;
        }
        let Identity::File(Place::Exact(git)) = identity else {
            return None;
        };
        // git and what starts it read no variable a policy may call plain, but a version manager's
        // shim may choose a git by one, and macOS's `/usr/bin/git` does by `DEVELOPER_DIR`.
        let shim = git.file_name() != Some("git") || git.components().any(|name| name == "shims");
        let system = git.as_str() == "/usr/bin/git";
        let chooses = |name| shim || (system && name == "DEVELOPER_DIR") || !may_be_plain(name);
        let moved = self
            .changed_variables(state)
            .is_none_or(|mut names| names.any(chooses))
            || self
                .context
                .exported
                .iter()
                .any(|name| name.starts_with("GIT_") && !HARMLESS.contains(&name.as_str()));
        if moved {
            return None;
        }
        let Place::Exact(dir) = physical_place(&self.view(state), &state.cwd, directory, true)
        else {
            return None;
        };
        Probe::new(dir, git.clone(), self.context)
    }

    /// Returns what a gh run reads from the environment the shell started with, or `None` for
    /// another `program`, or when the command line sets variables for it other than plain ones,
    /// which are never gh's, may have changed the environment, or the harness did not report a
    /// value.
    fn gh_environment(
        &self,
        state: &State,
        program: &str,
        assigned: &[(String, Value)],
    ) -> Option<GhEnvironment> {
        if program != "gh" || !assigned.is_empty() || self.environment_changed(state) {
            return None;
        }
        // gh takes an empty value as unset.
        let value = |name: &str| {
            if !self.context.exported.contains(name) {
                return Some(None);
            }
            let value = self.context.environment.get(name).cloned().flatten()?;
            Some((!value.is_empty()).then_some(value))
        };
        Some(GhEnvironment {
            repo: value("GH_REPO")?,
            host: value("GH_HOST")?,
            prompt_disabled: self.context.exported.contains("GH_PROMPT_DISABLED"),
        })
    }

    /// Looks a command name up in `PATH` as the shell does, or returns unknown when the search
    /// depends on something the walk does not know or finds nothing.
    fn locate(&self, state: &State, name: &str) -> Place {
        if self.path_unknown {
            return Place::Unknown;
        }
        let Value::Literal(path) = self.var(state, "PATH") else {
            return Place::Unknown;
        };
        self.view(state)
            .find_program(&state.cwd.physical, &path, name)
    }

    /// Returns a process with the environment a program running in `state` gets: what the shell
    /// exports, `PWD` and `OLDPWD` among it, and the variables `assigned` for the program itself.
    pub(super) fn process(&self, state: &State, assigned: &[(String, Value)]) -> State {
        let mut process = state.child(&self.context.exported);
        // A program hands the `PWD` it received to the shells it starts.
        process.set_var("PWD", self.exported_pwd(state));
        if let Some(oldpwd) = exported_oldpwd(state) {
            process.set_var("OLDPWD", oldpwd);
        }
        for (name, value) in assigned {
            process.receives(name, value.clone());
        }
        process
    }

    /// Returns the process a program running in `state` starts as `spawn` says, given the
    /// variables `assigned` for the program itself: it gets the program's own environment, then the
    /// one its launcher gives it, and last what the launcher removes and sets.
    fn spawned(&self, state: &State, assigned: &[(String, Value)], spawn: &Spawn) -> State {
        let physical = self.child_directory(state, &spawn.cwd);
        let mut process = self.process(state, assigned);
        process.cwd = Cwd {
            logical: physical.clone(),
            physical,
        };
        process.changes = state.changes.clone();
        // A launcher with a `PATH` of its own sets other variables too, as uv does `VIRTUAL_ENV`.
        process.environment_unfollowed |=
            spawn.own_path || spawn.environment == Environment::Configured;
        if spawn.environment == Environment::Unknown {
            process.starts_unknown();
        }
        for name in &spawn.unset {
            process.receives(name, Value::Unset);
        }
        for (name, value) in &spawn.set {
            process.receives(name, value.clone());
        }
        process
    }

    /// Keeps the call from an allow where a program running in `state` gets another environment than
    /// the shell's: a variable changed, one the shell reads is `assigned` for the program, or one of
    /// those that are not plain is, which the program's `children` get too.
    fn note_environment(
        &mut self,
        state: &State,
        assigned: &[(String, Value)],
        unplain: &[(String, Value)],
        children: &[Child],
    ) {
        let set = (assigned.iter().filter(|(name, _)| shell_reads(name)))
            .chain(unplain.iter().filter(|_| !children.is_empty()))
            .map(|(name, _)| name.as_str());
        let names: Option<BTreeSet<&str>> =
            (self.changed_variables(state)).map(|changed| changed.chain(set).collect());
        if names.as_ref().is_none_or(|names| !names.is_empty()) {
            self.unread_child(state, &environment_reason(names));
        }
    }

    /// Records that a launcher changes the environment of what it starts, which keeps the call
    /// from an allow whatever the variable, and changes no file.
    fn changes_environment(&mut self, state: &State, spawn: &Spawn) {
        if spawn.changes_environment() {
            let set = spawn.set.iter().map(|(name, _)| name);
            let names = (spawn.environment == Environment::Inherited)
                .then(|| spawn.unset.iter().chain(set).map(String::as_str).collect());
            self.unread_child(state, &environment_reason(names));
        }
    }

    /// Runs what a program starts, which gets the variables `assigned` for the program too.
    fn run_child(
        &mut self,
        state: &mut State,
        child: Child,
        assigned: &[(String, Value)],
        gets_made_text: bool,
    ) {
        match child {
            Child::Opaque(reason) => {
                // Code the walk does not read may be text the command makes, which may name any
                // file.
                if gets_made_text
                    || self.passes_made_text(&self.spawned(state, assigned, &Spawn::INHERIT))
                {
                    self.opaque_child(state, reason);
                } else {
                    self.unread_child(state, reason);
                }
            }
            Child::Command {
                argv,
                stdin,
                mut spawn,
            } => {
                let Some((first, args)) = argv.split_first() else {
                    return;
                };
                let Arg::Literal(word) = first else {
                    self.opaque_child(state, "a program runs a command whose name is not literal");
                    return;
                };
                if self.depth >= MAX_DEPTH {
                    self.opaque_child(state, "programs nest too deeply to analyze");
                    return;
                }
                self.changes_environment(state, &spawn);
                // What a launcher sets for a program judges it as assignments before its name
                // do, so the program is read as the shell's are: with the variables set for it,
                // in a process that does not hold them.
                let set = std::mem::take(&mut spawn.set);
                let process = self.spawned(state, assigned, &spawn);
                self.depth += 1;
                let path_unknown = self.path_unknown;
                self.path_unknown |= spawn.own_path;
                // The child may have failed, which the parent does not see.
                let after = self
                    .run_program(process, word, args, false, &set, &stdin)
                    .failed;
                self.path_unknown = path_unknown;
                self.depth -= 1;
                state.changes.merge(&after.changes);
            }
            Child::Code {
                code,
                arguments,
                shell,
                spawn,
                errexit,
            } => {
                let Stream::Literal(code) = code else {
                    self.opaque_child(state, "a program runs shell code that is not literal");
                    return;
                };
                let program = self.spawned(state, assigned, &Spawn::INHERIT);
                let Some(dialects) = self.dialects(&program, shell) else {
                    self.opaque_child(
                        state,
                        "a program runs code in a shell the walk does not read",
                    );
                    return;
                };
                self.changes_environment(state, &spawn);
                // The code is read once in each dialect it may run in, so a rule that holds in
                // any of them applies.
                for dialect in dialects {
                    let mut started = self.spawned(state, assigned, &spawn);
                    started.errexit = errexit;
                    started.parameters = Parameters::of_code(&arguments);
                    // A new shell names its directory by the `PWD` it gets, and sets its own.
                    let physical = started.cwd.physical.clone();
                    started.cwd.logical = self.shell_start(&started, &physical, &dialect);
                    started.resets("PWD");
                    started.resets("IFS");
                    let path_unknown = self.path_unknown;
                    self.path_unknown |= spawn.own_path;
                    // A new shell does not ignore errexit where this one does.
                    let errexit_ignored = std::mem::replace(&mut self.errexit_ignored, false);
                    let ran = self.run_code(&code, &dialect, started, &Stream::Unknown);
                    self.errexit_ignored = errexit_ignored;
                    self.path_unknown = path_unknown;
                    for changes in ran.outcomes.changes() {
                        state.changes.merge(changes);
                    }
                }
            }
        }
    }

    /// Returns the dialects of the shell that runs a child's code: the one the program names,
    /// or for the user's shell all three the walk reads, since a server such as tmux's may pick
    /// another and `sh` may be bash, when the `SHELL` the program gets is bash, zsh, sh or dash,
    /// `sh` when it gets none, and `None` otherwise.
    fn dialects(&self, state: &State, shell: Shell) -> Option<Vec<Dialect>> {
        let Shell::Named(dialect) = shell else {
            return match self.var(state, "SHELL") {
                Value::Unset => Some(vec![Dialect::Sh]),
                Value::Literal(path) => matches!(
                    path.rsplit('/').next(),
                    Some("bash" | "zsh" | "sh" | "dash")
                )
                .then(|| vec![Dialect::Bash, Dialect::Zsh, Dialect::Sh]),
                Value::Holds(_) | Value::Unknown => None,
            };
        };
        Some(vec![dialect])
    }

    /// Returns the directory a child starts in, which a new process has only physically.
    ///
    /// A directory somewhere below a path, as `find -execdir` gives, is unknown, since a
    /// relative path from it can reach any object through a symlink there.
    fn child_directory(&self, state: &State, cwd: &ChildCwd) -> Place {
        match cwd {
            ChildCwd::Inherit => state.cwd.physical.clone(),
            ChildCwd::Dir(Arg::Literal(text)) => {
                physical_place(&self.view(state), &state.cwd, text, true)
            }
            ChildCwd::Dir(Arg::Below { .. } | Arg::Unknown { .. } | Arg::Pipe(_)) => Place::Unknown,
        }
    }

    /// Returns the `PWD` the programs a shell starts receive: shells export it from their
    /// start, and after `unset` removed it, bash keeps a new value to itself while dash
    /// exports it again.
    fn exported_pwd(&self, state: &State) -> Value {
        match self.var(state, "PWD") {
            Value::Unset => Value::Unset,
            _ if state.unexported("PWD") => Value::Unknown,
            pwd => pwd,
        }
    }

    /// Returns the name a shell starting in `physical` gives it: the `PWD` it receives when
    /// that names the directory, written plainly, and the physical path otherwise.
    ///
    /// A name written otherwise, such as with `.` or a trailing `/`, which shells take
    /// differently, is unknown, and so is zsh's, which first tries the account's home.
    fn shell_start(&self, state: &State, physical: &Place, dialect: &Dialect) -> Place {
        if matches!(dialect, Dialect::Zsh) {
            return Place::Unknown;
        }
        match self.exported_pwd(state) {
            Value::Literal(text) => match AbsPath::parse(&text) {
                Some(path) if path.as_str() == text => {
                    let resolved = physical_place(&self.view(state), &state.cwd, &text, true);
                    match (&resolved, physical) {
                        (Place::Exact(_), Place::Exact(_)) if &resolved == physical => {
                            Place::Exact(path)
                        }
                        (Place::Exact(_), Place::Exact(_)) => physical.clone(),
                        _ => Place::Unknown,
                    }
                }
                Some(_) | None => Place::Unknown,
            },
            Value::Unset => physical.clone(),
            Value::Unknown | Value::Holds(_) => Place::Unknown,
        }
    }

    /// Emits a builtin as an execution of its own name.
    pub(super) fn emit_builtin(
        &mut self,
        state: &State,
        name: &str,
        args: &[Arg],
        specs: &[EffectSpec],
        facts: Vec<(&'static str, Truth)>,
    ) {
        let effects = self.resolve_all(state, specs);
        let run = Run {
            tool: None,
            program: Some(Program {
                name: name.to_owned(),
                subcommand: models::leading_words(args),
                args: args.to_vec(),
                options: Reading::Raw,
                leading: Leading::default(),
                identity: Identity::Builtin,
                unlisted: None,
                variables: self.process(state, &[]).into_variables(),
            }),
            facts,
            lists: Vec::new(),
            effects,
            transparent: false,
            repository: None,
            gh: None,
            published: Vec::new(),
        };
        self.emit(state, &Execution::Run(Box::new(run)));
    }
}

/// Returns the place a path text names, made absolute lexically against `cwd`.
///
/// A relative path from a directory that is not known exactly is unknown.
pub(super) fn logical_place(cwd: &Place, text: &str) -> Place {
    if let Some(path) = AbsPath::parse(text) {
        return Place::Exact(path);
    }
    match cwd {
        Place::Exact(cwd) => Place::Exact(cwd.join_lexically(text)),
        Place::Below(_) | Place::Unknown => Place::Unknown,
    }
}

/// Returns the object a path text resolves to, from the physical working directory, as the
/// kernel resolves it.
///
/// A relative path from a directory that is not known exactly is unknown.
pub(super) fn physical_place(view: &FsView<'_>, cwd: &Cwd, text: &str, follow: bool) -> Place {
    let full = match (&cwd.physical, text.starts_with('/')) {
        (_, true) => text.to_owned(),
        (Place::Exact(cwd), false) => format!("{cwd}/{text}"),
        (Place::Below(_) | Place::Unknown, false) => return Place::Unknown,
    };
    view.resolve(&full, follow)
        .map_or(Place::Unknown, Place::Exact)
}

/// Returns the file a program runs when it is given `text` to run, which is the file the
/// path leads to only when that is a regular file for certain.
///
/// Otherwise the program may run another: a shell searches `PATH` for a script missing from
/// the working directory, Python runs a directory's `__main__.py`, and node tries `x.js` for a
/// missing `x` and a package's entry point for a directory. An interpreter such as node may
/// also apply `..` to the path as written before it follows a link.
fn executed_place(view: &FsView<'_>, cwd: &Cwd, text: &str) -> Place {
    if text.split('/').any(|part| part == "..") {
        return Place::Unknown;
    }
    match physical_place(view, cwd, text, true) {
        Place::Exact(path) if view.is_regular_file(&path) => Place::Exact(path),
        Place::Exact(_) | Place::Below(_) | Place::Unknown => Place::Unknown,
    }
}

/// Returns whether an effect only uses a device that holds no file data, such as
/// `/dev/null`, which the filesystem must show to be a device, or a descriptor of the
/// command's own, such as `/dev/stderr`, which is the harness's stream or a file a redirection
/// of the command named, as `>&2` is: a read, or a write through the name, as a redirection or
/// `cp` opens it. A write that does not follow the final name acts on the name itself and
/// replaces what is there, as `mv`, `ln` and `cp --remove-destination` do.
///
/// The path is the object, or the text when an earlier change left the object unknown: only
/// root may replace a node in `/dev`, so no change the command makes reaches these.
fn is_stream_device(view: &FsView<'_>, spec: &EffectSpec, text: &str, object: &Place) -> bool {
    let kind = spec.kind;
    if kind == EffectKind::Write && !spec.follow {
        return false;
    }
    let path = match object {
        Place::Exact(path) => path.clone(),
        Place::Below(_) | Place::Unknown => match AbsPath::parse(text) {
            Some(path) => path,
            None => return false,
        },
    };
    matches!(kind, EffectKind::Read | EffectKind::Write)
        && (models::descriptor(path.as_str()).is_some()
            || matches!(
                path.as_str(),
                "/dev/null"
                    | "/dev/zero"
                    | "/dev/full"
                    | "/dev/random"
                    | "/dev/urandom"
                    | "/dev/tty"
            ) && view.is_device(&path))
}

/// Resolves an effect's path both as written and as the kernel will, or returns `None` when
/// it acts on no file.
pub(super) fn resolve_effect(view: &FsView<'_>, cwd: &Cwd, spec: &EffectSpec) -> Option<Effect> {
    let target = match &spec.path {
        Arg::Literal(text) => {
            if text.is_empty() {
                return None;
            }
            let object = if spec.kind == EffectKind::Execute {
                executed_place(view, cwd, text)
            } else {
                physical_place(view, cwd, text, spec.follow)
            };
            // Setting a device's times changes it, while a stream through it changes nothing.
            if spec.operation != Operation::Touch && is_stream_device(view, spec, text, &object) {
                return None;
            }
            // A name inside a destination is there only where the destination is a directory,
            // as `cp f /dev/null` never writes `/dev/null/f`, nor `cp f /dev/stdout` a name in
            // the command's own stream.
            if spec.inside
                && let Place::Exact(path) = &object
                && (models::descriptor(path.parent().as_str()).is_some()
                    || matches!(
                        view.entry_of(&path.parent()),
                        Some(Entry::File { .. } | Entry::Device | Entry::Missing)
                    ))
            {
                return None;
            }
            Target {
                name: logical_place(&cwd.logical, text),
                object,
            }
        }
        Arg::Below { root } => {
            let name = match logical_place(&cwd.logical, root) {
                Place::Exact(path) | Place::Below(path) => Place::Below(path),
                Place::Unknown => Place::Unknown,
            };
            // A path below that is followed may be a symlink to anywhere.
            let object = if spec.follow {
                Place::Unknown
            } else {
                match physical_place(view, cwd, root, true) {
                    Place::Exact(path) | Place::Below(path) => Place::Below(path),
                    Place::Unknown => Place::Unknown,
                }
            };
            Target { name, object }
        }
        Arg::Unknown { .. } => Target {
            name: Place::Unknown,
            object: Place::Unknown,
        },
        Arg::Pipe(_) => return None,
    };
    Some(Effect {
        kind: spec.kind,
        target,
        recursion: spec.recursion.clone(),
        operation: spec.operation,
    })
}

/// A program's run: the state after it succeeded and after it failed, and its output.
pub(super) struct ProgramRun {
    succeeded: State,
    failed: State,
    stdout: Stream,
}

/// Returns assigned values as the words they are, which may name files a program uses.
fn words<'a>(values: impl Iterator<Item = &'a Value>) -> Vec<Arg> {
    values
        .filter_map(|value| match value {
            Value::Literal(text) => Some(Arg::Literal(text.clone())),
            Value::Unset | Value::Holds(Content::Number) => None,
            Value::Holds(_) | Value::Unknown => Some(Arg::unknown()),
        })
        .collect()
}

/// What is at the paths a program changed only once it succeeded.
#[derive(Default)]
struct Succeeded {
    /// The checkout a clone or init made, with what git reports of it.
    checkout: Option<(AbsPath, Checkout)>,
    /// The paths a removal left with nothing at or below them.
    removed: Vec<AbsPath>,
    /// The directories a `mkdir` made where nothing was.
    directories: Vec<AbsPath>,
}

impl ProgramRun {
    /// Returns the run that ended in `state`, where the links at `made`, and what `known` holds,
    /// are there only once the program succeeded: after a failure what their paths name is
    /// unknown, since the program may have removed what was there before, or stopped halfway.
    fn new(state: State, stdout: Stream, made: &[AbsPath], known: Succeeded) -> Self {
        let mut failed = state.clone();
        for path in made {
            failed.changes.record(path);
        }
        let mut succeeded = state;
        if let Some((path, checkout)) = known.checkout {
            succeeded.changes.add_checkout(path, checkout);
        }
        for path in known.removed {
            succeeded.changes.remove(path);
        }
        for path in known.directories {
            succeeded.changes.make_directory(path);
        }
        Self {
            succeeded,
            failed,
            stdout,
        }
    }

    /// Returns the outcomes of the run, which may have succeeded or failed, and its output.
    fn outcomes(self) -> (Outcomes, Stream) {
        let outcomes = Outcomes {
            ok: vec![self.succeeded],
            fail: vec![self.failed],
            ..Outcomes::default()
        };
        (outcomes, self.stdout)
    }
}

/// Returns the effect of running a program named by a path, which executes that file.
fn executes(word: &str) -> Option<EffectSpec> {
    word.contains('/').then(|| EffectSpec {
        kind: EffectKind::Execute,
        path: Arg::Literal(word.to_owned()),
        recursion: Recursion::No,
        follow: true,
        inside: false,
        operation: Operation::Any,
    })
}

/// Returns the `OLDPWD` a shell hands its children in place of the one it started with: the
/// one its `cd` set, or none after `unset`; a `cd` after that sets it in bash alone, but in
/// zsh and dash exports it too, so it is unknown.
fn exported_oldpwd(state: &State) -> Option<Value> {
    let value = state.assigned("OLDPWD");
    if state.unexported("OLDPWD") && value != Some(Value::Unset) {
        return Some(Value::Unknown);
    }
    value
}

/// Returns what a redirection opens, one entry for each path with each kind of access, or one
/// empty entry where it opens none.
fn opens(paths: Vec<Arg>, kinds: &[EffectKind]) -> Vec<Vec<EffectSpec>> {
    if paths.is_empty() {
        return vec![Vec::new()];
    }
    paths
        .into_iter()
        .map(|path| {
            kinds
                .iter()
                .map(|&kind| EffectSpec {
                    kind,
                    path: path.clone(),
                    recursion: Recursion::No,
                    follow: true,
                    inside: false,
                    operation: Operation::Open,
                })
                .collect()
        })
        .collect()
}

/// Records the paths effects may have changed.
///
/// An open or touch of one known path records that path as written, which leaves what it
/// names, when `vouched`: the shell performs it itself, or the program is one the policy
/// trusts to be the one its model describes. The name as written is not recorded, since
/// either changes only what the name resolves to.
fn record_changes(state: &mut State, effects: &[Effect], vouched: bool) {
    for effect in effects.iter().filter(|effect| effect.kind.changes()) {
        if vouched
            && matches!(effect.operation, Operation::Open | Operation::Touch)
            && let Place::Exact(path) = &effect.target.object
        {
            state.changes.write(path);
            continue;
        }
        match &effect.target.name {
            Place::Exact(path) | Place::Below(path) => state.changes.record_name(path),
            Place::Unknown => state.changes.record_everything(),
        }
        match &effect.target.object {
            // A deletion makes no directory on its way.
            Place::Exact(path) if effect.kind != EffectKind::Delete => {
                state.changes.record_resolved(path);
            }
            Place::Exact(path) | Place::Below(path) => state.changes.record(path),
            Place::Unknown => state.changes.record_everything(),
        }
    }
}

/// Records that a program gets text the command makes, which it may run as code, so that
/// `dynamic_code` is at least unknown.
fn may_run_made_text(facts: &mut Vec<(&'static str, Truth)>) {
    match facts
        .iter_mut()
        .find(|(fact, _)| *fact == models::DYNAMIC_CODE)
    {
        Some((_, truth)) => *truth = (*truth).max(Truth::Unknown),
        None => facts.push((models::DYNAMIC_CODE, Truth::Unknown)),
    }
}

/// Returns a run's facts once variables set for the program may change what it does.
///
/// Each fact its model defines is unknown unless it holds.
/// `dynamic_code` is too when a value is `produced` while the command runs, since the program
/// may run that value as code, while a value written out in the command is not dynamic.
fn open_facts(
    name: &str,
    subcommand: &Subcommand,
    facts: &[(&'static str, Truth)],
    produced: bool,
) -> Vec<(&'static str, Truth)> {
    let (Subcommand::Known(words) | Subcommand::Partial(words)) = subcommand;
    let declared = models::declared_facts(name, words).iter().copied();
    let named = facts.iter().map(|&(fact, _)| fact);
    let mut open: Vec<(&'static str, Truth)> = Vec::new();
    for fact in declared.chain(named).chain([models::DYNAMIC_CODE]) {
        if open.iter().any(|&(known, _)| known == fact) {
            continue;
        }
        let truth = facts
            .iter()
            .find(|&&(known, _)| known == fact)
            .map_or(Truth::No, |&(_, truth)| truth);
        let floor = if fact == models::DYNAMIC_CODE && !produced {
            Truth::No
        } else {
            Truth::Unknown
        };
        open.push((fact, truth.max(floor)));
    }
    open
}

/// What the shell runs for a command's words.
enum Found<'words> {
    /// A function, by its place among the walk's definitions, and its arguments.
    Function(usize, &'words [Arg]),
    /// `command -v` or `-V` with these words, which only looks names up.
    LookupOnly(&'words [Arg]),
    /// Nothing, after a precommand modifier alone, which `replaces` where it is `exec`.
    Nothing { replaces: bool },
    /// A builtin and its arguments.
    Builtin(&'words str, &'words [Arg]),
    /// A program and its arguments, which `replaces` the shell after `exec`.
    Program {
        name: &'words str,
        args: &'words [Arg],
        replaces: bool,
    },
}

/// What a precommand modifier leaves to run.
enum Modified<'a> {
    /// The command in these words.
    Run(&'a [Arg]),
    /// `command` itself, which with `-v` only looks names up.
    LookupOnly,
}

/// Reads the options of `command`, `builtin` or `exec`, or returns `None` for any option but
/// `command -v` and `-V`, and `--`.
///
/// `command -p` searches a default `PATH`, and `exec -c`, `-l` and `-a NAME` change the
/// environment or the name the program sees.
fn modifier_options<'a>(modifier: &str, args: &'a [Arg]) -> Option<Modified<'a>> {
    let Some((first, tail)) = args.split_first() else {
        return Some(Modified::Run(args));
    };
    let Arg::Literal(word) = first else {
        return None;
    };
    if word == "--" {
        return Some(Modified::Run(tail));
    }
    if !word.starts_with('-') || word == "-" {
        return Some(Modified::Run(args));
    }
    (modifier == "command" && matches!(word.as_str(), "-v" | "-V")).then_some(Modified::LookupOnly)
}

/// Returns every reading of a command, one alternative per item combined, or `None` beyond
/// [`MAX_ARGVS`] readings.
pub(super) fn product<T: Clone>(items: Vec<Vec<Vec<T>>>) -> Option<Vec<Vec<T>>> {
    let count = items
        .iter()
        .map(Vec::len)
        .try_fold(1_usize, usize::checked_mul)?;
    if count > MAX_ARGVS {
        return None;
    }
    let mut readings: Vec<Vec<T>> = vec![Vec::new()];
    for alternatives in items {
        let mut next = Vec::new();
        for reading in &readings {
            for alternative in &alternatives {
                let mut combined = reading.clone();
                combined.extend(alternative.iter().cloned());
                next.push(combined);
            }
        }
        readings = next;
    }
    Some(readings)
}

#[cfg(test)]
mod tests {
    use super::product;
    use crate::execution::Arg;

    fn word(text: &str) -> Arg {
        Arg::Literal(text.to_owned())
    }

    /// Words with alternatives combine into every argv, and too many are no reading at all.
    #[test]
    fn combines_alternatives() {
        let argvs = product(vec![
            vec![vec![word("rm")]],
            vec![vec![word("a")], vec![word("b")]],
        ]);
        assert_eq!(
            argvs,
            Some(vec![
                vec![word("rm"), word("a")],
                vec![word("rm"), word("b")]
            ])
        );
        let many: Vec<Vec<Arg>> = (0..20)
            .map(|index| vec![word(&index.to_string())])
            .collect();
        assert_eq!(product(vec![vec![vec![word("rm")]], many]), None);
    }
}
