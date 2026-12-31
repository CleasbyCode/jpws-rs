//! Hardened file reads — mirrors file_utils.cpp.

use crate::polyglot::{ICC_PROFILE_TEMPLATE, MAX_PROFILE_SEGMENT_SIZE};
use std::ffi::{CStr, CString};
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FileTypeCheck {
    CoverImage,
    ScriptFile,
}

const MIN_COVER_IMAGE_FILE_SIZE: usize = 134;
pub const MAX_IMAGE_FILE_SIZE: usize = 5 * 1024 * 1024;
pub const MIN_SCRIPT_FILE_SIZE: usize = 10;
pub const UTF8_BOM_SIZE: usize = 3;
// X-Twitter caps the APP2 (FFE2) ICC profile segment length field at 10 KiB
// (segment_size = profile_size - 2 = 428 + script_size + padding). Leaving no
// spare room here is safe because the only lengths whose unpadded big-endian
// sizes contain "#>" (8594 and 8610 bytes) sit well below 9812, so their
// 1-byte neutral padding cannot overflow MAX_PROFILE_SEGMENT_SIZE.
pub const MAX_SCRIPT_FILE_SIZE: usize = MAX_PROFILE_SEGMENT_SIZE + 2 - ICC_PROFILE_TEMPLATE.len();

struct OwnedFd(libc::c_int);
impl Drop for OwnedFd {
    fn drop(&mut self) {
        if self.0 >= 0 {
            unsafe { libc::close(self.0) };
        }
    }
}

fn last_errno() -> libc::c_int { unsafe { *libc::__errno_location() } }
fn set_errno(err: libc::c_int) { unsafe { *libc::__errno_location() = err }; }

fn eintr_retry(mut f: impl FnMut() -> libc::c_int) -> libc::c_int {
    loop {
        let rc = f();
        if rc >= 0 || last_errno() != libc::EINTR {
            return rc;
        }
    }
}

fn errno_msg(err: libc::c_int) -> String {
    unsafe { CStr::from_ptr(libc::strerror(err)) }.to_string_lossy().into_owned()
}

fn is_unsafe_display_codepoint(ch: char) -> bool {
    let cp = ch as u32;
    cp < 0x20 || cp == 0x7F || (0x80..=0x9F).contains(&cp)
        || matches!(cp, 0x061C | 0x200E | 0x200F | 0x2028 | 0x2029)
        || (0x202A..=0x202E).contains(&cp)
        || (0x2066..=0x2069).contains(&cp)
}

pub fn is_valid_safe_utf8(bytes: &[u8]) -> bool {
    std::str::from_utf8(bytes).is_ok_and(|s| !s.chars().any(is_unsafe_display_codepoint))
}

