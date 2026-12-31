//! JPEG processing: turbojpeg FFI, EXIF orientation, segment walker, compatibility ladders.

use crate::file_utils::MAX_IMAGE_FILE_SIZE;
use crate::jpeg_warning_check::{
    embed_refinement_tail, read_jpeg_header_metadata, JpegColorFamily, TailEmbedStatus,
};
use libc::{c_int, c_ulong, c_void};
use std::ffi::CStr;
use std::io::Write as _;
use std::time::{Duration, Instant};

const TJSAMP_444: c_int = 0;
#[cfg(test)] const TJSAMP_422: c_int = 1;
#[cfg(test)] const TJSAMP_420: c_int = 2;
#[cfg(test)] const TJSAMP_GRAY: c_int = 3;
#[cfg(test)] const TJSAMP_440: c_int = 4;
#[cfg(test)] const TJSAMP_411: c_int = 5;
const TJPF_RGB: c_int = 0;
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

#[repr(C)]
#[derive(Clone, Copy)]
struct TjRegion { x: c_int, y: c_int, w: c_int, h: c_int }

type TjCustomFilter = Option<unsafe extern "C" fn(*mut i16, TjRegion, TjRegion, c_int, c_int, *mut TjTransform) -> c_int>;

#[repr(C)]
#[derive(Clone, Copy)]
struct TjTransform { r: TjRegion, op: c_int, options: c_int, data: *mut c_void, custom_filter: TjCustomFilter }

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
    fn tjDecompress2(h: *mut c_void, buf: *const u8, sz: c_ulong, dst: *mut u8, w: c_int, pitch: c_int, ht: c_int, pf: c_int, flags: c_int) -> c_int;
    fn tjCompress2(h: *mut c_void, src: *const u8, w: c_int, pitch: c_int, ht: c_int, pf: c_int, out: *mut *mut u8, sz: *mut c_ulong, sub: c_int, q: c_int, flags: c_int) -> c_int;
    fn tjTransform(h: *mut c_void, buf: *const u8, sz: c_ulong, n: c_int, dsts: *mut *mut u8, dst_sz: *mut c_ulong, xforms: *const TjTransform, flags: c_int) -> c_int;
}

unsafe extern "C" {
    fn jpws_stbir_arena_create() -> *mut c_void;
    fn jpws_stbir_arena_destroy(arena: *mut c_void);
    fn jpws_stbir_resize_uint8_srgb_rgb_with_arena(
        arena: *mut c_void, input: *const u8, iw: c_int, ih: c_int, output: *mut u8, ow: c_int, oh: c_int,
    ) -> c_int;
}

struct TjHandle(*mut c_void);
impl TjHandle {
    fn init(ptr: *mut c_void, name: &str) -> Result<Self, String> {
        if ptr.is_null() { Err(format!("{name} failed.")) } else { Ok(Self(ptr)) }
    }
    fn as_ptr(&self) -> *mut c_void { self.0 }
}
impl Drop for TjHandle {
    fn drop(&mut self) { if !self.0.is_null() { unsafe { tjDestroy(self.0) }; } }
}

struct StbirArena(*mut c_void);
impl StbirArena {
    fn get_or_init(&mut self) -> *mut c_void {
        if self.0.is_null() { self.0 = unsafe { jpws_stbir_arena_create() }; }
        self.0
    }
}
impl Drop for StbirArena {
    fn drop(&mut self) { if !self.0.is_null() { unsafe { jpws_stbir_arena_destroy(self.0) }; } }
}

struct TjBuffer { data: *mut u8, capacity: c_ulong }
impl TjBuffer {
    fn null() -> Self { Self { data: std::ptr::null_mut(), capacity: 0 } }
    fn reserve(&mut self, required: c_ulong) -> Result<(), String> {
        if required == 0 || required > c_int::MAX as c_ulong {
            return Err("Image Error: JPEG output buffer size is unsupported.".to_string());
        }
        if required <= self.capacity { return Ok(()); }
        let next = unsafe { tjAlloc(required as c_int) };
        if next.is_null() { return Err("Image Error: Unable to allocate JPEG output buffer.".to_string()); }
        if !self.data.is_null() { unsafe { tjFree(self.data) }; }
        self.data = next;
        self.capacity = required;
        Ok(())
    }
}
impl Drop for TjBuffer {
    fn drop(&mut self) { if !self.data.is_null() { unsafe { tjFree(self.data) }; } }
}

fn tj_error_string(handle: *mut c_void) -> String {
    let ptr = unsafe { tjGetErrorStr2(handle) };
    if ptr.is_null() { "Unknown TurboJPEG error.".to_string() }
    else { unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned() }
}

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
const TERMINAL_PROGRESS_MIN_INTERVAL: Duration = Duration::from_millis(100);
const SKIP_LOSSLESS_SCAN_BYTES: usize = 1_048_576;
const COARSE_STEP_BYTES_LARGE: usize = 1_572_864;
const COARSE_STEP_BYTES_MEDIUM: usize = 786_432;
const COARSE_STEP_BYTES_SMALL: usize = 524_288;
const DECODE_BYTES_PER_PIXEL: usize = 3;
const JPEG_MARKER_SOS: u8 = 0xDA;
const JPEG_MARKER_DQT: u8 = 0xDB;
const JPEG_MARKER_APP1: u8 = 0xE1;

const CLEAN_JFIF_SIG: [u8; 20] = [
    0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46,
    0x00, 0x01, 0x01, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00,
];

pub const fn jpeg_segment_fits(pos: usize, segment_length: usize, jpg_size: usize) -> bool {
    segment_length >= 2 && pos <= jpg_size && segment_length <= jpg_size - pos
}

fn read_be16(bytes: &[u8], offset: usize) -> Option<usize> {
    (offset <= bytes.len() && bytes.len() - offset >= 2)
        .then(|| ((bytes[offset] as usize) << 8) | bytes[offset + 1] as usize)
}

fn marker_has_no_payload(marker: u8) -> bool {
    marker == 0x01 || (0xD0..=0xD7).contains(&marker)
}

fn next_jpeg_marker(jpg: &[u8], pos: &mut usize) -> Option<(usize, u8)> {
    if *pos >= jpg.len() || jpg[*pos] != 0xFF { return None; }
    let start = *pos;
    while *pos < jpg.len() && jpg[*pos] == 0xFF { *pos += 1; }
    let marker = *jpg.get(*pos)?;
    *pos += 1;
    Some((start, marker))
}

pub fn has_valid_embedded_tail(jpg: &[u8]) -> bool {
    if jpg.len() < 8 || jpg[0] != 0xFF || jpg[1] != 0xD8 { return false; }
    let (mut pos, mut entropy_start, mut in_scan) = (2usize, 0usize, false);
    let mut eoi_offset: Option<usize> = None;
    while pos < jpg.len() {
        if in_scan {
            let Some(rel_ff) = jpg[pos..].iter().position(|&b| b == 0xFF) else { return false };
            pos += rel_ff;
        }
        let Some((marker_start, m)) = next_jpeg_marker(jpg, &mut pos) else { return false };
        if in_scan && m == 0x00 { continue; }
        if in_scan && (0xD0..=0xD7).contains(&m) { entropy_start = pos; continue; }
        if m == 0xD9 {
            if !in_scan || pos != jpg.len() || pos - marker_start != 2 { return false; }
            eoi_offset = Some(marker_start);
            break;
        }
        in_scan = false;
        if m == 0x00 || m == 0xD8 || marker_has_no_payload(m) { return false; }
        let Some(len) = read_be16(jpg, pos) else { return false };
        if !jpeg_segment_fits(pos, len, jpg.len()) { return false; }
        pos += len;
        if m == JPEG_MARKER_SOS { in_scan = true; entropy_start = pos; }
    }
    let Some(eoi_off) = eoi_offset else { return false };
    if eoi_off < entropy_start || eoi_off - entropy_start < 4 { return false; }

    let mut close_offset: Option<usize> = None;
    for i in 0..eoi_off.saturating_sub(1) {
        if jpg[i] == 0x23 && jpg[i + 1] == 0x3E {
            if close_offset.is_some() { return false; }
            close_offset = Some(i);
        }
    }
    let Some(tail_off) = close_offset else { return false };
    if tail_off < entropy_start || eoi_off - tail_off < 4 { return false; }
    if tail_off > entropy_start && jpg[tail_off - 1] == 0xFF { return false; }
    if jpg[tail_off..tail_off + 4] != [0x23, 0x3E, 0x0D, 0x23] { return false; }
    !jpg[tail_off + 4..eoi_off].iter().any(|&b| b == 0x0A || b == 0x0D)
}

struct EncodeCandidate { subsamp: c_int, flags: c_int, chroma: &'static str, mode: &'static str }

const ENCODE_CANDIDATES: [EncodeCandidate; 2] = [
    EncodeCandidate { subsamp: TJSAMP_444, flags: TJFLAG_PROGRESSIVE | TJFLAG_FASTDCT, chroma: "4:4:4", mode: "Fast" },
    EncodeCandidate { subsamp: TJSAMP_444, flags: TJFLAG_PROGRESSIVE | TJFLAG_ACCURATEDCT, chroma: "4:4:4", mode: "Accurate" },
];

fn encode_candidates(quality: i32) -> &'static [EncodeCandidate] {
    // libjpeg-turbo automatically falls back from TJFLAG_FASTDCT to the
    // accurate integer DCT at quality >= 96, so Fast and Accurate produce
    // identical bytes there; skip Fast to avoid duplicate work.
    if quality >= 96 { &ENCODE_CANDIDATES[1..] } else { &ENCODE_CANDIDATES }
}

fn pixel_work_limit(setting: Option<&str>) -> Result<Option<usize>, String> {
    let Some(text) = setting else { return Ok(Some(DEFAULT_MAX_PIXEL_WORK)) };
    let err = || "JPWS_MAX_PIXEL_WORK must be a non-negative integer (0 disables the limit).".to_string();
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) { return Err(err()); }
    let limit = text.parse::<usize>().map_err(|_| err())?;
    Ok((limit != 0).then_some(limit))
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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct ProgressSnapshot {
    phase: &'static str,
    chroma: &'static str,
    mode: &'static str,
    quality: Option<i32>,
    width: i32,
    height: i32,
}

#[derive(Clone, Copy)]
pub(crate) struct ImageSize { pub(crate) width: i32, pub(crate) height: i32 }
#[derive(Clone, Copy)]
struct JpegHeaderInfo {
    size: ImageSize,
    mcu_width: i32,
    mcu_height: i32,
    has_standard_subsamp: bool,
    is_411: bool,
}
struct DecodedImage { size: ImageSize, pixels: Vec<u8> }
#[derive(Debug, Clone, Copy)]
struct JpegSegment { marker: u8, marker_offset: usize, payload_offset: usize, payload_size: usize }

struct JpegEncoder {
    compressor: Option<TjHandle>,
    decompressor: Option<TjHandle>,
    buffer: TjBuffer,
    resize_arena: StbirArena,
    max_encoded_size: usize,
    remaining_pixel_work: Option<usize>,
    stats: JpegPipelineStats,
    progress_updates: u32,
    terminal_rendered: bool,
    last_terminal_render: Option<Instant>,
    pending_terminal_progress: Option<ProgressSnapshot>,
    last_rendered_progress: Option<ProgressSnapshot>,
    terminal: bool,
}

impl JpegEncoder {
    fn new(max_encoded_size: usize, remaining_pixel_work: Option<usize>) -> Self {
        Self {
            compressor: None, decompressor: None, buffer: TjBuffer::null(),
            resize_arena: StbirArena(std::ptr::null_mut()), max_encoded_size, remaining_pixel_work,
            stats: JpegPipelineStats::default(), progress_updates: 0,
            terminal_rendered: false, last_terminal_render: None, pending_terminal_progress: None,
            last_rendered_progress: None,
            terminal: unsafe { libc::isatty(libc::STDOUT_FILENO) == 1 },
        }
    }

    fn compressor_handle(&mut self) -> Result<*mut c_void, String> {
        if self.compressor.is_none() {
            self.compressor = Some(TjHandle::init(unsafe { tjInitCompress() }, "tjInitCompress()")?);
        }
        Ok(self.compressor.as_ref().unwrap().as_ptr())
    }

    fn decompressor_handle(&mut self) -> Result<*mut c_void, String> {
        if self.decompressor.is_none() {
            self.decompressor = Some(TjHandle::init(unsafe { tjInitDecompress() }, "tjInitDecompress()")?);
        }
        Ok(self.decompressor.as_ref().unwrap().as_ptr())
    }

