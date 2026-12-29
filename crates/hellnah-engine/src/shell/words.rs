//! Word expansion: quoting, parameters, substitutions, brace expansion, splitting and globbing.
//!
//! brush splits a word into typed pieces but keeps substitutions and parameter operands as
//! text, so this layer parses them again and walks the code they run.
//! A word whose text cannot be established becomes an unknown argument, never a guess.

use brush_parser::word::{
    BraceExpressionMember, BraceExpressionOrText, Parameter, ParameterExpr, ParameterTestType,
    ParameterTransformOp, SpecialParameter, TildeExpr, WordPiece, WordPieceWithSource,
};

use super::command::product;
use super::misread::is_name;
use super::parse;
use super::state::{State, Value};
use super::walk::Walker;
use crate::execution::{Arg, Content, Stream};
use crate::fs::{GlobComponent, GlobExpansion};
use crate::path::{AbsPath, Place};
use crate::pattern::Glob;
use crate::request::Dialect;

/// How many alternatives a word may expand to, from brace expansion or `${x:-y}` forks.
const MAX_ALTERNATIVES: usize = 64;

/// The characters that start a modifier in zsh after `$name:`, as in `$name:h`.
const ZSH_MODIFIERS: &[char] = &[
    '&', 'a', 'A', 'c', 'e', 'f', 'F', 'g', 'h', 'l', 'P', 'q', 'Q', 'r', 's', 't', 'u', 'w', 'W',
];

/// How an expanded word is used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    /// An argument: split on `IFS` and globbed.
    Fields,
    /// An argument after zsh's `noglob`: split but not globbed.
    FieldsWithoutGlob,
    /// One word, such as an assignment value or a redirection target.
    Single,
    /// One word of the form `NAME=value`, an argument of a builtin that assigns it.
    Assignment,
}

impl Mode {
    /// Returns whether the word stays one word, whatever it expands to.
    const fn is_one_word(self) -> bool {
        matches!(self, Self::Single | Self::Assignment)
    }
}

/// A part of a word after expansion, before it is split into fields.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Chunk {
    /// Source text or a quoted value; unquoted source text may glob.
    Text { text: String, quoted: bool },
    /// The value of an unquoted expansion, which bash splits on `IFS` and globs.
    Expanded(String),
    /// A value of which this is known; edits, which hold spaces, are always quoted.
    Holds { content: Content, quoted: bool },
    /// A value that is unknown; `stays` when it can neither split nor vanish, as a quoted
    /// scalar expansion such as `"$x"` or `"$(cmd)"`.
    Unknown { stays: bool },
}

/// An unknown value that may split into several words or vanish.
const UNKNOWN: Chunk = Chunk::Unknown { stays: false };

/// Returns the `NAME=` or `NAME+=` of a word of that form whose value starts with a tilde.
fn name_before_tilde(text: &str) -> Option<&str> {
    let (name, _) = text.split_once("=~")?;
    is_name(name.strip_suffix('+').unwrap_or(name))
        .then(|| text.get(..=name.len()))
        .flatten()
}

/// Returns whether text holds bash 5.3's `${ cmd; }` or `${| cmd; }`, which brush reads as
/// literal text although it runs code.
fn has_function_substitution(text: &str) -> bool {
    text.match_indices("${").any(|(index, _)| {
        text.get(index + 2..)
            .and_then(|rest| rest.chars().next())
            .is_some_and(|next| next.is_whitespace() || next == '|')
    })
}

impl Walker<'_, '_> {
    /// Expands a word into its alternatives, each a list of arguments.
    pub(crate) fn expand(&mut self, state: &mut State, text: &str, mode: Mode) -> Vec<Vec<Arg>> {
        if has_function_substitution(text) {
            self.opaque_here(state, "a ${ cmd; } substitution, which bash 5.3 runs");
            return vec![vec![Arg::unknown()]];
        }
        // dash keeps braces as text, but `sh` may be bash, which expands them.
        let words = if mode.is_one_word() {
            Some(vec![text.to_owned()])
        } else {
            self.brace_words(text)
        };
        let Some(words) = words else {
            return self.unlisted(state, text, mode);
        };
        let mut result: Vec<Vec<Arg>> = vec![Vec::new()];
        for word in words {
            let alternatives = self.expand_one(state, &word, mode);
            let mut next = Vec::new();
            for prefix in &result {
                for alternative in &alternatives {
                    let mut combined = prefix.clone();
                    combined.extend(alternative.iter().cloned());
                    next.push(combined);
                }
            }
            if next.len() > MAX_ALTERNATIVES {
                return self.unlisted(state, text, mode);
            }
            result = next;
        }
        result
    }

    /// Returns an unknown argument for a word whose alternatives cannot be listed, after walking
    /// what it runs: brace expansion only repeats a substitution, so reading the word once as
    /// written walks each.
    fn unlisted(&mut self, state: &mut State, text: &str, mode: Mode) -> Vec<Vec<Arg>> {
        self.expand_one(state, text, mode);
        vec![vec![Arg::unknown()]]
    }

