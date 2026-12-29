//! JPEG processing: turbojpeg FFI, EXIF orientation, segment walker, compatibility ladders.
//! Mirrors jpeg_process.cpp.

use crate::args::OptionFlag;
use crate::file_utils::MAX_IMAGE_FILE_SIZE;
use crate::jpeg_warning_check::inspect_jpeg_warnings;
use libc::{c_int, c_ulong, c_void};
use std::ffi::CStr;
use std::io::Write as _;
use std::time::{Duration, Instant};

// ─── TurboJPEG constants verified against /usr/include/turbojpeg.h ──────────

const TJSAMP_444: c_int = 0;
#[cfg(test)]
const TJSAMP_422: c_int = 1;
#[cfg(test)]
const TJSAMP_420: c_int = 2;
#[cfg(test)]
const TJSAMP_GRAY: c_int = 3;
#[cfg(test)]
const TJSAMP_440: c_int = 4;
const TJSAMP_411: c_int = 5;
const TJPF_RGB: c_int = 0;
const TJCS_YCBCR: c_int = 1;
const TJCS_GRAY: c_int = 2;
const TJFLAG_NOREALLOC: c_int = 1024;
const TJFLAG_FASTDCT: c_int = 2048;
const TJFLAG_ACCURATEDCT: c_int = 4096;
const TJFLAG_STOPONWARNING: c_int = 8192;
const TJFLAG_PROGRESSIVE: c_int = 16384;
const TJFLAG_LIMITSCANS: c_int = 32768;
const TJXOPT_PERFECT: c_int = 1;
const TJXOPT_PROGRESSIVE: c_int = 32;
const TJXOPT_COPYNONE: c_int = 64;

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
    fn tjAlloc(bytes: c_int) -> *mut u8;
    fn tjBufSize(width: c_int, height: c_int, jpeg_subsamp: c_int) -> c_ulong;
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

// stb_image_resize2 shim with reusable scratch arena (compiled via src/cshim/stb_resize.c)
unsafe extern "C" {
    fn jpws_stbir_arena_create() -> *mut c_void;
    fn jpws_stbir_arena_destroy(arena: *mut c_void);
    fn jpws_stbir_resize_uint8_srgb_rgb_with_arena(
        arena: *mut c_void,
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

struct StbirArena(*mut c_void);

impl StbirArena {
    fn null() -> Self {
        Self(std::ptr::null_mut())
    }

    fn get_or_init(&mut self) -> *mut c_void {
        if self.0.is_null() {
            self.0 = unsafe { jpws_stbir_arena_create() };
        }
        self.0
    }
}

impl Drop for StbirArena {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { jpws_stbir_arena_destroy(self.0) };
            self.0 = std::ptr::null_mut();
        }
    }
}

struct TjBuffer {
    data: *mut u8,
    capacity: c_ulong,
}

impl TjBuffer {
    fn null() -> Self {
        Self {
            data: std::ptr::null_mut(),
            capacity: 0,
        }
    }

    fn reserve(&mut self, required: c_ulong) -> Result<(), String> {
        if required == 0 || required > c_int::MAX as c_ulong {
            return Err("Image Error: JPEG output buffer size is unsupported.".to_string());
        }
        if required <= self.capacity {
            return Ok(());
        }
        let replacement = unsafe { tjAlloc(required as c_int) };
        if replacement.is_null() {
            return Err("Image Error: Unable to allocate JPEG output buffer.".to_string());
        }
        if !self.data.is_null() {
            unsafe { tjFree(self.data) };
        }
        self.data = replacement;
        self.capacity = required;
        Ok(())
    }
}

impl Drop for TjBuffer {
    fn drop(&mut self) {
        if !self.data.is_null() {
            unsafe { tjFree(self.data) };
            self.data = std::ptr::null_mut();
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
const DEFAULT_MAX_PIXEL_WORK: usize = 2_000_000_000;
const MIN_PROCESSABLE_JPEG_SIZE: usize = 0x0E;
const START_QUALITY: i32 = 97;
const MIN_SAME_DIMENSION_QUALITY: i32 = 75;
const MIN_JPEG_QUALITY: i32 = 1;
const MAX_JPEG_QUALITY: i32 = 100;
const MAX_RESIZE_ATTEMPTS: i32 = 300;
const MAX_WARNING_FREE_RECOMPRESS_LOOKAHEAD: i32 = 8;
const MAX_WARNING_FREE_RESIZE_LOOKAHEAD: i32 = 16;
const TERMINAL_PROGRESS_MIN_INTERVAL: Duration = Duration::from_millis(100);
// Performance heuristics for large/noisy covers: when entropy-coded scan data
// is already large, lossless progressive re-coding or fine quality/size steps
// are unlikely to avoid "#>" quickly, so we skip lossless re-coding or widen
// search steps. These are heuristic trade-offs, not guarantees that a smaller-
// step or lossless candidate could not exist.
const SKIP_LOSSLESS_SCAN_BYTES: usize = 1_048_576; // 1 MiB heuristic threshold
const COARSE_STEP_BYTES_LARGE: usize = 1_572_864;  // 1.5 MiB heuristic threshold
const COARSE_STEP_BYTES_MEDIUM: usize = 786_432;   // 768 KiB heuristic threshold
const COARSE_STEP_BYTES_SMALL: usize = 524_288;    // 512 KiB heuristic threshold
const DECODE_BYTES_PER_PIXEL: usize = 3;

/// MCU block dimensions per TurboJPEG subsampling option, indexed by TJSAMP_*.
const TJ_NUMSAMP: usize = 6;
const TJ_MCU_WIDTH: [i32; TJ_NUMSAMP] = [8, 16, 16, 8, 8, 32];
const TJ_MCU_HEIGHT: [i32; TJ_NUMSAMP] = [8, 8, 16, 8, 16, 8];

const COMMENT_BLOCK_CLOSE_SIG: [u8; 2] = [0x23, 0x3E];

const DEFAULT_TAIL_BYTES: [u8; 10] = [
    0x9e, 0x23, 0x3e, 0x0d, 0x23, 0x00, 0x00, 0x20, 0x20, 0x00,
];

const ALT_TAIL_BYTES: [u8; 10] = [
    0x00, 0x20, 0x20, 0x00, 0x00, 0x23, 0x3E, 0x0D, 0x23, 0x9e,
];

/// The 20-byte CLEAN JFIF header injected after optimizeImage.
const CLEAN_JFIF_SIG: [u8; 20] = [
    0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46,
    0x00, 0x01, 0x01, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00,
];

// ─── Shared tail & segment bounds helpers ────────────────────────────────────

/// True if a JPEG segment of `segment_length` (including the 2-byte length
/// field) starting at `pos` lies wholly inside a buffer of `jpg_size` bytes.
/// Mirrors `jpegSegmentFits` in jpeg_process.h.
pub const fn jpeg_segment_fits(pos: usize, segment_length: usize, jpg_size: usize) -> bool {
    segment_length >= 2 && pos <= jpg_size && segment_length <= jpg_size - pos
}

pub fn tail_bytes_for_option(option: OptionFlag) -> &'static [u8; 10] {
    match option {
        OptionFlag::Alt => &ALT_TAIL_BYTES,
        OptionFlag::None => &DEFAULT_TAIL_BYTES,
    }
}

fn read_be16(bytes: &[u8], offset: usize) -> Option<usize> {
    if offset > bytes.len() || bytes.len() - offset < 2 {
        return None;
    }
    Some(((bytes[offset] as usize) << 8) | (bytes[offset + 1] as usize))
}

fn next_jpeg_marker(jpg: &[u8], pos: &mut usize) -> Option<(usize, u8)> {
    if *pos >= jpg.len() || jpg[*pos] != 0xFF {
        return None;
    }
    let marker_offset = *pos;
    while *pos < jpg.len() && jpg[*pos] == 0xFF {
        *pos += 1;
    }
    if *pos >= jpg.len() {
        return None;
    }
    let marker = jpg[*pos];
    *pos += 1;
    Some((marker_offset, marker))
}

/// Walk actual markers, including entropy stuffing and restart markers.
/// Returns true iff `count` bytes immediately before final EOI lie wholly
/// after the last header/restart and do not split an FF/00 stuffed pair.
/// Mirrors C++ `tailPatchFits`.
pub fn tail_patch_fits(jpg: &[u8], count: usize) -> bool {
    if jpg.len() < 4 || jpg[0] != 0xFF || jpg[1] != 0xD8 {
        return false;
    }
    let mut pos = 2usize;
    let mut entropy_start = 0usize;
    let mut in_scan = false;
    while pos < jpg.len() {
        if in_scan && jpg[pos] != 0xFF {
            pos += 1;
            continue;
        }
        let Some((marker_start, marker)) = next_jpeg_marker(jpg, &mut pos) else {
            return false;
        };
        if in_scan && marker == 0x00 {
            continue;
        }
        if in_scan && (0xD0..=0xD7).contains(&marker) {
            entropy_start = pos;
            continue;
        }
        if marker == 0xD9 {
            if !in_scan
                || pos != jpg.len()
                || pos - marker_start != 2
                || marker_start - entropy_start < count
            {
                return false;
            }
            let patch_start = marker_start - count;
            // Do not leave half of an FF/00 stuffed pair before the patch.
            return patch_start == entropy_start || jpg[patch_start - 1] != 0xFF;
        }
        in_scan = false;
        if marker == 0x00 || marker == 0xD8 || marker_has_no_payload(marker) {
            return false;
        }
        let Some(length) = read_be16(jpg, pos) else {
            return false;
        };
        if !jpeg_segment_fits(pos, length, jpg.len()) {
            return false;
        }
        pos += length;
        if marker == JPEG_MARKER_SOS {
            in_scan = true;
            entropy_start = pos;
        }
    }
    false
}

// ─── Encode candidate table ───────────────────────────────────────────────────

struct EncodeCandidate {
    subsamp: c_int,
    flags: c_int,
    chroma: &'static str,
    mode: &'static str,
}

const ENCODE_CANDIDATES: [EncodeCandidate; 2] = [
    EncodeCandidate {
        subsamp: TJSAMP_444,
        flags: TJFLAG_PROGRESSIVE | TJFLAG_FASTDCT,
        chroma: "4:4:4",
        mode: "Fast",
    },
    EncodeCandidate {
        subsamp: TJSAMP_444,
        flags: TJFLAG_PROGRESSIVE | TJFLAG_ACCURATEDCT,
        chroma: "4:4:4",
        mode: "Accurate",
    },
];

fn encode_candidates(quality: i32) -> &'static [EncodeCandidate] {
    if quality >= 96 {
        &ENCODE_CANDIDATES[1..]
    } else {
        &ENCODE_CANDIDATES
    }
}

// ─── Work budget & encoder state ──────────────────────────────────────────────

fn pixel_work_limit(setting: Option<&str>) -> Result<Option<usize>, String> {
    let Some(text) = setting else {
        return Ok(Some(DEFAULT_MAX_PIXEL_WORK));
    };
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(
            "JPWS_MAX_PIXEL_WORK must be a non-negative integer (0 disables the limit)."
                .to_string(),
        );
    }
    let limit = text.parse::<usize>().map_err(|_| {
        "JPWS_MAX_PIXEL_WORK must be a non-negative integer (0 disables the limit).".to_string()
    })?;
    Ok(if limit == 0 { None } else { Some(limit) })
}

