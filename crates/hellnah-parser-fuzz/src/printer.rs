//! Prints brush-parser's tree in bash-oracle's s-expression format.
//!
//! bash-oracle prints words as source text with a few rewrites of its own: it decodes `$'…'`,
//! drops the `$` of `$"…"`, and reprints the body of every `$(…)`, `<(…)` and `>(…)` after
//! parsing it.
//! The printer does not reimplement those rewrites.
//! It cuts each such piece out of brush's reading of the word as a [fragment](Fragments),
//! asks bash-oracle to print the fragment alone, and splices bash's text back in.
//! A command substitution's fragment is rebuilt from the body brush extracted, so a body that
//! brush cut in the wrong place prints differently from bash's reading of the whole word.

use std::collections::{BTreeMap, BTreeSet};

use brush_parser::ast::{
    AndOr, AndOrList, Command, CommandPrefixOrSuffixItem, CompoundCommand, CompoundList,
    ElseClause, ExtendedTestExpr, IoFileRedirectKind, IoFileRedirectTarget, IoRedirect, Pipeline,
    ProcessSubstitutionKind, Program, RedirectList, SeparatorOperator, SubshellCommand, Word,
};
use brush_parser::word::{self, WordPiece, WordPieceWithSource};
use brush_parser::{Parser, ParserOptions, SourceSpan};

/// bash-oracle's reprint of each word fragment the printer needs, keyed by the fragment's text.
///
/// A `None` value records that bash-oracle rejected the fragment.
pub type Fragments = BTreeMap<String, Option<String>>;

/// The prefix bash-oracle prints before a fragment sent as [`fragment_request`].
const FRAGMENT_PREFIX: &str = r#"(command (word ":") (redirect ">" ""#;

/// The suffix bash-oracle prints after a fragment sent as [`fragment_request`].
const FRAGMENT_SUFFIX: &str = r#""))"#;

/// Returns the input that makes bash-oracle print `fragment` alone.
///
/// The fragment goes in a redirection target, because bash-oracle prints targets without
/// escaping.
#[must_use]
pub fn fragment_request(fragment: &str) -> String {
    format!(": > {fragment}")
}

/// Extracts bash's reprint of a fragment from bash-oracle's output for its
/// [`fragment_request`], or `None` when bash did not read it as one word.
#[must_use]
pub fn fragment_reply(oracle_output: &str) -> Option<String> {
    oracle_output
        .trim_end_matches('\n')
        .strip_prefix(FRAGMENT_PREFIX)?
        .strip_suffix(FRAGMENT_SUFFIX)
        .map(str::to_owned)
}

/// Returns the parser options the engine reads shell text with: bash's defaults for a
/// non-interactive shell, where extglob is off.
#[must_use]
pub fn parser_options() -> ParserOptions {
    ParserOptions {
        enable_extended_globbing: false,
        ..ParserOptions::default()
    }
}

/// Parses shell text with brush-parser and the engine's options.
///
/// # Errors
///
/// Returns brush's [`ParseError`](brush_parser::ParseError) when it rejects the input.
pub fn parse(source: &str) -> Result<Program, brush_parser::ParseError> {
    Parser::new(source.as_bytes(), &parser_options()).parse_program()
}

/// brush's tree printed in bash-oracle's format.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Printed {
    /// One line per complete command, the way bash-oracle prints them.
    pub text: String,
    /// Every fragment the printer looked up; one that [`Fragments`] lacks prints as a
    /// placeholder.
    pub fragments: BTreeSet<String>,
    /// Whether brush could not split a word into pieces, which the walk treats as unknown.
    pub word_error: bool,
    /// Whether a simple command has a shape brush misreads, which the walk treats as opaque.
    pub misread: bool,
    /// Bodies of command substitutions, which brush keeps as text and the walk parses again.
    pub bodies: BTreeSet<String>,
}

