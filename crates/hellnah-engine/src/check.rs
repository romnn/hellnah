//! Running a check: a program of the user's that answers a condition hellnah cannot settle
//! itself (#105).
//!
//! The program reads the call as one JSON object on stdin, which [`input`] writes, and answers
//! `yes`, `no` or `unknown` on stdout with exit status 0.
//! Anything else is a failure, which denies the call like every other failure.

use std::fmt;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::condition::View;
use crate::execution::{Arg, Identity};
use crate::path::Place;
use crate::truth::Truth;

/// How long the checks of one decision may take together, which leaves the hook time to load
/// the policy and answer within its own deadline.
pub const CHECK_BUDGET: Duration = Duration::from_secs(3);

/// The version of the input a check reads, which changes when a field changes meaning or goes.
const INPUT_VERSION: u32 = 1;

/// The most a check may print on stdout.
const OUTPUT_CAP: u64 = 4096;
/// How much of the end of a check's stderr a failure quotes.
const STDERR_QUOTED: usize = 512;

/// A check a condition runs, as the policy writes it inline or names it in `[checks]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Check {
    program: String,
    args: Vec<String>,
    /// The directory of the policy file that writes the check, where it runs and where a
    /// relative program path starts.
    dir: PathBuf,
    /// How long it may take, within the time the checks of a call share.
    timeout: Option<Duration>,
    /// Its name in `[checks]`, or `None` for one written inline.
    name: Option<String>,
}

impl Check {
    /// Returns the check that runs `argv`, the program and its arguments, or why it names no
    /// program.
    pub(crate) fn new(
        argv: Vec<String>,
        dir: PathBuf,
        timeout: Option<Duration>,
        name: Option<String>,
    ) -> Result<Self, String> {
        let mut argv = argv.into_iter();
        let program = argv
            .next()
            .filter(|program| !program.is_empty())
            .ok_or("names no program to run")?;
        Ok(Self {
            program,
            args: argv.collect(),
            dir,
            timeout,
            name,
        })
    }

    /// Runs the check with the text `input` makes on stdin, and returns its answer, or why it
    /// gave none by its timeout or the call's `deadline`, naming it.
    ///
    /// A program path that holds a directory separator starts from the check's directory, and
    /// one that starts with `~/` from hellnah's own home; the system finds any other name as
    /// it finds every program hellnah starts.
    /// A program that leaves a process behind holding its stdout open fails at the deadline
    /// rather than holding the hook until that process ends.
    pub(crate) fn run(
        &self,
        input: impl FnOnce() -> String,
        deadline: Instant,
    ) -> Result<Truth, String> {
        let deadline = self
            .timeout
            .map_or(deadline, |timeout| deadline.min(Instant::now() + timeout));
        self.answer(input, deadline)
            .map_err(|error| format!("{self} {error}"))
    }

    /// Runs the check by `deadline`, and returns its answer, or why it gave none.
    fn answer(&self, input: impl FnOnce() -> String, deadline: Instant) -> Result<Truth, String> {
        if Instant::now() >= deadline {
            return Err("did not start, since the call's time for checks is up".to_owned());
        }
        let mut child = Command::new(program_path(&self.program, &self.dir)?)
            .args(&self.args)
            .current_dir(&self.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| format!("did not start: {err}"))?;
        let stdin = child.stdin.take();
        let input = input();
        // A program that never reads its stdin still answers, so the input is written aside and
        // a broken pipe is no failure.
        std::thread::spawn(move || {
            if let Some(mut stdin) = stdin {
                stdin.write_all(input.as_bytes()).ok();
            }
        });
        let stdout = read_aside(child.stdout.take(), Kept::Head(OUTPUT_CAP + 1));
        let stderr = read_aside(child.stderr.take(), Kept::Tail(STDERR_QUOTED));
        let status = loop {
            // A check still running at the deadline is stopped there.
            if Instant::now() >= deadline {
                child.kill().ok();
                // Waiting on a child stuck in the kernel could outlast the hook's own deadline,
                // so another thread reaps it.
                std::thread::spawn(move || child.wait());
                return Err("did not answer in time".to_owned());
            }
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => std::thread::sleep(Duration::from_millis(2)),
                Err(err) => return Err(format!("could not be waited for: {err}")),
            }
        };
        // A check that exits at the deadline leaves no time to collect what it printed.
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("did not answer in time".to_owned());
        }
        let stdout = stdout
            .recv_timeout(remaining)
            .ok()
            // The wait above is relative, so the cutoff is checked again once the output is in.
            .filter(|_| Instant::now() < deadline)
            .ok_or_else(|| "did not close its output in time".to_owned())?;
        // Only a check that exited quotes its stderr, and only when it fails, so the stream is
        // read until the deadline at most; one still open then quotes nothing.
        let quoted = move || {
            let remaining = deadline.saturating_duration_since(Instant::now());
            stderr.recv_timeout(remaining).unwrap_or_default()
        };
        if !status.success() {
            return Err(failed(&format!("exited with {status}"), &quoted()));
        }
        let text = String::from_utf8_lossy(&stdout);
        let line = text
            .strip_suffix('\n')
            .map_or(&*text, |line| line.strip_suffix('\r').unwrap_or(line));
        match line {
            "yes" => Ok(Truth::Yes),
            "no" => Ok(Truth::No),
            "unknown" => Ok(Truth::Unknown),
            other => {
                let shown: String = other.chars().take(80).collect();
                Err(failed(
                    &format!("printed {shown:?}, not `yes`, `no` or `unknown`"),
                    &quoted(),
                ))
            }
        }
    }
}