    /// Returns the words brace expansion makes of a word, or `None` when there are too many
    /// or brush cannot read its braces.
    fn brace_words(&self, text: &str) -> Option<Vec<String>> {
        brace_texts(&parse::braces(text, &self.dialect)?)
    }

    fn expand_one(&mut self, state: &mut State, text: &str, mode: Mode) -> Vec<Vec<Arg>> {
        // zsh expands `=cmd` to the path of a command, which is not established here.
        if self.dialect == Dialect::Zsh && text.starts_with('=') && text.len() > 1 {
            return vec![vec![Arg::unknown()]];
        }
        // brush reads a tilde only at the start of the text it gets, so a value that starts with
        // one is read apart from its name.
        // bash expands it in every word of this form, and the other shells where it is assigned.
        let assigns = match mode {
            Mode::Assignment => true,
            Mode::Fields | Mode::FieldsWithoutGlob => self.dialect == Dialect::Bash,
            Mode::Single => false,
        };
        let name_length = assigns
            .then_some(text)
            .and_then(name_before_tilde)
            .map_or(0, str::len);
        let (name, value) = text.split_at(name_length);
        let (Some(mut pieces), Some(rest)) = (
            parse::word(name, &self.dialect),
            parse::word(value, &self.dialect),
        ) else {
            self.opaque_here(state, "a word brush cannot read");
            return vec![vec![Arg::unknown()]];
        };
        pieces.extend(rest);
        if mode != Mode::Single
            && let Some(quoted) = is_all_parameters(&pieces)
            && let Some(values) = state.parameters.all()
        {
            // Each parameter makes words of its own, and none makes no word.
            let words = values
                .iter()
                .map(|value| self.fields(state, &[value_chunk_in(value, quoted, true)], mode))
                .collect();
            return product(words).unwrap_or_else(|| vec![vec![Arg::unknown()]]);
        }
        self.pieces(state, &pieces, false)
            .into_iter()
            .flat_map(|chunks| self.fields(state, &chunks, mode))
            .collect()
    }

    /// Expands pieces into their alternatives, each a list of chunks.
    fn pieces(
        &mut self,
        state: &mut State,
        pieces: &[WordPieceWithSource],
        quoted: bool,
    ) -> Vec<Vec<Chunk>> {
        let mut result: Vec<Vec<Chunk>> = vec![Vec::new()];
        let mut previous: Option<&WordPieceWithSource> = None;
        for piece in pieces {
            // The piece before a misread one was misread too, as zsh's `$PWD:h` changes the
            // value of `$PWD`, so nothing of the word so far holds.
            if self.misread_after(previous, piece) {
                result = vec![vec![UNKNOWN]];
                previous = Some(piece);
                continue;
            }
            let mut alternatives = self.piece(state, &piece.piece, quoted);
            previous = Some(piece);
            if result.len().saturating_mul(alternatives.len()) > MAX_ALTERNATIVES {
                alternatives = vec![vec![UNKNOWN]];
            }
            let mut next = Vec::new();
            for prefix in &result {
                for alternative in &alternatives {
                    let mut combined = prefix.clone();
                    combined.extend(alternative.iter().cloned());
                    next.push(combined);
                }
            }
            result = next;
        }
        result
    }

    /// Returns whether text after a piece belongs to an expansion brush did not read.
    ///
    /// brush leaves a `$` it cannot expand as text, as zsh's `${(f)x}` and bash's bad
    /// substitutions, and reads zsh's `$x[1]` and `$x:h` as a parameter and text, while zsh
    /// takes a subscript or modifier. A `:` before any other character is text in zsh too, as in
    /// `$rev:$file` and `$rev:README.md`.
    fn misread_after(
        &self,
        previous: Option<&WordPieceWithSource>,
        piece: &WordPieceWithSource,
    ) -> bool {
        let (Some(previous), WordPiece::Text(text)) = (previous, &piece.piece) else {
            return false;
        };
        match &previous.piece {
            WordPiece::Text(before) => before.ends_with('$') && text.starts_with('{'),
            WordPiece::ParameterExpansion(ParameterExpr::Parameter { parameter, .. }) => {
                let name = match parameter {
                    Parameter::Named(name) => name.len(),
                    _ => 1,
                };
                let unbraced = previous.end_index.saturating_sub(previous.start_index) <= name + 1;
                let suffix = text.starts_with('[')
                    || text
                        .strip_prefix(':')
                        .is_some_and(|rest| rest.starts_with(ZSH_MODIFIERS));
                self.dialect == Dialect::Zsh && unbraced && suffix
            }
            _ => false,
        }
    }

