//! Files pasted into the machine: its agent takes them (into its user's downloads, or onto
//! the desktop), and has no way to ask for them, so the user's own paste sends them
//! ([`remote::Backend::paste`]). Only the names of the files on the clipboard come this way;
//! the library reads the files.

use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use glib::translate::{from_glib_full, ToGlibPtr};
use glib::Object;
use gio::prelude::*;
use spice_sys::{Library, Pointer};

/// What the clipboard's list holds: files, and how many things that can't be sent (folders,
/// files that aren't on this computer).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Listed {
    pub files: Vec<PathBuf>,
    pub left_out: usize,
}

impl Listed {
    fn of(uri_list: &[u8]) -> Self {
        let mut listed = Self::default();
        for uri in String::from_utf8_lossy(uri_list).lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            match glib::filename_from_uri(uri) {
                // (A pipe or a device would be read for ever.)
                Ok((path, _)) if path.is_file() => listed.files.push(path),
                _ => listed.left_out += 1,
            }
        }
        listed
    }

    /// As it goes through the session, from the thread that looked at the files.
    fn pack(&self) -> Vec<u8> {
        let mut packed = self.left_out.to_string().into_bytes();
        for f in &self.files {
            packed.push(0);
            packed.extend_from_slice(f.as_os_str().as_bytes());
        }
        packed
    }

    pub fn unpack(packed: &[u8]) -> Self {
        let mut parts = packed.split(|b| *b == 0);
        let left_out = parts.next().and_then(|n| std::str::from_utf8(n).ok()?.parse().ok()).unwrap_or(0);
        Self { files: parts.map(|p| OsString::from_vec(p.to_vec()).into()).collect(), left_out }
    }
}

/// The clipboard's files one way: the machine offers none of its own.
pub struct Files;

impl remote::FileCopy for Files {
    fn available(&self) -> bool {
        false
    }

    fn uris_from_server(&self, _: &[u8], _: u64, _: &mut dyn FnMut(remote::Copying) -> bool) -> Option<Vec<u8>> {
        None
    }

    fn files_for_server(&self, uri_list: &[u8]) -> Option<Vec<u8>> {
        Some(Listed::of(uri_list).pack())
    }
}

/// Send `files` to the machine by its main channel. `progress` hears the bytes sent, and
/// `done` how it ended, both on this thread.
pub fn send(library: &'static Library, main: &Object, files: &[impl AsRef<Path>], progress: impl Fn(u64) + 'static, done: impl FnOnce(Result<(), String>) + 'static) {
    struct Sending {
        library: &'static Library,
        progress: Rc<dyn Fn(u64)>,
        done: Box<dyn FnOnce(Result<(), String>)>,
    }
    unsafe extern "C" fn went(sent: i64, _all: i64, data: Pointer) {
        // SAFETY: the box given with the call, which `ended` frees, after the last of these.
        let progress = unsafe { &*data.cast::<Sending>() }.progress.clone();
        // (Nothing may unwind into the library.)
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| progress(sent.max(0) as u64)));
    }
    unsafe extern "C" fn ended(main: *mut glib::gobject_ffi::GObject, result: *mut gio::ffi::GAsyncResult, data: Pointer) {
        // SAFETY: the box given with the call, which the library ends once.
        let sending = unsafe { Box::from_raw(data.cast::<Sending>()) };
        let mut error = std::ptr::null_mut();
        // SAFETY: the callback's own arguments.
        let worked = unsafe { (sending.library.file_copied)(main, result, &mut error) } != 0;
        // SAFETY: an error is ours to free.
        let why = (!error.is_null()).then(|| unsafe { from_glib_full::<_, glib::Error>(error) }.to_string());
        let how = if worked && why.is_none() { Ok(()) } else { Err(why.unwrap_or_else(|| "the machine didn't take them".into())) };
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (sending.done)(how)));
    }
    let files: Vec<gio::File> = files.iter().map(gio::File::for_path).collect();
    let mut sources: Vec<*mut gio::ffi::GFile> = files.iter().map(|f| f.as_ptr()).chain([std::ptr::null_mut()]).collect();
    let data = Box::into_raw(Box::new(Sending { library, progress: Rc::new(progress), done: Box::new(done) }));
    // SAFETY: the main channel, held by the caller; a list that ends in a null, whose files
    // the library takes references of; `data` as above.
    unsafe { (library.file_copy)(main.to_glib_none().0, sources.as_mut_ptr(), 0, std::ptr::null_mut(), Some(went), data.cast(), Some(ended), data.cast()) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_goes_through_the_session_with_only_what_can_be_sent() {
        let dir = std::env::temp_dir().join(format!("rustytsc-paste-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("folder")).unwrap();
        for name in ["a b.txt", "é.txt"] {
            std::fs::write(dir.join(name), "x").unwrap();
        }
        let at = dir.display();
        let list = format!("# a comment\r\nfile://{at}/a%20b.txt\r\nfile://{at}/%C3%A9.txt\r\nfile://{at}/folder\r\nfile://{at}/gone\r\nsftp://host/x\r\nfile:///dev/null\r\n");
        let listed = Listed::of(list.as_bytes());
        assert_eq!(listed, Listed { files: vec![dir.join("a b.txt"), dir.join("é.txt")], left_out: 4 });
        assert_eq!(Listed::unpack(&listed.pack()), listed);
        assert_eq!(Listed::unpack(&Listed::of(b"").pack()), Listed::default());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
