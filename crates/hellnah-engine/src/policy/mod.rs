//! The policy: named locations, command rules and path rules, each with examples, from one or
//! more files.
//!
//! Rules have no order and no priority, so neither does the order of the files.
//! Every execution gets the strictest decision among the rules that match it, and an
//! exception is written as two rules that test the same fact in opposite ways.

mod arity;
mod corpus;
mod evaluate;
mod examples;
mod locations;
mod settings;

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::Deserialize;

use arity::Arities;

use crate::check::{self, Check};
use crate::condition::{self, Condition, Subject};
use crate::decision::Decision;
use crate::execution::EffectKind;
use crate::fs::Fixture;
use crate::models;
use crate::path::AbsPath;
use crate::pattern::PathPattern;
use crate::repo::{PushState, Repo};
use crate::request::Action;

#[cfg(test)]
pub(crate) use corpus::World;
pub use corpus::{Case, CorpusFile};
pub(crate) use evaluate::{Evaluator, Outcome, Traced, combine, runs};
pub use examples::ExampleFailure;
pub(crate) use locations::{COMMITTED, Locations, PROGRAMS, is_committed};
pub use settings::{CodexSettings, HarnessSettings, Mode, Settings};
pub(crate) use settings::{PlainVariables, may_be_plain};

/// A loaded and validated policy.
#[derive(Clone, Debug)]
pub struct Policy {
    /// The patterns of each location the policy names, as written: `programs`, which the
    /// settings name, and the `[let]` lists that `inside` and `outside` read.
    locations: BTreeMap<String, Vec<String>>,
    /// The filesystem the examples run against.
    fixture: Fixture,
    /// How many words the options of programs without a model take.
    arities: Arities,
    /// The variables whose assignment changes what no command does.
    plain_variables: PlainVariables,
    rules: Vec<Rule>,
}

/// Why a policy failed to load.
#[derive(Debug, thiserror::Error)]
pub enum PolicyError {
    /// A file is not TOML of the policy's shape; the TOML error carries the line.
    #[error("{file}: {error}")]
    Syntax {
        /// The file at fault.
        file: String,
        /// What the TOML parser found.
        error: toml::de::Error,
    },
    /// A rule or location is not valid.
    #[error("{file}: {location}: {problem}")]
    Invalid {
        /// The file that holds the rule or location.
        file: String,
        /// The rule or location at fault.
        location: String,
        /// What is wrong with it.
        problem: String,
    },
}

/// What is wrong with a rule or location, before it is placed in its file.
struct Problem {
    location: String,
    problem: String,
}

impl Problem {
    fn in_file(self, file: &str) -> PolicyError {
        PolicyError::Invalid {
            file: file.to_owned(),
            location: self.location,
            problem: self.problem,
        }
    }
}

/// One rule: what it is about, when it applies, and its answers.
#[derive(Clone, Debug)]
pub(crate) struct Rule {
    pub(crate) subject: Subject,
    /// The condition, `None` for a rule that always applies.
    pub(crate) when: Option<Condition>,
    /// The answer where the condition holds.
    pub(crate) then: Decision,
    /// The answer where it does not, if the rule gives one.
    pub(crate) otherwise: Option<Decision>,
    pub(crate) reason: Option<String>,
    pub(crate) examples: Vec<Example>,
    /// How messages name the rule, such as `rule at line 12 (git push)`.
    pub(crate) label: String,
    /// The file that holds the rule.
    pub(crate) file: String,
}

/// A program a rule names, with the subcommand its model reads or, for a program whose model
/// reads none, the words its argv starts with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Named {
    pub(crate) program: String,
    pub(crate) subcommand: Vec<String>,
}

/// An example call and the answer the rule alone gives it.
#[derive(Clone, Debug)]
pub(crate) struct Example {
    pub(crate) action: Action,
    pub(crate) expect: Decision,
    /// The working directory, when it is not the examples' `/w`.
    pub(crate) cwd: Option<String>,
}

/// The built-in location names.
pub(crate) const BUILT_IN_LOCATIONS: &[&str] = &["workspace", "tmp", "home", "root"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PolicyFile {
    /// Read on its own, before the rest, by [`PolicyFiles::parse`].
    #[serde(rename = "settings")]
    _settings: Option<toml::Value>,
    #[serde(default, rename = "let")]
    lets: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    checks: BTreeMap<String, CheckFile>,
    #[serde(default)]
    fixture: FixtureFile,
    #[serde(default)]
    options: BTreeMap<String, BTreeMap<String, u8>>,
    /// Each rule as a table, so that a field of the old format gets a message naming its
    /// replacement before the rule is read.
    #[serde(default)]
    rule: Vec<toml::Spanned<toml::Table>>,
    /// The tables of the old format, which fail the load with their replacement.
    locations: Option<toml::Value>,
    repositories: Option<toml::Value>,
    path: Option<toml::Value>,
}

/// A `[checks]` entry: a check a condition calls by its name.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckFile {
    /// The program and its arguments.
    run: Vec<String>,
    /// How long it may take, such as `"200ms"`.
    timeout: Option<String>,
}