    fn piece(&mut self, state: &mut State, piece: &WordPiece, quoted: bool) -> Vec<Vec<Chunk>> {
        let text = |text: &str| {
            vec![vec![Chunk::Text {
                text: text.to_owned(),
                quoted,
            }]]
        };
        match piece {
            WordPiece::Text(value) => text(value),
            // `$'…'` escapes are not decoded here.
            WordPiece::AnsiCQuotedText(value) if value.contains('\\') => vec![vec![UNKNOWN]],
            WordPiece::SingleQuotedText(value) | WordPiece::AnsiCQuotedText(value) => {
                vec![vec![Chunk::Text {
                    text: value.clone(),
                    quoted: true,
                }]]
            }
            WordPiece::DoubleQuotedSequence(pieces) => {
                // An empty pair of quotes still makes a word.
                let mut alternatives = self.pieces(state, pieces, true);
                for alternative in &mut alternatives {
                    alternative.insert(
                        0,
                        Chunk::Text {
                            text: String::new(),
                            quoted: true,
                        },
                    );
                }
                alternatives
            }
            WordPiece::GettextDoubleQuotedSequence(pieces) => {
                self.pieces(state, pieces, true);
                vec![vec![UNKNOWN]]
            }
            WordPiece::TildeExpansion(tilde) => {
                let value = match tilde {
                    // Without `HOME`, a shell takes the home directory of the account.
                    TildeExpr::Home => match self.var(state, "HOME") {
                        Value::Unset => (self.context.home())
                            .map_or(Value::Unknown, |home| Value::Literal(home.to_owned())),
                        home => home,
                    },
                    TildeExpr::WorkingDir => self.var(state, "PWD"),
                    TildeExpr::UserHome(_)
                    | TildeExpr::OldWorkingDir
                    | TildeExpr::NthDirFromTopOfDirStack { .. }
                    | TildeExpr::NthDirFromBottomOfDirStack { .. } => Value::Unknown,
                };
                vec![vec![value_chunk_in(&value, true, true)]]
            }
            WordPiece::ParameterExpansion(expression) => self.parameter(state, expression, quoted),
            // brush unescapes a backquoted body only partly, leaving `\"` in double quotes.
            WordPiece::BackquotedCommandSubstitution(body) if body.contains('\\') => {
                self.opaque_here(state, "a backquoted substitution with escapes");
                vec![vec![UNKNOWN]]
            }
            WordPiece::CommandSubstitution(body)
            | WordPiece::BackquotedCommandSubstitution(body) => {
                let stdout = self.substitute(state, body);
                vec![vec![match stdout {
                    Stream::Literal(output) => {
                        let output = output.trim_end_matches('\n').to_owned();
                        if quoted {
                            Chunk::Text {
                                text: output,
                                quoted: true,
                            }
                        } else {
                            Chunk::Expanded(output)
                        }
                    }
                    // Quoted, the output is one word, whatever it is.
                    Stream::Unknown | Stream::Produced => Chunk::Unknown { stays: quoted },
                    Stream::Holds(content) => holds(content, quoted),
                }]]
            }
            WordPiece::EscapeSequence(sequence) => {
                let escaped = sequence.strip_prefix('\\').unwrap_or(sequence);
                // In double quotes only a few characters are escaped; the backslash stays before
                // any other.
                let value = match escaped {
                    "\n" => String::new(),
                    _ if !quoted || matches!(escaped, "$" | "`" | r#"""# | r"\") => {
                        escaped.to_owned()
                    }
                    _ => sequence.clone(),
                };
                vec![vec![Chunk::Text {
                    text: value,
                    quoted: true,
                }]]
            }
            WordPiece::ArithmeticExpression(expression) => {
                self.arithmetic(state, &expression.value);
                vec![vec![Chunk::Holds {
                    content: Content::Number,
                    quoted,
                }]]
            }
        }
    }

    /// Runs a command substitution in a subshell and returns its output.
    ///
    /// bash runs it with errexit off unless `inherit_errexit` is on, which the walk takes as
    /// off; zsh and POSIX sh, bash's POSIX mode included, keep errexit.
    fn substitute(&mut self, state: &mut State, body: &str) -> Stream {
        let dialect = self.dialect.clone();
        let mut subshell = state.clone();
        subshell.errexit &= dialect != Dialect::Bash;
        let ran = self.run_code(body, &dialect, subshell, &Stream::Unknown);
        for changes in ran.outcomes.changes() {
            state.changes.merge(changes);
        }
        ran.stdout
    }

