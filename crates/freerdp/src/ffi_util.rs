use std::ffi::{c_char, CStr, CString};

extern "C" {
    fn strdup(s: *const c_char) -> *mut c_char;
    fn free(p: *mut std::ffi::c_void);
}

/// Borrow a C string with static lifetime (for strings owned by the library itself).
///
/// # Safety
/// `p` must be null or point to a NUL-terminated string that is never freed.
pub(crate) unsafe fn cstr_static(p: *const c_char) -> &'static str {
    if p.is_null() {
        return "";
    }
    CStr::from_ptr(p).to_str().unwrap_or("")
}

/// Copy a C string into an owned Rust string (lossy). Null gives `None`.
///
/// # Safety
/// `p` must be null or a valid NUL-terminated string.
pub(crate) unsafe fn cstr_opt(p: *const c_char) -> Option<String> {
    if p.is_null() {
        None
    } else {
        Some(CStr::from_ptr(p).to_string_lossy().into_owned())
    }
}

/// Interior NULs can't cross into C; strip them rather than failing.
pub(crate) fn cstring(s: &str) -> CString {
    CString::new(s.replace('\0', "")).expect("NULs removed")
}

/// Replace a `char**` out-parameter with a malloc'ed copy of `value` (FreeRDP frees it with `free`).
///
/// # Safety
/// `slot` must be null or a valid pointer to a pointer that is null or was allocated by malloc.
pub(crate) unsafe fn replace_c_string(slot: *mut *mut c_char, value: Option<&str>) {
    if slot.is_null() {
        return;
    }
    if !(*slot).is_null() {
        free((*slot).cast());
        *slot = std::ptr::null_mut();
    }
    if let Some(v) = value {
        let c = cstring(v);
        *slot = strdup(c.as_ptr());
    }
}

/// Zero the memory of a C string in place before it gets freed (passwords).
///
/// # Safety
/// `p` must be null or a valid, writable NUL-terminated string.
pub(crate) unsafe fn wipe_c_string(p: *mut c_char) {
    if p.is_null() {
        return;
    }
    let len = CStr::from_ptr(p).to_bytes().len();
    std::ptr::write_bytes(p, 0, len);
}
