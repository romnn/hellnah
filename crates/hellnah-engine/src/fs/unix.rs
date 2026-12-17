//! What the real filesystem asks the kernel on Unix.

use crate::path::AbsPath;
use crate::truth::Truth;

pub(super) fn is_character_device(metadata: &std::fs::Metadata) -> bool {
    std::os::unix::fs::FileTypeExt::is_char_device(&metadata.file_type())
}

/// Returns whether this process may execute a file, as the kernel decides for its effective
/// user with ACLs and mount options, the way the shell's `PATH` search asks.
pub(super) fn executable(path: &AbsPath) -> Truth {
    use rustix::fs::{Access, AtFlags, CWD, accessat};
    match accessat(CWD, path.as_str(), Access::EXEC_OK, AtFlags::EACCESS) {
        Ok(()) => Truth::Yes,
        Err(rustix::io::Errno::ACCESS) => Truth::No,
        Err(_) => Truth::Unknown,
    }
}

/// Reads only a regular file: opening a FIFO, a device or a socket may block or act on
/// hardware, so the type is checked before the open, and the open file must be the one checked.
pub(super) fn head(path: &AbsPath, limit: usize) -> Option<Vec<u8>> {
    use std::io::Read as _;
    use std::os::unix::fs::MetadataExt as _;

    use rustix::fs::{Mode, OFlags, open};
    let checked = std::fs::symlink_metadata(path.as_str()).ok()?;
    if !checked.is_file() {
        return None;
    }
    // Should the path change kind after the check, the open neither follows a link nor waits.
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let file = std::fs::File::from(open(path.as_str(), flags, Mode::empty()).ok()?);
    let opened = file.metadata().ok()?;
    if !opened.is_file() || (opened.dev(), opened.ino()) != (checked.dev(), checked.ino()) {
        return None;
    }
    let mut head = Vec::new();
    file.take(u64::try_from(limit).ok()?)
        .read_to_end(&mut head)
        .ok()?;
    Some(head)
}