    fn charge(&mut self, pixels: usize) -> Result<(), String> {
        let Some(rem) = self.remaining_pixel_work.as_mut() else { return Ok(()) };
        if pixels > *rem {
            return Err("Image Compatibility Error: Processing budget exhausted. Increase JPWS_MAX_PIXEL_WORK (or set JPWS_MAX_PIXEL_WORK=0 to disable the limit).".to_string());
        }
        *rem -= pixels;
        Ok(())
    }
}

fn contains_comment_block_close(jpg: &[u8]) -> bool {
    if jpg.len() < 2 { return false; }
    let (mut cur, end) = (0usize, jpg.len() - 1);
    while cur < end {
        let Some(rel) = jpg[cur..end].iter().position(|&b| b == 0x23) else { return false };
        let pos = cur + rel;
        if jpg[pos + 1] == 0x3E { return true; }
        cur = pos + 1;
    }
    false
}

fn find_jpeg_header_segment(jpg: &[u8], mut pred: impl FnMut(&JpegSegment) -> bool) -> Option<JpegSegment> {
    if jpg.len() < 2 || jpg[0] != 0xFF || jpg[1] != 0xD8 { return None; }
    let mut pos = 2usize;
    while pos < jpg.len() {
        let (marker_offset, marker) = next_jpeg_marker(jpg, &mut pos)?;
        if matches!(marker, 0x00 | 0xD8 | 0xD9) { return None; }
        if marker_has_no_payload(marker) { continue; }
        let len = read_be16(jpg, pos)?;
        if !jpeg_segment_fits(pos, len, jpg.len()) { return None; }
        let seg = JpegSegment { marker, marker_offset, payload_offset: pos + 2, payload_size: len - 2 };
        if pred(&seg) { return Some(seg); }
        if marker == JPEG_MARKER_SOS { return None; }
        pos += len;
    }
    None
}

fn exif_orientation(jpg: &[u8]) -> Option<u16> {
    const EXIF_SIG: &[u8; 6] = b"Exif\0\0";
    let seg = find_jpeg_header_segment(jpg, |s| {
        s.marker == JPEG_MARKER_APP1 && s.payload_size >= 6 && &jpg[s.payload_offset..s.payload_offset + 6] == EXIF_SIG
    })?;
    let tiff = &jpg[seg.payload_offset + 6..seg.payload_offset + seg.payload_size];
    if tiff.len() < 8 { return None; }
    let le = match (tiff[0], tiff[1]) { (b'I', b'I') => true, (b'M', b'M') => false, _ => return None };
    let r16 = |o: usize| tiff.get(o..o + 2).map(|b| if le { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) });
    let r32 = |o: usize| tiff.get(o..o + 4).map(|b| if le { u32::from_le_bytes([b[0], b[1], b[2], b[3]]) } else { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) });

    if r16(2)? != 0x002A { return None; }
    let ifd = r32(4)? as usize;
    if ifd < 8 || ifd > tiff.len() || tiff.len() - ifd < 2 { return None; }
    let entries_off = ifd + 2;
    let count = (r16(ifd)? as usize).min((tiff.len() - entries_off) / 12);
    for i in 0..count {
        let off = entries_off + i * 12;
        if r16(off)? == 0x0112 {
            return (r16(off + 2)? == 3 && r32(off + 4)? == 1).then(|| r16(off + 8)).flatten();
        }
    }
    None
}

fn get_transform_op(orientation: u16) -> c_int {
    const OPS: [c_int; 9] = [
        TJXOP_NONE, TJXOP_NONE, TJXOP_HFLIP, TJXOP_ROT180, TJXOP_VFLIP,
        TJXOP_TRANSPOSE, TJXOP_ROT90, TJXOP_TRANSVERSE, TJXOP_ROT270,
    ];
    OPS.get(usize::from(orientation)).copied().unwrap_or(TJXOP_NONE)
}

fn checked_pixel_count(width: i32, height: i32) -> Result<usize, String> {
    if width <= 0 || height <= 0 { return Err("Image Error: Invalid image dimensions.".to_string()); }
    let count = (width as usize) * (height as usize);
    if count > MAX_COVER_IMAGE_PIXELS {
        return Err("Image Error: Pixel count exceeds the supported maximum of 25 megapixels.".to_string());
    }
    Ok(count)
}

fn validate_image_dimensions(width: i32, height: i32) -> Result<(), String> {
    if width < MIN_COVER_IMAGE_DIMENSION || height < MIN_COVER_IMAGE_DIMENSION {
        return Err("Image Error: Dimensions are too small.\nFor platform compatibility, cover image must be at least 400px for both width and height.".to_string());
    }
    if width > MAX_COVER_IMAGE_DIMENSION || height > MAX_COVER_IMAGE_DIMENSION {
        return Err(format!("Image Error: Dimensions exceed the supported maximum of {MAX_COVER_IMAGE_DIMENSION}px."));
    }
    checked_pixel_count(width, height)?;
    Ok(())
}

fn checked_pixel_buffer_size(width: i32, height: i32) -> Result<usize, String> {
    checked_pixel_count(width, height)?
        .checked_mul(DECODE_BYTES_PER_PIXEL)
        .ok_or_else(|| "Image dimensions too large for pixel buffer allocation.".to_string())
}

fn to_turbojpeg_size(size: usize) -> Result<c_ulong, String> {
    let err = || "Image Error: JPEG buffer size is unsupported by TurboJPEG.".to_string();
    if size == 0 { return Err(err()); }
    c_ulong::try_from(size).map_err(|_| err())
}

fn checked_tj_buffer_len(buf: &TjBuffer, byte_count: c_ulong) -> Result<usize, String> {
    if buf.data.is_null() || byte_count == 0 {
        return Err("Image Error: TurboJPEG produced an empty output buffer.".to_string());
    }
    if buf.capacity > 0 && byte_count > buf.capacity {
        return Err("Internal Error: TurboJPEG output exceeded allocated buffer capacity.".to_string());
    }
    let size = usize::try_from(byte_count)
        .ok()
        .filter(|&s| isize::try_from(s).is_ok())
        .ok_or_else(|| "Image Error: TurboJPEG output is too large to store on this platform.".to_string())?;
    Ok(size)
}

#[cfg(test)]
pub(crate) fn read_jpeg_size(jpg: &[u8], error_prefix: &str) -> Result<ImageSize, String> {
    Ok(read_jpeg_header(jpg, error_prefix)?.size)
}

fn read_jpeg_header(jpg: &[u8], error_prefix: &str) -> Result<JpegHeaderInfo, String> {
    let meta = read_jpeg_header_metadata(jpg);
    if !meta.ok {
        return Err(format!("{error_prefix}: {}", meta.error_message));
    }
    if meta.color_family == JpegColorFamily::Unsupported {
        return Err("Image Error: Unsupported JPEG colorspace. Only YCbCr and grayscale JPEG images are supported.".to_string());
    }
    validate_image_dimensions(meta.width, meta.height)?;
    let single_component = meta.num_components == 1;
    Ok(JpegHeaderInfo {
        size: ImageSize { width: meta.width, height: meta.height },
        mcu_width: if single_component { 8 } else { meta.max_h_samp_factor * 8 },
        mcu_height: if single_component { 8 } else { meta.max_v_samp_factor * 8 },
        has_standard_subsamp: meta.has_standard_subsamp,
        is_411: meta.is_411,
    })
}

fn decode_jpeg(jpg: &[u8], encoder: &mut JpegEncoder, size: ImageSize) -> Result<DecodedImage, String> {
    let handle = encoder.decompressor_handle()?;
    encoder.charge(checked_pixel_count(size.width, size.height)?)?;
    encoder.stats.decodes += 1;
    let buf_size = checked_pixel_buffer_size(size.width, size.height)?;
    let mut pixels = Vec::with_capacity(buf_size);
    let rc = unsafe {
        tjDecompress2(handle, jpg.as_ptr(), to_turbojpeg_size(jpg.len())?, pixels.as_mut_ptr(),
                      size.width, 0, size.height, TJPF_RGB, TJFLAG_LIMITSCANS | TJFLAG_STOPONWARNING)
    };
    if rc != 0 { return Err(format!("tjDecompress2: {}", tj_error_string(handle))); }
    unsafe { pixels.set_len(buf_size) };
    Ok(DecodedImage { size, pixels })
}

fn render_encode_progress(encoder: &mut JpegEncoder, s: ProgressSnapshot) {
    let mut out = std::io::stdout().lock();
    if encoder.terminal && encoder.terminal_rendered { let _ = write!(out, "\x1b[6A"); }
    let (clr, end) = if encoder.terminal { ("\r\x1b[K", "") } else { ("", "\n\n") };
    if let Some(q) = s.quality {
        let _ = write!(
            out,
            "{clr}Image Status: {}\n\n{clr}Chroma Subsampling [{}] Mode: {}\n\n{clr}Quality: {}%\n\n{clr}Dimensions: {}x{}{end}",
            s.phase, s.chroma, s.mode, q, s.width, s.height
        );
    } else {
        let _ = write!(
            out,
            "{clr}Image Status: {}\n\n{clr}Chroma Subsampling [{}] Mode: {}\n\n{clr}Quality: Original\n\n{clr}Dimensions: {}x{}{end}",
            s.phase, s.chroma, s.mode, s.width, s.height
        );
    }
    encoder.last_rendered_progress = Some(s);
    if encoder.terminal {
        encoder.terminal_rendered = true;
        let _ = out.flush();
    }
}

fn print_encode_progress(encoder: &mut JpegEncoder, snap: ProgressSnapshot) {
    let update = encoder.progress_updates;
    encoder.progress_updates = encoder.progress_updates.wrapping_add(1);
    if !encoder.terminal {
        if update.is_multiple_of(25) { render_encode_progress(encoder, snap); }
        return;
    }
    let now = Instant::now();
    if encoder.last_terminal_render.is_none_or(|p| now.saturating_duration_since(p) >= TERMINAL_PROGRESS_MIN_INTERVAL) {
        encoder.last_terminal_render = Some(now);
        encoder.pending_terminal_progress = None;
        render_encode_progress(encoder, snap);
    } else {
        encoder.pending_terminal_progress = Some(snap);
    }
}

fn render_final_progress(encoder: &mut JpegEncoder, final_snap: ProgressSnapshot) {
    encoder.pending_terminal_progress = None;
    if encoder.last_rendered_progress == Some(final_snap) { return; }
    render_encode_progress(encoder, final_snap);
}

fn compress_pixels_to_encoder_buffer(
    pixels: &[u8], size: ImageSize, encoder: &mut JpegEncoder, quality: i32, candidate: &EncodeCandidate,
) -> Result<usize, String> {
    if !(MIN_JPEG_QUALITY..=MAX_JPEG_QUALITY).contains(&quality) {
        return Err("Image Error: JPEG quality value is outside the supported range.".to_string());
    }
    if pixels.len() != checked_pixel_buffer_size(size.width, size.height)? {
        return Err("Image Error: Pixel buffer does not match image dimensions.".to_string());
    }
    if (candidate.flags & TJFLAG_PROGRESSIVE) == 0 {
        return Err("Internal Error: JPEG compression candidate is not progressive.".to_string());
    }
    encoder.charge(checked_pixel_count(size.width, size.height)?)?;
    encoder.stats.encodes += 1;

    encoder.buffer.reserve(unsafe { tjBufSize(size.width, size.height, candidate.subsamp) })?;
    let mut jpeg_size: c_ulong = encoder.buffer.capacity;
    let handle = encoder.compressor_handle()?;
    let rc = unsafe {
        tjCompress2(handle, pixels.as_ptr(), size.width, 0, size.height, TJPF_RGB,
                    &mut encoder.buffer.data, &mut jpeg_size, candidate.subsamp, quality, candidate.flags | TJFLAG_NOREALLOC)
    };
    if rc != 0 { return Err(format!("tjCompress2: {}", tj_error_string(handle))); }
    checked_tj_buffer_len(&encoder.buffer, jpeg_size)
}

fn compress_pixels_to_jpeg(
    out: &mut Vec<u8>, pixels: &[u8], size: ImageSize, encoder: &mut JpegEncoder, quality: i32, cand: &EncodeCandidate,
) -> Result<(), String> {
    let len = compress_pixels_to_encoder_buffer(pixels, size, encoder, quality, cand)?;
    out.clear();
    out.extend_from_slice(unsafe { std::slice::from_raw_parts(encoder.buffer.data, len) });
    Ok(())
}

