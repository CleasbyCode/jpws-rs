//! JPEG processing: turbojpeg FFI, EXIF orientation, segment walker, compatibility ladders.

use libc::{c_int, c_ulong, c_void};
use std::ffi::CStr;
use std::io::Write as _;

// ─── TurboJPEG constants verified against /usr/include/turbojpeg.h ──────────
//
// TJSAMP_444  = 0   (enum TJSAMP, first value)
// TJPF_RGB    = 0   (enum TJPF, first value)
// TJFLAG_FASTDCT     = 2048  (#define)
// TJFLAG_ACCURATEDCT = 4096  (#define)
// TJFLAG_PROGRESSIVE = 16384 (#define)
// TJFLAG_LIMITSCANS  = 32768 (#define)
// TJXOPT_PERFECT     = 1     (#define)
// TJXOPT_PROGRESSIVE = 32    (#define)
// TJXOPT_COPYNONE    = 64    (#define)
// TJXOP_NONE=0, HFLIP=1, VFLIP=2, TRANSPOSE=3, TRANSVERSE=4, ROT90=5, ROT180=6, ROT270=7
//   (enum TJXOP, sequential from 0)

const TJSAMP_444: c_int = 0;
const TJPF_RGB: c_int = 0;
const TJFLAG_FASTDCT: c_int = 2048;
const TJFLAG_ACCURATEDCT: c_int = 4096;
const TJFLAG_PROGRESSIVE: c_int = 16384;
const TJXOPT_PERFECT: c_int = 1;
const TJXOPT_PROGRESSIVE: c_int = 32;
const TJXOPT_COPYNONE: c_int = 64;
const TJFLAG_LIMITSCANS: c_int = 32768;

const TJXOP_NONE: c_int = 0;
const TJXOP_HFLIP: c_int = 1;
const TJXOP_VFLIP: c_int = 2;
const TJXOP_TRANSPOSE: c_int = 3;
const TJXOP_TRANSVERSE: c_int = 4;
const TJXOP_ROT90: c_int = 5;
const TJXOP_ROT180: c_int = 6;
const TJXOP_ROT270: c_int = 7;

// ─── FFI structs ────────────────────────────────────────────────────────────

#[repr(C)]
#[derive(Clone, Copy)]
struct TjRegion {
    x: c_int,
    y: c_int,
    w: c_int,
    h: c_int,
}

type TjCustomFilter = Option<
    unsafe extern "C" fn(
        coeffs: *mut i16,
        array_region: TjRegion,
        plane_region: TjRegion,
        component_index: c_int,
        transform_index: c_int,
        transform: *mut TjTransform,
    ) -> c_int,
>;

#[repr(C)]
#[derive(Clone, Copy)]
struct TjTransform {
    r: TjRegion,
    op: c_int,
    options: c_int,
    data: *mut c_void,
    custom_filter: TjCustomFilter,
}

// ─── FFI declarations ────────────────────────────────────────────────────────

#[link(name = "turbojpeg")]
unsafe extern "C" {
    fn tjInitTransform() -> *mut c_void;
    fn tjInitCompress() -> *mut c_void;
    fn tjInitDecompress() -> *mut c_void;
    fn tjDestroy(handle: *mut c_void) -> c_int;
    fn tjFree(buffer: *mut u8);
    fn tjGetErrorStr2(handle: *mut c_void) -> *const libc::c_char;
    fn tjDecompressHeader3(
        handle: *mut c_void,
        jpeg_buf: *const u8,
        jpeg_size: c_ulong,
        width: *mut c_int,
        height: *mut c_int,
        jpeg_subsamp: *mut c_int,
        jpeg_colorspace: *mut c_int,
    ) -> c_int;
    fn tjDecompress2(
        handle: *mut c_void,
        jpeg_buf: *const u8,
        jpeg_size: c_ulong,
        dst_buf: *mut u8,
        width: c_int,
        pitch: c_int,
        height: c_int,
        pixel_format: c_int,
        flags: c_int,
    ) -> c_int;
    fn tjCompress2(
        handle: *mut c_void,
        src_buf: *const u8,
        width: c_int,
        pitch: c_int,
        height: c_int,
        pixel_format: c_int,
        jpeg_buf: *mut *mut u8,
        jpeg_size: *mut c_ulong,
        jpeg_subsamp: c_int,
        jpeg_qual: c_int,
        flags: c_int,
    ) -> c_int;
    fn tjTransform(
        handle: *mut c_void,
        jpeg_buf: *const u8,
        jpeg_size: c_ulong,
        n: c_int,
        dst_bufs: *mut *mut u8,
        dst_sizes: *mut c_ulong,
        transforms: *const TjTransform,
        flags: c_int,
    ) -> c_int;
}

// stb_image_resize2 shim (compiled via src/cshim/stb_resize.c)
unsafe extern "C" {
    fn jpws_stbir_resize_uint8_srgb_rgb(
        input: *const u8,
        input_w: c_int,
        input_h: c_int,
        output: *mut u8,
        output_w: c_int,
        output_h: c_int,
    ) -> c_int;
}

// ─── RAII wrappers ───────────────────────────────────────────────────────────

struct TjHandle(*mut c_void);

impl TjHandle {
    fn new_compressor() -> Result<Self, String> {
        let h = unsafe { tjInitCompress() };
        if h.is_null() {
            Err("tjInitCompress() failed.".to_string())
        } else {
            Ok(TjHandle(h))
        }
    }

    fn new_decompressor() -> Result<Self, String> {
        let h = unsafe { tjInitDecompress() };
        if h.is_null() {
            Err("tjInitDecompress() failed.".to_string())
        } else {
            Ok(TjHandle(h))
        }
    }

    fn new_transformer() -> Result<Self, String> {
        let h = unsafe { tjInitTransform() };
        if h.is_null() {
            Err("tjInitTransform() failed.".to_string())
        } else {
            Ok(TjHandle(h))
        }
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for TjHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { tjDestroy(self.0) };
            self.0 = std::ptr::null_mut();
        }
    }
}

struct TjBuffer(*mut u8);

impl TjBuffer {
    fn null() -> Self {
        TjBuffer(std::ptr::null_mut())
    }
}

impl Drop for TjBuffer {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { tjFree(self.0) };
            self.0 = std::ptr::null_mut();
        }
    }
}

fn tj_error_string(handle: *mut c_void) -> String {
    let ptr = unsafe { tjGetErrorStr2(handle) };
    if ptr.is_null() {
        return "Unknown TurboJPEG error.".to_string();
    }
    unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned()
}