#[derive(Clone, Copy, Default, Debug)]
pub struct JpegPipelineStats {
    pub transforms: usize,
    pub decodes: usize,
    pub encodes: usize,
    pub resizes: usize,
    pub inspections: usize,
    pub first_fallback_pos: Option<usize>,
    pub final_width: i32,
    pub final_height: i32,
}

#[derive(Clone, Copy)]
struct ProgressSnapshot {
    phase: &'static str,
    chroma: &'static str,
    mode: &'static str,
    quality: i32,
    width: i32,
    height: i32,
}

#[derive(Clone, Copy)]
struct JpegHeaderInfo {
    size: ImageSize,
    subsamp: c_int,
}

struct JpegEncoder {
    compressor: Option<TjHandle>,
    decompressor: Option<TjHandle>,
    buffer: TjBuffer,
    resize_arena: StbirArena,
    max_encoded_size: usize,
    remaining_pixel_work: Option<usize>,
    stats: JpegPipelineStats,
    candidates_evaluated: usize,
    progress_updates: u32,
    terminal_rendered: bool,
    last_terminal_render: Option<Instant>,
    pending_terminal_progress: Option<ProgressSnapshot>,
    terminal: bool,
}

impl JpegEncoder {
    fn new(max_encoded_size: usize, remaining_pixel_work: Option<usize>) -> Self {
        Self {
            compressor: None,
            decompressor: None,
            buffer: TjBuffer::null(),
            resize_arena: StbirArena::null(),
            max_encoded_size,
            remaining_pixel_work,
            stats: JpegPipelineStats::default(),
            candidates_evaluated: 0,
            progress_updates: 0,
            terminal_rendered: false,
            last_terminal_render: None,
            pending_terminal_progress: None,
            terminal: unsafe { libc::isatty(libc::STDOUT_FILENO) == 1 },
        }
    }

    fn compressor_handle(&mut self) -> Result<*mut c_void, String> {
        if self.compressor.is_none() {
            self.compressor = Some(TjHandle::new_compressor()?);
        }
        Ok(self.compressor.as_ref().unwrap().as_ptr())
    }

    fn decompressor_handle(&mut self) -> Result<*mut c_void, String> {
        if self.decompressor.is_none() {
            self.decompressor = Some(TjHandle::new_decompressor()?);
        }
        Ok(self.decompressor.as_ref().unwrap().as_ptr())
    }

    fn charge(&mut self, pixels: usize) -> Result<(), String> {
        let Some(remaining) = self.remaining_pixel_work.as_mut() else {
            return Ok(());
        };
        if pixels > *remaining {
            return Err(
                "Image Compatibility Error: Processing budget exhausted. Increase JPWS_MAX_PIXEL_WORK (or set JPWS_MAX_PIXEL_WORK=0 to disable the limit)."
                    .to_string(),
            );
        }
        *remaining -= pixels;
        Ok(())
    }
}

// ─── Pure-Rust helpers ────────────────────────────────────────────────────────

