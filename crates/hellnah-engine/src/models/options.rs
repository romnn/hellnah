//! Reading an argv's options the way the program's own parser does, keeping their order.
//!
//! The parse keeps every option and operand in argv order, so a model can let a later option
//! override an earlier one.
//! It is uncertain whenever it cannot know what a word does: an option the model does not
//! list, an ambiguous abbreviation, a missing value, or a word whose text is unknown where an
//! option could stand or taken as a value.
//! An unknown word may be any number of words, so it may hold options, or leave an option's
//! value to the word after it; one known to be exactly one word, such as `"$x"`, is a value
//! like any other.
//! Such a word may negate an earlier option, select a mode, or take the next word as its value,
//! so a model must treat every fact and effect as unknown once the parse is uncertain.

use std::rc::Rc;

use crate::execution::{Arg, Content};
use crate::truth::Truth;

/// Whether an option takes a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Takes {
    Nothing,
    /// A value, attached or as the next word.
    Value,
    /// A value only when attached, as in `--color=always` or `-d10`.
    Optional,
}

/// One option a program accepts.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Opt {
    pub(crate) short: Option<char>,
    pub(crate) long: Option<&'static str>,
    /// A second long name for the same option, as grep's `--silent` is `--quiet`.
    alias: Option<&'static str>,
    pub(crate) takes: Takes,
}

impl Opt {
    /// Returns the option with a second long name.
    pub(crate) const fn alias(self, alias: &'static str) -> Self {
        Self {
            alias: Some(alias),
            ..self
        }
    }

    /// Returns the long names.
    pub(crate) fn names(&self) -> impl Iterator<Item = &'static str> {
        self.long.into_iter().chain(self.alias)
    }

    /// Returns whether `name`, a long name or a short letter, names this option.
    pub(crate) fn is(&self, name: &str) -> bool {
        self.names().any(|long| long == name)
            || self
                .short
                .is_some_and(|short| name.len() == short.len_utf8() && name.starts_with(short))
    }

    /// Returns whether `spelling`, such as `--patch` or `-p`, spells this option exactly.
    pub(crate) fn spelled(&self, spelling: &str) -> bool {
        if let Some(long) = spelling.strip_prefix("--") {
            return self.names().any(|name| name == long);
        }
        let mut letters = spelling.strip_prefix('-').unwrap_or_default().chars();
        let letter = letters.next().filter(|_| letters.next().is_none());
        letter.is_some() && self.short == letter
    }
}

/// An option with a short and a long spelling.
pub(crate) const fn both(short: char, long: &'static str, takes: Takes) -> Opt {
    Opt {
        short: Some(short),
        long: Some(long),
        alias: None,
        takes,
    }
}

/// An option with only a short spelling.
pub(crate) const fn short(short: char, takes: Takes) -> Opt {
    Opt {
        short: Some(short),
        long: None,
        alias: None,
        takes,
    }
}

/// An option with only a long spelling.
pub(crate) const fn long(long: &'static str, takes: Takes) -> Opt {
    Opt {
        short: None,
        long: Some(long),
        alias: None,
        takes,
    }
}

/// The conventions of a program's option parser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Style {
    /// GNU `getopt_long`: long options may be abbreviated to a unique prefix.
    Gnu,
    /// git's parse-options: like GNU, and `--no-name` negates `--name`.
    Git,
    /// Go's pflag, as gh uses it: no abbreviations, and `--name=false` for a switch.
    Pflag,
    /// POSIX `getopt`, as BSD sed reads its argv: short options alone, so a long one where an
    /// option stands makes the program reject the argv.
    Posix,
}

/// How a program reads its argv.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Syntax {
    pub(crate) style: Style,
    pub(crate) options: &'static [Opt],
    /// Whether options end at the first operand, as for a wrapper whose operand is a command.
    pub(crate) stop_at_operand: bool,
}

/// One word, or the option a word spells, in argv order.
#[derive(Clone, Debug)]
pub(crate) enum Item {
    Flag {
        option: &'static Opt,
        value: Option<Arg>,
        /// Whether it was spelled `--no-name`, or for pflag `--name=false`.
        negated: bool,
        /// The word that gave it, which a bundle shares with the other options in it.
        word: Rc<str>,
    },
    Operand(Arg),
    /// `--`, after which every word is an operand.
    EndOfOptions,
}

