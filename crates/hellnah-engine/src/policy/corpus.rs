//! Corpus files: hook calls and the decision a policy must give each, in a mock world.
//!
//! A scenario's context is what the harness reports for every call in it, field for field as
//! [`Context::reported`] reads it, so an example knows no more than the hook does, and gets the
//! hook's decision when its fixture holds the files that decision depends on. A field it leaves
//! out is one the harness did not report. There is no default world: an example knows only what
//! its scenario says, and may give only its own `cwd`. `fixture`, the mock filesystem, is empty
//! unless the scenario gives one.
//! Each example has the shape of a rule's: a `command`, or an `access` and a `path` for a file
//! tool, and the answer it `expect`s.
//! Every example is decided against the mock filesystem, and its commands never run, but a
//! rule's checks run on this machine, as they do for a real call.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde::Deserialize;

use super::{FixtureFile, Locations, Outcome, Policy, PolicyError, add_fixture, invalid, line_of};
use crate::decision::{Decision, Verdict};
use crate::engine;
use crate::fs::Fixture;
use crate::path::AbsPath;
use crate::request::{
    Action, Context, Dialect, Environment, FileAccess, FileUse, REPORTED, Request,
};

/// One parsed corpus file: its cases, each with the world it runs in.
#[derive(Clone, Debug)]
pub struct CorpusFile {
    name: String,
    cases: Vec<Case>,
}

/// One request, the decision the policy must give it, and the world it runs in.
#[derive(Clone, Debug)]
pub struct Case {
    /// The line the case starts on.
    pub line: usize,
    /// The request.
    pub action: Action,
    /// The decision the policy must give it.
    pub expect: Decision,
    /// Shared by the cases of a scenario that give no context field of their own.
    pub(crate) world: Arc<World>,
}

impl Case {
    /// Decides an action in this case's world under `policy`: the case's own action, or
    /// another one in the same world.
    #[must_use]
    pub fn decide(&self, policy: &Policy, action: &Action) -> Verdict {
        self.world.decide(policy, action).verdict
    }
}

/// Where requests run: the harness's context and the filesystem it sees.
#[derive(Clone, Debug)]
pub(crate) struct World {
    pub(crate) context: Context,
    pub(crate) filesystem: Fixture,
}

impl World {
    /// Builds a world on `fixture`, with the working directory, the workspace, the temporary
    /// directories and home present as directories unless the fixture says what they are.
    fn new(context: Context, mut filesystem: Fixture) -> Self {
        let home = context.home().map(str::to_owned);
        let directories = std::iter::once(&context.cwd)
            .chain(&context.workspace)
            .chain(&context.tmp)
            .chain(&home);
        for directory in directories.filter_map(|directory| AbsPath::parse(directory)) {
            filesystem.add_directory(directory);
        }
        Self {
            context,
            filesystem,
        }
    }

    /// The world rule examples run in: workspace and working directory `/w`, home `/h`,
    /// `PATH` set to `/usr/bin:/bin`, `SHELL` to `/bin/bash`, `CDPATH` unset, no other variable
    /// in the environment but the one naming the workspace, and the policy's fixture.
    pub(crate) fn example(policy: &Policy) -> Self {
        Self::example_in(policy, None)
    }

