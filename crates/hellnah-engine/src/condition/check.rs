//! The walk over a parsed condition, which admits only the accepted subset of CEL, types every
//! part, and checks that the rule's subject provides every name it reads.

use std::collections::BTreeMap;
use std::path::Path;

use cel::common::ast::operators;
use cel::common::ast::{CallExpr, ComprehensionExpr, Expr, IdedExpr, LiteralValue, SelectExpr};

use super::names::{self, Name, Predicate, Type};
use super::{Call, Comparison, Kind, Subject};
use crate::check::Check;
use crate::pattern::Glob;

/// The accumulator the `all` and `exists` macros expand to.
const ACCUMULATOR: &str = "@result";

/// What the walk collects: the names the condition reads, by spelling, the predicate calls,
/// the `[let]` lists, and the patterns of `matches` and globs of `matches_glob`.
#[derive(Default)]
pub(super) struct Found {
    pub(super) names: BTreeMap<String, Name>,
    pub(super) calls: Vec<Call>,
    pub(super) lets: BTreeMap<String, Vec<String>>,
    pub(super) patterns: BTreeMap<String, regex::Regex>,
    pub(super) globs: BTreeMap<String, Glob>,
}

/// Why a part of the condition is not accepted: the node at fault and the message.
pub(super) struct Rejected {
    pub(super) id: u64,
    pub(super) message: String,
}

/// The walk's state: what it may read, and the variables of the comprehensions around it.
pub(super) struct Walk<'a> {
    pub(super) subject: &'a Subject,
    pub(super) lets: &'a BTreeMap<String, Vec<String>>,
    /// The checks the policy names in `[checks]`.
    checks: &'a BTreeMap<String, Check>,
    /// The directory of the rule's policy file, where a check written inline runs.
    dir: &'a Path,
    pub(super) found: Found,
    locals: Vec<String>,
    /// How many `!` the walk is under, and `==` and `!=` that may negate a side as one does, where
    /// `inside()` and `outside()` may not stand.
    negations: usize,
}

impl<'a> Walk<'a> {
    pub(super) fn new(
        subject: &'a Subject,
        lets: &'a BTreeMap<String, Vec<String>>,
        checks: &'a BTreeMap<String, Check>,
        dir: &'a Path,
    ) -> Self {
        Self {
            subject,
            lets,
            checks,
            dir,
            found: Found::default(),
            locals: Vec::new(),
            negations: 0,
        }
    }

    /// Checks the whole condition, which must be a boolean.
    pub(super) fn condition(&mut self, root: &IdedExpr) -> Result<(), Rejected> {
        match self.expr(root)? {
            Type::Bool => Ok(()),
            other => Err(reject(
                root,
                format!(
                    "the condition is {}; it must be true or false",
                    other.describe()
                ),
            )),
        }
    }

    fn expr(&mut self, node: &IdedExpr) -> Result<Type, Rejected> {
        match &node.expr {
            Expr::Literal(LiteralValue::Boolean(_)) => Ok(Type::Bool),
            Expr::Literal(LiteralValue::String(_)) => Ok(Type::String),
            Expr::Literal(_) => Err(reject(
                node,
                "only strings, `true` and `false` are values here",
            )),
            Expr::Ident(name) => self.ident(node, name),
            Expr::Select(select) => self.select(node, select),
            Expr::List(list) => {
                for element in &list.elements {
                    if !matches!(element.expr, Expr::Literal(LiteralValue::String(_))) {
                        return Err(reject(element, "a list holds only strings in quotes"));
                    }
                }
                Ok(Type::Strings)
            }
            Expr::Call(call) => self.call(node, call),
            Expr::Comprehension(comprehension) => self.comprehension(node, comprehension),
            Expr::Map(_) | Expr::Struct(_) | Expr::Unspecified => Err(reject(
                node,
                "maps and messages are not part of a condition",
            )),
        }
    }

    fn ident(&mut self, node: &IdedExpr, name: &str) -> Result<Type, Rejected> {
        if self.locals.iter().any(|local| local == name) {
            return Ok(Type::String);
        }
        if let Some(values) = self.lets.get(name) {
            self.found.lets.insert(name.to_owned(), values.clone());
            return Ok(Type::Strings);
        }
        self.name(node, name)
    }

    fn name(&mut self, node: &IdedExpr, spelling: &str) -> Result<Type, Rejected> {
        let (name, ty) =
            names::resolve(spelling, self.subject).map_err(|message| reject(node, message))?;
        self.found.names.insert(spelling.to_owned(), name);
        Ok(ty)
    }