/// An argv read by [`parse`].
#[derive(Clone, Debug, Default)]
pub(crate) struct Parsed {
    pub(crate) items: Vec<Item>,
    /// How many of `items` were placed before the first word whose meaning is unknown, if one
    /// is: those after it, such as a `-p` after a `$f` that may be `--`, are guesses.
    pub(crate) placed: Option<usize>,
    /// How many words [`parse`] read, the last words of the program's argv; 0 for options a
    /// model placed itself.
    pub(crate) words: usize,
    /// Where each operand is among those words, in order.
    pub(crate) operands_at: Vec<usize>,
    /// Whether the program rejects the argv, at a word placed for certain, so it does nothing.
    pub(crate) rejected: bool,
}

impl Parsed {
    /// Adds the operand at `at` among the words read.
    fn operand(&mut self, arg: &Arg, at: usize) {
        self.items.push(Item::Operand(arg.clone()));
        self.operands_at.push(at);
    }

    /// Records that a word's meaning is unknown, after the items placed so far.
    pub(crate) fn mark_uncertain(&mut self) {
        self.placed.get_or_insert(self.items.len());
    }

    /// Returns whether some word's meaning is unknown, which makes every fact unknown.
    pub(crate) const fn uncertain(&self) -> bool {
        self.placed.is_some()
    }

    /// Records that the program rejects the argv at the next word, where every word before it
    /// was placed for certain; past an unknown word that is only a guess.
    fn reject(&mut self) {
        if self.placed.is_none() {
            self.rejected = true;
        }
        self.mark_uncertain();
    }

    /// Returns whether the program surely rejects the argv, and so does nothing.
    pub(crate) const fn rejected(&self) -> bool {
        self.rejected
    }

    /// Returns the items placed for certain, before any word whose meaning is unknown.
    fn confirmed(&self) -> &[Item] {
        let placed = self.placed.unwrap_or(self.items.len());
        self.items.get(..placed).unwrap_or_default()
    }

    /// Returns the operands in order.
    pub(crate) fn operands(&self) -> Vec<&Arg> {
        self.items
            .iter()
            .filter_map(|item| match item {
                Item::Operand(arg) => Some(arg),
                Item::Flag { .. } | Item::EndOfOptions => None,
            })
            .collect()
    }

    /// Returns whether the last spelling of the option `name` turns it on.
    pub(crate) fn has(&self, name: &str) -> bool {
        self.switch(name).unwrap_or(false)
    }

    /// Returns whether the last spelling of the option `name` turns it on or, as `--no-name`
    /// does, off, or `None` when the argv does not spell it.
    pub(crate) fn switch(&self, name: &str) -> Option<bool> {
        self.items.iter().rev().find_map(|item| match item {
            Item::Flag {
                option, negated, ..
            } if option.is(name) => Some(!negated),
            Item::Flag { .. } | Item::Operand(_) | Item::EndOfOptions => None,
        })
    }

    /// Returns how many times the option `name` is turned on, as `-uu` gives `u` twice.
    pub(crate) fn count(&self, name: &str) -> usize {
        self.items
            .iter()
            .filter(
                |item| matches!(item, Item::Flag { option, negated: false, .. } if option.is(name)),
            )
            .count()
    }

    /// Returns the values given to the option `name`, in order.
    pub(crate) fn values(&self, name: &str) -> Vec<&Arg> {
        self.items
            .iter()
            .filter_map(|item| match item {
                Item::Flag {
                    option,
                    value: Some(value),
                    negated: false,
                    ..
                } if option.is(name) => Some(value),
                Item::Flag { .. } | Item::Operand(_) | Item::EndOfOptions => None,
            })
            .collect()
    }

