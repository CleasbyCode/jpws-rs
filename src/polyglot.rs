//! Polyglot assembly: ICC profile payload and validated output.

use crate::file_utils::{MAX_IMAGE_FILE_SIZE, MAX_SCRIPT_FILE_SIZE, MIN_SCRIPT_FILE_SIZE};
use crate::jpeg_process::has_valid_embedded_tail;
use crate::jpeg_warning_check::inspect_jpeg_full_decode;

const JFIF_SIG_LENGTH: usize = 20;
const JFIF_COMMENT_BLOCK_INDEX: usize = 0x0C;
const SEGMENT_SIZE_FIELD_INDEX: usize = 0x16;
const PROFILE_SIZE_FIELD_INDEX: usize = 0x26;
const PWSH_INSERT_INDEX: usize = 6;
const PROFILE_COMMENT_CLOSE: [u8; 2] = [b'#', b'>'];
const PROFILE_COMMENT_CLOSE_OFFSET: usize = 418;

pub const MAX_PROFILE_SEGMENT_SIZE: usize = 10 * 1024;

pub const ICC_PROFILE_TEMPLATE: [u8; 430] = [
    0xFF, 0xE2, 0x00, 0x00, 0x49, 0x43, 0x43, 0x5F, 0x50, 0x52, 0x4F, 0x46, 0x49, 0x4C, 0x45, 0x00, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x5F, 0x6A, 0x70, 0x77,
    0x73, 0x5F, 0x00, 0x00, 0x6D, 0x6E, 0x74, 0x72, 0x52, 0x47, 0x42, 0x20, 0x58, 0x59, 0x5A, 0x20, 0x07, 0xE2, 0x00, 0x03, 0x00, 0x14, 0x00, 0x09, 0x00, 0x0E,
    0x00, 0x1D, 0x61, 0x63, 0x73, 0x70, 0x4D, 0x53, 0x46, 0x54, 0x00, 0x00, 0x00, 0x00, 0x73, 0x61, 0x77, 0x73, 0x63, 0x74, 0x72, 0x6C, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xF6, 0xD6, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0xD3, 0x2D, 0x68, 0x61, 0x6E, 0x64, 0xEB, 0x77,
    0x1F, 0x3C, 0xAA, 0x53, 0x51, 0x02, 0xE9, 0x3E, 0x28, 0x6C, 0x91, 0x46, 0xAE, 0x57, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x09, 0x64, 0x65, 0x73, 0x63, 0x00, 0x00,
    0x00, 0xF0, 0x00, 0x00, 0x00, 0x1C, 0x77, 0x74, 0x70, 0x74, 0x00, 0x00, 0x01, 0x0C, 0x00, 0x00, 0x00, 0x14, 0x72, 0x58, 0x59, 0x5A, 0x00, 0x00, 0x01, 0x20,
    0x00, 0x00, 0x00, 0x14, 0x67, 0x58, 0x59, 0x5A, 0x00, 0x00, 0x01, 0x34, 0x00, 0x00, 0x00, 0x14, 0x62, 0x58, 0x59, 0x5A, 0x00, 0x00, 0x01, 0x48, 0x00, 0x00,
    0x00, 0x14, 0x72, 0x54, 0x52, 0x43, 0x00, 0x00, 0x01, 0x5C, 0x00, 0x00, 0x00, 0x34, 0x67, 0x54, 0x52, 0x43, 0x00, 0x00, 0x01, 0x5C, 0x00, 0x00, 0x00, 0x34,
    0x62, 0x54, 0x52, 0x43, 0x00, 0x00, 0x01, 0x5C, 0x00, 0x00, 0x00, 0x34, 0x63, 0x70, 0x72, 0x74, 0x00, 0x00, 0x01, 0x90, 0x00, 0x00, 0x00, 0x01, 0x64, 0x65,
    0x73, 0x63, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x05, 0x6E, 0x52, 0x47, 0x42, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x58, 0x59, 0x5A, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xF3, 0x54, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x16, 0xC9, 0x58, 0x59, 0x5A, 0x20, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x6F, 0xA0, 0x00, 0x00, 0x38, 0xF2, 0x00, 0x00, 0x03, 0x8F, 0x58, 0x59, 0x5A, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x62, 0x96,
    0x00, 0x00, 0xB7, 0x89, 0x00, 0x00, 0x18, 0xDA, 0x58, 0x59, 0x5A, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x24, 0xA0, 0x00, 0x00, 0x0F, 0x85, 0x00, 0x00,
    0xB6, 0xC4, 0x63, 0x75, 0x72, 0x76, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x14, 0x00, 0x00, 0x01, 0x07, 0x02, 0xB5, 0x05, 0x6B, 0x09, 0x36, 0x0E, 0x50,
    0x14, 0xB1, 0x1C, 0x80, 0x25, 0xC8, 0x30, 0xA1, 0x3D, 0x19, 0x4B, 0x40, 0x5B, 0x27, 0x6C, 0xDB, 0x80, 0x6B, 0x95, 0xE3, 0xAD, 0x50, 0xC6, 0xC2, 0xE2, 0x31,
    0xFF, 0xFF, 0x23, 0x3E, 0x63, 0x6C, 0x73, 0x3B, 0x0D, 0x0A, 0x3C, 0x23, 0x0D, 0x0A,
];