    fn select(&mut self, node: &IdedExpr, select: &SelectExpr) -> Result<Type, Rejected> {
        let mut segments = vec![select.field.as_str()];
        let mut operand = &*select.operand;
        if select.test {
            return Err(reject(
                node,
                "`has()` is not part of a condition; read the name itself",
            ));
        }
        loop {
            match &operand.expr {
                Expr::Select(inner) if !inner.test => {
                    segments.push(inner.field.as_str());
                    operand = &inner.operand;
                }
                Expr::Ident(root) => {
                    if self.locals.iter().any(|local| local == root) {
                        return Err(reject(
                            operand,
                            format!("`{root}` is a string, which has no fields"),
                        ));
                    }
                    segments.push(root.as_str());
                    break;
                }
                _ => {
                    return Err(reject(
                        node,
                        "a field is read only from a name such as `git.force`",
                    ));
                }
            }
        }
        segments.reverse();
        // A message points at where the name starts.
        self.name(operand, &segments.join("."))
    }

    fn call(&mut self, node: &IdedExpr, call: &CallExpr) -> Result<Type, Rejected> {
        let name = call.func_name.as_str();
        match (name, &call.target, call.args.as_slice()) {
            (operators::LOGICAL_AND | operators::LOGICAL_OR, None, [left, right]) => {
                self.expect(left, Type::Bool)?;
                self.expect(right, Type::Bool)?;
                Ok(Type::Bool)
            }
            (operators::LOGICAL_NOT, None, [operand]) => {
                self.negations += 1;
                let checked = self.expect(operand, Type::Bool);
                self.negations -= 1;
                checked.map(|()| Type::Bool)
            }
            (operators::EQUALS | operators::NOT_EQUALS, None, [left, right]) => {
                let comparison = if name == operators::EQUALS {
                    Comparison::Equals
                } else {
                    Comparison::NotEquals
                };
                if self.comparison(node, comparison, left, right)?
                    || self.comparison(node, comparison, right, left)?
                {
                    return Ok(Type::Bool);
                }
                // `x == true` and `x != false` say what `x` does; any other comparison may negate it.
                let kept = name == operators::EQUALS;
                let keeps = |side: &IdedExpr| {
                    matches!(&side.expr, Expr::Literal(LiteralValue::Boolean(value))
                        if *value.inner() == kept)
                };
                let negates = usize::from(!keeps(left) && !keeps(right));
                self.negations += negates;
                let checked = self.sides(left, right);
                self.negations -= negates;
                checked.map(|()| Type::Bool)
            }
            ("startsWith", Some(target), [argument])
                if self.comparison(node, Comparison::StartsWith, target, argument)? =>
            {
                Ok(Type::Bool)
            }
            (operators::IN, None, [item, list]) => {
                let item = self.text(item)?;
                self.expect(list, Type::Strings)?;
                if item == Type::Repository {
                    self.repositories(list)?;
                }
                Ok(Type::Bool)
            }
            ("startsWith" | "endsWith" | "matches", Some(target), [argument]) => {
                self.text(target)?;
                let Expr::Literal(LiteralValue::String(text)) = &argument.expr else {
                    return Err(reject(
                        argument,
                        format!("`{name}` takes a string in quotes"),
                    ));
                };
                if name == "matches" {
                    let text = text.to_string();
                    let pattern = regex::Regex::new(&text).map_err(|err| {
                        reject(argument, format!("the pattern does not compile: {err}"))
                    })?;
                    self.found.patterns.insert(text, pattern);
                }
                Ok(Type::Bool)
            }
            (names::MATCHES_GLOB, Some(target), arguments) => {
                self.text(target)?;
                self.globs(node, arguments)?;
                Ok(Type::Bool)
            }
            (names::CHECK, None, arguments) => self.check(node, arguments),
            (_, None, arguments) if Predicate::named(name).is_some() => {
                let predicate = Predicate::named(name).unwrap_or(Predicate::Flag);
                self.predicate(node, predicate, arguments)
            }
            _ => Err(reject(node, unaccepted(name))),
        }
    }

