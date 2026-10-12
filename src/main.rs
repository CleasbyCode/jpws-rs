//! jpws-rs — JPG-PowerShell polyglot generator.
//! Thin orchestration glue that mirrors jpws.cpp main().

use jpws_rs::args;
use jpws_rs::file_utils::{read_file, FileTypeCheck};
use jpws_rs::jpeg_process::ensure_image_compatible;
use jpws_rs::polyglot::{
    build_profile_payload, build_tail_stable_output,
    reject_unsupported_text_encoding, strip_utf8_bom,
    warn_if_script_starts_with_param_block,
};

use std::ffi::CStr;

fn main() {
    let args_vec: Vec<String> = std::env::args().collect();
    match run(&args_vec) {
        Ok(()) => std::process::exit(0),
        Err(msg) => {
            eprintln!("\n{}\n", msg);
            std::process::exit(1);
        }
    }
}

fn run(args_vec: &[String]) -> Result<(), String> {
    // Parse arguments
    let prog_args = match args::parse(args_vec)? {
        None => return Ok(()), // --info printed; exit 0
        Some(a) => a,
    };

    // Read files
    let mut image_file_vec = read_file(&prog_args.image_file_path, FileTypeCheck::CoverImage)?;
    let mut pwsh_file_vec = read_file(&prog_args.pwsh_file_path, FileTypeCheck::ScriptFile)?;

    // Encoding checks + BOM strip
    reject_unsupported_text_encoding(&pwsh_file_vec)?;
    strip_utf8_bom(&mut pwsh_file_vec);
    warn_if_script_starts_with_param_block(&pwsh_file_vec);

    // Build profile payload
    let profile_vec = build_profile_payload(&pwsh_file_vec)?;

    // Ensure image is compatible (may modify it)
    let image_was_modified = ensure_image_compatible(&mut image_file_vec)?;

    if image_was_modified {
        println!();
    }

    // Build tail-stable output
    let mut reencoded_for_tail_stability = false;
    let output_file_vec = build_tail_stable_output(
        &image_file_vec,
        &profile_vec,
        prog_args.option,
        &mut reencoded_for_tail_stability,
    )?;

    let total_output_size = output_file_vec.len();

    // Write output file
    let output_filename = write_output_file(&output_file_vec)?;

    // Print results
    println!(
        "\nSaved JPG-PowerShell polyglot image: {} ({} bytes).",
        output_filename, total_output_size
    );

    if reencoded_for_tail_stability {
        println!("\nTail validation avoided an output with extraneous bytes before EOI.");
    }

    if image_was_modified {
        println!("\nComment-block close sequences successfully removed from image.");
        println!("\nPlease check to make sure size & quality of cover image is acceptable.");
    }

    println!("\nComplete!\n");

    Ok(())
}

// ─── Output file writer ───────────────────────────────────────────────────────

