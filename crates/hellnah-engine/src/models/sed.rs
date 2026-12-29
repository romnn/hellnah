//! A model for `sed`, which reads its files, rewrites them under `-i`, and reads, writes or
//! runs what its script names.
//!
//! GNU sed takes `-i`'s suffix only attached, and BSD sed takes the next word and ends its
//! options at the first operand.
//! Where the platform's sed is BSD's, `/usr/bin/sed` is read as that one, and any other sed both
//! ways, with the effects of both.
//! Linux ships GNU sed, or busybox or the uutils port, which
//! read it as GNU's does.
//! A script is read with GNU's syntax, which accepts every script BSD's does, and under the BSD
//! reading GNU's own commands, such as `e`, are errors.
//! It is read only when it is literal and every command is one the model lists; a script from
//! a file, or any other command, may run anything with `e`, so the run is opaque.

use super::files::{HELP, VERSION, gnu, informational};
use super::options::{Opt, Parsed, Reading, Style, Syntax, Takes, both, long, parse, short};
use super::{BSD_TOOLS, Behavior, Invocation, literal, opaque};
use crate::execution::{Arg, EffectKind, Identity, Recursion};
use crate::path::Place;
use crate::truth::Truth;

/// Returns the behavior of `sed`, or `None` for another name.
pub(super) fn behavior(invocation: &Invocation<'_>) -> Option<Behavior> {
    let system = matches!(invocation.identity,
        Identity::File(Place::Exact(file)) if BSD_TOOLS && file.as_str() == "/usr/bin/sed");
    (invocation.name == "sed").then(|| {
        if system {
            bsd_sed(invocation.args)
        } else {
            sed(invocation.args, BSD_TOOLS)
        }
    })
}

/// The options of GNU sed the model reads, where `-i` takes its suffix only attached.
const GNU: &[Opt] = &[
    both('n', "quiet", Takes::Nothing),
    long("silent", Takes::Nothing),
    both('e', "expression", Takes::Value),
    both('f', "file", Takes::Value),
    both('i', "in-place", Takes::Optional),
    both('E', "regexp-extended", Takes::Nothing),
    short('r', Takes::Nothing),
    both('s', "separate", Takes::Nothing),
    both('u', "unbuffered", Takes::Nothing),
    both('z', "null-data", Takes::Nothing),
    HELP,
    VERSION,
];

/// The same options as BSD sed reads them, where `-i` takes the next word as its suffix. BSD
/// sed reads no long option, and the long names only give each option the name GNU's has.
const BSD: &[Opt] = &[
    both('n', "quiet", Takes::Nothing),
    both('e', "expression", Takes::Value),
    both('f', "file", Takes::Value),
    both('i', "in-place", Takes::Value),
    both('E', "regexp-extended", Takes::Nothing),
    short('r', Takes::Nothing),
    both('s', "separate", Takes::Nothing),
    both('u', "unbuffered", Takes::Nothing),
    both('z', "null-data", Takes::Nothing),
];

/// `sed` with its argv read the GNU way, and where the platform's sed may be BSD's, `bsd`, the
/// BSD way too, whose options end at the first operand.
fn sed(args: &[Arg], bsd: bool) -> Behavior {
    let gnu_parse = gnu(args, GNU);
    let mut behavior = reading(args, gnu_parse.as_ref(), false);
    let mut readings = gnu_parse.map(|gnu| vec![gnu]);
    // BSD sed rejects an argv with a long option where an option stands, and then does nothing.
    if let Some(bsd_parse) = bsd
        .then(|| bsd_parse(args))
        .filter(|parsed| !parsed.rejected())
    {
        let certain = (!bsd_parse.uncertain()).then_some(bsd_parse);
        let bsd = reading(args, certain.as_ref(), true);
        behavior.effects.extend(bsd.effects);
        behavior.children.extend(bsd.children);
        behavior.repository_change = behavior.repository_change.or(bsd.repository_change);
        behavior.other_changes = behavior.other_changes.or(bsd.other_changes);
        readings = readings.zip(certain).map(|(mut readings, bsd)| {
            readings.push(bsd);
            readings
        });
    }
    behavior.options = readings.map_or(Reading::Unknown, Reading::Known);
    behavior
}

/// BSD's own `sed`, which rejects a long option where an option stands, and then does nothing, with
/// no word an option or an operand.
fn bsd_sed(args: &[Arg]) -> Behavior {
    let parsed = bsd_parse(args);
    let parsed = if parsed.rejected() {
        Some(Parsed {
            words: args.len(),
            ..Parsed::default()
        })
    } else {
        (!parsed.uncertain()).then_some(parsed)
    };
    let behavior = reading(args, parsed.as_ref(), true);
    Behavior {
        options: parsed.map_or(Reading::Unknown, |parsed| Reading::Known(vec![parsed])),
        ..behavior
    }
}