pub fn write_big_endian(vec: &mut [u8], index: usize, value: usize, bytes: usize) -> Result<(), String> {
    if bytes == 0 || bytes > std::mem::size_of::<usize>() {
        return Err("writeBigEndian: invalid byte count.".to_string());
    }
    if index > vec.len() || bytes > vec.len() - index {
        return Err("writeBigEndian: index out of bounds.".to_string());
    }
    if bytes < std::mem::size_of::<usize>() && value >= (1usize << (bytes * 8)) {
        return Err("writeBigEndian: value exceeds range for requested byte width.".to_string());
    }
    for i in 0..bytes {
        vec[index + i] = ((value >> ((bytes - i - 1) * 8)) & 0xFF) as u8;
    }
    Ok(())
}

pub fn reject_unsupported_text_encoding(bytes: &[u8]) -> Result<(), String> {
    const RESAVE: &str = " Re-save the script as UTF-8 (with or without BOM).";
    if bytes.starts_with(&[0xFF, 0xFE, 0x00, 0x00]) || bytes.starts_with(&[0x00, 0x00, 0xFE, 0xFF]) {
        return Err(format!("Script File Error: PowerShell script is UTF-32 encoded.{RESAVE}"));
    }
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
        return Err(format!("Script File Error: PowerShell script is UTF-16 encoded.{RESAVE}"));
    }
    if bytes.contains(&0) {
        return Err(format!(
            "Script File Error: PowerShell script contains NUL bytes (possible headerless UTF-16/UTF-32 or binary data).{RESAVE}"
        ));
    }
    if std::str::from_utf8(bytes).is_err() {
        return Err(format!("Script File Error: PowerShell script is not valid UTF-8.{RESAVE}"));
    }
    Ok(())
}

