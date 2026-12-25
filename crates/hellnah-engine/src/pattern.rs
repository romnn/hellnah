//! Glob patterns for one path component and for whole paths.
//!
//! Shell globs and policy locations share the component matcher.
//! A path pattern adds `**`, which matches zero or more whole components, so `/w/**` holds `/w`
//! and everything below it.
//!
//! Matching can fold case, for a filesystem that may not tell `.ENV` from `.env`.
//! Folding errs toward strict only where a match restricts, so callers choose it per test.

use smallvec::{SmallVec, smallvec};

use crate::path::AbsPath;

/// The segment positions a pattern can be in, which a walk keeps for every directory it
/// descends; a pattern is rarely in more than a few at once, so they stay inline.
type States = SmallVec<[usize; 4]>;

/// One element of a component pattern.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Token {
    Literal(char),
    /// `*`: any run of characters, the empty one included.
    AnyRun,
    /// `?`: exactly one character.
    AnyOne,
    /// `[...]`: one character from the listed ranges, or from outside them when negated.
    Class {
        negated: bool,
        ranges: Vec<(char, char)>,
    },
}

/// A glob for a single path component.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Glob {
    tokens: Vec<Token>,
}

impl Glob {
    /// Builds a glob from characters, each marked as active or literal, or returns `None` for
    /// a bracket expression it cannot represent.
    ///
    /// Only active `*`, `?` and `[` are wildcards; quoted and escaped characters are literal.
    /// A `[` without a closing `]` is literal, as in the shell.
    /// A bracket expression may hold characters and ranges between two ASCII characters, and
    /// starts with `!` to negate it, or with `^` where `caret_negates`; dash reads that `^` as
    /// a member, so a caller whose shell is not known passes `false` and gets `None` for it.
    /// Any other bracket expression, such as one holding `[:alpha:]`, `[=a=]`, `[.a.]` or a
    /// quoted character, gives `None`.
    pub(crate) fn from_marked(chars: &[(char, bool)], caret_negates: bool) -> Option<Self> {
        let mut tokens = Vec::new();
        let mut index = 0;
        while let Some(&(character, active)) = chars.get(index) {
            index += 1;
            match (character, active) {
                ('*', true) => tokens.push(Token::AnyRun),
                ('?', true) => tokens.push(Token::AnyOne),
                ('[', true) => match parse_class(chars, index, caret_negates) {
                    Bracket::Class(token, next) => {
                        tokens.push(token);
                        index = next;
                    }
                    Bracket::Literal => tokens.push(Token::Literal('[')),
                    Bracket::Unsupported => return None,
                },
                (character, _) => tokens.push(Token::Literal(character)),
            }
        }
        Some(Self { tokens })
    }

    /// Returns the glob that matches every name, as `*` does.
    pub(crate) fn any() -> Self {
        Self {
            tokens: vec![Token::AnyRun],
        }
    }

    /// Returns a glob that matches exactly `text`, with no wildcards.
    pub(crate) fn exact(text: &str) -> Self {
        Self {
            tokens: text.chars().map(Token::Literal).collect(),
        }
    }