/// Parses an argv as BSD sed's `getopt` does, whose options end at the first operand.
fn bsd_parse(args: &[Arg]) -> Parsed {
    parse(
        args,
        &Syntax {
            style: Style::Posix,
            options: BSD,
            stop_at_operand: true,
        },
    )
}

/// What `sed` does under one parse of its options, BSD's when `bsd` is set, where `None` is a
/// parse that failed.
fn reading(args: &[Arg], parsed: Option<&Parsed>, bsd: bool) -> Behavior {
    let Some(parsed) = parsed else {
        return opaque(args, "a sed option the model does not read");
    };
    if informational(parsed) {
        return Behavior::nothing();
    }
    let mut operands: Vec<Arg> = parsed.operands().into_iter().cloned().collect();
    let script_files = parsed.values("file");
    let expressions = parsed.values("expression");
    let script: Option<String> = if !script_files.is_empty() {
        None
    } else if expressions.is_empty() {
        if operands.is_empty() {
            return Behavior::nothing();
        }
        operands.remove(0).literal().map(str::to_owned)
    } else {
        let texts: Option<Vec<&str>> = expressions.iter().map(|arg| arg.literal()).collect();
        texts.map(|texts| texts.join("\n"))
    };
    let files: Vec<Arg> = operands
        .into_iter()
        .filter(|operand| operand.literal() != Some("-"))
        .collect();
    let mut behavior = Behavior::nothing()
        .on_each(EffectKind::Read, script_files, &Recursion::No)
        .on_each(EffectKind::Read, &files, &Recursion::No);
    if parsed.has("in-place") {
        behavior = behavior.on_each_replaced(&files);
        if let Some(&suffix) = parsed.values("in-place").last()
            && suffix.literal() != Some("")
        {
            let backups: Vec<Arg> = files.iter().map(|file| backup(file, suffix)).collect();
            // The backup is what was at the name, a symlink included.
            behavior = behavior.on_each_link(EffectKind::Write, &backups, &Recursion::No);
        }
    }
    let Some(script) = script.and_then(|text| read_script(&text, bsd)) else {
        return behavior.running_words(
            args,
            "a sed script that is not literal, or uses a command the model does not read",
        );
    };
    let reads: Vec<Arg> = script.reads.iter().map(|path| literal(path)).collect();
    let writes: Vec<Arg> = script.writes.iter().map(|path| literal(path)).collect();
    // sed may read on past where the model stopped, which leaves the account open.
    if !script.stopped {
        behavior.other_changes = Truth::No;
    }
    behavior
        .on_each(EffectKind::Read, &reads, &Recursion::No)
        .on_each(EffectKind::Write, &writes, &Recursion::No)
}

/// Returns the backup `-i` writes for a file: the name with the suffix appended, or with each
/// `*` in the suffix replaced, which the model leaves unknown.
fn backup(file: &Arg, suffix: &Arg) -> Arg {
    match (file, suffix) {
        (Arg::Literal(file), Arg::Literal(suffix)) if !suffix.contains('*') => {
            literal(&format!("{file}{suffix}"))
        }
        _ => Arg::unknown(),
    }
}

/// The files a script reads and writes besides its input.
#[derive(Debug, Default, PartialEq, Eq)]
struct Script {
    reads: Vec<String>,
    writes: Vec<String>,
    /// Whether the model stopped at what it reads as an error, where sed, whose syntax differs
    /// in details, may read on.
    stopped: bool,
}

/// Why reading a script stopped early.
enum Stop {
    /// sed rejects the script here, after opening the files of the commands before it.
    Error,
    /// The script uses something the model does not read.
    Unknown,
}

/// Every command letter of GNU sed, which includes BSD's.
const COMMANDS: &str = "{}=:#abcdDeFgGhHilLnNpPqQrRstTvwWxyz";

/// The commands only GNU sed has.
const GNU_ONLY: &str = "eFLQRTvWz";

/// The commands that only edit, print or branch on the text and take no argument but a
/// number.
const PLAIN: &str = "=dDFgGhHlnNpPqQxz";

