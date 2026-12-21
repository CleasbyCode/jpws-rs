//! Hardened file reads — mirrors file_utils.cpp.

use crate::polyglot::{ICC_PROFILE_TEMPLATE, MAX_PROFILE_SEGMENT_SIZE};
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FileTypeCheck {
    CoverImage,
    ScriptFile,
}

// Size limits from common.h / file_utils.cpp
const MIN_COVER_IMAGE_FILE_SIZE: usize = 134;
pub const MAX_IMAGE_FILE_SIZE: usize = 5 * 1024 * 1024;
pub const MIN_SCRIPT_FILE_SIZE: usize = 10;
pub const UTF8_BOM_SIZE: usize = 3;
// The script is embedded inside the ICC profile segment, which is capped at
// MAX_PROFILE_SEGMENT_SIZE. The segment size field is measured from just after
// the 2-byte length field, so the full segment is (segment_size + 2) bytes; the
// fixed ICC_PROFILE_TEMPLATE contributes its length of that. What remains is the
// largest script that still fits: (10240 + 2) - 430 = 9812 bytes.
// Mirrors MAX_SCRIPT_FILE_SIZE in common.h.
pub const MAX_SCRIPT_FILE_SIZE: usize = MAX_PROFILE_SEGMENT_SIZE + 2 - ICC_PROFILE_TEMPLATE.len();

/// Code points unsafe in terminal diagnostics or filenames: ASCII C0/DEL,
/// Unicode C1 controls (e.g. U+009B CSI, U+009D OSC), BiDi directional overrides
/// and isolates, and line/paragraph breaks. Mirrors `isUnsafeDisplayCodepoint`.
fn is_unsafe_display_codepoint(ch: char) -> bool {
    let cp = ch as u32;
    cp < 0x20
        || cp == 0x7F
        || (0x80..=0x9F).contains(&cp)
        || cp == 0x061C
        || cp == 0x200E
        || cp == 0x200F
        || (0x202A..=0x202E).contains(&cp)
        || cp == 0x2028
        || cp == 0x2029
        || (0x2066..=0x2069).contains(&cp)
}

/// True iff `bytes` is valid UTF-8 containing no unsafe display/filename code points.
/// Mirrors `isValidSafeUtf8` in common.h.
pub fn is_valid_safe_utf8(bytes: &[u8]) -> bool {
    std::str::from_utf8(bytes).is_ok_and(|s| !s.chars().any(is_unsafe_display_codepoint))
}

/// Neutralize C0/C1 controls, DEL, BiDi overrides/isolates, line/paragraph breaks,
/// and ill-formed UTF-8 (one '?' per Unicode maximal ill-formed subpart).
/// Mirrors `sanitizeForDisplay` in common.h.
pub fn sanitize_for_display(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for chunk in bytes.utf8_chunks() {
        for ch in chunk.valid().chars() {
            if is_unsafe_display_codepoint(ch) {
                out.push('?');
            } else {
                out.push(ch);
            }
        }
        if !chunk.invalid().is_empty() {
            out.push('?');
        }
    }
    out
}

fn sanitize_path(path: &Path) -> String {
    sanitize_for_display(path.as_os_str().as_encoded_bytes())
}

/// Rejects empty / "." / ".." leaf filenames, ill-formed UTF-8, and any unsafe
/// control or BiDi spoofing code points in the full path.
/// Mirrors `hasValidFilename` in file_utils.cpp.
fn has_valid_filename(path: &Path) -> bool {
    let filename = match path.file_name() {
        Some(n) => n.as_encoded_bytes(),
        None => return false,
    };
    if filename.is_empty() || filename == b"." || filename == b".." {
        return false;
    }
    is_valid_safe_utf8(path.as_os_str().as_encoded_bytes())
}

