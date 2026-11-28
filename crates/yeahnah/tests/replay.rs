//! Replays the Bash commands of local Claude Code transcripts through a policy and summarizes
//! why calls ask, to measure what a policy costs in prompts.
//!
//! It is ignored by default and runs as
//! `REPLAY_POLICY=<file or directory> REPLAY_OUT=<directory> cargo test --release -p yeahnah
//! --test replay -- --ignored`.
//! `REPLAY_TRANSCRIPTS` lists the transcript roots, separated by `:`, and defaults to
//! `~/.claude/projects`.
//! Each command is decided in its recorded working directory, against the real filesystem, with
//! its transcript's first working directory as the workspace; nothing from a transcript runs.
//! A call whose directory no longer exists is only counted, since every relative path in it
//! would be unknown.
//! `summary.txt` holds counts and command shapes, in which every literal argument is replaced;
//! `samples.txt` holds a few raw commands per class, which may hold secrets, so `REPLAY_OUT`
//! must be outside the repository.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::error::Error;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use yeahnah_engine::{Action, Context, Decision, Dialect, Policy, RealFilesystem, Request};

/// Rules whose unknown match tells what was unknown: a path in no location, or an effect of
/// unknown kind, which matches every kind.
const PROBES: &str = r#"
[locations]
nowhere = ["/nonexistent-replay-probe/**"]
everywhere = ["/**"]

[[path]]
decision = "ask_user"
effect = ["read", "write", "delete", "execute", "list"]
inside = "nowhere"
reason = "path"

[[path]]
decision = "ask_user"
effect = "list"
inside = "everywhere"
reason = "kind"
"#;

/// How the engine words a reason for opaque code, and for a rule that matched as unknown.
const OPAQUE: &str = "part of the command cannot be analyzed: ";
const MAYBE: &str = "could not rule out: ";

/// Programs whose next word may be the program they run.
const WRAPPERS: &[&str] = &[
    "command", "env", "exec", "nice", "nohup", "stdbuf", "sudo", "time", "timeout", "xargs",
];

const KEYWORDS: &[&str] = &[
    "case", "do", "done", "elif", "else", "esac", "fi", "for", "function", "if", "in", "then",
    "until", "while", "!", "{", "}",
];

struct Call {
    workspace: String,
    cwd: String,
    command: String,
}

/// The asks of one class.
#[derive(Default)]
struct Class<'a> {
    count: usize,
    shapes: HashMap<String, usize>,
    samples: Vec<&'a str>,
}

#[test]
#[ignore = "reads local transcripts; run by hand with REPLAY_POLICY and REPLAY_OUT"]
fn replay() -> Result<(), Box<dyn Error>> {
    let policy_path = PathBuf::from(std::env::var("REPLAY_POLICY")?);
    let out = PathBuf::from(std::env::var("REPLAY_OUT")?);
    let home = std::env::var("HOME")?;
    let roots =
        std::env::var("REPLAY_TRANSCRIPTS").unwrap_or_else(|_| format!("{home}/.claude/projects"));
    let policy = load(&policy_path)?;
    let probes = Policy::parse(PROBES)?;
    let calls = calls(roots.split(':').map(Path::new))?;
    let base = base_context(home);
    let request = |call: &Call| request(call, &base);

    let mut today: BTreeMap<String, usize> = BTreeMap::new();
    let mut definite_only: BTreeMap<String, usize> = BTreeMap::new();
    let mut asks = Group::default();
    let mut definite_asks = Group::default();
    let mut deferred_asks = Group::default();
    let mut programs: HashMap<String, usize> = HashMap::new();
    let mut unmodeled: HashMap<String, bool> = HashMap::new();
    let mut gone = 0;
    for call in &calls {
        if !Path::new(&call.cwd).is_dir() {
            gone += 1;
            continue;
        }
        let verdict = yeahnah_engine::decide(&policy, &request(call), &RealFilesystem);
        // Only a definite match applies its rule; an unknown one leaves the call to the harness.
        let definite = verdict
            .reasons
            .iter()
            .find(|reason| !reason.starts_with(OPAQUE) && !reason.starts_with(MAYBE));
        let decision = match (verdict.decision, definite) {
            (Decision::AskUser, None) => Decision::LetHarnessDecide,
            (decision, _) => decision,
        };
        *today.entry(verdict.decision.to_string()).or_default() += 1;
        *definite_only.entry(decision.to_string()).or_default() += 1;
        if verdict.decision != Decision::AskUser {
            continue;
        }
        let unknown = || what_was_unknown(&probes, &request(call));
        let (shape, names) = shape(&call.command);
        let class = class(&verdict.reasons, &unknown);
        if let Some(reason) = definite {
            definite_asks.add(format!("rule: {reason}"), &shape, &call.command);
        } else {
            deferred_asks.add(class.clone(), &shape, &call.command);
        }
        asks.add(class, &shape, &call.command);
        for name in names {
            let is_unmodeled = *unmodeled
                .entry(name.clone())
                .or_insert_with(|| has_no_model(&probes, &name));
            if is_unmodeled {
                *programs.entry(name).or_default() += 1;
            }
        }
    }

    let total = calls.len() - gone;
    let mut summary = format!(
        "policy {}\ncommands {total}, and {gone} more whose directory is gone\n",
        policy_path.display()
    );
    for (title, decisions) in [
        ("today, where an unknown match asks", &today),
        (
            "when only a definite match applies its rule",
            &definite_only,
        ),
    ] {
        writeln!(summary, "\ndecisions {title}")?;
        for (decision, count) in decisions {
            writeln!(
                summary,
                "  {decision}: {count} ({})",
                percent(*count, total)
            )?;
        }
    }
    let mut samples = String::new();
    asks.write("asks today, by why", 25, &mut summary, &mut samples)?;
    definite_asks.write("asks of a definite match", 15, &mut summary, &mut samples)?;
    deferred_asks.write(
        "asks that only an unknown match makes",
        15,
        &mut summary,
        &mut samples,
    )?;
    writeln!(summary, "\nunmodeled programs in asks today")?;
    for (name, count) in top(&programs, 25) {
        writeln!(summary, "  {count} {name}")?;
    }
    std::fs::create_dir_all(&out)?;
    std::fs::write(out.join("summary.txt"), summary)?;
    std::fs::write(out.join("samples.txt"), samples)?;
    Ok(())
}