/// Reads a script as GNU sed does, or as BSD sed does when `bsd` is set, returning the files it
/// reads and writes, or `None` when it may do more.
fn read_script(text: &str, bsd: bool) -> Option<Script> {
    let mut reader = Reader {
        text: text.chars().collect(),
        index: 0,
        bsd,
        script: Script::default(),
    };
    match reader.commands() {
        Ok(()) => Some(reader.script),
        Err(Stop::Error) => Some(Script {
            stopped: true,
            ..reader.script
        }),
        Err(Stop::Unknown) => None,
    }
}

struct Reader {
    text: Vec<char>,
    index: usize,
    bsd: bool,
    script: Script,
}

impl Reader {
    fn peek(&self) -> Option<char> {
        self.text.get(self.index).copied()
    }

    fn next(&mut self) -> Option<char> {
        let character = self.peek()?;
        self.index += 1;
        Some(character)
    }

    fn skip_blanks(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t')) {
            self.index += 1;
        }
    }

    fn digits(&mut self) -> bool {
        let start = self.index;
        while self
            .peek()
            .is_some_and(|character| character.is_ascii_digit())
        {
            self.index += 1;
        }
        self.index > start
    }

    fn commands(&mut self) -> Result<(), Stop> {
        let mut depth = 0_usize;
        loop {
            while matches!(self.peek(), Some(' ' | '\t' | '\n' | ';')) {
                self.index += 1;
            }
            if self.peek().is_none() {
                return if depth == 0 { Ok(()) } else { Err(Stop::Error) };
            }
            self.address()?;
            let Some(command) = self.next() else {
                return Err(Stop::Error);
            };
            match command {
                command if self.bsd && GNU_ONLY.contains(command) => return Err(Stop::Error),
                '{' => {
                    depth += 1;
                    continue;
                }
                '}' => depth = depth.checked_sub(1).ok_or(Stop::Error)?,
                '#' => {
                    while self.next().is_some_and(|character| character != '\n') {}
                    continue;
                }
                's' => self.substitute()?,
                'y' => {
                    let delimiter = self.delimiter()?;
                    self.part(delimiter, false)?;
                    self.part(delimiter, false)?;
                }
                'a' | 'i' | 'c' => {
                    self.text_argument();
                    continue;
                }
                'b' | 't' | 'T' | ':' => self.label(),
                'r' | 'R' => {
                    let file = self.file_name()?;
                    self.script.reads.push(file);
                    continue;
                }
                'w' | 'W' => {
                    let file = self.file_name()?;
                    self.script.writes.push(file);
                    continue;
                }
                command if PLAIN.contains(command) => {
                    if matches!(command, 'l' | 'q' | 'Q') {
                        self.skip_blanks();
                        self.digits();
                    }
                }
                command if COMMANDS.contains(command) => return Err(Stop::Unknown),
                _ => return Err(Stop::Error),
            }
            self.end_of_command()?;
        }
    }

    /// Reads an optional address or range, and an optional `!`.
    fn address(&mut self) -> Result<(), Stop> {
        if self.single_address()? {
            self.skip_blanks();
            if self.peek() == Some(',') {
                self.index += 1;
                self.skip_blanks();
                if matches!(self.peek(), Some('+' | '~')) {
                    self.index += 1;
                    if !self.digits() {
                        return Err(Stop::Error);
                    }
                } else if !self.single_address()? {
                    return Err(Stop::Error);
                }
            }
        }
        self.skip_blanks();
        if self.peek() == Some('!') {
            self.index += 1;
            self.skip_blanks();
        }
        Ok(())
    }

    /// Reads a line number, `first~step`, `$` or a regex, returning whether there was one.
    fn single_address(&mut self) -> Result<bool, Stop> {
        match self.peek() {
            Some('$') => self.index += 1,
            Some(character) if character.is_ascii_digit() => {
                self.digits();
                if self.peek() == Some('~') {
                    self.index += 1;
                    if !self.digits() {
                        return Err(Stop::Error);
                    }
                }
            }
            Some(delimiter @ ('/' | '\\')) => {
                self.index += 1;
                let delimiter = if delimiter == '\\' {
                    self.next().ok_or(Stop::Error)?
                } else {
                    delimiter
                };
                self.part(delimiter, true)?;
                while matches!(self.peek(), Some('I' | 'M')) {
                    self.index += 1;
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn delimiter(&mut self) -> Result<char, Stop> {
        match self.next() {
            Some('\n' | '\\') | None => Err(Stop::Error),
            Some(delimiter) => Ok(delimiter),
        }
    }

    /// Reads up to an unescaped `delimiter`, where a regex's bracket expression holds the
    /// delimiter literally.
    fn part(&mut self, delimiter: char, regex: bool) -> Result<(), Stop> {
        loop {
            match self.next() {
                None | Some('\n') => return Err(Stop::Error),
                Some('\\') => {
                    self.next().ok_or(Stop::Error)?;
                }
                Some('[') if regex => self.bracket()?,
                Some(character) if character == delimiter => return Ok(()),
                Some(_) => {}
            }
        }
    }

    /// Reads a bracket expression after its `[`, in which a backslash is an ordinary character.
    fn bracket(&mut self) -> Result<(), Stop> {
        if self.peek() == Some('^') {
            self.index += 1;
        }
        if self.peek() == Some(']') {
            self.index += 1;
        }
        loop {
            match self.next() {
                None | Some('\n') => return Err(Stop::Error),
                Some(']') => return Ok(()),
                Some('[') if matches!(self.peek(), Some(':' | '.' | '=')) => {
                    let Some(kind) = self.next() else {
                        return Err(Stop::Error);
                    };
                    loop {
                        match self.next() {
                            None | Some('\n') => return Err(Stop::Error),
                            Some(character) if character == kind && self.peek() == Some(']') => {
                                self.index += 1;
                                break;
                            }
                            Some(_) => {}
                        }
                    }
                }
                Some(_) => {}
            }
        }
    }

    /// Reads `s`'s regex, replacement and flags.
    fn substitute(&mut self) -> Result<(), Stop> {
        let delimiter = self.delimiter()?;
        self.part(delimiter, true)?;
        self.part(delimiter, false)?;
        loop {
            match self.peek() {
                Some('g' | 'p' | 'i' | 'I' | 'm' | 'M') => self.index += 1,
                Some(character) if character.is_ascii_digit() => {
                    self.digits();
                }
                Some('e') if self.bsd => return Err(Stop::Error),
                Some('e') => return Err(Stop::Unknown),
                Some('w') => {
                    self.index += 1;
                    let file = self.file_name()?;
                    self.script.writes.push(file);
                    return Ok(());
                }
                _ => return Ok(()),
            }
        }
    }

    /// Skips the text of `a`, `i` or `c`, which runs to the first newline no backslash
    /// escapes.
    fn text_argument(&mut self) {
        while let Some(character) = self.next() {
            match character {
                '\\' => {
                    self.next();
                }
                '\n' => return,
                _ => {}
            }
        }
    }

    /// Reads a label, which runs to the end of the line for BSD and ends at a blank, `;` or `}`
    /// for GNU.
    fn label(&mut self) {
        self.skip_blanks();
        while let Some(character) = self.peek() {
            if character == '\n' || !self.bsd && matches!(character, ';' | '}' | ' ' | '\t') {
                break;
            }
            self.index += 1;
        }
    }

    /// Reads the file name of `r`, `w` and their kin, which runs to the end of the line.
    fn file_name(&mut self) -> Result<String, Stop> {
        self.skip_blanks();
        let mut name = String::new();
        while let Some(character) = self.next() {
            if character == '\n' {
                break;
            }
            name.push(character);
        }
        if name.is_empty() {
            return Err(Stop::Error);
        }
        Ok(name)
    }

    /// Accepts what may follow a command: the end, a separator, `}` or a comment.
    fn end_of_command(&mut self) -> Result<(), Stop> {
        self.skip_blanks();
        match self.peek() {
            None | Some(';' | '\n' | '}' | '#') => Ok(()),
            Some(_) => Err(Stop::Error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Script, bsd_parse, bsd_sed, read_script, reading, sed};
    use crate::execution::{Arg, EffectKind};
    use crate::models::options::Reading;

    fn words(words: &[&str]) -> Vec<Arg> {
        words
            .iter()
            .map(|&word| Arg::Literal(word.to_owned()))
            .collect()
    }

    /// BSD sed's `-i` takes the next word as its suffix and edits the files after the script,
    /// whatever the platform.
    #[test]
    fn bsd_reads_in_place_edits() {
        let written = |args: &[&str]| -> Vec<String> {
            let args = words(args);
            let parsed = bsd_parse(&args);
            assert!(!parsed.uncertain(), "{args:?}");
            reading(&args, Some(&parsed), true)
                .effects
                .iter()
                .filter(|effect| effect.kind == EffectKind::Write)
                .filter_map(|effect| effect.path.literal().map(str::to_owned))
                .collect()
        };
        assert_eq!(
            written(&["-i", "-e", "/a/d", "-e", "/b/d", "settings"]),
            ["-e", "/b/d", "settings", "-e-e", "/b/d-e", "settings-e"]
        );
        assert_eq!(written(&["-i", "", "/a/d", "settings"]), ["settings"]);
        assert_eq!(written(&["-i", ".bak", "$d", "f"]), ["f", "f.bak"]);
    }

    /// The system's own sed reads an argv it rejects as no option at all.
    #[test]
    fn the_system_sed_gives_no_option_it_rejects() {
        for args in [&["--version"][..], &["--in-place", "$d", "f"]] {
            let behavior = bsd_sed(&words(args));
            assert!(behavior.effects.is_empty(), "{args:?}");
            let Reading::Known(readings) = behavior.options else {
                panic!("{args:?}");
            };
            assert_eq!(readings.len(), 1, "{args:?}");
            assert!(
                readings
                    .iter()
                    .all(|parsed| parsed.items.is_empty() && parsed.words == args.len())
            );
        }
    }

    /// An argv BSD sed rejects reads as GNU's alone, with BSD's reading on or off.
    #[test]
    fn a_rejected_bsd_reading_adds_nothing() {
        let unknown = |prefix: &str| Arg::Unknown {
            prefix: prefix.to_owned(),
            one_word: true,
            content: None,
        };
        let mut expression = vec![unknown("--expression=")];
        expression.extend(words(&["-i", "-e", "/draft/d", "README.md"]));
        let rejected = [
            words(&["--in-place=.bak", "$d", "f"]),
            words(&["-e", "/draft/d", "--in-place", "--", "-draft.md"]),
            expression,
        ];
        for args in &rejected {
            assert!(bsd_parse(args).rejected(), "{args:?}");
            let (on, off) = (sed(args, true), sed(args, false));
            assert_eq!(
                format!("{:?}", (&on.effects, &on.children, &on.options)),
                format!("{:?}", (&off.effects, &off.children, &off.options)),
                "{args:?}"
            );
        }
        let on = sed(&words(&["-i", "-e", "/a/d", "-e", "/b/d", "f"]), true);
        let off = sed(&words(&["-i", "-e", "/a/d", "-e", "/b/d", "f"]), false);
        assert_ne!(on.effects.len(), off.effects.len());
    }

    fn files(reads: &[&str], writes: &[&str]) -> Script {
        Script {
            reads: reads.iter().map(|&path| path.to_owned()).collect(),
            writes: writes.iter().map(|&path| path.to_owned()).collect(),
            stopped: false,
        }
    }

    /// The files of a script the model stopped reading early.
    fn stopped(reads: &[&str], writes: &[&str]) -> Script {
        Script {
            stopped: true,
            ..files(reads, writes)
        }
    }

    /// Plain commands, addresses and branches name no file.
    #[test]
    fn reads_plain_scripts() {
        for script in [
            "s/a/b/g",
            "1,5p",
            "/x/d",
            r"$!N;s/\n/ /",
            r":x;N;$!bx;s/\n/ /g",
            "0,/re/{s/[/]/x/2g;p}",
            "1~2 ! p # comment",
            "y/abc/xyz/",
            "1a w text, not a command",
            r"\,a/b,Ip",
            "q5",
        ] {
            assert_eq!(
                read_script(script, false),
                Some(files(&[], &[])),
                "{script}"
            );
        }
    }

    /// `r`, `w` and `s///w` name files to the end of the line.
    #[test]
    fn names_files() {
        assert_eq!(
            read_script(
                indoc::indoc! {"
                w out; p
                r in"},
                false
            ),
            Some(files(&["in"], &["out; p"]))
        );
        assert_eq!(
            read_script("s/a/b/w /h/x", false),
            Some(files(&[], &["/h/x"]))
        );
    }

    /// `e`, `s///e` and a command the model does not list may do anything; a command that is
    /// none at all stops the script with the files before it opened.
    #[test]
    fn leaves_the_rest_unknown() {
        for script in ["e ls", "s/a/b/e", "v"] {
            assert_eq!(read_script(script, false), None, "{script}");
        }
        // BSD sed has no `e`, and a backslash in a bracket does not escape its `]`.
        assert_eq!(read_script("example.txt", true), Some(stopped(&[], &[])));
        assert_eq!(
            read_script(r"s/[x\]/y/w out", false),
            Some(files(&[], &["out"]))
        );
        assert_eq!(
            read_script(
                indoc::indoc! {"
            w out
            f"},
                false
            ),
            Some(stopped(&[], &["out"]))
        );
        assert_eq!(read_script("s/a/b", false), Some(stopped(&[], &[])));
    }
}
