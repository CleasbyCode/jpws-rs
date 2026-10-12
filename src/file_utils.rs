//! Hardened file reads — mirrors file_utils.cpp.

use crate::polyglot::{ICC_PROFILE_TEMPLATE, MAX_PROFILE_SEGMENT_SIZE};
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FileTypeCheck {
    CoverImage,
    ScriptFile,
}

// Size limits from file_utils.cpp
const MIN_COVER_IMAGE_FILE_SIZE: usize = 134;
const MAX_COVER_IMAGE_FILE_SIZE: usize = 5 * 1024 * 1024;
const MIN_SCRIPT_FILE_SIZE: usize = 10;
// The script is embedded inside the ICC profile segment, which is capped at
// MAX_PROFILE_SEGMENT_SIZE. The segment size field is measured from just after
// the 2-byte length field, so the full segment is (segment_size + 2) bytes; the
// fixed ICC_PROFILE_TEMPLATE contributes its length of that. What remains is the
// largest script that still fits: (10240 + 2) - 430 = 9812 bytes.
// Mirrors MAX_SCRIPT_FILE_SIZE in common.h.
pub const MAX_SCRIPT_FILE_SIZE: usize = MAX_PROFILE_SEGMENT_SIZE + 2 - ICC_PROFILE_TEMPLATE.len();

/// Returns true if every character in the basename is in [A-Za-z0-9.\-_@%].
/// Mirrors hasValidFilename() in file_utils.cpp.
fn has_valid_filename(path: &Path) -> bool {
    let filename = match path.file_name() {
        Some(n) => n.to_string_lossy(),
        None => return false,
    };
    if filename.is_empty() {
        return false;
    }
    filename.bytes().all(|c| {
        c.is_ascii_alphanumeric() || c == b'.' || c == b'-' || c == b'_' || c == b'@' || c == b'%'
    })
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
    if file_size > MAX_COVER_IMAGE_FILE_SIZE {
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
    if file_size > MAX_SCRIPT_FILE_SIZE {
        return Err(
            "Script File Error: PowerShell script exceeds maximum size limit.".to_string(),
        );
    }
    Ok(())
}

/// Open the file with O_RDONLY|O_CLOEXEC|O_NOFOLLOW; return fd + initial stat.
/// Mirrors openRegularFileNoFollow() + fileSizeFromStat().
fn open_regular_file_no_follow(
    path: &Path,
) -> Result<(libc::c_int, libc::stat), String> {
    use libc::{O_CLOEXEC, O_NOFOLLOW, O_RDONLY};

    let path_cstr = match std::ffi::CString::new(path.as_os_str().as_encoded_bytes()) {
        Ok(s) => s,
        Err(_) => {
            return Err(format!(
                "Failed to open file: {} (invalid path)",
                path.display()
            ))
        }
    };

    let fd = unsafe { libc::open(path_cstr.as_ptr(), O_RDONLY | O_CLOEXEC | O_NOFOLLOW) };
    if fd < 0 {
        let err = unsafe { *libc::__errno_location() };
        if err == libc::ENOENT {
            return Err(format!("Error: File \"{}\" not found.", path.display()));
        }
        if err == libc::ELOOP {
            return Err("Error: Symbolic links are not permitted.".to_string());
        }
        let msg = unsafe {
            std::ffi::CStr::from_ptr(libc::strerror(err))
                .to_string_lossy()
                .into_owned()
        };
        return Err(format!("Failed to open file: {} ({})", path.display(), msg));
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
        return Err(format!("Failed to stat file: {} ({})", path.display(), msg));
    }

    if !libc_stat_is_regular(&st) {
        unsafe { libc::close(fd) };
        return Err(format!("Error: \"{}\" is not a regular file.", path.display()));
    }

    Ok((fd, st))
}

fn libc_stat_is_regular(st: &libc::stat) -> bool {
    (st.st_mode & libc::S_IFMT) == libc::S_IFREG
}

fn file_size_from_stat(_path: &Path, st: &libc::stat) -> Result<usize, String> {
    if st.st_size <= 0 {
        return Err("Error: File is empty.".to_string());
    }
    // st_size is off_t (i64 on 64-bit Linux); usize is also 64-bit here
    Ok(st.st_size as usize)
}

/// EINTR-safe read of exactly `buf.len()` bytes. Mirrors readExact().
fn read_exact(path: &Path, fd: libc::c_int, buf: &mut [u8]) -> Result<(), String> {
    let mut remaining = buf;
    while !remaining.is_empty() {
        let n = unsafe {
            libc::read(
                fd,
                remaining.as_mut_ptr() as *mut libc::c_void,
                remaining.len(),
            )
        };
        if n > 0 {
            remaining = &mut remaining[n as usize..];
            continue;
        }
        if n == 0 {
            return Err("Failed to read full file: unexpected EOF.".to_string());
        }
        // n < 0
        let err = unsafe { *libc::__errno_location() };
        if err == libc::EINTR {
            continue;
        }
        let msg = unsafe {
            std::ffi::CStr::from_ptr(libc::strerror(err))
                .to_string_lossy()
                .into_owned()
        };
        return Err(format!("Failed to read file: {} ({})", path.display(), msg));
    }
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
            path.display(),
            msg
        ));
    }

    if !libc_stat_is_regular(&cur) {
        return Err(format!(
            "Error: \"{}\" is no longer a regular file.",
            path.display()
        ));
    }

    // libc::stat on Linux exposes st_mtime/st_mtime_nsec and st_ctime/st_ctime_nsec
    // (not st_mtim/st_ctim timespec structs).
    let changed = cur.st_dev != expected.st_dev
        || cur.st_ino != expected.st_ino
        || cur.st_mode != expected.st_mode
        || cur.st_size < 0
        || (cur.st_size as usize) != expected_size
        || cur.st_mtime != expected.st_mtime
        || cur.st_mtime_nsec != expected.st_mtime_nsec
        || cur.st_ctime != expected.st_ctime
        || cur.st_ctime_nsec != expected.st_ctime_nsec;

    if changed {
        return Err(format!(
            "Error: File \"{}\" changed while it was being read.",
            path.display()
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

    let mut buf = vec![0u8; file_size];
    read_exact(path, fd, &mut buf)?;
    verify_file_unchanged(path, fd, &st, file_size)?;

    // Cover image: SOI marker check.
    if file_type == FileTypeCheck::CoverImage
        && (buf.len() < 2 || buf[0] != 0xFF || buf[1] != 0xD8)
    {
        return Err("File Type Error: Not a valid JPEG file (missing SOI marker).".to_string());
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
    fn rejects_invalid_filename_chars() {
        // Space in basename triggers the filename check before open.
        let p = tmp_path("bad name.ps1");
        let err = read_file(&p, FileTypeCheck::ScriptFile).unwrap_err();
        assert_eq!(
            err,
            "Invalid Input Error: Unsupported characters in filename arguments."
        );
    }
}