    /// Checks what a `matches_glob()` call takes: globs in quotes or `[let]` lists. Where every
    /// glob starts with `!`, the call never holds.
    fn globs(&mut self, node: &IdedExpr, arguments: &[IdedExpr]) -> Result<(), Rejected> {
        let takes = "`matches_glob()` takes globs in quotes or `[let]` lists";
        if arguments.is_empty() {
            return Err(reject(node, takes));
        }
        let (mut matches_some, mut leaves_some_out) = (false, false);
        for argument in arguments {
            let entries = match &argument.expr {
                Expr::Literal(LiteralValue::String(text)) => vec![text.to_string()],
                Expr::Ident(name) if self.lets.contains_key(name) => {
                    self.ident(argument, name)?;
                    self.lets.get(name).cloned().unwrap_or_default()
                }
                _ => return Err(reject(argument, takes)),
            };
            for entry in entries {
                let (leaves_out, glob) = excluding(&entry);
                let parsed = Glob::parse(glob).ok_or_else(|| {
                    reject(argument, format!("{glob:?} is no glob hellnah can read"))
                })?;
                self.found.globs.insert(glob.to_owned(), parsed);
                matches_some |= !leaves_out;
                leaves_some_out |= leaves_out;
            }
        }
        if leaves_some_out && !matches_some {
            return Err(reject(
                node,
                "`matches_glob()` needs a glob that says what matches; one that starts with `!` \
                 only leaves out",
            ));
        }
        Ok(())
    }

    /// Checks that each entry of the `[let]` list `name` is what `predicate` takes.
    fn check_list(
        &self,
        argument: &IdedExpr,
        predicate: Predicate,
        name: &str,
    ) -> Result<(), Rejected> {
        let (check, holds): (Validate, &str) = match predicate {
            Predicate::Flag => (check_spelling, "holds options"),
            Predicate::Arg => (check_glob, "holds globs"),
            Predicate::Inside | Predicate::Outside => {
                (crate::policy::check_pattern, "is a location")
            }
            // `by()` reads its lists' commands where it compiles them.
            Predicate::Value | Predicate::Env | Predicate::By => return Ok(()),
        };
        for entry in self.lets.get(name).into_iter().flatten() {
            check(entry)
                .map_err(|problem| reject(argument, format!("`{name}` {holds} here: {problem}")))?;
        }
        Ok(())
    }

    fn predicate(
        &mut self,
        node: &IdedExpr,
        predicate: Predicate,
        arguments: &[IdedExpr],
    ) -> Result<Type, Rejected> {
        let written = self.arguments(node, predicate, arguments)?;
        self.found.calls.push(Call {
            id: node.id,
            kind: Kind::Predicate(predicate, written),
        });
        Ok(predicate.gives())
    }

    /// Checks `value(o) == "text"` or `!=`, `value` on either side, and
    /// `value(o).startsWith("text")` as one call, which a value known only by how it starts may
    /// settle; returns `false` for any other shape, which the caller checks as usual.
    fn comparison(
        &mut self,
        node: &IdedExpr,
        comparison: Comparison,
        value: &IdedExpr,
        text: &IdedExpr,
    ) -> Result<bool, Rejected> {
        let (Expr::Call(call), Expr::Literal(LiteralValue::String(text))) =
            (&value.expr, &text.expr)
        else {
            return Ok(false);
        };
        if call.target.is_some() || Predicate::named(&call.func_name) != Some(Predicate::Value) {
            return Ok(false);
        }
        let written = self.arguments(value, Predicate::Value, &call.args)?;
        let [Argument::Text(option)] = written.as_slice() else {
            return Ok(false);
        };
        self.found.calls.push(Call {
            id: node.id,
            kind: Kind::Compare {
                option: option.clone(),
                comparison,
                text: text.to_string(),
            },
        });
        Ok(true)
    }