/// Read 8 bytes from /dev/urandom and mask to 52 bits.
/// Mirrors C++ random_device + uniform_int_distribution<uint64> with OUTPUT_SUFFIX_MASK.
fn random_52bit_suffix() -> Result<u64, String> {
    const DEV_URANDOM: &[u8] = b"/dev/urandom\0";
    const OUTPUT_SUFFIX_MASK: u64 = (1u64 << 52) - 1;

    let fd = unsafe {
        libc::open(
            DEV_URANDOM.as_ptr() as *const libc::c_char,
            libc::O_RDONLY | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err("Write Error: Unable to open /dev/urandom for random suffix.".to_string());
    }

    let mut buf = [0u8; 8];
    let mut remaining = &mut buf[..];
    loop {
        let n = unsafe {
            libc::read(
                fd,
                remaining.as_mut_ptr() as *mut libc::c_void,
                remaining.len(),
            )
        };
        if n > 0 {
            remaining = &mut remaining[n as usize..];
            if remaining.is_empty() {
                break;
            }
        } else if n == 0 {
            unsafe { libc::close(fd) };
            return Err("Write Error: Unexpected EOF reading /dev/urandom.".to_string());
        } else {
            let err = unsafe { *libc::__errno_location() };
            if err != libc::EINTR {
                unsafe { libc::close(fd) };
                return Err("Write Error: Failed to read /dev/urandom.".to_string());
            }
            // EINTR → retry
        }
    }
    unsafe { libc::close(fd) };

    let val = u64::from_ne_bytes(buf) & OUTPUT_SUFFIX_MASK;
    Ok(val)
}

/// Get the glibc strerror message for `errno`. Mirrors C++ `std::system_category().message(errno)`.
fn strerror(errno: libc::c_int) -> String {
    unsafe { CStr::from_ptr(libc::strerror(errno)) }
        .to_string_lossy()
        .into_owned()
}

/// Unlink the output file, retrying up to 16 times on EINTR.
/// Mirrors C++ `unlinkOutputFileBestEffort`.
fn unlink_output_file_best_effort(filename: &str) {
    const MAX_UNLINK_RETRIES: usize = 16;
    let cstr = match std::ffi::CString::new(filename.as_bytes()) {
        Ok(s) => s,
        Err(_) => return,
    };
    for _ in 0..MAX_UNLINK_RETRIES {
        let rc = unsafe { libc::unlink(cstr.as_ptr()) };
        if rc == 0 {
            return;
        }
        let err = unsafe { *libc::__errno_location() };
        if err != libc::EINTR {
            return;
        }
    }
}

/// EINTR-safe full write. Mirrors C++ `writeOutputBytes`.
/// On error: unlinks the file and returns an Err.
fn write_output_bytes(filename: &str, fd: libc::c_int, bytes: &[u8]) -> Result<(), String> {
    let mut remaining = bytes;
    while !remaining.is_empty() {
        let chunk_size = remaining.len().min(isize::MAX as usize);
        let n = unsafe {
            libc::write(
                fd,
                remaining.as_ptr() as *const libc::c_void,
                chunk_size,
            )
        };
        if n > 0 {
            remaining = &remaining[n as usize..];
            continue;
        }
        if n == 0 {
            unlink_output_file_best_effort(filename);
            return Err("Write Error: Failed to write complete output file.".to_string());
        }
        // n < 0
        let err = unsafe { *libc::__errno_location() };
        if err != libc::EINTR {
            unlink_output_file_best_effort(filename);
            return Err(format!("Write Error: Failed to write output file: {}", strerror(err)));
        }
        // EINTR → retry
    }
    Ok(())
}

/// Write bytes to a uniquely-named `jpws_<13hex>.jpg` file.
/// Mirrors C++ `writeOutputFile`.
fn write_output_file(bytes: &[u8]) -> Result<String, String> {
    const OUTPUT_FLAGS: libc::c_int =
        libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_CLOEXEC | libc::O_NOFOLLOW;
    const OUTPUT_MODE: libc::mode_t = libc::S_IRUSR | libc::S_IWUSR;
    const MAX_OUTPUT_ATTEMPTS: usize = 64;

    if bytes.is_empty() {
        return Err("Image File Error: Output image is empty.".to_string());
    }

    for _ in 0..MAX_OUTPUT_ATTEMPTS {
        let suffix = random_52bit_suffix()?;
        let filename = format!("jpws_{:013x}.jpg", suffix);

        let cstr = std::ffi::CString::new(filename.as_bytes())
            .map_err(|_| "Write Error: Invalid output filename.".to_string())?;

        let fd = unsafe { libc::open(cstr.as_ptr(), OUTPUT_FLAGS, OUTPUT_MODE) };

        if fd < 0 {
            let err = unsafe { *libc::__errno_location() };
            if err == libc::EEXIST {
                continue; // try another name
            }
            return Err(format!(
                "Write Error: Unable to create output file: {}",
                strerror(err)
            ));
        }

        // Write bytes (EINTR-safe)
        if let Err(e) = write_output_bytes(&filename, fd, bytes) {
            // write_output_bytes already unlinked the file
            unsafe { libc::close(fd) };
            return Err(e);
        }

        // Close
        let close_rc = unsafe { libc::close(fd) };
        if close_rc != 0 {
            let err = unsafe { *libc::__errno_location() };
            unlink_output_file_best_effort(&filename);
            return Err(format!(
                "Write Error: Failed to close output file: {}",
                strerror(err)
            ));
        }

        // Best-effort fsync: reopen O_RDONLY and fsync; ignore failures.
        {
            let sync_fd = unsafe { libc::open(cstr.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC) };
            if sync_fd >= 0 {
                unsafe { libc::fsync(sync_fd) };
                unsafe { libc::close(sync_fd) };
            }
        }

        return Ok(filename);
    }

    Err("Write Error: Unable to create a unique output filename after multiple attempts.".to_string())
}