    /// Expands a parameter expansion.
    ///
    /// The parameter is evaluated first, as bash does to choose a branch, subscript included.
    /// Only `$x`, `${x}` and `${x-w}`, `${x:-w}`, `${x+w}` and `${x:+w}` with a plain-text
    /// operand, and `${x?w}` and `${x:?w}`, are followed exactly.
    /// `${x=w}` and `${x:=w}` may assign, so they make the word and the variable unknown.
    /// Every other form is an unknown word, and an operand that is not plain text is walked
    /// once as code that may run, leaving what it changes unknown.
    #[expect(
        clippy::too_many_lines,
        reason = "one exhaustive match over brush's parameter operators reads as a single table"
    )]
    fn parameter(
        &mut self,
        state: &mut State,
        expression: &ParameterExpr,
        quoted: bool,
    ) -> Vec<Vec<Chunk>> {
        let unknown = vec![vec![UNKNOWN]];
        // An operator on one value makes one value, which stays one word in quotes.
        let one_value = |clobbered: bool, parameter: &Parameter, indirect: bool| {
            vec![vec![Chunk::Unknown {
                stays: quoted && is_scalar(clobbered, parameter, indirect),
            }]]
        };
        match expression {
            ParameterExpr::Parameter {
                parameter,
                indirect,
            } => {
                let value = self.lookup(state, parameter, *indirect);
                vec![vec![value_chunk_in(
                    &value,
                    quoted,
                    is_scalar(state.clobbered(), parameter, *indirect),
                )]]
            }
            ParameterExpr::UseDefaultValues {
                parameter,
                indirect,
                test_type,
                default_value,
            } => {
                let value = self.lookup(state, parameter, *indirect);
                let word = default_value.as_deref().unwrap_or_default();
                if !is_plain_text(word) {
                    self.maybe_expand(state, word);
                    return unknown;
                }
                let (kept, uses_default) = branches(&value, test_type);
                let mut alternatives = Vec::new();
                if let Some(value) = kept {
                    alternatives.push(vec![value_chunk_in(
                        &value,
                        quoted,
                        is_scalar(state.clobbered(), parameter, *indirect),
                    )]);
                }
                if uses_default {
                    alternatives.extend(self.embedded(state, word, quoted));
                }
                alternatives
            }
            ParameterExpr::UseAlternativeValue {
                parameter,
                indirect,
                test_type,
                alternative_value,
            } => {
                let value = self.lookup(state, parameter, *indirect);
                let word = alternative_value.as_deref().unwrap_or_default();
                if !is_plain_text(word) {
                    self.maybe_expand(state, word);
                    return unknown;
                }
                let (kept, uses_empty) = branches(&value, test_type);
                let mut alternatives = Vec::new();
                if kept.is_some() {
                    alternatives.extend(self.embedded(state, word, quoted));
                }
                if uses_empty {
                    alternatives.push(vec![value_chunk_in(&Value::Unset, quoted, true)]);
                }
                alternatives
            }
            // The message is expanded only before the shell exits, so the word is the value.
            ParameterExpr::IndicateErrorIfNullOrUnset {
                parameter,
                indirect,
                test_type,
                error_message,
            } => {
                let value = self.lookup(state, parameter, *indirect);
                let (kept, _) = branches(&value, test_type);
                let value = kept.unwrap_or(value);
                self.maybe_expand(state, error_message.as_deref().unwrap_or_default());
                vec![vec![value_chunk_in(
                    &value,
                    quoted,
                    is_scalar(state.clobbered(), parameter, *indirect),
                )]]
            }
            ParameterExpr::AssignDefaultValues {
                parameter,
                indirect,
                default_value,
                ..
            } => {
                self.lookup(state, parameter, *indirect);
                self.maybe_expand(state, default_value.as_deref().unwrap_or_default());
                match parameter {
                    Parameter::Named(name) if !indirect => state.set_var(name, Value::Unknown),
                    _ => self.opaque_here(state, "an assignment in a parameter expansion"),
                }
                unknown
            }
            ParameterExpr::ParameterLength {
                parameter,
                indirect,
            } => {
                self.lookup(state, parameter, *indirect);
                vec![vec![Chunk::Holds {
                    content: Content::Number,
                    quoted,
                }]]
            }
            ParameterExpr::RemoveSmallestSuffixPattern {
                parameter,
                indirect,
                pattern,
            }
            | ParameterExpr::RemoveLargestSuffixPattern {
                parameter,
                indirect,
                pattern,
            }
            | ParameterExpr::RemoveSmallestPrefixPattern {
                parameter,
                indirect,
                pattern,
            }
            | ParameterExpr::RemoveLargestPrefixPattern {
                parameter,
                indirect,
                pattern,
            }
            | ParameterExpr::UppercaseFirstChar {
                parameter,
                indirect,
                pattern,
            }
            | ParameterExpr::UppercasePattern {
                parameter,
                indirect,
                pattern,
            }
            | ParameterExpr::LowercaseFirstChar {
                parameter,
                indirect,
                pattern,
            }
            | ParameterExpr::LowercasePattern {
                parameter,
                indirect,
                pattern,
            } => {
                self.lookup(state, parameter, *indirect);
                self.maybe_expand(state, pattern.as_deref().unwrap_or_default());
                one_value(state.clobbered(), parameter, *indirect)
            }
            ParameterExpr::ReplaceSubstring {
                parameter,
                indirect,
                pattern,
                replacement,
                ..
            } => {
                self.lookup(state, parameter, *indirect);
                self.maybe_expand(state, pattern);
                self.maybe_expand(state, replacement.as_deref().unwrap_or_default());
                one_value(state.clobbered(), parameter, *indirect)
            }
            ParameterExpr::Substring {
                parameter,
                indirect,
                offset,
                length,
            } => {
                self.lookup(state, parameter, *indirect);
                for expression in [Some(offset), length.as_ref()].into_iter().flatten() {
                    self.perhaps(state, |walker, state| {
                        walker.arithmetic(state, &expression.value);
                    });
                }
                one_value(state.clobbered(), parameter, *indirect)
            }
            ParameterExpr::Transform {
                parameter,
                indirect,
                op,
            } => {
                self.lookup(state, parameter, *indirect);
                // `@P` expands the value as a prompt, which runs its substitutions.
                if matches!(op, ParameterTransformOp::PromptExpand) {
                    self.opaque_here(state, "a prompt expansion, which runs code in the value");
                }
                one_value(state.clobbered(), parameter, *indirect)
            }
            ParameterExpr::VariableNames { .. } | ParameterExpr::MemberKeys { .. } => unknown,
        }
    }

    /// Walks an operand the shell may or may not expand once, leaving what it changes unknown;
    /// plain text changes nothing.
    fn maybe_expand(&mut self, state: &mut State, text: &str) {
        if !is_plain_text(text) {
            self.perhaps(state, |walker, state| {
                walker.embedded(state, text, true);
            });
        }
    }

    /// Returns a parameter's value, evaluating what bash evaluates to find it: an array
    /// subscript, and for an indirect `${!x}` the subscript the value of `x` may name, which is
    /// opaque.
    fn lookup(&mut self, state: &mut State, parameter: &Parameter, indirect: bool) -> Value {
        let value = self.parameter_value(state, parameter);
        if !indirect {
            return value;
        }
        match value {
            Value::Literal(name) if !name.contains('[') => {}
            Value::Unset
            | Value::Holds(Content::Number | Content::Plain | Content::IdOrNothing) => {}
            Value::Literal(_) | Value::Holds(Content::Edits) | Value::Unknown => {
                self.opaque_here(state, "an indirect expansion that may evaluate a subscript");
            }
        }
        Value::Unknown
    }

    /// Expands the text inside a parameter operator, such as the default of `${x:-default}`.
    fn embedded(&mut self, state: &mut State, text: &str, quoted: bool) -> Vec<Vec<Chunk>> {
        if text.is_empty() {
            return vec![vec![Chunk::Text {
                text: String::new(),
                quoted,
            }]];
        }
        if let Some(pieces) = parse::word(text, &self.dialect) {
            self.pieces(state, &pieces, quoted)
        } else {
            self.opaque_here(state, "a parameter operand brush cannot read");
            vec![vec![UNKNOWN]]
        }
    }

    /// Returns a parameter's value; an array subscript is arithmetic and is walked as code.
    fn parameter_value(&mut self, state: &mut State, parameter: &Parameter) -> Value {
        match parameter {
            Parameter::Named(name) => self.var(state, name),
            Parameter::NamedWithIndex { index, .. } => {
                self.arithmetic(state, index);
                Value::Unknown
            }
            Parameter::NamedWithAllIndices { .. } => Value::Unknown,
            Parameter::Positional(position) => usize::try_from(*position)
                .map_or(Value::Unknown, |position| {
                    state.parameters.get(position).clone()
                }),
            Parameter::Special(special) => match special {
                SpecialParameter::PositionalParameterCount
                | SpecialParameter::LastExitStatus
                | SpecialParameter::ProcessId => Value::Holds(Content::Number),
                // `$!` is empty before the first background job.
                SpecialParameter::LastBackgroundProcessId
                | SpecialParameter::AllPositionalParameters { .. }
                | SpecialParameter::CurrentOptionFlags => Value::Unknown,
                SpecialParameter::ShellName => state.parameters.get(0).clone(),
            },
        }
    }

    /// Returns the text pieces expand to in double-quote context, or `None` when any part is
    /// unknown.
    pub(super) fn literal_text(
        &mut self,
        state: &mut State,
        pieces: &[WordPieceWithSource],
    ) -> Option<String> {
        let alternatives = self.pieces(state, pieces, true);
        match alternatives.as_slice() {
            [chunks] => literal_of(chunks),
            _ => None,
        }
    }

    /// Returns arithmetic text with its expansions done, where an integer value reads as `0`.
    pub(super) fn arithmetic_text(
        &mut self,
        state: &mut State,
        pieces: &[WordPieceWithSource],
    ) -> Option<String> {
        let alternatives = self.pieces(state, pieces, true);
        let [chunks] = alternatives.as_slice() else {
            return None;
        };
        let mut text = String::new();
        for chunk in chunks {
            match chunk {
                Chunk::Text { text: part, .. } | Chunk::Expanded(part) => text.push_str(part),
                Chunk::Holds {
                    content: Content::Number,
                    ..
                } => text.push('0'),
                Chunk::Holds { .. } | Chunk::Unknown { .. } => return None,
            }
        }
        Some(text)
    }

    /// Forms the arguments one alternative of a word makes, as alternatives of their own where
    /// globbing differs between the shells a dialect covers.
    ///
    /// No alternative at all means the command does not run, as in zsh when a glob matches
    /// nothing.
    fn fields(&self, state: &State, chunks: &[Chunk], mode: Mode) -> Vec<Vec<Arg>> {
        let splits = !mode.is_one_word() && self.dialect != Dialect::Zsh;
        let default_ifs = matches!(self.var(state, "IFS"), Value::Literal(ifs) if ifs == " \t\n");
        if chunks
            .iter()
            .any(|chunk| matches!(chunk, Chunk::Unknown { .. } | Chunk::Holds { .. }))
        {
            // The empty text a quote starts with is no part of the word.
            let filled: Vec<&Chunk> = chunks
                .iter()
                .filter(|chunk| !matches!(chunk, Chunk::Text { text, .. } if text.is_empty()))
                .collect();
            let prefix = known_prefix(chunks, splits);
            // What a value holds counts where the value ends the word and the known start is all
            // there is before it.
            let content = match filled.as_slice() {
                [start @ .., Chunk::Holds { content, .. }]
                    if start.is_empty() == prefix.is_empty()
                        && start.iter().all(|chunk| {
                            matches!(chunk, Chunk::Text { .. } | Chunk::Expanded(_))
                        }) =>
                {
                    Some(*content)
                }
                _ => None,
            };
            let mut alternatives = vec![vec![Arg::Unknown {
                prefix,
                one_word: mode.is_one_word() || stays_one_word(chunks, mode, splits, default_ifs),
                content,
            }]];
            if !mode.is_one_word() && may_vanish(chunks) {
                alternatives.push(Vec::new());
            }
            return alternatives;
        }
        if splits
            && !default_ifs
            && chunks
                .iter()
                .any(|chunk| matches!(chunk, Chunk::Expanded(_)))
        {
            return vec![vec![Arg::unknown()]];
        }
        // Each field is a list of characters marked as possible glob characters or not.
        let mut fields: Vec<Vec<(char, bool)>> = Vec::new();
        let mut current: Vec<(char, bool)> = Vec::new();
        let mut started = false;
        // zsh does not glob the result of an expansion.
        let expansion_globs = self.dialect != Dialect::Zsh;
        for chunk in chunks {
            match chunk {
                Chunk::Text { text, quoted } => {
                    started |= *quoted || !text.is_empty();
                    current.extend(text.chars().map(|character| (character, !quoted)));
                }
                Chunk::Expanded(value) if splits => {
                    for character in value.chars() {
                        if matches!(character, ' ' | '\t' | '\n') {
                            if started {
                                fields.push(std::mem::take(&mut current));
                                started = false;
                            }
                        } else {
                            current.push((character, expansion_globs));
                            started = true;
                        }
                    }
                }
                Chunk::Expanded(value) => {
                    started |= !value.is_empty();
                    current.extend(value.chars().map(|character| (character, expansion_globs)));
                }
                Chunk::Holds { .. } | Chunk::Unknown { .. } => {}
            }
        }
        if started {
            fields.push(current);
        }
        if mode.is_one_word() {
            let text: String = fields
                .into_iter()
                .flatten()
                .map(|(character, _)| character)
                .collect();
            return vec![vec![Arg::Literal(text)]];
        }
        let mut result: Vec<Vec<Arg>> = vec![Vec::new()];
        for field in fields {
            let alternatives = self.glob(state, &field, mode);
            let mut next = Vec::new();
            for prefix in &result {
                for alternative in &alternatives {
                    let mut combined = prefix.clone();
                    combined.extend(alternative.iter().cloned());
                    next.push(combined);
                }
            }
            if next.len() > MAX_ALTERNATIVES {
                return vec![vec![Arg::unknown()]];
            }
            result = next;
        }
        result
    }

    /// Expands a field's unquoted glob characters against the filesystem, into one
    /// alternative per way the dialect's shells may glob it.
    ///
    /// A pattern starting with `.` matches `.` and `..` under dash and bash before 5.2 but not
    /// under bash 5.2 or zsh.
    /// A pattern that matches nothing stays as it is, except under zsh, which then runs
    /// nothing.
    fn glob(&self, state: &State, field: &[(char, bool)], mode: Mode) -> Vec<Vec<Arg>> {
        let text: String = field.iter().map(|&(character, _)| character).collect();
        let active = field
            .iter()
            .any(|&(character, glob)| glob && matches!(character, '*' | '?' | '['));
        if !active || mode == Mode::FieldsWithoutGlob {
            return vec![vec![Arg::Literal(text)]];
        }
        // dash reads `[^a]` as a set holding `^`, bash and zsh as `[!a]`.
        let caret_negates = self.dialect != Dialect::Sh;
        // The empty name after a final slash is kept, as only directories match `*/`.
        let slash = text
            .ends_with('/')
            .then(|| Some(GlobComponent::Literal(String::new())));
        let components: Option<Vec<GlobComponent>> = field
            .split(|&(character, _)| character == '/')
            .filter(|component| !component.is_empty())
            .map(|component| {
                let glob = Glob::from_marked(component, caret_negates)?;
                Some(match glob.literal() {
                    Some(name) => GlobComponent::Literal(name),
                    None => GlobComponent::Pattern(glob),
                })
            })
            .chain(slash)
            .collect();
        // A `[` without a closing `]` is no wildcard, so a word such as the test command `[` is
        // the word itself, whatever the filesystem holds.
        // zsh refuses some of these words as a bad pattern and runs nothing, which this
        // reading over-reports.
        if let Some(components) = &components
            && components
                .iter()
                .all(|component| matches!(component, GlobComponent::Literal(_)))
        {
            return vec![vec![Arg::Literal(text)]];
        }
        // Code the walk could not analyze may have changed how the shell globs.
        if state.clobbered() {
            return vec![vec![Arg::unknown()]];
        }
        // zsh's `**/` globs recursively.
        if self.dialect == Dialect::Zsh && text.contains("**") {
            return vec![vec![Arg::unknown()]];
        }
        // A bracket expression the matcher cannot represent may match anything.
        let Some(components) = components else {
            return vec![vec![Arg::unknown()]];
        };
        let absolute = field
            .first()
            .is_some_and(|&(character, _)| character == '/');
        let (prefix, start) = if absolute {
            ("/", AbsPath::root())
        } else {
            match &state.cwd.physical {
                Place::Exact(cwd) => ("", cwd.clone()),
                Place::Below(_) | Place::Unknown => return vec![vec![Arg::unknown()]],
            }
        };
        let dot_readings: &[bool] = match self.dialect {
            Dialect::Sh => &[true],
            Dialect::Zsh => &[false],
            Dialect::Bash | Dialect::Unmodeled(_) => &[false, true],
        };
        let view = self.view(state);
        let mut alternatives: Vec<Vec<Arg>> = Vec::new();
        for &dots in dot_readings {
            let words = match view.expand_glob(prefix, &start, &components, dots) {
                GlobExpansion::Matches(words) => words.into_iter().map(Arg::Literal).collect(),
                GlobExpansion::NoMatch if self.dialect == Dialect::Zsh => continue,
                GlobExpansion::NoMatch => vec![Arg::Literal(text.clone())],
                GlobExpansion::Unknown => vec![Arg::unknown()],
            };
            if !alternatives.contains(&words) {
                alternatives.push(words);
            }
        }
        alternatives
    }
}