/// ASCII case-insensitive extension comparison (includes the dot, e.g. ".jpg").
fn has_file_extension(path: &Path, exts: &[&str]) -> bool {
    let ext = match path.extension() {
        // extension() strips the dot; we need to re-add it for comparison
        Some(e) => e.to_string_lossy().into_owned(),
        None => return false,
    };
    exts.iter().any(|expected| {
        // expected includes the dot, ext does NOT — strip the dot from expected
        let expected_no_dot = expected.trim_start_matches('.');
        ext.len() == expected_no_dot.len()
            && ext
                .bytes()
                .zip(expected_no_dot.bytes())
                .all(|(a, b)| a.eq_ignore_ascii_case(&b))
    })
}

/// Validate extension + size for cover image. Mirrors validateCoverImageFile().
fn validate_cover_image(path: &Path, file_size: usize) -> Result<(), String> {
    if !has_file_extension(path, &[".jpg", ".jpeg", ".jfif"]) {
        return Err(
            "File Type Error: Invalid image extension. Only expecting \".jpg\", \".jpeg\", or \".jfif\".".to_string(),
        );
    }
    if file_size < MIN_COVER_IMAGE_FILE_SIZE {
        return Err("File Error: Invalid image file size.".to_string());
    }
    if file_size > MAX_IMAGE_FILE_SIZE {
        return Err(
            "Image File Error: Cover image file exceeds maximum size limit.".to_string(),
        );
    }
    Ok(())
}

/// Validate extension + size for PowerShell script. Mirrors validateScriptFile().
fn validate_script_file(path: &Path, file_size: usize) -> Result<(), String> {
    if !has_file_extension(path, &[".ps1"]) {
        return Err(
            "File Type Error: Invalid script extension. Only expecting \".ps1\".".to_string(),
        );
    }
    if file_size < MIN_SCRIPT_FILE_SIZE {
        return Err("Script File Error: PowerShell script is below minimum size.".to_string());
    }
    if file_size > MAX_SCRIPT_FILE_SIZE + UTF8_BOM_SIZE {
        return Err(
            "Script File Error: PowerShell script exceeds maximum size limit.".to_string(),
        );
    }
    Ok(())
}