/// Prints a parsed program in bash-oracle's format.
#[must_use]
pub fn print(source: &str, program: &Program, fragments: &Fragments) -> Printed {
    let mut printer = Printer {
        source,
        fragments,
        printed: Printed::default(),
    };
    let mut text = String::new();
    for complete_command in &program.complete_commands {
        text.push_str(&printer.list(complete_command).render());
        text.push('\n');
    }
    printer.printed.text = text;
    printer.printed
}

/// A list in bash's own shape: connections nest the way bash's grammar builds them.
enum Tree {
    Leaf(String),
    Connection {
        connector: &'static str,
        first: Box<Tree>,
        second: Option<Box<Tree>>,
    },
}

impl Tree {
    fn connect(connector: &'static str, first: Self, second: Option<Self>) -> Self {
        Self::Connection {
            connector,
            first: Box::new(first),
            second: second.map(Box::new),
        }
    }

    /// Puts `self` in the background, followed by `second`.
    ///
    /// bash's `connect_async_list` backgrounds only the last command of a `;` list:
    /// `a; b &` is `a; (b &)`, not `(a; b) &`.
    fn background(self, second: Option<Self>) -> Self {
        match self {
            Self::Connection {
                connector: "semi",
                first,
                second: Some(last),
            } => Self::Connection {
                connector: "semi",
                first,
                second: Some(Box::new(last.background(second))),
            },
            other => Self::connect("background", other, second),
        }
    }

    fn render(&self) -> String {
        match self {
            Self::Leaf(text) => text.clone(),
            Self::Connection {
                connector,
                first,
                second,
            } => match second {
                Some(second) => format!("({connector} {} {})", first.render(), second.render()),
                None => format!("({connector} {})", first.render()),
            },
        }
    }
}

struct Printer<'a> {
    source: &'a str,
    fragments: &'a Fragments,
    printed: Printed,
}