/// Returns whether expanding operand text runs nothing and assigns nothing, as text without
/// `$` or a backquote does.
fn is_plain_text(text: &str) -> bool {
    !text.contains(['$', '`'])
}

/// Returns the value `${x:-y}` and its kin go on with where they take the value's branch, `None`
/// where they never do, and whether they may take the operand's.
fn branches(value: &Value, test_type: &ParameterTestType) -> (Option<Value>, bool) {
    let or_null = matches!(test_type, ParameterTestType::UnsetOrNull);
    match value {
        Value::Unset => (None, true),
        Value::Literal(text) if or_null && text.is_empty() => (None, true),
        // Where there is nothing, the operand's branch is taken.
        Value::Holds(Content::IdOrNothing) if or_null => (Some(Value::Holds(Content::Plain)), true),
        Value::Literal(_)
        | Value::Holds(Content::Number | Content::Plain | Content::IdOrNothing) => {
            (Some(value.clone()), false)
        }
        Value::Holds(Content::Edits) | Value::Unknown => (Some(value.clone()), true),
    }
}

/// Returns the chunk a value makes in or out of double quotes, where an unknown value stays
/// one word only if it is `scalar`.
fn value_chunk_in(value: &Value, quoted: bool, scalar: bool) -> Chunk {
    match value {
        Value::Literal(text) if quoted => Chunk::Text {
            text: text.clone(),
            quoted: true,
        },
        Value::Literal(text) => Chunk::Expanded(text.clone()),
        Value::Unset if quoted => Chunk::Text {
            text: String::new(),
            quoted: true,
        },
        Value::Unset => Chunk::Expanded(String::new()),
        Value::Holds(content) => holds(*content, quoted),
        Value::Unknown => Chunk::Unknown {
            stays: quoted && scalar,
        },
    }
}

