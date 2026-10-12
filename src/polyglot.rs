//! Polyglot assembly: ICC profile payload, tail patch, tail-stability loop.
//! Mirrors jpws.cpp (the anonymous namespace functions + buildTailStableOutput).

use crate::args::OptionFlag;
use crate::jpeg_process::make_tail_retry_candidate;
use crate::jpeg_warning_check::inspect_jpeg_warnings;

// ─── Constants ────────────────────────────────────────────────────────────────

const JFIF_SIG_LENGTH: usize = 20;
const JFIF_COMMENT_BLOCK_INDEX: usize = 0x0C;
const SEGMENT_SIZE_FIELD_INDEX: usize = 0x16; // = 22
const PROFILE_SIZE_FIELD_INDEX: usize = 0x26; // = 38
const PWSH_INSERT_INDEX: usize = 6;
const TAIL_OFFSET: usize = 2;
const TAIL_SEARCH_WINDOW: usize = 256;
const MAX_TAIL_STABILITY_RETRIES: i32 = 512;

// ─── ICC profile template (430 bytes, from jpws.cpp:64-82) ───────────────────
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
    Ok(())
}

/// Remove UTF-8 BOM (EF BB BF) if present. Mirrors C++ `stripUtf8Bom`.
pub fn strip_utf8_bom(bytes: &mut Vec<u8>) {
    const BOM: [u8; 3] = [0xEF, 0xBB, 0xBF];
    if bytes.len() >= 3 && bytes[..3] == BOM {
        bytes.drain(..3);
    }
}

// ─── param() block warning ──────────────────────────────────────────────────────

/// True if the script's first real (non-comment) token is a `param(` block.
/// The embedded script runs after a leading "cls;" in the polyglot, so a param()
/// block is never the first statement and named parameters (e.g. -Music) cannot
/// bind. Skips whitespace and #/<# #> comments before checking. Mirrors C++
/// `scriptStartsWithParamBlock`.
pub fn script_starts_with_param_block(script: &[u8]) -> bool {
    let is_space = |b: u8| b == b' ' || b == b'\t' || b == b'\r' || b == b'\n';

    let n = script.len();
    let mut i = 0;
    while i < n {
        if is_space(script[i]) {
            i += 1;
        } else if script[i] == b'<' && i + 1 < n && script[i + 1] == b'#' {
            i += 2; // block comment: skip to "#>"
            while i + 1 < n && !(script[i] == b'#' && script[i + 1] == b'>') {
                i += 1;
            }
            if i + 1 >= n {
                return false; // unterminated block comment
            }
            i += 2;
        } else if script[i] == b'#' {
            while i < n && script[i] != b'\n' {
                i += 1; // line comment: skip to EOL
            }
        } else {
            break; // first real (non-comment) token
        }
    }

    const PARAM_KEYWORD: &[u8] = b"param";
    if n - i < PARAM_KEYWORD.len() {
        return false;
    }
    if !script[i..i + PARAM_KEYWORD.len()]
        .iter()
        .zip(PARAM_KEYWORD)
        .all(|(b, kw)| b.to_ascii_lowercase() == *kw)
    {
        return false;
    }

    let mut j = i + PARAM_KEYWORD.len();
    while j < n && is_space(script[j]) {
        j += 1;
    }
    j < n && script[j] == b'('
}