impl Printer<'_> {
    /// Folds a list left to right, as bash's grammar does: `&&` and `||` bind tighter than `;`
    /// and `&`, and a newline inside a compound command is a `;`.
    fn list(&mut self, list: &CompoundList) -> Tree {
        let mut tree: Option<Tree> = None;
        let mut pending = SeparatorOperator::Sequence;
        for item in &list.0 {
            let next = self.and_or(&item.0);
            tree = Some(match tree {
                None => next,
                Some(tree) => match pending {
                    SeparatorOperator::Async => tree.background(Some(next)),
                    SeparatorOperator::Sequence => Tree::connect("semi", tree, Some(next)),
                },
            });
            pending = item.1.clone();
        }
        match (tree, pending) {
            (Some(tree), SeparatorOperator::Async) => tree.background(None),
            (Some(tree), SeparatorOperator::Sequence) => tree,
            (None, _) => Tree::Leaf(String::new()),
        }
    }

    fn and_or(&mut self, list: &AndOrList) -> Tree {
        let mut tree = Tree::Leaf(self.pipeline(&list.first));
        for next in &list.additional {
            let (connector, pipeline) = match next {
                AndOr::And(pipeline) => ("and", pipeline),
                AndOr::Or(pipeline) => ("or", pipeline),
            };
            tree = Tree::connect(connector, tree, Some(Tree::Leaf(self.pipeline(pipeline))));
        }
        tree
    }

    /// Prints a pipeline right-nested, as bash-oracle does: `(pipe a (pipe b c))`.
    fn pipeline(&mut self, pipeline: &Pipeline) -> String {
        let commands: Vec<String> = pipeline.seq.iter().map(|c| self.command(c)).collect();
        let mut text = commands
            .iter()
            .rev()
            .cloned()
            .reduce(|nested, command| format!("(pipe {command} {nested})"))
            // A lone `!` or `time` negates or times an empty command.
            .unwrap_or_else(|| String::from("(command)"));
        if let Some(timed) = &pipeline.timed {
            let flag = if timed.is_posix_output() { " -p" } else { "" };
            text = format!("(time{flag} {text})");
        }
        if pipeline.bang {
            text = format!("(negation {text})");
        }
        text
    }

    fn command(&mut self, command: &Command) -> String {
        match command {
            Command::Simple(simple) => {
                if hellnah_engine::misread(simple, self.source).is_some() {
                    self.printed.misread = true;
                }
                // bash prints the words first, then every redirection in source order.
                let mut words = Vec::new();
                let mut redirects = Vec::new();
                for item in simple.prefix.iter().flat_map(|prefix| &prefix.0) {
                    self.item(item, &mut words, &mut redirects);
                }
                if let Some(name) = &simple.word_or_name {
                    words.push(self.word(name));
                }
                for item in simple.suffix.iter().flat_map(|suffix| &suffix.0) {
                    self.item(item, &mut words, &mut redirects);
                }
                let mut text = String::from("(command");
                for part in words.iter().chain(&redirects) {
                    text.push(' ');
                    text.push_str(part);
                }
                text.push(')');
                text
            }
            Command::Compound(compound, redirects) => {
                let mut text = self.compound(compound);
                self.push_redirects(redirects.as_ref(), &mut text);
                text
            }
            Command::Function(function) => {
                let mut text = format!(r#"(function "{}" "#, function.fname.value);
                text.push_str(&self.compound(&function.body.0));
                self.push_redirects(function.body.1.as_ref(), &mut text);
                text.push(')');
                text
            }
        }
    }

    fn item(
        &mut self,
        item: &CommandPrefixOrSuffixItem,
        words: &mut Vec<String>,
        redirects: &mut Vec<String>,
    ) {
        match item {
            CommandPrefixOrSuffixItem::IoRedirect(redirect) => {
                redirects.push(self.redirect(redirect));
            }
            CommandPrefixOrSuffixItem::Word(word)
            | CommandPrefixOrSuffixItem::AssignmentWord(_, word) => words.push(self.word(word)),
            CommandPrefixOrSuffixItem::ProcessSubstitution(kind, subshell) => {
                let text = self.process_substitution(kind, subshell);
                words.push(format!(r#"(word "{}")"#, escape(&text)));
            }
        }
    }

    fn push_redirects(&mut self, redirects: Option<&RedirectList>, text: &mut String) {
        for redirect in redirects.iter().flat_map(|list| &list.0) {
            text.push(' ');
            text.push_str(&self.redirect(redirect));
        }
    }

    fn compound(&mut self, compound: &CompoundCommand) -> String {
        match compound {
            CompoundCommand::BraceGroup(group) => {
                format!("(brace-group {})", self.list(&group.list).render())
            }
            CompoundCommand::Subshell(subshell) => {
                format!("(subshell {})", self.list(&subshell.list).render())
            }
            CompoundCommand::ForClause(clause) => {
                let mut text = format!(r#"(for (word "{}") (in"#, clause.variable_name);
                match &clause.values {
                    // `for a; do` loops over the positional parameters.
                    None => text.push_str(r#" (word "\"$@\"")"#),
                    Some(values) => {
                        for value in values {
                            text.push(' ');
                            text.push_str(&self.word(value));
                        }
                    }
                }
                text.push_str(") ");
                text.push_str(&self.list(&clause.body.list).render());
                text.push(')');
                text
            }
            CompoundCommand::ArithmeticForClause(clause) => {
                // bash reads an empty part of `for ((;;))` as `1`.
                let mut part = |expr: &Option<brush_parser::ast::UnexpandedArithmeticExpr>| {
                    let text = expr.as_ref().map_or("", |expr| expr.value.trim());
                    escape(&self.arithmetic_text(if text.is_empty() { "1" } else { text }))
                };
                let init = part(&clause.initializer);
                let test = part(&clause.condition);
                let step = part(&clause.updater);
                format!(
                    r#"(arith-for (init (word "{init}")) (test (word "{test}")) (step (word "{step}")) {})"#,
                    self.list(&clause.body.list).render()
                )
            }
            CompoundCommand::CaseClause(clause) => {
                let mut parts = vec![self.word(&clause.value)];
                for item in &clause.cases {
                    let patterns: Vec<String> =
                        item.patterns.iter().map(|p| self.word(p)).collect();
                    let body = item
                        .cmd
                        .as_ref()
                        .map_or_else(|| String::from("()"), |body| self.list(body).render());
                    parts.push(format!("(pattern ({}) {body})", patterns.join(" ")));
                }
                format!("(case {})", parts.join(" "))
            }
            CompoundCommand::IfClause(clause) => self.if_clause(
                &clause.condition,
                &clause.then,
                clause.elses.as_deref().unwrap_or_default(),
            ),
            CompoundCommand::WhileClause(clause) | CompoundCommand::UntilClause(clause) => {
                let keyword = if matches!(compound, CompoundCommand::WhileClause(_)) {
                    "while"
                } else {
                    "until"
                };
                format!(
                    "({keyword} {} {})",
                    self.list(&clause.0).render(),
                    self.list(&clause.1.list).render()
                )
            }
            CompoundCommand::Coprocess(coprocess) => {
                // An unnamed coprocess is named COPROC.
                let name = coprocess
                    .name
                    .as_ref()
                    .map_or("COPROC", |n| n.value.as_str());
                format!(r#"(coproc "{name}" {})"#, self.command(&coprocess.body))
            }
            CompoundCommand::Arithmetic(arithmetic) => {
                // brush trims the expression, and bash keeps the text between the parentheses,
                // without line continuations.
                let expression = self
                    .span_text(&arithmetic.loc)
                    .strip_prefix("((")
                    .and_then(|text| text.strip_suffix("))"))
                    .unwrap_or(&arithmetic.expr.value)
                    .replace("\\\n", "");
                let expression = self.arithmetic_text(&expression);
                format!(r#"(arith (word "{}"))"#, escape(&expression))
            }
            CompoundCommand::ExtendedTest(test) => format!("(cond {})", self.test(&test.expr)),
        }
    }

    /// Prints `elif` as an `if` nested in the `else` branch, which is how bash stores it.
    fn if_clause(
        &mut self,
        condition: &CompoundList,
        then: &CompoundList,
        elses: &[ElseClause],
    ) -> String {
        let mut text = format!(
            "(if {} {}",
            self.list(condition).render(),
            self.list(then).render()
        );
        if let Some((first, rest)) = elses.split_first() {
            text.push(' ');
            match &first.condition {
                Some(condition) => text.push_str(&self.if_clause(condition, &first.body, rest)),
                None => text.push_str(&self.list(&first.body).render()),
            }
        }
        text.push(')');
        text
    }

    fn test(&mut self, expr: &ExtendedTestExpr) -> String {
        match expr {
            ExtendedTestExpr::And(..) => self.chain("cond-and", expr),
            ExtendedTestExpr::Or(..) => self.chain("cond-or", expr),
            // bash-oracle drops `!` from its output.
            ExtendedTestExpr::Not(inner) => self.test(inner),
            ExtendedTestExpr::Parenthesized(inner) => format!("(cond-expr {})", self.test(inner)),
            ExtendedTestExpr::UnaryTest(predicate, operand) => {
                format!(r#"(cond-unary "{predicate}" {})"#, self.cond_term(operand))
            }
            ExtendedTestExpr::BinaryTest(predicate, left, right) => format!(
                r#"(cond-binary "{predicate}" {} {})"#,
                self.cond_term(left),
                self.cond_term(right)
            ),
        }
    }

    /// Prints a chain of `&&` or of `||` right-nested, as bash-oracle does.
    ///
    /// brush nests the chain to the left; either way reads the same, because both operators
    /// are associative.
    fn chain(&mut self, kind: &str, expr: &ExtendedTestExpr) -> String {
        let mut operands = Vec::new();
        let mut rest = expr;
        while let ("cond-and", ExtendedTestExpr::And(left, right))
        | ("cond-or", ExtendedTestExpr::Or(left, right)) = (kind, rest)
        {
            operands.push(right.as_ref());
            rest = left;
        }
        operands.push(rest);
        operands
            .into_iter()
            .map(|operand| self.test(operand))
            .reduce(|nested, operand| format!("({kind} {operand} {nested})"))
            .unwrap_or_default()
    }

    fn cond_term(&mut self, word: &Word) -> String {
        format!(r#"(cond-term "{}")"#, self.word_text(&word.value))
    }

    fn redirect(&mut self, redirect: &IoRedirect) -> String {
        match redirect {
            IoRedirect::File(_, kind, target) => {
                let operator = match kind {
                    IoFileRedirectKind::Read => "<",
                    IoFileRedirectKind::Write => ">",
                    IoFileRedirectKind::Append => ">>",
                    IoFileRedirectKind::ReadAndWrite => "<>",
                    IoFileRedirectKind::Clobber => ">|",
                    IoFileRedirectKind::DuplicateInput => "<&",
                    IoFileRedirectKind::DuplicateOutput => ">&",
                };
                match target {
                    IoFileRedirectTarget::Fd(fd) => format!(r#"(redirect "{operator}" {fd})"#),
                    // bash-oracle prints both `<&-` and `>&-` this way.
                    IoFileRedirectTarget::Duplicate(word) if word.value == "-" => {
                        String::from(r#"(redirect ">&-" 0)"#)
                    }
                    // bash prints a file descriptor bare.
                    IoFileRedirectTarget::Duplicate(word)
                        if !word.value.is_empty()
                            && word.value.chars().all(|c| c.is_ascii_digit()) =>
                    {
                        format!(r#"(redirect "{operator}" {})"#, word.value)
                    }
                    IoFileRedirectTarget::Filename(word)
                    | IoFileRedirectTarget::Duplicate(word) => {
                        format!(
                            r#"(redirect "{operator}" "{}")"#,
                            self.word_text(&word.value)
                        )
                    }
                    IoFileRedirectTarget::ProcessSubstitution(kind, subshell) => format!(
                        r#"(redirect "{operator}" "{}")"#,
                        self.process_substitution(kind, subshell)
                    ),
                }
            }
            IoRedirect::HereDocument(_, here_document) => {
                let operator = if here_document.remove_tabs {
                    "<<-"
                } else {
                    "<<"
                };
                format!(r#"(redirect "{operator}" "{}")"#, here_document.doc.value)
            }
            IoRedirect::HereString(_, word) => {
                format!(r#"(redirect "<<<" "{}")"#, self.word_text(&word.value))
            }
            IoRedirect::OutputAndError(word, append) => {
                let operator = if *append { "&>>" } else { "&>" };
                format!(
                    r#"(redirect "{operator}" "{}")"#,
                    self.word_text(&word.value)
                )
            }
        }
    }

    /// Prints a word in a word position, where bash-oracle escapes quotes, backslashes, tabs
    /// and newlines.
    fn word(&mut self, word: &Word) -> String {
        format!(r#"(word "{}")"#, escape(&self.word_text(&word.value)))
    }

    /// Returns a word's text as bash-oracle prints it, before escaping.
    fn word_text(&mut self, text: &str) -> String {
        if let Ok(pieces) = word::parse(text, &parser_options()) {
            self.pieces_text(text, &pieces)
        } else {
            self.printed.word_error = true;
            format!("\u{1}word-error:{text}")
        }
    }

    fn pieces_text(&mut self, text: &str, pieces: &[WordPieceWithSource]) -> String {
        let mut out = String::new();
        for piece in pieces {
            let source = text
                .get(piece.start_index..piece.end_index)
                .unwrap_or_default();
            match &piece.piece {
                WordPiece::CommandSubstitution(body) => {
                    self.printed.bodies.insert(body.clone());
                    out.push_str(&self.fragment(&format!("$({body})")));
                }
                WordPiece::BackquotedCommandSubstitution(body) => {
                    self.printed.bodies.insert(body.clone());
                    out.push_str(source);
                }
                WordPiece::AnsiCQuotedText(_) => out.push_str(&self.fragment(source)),
                WordPiece::DoubleQuotedSequence(inner)
                | WordPiece::GettextDoubleQuotedSequence(inner) => {
                    out.push('"');
                    out.push_str(&self.pieces_text(text, inner));
                    out.push('"');
                }
                WordPiece::ArithmeticExpression(_) => {
                    let inner = source
                        .strip_prefix("$((")
                        .and_then(|inner| inner.strip_suffix("))"));
                    match inner {
                        Some(inner) => {
                            let inner = self.arithmetic_text(inner);
                            out.push_str("$((");
                            out.push_str(&inner);
                            out.push_str("))");
                        }
                        None => out.push_str(source),
                    }
                }
                WordPiece::ParameterExpansion(_) if needs_reprint(source) => {
                    self.operand_bodies(source);
                    out.push_str(&self.fragment(source));
                }
                _ => out.push_str(source),
            }
        }
        out
    }

    /// Returns arithmetic text as bash-oracle prints it: bash reprints the command
    /// substitutions inside it, as it does in a word.
    fn arithmetic_text(&mut self, expression: &str) -> String {
        match word::parse(expression, &parser_options()) {
            Ok(pieces) => self.pieces_text(expression, &pieces),
            Err(_) => expression.to_owned(),
        }
    }

    /// Collects the command substitutions in a parameter expansion's operands, which brush
    /// keeps as text and the walk parses again.
    fn operand_bodies(&mut self, expansion: &str) {
        fn collect(pieces: &[WordPieceWithSource], bodies: &mut BTreeSet<String>) {
            for piece in pieces {
                match &piece.piece {
                    WordPiece::CommandSubstitution(body)
                    | WordPiece::BackquotedCommandSubstitution(body) => {
                        bodies.insert(body.clone());
                    }
                    WordPiece::DoubleQuotedSequence(inner)
                    | WordPiece::GettextDoubleQuotedSequence(inner) => collect(inner, bodies),
                    _ => {}
                }
            }
        }
        let operands = expansion
            .strip_prefix("${")
            .and_then(|inner| inner.strip_suffix('}'))
            .unwrap_or_default();
        if let Ok(pieces) = word::parse(operands, &parser_options()) {
            collect(&pieces, &mut self.printed.bodies);
        }
    }

    /// Prints a process substitution from its source text, which bash reprints.
    fn process_substitution(
        &mut self,
        kind: &ProcessSubstitutionKind,
        subshell: &SubshellCommand,
    ) -> String {
        // The subshell's span starts at its parenthesis, after the `<` or `>`.
        let direction = match kind {
            ProcessSubstitutionKind::Read => '<',
            ProcessSubstitutionKind::Write => '>',
        };
        let fragment = format!("{direction}{}", self.span_text(&subshell.loc));
        // bash's reprint replaces the body, but walking brush's reading of it still collects
        // the substitutions and words inside, which decide what the walk treats as unknown.
        self.list(&subshell.list);
        self.fragment(&fragment)
    }

    fn span_text(&self, span: &SourceSpan) -> &str {
        self.source
            .get(span.start.byte_offset..span.end.byte_offset)
            .unwrap_or_default()
    }

    fn fragment(&mut self, fragment: &str) -> String {
        self.printed.fragments.insert(fragment.to_owned());
        match self.fragments.get(fragment) {
            Some(Some(text)) => text.clone(),
            Some(None) => format!("\u{1}rejected:{fragment}"),
            None => format!("\u{1}missing:{fragment}"),
        }
    }
}

/// Whether bash rewrites text inside a parameter expansion when it prints it.
fn needs_reprint(source: &str) -> bool {
    ["$(", "$'", r#"$""#, "<(", ">("]
        .iter()
        .any(|marker| source.contains(marker))
}

/// Escapes text the way bash-oracle does inside a word.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '"' => out.push_str(r#"\""#),
            '\\' => out.push_str(r"\\"),
            '\n' => out.push_str(r"\n"),
            '\t' => out.push_str(r"\t"),
            _ => out.push(c),
        }
    }
    out
}