/// Fallback component-by-component `openat(O_NOFOLLOW)` walk when `openat2`
/// is unavailable (ENOSYS). Rejects symlinks in every intermediate directory
/// component as well as the final leaf with ELOOP.
fn open_no_follow_path_walk(path_bytes: &[u8], flags: libc::c_int) -> libc::c_int {
    if path_bytes.is_empty() {
        unsafe { *libc::__errno_location() = libc::ENOENT };
        return -1;
    }

    struct OwnedFd(libc::c_int);
    impl Drop for OwnedFd {
        fn drop(&mut self) {
            if self.0 >= 0 {
                unsafe { libc::close(self.0) };
            }
        }
    }

    let mut _owned_dir: Option<OwnedFd> = None;
    let mut dir_fd = libc::AT_FDCWD;
    let mut pos = 0usize;

    if path_bytes[0] == b'/' {
        let root_fd = loop {
            let fd = unsafe {
                libc::open(
                    c"/".as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
                )
            };
            if fd >= 0 || unsafe { *libc::__errno_location() } != libc::EINTR {
                break fd;
            }
        };
        if root_fd < 0 {
            return -1;
        }
        dir_fd = root_fd;
        _owned_dir = Some(OwnedFd(root_fd));
        while pos < path_bytes.len() && path_bytes[pos] == b'/' {
            pos += 1;
        }
        if pos == path_bytes.len() {
            unsafe { *libc::__errno_location() = libc::EISDIR };
            return -1;
        }
    }

    loop {
        let rel_slash = path_bytes[pos..].iter().position(|&b| b == b'/');
        let is_last = rel_slash.is_none();
        let comp = match rel_slash {
            Some(off) => &path_bytes[pos..pos + off],
            None => &path_bytes[pos..],
        };
        let Ok(comp_cstr) = std::ffi::CString::new(comp) else {
            unsafe { *libc::__errno_location() = libc::EINVAL };
            return -1;
        };

        if is_last {
            return loop {
                let fd = unsafe { libc::openat(dir_fd, comp_cstr.as_ptr(), flags) };
                if fd >= 0 || unsafe { *libc::__errno_location() } != libc::EINTR {
                    break fd;
                }
            };
        }

        let mut next_pos = pos + rel_slash.unwrap() + 1;
        while next_pos < path_bytes.len() && path_bytes[next_pos] == b'/' {
            next_pos += 1;
        }
        if next_pos == path_bytes.len() {
            unsafe { *libc::__errno_location() = libc::EISDIR };
            return -1;
        }

        let next_fd = loop {
            let fd = unsafe {
                libc::openat(
                    dir_fd,
                    comp_cstr.as_ptr(),
                    libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
            if fd >= 0 || unsafe { *libc::__errno_location() } != libc::EINTR {
                break fd;
            }
        };
        if next_fd < 0 {
            return -1;
        }
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstat(next_fd, &mut st) } != 0 {
            let err = unsafe { *libc::__errno_location() };
            unsafe { libc::close(next_fd) };
            unsafe { *libc::__errno_location() = err };
            return -1;
        }
        let ftype = st.st_mode & libc::S_IFMT;
        if ftype == libc::S_IFLNK {
            unsafe { libc::close(next_fd) };
            unsafe { *libc::__errno_location() = libc::ELOOP };
            return -1;
        }
        if ftype != libc::S_IFDIR {
            unsafe { libc::close(next_fd) };
            unsafe { *libc::__errno_location() = libc::ENOTDIR };
            return -1;
        }

        dir_fd = next_fd;
        _owned_dir = Some(OwnedFd(next_fd));
        pos = next_pos;
    }
}

/// Attempt Linux `openat2(AT_FDCWD, path, RESOLVE_NO_SYMLINKS)` to reject
/// symlinks in any intermediate directory component as well as the leaf,
/// falling back to component-by-component `openat` walking when `openat2`
/// returns ENOSYS.
fn open_no_follow_no_symlinks(path_cstr: &std::ffi::CStr, flags: libc::c_int) -> libc::c_int {
    #[repr(C)]
    struct OpenHow {
        flags: u64,
        mode: u64,
        resolve: u64,
    }
    const RESOLVE_NO_SYMLINKS: u64 = 0x04;

    let how = OpenHow {
        flags: flags as u64,
        mode: 0,
        resolve: RESOLVE_NO_SYMLINKS,
    };
    let fd = loop {
        let rc = unsafe {
            libc::syscall(
                libc::SYS_openat2,
                libc::AT_FDCWD,
                path_cstr.as_ptr(),
                &how as *const OpenHow,
                std::mem::size_of::<OpenHow>(),
            ) as libc::c_int
        };
        if rc >= 0 || unsafe { *libc::__errno_location() } != libc::EINTR {
            break rc;
        }
    };
    if fd >= 0 || unsafe { *libc::__errno_location() } != libc::ENOSYS {
        return fd;
    }

    open_no_follow_path_walk(path_cstr.to_bytes(), flags)
}

/// Open the file with O_RDONLY|O_CLOEXEC|O_NOFOLLOW|O_NONBLOCK (and
/// RESOLVE_NO_SYMLINKS via openat2 on Linux); return fd + initial stat.
/// Mirrors openRegularFileNoFollow().
fn open_regular_file_no_follow(
    path: &Path,
) -> Result<(libc::c_int, libc::stat), String> {
    use libc::{O_CLOEXEC, O_NOFOLLOW, O_NONBLOCK, O_RDONLY};

    let path_cstr = match std::ffi::CString::new(path.as_os_str().as_encoded_bytes()) {
        Ok(s) => s,
        Err(_) => {
            return Err(format!(
                "Failed to open file: {} (invalid path)",
                sanitize_path(path)
            ))
        }
    };

    let flags = O_RDONLY | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK;
    let fd = open_no_follow_no_symlinks(&path_cstr, flags);
    if fd < 0 {
        let err = unsafe { *libc::__errno_location() };
        if err == libc::ENOENT {
            return Err(format!("Error: File \"{}\" not found.", sanitize_path(path)));
        }
        if err == libc::ELOOP {
            return Err("Error: Symbolic links are not permitted.".to_string());
        }
        let msg = unsafe {
            std::ffi::CStr::from_ptr(libc::strerror(err))
                .to_string_lossy()
                .into_owned()
        };
        return Err(format!("Failed to open file: {} ({})", sanitize_path(path), msg));
    }

    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut st) } != 0 {
        let err = unsafe { *libc::__errno_location() };
        unsafe { libc::close(fd) };
        let msg = unsafe {
            std::ffi::CStr::from_ptr(libc::strerror(err))
                .to_string_lossy()
                .into_owned()
        };
        return Err(format!("Failed to stat file: {} ({})", sanitize_path(path), msg));
    }

    if !libc_stat_is_regular(&st) {
        unsafe { libc::close(fd) };
        return Err(format!("Error: \"{}\" is not a regular file.", sanitize_path(path)));
    }

    Ok((fd, st))
}

