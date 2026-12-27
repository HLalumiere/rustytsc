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

/// Decode little-endian UTF-16 held in `bytes` (lossy). The bytes need no alignment, so
/// this suits text inside a network buffer; an odd last byte is ignored.
pub(crate) fn utf16le_lossy(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
    String::from_utf16_lossy(&units)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_text_at_an_odd_address_decodes() {
        // The text placed at an odd address, as a gateway message can be.
        let mut buf = [0u8; 10];
        let at = 1 - buf.as_ptr() as usize % 2;
        buf[at..at + 8].copy_from_slice(&[b'O', 0, b'K', 0, 0xE9, 0, 0, 0]);
        let text = &buf[at..at + 8];
        assert_eq!(text.as_ptr() as usize % 2, 1);
        assert_eq!(utf16le_lossy(text), "OK\u{e9}\0");
        // An odd last byte is left out; a lone surrogate becomes U+FFFD.
        assert_eq!(utf16le_lossy(&text[..5]), "OK");
        assert_eq!(utf16le_lossy(&[0x00, 0xD8, b'A', 0]), "\u{fffd}A");
        assert_eq!(utf16le_lossy(&[]), "");
    }
}
