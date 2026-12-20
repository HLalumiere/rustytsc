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

/// Interior NULs can't cross into C; strip them rather than failing. Built in one buffer
/// with room for the NUL, so nothing regrows and leaves a copy behind (passwords go
/// through here).
pub(crate) fn cstring(s: &str) -> CString {
    let mut v = Vec::with_capacity(s.len() + 1);
    v.extend(s.bytes().filter(|&b| b != 0));
    CString::new(v).expect("NULs removed")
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
        wipe_cstring(c);
    }
}

/// Zero a temporary C copy of a possibly secret string before freeing it.
pub(crate) fn wipe_cstring(c: CString) {
    use zeroize::Zeroize;
    c.into_bytes().zeroize();
}

/// Copy a NUL-terminated UTF-16 string (`WCHAR*`) into a Rust string (lossy). Null gives "".
///
/// # Safety
/// `p` must be null or point to a NUL-terminated UTF-16 string.
pub(crate) unsafe fn wide_to_string(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0;
    while *p.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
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
