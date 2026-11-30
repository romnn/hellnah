//! What a replay did: the programs it executed, read from an strace log, and the lasting
//! changes to writable storage, from snapshots taken before and after it.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::time::SystemTime;

use crate::path::AbsPath;

/// One thing a replay did that the engine must have predicted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Event {
    /// A successful execution of the file at `path`, resolved through symlinks, with `argv`.
    Exec { path: String, argv: Vec<String> },
    /// An entry that is new or differs afterwards.
    Write(AbsPath),
    /// An entry that is gone afterwards.
    Delete(AbsPath),
}

impl Event {
    pub(super) fn exec(path: &str, argv: &[&str]) -> Self {
        Self::Exec {
            path: path.to_owned(),
            argv: argv.iter().map(|&word| word.to_owned()).collect(),
        }
    }

    pub(super) fn write(path: &str) -> Self {
        Self::Write(absolute(path))
    }

    pub(super) fn delete(path: &str) -> Self {
        Self::Delete(absolute(path))
    }
}

pub(super) fn absolute(path: &str) -> AbsPath {
    AbsPath::parse(path).unwrap_or_else(|| panic!("{path} is not absolute"))
}

/// One successful execution in a trace.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Exec {
    pub(super) pid: u32,
    pub(super) argv: Vec<String>,
    /// The file that ran, resolved through symlinks, or why it cannot be known after the run.
    pub(super) file: Result<String, String>,
}

/// Reads the executions from a log of `strace -f -qq -xx -e signal=none -e status=successful
/// -e trace=execve,execveat`, in order.
///
/// Any line that is not such an execution makes the log unusable, since a missed execution
/// would pass for one that never happened.
/// An executable path that is relative, or leads through `writable` storage, which the
/// command may have changed after the execution, leaves only the file unknown.
pub(super) fn executions(log: &str, writable: &[&str]) -> Result<Vec<Exec>, String> {
    log.lines()
        .map(|line| {
            let (pid, path, argv) =
                execution(line).map_err(|problem| format!("{problem} in trace line {line:?}"))?;
            // A relative path, or an empty one with a descriptor, needs the process's working
            // directory or descriptors, which the log does not hold.
            let file = if path.starts_with('/') {
                fixed_file(&path, writable)
            } else {
                Err(format!("the relative executable path {path:?}"))
            };
            Ok(Exec { pid, argv, file })
        })
        .collect()
}

/// Resolves an executable path through its symlinks, one step at a time, as the kernel did.
///
/// Every step must stay outside the writable storage and `/proc`, since only the rest of the
/// filesystem is certain to read after the run the way it did at the execution: `/proc`
/// resolves for the observer, so `/proc/self/exe` would name the harness.
fn fixed_file(path: &str, writable: &[&str]) -> Result<String, String> {
    let mut resolved = AbsPath::root();
    // The components still to resolve, the next one last.
    let mut pending: Vec<String> = path.split('/').rev().map(str::to_owned).collect();
    let mut links = 0;
    while let Some(component) = pending.pop() {
        let next = match component.as_str() {
            "" | "." => continue,
            ".." => resolved.parent(),
            name => resolved.child(name),
        };
        if writable
            .iter()
            .chain(&["/proc"])
            .any(|root| next.is_at_or_below(&absolute(root)))
        {
            return Err(format!(
                "the executable path reaches {next}, which can change"
            ));
        }
        let Ok(target) = std::fs::read_link(next.as_str()) else {
            resolved = next;
            continue;
        };
        links += 1;
        let target = target.to_str().ok_or("a non-UTF-8 link target")?;
        if links > 40 || target.is_empty() {
            return Err(format!("{path} does not resolve"));
        }
        if target.starts_with('/') {
            resolved = AbsPath::root();
        }
        pending.extend(target.split('/').rev().map(str::to_owned));
    }
    Ok(resolved.to_string())
}

/// Reads the path and argv from one log line, such as
/// `12 execve("\x2f…", ["\x67…", …], 0x7ff… /* 3 vars */) = 0`.
fn execution(line: &str) -> Result<(u32, String, Vec<String>), String> {
    let (pid, call) = line.trim_start().split_once(' ').ok_or("no process id")?;
    let pid = pid.parse().map_err(|_| "no process id")?;
    let call = call.trim_start();
    let call = call
        .strip_prefix("execve(")
        .or_else(|| call.strip_prefix("execveat("))
        .ok_or("not an execution")?
        .strip_suffix(") = 0")
        .ok_or("not a successful call")?;
    // With -xx every string is hex escapes, so quotes, brackets and dots are all syntax.
    if call.contains("...") {
        return Err("a truncated string or argv".to_owned());
    }
    let (head, rest) = call.split_once('[').ok_or("no argv")?;
    let (argv, _environment) = rest.split_once(']').ok_or("no end of argv")?;
    let [path] = <[String; 1]>::try_from(strings(head)?).map_err(|_| "no single path")?;
    Ok((pid, path, strings(argv)?))
}

/// Decodes the quoted strings in a piece of a log line, written as `\xHH` escapes.
fn strings(text: &str) -> Result<Vec<String>, String> {
    let pieces: Vec<&str> = text.split('"').collect();
    if pieces.len().is_multiple_of(2) {
        return Err("an unterminated string".to_owned());
    }
    pieces
        .iter()
        .skip(1)
        .step_by(2)
        .map(|escaped| {
            let bytes = escaped
                .split("\\x")
                .skip(1)
                .map(|hex| u8::from_str_radix(hex, 16).map_err(|err| err.to_string()))
                .collect::<Result<Vec<u8>, String>>()?;
            String::from_utf8(bytes).map_err(|err| err.to_string())
        })
        .collect()
}