    /// Parses a glob where `\` escapes the next character, or returns `None` for a bracket
    /// expression [`Glob::from_marked`] cannot represent.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let mut marked = Vec::new();
        let mut chars = text.chars();
        while let Some(character) = chars.next() {
            if character == '\\' {
                if let Some(escaped) = chars.next() {
                    marked.push((escaped, false));
                }
            } else {
                marked.push((character, true));
            }
        }
        Self::from_marked(&marked, true)
    }

    /// Returns the text when the glob has no wildcard.
    pub(crate) fn literal(&self) -> Option<String> {
        self.tokens
            .iter()
            .map(|token| match token {
                Token::Literal(character) => Some(*character),
                Token::AnyRun | Token::AnyOne | Token::Class { .. } => None,
            })
            .collect()
    }

    /// Returns whether the glob has no wildcard, and so matches only its own text.
    fn is_literal(&self) -> bool {
        self.tokens
            .iter()
            .all(|token| matches!(token, Token::Literal(_)))
    }

    /// Returns whether the glob starts with a literal `.`, which the shell requires to match
    /// a hidden name.
    pub(crate) fn starts_with_dot(&self) -> bool {
        self.tokens.first() == Some(&Token::Literal('.'))
    }

    /// Returns whether the glob matches the whole name, ignoring case when `fold` is set.
    pub(crate) fn matches(&self, name: &str, fold: bool) -> bool {
        // Classic wildcard matching: remember the last `*` and retry from one character later.
        // Positions in `name` are byte offsets, each at the start of a character.
        let next_char = |at: usize| name.get(at..).and_then(|rest| rest.chars().next());
        let (mut token_index, mut at) = (0, 0);
        let mut retry: Option<(usize, usize)> = None;
        loop {
            let token = self.tokens.get(token_index);
            match (token, next_char(at)) {
                (Some(Token::AnyRun), _) => {
                    retry = Some((token_index, at));
                    token_index += 1;
                }
                (Some(token), Some(character)) if token_matches(token, character, fold) => {
                    token_index += 1;
                    at += character.len_utf8();
                }
                (None, None) => return true,
                _ => {
                    let Some((star, matched)) = retry else {
                        return false;
                    };
                    let Some(skipped) = next_char(matched) else {
                        return false;
                    };
                    let after = matched + skipped.len_utf8();
                    retry = Some((star, after));
                    token_index = star + 1;
                    at = after;
                }
            }
        }
    }
}

fn token_matches(token: &Token, character: char, fold: bool) -> bool {
    match token {
        Token::Literal(expected) => {
            spellings(character, fold).any(|spelling| spelling == *expected)
        }
        Token::AnyOne => true,
        Token::AnyRun => false,
        Token::Class { negated, ranges } => {
            let inside = spellings(character, fold).any(|spelling| {
                ranges
                    .iter()
                    .any(|&(low, high)| (low..=high).contains(&spelling))
            });
            inside != *negated
        }
    }
}

/// Returns `character`, and with `fold` also its lowercase and uppercase spellings.
fn spellings(character: char, fold: bool) -> impl Iterator<Item = char> {
    let folded = fold.then(|| character.to_lowercase().chain(character.to_uppercase()));
    std::iter::once(character).chain(folded.into_iter().flatten())
}

/// What a `[` starts.
enum Bracket {
    /// A bracket expression, and the index after its `]`.
    Class(Token, usize),
    /// Nothing, since no `]` closes it, so the `[` is literal.
    Literal,
    /// A form [`Glob::from_marked`] does not represent.
    Unsupported,
}

/// Parses a bracket expression whose `[` was just consumed.
fn parse_class(chars: &[(char, bool)], start: usize, caret_negates: bool) -> Bracket {
    let mut index = start;
    let negated = match chars.get(index) {
        Some(('!', true)) => true,
        Some(('^', true)) if caret_negates => true,
        Some(('^', true)) => return Bracket::Unsupported,
        _ => false,
    };
    if negated {
        index += 1;
    }
    let mut ranges = Vec::new();
    // A `]` right after the opening bracket is a member, not the end.
    let mut first = true;
    loop {
        let Some(&(character, active)) = chars.get(index) else {
            return Bracket::Literal;
        };
        index += 1;
        if !active {
            return Bracket::Unsupported;
        }
        if character == ']' && !first {
            return Bracket::Class(Token::Class { negated, ranges }, index);
        }
        first = false;
        if character == '[' && matches!(chars.get(index), Some((':' | '=' | '.', _))) {
            return Bracket::Unsupported;
        }
        match (chars.get(index), chars.get(index + 1)) {
            (Some(('-', true)), Some(&(high, true))) if high != ']' => {
                if !(character.is_ascii() && high.is_ascii() && character <= high) {
                    return Bracket::Unsupported;
                }
                ranges.push((character, high));
                index += 2;
            }
            (Some(('-', false)), _) | (Some(('-', true)), Some((_, false))) => {
                return Bracket::Unsupported;
            }
            _ => ranges.push((character, character)),
        }
    }
}

