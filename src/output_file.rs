//! Atomic, no-replace output publication. Mirrors C++ `writeOutputFile`
//! (file_utils.cpp), error strings included.
//!
//! The finished image is staged where no other process can see it under its
//! final name. Where the filesystem supports O_TMPFILE the staged file has no
//! name at all, so an interrupted or killed run (jpws installs no signal
//! handlers, so Ctrl-C included) leaves nothing behind. Otherwise it is written
//! under a hidden ".jpws_tmp_<13 hex digits>" name, removed on every path that
//! unwinds; there, Ctrl-C, SIGKILL, a crash or power loss mid-write can leave
//! that hidden 0600 file behind. A partial image never appears under the final
//! name, which is given in one step that never replaces an existing entry.

use std::ffi::{CStr, CString};

const OUTPUT_MODE: libc::mode_t = libc::S_IRUSR | libc::S_IWUSR;
const MAX_OUTPUT_ATTEMPTS: usize = 64;

fn last_errno() -> libc::c_int {
    std::io::Error::last_os_error()
        .raw_os_error()
        .unwrap_or(libc::EIO)
}

/// Get the glibc strerror message for `errno`. Mirrors C++ `std::system_category().message(errno)`.
fn strerror(errno: libc::c_int) -> String {
    unsafe { CStr::from_ptr(libc::strerror(errno)) }
        .to_string_lossy()
        .into_owned()
}

fn write_error(prefix: &str, errno: libc::c_int) -> String {
    format!("{prefix}: {}", strerror(errno))
}

fn c_string(text: &str) -> Result<CString, String> {
    CString::new(text.as_bytes()).map_err(|_| "Write Error: Invalid output filename.".to_string())
}

/// Read 8 bytes from /dev/urandom and mask to 52 bits.
/// Mirrors C++ random_device + uniform_int_distribution<uint64> with OUTPUT_SUFFIX_MASK.
fn random_52bit_suffix() -> Result<u64, String> {
    const DEV_URANDOM: &[u8] = b"/dev/urandom\0";
    const OUTPUT_SUFFIX_MASK: u64 = (1u64 << 52) - 1;

    let fd = loop {
        let fd = unsafe {
            libc::open(
                DEV_URANDOM.as_ptr() as *const libc::c_char,
                libc::O_RDONLY | libc::O_CLOEXEC,
            )
        };
        if fd >= 0 || last_errno() != libc::EINTR {
            break fd;
        }
    };
    if fd < 0 {
        return Err("Write Error: Unable to open /dev/urandom for random suffix.".to_string());
    }

    let mut buf = [0u8; 8];
    let mut filled = 0usize;
    while filled < buf.len() {
        let n = unsafe {
            libc::read(
                fd,
                buf[filled..].as_mut_ptr() as *mut libc::c_void,
                buf.len() - filled,
            )
        };
        if n > 0 {
            filled += n as usize;
        } else if n == 0 {
            unsafe { libc::close(fd) };
            return Err("Write Error: Unexpected EOF reading /dev/urandom.".to_string());
        } else if last_errno() != libc::EINTR {
            unsafe { libc::close(fd) };
            return Err("Write Error: Failed to read /dev/urandom.".to_string());
        }
    }
    unsafe { libc::close(fd) };

    Ok(u64::from_ne_bytes(buf) & OUTPUT_SUFFIX_MASK)
}

/// The system calls the publication path depends on, swappable in tests to
/// simulate filesystems without O_TMPFILE or RENAME_NOREPLACE, a name taken
/// mid-publish, concurrent staged-entry replacement, or an I/O failure.
/// Each returns 0 or -1 with errno set.
#[derive(Clone, Copy)]
struct PublishOps {
    open_tmpfile: fn(libc::c_int, &CStr, libc::c_int, libc::mode_t) -> libc::c_int,
    fstat_staged: fn(libc::c_int, &mut libc::stat) -> libc::c_int,
    linkat: fn(libc::c_int, &CStr, libc::c_int, &CStr, libc::c_int) -> libc::c_int,
    renameat2_noreplace: fn(libc::c_int, &CStr, &CStr) -> libc::c_int,
    link: fn(libc::c_int, &CStr, &CStr) -> libc::c_int,
    unlinkat: fn(libc::c_int, &CStr) -> libc::c_int,
    fsync_dir: fn(libc::c_int) -> libc::c_int,
}

fn sys_fstat_staged(fd: libc::c_int, st: &mut libc::stat) -> libc::c_int {
    unsafe { libc::fstat(fd, st) }
}