    /// Returns the last of the named options that is on, as a model chooses between modes.
    pub(crate) fn last_of(&self, names: &[&str]) -> Option<&'static Opt> {
        self.items.iter().rev().find_map(|item| match item {
            Item::Flag {
                option,
                negated: false,
                ..
            } if names.iter().any(|name| option.is(name)) => Some(*option),
            Item::Flag { .. } | Item::Operand(_) | Item::EndOfOptions => None,
        })
    }

    /// Returns whether `--` appeared.
    pub(crate) fn ended_options(&self) -> bool {
        self.items
            .iter()
            .any(|item| matches!(item, Item::EndOfOptions))
    }

    /// Returns the operands before `--` and after it.
    pub(crate) fn split_operands(&self) -> (Vec<&Arg>, Vec<&Arg>) {
        let mut before = Vec::new();
        let mut after = Vec::new();
        let mut ended = false;
        for item in &self.items {
            match item {
                Item::EndOfOptions => ended = true,
                Item::Operand(arg) if ended => after.push(arg),
                Item::Operand(arg) => before.push(arg),
                Item::Flag { .. } => {}
            }
        }
        (before, after)
    }

    /// Returns whether the options give `spelling`, as a rule's `if_option` names one.
    ///
    /// An option gives each of its spellings, whatever word spelled it, so an abbreviation or a
    /// letter in a bundle gives the long name, while `--no-name` gives only itself.
    /// `--name=value` asks for that value too, and the exact word that gave an option always
    /// matches, as `-vp` does, and so does its name before an attached value, as `--excl` does
    /// for `--excl=*.tmp`.
    /// A value or operand never gives an option, however it looks.
    pub(crate) fn gives(&self, spelling: &str) -> Truth {
        // An option placed for certain stays given whatever follows; one the reading cannot rule
        // out after an unknown word is unknown.
        let unread = if self.uncertain() {
            Truth::Unknown
        } else {
            Truth::No
        };
        unread.or(Truth::any(self.confirmed().iter().map(|item| {
            let Item::Flag {
                option,
                value,
                negated,
                word,
            } = item
            else {
                return Truth::No;
            };
            // The exact word that gave the option, before any value attached to it.
            let spelled = word
                .split_once('=')
                .filter(|(name, _)| name.starts_with("--"))
                .map_or(&**word, |(name, _)| name);
            if **word == *spelling || spelled == spelling {
                return Truth::Yes;
            }
            let (name, wanted) = match spelling.split_once('=') {
                Some((name, wanted)) if name.starts_with("--") => (name, Some(wanted)),
                _ => (spelling, None),
            };
            let named = if *negated && word.starts_with("--no-") {
                name.strip_prefix("--no-")
                    .is_some_and(|positive| option.names().any(|long| long == positive))
            } else {
                option.spelled(name)
            };
            match (named, wanted, value) {
                (true, None, _) => Truth::Yes,
                (true, Some(wanted), Some(value)) => is_value(value, wanted),
                _ => Truth::No,
            }
        })))
    }

    /// Returns the options the parse gives, as `value()` and `flags` read them, each tagged as
    /// `leading` or not, or `None` when a word's meaning is unknown.
    pub(crate) fn occurrences(&self, leading: bool) -> Option<Vec<Occurrence>> {
        if self.uncertain() {
            return None;
        }
        let mut occurrences = Vec::new();
        for item in &self.items {
            let Item::Flag {
                option,
                value,
                negated,
                word,
            } = item
            else {
                continue;
            };
            // The word that gave it, before any value attached to it, also names it.
            let written = word
                .split_once('=')
                .filter(|(name, _)| name.starts_with("--"))
                .map_or(&**word, |(name, _)| name);
            let mut spellings = vec![written.to_owned()];
            spellings.extend(option.names().map(|long| format!("--{long}")));
            spellings.extend(option.short.map(|short| format!("-{short}")));
            let key = match (option.long, option.short) {
                (Some(long), _) => format!("--{long}"),
                (None, Some(short)) => format!("-{short}"),
                (None, None) => continue,
            };
            let name = match option.long {
                Some(long) if *negated => format!("--no-{long}"),
                _ => key.clone(),
            };
            // The name `flags` gives it names it too.
            if !spellings.contains(&name) {
                spellings.push(name.clone());
            }
            let given = match (value, option.takes) {
                _ if *negated => Given::Switch,
                (Some(Arg::Literal(text)), _) => Given::Text(text.clone()),
                (Some(Arg::Unknown { prefix, .. }), _) => Given::Unknown(prefix.clone()),
                (Some(Arg::Below { .. } | Arg::Pipe(_)), _) => Given::Unknown(String::new()),
                // A switch such as pflag's `--watch=true` may have been given a value.
                (None, Takes::Nothing) => Given::Switch,
                (None, Takes::Value | Takes::Optional) => Given::Text(String::new()),
            };
            occurrences.push(Occurrence {
                name,
                key,
                spellings,
                given,
                leading,
            });
        }
        Some(occurrences)
    }
}

/// Returns whether an option's value is `wanted`: one of unknown text may be any value that
/// starts as it does, and no other.
pub(crate) fn is_value(value: &Arg, wanted: &str) -> Truth {
    match value {
        Arg::Literal(text) => Truth::from_bool(text == wanted),
        Arg::Unknown { prefix, .. } if !wanted.starts_with(prefix.as_str()) => Truth::No,
        Arg::Unknown { .. } | Arg::Below { .. } | Arg::Pipe(_) => Truth::Unknown,
    }
}