// ─── Domain constants ─────────────────────────────────────────────────────────

const MIN_COVER_IMAGE_DIMENSION: i32 = 400;
const MAX_COVER_IMAGE_DIMENSION: i32 = 8192;
const MAX_COVER_IMAGE_PIXELS: usize = 25_000_000;
const START_QUALITY: i32 = 97;
const MIN_SAME_DIMENSION_QUALITY: i32 = 75;
const MIN_JPEG_QUALITY: i32 = 1;
const MAX_JPEG_QUALITY: i32 = 100;
const MAX_RESIZE_ATTEMPTS: i32 = 300;
const DECODE_BYTES_PER_PIXEL: usize = 3;

/// MCU block dimensions per TurboJPEG subsampling option, indexed by TJSAMP_*
/// (from turbojpeg.h: `tjMCUWidth`/`tjMCUHeight`, `TJ_NUMSAMP == 6`).
const TJ_NUMSAMP: usize = 6;
const TJ_MCU_WIDTH: [i32; TJ_NUMSAMP] = [8, 16, 16, 8, 8, 32];
const TJ_MCU_HEIGHT: [i32; TJ_NUMSAMP] = [8, 8, 16, 8, 16, 8];
/// JFIF_COMPATIBILITY_MARKER_INDEX from C++: 0x0D
const JFIF_COMPATIBILITY_MARKER_INDEX: usize = 0x0D;

const COMMENT_BLOCK_CLOSE_SIG: [u8; 2] = [0x23, 0x3E];

/// The 20-byte CLEAN JFIF header injected after optimizeImage.
const CLEAN_JFIF_SIG: [u8; 20] = [
    0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46,
    0x00, 0x01, 0x01, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00,
];

/// The compatible JFIF signature checked by isAlreadyCompatible.
/// Note byte at index 13 (0x0D) is 0x19 (not 0x00 like CLEAN_JFIF_SIG).
const COMPATIBLE_JFIF_SIG: [u8; 20] = [
    0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46,
    0x00, 0x01, 0x01, 0x19, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00,
];

// ─── Encode candidate table ───────────────────────────────────────────────────

struct EncodeCandidate {
    subsamp: c_int,
    flags: c_int,
    label: &'static str,
}

const ENCODE_CANDIDATES: [EncodeCandidate; 2] = [
    EncodeCandidate { subsamp: TJSAMP_444, flags: TJFLAG_PROGRESSIVE | TJFLAG_FASTDCT, label: "4:4:4 fast" },
    EncodeCandidate { subsamp: TJSAMP_444, flags: TJFLAG_PROGRESSIVE | TJFLAG_ACCURATEDCT, label: "4:4:4 accurate" },
];

/// Candidate DCT variants to try at `quality`. libjpeg-turbo uses accurate DCT
/// for quality >= 96 even when fast DCT is requested, so at/above q96 only the
/// accurate variant is worth trying; below q96 both are tried, fast first.
/// Mirrors C++ `encodeCandidates`.
fn encode_candidates(quality: i32) -> &'static [EncodeCandidate] {
    if quality >= 96 {
        &ENCODE_CANDIDATES[1..] // accurate only
    } else {
        &ENCODE_CANDIDATES
    }
}

// ─── Pure-Rust helpers ────────────────────────────────────────────────────────

/// Returns true if `jpg` contains the `#>` byte sequence (0x23, 0x3E).
/// Mirrors C++ `containsCommentBlockClose`.
fn contains_comment_block_close(jpg: &[u8]) -> bool {
    if jpg.len() < 2 {
        return false;
    }
    // Use memchr-style scan: find 0x23, then check next byte is 0x3E.
    let last_candidate = jpg.len() - 1;
    let mut cursor = 0usize;
    while cursor < last_candidate {
        match jpg[cursor..last_candidate].iter().position(|&b| b == COMMENT_BLOCK_CLOSE_SIG[0]) {
            None => return false,
            Some(rel) => {
                let pos = cursor + rel;
                if jpg[pos + 1] == COMMENT_BLOCK_CLOSE_SIG[1] {
                    return true;
                }
                cursor = pos + 1;
            }
        }
    }
    false
}

/// JPEG marker constants.
const JPEG_MARKER_SOS: u8 = 0xDA;
const JPEG_MARKER_DQT: u8 = 0xDB;
const JPEG_MARKER_APP1: u8 = 0xE1;

#[derive(Debug, Clone, Copy)]
struct JpegSegment {
    marker: u8,
    marker_offset: usize,
    payload_offset: usize,
    payload_size: usize,
}

/// Returns true if the marker carries no payload (SOI, EOI, RSTn, TEM).
fn marker_has_no_payload(marker: u8) -> bool {
    marker == 0x01 || marker == 0xD8 || marker == 0xD9 || (0xD0..=0xD7).contains(&marker)
}

/// Walk JPEG header segments, calling `predicate` on each until it returns true.
/// Stops at SOS (0xDA) without calling predicate (mirrors C++: calls predicate
/// on SOS only if the inner `if (predicate(segment))` fires — but the SOS check
/// comes AFTER, so SOS is passed to the predicate first).
///
/// Actually looking at C++ carefully:
/// 1. predicate(segment) is checked FIRST
/// 2. THEN if marker == SOS → return nullopt
///
/// So SOS is evaluated by the predicate before the early-return.
///
/// Mirrors C++ `findJpegHeaderSegment`.
fn find_jpeg_header_segment<F>(jpg: &[u8], mut predicate: F) -> Option<JpegSegment>
where
    F: FnMut(&JpegSegment) -> bool,
{
    if jpg.len() < 2 || jpg[0] != 0xFF || jpg[1] != 0xD8 {
        return None;
    }

    let mut pos = 2usize;

    while pos < jpg.len() {
        if jpg[pos] != 0xFF {
            return None;
        }

        let marker_offset = pos;

        // Skip FF fill bytes
        while pos < jpg.len() && jpg[pos] == 0xFF {
            pos += 1;
        }

        if pos >= jpg.len() {
            return None;
        }

        let marker = jpg[pos];
        pos += 1;

        if marker == 0x00 {
            return None;
        }

        if marker_has_no_payload(marker) {
            continue;
        }

        // Read segment length (big-endian u16)
        if pos + 2 > jpg.len() {
            return None;
        }
        let segment_length = ((jpg[pos] as usize) << 8) | (jpg[pos + 1] as usize);

        if segment_length < 2 || segment_length > jpg.len() - pos {
            return None;
        }

        let payload_offset = pos + 2;
        let payload_size = segment_length - 2;

        let segment = JpegSegment { marker, marker_offset, payload_offset, payload_size };

        if predicate(&segment) {
            return Some(segment);
        }

        if marker == JPEG_MARKER_SOS {
            return None;
        }

        pos += segment_length;
    }

    None
}

