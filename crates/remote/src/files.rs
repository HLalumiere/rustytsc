//! Files on the clipboard, for a connection that can copy them
//! ([`Capabilities::files`](crate::Capabilities::files)).

/// The registered name Windows uses for a list of files on the clipboard.
pub const FILE_LIST_FORMAT: &str = "FileGroupDescriptorW";

/// How a paste that copies files from the server is going (see
/// [`FileCopy::uris_from_server`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Copying {
    /// Starting: `files` files (folders not counted), `bytes` in all, the first named `first`.
    Started { files: usize, bytes: u64, first: String },
    /// `done` bytes copied so far.
    Progress { done: u64 },
    /// All there; the paste goes ahead.
    Done,
    /// Stopped: the remote clipboard changed (or the session ended) first.
    Stopped,
    /// It failed: why.
    Failed(String),
}

/// A connection's file copy through the clipboard: the module's helper that turns the
/// clipboard's file lists into files and back ([`Backend::file_copy`](crate::Backend::file_copy)
/// gives it). For any thread: the conversions can take long, so the session runs them
/// on helper threads.
pub trait FileCopy: Send {
    /// Files can be pasted locally now: the clipboard is up and both sides copy files.
    fn available(&self) -> bool;

    /// The server's file list (its [`FILE_LIST_FORMAT`] data) as a local
    /// `text/uri-list` of files that can be read here; where they must be fetched first,
    /// this waits for them, telling `progress` how it goes. `None` if it isn't a valid
    /// list or the files can't be had. The module checks every name the server gave
    /// before it becomes a local path.
    ///
    /// `of` is the server's format list the data belongs to, as
    /// [`ClipboardEvent::RemoteData`](crate::ClipboardEvent::RemoteData) gave it: once the
    /// remote clipboard has moved on, nothing is asked of it.
    fn uris_from_server(&self, list: &[u8], of: u64, progress: &mut dyn FnMut(Copying)) -> Option<Vec<u8>>;

    /// A local `text/uri-list` as the file list the server asks for; the module keeps
    /// the files to answer the server's reads. `None` if no local file converts.
    fn files_for_server(&self, uri_list: &[u8]) -> Option<Vec<u8>>;
}