/// One option a call gives, as `value()` and `flags` read it.
#[derive(Clone, Debug)]
pub(crate) struct Occurrence {
    /// Its canonical name: its long name, `--no-` and its long name for a negation, or its
    /// short name, as `-s`; for an `[options]` table, the spelling the table lists.
    pub(crate) name: String,
    /// The option it gives, the same for its negation: its canonical name without `--no-`.
    pub(crate) key: String,
    /// The spellings that name the option: its names, `name`, and the word as written.
    pub(crate) spellings: Vec<String>,
    pub(crate) given: Given,
    /// Whether it comes before the program's command, as git's `-C` does.
    pub(crate) leading: bool,
}

/// The value an option was given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Given {
    /// None, since the option takes none, or it is a negation.
    Switch,
    /// This text, empty for an option whose value is optional and not given.
    Text(String),
    /// A word whose text is unknown, but for how it starts, which may be nothing.
    Unknown(String),
}

/// How a model read the options of an invocation, which a rule's `if_option` asks about.
#[derive(Clone, Debug)]
pub(crate) enum Reading {
    /// No model read them, so a rule reads the raw words.
    Raw,
    /// The model read every word the way the program does, under each reading the program may
    /// make of them, as GNU and BSD `sed` do.
    Known(Vec<Parsed>),
    /// The model cannot tell which words are options.
    Unknown,
}

/// The options a program reads before its subcommand, as git does `-C`.
#[derive(Clone, Debug, Default)]
pub(crate) struct Leading {
    pub(crate) options: Parsed,
    /// How many words those options and the subcommand take, after which the subcommand's own
    /// words start; when there are any, the last is the subcommand.
    pub(crate) words: usize,
}

/// Returns whether one word gives one of `options`, without a table of the program's options.
///
/// A word that equals an option, or is `--long=value` for one, gives it.
/// A word that may give one is unknown: a bundle of short options that holds a listed letter, a
/// prefix of a listed long option, which GNU and git programs accept, or a word whose text is
/// unknown, unless that word is a path known to start with a name, such as one `find` passes on,
/// or one word known to start with a letter, a digit, `.` or `_`, which no option does; clang-cl
/// reads `/D` as an option.
pub(crate) fn word_gives<S: AsRef<str>>(arg: &Arg, options: &[S]) -> Truth {
    let word = match arg {
        Arg::Literal(word) => word,
        // A process substitution is a path, never an option.
        Arg::Pipe(_) => return Truth::No,
        Arg::Below { root } if !root.is_empty() && !root.starts_with('-') => return Truth::No,
        Arg::Unknown {
            prefix,
            one_word: true,
            ..
        } if prefix
            .starts_with(|first: char| first.is_ascii_alphanumeric() || "._".contains(first)) =>
        {
            return Truth::No;
        }
        Arg::Unknown { .. } | Arg::Below { .. } => return Truth::Unknown,
    };
    Truth::any(options.iter().map(|option| gives(word, option.as_ref())))
}

/// Returns whether one literal word gives an option, as [`word_gives`] reads it.
fn gives(word: &str, option: &str) -> Truth {
    if word == option {
        return Truth::Yes;
    }
    if let Some(letter) = option.strip_prefix('-').filter(|letter| letter.len() == 1) {
        let bundle = word.len() > 2 && word.starts_with('-') && !word.starts_with("--");
        return if bundle
            && word
                .get(1..)
                .is_some_and(|letters| letters.contains(letter))
        {
            Truth::Unknown
        } else {
            Truth::No
        };
    }
    let (name, value) = word
        .split_once('=')
        .map_or((word, None), |(name, value)| (name, Some(value)));
    // A word with another value attached, as `--file=dev.yml` for `--file=prod.yml`, gives no
    // option with this one, whichever option it is.
    let wanted = option.split_once('=').map(|(_, wanted)| wanted);
    if wanted.is_some_and(|wanted| value.is_some_and(|value| value != wanted)) {
        return Truth::No;
    }
    if name == option && value.is_some() {
        Truth::Yes
    } else if name.len() > 2 && name.starts_with("--") && option.starts_with(name) {
        Truth::Unknown
    } else {
        Truth::No
    }
}