/// Asks grouped by class.
#[derive(Default)]
struct Group<'a> {
    total: usize,
    classes: HashMap<String, Class<'a>>,
}

impl<'a> Group<'a> {
    fn add(&mut self, class: String, shape: &str, command: &'a str) {
        self.total += 1;
        let class = self.classes.entry(class).or_default();
        class.count += 1;
        *class.shapes.entry(shape.to_owned()).or_default() += 1;
        if class.samples.len() < 3 {
            class.samples.push(command);
        }
    }

    /// Writes the largest classes to the summary, with the three commonest shapes of each of
    /// the ten largest, and raw commands of those ten to the samples.
    fn write(
        &self,
        title: &str,
        limit: usize,
        summary: &mut String,
        samples: &mut String,
    ) -> std::fmt::Result {
        let mut ranked: Vec<(&String, &Class<'_>)> = self.classes.iter().collect();
        ranked.sort_by(|a, b| b.1.count.cmp(&a.1.count).then(a.0.cmp(b.0)));
        writeln!(summary, "\n{title}, of {}", self.total)?;
        writeln!(samples, "\n{title}")?;
        for (rank, (name, class)) in ranked.iter().take(limit).enumerate() {
            let share = percent(class.count, self.total);
            writeln!(summary, "{:>3}. {} ({share}) {name}", rank + 1, class.count)?;
            if rank < 10 {
                for (shape, count) in top(&class.shapes, 3) {
                    writeln!(summary, "       {count}x {shape}")?;
                }
                writeln!(samples, "{name}")?;
                for command in &class.samples {
                    let command: String = command.chars().take(300).collect();
                    writeln!(samples, "    {command}")?;
                }
            }
        }
        Ok(())
    }
}

fn request(call: &Call, base: &Context) -> Request {
    Request {
        action: Action::Shell {
            command: call.command.clone(),
            shells: vec![Dialect::Bash, Dialect::Zsh],
        },
        context: Context {
            cwd: call.cwd.clone(),
            workspace: vec![call.workspace.clone()],
            ..base.clone()
        },
    }
}

/// Returns the context every call shares: this process's `HOME`, `PATH` and variable names.
fn base_context(home: String) -> Context {
    Context {
        cwd: String::new(),
        workspace: Vec::new(),
        tmp: vec!["/tmp".to_owned()],
        environment: [
            ("HOME", Some(home)),
            ("PATH", std::env::var("PATH").ok()),
            ("CDPATH", None),
        ]
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value))
        .collect(),
        exported: std::env::vars_os()
            .map(|(name, _)| name.to_string_lossy().into_owned())
            .collect(),
    }
}

/// Returns whether a program has no model, so that a path it is given gets an effect of
/// unknown kind.
fn has_no_model(probes: &Policy, name: &str) -> bool {
    probes
        .decide_example(&format!("{name} /replay-probe"))
        .reasons
        == ["could not rule out: kind"]
}