/// Warn (non-fatally) if the script begins with a param() block, since named
/// parameters cannot bind in the polyglot. Mirrors C++ `warnIfScriptStartsWithParamBlock`.
pub fn warn_if_script_starts_with_param_block(script: &[u8]) {
    if !script_starts_with_param_block(script) {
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

/// Build the ICC profile payload (template + script inserted 6 bytes from end).
/// Mirrors C++ `buildProfilePayload`.
pub fn build_profile_payload(script_bytes: &[u8]) -> Result<Vec<u8>, String> {
    const MIN_SCRIPT_PAYLOAD_SIZE: usize = 10;
    if script_bytes.len() < MIN_SCRIPT_PAYLOAD_SIZE {
        return Err("Script File Error: PowerShell script is below minimum size.".to_string());
    }

    let mut profile_vec: Vec<u8> = ICC_PROFILE_TEMPLATE.to_vec();

    // Insert script at (end - PWSH_INSERT_INDEX)
    let insert_pos = checked_sub(profile_vec.len(), PWSH_INSERT_INDEX, "ICC profile")?;
    // Reserve to avoid repeated allocations (mirrors C++ reserve + insert)
    let new_len = checked_add(profile_vec.len(), script_bytes.len(), "ICC profile")?;
    profile_vec.reserve(new_len - profile_vec.len());
    profile_vec.splice(insert_pos..insert_pos, script_bytes.iter().copied());

    let profile_len = profile_vec.len();

    // segment_size = profile_len + JFIF_SIG_LENGTH - SEGMENT_SIZE_FIELD_INDEX
    let segment_size = checked_sub(
        checked_add(profile_len, JFIF_SIG_LENGTH, "Profile segment")?,
        SEGMENT_SIZE_FIELD_INDEX,
        "Profile segment",
    )?;

    let profile_size = checked_sub(segment_size, 16, "ICC profile")?;

    // Validate sizes
    if segment_size > MAX_PROFILE_SEGMENT_SIZE {
        return Err(
            "Segment Size Error: The profile segment (FFE2) exceeds the maximum size limit of 10KB."
                .to_string(),
        );
    }
    if segment_size > u16::MAX as usize {
        return Err("Segment Size Error: Segment size exceeds 16-bit field capacity.".to_string());
    }

    // Write BE fields into profile_vec (not into the JFIF prefix, which isn't prepended yet).
    // PROFILE_SEGMENT_SIZE_FIELD = SEGMENT_SIZE_FIELD_INDEX - JFIF_SIG_LENGTH = 22 - 20 = 2
    // PROFILE_PROFILE_SIZE_FIELD = PROFILE_SIZE_FIELD_INDEX - JFIF_SIG_LENGTH = 38 - 20 = 18
    const PROFILE_SEGMENT_SIZE_FIELD: usize = SEGMENT_SIZE_FIELD_INDEX - JFIF_SIG_LENGTH;
    const PROFILE_PROFILE_SIZE_FIELD: usize = PROFILE_SIZE_FIELD_INDEX - JFIF_SIG_LENGTH;

    write_big_endian(&mut profile_vec, PROFILE_SEGMENT_SIZE_FIELD, segment_size, 2)?;
    write_big_endian(&mut profile_vec, PROFILE_PROFILE_SIZE_FIELD, profile_size, 4)?;

    Ok(profile_vec)
}

// ─── Tail patching ────────────────────────────────────────────────────────────

/// Default tail bytes (option = None). From jpws.cpp `makeDefaultTailBytes()`.
const DEFAULT_TAIL_BYTES: [u8; 10] = [
    0x9e, 0x23, 0x3e, 0x0d, 0x23, 0x00, 0x00, 0x20, 0x20, 0x00,
];

/// Alt tail bytes (option = Alt). From jpws.cpp `makeAltTailBytes()`.
const ALT_TAIL_BYTES: [u8; 10] = [
    0x00, 0x20, 0x20, 0x00, 0x00, 0x23, 0x3E, 0x0D, 0x23, 0x9e,
];

/// Patch the image tail with the appropriate 10-byte sequence.
///
/// C++ uses `ranges::reverse_copy(tail_bytes, rbegin() + TAIL_OFFSET)` which
/// writes the bytes of `tail_bytes` in reverse order starting at `rbegin()+2`.
/// That is equivalent to (in forward indexing):
///
///   image[len-12..len-2] = reverse(tail_bytes)... but since reverse_copy copies
///   from `tail_bytes.begin()` to `tail_bytes.end()` into the reverse iterator,
///   it places `tail_bytes[0]` at `rbegin()+2` (= `image[len-3]`) and
///   `tail_bytes[9]` at `image[len-12]`.
///
/// Net result: `image[len-12..len-2]` = `tail_bytes` in FORWARD order.
/// (The reverse iterator reversal + the copy-from-start = double-reverse = forward.)
///
/// Mirrors C++ `patchImageTail`.
pub fn patch_image_tail(image: &mut [u8], option: OptionFlag) -> Result<(), String> {
    let tail = match option {
        OptionFlag::Alt => &ALT_TAIL_BYTES,
        OptionFlag::None => &DEFAULT_TAIL_BYTES,
    };

    if image.len() < JFIF_SIG_LENGTH || image.len() < tail.len() + TAIL_OFFSET {
        return Err(
            "Image File Error: Image too small after processing to apply tail patch.".to_string(),
        );
    }

    let len = image.len();
    // image[len-12..len-2] = tail (forward order)
    // tail.len() = 10; TAIL_OFFSET = 2; so start = len - 10 - 2 = len - 12
    let start = len - tail.len() - TAIL_OFFSET;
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
    let mut output = Vec::with_capacity(total);
    output.extend_from_slice(&image[..JFIF_SIG_LENGTH]);
    output.extend_from_slice(profile);
    output.extend_from_slice(&image[JFIF_SIG_LENGTH..]);
    Ok(output)
}

// ─── Tail close sequence check ────────────────────────────────────────────────

/// Returns true if `#>` (0x23, 0x3E) appears within the last 256 bytes of `bytes`.
/// Mirrors C++ `containsTailCloseSequence`.
pub fn contains_tail_close_sequence(bytes: &[u8]) -> bool {
    const CLOSE: [u8; 2] = [0x23, 0x3E];
    let window = if bytes.len() > TAIL_SEARCH_WINDOW {
        &bytes[bytes.len() - TAIL_SEARCH_WINDOW..]
    } else {
        bytes
    };
    window.windows(2).any(|w| w == CLOSE)
}

// ─── Tail-stability loop ──────────────────────────────────────────────────────

/// Build a tail-stable polyglot output, re-encoding the image as needed.
/// Mirrors C++ `buildTailStableOutput`.
pub fn build_tail_stable_output(
    compatible_image: &[u8],
    profile: &[u8],
    option: OptionFlag,
    reencoded: &mut bool,
) -> Result<Vec<u8>, String> {
    // attempt 0: use the compatible image as-is
    // attempts 1..=MAX_TAIL_STABILITY_RETRIES: re-encode via make_tail_retry_candidate
    for attempt in 0..=MAX_TAIL_STABILITY_RETRIES {
        let mut candidate: Vec<u8>;
        if attempt == 0 {
            candidate = compatible_image.to_vec();
        } else {
            let mut out = Vec::new();
            match make_tail_retry_candidate(compatible_image, &mut out, attempt - 1)? {
                // Mirrors C++ `TailRetryGenerator`: exhausted => break; a candidate
                // that still contains "#>" (skip) => try the next one; a clean
                // candidate (ready) => proceed to patch + validate it.
                None => break,           // exhausted
                Some(false) => continue, // still contains "#>": skip
                Some(true) => {}         // clean: proceed
            }
            candidate = out;
        }

        patch_image_tail(&mut candidate, option)?;
        write_jfif_comment_block(&mut candidate)?;

        let output = build_polyglot_output_bytes(&candidate, profile)?;

        if !contains_tail_close_sequence(&output) {
            return Err(
                "Tail Patch Error: Expected close-comment sequence was not present in output tail."
                    .to_string(),
            );
        }

        // Re-encode-on-warning DISABLED (X/Twitter compatibility test):
        // accept the first tail-patched candidate unconditionally, as long as the
        // close-comment (#>) sequence is present in the tail. The warning
        // inspection is kept for information only and no longer forces a cover
        // re-encode (which was stripping the sequence after X download).
        let summary = inspect_jpeg_warnings(&output);
        if summary.has_unsafe_tail_warning() {
            println!(
                "\nTail validation reported extraneous bytes before EOI; keeping cover image as-is (re-encode disabled)."
            );
        }
        *reencoded = false;
        return Ok(output);
    }

    Err(
        "Image Compatibility Error: Unable to produce a tail-stable output image. \
         Try another image or adjust JPEG quality/dimensions."
            .to_string(),
    )
}

// ─── Tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    // ── icc_template_size_is_430 ──────────────────────────────────────────────

    #[test]
    fn icc_template_size_is_430() {
        assert_eq!(ICC_PROFILE_TEMPLATE.len(), 430);
        assert_eq!(&ICC_PROFILE_TEMPLATE[..4], &[0xFF, 0xE2, 0x00, 0x00]);
        assert_eq!(&ICC_PROFILE_TEMPLATE[426..], &[0x3C, 0x23, 0x0D, 0x0A]);
    }

    // ── profile_payload_small_script ──────────────────────────────────────────

    #[test]
    fn profile_payload_small_script() {
        // 16-byte script (well above the 10-byte minimum)
        let script = vec![0x41u8; 16]; // b"AAAAAAAAAAAAAAAA"
        let payload = build_profile_payload(&script).expect("should succeed");

        // profile_vec = 430 + 16 = 446 bytes
        assert_eq!(payload.len(), 446);

        // segment_size = 446 + 20 - 22 = 444 = 0x01BC  → bytes [0x01, 0xBC] at offset 2
        assert_eq!(payload[2], 0x01, "segment_size high byte");
        assert_eq!(payload[3], 0xBC, "segment_size low byte");

        // profile_size = 444 - 16 = 428 = 0x0000_01AC  → 4 bytes at offset 18
        assert_eq!(&payload[18..22], &[0x00, 0x00, 0x01, 0xAC], "profile_size BE");

        // Script is at positions [424..440] in the payload
        assert_eq!(&payload[424..440], script.as_slice(), "script location");
    }

    #[test]
    fn profile_payload_too_small() {
        let script = vec![0x41u8; 5]; // 5 bytes < 10
        let err = build_profile_payload(&script).unwrap_err();
        assert_eq!(err, "Script File Error: PowerShell script is below minimum size.");
    }

    // ── rejects_utf16_script ──────────────────────────────────────────────────

    #[test]
    fn rejects_utf16_script() {
        // UTF-16 LE BOM: FF FE
        let utf16_le = vec![0xFF, 0xFE, b'h', b'i', b' ', b't', b'h', b'e', b'r', b'e', b' ', b'p', b'a', b'd', b'd', b'i', b'n', b'g', 0x00, 0x00];
        let err = reject_unsupported_text_encoding(&utf16_le).unwrap_err();
        assert_eq!(
            err,
            "Script File Error: PowerShell script is UTF-16 encoded. Re-save the script as UTF-8 (with or without BOM)."
        );

        // UTF-16 BE BOM: FE FF
        let utf16_be = vec![0xFE, 0xFF, b'h', b'i'];
        let err = reject_unsupported_text_encoding(&utf16_be).unwrap_err();
        assert!(err.contains("UTF-16"), "got: {err}");

        // UTF-32 LE BOM: FF FE 00 00 (also matches UTF-16 prefix but must be caught as UTF-32)
        let utf32_le = vec![0xFF, 0xFE, 0x00, 0x00, b'x'];
        let err = reject_unsupported_text_encoding(&utf32_le).unwrap_err();
        assert!(err.contains("UTF-32"), "should be UTF-32 error, got: {err}");

        // UTF-8 with BOM should pass
        let utf8_bom = vec![0xEF, 0xBB, 0xBF, b'h', b'e', b'l', b'l', b'o'];
        assert!(reject_unsupported_text_encoding(&utf8_bom).is_ok());

        // Plain ASCII should pass
        let plain = b"Write-Host 'hello'".to_vec();
        assert!(reject_unsupported_text_encoding(&plain).is_ok());
    }

    // ── strips_utf8_bom ───────────────────────────────────────────────────────

    #[test]
    fn strips_utf8_bom() {
        let mut data = vec![0xEF, 0xBB, 0xBF, b'h', b'i'];
        strip_utf8_bom(&mut data);
        assert_eq!(data, b"hi");

        // No BOM: unchanged
        let mut data2 = b"hello".to_vec();
        strip_utf8_bom(&mut data2);
        assert_eq!(data2, b"hello");

        // Partial BOM: unchanged
        let mut data3 = vec![0xEF, 0xBB, b'x'];
        strip_utf8_bom(&mut data3);
        assert_eq!(data3, vec![0xEF, 0xBB, b'x']);
    }

    // ── tail_patch_default_and_alt ────────────────────────────────────────────

    #[test]
    fn tail_patch_default_and_alt() {
        // Default tail
        let mut img = vec![0u8; 64];
        patch_image_tail(&mut img, OptionFlag::None).expect("should succeed");
        // tail occupies [len-12..len-2] = [52..62] in forward order
        assert_eq!(&img[52..62], &DEFAULT_TAIL_BYTES, "default tail at [52..62]");
        // Last 2 bytes (indices 62,63) untouched
        assert_eq!(img[62], 0x00);
        assert_eq!(img[63], 0x00);

        // Alt tail
        let mut img2 = vec![0u8; 64];
        patch_image_tail(&mut img2, OptionFlag::Alt).expect("should succeed");
        assert_eq!(&img2[52..62], &ALT_TAIL_BYTES, "alt tail at [52..62]");
        assert_eq!(img2[62], 0x00);
        assert_eq!(img2[63], 0x00);
    }

    // ── tail_close_in_window ──────────────────────────────────────────────────

    #[test]
    fn tail_close_in_window() {
        // #> at the very end
        let mut data = vec![0u8; 300];
        data[298] = 0x23;
        data[299] = 0x3E;
        assert!(contains_tail_close_sequence(&data));

        // #> at position 44 (within last 256 of a 300-byte buffer: last 256 = [44..300])
        let mut data2 = vec![0u8; 300];
        data2[44] = 0x23;
        data2[45] = 0x3E;
        assert!(contains_tail_close_sequence(&data2), "#> at offset 44 should be in window");

        // #> at position 43 (just outside the 256-byte window from end of 300-byte buffer)
        let mut data3 = vec![0u8; 300];
        data3[43] = 0x23;
        data3[44] = 0x3E;
        assert!(!contains_tail_close_sequence(&data3), "#> at offset 43 should be outside window");

        // No #> at all
        let data4 = vec![0u8; 300];
        assert!(!contains_tail_close_sequence(&data4));
    }

    // ── write_big_endian_bounds ───────────────────────────────────────────────

    #[test]
    fn write_big_endian_bounds() {
        // Invalid byte count (0)
        let mut v = vec![0u8; 4];
        let err = write_big_endian(&mut v, 0, 42, 0).unwrap_err();
        assert_eq!(err, "writeBigEndian: invalid byte count.");

        // Invalid byte count (too large)
        let err = write_big_endian(&mut v, 0, 42, 9).unwrap_err();
        assert_eq!(err, "writeBigEndian: invalid byte count.");

        // Index out of bounds
        let err = write_big_endian(&mut v, 3, 0, 2).unwrap_err();
        assert_eq!(err, "writeBigEndian: index out of bounds.");

        // Value exceeds 1-byte range
        let err = write_big_endian(&mut v, 0, 256, 1).unwrap_err();
        assert_eq!(err, "writeBigEndian: value exceeds range for requested byte width.");

        // Value exceeds 2-byte range
        let err = write_big_endian(&mut v, 0, 65536, 2).unwrap_err();
        assert_eq!(err, "writeBigEndian: value exceeds range for requested byte width.");

        // Happy path: write 0x1234 as 2 bytes at offset 1
        let mut v2 = vec![0u8; 4];
        write_big_endian(&mut v2, 1, 0x1234, 2).unwrap();
        assert_eq!(v2, [0x00, 0x12, 0x34, 0x00]);
    }

    // ── checked_add / checked_sub error strings ───────────────────────────────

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
