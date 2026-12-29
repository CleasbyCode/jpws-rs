//! Polyglot assembly: ICC profile payload, tail patch, validated output.
//! Mirrors jpws.cpp (the anonymous namespace functions + buildValidatedOutput).

use crate::args::OptionFlag;
use crate::file_utils::{MAX_IMAGE_FILE_SIZE, MAX_SCRIPT_FILE_SIZE, MIN_SCRIPT_FILE_SIZE};
use crate::jpeg_process::{tail_bytes_for_option, tail_patch_fits};
use crate::jpeg_warning_check::inspect_jpeg_full_decode;

// ─── Constants ────────────────────────────────────────────────────────────────

const JFIF_SIG_LENGTH: usize = 20;
const JFIF_COMMENT_BLOCK_INDEX: usize = 0x0C;
const SEGMENT_SIZE_FIELD_INDEX: usize = 0x16; // = 22
const PROFILE_SIZE_FIELD_INDEX: usize = 0x26; // = 38
const PWSH_INSERT_INDEX: usize = 6;
const TAIL_OFFSET: usize = 2;

// ─── ICC profile template (430 bytes, from jpws.cpp) ─────────────────────────
// First 4: FF E2 00 00; Last 4: 3C 23 0D 0A
// Script is inserted at position (430-6 = 424), i.e. 6 bytes from the end.

/// Cap on the ICC profile segment (FFE2). Mirrors MAX_PROFILE_SEGMENT_SIZE in common.h.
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

const PROFILE_COMMENT_CLOSE: [u8; 2] = [b'#', b'>'];
const PROFILE_COMMENT_CLOSE_OFFSET: usize = 418;

// ─── write_big_endian ─────────────────────────────────────────────────────────

/// Write `value` as big-endian `bytes`-wide integer into `vec` at `index`.
/// Mirrors C++ `writeBigEndian` with VERBATIM error strings.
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
    for byte_index in 0..bytes {
        let shift = (bytes - byte_index - 1) * 8;
        vec[index + byte_index] = ((value >> shift) & 0xFF) as u8;
    }
    Ok(())
}

// ─── Text encoding checks ─────────────────────────────────────────────────────

/// Reject UTF-32 and UTF-16 encoded scripts. Mirrors C++ `rejectUnsupportedTextEncoding`.
/// UTF-32 BOMs are checked FIRST since they share a prefix with UTF-16.
pub fn reject_unsupported_text_encoding(bytes: &[u8]) -> Result<(), String> {
    const UTF32_LE_BOM: [u8; 4] = [0xFF, 0xFE, 0x00, 0x00];
    const UTF32_BE_BOM: [u8; 4] = [0x00, 0x00, 0xFE, 0xFF];
    const UTF16_LE_BOM: [u8; 2] = [0xFF, 0xFE];
    const UTF16_BE_BOM: [u8; 2] = [0xFE, 0xFF];

    if bytes.len() >= 4 && (bytes[..4] == UTF32_LE_BOM || bytes[..4] == UTF32_BE_BOM) {
        return Err(
            "Script File Error: PowerShell script is UTF-32 encoded. \
             Re-save the script as UTF-8 (with or without BOM)."
                .to_string(),
        );
    }
    if bytes.len() >= 2 && (bytes[..2] == UTF16_LE_BOM || bytes[..2] == UTF16_BE_BOM) {
        return Err(
            "Script File Error: PowerShell script is UTF-16 encoded. \
             Re-save the script as UTF-8 (with or without BOM)."
                .to_string(),
        );
    }
    if bytes.contains(&0) {
        return Err(
            "Script File Error: PowerShell script contains NUL bytes (possible headerless UTF-16/UTF-32 or binary data). \
             Re-save the script as UTF-8 (with or without BOM)."
                .to_string(),
        );
    }
    if std::str::from_utf8(bytes).is_err() {
        return Err(
            "Script File Error: PowerShell script is not valid UTF-8. \
             Re-save the script as UTF-8 (with or without BOM)."
                .to_string(),
        );
    }
    Ok(())
}