fn find_required_dqt_offset(jpg: &[u8]) -> Result<usize, String> {
    find_jpeg_header_segment(jpg, |s| s.marker == JPEG_MARKER_DQT)
        .map(|s| s.marker_offset)
        .ok_or_else(|| "Image File Error: No DQT segment found (corrupt or unsupported JPG).".to_string())
}

fn compressed_scan_byte_count(jpg: &[u8]) -> usize {
    if jpg.len() < 4 || jpg[0] != 0xFF || jpg[1] != 0xD8 { return 0; }
    let (mut pos, mut entropy, mut in_scan) = (2usize, 0usize, false);
    while pos < jpg.len() {
        if in_scan {
            let Some(rel) = jpg[pos..].iter().position(|&b| b == 0xFF) else { entropy += jpg.len() - pos; break };
            entropy += rel;
            pos += rel;
        }
        let Some((marker_off, m)) = next_jpeg_marker(jpg, &mut pos) else { break };
        if in_scan && m == 0x00 { entropy += pos - marker_off; continue; }
        if in_scan && (0xD0..=0xD7).contains(&m) { continue; }
        if matches!(m, 0x00 | 0xD8 | 0xD9) { break; }
        let was_in_scan = in_scan;
        in_scan = false;
        if marker_has_no_payload(m) { if was_in_scan { break; } continue; }
        let Some(len) = read_be16(jpg, pos) else { break };
        if !jpeg_segment_fits(pos, len, jpg.len()) { break; }
        pos += len;
        if m == JPEG_MARKER_SOS { in_scan = true; }
    }
    entropy
}

fn replace_leading_metadata_with_clean_jfif(image: &mut Vec<u8>) -> Result<(), String> {
    let dqt = find_required_dqt_offset(image)?;
    if dqt == CLEAN_JFIF_SIG.len() && image[..CLEAN_JFIF_SIG.len()] == CLEAN_JFIF_SIG { return Ok(()); }
    let tail_len = image.len() - dqt;
    if dqt < CLEAN_JFIF_SIG.len() { image.resize(CLEAN_JFIF_SIG.len() + tail_len, 0); }
    if dqt != CLEAN_JFIF_SIG.len() {
        image.copy_within(dqt..dqt + tail_len, CLEAN_JFIF_SIG.len());
        image.truncate(CLEAN_JFIF_SIG.len() + tail_len);
    }
    image[..CLEAN_JFIF_SIG.len()].copy_from_slice(&CLEAN_JFIF_SIG);
    read_jpeg_header(image, "Image Error")?;
    Ok(())
}

fn is_axis_swapping_transform(op: c_int) -> bool {
    matches!(op, TJXOP_TRANSPOSE | TJXOP_ROT90 | TJXOP_TRANSVERSE | TJXOP_ROT270)
}

fn transform_is_perfect(op: c_int, size: ImageSize, mcu_width: i32, mcu_height: i32) -> bool {
    if op == TJXOP_NONE || op == TJXOP_TRANSPOSE { return true; }
    if mcu_width <= 0 || mcu_height <= 0 { return false; }
    let cols = size.width % mcu_width == 0;
    let rows = size.height % mcu_height == 0;
    match op {
        TJXOP_HFLIP | TJXOP_ROT270 => cols,
        TJXOP_VFLIP | TJXOP_ROT90 => rows,
        TJXOP_ROT180 | TJXOP_TRANSVERSE => cols && rows,
        _ => true,
    }
}