    /// Checks a predicate call's arguments, returning them as written.
    fn arguments(
        &mut self,
        node: &IdedExpr,
        predicate: Predicate,
        arguments: &[IdedExpr],
    ) -> Result<Vec<Argument>, Rejected> {
        if let Some(message) = predicate.unavailable(self.subject) {
            return Err(reject(node, message));
        }
        if arguments.is_empty() {
            return Err(reject(
                node,
                format!("`{}()` needs at least one argument", predicate.name()),
            ));
        }
        if self.negations > 0 && predicate.takes_locations() {
            return Err(reject(node, negated(predicate)));
        }
        let mut written = Vec::new();
        for argument in arguments {
            if predicate.gives() == Type::String && arguments.len() > 1 {
                let name = predicate.name();
                return Err(reject(node, format!("`{name}()` takes one argument")));
            }
            if let Expr::Ident(name) = &argument.expr
                && self.locals.iter().any(|local| local == name)
            {
                return Err(reject(
                    argument,
                    format!(
                        "`{name}` changes with the list; `{}()` takes values fixed when the policy loads",
                        predicate.name()
                    ),
                ));
            }
            match &argument.expr {
                Expr::Literal(LiteralValue::String(text)) if predicate == Predicate::Flag => {
                    check_spelling(text).map_err(|problem| reject(argument, problem))?;
                    written.push(Argument::Text(text.to_string()));
                }
                Expr::Literal(LiteralValue::String(text)) if predicate == Predicate::Arg => {
                    check_glob(text).map_err(|problem| reject(argument, problem))?;
                    written.push(Argument::Text(text.to_string()));
                }
                Expr::Literal(LiteralValue::String(text)) if predicate == Predicate::By => {
                    let named = crate::policy::named_command(text)
                        .map_err(|problem| reject(argument, problem))?;
                    written.push(Argument::Command(named));
                }
                Expr::Ident(name) if predicate == Predicate::By && self.lets.contains_key(name) => {
                    for entry in self.lets.get(name).into_iter().flatten() {
                        let named = crate::policy::named_command(entry).map_err(|problem| {
                            reject(argument, format!("`{name}` holds commands here: {problem}"))
                        })?;
                        written.push(Argument::Command(named));
                    }
                }
                // The option alone, whose value the call returns.
                Expr::Literal(LiteralValue::String(text))
                    if predicate == Predicate::Value && !text.contains('=') =>
                {
                    check_spelling(text).map_err(|problem| reject(argument, problem))?;
                    written.push(Argument::Text(text.to_string()));
                }
                Expr::Literal(LiteralValue::String(text))
                    if predicate == Predicate::Env && crate::shell::is_name(text) =>
                {
                    written.push(Argument::Text(text.to_string()));
                }
                Expr::Ident(name)
                    if self.lets.contains_key(name) && predicate.gives() == Type::Bool =>
                {
                    self.check_list(argument, predicate, name)?;
                    // The policy resolves a list `inside` and `outside` read once per call, as
                    // it does the locations it knows itself.
                    if predicate.takes_locations() {
                        written.push(Argument::Location(name.clone()));
                    } else {
                        self.ident(argument, name)?;
                        written.push(Argument::Let(name.clone()));
                    }
                }
                Expr::Ident(name)
                    if predicate.takes_locations()
                        && (names::is_location(name) || name == names::WRITABLE) =>
                {
                    check_location(predicate, name).map_err(|problem| reject(argument, problem))?;
                    written.push(Argument::Location(name.clone()));
                }
                _ => {
                    let takes = match predicate {
                        Predicate::Flag => "options in quotes or `[let]` lists",
                        Predicate::Value => "one option in quotes, without a value",
                        Predicate::Env => "the name of one variable in quotes",
                        Predicate::Arg => "globs in quotes or `[let]` lists",
                        Predicate::By => "commands in quotes or `[let]` lists",
                        Predicate::Inside | Predicate::Outside => {
                            "locations: `[let]` lists or built-in locations"
                        }
                    };
                    return Err(reject(
                        argument,
                        format!("`{}()` takes {takes}", predicate.name()),
                    ));
                }
            }
        }
        Ok(written)
    }

    /// Checks a `check()` call: the name of a `[checks]` entry alone, or the program and its
    /// arguments written inline, which run beside the rule's file.
    fn check(&mut self, node: &IdedExpr, arguments: &[IdedExpr]) -> Result<Type, Rejected> {
        if self
            .found
            .calls
            .iter()
            .filter(|call| call.is_check())
            .count()
            >= MAX_CHECKS
        {
            return Err(reject(
                node,
                format!(
                    "a condition runs at most {MAX_CHECKS} checks, since hellnah tries their \
                     answers to work out which it needs"
                ),
            ));
        }
        let check = if let [argument] = arguments
            && let Expr::Ident(name) = &argument.expr
        {
            self.checks.get(name).cloned().ok_or_else(|| {
                reject(
                    argument,
                    format!("no entry in `[checks]` is named `{name}`"),
                )
            })?
        } else {
            let mut argv = Vec::new();
            for argument in arguments {
                let Expr::Literal(LiteralValue::String(text)) = &argument.expr else {
                    return Err(reject(
                        argument,
                        "`check()` takes the name of a `[checks]` entry alone, or the program \
                         and its arguments as strings in quotes",
                    ));
                };
                argv.push(text.to_string());
            }
            Check::new(argv, self.dir.to_owned(), None, None)
                .map_err(|problem| reject(node, format!("`check()` {problem}")))?
        };
        self.found.calls.push(Call {
            id: node.id,
            kind: Kind::Check(check),
        });
        Ok(Type::Bool)
    }