pub fn sanitize_for_display(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for chunk in bytes.utf8_chunks() {
        for ch in chunk.valid().chars() {
            out.push(if is_unsafe_display_codepoint(ch) { '?' } else { ch });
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

fn has_file_extension(path: &Path, exts: &[&str]) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else { return false };
    exts.iter().any(|e| ext.eq_ignore_ascii_case(e.trim_start_matches('.')))
}

fn open_no_follow_path_walk(path_bytes: &[u8], flags: libc::c_int) -> libc::c_int {
    if path_bytes.is_empty() { set_errno(libc::ENOENT); return -1; }
    let mut _owned_dir: Option<OwnedFd> = None;
    let (mut dir_fd, mut pos) = (libc::AT_FDCWD, 0usize);

    if path_bytes[0] == b'/' {
        let root_fd = eintr_retry(|| unsafe {
            libc::open(c"/".as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC)
        });
        if root_fd < 0 { return -1; }
        dir_fd = root_fd;
        _owned_dir = Some(OwnedFd(root_fd));
        while pos < path_bytes.len() && path_bytes[pos] == b'/' { pos += 1; }
        if pos == path_bytes.len() { set_errno(libc::EISDIR); return -1; }
    }

    loop {
        let rel_slash = path_bytes[pos..].iter().position(|&b| b == b'/');
        let comp = match rel_slash {
            Some(off) => &path_bytes[pos..pos + off],
            None => &path_bytes[pos..],
        };
        let Ok(comp_cstr) = CString::new(comp) else { set_errno(libc::EINVAL); return -1 };
        if rel_slash.is_none() {
            return eintr_retry(|| unsafe { libc::openat(dir_fd, comp_cstr.as_ptr(), flags) });
        }

        let mut next_pos = pos + rel_slash.unwrap() + 1;
        while next_pos < path_bytes.len() && path_bytes[next_pos] == b'/' { next_pos += 1; }
        if next_pos == path_bytes.len() { set_errno(libc::EISDIR); return -1; }

        let next = OwnedFd(eintr_retry(|| unsafe {
            libc::openat(dir_fd, comp_cstr.as_ptr(), libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        }));
        if next.0 < 0 { return -1; }
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstat(next.0, &mut st) } != 0 {
            let err = last_errno();
            drop(next);
            set_errno(err);
            return -1;
        }
        match st.st_mode & libc::S_IFMT {
            libc::S_IFLNK => { drop(next); set_errno(libc::ELOOP); return -1; }
            libc::S_IFDIR => { dir_fd = next.0; _owned_dir = Some(next); pos = next_pos; }
            _ => { drop(next); set_errno(libc::ENOTDIR); return -1; }
        }
    }
}

fn open_no_follow_no_symlinks(path_cstr: &CStr, flags: libc::c_int) -> libc::c_int {
    #[repr(C)]
    struct OpenHow { flags: u64, mode: u64, resolve: u64 }
    let how = OpenHow { flags: flags as u64, mode: 0, resolve: 0x04 };
    let fd = eintr_retry(|| unsafe {
        libc::syscall(libc::SYS_openat2, libc::AT_FDCWD, path_cstr.as_ptr(), &how as *const OpenHow, std::mem::size_of::<OpenHow>()) as libc::c_int
    });
    if fd >= 0 || last_errno() != libc::ENOSYS {
        return fd;
    }
    open_no_follow_path_walk(path_cstr.to_bytes(), flags)
}

fn read_exact_into_vec(path: &Path, fd: libc::c_int, buf: &mut Vec<u8>, expected: usize) -> Result<(), String> {
    buf.clear();
    buf.reserve_exact(expected);
    let mut filled = 0usize;
    while filled < expected {
        let chunk = (expected - filled).min(isize::MAX as usize);
        let n = unsafe { libc::read(fd, buf.as_mut_ptr().add(filled) as *mut libc::c_void, chunk) };
        if n > 0 { filled += n as usize; continue; }
        if n == 0 { return Err("Failed to read full file: unexpected EOF.".to_string()); }
        let err = last_errno();
        if err != libc::EINTR {
            return Err(format!("Failed to read file: {} ({})", sanitize_path(path), errno_msg(err)));
        }
    }
    unsafe { buf.set_len(expected) };
    Ok(())
}

fn verify_file_unchanged(path: &Path, fd: libc::c_int, expected: &libc::stat, expected_size: usize) -> Result<(), String> {
    let mut cur: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut cur) } != 0 {
        return Err(format!("Failed to stat file after read: {} ({})", sanitize_path(path), errno_msg(last_errno())));
    }
    if (cur.st_mode & libc::S_IFMT) != libc::S_IFREG {
        return Err(format!("Error: \"{}\" is no longer a regular file.", sanitize_path(path)));
    }
    if cur.st_dev != expected.st_dev || cur.st_ino != expected.st_ino || cur.st_mode != expected.st_mode
        || cur.st_size < 0 || (cur.st_size as u64) != (expected_size as u64)
        || cur.st_mtime != expected.st_mtime || cur.st_mtime_nsec != expected.st_mtime_nsec
        || cur.st_ctime != expected.st_ctime || cur.st_ctime_nsec != expected.st_ctime_nsec
    {
        return Err(format!("Error: File \"{}\" changed while it was being read.", sanitize_path(path)));
    }
    Ok(())
}

pub fn read_file(path: &Path, file_type: FileTypeCheck) -> Result<Vec<u8>, String> {
    read_file_with(path, file_type, || {})
}

