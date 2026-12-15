//! `MultiByteToWideChar` / `WideCharToMultiByte` with `CP_UTF8`, for Linux's 32-bit `wchar_t`.
use std::ffi::{CStr, c_char};

/// UTF-8 to UTF-32. Ill-formed input becomes U+FFFD, as Windows does without
/// `MB_ERR_INVALID_CHARS`. `terminated` appends the terminating zero the caller counted.
pub fn utf8_to_wide(bytes: &[u8], terminated: bool) -> Vec<u32> {
    let mut out: Vec<u32> = String::from_utf8_lossy(bytes).chars().map(u32::from).collect();
    if terminated {
        out.push(0);
    }
    out
}

/// UTF-32 to UTF-8. Surrogates and values past U+10FFFF become U+FFFD.
pub fn wide_to_utf8(units: &[u32], terminated: bool) -> Vec<u8> {
    let mut out = String::with_capacity(units.len());
    for &u in units {
        out.push(char::from_u32(u).unwrap_or(char::REPLACEMENT_CHARACTER));
    }
    let mut out = out.into_bytes();
    if terminated {
        out.push(0);
    }
    out
}

/// The Win32 counting rule: without a buffer, the units needed; with one too small, 0
/// (`ERROR_INSUFFICIENT_BUFFER`); otherwise the units written.
pub fn fit<T: Copy>(converted: &[T], out: Option<&mut [T]>) -> i32 {
    let Ok(n) = i32::try_from(converted.len()) else {
        return 0;
    };
    match out {
        None => n,
        Some(buf) if buf.is_empty() => n,
        Some(buf) if buf.len() < converted.len() => 0,
        Some(buf) => {
            buf[..converted.len()].copy_from_slice(converted);
            n
        }
    }
}

/// # Safety
/// `input` holds `n` bytes, or is nul-terminated when `n` is negative; `out` holds `cap` units.
unsafe fn input<'a, T>(input: *const T, n: i32, len: impl FnOnce() -> usize) -> Option<(&'a [T], bool)> {
    if input.is_null() || n == 0 {
        return None;
    }
    let (count, terminated) = if n < 0 { (len(), true) } else { (n as usize, false) };
    // SAFETY: the caller's promise.
    Some((unsafe { std::slice::from_raw_parts(input, count) }, terminated))
}

/// # Safety
/// `out` holds `cap` units when it is not null.
unsafe fn output<'a, T>(out: *mut T, cap: i32) -> Option<&'a mut [T]> {
    // SAFETY: the caller's promise.
    (!out.is_null() && cap > 0).then(|| unsafe { std::slice::from_raw_parts_mut(out, cap as usize) })
}

/// `MultiByteToWideChar(CP_UTF8, 0, input, n, out, cap)`.
///
/// # Safety
/// As [`input`] and [`output`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vhshim_utf8_to_wide(src: *const c_char, n: i32, out: *mut u32, cap: i32) -> i32 {
    if cap < 0 {
        return 0;
    }
    // SAFETY: the caller's promise about `src` and `n`.
    let Some((bytes, terminated)) =
        (unsafe { input(src.cast::<u8>(), n, || CStr::from_ptr(src).count_bytes()) })
    else {
        return 0;
    };
    let wide = utf8_to_wide(bytes, terminated);
    // SAFETY: the caller's promise about `out` and `cap`.
    fit(&wide, unsafe { output(out, cap) })
}

/// `WideCharToMultiByte(CP_UTF8, 0, input, n, out, cap, nullptr, nullptr)`.
///
/// # Safety
/// As [`input`] and [`output`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vhshim_wide_to_utf8(src: *const u32, n: i32, out: *mut c_char, cap: i32) -> i32 {
    if cap < 0 {
        return 0;
    }
    let len = || {
        let mut i = 0;
        // SAFETY: nul-terminated, the caller's promise.
        while unsafe { *src.add(i) } != 0 {
            i += 1;
        }
        i
    };
    // SAFETY: the caller's promise about `src` and `n`.
    let Some((units, terminated)) = (unsafe { input(src, n, len) }) else {
        return 0;
    };
    let bytes = wide_to_utf8(units, terminated);
    // SAFETY: the caller's promise about `out` and `cap`.
    fit(&bytes, unsafe { output(out.cast::<u8>(), cap) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversions_keep_text_and_replace_what_is_ill_formed() {
        let cases: [(&str, &[u8], &[u32]); 4] = [
            ("ascii", b"Ab", &[0x41, 0x62]),
            ("multibyte", "ñ€😀".as_bytes(), &[0xF1, 0x20AC, 0x1F600]),
            ("truncated", b"a\xE2\x82", &[0x61, 0xFFFD]),
            ("stray continuation", b"\x80z", &[0xFFFD, 0x7A]),
        ];
        for (name, utf8, utf32) in cases {
            assert_eq!(utf8_to_wide(utf8, false), utf32, "case {name}");
        }
        let back: [(&str, &[u32], &str); 3] = [
            ("multibyte", &[0xF1, 0x20AC, 0x1F600], "ñ€😀"),
            ("surrogate", &[0xD800, 0x41], "\u{FFFD}A"),
            ("past the last plane", &[0x110000], "\u{FFFD}"),
        ];
        for (name, utf32, utf8) in back {
            assert_eq!(wide_to_utf8(utf32, false), utf8.as_bytes(), "case {name}");
        }
    }

    #[test]
    fn a_negative_length_counts_and_writes_the_terminator() {
        let src = c"hé";
        // SAFETY: a nul-terminated literal; no output buffer.
        let needed = unsafe { vhshim_utf8_to_wide(src.as_ptr(), -1, std::ptr::null_mut(), 0) };
        assert_eq!(needed, 3);
        let mut buf = [7u32; 3];
        // SAFETY: a buffer of exactly the needed size.
        let wrote = unsafe { vhshim_utf8_to_wide(src.as_ptr(), -1, buf.as_mut_ptr(), 3) };
        assert_eq!((wrote, buf), (3, [0x68, 0xE9, 0]));
        let wide = [0x68u32, 0xE9, 0];
        let mut narrow = [1 as c_char; 4];
        // SAFETY: a terminated wide string and a 4-byte buffer.
        let wrote = unsafe { vhshim_wide_to_utf8(wide.as_ptr(), -1, narrow.as_mut_ptr(), 4) };
        assert_eq!(wrote, 4);
        assert_eq!(narrow.map(|c| c as u8), [b'h', 0xC3, 0xA9, 0]);
    }

    #[test]
    fn a_buffer_too_small_writes_nothing_and_reports_zero() {
        // (units converted, buffer size or none) -> (result, buffer after)
        let cases: [(&str, Option<usize>, i32, [u8; 3]); 4] = [
            ("query", None, 2, [9, 9, 9]),
            ("empty buffer is a query", Some(0), 2, [9, 9, 9]),
            ("short", Some(1), 0, [9, 9, 9]),
            ("exact", Some(2), 2, [1, 2, 9]),
        ];
        for (name, cap, want, after) in cases {
            let mut buf = [9u8; 3];
            let got = fit(&[1u8, 2], cap.map(|c| &mut buf[..c]));
            assert_eq!((got, buf), (want, after), "case {name}");
        }
    }
}
