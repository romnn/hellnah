//! What a replay did: the programs it executed, read from an strace log, and the lasting
//! changes to writable storage, from snapshots taken before and after it.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;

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

/// Reads the executions from a log of `strace -f -qq -xx -e signal=none -e status=successful
/// -e trace=execve,execveat`, in order.
///
/// Any line that is not such an execution makes the log unusable, since a missed execution
/// would pass for one that never happened.
pub(super) fn executions(log: &str) -> Result<Vec<Event>, String> {
    log.lines()
        .map(|line| {
            let (path, argv) =
                execution(line).map_err(|problem| format!("{problem} in trace line {line:?}"))?;
            // The kernel ran the file the path resolves to, which still exists after the run
            // unless the command deleted it.
            let path = std::fs::canonicalize(&path)
                .ok()
                .and_then(|resolved| resolved.to_str().map(str::to_owned))
                .unwrap_or(path);
            Ok(Event::Exec { path, argv })
        })
        .collect()
}

/// Reads the path and argv from one log line, such as
/// `12 execve("\x2f…", ["\x67…", …], 0x7ff… /* 3 vars */) = 0`.
fn execution(line: &str) -> Result<(String, Vec<String>), String> {
    let (_pid, call) = line.trim_start().split_once(' ').ok_or("no process id")?;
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
    // A relative path, or an empty one with a descriptor, needs the process's working
    // directory or descriptors, which the log does not hold.
    if !path.starts_with('/') {
        return Err("a relative executable path".to_owned());
    }
    Ok((path, strings(argv)?))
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
/// the bookkeeping a directory gets when entries come and go in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Node {
    Directory { mode: u32 },
    File { mode: u32, contents: Vec<u8> },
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
        let contents = std::fs::read(path.as_str()).map_err(failed)?;
        snapshot.insert(path.clone(), Node::File { mode, contents });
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

    use super::{Event, executions};

    /// Quotes a string the way `strace -xx` does.
    fn quoted(text: &str) -> String {
        let mut escaped = String::from("\"");
        for byte in text.bytes() {
            write!(escaped, "\\x{byte:02x}").unwrap();
        }
        escaped + "\""
    }

    /// A log line decodes to the path and the exact argv.
    #[test]
    fn decodes_an_execution() {
        let (path, program, word) = (quoted("/no/x"), quoted("x"), quoted("a \"b"));
        let line = format!("7 execve({path}, [{program}, {word}], 0x7ffd /* 2 vars */) = 0");
        assert_eq!(
            executions(&line),
            Ok(vec![Event::exec("/no/x", &["x", "a \"b"])])
        );
    }

    /// A truncated argv, a relative path and any other line make the log unusable.
    #[test]
    fn rejects_what_it_cannot_read_fully() {
        let (path, program) = (quoted("/no/x"), quoted("x"));
        for line in [
            format!("7 execve({path}, [{program}, ...], 0x7ffd /* 2 vars */) = 0"),
            format!("7 execve({program}, [{program}], 0x7ffd /* 2 vars */) = 0"),
            "7 +++ killed by SIGKILL +++".to_owned(),
        ] {
            assert!(executions(&line).is_err(), "{line}");
        }
    }
}
