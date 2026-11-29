//! Corpus files: hook calls and the decision a policy must give each, in a mock world.
//!
//! A file's `context` is what the harness reports for every call in it, field for field as
//! [`Context::reported`] reads it, so a case knows no more than the hook does, and gets the
//! hook's decision when its fixture holds the files that decision depends on. A field it leaves
//! out is one the harness did not report. There is no default world: a case
//! knows only what its file and its own fields say. A case may give any context field itself,
//! which replaces the file's for that case, and `fixture`, the mock filesystem, is empty
//! unless the file or the case gives one.
//! Nothing runs; every case is decided against the mock filesystem.

use std::collections::BTreeSet;
use std::sync::Arc;

use serde::Deserialize;

use super::{FixtureFile, Outcome, Policy, PolicyError, add_fixture, invalid};
use crate::decision::{Decision, Verdict};
use crate::engine;
use crate::fs::Fixture;
use crate::path::AbsPath;
use crate::request::{Action, Context, Dialect, Environment, FileAccess, Request};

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
    world: Arc<World>,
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
    context: Context,
    filesystem: Fixture,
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
    /// `PATH` set to `/usr/bin:/bin`, `CDPATH` unset, no other variable in the environment but
    /// the one naming the workspace, and the policy's fixture.
    pub(crate) fn example(policy: &Policy) -> Self {
        let environment = Environment {
            home: Some("/h".to_owned()),
            path: Some("/usr/bin:/bin".to_owned()),
            project_dir: Some("/w".to_owned()),
            names: ["HOME", "PATH", "CLAUDE_PROJECT_DIR"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            ..Environment::default()
        };
        Self::new(
            Context::reported("/w".to_owned(), &environment),
            policy.fixture().clone(),
        )
    }

    /// Decides an action in this world.
    pub(crate) fn decide(&self, policy: &Policy, action: &Action) -> Outcome {
        let request = Request {
            action: action.clone(),
            context: self.context.clone(),
        };
        engine::decide_outcome(policy, &request, &self.filesystem)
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
        let line_of = |offset: usize| {
            text.get(..offset)
                .map_or(0, |before| before.matches('\n').count())
                + 1
        };
        let mut cases = Vec::new();
        for scenario in file.scenario {
            let at = format!("scenario at line {}", line_of(scenario.span().start));
            let scenario = scenario.into_inner();
            let context = ContextToml::deserialize(toml::Value::Table(scenario.context))
                .map_err(|error| invalid(at.clone(), error.message().to_owned()).in_file(name))?;
            if scenario.cases.is_empty() {
                return Err(invalid(at, "holds no cases").in_file(name));
            }
            let mut shared = None;
            for case in scenario.cases {
                let line = line_of(case.span().start);
                let (action, expect, world) = parse_case(case.into_inner(), &context, &mut shared)
                    .map_err(|problem| {
                        invalid(format!("case at line {line}"), problem).in_file(name)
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

/// One scenario: its context fields and its cases, under one `[[scenario]]` header.
#[derive(Deserialize)]
struct ScenarioToml {
    #[serde(default)]
    cases: Vec<toml::Spanned<toml::Table>>,
    /// The context fields, read as [`ContextToml`] once `cases` is out, so that an unknown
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
    exported: Option<Vec<String>>,
    fixture: Option<FixtureFile>,
}

impl ContextToml {
    /// Returns this scenario's context with each field `case` gives replaced by the case's.
    fn under(&self, case: Self) -> Self {
        Self {
            cwd: case.cwd.or_else(|| self.cwd.clone()),
            workspace: case.workspace.or_else(|| self.workspace.clone()),
            home: case.home.or_else(|| self.home.clone()),
            path: case.path.or_else(|| self.path.clone()),
            cdpath: case.cdpath.or_else(|| self.cdpath.clone()),
            tmpdir: case.tmpdir.or_else(|| self.tmpdir.clone()),
            exported: case.exported.or_else(|| self.exported.clone()),
            fixture: case.fixture.or_else(|| self.fixture.clone()),
        }
    }

    /// Returns whether no field is given.
    fn is_empty(&self) -> bool {
        let Self {
            cwd,
            workspace,
            home,
            path,
            cdpath,
            tmpdir,
            exported,
            fixture,
        } = self;
        cwd.is_none()
            && workspace.is_none()
            && home.is_none()
            && path.is_none()
            && cdpath.is_none()
            && tmpdir.is_none()
            && exported.is_none()
            && fixture.is_none()
    }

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
        let mut names: BTreeSet<String> = self.exported.unwrap_or_default().into_iter().collect();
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
            names,
            functions: BTreeSet::new(),
        };
        let mut fixture = Fixture::default();
        if let Some(file) = &self.fixture {
            add_fixture(&mut fixture, file).map_err(|problem| problem.problem)?;
        }
        Ok(World::new(Context::reported(cwd, &environment), fixture))
    }
}

/// The keys of a case that name a file-tool call, and what the tool does with its path.
const FILE_ACTIONS: [(&str, FileAccess); 4] = [
    ("read", FileAccess::Read),
    ("write", FileAccess::Write),
    ("search", FileAccess::Search),
    ("list", FileAccess::List),
];

/// Reads a case: its action, its expected decision, and its world, which is its scenario's
/// `shared` one unless the case gives a context field of its own.
fn parse_case(
    mut case: toml::Table,
    context: &ContextToml,
    shared: &mut Option<Arc<World>>,
) -> Result<(Action, Decision, Arc<World>), String> {
    let mut text = |key: &str| match case.remove(key) {
        None => Ok(None),
        Some(toml::Value::String(value)) => Ok(Some(value)),
        Some(_) => Err(format!("`{key}` must be a string")),
    };
    let expect = text("expect")?.ok_or("needs an `expect`")?;
    let mut actions: Vec<Action> = text("command")?
        .iter()
        .map(|command| shell(command))
        .collect();
    for (key, access) in FILE_ACTIONS {
        if let Some(path) = text(key)? {
            actions.push(Action::File { access, path });
        }
    }
    let [action] = <[Action; 1]>::try_from(actions).map_err(|_| {
        "needs exactly one of `command`, `read`, `write`, `search` and `list`".to_owned()
    })?;
    let expect = Decision::from_name(&expect).ok_or_else(|| {
        format!(
            "unknown decision {expect:?}; use always_deny, ask_user, allow or let_harness_decide"
        )
    })?;
    // What is left are the case's own context fields.
    let own = ContextToml::deserialize(toml::Value::Table(case))
        .map_err(|error| error.message().to_owned())?;
    let world = if own.is_empty() {
        match shared {
            Some(world) => Arc::clone(world),
            None => Arc::clone(shared.insert(Arc::new(context.clone().world()?))),
        }
    } else {
        Arc::new(context.under(own).world()?)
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
            ..ContextToml::default()
        };
        let policy = Policy::parse("").map_err(|err| err.to_string())?;
        assert_eq!(context.world()?.context, World::example(&policy).context);
        Ok(())
    }
}
