//! What the real filesystem knows without a Unix kernel to ask: no character devices, no
//! answer on whether a file may run, and no file contents.

use crate::path::AbsPath;
use crate::truth::Truth;

pub(super) const fn is_character_device(_: &std::fs::Metadata) -> bool {
    false
}

pub(super) const fn executable(_: &AbsPath) -> Truth {
    Truth::Unknown
}

pub(super) const fn head(_: &AbsPath, _: usize) -> Option<Vec<u8>> {
    None
}
