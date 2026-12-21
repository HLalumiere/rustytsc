//! rustytsc's connections directory (docs/PLAN.md, "The app" §3): one encrypted file
//! holding a tree of groups and connections with their settings and passwords, opened by
//! a key in the desktop keyring or a password, with settings inherited down the tree.

pub mod crypto;
pub mod format;
pub mod import;
pub mod keyring;
pub mod resolve;
pub mod store;
pub mod tree;

pub use resolve::{Account, Origin};
pub use store::{default_path, DerivedPassword, Secrets, Store};
pub use tree::{Credentials, Directory, Kind, Node, NodeId, Value};

use std::path::{Path, PathBuf};

/// The file at `path`, refused (`Invalid`, naming `what` it should have been) when it is
/// larger than `cap` bytes, without reading more than that.
pub(crate) fn read_capped(path: &Path, cap: u64, what: &str) -> Result<Vec<u8>, Error> {
    use std::io::Read;
    let io = |e| Error::Io(path.into(), e);
    let too_large = || Error::Invalid(format!("{}: too large to be {what} (over {} KiB)", path.display(), cap / 1024));
    let f = std::fs::File::open(path).map_err(io)?;
    let size = f.metadata().map_err(io)?.len();
    if size > cap {
        return Err(too_large());
    }
    // Read through the cap, not the size: the file may grow meanwhile.
    let mut bytes = Vec::with_capacity(size as usize);
    f.take(cap + 1).read_to_end(&mut bytes).map_err(io)?;
    if bytes.len() as u64 > cap {
        return Err(too_large());
    }
    Ok(bytes)
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}: {1}")]
    Io(PathBuf, #[source] std::io::Error),
    #[error("this isn't a rustytsc directory file")]
    NotADirectory,
    #[error("this directory was written by a newer rustytsc (format {0})")]
    UnsupportedVersion(u16),
    #[error("the directory file is cut short")]
    Truncated,
    #[error("the directory file is damaged: {0}")]
    Damaged(String),
    #[error("the directory file was changed or damaged: its contents don't match its checksum")]
    Tampered,
    #[error("the password is wrong")]
    WrongPassword,
    #[error("the directory needs its password")]
    NeedPassword,
    #[error("the keyring: {0}")]
    Keyring(String),
    #[error("the directory file changed on disk since it was opened")]
    ChangedOnDisk,
    #[error("the directory's password was changed elsewhere since it was opened here, so this version wasn't saved; open the directory again")]
    KeysChangedOnDisk,
    #[error("its older backups couldn't be moved to its new password, so the old one may still open them (the directory itself was saved, and the next save tries again): {0}")]
    BackupsNotRekeyed(String),
    #[error("{0} already exists")]
    Exists(PathBuf),
    #[error("nothing in the directory is called {0:?}")]
    NotFound(String),
    #[error("more than one entry in the directory is called {0:?}")]
    Ambiguous(String),
    #[error("{0}")]
    Invalid(String),
}