fn libc_stat_is_regular(st: &libc::stat) -> bool {
    (st.st_mode & libc::S_IFMT) == libc::S_IFREG
}

fn file_size_from_stat(path: &Path, st: &libc::stat) -> Result<usize, String> {
    if st.st_size <= 0 {
        return Err("Error: File is empty.".to_string());
    }
    usize::try_from(st.st_size as u64).map_err(|_| {
        format!(
            "Error: File \"{}\" is too large to process on this platform.",
            sanitize_path(path)
        )
    })
}

/// EINTR-safe read of exactly `expected_len` bytes into uninitialized capacity,
/// setting `buf`'s length only after every byte has been written.
/// Mirrors C++ `readExact` without redundant pre-zeroing.
fn read_exact_into_vec(
    path: &Path,
    fd: libc::c_int,
    buf: &mut Vec<u8>,
    expected_len: usize,
) -> Result<(), String> {
    buf.clear();
    buf.reserve_exact(expected_len);
    let mut filled = 0usize;
    while filled < expected_len {
        let chunk = (expected_len - filled).min(isize::MAX as usize);
        let dst = unsafe { buf.as_mut_ptr().add(filled) as *mut libc::c_void };
        let n = unsafe { libc::read(fd, dst, chunk) };
        if n > 0 {
            filled += n as usize;
            continue;
        }
        if n == 0 {
            return Err("Failed to read full file: unexpected EOF.".to_string());
        }
        let err = unsafe { *libc::__errno_location() };
        if err == libc::EINTR {
            continue;
        }
        let msg = unsafe {
            std::ffi::CStr::from_ptr(libc::strerror(err))
                .to_string_lossy()
                .into_owned()
        };
        return Err(format!("Failed to read file: {} ({})", sanitize_path(path), msg));
    }
    // SAFETY: all `expected_len` bytes in [0..expected_len) were initialized by libc::read.
    unsafe { buf.set_len(expected_len) };
    Ok(())
}

