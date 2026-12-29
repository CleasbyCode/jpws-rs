//! CLI argument parsing — mirrors args.cpp.

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OptionFlag {
    None,
    Alt,
}

#[derive(Debug)]
pub struct ProgramArgs {
    pub option: OptionFlag,
    pub image_file_path: PathBuf,
    pub pwsh_file_path: PathBuf,
}

/// Ok(None) => --info was printed; caller exits 0.
pub fn parse(args: &[String]) -> Result<Option<ProgramArgs>, String> {
    let os_args: Vec<OsString> = args.iter().map(OsString::from).collect();
    parse_os(&os_args)
}

/// OS-native argument parser that never panics on non-UTF-8 argv bytes.
/// Ok(None) => --info was printed; caller exits 0.
pub fn parse_os(args: &[OsString]) -> Result<Option<ProgramArgs>, String> {
    let program_name: &OsStr = args
        .first()
        .map(OsString::as_os_str)
        .unwrap_or_else(|| OsStr::new("jpws-rs"));

    // Extract basename from argv[0], fallback to "jpws-rs"
    let prog = display_program_name_os(program_name);

    if args.len() < 2 {
        return Err(usage_error(&prog));
    }

    if args[1].as_os_str() == OsStr::new("--info") {
        if args.len() != 2 {
            return Err(usage_error(&prog));
        }
        print_info();
        return Ok(None);
    }

    // Determine option and path start index
    let (option, path_idx) = if args.len() == 4 {
        if args[1].as_os_str() == OsStr::new("-alt") {
            (OptionFlag::Alt, 2usize)
        } else {
            return Err(usage_error(&prog));
        }
    } else if args.len() == 3 {
        (OptionFlag::None, 1usize)
    } else {
        return Err(usage_error(&prog));
    };

    let image_path = args[path_idx].as_os_str();
    let pwsh_path = args[path_idx + 1].as_os_str();

    if image_path.is_empty() || pwsh_path.is_empty() {
        return Err(usage_error(&prog));
    }

    Ok(Some(ProgramArgs {
        option,
        image_file_path: PathBuf::from(image_path),
        pwsh_file_path: PathBuf::from(pwsh_path),
    }))
}

/// Returns basename of program_name (sanitized), or "jpws-rs" if empty.
/// Mirrors displayProgramName().
fn display_program_name_os(program_name: &OsStr) -> String {
    let raw = std::path::Path::new(program_name)
        .file_name()
        .map(|n| n.as_encoded_bytes())
        .unwrap_or(b"");
    let chosen = if raw.is_empty() { b"jpws-rs".as_slice() } else { raw };
    crate::file_utils::sanitize_for_display(chosen)
}

/// Build the two-line usage error. Mirrors usageError(). Indent = len("Usage: ") = 7 spaces.
fn usage_error(prog: &str) -> String {
    let prefix = "Usage: ";
    let indent = " ".repeat(prefix.len());
    format!(
        "{}{} [-alt] <cover_image> <pwsh_script>\n{}{} --info",
        prefix, prog, indent, prog
    )
}

/// Print the --info text. Mirrors printInfo() with the Rust build section.
/// Sections outside build/usage/name are byte-for-byte identical to C++.
pub fn print_info() {
    print!(
        r#"

JPG-PowerShell Polyglot for X-Twitter (jpws-rs v2.1)
Created by Nicholas Cleasby (@CleasbyCode) 12/12/2024

CLI tool for embedding a PowerShell script within a JPG image,
creating a tweetable JPG-PowerShell polyglot file.

──────────────────────────
Build & install (Linux)
──────────────────────────

$ sudo apt install libturbojpeg0-dev libjpeg-dev
$ curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh

$ cargo build --release
# Optional: JPWS_NATIVE=1 cargo build --release  (enables native AVX2/FMA SIMD)

Build complete. Binary at 'target/release/jpws-rs'.

$ sudo install -m 0755 target/release/jpws-rs /usr/local/bin/jpws-rs
$ jpws-rs

Usage:  jpws-rs [-alt] <cover_image> <powershell_script>
        jpws-rs --info

Share your "PowerShell-embedded" JPG image on X-Twitter.

Max script size is {} bytes. (Optional 3-byte UTF-8 BOM is stripped before embedding.)
Max input and output image size is 5 MiB (5,242,880 bytes).

Security notice:
  - Generated images contain unauthenticated, plaintext executable PowerShell code.
  - Embedding provides no encryption or confidentiality; never embed secrets,
    API keys, tokens, or credentials.
  - JPEG validation checks image decodability only, not script safety or trust.
  - Treat downloaded polyglot images as untrusted executables: inspect the
    embedded script and run only in an appropriately restricted environment.

https://github.com/CleasbyCode/jpws

    "#,
        crate::file_utils::MAX_SCRIPT_FILE_SIZE
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn info_returns_none() {
        let result = parse(&s(&["jpws-rs", "--info"])).unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn parses_alt() {
        let result = parse(&s(&["jpws-rs", "-alt", "cover.jpg", "script.ps1"]))
            .unwrap()
            .unwrap();
        assert_eq!(result.option, OptionFlag::Alt);
        assert_eq!(result.image_file_path, PathBuf::from("cover.jpg"));
        assert_eq!(result.pwsh_file_path, PathBuf::from("script.ps1"));
    }

    #[test]
    fn parses_no_option() {
        let result = parse(&s(&["jpws-rs", "cover.jpg", "script.ps1"]))
            .unwrap()
            .unwrap();
        assert_eq!(result.option, OptionFlag::None);
        assert_eq!(result.image_file_path, PathBuf::from("cover.jpg"));
        assert_eq!(result.pwsh_file_path, PathBuf::from("script.ps1"));
    }

    #[test]
    fn rejects_bad_option() {
        let err = parse(&s(&["jpws-rs", "-x", "cover.jpg", "script.ps1"])).unwrap_err();
        assert!(err.contains("Usage: jpws-rs"), "got: {}", err);
        assert!(err.contains("[-alt]"), "got: {}", err);
    }

    #[test]
    fn rejects_wrong_arity() {
        // Too few args
        let err = parse(&s(&["jpws-rs", "cover.jpg"])).unwrap_err();
        assert!(err.contains("Usage: jpws-rs"), "got: {}", err);
        // Must contain both lines
        assert!(err.contains("[-alt]"), "got: {}", err);
        assert!(err.contains("--info"), "got: {}", err);
    }

    #[test]
    fn usage_uses_argv0_basename() {
        let err = parse(&s(&["/usr/bin/foo", "only_one_arg"])).unwrap_err();
        assert!(err.starts_with("Usage: foo "), "got: {}", err);
    }

    #[test]
    fn parse_os_sanitizes_non_utf8_and_bidi_argv0_without_panicking() {
        use std::os::unix::ffi::OsStringExt;

        let argv0 = OsString::from_vec(b"/usr/bin/jp\xFF\xE2\x80\xAEws".to_vec());
        let err = parse_os(&[argv0, OsString::from("only_one")]).unwrap_err();
        assert!(err.starts_with("Usage: jp??ws "), "got: {}", err);
    }
}