/// Returns the chunk a value makes of which `content` is known. Edits hold spaces, so they are
/// one word only in double quotes.
fn holds(content: Content, quoted: bool) -> Chunk {
    if content == Content::Edits && !quoted {
        UNKNOWN
    } else {
        Chunk::Holds { content, quoted }
    }
}

/// Returns whether double quotes are around `$@` where a word is that alone, and `None` for any
/// other word.
fn is_all_parameters(pieces: &[WordPieceWithSource]) -> Option<bool> {
    let [piece] = pieces else {
        return None;
    };
    match &piece.piece {
        WordPiece::DoubleQuotedSequence(quoted) => is_all_parameters(quoted).map(|_| true),
        WordPiece::ParameterExpansion(ParameterExpr::Parameter {
            parameter:
                Parameter::Special(SpecialParameter::AllPositionalParameters { concatenate: false }),
            indirect: false,
        }) => Some(false),
        _ => None,
    }
}

/// Returns whether a parameter expands to one value: not `$@`, `$*`, every element of an
/// array, or an indirect `${!x}`, whose value may name such an array, and nothing after code
/// the walk did not follow, which may have made a name a reference to an array.
const fn is_scalar(clobbered: bool, parameter: &Parameter, indirect: bool) -> bool {
    !clobbered
        && !indirect
        && !matches!(
            parameter,
            Parameter::NamedWithAllIndices { .. }
                | Parameter::Special(SpecialParameter::AllPositionalParameters { .. })
        )
}