/// What a snapshot keeps of an entry: what a lasting change alters, without access times or
/// the times a directory gets when entries come and go in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Node {
    Directory {
        mode: u32,
    },
    File {
        mode: u32,
        modified: SystemTime,
        contents: Vec<u8>,
    },
    Link(String),
}

/// Every entry below the snapshot roots, by path.
pub(super) type Snapshot = BTreeMap<AbsPath, Node>;

/// Records every entry at or below `roots`, without following symlinks.
pub(super) fn snapshot(roots: &[&str]) -> Result<Snapshot, String> {
    let mut snapshot = Snapshot::new();
    for root in roots {
        record(&absolute(root), &mut snapshot)?;
    }
    Ok(snapshot)
}

fn record(path: &AbsPath, snapshot: &mut Snapshot) -> Result<(), String> {
    let failed = |err: std::io::Error| format!("cannot snapshot {path}: {err}");
    let metadata = std::fs::symlink_metadata(path.as_str()).map_err(failed)?;
    let mode = metadata.permissions().mode();
    if metadata.is_symlink() {
        let target = std::fs::read_link(path.as_str()).map_err(failed)?;
        let target = target
            .to_str()
            .ok_or(format!("{path} links to a non-UTF-8 path"))?;
        snapshot.insert(path.clone(), Node::Link(target.to_owned()));
    } else if metadata.is_dir() {
        snapshot.insert(path.clone(), Node::Directory { mode });
        for entry in std::fs::read_dir(path.as_str()).map_err(failed)? {
            let name = entry.map_err(failed)?.file_name();
            let name = name
                .to_str()
                .ok_or(format!("{path} holds a non-UTF-8 name"))?;
            record(&path.child(name), snapshot)?;
        }
    } else {
        let modified = metadata.modified().map_err(failed)?;
        let contents = std::fs::read(path.as_str()).map_err(failed)?;
        let file = Node::File {
            mode,
            modified,
            contents,
        };
        snapshot.insert(path.clone(), file);
    }
    Ok(())
}

/// Returns the lasting changes between two snapshots: a new or different entry is a write and
/// a vanished one is a deletion.
pub(super) fn changes(before: &Snapshot, after: &Snapshot) -> Vec<Event> {
    let written = after
        .iter()
        .filter(|&(path, node)| before.get(path) != Some(node))
        .map(|(path, _)| Event::Write(path.clone()));
    let deleted = before
        .keys()
        .filter(|path| !after.contains_key(*path))
        .map(|path| Event::Delete(path.clone()));
    written.chain(deleted).collect()
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;
    use std::fs::{File, FileTimes};
    use std::time::{Duration, SystemTime};

    use super::{Event, Exec, changes, executions, snapshot};

    /// Quotes a string the way `strace -xx` does.
    fn quoted(text: &str) -> String {
        let mut escaped = String::from("\"");
        for byte in text.bytes() {
            write!(escaped, "\\x{byte:02x}").unwrap();
        }
        escaped + "\""
    }

    /// A log line decodes to the process, the exact argv and the file.
    #[test]
    fn decodes_an_execution() {
        let (path, program, word) = (quoted("/no/x"), quoted("x"), quoted("a \"b"));
        let line = format!("7 execve({path}, [{program}, {word}], 0x7ffd /* 2 vars */) = 0");
        let exec = Exec {
            pid: 7,
            argv: vec!["x".to_owned(), "a \"b".to_owned()],
            file: Ok("/no/x".to_owned()),
        };
        assert_eq!(executions(&line, &[]), Ok(vec![exec]));
    }

    /// A truncated argv or any other line makes the log unusable.
    #[test]
    fn rejects_what_it_cannot_read_fully() {
        let (path, program) = (quoted("/no/x"), quoted("x"));
        for line in [
            format!("7 execve({path}, [{program}, ...], 0x7ffd /* 2 vars */) = 0"),
            "7 +++ killed by SIGKILL +++".to_owned(),
        ] {
            assert!(executions(&line, &[]).is_err(), "{line}");
        }
    }

    /// A relative path, a path in writable storage and one through `/proc`, which resolves
    /// for the observer rather than for the process that ran, leave the file unknown.
    #[test]
    fn leaves_a_changeable_file_unknown() {
        let program = quoted("x");
        for path in ["x", "/no/x", "/proc/self/exe"] {
            let path = quoted(path);
            let line = format!("7 execve({path}, [{program}], 0x7ffd /* 2 vars */) = 0");
            let execs = executions(&line, &["/no"]).unwrap();
            assert!(
                matches!(execs.as_slice(), [Exec { file: Err(_), .. }]),
                "{line}"
            );
        }
    }

    /// A file whose modification time alone changes is written, while reading it, which
    /// moves only its access time, changes nothing.
    #[test]
    fn sees_a_changed_modification_time() {
        let root = std::env::temp_dir().join(format!("hellnah-snapshot-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let file = root.join("f");
        std::fs::write(&file, "same").unwrap();
        let roots = [root.to_str().unwrap()];
        let before = snapshot(&roots).unwrap();
        let earlier = SystemTime::now() - Duration::from_secs(3600);
        let handle = File::options().write(true).open(&file).unwrap();
        handle
            .set_times(FileTimes::new().set_accessed(earlier))
            .unwrap();
        let read = snapshot(&roots).unwrap();
        handle
            .set_times(FileTimes::new().set_modified(earlier))
            .unwrap();
        let touched = snapshot(&roots).unwrap();
        std::fs::remove_dir_all(&root).unwrap();

        assert_eq!(changes(&before, &read), []);
        assert_eq!(
            changes(&before, &touched),
            [Event::write(file.to_str().unwrap())]
        );
    }
}
