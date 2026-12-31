//! Atomic, no-replace output publication — mirrors C++ `writeOutputFile`.

use std::ffi::{CStr, CString};

const OUTPUT_MODE: libc::mode_t = libc::S_IRUSR | libc::S_IWUSR;
const MAX_OUTPUT_ATTEMPTS: usize = 64;

fn last_errno() -> libc::c_int {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::EIO)
}

fn eintr_retry(mut f: impl FnMut() -> libc::c_int) -> libc::c_int {
    loop {
        let rc = f();
        if rc >= 0 || last_errno() != libc::EINTR {
            return rc;
        }
    }
}

fn strerror(errno: libc::c_int) -> String {
    unsafe { CStr::from_ptr(libc::strerror(errno)) }.to_string_lossy().into_owned()
}

fn write_error(prefix: &str, errno: libc::c_int) -> String {
    format!("{prefix}: {}", strerror(errno))
}

fn c_string(text: &str) -> Result<CString, String> {
    CString::new(text.as_bytes()).map_err(|_| "Write Error: Invalid output filename.".to_string())
}

fn random_52bit_suffix() -> Result<u64, String> {
    const MASK: u64 = (1u64 << 52) - 1;
    let fd = eintr_retry(|| unsafe { libc::open(c"/dev/urandom".as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC) });
    if fd < 0 {
        return Err("Write Error: Unable to open /dev/urandom for random suffix.".to_string());
    }
    let _guard = DirFd(fd);
    let (mut buf, mut filled) = ([0u8; 8], 0usize);
    while filled < buf.len() {
        let n = unsafe { libc::read(fd, buf[filled..].as_mut_ptr() as *mut libc::c_void, buf.len() - filled) };
        if n > 0 {
            filled += n as usize;
        } else if n == 0 {
            return Err("Write Error: Unexpected EOF reading /dev/urandom.".to_string());
        } else if last_errno() != libc::EINTR {
            return Err("Write Error: Failed to read /dev/urandom.".to_string());
        }
    }
    Ok(u64::from_ne_bytes(buf) & MASK)
}

#[derive(Clone, Copy)]
struct PublishOps {
    open_tmpfile: fn(libc::c_int, &CStr, libc::c_int, libc::mode_t) -> libc::c_int,
    fstat_staged: fn(libc::c_int, &mut libc::stat) -> libc::c_int,
    fstatat: fn(libc::c_int, &CStr, &mut libc::stat, libc::c_int) -> libc::c_int,
    linkat: fn(libc::c_int, &CStr, libc::c_int, &CStr, libc::c_int) -> libc::c_int,
    renameat2_noreplace: fn(libc::c_int, &CStr, &CStr) -> libc::c_int,
    link: fn(libc::c_int, &CStr, &CStr) -> libc::c_int,
    unlinkat: fn(libc::c_int, &CStr) -> libc::c_int,
    fsync_dir: fn(libc::c_int) -> libc::c_int,
}

fn sys_open_tmpfile(dir_fd: libc::c_int, dir: &CStr, flags: libc::c_int, mode: libc::mode_t) -> libc::c_int {
    unsafe { libc::openat(dir_fd, dir.as_ptr(), flags, mode) }
}
fn sys_fstat_staged(fd: libc::c_int, st: &mut libc::stat) -> libc::c_int { unsafe { libc::fstat(fd, st) } }
fn sys_fstatat(dir_fd: libc::c_int, path: &CStr, st: &mut libc::stat, flags: libc::c_int) -> libc::c_int {
    unsafe { libc::fstatat(dir_fd, path.as_ptr(), st, flags) }
}
fn sys_linkat(a: libc::c_int, b: &CStr, c: libc::c_int, d: &CStr, f: libc::c_int) -> libc::c_int {
    unsafe { libc::linkat(a, b.as_ptr(), c, d.as_ptr(), f) }
}
fn sys_renameat2_noreplace(dir_fd: libc::c_int, from: &CStr, to: &CStr) -> libc::c_int {
    unsafe { libc::renameat2(dir_fd, from.as_ptr(), dir_fd, to.as_ptr(), libc::RENAME_NOREPLACE) }
}
fn sys_link(dir_fd: libc::c_int, from: &CStr, to: &CStr) -> libc::c_int {
    unsafe { libc::linkat(dir_fd, from.as_ptr(), dir_fd, to.as_ptr(), 0) }
}
fn sys_unlinkat(dir_fd: libc::c_int, path: &CStr) -> libc::c_int { unsafe { libc::unlinkat(dir_fd, path.as_ptr(), 0) } }
fn sys_fsync_dir(dir_fd: libc::c_int) -> libc::c_int { unsafe { libc::fsync(dir_fd) } }