#[derive(Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureFile {
    /// Files nobody may execute, and directories ending in `/`.
    #[serde(default)]
    paths: Vec<String>,
    /// Files every user may execute.
    #[serde(default)]
    executables: Vec<String>,
    /// Files nobody may execute, with what they hold.
    #[serde(default)]
    files: BTreeMap<String, String>,
    /// Symlinks and their targets.
    #[serde(default)]
    links: BTreeMap<String, String>,
    /// Character devices, such as `/dev/null`.
    #[serde(default)]
    devices: Vec<String>,
    /// FIFOs, which are files but not regular ones.
    #[serde(default)]
    fifos: Vec<String>,
    /// The git repositories in it, as git reports them; a directory in none is in no
    /// repository.
    #[serde(default)]
    repositories: Vec<RepositoryFile>,
}

/// A repository a fixture declares, whose git directory is `<worktree>/.git` and whose main
/// checkout is the worktree unless it says otherwise, as a linked worktree does.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RepositoryFile {
    worktree: String,
    git_dir: Option<String>,
    checkout: Option<String>,
    /// The branch `HEAD` names, as a full ref; `HEAD` is detached without one.
    head: Option<String>,
    /// The settings a push reads, by key.
    #[serde(default)]
    config: BTreeMap<String, String>,
    /// Local refs as full names, a symbolic one written `<name> -> <target>`.
    #[serde(default)]
    refs: Vec<String>,
    /// The object ids of commits, as a checkout names them.
    #[serde(default)]
    commits: Vec<String>,
    /// The files whose contents are the ones `HEAD` has for them.
    #[serde(default)]
    committed: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RuleFile {
    command: Option<OneOrMany>,
    access: Option<OneOrMany>,
    tool: Option<toml::Value>,
    call: Option<String>,
    when: Option<String>,
    then: String,
    #[serde(rename = "else")]
    otherwise: Option<String>,
    reason: Option<String>,
    #[serde(default)]
    examples: Vec<toml::Table>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum OneOrMany {
    One(String),
    Many(Vec<String>),
}

impl OneOrMany {
    fn into_vec(self) -> Vec<String> {
        match self {
            Self::One(value) => vec![value],
            Self::Many(values) => values,
        }
    }
}

/// The fields of the old format, each with what replaces it.
const REPLACED_FIELDS: &[(&str, &str)] = &[
    ("run", "`run` is `command` now"),
    (
        "decision",
        "`decision` is `then` now, one of deny, ask and allow",
    ),
    (
        "if_any",
        "a rule's conditions are one `when` expression now: `if_any = [\"a\", \"b\"]` is \
         `when = \"a || b\"`",
    ),
    (
        "unless_any",
        "a rule's conditions are one `when` expression now: `unless_any = [\"a\"]` is \
         `&& !a` in it",
    ),
    (
        "if_option",
        "a rule's conditions are one `when` expression now: `if_option = [\"-f\"]` is \
         `flag(\"-f\")` in it",
    ),
    (
        "unless_args",
        "a rule's conditions are one `when` expression now: `unless_args = [\"--help\"]` is \
         `args != [\"--help\"]` in it",
    ),
    ("effect", "`effect` is `access` now"),
    ("inside", r#"`inside = "x"` is `when = "inside(x)"` now"#),
    ("outside", r#"`outside = "x"` is `when = "outside(x)"` now"#),
    (
        "match",
        "`match` and `not_match` are `examples` now: write each `match` entry as `{ command = \"…\", \
         expect = \"…\" }` with the rule's own answer, or with the answer `hellnah test` gives for \
         one that expected `unknown`",
    ),
    (
        "not_match",
        "`match` and `not_match` are `examples` now: write each `not_match` entry as `{ command = \
         \"…\", expect = \"harness\" }`",
    ),
];

impl Policy {
    /// Parses and validates a policy from one file's text.
    ///
    /// # Errors
    ///
    /// As [`Policy::parse_files`], with the file named `policy`.
    pub fn parse(text: &str) -> Result<Self, PolicyError> {
        Self::parse_files([("policy", text)])
    }

    /// Parses and validates a policy made of several files, each given as its name, which
    /// messages use, and its text.
    ///
    /// Each file may define locations, rules and a fixture, and every rule sees the locations
    /// of all of them.
    /// The examples are not run; [`Policy::check_examples`] runs them.
    ///
    /// # Errors
    ///
    /// Returns [`PolicyError::Syntax`] for text that is not TOML of the policy's shape, and
    /// [`PolicyError::Invalid`] for an unknown decision, effect, location or fact name, a
    /// location defined twice, a location pattern that is not anchored or holds a bracket
    /// expression the engine cannot match, settings that are not valid or given in two files,
    /// or an allow rule without `programs` settings.
    pub fn parse_files<'a>(
        files: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Result<Self, PolicyError> {
        PolicyFiles::parse(files)?.compile()
    }

    pub(crate) fn rules(&self) -> &[Rule] {
        &self.rules
    }

    pub(crate) const fn fixture(&self) -> &Fixture {
        &self.fixture
    }

    pub(crate) const fn arities(&self) -> &Arities {
        &self.arities
    }

    pub(crate) const fn location_patterns(&self) -> &BTreeMap<String, Vec<String>> {
        &self.locations
    }
}

fn invalid(location: String, problem: impl Into<String>) -> Problem {
    Problem {
        location,
        problem: problem.into(),
    }
}

/// Checks that a location is not a built-in one and that each of its patterns is anchored and
/// one the engine can match.
/// A policy's files, parsed, with their settings checked, and their rules not yet compiled.
///
/// The hook reads the settings before it reads the call, so that it knows how to answer even
/// if compiling the rules or deciding the call fails.
pub struct PolicyFiles {
    /// Each file's name, which messages use, and its text.
    files: Vec<(String, String)>,
    settings: Settings,
    /// The file that holds the settings.
    settings_file: Option<String>,
}

impl PolicyFiles {
    /// Reads each file, given as its name, which messages use, and its text, as TOML, and
    /// checks the settings. The rest of each file is read by [`PolicyFiles::compile`], so that
    /// a rule that does not load leaves the settings readable.
    ///
    /// # Errors
    ///
    /// Returns [`PolicyError::Syntax`] for text that is not TOML or settings of the wrong
    /// shape, and [`PolicyError::Invalid`] for settings that are not valid or given in two
    /// files.
    pub fn parse<'a>(
        files: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Result<Self, PolicyError> {
        /// A file read for its settings alone.
        #[derive(Deserialize)]
        struct SettingsOnly {
            settings: Option<Settings>,
        }
        let mut texts = Vec::new();
        let mut found: Option<(String, Settings)> = None;
        for (name, text) in files {
            let file: SettingsOnly = toml::from_str(text).map_err(|error| PolicyError::Syntax {
                file: name.to_owned(),
                error,
            })?;
            if let Some(settings) = file.settings {
                if let Some((first, _)) = &found {
                    return Err(invalid(
                        "settings".to_owned(),
                        format!("are given in {first} too"),
                    )
                    .in_file(name));
                }
                settings
                    .check()
                    .map_err(|problem| invalid("settings".to_owned(), problem).in_file(name))?;
                found = Some((name.to_owned(), settings));
            }
            texts.push((name.to_owned(), text.to_owned()));
        }
        let (settings_file, settings) = found
            .map_or((None, Settings::default()), |(file, settings)| {
                (Some(file), settings)
            });
        Ok(Self {
            files: texts,
            settings,
            settings_file,
        })
    }

    /// Returns the settings.
    #[must_use]
    pub const fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Compiles and validates the rules.
    ///
    /// Each file may define locations, rules and a fixture, and every rule sees the locations
    /// of all of them.
    /// The examples are not run; [`Policy::check_examples`] runs them.
    ///
    /// # Errors
    ///
    /// Returns [`PolicyError::Invalid`] for an unknown decision, effect, location or fact name,
    /// a location defined twice, a location pattern that is not anchored or holds a bracket
    /// expression the engine cannot match, or an allow rule without `programs` settings.
    pub fn compile(self) -> Result<Policy, PolicyError> {
        let mut locations = BTreeMap::new();
        let mut lets: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut defined_in: BTreeMap<String, String> = BTreeMap::new();
        let mut checks: BTreeMap<String, Check> = BTreeMap::new();
        let mut fixture = Fixture::default();
        let mut arities = Arities::default();
        let mut parsed = Vec::new();
        if let (Some(name), Some(patterns)) = (&self.settings_file, self.settings.programs) {
            for pattern in &patterns {
                check_pattern(pattern).map_err(|problem| {
                    invalid(r#"setting "programs""#.to_owned(), problem).in_file(name)
                })?;
            }
            locations.insert(locations::PROGRAMS.to_owned(), patterns);
        }
        for (name, text) in self.files {
            let file: PolicyFile = toml::from_str(&text).map_err(|error| PolicyError::Syntax {
                file: name.clone(),
                error,
            })?;
            for (table, replacement) in [
                (
                    &file.locations,
                    if file
                        .locations
                        .as_ref()
                        .and_then(|table| table.get(locations::PROGRAMS))
                        .is_some()
                    {
                        r#"location "programs" is a setting now: move it to `programs` under [settings]"#
                    } else {
                        "[locations] is [let] now, and `inside(name)` reads its lists"
                    },
                ),
                (&file.repositories, "[repositories] is [let] now"),
                (
                    &file.path,
                    "[[path]] is [[rule]] with `access` and `when` now",
                ),
            ] {
                if table.is_some() {
                    return Err(invalid("policy".to_owned(), replacement).in_file(&name));
                }
            }
            for (list, values) in file.lets {
                let label = format!("[let] list {list:?}");
                if condition::is_built_in(&list) {
                    return Err(
                        invalid(label, "is a built-in name; give the list another").in_file(&name)
                    );
                }
                if let Some(first) = defined_in.insert(list.clone(), name.clone()) {
                    return Err(invalid(label, format!("is defined in {first} too")).in_file(&name));
                }
                lets.insert(list, values);
            }
            add_checks(&mut checks, file.checks, &name)?;
            add_fixture(&mut fixture, &file.fixture).map_err(|problem| problem.in_file(&name))?;
            for (prefix, options) in file.options {
                let label = format!("options {prefix:?}");
                let prefix = check_options(&prefix, &options)
                    .map_err(|problem| invalid(label.clone(), problem).in_file(&name))?;
                if !arities.insert(prefix, options) {
                    return Err(invalid(label, "is listed in another file too").in_file(&name));
                }
            }
            parsed.push((name, text, file.rule));
        }
        let mut rules = Vec::new();
        for (name, text, tables) in parsed {
            for table in tables {
                let line = line_of(&text, table.span().start);
                let rule = rule(&name, line, table.into_inner(), &lets, &checks)
                    .map_err(|problem| problem.in_file(&name))?;
                rules.push(rule);
            }
        }
        add_list_locations(&mut locations, &rules, lets);
        // A tool runs no file, so only an allow of a command needs to know which files may run.
        if let Some(rule) = rules
            .iter()
            .filter(|rule| !matches!(rule.subject, Subject::Tools(_)))
            .find(|rule| rule.then == Decision::Allow || rule.otherwise == Some(Decision::Allow))
            && !locations.contains_key(locations::PROGRAMS)
        {
            return Err(invalid(
                rule.label.clone(),
                "an allow needs `programs` under [settings], naming the files it may run",
            )
            .in_file(&rule.file));
        }
        Ok(Policy {
            locations,
            fixture,
            arities,
            plain_variables: self.settings.plain_variables,
            rules,
        })
    }
}

/// Returns the line, counted from 1, of a byte offset in a text.
pub(crate) fn line_of(text: &str, offset: usize) -> usize {
    text.get(..offset)
        .map_or(0, |before| before.matches('\n').count())
        + 1
}

/// Returns why a location's path pattern is not one the engine can match, if it is not.
pub(crate) fn check_pattern(pattern: &str) -> Result<(), String> {
    if !(pattern.starts_with('/') || pattern.starts_with('~') || pattern.starts_with("**")) {
        return Err(format!(
            "pattern {pattern:?} must start with `/`, `~` or `**`"
        ));
    }
    let Some(parsed) = PathPattern::parse(pattern.trim_start_matches('~')) else {
        return Err(format!(
            "pattern {pattern:?} holds a bracket expression other than characters and ranges"
        ));
    };
    // The paths a pattern matches are normalized, so a `.` or `..` component matches none. The
    // load does not normalize `..` itself, which leads elsewhere after a link.
    match parsed.dots().as_deref() {
        Some(".") => Err(format!(
            "pattern {pattern:?} holds a `.` component, which no path matches; leave it out"
        )),
        Some(_) => Err(format!(
            "pattern {pattern:?} holds a `..` component, which no path matches; write the \
             directory it means without it"
        )),
        None => Ok(()),
    }
}

/// Checks an `[options]` entry and returns its prefix with single spaces.
///
/// The prefix names a program without a model, and each option is a dash spelling other than
/// `-` and `--` that takes `0` or `1` words.
fn check_options(prefix: &str, options: &BTreeMap<String, u8>) -> Result<Vec<String>, String> {
    let words: Vec<&str> = prefix.split_whitespace().collect();
    let Some(program) = words.first() else {
        return Err("needs a program name".to_owned());
    };
    if models::has_model(program) {
        return Err(format!(
            "{program} has a model, which reads its options itself"
        ));
    }
    for (option, &arity) in options {
        if !option.starts_with('-') || option == "-" || option == "--" || option.contains('=') {
            return Err(format!(
                "{option:?} is not an option spelling such as -f or --file"
            ));
        }
        if arity > 1 {
            return Err(format!(
                "{option:?} takes {arity} words; an option takes 0 or 1"
            ));
        }
    }
    Ok(words.into_iter().map(str::to_owned).collect())
}

/// Adds a file's fixture to the examples' filesystem.
fn add_fixture(fixture: &mut Fixture, file: &FixtureFile) -> Result<(), Problem> {
    let absolute = |kind: &str, path: &str| {
        invalid(
            "fixture".to_owned(),
            format!("{kind} {path:?} must be absolute"),
        )
    };
    for path in &file.paths {
        fixture
            .add_path(path)
            .ok_or_else(|| absolute("path", path))?;
    }
    for path in &file.executables {
        fixture
            .add_executable(path)
            .ok_or_else(|| absolute("executable", path))?;
    }
    for (path, content) in &file.files {
        fixture
            .add_file(path, content)
            .ok_or_else(|| absolute("file", path))?;
    }
    for (link, target) in &file.links {
        fixture
            .add_link(link, target)
            .ok_or_else(|| absolute("link", link))?;
    }
    for device in &file.devices {
        fixture
            .add_device(device)
            .ok_or_else(|| absolute("device", device))?;
    }
    for fifo in &file.fifos {
        fixture
            .add_fifo(fifo)
            .ok_or_else(|| absolute("fifo", fifo))?;
    }
    for repository in &file.repositories {
        let path = |text: &str| AbsPath::parse(text).ok_or_else(|| absolute("repository", text));
        let worktree = path(&repository.worktree)?;
        let git_dir = match &repository.git_dir {
            Some(text) => path(text)?,
            None => worktree.child(".git"),
        };
        let checkout = match &repository.checkout {
            Some(text) => path(text)?,
            None => worktree.clone(),
        };
        for file in &repository.committed {
            fixture.add_committed(path(file)?);
        }
        let refs = repository
            .refs
            .iter()
            .map(|text| match text.split_once(" -> ") {
                Some((name, target)) => (name.to_owned(), Some(target.to_owned())),
                None => (text.clone(), None),
            })
            .collect();
        let push = PushState {
            head: repository.head.clone(),
            config: repository.config.clone().into_iter().collect(),
            refs,
            id_length: 40,
        };
        // A linked worktree shares its main checkout's git directory.
        let common_dir = if checkout == worktree {
            git_dir.clone()
        } else {
            checkout.child(".git")
        };
        fixture.add_repository(
            Repo {
                worktree,
                git_dir,
                common_dir,
                checkout: Some(checkout),
            },
            push,
            repository.commits.clone(),
        );
    }
    Ok(())
}

/// Reads a rule's answer: deny, ask or allow.
fn answer(label: &str, field: &str, name: &str) -> Result<Decision, Problem> {
    let old = match name {
        "always_deny" => Some("deny"),
        "ask_user" => Some("ask"),
        _ => None,
    };
    if let Some(new) = old {
        return Err(invalid(
            label.to_owned(),
            format!("`{field} = {name:?}` is `{field} = {new:?}` now"),
        ));
    }
    match Decision::from_name(name) {
        Some(Decision::LetHarnessDecide) | None if name.contains("harness") => Err(invalid(
            label.to_owned(),
            format!(
                "`{field} = {name:?}` is not an answer: a call no rule answers is left to the \
                 harness"
            ),
        )),
        Some(decision) => Ok(decision),
        None => Err(invalid(
            label.to_owned(),
            format!("`{field}` is {name:?}; a rule answers deny, ask or allow"),
        )),
    }
}

/// Reads one `[[rule]]` table, which starts on `line` of `file`.
fn rule(
    file: &str,
    line: usize,
    table: toml::Table,
    lets: &BTreeMap<String, Vec<String>>,
    checks: &BTreeMap<String, Check>,
) -> Result<Rule, Problem> {
    let at = format!("rule at line {line}");
    if let Some((_, replacement)) = REPLACED_FIELDS
        .iter()
        .find(|(field, _)| table.contains_key(*field))
    {
        return Err(invalid(at, *replacement));
    }
    let written = RuleFile::deserialize(toml::Value::Table(table))
        .map_err(|error| invalid(at.clone(), error.message().to_owned()))?;
    let (subject, label) = match (written.command, written.access, written.tool, written.call) {
        (Some(commands), None, None, None) => {
            let commands = commands.into_vec();
            let label = format!("{at} ({})", commands.join(", "));
            (command_subject(&label, &commands)?, label)
        }
        (None, Some(kinds), None, None) => {
            let kinds = kinds.into_vec();
            let label = format!("{at} ({} access)", kinds.join("/"));
            (access_subject(&label, &kinds)?, label)
        }
        (None, None, Some(tools), None) => {
            let tools = OneOrMany::deserialize(tools)
                .map_err(|error| invalid(at.clone(), error.message().to_owned()))?
                .into_vec();
            let label = format!("{at} ({} tool)", tools.join(", "));
            (tool_subject(&label, &tools)?, label)
        }
        (None, None, None, Some(call)) => call_subject(&at, &call)?,
        _ => {
            return Err(invalid(
                at,
                "a rule needs exactly one of `command`, `access`, `tool` and `call`",
            ));
        }
    };
    let then = answer(&label, "then", &written.then)?;
    let otherwise = written
        .otherwise
        .as_deref()
        .map(|name| answer(&label, "else", name))
        .transpose()?;
    // An access or call rule can only restrict: allowing a call takes an allow for every
    // program it runs.
    if matches!(subject, Subject::Access(_) | Subject::Call)
        && (then == Decision::Allow || otherwise == Some(Decision::Allow))
    {
        let kind = if matches!(subject, Subject::Call) {
            "a call"
        } else {
            "an access"
        };
        return Err(invalid(
            label,
            format!("{kind} rule answers deny or ask; an allow needs a `command` rule"),
        ));
    }
    let when = written
        .when
        .as_deref()
        .map(|source| {
            // A check written inline runs beside the file that holds its rule.
            let dir = dir_of(file).map_err(|problem| invalid(label.clone(), problem))?;
            Condition::compile(source, &subject, lets, checks, &dir).map_err(|error| {
                invalid(
                    label.clone(),
                    format!(
                        "`when`, line {} column {}: {}",
                        error.line, error.column, error.message
                    ),
                )
            })
        })
        .transpose()?;
    if otherwise.is_some() && when.as_ref().is_some_and(Condition::reads_locations) {
        return Err(invalid(
            label,
            "`else` holds where `when` does not, which misses paths that `inside()` and \
             `outside()` both match; write a rule of its own for what `else` is meant to cover, \
             with `inside()` or `outside()` for its paths",
        ));
    }
    let mut examples = Vec::new();
    for (index, example) in written.examples.into_iter().enumerate() {
        let (action, expect, cwd) = corpus::example(example).map_err(|problem| {
            invalid(label.clone(), format!("example {}: {problem}", index + 1))
        })?;
        examples.push(Example {
            action,
            expect,
            cwd,
        });
    }
    Ok(Rule {
        subject,
        when,
        then,
        otherwise,
        // A blank reason says nothing, so the rule's label stands in for it.
        reason: written.reason.filter(|reason| !reason.trim().is_empty()),
        examples,
        label,
        file: file.to_owned(),
    })
}

/// Moves each `[let]` list that `inside` or `outside` reads to the locations, which a call
/// resolves once.
fn add_list_locations(
    locations: &mut BTreeMap<String, Vec<String>>,
    rules: &[Rule],
    mut lets: BTreeMap<String, Vec<String>>,
) {
    for name in rules
        .iter()
        .filter_map(|rule| rule.when.as_ref())
        .flat_map(Condition::locations)
    {
        if let Some(values) = lets.remove(name) {
            locations.insert(name.to_owned(), values);
        }
    }
}

/// Adds the `[checks]` entries of `file`, since a policy declares each name once.
fn add_checks(
    checks: &mut BTreeMap<String, Check>,
    entries: BTreeMap<String, CheckFile>,
    file: &str,
) -> Result<(), PolicyError> {
    for (name, entry) in entries {
        let label = format!("[checks] entry {name:?}");
        if checks.contains_key(&name) {
            return Err(invalid(label, "is declared in another file too").in_file(file));
        }
        let check = named_check(&name, entry, file)
            .map_err(|problem| invalid(label, problem).in_file(file))?;
        checks.insert(name, check);
    }
    Ok(())
}

/// Reads the `[checks]` entry `name` of `file`, which runs beside that file.
fn named_check(name: &str, entry: CheckFile, file: &str) -> Result<Check, String> {
    let timeout = entry.timeout.as_deref().map(check::timeout).transpose()?;
    Check::new(entry.run, dir_of(file)?, timeout, Some(name.to_owned()))
        .map_err(|problem| format!("`run` {problem}"))
}

/// Returns the directory of a policy file, made absolute once, so that a check finds its
/// program and runs in the same place whatever the directory a process starts it from; a
/// policy given as text alone is in the current directory.
fn dir_of(file: &str) -> Result<PathBuf, String> {
    let mut dir = std::path::absolute(file)
        .map_err(|err| format!("the directory of {file} cannot be found: {err}"))?;
    dir.pop();
    Ok(dir)
}

/// Reads a rule's `call`, which only a shell command can be, with the rule's label.
fn call_subject(at: &str, call: &str) -> Result<(Subject, String), Problem> {
    if call == "shell" {
        Ok((Subject::Call, format!("{at} (shell call)")))
    } else {
        Err(invalid(
            at.to_owned(),
            format!(r#"`call` is {call:?}; a `call` rule is about a shell command, `"shell"`"#),
        ))
    }
}

/// Reads a rule's `tool`: names such as `edit` or `mcp:github/search`, each of which may hold
/// `*`, `?` and `[…]`.
fn tool_subject(label: &str, tools: &[String]) -> Result<Subject, Problem> {
    tools
        .iter()
        .map(|tool| {
            crate::pattern::Glob::parse(tool)
                .filter(|_| !tool.trim().is_empty())
                .ok_or_else(|| invalid(label.to_owned(), format!("{tool:?} is no tool name")))
        })
        .collect::<Result<_, _>>()
        .map(Subject::Tools)
}

/// Reads a rule's `command`: `"*"` alone, or programs with their subcommand words.
fn command_subject(label: &str, commands: &[String]) -> Result<Subject, Problem> {
    if commands
        .iter()
        .any(|command| command.split_whitespace().next() == Some("*"))
    {
        return if matches!(commands, [only] if only == "*") {
            Ok(Subject::Every)
        } else {
            Err(invalid(
                label.to_owned(),
                r#"`"*"` names every command, so it stands alone"#,
            ))
        };
    }
    if commands.is_empty() {
        return Err(invalid(label.to_owned(), "`command` must name a program"));
    }
    let named = commands
        .iter()
        .map(|command| named_command(command).map_err(|problem| invalid(label.to_owned(), problem)))
        .collect::<Result<_, _>>()?;
    Ok(Subject::Commands(named))
}

/// Reads one command a rule names, a program and its subcommand words, as a `command` rule and
/// `by()` take it.
pub(crate) fn named_command(command: &str) -> Result<Named, String> {
    let mut words = command.split_whitespace().map(str::to_owned);
    let program = words
        .next()
        .ok_or_else(|| "`command` must name a program".to_owned())?;
    if program == "*" {
        return Err(r#"`"*"` names every command, as a `command` rule's subject alone"#.to_owned());
    }
    let subcommand: Vec<String> = words.collect();
    // Leading words end at the first option, so a rule naming one would never match.
    if let Some(option) = subcommand.iter().find(|word| word.starts_with('-')) {
        return Err(format!(
            "{command:?} names the option {option:?}; test it with `flag()` in `when`"
        ));
    }
    // A rule naming words git's model reports no call by would never match.
    if program == "git" && !models::git::names_calls(&subcommand) {
        return Err(format!(
            "{command:?} names words after git's subcommand; test them with `arg()` in `when`"
        ));
    }
    Ok(Named {
        program,
        subcommand,
    })
}

/// Reads a rule's `access` kinds.
fn access_subject(label: &str, kinds: &[String]) -> Result<Subject, Problem> {
    if kinds.is_empty() {
        return Err(invalid(label.to_owned(), "`access` must name a kind"));
    }
    let mut parsed = Vec::new();
    for name in kinds {
        parsed.push(EffectKind::from_name(name).ok_or_else(|| {
            invalid(
                label.to_owned(),
                format!("access {name:?} must be read, write, delete, execute, list or unknown"),
            )
        })?);
    }
    Ok(Subject::Access(parsed))
}

#[cfg(test)]
mod tests {
    use indoc::indoc;

    use super::Policy;

    /// Each load check fails the whole load, naming the file, the rule's line, and the fix.
    #[test]
    fn rules_are_checked_as_the_policy_loads() {
        let refused = |text: &str| match Policy::parse_files([("p.toml", text)]) {
            Ok(_) => "loaded".to_owned(),
            Err(error) => error.to_string(),
        };
        let rule = |body: &str| {
            indoc::formatdoc!(
                "


            [[rule]]
            {body}
        "
            )
        };
        for (text, problem) in [
            (
                rule(indoc! {r#"
                    command = "git push"
                    when = "git.forced"
                    then = "deny""#}),
                "p.toml: rule at line 3 (git push): `when`, line 1 column 1",
            ),
            // Every command a rule names must provide every name it reads.
            (
                rule(indoc! {r#"
                        command = ["git push", "git status"]
                        when = "git.force"
                        then = "deny""#}),
                "git status",
            ),
            // A rule naming words git's model reports no call by would never match.
            (
                rule(indoc! {r#"
                    command = "git worktree remove ../x"
                    then = "deny""#}),
                r#""git worktree remove ../x" names words after git's subcommand"#,
            ),
            (
                rule(indoc! {r#"
                    command = "git reset HEAD"
                    then = "deny""#}),
                r#""git reset HEAD" names words after git's subcommand; test them with `arg()`"#,
            ),
            (
                rule(indoc! {r#"
                    command = ["git status", "git push origin"]
                    then = "deny""#}),
                r#""git push origin" names words after git's subcommand"#,
            ),
            (
                indoc! {r#"
                    [let]
                    workspace = ["/w/**"]
                "#}
                .to_owned(),
                "is a built-in name",
            ),
            // A spelling `flag()` can never find would leave the rule silent.
            (
                rule(indoc! {r#"
                        command = "git reset"
                        when = 'flag("hard") || flag("--soft")'
                        then = "deny""#}),
                r#""hard" is not an option spelling"#,
            ),
            (
                indoc::formatdoc!(
                    r#"
                        [let]
                        opts = ["force"]
                        {}"#,
                    rule(indoc! {r#"
                        command = "git push"
                        when = "flag(opts)"
                        then = "deny""#})
                ),
                "`opts` holds options here",
            ),
            // The parser folds `--x` into `x`, so the minus is refused before it parses.
            (
                rule(indoc! {r#"
                    command = "git reset"
                    when = "--git.hard"
                    then = "deny""#}),
                "arithmetic is not part of a condition",
            ),
            // Neither a comment nor a raw string hides it, as CEL reads them.
            (
                rule(indoc! {r#"
                        command = "git reset"
                        when = '''
                        git.hard || // "
                        --git.hard
                        '''
                        then = "deny""#}),
                "arithmetic is not part of a condition",
            ),
            (
                rule(indoc! {r#"
                        command = "git reset"
                        when = '''args == [r"\"] || --git.hard'''
                        then = "deny""#}),
                "arithmetic is not part of a condition",
            ),
            // A value after `=` may hold anything, as `flag()` matches the literal value.
            (
                rule(indoc! {r#"
                        command = "git"
                        when = 'flag("--git-dir=/tmp/repo one")'
                        then = "deny""#}),
                "loaded",
            ),
            (
                indoc::formatdoc!(
                    r#"
                        [let]
                        bad = ["relative/**"]
                        {}"#,
                    rule(indoc! {r#"
                        access = "write"
                        when = "outside(bad)"
                        then = "ask""#})
                ),
                "must start with `/`, `~` or `**`",
            ),
            (
                indoc::formatdoc!(
                    r#"
                        [let]
                        bad = ["~/./release/**"]
                        {}"#,
                    rule(indoc! {r#"
                        access = "write"
                        when = "inside(bad)"
                        then = "ask""#})
                ),
                "pattern \"~/./release/**\" holds a `.` component, which no path matches; leave \
                 it out",
            ),
            (
                indoc::formatdoc!(
                    r#"
                        [let]
                        bad = ["~/a/../b/**"]
                        {}"#,
                    rule(indoc! {r#"
                        access = "write"
                        when = "inside(bad)"
                        then = "ask""#})
                ),
                "pattern \"~/a/../b/**\" holds a `..` component, which no path matches; write \
                 the directory it means without it",
            ),
            (
                indoc! {r#"
                    [settings]
                    programs = ["/usr/./bin/*"]"#}
                .to_owned(),
                "holds a `.` component",
            ),
            // A doubled slash matches as one, as the pattern tests show.
            (
                indoc::formatdoc!(
                    r#"
                        [let]
                        fine = ["~/c//d/**"]
                        {}"#,
                    rule(indoc! {r#"
                        access = "write"
                        when = "inside(fine)"
                        then = "ask""#})
                ),
                "loaded",
            ),
            (
                rule(r#"then = "deny""#),
                "exactly one of `command`, `access`, `tool` and `call`",
            ),
            (
                rule(indoc! {r#"
                    command = "rm"
                    access = "delete"
                    then = "deny""#}),
                "exactly one of `command`, `access`, `tool` and `call`",
            ),
            (
                rule(indoc! {r#"
                tool = "web:fetch"
                then = "allow""#}),
                "loaded",
            ),
            (
                rule(indoc! {r#"
                    tool = ["read", "mcp:github/*"]
                    then = "ask""#}),
                "loaded",
            ),
            (
                rule(indoc! {r#"
                    tool = "edit"
                    when = "read_only"
                    then = "ask""#}),
                "whose input only `check()` reads",
            ),
            (
                rule(indoc! {r#"
                        tool = "web:fetch"
                        when = 'check("./url.py")'
                        then = "allow"
                        else = "ask""#}),
                "loaded",
            ),
            (
                rule(indoc! {r#"
                tool = ""
                then = "ask""#}),
                "is no tool name",
            ),
            (
                rule(indoc! {r#"
                    command = ["*", "git"]
                    then = "ask""#}),
                "stands alone",
            ),
            (
                rule(indoc! {r#"
                    command = "* branch"
                    then = "ask""#}),
                "stands alone",
            ),
            (
                rule(indoc! {r#"
                command = "git push -f"
                then = "deny""#}),
                "flag()",
            ),
            (
                rule(indoc! {r#"
                    access = "read"
                    then = "ask"
                    else = "allow""#}),
                "an allow needs a `command` rule",
            ),
            (
                rule(indoc! {r#"
                    access = "delete"
                    when = "inside(workspace)"
                    then = "ask"
                    else = "deny""#}),
                "write a rule of its own for what `else` is meant to cover",
            ),
            (
                rule(indoc! {r#"
                    access = "delete"
                    when = '!by("git") && outside(tmp)'
                    then = "ask"
                    else = "deny""#}),
                "write a rule of its own for what `else` is meant to cover",
            ),
            (
                rule(indoc! {r#"
                    access = "chmod"
                    then = "ask""#}),
                "must be read, write",
            ),
            (
                rule(indoc! {r#"
                    command = "rm"
                    then = "harness""#}),
                "left to the harness",
            ),
            (
                rule(indoc! {r#"
                    command = "rm"
                    then = "always_deny""#}),
                r#"`then = "deny"` now"#,
            ),
            (
                rule(indoc! {r#"
                    command = "rm"
                    then = "deny"
                    unless = "x""#}),
                "unknown field `unless`",
            ),
            (
                rule(indoc! {r#"
                    run = "rm"
                    decision = "ask_user""#}),
                "`run` is `command` now",
            ),
            (
                rule(indoc! {r#"
                    command = "git push"
                    if_any = ["force"]
                    then = "deny""#}),
                r#"`when = "a || b"`"#,
            ),
            (
                rule(indoc! {r#"
                    command = "rm"
                    then = "deny"
                    match = ["rm x"]"#}),
                r#"write each `match` entry as `{ command = "…", expect = "…" }` with the rule's own answer"#,
            ),
            (
                rule(indoc! {r#"
                    access = "read"
                    inside = "secrets"
                    then = "ask""#}),
                "inside(x)",
            ),
            (
                rule(indoc! {r#"
                    effect = "read"
                    then = "ask""#}),
                "`effect` is `access` now",
            ),
            (
                indoc! {r#"
                    [locations]
                    secrets = ["~/.ssh/**"]
                "#}
                .to_owned(),
                "[locations] is [let] now",
            ),
            (
                indoc! {r#"
                    [repositories]
                    squash = ["me/x"]
                "#}
                .to_owned(),
                "[repositories] is [let] now",
            ),
            (
                indoc! {r#"
                    [[path]]
                    decision = "ask_user"
                "#}
                .to_owned(),
                "[[path]] is [[rule]]",
            ),
            (
                rule(indoc! {r#"
                        command = "rm"
                        then = "deny"
                        examples = [{ read = "/x", expect = "deny" }]"#}),
                r#"`access = "read", path = "…"` now"#,
            ),
            (
                rule(indoc! {r#"
                        command = "rm"
                        then = "deny"
                        examples = [{ command = "rm x", expect = "always_deny" }]"#}),
                "must be deny, ask, allow or harness",
            ),
            (
                rule(indoc! {r#"
                    command = "ls"
                    then = "allow""#}),
                "an allow needs `programs`",
            ),
        ] {
            let error = refused(&text);
            assert!(
                error.contains(problem),
                indoc! {"
                    {}
                    {}"},
                text,
                error
            );
        }
    }

    /// A `[let]` list defined in two files fails the load, naming both.
    #[test]
    fn lists_are_defined_once() {
        let file = indoc! {r#"
            [let]
            secrets = ["~/.ssh/**"]
        "#};
        let error = Policy::parse_files([("a.toml", file), ("b.toml", file)])
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("a.toml") && error.contains("b.toml"),
            "{error}"
        );
    }

    /// An `[options]` entry names a program without its own model, dash spellings and arities
    /// of 0 or 1, and each prefix once.
    #[test]
    fn options_are_checked() {
        let error = |text: &str| Policy::parse(text).map(|_| ()).unwrap_err().to_string();
        assert!(Policy::parse(r#"options."docker  compose" = { "-f" = 1 }"#).is_ok());
        // A model that reads some of a program's commands leaves the others to a table.
        assert!(Policy::parse(r#"options."mise run" = { "-j" = 1 }"#).is_ok());
        assert!(Policy::parse(r#"options."perf report" = { "-i" = 1 }"#).is_ok());
        assert!(error(r#"options.git = { "-C" = 1 }"#).contains("has a model"));
        assert!(error(r#"options.python3 = { "-m" = 1 }"#).contains("has a model"));
        assert!(error(r#"options."uv run" = { "--frozen" = 0 }"#).contains("has a model"));
        assert!(error(r#"options.docker = { "f" = 1 }"#).contains("not an option spelling"));
        assert!(error(r#"options.docker = { "--file=x" = 1 }"#).contains("not an option"));
        assert!(error(r#"options.docker = { "-f" = 2 }"#).contains("0 or 1"));
        let file = r#"options.docker = { "-H" = 1 }"#;
        let error = Policy::parse_files([("a.toml", file), ("b.toml", file)])
            .unwrap_err()
            .to_string();
        assert!(error.contains("b.toml") && error.contains("another file"));
    }
}
