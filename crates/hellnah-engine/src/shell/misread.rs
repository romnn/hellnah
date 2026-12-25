//! Simple commands that brush-parser 0.5.0 reads differently from bash.
//!
//! The parser fuzzer found inputs where brush's tree names another program than bash runs.
//! Each check below recognizes one such shape from the tree and the source text, and the walk
//! treats the command as opaque rather than trusting the tree.

use brush_parser::ast;

use super::command::is_declaration;

/// Returns why the walk treats a simple command as opaque because brush-parser 0.5.0 may read
/// it differently from bash, or `None` when brush reads it as bash does.
///
/// This is the check the walk applies to every simple command, given the source text its
/// spans index; the parser fuzzer calls it to tell these commands from real disagreements.
#[must_use]
pub fn misread(command: &ast::SimpleCommand, source: &str) -> Option<&'static str> {
    let declaration = command
        .word_or_name
        .as_ref()
        .is_some_and(|word| is_declaration(&word.value));
    let prefix = command.prefix.iter().flat_map(|prefix| &prefix.0);
    let suffix = command.suffix.iter().flat_map(|suffix| &suffix.0);
    // Each word and process substitution with where it starts and ends in the source.
    let mut spans: Vec<(usize, usize, bool)> = Vec::new();
    // The command word comes first.
    let mut words: Vec<&ast::Word> = command.word_or_name.iter().collect();
    let prefix_length = prefix.clone().count();
    for (index, item) in prefix.chain(suffix).enumerate() {
        match item {
            ast::CommandPrefixOrSuffixItem::Word(word) => words.push(word),
            ast::CommandPrefixOrSuffixItem::AssignmentWord(assignment, word) => {
                words.push(word);
                let in_suffix = index >= prefix_length;
                if matches!(assignment.value, ast::AssignmentValue::Array(_))
                    && ((in_suffix && !declaration) || !followed_by_separator(source, word))
                {
                    return Some("an array assignment that bash reads as part of another word");
                }
            }
            ast::CommandPrefixOrSuffixItem::ProcessSubstitution(_, subshell) => {
                spans.push(substitution_span(subshell));
            }
            ast::CommandPrefixOrSuffixItem::IoRedirect(redirect) => {
                if let Some(span) = target_span(redirect) {
                    spans.push(span);
                }
            }
        }
    }
    for word in &words {
        if let Some(loc) = &word.loc {
            spans.push((loc.start.byte_offset, loc.end.byte_offset, false));
        }
        if is_named_descriptor(&word.value) && followed_by(source, word, &['<', '>']) {
            return Some("a {name} redirection, which brush reads as a word");
        }
    }
    spans.sort_unstable();
    let touching = spans.windows(2).any(|pair| match pair {
        [(_, end, left), (start, _, right)] => end == start && (*left || *right),
        _ => false,
    });
    if touching {
        return Some("a process substitution joined to a word, which bash reads as one word");
    }
    // bash reads the command word, and every word of a declaration, as a possible assignment.
    let candidates = if declaration { words.len() } else { 1 };
    if words
        .iter()
        .take(candidates)
        .any(|word| has_open_subscript(&word.value))
    {
        return Some("a subscript with spaces, which bash reads as one assignment");
    }
    None
}

/// Returns where a process substitution lies, from its `<` or `>` to its `)`.
fn substitution_span(subshell: &ast::SubshellCommand) -> (usize, usize, bool) {
    // The span starts at the parenthesis, after the `<` or `>`.
    let start = subshell.loc.start.byte_offset.saturating_sub(1);
    (start, subshell.loc.end.byte_offset, true)
}

/// Returns where a redirection's target lies, which bash joins to a process substitution
/// next to it as it joins any word.
fn target_span(redirect: &ast::IoRedirect) -> Option<(usize, usize, bool)> {
    let word = match redirect {
        ast::IoRedirect::File(
            _,
            _,
            ast::IoFileRedirectTarget::ProcessSubstitution(_, subshell),
        ) => {
            return Some(substitution_span(subshell));
        }
        ast::IoRedirect::File(
            _,
            _,
            ast::IoFileRedirectTarget::Filename(word) | ast::IoFileRedirectTarget::Duplicate(word),
        )
        | ast::IoRedirect::HereString(_, word)
        | ast::IoRedirect::OutputAndError(word, _) => word,
        ast::IoRedirect::File(_, _, ast::IoFileRedirectTarget::Fd(_))
        | ast::IoRedirect::HereDocument(..) => return None,
    };
    let loc = word.loc.as_ref()?;
    Some((loc.start.byte_offset, loc.end.byte_offset, false))
}