    /// Checks the comprehension the `all` and `exists` macros expand to, over a list.
    fn comprehension(
        &mut self,
        node: &IdedExpr,
        comprehension: &ComprehensionExpr,
    ) -> Result<Type, Rejected> {
        let body = macro_body(comprehension).ok_or_else(|| {
            reject(
                node,
                "of the list macros only `all` and `exists` are part of a condition",
            )
        })?;
        self.expect(&comprehension.iter_range, Type::Strings)?;
        // A variable never hides a name, a namespace, a `[let]` list or an enclosing macro's
        // variable, so a name means the same everywhere in a condition. A predicate's name is
        // free, since a call resolves it apart.
        let var = &comprehension.iter_var;
        if names::is_name(var) || self.lets.contains_key(var) || self.locals.contains(var) {
            return Err(reject(
                node,
                format!(
                    "`{}` is a name a condition reads; give the variable another",
                    comprehension.iter_var
                ),
            ));
        }
        self.locals.push(comprehension.iter_var.clone());
        let checked = self.expect(body, Type::Bool);
        self.locals.pop();
        checked?;
        Ok(Type::Bool)
    }

    fn expect(&mut self, node: &IdedExpr, wanted: Type) -> Result<(), Rejected> {
        let found = self.expr(node)?;
        if found == wanted {
            Ok(())
        } else {
            Err(misplaced(node, found, wanted))
        }
    }

    /// Checks a string, which a repository name is too, and returns which of the two it is.
    fn text(&mut self, node: &IdedExpr) -> Result<Type, Rejected> {
        match self.expr(node)? {
            text @ (Type::String | Type::Repository) => Ok(text),
            other => Err(misplaced(node, other, Type::String)),
        }
    }

    /// Checks the two sides of `==` or `!=`, which are of one type; a string in quotes is a
    /// repository name where it can be one.
    fn sides(&mut self, left: &IdedExpr, right: &IdedExpr) -> Result<(), Rejected> {
        match (self.expr(left)?, self.expr(right)?) {
            (Type::Repository, Type::String) => repository(right),
            (Type::String, Type::Repository) => repository(left),
            (wanted, found) if found != wanted => Err(misplaced(right, found, wanted)),
            _ => Ok(()),
        }
    }

    /// Checks that a list a repository name is looked for in holds repository names.
    fn repositories(&self, list: &IdedExpr) -> Result<(), Rejected> {
        match &list.expr {
            Expr::List(list) => list.elements.iter().try_for_each(repository),
            Expr::Ident(name) if self.lets.contains_key(name) => self
                .lets
                .get(name)
                .into_iter()
                .flatten()
                .try_for_each(|entry| check_repository(entry))
                .map_err(|problem| {
                    reject(
                        list,
                        format!("`{name}` holds repository names here: {problem}"),
                    )
                }),
            _ => Err(reject(
                list,
                "a repository name is looked for in a `[let]` list or a list of names in quotes",
            )),
        }
    }
}

/// Refuses a value of one type where another belongs.
fn misplaced(node: &IdedExpr, found: Type, wanted: Type) -> Rejected {
    reject(
        node,
        format!(
            "this is {}, where {} belongs",
            found.describe(),
            wanted.describe()
        ),
    )
}

/// Checks that a node is a repository name in quotes.
fn repository(node: &IdedExpr) -> Result<(), Rejected> {
    match &node.expr {
        Expr::Literal(LiteralValue::String(text)) => {
            check_repository(text).map_err(|problem| reject(node, problem))
        }
        _ => Err(misplaced(node, Type::String, Type::Repository)),
    }
}

/// Returns why no repository name is equal to a text, if none is, and what to write instead.
fn check_repository(text: &str) -> Result<(), String> {
    let named = text.strip_suffix(".git").unwrap_or(text);
    match crate::models::gh::named_repository(named, Some("github.com")) {
        Some(name) if name == text => Ok(()),
        Some(name) => Err(format!(
            "no repository name is equal to {text:?}; write {name:?}"
        )),
        None => Err(format!(
            "{text:?} is no repository name, which is `owner/name` in lowercase; \
             `matches_glob()` takes globs"
        )),
    }
}

/// The most checks one condition may hold, since working out which of them a call needs tries
/// every answer of the others.
const MAX_CHECKS: usize = 8;