/// Returns the text chunks make when all are known.
fn literal_of(chunks: &[Chunk]) -> Option<String> {
    let mut text = String::new();
    for chunk in chunks {
        match chunk {
            Chunk::Text { text: part, .. } | Chunk::Expanded(part) => text.push_str(part),
            Chunk::Holds { .. } | Chunk::Unknown { .. } => return None,
        }
    }
    Some(text)
}

/// Returns whether chunks with an unknown value make exactly one argument: every unknown value
/// stays in its word, and no other chunk can split or glob.
fn stays_one_word(chunks: &[Chunk], mode: Mode, splits: bool, default_ifs: bool) -> bool {
    let globs = mode == Mode::Fields;
    // A superset of the pattern characters of bash's extglob and zsh's extendedglob.
    let pattern = ['*', '?', '[', '(', '#', '^', '~', '<'];
    chunks.iter().all(|chunk| match chunk {
        Chunk::Unknown { stays, .. } => *stays,
        // Unless `IFS` is the default, it may hold a digit or a letter.
        Chunk::Holds { quoted, .. } => *quoted || default_ifs,
        Chunk::Text { quoted: true, .. } => true,
        Chunk::Text {
            text,
            quoted: false,
        } => !(globs && text.contains(pattern)),
        Chunk::Expanded(value) => {
            // Unless `IFS` is the default, it may hold any character the value has.
            let splits = splits && (!default_ifs || value.contains([' ', '\t', '\n']));
            !(splits || (globs && value.contains(pattern)))
        }
    })
}

