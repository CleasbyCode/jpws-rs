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

pub fn parse(args: &[String]) -> Result<Option<ProgramArgs>, String> {
    let os_args: Vec<OsString> = args.iter().map(OsString::from).collect();
    parse_os(&os_args)
}

pub fn parse_os(args: &[OsString]) -> Result<Option<ProgramArgs>, String> {
    let argv0 = args.first().map(OsString::as_os_str).unwrap_or_else(|| OsStr::new("jpws-rs"));
    let raw = std::path::Path::new(argv0)
        .file_name()
        .map(OsStr::as_encoded_bytes)
        .filter(|b| !b.is_empty())
        .unwrap_or(b"jpws-rs");
    let prog = crate::file_utils::sanitize_for_display(raw);
    let usage = || format!("Usage: {prog} [-alt] <cover_image> <pwsh_script>\n       {prog} --info");

    if args.len() < 2 {
        return Err(usage());
    }
    if args[1].as_os_str() == OsStr::new("--info") {
        if args.len() != 2 {
            return Err(usage());
        }
        print_info()?;
        return Ok(None);
    }

    let (option, path_idx) = if args[1].as_os_str() == OsStr::new("-alt") {
        (OptionFlag::Alt, 2)
    } else {
        (OptionFlag::None, 1)
    };
    if args.len() - path_idx != 2 {
        return Err(usage());
    }

    let (image_path, pwsh_path) = (args[path_idx].as_os_str(), args[path_idx + 1].as_os_str());
    if image_path.is_empty() || pwsh_path.is_empty() {
        return Err(usage());
    }

    Ok(Some(ProgramArgs {
        option,
        image_file_path: PathBuf::from(image_path),
        pwsh_file_path: PathBuf::from(pwsh_path),
    }))
}

pub fn print_info() -> Result<(), String> {
    use std::io::Write as _;
    let mut out = std::io::stdout().lock();
    write!(
        out,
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
    )
    .and_then(|()| out.flush())
    .map_err(|err| format!("Output Error: Failed to write to standard output: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> { v.iter().map(|x| (*x).to_string()).collect() }

    #[test]
    fn info_returns_none() {
        assert!(parse(&s(&["jpws-rs", "--info"])).unwrap().is_none());
    }

    #[test]
    fn parses_alt() {
        let r = parse(&s(&["jpws-rs", "-alt", "cover.jpg", "script.ps1"])).unwrap().unwrap();
        assert_eq!(r.option, OptionFlag::Alt);
        assert_eq!(r.image_file_path, PathBuf::from("cover.jpg"));
        assert_eq!(r.pwsh_file_path, PathBuf::from("script.ps1"));
    }

    #[test]
    fn parses_no_option() {
        let r = parse(&s(&["jpws-rs", "cover.jpg", "script.ps1"])).unwrap().unwrap();
        assert_eq!(r.option, OptionFlag::None);
        assert_eq!(r.image_file_path, PathBuf::from("cover.jpg"));
        assert_eq!(r.pwsh_file_path, PathBuf::from("script.ps1"));
    }

    #[test]
    fn rejects_bad_option() {
        let err = parse(&s(&["jpws-rs", "-x", "cover.jpg", "script.ps1"])).unwrap_err();
        assert!(err.contains("Usage: jpws-rs") && err.contains("[-alt]"), "got: {err}");
    }

    #[test]
    fn rejects_wrong_arity() {
        let err = parse(&s(&["jpws-rs", "cover.jpg"])).unwrap_err();
        assert!(err.contains("Usage: jpws-rs") && err.contains("[-alt]") && err.contains("--info"), "got: {err}");
    }

    #[test]
    fn rejects_alt_with_wrong_arity() {
        for bad in [
            vec!["jpws-rs", "-alt"],
            vec!["jpws-rs", "-alt", "cover.jpg"],
            vec!["jpws-rs", "-alt", "cover.jpg", "script.ps1", "extra"],
        ] {
            let err = parse(&s(&bad)).unwrap_err();
            assert!(err.starts_with("Usage: jpws-rs "), "bad={bad:?}, got: {err}");
        }
    }

    #[test]
    fn usage_uses_argv0_basename() {
        assert!(parse(&s(&["/usr/bin/foo", "only_one_arg"])).unwrap_err().starts_with("Usage: foo "));
    }

    #[test]
    fn parse_os_sanitizes_non_utf8_and_bidi_argv0_without_panicking() {
        use std::os::unix::ffi::OsStringExt;
        let argv0 = OsString::from_vec(b"/usr/bin/jp\xFF\xE2\x80\xAEws".to_vec());
        let err = parse_os(&[argv0, OsString::from("only_one")]).unwrap_err();
        assert!(err.starts_with("Usage: jp??ws "), "got: {err}");
    }
}