/// Returns what was not known where a rule matched as unknown, as the probe rules tell it.
fn what_was_unknown(probes: &Policy, request: &Request) -> &'static str {
    let probe = yeahnah_engine::decide(probes, request, &RealFilesystem);
    let found = |reason: &str| probe.reasons.iter().any(|given| given == reason);
    if found("could not rule out: path") {
        "an unknown path"
    } else if found("could not rule out: kind") {
        "an effect of unknown kind"
    } else {
        "the tree below a path, or a fact"
    }
}

/// Returns the most frequent keys, the most frequent first.
fn top(counts: &HashMap<String, usize>, limit: usize) -> Vec<(&String, &usize)> {
    let mut ranked: Vec<_> = counts.iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    ranked.truncate(limit);
    ranked
}

/// Loads a policy file, or every `*.toml` file directly in a directory, as the binary does.
fn load(path: &Path) -> Result<Policy, Box<dyn Error>> {
    let mut files = Vec::new();
    if path.is_dir() {
        for entry in std::fs::read_dir(path)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir()
                && entry
                    .path()
                    .extension()
                    .is_some_and(|extension| extension == "toml")
            {
                files.push(entry.path());
            }
        }
        files.sort();
    } else {
        files.push(path.to_owned());
    }
    let mut texts = Vec::new();
    for file in &files {
        texts.push((file.display().to_string(), std::fs::read_to_string(file)?));
    }
    Ok(Policy::parse_files(
        texts
            .iter()
            .map(|(name, text)| (name.as_str(), text.as_str())),
    )?)
}

/// Returns every distinct Bash call in the transcripts below the roots.
fn calls<'a>(roots: impl Iterator<Item = &'a Path>) -> Result<Vec<Call>, Box<dyn Error>> {
    let mut files = Vec::new();
    let mut directories: Vec<PathBuf> = roots.map(Path::to_owned).collect();
    while let Some(directory) = directories.pop() {
        for entry in std::fs::read_dir(&directory)? {
            let path = entry?.path();
            if path.is_dir() {
                directories.push(path);
            } else if path
                .extension()
                .is_some_and(|extension| extension == "jsonl")
            {
                files.push(path);
            }
        }
    }
    let mut seen = HashSet::new();
    let mut calls = Vec::new();
    for file in files {
        let mut workspace: Option<String> = None;
        for line in std::fs::read_to_string(&file)?.lines() {
            if workspace.is_some() && !line.contains("\"Bash\"") {
                continue;
            }
            let Ok(entry) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            let text = |pointer: &str, value: &serde_json::Value| {
                value
                    .pointer(pointer)
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            };
            let cwd = text("/cwd", &entry).unwrap_or_default();
            if workspace.is_none() && !cwd.is_empty() {
                workspace = Some(cwd.clone());
            }
            let parts = entry
                .pointer("/message/content")
                .and_then(serde_json::Value::as_array);
            for part in parts.into_iter().flatten() {
                if text("/type", part).as_deref() == Some("tool_use")
                    && text("/name", part).as_deref() == Some("Bash")
                    && let Some(command) = text("/input/command", part)
                    && seen.insert((cwd.clone(), command.clone()))
                {
                    calls.push(Call {
                        workspace: workspace.clone().unwrap_or_else(|| cwd.clone()),
                        cwd: cwd.clone(),
                        command,
                    });
                }
            }
        }
    }
    Ok(calls)
}

/// Returns why a call asks: the first construct that made it opaque, else the first rule that
/// matched it, else the first rule that may have, with what `unknown` says was not known.
fn class(reasons: &[String], unknown: &dyn Fn() -> &'static str) -> String {
    if let Some(reason) = reasons
        .iter()
        .find_map(|reason| reason.strip_prefix(OPAQUE))
    {
        return format!("opaque: {reason}");
    }
    if let Some(reason) = reasons.iter().find(|reason| !reason.starts_with(MAYBE)) {
        return format!("rule: {reason}");
    }
    match reasons
        .first()
        .and_then(|reason| reason.strip_prefix(MAYBE))
    {
        Some(reason) => format!("unknown, {}: {reason}", unknown()),
        None => "no reason".to_owned(),
    }
}