/// Returns whether chunks may make no word at all, since nothing in them is quoted and all may be
/// empty.
fn may_vanish(chunks: &[Chunk]) -> bool {
    chunks.iter().all(|chunk| match chunk {
        Chunk::Holds { content, quoted } => *content == Content::IdOrNothing && !quoted,
        Chunk::Text { text, quoted } => text.is_empty() && !quoted,
        Chunk::Expanded(value) => value.is_empty(),
        // An unknown value that may vanish is no one word already.
        Chunk::Unknown { .. } => false,
    })
}

/// Returns the known text before the first unknown chunk, if it cannot split or glob.
fn known_prefix(chunks: &[Chunk], splits: bool) -> String {
    let mut prefix = String::new();
    for chunk in chunks {
        match chunk {
            Chunk::Text { text, quoted } => {
                if !quoted && text.contains(['*', '?', '[']) {
                    return String::new();
                }
                prefix.push_str(text);
            }
            Chunk::Expanded(value) => {
                if (splits && value.contains([' ', '\t', '\n'])) || value.contains(['*', '?', '['])
                {
                    return String::new();
                }
                prefix.push_str(value);
            }
            Chunk::Holds { .. } | Chunk::Unknown { .. } => break,
        }
    }
    prefix
}

/// Returns the words brace expansion makes, or `None` beyond [`MAX_ALTERNATIVES`].
fn brace_texts(pieces: &[BraceExpressionOrText]) -> Option<Vec<String>> {
    let mut words = vec![String::new()];
    for piece in pieces {
        let options: Vec<String> = match piece {
            BraceExpressionOrText::Text(text) => vec![text.clone()],
            BraceExpressionOrText::Expr(members) => {
                let mut options = Vec::new();
                for member in members {
                    options.extend(brace_member(member)?);
                    if options.len() > MAX_ALTERNATIVES {
                        return None;
                    }
                }
                options
            }
        };
        let mut next = Vec::new();
        for word in &words {
            for option in &options {
                next.push(format!("{word}{option}"));
            }
        }
        if next.len() > MAX_ALTERNATIVES {
            return None;
        }
        words = next;
    }
    Some(words)
}

fn brace_member(member: &BraceExpressionMember) -> Option<Vec<String>> {
    match member {
        BraceExpressionMember::Child(pieces) => brace_texts(pieces),
        BraceExpressionMember::NumberSequence {
            start,
            end,
            increment,
            zero_padded_width,
        } => {
            let step = increment.unsigned_abs().max(1);
            let count = start.abs_diff(*end) / step + 1;
            if count > MAX_ALTERNATIVES as u64 {
                return None;
            }
            let width = zero_padded_width.unwrap_or(0);
            let mut values = Vec::new();
            let mut value = i128::from(*start);
            let step = if start <= end {
                i128::from(step)
            } else {
                -i128::from(step)
            };
            for _ in 0..count {
                values.push(format!("{value:0width$}"));
                value += step;
            }
            Some(values)
        }
        BraceExpressionMember::CharSequence {
            start,
            end,
            increment,
        } => {
            let step = usize::try_from(increment.unsigned_abs().max(1)).ok()?;
            let (low, high) = if start <= end {
                (*start, *end)
            } else {
                (*end, *start)
            };
            let mut values: Vec<String> = (low..=high).step_by(step).map(String::from).collect();
            if start > end {
                values.reverse();
            }
            (values.len() <= MAX_ALTERNATIVES).then_some(values)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::has_function_substitution;

    /// bash 5.3's function substitutions are recognized in raw word text.
    #[test]
    fn finds_function_substitutions() {
        assert!(has_function_substitution("${ git push -f; }"));
        assert!(has_function_substitution("x${| REPLY=1; }"));
        assert!(!has_function_substitution("${HOME}/x"));
    }
}