fn read_file_with(path: &Path, file_type: FileTypeCheck, after_read: impl FnOnce()) -> Result<Vec<u8>, String> {
    let leaf = path.file_name().map(|n| n.as_encoded_bytes()).unwrap_or(b"");
    if leaf.is_empty() || leaf == b"." || leaf == b".." || !is_valid_safe_utf8(path.as_os_str().as_encoded_bytes()) {
        return Err("Invalid Input Error: Unsupported characters in filename arguments.".to_string());
    }

    let path_cstr = CString::new(path.as_os_str().as_encoded_bytes())
        .map_err(|_| format!("Failed to open file: {} (invalid path)", sanitize_path(path)))?;
    // O_NONBLOCK prevents open() from blocking indefinitely on a FIFO or
    // blocking device node before fstat() can enforce S_ISREG.
    let fd = OwnedFd(open_no_follow_no_symlinks(
        &path_cstr,
        libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK,
    ));
    if fd.0 < 0 {
        let err = last_errno();
        return Err(match err {
            libc::ENOENT => format!("Error: File \"{}\" not found.", sanitize_path(path)),
            libc::ELOOP => "Error: Symbolic links are not permitted.".to_string(),
            _ => format!("Failed to open file: {} ({})", sanitize_path(path), errno_msg(err)),
        });
    }

    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd.0, &mut st) } != 0 {
        return Err(format!("Failed to stat file: {} ({})", sanitize_path(path), errno_msg(last_errno())));
    }
    if (st.st_mode & libc::S_IFMT) != libc::S_IFREG {
        return Err(format!("Error: \"{}\" is not a regular file.", sanitize_path(path)));
    }
    if st.st_size <= 0 {
        return Err("Error: File is empty.".to_string());
    }
    let file_size = usize::try_from(st.st_size as u64).map_err(|_| {
        format!("Error: File \"{}\" is too large to process on this platform.", sanitize_path(path))
    })?;

    match file_type {
        FileTypeCheck::CoverImage => {
            if !has_file_extension(path, &[".jpg", ".jpeg", ".jfif"]) {
                return Err("File Type Error: Invalid image extension. Only expecting \".jpg\", \".jpeg\", or \".jfif\".".to_string());
            }
            if file_size < MIN_COVER_IMAGE_FILE_SIZE {
                return Err("File Error: Invalid image file size.".to_string());
            }
            if file_size > MAX_IMAGE_FILE_SIZE {
                return Err("Image File Error: Cover image file exceeds maximum size limit.".to_string());
            }
        }
        FileTypeCheck::ScriptFile => {
            if !has_file_extension(path, &[".ps1"]) {
                return Err("File Type Error: Invalid script extension. Only expecting \".ps1\".".to_string());
            }
            if file_size < MIN_SCRIPT_FILE_SIZE {
                return Err("Script File Error: PowerShell script is below minimum size.".to_string());
            }
            if file_size > MAX_SCRIPT_FILE_SIZE + UTF8_BOM_SIZE {
                return Err("Script File Error: PowerShell script exceeds maximum size limit.".to_string());
            }
        }
    }

    let mut buf = Vec::with_capacity(file_size);
    read_exact_into_vec(path, fd.0, &mut buf, file_size)?;
    after_read();
    verify_file_unchanged(path, fd.0, &st, file_size)?;

    if file_type == FileTypeCheck::CoverImage {
        if buf.len() < 2 || buf[0] != 0xFF || buf[1] != 0xD8 {
            return Err("File Type Error: Not a valid JPEG file (missing SOI marker).".to_string());
        }
    } else {
        let payload_size = crate::polyglot::strip_utf8_bom(&buf).len();
        if payload_size < MIN_SCRIPT_FILE_SIZE {
            return Err("Script File Error: PowerShell script is below minimum size.".to_string());
        }
        if payload_size > MAX_SCRIPT_FILE_SIZE {
            return Err("Script File Error: PowerShell script exceeds maximum size limit.".to_string());
        }
    }
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn tmp_path(name: &str) -> std::path::PathBuf { std::env::temp_dir().join(name) }

    #[test]
    fn rejects_bad_extension() {
        let p = tmp_path("jpws_test_bad_ext.txt");
        std::fs::write(&p, b"0123456789012345678901234").unwrap();
        assert_eq!(read_file(&p, FileTypeCheck::ScriptFile).unwrap_err(),
                   "File Type Error: Invalid script extension. Only expecting \".ps1\".");
    }

    #[test]
    fn rejects_tiny_script() {
        let p = tmp_path("jpws_test_tiny.ps1");
        std::fs::write(&p, b"12345").unwrap();
        assert_eq!(read_file(&p, FileTypeCheck::ScriptFile).unwrap_err(),
                   "Script File Error: PowerShell script is below minimum size.");
    }

    #[test]
    fn rejects_symlink() {
        let target = tmp_path("jpws_test_symlink_target.ps1");
        std::fs::write(&target, b"01234567890123456789").unwrap();
        let link = tmp_path("jpws_test_symlink_link.ps1");
        let _ = std::fs::remove_file(&link);
        symlink(&target, &link).unwrap();
        assert_eq!(read_file(&link, FileTypeCheck::ScriptFile).unwrap_err(),
                   "Error: Symbolic links are not permitted.");
    }

    #[test]
    fn reads_valid_script() {
        let p = tmp_path("jpws_test_valid.ps1");
        std::fs::write(&p, b"Write-Host 'hello world'").unwrap();
        assert_eq!(read_file(&p, FileTypeCheck::ScriptFile).unwrap(), b"Write-Host 'hello world'");
    }

    #[test]
    fn allows_spaces_in_filename() {
        let p = tmp_path("jpws test (1).ps1");
        std::fs::write(&p, b"Write-Host 'space name'").unwrap();
        assert_eq!(read_file(&p, FileTypeCheck::ScriptFile).unwrap(), b"Write-Host 'space name'");
    }

    #[test]
    fn rejects_missing_soi() {
        let p = tmp_path("jpws_test_no_soi.jpg");
        std::fs::write(&p, vec![0u8; 200]).unwrap();
        assert_eq!(read_file(&p, FileTypeCheck::CoverImage).unwrap_err(),
                   "File Type Error: Not a valid JPEG file (missing SOI marker).");
    }

    #[test]
    fn rejects_control_chars_in_path() {
        for p in [tmp_path("bad\x1bname.ps1"), std::path::PathBuf::from("/tmp/dir\nwith_nl/script.ps1")] {
            assert_eq!(read_file(&p, FileTypeCheck::ScriptFile).unwrap_err(),
                       "Invalid Input Error: Unsupported characters in filename arguments.");
        }
    }

    #[test]
    fn sanitizes_c1_bidi_and_invalid_utf8_and_blocks_intermediate_dir_symlink() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;

        let valid_utf8 = "café_写真_🐱.jpg";
        assert!(is_valid_safe_utf8(valid_utf8.as_bytes()));
        assert_eq!(sanitize_for_display(valid_utf8.as_bytes()), valid_utf8);
        for (raw, expected) in [
            (b"a\x1bb\x7fc".as_slice(), "a?b?c"),
            (b"a\xC2\x9B31m", "a?31m"),
            (b"a\xC2\x9D0;title", "a?0;title"),
            (b"pay\xE2\x80\xAEgpj.ps1", "pay?gpj.ps1"),
            (b"\xE2\x81\xA6x\xE2\x81\xA9", "?x?"),
            (b"\xD8\x9C\xE2\x80\x8E\xE2\x80\xA8\xE2\x80\xA9", "????"),
            (b"\xC0\xAF", "??"), (b"\xE0\x80\xAF", "???"), (b"\xF0\x80\x80\xAF", "????"),
            (b"\xED\xA0\x80", "???"), (b"\xE2\x82", "?"), (b"\xF0\x9F\x90", "?"), (b"\x9B\xFF", "??"),
        ] {
            assert_eq!(sanitize_for_display(raw), expected);
        }

        for bad in [b"/tmp/bad\xC2\x9Bcsi.ps1".as_slice(), b"/tmp/evil\xE2\x80\xAEgpj.ps1", b"/tmp/raw\xFFbyte.ps1"] {
            let path = std::path::PathBuf::from(OsString::from_vec(bad.to_vec()));
            assert_eq!(read_file(&path, FileTypeCheck::ScriptFile).unwrap_err(),
                       "Invalid Input Error: Unsupported characters in filename arguments.");
        }

        let base = tmp_path(&format!("jpws_rs_sec_dir_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (real_dir, sym_dir) = (base.join("real_dir"), base.join("sym_dir"));
        std::fs::create_dir_all(&real_dir).unwrap();
        let utf8_script = base.join("café_写真.ps1");
        std::fs::write(&utf8_script, b"Write-Host 'utf8 ok'\n").unwrap();
        assert_eq!(read_file(&utf8_script, FileTypeCheck::ScriptFile).unwrap(), b"Write-Host 'utf8 ok'\n");

        let real_script = real_dir.join("script.ps1");
        std::fs::write(&real_script, b"Write-Host 'symlink check'\n").unwrap();
        symlink(&real_dir, &sym_dir).unwrap();
        assert!(!read_file(&real_script, FileTypeCheck::ScriptFile).unwrap().is_empty());
        assert_eq!(read_file(&sym_dir.join("script.ps1"), FileTypeCheck::ScriptFile).unwrap_err(),
                   "Error: Symbolic links are not permitted.");

        let flags = libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK;
        let ok_fd = open_no_follow_path_walk(real_script.as_os_str().as_encoded_bytes(), flags);
        assert!(ok_fd >= 0);
        unsafe { libc::close(ok_fd) };

        let leaf_sym = real_dir.join("leaf_sym.ps1");
        symlink(&real_script, &leaf_sym).unwrap();
        for bad_path in [sym_dir.join("script.ps1"), leaf_sym] {
            assert!(open_no_follow_path_walk(bad_path.as_os_str().as_encoded_bytes(), flags) < 0);
            assert_eq!(last_errno(), libc::ELOOP);
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn utf8_bom_script_size_cap() {
        let p_ok = tmp_path("jpws_test_bom_9812.ps1");
        let mut content = vec![0xEF, 0xBB, 0xBF];
        content.extend(std::iter::repeat_n(b'A', MAX_SCRIPT_FILE_SIZE));
        std::fs::write(&p_ok, &content).unwrap();
        assert_eq!(read_file(&p_ok, FileTypeCheck::ScriptFile).unwrap().len(), MAX_SCRIPT_FILE_SIZE + UTF8_BOM_SIZE);

        let p_nobom_big = tmp_path("jpws_test_nobom_9813.ps1");
        std::fs::write(&p_nobom_big, vec![b'A'; MAX_SCRIPT_FILE_SIZE + 1]).unwrap();
        assert_eq!(read_file(&p_nobom_big, FileTypeCheck::ScriptFile).unwrap_err(),
                   "Script File Error: PowerShell script exceeds maximum size limit.");

        let p_bom_big = tmp_path("jpws_test_bom_9813.ps1");
        content.push(b'A');
        std::fs::write(&p_bom_big, &content).unwrap();
        assert_eq!(read_file(&p_bom_big, FileTypeCheck::ScriptFile).unwrap_err(),
                   "Script File Error: PowerShell script exceeds maximum size limit.");
    }

    #[test]
    fn read_file_rejects_size_and_mtime_changes_during_read() {
        let p = tmp_path(&format!("jpws_rs_changing_{}.ps1", std::process::id()));
        let initial = b"Write-Host 'initial-script'\n";

        // Size change mid-read must cause read_file to reject the input.
        std::fs::write(&p, initial).unwrap();
        let err_size = read_file_with(&p, FileTypeCheck::ScriptFile, || {
            let mut extended = initial.to_vec();
            extended.extend_from_slice(b"# modified\n");
            std::fs::write(&p, &extended).unwrap();
        })
        .unwrap_err();
        assert!(err_size.contains("changed while it was being read"), "got: {err_size}");

        // Mtime change mid-read with identical size must also be rejected.
        std::fs::write(&p, initial).unwrap();
        let path_cstr = CString::new(p.as_os_str().as_encoded_bytes()).unwrap();
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        assert_eq!(unsafe { libc::lstat(path_cstr.as_ptr(), &mut st) }, 0);
        let err_mtime = read_file_with(&p, FileTypeCheck::ScriptFile, || {
            let times = [
                libc::timespec { tv_sec: st.st_atime, tv_nsec: st.st_atime_nsec },
                libc::timespec { tv_sec: st.st_mtime + 2, tv_nsec: st.st_mtime_nsec },
            ];
            assert_eq!(
                unsafe { libc::utimensat(libc::AT_FDCWD, path_cstr.as_ptr(), times.as_ptr(), libc::AT_SYMLINK_NOFOLLOW) },
                0
            );
        })
        .unwrap_err();
        assert!(err_mtime.contains("changed while it was being read"), "got: {err_mtime}");

        let _ = std::fs::remove_file(&p);
    }
}