pub fn strip_utf8_bom(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LeadingScriptConstruct {
    None,
    UsingStatement,
    ScriptAttribute,
    ParamBlock,
}

pub fn inspect_leading_script_construct(script: &[u8]) -> LeadingScriptConstruct {
    let is_space = |b: u8| matches!(b, b' ' | b'\t' | b'\r' | b'\n');
    let is_ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let n = script.len();

    let skip_ws_and_comments = |idx: &mut usize| -> bool {
        while *idx < n {
            if is_space(script[*idx]) {
                *idx += 1;
            } else if script[*idx..].starts_with(b"<#") {
                *idx += 2;
                while *idx + 1 < n && !script[*idx..].starts_with(b"#>") { *idx += 1; }
                if *idx + 1 >= n { return false; }
                *idx += 2;
            } else if script[*idx] == b'#' {
                while *idx < n && !matches!(script[*idx], b'\n' | b'\r') { *idx += 1; }
            } else {
                break;
            }
        }
        true
    };

    let matches_kw = |idx: usize, kw: &[u8]| -> bool {
        n - idx >= kw.len()
            && script[idx..idx + kw.len()].eq_ignore_ascii_case(kw)
            && (idx + kw.len() == n || (!is_ident(script[idx + kw.len()]) && script[idx + kw.len()] != b'-'))
    };

    let skip_quoted = |idx: &mut usize, quote: u8, backtick: bool| {
        while *idx < n {
            if backtick && script[*idx] == b'`' {
                *idx += if *idx + 1 < n { 2 } else { 1 };
            } else if script[*idx] == quote {
                *idx += 1;
                if *idx < n && script[*idx] == quote { *idx += 1; continue; }
                break;
            } else {
                *idx += 1;
            }
        }
    };

    let skip_attr = |idx: &mut usize, script_only: &mut bool| -> bool {
        let (open_pos, mut depth) = (*idx, 0usize);
        while *idx < n {
            let ch = script[*idx];
            *idx += 1;
            match ch {
                b'\'' | b'"' => skip_quoted(idx, ch, ch == b'"'),
                b'[' => depth += 1,
                b']' => {
                    if depth == 0 { return false; }
                    depth -= 1;
                    if depth == 0 {
                        let mut p = open_pos + 1;
                        while p < *idx - 1 && is_space(script[p]) { p += 1; }
                        if matches_kw(p, b"cmdletbinding") || matches_kw(p, b"outputtype") {
                            *script_only = true;
                        }
                        return true;
                    }
                }
                _ => {}
            }
        }
        false
    };

    let mut i = 0;
    if !skip_ws_and_comments(&mut i) { return LeadingScriptConstruct::None; }
    let (mut saw_attr, mut saw_script_only) = (false, false);

    while i < n {
        if matches_kw(i, b"using") {
            let mut after = i + 5;
            if after < n && (is_space(script[after]) || script[after] == b'#' || script[after..].starts_with(b"<#")) {
                if !skip_ws_and_comments(&mut after) { return LeadingScriptConstruct::None; }
                if [b"namespace".as_slice(), b"module", b"assembly", b"command"].iter().any(|k| matches_kw(after, k)) {
                    return LeadingScriptConstruct::UsingStatement;
                }
            }
        }
        if script[i] == b'[' {
            let mut is_script_only = false;
            if !skip_attr(&mut i, &mut is_script_only) || !skip_ws_and_comments(&mut i) {
                return LeadingScriptConstruct::None;
            }
            saw_attr = true;
            saw_script_only |= is_script_only;
            continue;
        }
        break;
    }

    if matches_kw(i, b"param") {
        i += 5;
        if skip_ws_and_comments(&mut i) && i < n && script[i] == b'(' {
            return if saw_attr { LeadingScriptConstruct::ScriptAttribute } else { LeadingScriptConstruct::ParamBlock };
        }
    }
    if saw_script_only { LeadingScriptConstruct::ScriptAttribute } else { LeadingScriptConstruct::None }
}

pub fn reject_unsupported_leading_script_construct(construct: LeadingScriptConstruct) -> Result<(), String> {
    match construct {
        LeadingScriptConstruct::UsingStatement => Err(
            "Script Compatibility Error: PowerShell script starts with a \"using\" statement \
             (using namespace/module/assembly/command), which must appear at the start of a script \
             and fails to parse after the polyglot header (UsingMustBeAtStartOfScript). \
             Use full type names, Import-Module, or Add-Type instead."
                .to_string(),
        ),
        LeadingScriptConstruct::ScriptAttribute => Err(
            "Script Compatibility Error: PowerShell script starts with a script-level attribute \
             (such as [CmdletBinding()] or [OutputType(...)] before param()), which causes a \
             syntax error after the polyglot header. Remove the script attributes and param() block \
             and read $args instead."
                .to_string(),
        ),
        LeadingScriptConstruct::ParamBlock | LeadingScriptConstruct::None => Ok(()),
    }
}

pub fn warn_if_leading_construct_is_param_block(construct: LeadingScriptConstruct) {
    if construct == LeadingScriptConstruct::ParamBlock {
        eprintln!(
            "\nWarning: PowerShell script begins with a param() block.\n\
             \nparam() cannot be the first statement in the polyglot: the embedded script runs after a leading \"cls;\".\n\
             \nBest case the script runs but named parameters (e.g. -Music) are ignored.\n\
             \nWorst case it fails to run at all.\n\
             \nRead $args instead, e.g.: $Music = $args -contains '-Music'\n\
             \nGenerating the image anyway."
        );
    }
}

fn checked_add(lhs: usize, rhs: usize, ctx: &str) -> Result<usize, String> {
    lhs.checked_add(rhs).ok_or_else(|| format!("{ctx} size overflow."))
}

fn checked_sub(lhs: usize, rhs: usize, ctx: &str) -> Result<usize, String> {
    lhs.checked_sub(rhs).ok_or_else(|| format!("{ctx} size underflow."))
}

pub fn build_profile_payload(script_bytes: &[u8]) -> Result<Vec<u8>, String> {
    if script_bytes.len() < MIN_SCRIPT_FILE_SIZE {
        return Err("Script File Error: PowerShell script is below minimum size.".to_string());
    }
    if script_bytes.len() > MAX_SCRIPT_FILE_SIZE {
        return Err("Script File Error: PowerShell script exceeds maximum size limit.".to_string());
    }

    let insert_pos = checked_sub(ICC_PROFILE_TEMPLATE.len(), PWSH_INSERT_INDEX, "ICC profile")?;
    let mut profile = Vec::with_capacity(checked_add(ICC_PROFILE_TEMPLATE.len(), script_bytes.len() + 1, "ICC profile")?);
    profile.extend_from_slice(&ICC_PROFILE_TEMPLATE[..insert_pos]);
    profile.extend_from_slice(script_bytes);
    profile.extend_from_slice(&ICC_PROFILE_TEMPLATE[insert_pos..]);

    const _: () = assert!(MAX_PROFILE_SEGMENT_SIZE <= u16::MAX as usize);
    loop {
        let segment_size = checked_sub(checked_add(profile.len(), JFIF_SIG_LENGTH, "Profile segment")?, SEGMENT_SIZE_FIELD_INDEX, "Profile segment")?;
        let profile_size = checked_sub(segment_size, 16, "ICC profile")?;
        if segment_size > MAX_PROFILE_SEGMENT_SIZE {
            return Err("Segment Size Error: The profile segment (FFE2) exceeds the maximum size limit of 10KB.".to_string());
        }
        write_big_endian(&mut profile, SEGMENT_SIZE_FIELD_INDEX - JFIF_SIG_LENGTH, segment_size, 2)?;
        write_big_endian(&mut profile, PROFILE_SIZE_FIELD_INDEX - JFIF_SIG_LENGTH, profile_size, 4)?;

        let prefix = &profile[..PROFILE_COMMENT_CLOSE_OFFSET + PROFILE_COMMENT_CLOSE.len()];
        if prefix.windows(2).position(|w| w == PROFILE_COMMENT_CLOSE) == Some(PROFILE_COMMENT_CLOSE_OFFSET) {
            break;
        }
        profile.push(0);
    }
    Ok(profile)
}

pub fn write_jfif_comment_block(image: &mut [u8]) -> Result<(), String> {
    const BLOCK: [u8; 6] = [0x58, 0x54, 0x57, 0x0A, 0x3C, 0x23];
    if image.len() < JFIF_COMMENT_BLOCK_INDEX + BLOCK.len() {
        return Err("Image File Error: Image too small to write JFIF comment block.".to_string());
    }
    image[JFIF_COMMENT_BLOCK_INDEX..JFIF_COMMENT_BLOCK_INDEX + BLOCK.len()].copy_from_slice(&BLOCK);
    Ok(())
}

pub fn build_polyglot_output_bytes(image: &[u8], profile: &[u8]) -> Result<Vec<u8>, String> {
    if image.len() < JFIF_SIG_LENGTH {
        return Err("Image File Error: Image too small to write output.".to_string());
    }
    let total = checked_add(image.len(), profile.len(), "Output image")?;
    if total > MAX_IMAGE_FILE_SIZE {
        return Err("Image File Error: Output image exceeds the 5 MiB size limit.".to_string());
    }
    let mut output = Vec::with_capacity(total);
    output.extend_from_slice(&image[..JFIF_SIG_LENGTH]);
    output.extend_from_slice(profile);
    output.extend_from_slice(&image[JFIF_SIG_LENGTH..]);
    Ok(output)
}

#[derive(Debug)]
pub struct ValidatedOutput {
    pub bytes: Vec<u8>,
    pub had_warnings: bool,
}

pub fn build_validated_output(image: &[u8], profile: &[u8]) -> Result<ValidatedOutput, String> {
    build_validated_output_with_warnings(image, profile, None)
}

pub fn build_validated_output_with_warnings(
    image: &[u8],
    profile: &[u8],
    mut had_warnings_out: Option<&mut bool>,
) -> Result<ValidatedOutput, String> {
    if let Some(flag) = had_warnings_out.as_deref_mut() {
        *flag = false;
    }
    if !has_valid_embedded_tail(image) {
        return Err(
            "Tail Embed Error: Final JPEG scan is missing a valid embedded closing tail. Try another cover image."
                .to_string(),
        );
    }
    let mut output = build_polyglot_output_bytes(image, profile)?;
    write_jfif_comment_block(&mut output)?;
    let warnings = inspect_jpeg_full_decode(&output);
    if let Some(flag) = had_warnings_out {
        *flag = warnings.has_warning != 0;
    }
    if warnings.is_fatal() {
        return Err("Tail Embed Error: Output JPEG cannot be decoded. Try another cover image.".to_string());
    }
    if warnings.has_unsafe_tail_warning() {
        return Err("Tail Embed Error: Output JPEG produced decoding warnings. Try another cover image.".to_string());
    }
    Ok(ValidatedOutput { bytes: output, had_warnings: false })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icc_template_size_is_430() {
        assert_eq!(ICC_PROFILE_TEMPLATE.len(), 430);
        assert_eq!(&ICC_PROFILE_TEMPLATE[..4], &[0xFF, 0xE2, 0x00, 0x00]);
        assert_eq!(&ICC_PROFILE_TEMPLATE[426..], &[0x3C, 0x23, 0x0D, 0x0A]);
        assert_eq!(ICC_PROFILE_TEMPLATE.windows(2).position(|w| w == PROFILE_COMMENT_CLOSE), Some(PROFILE_COMMENT_CLOSE_OFFSET));
    }

    #[test]
    fn profile_payload_small_script() {
        let script = vec![0x41u8; 16];
        let payload = build_profile_payload(&script).unwrap();
        assert_eq!(payload.len(), 446);
        assert_eq!(&payload[2..4], &[0x01, 0xBC]);
        assert_eq!(&payload[18..22], &[0x00, 0x00, 0x01, 0xAC]);
        assert_eq!(&payload[424..440], script.as_slice());
    }

    #[test]
    fn profile_payload_collision_padding_and_cap() {
        for len in [8593usize, 8594, 8595, 8609, 8610, 8611, MAX_SCRIPT_FILE_SIZE] {
            let payload = build_profile_payload(&vec![b'A'; len]).unwrap();
            let pad = usize::from(len == 8594 || len == 8610);
            assert_eq!(payload.len(), ICC_PROFILE_TEMPLATE.len() + len + pad);
            assert_eq!(payload.windows(2).position(|w| w == PROFILE_COMMENT_CLOSE), Some(PROFILE_COMMENT_CLOSE_OFFSET));
            if pad == 1 { assert_eq!(*payload.last().unwrap(), 0); }
        }
        assert!(build_profile_payload(&vec![b'A'; MAX_SCRIPT_FILE_SIZE + 1]).is_err());
    }

    #[test]
    fn profile_payload_too_small() {
        assert_eq!(build_profile_payload(&vec![0x41u8; 5]).unwrap_err(),
                   "Script File Error: PowerShell script is below minimum size.");
    }

    #[test]
    fn rejects_utf16_script() {
        assert_eq!(reject_unsupported_text_encoding(&[0xFF, 0xFE, b'h', b'i']).unwrap_err(),
                   "Script File Error: PowerShell script is UTF-16 encoded. Re-save the script as UTF-8 (with or without BOM).");
        assert!(reject_unsupported_text_encoding(&[0xFE, 0xFF, b'h', b'i']).unwrap_err().contains("UTF-16 encoded"));
        assert!(reject_unsupported_text_encoding(&[0xFF, 0xFE, 0, 0, b'x']).unwrap_err().contains("UTF-32 encoded"));
        assert!(reject_unsupported_text_encoding(&[0, 0, 0xFE, 0xFF, 0, 0, 0, b'x']).unwrap_err().contains("UTF-32 encoded"));
        assert!(reject_unsupported_text_encoding(&[0xEF, 0xBB, 0xBF, b'h', b'i']).is_ok());
        assert!(reject_unsupported_text_encoding(b"Write-Host 'hello'").is_ok());
        assert!(reject_unsupported_text_encoding(b"W\x00r\x00i\x00t\x00e\x00").unwrap_err().contains("NUL bytes"));
        assert!(reject_unsupported_text_encoding(b"\x00W\x00r\x00i\x00t\x00e").unwrap_err().contains("NUL bytes"));
        for bad in [b"Write-Host '\xFF'".as_slice(), b"Write-Host '\xC0\xAF'", b"Write-Host '\xED\xA0\x80'", b"Write-Host '\xE2\x82'"] {
            assert!(reject_unsupported_text_encoding(bad).unwrap_err().contains("not valid UTF-8"));
        }
        assert!(reject_unsupported_text_encoding("Write-Host\t'café 写真'\r\n".as_bytes()).is_ok());
    }

    #[test]
    fn strips_utf8_bom() {
        assert_eq!(strip_utf8_bom(&[0xEF, 0xBB, 0xBF, b'h', b'i']), b"hi");
        assert_eq!(strip_utf8_bom(b"hello"), b"hello");
        assert_eq!(strip_utf8_bom(&[0xEF, 0xBB, b'x']), &[0xEF, 0xBB, b'x']);
    }

    #[test]
    fn leading_construct_detection_handles_using_attributes_param_and_cr() {
        use LeadingScriptConstruct::*;
        for (src, exp) in [
            (b"param([switch]$Music)".as_slice(), ParamBlock),
            (b"# cr comment\rparam($x)", ParamBlock),
            (b"param <# hi #> ($x)", ParamBlock),
            (b"using namespace System.IO\nWrite-Output 'hi'", UsingStatement),
            (b"USING MODULE MyMod\nWrite-Output 'hi'", UsingStatement),
            (b"  # comment\nusing assembly System.Drawing\nWrite-Output 'hi'", UsingStatement),
            (b"using <# c #> command Get-Date\nWrite-Output 'hi'", UsingStatement),
            (b"using namespace System.IO\n[ValidatePattern('[a-z]')] param($x)", UsingStatement),
            (b"[CmdletBinding()]\nparam([switch]$Music)", ScriptAttribute),
            (b"[CmdletBinding(SupportsShouldProcess=$true)]\n[OutputType([string])]\nPARAM ($x)", ScriptAttribute),
            (b"[ValidatePattern('[a-z]')] param($x)", ScriptAttribute),
            (b"[ValidatePattern(\"a`\"]b\")] param($x)", ScriptAttribute),
            (b"[ValidatePattern('a`')] param($x)", ScriptAttribute),
            (b"[ValidatePattern('a'']b')] param($x)", ScriptAttribute),
            (b"[CmdletBinding()]\nWrite-Host 'hi'", ScriptAttribute),
            (b"[OutputType([string])]\nWrite-Host 'hi'", ScriptAttribute),
            (b"[Console]::Clear()", None),
            (b"[int]$x = 5", None),
            (b"[ValidateRange(1,10)]$x = 5", None),
            (b"parameter(1)", None),
            (b"param-check($x)\nWrite-Host 'hi'", None),
            (b"using namespace-x\nWrite-Host 'hi'", None),
            (b"using-tool namespace System.IO\nWrite-Host 'hi'", None),
            (b"# using namespace System.IO\nWrite-Host 'hi'", None),
            (b"Write-Host 'hi'", None),
        ] {
            assert_eq!(inspect_leading_script_construct(src), exp);
        }
        let reject = |s: &[u8]| reject_unsupported_leading_script_construct(inspect_leading_script_construct(s));
        assert!(reject(b"using namespace System.IO\nWrite-Output 'hi'").unwrap_err().contains("UsingMustBeAtStartOfScript"));
        assert!(reject(b"[CmdletBinding()]\nparam($x)\nWrite-Output $x").unwrap_err().contains("script-level attribute"));
        assert!(reject(b"[OutputType([string])]\nWrite-Output 'hi'").unwrap_err().contains("script-level attribute"));
        assert!(reject(b"[ValidatePattern(\"a`\"]b\")] param($x)\nWrite-Output $x").unwrap_err().contains("script-level attribute"));
        assert!(reject(b"param($x)\nWrite-Host 'ok'").is_ok());
        assert!(reject(b"using namespace-x\nWrite-Host 'ok'").is_ok());
        assert!(reject(b"[Console]::Clear()").is_ok());
    }

    #[test]
    fn validated_output_rejects_missing_or_undecodable_tail() {
        let profile = build_profile_payload(&vec![b'A'; 10]).unwrap();

        let mut no_tail = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
        no_tail.resize(20, 0);
        no_tail.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x02]);
        no_tail.extend_from_slice(&[0x11; 20]);
        no_tail.extend_from_slice(&[0xFF, 0xD9]);
        assert!(build_validated_output(&no_tail, &profile).unwrap_err().contains("missing a valid embedded closing tail"));

        // Valid embedded tail structure, but no SOF frame header -> fatal decode error.
        let mut undecodable = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
        undecodable.resize(20, 0);
        undecodable.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x02, 0x11, 0x22, 0x23, 0x3E, 0x0D, 0x23, 0x00, 0x07, 0xFF, 0xD9]);
        assert!(build_validated_output(&undecodable, &profile).unwrap_err().contains("cannot be decoded"));
    }

    #[test]
    fn validated_output_rejects_recoverable_warnings_and_roundtrips_completed_polyglot() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/pwsh_scripts/G9RVg_rWEAAZXrk.jpeg");
        let Ok(mut cover) = std::fs::read(path) else { return };
        crate::jpeg_process::ensure_image_compatible(&mut cover, MAX_IMAGE_FILE_SIZE, true).unwrap();
        let profile = build_profile_payload(&vec![b'A'; 16]).unwrap();

        let built = build_validated_output(&cover, &profile).unwrap();
        assert!(!built.had_warnings);

        // 1) Bare coefficient round-trip regenerates an identical 20-byte JFIF APP0 header
        //    and preserves DQT..EOI identically while discarding APP2.
        let find_dqt = |b: &[u8]| b.windows(2).position(|w| w == [0xFF, 0xDB]).unwrap();
        let stripped = crate::jpeg_warning_check::test_lossless_roundtrip(&built.bytes, false);
        assert_ne!(stripped, built.bytes);
        assert_eq!(&stripped[..JFIF_SIG_LENGTH], &built.bytes[..JFIF_SIG_LENGTH]);
        assert_eq!(&stripped[find_dqt(&stripped)..], &built.bytes[find_dqt(&built.bytes)..]);

        // 2) APP0/APP2-preserving round-trip reproduces the entire completed polyglot identically.
        let preserved = crate::jpeg_warning_check::test_lossless_roundtrip(&built.bytes, true);
        assert_eq!(preserved, built.bytes);

        // 3) Degraded non-fatal JPEG with recoverable warning must be rejected by final validation.
        let mut degraded = cover;
        let (mut pos, mut first_sos_end, mut second_marker) = (2usize, 0usize, 0usize);
        while pos + 3 < degraded.len() && degraded[pos] == 0xFF {
            let marker = degraded[pos + 1];
            let len = usize::from(u16::from_be_bytes([degraded[pos + 2], degraded[pos + 3]]));
            pos += 2 + len;
            if marker == 0xDA {
                first_sos_end = pos;
                for scan in pos..degraded.len() - 1 {
                    if degraded[scan] == 0xFF && degraded[scan + 1] != 0x00 {
                        second_marker = scan;
                        break;
                    }
                }
                break;
            }
        }
        assert!(first_sos_end > 0 && second_marker > first_sos_end + 32);
        degraded.drain(first_sos_end + 16..second_marker);
        assert!(has_valid_embedded_tail(&degraded));
        let w = inspect_jpeg_full_decode(&degraded);
        assert!(!w.is_fatal() && w.has_unsafe_tail_warning());
        let mut reported_warnings = false;
        let err = build_validated_output_with_warnings(&degraded, &profile, Some(&mut reported_warnings)).unwrap_err();
        assert!(err.contains("decoding warnings"), "got: {err}");
        assert!(reported_warnings);
    }

    #[test]
    fn write_big_endian_bounds() {
        let mut v = vec![0u8; 4];
        assert_eq!(write_big_endian(&mut v, 0, 42, 0).unwrap_err(), "writeBigEndian: invalid byte count.");
        assert_eq!(write_big_endian(&mut v, 0, 42, 9).unwrap_err(), "writeBigEndian: invalid byte count.");
        assert_eq!(write_big_endian(&mut v, 3, 0, 2).unwrap_err(), "writeBigEndian: index out of bounds.");
        assert_eq!(write_big_endian(&mut v, 0, 256, 1).unwrap_err(), "writeBigEndian: value exceeds range for requested byte width.");
        assert_eq!(write_big_endian(&mut v, 0, 65536, 2).unwrap_err(), "writeBigEndian: value exceeds range for requested byte width.");
        write_big_endian(&mut v, 1, 0x1234, 2).unwrap();
        assert_eq!(v, [0x00, 0x12, 0x34, 0x00]);
    }

    #[test]
    fn checked_add_overflow() {
        assert_eq!(checked_add(usize::MAX, 1, "Profile segment").unwrap_err(), "Profile segment size overflow.");
    }

    #[test]
    fn checked_sub_underflow() {
        assert_eq!(checked_sub(5, 10, "ICC profile").unwrap_err(), "ICC profile size underflow.");
    }
}
