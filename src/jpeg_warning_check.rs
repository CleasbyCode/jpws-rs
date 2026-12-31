//! Safe wrapper over src/cshim/warning_check.c (libjpeg header metadata & warning counter).

use std::ffi::CStr;

const JPWS_COLOR_YCBCR: i32 = 1;
const JPWS_COLOR_GRAYSCALE: i32 = 2;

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
    pub error_message: String,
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
}

unsafe extern "C" {
    fn jpws_read_jpeg_header_metadata(
        jpg: *const u8,
        jpg_size: usize,
        out: *mut RawJpegHeaderMetadata,
        err_buf: *mut libc::c_char,
        err_buf_len: usize,
    );
    fn jpws_inspect_jpeg_warnings(jpg: *const u8, jpg_size: usize, out: *mut JpegWarningSummary);
    fn jpws_inspect_jpeg_full_decode(jpg: *const u8, jpg_size: usize, out: *mut JpegWarningSummary);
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
        error_message,
    }
}

pub fn inspect_jpeg_warnings(jpg: &[u8]) -> JpegWarningSummary {
    let mut out = JpegWarningSummary::default();
    unsafe { jpws_inspect_jpeg_warnings(jpg.as_ptr(), jpg.len(), &raw mut out) };
    out
}

pub fn inspect_jpeg_full_decode(jpg: &[u8]) -> JpegWarningSummary {
    let mut out = JpegWarningSummary::default();
    unsafe { jpws_inspect_jpeg_full_decode(jpg.as_ptr(), jpg.len(), &raw mut out) };
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_input_is_fatal() {
        assert!(inspect_jpeg_warnings(&[]).has_unsafe_tail_warning());
    }

    #[test]
    fn garbage_input_is_fatal() {
        assert!(inspect_jpeg_warnings(&[0xFF, 0xD8, 0x00, 0x01]).has_unsafe_tail_warning());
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
            assert!(inspect_jpeg_warnings(&bad).is_fatal());
            assert!(inspect_jpeg_full_decode(&bad).is_fatal());
        }
    }

    #[test]
    fn clean_jpeg_has_no_warnings() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/pwsh_scripts/G9RVg_rWEAAZXrk.jpeg");
        if let Ok(jpg) = std::fs::read(path) {
            assert!(!inspect_jpeg_warnings(&jpg).has_unsafe_tail_warning());
            assert!(!inspect_jpeg_full_decode(&jpg).has_unsafe_tail_warning());
        }
    }
}