/// git's `--end-of-options`, which ends the options like `--` but leaves what follows to the
/// command, which may still read a later `--` as the end of its revisions.
pub(crate) const END_OF_OPTIONS: &str = "--end-of-options";

/// Reads `args` with a program's option syntax.
pub(crate) fn parse(args: &[Arg], syntax: &Syntax) -> Parsed {
    let mut parsed = Parsed {
        words: args.len(),
        ..Parsed::default()
    };
    let mut index = 0;
    let mut options_ended = false;
    while let Some(arg) = args.get(index) {
        let at = index;
        index += 1;
        if options_ended {
            parsed.operand(arg, at);
            continue;
        }
        match arg {
            Arg::Literal(text) if text == "--" => {
                options_ended = true;
                parsed.items.push(Item::EndOfOptions);
            }
            // git's second terminator, after which even `--` is the command's to read.
            Arg::Literal(text) if text == END_OF_OPTIONS && syntax.style == Style::Git => {
                options_ended = true;
            }
            Arg::Literal(text) if text.len() > 2 && text.starts_with("--") => {
                let body = text.get(2..).unwrap_or_default();
                let (name, attached) = match body.split_once('=') {
                    Some((name, value)) => (name, Some(Arg::Literal(value.to_owned()))),
                    None => (body, None),
                };
                index += long_option(syntax, text, name, attached, args.get(index), &mut parsed);
            }
            Arg::Literal(text) if text.len() > 1 && text.starts_with('-') => {
                index += short_options(syntax, text, false, args.get(index), &mut parsed);
            }
            // Short options whose word goes on with unknown text, as `-L"agent-$task"` does.
            Arg::Unknown {
                prefix,
                one_word: true,
                ..
            } if prefix.len() > 1 && prefix.starts_with('-') && !prefix.starts_with("--") => {
                index += short_options(syntax, prefix, true, args.get(index), &mut parsed);
            }
            // A long option's value of unknown text, attached to a known name, as in
            // `--namespace="$ns"`.
            Arg::Unknown {
                prefix,
                one_word: true,
                ..
            } if prefix.starts_with("--") && prefix.contains('=') => {
                let body = prefix.get(2..).unwrap_or_default();
                let (name, value) = body.split_once('=').unwrap_or((body, ""));
                let attached = Arg::Unknown {
                    prefix: value.to_owned(),
                    one_word: true,
                    content: Content::Anything,
                };
                // The option's name alone, since its value is unknown, even whether it is empty.
                let word = format!("--{name}");
                index += long_option(
                    syntax,
                    &word,
                    name,
                    Some(attached),
                    args.get(index),
                    &mut parsed,
                );
            }
            // A word whose known start cannot start an option, as `"/tmp/$lock"` or
            // `"30${unit}"`, is an operand.
            Arg::Unknown {
                prefix,
                one_word: true,
                ..
            } if !prefix.is_empty() && !prefix.starts_with('-') => {
                parsed.operand(arg, at);
                options_ended = syntax.stop_at_operand;
            }
            Arg::Unknown { .. } => {
                parsed.mark_uncertain();
                parsed.operand(arg, at);
            }
            Arg::Literal(_) | Arg::Below { .. } | Arg::Pipe(_) => {
                parsed.operand(arg, at);
                options_ended = syntax.stop_at_operand;
            }
        }
    }
    parsed
}

/// Reads a `--name` option from `word`, returning how many following words it took as its
/// value.
fn long_option(
    syntax: &Syntax,
    word: &str,
    name: &str,
    attached: Option<Arg>,
    next: Option<&Arg>,
    parsed: &mut Parsed,
) -> usize {
    if syntax.style == Style::Posix {
        parsed.reject();
        return 0;
    }
    let mut negated = false;
    // git resolves an abbreviation among its `no-` names and the negations of every other
    // option at once, and some options refuse negation, so only an exact `--no-name` is read.
    let negation =
        syntax.style == Style::Git && (name.starts_with("no-") || "no-".starts_with(name));
    let mut option = if negation {
        find_exact(syntax.options, name)
    } else {
        find_long(syntax, name)
    };
    if option.is_none()
        && negation
        && let Some(positive) = name.strip_prefix("no-")
    {
        option = find_exact(syntax.options, positive).filter(|option| option.takes != Takes::Value);
        negated = option.is_some();
    }
    let Some(option) = option else {
        parsed.mark_uncertain();
        return 0;
    };
    let (value, consumed) = match (option.takes, attached, negated) {
        (_, None, true) | (Takes::Nothing | Takes::Optional, None, false) => (None, 0),
        (Takes::Value, None, false) => {
            if let Some(next) = next {
                if !next.is_one_word() {
                    parsed.mark_uncertain();
                }
                (Some(next.clone()), 1)
            } else {
                parsed.mark_uncertain();
                (None, 0)
            }
        }
        (Takes::Value | Takes::Optional, Some(value), false) => (Some(value), 0),
        // pflag lets a switch say `--name=false`.
        (Takes::Nothing, Some(value), false) if syntax.style == Style::Pflag => {
            match value.literal() {
                Some("true") => (None, 0),
                Some("false") => {
                    negated = true;
                    (None, 0)
                }
                _ => {
                    parsed.mark_uncertain();
                    (None, 0)
                }
            }
        }
        (Takes::Nothing, Some(_), _) | (_, Some(_), true) => {
            parsed.mark_uncertain();
            (None, 0)
        }
    };
    parsed.items.push(Item::Flag {
        option,
        value,
        negated,
        word: Rc::from(word),
    });
    consumed
}