/// Returns whether a word is `{name}` or `{name[subscript]}`, the target of a named-descriptor
/// redirection.
fn is_named_descriptor(text: &str) -> bool {
    let Some(inner) = text
        .strip_prefix('{')
        .and_then(|rest| rest.strip_suffix('}'))
    else {
        return false;
    };
    let name = inner.split('[').next().unwrap_or_default();
    is_name(name) && (name.len() == inner.len() || inner.ends_with(']'))
}

/// Returns whether a word starts like `name[` with more `[` than `]`, so that bash would read
/// the following words into one subscripted assignment.
fn has_open_subscript(text: &str) -> bool {
    let Some((name, _)) = text.split_once('[') else {
        return false;
    };
    is_name(name) && text.matches('[').count() > text.matches(']').count()
}

/// Returns whether a text is a name a variable may have.
pub(super) fn is_name(text: &str) -> bool {
    let mut characters = text.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
}

/// Returns whether the source right after a word is one of `characters`.
fn followed_by(source: &str, word: &ast::Word, characters: &[char]) -> bool {
    next_character(source, word).is_some_and(|next| characters.contains(&next))
}

/// Returns whether a word ends where a new word may start: at the end, a blank or an operator.
fn followed_by_separator(source: &str, word: &ast::Word) -> bool {
    next_character(source, word).is_none_or(|next| {
        next.is_whitespace() || matches!(next, ';' | '&' | '|' | ')' | '<' | '>')
    })
}

fn next_character(source: &str, word: &ast::Word) -> Option<char> {
    let end = word.loc.as_ref()?.end.byte_offset;
    source.get(end..)?.chars().next()
}

#[cfg(test)]
mod tests {
    use crate::request::Dialect;
    use crate::shell::parse;

    /// Returns the misread reason for the first simple command of `text`.
    fn misread(text: &str) -> Option<&'static str> {
        let parsed = parse::parse(text, &Dialect::Bash)?;
        let complete = parsed.program.complete_commands.first()?;
        let and_or = &complete.0.first()?.0;
        let brush_parser::ast::Command::Simple(simple) = and_or.first.seq.first()? else {
            return None;
        };
        super::misread(simple, text)
    }

    /// bash reads `ls<(:)` as one word, and `<(a)b` too, also as a redirection's target.
    #[test]
    fn process_substitution_joined_to_a_word() {
        assert!(misread("ls<(:)").is_some());
        assert!(misread("x <(a)b").is_some());
        assert!(misread("echo hi > >(cat)x").is_some());
        assert!(misread("cat < <(printf x)tail").is_some());
        assert!(misread("cat <(git log)").is_none());
        assert!(misread("cat <(a) >out").is_none());
    }

    /// `{fd}>file` opens a descriptor named fd, which brush reads as a command word.
    #[test]
    fn named_descriptor_redirection() {
        assert!(misread("{fd}>/dev/null git push --force").is_some());
        assert!(misread("{log[1]}<x cat").is_some());
        assert!(misread("echo {fd} > x").is_none());
    }

    /// `a=()./x` is one word to bash, and an array assignment cannot follow a command name.
    #[test]
    fn array_assignment_joined_to_text() {
        assert!(misread("a=()./x").is_some());
        assert!(misread("echo a=() b").is_some());
        assert!(misread("a=(1 2) git status").is_none());
        assert!(misread("a=()>marker").is_none());
        assert!(misread("declare a=(1 2)").is_none());
    }

    /// `a[ 0 ]=1 cmd` is an assignment to bash, while brush runs `a[`.
    #[test]
    fn subscript_with_spaces() {
        assert!(misread("a[ 0 ]=1 git push --force").is_some());
        assert!(misread("declare a[ 0 ]=1").is_some());
        assert!(misread("echo a[ 0 ]").is_none());
    }
}