impl fmt::Display for Check {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(name) = &self.name {
            return write!(f, "the check `{name}`");
        }
        let argv: Vec<&str> = std::iter::once(&self.program)
            .chain(&self.args)
            .map(String::as_str)
            .collect();
        write!(f, "the check `{}`", argv.join(" "))
    }
}

/// Reads a check's `timeout`, such as `"200ms"` or `"1s"`, which must leave the check some
/// time and be no longer than the time all of a call's checks share.
pub(crate) fn timeout(text: &str) -> Result<Duration, String> {
    let parsed = match text.strip_suffix("ms") {
        Some(millis) => millis.parse().ok().map(Duration::from_millis),
        None => text
            .strip_suffix('s')
            .and_then(|seconds| seconds.parse().ok())
            .map(Duration::from_secs),
    };
    match parsed {
        None => Err(format!(
            "`timeout` is {text:?}; write it in milliseconds or seconds, such as \"200ms\" or \"1s\""
        )),
        Some(timeout) if timeout.is_zero() => {
            Err("`timeout` is zero, which leaves the check no time to answer".to_owned())
        }
        Some(timeout) if timeout > CHECK_BUDGET => Err(format!(
            "`timeout` is {text:?}, longer than the {}s all of a call's checks share",
            CHECK_BUDGET.as_secs()
        )),
        Some(timeout) => Ok(timeout),
    }
}

/// Returns the program to start for a check's first word, or why there is none.
fn program_path(program: &str, dir: &Path) -> Result<PathBuf, String> {
    if let Some(below_home) = program.strip_prefix("~/") {
        let home = std::env::var_os("HOME")
            .ok_or("did not start, since `HOME`, where `~/` leads, is not set")?;
        return Ok(Path::new(&home).join(below_home));
    }
    // A name without a separator is left to the system, while a relative path is made
    // absolute, since where `Command` looks for it beside `current_dir` differs by platform.
    if program.contains('/') || program.contains(std::path::MAIN_SEPARATOR) {
        return Ok(dir.join(program));
    }
    Ok(PathBuf::from(program))
}

/// Which bytes of a stream to keep.
#[derive(Clone, Copy)]
enum Kept {
    /// The first so many, after which the stream is closed, which fails a program that goes on.
    Head(u64),
    /// The last so many, reading the stream to its end, so a program can print what it likes.
    Tail(usize),
}

/// Reads a child's stream on another thread, and sends the bytes it keeps once the stream
/// closes.
fn read_aside(stream: Option<impl Read + Send + 'static>, kept: Kept) -> mpsc::Receiver<Vec<u8>> {
    let (sender, receiver) = mpsc::channel();
    if let Some(mut stream) = stream {
        std::thread::spawn(move || {
            let mut output = Vec::new();
            match kept {
                Kept::Head(cap) => {
                    stream.take(cap).read_to_end(&mut output).ok();
                }
                Kept::Tail(cap) => {
                    let mut buffer = [0; 4096];
                    while let Ok(read @ 1..) = stream.read(&mut buffer) {
                        output.extend_from_slice(buffer.get(..read).unwrap_or_default());
                        let excess = output.len().saturating_sub(cap);
                        output.drain(..excess);
                    }
                }
            }
            sender.send(output).ok();
        });
    }
    receiver
}