/// Finds a long option by its exact name.
fn find_exact(options: &'static [Opt], name: &str) -> Option<&'static Opt> {
    options
        .iter()
        .find(|option| option.names().any(|long| long == name))
}

/// Finds a long option by its exact name or, where the parser allows, a unique prefix, which
/// an option's two names share.
fn find_long(syntax: &Syntax, name: &str) -> Option<&'static Opt> {
    let options = syntax.options;
    if let Some(exact) = find_exact(options, name) {
        return Some(exact);
    }
    if syntax.style == Style::Pflag || name.is_empty() {
        return None;
    }
    let mut candidates = options
        .iter()
        .filter(|option| option.names().any(|long| long.starts_with(name)));
    // An ambiguous prefix is an error to the program, and unknown here.
    match (candidates.next(), candidates.next()) {
        (Some(only), None) => Some(only),
        _ => None,
    }
}

/// Reads a bundle of short options such as `-rf` or `-n10`, returning how many following words
/// it took as a value.
///
/// With `tail`, the word goes on with text of unknown content, which only a value attached to
/// known text, as in `-L"agent-$task"`, is known to hold; anywhere else it may be more options,
/// or nothing, leaving an option's value to the next word. Each option then gives its own
/// letter as its word, since the word itself is unknown.
fn short_options(
    syntax: &Syntax,
    word: &str,
    tail: bool,
    next: Option<&Arg>,
    parsed: &mut Parsed,
) -> usize {
    let cluster = word.get(1..).unwrap_or_default();
    let whole: Rc<str> = Rc::from(word);
    let given = |letter: char| {
        if tail {
            Rc::from(format!("-{letter}"))
        } else {
            Rc::clone(&whole)
        }
    };
    for (offset, character) in cluster.char_indices() {
        let Some(option) = syntax
            .options
            .iter()
            .find(|option| option.short == Some(character))
        else {
            parsed.mark_uncertain();
            return 0;
        };
        let rest = cluster
            .get(offset + character.len_utf8()..)
            .unwrap_or_default();
        match option.takes {
            Takes::Value | Takes::Optional if !rest.is_empty() => {
                // pflag drops the `=` of `-R=value` only when something follows it.
                let text = match (syntax.style, rest.strip_prefix('=')) {
                    (Style::Pflag, Some(value)) if tail || !value.is_empty() => value,
                    _ => rest,
                }
                .to_owned();
                let value = if tail {
                    Arg::Unknown {
                        prefix: text,
                        one_word: true,
                        content: Content::Anything,
                    }
                } else {
                    Arg::Literal(text)
                };
                parsed.items.push(Item::Flag {
                    option,
                    value: Some(value),
                    negated: false,
                    word: given(character),
                });
                return 0;
            }
            Takes::Nothing | Takes::Optional => parsed.items.push(Item::Flag {
                option,
                value: None,
                negated: false,
                word: given(character),
            }),
            // The unknown text may be the value, or nothing, leaving it to the next word.
            Takes::Value if tail => {
                parsed.mark_uncertain();
                return 0;
            }
            Takes::Value => {
                let Some(next) = next else {
                    parsed.mark_uncertain();
                    return 0;
                };
                if !next.is_one_word() {
                    parsed.mark_uncertain();
                }
                parsed.items.push(Item::Flag {
                    option,
                    value: Some(next.clone()),
                    negated: false,
                    word: given(character),
                });
                return 1;
            }
        }
    }
    if tail {
        parsed.mark_uncertain();
    }
    0
}

