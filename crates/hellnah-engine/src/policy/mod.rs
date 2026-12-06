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

use serde::Deserialize;

use arity::Arities;

use crate::decision::Decision;
use crate::execution::EffectKind;
use crate::fs::Fixture;
use crate::models;
use crate::pattern::PathPattern;

#[cfg(test)]
pub(crate) use corpus::World;
pub use corpus::{Case, CorpusFile};
pub(crate) use evaluate::{Evaluator, Outcome, combine};
pub use examples::ExampleFailure;
pub(crate) use locations::Locations;
pub use settings::{HarnessSettings, Mode, Settings};

/// A loaded and validated policy.
#[derive(Clone, Debug)]
pub struct Policy {
    /// Location patterns by name, as written.
    locations: BTreeMap<String, Vec<String>>,
    /// The filesystem the examples run against.
    fixture: Fixture,
    /// How many words the options of programs without a model take.
    arities: Arities,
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

/// One rule, command or path.
#[derive(Clone, Debug)]
pub(crate) struct Rule {
    pub(crate) decision: Decision,
    pub(crate) reason: Option<String>,
    pub(crate) condition: Condition,
    pub(crate) examples: Vec<Example>,
    /// How messages name the rule, such as `rule "git push"`.
    pub(crate) label: String,
    /// The file that holds the rule.
    pub(crate) file: String,
}

/// What a rule tests.
#[derive(Clone, Debug)]
pub(crate) enum Condition {
    /// Any of several programs, with facts of their models and options given in the argv.
    Command {
        commands: Vec<Named>,
        if_any: Vec<String>,
        unless_any: Vec<String>,
        if_option: Vec<String>,
        /// Exact argument lists after the named words, each of which excuses the call.
        unless_args: Vec<Vec<String>>,
    },
    /// Effects on paths in or out of locations.
    Path {
        effects: Vec<EffectKind>,
        inside: Vec<String>,
        outside: Vec<String>,
    },
}

/// A program a rule names, with the subcommand its model reads or, for a program whose model
/// reads none, the words its argv starts with.
#[derive(Clone, Debug)]
pub(crate) struct Named {
    pub(crate) program: String,
    pub(crate) subcommand: Vec<String>,
}

/// An example command a rule must, or must not, decide.
#[derive(Clone, Debug)]
pub(crate) struct Example {
    pub(crate) command: String,
    /// Whether the rule must decide it, from `match`, rather than not, from `not_match`.
    pub(crate) matches: bool,
    /// Whether the rule is expected to match it as unknown, which leaves it to the harness.
    pub(crate) expects_unknown: bool,
}

/// The built-in location names.
pub(crate) const BUILT_IN_LOCATIONS: &[&str] = &["workspace", "tmp", "home", "root"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PolicyFile {
    /// Read on its own, before the rest, by [`PolicyFiles::parse`].
    #[serde(rename = "settings")]
    _settings: Option<toml::Value>,
    #[serde(default)]
    locations: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    fixture: FixtureFile,
    #[serde(default)]
    options: BTreeMap<String, BTreeMap<String, u8>>,
    #[serde(default)]
    rule: Vec<CommandRuleFile>,
    #[serde(default)]
    path: Vec<PathRuleFile>,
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
    /// Symlinks and their targets.
    #[serde(default)]
    links: BTreeMap<String, String>,
    /// Character devices, such as `/dev/null`.
    #[serde(default)]
    devices: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommandRuleFile {
    decision: String,
    run: OneOrMany,
    #[serde(default)]
    if_any: Vec<String>,
    #[serde(default)]
    unless_any: Vec<String>,
    #[serde(default)]
    if_option: Vec<String>,
    #[serde(default)]
    unless_args: Vec<String>,
    reason: Option<String>,
    #[serde(default, rename = "match")]
    matches: Vec<ExampleFile>,
    #[serde(default)]
    not_match: Vec<ExampleFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PathRuleFile {
    decision: String,
    effect: OneOrMany,
    inside: Option<OneOrMany>,
    outside: Option<OneOrMany>,
    reason: Option<String>,
    #[serde(default, rename = "match")]
    matches: Vec<ExampleFile>,
    #[serde(default)]
    not_match: Vec<ExampleFile>,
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

#[derive(Deserialize)]
#[serde(untagged)]
enum ExampleFile {
    Command(String),
    Detailed(DetailedExample),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DetailedExample {
    command: String,
    expect: String,
}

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
        let mut defined_in: BTreeMap<String, String> = BTreeMap::new();
        let mut fixture = Fixture::default();
        let mut arities = Arities::default();
        let mut parsed = Vec::new();
        if let (Some(name), Some(patterns)) = (&self.settings_file, self.settings.programs) {
            check_location(locations::PROGRAMS, &patterns)
                .map_err(|problem| problem.in_file(name))?;
            locations.insert(locations::PROGRAMS.to_owned(), patterns);
        }
        for (name, text) in self.files {
            let file: PolicyFile = toml::from_str(&text).map_err(|error| PolicyError::Syntax {
                file: name.clone(),
                error,
            })?;
            for (location, patterns) in file.locations {
                if location == locations::PROGRAMS {
                    return Err(invalid(
                        "location \"programs\"".to_owned(),
                        "is a setting now: move it to `programs` under [settings]",
                    )
                    .in_file(&name));
                }
                check_location(&location, &patterns).map_err(|problem| problem.in_file(&name))?;
                if let Some(first) = defined_in.insert(location.clone(), name.clone()) {
                    return Err(invalid(
                        format!("location {location:?}"),
                        format!("is defined in {first} too"),
                    )
                    .in_file(&name));
                }
                locations.insert(location, patterns);
            }
            add_fixture(&mut fixture, &file.fixture).map_err(|problem| problem.in_file(&name))?;
            for (prefix, options) in file.options {
                let label = format!("options {prefix:?}");
                let prefix = check_options(&prefix, &options)
                    .map_err(|problem| invalid(label.clone(), problem).in_file(&name))?;
                if !arities.insert(prefix, options) {
                    return Err(invalid(label, "is listed in another file too").in_file(&name));
                }
            }
            parsed.push((name, file.rule, file.path));
        }
        let known_location =
            |name: &str| BUILT_IN_LOCATIONS.contains(&name) || locations.contains_key(name);
        let mut rules = Vec::new();
        for (name, command_rules, path_rules) in parsed {
            for rule in command_rules {
                rules.push(command_rule(&name, rule).map_err(|problem| problem.in_file(&name))?);
            }
            for rule in path_rules {
                let rule = path_rule(&name, rule, &known_location);
                rules.push(rule.map_err(|problem| problem.in_file(&name))?);
            }
        }
        if let Some(rule) = rules.iter().find(|rule| rule.decision == Decision::Allow)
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
            rules,
        })
    }
}

fn check_location(name: &str, patterns: &[String]) -> Result<(), Problem> {
    let location = format!("location {name:?}");
    if BUILT_IN_LOCATIONS.contains(&name) {
        return Err(invalid(
            location,
            "is a built-in location and cannot be redefined",
        ));
    }
    for pattern in patterns {
        check_pattern(pattern).map_err(|problem| invalid(location.clone(), problem))?;
    }
    Ok(())
}

/// Returns why a location's path pattern is not one the engine can match, if it is not.
pub(crate) fn check_pattern(pattern: &str) -> Result<(), String> {
    if !(pattern.starts_with('/') || pattern.starts_with('~') || pattern.starts_with("**")) {
        return Err(format!(
            "pattern {pattern:?} must start with `/`, `~` or `**`"
        ));
    }
    if PathPattern::parse(pattern.trim_start_matches('~')).is_none() {
        return Err(format!(
            "pattern {pattern:?} holds a bracket expression other than characters and ranges"
        ));
    }
    Ok(())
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
    Ok(())
}

fn decision(location: &str, name: &str) -> Result<Decision, Problem> {
    match Decision::from_name(name) {
        Some(Decision::LetHarnessDecide) | None => Err(invalid(
            location.to_owned(),
            format!("decision {name:?} must be always_deny, ask_user or allow"),
        )),
        Some(decision) => Ok(decision),
    }
}

fn examples(
    location: &str,
    matches: Vec<ExampleFile>,
    not_match: Vec<ExampleFile>,
) -> Result<Vec<Example>, Problem> {
    let mut examples = Vec::new();
    for (example, positive) in matches
        .into_iter()
        .map(|example| (example, true))
        .chain(not_match.into_iter().map(|example| (example, false)))
    {
        let (command, expects_unknown) = match example {
            ExampleFile::Command(command) => (command, false),
            ExampleFile::Detailed(DetailedExample { command, expect }) => match expect.as_str() {
                "unknown" if positive => (command, true),
                _ => {
                    return Err(invalid(
                        location.to_owned(),
                        format!(
                            "example {command:?} may only expect \"unknown\", and only under match"
                        ),
                    ));
                }
            },
        };
        examples.push(Example {
            command,
            matches: positive,
            expects_unknown,
        });
    }
    Ok(examples)
}

fn command_rule(file: &str, rule: CommandRuleFile) -> Result<Rule, Problem> {
    let runs = rule.run.into_vec();
    let label = format!("rule {:?}", runs.join(", "));
    let decision = decision(&label, &rule.decision)?;
    if runs.is_empty() {
        return Err(invalid(label, "run must name a program"));
    }
    let mut commands = Vec::new();
    for run in &runs {
        let mut words = run.split_whitespace().map(str::to_owned);
        let program = words
            .next()
            .ok_or_else(|| invalid(label.clone(), "run must name a program"))?;
        let subcommand: Vec<String> = words.collect();
        // Leading words end at the first option, so a rule naming one would never match.
        if let Some(option) = subcommand.iter().find(|word| word.starts_with('-')) {
            return Err(invalid(
                label,
                format!("{run:?} names the option {option:?}; use if_option"),
            ));
        }
        let mut defined = models::declared_facts(&program, &subcommand).to_vec();
        defined.push(models::DYNAMIC_CODE);
        for fact in rule.if_any.iter().chain(&rule.unless_any) {
            if !defined.contains(&fact.as_str()) {
                return Err(invalid(
                    label,
                    format!(
                        "the model of {run:?} defines no fact {fact:?}; it defines {defined:?}"
                    ),
                ));
            }
        }
        commands.push(Named {
            program,
            subcommand,
        });
    }
    if let Some(option) = rule
        .if_option
        .iter()
        .find(|option| !option.starts_with('-'))
    {
        return Err(invalid(
            label,
            format!("if_option names {option:?}, which is not an option"),
        ));
    }
    let unless_args: Vec<Vec<String>> = rule
        .unless_args
        .iter()
        .map(|args| args.split_whitespace().map(str::to_owned).collect())
        .collect();
    if unless_args.iter().any(Vec::is_empty) {
        return Err(invalid(
            label,
            "unless_args holds an empty entry, which would excuse a call without arguments",
        ));
    }
    Ok(Rule {
        decision,
        reason: rule.reason,
        examples: examples(&label, rule.matches, rule.not_match)?,
        condition: Condition::Command {
            commands,
            if_any: rule.if_any,
            unless_any: rule.unless_any,
            if_option: rule.if_option,
            unless_args,
        },
        label,
        file: file.to_owned(),
    })
}

fn path_rule(
    file: &str,
    rule: PathRuleFile,
    known_location: &dyn Fn(&str) -> bool,
) -> Result<Rule, Problem> {
    let effects_text = rule.effect.into_vec();
    let inside = rule.inside.map(OneOrMany::into_vec).unwrap_or_default();
    let outside = rule.outside.map(OneOrMany::into_vec).unwrap_or_default();
    let places: Vec<String> = [("inside", &inside), ("outside", &outside)]
        .into_iter()
        .filter(|(_, names)| !names.is_empty())
        .map(|(word, names)| format!("{word} {}", names.join(", ")))
        .collect();
    let label = format!(
        "path rule ({} {})",
        effects_text.join("/"),
        places.join("; ")
    );
    let decision = decision(&label, &rule.decision)?;
    // A path rule can only restrict: allowing a call takes evidence about its whole command.
    if decision == Decision::Allow {
        return Err(invalid(
            label,
            "a path rule's decision must be always_deny or ask_user",
        ));
    }
    let mut effects = Vec::new();
    for name in &effects_text {
        effects.push(EffectKind::from_name(name).ok_or_else(|| {
            invalid(
                label.clone(),
                format!("effect {name:?} must be read, write, delete, execute, list or unknown"),
            )
        })?);
    }
    if inside.is_empty() && outside.is_empty() {
        return Err(invalid(label, "a path rule needs inside or outside"));
    }
    for name in inside.iter().chain(&outside) {
        if !known_location(name) {
            return Err(invalid(label, format!("location {name:?} is not defined")));
        }
    }
    Ok(Rule {
        decision,
        reason: rule.reason,
        examples: examples(&label, rule.matches, rule.not_match)?,
        condition: Condition::Path {
            effects,
            inside,
            outside,
        },
        label,
        file: file.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use indoc::indoc;

    use super::{Policy, PolicyError};

    /// A fact the model does not define fails the load, naming the rule.
    #[test]
    fn unknown_facts_fail_the_load() {
        let error = Policy::parse(
            "[[rule]]\ndecision = \"always_deny\"\nrun = \"git push\"\nif_any = [\"forced\"]\n",
        )
        .unwrap_err();
        let location = match &error {
            PolicyError::Invalid { location, .. } => location.as_str(),
            PolicyError::Syntax { .. } => "syntax",
        };
        assert_eq!(location, "rule \"git push\"");
    }

    /// Unknown keys, such as a misspelled field, fail the load rather than being ignored.
    #[test]
    fn unknown_keys_fail_the_load() {
        let typo = indoc! {r#"
            [[rule]]
            decision = "ask_user"
            run = "rm"
            unless_facts = []
        "#};
        assert!(Policy::parse(typo).is_err());
    }

    /// An `[options]` entry names a program without its own model, dash spellings and arities
    /// of 0 or 1, and each prefix once.
    #[test]
    fn options_are_checked() {
        let error = |text: &str| Policy::parse(text).map(|_| ()).unwrap_err().to_string();
        assert!(Policy::parse(r#"options."docker  compose" = { "-f" = 1 }"#).is_ok());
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

    /// A location defined in two files fails the load, naming both.
    #[test]
    fn locations_are_defined_once() {
        let file = indoc! {r#"
            [locations]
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

    /// Path rules need a defined location.
    #[test]
    fn locations_must_exist() {
        let text = "[[path]]\ndecision = \"ask_user\"\neffect = \"read\"\ninside = \"secrets\"\n";
        assert!(Policy::parse(text).is_err());
        let defined = format!("[locations]\nsecrets = [\"~/.ssh/**\"]\n{text}");
        assert!(Policy::parse(&defined).is_ok());
    }
}