/// Returns a failure, with the end of what the program printed on stderr.
fn failed(what: &str, stderr: &[u8]) -> String {
    let stderr = String::from_utf8_lossy(stderr);
    let stderr = stderr.trim();
    if stderr.is_empty() {
        what.to_owned()
    } else {
        format!("{what}: {stderr}")
    }
}

/// Returns the input a check reads for the view, as one line of JSON.
///
/// It holds the call as the log records it, the shell the walk read it for, and the subject
/// of the rule: the program run, or the path access, the condition is about, or neither for a
/// `call` rule.
/// A value hellnah could not work out is `null`.
pub(crate) fn input(view: &View<'_>) -> String {
    let origin = view.origin();
    let mut input = serde_json::Map::new();
    input.insert("version".to_owned(), json!(INPUT_VERSION));
    input.insert("call".to_owned(), json!(origin.request.action));
    input.insert("context".to_owned(), json!(origin.request.context));
    input.insert("shell".to_owned(), json!(origin.shell));
    match view {
        View::Run { run, dir, .. } => {
            let program = run.program.as_ref();
            let run = json!({
                "program": program.map(|program| &program.name),
                "path": program.map_or(Value::Null, |program| match &program.identity {
                    Identity::File(place) => exact(place),
                    Identity::Builtin => Value::Null,
                }),
                // Every word after the program, or none when one is unknown, since an unknown
                // word may stand for any number of words.
                "args": program.and_then(|program| {
                    program.args.iter().map(Arg::literal).collect::<Option<Vec<_>>>()
                }),
                "dir": exact(dir),
            });
            input.insert("run".to_owned(), run);
        }
        View::Access { effect, .. } => {
            let access = json!({
                "kind": effect.kind.name(),
                "name": exact(&effect.target.name),
                "path": exact(&effect.target.object),
            });
            input.insert("access".to_owned(), access);
        }
        View::Call { .. } => {}
    }
    Value::Object(input).to_string()
}