fn contains_comment_block_close(jpg: &[u8]) -> bool {
    if jpg.len() < 2 {
        return false;
    }
    let last_candidate = jpg.len() - 1;
    let mut cursor = 0usize;
    while cursor < last_candidate {
        match jpg[cursor..last_candidate]
            .iter()
            .position(|&b| b == COMMENT_BLOCK_CLOSE_SIG[0])
        {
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

/// TEM (0x01) and RST0..RST7 (0xD0..0xD7) carry no length field.
/// SOI (0xD8) and EOI (0xD9) are intentionally excluded so header walking stops
/// on an early EOI or rejects a stray SOI inside the header.
fn marker_has_no_payload(marker: u8) -> bool {
    marker == 0x01 || (0xD0..=0xD7).contains(&marker)
}

fn find_jpeg_header_segment<F>(jpg: &[u8], mut predicate: F) -> Option<JpegSegment>
where
    F: FnMut(&JpegSegment) -> bool,
{
    if jpg.len() < 2 || jpg[0] != 0xFF || jpg[1] != 0xD8 {
        return None;
    }

    let mut pos = 2usize;

    while pos < jpg.len() {
        let Some((marker_offset, marker)) = next_jpeg_marker(jpg, &mut pos) else {
            return None;
        };

        if matches!(marker, 0x00 | 0xD8 | 0xD9) {
            return None;
        }

        if marker_has_no_payload(marker) {
            continue;
        }

        let segment_length = read_be16(jpg, pos)?;

        if !jpeg_segment_fits(pos, segment_length, jpg.len()) {
            return None;
        }

        let payload_offset = pos + 2;
        let payload_size = segment_length - 2;

        let segment = JpegSegment {
            marker,
            marker_offset,
            payload_offset,
            payload_size,
        };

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
        if tiff.len().saturating_sub(offset) < 2 {
            return None;
        }
        let b = [tiff[offset], tiff[offset + 1]];
        Some(if little_endian {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        })
    };
    let read32 = |offset: usize| -> Option<u32> {
        if tiff.len().saturating_sub(offset) < 4 {
            return None;
        }
        let b = [
            tiff[offset],
            tiff[offset + 1],
            tiff[offset + 2],
            tiff[offset + 3],
        ];
        Some(if little_endian {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        })
    };

    if read16(2)? != 0x002A {
        return None;
    }

    let ifd_offset = read32(4)? as usize;

    if ifd_offset < 8 || ifd_offset > tiff.len() || tiff.len() - ifd_offset < 2 {
        return None;
    }

    let entry_count = read16(ifd_offset)? as usize;
    let entries_offset = ifd_offset + 2;

    const ENTRY_SIZE: usize = 12;
    const TAG_ORIENTATION: u16 = 0x0112;
    const TIFF_TYPE_SHORT: u16 = 3;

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

fn checked_tj_buffer_len(buf: &TjBuffer, byte_count: c_ulong) -> Result<usize, String> {
    if buf.data.is_null() || byte_count == 0 {
        return Err("Image Error: TurboJPEG produced an empty output buffer.".to_string());
    }
    if buf.capacity > 0 && byte_count > buf.capacity {
        return Err(
            "Internal Error: TurboJPEG output exceeded allocated buffer capacity.".to_string(),
        );
    }
    let size = usize::try_from(byte_count).map_err(|_| {
        "Image Error: TurboJPEG output is too large to store on this platform.".to_string()
    })?;
    let _ = isize::try_from(size).map_err(|_| {
        "Image Error: TurboJPEG output is too large to store on this platform.".to_string()
    })?;
    Ok(size)
}

// ─── JPEG decode/compress ─────────────────────────────────────────────────────

#[derive(Clone, Copy)]
pub(crate) struct ImageSize {
    pub(crate) width: i32,
    pub(crate) height: i32,
}

struct DecodedImage {
    size: ImageSize,
    pixels: Vec<u8>,
}

pub(crate) fn read_jpeg_size(
    handle: *mut c_void,
    jpg: &[u8],
    error_prefix: &str,
) -> Result<ImageSize, String> {
    Ok(read_jpeg_size_subsamp(handle, jpg, error_prefix)?.0)
}

fn read_jpeg_size_subsamp(
    handle: *mut c_void,
    jpg: &[u8],
    error_prefix: &str,
) -> Result<(ImageSize, i32), String> {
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

    if jpeg_colorspace != TJCS_YCBCR && jpeg_colorspace != TJCS_GRAY {
        return Err(
            "Image Error: Unsupported JPEG colorspace. Only YCbCr and grayscale JPEG images are supported."
                .to_string(),
        );
    }

    validate_image_dimensions(width, height)?;
    Ok((ImageSize { width, height }, jpeg_subsamp))
}

fn decode_jpeg(
    jpg: &[u8],
    encoder: &mut JpegEncoder,
    size: ImageSize,
) -> Result<DecodedImage, String> {
    let handle = encoder.decompressor_handle()?;
    encoder.charge(checked_pixel_count(size.width, size.height)?)?;
    encoder.stats.decodes += 1;

    let buf_size = checked_pixel_buffer_size(size.width, size.height)?;
    let mut pixels = Vec::with_capacity(buf_size);

    let rc = unsafe {
        tjDecompress2(
            handle,
            jpg.as_ptr(),
            to_turbojpeg_size(jpg.len())?,
            pixels.as_mut_ptr(),
            size.width,
            0,
            size.height,
            TJPF_RGB,
            TJFLAG_LIMITSCANS | TJFLAG_STOPONWARNING,
        )
    };

    if rc != 0 {
        return Err(format!("tjDecompress2: {}", tj_error_string(handle)));
    }

    // SAFETY: tjDecompress2 succeeded and wrote all width * height * 3 bytes.
    unsafe { pixels.set_len(buf_size) };
    Ok(DecodedImage { size, pixels })
}

fn validate_jpeg_quality(quality: i32) -> Result<(), String> {
    if !(MIN_JPEG_QUALITY..=MAX_JPEG_QUALITY).contains(&quality) {
        Err("Image Error: JPEG quality value is outside the supported range.".to_string())
    } else {
        Ok(())
    }
}

fn render_encode_progress(encoder: &mut JpegEncoder, snap: ProgressSnapshot) {
    if encoder.terminal && encoder.terminal_rendered {
        print!("\x1b[6A");
    }
    let clear = if encoder.terminal { "\r\x1b[K" } else { "" };
    let suffix = if encoder.terminal { "" } else { "\n\n" };
    print!(
        "{clear}Image Status: {}\n\n\
         {clear}Chroma Subsampling [{}] Mode: {}\n\n\
         {clear}Quality: {}%\n\n\
         {clear}Dimensions: {}x{}{suffix}",
        snap.phase, snap.chroma, snap.mode, snap.quality, snap.width, snap.height
    );
    if encoder.terminal {
        encoder.terminal_rendered = true;
        let _ = std::io::stdout().flush();
    }
}

fn print_encode_progress(
    encoder: &mut JpegEncoder,
    phase: &'static str,
    candidate: &EncodeCandidate,
    quality: i32,
    width: i32,
    height: i32,
) {
    let update = encoder.progress_updates;
    encoder.progress_updates = encoder.progress_updates.wrapping_add(1);
    let snap = ProgressSnapshot {
        phase,
        chroma: candidate.chroma,
        mode: candidate.mode,
        quality,
        width,
        height,
    };
    if !encoder.terminal {
        if update % 25 != 0 {
            return;
        }
        render_encode_progress(encoder, snap);
        return;
    }

    let now = Instant::now();
    let should_render = match encoder.last_terminal_render {
        None => true,
        Some(prev) => now.saturating_duration_since(prev) >= TERMINAL_PROGRESS_MIN_INTERVAL,
    };
    if should_render {
        encoder.last_terminal_render = Some(now);
        encoder.pending_terminal_progress = None;
        render_encode_progress(encoder, snap);
    } else {
        encoder.pending_terminal_progress = Some(snap);
    }
}

fn flush_pending_progress(encoder: &mut JpegEncoder) {
    if encoder.terminal
        && let Some(snap) = encoder.pending_terminal_progress.take()
    {
        render_encode_progress(encoder, snap);
    }
}

fn compress_pixels_to_encoder_buffer(
    pixels: &[u8],
    size: ImageSize,
    encoder: &mut JpegEncoder,
    quality: i32,
    candidate: &EncodeCandidate,
) -> Result<usize, String> {
    validate_jpeg_quality(quality)?;

    if pixels.len() != checked_pixel_buffer_size(size.width, size.height)? {
        return Err("Image Error: Pixel buffer does not match image dimensions.".to_string());
    }
    if (candidate.flags & TJFLAG_PROGRESSIVE) == 0 {
        return Err("Internal Error: JPEG compression candidate is not progressive.".to_string());
    }

    encoder.charge(checked_pixel_count(size.width, size.height)?)?;
    encoder.stats.encodes += 1;

    let required = unsafe { tjBufSize(size.width, size.height, candidate.subsamp) };
    encoder.buffer.reserve(required)?;
    let mut jpeg_size: c_ulong = encoder.buffer.capacity;
    let handle = encoder.compressor_handle()?;

    let rc = unsafe {
        tjCompress2(
            handle,
            pixels.as_ptr(),
            size.width,
            0,
            size.height,
            TJPF_RGB,
            &mut encoder.buffer.data,
            &mut jpeg_size,
            candidate.subsamp,
            quality,
            candidate.flags | TJFLAG_NOREALLOC,
        )
    };

    if rc != 0 {
        return Err(format!("tjCompress2: {}", tj_error_string(handle)));
    }

    checked_tj_buffer_len(&encoder.buffer, jpeg_size)
}

fn compress_pixels_to_jpeg(
    out: &mut Vec<u8>,
    pixels: &[u8],
    size: ImageSize,
    encoder: &mut JpegEncoder,
    quality: i32,
    candidate: &EncodeCandidate,
) -> Result<(), String> {
    let jpeg_size = compress_pixels_to_encoder_buffer(pixels, size, encoder, quality, candidate)?;
    let slice = unsafe { std::slice::from_raw_parts(encoder.buffer.data, jpeg_size) };
    out.clear();
    out.extend_from_slice(slice);
    Ok(())
}

// ─── JFIF helpers ────────────────────────────────────────────────────────────

fn find_required_dqt_offset(jpg: &[u8]) -> Result<usize, String> {
    let seg = find_jpeg_header_segment(jpg, |s| s.marker == JPEG_MARKER_DQT).ok_or_else(|| {
        "Image File Error: No DQT segment found (corrupt or unsupported JPG).".to_string()
    })?;
    Ok(seg.marker_offset)
}

/// Count actual entropy-coded scan bytes across all scans up to EOI, excluding
/// marker segments, inter-scan headers/tables, restart markers, EOI itself, and
/// any trailing bytes after EOI.
fn compressed_scan_byte_count(jpg: &[u8]) -> usize {
    if jpg.len() < 4 || jpg[0] != 0xFF || jpg[1] != 0xD8 {
        return 0;
    }

    let mut pos = 2usize;
    let mut entropy_bytes = 0usize;
    let mut in_scan = false;

    while pos < jpg.len() {
        let marker = if in_scan {
            let Some(rel_ff) = jpg[pos..].iter().position(|&b| b == 0xFF) else {
                entropy_bytes += jpg.len() - pos;
                break;
            };
            entropy_bytes += rel_ff;
            pos += rel_ff;

            let Some((marker_offset, m)) = next_jpeg_marker(jpg, &mut pos) else {
                break;
            };
            if m == 0x00 {
                // Stuffed 0xFF 0x00 belongs to the entropy-coded stream.
                entropy_bytes += pos - marker_offset;
                continue;
            }
            if (0xD0..=0xD7).contains(&m) {
                continue;
            }
            if m == 0xD9 {
                break;
            }
            in_scan = false;
            if m == 0xD8 || marker_has_no_payload(m) {
                break;
            }
            m
        } else {
            let Some((_, m)) = next_jpeg_marker(jpg, &mut pos) else {
                break;
            };
            if matches!(m, 0x00 | 0xD8 | 0xD9) {
                break;
            }
            if marker_has_no_payload(m) {
                continue;
            }
            m
        };

        let Some(length) = read_be16(jpg, pos) else {
            break;
        };
        if !jpeg_segment_fits(pos, length, jpg.len()) {
            break;
        }
        pos += length;
        if marker == JPEG_MARKER_SOS {
            in_scan = true;
        }
    }

    entropy_bytes
}

fn replace_leading_metadata_with_clean_jfif(
    image: &mut Vec<u8>,
    decompressor: *mut c_void,
) -> Result<(), String> {
    let dqt_pos = find_required_dqt_offset(image)?;

    if dqt_pos == CLEAN_JFIF_SIG.len() && image[..CLEAN_JFIF_SIG.len()] == CLEAN_JFIF_SIG {
        return Ok(());
    }

    if dqt_pos >= CLEAN_JFIF_SIG.len() {
        let tail_len = image.len() - dqt_pos;
        if dqt_pos > CLEAN_JFIF_SIG.len() {
            image.copy_within(dqt_pos.., CLEAN_JFIF_SIG.len());
            image.truncate(CLEAN_JFIF_SIG.len() + tail_len);
        }
        image[..CLEAN_JFIF_SIG.len()].copy_from_slice(&CLEAN_JFIF_SIG);
    } else {
        let old_len = image.len();
        let delta = CLEAN_JFIF_SIG.len() - dqt_pos;
        image.resize(old_len + delta, 0);
        image.copy_within(dqt_pos..old_len, CLEAN_JFIF_SIG.len());
        image[..CLEAN_JFIF_SIG.len()].copy_from_slice(&CLEAN_JFIF_SIG);
    }

    read_jpeg_size(decompressor, image, "Image Error")?;
    Ok(())
}

// ─── Orientation & optimizeImage ─────────────────────────────────────────────

fn is_axis_swapping_transform(op: c_int) -> bool {
    matches!(op, TJXOP_TRANSPOSE | TJXOP_ROT90 | TJXOP_TRANSVERSE | TJXOP_ROT270)
}

/// Swapping axes of a 4:1:1 (4x1) JPEG yields a 4:4:1 (1x4) subsampling layout
/// that TurboJPEG 2.x cannot identify in tjDecompressHeader3(). Fall back to
/// pixel orientation for axis-swapping 4:1:1 transforms.
fn transform_subsampling_supported(op: c_int, subsamp: c_int) -> bool {
    !(subsamp == TJSAMP_411 && is_axis_swapping_transform(op))
}

fn transform_is_perfect(op: c_int, size: ImageSize, subsamp: c_int) -> bool {
    if op == TJXOP_NONE || op == TJXOP_TRANSPOSE {
        return true;
    }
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

fn orient_pixels(mut source: DecodedImage, op: c_int) -> Result<DecodedImage, String> {
    if op == TJXOP_NONE {
        return Ok(source);
    }

    let bpp = DECODE_BYTES_PER_PIXEL;
    let expected_bytes = checked_pixel_buffer_size(source.size.width, source.size.height)?;
    if source.pixels.len() != expected_bytes {
        return Err("Image Error: Pixel buffer does not match image dimensions.".to_string());
    }
    let width = source.size.width as usize;
    let height = source.size.height as usize;

    // Non-transposing orientations run in-place with zero extra allocation.
    if op == TJXOP_VFLIP {
        let row_bytes = width * bpp;
        for y in 0..height / 2 {
            let bot_y = height - 1 - y;
            let (head, tail) = source.pixels.split_at_mut(bot_y * row_bytes);
            head[y * row_bytes..(y + 1) * row_bytes].swap_with_slice(&mut tail[..row_bytes]);
        }
        return Ok(source);
    }
    if op == TJXOP_HFLIP {
        let row_bytes = width * bpp;
        for row in source.pixels.chunks_exact_mut(row_bytes) {
            for x in 0..width / 2 {
                let lhs = x * bpp;
                let rhs = (width - 1 - x) * bpp;
                row.swap(lhs, rhs);
                row.swap(lhs + 1, rhs + 1);
                row.swap(lhs + 2, rhs + 2);
            }
        }
        return Ok(source);
    }
    if op == TJXOP_ROT180 {
        let total_pixels = width * height;
        for idx in 0..total_pixels / 2 {
            let lhs = idx * bpp;
            let rhs = (total_pixels - 1 - idx) * bpp;
            source.pixels.swap(lhs, rhs);
            source.pixels.swap(lhs + 1, rhs + 1);
            source.pixels.swap(lhs + 2, rhs + 2);
        }
        return Ok(source);
    }

    let (flip_x, flip_y) = match op {
        TJXOP_TRANSPOSE => (false, false),
        TJXOP_ROT90 => (true, false),
        TJXOP_TRANSVERSE => (true, true),
        TJXOP_ROT270 => (false, true),
        _ => return Err("Internal Error: Invalid image orientation transform.".to_string()),
    };

    let target_size = ImageSize {
        width: source.size.height,
        height: source.size.width,
    };
    let tw = target_size.width as usize;
    let total_bytes = source.pixels.len();
    let mut pixels: Vec<u8> = Vec::with_capacity(total_bytes);
    let src_ptr = source.pixels.as_ptr();
    let dst_ptr = pixels.as_mut_ptr();

    // Tile transposes in 32x32 pixel blocks to keep strided destination writes
    // resident in L1 cache and avoid TLB thrashing on large images.
    const TILE_DIM: i32 = 32;
    let mut tile_y = 0;
    while tile_y < source.size.height {
        let y_end = (tile_y + TILE_DIM).min(source.size.height);
        let mut tile_x = 0;
        while tile_x < source.size.width {
            let x_end = (tile_x + TILE_DIM).min(source.size.width);
            for y in tile_y..y_end {
                let target_x = if flip_x { target_size.width - 1 - y } else { y } as usize;
                let src_row = y as usize * width;
                for x in tile_x..x_end {
                    let target_y = if flip_y { target_size.height - 1 - x } else { x } as usize;
                    let src_off = (src_row + x as usize) * bpp;
                    let dst_off = (target_y * tw + target_x) * bpp;
                    // SAFETY: bijection over all (x, y) in 0..width x 0..height writes
                    // every byte in [0..total_bytes) exactly once.
                    unsafe {
                        *dst_ptr.add(dst_off) = *src_ptr.add(src_off);
                        *dst_ptr.add(dst_off + 1) = *src_ptr.add(src_off + 1);
                        *dst_ptr.add(dst_off + 2) = *src_ptr.add(src_off + 2);
                    }
                }
            }
            tile_x += TILE_DIM;
        }
        tile_y += TILE_DIM;
    }

    // SAFETY: every byte of [0..total_bytes) was initialized by the bijective loop above.
    unsafe { pixels.set_len(total_bytes) };
    Ok(DecodedImage {
        size: target_size,
        pixels,
    })
}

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

fn max_resize_attempts_for_source(source: ImageSize) -> i32 {
    let max_decrease = source.width.min(source.height) - MIN_COVER_IMAGE_DIMENSION;
    if max_decrease <= 0 {
        0
    } else {
        max_decrease.min(MAX_RESIZE_ATTEMPTS)
    }
}

fn decrease_dims_for_resize_attempt(source: ImageSize, attempt: i32) -> i32 {
    let max_decrease = source.width.min(source.height) - MIN_COVER_IMAGE_DIMENSION;
    if max_decrease <= MAX_RESIZE_ATTEMPTS {
        return attempt;
    }
    1 + (((attempt - 1) as i64 * (max_decrease - 1) as i64) / (MAX_RESIZE_ATTEMPTS - 1) as i64)
        as i32
}

const fn exceeds_cap_by(encoded_size: usize, cap: usize, extra: usize) -> bool {
    encoded_size > cap && encoded_size - cap > extra
}

fn should_skip_alternate_dct(encoded_size: usize, max_encoded_size: usize) -> bool {
    exceeds_cap_by(encoded_size, max_encoded_size, max_encoded_size / 20)
        || encoded_size > COARSE_STEP_BYTES_MEDIUM
}

fn quality_step_for_encoded_size(
    encoded_size: usize,
    max_encoded_size: usize,
    current_quality: i32,
) -> i32 {
    let step = if exceeds_cap_by(encoded_size, max_encoded_size, max_encoded_size)
        || encoded_size > COARSE_STEP_BYTES_LARGE
    {
        6
    } else if exceeds_cap_by(encoded_size, max_encoded_size, (max_encoded_size / 20) * 3)
        || encoded_size > COARSE_STEP_BYTES_MEDIUM
    {
        3
    } else {
        1
    };

    if current_quality > MIN_SAME_DIMENSION_QUALITY
        && current_quality - step < MIN_SAME_DIMENSION_QUALITY
    {
        return current_quality - MIN_SAME_DIMENSION_QUALITY;
    }
    step
}

fn resize_attempt_step_for_encoded_size(
    encoded_size: usize,
    max_encoded_size: usize,
    current_attempt: i32,
    max_attempts: i32,
    have_fallback: bool,
) -> i32 {
    if have_fallback {
        return 1;
    }

    let step = if exceeds_cap_by(encoded_size, max_encoded_size, max_encoded_size)
        || encoded_size > COARSE_STEP_BYTES_LARGE
    {
        24
    } else if exceeds_cap_by(encoded_size, max_encoded_size, (max_encoded_size / 20) * 3)
        || encoded_size > COARSE_STEP_BYTES_MEDIUM
    {
        10
    } else if encoded_size > COARSE_STEP_BYTES_SMALL {
        4
    } else {
        1
    };

    if current_attempt < max_attempts && current_attempt + step > max_attempts {
        return max_attempts - current_attempt;
    }
    step
}

fn optimize_image(
    jpg_vec: &mut Vec<u8>,
    encoder: &mut JpegEncoder,
    header: JpegHeaderInfo,
    xop: c_int,
) -> Result<Option<DecodedImage>, String> {
    if jpg_vec.is_empty() {
        return Err("JPG image is empty!".to_string());
    }

    let pixel_fallback = |jpg: &mut Vec<u8>, enc: &mut JpegEncoder| -> Result<DecodedImage, String> {
        let decoded = decode_jpeg(jpg, enc, header.size)?;
        if xop != TJXOP_NONE {
            enc.charge(checked_pixel_count(decoded.size.width, decoded.size.height)?)?;
        }
        let oriented = orient_pixels(decoded, xop)?;
        compress_pixels_to_jpeg(
            jpg,
            &oriented.pixels,
            oriented.size,
            enc,
            START_QUALITY,
            &encode_candidates(START_QUALITY)[0],
        )?;
        Ok(oriented)
    };

    if !transform_is_perfect(xop, header.size, header.subsamp)
        || !transform_subsampling_supported(xop, header.subsamp)
    {
        return Ok(Some(pixel_fallback(jpg_vec, encoder)?));
    }

    encoder.charge(checked_pixel_count(header.size.width, header.size.height)?)?;
    encoder.stats.transforms += 1;

    let transformer = TjHandle::new_transformer()?;
    let xform = TjTransform {
        r: TjRegion {
            x: 0,
            y: 0,
            w: 0,
            h: 0,
        },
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
            &mut dst_buf.data,
            &mut dst_size,
            &xform as *const TjTransform,
            TJFLAG_LIMITSCANS | TJFLAG_STOPONWARNING,
        )
    };

    if rc != 0 {
        return Err(format!(
            "Image Error: {}",
            tj_error_string(transformer.as_ptr())
        ));
    }

    // Validate that the transformed candidate's header and subsampling are
    // readable by TurboJPEG before overwriting `jpg_vec`; if not, fall back to
    // orienting the preserved original pixels.
    let transformed_len = checked_tj_buffer_len(&dst_buf, dst_size)?;
    let decomp = encoder.decompressor_handle()?;
    let mut tw = 0i32;
    let mut th = 0i32;
    let mut tsubsamp = 0i32;
    let mut tcs = 0i32;
    let hdr_rc = unsafe {
        tjDecompressHeader3(
            decomp,
            dst_buf.data,
            to_turbojpeg_size(transformed_len)?,
            &mut tw,
            &mut th,
            &mut tsubsamp,
            &mut tcs,
        )
    };
    if hdr_rc != 0
        || (tcs != TJCS_YCBCR && tcs != TJCS_GRAY)
        || tw < MIN_COVER_IMAGE_DIMENSION
        || th < MIN_COVER_IMAGE_DIMENSION
    {
        return Ok(Some(pixel_fallback(jpg_vec, encoder)?));
    }

    let transformed = unsafe { std::slice::from_raw_parts(dst_buf.data, transformed_len) };
    jpg_vec.clear();
    jpg_vec.extend_from_slice(transformed);
    Ok(None)
}

// ─── Resize helper ───────────────────────────────────────────────────────────

fn resize_image_to_encoder_buffer(
    source: &DecodedImage,
    target_size: ImageSize,
    resize_scratch: &mut Vec<u8>,
    encoder: &mut JpegEncoder,
    quality: i32,
    candidate: &EncodeCandidate,
) -> Result<usize, String> {
    validate_jpeg_quality(quality)?;
    let new_width = target_size.width;
    let new_height = target_size.height;

    print_encode_progress(
        encoder,
        "Resize",
        candidate,
        quality,
        new_width,
        new_height,
    );

    encoder.charge(
        checked_pixel_count(source.size.width, source.size.height)?
            + checked_pixel_count(new_width, new_height)?,
    )?;
    encoder.stats.resizes += 1;
    let buf_size = checked_pixel_buffer_size(new_width, new_height)?;
    resize_scratch.clear();
    if resize_scratch.capacity() < buf_size {
        resize_scratch.reserve(buf_size);
    }

    let arena = encoder.resize_arena.get_or_init();
    let ok = unsafe {
        jpws_stbir_resize_uint8_srgb_rgb_with_arena(
            arena,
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

    // SAFETY: stbir wrote all `new_width * new_height * 3` bytes.
    unsafe { resize_scratch.set_len(buf_size) };

    compress_pixels_to_encoder_buffer(
        resize_scratch,
        ImageSize {
            width: new_width,
            height: new_height,
        },
        encoder,
        quality,
        candidate,
    )
}

// ─── Candidate screening & compatibility ladders ─────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CandidateStatus {
    Reject,
    FallbackSaved,
    AcceptClean,
}

#[derive(Default)]
struct CandidateRejectionFlags {
    over_size_limit: bool,
    comment_block_close: bool,
    tail_unsuitable: bool,
    tail_decode_fatal: bool,
}

impl CandidateRejectionFlags {
    fn format_summary(&self) -> String {
        let mut reasons: Vec<&'static str> = Vec::new();
        if self.over_size_limit {
            reasons.push("exceeded output size limit");
        }
        if self.comment_block_close {
            reasons.push("contained \"#>\" sequence");
        }
        if self.tail_unsuitable {
            reasons.push("final scan unsuitable for tail patch");
        }
        if self.tail_decode_fatal {
            reasons.push("fatal JPEG decode error after tail patch");
        }
        if reasons.is_empty() {
            "no valid candidates were produced".to_string()
        } else {
            reasons.join(", ")
        }
    }
}

struct FallbackCandidate {
    bytes: Vec<u8>,
    size: ImageSize,
}

struct CandidateSearchState {
    tail_option: Option<OptionFlag>,
    fallback: Option<FallbackCandidate>,
    rejections: CandidateRejectionFlags,
}

impl CandidateSearchState {
    fn new(tail_option: Option<OptionFlag>) -> Self {
        Self {
            tail_option,
            fallback: None,
            rejections: CandidateRejectionFlags::default(),
        }
    }
}

struct FallbackLookahead {
    limit: i32,
    remaining: i32,
}

impl FallbackLookahead {
    fn new(limit: i32, already_have_fallback: bool) -> Self {
        Self {
            limit,
            remaining: if already_have_fallback { limit } else { -1 },
        }
    }

    fn advance(&mut self, status: CandidateStatus) -> bool {
        if status == CandidateStatus::FallbackSaved && self.remaining < 0 {
            self.remaining = self.limit;
            return false;
        }
        if self.remaining > 0 {
            self.remaining -= 1;
            return self.remaining == 0;
        }
        false
    }
}

fn commit_fallback_candidate(
    image: &mut Vec<u8>,
    encoder: &mut JpegEncoder,
    fallback: FallbackCandidate,
) {
    encoder.stats.final_width = fallback.size.width;
    encoder.stats.final_height = fallback.size.height;
    *image = fallback.bytes;
}

fn evaluate_candidate_in_place(
    candidate_jpg: &mut [u8],
    candidate_size: ImageSize,
    encoder: &mut JpegEncoder,
    state: &mut CandidateSearchState,
) -> Result<CandidateStatus, String> {
    let eval_pos = encoder.candidates_evaluated;
    encoder.candidates_evaluated += 1;

    if candidate_jpg.len() > encoder.max_encoded_size {
        state.rejections.over_size_limit = true;
        return Ok(CandidateStatus::Reject);
    }
    if contains_comment_block_close(candidate_jpg) {
        state.rejections.comment_block_close = true;
        return Ok(CandidateStatus::Reject);
    }

    let Some(option) = state.tail_option else {
        encoder.stats.final_width = candidate_size.width;
        encoder.stats.final_height = candidate_size.height;
        return Ok(CandidateStatus::AcceptClean);
    };

    let tail_bytes = tail_bytes_for_option(option);
    if !tail_patch_fits(candidate_jpg, tail_bytes.len()) {
        state.rejections.tail_unsuitable = true;
        return Ok(CandidateStatus::Reject);
    }

    encoder.charge(checked_pixel_count(candidate_size.width, candidate_size.height)?)?;
    encoder.stats.inspections += 1;

    const EOI_SIZE: usize = 2;
    let patch_offset = candidate_jpg.len() - EOI_SIZE - tail_bytes.len();
    let mut saved = [0u8; 10];
    saved.copy_from_slice(&candidate_jpg[patch_offset..patch_offset + tail_bytes.len()]);
    candidate_jpg[patch_offset..patch_offset + tail_bytes.len()].copy_from_slice(tail_bytes);
    let warnings = inspect_jpeg_warnings(candidate_jpg);
    candidate_jpg[patch_offset..patch_offset + tail_bytes.len()].copy_from_slice(&saved);

    if warnings.is_fatal() {
        state.rejections.tail_decode_fatal = true;
        return Ok(CandidateStatus::Reject);
    }
    if !warnings.has_unsafe_tail_warning() {
        encoder.stats.final_width = candidate_size.width;
        encoder.stats.final_height = candidate_size.height;
        return Ok(CandidateStatus::AcceptClean);
    }
    if state.fallback.is_none() {
        if encoder.stats.first_fallback_pos.is_none() {
            encoder.stats.first_fallback_pos = Some(eval_pos);
        }
        state.fallback = Some(FallbackCandidate {
            bytes: candidate_jpg.to_vec(),
            size: candidate_size,
        });
    }
    Ok(CandidateStatus::FallbackSaved)
}

fn evaluate_encoder_buffer(
    encoder: &mut JpegEncoder,
    jpeg_size: usize,
    candidate_size: ImageSize,
    accepted_out: &mut Vec<u8>,
    state: &mut CandidateSearchState,
) -> Result<CandidateStatus, String> {
    let max_encoded_size = encoder.max_encoded_size;
    if jpeg_size > max_encoded_size {
        encoder.candidates_evaluated += 1;
        state.rejections.over_size_limit = true;
        return Ok(CandidateStatus::Reject);
    }

    // Check fast canonical JFIF path directly inside encoder.buffer without copying.
    let needs_clean = {
        let slice = unsafe { std::slice::from_raw_parts(encoder.buffer.data, jpeg_size) };
        if contains_comment_block_close(slice) {
            encoder.candidates_evaluated += 1;
            state.rejections.comment_block_close = true;
            return Ok(CandidateStatus::Reject);
        }
        slice.len() < CLEAN_JFIF_SIG.len() || slice[..CLEAN_JFIF_SIG.len()] != CLEAN_JFIF_SIG
    };

    if needs_clean {
        let mut cleaned =
            unsafe { std::slice::from_raw_parts(encoder.buffer.data, jpeg_size) }.to_vec();
        let decomp = encoder.decompressor_handle()?;
        replace_leading_metadata_with_clean_jfif(&mut cleaned, decomp)?;
        let status = evaluate_candidate_in_place(&mut cleaned, candidate_size, encoder, state)?;
        if status == CandidateStatus::AcceptClean {
            *accepted_out = cleaned;
        }
        return Ok(status);
    }

    let buf_ptr = encoder.buffer.data;
    // SAFETY: `encoder.buffer.data` is owned exclusively by `encoder` and is
    // not reallocated or touched by `evaluate_candidate_in_place` (which only
    // updates counters/budget and inspects bytes in place).
    let slice = unsafe { std::slice::from_raw_parts_mut(buf_ptr, jpeg_size) };
    let status = evaluate_candidate_in_place(slice, candidate_size, encoder, state)?;
    if status == CandidateStatus::AcceptClean {
        accepted_out.clear();
        accepted_out.extend_from_slice(slice);
    }
    Ok(status)
}

fn recompress_same_dimensions_until_comment_block_free(
    image: &mut Vec<u8>,
    source: &DecodedImage,
    encoder: &mut JpegEncoder,
    state: &mut CandidateSearchState,
    start_quality: i32,
) -> Result<bool, String> {
    let mut lookahead =
        FallbackLookahead::new(MAX_WARNING_FREE_RECOMPRESS_LOOKAHEAD, state.fallback.is_some());

    let mut quality = start_quality;
    while quality >= MIN_SAME_DIMENSION_QUALITY {
        let mut last_encoded_size = 0usize;
        for candidate in encode_candidates(quality) {
            print_encode_progress(
                encoder,
                "Recompress",
                candidate,
                quality,
                source.size.width,
                source.size.height,
            );
            let encoded_size = compress_pixels_to_encoder_buffer(
                &source.pixels,
                source.size,
                encoder,
                quality,
                candidate,
            )?;
            last_encoded_size = encoded_size;
            let status =
                evaluate_encoder_buffer(encoder, encoded_size, source.size, image, state)?;
            if status == CandidateStatus::AcceptClean {
                return Ok(true);
            }
            if lookahead.advance(status)
                && let Some(fallback) = state.fallback.take()
            {
                commit_fallback_candidate(image, encoder, fallback);
                return Ok(true);
            }
            if should_skip_alternate_dct(last_encoded_size, encoder.max_encoded_size) {
                break;
            }
        }
        quality -= quality_step_for_encoded_size(
            last_encoded_size,
            encoder.max_encoded_size,
            quality,
        );
    }
    Ok(false)
}

fn resize_quality_for_attempt(attempt: i32) -> i32 {
    (START_QUALITY - ((attempt - 1) / 15) * 2).clamp(MIN_JPEG_QUALITY, MAX_JPEG_QUALITY)
}

fn resize_until_comment_block_free(
    image: &mut Vec<u8>,
    source: &DecodedImage,
    encoder: &mut JpegEncoder,
    state: &mut CandidateSearchState,
) -> Result<bool, String> {
    let max_attempts = max_resize_attempts_for_source(source.size);
    let mut resize_scratch = Vec::new();
    let mut lookahead = FallbackLookahead::new(MAX_WARNING_FREE_RESIZE_LOOKAHEAD, false);

    let mut attempt = 1;
    while attempt <= max_attempts {
        let decrease_dims = decrease_dims_for_resize_attempt(source.size, attempt);
        let target_size = resized_image_size(source.size, decrease_dims).ok_or_else(|| {
            "Image Compatibility Error: Unable to remove close-comment block sequences within the output size limit without shrinking below the 400px minimum."
                .to_string()
        })?;
        let quality = resize_quality_for_attempt(attempt);
        let candidates = encode_candidates(quality);
        let candidate = &candidates[(attempt as usize - 1) % candidates.len()];

        let encoded_size = resize_image_to_encoder_buffer(
            source,
            target_size,
            &mut resize_scratch,
            encoder,
            quality,
            candidate,
        )?;

        let status = evaluate_encoder_buffer(encoder, encoded_size, target_size, image, state)?;
        if status == CandidateStatus::AcceptClean {
            return Ok(true);
        }
        if lookahead.advance(status)
            && let Some(fallback) = state.fallback.take()
        {
            commit_fallback_candidate(image, encoder, fallback);
            return Ok(true);
        }

        attempt += resize_attempt_step_for_encoded_size(
            encoded_size,
            encoder.max_encoded_size,
            attempt,
            max_attempts,
            state.fallback.is_some(),
        );
    }

    if let Some(fallback) = state.fallback.take() {
        commit_fallback_candidate(image, encoder, fallback);
        return Ok(true);
    }

    Ok(false)
}

// ─── Public API ───────────────────────────────────────────────────────────────

/// Strips metadata, applies EXIF orientation, and iteratively recompresses or
/// resizes to eliminate comment-block close sequences "#>" while satisfying
/// `max_encoded_size` and optional tail-patch validation.
/// Mirrors C++ `ensureImageCompatible`.
pub fn ensure_image_compatible(
    image_file_vec: &mut Vec<u8>,
    max_encoded_size: usize,
    tail_option: Option<OptionFlag>,
) -> Result<(), String> {
    ensure_image_compatible_with_stats(image_file_vec, max_encoded_size, tail_option, None)
}

pub fn ensure_image_compatible_with_stats(
    image_file_vec: &mut Vec<u8>,
    max_encoded_size: usize,
    tail_option: Option<OptionFlag>,
    mut stats_out: Option<&mut JpegPipelineStats>,
) -> Result<(), String> {
    if image_file_vec.len() < MIN_PROCESSABLE_JPEG_SIZE {
        return Err("Image File Error: Image too small to process.".to_string());
    }

    let env_limit = std::env::var("JPWS_MAX_PIXEL_WORK").ok();
    let remaining_pixel_work = pixel_work_limit(env_limit.as_deref())?;
    let mut encoder = JpegEncoder::new(max_encoded_size, remaining_pixel_work);

    let result = ensure_image_compatible_inner(image_file_vec, &mut encoder, tail_option);
    flush_pending_progress(&mut encoder);
    if let Some(out) = stats_out.as_deref_mut() {
        *out = encoder.stats;
    }
    result
}

fn ensure_image_compatible_inner(
    image_file_vec: &mut Vec<u8>,
    encoder: &mut JpegEncoder,
    tail_option: Option<OptionFlag>,
) -> Result<(), String> {
    let decomp = encoder.decompressor_handle()?;
    let (initial_size, initial_subsamp) =
        read_jpeg_size_subsamp(decomp, image_file_vec, "Image Error")?;
    let initial_header = JpegHeaderInfo {
        size: initial_size,
        subsamp: initial_subsamp,
    };

    println!("\nChecking cover image for comment-block close sequences \"#>\" (0x23, 0x3E).\n");
    println!(
        "Image will be progressively recompressed first; dimensions will only be reduced if needed.\n"
    );

    let xop = exif_orientation(image_file_vec)
        .map(get_transform_op)
        .unwrap_or(TJXOP_NONE);
    let oriented_size = if is_axis_swapping_transform(xop) {
        ImageSize {
            width: initial_size.height,
            height: initial_size.width,
        }
    } else {
        initial_size
    };
    let scan_bytes = compressed_scan_byte_count(image_file_vec);

    let mut search_state = CandidateSearchState::new(tail_option);
    let mut recompress_start_quality = START_QUALITY;

    let source = if scan_bytes >= SKIP_LOSSLESS_SCAN_BYTES {
        // Performance heuristic: when entropy-coded scan data reaches 1 MiB,
        // skip the initial lossless progressive tjTransform and decode the
        // original cover once for direct lossy progressive recompression.
        let mut decoded = decode_jpeg(image_file_vec, encoder, initial_size)?;
        if xop != TJXOP_NONE {
            encoder.charge(checked_pixel_count(decoded.size.width, decoded.size.height)?)?;
            decoded = orient_pixels(decoded, xop)?;
        }
        decoded
    } else {
        let oriented_source = optimize_image(image_file_vec, encoder, initial_header, xop)?;
        let decomp = encoder.decompressor_handle()?;
        replace_leading_metadata_with_clean_jfif(image_file_vec, decomp)?;

        if evaluate_candidate_in_place(image_file_vec, oriented_size, encoder, &mut search_state)?
            == CandidateStatus::AcceptClean
        {
            return Ok(());
        }

        match oriented_source {
            Some(oriented) => {
                // optimize_image already encoded and evaluated the START_QUALITY
                // accurate-DCT candidate (the sole candidate at START_QUALITY).
                recompress_start_quality = START_QUALITY
                    - quality_step_for_encoded_size(
                        image_file_vec.len(),
                        encoder.max_encoded_size,
                        START_QUALITY,
                    );
                oriented
            }
            None => decode_jpeg(image_file_vec, encoder, oriented_size)?,
        }
    };

    if recompress_same_dimensions_until_comment_block_free(
        image_file_vec,
        &source,
        encoder,
        &mut search_state,
        recompress_start_quality,
    )? {
        return Ok(());
    }

    if let Some(fallback) = search_state.fallback.take() {
        commit_fallback_candidate(image_file_vec, encoder, fallback);
        return Ok(());
    }

    if resize_until_comment_block_free(image_file_vec, &source, encoder, &mut search_state)? {
        return Ok(());
    }

    eprintln!(
        "\n\nImage Compatibility Error:\n\nNo cover candidate passed all compatibility checks ({}).",
        search_state.rejections.format_summary()
    );
    Err(
        "Try another image or use an editor such as GIMP to manually reduce (scale) image dimensions."
            .to_string(),
    )
}

pub fn ensure_image_compatible_default(image_file_vec: &mut Vec<u8>) -> Result<(), String> {
    ensure_image_compatible(image_file_vec, MAX_IMAGE_FILE_SIZE, None)
}

// ─── Tests ───────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_jpeg_auto(jpg: &[u8], encoder: &mut JpegEncoder) -> Result<DecodedImage, String> {
        let handle = encoder.decompressor_handle()?;
        let size = read_jpeg_size(handle, jpg, "tjDecompressHeader3")?;
        decode_jpeg(jpg, encoder, size)
    }

    fn optimize_image_auto(
        jpg_vec: &mut Vec<u8>,
        encoder: &mut JpegEncoder,
    ) -> Result<Option<DecodedImage>, String> {
        let decomp = encoder.decompressor_handle()?;
        let (size, subsamp) = read_jpeg_size_subsamp(decomp, jpg_vec, "Image Error")?;
        let xop = exif_orientation(jpg_vec)
            .map(get_transform_op)
            .unwrap_or(TJXOP_NONE);
        optimize_image(jpg_vec, encoder, JpegHeaderInfo { size, subsamp }, xop)
    }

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
        assert!(!contains_comment_block_close(&[0x23, 0x00, 0x3E]));
        assert!(!contains_comment_block_close(&[0x00, 0x3E, 0x23]));
    }

    #[test]
    fn segment_walker_finds_dqt_and_stops_on_sos_eoi_and_stray_soi() {
        let mut jpg = vec![0xFF_u8, 0xD8];
        jpg.extend_from_slice(&[0xFF, 0xE0, 0x00, 0x08]);
        jpg.extend_from_slice(&[0x4A, 0x46, 0x49, 0x46, 0x00, 0x01]);
        jpg.extend_from_slice(&[0xFF, 0xDB, 0x00, 0x06, 0x01, 0x02, 0x03, 0x04]);
        jpg.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x04, 0xAA, 0xBB]);

        let dqt = find_jpeg_header_segment(&jpg, |s| s.marker == JPEG_MARKER_DQT);
        assert!(dqt.is_some());
        assert_eq!(dqt.unwrap().payload_size, 4);
        assert!(find_jpeg_header_segment(&jpg, |s| s.marker == 0xFE).is_none());

        let eoi_before_dqt = [0xFF, 0xD8, 0xFF, 0xD9, 0xFF, 0xDB, 0x00, 0x04, 0x00, 0x00];
        assert!(find_jpeg_header_segment(&eoi_before_dqt, |s| s.marker == JPEG_MARKER_DQT).is_none());

        let stray_soi = [0xFF, 0xD8, 0xFF, 0xD8, 0xFF, 0xDB, 0x00, 0x04, 0x00, 0x00];
        assert!(find_jpeg_header_segment(&stray_soi, |s| s.marker == JPEG_MARKER_DQT).is_none());
    }

    #[test]
    fn tail_patch_fits_respects_scan_boundaries_and_stuffing() {
        let mut scan = vec![
            0xFF, 0xD8, 0xFF, 0xE1, 0x00, 0x06, 0xFF, 0xDA, 0xFF, 0xD9, 0xFF, 0xDA, 0x00, 0x02,
        ];
        scan.extend_from_slice(&[0x11; 10]);
        scan.extend_from_slice(&[0xFF, 0xD9]);
        assert!(tail_patch_fits(&scan, 10));
        assert!(!tail_patch_fits(&scan, 11));

        let mut stuffed = scan.clone();
        stuffed[14] = 0xFF;
        stuffed[15] = 0x00;
        assert!(tail_patch_fits(&stuffed, 10));
        assert!(!tail_patch_fits(&stuffed, 9));

        let mut restart = scan.clone();
        restart[14] = 0xFF;
        restart[15] = 0xD0;
        assert!(!tail_patch_fits(&restart, 10));
        assert!(tail_patch_fits(&restart, 8));
    }

    #[test]
    fn orient_pixels_in_place_and_tiled_match_reference_on_non_tile_aligned_grid() {
        let w = 73i32;
        let h = 47i32;
        let mut src_pixels = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                src_pixels.push((x & 0xFF) as u8);
                src_pixels.push((y & 0xFF) as u8);
                src_pixels.push(((x * 3 + y * 5) & 0xFF) as u8);
            }
        }
        for orientation in 1u16..=8 {
            let op = get_transform_op(orientation);
            let out = orient_pixels(
                DecodedImage {
                    size: ImageSize { width: w, height: h },
                    pixels: src_pixels.clone(),
                },
                op,
            )
            .unwrap();
            let swap_axes = orientation >= 5;
            let flip_x = matches!(orientation, 2 | 3 | 6 | 7);
            let flip_y = matches!(orientation, 3 | 4 | 7 | 8);
            assert_eq!(out.size.width, if swap_axes { h } else { w });
            assert_eq!(out.size.height, if swap_axes { w } else { h });
            for y in 0..h {
                for x in 0..w {
                    let u = if swap_axes { y } else { x };
                    let v = if swap_axes { x } else { y };
                    let tx = if flip_x { out.size.width - 1 - u } else { u };
                    let ty = if flip_y { out.size.height - 1 - v } else { v };
                    let so = ((y * w + x) * 3) as usize;
                    let to = ((ty * out.size.width + tx) * 3) as usize;
                    assert_eq!(&out.pixels[to..to + 3], &src_pixels[so..so + 3]);
                }
            }
        }
    }

    #[test]
    fn in_place_clean_jfif_handles_exact_shrink_and_grow() {
        let mut enc = JpegEncoder::new(MAX_IMAGE_FILE_SIZE, None);
        let pixels = vec![128u8; 400 * 400 * 3];
        let mut base = Vec::new();
        compress_pixels_to_jpeg(
            &mut base,
            &pixels,
            ImageSize { width: 400, height: 400 },
            &mut enc,
            90,
            &encode_candidates(90)[0],
        )
        .unwrap();
        let dqt = find_required_dqt_offset(&base).unwrap();
        assert_eq!(dqt, CLEAN_JFIF_SIG.len());

        let decomp = enc.decompressor_handle().unwrap();
        // dqt == 20 (already clean fast path)
        let mut exact = base.clone();
        replace_leading_metadata_with_clean_jfif(&mut exact, decomp).unwrap();
        assert_eq!(exact, base);

        // dqt > 20 (shrink in-place)
        let mut padded = base.clone();
        padded.splice(2..2, [0xFF, 0xE1, 0x00, 0x0A, 1, 2, 3, 4, 5, 6, 7, 8]);
        replace_leading_metadata_with_clean_jfif(&mut padded, decomp).unwrap();
        assert_eq!(padded, base);

        // dqt < 20 (grow in-place from dqt == 2)
        let mut bare = Vec::new();
        bare.extend_from_slice(&[0xFF, 0xD8]);
        bare.extend_from_slice(&base[dqt..]);
        replace_leading_metadata_with_clean_jfif(&mut bare, decomp).unwrap();
        assert_eq!(bare, base);
    }

    #[test]
    fn adaptive_stepping_clamps_to_bounds() {
        assert!(!should_skip_alternate_dct(300_000, MAX_IMAGE_FILE_SIZE));
        assert!(should_skip_alternate_dct(900_000, MAX_IMAGE_FILE_SIZE));
        assert!(should_skip_alternate_dct(1_100, 1_000));

        assert_eq!(quality_step_for_encoded_size(300_000, MAX_IMAGE_FILE_SIZE, 95), 1);
        assert_eq!(quality_step_for_encoded_size(900_000, MAX_IMAGE_FILE_SIZE, 95), 3);
        assert_eq!(quality_step_for_encoded_size(2_000_000, MAX_IMAGE_FILE_SIZE, 95), 6);
        assert_eq!(quality_step_for_encoded_size(2_000_000, MAX_IMAGE_FILE_SIZE, 78), 3);

        assert_eq!(resize_attempt_step_for_encoded_size(300_000, MAX_IMAGE_FILE_SIZE, 1, 300, false), 1);
        assert_eq!(resize_attempt_step_for_encoded_size(600_000, MAX_IMAGE_FILE_SIZE, 1, 300, false), 4);
        assert_eq!(resize_attempt_step_for_encoded_size(900_000, MAX_IMAGE_FILE_SIZE, 1, 300, false), 10);
        assert_eq!(resize_attempt_step_for_encoded_size(2_000_000, MAX_IMAGE_FILE_SIZE, 1, 300, false), 24);
        assert_eq!(resize_attempt_step_for_encoded_size(2_000_000, MAX_IMAGE_FILE_SIZE, 290, 300, false), 10);
        assert_eq!(resize_attempt_step_for_encoded_size(2_000_000, MAX_IMAGE_FILE_SIZE, 1, 300, true), 1);
    }

    #[test]
    fn resize_step_scaling_spans_high_res_to_floor() {
        assert_eq!(max_resize_attempts_for_source(ImageSize { width: 400, height: 410 }), 0);
        assert_eq!(max_resize_attempts_for_source(ImageSize { width: 512, height: 512 }), 112);
        assert_eq!(
            decrease_dims_for_resize_attempt(ImageSize { width: 512, height: 512 }, 112),
            112
        );

        let big = ImageSize { width: 4000, height: 3000 };
        assert_eq!(max_resize_attempts_for_source(big), MAX_RESIZE_ATTEMPTS);
        assert_eq!(decrease_dims_for_resize_attempt(big, 1), 1);
        assert_eq!(decrease_dims_for_resize_attempt(big, MAX_RESIZE_ATTEMPTS), 2600);
        let mut prev = 0;
        for attempt in 1..=MAX_RESIZE_ATTEMPTS {
            let cur = decrease_dims_for_resize_attempt(big, attempt);
            assert!(cur > prev, "non-monotonic at attempt={attempt}: {cur} <= {prev}");
            prev = cur;
        }
    }

    #[test]
    fn pixel_work_limit_parsing() {
        assert_eq!(pixel_work_limit(None).unwrap(), Some(DEFAULT_MAX_PIXEL_WORK));
        assert_eq!(pixel_work_limit(Some("0")).unwrap(), None);
        assert_eq!(pixel_work_limit(Some("250000000")).unwrap(), Some(250_000_000));
        for bad in ["", "-1", "+1", "1x", " 1", "184467440737095516160"] {
            assert!(pixel_work_limit(Some(bad)).is_err(), "accepted {bad:?}");
        }
    }

    #[test]
    fn truncated_high_dim_cover_aborts_on_warning() {
        let mut enc = JpegEncoder::new(MAX_IMAGE_FILE_SIZE, None);
        let pixels = vec![128u8; 400 * 400 * 3];
        let mut truncated = Vec::new();
        compress_pixels_to_jpeg(
            &mut truncated,
            &pixels,
            ImageSize { width: 400, height: 400 },
            &mut enc,
            90,
            &encode_candidates(90)[0],
        )
        .unwrap();
        let sof = find_jpeg_header_segment(&truncated, |s| s.marker == 0xC0 || s.marker == 0xC2)
            .expect("SOF marker");
        truncated[sof.payload_offset + 1..sof.payload_offset + 3]
            .copy_from_slice(&2000u16.to_be_bytes());
        truncated[sof.payload_offset + 3..sof.payload_offset + 5]
            .copy_from_slice(&2000u16.to_be_bytes());

        assert!(decode_jpeg_auto(&truncated, &mut enc).is_err());
        let mut xform_copy = truncated;
        assert!(optimize_image_auto(&mut xform_copy, &mut enc).is_err());
    }

    fn build_exif_jpeg(orientation: u16) -> Vec<u8> {
        let mut tiff: Vec<u8> = vec![b'I', b'I', 0x2A, 0x00, 0x08, 0x00, 0x00, 0x00];
        tiff.extend_from_slice(&[0x01, 0x00]);
        tiff.extend_from_slice(&0x0112u16.to_le_bytes());
        tiff.extend_from_slice(&3u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&orientation.to_le_bytes());
        tiff.extend_from_slice(&[0x00, 0x00]);
        tiff.extend_from_slice(&[0x00, 0x00, 0x00, 0x00]);

        let exif_payload_len = 6 + tiff.len();
        let segment_length = (exif_payload_len + 2) as u16;

        let mut jpg = vec![0xFF_u8, 0xD8, 0xFF, 0xE1];
        jpg.extend_from_slice(&segment_length.to_be_bytes());
        jpg.extend_from_slice(b"Exif\x00\x00");
        jpg.extend_from_slice(&tiff);
        jpg.extend_from_slice(&[0xFF, 0xDB, 0x00, 0x04, 0x00, 0x00]);
        jpg.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x04, 0x00, 0x00]);
        jpg
    }

    #[test]
    fn exif_orientation_little_endian() {
        let jpg = build_exif_jpeg(6);
        assert_eq!(exif_orientation(&jpg), Some(6));
    }

    #[test]
    fn exif_orientation_no_exif() {
        let jpg = vec![0xFF_u8, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00];
        assert_eq!(exif_orientation(&jpg), None);
    }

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

    #[test]
    fn rejects_small_dimensions() {
        let err = validate_image_dimensions(399, 500).unwrap_err();
        assert!(err.starts_with("Image Error: Dimensions are too small."));
        assert!(err.contains("400px"));
    }

    #[test]
    fn rejects_large_dimensions() {
        let err = validate_image_dimensions(8193, 500).unwrap_err();
        assert!(err.contains("8192px"));
    }

    #[test]
    fn decode_header_of_real_jpeg() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/pwsh_scripts/G9RVg_rWEAAZXrk.jpeg"
        );
        let jpg = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("skipping: cannot read {path}: {e}");
                return;
            }
        };
        let decompressor = TjHandle::new_decompressor().expect("tjInitDecompress");
        let size =
            read_jpeg_size(decompressor.as_ptr(), &jpg, "tjDecompressHeader3").expect("header read");
        assert_eq!(size.width, 870);
        assert_eq!(size.height, 648);
    }

    fn make_exif_app1_segment(orientation: u16) -> Vec<u8> {
        let mut seg = vec![
            0xFF, 0xE1, 0x00, 0x22, b'E', b'x', b'i', b'f', 0, 0,
            b'I', b'I', 0x2A, 0, 8, 0, 0, 0, 1, 0,
            0x12, 1, 3, 0, 1, 0, 0, 0,
        ];
        seg.extend_from_slice(&orientation.to_le_bytes());
        seg.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
        seg
    }

    #[test]
    fn all_exif_orientations_across_subsamplings() {
        let mut seed_enc = JpegEncoder::new(MAX_IMAGE_FILE_SIZE, None);
        for subsamp in [
            TJSAMP_444,
            TJSAMP_422,
            TJSAMP_420,
            TJSAMP_440,
            TJSAMP_411,
            TJSAMP_GRAY,
        ] {
            for (w, h) in [(512, 512), (510, 511)] {
                let mut pixels = vec![0u8; (w * h * 3) as usize];
                for y in 0..h {
                    for x in 0..w {
                        let v = (20 + x * 100 / w + y * 80 / h) as u8;
                        let off = ((y * w + x) * 3) as usize;
                        pixels[off] = v;
                        pixels[off + 1] = v;
                        pixels[off + 2] = v;
                    }
                }
                let mut base_jpg = Vec::new();
                let cand = EncodeCandidate {
                    subsamp,
                    flags: TJFLAG_PROGRESSIVE,
                    chroma: "test",
                    mode: "Test",
                };
                compress_pixels_to_jpeg(
                    &mut base_jpg,
                    &pixels,
                    ImageSize { width: w, height: h },
                    &mut seed_enc,
                    92,
                    &cand,
                )
                .unwrap();

                for orientation in 1u16..=8 {
                    let mut jpg = base_jpg.clone();
                    let exif = make_exif_app1_segment(orientation);
                    jpg.splice(2..2, exif);

                    ensure_image_compatible(&mut jpg, MAX_IMAGE_FILE_SIZE, Some(OptionFlag::None))
                        .unwrap_or_else(|e| {
                            panic!("subsamp={subsamp} {w}x{h} orient={orientation} failed: {e}")
                        });
                    assert!(exif_orientation(&jpg).is_none());
                    assert!(!contains_comment_block_close(&jpg));
                    assert!(tail_patch_fits(&jpg, 10));
                    let decoded = decode_jpeg_auto(&jpg, &mut seed_enc).unwrap();
                    let (ew, eh) = if orientation >= 5 { (h, w) } else { (w, h) };
                    assert_eq!(decoded.size.width, ew);
                    assert_eq!(decoded.size.height, eh);
                    assert!(!crate::jpeg_warning_check::inspect_jpeg_full_decode(&jpg).is_fatal());
                }
            }
        }
    }

    #[test]
    fn no_duplicate_q97_encoding_on_pixel_fallback() {
        let (w, h) = (510i32, 511i32);
        let pixels_per_op = (w * h) as usize;
        let mut pixels = vec![0u8; pixels_per_op * 3];
        let mut state: u32 = 0xCAFEBABE;
        for b in &mut pixels {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            *b = (state >> 24) as u8;
        }
        let mut seed_enc = JpegEncoder::new(MAX_IMAGE_FILE_SIZE, None);
        let mut base_jpg = Vec::new();
        compress_pixels_to_jpeg(
            &mut base_jpg,
            &pixels,
            ImageSize { width: w, height: h },
            &mut seed_enc,
            95,
            &EncodeCandidate {
                subsamp: TJSAMP_420,
                flags: TJFLAG_PROGRESSIVE,
                chroma: "4:2:0",
                mode: "Test",
            },
        )
        .unwrap();
        base_jpg.splice(2..2, make_exif_app1_segment(6));

        let mut probe = base_jpg.clone();
        let oriented = optimize_image_auto(&mut probe, &mut seed_enc)
            .unwrap()
            .expect("pixel fallback expected for 510x511 EXIF 6");
        let q97_size = probe.len();

        let mut q96_probe = Vec::new();
        compress_pixels_to_jpeg(
            &mut q96_probe,
            &oriented.pixels,
            oriented.size,
            &mut seed_enc,
            96,
            &encode_candidates(96)[0],
        )
        .unwrap();
        assert!(q96_probe.len() < q97_size);

        if !contains_comment_block_close(&q96_probe) {
            let mut enc = JpegEncoder::new(q96_probe.len(), Some(4 * pixels_per_op));
            let mut run = base_jpg;
            let decomp = enc.decompressor_handle().unwrap();
            let (sz, subsamp) = read_jpeg_size_subsamp(decomp, &run, "Image Error").unwrap();
            let xop = exif_orientation(&run).map(get_transform_op).unwrap_or(TJXOP_NONE);
            let oriented_src = optimize_image(
                &mut run,
                &mut enc,
                JpegHeaderInfo { size: sz, subsamp },
                xop,
            )
            .unwrap()
            .unwrap();
            let start_q = START_QUALITY - quality_step_for_encoded_size(run.len(), enc.max_encoded_size, START_QUALITY);
            let mut search_state = CandidateSearchState::new(None);
            assert!(
                recompress_same_dimensions_until_comment_block_free(
                    &mut run,
                    &oriented_src,
                    &mut enc,
                    &mut search_state,
                    start_q,
                )
                .unwrap()
            );
            assert_eq!(enc.remaining_pixel_work, Some(0));
            assert_eq!(run, q96_probe);
        }
    }

    #[test]
    fn entropy_scan_count_ignores_trailing_bytes() {
        let mut enc = JpegEncoder::new(MAX_IMAGE_FILE_SIZE, None);
        let pixels = vec![128u8; 408 * 408 * 3];
        let mut jpg = Vec::new();
        compress_pixels_to_jpeg(
            &mut jpg,
            &pixels,
            ImageSize { width: 408, height: 408 },
            &mut enc,
            90,
            &encode_candidates(90)[0],
        )
        .unwrap();
        let base_count = compressed_scan_byte_count(&jpg);
        assert!(base_count > 0 && base_count < jpg.len());

        let mut with_trailer = jpg.clone();
        with_trailer.extend(std::iter::repeat_n(0x55u8, 2 * 1024 * 1024));
        assert_eq!(compressed_scan_byte_count(&with_trailer), base_count);
    }

    #[test]
    fn resize_quality_capacity_and_rejection_stats() {
        assert_eq!(resize_quality_for_attempt(1), 97);
        assert_eq!(resize_quality_for_attempt(15), 97);
        assert_eq!(resize_quality_for_attempt(16), 95);
        assert_eq!(resize_quality_for_attempt(30), 95);
        assert_eq!(resize_quality_for_attempt(31), 93);

        let mut buf = TjBuffer::null();
        buf.reserve(64).unwrap();
        assert_eq!(checked_tj_buffer_len(&buf, 64).unwrap(), 64);
        assert!(checked_tj_buffer_len(&buf, 65)
            .unwrap_err()
            .contains("buffer capacity"));

        let flags = CandidateRejectionFlags {
            over_size_limit: true,
            comment_block_close: false,
            tail_unsuitable: true,
            tail_decode_fatal: false,
        };
        let summary = flags.format_summary();
        assert!(summary.contains("output size limit"));
        assert!(summary.contains("tail patch"));
        assert!(!summary.contains("\"#>\"" ));
    }

    #[test]
    fn bounded_recompress_lookahead_and_inspection_budget() {
        let sz = ImageSize { width: 408, height: 408 };
        let pixels_count = (sz.width * sz.height) as usize;
        let mut pixels = vec![0u8; pixels_count * 3];
        for y in 0..sz.height {
            for x in 0..sz.width {
                let v = (20 + x * 100 / sz.width + y * 80 / sz.height) as u8;
                let off = ((y * sz.width + x) * 3) as usize;
                pixels[off] = v;
                pixels[off + 1] = v;
                pixels[off + 2] = v;
            }
        }
        let src = DecodedImage { size: sz, pixels };
        let mut seed_enc = JpegEncoder::new(MAX_IMAGE_FILE_SIZE, None);
        let mut jpg = Vec::new();
        compress_pixels_to_jpeg(
            &mut jpg,
            &src.pixels,
            src.size,
            &mut seed_enc,
            90,
            &encode_candidates(90)[0],
        )
        .unwrap();

        // Coefficient inspection during tail screening must charge W*H pixel work.
        let mut limited = JpegEncoder::new(MAX_IMAGE_FILE_SIZE, Some(pixels_count - 1));
        let mut state1 = CandidateSearchState::new(Some(OptionFlag::None));
        let mut copy = jpg.clone();
        let err = evaluate_candidate_in_place(&mut copy, sz, &mut limited, &mut state1)
            .unwrap_err();
        assert!(err.contains("budget exhausted"));
        assert_eq!(limited.stats.inspections, 0);

        let mut exact = JpegEncoder::new(MAX_IMAGE_FILE_SIZE, Some(pixels_count));
        let mut state2 = CandidateSearchState::new(Some(OptionFlag::None));
        let mut copy2 = jpg.clone();
        let _ = evaluate_candidate_in_place(&mut copy2, sz, &mut exact, &mut state2).unwrap();
        assert_eq!(exact.remaining_pixel_work, Some(0));
        assert_eq!(exact.stats.inspections, 1);

        // Bounded same-dimension lookahead stops after at most MAX_WARNING_FREE_RECOMPRESS_LOOKAHEAD encodes.
        let mut bounded = JpegEncoder::new(MAX_IMAGE_FILE_SIZE, None);
        let mut state3 = CandidateSearchState {
            tail_option: Some(OptionFlag::None),
            fallback: Some(FallbackCandidate {
                bytes: jpg.clone(),
                size: sz,
            }),
            rejections: CandidateRejectionFlags::default(),
        };
        let mut out = Vec::new();
        assert!(
            recompress_same_dimensions_until_comment_block_free(
                &mut out,
                &src,
                &mut bounded,
                &mut state3,
                START_QUALITY,
            )
            .unwrap()
        );
        assert!(bounded.stats.encodes <= MAX_WARNING_FREE_RECOMPRESS_LOOKAHEAD as usize);

        // ensure_image_compatible_with_stats populates pipeline stats.
        let mut cover = jpg;
        let mut stats = JpegPipelineStats::default();
        ensure_image_compatible_with_stats(
            &mut cover,
            MAX_IMAGE_FILE_SIZE,
            Some(OptionFlag::None),
            Some(&mut stats),
        )
        .unwrap();
        assert_eq!((stats.final_width, stats.final_height), (408, 408));
        assert!(stats.transforms + stats.encodes >= 1);
        assert!(stats.inspections >= 1);
    }

    #[test]
    fn raw_rgb_resizer_matches_v250_reference_digests() {
        fn fnv1a64(buf: &[u8]) -> u64 {
            let mut h: u64 = 14695981039346656037;
            for &b in buf {
                h ^= u64::from(b);
                h = h.wrapping_mul(1099511628211);
            }
            h
        }

        fn make_pattern(w: usize, h: usize, seed: u32) -> Vec<u8> {
            let mut buf = vec![0u8; w * h * 3];
            if seed == 1 {
                for y in 0..h {
                    for x in 0..w {
                        let idx = (y * w + x) * 3;
                        buf[idx] = if ((x ^ y) & 1) != 0 { 255 } else { 0 };
                        buf[idx + 1] = match (x + y) % 3 {
                            0 => 254,
                            1 => 1,
                            _ => 128,
                        };
                        buf[idx + 2] = ((x * 29 + y * 53) & 255) as u8;
                    }
                }
                return buf;
            }
            let mut s = seed;
            for b in &mut buf {
                s = s.wrapping_mul(1664525).wrapping_add(1013904223);
                *b = (s >> 24) as u8;
            }
            buf
        }

        const CASES: &[(&str, usize, usize, usize, usize, u32, u64, u64)] = &[
            ("tail_w1_extremes",            7,    5,    1,    3, 0x0001, 0xc5ffcf0e09268fe4, 0xc5ffcf0e09268fe4),
            ("tail_w2_extremes",            9,    7,    2,    5, 0x0001, 0x042519297abb5495, 0x042519297abb5495),
            ("tail_w3_extremes",           11,    9,    3,    7, 0x0001, 0x78a784d542a0760d, 0x78a784d542a0760d),
            ("tail_w5_extremes",           13,   11,    5,    7, 0x0001, 0xa7c35361b92fe795, 0xa7c35361b92fe795),
            ("tail_w7_extremes",           19,   13,    7,    9, 0x0001, 0x0e05b83d74daca1c, 0x0e05b83d74daca1c),
            ("tail_w17_extremes",          35,   19,   17,   13, 0x0001, 0xdb70932ca88c5cef, 0xdb70932ca88c5cef),
            ("tail_w21_extremes",          43,   23,   21,   17, 0x0001, 0xc8620db8a2e2fee2, 0xc8620db8a2e2fee2),
            ("period1_2to1",              128,   48,   64,   24, 0x0301, 0xb98df4a88f03a57c, 0xb98df4a88f03a57c),
            ("period1_3to1",              150,   45,   50,   15, 0x0302, 0xcc88b4712ee928c4, 0xcc88b4712ee928c4),
            ("period1_4to1",              200,   40,   50,   10, 0x0303, 0xf89d7f88dbe2f680, 0xf89d7f88dbe2f680),
            ("period1_5to1",              250,   50,   50,   10, 0x0304, 0x2318ce5cc253b3c5, 0x2318ce5cc253b3c5),
            ("rational_3to2_shared",      540,   24,  360,   16, 0x0305, 0x5ca514bc712d2a2c, 0x5ca514bc712d2a2c),
            ("rational_5to3_shared",      600,   25,  360,   15, 0x0306, 0xf24d689465013c39, 0xf24d689465013c39),
            ("coprime_193x127_to_131x89", 193,  127,  131,   89, 0x0401, 0xda66fb76448b719b, 0xda66fb76448b719b),
            ("jpws_1px_shrink_512_511",   512,   32,  511,   31, 0x0402, 0xe4b2b315d9668814, 0xe4b2b315d9668814),
            ("htaps_2_down",                2,    3,    1,    2, 0x0512, 0x7f1d01d31662fa0e, 0x7f1d01d31662fa0e),
            ("htaps_3_down",                3,    4,    2,    3, 0x0513, 0x5b5da2c52c05bb57, 0x5b5da2c52c05bb57),
            ("htaps_4_down",                4,    5,    3,    4, 0x0514, 0xfdfbcc07d536bc54, 0xfdfbcc07d536bc54),
            ("htaps_5",                    37,   11,   31,    9, 0x0515, 0x86470507af28258c, 0x86470507af28258c),
            ("htaps_6",                    45,   11,   31,    9, 0x0516, 0xdef1fc05fa3e6e7d, 0xdef1fc05fa3e6e7d),
            ("htaps_7",                    51,   11,   31,    9, 0x0517, 0xdd455b2ec88866e2, 0xdd455b2ec88866e2),
            ("htaps_8",                    61,   11,   31,    9, 0x0518, 0x6949cf705515685c, 0x6949cf705515685c),
            ("htaps_9",                    67,   11,   31,    9, 0x0519, 0xd1d4d1cf70bbdee8, 0xd1d4d1cf70bbdee8),
            ("htaps_10",                   75,   11,   31,    9, 0x051a, 0xfa9d80f8d0a21525, 0xfa9d80f8d0a21525),
            ("htaps_11",                   83,   11,   31,    9, 0x051b, 0xa9cd873f69e17729, 0xa9cd873f69e17729),
            ("htaps_12",                   91,   11,   31,    9, 0x051c, 0x4fc1d17b2c18727a, 0x4fc1d17b2c18727a),
            ("htaps_13",                   97,   11,   31,    9, 0x051d, 0x7ab49a2a72477a6c, 0x7ab49a2a72477a6c),
            ("htaps_14",                  105,   11,   31,    9, 0x051e, 0x350271c09afe67bd, 0x350271c09afe67bd),
            ("htaps_15",                  113,   11,   31,    9, 0x051f, 0xf41e2a5d5ab1528e, 0xf41e2a5d5ab1528e),
            ("htaps_16",                  121,   11,   31,    9, 0x0520, 0x3b09e910e4df27ce, 0x3b09e910e4df27ce),
            ("htaps_17",                  129,   11,   31,    9, 0x0521, 0x2edcdff8bf20fa70, 0x2edcdff8bf20fa70),
            ("htaps_21_mod1",             257,   16,   50,   15, 0x0502, 0xde463d96bd3c5f84, 0xde463d96bd3c5f84),
            ("htaps_22_mod2",             275,   16,   50,   15, 0x0503, 0x745544ab111157af, 0x745544ab111157af),
            ("htaps_23_mod3",             287,   16,   50,   15, 0x0504, 0xf9adcbe6f0d3f8e6, 0xf9adcbe6f0d3f8e6),
            ("htaps_24_mod0",             300,   16,   50,   15, 0x0505, 0xb8c4dee056bfd6cc, 0xb8c4dee056bfd6cc),
            ("vg2_down",                    3,    2,    2,    1, 0x0600, 0x65fed67f86810d6e, 0x65fed67f86810d6e),
            ("vgather_multibatch_16to1",   48,  320,   45,   20, 0x0601, 0x231210c35b019d51, 0x231210c35b019d51),
            ("vgather_multibatch_9taps",   64,  113,   60,   51, 0x0602, 0x076d89e161291cba, 0x076d89e161291cba),
            ("vgather_cont5_13taps",       24,  161,   23,   50, 0x0603, 0x91e289b9ab44d7e8, 0x91e289b9ab44d7e8),
            ("vgather_cont7_15taps",       24,  187,   23,   50, 0x0604, 0x701db18401326b72, 0x701db18401326b72),
            ("l2_column_slicing",        2400,   48, 1201,   12, 0x0701, 0x18ead1816b79e8ca, 0x18ead1816b79e8ca),
            ("jpws_max_ratio_20x",        820,  410,   40,   20, 0x0801, 0x7b6cc686ce0ee012, 0x7b6cc686ce0ee012),
            ("jpws_order_800x600_760x570", 800, 600,  760,  570, 0x0901, 0xfefdd4819c34e00e, 0x9d6c5ff128f6f2f9),
            ("hfirst_order_618x60_263x59", 618,  60,  263,   59, 0x0943, 0x4f92f25ddfb27347, 0x4f92f25ddfb27347),
            ("nearly_square_79x78_to_24x24", 79, 78,   24,   24, 0x0903, 0xb2b92f3f64e4d45c, 0xb2b92f3f64e4d45c),
            ("square_41x41_to_20x19",       41,  41,   20,   19, 0x0904, 0xcb01f20bf86bf8ca, 0xcb01f20bf86bf8ca),
        ];

        let arena = unsafe { jpws_stbir_arena_create() };
        assert!(!arena.is_null());

        for &(name, iw, ih, ow, oh, seed, expected, expected_fma) in CASES {
            let input = make_pattern(iw, ih, seed);
            let mut output = vec![0xCCu8; ow * oh * 3];
            let ok = unsafe {
                jpws_stbir_resize_uint8_srgb_rgb_with_arena(
                    arena,
                    input.as_ptr(),
                    iw as c_int,
                    ih as c_int,
                    output.as_mut_ptr(),
                    ow as c_int,
                    oh as c_int,
                )
            };
            assert_ne!(ok, 0, "resize failed on {name}");
            let target = if cfg!(jpws_stbir_fma) { expected_fma } else { expected };
            assert_eq!(
                fnv1a64(&output),
                target,
                "v2.50 reference digest mismatch on {name}"
            );
        }

        // Out-of-contract dimensions (1:1, enlarging, > 8192) and vertical gather limit (> 128 taps).
        let small = vec![128u8; 4 * 4 * 3];
        let mut small_out = vec![0u8; 4 * 4 * 3];
        for (iw, ih, ow, oh) in [(4, 4, 4, 4), (4, 4, 4, 2), (2, 2, 4, 4), (8193, 4, 4, 2), (4, 8193, 2, 4000)] {
            let rejected = unsafe {
                jpws_stbir_resize_uint8_srgb_rgb_with_arena(
                    arena, small.as_ptr(), iw, ih, small_out.as_mut_ptr(), ow, oh,
                )
            };
            assert_eq!(rejected, 0, "expected rejection for {iw}x{ih}->{ow}x{oh}");
        }

        let tall_in = vec![128u8; 16 * 4000 * 3];
        let mut short_out = vec![0u8; 8 * 100 * 3];
        let rejected = unsafe {
            jpws_stbir_resize_uint8_srgb_rgb_with_arena(
                arena,
                tall_in.as_ptr(),
                16,
                4000,
                short_out.as_mut_ptr(),
                8,
                100,
            )
        };
        assert_eq!(rejected, 0);

        unsafe { jpws_stbir_arena_destroy(arena) };
    }

    #[test]
    fn vendored_stb_header_matches_cpp_copy_when_present() {
        let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let rust_header = manifest_dir.join("src/stb_image/include/stb_image_resize2.h");
        let cpp_header = manifest_dir.join("../src/stb_image/include/stb_image_resize2.h");
        if cpp_header.is_file() {
            let rust_bytes = std::fs::read(&rust_header).expect("read rust stb_image_resize2.h");
            let cpp_bytes = std::fs::read(&cpp_header).expect("read cpp stb_image_resize2.h");
            assert_eq!(
                rust_bytes, cpp_bytes,
                "rust_port/src/stb_image/include/stb_image_resize2.h diverged from ../src/stb_image/include/stb_image_resize2.h"
            );
        }
    }
}