/// One element of a path pattern.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Segment {
    /// `**`: zero or more whole components.
    AnyDepth,
    /// One component.
    Name(Glob),
}

/// An absolute path pattern such as `/h/.ssh/**` or `/**/.env`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PathPattern {
    segments: Vec<Segment>,
}

impl PathPattern {
    /// Parses a pattern from components separated by `/`; the text is anchored at the root.
    ///
    /// Returns `None` for a component [`Glob::parse`] cannot represent.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let segments = text
            .split('/')
            .filter(|component| !component.is_empty())
            .map(|component| {
                if component == "**" {
                    Some(Segment::AnyDepth)
                } else {
                    Glob::parse(component).map(Segment::Name)
                }
            })
            .collect::<Option<_>>()?;
        Some(Self { segments })
    }

    /// Returns a `.` or `..` component the pattern holds, which no normalized path has.
    pub(crate) fn dots(&self) -> Option<String> {
        self.segments.iter().find_map(|segment| match segment {
            Segment::Name(glob) => glob
                .literal()
                .filter(|name| matches!(name.as_str(), "." | "..")),
            Segment::AnyDepth => None,
        })
    }

    /// Returns a pattern for `root` and everything below it, with `root` taken literally.
    pub(crate) fn tree(root: &AbsPath) -> Self {
        let mut segments: Vec<Segment> = root
            .components()
            .map(|component| Segment::Name(Glob::exact(component)))
            .collect();
        segments.push(Segment::AnyDepth);
        Self { segments }
    }

    /// Returns `prefix`, taken literally, followed by the pattern `rest`.
    ///
    /// Reported directories such as a workspace root are literal even when they contain
    /// characters a pattern would read as wildcards.
    pub(crate) fn below_literal(prefix: &AbsPath, rest: &str) -> Option<Self> {
        let mut segments: Vec<Segment> = prefix
            .components()
            .map(|component| Segment::Name(Glob::exact(component)))
            .collect();
        segments.extend(Self::parse(rest)?.segments);
        Some(Self { segments })
    }

    /// Returns the segment positions the pattern can be in after reading all of `path`.
    fn states_after(&self, path: &AbsPath, fold: bool) -> States {
        let mut states = self.closure(smallvec![0]);
        for component in path.components() {
            states = self.step_states(&states, component, fold);
            if states.is_empty() {
                break;
            }
        }
        states
    }

    fn step_states(&self, states: &[usize], component: &str, fold: bool) -> States {
        let mut next = States::new();
        for &state in states {
            match self.segments.get(state) {
                Some(Segment::AnyDepth) => next.push(state),
                Some(Segment::Name(glob)) if glob.matches(component, fold) => next.push(state + 1),
                Some(Segment::Name(_)) | None => {}
            }
        }
        self.closure(next)
    }

    /// Adds every position reachable by letting `**` match nothing.
    fn closure(&self, mut states: States) -> States {
        let mut index = 0;
        while let Some(&state) = states.get(index) {
            if matches!(self.segments.get(state), Some(Segment::AnyDepth))
                && !states.contains(&(state + 1))
            {
                states.push(state + 1);
            }
            index += 1;
        }
        states.sort_unstable();
        states.dedup();
        states
    }

    /// Returns whether the remaining segments from `state` can match the empty path.
    fn accepts_from(&self, state: usize) -> bool {
        self.segments
            .get(state..)
            .is_some_and(|rest| rest.iter().all(|segment| *segment == Segment::AnyDepth))
    }

    /// Returns whether the pattern matches `path` itself.
    pub(crate) fn matches(&self, path: &AbsPath, fold: bool) -> bool {
        self.states_after(path, fold)
            .into_iter()
            .any(|state| self.accepts_from(state))
    }

    /// Returns whether the pattern matches every path at or below `path`.
    pub(crate) fn covers_subtree(&self, path: &AbsPath, fold: bool) -> bool {
        self.states_after(path, fold).into_iter().any(|state| {
            matches!(self.segments.get(state), Some(Segment::AnyDepth)) && self.accepts_from(state)
        })
    }

    /// Returns whether some path at or below `path` could match.
    pub(crate) fn could_match_at_or_below(&self, path: &AbsPath, fold: bool) -> bool {
        !self.states_after(path, fold).is_empty()
    }

    /// Returns the remainders still to match below `path`, as positions into the segments.
    pub(crate) fn search_from(&self, path: &AbsPath, fold: bool) -> PatternSearch<'_> {
        PatternSearch {
            pattern: self,
            states: self.states_after(path, fold),
            fold,
        }
    }
}