/// Return a zero-copy slice with any leading UTF-8 BOM (EF BB BF) removed.
/// Mirrors C++ `stripUtf8Bom`.
pub fn strip_utf8_bom(bytes: &[u8]) -> &[u8] {
    const BOM: [u8; 3] = [0xEF, 0xBB, 0xBF];
    bytes.strip_prefix(&BOM).unwrap_or(bytes)
}

// ─── Leading script construct inspection ──────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LeadingScriptConstruct {
    None,
    UsingStatement,
    ScriptAttribute,
    ParamBlock,
}

/// Inspect leading PowerShell constructs that break or misbehave after the
/// polyglot header and leading `cls;`. Mirrors C++ `inspectLeadingScriptConstruct`.
pub fn inspect_leading_script_construct(script: &[u8]) -> LeadingScriptConstruct {
    let is_space = |b: u8| matches!(b, b' ' | b'\t' | b'\r' | b'\n');
    let is_ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let n = script.len();

    let skip_ws_and_comments = |idx: &mut usize| -> bool {
        while *idx < n {
            if is_space(script[*idx]) {
                *idx += 1;
            } else if script[*idx] == b'<' && *idx + 1 < n && script[*idx + 1] == b'#' {
                *idx += 2;
                while *idx + 1 < n && !(script[*idx] == b'#' && script[*idx + 1] == b'>') {
                    *idx += 1;
                }
                if *idx + 1 >= n {
                    return false;
                }
                *idx += 2;
            } else if script[*idx] == b'#' {
                while *idx < n && script[*idx] != b'\n' && script[*idx] != b'\r' {
                    *idx += 1;
                }
            } else {
                break;
            }
        }
        true
    };

    let matches_keyword = |idx: usize, keyword: &[u8]| -> bool {
        if n - idx < keyword.len() {
            return false;
        }
        if !script[idx..idx + keyword.len()]
            .iter()
            .zip(keyword)
            .all(|(b, kw)| b.to_ascii_lowercase() == *kw)
        {
            return false;
        }
        idx + keyword.len() == n
            || (!is_ident(script[idx + keyword.len()]) && script[idx + keyword.len()] != b'-')
    };

    let skip_attribute_block = |idx: &mut usize, is_script_only_attr: &mut bool| -> bool {
        let open_pos = *idx;
        let mut depth = 0usize;
        while *idx < n {
            let ch = script[*idx];
            *idx += 1;
            if ch == b'\'' {
                while *idx < n {
                    if script[*idx] == b'\'' {
                        *idx += 1;
                        if *idx < n && script[*idx] == b'\'' {
                            *idx += 1;
                            continue;
                        }
                        break;
                    }
                    *idx += 1;
                }
            } else if ch == b'"' {
                while *idx < n {
                    if script[*idx] == b'`' {
                        *idx += if *idx + 1 < n { 2 } else { 1 };
                        continue;
                    }
                    if script[*idx] == b'"' {
                        *idx += 1;
                        if *idx < n && script[*idx] == b'"' {
                            *idx += 1;
                            continue;
                        }
                        break;
                    }
                    *idx += 1;
                }
            } else if ch == b'[' {
                depth += 1;
            } else if ch == b']' {
                if depth == 0 {
                    return false;
                }
                depth -= 1;
                if depth == 0 {
                    let mut name_pos = open_pos + 1;
                    while name_pos < *idx - 1 && is_space(script[name_pos]) {
                        name_pos += 1;
                    }
                    if matches_keyword(name_pos, b"cmdletbinding")
                        || matches_keyword(name_pos, b"outputtype")
                    {
                        *is_script_only_attr = true;
                    }
                    return true;
                }
            }
        }
        false
    };

    let mut i = 0usize;
    if !skip_ws_and_comments(&mut i) {
        return LeadingScriptConstruct::None;
    }

    let mut saw_attribute = false;
    let mut saw_script_only_attribute = false;

    while i < n {
        if matches_keyword(i, b"using") {
            let mut after = i + 5;
            if after < n
                && (is_space(script[after])
                    || script[after] == b'#'
                    || (script[after] == b'<' && after + 1 < n && script[after + 1] == b'#'))
            {
                if !skip_ws_and_comments(&mut after) {
                    return LeadingScriptConstruct::None;
                }
                if matches_keyword(after, b"namespace")
                    || matches_keyword(after, b"module")
                    || matches_keyword(after, b"assembly")
                    || matches_keyword(after, b"command")
                {
                    return LeadingScriptConstruct::UsingStatement;
                }
            }
        }
        if script[i] == b'[' {
            let mut is_script_only_attr = false;
            if !skip_attribute_block(&mut i, &mut is_script_only_attr) {
                return LeadingScriptConstruct::None;
            }
            saw_attribute = true;
            saw_script_only_attribute |= is_script_only_attr;
            if !skip_ws_and_comments(&mut i) {
                return LeadingScriptConstruct::None;
            }
            continue;
        }
        break;
    }

    if matches_keyword(i, b"param") {
        i += 5;
        if skip_ws_and_comments(&mut i) && i < n && script[i] == b'(' {
            return if saw_attribute {
                LeadingScriptConstruct::ScriptAttribute
            } else {
                LeadingScriptConstruct::ParamBlock
            };
        }
    }

    if saw_script_only_attribute {
        return LeadingScriptConstruct::ScriptAttribute;
    }

    LeadingScriptConstruct::None
}