    /// The world of [`World::example`], with `cwd` as the working directory when given.
    pub(crate) fn example_in(policy: &Policy, cwd: Option<&str>) -> Self {
        let environment = Environment {
            home: Some("/h".to_owned()),
            path: Some("/usr/bin:/bin".to_owned()),
            project_dir: Some("/w".to_owned()),
            values: [("SHELL".to_owned(), "/bin/bash".to_owned())].into(),
            names: ["HOME", "PATH", "SHELL", "CLAUDE_PROJECT_DIR"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            ..Environment::default()
        };
        Self::new(
            Context::reported(cwd.unwrap_or("/w").to_owned(), &environment),
            policy.fixture().clone(),
        )
    }

    /// Returns the policy's locations in this world.
    pub(crate) fn locations(&self, policy: &Policy) -> Locations {
        Locations::new(policy, &self.context, &self.filesystem)
    }

    /// Decides an action in this world.
    pub(crate) fn decide(&self, policy: &Policy, action: &Action) -> Outcome {
        self.decide_under(policy, &self.locations(policy), None, action)
    }

    /// Decides an action in this world, with the policy's `locations` in it, under the
    /// policy's rule `only`, when given.
    pub(crate) fn decide_under(
        &self,
        policy: &Policy,
        locations: &Locations,
        only: Option<usize>,
        action: &Action,
    ) -> Outcome {
        let request = Request {
            action: action.clone(),
            context: self.context.clone(),
        };
        let deadline = std::time::Instant::now() + crate::CHECK_BUDGET;
        engine::decide_outcome(
            policy,
            locations,
            only,
            false,
            &request,
            &self.filesystem,
            deadline,
        )
    }
}

impl CorpusFile {
    /// Parses one corpus file, given its name, which messages use, and its text.
    ///
    /// # Errors
    ///
    /// Returns [`PolicyError::Syntax`] for text that is not TOML of the corpus's shape, and
    /// [`PolicyError::Invalid`] for a file without scenarios, a scenario without cases, a field
    /// the context does not have, a path that is not absolute, a case without a `cwd` from
    /// itself or its scenario, a case with other than one action, or an unknown decision.
    pub fn parse(name: &str, text: &str) -> Result<Self, PolicyError> {
        let file: CorpusFileToml = toml::from_str(text).map_err(|error| PolicyError::Syntax {
            file: name.to_owned(),
            error,
        })?;
        if file.scenario.is_empty() {
            return Err(invalid("corpus".to_owned(), "holds no [[scenario]]").in_file(name));
        }
        let line_of = |offset: usize| line_of(text, offset);
        let mut cases = Vec::new();
        for scenario in file.scenario {
            let at = format!("scenario at line {}", line_of(scenario.span().start));
            let scenario = scenario.into_inner();
            if scenario.context.contains_key("cases") {
                return Err(invalid(at, "`cases` is `examples` now").in_file(name));
            }
            let context = ContextToml::deserialize(toml::Value::Table(scenario.context))
                .map_err(|error| invalid(at.clone(), error.message().to_owned()).in_file(name))?;
            if scenario.examples.is_empty() {
                return Err(invalid(at, "holds no examples").in_file(name));
            }
            let mut shared = None;
            for case in scenario.examples {
                let line = line_of(case.span().start);
                let (action, expect, world) = parse_case(case.into_inner(), &context, &mut shared)
                    .map_err(|problem| {
                        invalid(format!("example at line {line}"), problem).in_file(name)
                    })?;
                cases.push(Case {
                    line,
                    action,
                    expect,
                    world,
                });
            }
        }
        Ok(Self {
            name: name.to_owned(),
            cases,
        })
    }