/// The part of a pattern still to match while descending a directory tree.
#[derive(Clone, Debug)]
pub(crate) struct PatternSearch<'a> {
    pattern: &'a PathPattern,
    states: States,
    fold: bool,
}

impl PatternSearch<'_> {
    /// Returns whether nothing below can match anymore.
    pub(crate) fn is_dead(&self) -> bool {
        self.states.is_empty()
    }

    /// Returns whether the path reached so far matches.
    pub(crate) fn accepts(&self) -> bool {
        self.states
            .iter()
            .any(|&state| self.pattern.accepts_from(state))
    }

    /// Returns whether the rest of the pattern has no wildcard, so that a walk finds what it
    /// matches without listing a directory.
    pub(crate) fn is_literal(&self) -> bool {
        self.states.iter().all(|&state| {
            self.pattern
                .segments
                .get(state..)
                .unwrap_or_default()
                .iter()
                .all(|segment| matches!(segment, Segment::Name(glob) if glob.is_literal()))
        })
    }

    /// Returns the names without a wildcard that the search steps on next, which are all it
    /// steps on when its rest [is literal](Self::is_literal).
    ///
    /// An empty name, as a lone escaping `\` leaves, is no name a directory holds.
    pub(crate) fn next_names(&self) -> impl Iterator<Item = String> {
        self.states
            .iter()
            .filter_map(|&state| match self.pattern.segments.get(state) {
                Some(Segment::Name(glob)) => glob.literal().filter(|name| !name.is_empty()),
                Some(Segment::AnyDepth) | None => None,
            })
    }

    /// Returns the search after descending into a component.
    #[must_use]
    pub(crate) fn step(&self, component: &str) -> Self {
        Self {
            pattern: self.pattern,
            states: self.pattern.step_states(&self.states, component, self.fold),
            fold: self.fold,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Glob, PathPattern};
    use crate::path::AbsPath;

    fn path(text: &str) -> AbsPath {
        AbsPath::parse(text).unwrap()
    }

    fn glob(text: &str) -> Glob {
        Glob::parse(text).unwrap()
    }

    /// Component globs follow the shell's `*`, `?` and bracket rules.
    #[test]
    fn component_globs() {
        assert!(glob("*.o").matches("main.o", false));
        assert!(!glob("*.o").matches("main.c", false));
        assert!(glob("a?c").matches("abc", false));
        assert!(glob("[!x]*").matches("abc", false));
        assert!(!glob("[^a]*").matches("abc", false));
        assert!(glob("[a-c]").matches("b", false));
        assert!(glob("[]a]").matches("]", false));
        assert!(glob("[a").matches("[a", false));
        assert!(glob(".env.*").matches(".env.local", false));
        assert!(glob(r"\*").matches("*", false));
        assert!(!glob(r"\*").matches("x", false));
        assert_eq!(glob("plain").literal().as_deref(), Some("plain"));
    }

    /// Bracket forms the matcher cannot represent give no glob rather than another one.
    #[test]
    fn unrepresentable_brackets() {
        for text in [
            "[[:alpha:]]",
            "[[=a=]]",
            "[[.a.]]",
            r"[a\]]",
            "[z-a]",
            r"[a-\z]",
        ] {
            assert_eq!(Glob::parse(text), None, "{text}");
        }
        let caret = [('[', true), ('^', true), ('a', true), (']', true)];
        assert_eq!(Glob::from_marked(&caret, false), None);
    }

    /// `**` matches zero or more components, so a directory pattern holds the directory too.
    #[test]
    fn any_depth() {
        let secrets = PathPattern::parse("/h/.ssh/**").unwrap();
        assert!(secrets.matches(&path("/h/.ssh"), false));
        assert!(secrets.matches(&path("/h/.ssh/id_ed25519"), false));
        assert!(secrets.covers_subtree(&path("/h/.ssh/keys"), false));
        assert!(!secrets.matches(&path("/h"), false));
        assert!(secrets.could_match_at_or_below(&path("/h"), false));
        assert!(!secrets.could_match_at_or_below(&path("/w"), false));

        let env = PathPattern::parse("/**/.env").unwrap();
        assert!(env.matches(&path("/w/.env"), false));
        assert!(env.matches(&path("/.env"), false));
        assert!(!env.matches(&path("/w/.env/x"), false));
        assert!(env.could_match_at_or_below(&path("/w/build"), false));
        assert!(!env.covers_subtree(&path("/w"), false));
    }

    /// An exact pattern matches only its own path.
    #[test]
    fn exact_paths() {
        let root = PathPattern::parse("/").unwrap();
        assert!(root.matches(&AbsPath::root(), false));
        assert!(!root.matches(&path("/etc"), false));
        let home = PathPattern::parse("/h").unwrap();
        assert!(home.could_match_at_or_below(&AbsPath::root(), false));
        assert!(!home.could_match_at_or_below(&path("/h/old"), false));
        // A doubled slash separates two components as one slash does.
        let doubled = PathPattern::parse("/c//d/**").unwrap();
        assert!(doubled.matches(&path("/c/d/x"), false));
        // A walk looks up the names a literal rest spells, but not the empty one a lone
        // escaping backslash leaves.
        let named = |text: &str| {
            let pattern = PathPattern::parse(text).unwrap();
            let search = pattern.search_from(&path("/h"), false);
            (search.is_literal(), search.next_names().collect::<Vec<_>>())
        };
        assert_eq!(named("/h/a/b"), (true, vec!["a".to_owned()]));
        assert_eq!(named(r"/h/\"), (true, vec![]));
        assert_eq!(named("/h/*/b"), (false, vec![]));
        assert!(!named("/h/**/b").0);
    }

    /// A `.` or `..` component, escaped or not, is one no normalized path has.
    #[test]
    fn dot_components() {
        for (text, dots) in [
            ("/./release/**", Some(".")),
            ("/a/../b/**", Some("..")),
            (r"/srv/\./shared/**", Some(".")),
            ("/a/.env/**", None),
            ("/a/..b", None),
        ] {
            let parsed = PathPattern::parse(text).unwrap();
            assert_eq!(parsed.dots().as_deref(), dots, "{text}");
        }
    }

    /// Folding case lets `.ENV` match `.env`, and a literal root keeps its brackets.
    #[test]
    fn folding_and_literal_roots() {
        let env = PathPattern::parse("/**/.env").unwrap();
        assert!(env.matches(&path("/w/.ENV"), true));
        assert!(!env.matches(&path("/w/.ENV"), false));
        let team = PathPattern::tree(&path("/w/team[ab]"));
        assert!(team.matches(&path("/w/team[ab]/x"), false));
        assert!(!team.matches(&path("/w/teama/x"), false));
    }
}