/// Reject a pre-inspected leading construct that becomes syntactically invalid
/// after the polyglot header. Mirrors C++ `rejectUnsupportedLeadingScriptConstruct`.
pub fn reject_unsupported_leading_script_construct(
    construct: LeadingScriptConstruct,
) -> Result<(), String> {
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

/// Warn (non-fatally) if the pre-inspected leading construct is a bare param()
/// block, since named parameters cannot bind in the polyglot.
pub fn warn_if_leading_construct_is_param_block(construct: LeadingScriptConstruct) {
    if construct != LeadingScriptConstruct::ParamBlock {
        return;
    }
    eprintln!(
        "\nWarning: PowerShell script begins with a param() block.\n\
         \nparam() cannot be the first statement in the polyglot: the embedded script runs after a leading \"cls;\".\n\
         \nBest case the script runs but named parameters (e.g. -Music) are ignored.\n\
         \nWorst case it fails to run at all.\n\
         \nRead $args instead, e.g.: $Music = $args -contains '-Music'\n\
         \nGenerating the image anyway."
    );
}

// ─── Profile payload builder ──────────────────────────────────────────────────

/// Checked addition with a context label. Mirrors C++ `checkedAdd`.
fn checked_add(lhs: usize, rhs: usize, context: &str) -> Result<usize, String> {
    lhs.checked_add(rhs)
        .ok_or_else(|| format!("{} size overflow.", context))
}

/// Checked subtraction with a context label. Mirrors C++ `checkedSub`.
fn checked_sub(lhs: usize, rhs: usize, context: &str) -> Result<usize, String> {
    if lhs < rhs {
        return Err(format!("{} size underflow.", context));
    }
    Ok(lhs - rhs)
}

/// Build the ICC profile payload (template + script inserted 6 bytes from end,
/// padded inside the trailing reopened comment if serialized size fields spell
/// "#>"). Mirrors C++ `buildProfilePayload`.
pub fn build_profile_payload(script_bytes: &[u8]) -> Result<Vec<u8>, String> {
    if script_bytes.len() < MIN_SCRIPT_FILE_SIZE {
        return Err("Script File Error: PowerShell script is below minimum size.".to_string());
    }
    if script_bytes.len() > MAX_SCRIPT_FILE_SIZE {
        return Err("Script File Error: PowerShell script exceeds maximum size limit.".to_string());
    }

    let insert_pos = checked_sub(ICC_PROFILE_TEMPLATE.len(), PWSH_INSERT_INDEX, "ICC profile")?;
    let capacity = checked_add(ICC_PROFILE_TEMPLATE.len(), script_bytes.len() + 1, "ICC profile")?;
    let mut profile_vec: Vec<u8> = Vec::with_capacity(capacity);
    profile_vec.extend_from_slice(&ICC_PROFILE_TEMPLATE[..insert_pos]);
    profile_vec.extend_from_slice(script_bytes);
    profile_vec.extend_from_slice(&ICC_PROFILE_TEMPLATE[insert_pos..]);

    const PROFILE_SEGMENT_SIZE_FIELD: usize = SEGMENT_SIZE_FIELD_INDEX - JFIF_SIG_LENGTH;
    const PROFILE_PROFILE_SIZE_FIELD: usize = PROFILE_SIZE_FIELD_INDEX - JFIF_SIG_LENGTH;

    loop {
        let segment_size = checked_sub(
            checked_add(profile_vec.len(), JFIF_SIG_LENGTH, "Profile segment")?,
            SEGMENT_SIZE_FIELD_INDEX,
            "Profile segment",
        )?;
        let profile_size = checked_sub(segment_size, 16, "ICC profile")?;

        const _: () = assert!(MAX_PROFILE_SEGMENT_SIZE <= u16::MAX as usize);
        if segment_size > MAX_PROFILE_SEGMENT_SIZE {
            return Err(
                "Segment Size Error: The profile segment (FFE2) exceeds the maximum size limit of 10KB."
                    .to_string(),
            );
        }

        write_big_endian(&mut profile_vec, PROFILE_SEGMENT_SIZE_FIELD, segment_size, 2)?;
        write_big_endian(&mut profile_vec, PROFILE_PROFILE_SIZE_FIELD, profile_size, 4)?;

        let prefix = &profile_vec[..PROFILE_COMMENT_CLOSE_OFFSET + PROFILE_COMMENT_CLOSE.len()];
        let first_close = prefix
            .windows(PROFILE_COMMENT_CLOSE.len())
            .position(|w| w == PROFILE_COMMENT_CLOSE);
        if first_close == Some(PROFILE_COMMENT_CLOSE_OFFSET) {
            break;
        }
        profile_vec.push(0);
    }

    Ok(profile_vec)
}

// ─── Tail patching ────────────────────────────────────────────────────────────

/// Patch the 10 bytes immediately before the final EOI marker.
/// Mirrors C++ `patchImageTail`.
pub fn patch_image_tail(image: &mut [u8], option: OptionFlag) -> Result<(), String> {
    const JPEG_EOI: [u8; 2] = [0xFF, 0xD9];
    const _: () = assert!(JFIF_SIG_LENGTH >= 10 + TAIL_OFFSET);
    let tail = tail_bytes_for_option(option);

    if image.len() < JFIF_SIG_LENGTH {
        return Err(
            "Image File Error: Image too small after processing to apply tail patch.".to_string(),
        );
    }

    if !image.ends_with(&JPEG_EOI) {
        return Err("Image File Error: Image does not end with a JPEG EOI marker.".to_string());
    }

    if !tail_patch_fits(image, tail.len()) {
        return Err(
            "Tail Patch Error: Final JPEG scan is too short or unsuitable for a safe tail patch. Try another cover image."
                .to_string(),
        );
    }

    let start = image.len() - tail.len() - TAIL_OFFSET;
    image[start..start + tail.len()].copy_from_slice(tail);

    Ok(())
}

// ─── JFIF comment block ───────────────────────────────────────────────────────

/// Write `[0x58, 0x54, 0x57, 0x0A, 0x3C, 0x23]` at offset 0x0C.
/// Mirrors C++ `writeJfifCommentBlock`.
pub fn write_jfif_comment_block(image: &mut [u8]) -> Result<(), String> {
    const COMMENT_BLOCK: [u8; 6] = [0x58, 0x54, 0x57, 0x0A, 0x3C, 0x23];

    if image.len() < JFIF_COMMENT_BLOCK_INDEX + COMMENT_BLOCK.len() {
        return Err(
            "Image File Error: Image too small to write JFIF comment block.".to_string(),
        );
    }

    image[JFIF_COMMENT_BLOCK_INDEX..JFIF_COMMENT_BLOCK_INDEX + COMMENT_BLOCK.len()]
        .copy_from_slice(&COMMENT_BLOCK);

    Ok(())
}

// ─── Polyglot assembly ────────────────────────────────────────────────────────

/// Assemble the final polyglot: first 20 bytes of image ∥ profile ∥ rest of image.
/// Mirrors C++ `buildPolyglotOutputBytes`.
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

pub struct ValidatedOutput {
    pub bytes: Vec<u8>,
    pub had_warnings: bool,
}

/// Assemble, tail-patch, stamp JFIF comment opener, and validate decoding.
/// Mirrors C++ `buildValidatedOutput`.
pub fn build_validated_output(
    image: &[u8],
    profile: &[u8],
    option: OptionFlag,
) -> Result<ValidatedOutput, String> {
    let mut output = build_polyglot_output_bytes(image, profile)?;
    patch_image_tail(&mut output, option)?;
    write_jfif_comment_block(&mut output)?;
    let warnings = inspect_jpeg_full_decode(&output);
    if warnings.is_fatal() {
        return Err(
            "Tail Patch Error: Patched JPEG cannot be decoded. Try another cover image.".to_string(),
        );
    }
    let had_warnings = warnings.has_unsafe_tail_warning();
    if had_warnings {
        println!(
            "\nNote: No completely warning-free tail candidate was found; using the highest-quality candidate with recoverable JPEG decoding warnings."
        );
    }
    Ok(ValidatedOutput {
        bytes: output,
        had_warnings,
    })
}

// ─── Tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icc_template_size_is_430() {
        assert_eq!(ICC_PROFILE_TEMPLATE.len(), 430);
        assert_eq!(&ICC_PROFILE_TEMPLATE[..4], &[0xFF, 0xE2, 0x00, 0x00]);
        assert_eq!(&ICC_PROFILE_TEMPLATE[426..], &[0x3C, 0x23, 0x0D, 0x0A]);
        assert_eq!(
            ICC_PROFILE_TEMPLATE
                .windows(2)
                .position(|w| w == PROFILE_COMMENT_CLOSE),
            Some(PROFILE_COMMENT_CLOSE_OFFSET)
        );
    }

    #[test]
    fn profile_payload_small_script() {
        let script = vec![0x41u8; 16];
        let payload = build_profile_payload(&script).expect("should succeed");
        assert_eq!(payload.len(), 446);
        assert_eq!(payload[2], 0x01);
        assert_eq!(payload[3], 0xBC);
        assert_eq!(&payload[18..22], &[0x00, 0x00, 0x01, 0xAC]);
        assert_eq!(&payload[424..440], script.as_slice());
    }

    #[test]
    fn profile_payload_collision_padding_and_cap() {
        for len in [8593usize, 8594, 8595, 8609, 8610, 8611, MAX_SCRIPT_FILE_SIZE] {
            let script = vec![b'A'; len];
            let payload = build_profile_payload(&script).expect("should succeed");
            let expected_pad = usize::from(len == 8594 || len == 8610);
            assert_eq!(payload.len(), ICC_PROFILE_TEMPLATE.len() + len + expected_pad);
            assert_eq!(
                payload.windows(2).position(|w| w == PROFILE_COMMENT_CLOSE),
                Some(PROFILE_COMMENT_CLOSE_OFFSET),
                "early close for len={len}"
            );
            if expected_pad == 1 {
                assert_eq!(*payload.last().unwrap(), 0);
            }
        }
        assert!(build_profile_payload(&vec![b'A'; MAX_SCRIPT_FILE_SIZE + 1]).is_err());
    }

    #[test]
    fn profile_payload_too_small() {
        let script = vec![0x41u8; 5];
        let err = build_profile_payload(&script).unwrap_err();
        assert_eq!(err, "Script File Error: PowerShell script is below minimum size.");
    }

    #[test]
    fn rejects_utf16_script() {
        let utf16_le = vec![0xFF, 0xFE, b'h', b'i', b' ', b't', b'h', b'e', b'r', b'e', b' ', b'p', b'a', b'd', b'd', b'i', b'n', b'g', 0x00, 0x00];
        let err = reject_unsupported_text_encoding(&utf16_le).unwrap_err();
        assert_eq!(
            err,
            "Script File Error: PowerShell script is UTF-16 encoded. Re-save the script as UTF-8 (with or without BOM)."
        );

        let utf16_be = vec![0xFE, 0xFF, b'h', b'i'];
        let err = reject_unsupported_text_encoding(&utf16_be).unwrap_err();
        assert!(err.contains("UTF-16"), "got: {err}");

        let utf32_le = vec![0xFF, 0xFE, 0x00, 0x00, b'x'];
        let err = reject_unsupported_text_encoding(&utf32_le).unwrap_err();
        assert!(err.contains("UTF-32"), "should be UTF-32 error, got: {err}");

        let utf8_bom = vec![0xEF, 0xBB, 0xBF, b'h', b'e', b'l', b'l', b'o'];
        assert!(reject_unsupported_text_encoding(&utf8_bom).is_ok());

        let plain = b"Write-Host 'hello'".to_vec();
        assert!(reject_unsupported_text_encoding(&plain).is_ok());

        let headerless_utf16le = b"W\x00r\x00i\x00t\x00e\x00";
        let err = reject_unsupported_text_encoding(headerless_utf16le).unwrap_err();
        assert!(err.contains("NUL bytes"), "got: {err}");

        let headerless_utf16be = b"\x00W\x00r\x00i\x00t\x00e";
        let err = reject_unsupported_text_encoding(headerless_utf16be).unwrap_err();
        assert!(err.contains("NUL bytes"), "got: {err}");

        // Malformed UTF-8 (invalid byte, overlong, surrogate, truncated sequence) must be rejected.
        for bad_utf8 in [
            b"Write-Host '\xFF'".as_slice(),
            b"Write-Host '\xC0\xAF'".as_slice(),
            b"Write-Host '\xED\xA0\x80'".as_slice(),
            b"Write-Host '\xE2\x82'".as_slice(),
        ] {
            let err = reject_unsupported_text_encoding(bad_utf8).unwrap_err();
            assert!(err.contains("not valid UTF-8"), "got: {err}");
        }

        // Valid UTF-8 scripts with tabs, CR/LF, and multi-byte Unicode must be accepted.
        let valid_unicode = "Write-Host\t'café 写真'\r\n".as_bytes();
        assert!(reject_unsupported_text_encoding(valid_unicode).is_ok());
    }

    #[test]
    fn strips_utf8_bom() {
        let data = vec![0xEF, 0xBB, 0xBF, b'h', b'i'];
        assert_eq!(strip_utf8_bom(&data), b"hi");

        let data2 = b"hello".to_vec();
        assert_eq!(strip_utf8_bom(&data2), b"hello");

        let data3 = vec![0xEF, 0xBB, b'x'];
        assert_eq!(strip_utf8_bom(&data3), &[0xEF, 0xBB, b'x']);
    }

    #[test]
    fn leading_construct_detection_handles_using_attributes_param_and_cr() {
        assert_eq!(
            inspect_leading_script_construct(b"param([switch]$Music)"),
            LeadingScriptConstruct::ParamBlock
        );
        assert_eq!(
            inspect_leading_script_construct(b"# cr comment\rparam($x)"),
            LeadingScriptConstruct::ParamBlock
        );
        assert_eq!(
            inspect_leading_script_construct(b"param <# hi #> ($x)"),
            LeadingScriptConstruct::ParamBlock
        );

        assert_eq!(
            inspect_leading_script_construct(b"using namespace System.IO\nWrite-Output 'hi'"),
            LeadingScriptConstruct::UsingStatement
        );
        assert_eq!(
            inspect_leading_script_construct(b"USING MODULE MyMod\nWrite-Output 'hi'"),
            LeadingScriptConstruct::UsingStatement
        );
        assert_eq!(
            inspect_leading_script_construct(b"  # comment\nusing assembly System.Drawing\nWrite-Output 'hi'"),
            LeadingScriptConstruct::UsingStatement
        );
        assert_eq!(
            inspect_leading_script_construct(b"using <# c #> command Get-Date\nWrite-Output 'hi'"),
            LeadingScriptConstruct::UsingStatement
        );
        assert_eq!(
            inspect_leading_script_construct(
                b"using namespace System.IO\n[ValidatePattern('[a-z]')] param($x)"
            ),
            LeadingScriptConstruct::UsingStatement
        );

        assert_eq!(
            inspect_leading_script_construct(b"[CmdletBinding()]\nparam([switch]$Music)"),
            LeadingScriptConstruct::ScriptAttribute
        );
        assert_eq!(
            inspect_leading_script_construct(
                b"[CmdletBinding(SupportsShouldProcess=$true)]\n[OutputType([string])]\nPARAM ($x)"
            ),
            LeadingScriptConstruct::ScriptAttribute
        );
        assert_eq!(
            inspect_leading_script_construct(b"[ValidatePattern('[a-z]')] param($x)"),
            LeadingScriptConstruct::ScriptAttribute
        );
        assert_eq!(
            inspect_leading_script_construct(b"[CmdletBinding()]\nWrite-Host 'hi'"),
            LeadingScriptConstruct::ScriptAttribute
        );

        assert_eq!(
            inspect_leading_script_construct(b"[Console]::Clear()"),
            LeadingScriptConstruct::None
        );
        assert_eq!(
            inspect_leading_script_construct(b"[int]$x = 5"),
            LeadingScriptConstruct::None
        );
        assert_eq!(
            inspect_leading_script_construct(b"[ValidateRange(1,10)]$x = 5"),
            LeadingScriptConstruct::None
        );
        assert_eq!(
            inspect_leading_script_construct(b"parameter(1)"),
            LeadingScriptConstruct::None
        );
        assert_eq!(
            inspect_leading_script_construct(b"# using namespace System.IO\nWrite-Host 'hi'"),
            LeadingScriptConstruct::None
        );
        assert_eq!(
            inspect_leading_script_construct(b"Write-Host 'hi'"),
            LeadingScriptConstruct::None
        );

        let reject_leading = |script: &[u8]| {
            reject_unsupported_leading_script_construct(inspect_leading_script_construct(script))
        };
        assert!(
            reject_leading(b"using namespace System.IO\nWrite-Output 'hi'")
                .unwrap_err()
                .contains("UsingMustBeAtStartOfScript")
        );
        assert!(
            reject_leading(b"[CmdletBinding()]\nparam($x)\nWrite-Output $x")
                .unwrap_err()
                .contains("script-level attribute")
        );
        assert!(reject_leading(b"param($x)\nWrite-Host 'ok'").is_ok());
        assert!(reject_leading(b"[Console]::Clear()").is_ok());
    }

    #[test]
    fn tail_patch_default_and_alt() {
        let make_scan = || {
            let mut img = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
            img.resize(20, 0);
            img.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x02]);
            img.extend_from_slice(&[0x11; 20]);
            img.extend_from_slice(&[0xFF, 0xD9]);
            img
        };

        let mut img = make_scan();
        let len = img.len();
        patch_image_tail(&mut img, OptionFlag::None).expect("should succeed");
        assert_eq!(&img[len - 12..len - 2], tail_bytes_for_option(OptionFlag::None));
        assert_eq!(&img[len - 2..], &[0xFF, 0xD9]);

        let mut img2 = make_scan();
        patch_image_tail(&mut img2, OptionFlag::Alt).expect("should succeed");
        assert_eq!(&img2[len - 12..len - 2], tail_bytes_for_option(OptionFlag::Alt));
        assert_eq!(&img2[len - 2..], &[0xFF, 0xD9]);
    }

    #[test]
    fn write_big_endian_bounds() {
        let mut v = vec![0u8; 4];
        let err = write_big_endian(&mut v, 0, 42, 0).unwrap_err();
        assert_eq!(err, "writeBigEndian: invalid byte count.");

        let err = write_big_endian(&mut v, 0, 42, 9).unwrap_err();
        assert_eq!(err, "writeBigEndian: invalid byte count.");

        let err = write_big_endian(&mut v, 3, 0, 2).unwrap_err();
        assert_eq!(err, "writeBigEndian: index out of bounds.");

        let err = write_big_endian(&mut v, 0, 256, 1).unwrap_err();
        assert_eq!(err, "writeBigEndian: value exceeds range for requested byte width.");

        let err = write_big_endian(&mut v, 0, 65536, 2).unwrap_err();
        assert_eq!(err, "writeBigEndian: value exceeds range for requested byte width.");

        let mut v2 = vec![0u8; 4];
        write_big_endian(&mut v2, 1, 0x1234, 2).unwrap();
        assert_eq!(v2, [0x00, 0x12, 0x34, 0x00]);
    }

    #[test]
    fn checked_add_overflow() {
        let err = checked_add(usize::MAX, 1, "Profile segment").unwrap_err();
        assert_eq!(err, "Profile segment size overflow.");
    }

    #[test]
    fn checked_sub_underflow() {
        let err = checked_sub(5, 10, "ICC profile").unwrap_err();
        assert_eq!(err, "ICC profile size underflow.");
    }
}