    /// Returns the name the file was parsed with.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns the cases in the order the file lists them.
    #[must_use]
    pub fn cases(&self) -> &[Case] {
        &self.cases
    }
}

/// The shells a command case may run in, those of the Claude Code `Bash` tool.
pub(crate) fn shell(command: &str) -> Action {
    Action::Shell {
        command: command.to_owned(),
        shells: vec![Dialect::Bash, Dialect::Zsh],
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CorpusFileToml {
    #[serde(default)]
    scenario: Vec<toml::Spanned<ScenarioToml>>,
}

/// One scenario: its context fields and its examples, under one `[[scenario]]` header.
#[derive(Deserialize)]
struct ScenarioToml {
    #[serde(default)]
    examples: Vec<toml::Spanned<toml::Table>>,
    /// The context fields, read as [`ContextToml`] once `examples` is out, so that an unknown
    /// field is an error.
    #[serde(flatten)]
    context: toml::Table,
}

/// What the harness reports, as a scenario or a case writes it.
#[derive(Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ContextToml {
    cwd: Option<String>,
    workspace: Option<String>,
    home: Option<String>,
    path: Option<String>,
    cdpath: Option<String>,
    tmpdir: Option<String>,
    /// The values of the variables of [`REPORTED`] that are set.
    environment: Option<BTreeMap<String, String>>,
    exported: Option<Vec<String>>,
    fixture: Option<FixtureFile>,
}

impl ContextToml {
    /// Builds the world this context describes.
    ///
    /// Each variable given a value is in the environment, as it is in the hook's, the one
    /// that names the workspace included.
    fn world(self) -> Result<World, String> {
        let Some(cwd) = self.cwd else {
            return Err("needs a cwd, from its scenario or its own".to_owned());
        };
        for (what, path) in [
            ("cwd", Some(&cwd)),
            ("workspace", self.workspace.as_ref()),
            ("home", self.home.as_ref()),
            ("tmpdir", self.tmpdir.as_ref()),
        ] {
            if let Some(path) = path
                && AbsPath::parse(path).is_none()
            {
                return Err(format!("{what} {path:?} must be absolute"));
            }
        }
        let values = self.environment.unwrap_or_default();
        if let Some(name) = values
            .keys()
            .find(|name| !REPORTED.contains(&name.as_str()))
        {
            return Err(format!(
                "environment gives {name}, but only {} have values",
                REPORTED.join(", ")
            ));
        }
        let mut names: BTreeSet<String> = self.exported.unwrap_or_default().into_iter().collect();
        names.extend(values.keys().cloned());
        for (name, value) in [
            ("HOME", &self.home),
            ("PATH", &self.path),
            ("CDPATH", &self.cdpath),
            ("TMPDIR", &self.tmpdir),
            ("CLAUDE_PROJECT_DIR", &self.workspace),
        ] {
            if value.is_some() {
                names.insert(name.to_owned());
            }
        }
        let environment = Environment {
            home: self.home,
            path: self.path,
            cdpath: self.cdpath,
            project_dir: self.workspace,
            tmpdir: self.tmpdir,
            values,
            names,
        };
        let mut fixture = Fixture::default();
        if let Some(file) = &self.fixture {
            add_fixture(&mut fixture, file).map_err(|problem| problem.problem)?;
        }
        Ok(World::new(Context::reported(cwd, &environment), fixture))
    }
}

/// An example as a rule or a corpus scenario writes it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExampleToml {
    command: Option<String>,
    tool: Option<String>,
    access: Option<Accesses>,
    path: Option<String>,
    input: Option<serde_json::Value>,
    expect: String,
    cwd: Option<String>,
}

/// What an example's file tool does with its path: one access, or several, as an edit reads
/// and writes its file.
#[derive(Deserialize)]
#[serde(untagged)]
enum Accesses {
    One(String),
    Many(Vec<String>),
}

/// Reads what a file tool does with its path, as an example writes it.
fn file_access(access: &str) -> Result<FileAccess, String> {
    Ok(match access {
        "read" => FileAccess::Read,
        "write" => FileAccess::Write,
        "search" => FileAccess::Search,
        "list" => FileAccess::List,
        "delete" => FileAccess::Delete,
        _ => {
            return Err(format!(
                "access {access:?} must be what a file tool does: read, write, search, list or \
                 delete"
            ));
        }
    })
}

/// Reads an example: its action, the answer it expects, and its own working directory.
pub(super) fn example(table: toml::Table) -> Result<(Action, Decision, Option<String>), String> {
    for old in ["read", "write", "search", "list", "delete"] {
        if table.contains_key(old) {
            return Err(format!(
                r#"`{old} = "…"` is `access = "{old}", path = "…"` now"#
            ));
        }
    }
    let written = ExampleToml::deserialize(toml::Value::Table(table))
        .map_err(|error| error.message().to_owned())?;
    let accesses = match written.access {
        Some(Accesses::One(access)) => vec![file_access(&access)?],
        Some(Accesses::Many(accesses)) => accesses
            .iter()
            .map(|access| file_access(access))
            .collect::<Result<_, _>>()?,
        None => Vec::new(),
    };
    if written.input.is_some() && (written.tool.is_none() || written.path.is_some()) {
        return Err(
            "only a tool that names no file, such as `web:fetch`, takes an `input`".to_owned(),
        );
    }
    let action = match (written.command, written.tool, &accesses[..], written.path) {
        (Some(command), None, [], None) => shell(&command),
        // A tool does each access to its file, as an edit reads and writes it.
        (None, Some(tool), [_, ..], Some(path)) => Action::Tool {
            tool,
            files: accesses
                .iter()
                .map(|&access| FileUse {
                    access,
                    path: path.clone(),
                })
                .collect(),
            input: None,
        },
        (None, Some(tool), [], None) => match written.input {
            Some(input) => Action::named(tool, input),
            None => Action::Tool {
                tool,
                files: Vec::new(),
                input: None,
            },
        },
        (None, Some(_), ..) => return Err("a `tool`'s `path` and `access` go together".to_owned()),
        // A file tool's call, named by what it does.
        (None, None, &[access], Some(path)) => {
            let tool = match access {
                FileAccess::Read => "read",
                FileAccess::Write => "write",
                FileAccess::Delete => "edit",
                FileAccess::Search => "search",
                FileAccess::List => "list",
            };
            Action::file(tool, access, path)
        }
        _ => {
            return Err(
                "needs a `command`, a `tool` with an optional `path`, or an `access` and a `path`"
                    .to_owned(),
            );
        }
    };
    let expect = Decision::from_name(&written.expect).ok_or_else(|| {
        format!(
            "expect {:?} must be deny, ask, allow or harness",
            written.expect
        )
    })?;
    if let Some(cwd) = &written.cwd
        && AbsPath::parse(cwd).is_none()
    {
        return Err(format!("cwd {cwd:?} must be absolute"));
    }
    Ok((action, expect, written.cwd))
}

/// Reads a scenario's example: its action, its expected decision, and its world, which is the
/// scenario's `shared` one unless the example gives its own `cwd`.
fn parse_case(
    case: toml::Table,
    context: &ContextToml,
    shared: &mut Option<Arc<World>>,
) -> Result<(Action, Decision, Arc<World>), String> {
    let (action, expect, cwd) = example(case)?;
    let world = match cwd {
        None => match shared {
            Some(world) => Arc::clone(world),
            None => Arc::clone(shared.insert(Arc::new(context.clone().world()?))),
        },
        Some(cwd) => Arc::new(
            ContextToml {
                cwd: Some(cwd),
                ..context.clone()
            }
            .world()?,
        ),
    };
    Ok((action, expect, world))
}

#[cfg(test)]
mod tests {
    use super::{ContextToml, World};
    use crate::policy::Policy;

    /// The rule examples' world is the one a corpus file gets by writing out the same fields,
    /// so a corpus case and a rule example in that context decide alike.
    #[test]
    fn examples_run_in_a_context_a_file_can_write() -> Result<(), String> {
        let context = ContextToml {
            cwd: Some("/w".to_owned()),
            workspace: Some("/w".to_owned()),
            home: Some("/h".to_owned()),
            path: Some("/usr/bin:/bin".to_owned()),
            environment: Some([("SHELL".to_owned(), "/bin/bash".to_owned())].into()),
            ..ContextToml::default()
        };
        let policy = Policy::parse("").map_err(|err| err.to_string())?;
        assert_eq!(context.world()?.context, World::example(&policy).context);
        Ok(())
    }
}