/// Parse EXIF orientation from a JPEG.  Mirrors C++ `exifOrientation`.
fn exif_orientation(jpg: &[u8]) -> Option<u16> {
    const EXIF_SIG: [u8; 6] = [b'E', b'x', b'i', b'f', 0x00, 0x00];
    const EXIF_HEADER_SIZE: usize = 6;

    let seg = find_jpeg_header_segment(jpg, |s| {
        s.marker == JPEG_MARKER_APP1
            && s.payload_size >= EXIF_HEADER_SIZE
            && jpg[s.payload_offset..s.payload_offset + EXIF_HEADER_SIZE] == EXIF_SIG
    })?;

    let payload = &jpg[seg.payload_offset..seg.payload_offset + seg.payload_size];
    let tiff = &payload[EXIF_HEADER_SIZE..];

    if tiff.len() < 8 {
        return None;
    }

    let little_endian = match (tiff[0], tiff[1]) {
        (b'I', b'I') => true,
        (b'M', b'M') => false,
        _ => return None,
    };

    let read16 = |offset: usize| -> Option<u16> {
        if tiff.len().saturating_sub(offset) < 2 { return None; }
        let b = [tiff[offset], tiff[offset + 1]];
        Some(if little_endian { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    };
    let read32 = |offset: usize| -> Option<u32> {
        if tiff.len().saturating_sub(offset) < 4 { return None; }
        let b = [tiff[offset], tiff[offset+1], tiff[offset+2], tiff[offset+3]];
        Some(if little_endian { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) })
    };

    if read16(2)? != 0x002A {
        return None;
    }

    let ifd_offset = read32(4)? as usize;

    if ifd_offset < 8
        || ifd_offset > tiff.len()
        || tiff.len() - ifd_offset < 2
    {
        return None;
    }

    let entry_count = read16(ifd_offset)? as usize;
    let entries_offset = ifd_offset + 2;

    const ENTRY_SIZE: usize = 12;
    const TAG_ORIENTATION: u16 = 0x0112;
    const TIFF_TYPE_SHORT: u16 = 3;

    // Bound the loop (mirrors C++ bounded_count guard)
    let max_entries = if entries_offset <= tiff.len() {
        (tiff.len() - entries_offset) / ENTRY_SIZE
    } else {
        0
    };
    let bounded_count = entry_count.min(max_entries);

    for i in 0..bounded_count {
        let entry = entries_offset + i * ENTRY_SIZE;
        let tag_id = read16(entry)?;
        if tag_id == TAG_ORIENTATION {
            let typ = read16(entry + 2)?;
            let count = read32(entry + 4)?;
            let value = read16(entry + 8)?;
            if typ != TIFF_TYPE_SHORT || count != 1 {
                return None;
            }
            return Some(value);
        }
    }

    None
}

/// Map EXIF orientation value to a TurboJPEG transform op.
fn get_transform_op(orientation: u16) -> c_int {
    match orientation {
        2 => TJXOP_HFLIP,
        3 => TJXOP_ROT180,
        4 => TJXOP_VFLIP,
        5 => TJXOP_TRANSPOSE,
        6 => TJXOP_ROT90,
        7 => TJXOP_TRANSVERSE,
        8 => TJXOP_ROT270,
        _ => TJXOP_NONE,
    }
}

// ─── Dimension validation ─────────────────────────────────────────────────────

fn validate_image_dimensions(width: i32, height: i32) -> Result<(), String> {
    if width < MIN_COVER_IMAGE_DIMENSION || height < MIN_COVER_IMAGE_DIMENSION {
        return Err(
            "Image Error: Dimensions are too small.\nFor platform compatibility, cover image must be at least 400px for both width and height."
                .to_string(),
        );
    }

    if width > MAX_COVER_IMAGE_DIMENSION || height > MAX_COVER_IMAGE_DIMENSION {
        return Err(format!(
            "Image Error: Dimensions exceed the supported maximum of {}px.",
            MAX_COVER_IMAGE_DIMENSION
        ));
    }

    checked_pixel_count(width, height)?;
    Ok(())
}

fn checked_pixel_count(width: i32, height: i32) -> Result<usize, String> {
    if width <= 0 || height <= 0 {
        return Err("Image Error: Invalid image dimensions.".to_string());
    }
    let count = (width as usize) * (height as usize);
    if count > MAX_COVER_IMAGE_PIXELS {
        return Err(
            "Image Error: Pixel count exceeds the supported maximum of 25 megapixels.".to_string(),
        );
    }
    Ok(count)
}

fn checked_pixel_buffer_size(width: i32, height: i32) -> Result<usize, String> {
    let pixel_count = checked_pixel_count(width, height)?;
    pixel_count.checked_mul(DECODE_BYTES_PER_PIXEL).ok_or_else(|| {
        "Image dimensions too large for pixel buffer allocation.".to_string()
    })
}

fn to_turbojpeg_size(size: usize) -> Result<c_ulong, String> {
    if size == 0 {
        return Err("Image Error: JPEG buffer size is unsupported by TurboJPEG.".to_string());
    }
    c_ulong::try_from(size)
        .map_err(|_| "Image Error: JPEG buffer size is unsupported by TurboJPEG.".to_string())
}

// ─── TurboJPEG buffer helpers ─────────────────────────────────────────────────

/// Copy from a TurboJPEG-allocated buffer into `out`.  Mirrors `assignFromTJBuffer`.
fn assign_from_tj_buffer(out: &mut Vec<u8>, buf: &TjBuffer, byte_count: c_ulong) -> Result<(), String> {
    if buf.0.is_null() || byte_count == 0 {
        return Err("Image Error: TurboJPEG produced an empty output buffer.".to_string());
    }
    // Check fits in usize and ptrdiff_t (same as C++ check)
    let size = usize::try_from(byte_count).map_err(|_| {
        "Image Error: TurboJPEG output is too large to store on this platform.".to_string()
    })?;
    // Also verify it fits in isize (mirrors ptrdiff_t check)
    let _ = isize::try_from(size).map_err(|_| {
        "Image Error: TurboJPEG output is too large to store on this platform.".to_string()
    })?;
    // SAFETY: TurboJPEG guarantees buf.0 points to `size` valid bytes.
    let slice = unsafe { std::slice::from_raw_parts(buf.0, size) };
    out.clear();
    out.extend_from_slice(slice);
    Ok(())
}

// ─── JPEG decode/compress ─────────────────────────────────────────────────────

#[derive(Clone, Copy)]
pub(crate) struct ImageSize { pub(crate) width: i32, pub(crate) height: i32 }
struct DecodedImage { size: ImageSize, pixels: Vec<u8> }

/// Read JPEG dimensions, validating them.  Mirrors `readJpegSize`.
pub(crate) fn read_jpeg_size(handle: *mut c_void, jpg: &[u8], error_prefix: &str) -> Result<ImageSize, String> {
    Ok(read_jpeg_size_subsamp(handle, jpg, error_prefix)?.0)
}

/// Like `read_jpeg_size`, but also returns the JPEG subsampling option.
/// Mirrors C++ `readJpegSize` with its `subsamp` out-parameter.
fn read_jpeg_size_subsamp(handle: *mut c_void, jpg: &[u8], error_prefix: &str) -> Result<(ImageSize, i32), String> {
    let jpeg_size = to_turbojpeg_size(jpg.len())?;
    let mut width = 0i32;
    let mut height = 0i32;
    let mut jpeg_subsamp = 0i32;
    let mut jpeg_colorspace = 0i32;

    let rc = unsafe {
        tjDecompressHeader3(
            handle,
            jpg.as_ptr(),
            jpeg_size,
            &mut width,
            &mut height,
            &mut jpeg_subsamp,
            &mut jpeg_colorspace,
        )
    };

    if rc != 0 {
        return Err(format!("{}: {}", error_prefix, tj_error_string(handle)));
    }

    validate_image_dimensions(width, height)?;
    Ok((ImageSize { width, height }, jpeg_subsamp))
}

fn validate_jpeg_header(jpg: &[u8]) -> Result<(), String> {
    let decompressor = TjHandle::new_decompressor()?;
    read_jpeg_size(decompressor.as_ptr(), jpg, "Image Error")?;
    Ok(())
}

fn decode_jpeg(jpg: &[u8]) -> Result<DecodedImage, String> {
    let decompressor = TjHandle::new_decompressor()?;
    let size = read_jpeg_size(decompressor.as_ptr(), jpg, "tjDecompressHeader3")?;
    let buf_size = checked_pixel_buffer_size(size.width, size.height)?;
    let mut pixels = vec![0u8; buf_size];

    let rc = unsafe {
        tjDecompress2(
            decompressor.as_ptr(),
            jpg.as_ptr(),
            to_turbojpeg_size(jpg.len())?,
            pixels.as_mut_ptr(),
            size.width,
            0, // pitch = 0 → contiguous
            size.height,
            TJPF_RGB,
            0,
        )
    };

    if rc != 0 {
        return Err(format!("tjDecompress2: {}", tj_error_string(decompressor.as_ptr())));
    }

    Ok(DecodedImage { size, pixels })
}

fn validate_jpeg_quality(quality: i32) -> Result<(), String> {
    if !(MIN_JPEG_QUALITY..=MAX_JPEG_QUALITY).contains(&quality) {
        Err("Image Error: JPEG quality value is outside the supported range.".to_string())
    } else {
        Ok(())
    }
}

fn print_encode_progress(phase: &str, detail: &str, quality: i32, width: i32, height: i32) {
    // Multi-line status block, updated in place. The first call prints the block;
    // later calls move the cursor back up to its top (ANSI CUU) and rewrite each
    // line (\r + clear-to-EOL) so the ladder updates without scrolling. Only one
    // cover is processed per run, so a flag is enough to tell the first draw from
    // the redraws.
    // The block leaves the cursor at the end of the last row (no trailing
    // newline), like the old single-line \r progress, so the caller's own newline
    // commits it without adding a blank line. Redraws therefore move up by the
    // number of newlines emitted below the header (5).
    use std::sync::atomic::{AtomicBool, Ordering};
    static BLOCK_PRINTED: AtomicBool = AtomicBool::new(false);
    const BLOCK_ROWS_BELOW_TOP: i32 = 5;

    if BLOCK_PRINTED.swap(true, Ordering::Relaxed) {
        print!("\x1b[{BLOCK_ROWS_BELOW_TOP}A");
    }

    // Encode-candidate labels are "<subsampling> <dct-mode>", e.g.
    // "4:4:4 fast" -> "4:4:4 (fast)".
    let chroma = match detail.rfind(' ') {
        Some(space) => format!("{} ({})", &detail[..space], &detail[space + 1..]),
        None => detail.to_string(),
    };

    print!(
        "\r\x1b[K{phase}:-\n\
         \r\x1b[K\n\
         \r\x1b[KChroma:  {chroma}\n\
         \r\x1b[KQuality: {quality}%\n\
         \r\x1b[KWidth:   {width}\n\
         \r\x1b[KHeight:  {height}"
    );
    let _ = std::io::stdout().flush();
}

fn compress_pixels_to_jpeg(
    out: &mut Vec<u8>,
    pixels: &[u8],
    size: &ImageSize,
    compressor: *mut c_void,
    quality: i32,
    candidate: &EncodeCandidate,
) -> Result<(), String> {
    validate_jpeg_quality(quality)?;

    if pixels.is_empty() {
        return Err("Image Error: Empty pixel buffer.".to_string());
    }
    if (candidate.flags & TJFLAG_PROGRESSIVE) == 0 {
        return Err("Internal Error: JPEG compression candidate is not progressive.".to_string());
    }

    let mut buf = TjBuffer::null();
    let mut jpeg_size: c_ulong = 0;

    let rc = unsafe {
        tjCompress2(
            compressor,
            pixels.as_ptr(),
            size.width,
            0, // pitch
            size.height,
            TJPF_RGB,
            &mut buf.0,
            &mut jpeg_size,
            candidate.subsamp,
            quality,
            candidate.flags,
        )
    };

    if rc != 0 {
        return Err(format!("tjCompress2: {}", tj_error_string(compressor)));
    }

    assign_from_tj_buffer(out, &buf, jpeg_size)
}

// ─── JFIF helpers ────────────────────────────────────────────────────────────

fn has_compatible_jfif_header(jpg: &[u8]) -> bool {
    jpg.len() >= COMPATIBLE_JFIF_SIG.len()
        && jpg[..COMPATIBLE_JFIF_SIG.len()] == COMPATIBLE_JFIF_SIG
}

fn is_already_compatible(jpg: &[u8]) -> bool {
    has_compatible_jfif_header(jpg) && !contains_comment_block_close(jpg)
}

fn find_required_dqt_offset(jpg: &[u8]) -> Result<usize, String> {
    let seg = find_jpeg_header_segment(jpg, |s| s.marker == JPEG_MARKER_DQT)
        .ok_or_else(|| "Image File Error: No DQT segment found (corrupt or unsupported JPG).".to_string())?;
    Ok(seg.marker_offset)
}

fn replace_leading_metadata_with_clean_jfif(image: &mut Vec<u8>) -> Result<(), String> {
    let dqt_pos = find_required_dqt_offset(image)?;

    let mut cleaned = Vec::with_capacity(CLEAN_JFIF_SIG.len() + image.len() - dqt_pos);
    cleaned.extend_from_slice(&CLEAN_JFIF_SIG);
    cleaned.extend_from_slice(&image[dqt_pos..]);
    *image = cleaned;

    validate_jpeg_header(image)?;
    Ok(())
}

// ─── optimizeImage ───────────────────────────────────────────────────────────

/// True if the DCT-domain transform `op` is lossless for a `size` image with the
/// given `subsamp` (i.e. no partial MCU blocks would be moved). Mirrors C++
/// `transformIsPerfect`.
fn transform_is_perfect(op: c_int, size: ImageSize, subsamp: c_int) -> bool {
    if op == TJXOP_NONE || op == TJXOP_TRANSPOSE {
        return true;
    }
    // A legal JPEG can use sampling factors outside TurboJPEG's named presets.
    if subsamp < 0 || subsamp as usize >= TJ_NUMSAMP {
        return false;
    }
    let complete_columns = size.width % TJ_MCU_WIDTH[subsamp as usize] == 0;
    let complete_rows = size.height % TJ_MCU_HEIGHT[subsamp as usize] == 0;
    match op {
        TJXOP_HFLIP | TJXOP_ROT270 => complete_columns,
        TJXOP_VFLIP | TJXOP_ROT90 => complete_rows,
        TJXOP_ROT180 | TJXOP_TRANSVERSE => complete_columns && complete_rows,
        _ => true,
    }
}

/// Apply orientation `op` to decoded pixels (used when a lossless DCT-domain
/// transform is not possible). Mirrors C++ `orientPixels`.
fn orient_pixels(source: DecodedImage, op: c_int) -> Result<DecodedImage, String> {
    if op == TJXOP_NONE {
        return Ok(source);
    }

    // Decompose each orientation into: optionally swap axes, then optionally flip
    // each axis (see C++ `orientPixels` for the full table).
    let (swap_axes, flip_x, flip_y) = match op {
        TJXOP_HFLIP => (false, true, false),
        TJXOP_VFLIP => (false, false, true),
        TJXOP_ROT180 => (false, true, true),
        TJXOP_TRANSPOSE => (true, false, false),
        TJXOP_ROT90 => (true, true, false),
        TJXOP_TRANSVERSE => (true, true, true),
        TJXOP_ROT270 => (true, false, true),
        _ => return Err("Internal Error: Invalid image orientation transform.".to_string()),
    };

    let target_size = if swap_axes {
        ImageSize { width: source.size.height, height: source.size.width }
    } else {
        source.size
    };

    let bpp = DECODE_BYTES_PER_PIXEL;
    let sw = source.size.width as usize;
    let tw = target_size.width as usize;
    let mut pixels = vec![0u8; source.pixels.len()];

    for y in 0..source.size.height {
        for x in 0..source.size.width {
            let u = if swap_axes { y } else { x };
            let v = if swap_axes { x } else { y };
            let target_x = if flip_x { target_size.width - 1 - u } else { u };
            let target_y = if flip_y { target_size.height - 1 - v } else { v };
            let source_offset = (y as usize * sw + x as usize) * bpp;
            let target_offset = (target_y as usize * tw + target_x as usize) * bpp;
            pixels[target_offset..target_offset + bpp]
                .copy_from_slice(&source.pixels[source_offset..source_offset + bpp]);
        }
    }

    Ok(DecodedImage { size: target_size, pixels })
}

/// Compute resized dimensions when reducing the shorter axis by `decrease_dims`
/// and scaling the other axis proportionally. `None` if the result would drop
/// below the minimum dimension. Mirrors C++ `resizedImageSize`.
fn resized_image_size(source: ImageSize, decrease_dims: i32) -> Option<ImageSize> {
    let short_dimension = source.width.min(source.height);
    if decrease_dims < 0 || decrease_dims > short_dimension - MIN_COVER_IMAGE_DIMENSION {
        return None;
    }
    let scaled_short = (short_dimension - decrease_dims) as i64;
    let short = short_dimension as i64;
    Some(ImageSize {
        width: ((source.width as i64 * scaled_short + short / 2) / short) as i32,
        height: ((source.height as i64 * scaled_short + short / 2) / short) as i32,
    })
}

fn optimize_image(jpg_vec: &mut Vec<u8>) -> Result<(), String> {
    if jpg_vec.is_empty() {
        return Err("JPG image is empty!".to_string());
    }

    let transformer = TjHandle::new_transformer()?;
    let (size, subsamp) = read_jpeg_size_subsamp(transformer.as_ptr(), jpg_vec, "Image Error")?;

    let xop = exif_orientation(jpg_vec)
        .map(get_transform_op)
        .unwrap_or(TJXOP_NONE);

    // Moving a partial MCU from the right/bottom to the left/top cannot be done
    // losslessly. Transform decoded pixels instead of cropping those edges (which
    // could also take a valid cover below the 400px minimum). Mirrors C++.
    if !transform_is_perfect(xop, size, subsamp) {
        let oriented = orient_pixels(decode_jpeg(jpg_vec)?, xop)?;
        let compressor = TjHandle::new_compressor()?;
        return compress_pixels_to_jpeg(
            jpg_vec,
            &oriented.pixels,
            &oriented.size,
            compressor.as_ptr(),
            START_QUALITY,
            &encode_candidates(START_QUALITY)[0],
        );
    }

    let xform = TjTransform {
        r: TjRegion { x: 0, y: 0, w: 0, h: 0 },
        op: xop,
        options: TJXOPT_COPYNONE | TJXOPT_PERFECT | TJXOPT_PROGRESSIVE,
        data: std::ptr::null_mut(),
        custom_filter: None,
    };

    let mut dst_buf = TjBuffer::null();
    let mut dst_size: c_ulong = 0;

    let rc = unsafe {
        tjTransform(
            transformer.as_ptr(),
            jpg_vec.as_ptr(),
            to_turbojpeg_size(jpg_vec.len())?,
            1,
            &mut dst_buf.0,
            &mut dst_size,
            &xform as *const TjTransform,
            TJFLAG_LIMITSCANS,
        )
    };

    if rc != 0 {
        return Err(format!("Image Error: {}", tj_error_string(transformer.as_ptr())));
    }

    assign_from_tj_buffer(jpg_vec, &dst_buf, dst_size)
}

// ─── Resize helper ───────────────────────────────────────────────────────────

fn resize_image(
    out: &mut Vec<u8>,
    source: &DecodedImage,
    resize_scratch: &mut Vec<u8>,
    compressor: *mut c_void,
    quality: i32,
    decrease_dims: i32,
    candidate: &EncodeCandidate,
) -> Result<(), String> {
    validate_jpeg_quality(quality)?;

    let new_size = resized_image_size(source.size, decrease_dims).ok_or_else(|| {
        "Image Compatibility Error: Unable to remove close-comment block sequences without shrinking below the 400px minimum."
            .to_string()
    })?;
    let new_width = new_size.width;
    let new_height = new_size.height;

    print_encode_progress("Resize", candidate.label, quality, new_width, new_height);

    let buf_size = checked_pixel_buffer_size(new_width, new_height)?;
    resize_scratch.resize(buf_size, 0);

    let ok = unsafe {
        jpws_stbir_resize_uint8_srgb_rgb(
            source.pixels.as_ptr(),
            source.size.width,
            source.size.height,
            resize_scratch.as_mut_ptr(),
            new_width,
            new_height,
        )
    };

    if ok == 0 {
        return Err("stbir_resize_uint8_srgb failed.".to_string());
    }

    compress_pixels_to_jpeg(
        out,
        resize_scratch,
        &ImageSize { width: new_width, height: new_height },
        compressor,
        quality,
        candidate,
    )
}

// ─── Compatibility ladders ────────────────────────────────────────────────────

fn recompress_same_dimensions_until_comment_block_free(image: &mut Vec<u8>, source: &DecodedImage) -> Result<bool, String> {
    let compressor = TjHandle::new_compressor()?;

    for quality in (MIN_SAME_DIMENSION_QUALITY..=START_QUALITY).rev() {
        for candidate in encode_candidates(quality) {
            print_encode_progress("Recompress", candidate.label, quality, source.size.width, source.size.height);
            compress_pixels_to_jpeg(image, &source.pixels, &source.size, compressor.as_ptr(), quality, candidate)?;
            if !contains_comment_block_close(image) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn resize_until_comment_block_free(image: &mut Vec<u8>, source: &DecodedImage) -> Result<bool, String> {
    let mut resize_scratch = Vec::new();
    let compressor = TjHandle::new_compressor()?;

    for attempt in 1..=MAX_RESIZE_ATTEMPTS {
        let decrease_dims = attempt;
        let quality = (START_QUALITY - (attempt / 15) * 2).clamp(MIN_JPEG_QUALITY, MAX_JPEG_QUALITY);
        let candidates = encode_candidates(quality);
        let candidate = &candidates[(attempt as usize - 1) % candidates.len()];

        resize_image(image, source, &mut resize_scratch, compressor.as_ptr(), quality, decrease_dims, candidate)?;

        if !contains_comment_block_close(image) {
            return Ok(true);
        }
    }
    Ok(false)
}

// ─── tail_retry_params (pure, unit-testable) ──────────────────────────────────

pub(crate) enum TailRetryParams {
    SameDims { quality: i32, candidate_idx: usize },
    Resize { quality: i32, candidate_idx: usize, decrease_dims: i32 },
}

/// Number of encode candidates tried at `quality` (mirrors
/// `encode_candidates(quality).len()`): 1 for q >= 96, otherwise 2.
fn candidate_count(quality: i32) -> i32 {
    if quality >= 96 { 1 } else { 2 }
}

/// Pure index-to-params helper. `None` = retries exhausted.
/// Mirrors the C++ `TailRetryGenerator` sequence exactly: the same-dimension
/// phase walks quality from START_QUALITY down to MIN_SAME_DIMENSION_QUALITY,
/// emitting one step per candidate at each quality (1 for q >= 96, else 2); the
/// resize phase then runs decrease_dims 1..=MAX_RESIZE_ATTEMPTS, selecting the
/// candidate with `(resize_idx % candidate_count(resize_quality))`.
pub(crate) fn tail_retry_params(retry_index: i32) -> Option<TailRetryParams> {
    if retry_index < 0 {
        return None;
    }

    // Same-dimension phase.
    let mut remaining = retry_index;
    let mut quality = START_QUALITY;
    while quality >= MIN_SAME_DIMENSION_QUALITY {
        let count = candidate_count(quality);
        if remaining < count {
            return Some(TailRetryParams::SameDims {
                quality,
                candidate_idx: remaining as usize,
            });
        }
        remaining -= count;
        quality -= 1;
    }

    // Resize phase. `remaining` is now the 0-based resize index.
    let resize_idx = remaining;
    if resize_idx >= MAX_RESIZE_ATTEMPTS {
        return None;
    }

    let decrease_dims = resize_idx + 1;
    let quality = (START_QUALITY - (decrease_dims / 15) * 2).clamp(MIN_JPEG_QUALITY, MAX_JPEG_QUALITY);
    let candidate_idx = (resize_idx % candidate_count(quality)) as usize;

    Some(TailRetryParams::Resize { quality, candidate_idx, decrease_dims })
}

// ─── Public API ───────────────────────────────────────────────────────────────

/// Produce another progressive JPEG candidate from `source_jpg`.
/// Returns `Ok(None)` when retries are exhausted; `Ok(Some(b))` where `b` means
/// "no #> present" in the produced candidate.
pub fn make_tail_retry_candidate(
    source_jpg: &[u8],
    out: &mut Vec<u8>,
    retry_index: i32,
) -> Result<Option<bool>, String> {
    let params = match tail_retry_params(retry_index) {
        None => return Ok(None),
        Some(p) => p,
    };

    let source = decode_jpeg(source_jpg)?;
    let compressor = TjHandle::new_compressor()?;

    match params {
        TailRetryParams::SameDims { quality, candidate_idx } => {
            let candidate = &encode_candidates(quality)[candidate_idx];
            print_encode_progress("Tail retry", candidate.label, quality, source.size.width, source.size.height);
            compress_pixels_to_jpeg(out, &source.pixels, &source.size, compressor.as_ptr(), quality, candidate)?;
            Ok(Some(!contains_comment_block_close(out)))
        }
        TailRetryParams::Resize { quality, candidate_idx, decrease_dims } => {
            let candidate = &encode_candidates(quality)[candidate_idx];
            let mut resize_scratch = Vec::new();
            resize_image(out, &source, &mut resize_scratch, compressor.as_ptr(), quality, decrease_dims, candidate)?;
            Ok(Some(!contains_comment_block_close(out)))
        }
    }
}

/// Ensure the cover image is compatible (no `#>`, clean JFIF header).
/// Returns `Ok(true)` if the image was modified.
/// Mirrors C++ `ensureImageCompatible` lines 711–742 exactly.
pub fn ensure_image_compatible(image_file_vec: &mut Vec<u8>) -> Result<bool, String> {
    if image_file_vec.len() <= JFIF_COMPATIBILITY_MARKER_INDEX {
        return Err("Image File Error: Image too small to process.".to_string());
    }

    validate_jpeg_header(image_file_vec)?;

    if is_already_compatible(image_file_vec) {
        return Ok(false);
    }

    println!("\nChecking cover image for comment-block close sequences \"#>\" (0x23, 0x3E).\n");
    println!("Image will be progressively recompressed first; dimensions will only be reduced if needed.\n");

    optimize_image(image_file_vec)?;
    replace_leading_metadata_with_clean_jfif(image_file_vec)?;

    if !contains_comment_block_close(image_file_vec) {
        return Ok(true);
    }

    // Decode the pristine optimized image ONCE and feed BOTH ladders from it, so
    // resizing works from the original pixels rather than the last (degraded)
    // recompression candidate. Mirrors C++ `ensureImageCompatible`.
    let source = decode_jpeg(image_file_vec)?;

    if recompress_same_dimensions_until_comment_block_free(image_file_vec, &source)? {
        return Ok(true);
    }

    if resize_until_comment_block_free(image_file_vec, &source)? {
        return Ok(true);
    }

    eprintln!("\n\nImage Compatibility Error:\n\nProcedure failed to remove close-comment block sequences from cover image.");
    Err("Try another image or use an editor such as GIMP to manually reduce (scale) image dimensions.".to_string())
}

// ─── Tests ───────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    // ── contains_comment_block_close ──────────────────────────────────────────

    #[test]
    fn finds_comment_close() {
        assert!(contains_comment_block_close(&[0x23, 0x3E]));
        assert!(contains_comment_block_close(&[0x00, 0x23, 0x3E, 0xFF]));
        assert!(contains_comment_block_close(&[0xFF, 0x00, 0x23, 0x3E]));
    }

    #[test]
    fn no_false_close() {
        assert!(!contains_comment_block_close(&[]));
        assert!(!contains_comment_block_close(&[0x23]));
        assert!(!contains_comment_block_close(&[0x23, 0x00, 0x3E])); // not adjacent
        assert!(!contains_comment_block_close(&[0x00, 0x3E, 0x23])); // wrong order
    }

    // ── segment walker ───────────────────────────────────────────────────────

    #[test]
    fn segment_walker_finds_dqt_skips_to_sos() {
        // Build: SOI, APP0 (6 bytes payload), DQT (4 bytes payload), SOS
        let mut jpg = vec![0xFF_u8, 0xD8]; // SOI

        // APP0 segment: marker FF E0, length = 0x00 0x08 (=8 = 2+6 payload bytes)
        jpg.extend_from_slice(&[0xFF, 0xE0, 0x00, 0x08]);
        jpg.extend_from_slice(&[0x4A, 0x46, 0x49, 0x46, 0x00, 0x01]); // 6 payload bytes

        // DQT segment: marker FF DB, length = 0x00 0x06 (=6 = 2+4 payload bytes)
        jpg.extend_from_slice(&[0xFF, 0xDB, 0x00, 0x06]);
        jpg.extend_from_slice(&[0x01, 0x02, 0x03, 0x04]); // 4 payload bytes

        // SOS segment: marker FF DA, length = 0x00 0x04 (=4 = 2+2 payload bytes)
        jpg.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x04]);
        jpg.extend_from_slice(&[0xAA, 0xBB]);

        let dqt = find_jpeg_header_segment(&jpg, |s| s.marker == JPEG_MARKER_DQT);
        assert!(dqt.is_some(), "should find DQT segment");
        let dqt = dqt.unwrap();
        assert_eq!(dqt.payload_size, 4);

        // After SOS, no further segments should be found
        let after_sos = find_jpeg_header_segment(&jpg, |s| s.marker == 0xFE /*COM*/);
        assert!(after_sos.is_none());
    }

    // ── EXIF little-endian ───────────────────────────────────────────────────

    /// Build a minimal JPEG with an APP1/Exif segment containing orientation 6.
    fn build_exif_jpeg(orientation: u16) -> Vec<u8> {
        // TIFF header (LE): II, magic 0x002A, IFD offset = 8
        let mut tiff: Vec<u8> = vec![
            b'I', b'I',           // LE byte order
            0x2A, 0x00,           // magic
            0x08, 0x00, 0x00, 0x00, // IFD offset = 8
        ];

        // IFD: 1 entry
        tiff.extend_from_slice(&[0x01, 0x00]); // entry count = 1

        // Entry: tag 0x0112, type SHORT (3), count 1, value = orientation
        let tag = 0x0112u16;
        tiff.extend_from_slice(&tag.to_le_bytes());        // tag
        tiff.extend_from_slice(&3u16.to_le_bytes());       // type SHORT
        tiff.extend_from_slice(&1u32.to_le_bytes());       // count
        tiff.extend_from_slice(&orientation.to_le_bytes()); // value
        tiff.extend_from_slice(&[0x00, 0x00]);              // pad to 12

        // Next IFD offset = 0 (no more IFDs)
        tiff.extend_from_slice(&[0x00, 0x00, 0x00, 0x00]);

        // APP1 payload = Exif\0\0 + TIFF data
        let exif_payload_len = 6 + tiff.len();
        let segment_length = (exif_payload_len + 2) as u16;

        let mut jpg = vec![0xFF_u8, 0xD8]; // SOI
        jpg.extend_from_slice(&[0xFF, 0xE1]); // APP1 marker
        jpg.extend_from_slice(&segment_length.to_be_bytes()); // length
        jpg.extend_from_slice(b"Exif\x00\x00"); // Exif header
        jpg.extend_from_slice(&tiff);

        // Minimal DQT + SOS to stop the walker
        jpg.extend_from_slice(&[0xFF, 0xDB, 0x00, 0x04, 0x00, 0x00]);
        jpg.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x04, 0x00, 0x00]);
        jpg
    }

    #[test]
    fn exif_orientation_little_endian() {
        let jpg = build_exif_jpeg(6);
        let orient = exif_orientation(&jpg);
        assert_eq!(orient, Some(6));
    }

    #[test]
    fn exif_orientation_no_exif() {
        // Plain SOI+APP0
        let jpg = vec![0xFF_u8, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00];
        assert_eq!(exif_orientation(&jpg), None);
    }

    // ── transform op mapping ─────────────────────────────────────────────────

    #[test]
    fn transform_op_mapping() {
        assert_eq!(get_transform_op(1), TJXOP_NONE);
        assert_eq!(get_transform_op(2), TJXOP_HFLIP);
        assert_eq!(get_transform_op(3), TJXOP_ROT180);
        assert_eq!(get_transform_op(4), TJXOP_VFLIP);
        assert_eq!(get_transform_op(5), TJXOP_TRANSPOSE);
        assert_eq!(get_transform_op(6), TJXOP_ROT90);
        assert_eq!(get_transform_op(7), TJXOP_TRANSVERSE);
        assert_eq!(get_transform_op(8), TJXOP_ROT270);
        assert_eq!(get_transform_op(0), TJXOP_NONE);
        assert_eq!(get_transform_op(9), TJXOP_NONE);
    }

    // ── dimension validation error text ──────────────────────────────────────

    #[test]
    fn rejects_small_dimensions() {
        let err = validate_image_dimensions(399, 500).unwrap_err();
        assert!(
            err.starts_with("Image Error: Dimensions are too small."),
            "unexpected: {err}"
        );
        assert!(err.contains("400px"), "missing 400px mention: {err}");
    }

    #[test]
    fn rejects_large_dimensions() {
        let err = validate_image_dimensions(8193, 500).unwrap_err();
        assert!(err.contains("8192px"), "unexpected: {err}");
    }

    // ── tail_retry_params sequencing ─────────────────────────────────────────

    #[test]
    fn tail_retry_sequencing() {
        // Same-dimension phase (gated candidate counts): q97,q96 have 1 candidate
        // (accurate), q95..=q75 have 2 (fast, accurate). Total = 2 + 21*2 = 44.

        // retry_index=0 → SameDims{quality=97, candidate=0}  (accurate)
        match tail_retry_params(0) {
            Some(TailRetryParams::SameDims { quality, candidate_idx }) => {
                assert_eq!(quality, 97);
                assert_eq!(candidate_idx, 0);
            }
            _ => panic!("expected SameDims at index 0"),
        }

        // retry_index=1 → SameDims{quality=96, candidate=0}  (accurate; q96 has 1 candidate)
        match tail_retry_params(1) {
            Some(TailRetryParams::SameDims { quality, candidate_idx }) => {
                assert_eq!(quality, 96);
                assert_eq!(candidate_idx, 0);
            }
            _ => panic!("expected SameDims at index 1"),
        }

        // retry_index=2 → SameDims{quality=95, candidate=0}  (fast; q95 has 2 candidates)
        match tail_retry_params(2) {
            Some(TailRetryParams::SameDims { quality, candidate_idx }) => {
                assert_eq!(quality, 95);
                assert_eq!(candidate_idx, 0);
            }
            _ => panic!("expected SameDims at index 2"),
        }

        // retry_index=3 → SameDims{quality=95, candidate=1}  (accurate)
        match tail_retry_params(3) {
            Some(TailRetryParams::SameDims { quality, candidate_idx }) => {
                assert_eq!(quality, 95);
                assert_eq!(candidate_idx, 1);
            }
            _ => panic!("expected SameDims at index 3"),
        }

        // retry_index=43 → SameDims{quality=75, candidate=1}  (last same-dim step)
        match tail_retry_params(43) {
            Some(TailRetryParams::SameDims { quality, candidate_idx }) => {
                assert_eq!(quality, 75);
                assert_eq!(candidate_idx, 1);
            }
            _ => panic!("expected SameDims at index 43"),
        }

        // retry_index=44 → Resize{decrease_dims=1, quality=97, candidate=0}
        // resize_idx=0; decrease_dims=1; q=clamp(97-(1/15)*2)=97; cand=0 % 1 = 0
        match tail_retry_params(44) {
            Some(TailRetryParams::Resize { quality, candidate_idx, decrease_dims }) => {
                assert_eq!(quality, 97);
                assert_eq!(candidate_idx, 0);
                assert_eq!(decrease_dims, 1);
            }
            _ => panic!("expected Resize at index 44"),
        }

        // retry_index=44+14=58 → Resize{decrease_dims=15, quality=95, candidate=0}
        // resize_idx=14; decrease_dims=15; q=clamp(97-(15/15)*2)=95; cand=14 % 2 = 0 (fast)
        match tail_retry_params(58) {
            Some(TailRetryParams::Resize { quality, candidate_idx, decrease_dims }) => {
                assert_eq!(quality, 95);
                assert_eq!(candidate_idx, 0);
                assert_eq!(decrease_dims, 15);
            }
            _ => panic!("expected Resize at index 58"),
        }

        // retry_index=44+15=59 → Resize{decrease_dims=16, quality=95, candidate=1}
        // resize_idx=15; decrease_dims=16; q=clamp(97-(16/15)*2)=95; cand=15 % 2 = 1 (accurate)
        match tail_retry_params(59) {
            Some(TailRetryParams::Resize { quality, candidate_idx, decrease_dims }) => {
                assert_eq!(quality, 95);
                assert_eq!(candidate_idx, 1);
                assert_eq!(decrease_dims, 16);
            }
            _ => panic!("expected Resize at index 59"),
        }

        // retry_index=44+300=344 → None (exhausted)
        assert!(tail_retry_params(344).is_none(), "should be exhausted at 344");

        // retry_index=-1 → None
        assert!(tail_retry_params(-1).is_none());
    }

    // ── FFI smoke test: decode header of real JPEG ────────────────────────────

    #[test]
    fn decode_header_of_real_jpeg() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/pwsh_scripts/G9RVg_rWEAAZXrk.jpeg");
        let jpg = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("skipping: cannot read {path}: {e}");
                return;
            }
        };
        let decompressor = TjHandle::new_decompressor().expect("tjInitDecompress");
        let size = read_jpeg_size(decompressor.as_ptr(), &jpg, "tjDecompressHeader3")
            .expect("header read");
        assert_eq!(size.width, 870);
        assert_eq!(size.height, 648);
    }
}