const SYSTEM_OPS: PublishOps = PublishOps {
    open_tmpfile: sys_open_tmpfile,
    fstat_staged: sys_fstat_staged,
    fstatat: sys_fstatat,
    linkat: sys_linkat,
    renameat2_noreplace: sys_renameat2_noreplace,
    link: sys_link,
    unlinkat: sys_unlinkat,
    fsync_dir: sys_fsync_dir,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum PublishResult { Published, NameTaken, AnonymousLinkUnsupported }

#[derive(Clone, Copy, PartialEq, Eq)]
enum IdentityStatus { Match, Mismatch, Missing, Error }

#[derive(Clone, Copy)]
struct IdentityCheck {
    status: IdentityStatus,
    err: libc::c_int,
}

struct DirFd(libc::c_int);
impl Drop for DirFd {
    fn drop(&mut self) {
        if self.0 >= 0 { unsafe { libc::close(self.0) }; }
    }
}

struct StagedOutput {
    dir_fd: libc::c_int,
    fd: libc::c_int,
    staged_path: Option<CString>,
    staged_dev: libc::dev_t,
    staged_ino: libc::ino_t,
    published: bool,
    cleanup_error: libc::c_int,
    ops: PublishOps,
}

impl StagedOutput {
    fn create(dir_fd: libc::c_int, ops: PublishOps, allow_tmpfile: bool) -> Result<Self, String> {
        if allow_tmpfile {
            let flags = libc::O_TMPFILE | libc::O_WRONLY | libc::O_CLOEXEC;
            let fd = eintr_retry(|| (ops.open_tmpfile)(dir_fd, c".", flags, OUTPUT_MODE));
            if fd >= 0 {
                return Ok(Self {
                    dir_fd, fd, staged_path: None, staged_dev: 0, staged_ino: 0,
                    published: false, cleanup_error: 0, ops,
                });
            }
            let errno = last_errno();
            if !matches!(errno, libc::EOPNOTSUPP | libc::EISDIR | libc::EINVAL | libc::ENOSYS) {
                return Err(write_error("Write Error: Unable to create output file", errno));
            }
        }

        let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_CLOEXEC | libc::O_NOFOLLOW;
        for _ in 0..MAX_OUTPUT_ATTEMPTS {
            let candidate = c_string(&format!(".jpws_tmp_{:013x}", random_52bit_suffix()?))?;
            let fd = eintr_retry(|| unsafe { libc::openat(dir_fd, candidate.as_ptr(), flags, OUTPUT_MODE) });
            if fd >= 0 {
                let mut st: libc::stat = unsafe { std::mem::zeroed() };
                if eintr_retry(|| (ops.fstat_staged)(fd, &mut st)) != 0 {
                    let err = last_errno();
                    unsafe { libc::close(fd) };
                    let _ = eintr_retry(|| (ops.unlinkat)(dir_fd, &candidate));
                    return Err(write_error("Write Error: Unable to stat temporary output file", err));
                }
                return Ok(Self {
                    dir_fd, fd, staged_path: Some(candidate), staged_dev: st.st_dev, staged_ino: st.st_ino,
                    published: false, cleanup_error: 0, ops,
                });
            }
            let errno = last_errno();
            if errno != libc::EEXIST {
                return Err(write_error("Write Error: Unable to create output file", errno));
            }
        }
        Err("Write Error: Unable to create a unique temporary output file.".to_string())
    }

    fn check_staged_identity(&self, entry_name: &CStr) -> IdentityCheck {
        if self.staged_path.is_none() {
            return IdentityCheck { status: IdentityStatus::Missing, err: 0 };
        }
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        if eintr_retry(|| (self.ops.fstatat)(self.dir_fd, entry_name, &mut st, libc::AT_SYMLINK_NOFOLLOW)) != 0 {
            let err = last_errno();
            if err == libc::ENOENT {
                return IdentityCheck { status: IdentityStatus::Missing, err: 0 };
            }
            return IdentityCheck { status: IdentityStatus::Error, err };
        }
        if st.st_dev == self.staged_dev && st.st_ino == self.staged_ino {
            IdentityCheck { status: IdentityStatus::Match, err: 0 }
        } else {
            IdentityCheck { status: IdentityStatus::Mismatch, err: 0 }
        }
    }

    fn publish(&mut self, name: &CStr) -> Result<PublishResult, String> {
        let mut used_link_fallback = false;
        let (rc, err) = match &self.staged_path {
            None => {
                let proc_path = c_string(&format!("/proc/self/fd/{}", self.fd))?;
                let rc = (self.ops.linkat)(libc::AT_FDCWD, &proc_path, self.dir_fd, name, libc::AT_SYMLINK_FOLLOW);
                if rc == 0 {
                    (0, 0)
                } else {
                    let err = last_errno();
                    if matches!(err, libc::ENOENT | libc::ENOTDIR | libc::EACCES | libc::EPERM | libc::ELOOP) {
                        let rc2 = (self.ops.linkat)(self.fd, c"", self.dir_fd, name, libc::AT_EMPTY_PATH);
                        if rc2 == 0 {
                            (0, 0)
                        } else {
                            let err2 = last_errno();
                            if matches!(err2, libc::ENOENT | libc::EPERM | libc::EACCES | libc::EINVAL | libc::EOPNOTSUPP | libc::ENOSYS) {
                                return Ok(PublishResult::AnonymousLinkUnsupported);
                            }
                            (rc2, err2)
                        }
                    } else {
                        (rc, err)
                    }
                }
            }
            Some(staged_path) => {
                let pre = self.check_staged_identity(staged_path);
                if pre.status == IdentityStatus::Error {
                    return Err(write_error("Write Error: Unable to verify temporary output file before publication", pre.err));
                }
                if pre.status != IdentityStatus::Match {
                    return Err("Write Error: Staged output file was modified or replaced before publication.".to_string());
                }
                let rc = (self.ops.renameat2_noreplace)(self.dir_fd, staged_path, name);
                if rc == 0 {
                    (0, 0)
                } else {
                    let err = last_errno();
                    if matches!(err, libc::EINVAL | libc::ENOSYS | libc::EOPNOTSUPP) {
                        used_link_fallback = true;
                        let rc2 = (self.ops.link)(self.dir_fd, staged_path, name);
                        if rc2 == 0 { (0, 0) } else { (rc2, last_errno()) }
                    } else {
                        (rc, err)
                    }
                }
            }
        };

        if rc == 0 {
            if self.staged_path.is_some() {
                let post = self.check_staged_identity(name);
                if post.status == IdentityStatus::Error {
                    self.published = true;
                    let mut staging_removed = !used_link_fallback;
                    if used_link_fallback && let Some(staged_path) = &self.staged_path {
                        let staged = self.check_staged_identity(staged_path);
                        if matches!(staged.status, IdentityStatus::Missing | IdentityStatus::Mismatch) {
                            staging_removed = true;
                        } else if staged.status == IdentityStatus::Match {
                            staging_removed =
                                eintr_retry(|| (self.ops.unlinkat)(self.dir_fd, staged_path)) == 0
                                    || last_errno() == libc::ENOENT;
                        }
                    }
                    let published_name = name.to_string_lossy();
                    let mut msg = format!(
                        "Write Error: Output file \"{published_name}\" was published, but failed to verify published output file: {}",
                        strerror(post.err)
                    );
                    if !staging_removed && let Some(staged_path) = &self.staged_path {
                        msg.push_str(&format!(
                            " (temporary staging file \"{}\" may remain)",
                            staged_path.to_string_lossy()
                        ));
                    }
                    return Err(msg);
                }
                if post.status != IdentityStatus::Match {
                    return Err("Write Error: Staged output file was replaced concurrently during publication.".to_string());
                }
            }
            self.published = true;
            if used_link_fallback && let Some(staged_path) = &self.staged_path {
                let staged = self.check_staged_identity(staged_path);
                if staged.status == IdentityStatus::Error {
                    self.cleanup_error = staged.err;
                } else if staged.status == IdentityStatus::Match
                    && eintr_retry(|| (self.ops.unlinkat)(self.dir_fd, staged_path)) != 0
                {
                    let err = last_errno();
                    if err != libc::ENOENT { self.cleanup_error = err; }
                }
            }
            return Ok(PublishResult::Published);
        }
        if err == libc::EEXIST { return Ok(PublishResult::NameTaken); }
        Err(write_error("Write Error: Failed to publish output file", err))
    }

    fn close(&mut self) -> libc::c_int {
        let fd = std::mem::replace(&mut self.fd, -1);
        if fd >= 0 { unsafe { libc::close(fd) } } else { 0 }
    }
}

impl Drop for StagedOutput {
    fn drop(&mut self) {
        if self.fd >= 0 { unsafe { libc::close(self.fd) }; }
        if !self.published
            && let Some(staged_path) = &self.staged_path
            && self.check_staged_identity(staged_path).status == IdentityStatus::Match
        {
            let _ = eintr_retry(|| (self.ops.unlinkat)(self.dir_fd, staged_path));
        }
    }
}

fn write_all_bytes(fd: libc::c_int, mut remaining: &[u8]) -> Result<(), String> {
    while !remaining.is_empty() {
        let n = unsafe { libc::write(fd, remaining.as_ptr() as *const libc::c_void, remaining.len().min(isize::MAX as usize)) };
        if n > 0 { remaining = &remaining[n as usize..]; continue; }
        if n == 0 { return Err("Write Error: Failed to write complete output file.".to_string()); }
        let errno = last_errno();
        if errno != libc::EINTR { return Err(write_error("Write Error: Failed to write output file", errno)); }
    }
    Ok(())
}

pub fn write_output_file(bytes: &[u8]) -> Result<String, String> {
    write_output_file_with(bytes, SYSTEM_OPS)
}

fn try_write_output_file_with(
    bytes: &[u8], dir_fd: libc::c_int, ops: PublishOps, allow_tmpfile: bool,
) -> Result<Option<String>, String> {
    let mut output = StagedOutput::create(dir_fd, ops, allow_tmpfile)?;
    write_all_bytes(output.fd, bytes)?;
    if eintr_retry(|| unsafe { libc::fsync(output.fd) }) != 0 {
        return Err(write_error("Write Error: Failed to sync output file", last_errno()));
    }

    let mut filename = None;
    for _ in 0..MAX_OUTPUT_ATTEMPTS {
        let candidate = format!("jpws_{:013x}.jpg", random_52bit_suffix()?);
        match output.publish(&c_string(&candidate)?)? {
            PublishResult::Published => { filename = Some(candidate); break; }
            PublishResult::NameTaken => {}
            PublishResult::AnonymousLinkUnsupported => return Ok(None),
        }
    }
    let Some(filename) = filename else {
        return Err("Write Error: Unable to create a unique output filename after multiple attempts.".to_string());
    };

    let mut published_file: libc::stat = unsafe { std::mem::zeroed() };
    let have_id = eintr_retry(|| unsafe { libc::fstat(output.fd, &mut published_file) }) == 0;
    if output.close() != 0 {
        let errno = last_errno();
        let name = c_string(&filename)?;
        let mut cur: libc::stat = unsafe { std::mem::zeroed() };
        if have_id
            && eintr_retry(|| (ops.fstatat)(dir_fd, &name, &mut cur, libc::AT_SYMLINK_NOFOLLOW)) == 0
            && cur.st_dev == published_file.st_dev && cur.st_ino == published_file.st_ino
        {
            let _ = eintr_retry(|| (ops.unlinkat)(dir_fd, &name));
        }
        return Err(write_error("Write Error: Failed to close output file", errno));
    }

    if eintr_retry(|| (ops.fsync_dir)(dir_fd)) != 0 {
        let err = last_errno();
        if !matches!(err, libc::EINVAL | libc::EOPNOTSUPP) {
            return Err(format!(
                "Write Error: Output file \"{filename}\" was published, but failed to sync output directory: {}",
                strerror(err)
            ));
        }
    }
    if output.cleanup_error != 0 {
        let staged = output.staged_path.as_deref().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        return Err(format!(
            "Write Error: Output file \"{filename}\" was published, but failed to remove temporary staging file \"{staged}\": {}",
            strerror(output.cleanup_error)
        ));
    }
    Ok(Some(filename))
}

fn write_output_file_with(bytes: &[u8], ops: PublishOps) -> Result<String, String> {
    if bytes.is_empty() { return Err("Image File Error: Output image is empty.".to_string()); }
    let raw_dir_fd = eintr_retry(|| unsafe {
        libc::open(c".".as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC)
    });
    if raw_dir_fd < 0 {
        return Err(write_error("Write Error: Unable to open current directory", last_errno()));
    }
    let dir_fd = DirFd(raw_dir_fd);
    if let Some(name) = try_write_output_file_with(bytes, dir_fd.0, ops, true)? {
        return Ok(name);
    }
    Ok(try_write_output_file_with(bytes, dir_fd.0, ops, false)?
        .expect("named staging always returns Published or Err"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    static CWD_LOCK: Mutex<()> = Mutex::new(());
    static PLANTED: Mutex<bool> = Mutex::new(false);

    struct InDir { previous: PathBuf, dir: PathBuf }
    impl InDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("jpws-rs-output-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir(&dir).unwrap();
            let previous = std::env::current_dir().unwrap();
            std::env::set_current_dir(&dir).unwrap();
            Self { previous, dir }
        }
    }
    impl Drop for InDir {
        fn drop(&mut self) {
            let _ = std::env::set_current_dir(&self.previous);
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn outputs() -> Vec<PathBuf> {
        std::fs::read_dir(".").unwrap().map(|e| e.unwrap().path()).filter(|p| {
            p.file_name().unwrap().to_string_lossy().starts_with("jpws_")
                && !std::fs::symlink_metadata(p).unwrap().file_type().is_symlink()
        }).collect()
    }

    fn has_staging_leftover() -> bool {
        std::fs::read_dir(".").unwrap().any(|e| e.unwrap().file_name().to_string_lossy().starts_with(".jpws_tmp_"))
    }

    fn fail_errno(e: libc::c_int) -> libc::c_int { unsafe { *libc::__errno_location() = e }; -1 }
    fn no_tmpfile(_: libc::c_int, _: &CStr, _: libc::c_int, _: libc::mode_t) -> libc::c_int { fail_errno(libc::EOPNOTSUPP) }
    fn no_rename_noreplace(_: libc::c_int, _: &CStr, _: &CStr) -> libc::c_int { fail_errno(libc::EINVAL) }
    fn failing_linkat(_: libc::c_int, _: &CStr, _: libc::c_int, _: &CStr, _: libc::c_int) -> libc::c_int { fail_errno(libc::EIO) }

    fn plant_once(name: &CStr) {
        let mut planted = PLANTED.lock().unwrap();
        if !*planted {
            let p = Path::new(name.to_str().unwrap());
            if !p.exists() && std::fs::symlink_metadata(p).is_err() { symlink("private.txt", p).unwrap(); }
            *planted = true;
        }
    }
    fn racing_linkat(a: libc::c_int, b: &CStr, c: libc::c_int, name: &CStr, f: libc::c_int) -> libc::c_int { plant_once(name); sys_linkat(a, b, c, name, f) }
    fn racing_rename(d: libc::c_int, from: &CStr, name: &CStr) -> libc::c_int { plant_once(name); sys_renameat2_noreplace(d, from, name) }
    fn racing_link(d: libc::c_int, from: &CStr, name: &CStr) -> libc::c_int { plant_once(name); sys_link(d, from, name) }

    const NAMED_OPS: PublishOps = PublishOps { open_tmpfile: no_tmpfile, ..SYSTEM_OPS };
    const LINK_ONLY_OPS: PublishOps = PublishOps { open_tmpfile: no_tmpfile, renameat2_noreplace: no_rename_noreplace, ..SYSTEM_OPS };

    fn assert_publishes(tag: &str, ops: PublishOps) {
        let _guard = CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _dir = InDir::new(tag);
        let bytes: Vec<u8> = (0..1027u32).map(|i| (i * 31) as u8).collect();
        let name = write_output_file_with(&bytes, ops).unwrap();
        assert_eq!(outputs(), vec![PathBuf::from(".").join(&name)]);
        assert_eq!(name.len(), "jpws_0123456789abc.jpg".len());
        assert_eq!(std::fs::read(&name).unwrap(), bytes);
        assert_eq!(std::fs::metadata(&name).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(!has_staging_leftover());
    }

    #[test] fn publishes_from_anonymous_tmpfile() { assert_publishes("anon", SYSTEM_OPS); }
    #[test] fn publishes_from_named_temporary_with_rename_noreplace() { assert_publishes("named", NAMED_OPS); }
    #[test] fn publishes_from_named_temporary_with_link_fallback() { assert_publishes("link", LINK_ONLY_OPS); }

    #[test]
    fn falls_back_when_tmpfile_returns_einval_or_enosys() {
        assert_publishes("tmpfile-einval", PublishOps { open_tmpfile: |_, _, _, _| fail_errno(libc::EINVAL), ..SYSTEM_OPS });
        assert_publishes("tmpfile-enosys", PublishOps { open_tmpfile: |_, _, _, _| fail_errno(libc::ENOSYS), ..SYSTEM_OPS });
    }

    #[test]
    fn falls_back_to_named_when_procfs_and_empty_path_unavailable() {
        assert_publishes("no-proc-linkat", PublishOps { linkat: |_, _, _, _, _| fail_errno(libc::ENOENT), ..SYSTEM_OPS });
    }

    #[test]
    fn a_name_taken_mid_publish_is_never_replaced() {
        for (tag, ops) in [
            ("race-anon", PublishOps { linkat: racing_linkat, ..SYSTEM_OPS }),
            ("race-named", PublishOps { renameat2_noreplace: racing_rename, ..NAMED_OPS }),
            ("race-link", PublishOps { link: racing_link, ..LINK_ONLY_OPS }),
        ] {
            let _guard = CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            *PLANTED.lock().unwrap() = false;
            let _dir = InDir::new(tag);
            std::fs::write("private.txt", b"private").unwrap();
            std::fs::set_permissions("private.txt", std::fs::Permissions::from_mode(0o600)).unwrap();

            let name = write_output_file_with(b"polyglot", ops).unwrap();
            assert!(*PLANTED.lock().unwrap());
            assert_eq!(outputs().len(), 1);
            assert_eq!(std::fs::read(&name).unwrap(), b"polyglot");
            assert_eq!(std::fs::read("private.txt").unwrap(), b"private");
            assert_eq!(std::fs::metadata("private.txt").unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::read_dir(".").unwrap().filter(|e| e.as_ref().unwrap().file_type().unwrap().is_symlink()).count(), 1);
            assert!(!has_staging_leftover());
        }
    }

    #[test]
    fn a_publish_failure_leaves_nothing_behind() {
        for (tag, ops) in [
            ("fail-anon", PublishOps { linkat: failing_linkat, ..SYSTEM_OPS }),
            ("fail-named", PublishOps { renameat2_noreplace: |_, _, _| fail_errno(libc::EIO), ..NAMED_OPS }),
        ] {
            let _guard = CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let _dir = InDir::new(tag);
            let err = write_output_file_with(b"polyglot", ops).unwrap_err();
            assert!(err.starts_with("Write Error: Failed to publish output file: "), "{tag}: {err}");
            assert!(outputs().is_empty() && !has_staging_leftover());
        }
    }

    #[test]
    fn empty_output_is_rejected() {
        assert_eq!(write_output_file(&[]).unwrap_err(), "Image File Error: Output image is empty.");
    }

    #[test]
    fn directory_fd_stays_pinned_if_cwd_changes_mid_publish() {
        static CHDIR_TARGET: Mutex<Option<PathBuf>> = Mutex::new(None);
        fn chdir_once() { if let Some(t) = CHDIR_TARGET.lock().unwrap().take() { std::env::set_current_dir(t).unwrap(); } }
        for (tag, ops) in [
            ("chdir-anon", PublishOps { linkat: |a, b, c, n, f| { chdir_once(); sys_linkat(a, b, c, n, f) }, ..SYSTEM_OPS }),
            ("chdir-named", PublishOps { renameat2_noreplace: |d, f, n| { chdir_once(); sys_renameat2_noreplace(d, f, n) }, ..NAMED_OPS }),
            ("chdir-link", PublishOps { link: |d, f, n| { chdir_once(); sys_link(d, f, n) }, ..LINK_ONLY_OPS }),
        ] {
            let _guard = CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let dir = InDir::new(tag);
            let other = dir.dir.join("other");
            std::fs::create_dir(&other).unwrap();
            *CHDIR_TARGET.lock().unwrap() = Some(other.clone());
            let name = write_output_file_with(b"pinned-payload", ops).unwrap();
            assert_eq!(std::env::current_dir().unwrap(), other);
            assert_eq!(std::fs::read_dir(&other).unwrap().count(), 0);
            let published = dir.dir.join(&name);
            assert_eq!(std::fs::read(&published).unwrap(), b"pinned-payload");
            assert_eq!(std::fs::metadata(&published).unwrap().permissions().mode() & 0o777, 0o600);
            std::env::set_current_dir(&dir.dir).unwrap();
            assert!(!has_staging_leftover());
        }
    }

    #[test]
    fn dir_fsync_failure_reports_error_and_preserves_published_output() {
        for (tag, base) in [("dirsync-anon", SYSTEM_OPS), ("dirsync-named", NAMED_OPS), ("dirsync-link", LINK_ONLY_OPS)] {
            let _guard = CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let _dir = InDir::new(tag);
            let err = write_output_file_with(b"durable-bytes", PublishOps { fsync_dir: |_| fail_errno(libc::EIO), ..base }).unwrap_err();
            assert!(err.contains("was published, but failed to sync output directory"), "{tag}: {err}");
            let outs = outputs();
            assert_eq!(outs.len(), 1);
            assert_eq!(std::fs::read(&outs[0]).unwrap(), b"durable-bytes");
        }
        assert_publishes("dirsync-einval", PublishOps { fsync_dir: |_| fail_errno(libc::EINVAL), ..SYSTEM_OPS });
    }

    #[test]
    fn hard_link_cleanup_failure_reports_error_and_preserves_output() {
        let _guard = CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _dir = InDir::new("unlink-fail");
        let err = write_output_file_with(b"link-cleanup-bytes", PublishOps { unlinkat: |_, _| fail_errno(libc::EIO), ..LINK_ONLY_OPS }).unwrap_err();
        assert!(err.contains("was published, but failed to remove temporary staging file"), "got: {err}");
        let outs = outputs();
        assert_eq!(outs.len(), 1);
        assert_eq!(std::fs::read(&outs[0]).unwrap(), b"link-cleanup-bytes");
    }

    #[test]
    fn staged_entry_replaced_concurrently_is_rejected() {
        fn swap(from: &CStr) {
            std::fs::write(".foreign_tmp", b"attacker").unwrap();
            std::fs::rename(".foreign_tmp", Path::new(from.to_str().unwrap())).unwrap();
        }
        for (tag, ops) in [
            ("swap-named", PublishOps { renameat2_noreplace: |d, f, t| { swap(f); sys_renameat2_noreplace(d, f, t) }, ..NAMED_OPS }),
            ("swap-link", PublishOps { link: |d, f, t| { swap(f); sys_link(d, f, t) }, ..LINK_ONLY_OPS }),
        ] {
            let _guard = CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let _dir = InDir::new(tag);
            assert!(write_output_file_with(b"legitimate-payload", ops).unwrap_err().contains("replaced concurrently"));
        }
    }

    #[test]
    fn staged_fstat_failure_cleans_up_temporary_file() {
        let _guard = CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _dir = InDir::new("fstat-fail");
        let err = write_output_file_with(b"never-written", PublishOps { fstat_staged: |_, _| fail_errno(libc::EIO), ..NAMED_OPS }).unwrap_err();
        assert!(err.contains("Unable to stat temporary output file"));
        assert!(outputs().is_empty() && !has_staging_leftover());
    }

    #[test]
    fn fstatat_eintr_is_retried_and_eio_is_reported_accurately() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        static FSTATAT_FAULT_ERRNO: AtomicUsize = AtomicUsize::new(0);
        static FSTATAT_PHASE: AtomicUsize = AtomicUsize::new(0); // 1=pre, 2=post, 3=cleanup
        static FSTATAT_INJECTED: AtomicBool = AtomicBool::new(false);
        static PUBLISH_SEEN: AtomicBool = AtomicBool::new(false);

        fn reset_fault(phase: usize, err: libc::c_int) {
            FSTATAT_PHASE.store(phase, Ordering::SeqCst);
            FSTATAT_FAULT_ERRNO.store(err as usize, Ordering::SeqCst);
            FSTATAT_INJECTED.store(false, Ordering::SeqCst);
            PUBLISH_SEEN.store(false, Ordering::SeqCst);
        }

        fn tracked_rename(d: libc::c_int, f: &CStr, t: &CStr) -> libc::c_int {
            PUBLISH_SEEN.store(true, Ordering::SeqCst);
            sys_renameat2_noreplace(d, f, t)
        }
        fn tracked_link(d: libc::c_int, f: &CStr, t: &CStr) -> libc::c_int {
            PUBLISH_SEEN.store(true, Ordering::SeqCst);
            sys_link(d, f, t)
        }
        fn faulty_fstatat(d: libc::c_int, path: &CStr, st: &mut libc::stat, flags: libc::c_int) -> libc::c_int {
            if !FSTATAT_INJECTED.load(Ordering::SeqCst) {
                let s = path.to_string_lossy();
                let published = PUBLISH_SEEN.load(Ordering::SeqCst);
                let hit = match FSTATAT_PHASE.load(Ordering::SeqCst) {
                    1 => s.starts_with(".jpws_tmp_") && !published,
                    2 => s.starts_with("jpws_") && published,
                    3 => s.starts_with(".jpws_tmp_") && published,
                    _ => false,
                };
                if hit {
                    FSTATAT_INJECTED.store(true, Ordering::SeqCst);
                    return fail_errno(FSTATAT_FAULT_ERRNO.load(Ordering::SeqCst) as libc::c_int);
                }
            }
            sys_fstatat(d, path, st, flags)
        }

        let tracked_named = PublishOps { renameat2_noreplace: tracked_rename, fstatat: faulty_fstatat, ..NAMED_OPS };
        let tracked_link_ops = PublishOps { link: tracked_link, fstatat: faulty_fstatat, ..LINK_ONLY_OPS };

        for (tag, ops) in [("named", tracked_named), ("link", tracked_link_ops)] {
            // EINTR on pre- and post-publish identity checks retries and succeeds.
            for (phase, phase_name) in [(1, "pre"), (2, "post")] {
                let _guard = CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
                let _dir = InDir::new(&format!("fstatat-{tag}-{phase_name}-eintr"));
                reset_fault(phase, libc::EINTR);
                let name = write_output_file_with(b"retry-ok", ops).unwrap();
                assert!(FSTATAT_INJECTED.load(Ordering::SeqCst));
                assert_eq!(std::fs::read(&name).unwrap(), b"retry-ok");
                assert!(!has_staging_leftover());
            }

            // EIO on pre-publish check reports system error (not replacement) and cleans up temp file.
            {
                let _guard = CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
                let _dir = InDir::new(&format!("fstatat-{tag}-pre-eio"));
                reset_fault(1, libc::EIO);
                let err = write_output_file_with(b"pre-fail", ops).unwrap_err();
                assert!(FSTATAT_INJECTED.load(Ordering::SeqCst));
                assert!(err.contains("Unable to verify temporary output file before publication"), "{tag}: {err}");
                assert!(!err.contains("replaced"), "{tag}: {err}");
                assert!(outputs().is_empty() && !has_staging_leftover());
            }

            // EIO on post-publish check preserves output, names it, and removes staging file.
            {
                let _guard = CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
                let _dir = InDir::new(&format!("fstatat-{tag}-post-eio"));
                reset_fault(2, libc::EIO);
                let err = write_output_file_with(b"post-fail", ops).unwrap_err();
                assert!(FSTATAT_INJECTED.load(Ordering::SeqCst));
                assert!(err.contains("was published, but failed to verify published output file"), "{tag}: {err}");
                assert!(!err.contains("replaced"), "{tag}: {err}");
                let outs = outputs();
                assert_eq!(outs.len(), 1);
                let published_name = outs[0].file_name().unwrap().to_string_lossy().into_owned();
                assert!(err.contains(&published_name), "{tag}: {err}");
                assert_eq!(std::fs::read(&outs[0]).unwrap(), b"post-fail");
                assert!(!has_staging_leftover());
            }
        }

        // Hard-link cleanup fstatat EINTR retries and removes staging file.
        {
            let _guard = CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let _dir = InDir::new("fstatat-link-cleanup-eintr");
            reset_fault(3, libc::EINTR);
            let name = write_output_file_with(b"cleanup-eintr", tracked_link_ops).unwrap();
            assert!(FSTATAT_INJECTED.load(Ordering::SeqCst));
            assert_eq!(std::fs::read(&name).unwrap(), b"cleanup-eintr");
            assert!(!has_staging_leftover());
        }

        // Hard-link cleanup fstatat EIO reports both published and staging filenames.
        {
            let _guard = CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let _dir = InDir::new("fstatat-link-cleanup-eio");
            reset_fault(3, libc::EIO);
            let err = write_output_file_with(b"cleanup-eio", tracked_link_ops).unwrap_err();
            assert!(FSTATAT_INJECTED.load(Ordering::SeqCst));
            assert!(err.contains("was published, but failed to remove temporary staging file"), "{err}");
            assert!(err.contains(".jpws_tmp_"), "{err}");
            let outs = outputs();
            assert_eq!(outs.len(), 1);
            let published_name = outs[0].file_name().unwrap().to_string_lossy().into_owned();
            assert!(err.contains(&published_name), "{err}");
            assert_eq!(std::fs::read(&outs[0]).unwrap(), b"cleanup-eio");
            assert!(has_staging_leftover());
        }
    }

    #[test]
    fn permissive_umask_still_produces_0600_output() {
        struct UmaskGuard(libc::mode_t);
        impl Drop for UmaskGuard { fn drop(&mut self) { unsafe { libc::umask(self.0) }; } }
        for (tag, ops) in [("umask-anon", SYSTEM_OPS), ("umask-named", NAMED_OPS), ("umask-link", LINK_ONLY_OPS)] {
            let _guard = CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let _umask = UmaskGuard(unsafe { libc::umask(0) });
            let _dir = InDir::new(tag);
            let name = write_output_file_with(b"private-output", ops).unwrap();
            assert_eq!(std::fs::metadata(&name).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }
}