#[cfg(test)]
mod tests {
    use super::{Style, Syntax, Takes, both, long, parse, word_gives};
    use crate::execution::{Arg, Content};
    use crate::truth::Truth;

    /// A listed option is given by its word or `--long=value`, and may be given by a bundle, an
    /// abbreviation or a word of unknown text.
    #[test]
    fn raw_options() {
        let literal =
            |word: &str, options: &[&str]| word_gives(&Arg::Literal(word.to_owned()), options);
        let in_place = ["-i", "--in-place"];
        assert_eq!(literal("-i", &in_place), Truth::Yes);
        assert_eq!(literal("--in-place=.bak", &in_place), Truth::Yes);
        assert_eq!(literal("-ni", &in_place), Truth::Unknown);
        assert_eq!(literal("--in", &in_place), Truth::Unknown);
        assert_eq!(literal("--", &in_place), Truth::No);
        assert_eq!(literal("--include", &in_place), Truth::No);
        // Another value attached rules a value out.
        let file = ["--file=prod.yml"];
        assert_eq!(literal("--file=dev.yml", &file), Truth::No);
        assert_eq!(literal("--fi=dev.yml", &file), Truth::No);
        assert_eq!(literal("--fi=prod.yml", &file), Truth::Unknown);
        assert_eq!(literal("--file", &file), Truth::Unknown);
        let word = |prefix: &str, one_word| Arg::Unknown {
            prefix: prefix.to_owned(),
            one_word,
            content: Content::Anything,
        };
        assert_eq!(word_gives(&word("web-", true), &["--file"]), Truth::No);
        assert_eq!(
            word_gives(&word("web-", false), &["--file"]),
            Truth::Unknown
        );
        assert_eq!(word_gives(&word("./env.", true), &["--file"]), Truth::No);
        assert_eq!(word_gives(&word("+", true), &["-c"]), Truth::Unknown);
        assert_eq!(word_gives(&word("@", true), &["-c"]), Truth::Unknown);
        assert_eq!(word_gives(&word("/D", true), &["-D"]), Truth::Unknown);
        assert_eq!(word_gives(&word("-", true), &["--file"]), Truth::Unknown);
        assert_eq!(word_gives(&Arg::unknown(), &in_place), Truth::Unknown);
        // A path known to start with `.` is no option.
        let below = Arg::Below {
            root: ".".to_owned(),
        };
        assert_eq!(word_gives(&below, &in_place), Truth::No);
    }

    const PUSH: Syntax = Syntax {
        style: Style::Git,
        options: &[
            both('f', "force", Takes::Nothing),
            long("force-with-lease", Takes::Optional),
            long("force-if-includes", Takes::Nothing),
            both('o', "push-option", Takes::Value),
            both('u', "set-upstream", Takes::Nothing),
        ],
        stop_at_operand: false,
    };

    fn words(text: &str) -> Vec<Arg> {
        text.split_whitespace()
            .map(|word| Arg::Literal(word.to_owned()))
            .collect()
    }

    /// Bundles, attached values, negation and unique prefixes read as git reads them.
    #[test]
    fn reads_git_options() {
        let parsed = parse(&words("-fu origin --force-w=main --no-force"), &PUSH);
        assert!(!parsed.uncertain());
        assert!(!parsed.has("force"));
        assert!(parsed.has("set-upstream"));
        assert_eq!(
            parsed.values("force-with-lease"),
            vec![&Arg::Literal("main".to_owned())]
        );
        assert_eq!(parsed.operands(), vec![&Arg::Literal("origin".to_owned())]);
    }