/// Returns the shape of a command's first line, its program names, options and shell syntax
/// with every other word replaced, and the names of the programs that line runs.
///
/// The lines after the first, which may be a here-document's body, are left out.
fn shape(command: &str) -> (String, BTreeSet<String>) {
    let mut shape: Vec<String> = Vec::new();
    let mut names = BTreeSet::new();
    let mut program_next = true;
    let mut target_next = false;
    let mut lines = command.lines();
    for word in words(lines.next().unwrap_or_default()) {
        let token = if matches!(word.as_str(), "|" | "||" | "&&" | ";" | "&" | "(" | ")") {
            program_next = word != ")";
            word
        } else if let Some(operator) = word.strip_suffix('\u{0}') {
            target_next = true;
            operator.to_owned()
        } else if std::mem::take(&mut target_next) {
            "<path>".to_owned()
        } else if word.contains("$(") || word.contains('`') {
            "$(…)".to_owned()
        } else if program_next && KEYWORDS.contains(&word.as_str()) {
            // The word after these is a name or a pattern, not a program.
            program_next = !matches!(word.as_str(), "for" | "case" | "function");
            word
        } else if program_next && word.split_once('=').is_some_and(|(name, _)| is_name(name)) {
            let upper = word.chars().any(|c| c.is_ascii_uppercase());
            if upper { "VAR=…" } else { "var=…" }.to_owned()
        } else if word.starts_with('-') {
            option(&word)
        } else if program_next
            && word
                .chars()
                .all(|c| c.is_ascii_digit() || ".smh".contains(c))
        {
            "<n>".to_owned()
        } else if program_next {
            program_next = false;
            let name = word.rsplit('/').next().unwrap_or_default();
            if word.starts_with('$') {
                "$var".to_owned()
            } else if !name.is_empty() && name.len() <= 30 && is_safe(name) {
                program_next = WRAPPERS.contains(&name);
                names.insert(name.to_owned());
                name.to_owned()
            } else {
                "<prog>".to_owned()
            }
        } else {
            "<arg>".to_owned()
        };
        let repeated = shape.last() == Some(&token) && matches!(token.as_str(), "<arg>" | ";");
        if !repeated {
            shape.push(token);
        }
    }
    if lines.next().is_some() {
        shape.push("…".to_owned());
    }
    (shape.join(" ").chars().take(120).collect(), names)
}

/// Returns an option with any attached value replaced.
fn option(word: &str) -> String {
    let (name, value) = word.split_once('=').unwrap_or((word, ""));
    let fits = if name.starts_with("--") {
        name.len() <= 32
    } else {
        name.len() <= 4
    };
    let name = if fits && is_safe(name) {
        name
    } else {
        "-<opt>"
    };
    if value.is_empty() {
        name.to_owned()
    } else {
        format!("{name}=…")
    }
}

fn is_name(text: &str) -> bool {
    !text.is_empty()
        && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !text.starts_with(|c: char| c.is_ascii_digit())
}

fn is_safe(text: &str) -> bool {
    text.chars()
        .all(|c| c.is_ascii_alphanumeric() || "._+-".contains(c))
}

/// Splits a line into words and operators, keeping quotes and substitutions inside their
/// word, dropping a comment, and marking a redirection with a final NUL, so that the next word
/// is its target.
fn words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let flush = |words: &mut Vec<String>, word: &mut String| {
        if !word.is_empty() {
            words.push(std::mem::take(word));
        }
    };
    let mut chars = line.chars().peekable();
    let mut word = String::new();
    let mut depth = 0_usize;
    while let Some(c) = chars.next() {
        match c {
            '\'' if depth == 0 => {
                word.push('\'');
                word.extend(chars.by_ref().take_while(|&c| c != '\''));
            }
            '"' => {
                word.push('"');
                while let Some(c) = chars.next() {
                    match c {
                        '\\' => word.extend(chars.next()),
                        '"' => break,
                        c => word.push(c),
                    }
                }
            }
            '\\' => word.extend(chars.next()),
            '(' if word.ends_with('$') || depth > 0 => {
                depth += 1;
                word.push(c);
            }
            ')' if depth > 0 => {
                depth -= 1;
                word.push(c);
            }
            '#' if word.is_empty() && depth == 0 => break,
            ' ' | '\t' if depth == 0 => flush(&mut words, &mut word),
            '|' | '&' | ';' | '(' | ')' if depth == 0 => {
                flush(&mut words, &mut word);
                let mut operator = c.to_string();
                if chars.peek() == Some(&c) && !"()".contains(c) {
                    operator.extend(chars.next());
                }
                words.push(operator);
            }
            '<' | '>' if depth == 0 => {
                let mut operator = std::mem::take(&mut word);
                operator.push(c);
                while let Some(&next) = chars.peek() {
                    if !("<>&-".contains(next) || operator.ends_with('&') && next.is_ascii_digit())
                    {
                        break;
                    }
                    operator.extend(chars.next());
                }
                // `2>&1` names no target.
                if !operator.ends_with(|c: char| c.is_ascii_digit()) {
                    operator.push('\u{0}');
                }
                words.push(operator);
            }
            c => word.push(c),
        }
    }
    flush(&mut words, &mut word);
    words
}

#[expect(clippy::cast_precision_loss, reason = "the counts stay far below 2^52")]
fn percent(count: usize, total: usize) -> String {
    format!("{:.1}%", 100.0 * count as f64 / total.max(1) as f64)
}