fn orient_pixels(mut source: DecodedImage, op: c_int) -> Result<DecodedImage, String> {
    if op == TJXOP_NONE { return Ok(source); }
    const BPP: usize = DECODE_BYTES_PER_PIXEL;
    if source.pixels.len() != checked_pixel_buffer_size(source.size.width, source.size.height)? {
        return Err("Image Error: Pixel buffer does not match image dimensions.".to_string());
    }
    let (w, h) = (source.size.width as usize, source.size.height as usize);
    if op == TJXOP_VFLIP {
        let row_bytes = w * BPP;
        for y in 0..h / 2 {
            let (head, tail) = source.pixels.split_at_mut((h - 1 - y) * row_bytes);
            head[y * row_bytes..(y + 1) * row_bytes].swap_with_slice(&mut tail[..row_bytes]);
        }
        return Ok(source);
    }
    if op == TJXOP_HFLIP {
        for row in source.pixels.chunks_exact_mut(w * BPP) {
            for x in 0..w / 2 {
                let (l, r) = (x * BPP, (w - 1 - x) * BPP);
                row.swap(l, r); row.swap(l + 1, r + 1); row.swap(l + 2, r + 2);
            }
        }
        return Ok(source);
    }
    if op == TJXOP_ROT180 {
        let total = w * h;
        for i in 0..total / 2 {
            let (l, r) = (i * BPP, (total - 1 - i) * BPP);
            source.pixels.swap(l, r); source.pixels.swap(l + 1, r + 1); source.pixels.swap(l + 2, r + 2);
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

    let target = ImageSize { width: source.size.height, height: source.size.width };
    let tw = target.width as usize;
    let total_bytes = source.pixels.len();
    let mut pixels: Vec<u8> = Vec::with_capacity(total_bytes);
    let (src_ptr, dst_ptr) = (source.pixels.as_ptr(), pixels.as_mut_ptr());
    const TILE: i32 = 32;
    for ty in (0..source.size.height).step_by(TILE as usize) {
        let ye = (ty + TILE).min(source.size.height);
        for tx in (0..source.size.width).step_by(TILE as usize) {
            let xe = (tx + TILE).min(source.size.width);
            for y in ty..ye {
                let dx = if flip_x { target.width - 1 - y } else { y } as usize;
                let srow = y as usize * w;
                for x in tx..xe {
                    let dy = if flip_y { target.height - 1 - x } else { x } as usize;
                    let (so, doff) = ((srow + x as usize) * BPP, (dy * tw + dx) * BPP);
                    unsafe {
                        *dst_ptr.add(doff) = *src_ptr.add(so);
                        *dst_ptr.add(doff + 1) = *src_ptr.add(so + 1);
                        *dst_ptr.add(doff + 2) = *src_ptr.add(so + 2);
                    }
                }
            }
        }
    }
    unsafe { pixels.set_len(total_bytes) };
    Ok(DecodedImage { size: target, pixels })
}

fn resized_image_size(source: ImageSize, decrease_dims: i32) -> Option<ImageSize> {
    let short = source.width.min(source.height);
    if decrease_dims < 0 || decrease_dims > short - MIN_COVER_IMAGE_DIMENSION { return None; }
    let (scaled, s) = ((short - decrease_dims) as i64, short as i64);
    Some(ImageSize {
        width: ((source.width as i64 * scaled + s / 2) / s) as i32,
        height: ((source.height as i64 * scaled + s / 2) / s) as i32,
    })
}

fn max_resize_attempts_for_source(source: ImageSize) -> i32 {
    (source.width.min(source.height) - MIN_COVER_IMAGE_DIMENSION).clamp(0, MAX_RESIZE_ATTEMPTS)
}

fn decrease_dims_for_resize_attempt(source: ImageSize, attempt: i32) -> i32 {
    let max_dec = source.width.min(source.height) - MIN_COVER_IMAGE_DIMENSION;
    if max_dec <= MAX_RESIZE_ATTEMPTS { attempt }
    else { 1 + (((attempt - 1) as i64 * (max_dec - 1) as i64) / (MAX_RESIZE_ATTEMPTS - 1) as i64) as i32 }
}

const fn exceeds_cap_by(sz: usize, cap: usize, extra: usize) -> bool { sz > cap && sz - cap > extra }

fn should_skip_alternate_dct(sz: usize, cap: usize) -> bool {
    exceeds_cap_by(sz, cap, cap / 20) || sz > COARSE_STEP_BYTES_MEDIUM
}

fn quality_step_for_encoded_size(sz: usize, cap: usize, q: i32) -> i32 {
    let step = if exceeds_cap_by(sz, cap, cap) || sz > COARSE_STEP_BYTES_LARGE { 6 }
        else if exceeds_cap_by(sz, cap, (cap / 20) * 3) || sz > COARSE_STEP_BYTES_MEDIUM { 3 }
        else { 1 };
    if q > MIN_SAME_DIMENSION_QUALITY && q - step < MIN_SAME_DIMENSION_QUALITY { q - MIN_SAME_DIMENSION_QUALITY } else { step }
}

fn resize_attempt_step_for_encoded_size(sz: usize, cap: usize, attempt: i32, max_attempts: i32) -> i32 {
    let step = if exceeds_cap_by(sz, cap, cap) || sz > COARSE_STEP_BYTES_LARGE { 24 }
        else if exceeds_cap_by(sz, cap, (cap / 20) * 3) || sz > COARSE_STEP_BYTES_MEDIUM { 10 }
        else if sz > COARSE_STEP_BYTES_SMALL { 4 }
        else { 1 };
    if attempt < max_attempts && attempt + step > max_attempts { max_attempts - attempt } else { step }
}

fn optimize_image(
    jpg_vec: &mut Vec<u8>, encoder: &mut JpegEncoder, header: JpegHeaderInfo, xop: c_int,
    lossless_subsamp_out: Option<&mut &'static str>,
) -> Result<Option<DecodedImage>, String> {
    if jpg_vec.is_empty() { return Err("JPG image is empty!".to_string()); }

    let pixel_fallback = |jpg: &mut Vec<u8>, enc: &mut JpegEncoder| -> Result<DecodedImage, String> {
        let decoded = decode_jpeg(jpg, enc, header.size)?;
        if xop != TJXOP_NONE { enc.charge(checked_pixel_count(decoded.size.width, decoded.size.height)?)?; }
        let oriented = orient_pixels(decoded, xop)?;
        compress_pixels_to_jpeg(jpg, &oriented.pixels, oriented.size, enc, START_QUALITY, &encode_candidates(START_QUALITY)[0])?;
        Ok(oriented)
    };

    // Axis-swapping transforms (transpose/90/transverse/270) turn 4:1:1
    // (4x1) into 1x4 sampling, which TurboJPEG does not classify as a
    // standard subsampling and downstream decoders handle poorly; fall back
    // to pixel orientation to normalize to progressive 4:4:4.
    if !header.has_standard_subsamp
        || !transform_is_perfect(xop, header.size, header.mcu_width, header.mcu_height)
        || (header.is_411 && is_axis_swapping_transform(xop))
    {
        return Ok(Some(pixel_fallback(jpg_vec, encoder)?));
    }

    encoder.charge(checked_pixel_count(header.size.width, header.size.height)?)?;
    encoder.stats.transforms += 1;

    let transformer = TjHandle::init(unsafe { tjInitTransform() }, "tjInitTransform()")?;
    let xform = TjTransform {
        r: TjRegion { x: 0, y: 0, w: 0, h: 0 },
        op: xop,
        options: TJXOPT_COPYNONE | TJXOPT_PERFECT | TJXOPT_PROGRESSIVE,
        data: std::ptr::null_mut(),
        custom_filter: None,
    };
    let (mut dst_buf, mut dst_size) = (TjBuffer::null(), 0 as c_ulong);
    let rc = unsafe {
        tjTransform(transformer.as_ptr(), jpg_vec.as_ptr(), to_turbojpeg_size(jpg_vec.len())?, 1,
                    &mut dst_buf.data, &mut dst_size, &xform, TJFLAG_LIMITSCANS | TJFLAG_STOPONWARNING)
    };
    if rc != 0 { return Err(format!("Image Error: {}", tj_error_string(transformer.as_ptr()))); }

    let len = checked_tj_buffer_len(&dst_buf, dst_size)?;
    let transformed = unsafe { std::slice::from_raw_parts(dst_buf.data, len) };
    let tmeta = read_jpeg_header_metadata(transformed);
    if !tmeta.ok
        || !tmeta.has_standard_subsamp
        || tmeta.color_family == JpegColorFamily::Unsupported
        || tmeta.width < MIN_COVER_IMAGE_DIMENSION
        || tmeta.height < MIN_COVER_IMAGE_DIMENSION
        || tmeta.width > MAX_COVER_IMAGE_DIMENSION
        || tmeta.height > MAX_COVER_IMAGE_DIMENSION
    {
        return Ok(Some(pixel_fallback(jpg_vec, encoder)?));
    }
    jpg_vec.clear();
    jpg_vec.extend_from_slice(transformed);
    if let Some(out) = lossless_subsamp_out {
        *out = if tmeta.subsamp_label.is_empty() { "Unknown" } else { tmeta.subsamp_label };
    }
    Ok(None)
}

fn resize_image_to_encoder_buffer(
    source: &DecodedImage, target: ImageSize, scratch: &mut Vec<u8>,
    encoder: &mut JpegEncoder, quality: i32, candidate: &EncodeCandidate,
) -> Result<usize, String> {
    if !(MIN_JPEG_QUALITY..=MAX_JPEG_QUALITY).contains(&quality) {
        return Err("Image Error: JPEG quality value is outside the supported range.".to_string());
    }
    print_encode_progress(
        encoder,
        ProgressSnapshot {
            phase: "Resize",
            chroma: candidate.chroma,
            mode: candidate.mode,
            quality: Some(quality),
            width: target.width,
            height: target.height,
        },
    );
    encoder.charge(checked_pixel_count(source.size.width, source.size.height)? + checked_pixel_count(target.width, target.height)?)?;
    encoder.stats.resizes += 1;
    let buf_size = checked_pixel_buffer_size(target.width, target.height)?;
    scratch.clear();
    if scratch.capacity() < buf_size { scratch.reserve(buf_size); }

    let ok = unsafe {
        jpws_stbir_resize_uint8_srgb_rgb_with_arena(
            encoder.resize_arena.get_or_init(), source.pixels.as_ptr(), source.size.width, source.size.height,
            scratch.as_mut_ptr(), target.width, target.height,
        )
    };
    if ok == 0 { return Err("stbir_resize_uint8_srgb failed.".to_string()); }
    unsafe { scratch.set_len(buf_size) };
    compress_pixels_to_encoder_buffer(scratch, target, encoder, quality, candidate)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CandidateStatus { Reject, AcceptClean }

#[derive(Default)]
struct CandidateRejectionFlags { over_size_limit: bool, comment_block_close: bool, tail_unsuitable: bool, tail_decode_fatal: bool }

impl CandidateRejectionFlags {
    fn format_summary(&self) -> String {
        let reasons: Vec<&'static str> = [
            (self.over_size_limit, "exceeded output size limit"),
            (self.comment_block_close, "contained \"#>\" sequence"),
            (self.tail_unsuitable, "final scan unsuitable for tail embedding"),
            (self.tail_decode_fatal, "fatal JPEG decode error during tail embedding"),
        ].into_iter().filter_map(|(seen, label)| seen.then_some(label)).collect();
        if reasons.is_empty() { "no valid candidates were produced".to_string() } else { reasons.join(", ") }
    }
}

struct CandidateSearchState { embed_tail: bool, rejections: CandidateRejectionFlags }
impl CandidateSearchState {
    fn new(embed_tail: bool) -> Self { Self { embed_tail, rejections: CandidateRejectionFlags::default() } }
}

fn evaluate_owned_candidate(
    candidate: &mut Vec<u8>,
    size: ImageSize,
    encoder: &mut JpegEncoder,
    state: &mut CandidateSearchState,
    candidate_progress: Option<ProgressSnapshot>,
) -> Result<CandidateStatus, String> {
    if candidate.len() > encoder.max_encoded_size {
        state.rejections.over_size_limit = true;
        return Ok(CandidateStatus::Reject);
    }
    if contains_comment_block_close(candidate) {
        state.rejections.comment_block_close = true;
        return Ok(CandidateStatus::Reject);
    }
    if !candidate.starts_with(&CLEAN_JFIF_SIG) {
        replace_leading_metadata_with_clean_jfif(candidate)?;
        if candidate.len() > encoder.max_encoded_size {
            state.rejections.over_size_limit = true;
            return Ok(CandidateStatus::Reject);
        }
        if contains_comment_block_close(candidate) {
            state.rejections.comment_block_close = true;
            return Ok(CandidateStatus::Reject);
        }
    }

    if !state.embed_tail {
        encoder.stats.final_width = size.width;
        encoder.stats.final_height = size.height;
        if let Some(snap) = candidate_progress { render_final_progress(encoder, snap); }
        return Ok(CandidateStatus::AcceptClean);
    }

    encoder.charge(checked_pixel_count(size.width, size.height)?)?;
    encoder.stats.inspections += 1;

    let mut embedded = embed_refinement_tail(candidate);
    match embedded.status {
        TailEmbedStatus::FatalError => {
            state.rejections.tail_decode_fatal = true;
            return Ok(CandidateStatus::Reject);
        }
        TailEmbedStatus::CommentCloseCollision => {
            state.rejections.comment_block_close = true;
            return Ok(CandidateStatus::Reject);
        }
        TailEmbedStatus::Unsuitable => {
            state.rejections.tail_unsuitable = true;
            return Ok(CandidateStatus::Reject);
        }
        TailEmbedStatus::Ok => {}
    }

    replace_leading_metadata_with_clean_jfif(&mut embedded.bytes)?;
    if embedded.bytes.len() > encoder.max_encoded_size {
        state.rejections.over_size_limit = true;
        return Ok(CandidateStatus::Reject);
    }
    if !has_valid_embedded_tail(&embedded.bytes) {
        state.rejections.tail_unsuitable = true;
        return Ok(CandidateStatus::Reject);
    }

    encoder.stats.final_width = size.width;
    encoder.stats.final_height = size.height;
    *candidate = embedded.bytes;
    if let Some(snap) = candidate_progress { render_final_progress(encoder, snap); }
    Ok(CandidateStatus::AcceptClean)
}

fn evaluate_encoder_buffer(
    encoder: &mut JpegEncoder, jpeg_size: usize, size: ImageSize, accepted_out: &mut Vec<u8>,
    state: &mut CandidateSearchState, candidate_progress: Option<ProgressSnapshot>,
) -> Result<CandidateStatus, String> {
    if jpeg_size > encoder.max_encoded_size {
        state.rejections.over_size_limit = true;
        return Ok(CandidateStatus::Reject);
    }
    {
        let slice = unsafe { std::slice::from_raw_parts(encoder.buffer.data, jpeg_size) };
        if contains_comment_block_close(slice) {
            state.rejections.comment_block_close = true;
            return Ok(CandidateStatus::Reject);
        }
    }
    let mut candidate = unsafe { std::slice::from_raw_parts(encoder.buffer.data, jpeg_size) }.to_vec();
    let status = evaluate_owned_candidate(&mut candidate, size, encoder, state, candidate_progress)?;
    if status == CandidateStatus::AcceptClean {
        *accepted_out = candidate;
    }
    Ok(status)
}

fn recompress_same_dimensions_until_comment_block_free(
    image: &mut Vec<u8>, source: &DecodedImage, encoder: &mut JpegEncoder, state: &mut CandidateSearchState, start_quality: i32,
) -> Result<bool, String> {
    let mut q = start_quality;
    while q >= MIN_SAME_DIMENSION_QUALITY {
        let mut last_size = 0usize;
        for cand in encode_candidates(q) {
            let snap = ProgressSnapshot {
                phase: "Recompress",
                chroma: cand.chroma,
                mode: cand.mode,
                quality: Some(q),
                width: source.size.width,
                height: source.size.height,
            };
            print_encode_progress(encoder, snap);
            last_size = compress_pixels_to_encoder_buffer(&source.pixels, source.size, encoder, q, cand)?;
            if evaluate_encoder_buffer(encoder, last_size, source.size, image, state, Some(snap))? == CandidateStatus::AcceptClean {
                return Ok(true);
            }
            if should_skip_alternate_dct(last_size, encoder.max_encoded_size) { break; }
        }
        q -= quality_step_for_encoded_size(last_size, encoder.max_encoded_size, q);
    }
    Ok(false)
}

fn resize_quality_for_attempt(attempt: i32) -> i32 {
    (START_QUALITY - ((attempt - 1) / 15) * 2).clamp(MIN_JPEG_QUALITY, MAX_JPEG_QUALITY)
}

fn resize_until_comment_block_free(
    image: &mut Vec<u8>, source: &DecodedImage, encoder: &mut JpegEncoder, state: &mut CandidateSearchState,
) -> Result<bool, String> {
    let max_attempts = max_resize_attempts_for_source(source.size);
    let mut scratch = Vec::new();
    let mut attempt = 1;
    while attempt <= max_attempts {
        let target = resized_image_size(source.size, decrease_dims_for_resize_attempt(source.size, attempt)).ok_or_else(|| {
            "Image Compatibility Error: Unable to remove close-comment block sequences within the output size limit without shrinking below the 400px minimum.".to_string()
        })?;
        let q = resize_quality_for_attempt(attempt);
        let cands = encode_candidates(q);
        let cand = &cands[(attempt as usize - 1) % cands.len()];
        let snap = ProgressSnapshot {
            phase: "Resize",
            chroma: cand.chroma,
            mode: cand.mode,
            quality: Some(q),
            width: target.width,
            height: target.height,
        };
        let sz = resize_image_to_encoder_buffer(source, target, &mut scratch, encoder, q, cand)?;
        if evaluate_encoder_buffer(encoder, sz, target, image, state, Some(snap))? == CandidateStatus::AcceptClean {
            return Ok(true);
        }
        attempt += resize_attempt_step_for_encoded_size(sz, encoder.max_encoded_size, attempt, max_attempts);
    }
    Ok(false)
}

pub fn ensure_image_compatible(image: &mut Vec<u8>, max_encoded_size: usize, embed_tail: bool) -> Result<(), String> {
    ensure_image_compatible_with_stats(image, max_encoded_size, embed_tail, None)
}

pub fn ensure_image_compatible_with_stats(
    image: &mut Vec<u8>, max_encoded_size: usize, embed_tail: bool, mut stats_out: Option<&mut JpegPipelineStats>,
) -> Result<(), String> {
    if image.len() < MIN_PROCESSABLE_JPEG_SIZE {
        return Err("Image File Error: Image too small to process.".to_string());
    }
    let env_limit = std::env::var("JPWS_MAX_PIXEL_WORK").ok();
    let mut encoder = JpegEncoder::new(max_encoded_size, pixel_work_limit(env_limit.as_deref())?);
    let result = ensure_image_compatible_inner(image, &mut encoder, embed_tail);
    if encoder.terminal && let Some(snap) = encoder.pending_terminal_progress.take() {
        render_encode_progress(&mut encoder, snap);
    }
    if let Some(out) = stats_out.as_deref_mut() { *out = encoder.stats; }
    result
}

fn ensure_image_compatible_inner(image: &mut Vec<u8>, encoder: &mut JpegEncoder, embed_tail: bool) -> Result<(), String> {
    let initial = read_jpeg_header(image, "Image Error")?;
    let initial_size = initial.size;

    let _ = writeln!(std::io::stdout(), "\nChecking cover image for comment-block close sequences \"#>\" (0x23, 0x3E).\n");
    let _ = writeln!(std::io::stdout(), "Image will be progressively recompressed first; dimensions will only be reduced if needed.\n");

    let xop = exif_orientation(image).map(get_transform_op).unwrap_or(TJXOP_NONE);
    let oriented_size = if is_axis_swapping_transform(xop) {
        ImageSize { width: initial_size.height, height: initial_size.width }
    } else {
        initial_size
    };
    let mut search_state = CandidateSearchState::new(embed_tail);
    let mut start_q = START_QUALITY;

    let source = if compressed_scan_byte_count(image) >= SKIP_LOSSLESS_SCAN_BYTES {
        let mut decoded = decode_jpeg(image, encoder, initial_size)?;
        if xop != TJXOP_NONE {
            encoder.charge(checked_pixel_count(decoded.size.width, decoded.size.height)?)?;
            decoded = orient_pixels(decoded, xop)?;
        }
        decoded
    } else {
        let mut lossless_subsamp = "Unknown";
        let oriented_source = optimize_image(image, encoder, initial, xop, Some(&mut lossless_subsamp))?;
        replace_leading_metadata_with_clean_jfif(image)?;
        let initial_snap = if oriented_source.is_some() {
            let cand = &encode_candidates(START_QUALITY)[0];
            ProgressSnapshot {
                phase: "Recompress",
                chroma: cand.chroma,
                mode: cand.mode,
                quality: Some(START_QUALITY),
                width: oriented_size.width,
                height: oriented_size.height,
            }
        } else {
            ProgressSnapshot {
                phase: "Optimize",
                chroma: lossless_subsamp,
                mode: "Lossless",
                quality: None,
                width: oriented_size.width,
                height: oriented_size.height,
            }
        };
        if evaluate_owned_candidate(image, oriented_size, encoder, &mut search_state, Some(initial_snap))? == CandidateStatus::AcceptClean {
            return Ok(());
        }
        match oriented_source {
            Some(oriented) => {
                start_q = START_QUALITY - quality_step_for_encoded_size(image.len(), encoder.max_encoded_size, START_QUALITY);
                oriented
            }
            None => decode_jpeg(image, encoder, oriented_size)?,
        }
    };

    if recompress_same_dimensions_until_comment_block_free(image, &source, encoder, &mut search_state, start_q)? { return Ok(()); }
    if resize_until_comment_block_free(image, &source, encoder, &mut search_state)? { return Ok(()); }

    if encoder.terminal && let Some(snap) = encoder.pending_terminal_progress.take() {
        render_encode_progress(encoder, snap);
    }
    let _ = writeln!(std::io::stderr(), "\n\nImage Compatibility Error:\n\nNo cover candidate passed all compatibility checks ({}).", search_state.rejections.format_summary());
    Err("Try another image or use an editor such as GIMP to manually reduce (scale) image dimensions.".to_string())
}

pub fn ensure_image_compatible_default(image: &mut Vec<u8>) -> Result<(), String> {
    ensure_image_compatible(image, MAX_IMAGE_FILE_SIZE, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_jpeg_auto(jpg: &[u8], enc: &mut JpegEncoder) -> Result<DecodedImage, String> {
        let size = read_jpeg_size(jpg, "Image Error")?;
        decode_jpeg(jpg, enc, size)
    }

    fn optimize_image_auto(jpg: &mut Vec<u8>, enc: &mut JpegEncoder) -> Result<Option<DecodedImage>, String> {
        let header = read_jpeg_header(jpg, "Image Error")?;
        let xop = exif_orientation(jpg).map(get_transform_op).unwrap_or(TJXOP_NONE);
        optimize_image(jpg, enc, header, xop, None)
    }

    fn make_exif_app1_segment(orientation: u16) -> Vec<u8> {
        let mut seg = vec![
            0xFF, 0xE1, 0x00, 0x22, b'E', b'x', b'i', b'f', 0, 0,
            b'I', b'I', 0x2A, 0, 8, 0, 0, 0, 1, 0, 0x12, 1, 3, 0, 1, 0, 0, 0,
        ];
        seg.extend_from_slice(&orientation.to_le_bytes());
        seg.extend_from_slice(&[0; 6]);
        seg
    }

    #[test]
    fn finds_comment_close() {
        assert!(contains_comment_block_close(&[0x23, 0x3E]));
        assert!(contains_comment_block_close(&[0x00, 0x23, 0x3E, 0xFF]));
        assert!(contains_comment_block_close(&[0xFF, 0x00, 0x23, 0x3E]));
    }

    #[test]
    fn no_false_close() {
        for b in [&[][..], &[0x23], &[0x23, 0x00, 0x3E], &[0x00, 0x3E, 0x23]] {
            assert!(!contains_comment_block_close(b));
        }
    }

    #[test]
    fn segment_walker_finds_dqt_and_stops_on_sos_eoi_and_stray_soi() {
        let jpg = [
            0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x08, 0x4A, 0x46, 0x49, 0x46, 0x00, 0x01,
            0xFF, 0xDB, 0x00, 0x06, 0x01, 0x02, 0x03, 0x04, 0xFF, 0xDA, 0x00, 0x04, 0xAA, 0xBB,
        ];
        assert_eq!(find_jpeg_header_segment(&jpg, |s| s.marker == JPEG_MARKER_DQT).unwrap().payload_size, 4);
        assert!(find_jpeg_header_segment(&jpg, |s| s.marker == 0xFE).is_none());
        assert!(find_jpeg_header_segment(&[0xFF, 0xD8, 0xFF, 0xD9, 0xFF, 0xDB, 0x00, 0x04, 0, 0], |s| s.marker == JPEG_MARKER_DQT).is_none());
        assert!(find_jpeg_header_segment(&[0xFF, 0xD8, 0xFF, 0xD8, 0xFF, 0xDB, 0x00, 0x04, 0, 0], |s| s.marker == JPEG_MARKER_DQT).is_none());
    }

    #[test]
    fn has_valid_embedded_tail_respects_scan_boundaries_and_trailer() {
        let scan = vec![
            0xFF, 0xD8, 0xFF, 0xE1, 0x00, 0x06, 0xFF, 0xDA, 0xFF, 0xD9,
            0xFF, 0xDA, 0x00, 0x02, 0x11, 0x22, 0x23, 0x3E, 0x0D, 0x23, 0x00, 0x00, 0x07,
            0xFF, 0xD9,
        ];
        assert!(has_valid_embedded_tail(&scan));

        let mut dup_app = scan.clone();
        dup_app[6] = 0x23; dup_app[7] = 0x3E;
        assert!(!has_valid_embedded_tail(&dup_app));

        let mut restart_after = scan.clone();
        restart_after[20] = 0xFF; restart_after[21] = 0xD0;
        assert!(!has_valid_embedded_tail(&restart_after));

        let mut lf_after = scan.clone();
        lf_after[21] = 0x0A;
        assert!(!has_valid_embedded_tail(&lf_after));

        let mut cr_after = scan.clone();
        cr_after[21] = 0x0D;
        assert!(!has_valid_embedded_tail(&cr_after));

        let mut bad_tail = scan.clone();
        bad_tail[18] = 0x0A;
        assert!(!has_valid_embedded_tail(&bad_tail));

        let mut truncated = scan;
        truncated.pop();
        assert!(!has_valid_embedded_tail(&truncated));
    }

    #[test]
    fn orient_pixels_in_place_and_tiled_match_reference_on_non_tile_aligned_grid() {
        let (w, h) = (73i32, 47i32);
        let mut src = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h { for x in 0..w { src.extend_from_slice(&[x as u8, y as u8, (x * 3 + y * 5) as u8]); } }
        for orientation in 1u16..=8 {
            let out = orient_pixels(DecodedImage { size: ImageSize { width: w, height: h }, pixels: src.clone() }, get_transform_op(orientation)).unwrap();
            let (swap, fx, fy) = (orientation >= 5, matches!(orientation, 2 | 3 | 6 | 7), matches!(orientation, 3 | 4 | 7 | 8));
            assert_eq!((out.size.width, out.size.height), if swap { (h, w) } else { (w, h) });
            for y in 0..h {
                for x in 0..w {
                    let (u, v) = if swap { (y, x) } else { (x, y) };
                    let (tx, ty) = (if fx { out.size.width - 1 - u } else { u }, if fy { out.size.height - 1 - v } else { v });
                    let (so, to) = (((y * w + x) * 3) as usize, ((ty * out.size.width + tx) * 3) as usize);
                    assert_eq!(&out.pixels[to..to + 3], &src[so..so + 3]);
                }
            }
        }
    }

    #[test]
    fn in_place_clean_jfif_handles_exact_shrink_and_grow() {
        let mut enc = JpegEncoder::new(MAX_IMAGE_FILE_SIZE, None);
        let mut base = Vec::new();
        compress_pixels_to_jpeg(&mut base, &vec![128u8; 400 * 400 * 3], ImageSize { width: 400, height: 400 }, &mut enc, 90, &encode_candidates(90)[0]).unwrap();
        let dqt = find_required_dqt_offset(&base).unwrap();
        assert_eq!(dqt, CLEAN_JFIF_SIG.len());

        let mut exact = base.clone();
        replace_leading_metadata_with_clean_jfif(&mut exact).unwrap();
        assert_eq!(exact, base);

        let mut padded = base.clone();
        padded.splice(2..2, [0xFF, 0xE1, 0x00, 0x0A, 1, 2, 3, 4, 5, 6, 7, 8]);
        replace_leading_metadata_with_clean_jfif(&mut padded).unwrap();
        assert_eq!(padded, base);

        let mut bare = vec![0xFF, 0xD8];
        bare.extend_from_slice(&base[dqt..]);
        replace_leading_metadata_with_clean_jfif(&mut bare).unwrap();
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
        assert_eq!(resize_attempt_step_for_encoded_size(300_000, MAX_IMAGE_FILE_SIZE, 1, 300), 1);
        assert_eq!(resize_attempt_step_for_encoded_size(600_000, MAX_IMAGE_FILE_SIZE, 1, 300), 4);
        assert_eq!(resize_attempt_step_for_encoded_size(900_000, MAX_IMAGE_FILE_SIZE, 1, 300), 10);
        assert_eq!(resize_attempt_step_for_encoded_size(2_000_000, MAX_IMAGE_FILE_SIZE, 1, 300), 24);
        assert_eq!(resize_attempt_step_for_encoded_size(2_000_000, MAX_IMAGE_FILE_SIZE, 290, 300), 10);
    }

    #[test]
    fn resize_step_scaling_spans_high_res_to_floor() {
        assert_eq!(max_resize_attempts_for_source(ImageSize { width: 400, height: 410 }), 0);
        assert_eq!(max_resize_attempts_for_source(ImageSize { width: 512, height: 512 }), 112);
        assert_eq!(decrease_dims_for_resize_attempt(ImageSize { width: 512, height: 512 }, 112), 112);
        let big = ImageSize { width: 4000, height: 3000 };
        assert_eq!(max_resize_attempts_for_source(big), MAX_RESIZE_ATTEMPTS);
        assert_eq!(decrease_dims_for_resize_attempt(big, 1), 1);
        assert_eq!(decrease_dims_for_resize_attempt(big, MAX_RESIZE_ATTEMPTS), 2600);
        let mut prev = 0;
        for a in 1..=MAX_RESIZE_ATTEMPTS {
            let cur = decrease_dims_for_resize_attempt(big, a);
            assert!(cur > prev);
            prev = cur;
        }
    }

    #[test]
    fn pixel_work_limit_parsing() {
        assert_eq!(pixel_work_limit(None).unwrap(), Some(DEFAULT_MAX_PIXEL_WORK));
        assert_eq!(pixel_work_limit(Some("0")).unwrap(), None);
        assert_eq!(pixel_work_limit(Some("250000000")).unwrap(), Some(250_000_000));
        for bad in ["", "-1", "+1", "1x", " 1", "184467440737095516160"] {
            assert!(pixel_work_limit(Some(bad)).is_err());
        }
    }

    #[test]
    fn truncated_high_dim_cover_aborts_on_warning() {
        let mut enc = JpegEncoder::new(MAX_IMAGE_FILE_SIZE, None);
        let mut truncated = Vec::new();
        compress_pixels_to_jpeg(&mut truncated, &vec![128u8; 400 * 400 * 3], ImageSize { width: 400, height: 400 }, &mut enc, 90, &encode_candidates(90)[0]).unwrap();
        let sof = find_jpeg_header_segment(&truncated, |s| s.marker == 0xC0 || s.marker == 0xC2).unwrap();
        truncated[sof.payload_offset + 1..sof.payload_offset + 3].copy_from_slice(&2000u16.to_be_bytes());
        truncated[sof.payload_offset + 3..sof.payload_offset + 5].copy_from_slice(&2000u16.to_be_bytes());
        assert!(decode_jpeg_auto(&truncated, &mut enc).is_err());
        assert!(optimize_image_auto(&mut truncated, &mut enc).is_err());
    }

    #[test]
    fn exif_orientation_little_endian() {
        let mut jpg = vec![0xFF, 0xD8];
        jpg.extend_from_slice(&make_exif_app1_segment(6));
        jpg.extend_from_slice(&[0xFF, 0xDB, 0x00, 0x04, 0, 0, 0xFF, 0xDA, 0x00, 0x04, 0, 0]);
        assert_eq!(exif_orientation(&jpg), Some(6));
    }

    #[test]
    fn exif_orientation_no_exif() {
        assert_eq!(exif_orientation(&[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0, 0]), None);
    }

    #[test]
    fn transform_op_mapping() {
        for (o, op) in [
            (0, TJXOP_NONE), (1, TJXOP_NONE), (2, TJXOP_HFLIP), (3, TJXOP_ROT180), (4, TJXOP_VFLIP),
            (5, TJXOP_TRANSPOSE), (6, TJXOP_ROT90), (7, TJXOP_TRANSVERSE), (8, TJXOP_ROT270), (9, TJXOP_NONE),
        ] {
            assert_eq!(get_transform_op(o), op);
        }
    }

    #[test]
    fn rejects_small_dimensions() {
        let err = validate_image_dimensions(399, 500).unwrap_err();
        assert!(err.starts_with("Image Error: Dimensions are too small.") && err.contains("400px"));
    }

    #[test]
    fn rejects_large_dimensions() {
        assert!(validate_image_dimensions(8193, 500).unwrap_err().contains("8192px"));
    }

    #[test]
    fn decode_header_of_real_jpeg() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/pwsh_scripts/G9RVg_rWEAAZXrk.jpeg");
        if let Ok(jpg) = std::fs::read(path) {
            let sz = read_jpeg_size(&jpg, "Image Error").unwrap();
            assert_eq!((sz.width, sz.height), (870, 648));
        }
    }

    #[test]
    fn all_exif_orientations_across_subsamplings() {
        let mut seed_enc = JpegEncoder::new(MAX_IMAGE_FILE_SIZE, None);
        for subsamp in [TJSAMP_444, TJSAMP_422, TJSAMP_420, TJSAMP_440, TJSAMP_411, TJSAMP_GRAY] {
            for (w, h) in [(512, 512), (510, 511)] {
                let mut pixels = vec![0u8; (w * h * 3) as usize];
                for y in 0..h {
                    for x in 0..w {
                        let v = (20 + x * 100 / w + y * 80 / h) as u8;
                        let off = ((y * w + x) * 3) as usize;
                        pixels[off..off + 3].copy_from_slice(&[v; 3]);
                    }
                }
                let mut base = Vec::new();
                let cand = EncodeCandidate { subsamp, flags: TJFLAG_PROGRESSIVE, chroma: "test", mode: "Test" };
                compress_pixels_to_jpeg(&mut base, &pixels, ImageSize { width: w, height: h }, &mut seed_enc, 92, &cand).unwrap();
                for orientation in 1u16..=8 {
                    let mut jpg = base.clone();
                    jpg.splice(2..2, make_exif_app1_segment(orientation));
                    ensure_image_compatible(&mut jpg, MAX_IMAGE_FILE_SIZE, true).unwrap();
                    assert!(exif_orientation(&jpg).is_none() && has_valid_embedded_tail(&jpg));
                    let dec = decode_jpeg_auto(&jpg, &mut seed_enc).unwrap();
                    assert_eq!((dec.size.width, dec.size.height), if orientation >= 5 { (h, w) } else { (w, h) });
                    assert!(!crate::jpeg_warning_check::inspect_jpeg_full_decode(&jpg).has_unsafe_tail_warning());
                }
            }
        }
    }

    #[test]
    fn no_duplicate_q97_encoding_on_pixel_fallback() {
        let (w, h) = (510i32, 511i32);
        let pixels_per_op = (w * h) as usize;
        let (mut pixels, mut state) = (vec![0u8; pixels_per_op * 3], 0xCAFEBABEu32);
        for b in &mut pixels { state = state.wrapping_mul(1664525).wrapping_add(1013904223); *b = (state >> 24) as u8; }
        let mut seed_enc = JpegEncoder::new(MAX_IMAGE_FILE_SIZE, None);
        let mut base = Vec::new();
        compress_pixels_to_jpeg(
            &mut base, &pixels, ImageSize { width: w, height: h }, &mut seed_enc, 95,
            &EncodeCandidate { subsamp: TJSAMP_420, flags: TJFLAG_PROGRESSIVE, chroma: "4:2:0", mode: "Test" },
        ).unwrap();
        base.splice(2..2, make_exif_app1_segment(6));

        let mut probe = base.clone();
        let oriented = optimize_image_auto(&mut probe, &mut seed_enc).unwrap().unwrap();
        let mut q96 = Vec::new();
        compress_pixels_to_jpeg(&mut q96, &oriented.pixels, oriented.size, &mut seed_enc, 96, &encode_candidates(96)[0]).unwrap();
        assert!(q96.len() < probe.len());

        if !contains_comment_block_close(&q96) {
            let mut enc = JpegEncoder::new(q96.len(), Some(4 * pixels_per_op));
            let mut run = base;
            let oriented_src = optimize_image_auto(&mut run, &mut enc).unwrap().unwrap();
            let start_q = START_QUALITY - quality_step_for_encoded_size(run.len(), enc.max_encoded_size, START_QUALITY);
            assert!(recompress_same_dimensions_until_comment_block_free(&mut run, &oriented_src, &mut enc, &mut CandidateSearchState::new(false), start_q).unwrap());
            assert_eq!(enc.remaining_pixel_work, Some(0));
            assert_eq!(run, q96);
        }
    }

    #[test]
    fn entropy_scan_count_ignores_trailing_bytes() {
        let mut enc = JpegEncoder::new(MAX_IMAGE_FILE_SIZE, None);
        let mut jpg = Vec::new();
        compress_pixels_to_jpeg(&mut jpg, &vec![128u8; 408 * 408 * 3], ImageSize { width: 408, height: 408 }, &mut enc, 90, &encode_candidates(90)[0]).unwrap();
        let base_count = compressed_scan_byte_count(&jpg);
        assert!(base_count > 0 && base_count < jpg.len());
        let mut with_trailer = jpg;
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
        assert!(checked_tj_buffer_len(&buf, 65).unwrap_err().contains("buffer capacity"));

        let summary = CandidateRejectionFlags { over_size_limit: true, comment_block_close: false, tail_unsuitable: true, tail_decode_fatal: false }.format_summary();
        assert!(summary.contains("output size limit") && summary.contains("tail embedding") && !summary.contains("\"#>\"" ));
    }

    #[test]
    fn tail_embedding_inspection_budget_and_stats() {
        let sz = ImageSize { width: 408, height: 408 };
        let n = (sz.width * sz.height) as usize;
        let mut pixels = vec![0u8; n * 3];
        for y in 0..sz.height {
            for x in 0..sz.width {
                let v = (20 + x * 100 / sz.width + y * 80 / sz.height) as u8;
                let off = ((y * sz.width + x) * 3) as usize;
                pixels[off..off + 3].copy_from_slice(&[v; 3]);
            }
        }
        let src = DecodedImage { size: sz, pixels };
        let mut seed_enc = JpegEncoder::new(MAX_IMAGE_FILE_SIZE, None);
        let mut jpg = Vec::new();
        compress_pixels_to_jpeg(&mut jpg, &src.pixels, src.size, &mut seed_enc, 90, &encode_candidates(90)[0]).unwrap();

        let mut limited = JpegEncoder::new(MAX_IMAGE_FILE_SIZE, Some(n - 1));
        assert!(evaluate_owned_candidate(&mut jpg.clone(), sz, &mut limited, &mut CandidateSearchState::new(true), None).unwrap_err().contains("budget exhausted"));
        assert_eq!(limited.stats.inspections, 0);

        let mut exact = JpegEncoder::new(MAX_IMAGE_FILE_SIZE, Some(n));
        let mut embedded = jpg.clone();
        assert_eq!(
            evaluate_owned_candidate(&mut embedded, sz, &mut exact, &mut CandidateSearchState::new(true), None).unwrap(),
            CandidateStatus::AcceptClean
        );
        assert_eq!((exact.remaining_pixel_work, exact.stats.inspections), (Some(0), 1));
        assert!(has_valid_embedded_tail(&embedded));
        assert!(!crate::jpeg_warning_check::inspect_jpeg_full_decode(&embedded).has_unsafe_tail_warning());

        let mut stats = JpegPipelineStats::default();
        ensure_image_compatible_with_stats(&mut jpg, MAX_IMAGE_FILE_SIZE, true, Some(&mut stats)).unwrap();
        assert_eq!((stats.final_width, stats.final_height), (408, 408));
        assert!(stats.transforms + stats.encodes >= 1 && stats.inspections >= 1);
        assert!(stats.first_fallback_pos.is_none());
        assert!(has_valid_embedded_tail(&jpg));
        assert!(!crate::jpeg_warning_check::inspect_jpeg_full_decode(&jpg).has_unsafe_tail_warning());

        // Solid flat cover must be rejected when tail embedding is enabled.
        let mut flat = Vec::new();
        compress_pixels_to_jpeg(&mut flat, &vec![128u8; 400 * 400 * 3], ImageSize { width: 400, height: 400 }, &mut seed_enc, 90, &encode_candidates(90)[0]).unwrap();
        assert!(ensure_image_compatible(&mut flat, MAX_IMAGE_FILE_SIZE, true).is_err());

        // Verify subsamp_label metadata matches all standard subsamplings.
        for (subsamp, expected) in [
            (TJSAMP_444, "4:4:4"), (TJSAMP_422, "4:2:2"), (TJSAMP_420, "4:2:0"),
            (TJSAMP_440, "4:4:0"), (TJSAMP_411, "4:1:1"), (TJSAMP_GRAY, "Grayscale"),
        ] {
            let mut probe = Vec::new();
            compress_pixels_to_jpeg(
                &mut probe, &src.pixels, src.size, &mut seed_enc, 90,
                &EncodeCandidate { subsamp, flags: TJFLAG_PROGRESSIVE, chroma: expected, mode: "Test" },
            ).unwrap();
            let meta = read_jpeg_header_metadata(&probe);
            assert!(meta.ok && meta.has_standard_subsamp && meta.subsamp_label == expected);
        }
    }

    #[test]
    fn raw_rgb_resizer_matches_v250_reference_digests() {
        fn fnv1a64(buf: &[u8]) -> u64 {
            buf.iter().fold(14695981039346656037u64, |h, &b| (h ^ u64::from(b)).wrapping_mul(1099511628211))
        }
        fn make_pattern(w: usize, h: usize, seed: u32) -> Vec<u8> {
            let mut buf = vec![0u8; w * h * 3];
            if seed == 1 {
                for y in 0..h {
                    for x in 0..w {
                        let i = (y * w + x) * 3;
                        buf[i] = if ((x ^ y) & 1) != 0 { 255 } else { 0 };
                        buf[i + 1] = match (x + y) % 3 { 0 => 254, 1 => 1, _ => 128 };
                        buf[i + 2] = ((x * 29 + y * 53) & 255) as u8;
                    }
                }
                return buf;
            }
            let mut s = seed;
            for b in &mut buf { s = s.wrapping_mul(1664525).wrapping_add(1013904223); *b = (s >> 24) as u8; }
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
            assert_ne!(unsafe { jpws_stbir_resize_uint8_srgb_rgb_with_arena(arena, input.as_ptr(), iw as c_int, ih as c_int, output.as_mut_ptr(), ow as c_int, oh as c_int) }, 0, "{name}");
            let target = if cfg!(jpws_stbir_fma) { expected_fma } else { expected };
            assert_eq!(fnv1a64(&output), target, "{name}");
        }

        let small = vec![128u8; 4 * 4 * 3];
        let mut small_out = vec![0u8; 4 * 4 * 3];
        for (iw, ih, ow, oh) in [(4, 4, 4, 4), (4, 4, 4, 2), (2, 2, 4, 4), (8193, 4, 4, 2), (4, 8193, 2, 4000)] {
            assert_eq!(unsafe { jpws_stbir_resize_uint8_srgb_rgb_with_arena(arena, small.as_ptr(), iw, ih, small_out.as_mut_ptr(), ow, oh) }, 0);
        }
        let tall_in = vec![128u8; 16 * 4000 * 3];
        let mut short_out = vec![0u8; 8 * 100 * 3];
        assert_eq!(unsafe { jpws_stbir_resize_uint8_srgb_rgb_with_arena(arena, tall_in.as_ptr(), 16, 4000, short_out.as_mut_ptr(), 8, 100) }, 0);
        unsafe { jpws_stbir_arena_destroy(arena) };
    }

    #[test]
    fn vendored_stb_header_matches_cpp_copy_when_present() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let cpp = dir.join("../src/stb_image/include/stb_image_resize2.h");
        if cpp.is_file() {
            assert_eq!(std::fs::read(dir.join("src/stb_image/include/stb_image_resize2.h")).unwrap(), std::fs::read(&cpp).unwrap());
        }
    }

    unsafe extern "C" {
        fn jpws_test_encode_custom_sampling_jpeg(
            pixels: *const u8, width: c_int, height: c_int,
            h0: c_int, v0: c_int, h1: c_int, v1: c_int, h2: c_int, v2: c_int, grayscale: c_int,
            out_buf: *mut *mut u8, out_size: *mut c_ulong,
        ) -> c_int;
        fn jpws_test_free(ptr: *mut c_void);
    }

    fn asymmetric_rgb_image(size: ImageSize) -> DecodedImage {
        let mut pixels = vec![0u8; (size.width * size.height * 3) as usize];
        for y in 0..size.height {
            for x in 0..size.width {
                let off = ((y * size.width + x) * 3) as usize;
                pixels[off] = (30 + x * 180 / size.width) as u8;
                pixels[off + 1] = (40 + y * 170 / size.height) as u8;
                pixels[off + 2] = (220 - (x * 90 / size.width) - (y * 90 / size.height)) as u8;
            }
        }
        DecodedImage { size, pixels }
    }

    fn encode_custom_sampling_jpeg(
        src: &DecodedImage, h0: i32, v0: i32, h1: i32, v1: i32, h2: i32, v2: i32, grayscale: bool,
    ) -> Vec<u8> {
        let (mut buf, mut sz) = (std::ptr::null_mut::<u8>(), 0 as c_ulong);
        let rc = unsafe {
            jpws_test_encode_custom_sampling_jpeg(
                src.pixels.as_ptr(), src.size.width, src.size.height,
                h0, v0, h1, v1, h2, v2, i32::from(grayscale), &mut buf, &mut sz,
            )
        };
        assert_eq!(rc, 0);
        assert!(!buf.is_null() && sz > 0);
        let out = unsafe { std::slice::from_raw_parts(buf, sz as usize) }.to_vec();
        unsafe { jpws_test_free(buf.cast::<c_void>()) };
        out
    }

    fn assert_corners_match(actual: &DecodedImage, expected: &DecodedImage) {
        assert_eq!((actual.size.width, actual.size.height), (expected.size.width, expected.size.height));
        let (w, h) = (actual.size.width, actual.size.height);
        for y in [16, h / 2, h - 17] {
            for x in [16, w / 2, w - 17] {
                let off = ((y * w + x) * 3) as usize;
                for c in 0..3 {
                    let diff = (i32::from(actual.pixels[off + c]) - i32::from(expected.pixels[off + c])).abs();
                    assert!(diff <= 12, "pixel diff {diff} at ({x},{y}) ch {c}");
                }
            }
        }
    }

    #[test]
    fn actual_sampling_factors_determine_transform_eligibility() {
        assert!(transform_is_perfect(TJXOP_HFLIP, ImageSize { width: 504, height: 408 }, 8, 8));
        assert!(!transform_is_perfect(TJXOP_HFLIP, ImageSize { width: 504, height: 408 }, 16, 8));
        assert!(transform_is_perfect(TJXOP_HFLIP, ImageSize { width: 512, height: 408 }, 16, 8));

        let mut dec_enc = JpegEncoder::new(MAX_IMAGE_FILE_SIZE, None);
        let img504 = asymmetric_rgb_image(ImageSize { width: 504, height: 408 });
        let img512 = asymmetric_rgb_image(ImageSize { width: 512, height: 408 });

        // 504x408 (2x1, 2x1, 2x1) EXIF 2 must take pixel fallback (actual MCU width is 16).
        let mut jpg = encode_custom_sampling_jpeg(&img504, 2, 1, 2, 1, 2, 1, false);
        jpg.splice(2..2, make_exif_app1_segment(2));
        let hdr = read_jpeg_header(&jpg, "Image Error").unwrap();
        assert_eq!((hdr.mcu_width, hdr.mcu_height), (16, 8));
        let expected = orient_pixels(decode_jpeg_auto(&jpg, &mut dec_enc).unwrap(), TJXOP_HFLIP).unwrap();
        let mut stats = JpegPipelineStats::default();
        ensure_image_compatible_with_stats(&mut jpg, MAX_IMAGE_FILE_SIZE, true, Some(&mut stats)).unwrap();
        assert_eq!(stats.transforms, 0);
        assert!(stats.decodes >= 1);
        assert!(exif_orientation(&jpg).is_none());
        assert!(has_valid_embedded_tail(&jpg));
        assert!(!crate::jpeg_warning_check::inspect_jpeg_full_decode(&jpg).has_unsafe_tail_warning());
        assert_corners_match(&decode_jpeg_auto(&jpg, &mut dec_enc).unwrap(), &expected);

        // 512x408 (2x1, 2x1, 2x1) EXIF 2 is MCU-aligned and transforms losslessly.
        let mut jpg512 = encode_custom_sampling_jpeg(&img512, 2, 1, 2, 1, 2, 1, false);
        jpg512.splice(2..2, make_exif_app1_segment(2));
        let expected512 = orient_pixels(decode_jpeg_auto(&jpg512, &mut dec_enc).unwrap(), TJXOP_HFLIP).unwrap();
        let mut stats512 = JpegPipelineStats::default();
        ensure_image_compatible_with_stats(&mut jpg512, MAX_IMAGE_FILE_SIZE, true, Some(&mut stats512)).unwrap();
        assert_eq!(stats512.transforms, 1);
        assert_corners_match(&decode_jpeg_auto(&jpg512, &mut dec_enc).unwrap(), &expected512);

        // Single-component grayscale always transforms with an 8x8 effective MCU
        // regardless of declared sampling factors (504x408 lossless; 505x408 pixel fallback).
        for (h0, v0) in [(2, 1), (4, 2)] {
            let mut gray = encode_custom_sampling_jpeg(&img504, h0, v0, 1, 1, 1, 1, true);
            gray.splice(2..2, make_exif_app1_segment(2));
            let ghdr = read_jpeg_header(&gray, "Image Error").unwrap();
            assert_eq!((ghdr.mcu_width, ghdr.mcu_height, ghdr.has_standard_subsamp), (8, 8, true));
            let expected_gray = orient_pixels(decode_jpeg_auto(&gray, &mut dec_enc).unwrap(), TJXOP_HFLIP).unwrap();
            let mut opt_enc = JpegEncoder::new(MAX_IMAGE_FILE_SIZE, None);
            assert!(optimize_image_auto(&mut gray, &mut opt_enc).unwrap().is_none());
            assert_eq!((opt_enc.stats.transforms, opt_enc.stats.decodes, opt_enc.stats.encodes), (1, 0, 0));
            assert_eq!(read_jpeg_header_metadata(&gray).color_family, JpegColorFamily::Grayscale);
            assert_corners_match(&decode_jpeg_auto(&gray, &mut dec_enc).unwrap(), &expected_gray);
        }
        {
            let img505 = asymmetric_rgb_image(ImageSize { width: 505, height: 408 });
            let mut gray505 = encode_custom_sampling_jpeg(&img505, 2, 1, 1, 1, 1, 1, true);
            gray505.splice(2..2, make_exif_app1_segment(2));
            let mut opt_enc = JpegEncoder::new(MAX_IMAGE_FILE_SIZE, None);
            assert!(optimize_image_auto(&mut gray505, &mut opt_enc).unwrap().is_some());
            assert_eq!((opt_enc.stats.transforms, opt_enc.stats.decodes, opt_enc.stats.encodes), (0, 1, 1));
        }

        // Valid scaled-chroma layouts accepted by TurboJPEG ((2x2,1x2,1x2) and (2x2,2x1,2x1))
        // must remain lossless when aligned to their 16x16 MCU, and fall back when unaligned.
        let img512x416 = asymmetric_rgb_image(ImageSize { width: 512, height: 416 });
        for (h0, v0, h1, v1, h2, v2) in [(2, 2, 1, 2, 1, 2), (2, 2, 2, 1, 2, 1)] {
            let base_aligned = encode_custom_sampling_jpeg(&img512x416, h0, v0, h1, v1, h2, v2, false);
            let hdr_a = read_jpeg_header(&base_aligned, "Image Error").unwrap();
            assert_eq!((hdr_a.mcu_width, hdr_a.mcu_height, hdr_a.has_standard_subsamp), (16, 16, true));
            for orientation in [2u16, 4, 6, 8] {
                let mut cur = base_aligned.clone();
                cur.splice(2..2, make_exif_app1_segment(orientation));
                let mut opt_enc = JpegEncoder::new(MAX_IMAGE_FILE_SIZE, None);
                assert!(optimize_image_auto(&mut cur, &mut opt_enc).unwrap().is_none());
                assert_eq!((opt_enc.stats.transforms, opt_enc.stats.decodes, opt_enc.stats.encodes), (1, 0, 0));
            }
            // 512x408: HFLIP (width 512 % 16 == 0) is lossless, VFLIP (height 408 % 16 != 0) falls back.
            let base_half = encode_custom_sampling_jpeg(&img512, h0, v0, h1, v1, h2, v2, false);
            let mut hflip = base_half.clone();
            hflip.splice(2..2, make_exif_app1_segment(2));
            let mut enc_h = JpegEncoder::new(MAX_IMAGE_FILE_SIZE, None);
            assert!(optimize_image_auto(&mut hflip, &mut enc_h).unwrap().is_none());
            assert_eq!((enc_h.stats.transforms, enc_h.stats.decodes), (1, 0));

            let mut vflip = base_half;
            vflip.splice(2..2, make_exif_app1_segment(4));
            let mut enc_v = JpegEncoder::new(MAX_IMAGE_FILE_SIZE, None);
            assert!(optimize_image_auto(&mut vflip, &mut enc_v).unwrap().is_some());
            assert_eq!((enc_v.stats.transforms, enc_v.stats.decodes), (0, 1));
        }

        for (h0, v0, h1, v1, h2, v2, gray) in [
            (2, 1, 2, 1, 2, 1, false),
            (1, 2, 1, 2, 1, 2, false),
            (3, 1, 3, 1, 3, 1, false),
            (2, 2, 2, 1, 2, 1, false),
            (2, 2, 1, 2, 1, 2, false),
            (4, 1, 2, 1, 2, 1, false),
            (2, 1, 1, 1, 1, 1, true),
        ] {
            let base = encode_custom_sampling_jpeg(&img504, h0, v0, h1, v1, h2, v2, gray);
            let decoded_base = decode_jpeg_auto(&base, &mut dec_enc).unwrap();
            for orientation in 1u16..=8 {
                let mut cur = base.clone();
                cur.splice(2..2, make_exif_app1_segment(orientation));
                ensure_image_compatible(&mut cur, MAX_IMAGE_FILE_SIZE, true).unwrap();
                assert!(exif_orientation(&cur).is_none() && has_valid_embedded_tail(&cur));
                assert!(!crate::jpeg_warning_check::inspect_jpeg_full_decode(&cur).has_unsafe_tail_warning());
                let exp = orient_pixels(DecodedImage { size: decoded_base.size, pixels: decoded_base.pixels.clone() }, get_transform_op(orientation)).unwrap();
                assert_corners_match(&decode_jpeg_auto(&cur, &mut dec_enc).unwrap(), &exp);
            }
        }
    }

    #[test]
    fn non_standard_sampling_layouts_are_accepted() {
        let mut dec_enc = JpegEncoder::new(MAX_IMAGE_FILE_SIZE, None);
        let img = asymmetric_rgb_image(ImageSize { width: 504, height: 408 });
        for (h0, v0, h1, v1, h2, v2) in [
            (1, 4, 1, 1, 1, 1),
            (1, 3, 1, 1, 1, 1),
            (3, 1, 1, 1, 1, 1),
            (3, 2, 1, 1, 1, 1),
            (2, 3, 1, 1, 1, 1),
            (2, 1, 1, 2, 1, 2),
            (2, 2, 2, 1, 1, 1),
        ] {
            let base = encode_custom_sampling_jpeg(&img, h0, v0, h1, v1, h2, v2, false);
            let hdr = read_jpeg_header(&base, "Image Error").unwrap();
            assert!(!hdr.has_standard_subsamp);
            assert_eq!((hdr.size.width, hdr.size.height), (504, 408));
            let decoded_base = decode_jpeg_auto(&base, &mut dec_enc).unwrap();
            for orientation in [1u16, 2, 6] {
                let mut cur = base.clone();
                if orientation != 1 { cur.splice(2..2, make_exif_app1_segment(orientation)); }
                let mut stats = JpegPipelineStats::default();
                ensure_image_compatible_with_stats(&mut cur, MAX_IMAGE_FILE_SIZE, true, Some(&mut stats)).unwrap();
                assert_eq!(stats.transforms, 0);
                assert!(stats.decodes >= 1);
                assert!(exif_orientation(&cur).is_none() && has_valid_embedded_tail(&cur));
                assert!(!crate::jpeg_warning_check::inspect_jpeg_full_decode(&cur).has_unsafe_tail_warning());
                let exp = orient_pixels(DecodedImage { size: decoded_base.size, pixels: decoded_base.pixels.clone() }, get_transform_op(orientation)).unwrap();
                assert_corners_match(&decode_jpeg_auto(&cur, &mut dec_enc).unwrap(), &exp);
            }
        }
    }

    #[test]
    fn rejects_rgb_colorspace_cover() {
        let img = asymmetric_rgb_image(ImageSize { width: 400, height: 400 });
        let (mut buf, mut sz) = (std::ptr::null_mut::<u8>(), 0 as c_ulong);
        let rc = unsafe {
            jpws_test_encode_custom_sampling_jpeg(
                img.pixels.as_ptr(), img.size.width, img.size.height,
                1, 1, 1, 1, 1, 1, 2, &mut buf, &mut sz,
            )
        };
        assert_eq!(rc, 0);
        let mut jpg = unsafe { std::slice::from_raw_parts(buf, sz as usize) }.to_vec();
        unsafe { jpws_test_free(buf.cast::<c_void>()) };
        let orig = jpg.clone();
        let err = ensure_image_compatible(&mut jpg, MAX_IMAGE_FILE_SIZE, false).unwrap_err();
        assert!(err.contains("Unsupported JPEG colorspace"), "got: {err}");
        assert_eq!(jpg, orig);
    }

    #[test]
    fn large_scan_cover_applies_exif_rotation() {
        let (w, h, block) = (1200i32, 800i32, 96i32);
        let mut pixels = vec![0u8; (w * h * 3) as usize];
        let mut state = 0x51A7BEEFu32;
        for b in &mut pixels {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            *b = 120 + ((state >> 28) as u8);
        }
        let mut paint_block = |x0: i32, y0: i32, rgb: [u8; 3]| {
            for y in y0..y0 + block {
                for x in x0..x0 + block {
                    let off = ((y * w + x) * 3) as usize;
                    pixels[off..off + 3].copy_from_slice(&rgb);
                }
            }
        };
        paint_block(0, 0, [240, 20, 20]);                  // TL: red
        paint_block(w - block, 0, [20, 240, 20]);          // TR: green
        paint_block(0, h - block, [20, 20, 240]);          // BL: blue
        paint_block(w - block, h - block, [240, 240, 20]); // BR: yellow

        let mut seed_enc = JpegEncoder::new(MAX_IMAGE_FILE_SIZE, None);
        let mut cover = Vec::new();
        compress_pixels_to_jpeg(&mut cover, &pixels, ImageSize { width: w, height: h }, &mut seed_enc, 100, &encode_candidates(100)[0]).unwrap();
        assert!(compressed_scan_byte_count(&cover) >= SKIP_LOSSLESS_SCAN_BYTES);
        cover.splice(2..2, make_exif_app1_segment(6)); // 90 deg CW

        let mut stats = JpegPipelineStats::default();
        ensure_image_compatible_with_stats(&mut cover, MAX_IMAGE_FILE_SIZE - 500, true, Some(&mut stats)).unwrap();
        assert_eq!(stats.transforms, 0);
        assert!(stats.decodes >= 1);
        assert!(exif_orientation(&cover).is_none());

        let dec = decode_jpeg_auto(&cover, &mut seed_enc).unwrap();
        assert!(dec.size.width < dec.size.height);
        let (dw, dh) = (dec.size.width, dec.size.height);
        let (mx, my) = ((dw / 40).max(8), (dh / 40).max(8));
        let px = |x: i32, y: i32| -> [u8; 3] {
            let off = ((y * dw + x) * 3) as usize;
            [dec.pixels[off], dec.pixels[off + 1], dec.pixels[off + 2]]
        };
        let (tl, tr, br, bl) = (px(mx, my), px(dw - 1 - mx, my), px(dw - 1 - mx, dh - 1 - my), px(mx, dh - 1 - my));
        assert!(tl[2] > 180 && tl[0] < 80 && tl[1] < 80, "TL={tl:?}");
        assert!(tr[0] > 180 && tr[1] < 80 && tr[2] < 80, "TR={tr:?}");
        assert!(br[1] > 180 && br[0] < 80 && br[2] < 80, "BR={br:?}");
        assert!(bl[0] > 180 && bl[1] > 180 && bl[2] < 80, "BL={bl:?}");
    }

    #[test]
    fn low_contrast_stripes_reject_lossless_and_preserve_detail_via_recompress() {
        const SIDE: i32 = 512;
        let make_stripes = |q: i32, amp: i32| -> Vec<u8> {
            let mut pixels = vec![0u8; (SIDE * SIDE * 3) as usize];
            for y in 0..SIDE {
                for x in 0..SIDE {
                    let v = if y < 16 && x < 64 {
                        if ((x ^ y) & 1) != 0 { 250 } else { 5 }
                    } else if ((x / 4) & 1) != 0 {
                        (128 + amp).clamp(0, 255)
                    } else {
                        (128 - amp).clamp(0, 255)
                    } as u8;
                    let off = ((y * SIDE + x) * 3) as usize;
                    pixels[off..off + 3].copy_from_slice(&[v; 3]);
                }
            }
            let mut enc = JpegEncoder::new(MAX_IMAGE_FILE_SIZE, None);
            let mut out = Vec::new();
            compress_pixels_to_jpeg(
                &mut out, &pixels, ImageSize { width: SIDE, height: SIDE }, &mut enc, q,
                &EncodeCandidate { subsamp: TJSAMP_GRAY, flags: TJFLAG_PROGRESSIVE, chroma: "Grayscale", mode: "Test" },
            ).unwrap();
            out
        };

        // Widespread ±1 AC block-wiping cases (Q=50..2, AC == ±1 across ~99% of blocks)
        // plus high-quant-step per-block pixel-distortion cases (Q=10..2) must all be
        // rejected by embed_refinement_tail.
        for (q, amp) in [(50, 2), (25, 3), (10, 8), (5, 16), (2, 36), (10, 32), (5, 64), (2, 110)] {
            let stripes = make_stripes(q, amp);
            assert_eq!(embed_refinement_tail(&stripes).status, TailEmbedStatus::Unsuitable, "q={q} amp={amp}");
        }

        let mut cover = make_stripes(10, 32);
        let mut dec_enc = JpegEncoder::new(MAX_IMAGE_FILE_SIZE, None);
        let before = decode_jpeg_auto(&cover, &mut dec_enc).unwrap();
        let mut stats = JpegPipelineStats::default();
        ensure_image_compatible_with_stats(&mut cover, MAX_IMAGE_FILE_SIZE, true, Some(&mut stats)).unwrap();
        assert!(stats.encodes >= 1);
        assert!(has_valid_embedded_tail(&cover));
        assert!(!crate::jpeg_warning_check::inspect_jpeg_full_decode(&cover).has_unsafe_tail_warning());

        let after = decode_jpeg_auto(&cover, &mut dec_enc).unwrap();
        let large_diff = before.pixels.chunks_exact(3).zip(after.pixels.chunks_exact(3))
            .filter(|(a, b)| (i32::from(a[0]) - i32::from(b[0])).abs() > 12)
            .count();
        assert!(large_diff * 100 <= (SIDE * SIDE) as usize, "large_diff={large_diff}");
    }

    #[test]
    fn immediate_initial_candidate_renders_final_progress() {
        let mut seed_enc = JpegEncoder::new(MAX_IMAGE_FILE_SIZE, None);
        let sz = ImageSize { width: 408, height: 408 };
        let mut pixels = vec![0u8; (sz.width * sz.height * 3) as usize];
        for y in 0..sz.height {
            for x in 0..sz.width {
                let v = (20 + x * 100 / sz.width + y * 80 / sz.height) as u8;
                let off = ((y * sz.width + x) * 3) as usize;
                pixels[off..off + 3].copy_from_slice(&[v; 3]);
            }
        }
        let mut cover = Vec::new();
        compress_pixels_to_jpeg(&mut cover, &pixels, sz, &mut seed_enc, 90, &encode_candidates(90)[0]).unwrap();

        let mut enc = JpegEncoder::new(MAX_IMAGE_FILE_SIZE, None);
        enc.terminal = false;
        ensure_image_compatible_inner(&mut cover, &mut enc, true).unwrap();
        assert_eq!((enc.stats.transforms, enc.stats.encodes, enc.stats.inspections), (1, 0, 1));
        assert_eq!(enc.progress_updates, 0);
        assert_eq!(
            enc.last_rendered_progress,
            Some(ProgressSnapshot {
                phase: "Optimize",
                chroma: "4:4:4",
                mode: "Lossless",
                quality: None,
                width: 408,
                height: 408,
            })
        );
    }

    #[test]
    fn low_energy_bottoms_preserve_full_resolution_and_roundtrip() {
        let mut enc = JpegEncoder::new(MAX_IMAGE_FILE_SIZE, None);

        // 1) 3000x4000 cover with 1000-row flat white bottom (46,875 trailing zero-AC blocks
        //    > 32,767 single-EOBRUN limit) must preserve full 3000x4000 resolution without resizing.
        {
            const W: i32 = 3000;
            const H: i32 = 4000;
            let mut pixels = vec![250u8; (W * H * 3) as usize];
            for y in 0..H - 1000 {
                for x in 0..W {
                    let mut r = 40 + (x * 160) / W;
                    let mut g = 50 + (y * 150) / (H - 1000);
                    let b = 210 - (x * 80) / W - (y * 80) / (H - 1000);
                    if y >= H - 1032 {
                        let s = if ((x / 4 + y / 4) & 1) != 0 { 36 } else { -36 };
                        r = (r + s).clamp(0, 255);
                        g = (g - s).clamp(0, 255);
                    }
                    let off = ((y * W + x) * 3) as usize;
                    pixels[off] = r as u8;
                    pixels[off + 1] = g as u8;
                    pixels[off + 2] = b as u8;
                }
            }
            let mut cover = Vec::new();
            compress_pixels_to_jpeg(
                &mut cover, &pixels, ImageSize { width: W, height: H }, &mut enc, 88,
                &EncodeCandidate { subsamp: TJSAMP_420, flags: TJFLAG_PROGRESSIVE, chroma: "4:2:0", mode: "Test" },
            ).unwrap();
            let mut stats = JpegPipelineStats::default();
            ensure_image_compatible_with_stats(&mut cover, MAX_IMAGE_FILE_SIZE, true, Some(&mut stats)).unwrap();
            assert_eq!((stats.final_width, stats.final_height, stats.resizes), (W, H, 0));
            assert!(has_valid_embedded_tail(&cover));
            assert!(!crate::jpeg_warning_check::inspect_jpeg_full_decode(&cover).has_unsafe_tail_warning());
            assert_eq!(crate::jpeg_warning_check::test_lossless_roundtrip(&cover, false), cover);
        }

        // 2) 1200x900 cover with 300px smooth gentle-gradient bottom (thousands of ±1-only blocks)
        //    must preserve full 1200x900 resolution with minimal pixel difference via Strategy 2.
        for q in [85, 75] {
            const W: i32 = 1200;
            const H: i32 = 900;
            let mut pixels = vec![0u8; (W * H * 3) as usize];
            for y in 0..H {
                for x in 0..W {
                    let off = ((y * W + x) * 3) as usize;
                    if y < H - 300 {
                        pixels[off] = (40 + (x * 160) / W) as u8;
                        pixels[off + 1] = (50 + (y * 150) / (H - 300)) as u8;
                        pixels[off + 2] = (210 - (x * 80) / W - (y * 80) / (H - 300)) as u8;
                    } else {
                        let v = (200 + ((y - (H - 300)) * 20 + 149) / 299) as u8;
                        pixels[off..off + 3].copy_from_slice(&[v; 3]);
                    }
                }
            }
            let mut cover = Vec::new();
            compress_pixels_to_jpeg(
                &mut cover, &pixels, ImageSize { width: W, height: H }, &mut enc, q,
                &EncodeCandidate { subsamp: TJSAMP_444, flags: TJFLAG_PROGRESSIVE, chroma: "4:4:4", mode: "Test" },
            ).unwrap();
            let before = decode_jpeg_auto(&cover, &mut enc).unwrap();
            let mut stats = JpegPipelineStats::default();
            ensure_image_compatible_with_stats(&mut cover, MAX_IMAGE_FILE_SIZE, true, Some(&mut stats)).unwrap();
            assert_eq!((stats.final_width, stats.final_height, stats.resizes), (W, H, 0), "q={q}");
            assert!(has_valid_embedded_tail(&cover));
            assert!(!crate::jpeg_warning_check::inspect_jpeg_full_decode(&cover).has_unsafe_tail_warning());
            assert_eq!(crate::jpeg_warning_check::test_lossless_roundtrip(&cover, false), cover);

            let after = decode_jpeg_auto(&cover, &mut enc).unwrap();
            let mut max_diff = 0i32;
            let mut changed_pixels = 0usize;
            for (a, b) in before.pixels.chunks_exact(3).zip(after.pixels.chunks_exact(3)) {
                let d = (i32::from(a[0]) - i32::from(b[0])).abs();
                max_diff = max_diff.max(d);
                if d > 0 { changed_pixels += 1; }
            }
            assert!(max_diff <= 8, "q={q} max_diff={max_diff}");
            assert!(changed_pixels * 100 <= (W * H) as usize, "q={q} changed={changed_pixels}");
        }
    }
}