/// Re-stat after read; compare dev/ino/mode/size/mtim/ctim. Mirrors verifyFileUnchanged().
fn verify_file_unchanged(
    path: &Path,
    fd: libc::c_int,
    expected: &libc::stat,
    expected_size: usize,
) -> Result<(), String> {
    let mut cur: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut cur) } != 0 {
        let err = unsafe { *libc::__errno_location() };
        let msg = unsafe {
            std::ffi::CStr::from_ptr(libc::strerror(err))
                .to_string_lossy()
                .into_owned()
        };
        return Err(format!(
            "Failed to stat file after read: {} ({})",
            sanitize_path(path),
            msg
        ));
    }

    if !libc_stat_is_regular(&cur) {
        return Err(format!(
            "Error: \"{}\" is no longer a regular file.",
            sanitize_path(path)
        ));
    }

    // libc::stat on Linux exposes st_mtime/st_mtime_nsec and st_ctime/st_ctime_nsec
    // (not st_mtim/st_ctim timespec structs).
    let changed = cur.st_dev != expected.st_dev
        || cur.st_ino != expected.st_ino
        || cur.st_mode != expected.st_mode
        || cur.st_size < 0
        || (cur.st_size as u64) != (expected_size as u64)
        || cur.st_mtime != expected.st_mtime
        || cur.st_mtime_nsec != expected.st_mtime_nsec
        || cur.st_ctime != expected.st_ctime
        || cur.st_ctime_nsec != expected.st_ctime_nsec;

    if changed {
        return Err(format!(
            "Error: File \"{}\" changed while it was being read.",
            sanitize_path(path)
        ));
    }
    Ok(())
}