    /// POSIX `getopt` rejects a long option where an option stands, a literal one or an unknown
    /// word with a long option's start, while a value that looks like one, `--`, and any word
    /// after the first operand read as before; past an unknown word a rejection is only a guess.
    #[test]
    fn posix_rejects_long_options() {
        const POSIX: Syntax = Syntax {
            style: Style::Posix,
            options: &[
                both('e', "expression", Takes::Value),
                both('i', "in-place", Takes::Value),
                both('n', "quiet", Takes::Nothing),
            ],
            stop_at_operand: true,
        };
        let unknown = |prefix: &str| Arg::Unknown {
            prefix: prefix.to_owned(),
            one_word: true,
            content: Content::Anything,
        };
        let with = |text: &str, arg: Arg, after: &str| {
            let mut args = words(text);
            args.push(arg);
            args.extend(words(after));
            args
        };
        // (argv, rejected, uncertain)
        for (args, rejected, uncertain) in [
            (words("--x p f"), true, true),
            (words("-n --expression=p f"), true, true),
            (words("-e p --in-place -- -f"), true, true),
            (with("", unknown("--expression="), "-i -e p f"), true, true),
            (words("-e --x f"), false, false),
            (words("-i --in-place p f"), false, false),
            (words("-n -- p --x"), false, false),
            (words("p --x"), false, false),
            (with("", unknown(""), "--x p"), false, true),
        ] {
            let parsed = parse(&args, &POSIX);
            assert_eq!(
                (parsed.rejected(), parsed.uncertain()),
                (rejected, uncertain),
                "{args:?}"
            );
            let gnu = Syntax {
                style: Style::Gnu,
                ..POSIX
            };
            assert!(!parse(&args, &gnu).rejected(), "{args:?}");
        }
    }

    /// An ambiguous abbreviation, an unknown option or a word that may be one is uncertain.
    #[test]
    fn uncertainty() {
        assert!(parse(&words("--forc"), &PUSH).uncertain());
        assert!(parse(&words("--frobnicate"), &PUSH).uncertain());
        let mut unknown = words("--force");
        unknown.push(Arg::unknown());
        assert!(parse(&unknown, &PUSH).uncertain());
        // An unknown word may be several, even with a known start, and so may a value.
        let mut prefixed = words("origin");
        prefixed.push(Arg::Unknown {
            prefix: "main".to_owned(),
            one_word: false,
            content: Content::Anything,
        });
        assert!(parse(&prefixed, &PUSH).uncertain());
        let mut value = words("-o");
        value.push(Arg::unknown());
        assert!(parse(&value, &PUSH).uncertain());
        // A value known to be one word takes only that word, so the next is an option.
        let mut one = words("-o");
        one.push(Arg::Unknown {
            prefix: String::new(),
            one_word: true,
            content: Content::Anything,
        });
        one.extend(words("--force"));
        let parsed = parse(&one, &PUSH);
        assert!(!parsed.uncertain());
        assert!(parsed.has("force"));
        // After `--`, an unknown word is an operand.
        let mut operand = words("--force --");
        operand.push(Arg::unknown());
        assert!(!parse(&operand, &PUSH).uncertain());
        // `-o` takes the next word, so `--force` here is a push option.
        assert!(!parse(&words("-o --force"), &PUSH).has("force"));
    }

    /// A short option's value attached as unknown text keeps its known start, each option in
    /// the word gives only its own letter, and pflag keeps the `=` of `-o=` with nothing after
    /// it as the value.
    #[test]
    fn attached_short_values() {
        let tail = |prefix: &str| {
            vec![Arg::Unknown {
                prefix: prefix.to_owned(),
                one_word: true,
                content: Content::Anything,
            }]
        };
        let parsed = parse(&tail("-uopush-"), &PUSH);
        assert!(!parsed.uncertain());
        assert!(parsed.has("set-upstream"));
        assert_eq!(
            parsed.values("push-option"),
            vec![&Arg::Unknown {
                prefix: "push-".to_owned(),
                one_word: true,
                content: Content::Anything,
            }]
        );
        assert_eq!(parsed.gives("-o"), Truth::Yes);
        assert_eq!(parsed.gives("-uo"), Truth::No);
        // The text may be empty, leaving `-o` the next word, or may hold more options.
        assert!(parse(&tail("-o"), &PUSH).uncertain());
        assert!(parse(&tail("-f"), &PUSH).uncertain());
        let pflag = Syntax {
            style: Style::Pflag,
            ..PUSH
        };
        assert_eq!(
            parse(&words("-o="), &pflag).values("push-option"),
            vec![&Arg::Literal("=".to_owned())]
        );
        assert_eq!(
            parse(&words("-o=x"), &pflag).values("push-option"),
            vec![&Arg::Literal("x".to_owned())]
        );
    }

    /// `--end-of-options` ends git's options and leaves every later word, `--` included, an
    /// operand, unless an option takes it as its value.
    #[test]
    fn git_end_of_options() {
        let parsed = parse(&words("--end-of-options --force -- main"), &PUSH);
        assert!(!parsed.has("force"));
        assert_eq!(parsed.operands().len(), 3);
        let value = parse(&words("-o --end-of-options --force"), &PUSH);
        assert!(value.has("force"));
    }
}