fn sys_open_tmpfile(
    dir_fd: libc::c_int,
    dir: &CStr,
    flags: libc::c_int,
    mode: libc::mode_t,
) -> libc::c_int {
    unsafe { libc::openat(dir_fd, dir.as_ptr(), flags, mode) }
}

fn sys_linkat(
    old_dirfd: libc::c_int,
    old_path: &CStr,
    new_dirfd: libc::c_int,
    new_path: &CStr,
    flags: libc::c_int,
) -> libc::c_int {
    unsafe {
        libc::linkat(
            old_dirfd,
            old_path.as_ptr(),
            new_dirfd,
            new_path.as_ptr(),
            flags,
        )
    }
}

fn sys_renameat2_noreplace(dir_fd: libc::c_int, from: &CStr, to: &CStr) -> libc::c_int {
    unsafe {
        libc::renameat2(
            dir_fd,
            from.as_ptr(),
            dir_fd,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    }
}

fn sys_link(dir_fd: libc::c_int, from: &CStr, to: &CStr) -> libc::c_int {
    unsafe { libc::linkat(dir_fd, from.as_ptr(), dir_fd, to.as_ptr(), 0) }
}

fn sys_unlinkat(dir_fd: libc::c_int, path: &CStr) -> libc::c_int {
    unsafe { libc::unlinkat(dir_fd, path.as_ptr(), 0) }
}

fn sys_fsync_dir(dir_fd: libc::c_int) -> libc::c_int {
    unsafe { libc::fsync(dir_fd) }
}

const SYSTEM_OPS: PublishOps = PublishOps {
    open_tmpfile: sys_open_tmpfile,
    fstat_staged: sys_fstat_staged,
    linkat: sys_linkat,
    renameat2_noreplace: sys_renameat2_noreplace,
    link: sys_link,
    unlinkat: sys_unlinkat,
    fsync_dir: sys_fsync_dir,
};

fn is_procfs_unavailable_errno(errno: libc::c_int) -> bool {
    matches!(
        errno,
        libc::ENOENT | libc::ENOTDIR | libc::EACCES | libc::EPERM | libc::ELOOP
    )
}

fn is_empty_path_link_unsupported_errno(errno: libc::c_int) -> bool {
    matches!(
        errno,
        libc::ENOENT | libc::EPERM | libc::EACCES | libc::EINVAL | libc::EOPNOTSUPP | libc::ENOSYS
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PublishResult {
    Published,
    NameTaken,
    AnonymousLinkUnsupported,
}

/// RAII owner of a pinned directory descriptor for output publication.
struct DirFd(libc::c_int);

impl Drop for DirFd {
    fn drop(&mut self) {
        if self.0 >= 0 {
            unsafe { libc::close(self.0) };
        }
    }
}

/// The staged, not yet named, output file. Mirrors C++ `StagedOutput`.
struct StagedOutput {
    dir_fd: libc::c_int,
    fd: libc::c_int,
    staged_path: Option<CString>, // None for an unnamed O_TMPFILE file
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
            let fd = loop {
                let fd = (ops.open_tmpfile)(dir_fd, c".", flags, OUTPUT_MODE);
                if fd >= 0 || last_errno() != libc::EINTR {
                    break fd;
                }
            };
            if fd >= 0 {
                return Ok(Self {
                    dir_fd,
                    fd,
                    staged_path: None,
                    staged_dev: 0,
                    staged_ino: 0,
                    published: false,
                    cleanup_error: 0,
                    ops,
                });
            }
            // EOPNOTSUPP: filesystem has no O_TMPFILE. EISDIR: pre-3.11 kernel
            // that saw only O_DIRECTORY. EINVAL/ENOSYS: FUSE, network/VM mounts,
            // or preload layers rejecting O_TMPFILE.
            let errno = last_errno();
            if !matches!(
                errno,
                libc::EOPNOTSUPP | libc::EISDIR | libc::EINVAL | libc::ENOSYS
            ) {
                return Err(write_error(
                    "Write Error: Unable to create output file",
                    errno,
                ));
            }
        }

        let flags =
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_CLOEXEC | libc::O_NOFOLLOW;
        for _ in 0..MAX_OUTPUT_ATTEMPTS {
            let candidate = c_string(&format!(".jpws_tmp_{:013x}", random_52bit_suffix()?))?;
            let fd = loop {
                let fd = unsafe { libc::openat(dir_fd, candidate.as_ptr(), flags, OUTPUT_MODE) };
                if fd >= 0 || last_errno() != libc::EINTR {
                    break fd;
                }
            };
            if fd >= 0 {
                let mut st: libc::stat = unsafe { std::mem::zeroed() };
                if (ops.fstat_staged)(fd, &mut st) != 0 {
                    let err = last_errno();
                    unsafe { libc::close(fd) };
                    (ops.unlinkat)(dir_fd, &candidate);
                    return Err(write_error(
                        "Write Error: Unable to stat temporary output file",
                        err,
                    ));
                }
                return Ok(Self {
                    dir_fd,
                    fd,
                    staged_path: Some(candidate),
                    staged_dev: st.st_dev,
                    staged_ino: st.st_ino,
                    published: false,
                    cleanup_error: 0,
                    ops,
                });
            }
            let errno = last_errno();
            if errno != libc::EEXIST {
                return Err(write_error(
                    "Write Error: Unable to create output file",
                    errno,
                ));
            }
        }
        Err("Write Error: Unable to create a unique temporary output file.".to_string())
    }

    fn matches_staged_identity(&self, entry_name: &CStr) -> bool {
        if self.staged_path.is_none() {
            return false;
        }
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        let rc = unsafe {
            libc::fstatat(
                self.dir_fd,
                entry_name.as_ptr(),
                &mut st,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        rc == 0 && st.st_dev == self.staged_dev && st.st_ino == self.staged_ino
    }

    /// Give the staged file `name` inside `self.dir_fd` without ever replacing
    /// an existing entry. Returns `NameTaken` when `name` exists, or
    /// `AnonymousLinkUnsupported` when an O_TMPFILE inode cannot be linked
    /// because /proc is unavailable and AT_EMPTY_PATH is unprivileged/unsupported.
    fn publish(&mut self, name: &CStr) -> Result<PublishResult, String> {
        let mut used_link_fallback = false;
        let (rc, err) = match &self.staged_path {
            None => {
                // The supported way to name an O_TMPFILE inode. link() never
                // replaces an entry. The /proc route needs no privilege;
                // AT_EMPTY_PATH covers a system without /proc mounted.
                let proc_path = c_string(&format!("/proc/self/fd/{}", self.fd))?;
                let rc = (self.ops.linkat)(
                    libc::AT_FDCWD,
                    &proc_path,
                    self.dir_fd,
                    name,
                    libc::AT_SYMLINK_FOLLOW,
                );
                if rc == 0 {
                    (0, 0)
                } else {
                    let err = last_errno();
                    if is_procfs_unavailable_errno(err) {
                        let rc2 = (self.ops.linkat)(
                            self.fd,
                            c"",
                            self.dir_fd,
                            name,
                            libc::AT_EMPTY_PATH,
                        );
                        if rc2 == 0 {
                            (0, 0)
                        } else {
                            let err2 = last_errno();
                            if is_empty_path_link_unsupported_errno(err2) {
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
                if !self.matches_staged_identity(staged_path) {
                    return Err(
                        "Write Error: Staged output file was modified or replaced before publication."
                            .to_string(),
                    );
                }
                let rc = (self.ops.renameat2_noreplace)(self.dir_fd, staged_path, name);
                if rc == 0 {
                    (0, 0)
                } else {
                    let err = last_errno();
                    if matches!(err, libc::EINVAL | libc::ENOSYS | libc::EOPNOTSUPP) {
                        // No RENAME_NOREPLACE here: linkat() is the other no-replace primitive.
                        used_link_fallback = true;
                        let rc2 = (self.ops.link)(self.dir_fd, staged_path, name);
                        if rc2 == 0 {
                            (0, 0)
                        } else {
                            (rc2, last_errno())
                        }
                    } else {
                        (rc, err)
                    }
                }
            }
        };
        if rc == 0 {
            if self.staged_path.is_some() && !self.matches_staged_identity(name) {
                return Err(
                    "Write Error: Staged output file was replaced concurrently during publication."
                        .to_string(),
                );
            }
            self.published = true;
            if used_link_fallback
                && let Some(staged_path) = &self.staged_path
                && self.matches_staged_identity(staged_path)
                && (self.ops.unlinkat)(self.dir_fd, staged_path) != 0
            {
                let err = last_errno();
                if err != libc::ENOENT {
                    self.cleanup_error = err;
                }
            }
            return Ok(PublishResult::Published);
        }
        if err == libc::EEXIST {
            return Ok(PublishResult::NameTaken);
        }
        Err(write_error(
            "Write Error: Failed to publish output file",
            err,
        ))
    }

    /// Linux releases the descriptor even when close reports an error, so it
    /// is never retried and Drop will not close a reused number.
    fn close(&mut self) -> libc::c_int {
        let fd = std::mem::replace(&mut self.fd, -1);
        if fd >= 0 {
            unsafe { libc::close(fd) }
        } else {
            0
        }
    }
}

impl Drop for StagedOutput {
    fn drop(&mut self) {
        if self.fd >= 0 {
            unsafe { libc::close(self.fd) };
        }
        if !self.published
            && let Some(staged_path) = &self.staged_path
            && self.matches_staged_identity(staged_path)
        {
            (self.ops.unlinkat)(self.dir_fd, staged_path);
        }
    }
}

/// EINTR-safe full write. Mirrors C++ `writeAllBytes`.
fn write_all_bytes(fd: libc::c_int, bytes: &[u8]) -> Result<(), String> {
    let mut remaining = bytes;
    while !remaining.is_empty() {
        let chunk_size = remaining.len().min(isize::MAX as usize);
        let n = unsafe { libc::write(fd, remaining.as_ptr() as *const libc::c_void, chunk_size) };
        if n > 0 {
            remaining = &remaining[n as usize..];
            continue;
        }
        if n == 0 {
            return Err("Write Error: Failed to write complete output file.".to_string());
        }
        let errno = last_errno();
        if errno != libc::EINTR {
            return Err(write_error(
                "Write Error: Failed to write output file",
                errno,
            ));
        }
    }
    Ok(())
}

/// Write `bytes` to a new "jpws_<13 hex digits>.jpg" (mode 0600) in the
/// current directory and return its name. Mirrors C++ `writeOutputFile`.
pub fn write_output_file(bytes: &[u8]) -> Result<String, String> {
    write_output_file_with(bytes, SYSTEM_OPS)
}

fn try_write_output_file_with(
    bytes: &[u8],
    dir_fd: libc::c_int,
    ops: PublishOps,
    allow_tmpfile: bool,
) -> Result<Option<String>, String> {
    let mut output = StagedOutput::create(dir_fd, ops, allow_tmpfile)?;
    write_all_bytes(output.fd, bytes)?;

    // Publishing is the commit, so the data must be durable first.
    while unsafe { libc::fsync(output.fd) } != 0 {
        let errno = last_errno();
        if errno != libc::EINTR {
            return Err(write_error(
                "Write Error: Failed to sync output file",
                errno,
            ));
        }
    }

    let mut output_filename = None;
    for _ in 0..MAX_OUTPUT_ATTEMPTS {
        let candidate = format!("jpws_{:013x}.jpg", random_52bit_suffix()?);
        match output.publish(&c_string(&candidate)?)? {
            PublishResult::Published => {
                output_filename = Some(candidate);
                break;
            }
            PublishResult::NameTaken => {}
            PublishResult::AnonymousLinkUnsupported => return Ok(None),
        }
    }
    let Some(output_filename) = output_filename else {
        return Err(
            "Write Error: Unable to create a unique output filename after multiple attempts."
                .to_string(),
        );
    };

    let mut published_file: libc::stat = unsafe { std::mem::zeroed() };
    let have_identity = unsafe { libc::fstat(output.fd, &mut published_file) } == 0;
    if output.close() != 0 {
        let errno = last_errno();
        // Best-effort cleanup of the name just published: skip a path that has
        // already been replaced. This identity check and unlink are not atomic.
        let name = c_string(&output_filename)?;
        let mut current_file: libc::stat = unsafe { std::mem::zeroed() };
        if have_identity
            && unsafe {
                libc::fstatat(
                    dir_fd,
                    name.as_ptr(),
                    &mut current_file,
                    libc::AT_SYMLINK_NOFOLLOW,
                )
            } == 0
            && current_file.st_dev == published_file.st_dev
            && current_file.st_ino == published_file.st_ino
        {
            unsafe { libc::unlinkat(dir_fd, name.as_ptr(), 0) };
        }
        return Err(write_error(
            "Write Error: Failed to close output file",
            errno,
        ));
    }
    // Directory durability: sync the parent directory so the new entry is
    // durable across crashes. Ignore EINVAL/EOPNOTSUPP on filesystems that do
    // not support syncing directory descriptors, and preserve the successfully
    // published output file if syncing fails.
    let mut dir_sync_error: libc::c_int = 0;
    while (ops.fsync_dir)(dir_fd) != 0 {
        let err = last_errno();
        if err == libc::EINTR {
            continue;
        }
        if matches!(err, libc::EINVAL | libc::EOPNOTSUPP) {
            break;
        }
        dir_sync_error = err;
        break;
    }
    if dir_sync_error != 0 {
        return Err(format!(
            "Write Error: Output file \"{}\" was published, but failed to sync output directory: {}",
            output_filename,
            strerror(dir_sync_error)
        ));
    }
    if output.cleanup_error != 0 {
        let staged_display = output
            .staged_path
            .as_deref()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        return Err(format!(
            "Write Error: Output file \"{}\" was published, but failed to remove temporary staging file \"{}\": {}",
            output_filename,
            staged_display,
            strerror(output.cleanup_error)
        ));
    }
    Ok(Some(output_filename))
}

fn write_output_file_with(bytes: &[u8], ops: PublishOps) -> Result<String, String> {
    if bytes.is_empty() {
        return Err("Image File Error: Output image is empty.".to_string());
    }
    let raw_dir_fd = loop {
        let fd = unsafe {
            libc::open(
                c".".as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
            )
        };
        if fd >= 0 || last_errno() != libc::EINTR {
            break fd;
        }
    };
    if raw_dir_fd < 0 {
        return Err(write_error(
            "Write Error: Unable to open current directory",
            last_errno(),
        ));
    }
    let dir_fd = DirFd(raw_dir_fd);

    if let Some(name) = try_write_output_file_with(bytes, dir_fd.0, ops, true)? {
        return Ok(name);
    }
    // Named staging (allow_tmpfile = false) never returns AnonymousLinkUnsupported.
    Ok(try_write_output_file_with(bytes, dir_fd.0, ops, false)?
        .expect("named staging always returns Published or Err"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    // These tests change the working directory (output is written to "."),
    // which is process-wide, so they must not run concurrently.
    static CWD_LOCK: Mutex<()> = Mutex::new(());

    struct InDir {
        previous: PathBuf,
        dir: PathBuf,
    }

    impl InDir {
        fn new(tag: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("jpws-rs-output-{tag}-{}", std::process::id()));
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
        std::fs::read_dir(".")
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("jpws_")
                    && !std::fs::symlink_metadata(path)
                        .unwrap()
                        .file_type()
                        .is_symlink()
            })
            .collect()
    }

    fn has_staging_leftover() -> bool {
        std::fs::read_dir(".").unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".jpws_tmp_")
        })
    }

    fn no_tmpfile(_: libc::c_int, _: &CStr, _: libc::c_int, _: libc::mode_t) -> libc::c_int {
        unsafe { *libc::__errno_location() = libc::EOPNOTSUPP };
        -1
    }

    fn no_rename_noreplace(_: libc::c_int, _: &CStr, _: &CStr) -> libc::c_int {
        unsafe { *libc::__errno_location() = libc::EINVAL };
        -1
    }

    fn failing_linkat(
        _: libc::c_int,
        _: &CStr,
        _: libc::c_int,
        _: &CStr,
        _: libc::c_int,
    ) -> libc::c_int {
        unsafe { *libc::__errno_location() = libc::EIO };
        -1
    }

    // Another process takes the chosen name -- with a symlink to a private
    // file -- just before it is published.
    fn plant(name: &CStr) {
        let name = Path::new(name.to_str().unwrap());
        if !name.exists() && std::fs::symlink_metadata(name).is_err() {
            symlink("private.txt", name).unwrap();
        }
    }

    static PLANTED: Mutex<bool> = Mutex::new(false);

    fn plant_once(name: &CStr) {
        let mut planted = PLANTED.lock().unwrap();
        if !*planted {
            plant(name);
            *planted = true;
        }
    }

    fn racing_linkat(
        a: libc::c_int,
        b: &CStr,
        c: libc::c_int,
        name: &CStr,
        f: libc::c_int,
    ) -> libc::c_int {
        plant_once(name);
        sys_linkat(a, b, c, name, f)
    }

    fn racing_rename(dir_fd: libc::c_int, from: &CStr, name: &CStr) -> libc::c_int {
        plant_once(name);
        sys_renameat2_noreplace(dir_fd, from, name)
    }

    fn racing_link(dir_fd: libc::c_int, from: &CStr, name: &CStr) -> libc::c_int {
        plant_once(name);
        sys_link(dir_fd, from, name)
    }

    const NAMED_OPS: PublishOps = PublishOps {
        open_tmpfile: no_tmpfile,
        ..SYSTEM_OPS
    };
    const LINK_ONLY_OPS: PublishOps = PublishOps {
        open_tmpfile: no_tmpfile,
        renameat2_noreplace: no_rename_noreplace,
        ..SYSTEM_OPS
    };

    fn assert_publishes(tag: &str, ops: PublishOps) {
        let _guard = CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _dir = InDir::new(tag);
        let bytes: Vec<u8> = (0..1027u32).map(|i| (i * 31) as u8).collect();
        let name = write_output_file_with(&bytes, ops).unwrap();
        assert_eq!(outputs(), vec![PathBuf::from(".").join(&name)]);
        assert_eq!(name.len(), "jpws_0123456789abc.jpg".len());
        assert_eq!(std::fs::read(&name).unwrap(), bytes);
        assert_eq!(
            std::fs::metadata(&name).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(!has_staging_leftover(), "hidden staging file left behind");
    }

    #[test]
    fn publishes_from_anonymous_tmpfile() {
        assert_publishes("anon", SYSTEM_OPS);
    }

    #[test]
    fn publishes_from_named_temporary_with_rename_noreplace() {
        assert_publishes("named", NAMED_OPS);
    }

    #[test]
    fn publishes_from_named_temporary_with_link_fallback() {
        assert_publishes("link", LINK_ONLY_OPS);
    }

    #[test]
    fn falls_back_when_tmpfile_returns_einval_or_enosys() {
        fn einval_tmpfile(
            _: libc::c_int,
            _: &CStr,
            _: libc::c_int,
            _: libc::mode_t,
        ) -> libc::c_int {
            unsafe { *libc::__errno_location() = libc::EINVAL };
            -1
        }
        fn enosys_tmpfile(
            _: libc::c_int,
            _: &CStr,
            _: libc::c_int,
            _: libc::mode_t,
        ) -> libc::c_int {
            unsafe { *libc::__errno_location() = libc::ENOSYS };
            -1
        }
        assert_publishes(
            "tmpfile-einval",
            PublishOps {
                open_tmpfile: einval_tmpfile,
                ..SYSTEM_OPS
            },
        );
        assert_publishes(
            "tmpfile-enosys",
            PublishOps {
                open_tmpfile: enosys_tmpfile,
                ..SYSTEM_OPS
            },
        );
    }

    #[test]
    fn falls_back_to_named_when_procfs_and_empty_path_unavailable() {
        fn no_proc_linkat(
            _: libc::c_int,
            _: &CStr,
            _: libc::c_int,
            _: &CStr,
            _: libc::c_int,
        ) -> libc::c_int {
            unsafe { *libc::__errno_location() = libc::ENOENT };
            -1
        }
        assert_publishes(
            "no-proc-linkat",
            PublishOps {
                linkat: no_proc_linkat,
                ..SYSTEM_OPS
            },
        );
    }

    #[test]
    fn a_name_taken_mid_publish_is_never_replaced() {
        for (tag, ops) in [
            (
                "race-anon",
                PublishOps {
                    linkat: racing_linkat,
                    ..SYSTEM_OPS
                },
            ),
            (
                "race-named",
                PublishOps {
                    renameat2_noreplace: racing_rename,
                    ..NAMED_OPS
                },
            ),
            (
                "race-link",
                PublishOps {
                    link: racing_link,
                    ..LINK_ONLY_OPS
                },
            ),
        ] {
            let _guard = CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            *PLANTED.lock().unwrap() = false;
            let _dir = InDir::new(tag);
            std::fs::write("private.txt", b"private").unwrap();
            std::fs::set_permissions("private.txt", std::fs::Permissions::from_mode(0o600))
                .unwrap();

            let name = write_output_file_with(b"polyglot", ops).unwrap();
            assert!(*PLANTED.lock().unwrap(), "{tag}: the race was exercised");
            assert_eq!(outputs().len(), 1, "{tag}: one output under a free name");
            assert_eq!(std::fs::read(&name).unwrap(), b"polyglot");
            assert_eq!(
                std::fs::read("private.txt").unwrap(),
                b"private",
                "{tag}: target untouched"
            );
            assert_eq!(
                std::fs::metadata("private.txt")
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
            let planted = std::fs::read_dir(".")
                .unwrap()
                .filter(|e| e.as_ref().unwrap().file_type().unwrap().is_symlink())
                .count();
            assert_eq!(planted, 1, "{tag}: the planted symlink is not replaced");
            assert!(
                !has_staging_leftover(),
                "{tag}: hidden staging file left behind"
            );
        }
    }

    #[test]
    fn a_publish_failure_leaves_nothing_behind() {
        for (tag, ops) in [
            (
                "fail-anon",
                PublishOps {
                    linkat: failing_linkat,
                    ..SYSTEM_OPS
                },
            ),
            (
                "fail-named",
                PublishOps {
                    renameat2_noreplace: |_, _, _| {
                        unsafe { *libc::__errno_location() = libc::EIO };
                        -1
                    },
                    ..NAMED_OPS
                },
            ),
        ] {
            let _guard = CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let _dir = InDir::new(tag);
            let err = write_output_file_with(b"polyglot", ops).unwrap_err();
            assert!(
                err.starts_with("Write Error: Failed to publish output file: "),
                "{tag}: {err}"
            );
            assert!(outputs().is_empty(), "{tag}: no output");
            assert!(
                !has_staging_leftover(),
                "{tag}: hidden staging file left behind"
            );
        }
    }

    #[test]
    fn empty_output_is_rejected() {
        assert_eq!(
            write_output_file(&[]).unwrap_err(),
            "Image File Error: Output image is empty."
        );
    }

    #[test]
    fn directory_fd_stays_pinned_if_cwd_changes_mid_publish() {
        static CHDIR_TARGET: Mutex<Option<PathBuf>> = Mutex::new(None);
        fn chdir_once() {
            if let Some(target) = CHDIR_TARGET.lock().unwrap().take() {
                std::env::set_current_dir(target).unwrap();
            }
        }
        fn chdir_linkat(
            a: libc::c_int,
            b: &CStr,
            c: libc::c_int,
            name: &CStr,
            f: libc::c_int,
        ) -> libc::c_int {
            chdir_once();
            sys_linkat(a, b, c, name, f)
        }
        fn chdir_rename(dir_fd: libc::c_int, from: &CStr, name: &CStr) -> libc::c_int {
            chdir_once();
            sys_renameat2_noreplace(dir_fd, from, name)
        }
        fn chdir_link(dir_fd: libc::c_int, from: &CStr, name: &CStr) -> libc::c_int {
            chdir_once();
            sys_link(dir_fd, from, name)
        }

        for (tag, ops) in [
            (
                "chdir-anon",
                PublishOps {
                    linkat: chdir_linkat,
                    ..SYSTEM_OPS
                },
            ),
            (
                "chdir-named",
                PublishOps {
                    renameat2_noreplace: chdir_rename,
                    ..NAMED_OPS
                },
            ),
            (
                "chdir-link",
                PublishOps {
                    link: chdir_link,
                    ..LINK_ONLY_OPS
                },
            ),
        ] {
            let _guard = CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let dir = InDir::new(tag);
            let other = dir.dir.join("other");
            std::fs::create_dir(&other).unwrap();
            *CHDIR_TARGET.lock().unwrap() = Some(other.clone());

            let bytes = b"pinned-payload";
            let name = write_output_file_with(bytes, ops).unwrap();
            assert_eq!(std::env::current_dir().unwrap(), other, "{tag}: cwd changed");
            assert_eq!(
                std::fs::read_dir(&other).unwrap().count(),
                0,
                "{tag}: switched cwd stayed empty"
            );
            let published = dir.dir.join(&name);
            assert_eq!(std::fs::read(&published).unwrap(), bytes);
            assert_eq!(
                std::fs::metadata(&published).unwrap().permissions().mode() & 0o777,
                0o600
            );
            std::env::set_current_dir(&dir.dir).unwrap();
            assert!(!has_staging_leftover(), "{tag}: no staging leftover");
        }
    }

    #[test]
    fn dir_fsync_failure_reports_error_and_preserves_published_output() {
        fn eio_fsync(_: libc::c_int) -> libc::c_int {
            unsafe { *libc::__errno_location() = libc::EIO };
            -1
        }
        fn einval_fsync(_: libc::c_int) -> libc::c_int {
            unsafe { *libc::__errno_location() = libc::EINVAL };
            -1
        }
        for (tag, base_ops) in [
            ("dirsync-anon", SYSTEM_OPS),
            ("dirsync-named", NAMED_OPS),
            ("dirsync-link", LINK_ONLY_OPS),
        ] {
            let _guard = CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let _dir = InDir::new(tag);
            let err = write_output_file_with(
                b"durable-bytes",
                PublishOps {
                    fsync_dir: eio_fsync,
                    ..base_ops
                },
            )
            .unwrap_err();
            assert!(
                err.contains("was published, but failed to sync output directory"),
                "{tag}: {err}"
            );
            let outs = outputs();
            assert_eq!(outs.len(), 1, "{tag}: published output must be preserved");
            assert_eq!(std::fs::read(&outs[0]).unwrap(), b"durable-bytes");
        }
        // EINVAL on dir fsync is tolerated (filesystems without directory fsync).
        assert_publishes(
            "dirsync-einval",
            PublishOps {
                fsync_dir: einval_fsync,
                ..SYSTEM_OPS
            },
        );
    }

    #[test]
    fn hard_link_cleanup_failure_reports_error_and_preserves_output() {
        fn eio_unlink(_: libc::c_int, _: &CStr) -> libc::c_int {
            unsafe { *libc::__errno_location() = libc::EIO };
            -1
        }
        let _guard = CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _dir = InDir::new("unlink-fail");
        let err = write_output_file_with(
            b"link-cleanup-bytes",
            PublishOps {
                unlinkat: eio_unlink,
                ..LINK_ONLY_OPS
            },
        )
        .unwrap_err();
        assert!(
            err.contains("was published, but failed to remove temporary staging file"),
            "got: {err}"
        );
        let outs = outputs();
        assert_eq!(outs.len(), 1);
        assert_eq!(std::fs::read(&outs[0]).unwrap(), b"link-cleanup-bytes");
    }

    #[test]
    fn staged_entry_replaced_concurrently_is_rejected() {
        fn replace_staged_then_rename(dir_fd: libc::c_int, from: &CStr, to: &CStr) -> libc::c_int {
            let from_name = Path::new(from.to_str().unwrap());
            std::fs::write(".foreign_tmp", b"attacker").unwrap();
            std::fs::rename(".foreign_tmp", from_name).unwrap();
            sys_renameat2_noreplace(dir_fd, from, to)
        }
        fn replace_staged_then_link(dir_fd: libc::c_int, from: &CStr, to: &CStr) -> libc::c_int {
            let from_name = Path::new(from.to_str().unwrap());
            std::fs::write(".foreign_tmp", b"attacker").unwrap();
            std::fs::rename(".foreign_tmp", from_name).unwrap();
            sys_link(dir_fd, from, to)
        }
        for (tag, ops) in [
            (
                "swap-named",
                PublishOps {
                    renameat2_noreplace: replace_staged_then_rename,
                    ..NAMED_OPS
                },
            ),
            (
                "swap-link",
                PublishOps {
                    link: replace_staged_then_link,
                    ..LINK_ONLY_OPS
                },
            ),
        ] {
            let _guard = CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let _dir = InDir::new(tag);
            let err = write_output_file_with(b"legitimate-payload", ops).unwrap_err();
            assert!(
                err.contains("replaced concurrently"),
                "{tag}: unexpected err: {err}"
            );
        }
    }

    #[test]
    fn staged_fstat_failure_cleans_up_temporary_file() {
        fn failing_fstat(_: libc::c_int, _: &mut libc::stat) -> libc::c_int {
            unsafe { *libc::__errno_location() = libc::EIO };
            -1
        }
        let _guard = CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _dir = InDir::new("fstat-fail");
        let err = write_output_file_with(
            b"never-written",
            PublishOps {
                fstat_staged: failing_fstat,
                ..NAMED_OPS
            },
        )
        .unwrap_err();
        assert!(
            err.contains("Unable to stat temporary output file"),
            "unexpected err: {err}"
        );
        assert!(outputs().is_empty());
        assert!(!has_staging_leftover(), "empty temp file leaked on fstat failure");
    }

    #[test]
    fn permissive_umask_still_produces_0600_output() {
        struct UmaskGuard(libc::mode_t);
        impl Drop for UmaskGuard {
            fn drop(&mut self) {
                unsafe { libc::umask(self.0) };
            }
        }
        for (tag, ops) in [
            ("umask-anon", SYSTEM_OPS),
            ("umask-named", NAMED_OPS),
            ("umask-link", LINK_ONLY_OPS),
        ] {
            let _guard = CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let _umask = UmaskGuard(unsafe { libc::umask(0) });
            let _dir = InDir::new(tag);
            let name = write_output_file_with(b"private-output", ops).unwrap();
            assert_eq!(
                std::fs::metadata(&name).unwrap().permissions().mode() & 0o777,
                0o600,
                "{tag}: output must remain 0600 under umask 000"
            );
        }
    }
}