/// Returns a place that is exactly one path, as JSON.
fn exact(place: &Place) -> Value {
    match place {
        Place::Exact(path) => Value::from(path.as_str()),
        Place::Below(_) | Place::Unknown => Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::{Duration, Instant};

    use super::Check;
    use crate::truth::Truth;

    /// Returns an inline check of `argv` in `dir`.
    fn check(argv: &[&str], dir: &Path) -> Check {
        let argv = argv.iter().map(|word| (*word).to_owned()).collect();
        Check::new(argv, dir.to_owned(), None, None).unwrap()
    }

    /// Returns a check that runs `script` in the platform's shell, in `dir`.
    fn shell(script: &str, dir: &Path) -> Check {
        let argv = if cfg!(windows) {
            ["cmd", "/C", script]
        } else {
            ["sh", "-c", script]
        };
        check(&argv, dir)
    }

    /// Runs `script` in the platform's shell as a check, in the root directory, with the input
    /// `{"version":1}` and `within` to answer.
    fn script(script: &str, within: Duration) -> Result<Truth, String> {
        let root = if cfg!(windows) { r"C:\" } else { "/" };
        shell(script, Path::new(root))
            .run(|| r#"{"version":1}"#.to_owned(), Instant::now() + within)
    }

    const SECONDS: Duration = Duration::from_secs(5);

    /// A check answers `yes`, `no` or `unknown` alone on its output with exit status 0, and
    /// a failure names it.
    #[test]
    fn answers_yes_no_or_unknown() {
        assert_eq!(script("echo yes", SECONDS), Ok(Truth::Yes));
        assert_eq!(script("echo no", SECONDS), Ok(Truth::No));
        assert_eq!(script("echo unknown", SECONDS), Ok(Truth::Unknown));
        let crash = if cfg!(windows) {
            "echo boom 1>&2 & exit 3"
        } else {
            "echo yes; echo boom >&2; exit 3"
        };
        let crash = script(crash, SECONDS).unwrap_err();
        assert!(
            crash.starts_with("the check `") && crash.contains("exit") && crash.ends_with("boom"),
            "{crash}"
        );
        let other = script("echo maybe", SECONDS).unwrap_err();
        assert!(other.contains("not `yes`, `no` or `unknown`"), "{other}");
    }

    /// A check still running at the deadline is killed there, and one whose time is up
    /// before it starts never runs.
    #[test]
    fn stops_at_the_deadline() {
        // A plain name in the temporary directory, which needs no quoting in either shell.
        let dir = std::env::temp_dir();
        let marker = format!("hellnah-killed-{}", std::process::id());
        let late = shell(
            &if cfg!(windows) {
                format!("ping -n 2 127.0.0.1 >NUL & type nul > {marker} & echo yes")
            } else {
                format!("sleep 1; touch {marker}; echo yes")
            },
            &dir,
        );
        // Given the time, the check leaves the marker, so its absence below means it was killed.
        let given = late.run(String::new, Instant::now() + SECONDS);
        assert_eq!(given, Ok(Truth::Yes));
        std::fs::remove_file(dir.join(&marker)).unwrap();
        let started = Instant::now();
        let slow = late.run(String::new, started + Duration::from_millis(200));
        assert!(slow.unwrap_err().ends_with("did not answer in time"));
        assert!(started.elapsed() < Duration::from_secs(1));
        std::thread::sleep(Duration::from_millis(1500).saturating_sub(started.elapsed()));
        assert!(
            !dir.join(&marker).exists(),
            "the check outlived its deadline"
        );
        let never = check(&["true"], Path::new("/")).run(String::new, Instant::now());
        assert!(never.unwrap_err().contains("time for checks is up"));
    }

    /// The check reads its input on stdin, in the directory it is given, and the output it
    /// accepts and the stderr a failure quotes are as specified.
    #[cfg(unix)]
    #[test]
    fn reads_its_input_and_output_as_specified() {
        let sh = |text: &str| script(text, SECONDS);
        assert_eq!(sh(r#"grep -q '"version":1' && echo no"#), Ok(Truth::No));
        assert_eq!(sh("pwd | grep -qx / && echo yes"), Ok(Truth::Yes));
        assert_eq!(sh("printf 'yes\\r\\n'"), Ok(Truth::Yes));
        assert_eq!(sh("printf yes"), Ok(Truth::Yes));
        for wrong in ["echo Yes", "printf 'yes\\nno\\n'", "true"] {
            assert!(sh(wrong).is_err(), "{wrong}");
        }
        // A check may print as much as it likes on stderr, and a failure quotes the end.
        assert_eq!(
            sh("head -c 100000 /dev/zero | tr '\\0' x >&2; echo no"),
            Ok(Truth::No)
        );
        let crash = sh("head -c 100000 /dev/zero | tr '\\0' x >&2; echo last >&2; exit 1");
        let crash = crash.unwrap_err();
        assert!(crash.ends_with("xlast") && crash.len() < 700, "{crash}");
        let missing = check(&["./missing-check"], Path::new("/nonexistent"));
        let missing = missing.run(String::new, Instant::now() + SECONDS);
        assert!(missing.unwrap_err().contains("did not start"));
    }

    /// A process the check leaves behind with its output open fails the check at the deadline
    /// rather than holding the hook until it ends.
    #[cfg(unix)]
    #[test]
    fn gives_up_on_a_process_left_behind() {
        let started = Instant::now();
        let result = script("sleep 3 & echo yes", Duration::from_secs(1));
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(
            result
                .unwrap_err()
                .ends_with("did not close its output in time")
        );
    }

    /// An answer does not wait for a process the check leaves behind with its stderr open.
    #[cfg(unix)]
    #[test]
    fn answers_without_waiting_for_stderr() {
        let started = Instant::now();
        assert_eq!(
            script("sleep 3 >/dev/null & echo no", SECONDS),
            Ok(Truth::No)
        );
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    /// A relative program path starts from the check's directory, whatever the process's own.
    #[cfg(unix)]
    #[test]
    fn finds_a_relative_program_beside_the_policy() {
        let dir = std::env::temp_dir().join(format!("hellnah-check-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("checks")).unwrap();
        // A link to `echo`, since a script written here could still be open in a process
        // another test starts, which the kernel refuses to run; a multi-call coreutils reads
        // the program from the link's name.
        std::os::unix::fs::symlink("/bin/echo", dir.join("checks/echo")).unwrap();
        let answer =
            check(&["checks/echo", "yes"], &dir).run(String::new, Instant::now() + SECONDS);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(answer, Ok(Truth::Yes));
    }
}
