//! Shared-memory buffers: a sealed-size memfd, and a mapping of it.

use std::io;
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd};

/// A new memfd of `size` bytes, close-on-exec, never executable, its size sealed so the other end can't
/// shrink it under a mapping.
pub fn create(name: &str, size: usize) -> io::Result<OwnedFd> {
    let name = std::ffi::CString::new(name).map_err(|_| io::Error::other("a NUL in the name"))?;
    // SAFETY: a valid C string; the result is checked.
    let mut fd = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING | libc::MFD_NOEXEC_SEAL) };
    // Before Linux 6.3 there is no such thing as one that can't be executed.
    if fd < 0 && io::Error::last_os_error().raw_os_error() == Some(libc::EINVAL) {
        // SAFETY: as above.
        fd = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING) };
    }
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a new descriptor we own.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: plain calls on our descriptor.
    if unsafe { libc::ftruncate(fd.as_raw_fd(), size as libc::off_t) } < 0 {
        return Err(io::Error::last_os_error());
    }
    if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_ADD_SEALS, libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_SEAL) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(fd)
}

/// A file's size.
pub fn size(fd: BorrowedFd<'_>) -> io::Result<usize> {
    // SAFETY: stat is plain data, filled by the call.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd.as_raw_fd(), &mut st) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(st.st_size as usize)
}

/// A shared mapping of a buffer, unmapped when dropped.
pub struct Mapping {
    ptr: *mut u8,
    len: usize,
}

// SAFETY: the mapping is plain memory owned by this value.
unsafe impl Send for Mapping {}

impl Mapping {
    /// Map `len` bytes of `fd`, writable or not. Refuses a file smaller than `len`, or
    /// one not sealed against shrinking (only memfds can be), so a peer can't make reads
    /// past its end fault (SIGBUS), now or by truncating it later.
    pub fn new(fd: BorrowedFd<'_>, len: usize, writable: bool) -> io::Result<Mapping> {
        // SAFETY: a plain query on a descriptor we borrow.
        let seals = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GET_SEALS) };
        if seals < 0 || seals & libc::F_SEAL_SHRINK == 0 {
            return Err(io::Error::other("buffer not sealed against shrinking"));
        }
        if len == 0 || size(fd)? < len {
            return Err(io::Error::other("buffer smaller than announced"));
        }
        let prot = if writable { libc::PROT_READ | libc::PROT_WRITE } else { libc::PROT_READ };
        // SAFETY: a fresh shared mapping of a file at least `len` long.
        let ptr = unsafe { libc::mmap(std::ptr::null_mut(), len, prot, libc::MAP_SHARED, fd.as_raw_fd(), 0) };
        if ptr == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(Mapping { ptr: ptr as *mut u8, len })
    }

    pub fn as_slice(&self) -> &[u8] {
        // SAFETY: mapped for `len` bytes while self lives.
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }

    /// The bytes, to write (the mapping must be writable).
    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        // SAFETY: as above, and `&mut self` makes it the only view here.
        unsafe { std::slice::from_raw_parts_mut(self.ptr, self.len) }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: our own mapping.
        unsafe { libc::munmap(self.ptr as *mut _, self.len) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsFd;

    #[test]
    fn a_sealed_buffer_keeps_its_size() {
        let fd = create("t", 4096).unwrap();
        assert_eq!(size(fd.as_fd()).unwrap(), 4096);
        // SAFETY: plain call; it must fail on a sealed file.
        assert!(unsafe { libc::ftruncate(fd.as_raw_fd(), 16) } < 0);
        assert!(Mapping::new(fd.as_fd(), 8192, false).is_err(), "longer than the file");
        let mut m = Mapping::new(fd.as_fd(), 4096, true).unwrap();
        m.as_mut_slice()[4095] = 1;
        assert_eq!(Mapping::new(fd.as_fd(), 4096, false).unwrap().as_slice()[4095], 1);
    }

    /// A buffer is data only, where the kernel can say so.
    #[test]
    fn a_buffer_cant_be_executed() {
        let name = std::ffi::CString::new("t").unwrap();
        // SAFETY: a plain call; the descriptor is owned at once.
        let raw = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC | libc::MFD_NOEXEC_SEAL) };
        if raw < 0 {
            return; // before Linux 6.3
        }
        // SAFETY: a new descriptor.
        drop(unsafe { OwnedFd::from_raw_fd(raw) });
        let fd = create("t", 4096).unwrap();
        let mode = std::os::unix::fs::PermissionsExt::mode(&std::fs::File::from(fd).metadata().unwrap().permissions());
        assert_eq!(mode & 0o111, 0);
    }

    /// A buffer its sender could still shrink is refused (issue #12).
    #[test]
    fn an_unsealed_buffer_is_refused() {
        let name = std::ffi::CString::new("t").unwrap();
        // SAFETY: plain calls; the descriptor is owned at once.
        let fd = unsafe { OwnedFd::from_raw_fd(libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC)) };
        assert_eq!(unsafe { libc::ftruncate(fd.as_raw_fd(), 4096) }, 0);
        assert!(Mapping::new(fd.as_fd(), 4096, false).is_err(), "unsealed memfd");
        let file = std::fs::File::open("/proc/self/exe").unwrap();
        assert!(Mapping::new(file.as_fd(), 16, false).is_err(), "not a memfd");
    }
}