/// Public API: read a file with full validation. Mirrors readFile() in file_utils.cpp.
pub fn read_file(path: &Path, file_type: FileTypeCheck) -> Result<Vec<u8>, String> {
    if !has_valid_filename(path) {
        return Err(
            "Invalid Input Error: Unsupported characters in filename arguments.".to_string(),
        );
    }

    let (fd, st) = open_regular_file_no_follow(path)?;

    // Wrap fd in a guard so it's closed on early return.
    struct FdGuard(libc::c_int);
    impl Drop for FdGuard {
        fn drop(&mut self) {
            unsafe { libc::close(self.0) };
        }
    }
    let _guard = FdGuard(fd);

    let file_size = file_size_from_stat(path, &st)?;

    // Validate extension + size before reading.
    match file_type {
        FileTypeCheck::CoverImage => validate_cover_image(path, file_size)?,
        FileTypeCheck::ScriptFile => validate_script_file(path, file_size)?,
    }

    let mut buf = Vec::with_capacity(file_size);
    read_exact_into_vec(path, fd, &mut buf, file_size)?;
    verify_file_unchanged(path, fd, &st, file_size)?;

    // Cover image: SOI marker check.
    if file_type == FileTypeCheck::CoverImage {
        if buf.len() < 2 || buf[0] != 0xFF || buf[1] != 0xD8 {
            return Err("File Type Error: Not a valid JPEG file (missing SOI marker).".to_string());
        }
    } else if file_type == FileTypeCheck::ScriptFile {
        let payload_size = crate::polyglot::strip_utf8_bom(&buf).len();
        if payload_size < MIN_SCRIPT_FILE_SIZE {
            return Err("Script File Error: PowerShell script is below minimum size.".to_string());
        }
        if payload_size > MAX_SCRIPT_FILE_SIZE {
            return Err(
                "Script File Error: PowerShell script exceeds maximum size limit.".to_string(),
            );
        }
    }

    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn tmp_path(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(name)
    }

    #[test]
    fn rejects_bad_extension() {
        let p = tmp_path("jpws_test_bad_ext.txt");
        std::fs::write(&p, b"0123456789012345678901234").unwrap();
        let err = read_file(&p, FileTypeCheck::ScriptFile).unwrap_err();
        assert_eq!(
            err,
            "File Type Error: Invalid script extension. Only expecting \".ps1\"."
        );
    }

    #[test]
    fn rejects_tiny_script() {
        let p = tmp_path("jpws_test_tiny.ps1");
        std::fs::write(&p, b"12345").unwrap(); // 5 bytes < 10
        let err = read_file(&p, FileTypeCheck::ScriptFile).unwrap_err();
        assert_eq!(
            err,
            "Script File Error: PowerShell script is below minimum size."
        );
    }

    #[test]
    fn rejects_symlink() {
        let target = tmp_path("jpws_test_symlink_target.ps1");
        std::fs::write(&target, b"01234567890123456789").unwrap();
        let link = tmp_path("jpws_test_symlink_link.ps1");
        let _ = std::fs::remove_file(&link);
        symlink(&target, &link).unwrap();
        let err = read_file(&link, FileTypeCheck::ScriptFile).unwrap_err();
        assert_eq!(err, "Error: Symbolic links are not permitted.");
    }

    #[test]
    fn reads_valid_script() {
        let p = tmp_path("jpws_test_valid.ps1");
        let content = b"Write-Host 'hello world'"; // 24 bytes >= 10
        std::fs::write(&p, content).unwrap();
        let result = read_file(&p, FileTypeCheck::ScriptFile).unwrap();
        assert_eq!(result, content);
    }

    #[test]
    fn allows_spaces_in_filename() {
        let p = tmp_path("jpws test (1).ps1");
        let content = b"Write-Host 'space name'";
        std::fs::write(&p, content).unwrap();
        let result = read_file(&p, FileTypeCheck::ScriptFile).unwrap();
        assert_eq!(result, content);
    }

    #[test]
    fn rejects_missing_soi() {
        let p = tmp_path("jpws_test_no_soi.jpg");
        // 200 bytes of zeros — no FF D8 SOI marker
        std::fs::write(&p, vec![0u8; 200]).unwrap();
        let err = read_file(&p, FileTypeCheck::CoverImage).unwrap_err();
        assert_eq!(
            err,
            "File Type Error: Not a valid JPEG file (missing SOI marker)."
        );
    }

    #[test]
    fn rejects_control_chars_in_path() {
        let p = tmp_path("bad\x1bname.ps1");
        let err = read_file(&p, FileTypeCheck::ScriptFile).unwrap_err();
        assert_eq!(
            err,
            "Invalid Input Error: Unsupported characters in filename arguments."
        );
        let parent_bad = std::path::PathBuf::from("/tmp/dir\nwith_nl/script.ps1");
        let err = read_file(&parent_bad, FileTypeCheck::ScriptFile).unwrap_err();
        assert_eq!(
            err,
            "Invalid Input Error: Unsupported characters in filename arguments."
        );
    }

    #[test]
    fn sanitizes_c1_bidi_and_invalid_utf8_and_blocks_intermediate_dir_symlink() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;

        let valid_utf8 = "café_写真_🐱.jpg";
        assert!(is_valid_safe_utf8(valid_utf8.as_bytes()));
        assert_eq!(sanitize_for_display(valid_utf8.as_bytes()), valid_utf8);

        assert_eq!(sanitize_for_display(b"a\x1bb\x7fc"), "a?b?c");
        assert_eq!(sanitize_for_display(b"a\xC2\x9B31m"), "a?31m");
        assert_eq!(sanitize_for_display(b"a\xC2\x9D0;title"), "a?0;title");
        assert_eq!(sanitize_for_display(b"pay\xE2\x80\xAEgpj.ps1"), "pay?gpj.ps1");
        assert_eq!(sanitize_for_display(b"\xE2\x81\xA6x\xE2\x81\xA9"), "?x?");
        assert_eq!(
            sanitize_for_display(b"\xD8\x9C\xE2\x80\x8E\xE2\x80\xA8\xE2\x80\xA9"),
            "????"
        );
        assert_eq!(sanitize_for_display(b"\xC0\xAF"), "??");
        assert_eq!(sanitize_for_display(b"\xE0\x80\xAF"), "???");
        assert_eq!(sanitize_for_display(b"\xF0\x80\x80\xAF"), "????");
        assert_eq!(sanitize_for_display(b"\xED\xA0\x80"), "???");
        assert_eq!(sanitize_for_display(b"\xE2\x82"), "?");
        assert_eq!(sanitize_for_display(b"\xF0\x9F\x90"), "?");
        assert_eq!(sanitize_for_display(b"\x9B\xFF"), "??");

        for bad in [
            b"/tmp/bad\xC2\x9Bcsi.ps1".as_slice(),
            b"/tmp/evil\xE2\x80\xAEgpj.ps1".as_slice(),
            b"/tmp/raw\xFFbyte.ps1".as_slice(),
        ] {
            let path = std::path::PathBuf::from(OsString::from_vec(bad.to_vec()));
            assert_eq!(
                read_file(&path, FileTypeCheck::ScriptFile).unwrap_err(),
                "Invalid Input Error: Unsupported characters in filename arguments."
            );
        }

        let base = tmp_path(&format!("jpws_rs_sec_dir_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let real_dir = base.join("real_dir");
        let sym_dir = base.join("sym_dir");
        std::fs::create_dir_all(&real_dir).unwrap();
        let utf8_script = base.join("café_写真.ps1");
        std::fs::write(&utf8_script, b"Write-Host 'utf8 ok'\n").unwrap();
        assert_eq!(
            read_file(&utf8_script, FileTypeCheck::ScriptFile).unwrap(),
            b"Write-Host 'utf8 ok'\n"
        );

        let real_script = real_dir.join("script.ps1");
        std::fs::write(&real_script, b"Write-Host 'symlink check'\n").unwrap();
        symlink(&real_dir, &sym_dir).unwrap();
        assert!(!read_file(&real_script, FileTypeCheck::ScriptFile).unwrap().is_empty());
        assert_eq!(
            read_file(&sym_dir.join("script.ps1"), FileTypeCheck::ScriptFile).unwrap_err(),
            "Error: Symbolic links are not permitted."
        );

        // Also exercise the component-by-component openat fallback directly.
        let flags = libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK;
        let ok_fd = open_no_follow_path_walk(real_script.as_os_str().as_encoded_bytes(), flags);
        assert!(ok_fd >= 0);
        unsafe { libc::close(ok_fd) };

        let sym_path = sym_dir.join("script.ps1");
        let bad_fd = open_no_follow_path_walk(sym_path.as_os_str().as_encoded_bytes(), flags);
        assert!(bad_fd < 0);
        assert_eq!(unsafe { *libc::__errno_location() }, libc::ELOOP);

        let leaf_sym = real_dir.join("leaf_sym.ps1");
        symlink(&real_script, &leaf_sym).unwrap();
        let bad_leaf = open_no_follow_path_walk(leaf_sym.as_os_str().as_encoded_bytes(), flags);
        assert!(bad_leaf < 0);
        assert_eq!(unsafe { *libc::__errno_location() }, libc::ELOOP);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn utf8_bom_script_size_cap() {
        let p_ok = tmp_path("jpws_test_bom_9812.ps1");
        let mut content = vec![0xEF, 0xBB, 0xBF];
        content.extend(std::iter::repeat_n(b'A', MAX_SCRIPT_FILE_SIZE));
        std::fs::write(&p_ok, &content).unwrap();
        assert_eq!(
            read_file(&p_ok, FileTypeCheck::ScriptFile).unwrap().len(),
            MAX_SCRIPT_FILE_SIZE + UTF8_BOM_SIZE
        );

        let p_nobom_big = tmp_path("jpws_test_nobom_9813.ps1");
        std::fs::write(&p_nobom_big, vec![b'A'; MAX_SCRIPT_FILE_SIZE + 1]).unwrap();
        assert_eq!(
            read_file(&p_nobom_big, FileTypeCheck::ScriptFile).unwrap_err(),
            "Script File Error: PowerShell script exceeds maximum size limit."
        );

        let p_bom_big = tmp_path("jpws_test_bom_9813.ps1");
        content.push(b'A');
        std::fs::write(&p_bom_big, &content).unwrap();
        assert_eq!(
            read_file(&p_bom_big, FileTypeCheck::ScriptFile).unwrap_err(),
            "Script File Error: PowerShell script exceeds maximum size limit."
        );
    }
}