/// A predicate's argument as the condition writes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Argument {
    /// A string in quotes.
    Text(String),
    /// A `[let]` list.
    Let(String),
    /// A location: one hellnah knows itself, such as `workspace`, or a `[let]` list.
    Location(String),
    /// A command `by()` names, in quotes or in a `[let]` list, read when the policy loads.
    Command(crate::policy::Named),
}

/// Returns the user's predicate of an `all` or `exists` expansion with one variable.
fn macro_body(comprehension: &ComprehensionExpr) -> Option<&IdedExpr> {
    if comprehension.accu_var != ACCUMULATOR || comprehension.iter_var2.is_some() {
        return None;
    }
    let Expr::Literal(LiteralValue::Boolean(init)) = &comprehension.accu_init.expr else {
        return None;
    };
    let Expr::Call(step) = &comprehension.loop_step.expr else {
        return None;
    };
    let joins = if **init {
        operators::LOGICAL_AND
    } else {
        operators::LOGICAL_OR
    };
    match (step.func_name.as_str(), step.args.as_slice()) {
        (name, [accumulator, body])
            if name == joins
                && matches!(&accumulator.expr, Expr::Ident(accu) if accu == ACCUMULATOR) =>
        {
            Some(body)
        }
        _ => None,
    }
}

/// Checks one entry of a `[let]` list a predicate takes, returning why it is wrong.
type Validate = fn(&str) -> Result<(), String>;

/// Returns whether an entry of `matches_glob()` leaves out what it matches, and its glob.
pub(super) fn excluding(entry: &str) -> (bool, &str) {
    entry
        .strip_prefix('!')
        .map_or((false, entry), |glob| (true, glob))
}

/// Returns why a text is no glob an argument can match, if it is not.
fn check_glob(text: &str) -> Result<(), String> {
    Glob::parse(text)
        .map(|_| ())
        .ok_or_else(|| format!("{text:?} is no glob hellnah can read"))
}

/// Refuses a location hellnah knows itself that `inside()` or `outside()` cannot take.
fn check_location(predicate: Predicate, name: &str) -> Result<(), &'static str> {
    if name == names::WRITABLE {
        Err(
            "`writable` is not built in yet, since hellnah reads no harness settings; name your \
             writable roots in a `[let]` list",
        )
    } else if name == crate::policy::COMMITTED && predicate == Predicate::Inside {
        Err("`committed` is only for `outside()`, which holds unless git shows the file is in it")
    } else {
        Ok(())
    }
}

/// Returns why a word is not an option spelling `flag()` can find, such as `-f`, `--force` or
/// `--chmod=+x`, if it is not. A value after `=` may hold anything.
fn check_spelling(spelling: &str) -> Result<(), String> {
    let name = spelling.split_once('=').map_or(spelling, |(name, _)| name);
    let option = name.starts_with('-') && name != "-" && name != "--";
    if option && !name.contains(char::is_whitespace) {
        Ok(())
    } else {
        Err(format!(
            r#"{spelling:?} is not an option spelling such as "-f" or "--force""#
        ))
    }
}

/// Explains why a condition may not negate `inside()` or `outside()`: each holds when any path an
/// effect touches matches, so its negation errs away from the rule.
fn negated(predicate: Predicate) -> &'static str {
    if predicate == Predicate::Inside {
        "`!inside()` holds only when nothing an effect touches is in the locations; to match a \
         path outside them, write `outside()` with the same locations"
    } else {
        "`!outside()` holds only when everything an effect touches is in the locations; to match \
         a path inside them, write `inside()` with the same locations"
    }
}

fn reject(node: &IdedExpr, message: impl Into<String>) -> Rejected {
    Rejected {
        id: node.id,
        message: message.into(),
    }
}

/// Returns why a call the subset leaves out is not accepted.
fn unaccepted(name: &str) -> String {
    match name {
        operators::ADD
        | operators::SUBSTRACT // spellcheck:ignore-line
        | operators::MULTIPLY
        | operators::DIVIDE
        | operators::MODULO
        | operators::NEGATE => {
            "arithmetic and string building are not part of a condition".to_owned()
        }
        operators::CONDITIONAL => "use `&&` and `||` instead of `?:`".to_owned(),
        operators::INDEX | operators::OPT_INDEX => {
            "indexing is not part of a condition; test the whole list, such as with `in`".to_owned()
        }
        operators::GREATER
        | operators::GREATER_EQUALS
        | operators::LESS
        | operators::LESS_EQUALS => "only `==` and `!=` compare values".to_owned(),
        _ => format!("`{name}` is not part of a condition"),
    }
}
