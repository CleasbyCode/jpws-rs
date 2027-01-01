//! Safe wrapper over src/cshim/warning_check.c (libjpeg header metadata, warning counter, and refinement-tail embedder).

use std::ffi::CStr;

const JPWS_COLOR_YCBCR: i32 = 1;
const JPWS_COLOR_GRAYSCALE: i32 = 2;

const JPWS_SUBSAMP_444: i32 = 1;
const JPWS_SUBSAMP_422: i32 = 2;
const JPWS_SUBSAMP_420: i32 = 3;
const JPWS_SUBSAMP_440: i32 = 4;
const JPWS_SUBSAMP_411: i32 = 5;
const JPWS_SUBSAMP_GRAYSCALE: i32 = 6;

const JPWS_EMBED_OK: i32 = 0;
const JPWS_EMBED_UNSUITABLE: i32 = 1;
const JPWS_EMBED_COMMENT_CLOSE_COLLISION: i32 = 2;

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct JpegWarningSummary {
    fatal_error: i32,
    pub has_warning: i32,
}

impl JpegWarningSummary {
    pub fn is_fatal(&self) -> bool { self.fatal_error != 0 }
    pub fn has_unsafe_tail_warning(&self) -> bool { self.fatal_error != 0 || self.has_warning != 0 }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JpegColorFamily {
    Unsupported,
    YCbCr,
    Grayscale,
}

#[derive(Debug, Clone)]
pub struct JpegHeaderMetadata {
    pub ok: bool,
    pub width: i32,
    pub height: i32,
    pub num_components: i32,
    pub max_h_samp_factor: i32,
    pub max_v_samp_factor: i32,
    pub color_family: JpegColorFamily,
    pub has_standard_subsamp: bool,
    pub is_411: bool,
    pub subsamp_label: &'static str,
    pub error_message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TailEmbedStatus {
    Ok,
    Unsuitable,
    CommentCloseCollision,
    FatalError,
}

#[derive(Debug, Clone)]
pub struct JpegTailEmbedResult {
    pub status: TailEmbedStatus,
    pub bytes: Vec<u8>,
}

#[repr(C)]
#[derive(Default)]
struct RawJpegHeaderMetadata {
    ok: i32,
    width: i32,
    height: i32,
    num_components: i32,
    max_h_samp_factor: i32,
    max_v_samp_factor: i32,
    color_family: i32,
    has_standard_subsamp: i32,
    is_411: i32,
    subsamp_id: i32,
}

unsafe extern "C" {
    fn jpws_read_jpeg_header_metadata(
        jpg: *const u8,
        jpg_size: usize,
        out: *mut RawJpegHeaderMetadata,
        err_buf: *mut libc::c_char,
        err_buf_len: usize,
    );
    fn jpws_inspect_jpeg_full_decode(jpg: *const u8, jpg_size: usize, out: *mut JpegWarningSummary);
    fn jpws_embed_refinement_tail(
        jpg: *const u8,
        jpg_size: usize,
        out_buf: *mut *mut u8,
        out_size: *mut usize,
    ) -> i32;
    fn jpws_free_buffer(ptr: *mut libc::c_void);
}

pub fn read_jpeg_header_metadata(jpg: &[u8]) -> JpegHeaderMetadata {
    let mut raw = RawJpegHeaderMetadata::default();
    let mut err_buf = [0 as libc::c_char; 256];
    unsafe {
        jpws_read_jpeg_header_metadata(
            jpg.as_ptr(),
            jpg.len(),
            &raw mut raw,
            err_buf.as_mut_ptr(),
            err_buf.len(),
        );
    }
    err_buf[err_buf.len() - 1] = 0;
    let error_message = if raw.ok != 0 {
        String::new()
    } else {
        let s = unsafe { CStr::from_ptr(err_buf.as_ptr()) }.to_string_lossy().into_owned();
        if s.is_empty() { "Invalid JPEG header".to_string() } else { s }
    };
    let color_family = match raw.color_family {
        JPWS_COLOR_YCBCR => JpegColorFamily::YCbCr,
        JPWS_COLOR_GRAYSCALE => JpegColorFamily::Grayscale,
        _ => JpegColorFamily::Unsupported,
    };
    let subsamp_label = match raw.subsamp_id {
        JPWS_SUBSAMP_444 => "4:4:4",
        JPWS_SUBSAMP_422 => "4:2:2",
        JPWS_SUBSAMP_420 => "4:2:0",
        JPWS_SUBSAMP_440 => "4:4:0",
        JPWS_SUBSAMP_411 => "4:1:1",
        JPWS_SUBSAMP_GRAYSCALE => "Grayscale",
        _ => "",
    };
    JpegHeaderMetadata {
        ok: raw.ok != 0,
        width: raw.width,
        height: raw.height,
        num_components: raw.num_components,
        max_h_samp_factor: raw.max_h_samp_factor,
        max_v_samp_factor: raw.max_v_samp_factor,
        color_family,
        has_standard_subsamp: raw.has_standard_subsamp != 0,
        is_411: raw.is_411 != 0,
        subsamp_label,
        error_message,
    }
}

pub fn inspect_jpeg_full_decode(jpg: &[u8]) -> JpegWarningSummary {
    let mut out = JpegWarningSummary::default();
    unsafe { jpws_inspect_jpeg_full_decode(jpg.as_ptr(), jpg.len(), &raw mut out) };
    out
}

pub fn embed_refinement_tail(jpg: &[u8]) -> JpegTailEmbedResult {
    let mut out_buf: *mut u8 = std::ptr::null_mut();
    let mut out_size: usize = 0;
    let rc = unsafe { jpws_embed_refinement_tail(jpg.as_ptr(), jpg.len(), &mut out_buf, &mut out_size) };
    if rc == JPWS_EMBED_OK && !out_buf.is_null() && out_size > 0 {
        let bytes = unsafe { std::slice::from_raw_parts(out_buf, out_size) }.to_vec();
        unsafe { jpws_free_buffer(out_buf.cast::<libc::c_void>()) };
        return JpegTailEmbedResult { status: TailEmbedStatus::Ok, bytes };
    }
    if !out_buf.is_null() {
        unsafe { jpws_free_buffer(out_buf.cast::<libc::c_void>()) };
    }
    let status = match rc {
        JPWS_EMBED_UNSUITABLE => TailEmbedStatus::Unsuitable,
        JPWS_EMBED_COMMENT_CLOSE_COLLISION => TailEmbedStatus::CommentCloseCollision,
        _ => TailEmbedStatus::FatalError,
    };
    JpegTailEmbedResult { status, bytes: Vec::new() }
}

#[cfg(test)]
pub(crate) fn test_make_gradient_jpeg() -> Vec<u8> {
    unsafe extern "C" {
        fn jpws_test_encode_custom_sampling_jpeg(
            pixels: *const u8,
            width: libc::c_int,
            height: libc::c_int,
            h0: libc::c_int,
            v0: libc::c_int,
            h1: libc::c_int,
            v1: libc::c_int,
            h2: libc::c_int,
            v2: libc::c_int,
            grayscale: libc::c_int,
            out_buf: *mut *mut u8,
            out_size: *mut libc::c_ulong,
        ) -> libc::c_int;
        fn jpws_test_free(ptr: *mut libc::c_void);
    }
    const SIDE: usize = 408;
    let mut pixels = vec![0u8; SIDE * SIDE * 3];
    for y in 0..SIDE {
        for x in 0..SIDE {
            let off = (y * SIDE + x) * 3;
            pixels[off] = (x % 256) as u8;
            pixels[off + 1] = (y % 256) as u8;
            pixels[off + 2] = ((x + y) % 256) as u8;
        }
    }
    let (mut buf, mut sz) = (std::ptr::null_mut::<u8>(), 0 as libc::c_ulong);
    let rc = unsafe {
        jpws_test_encode_custom_sampling_jpeg(
            pixels.as_ptr(), SIDE as libc::c_int, SIDE as libc::c_int,
            1, 1, 1, 1, 1, 1, 0, &mut buf, &mut sz,
        )
    };
    assert_eq!(rc, 0);
    assert!(!buf.is_null() && sz > 0);
    let out = unsafe { std::slice::from_raw_parts(buf, sz as usize) }.to_vec();
    unsafe { jpws_test_free(buf.cast::<libc::c_void>()) };
    out
}

#[cfg(test)]
pub(crate) fn test_lossless_roundtrip(jpg: &[u8], preserve_app: bool) -> Vec<u8> {
    unsafe extern "C" {
        fn jpws_test_lossless_progressive_roundtrip(
            jpg: *const u8,
            jpg_size: usize,
            preserve_app: i32,
            out_buf: *mut *mut u8,
            out_size: *mut usize,
        ) -> i32;
    }
    let (mut buf, mut sz) = (std::ptr::null_mut::<u8>(), 0usize);
    let rc = unsafe {
        jpws_test_lossless_progressive_roundtrip(jpg.as_ptr(), jpg.len(), i32::from(preserve_app), &mut buf, &mut sz)
    };
    assert_eq!(rc, 0);
    assert!(!buf.is_null() && sz > 0);
    let out = unsafe { std::slice::from_raw_parts(buf, sz) }.to_vec();
    unsafe { jpws_free_buffer(buf.cast::<libc::c_void>()) };
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lossless_roundtrip(jpg: &[u8]) -> Vec<u8> {
        test_lossless_roundtrip(jpg, false)
    }

    #[test]
    fn empty_input_is_fatal() {
        assert!(inspect_jpeg_full_decode(&[]).has_unsafe_tail_warning());
        assert_eq!(embed_refinement_tail(&[]).status, TailEmbedStatus::FatalError);
    }

    #[test]
    fn garbage_input_is_fatal() {
        assert!(inspect_jpeg_full_decode(&[0xFF, 0xD8, 0x00, 0x01]).has_unsafe_tail_warning());
    }

    #[test]
    fn oversized_headers_are_rejected_as_fatal_before_allocation() {
        let make_header = |w: u16, h: u16, comps: u8| -> Vec<u8> {
            let mut jpg = vec![0xFF, 0xD8, 0xFF, 0xC0];
            jpg.extend_from_slice(&(8u16 + 3 * u16::from(comps)).to_be_bytes());
            jpg.push(8);
            jpg.extend_from_slice(&h.to_be_bytes());
            jpg.extend_from_slice(&w.to_be_bytes());
            jpg.push(comps);
            for c in 1..=comps { jpg.extend_from_slice(&[c, 0x11, 0]); }
            jpg.extend_from_slice(&[0xFF, 0xDA]);
            jpg.extend_from_slice(&(6u16 + 2 * u16::from(comps)).to_be_bytes());
            jpg.push(comps);
            for c in 1..=comps { jpg.extend_from_slice(&[c, 0]); }
            jpg.extend_from_slice(&[0, 63, 0, 0xFF, 0xD9]);
            jpg
        };

        for bad in [
            vec![],
            vec![0xFF, 0xD8, 0x00, 0x01],
            make_header(65535, 65535, 3),
            make_header(8193, 400, 3),
            make_header(5001, 5000, 3),
            make_header(400, 400, 5),
        ] {
            assert!(inspect_jpeg_full_decode(&bad).is_fatal());
            assert_eq!(embed_refinement_tail(&bad).status, TailEmbedStatus::FatalError);
        }
    }

    #[test]
    fn clean_jpeg_has_no_warnings_and_refinement_tail_is_idempotent() {
        let jpg = test_make_gradient_jpeg();
        assert!(!inspect_jpeg_full_decode(&jpg).has_unsafe_tail_warning());

        let embedded = embed_refinement_tail(&jpg);
        assert_eq!(embedded.status, TailEmbedStatus::Ok);
        assert!(!inspect_jpeg_full_decode(&embedded.bytes).has_unsafe_tail_warning());
        assert!(embedded.bytes.ends_with(&[0xFF, 0xD9]));
        assert_eq!(lossless_roundtrip(&embedded.bytes), embedded.bytes);

        // Missing EOI marker triggers a recoverable warning.
        let mut truncated = embedded.bytes.clone();
        truncated.truncate(truncated.len() - 2);
        let trunc_summary = inspect_jpeg_full_decode(&truncated);
        assert!(trunc_summary.has_warning != 0 && trunc_summary.has_unsafe_tail_warning());
    }
}
