//! Safe wrapper over src/cshim/warning_check.c (libjpeg warning counter).

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct JpegWarningSummary {
    fatal_error: i32,
    pub has_warning: i32,
}

impl JpegWarningSummary {
    pub fn is_fatal(&self) -> bool {
        self.fatal_error != 0
    }

    pub fn has_unsafe_tail_warning(&self) -> bool {
        self.fatal_error != 0 || self.has_warning != 0
    }
}

unsafe extern "C" {
    fn jpws_inspect_jpeg_warnings(jpg: *const u8, jpg_size: usize, out: *mut JpegWarningSummary);
    fn jpws_inspect_jpeg_full_decode(jpg: *const u8, jpg_size: usize, out: *mut JpegWarningSummary);
}

pub fn inspect_jpeg_warnings(jpg: &[u8]) -> JpegWarningSummary {
    let mut out = JpegWarningSummary::default();
    // SAFETY: pointer/len come from a valid slice; out is a valid repr(C) struct.
    unsafe { jpws_inspect_jpeg_warnings(jpg.as_ptr(), jpg.len(), &raw mut out) };
    out
}

pub fn inspect_jpeg_full_decode(jpg: &[u8]) -> JpegWarningSummary {
    let mut out = JpegWarningSummary::default();
    // SAFETY: pointer/len come from a valid slice; out is a valid repr(C) struct.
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
        let make_header = |width: u16, height: u16, components: u8| -> Vec<u8> {
            let mut jpg = vec![0xFF, 0xD8];
            let sof_len = 8u16 + 3u16 * u16::from(components);
            jpg.extend_from_slice(&[0xFF, 0xC0]);
            jpg.extend_from_slice(&sof_len.to_be_bytes());
            jpg.push(8);
            jpg.extend_from_slice(&height.to_be_bytes());
            jpg.extend_from_slice(&width.to_be_bytes());
            jpg.push(components);
            for c in 1..=components {
                jpg.extend_from_slice(&[c, 0x11, 0]);
            }
            let sos_len = 6u16 + 2u16 * u16::from(components);
            jpg.extend_from_slice(&[0xFF, 0xDA]);
            jpg.extend_from_slice(&sos_len.to_be_bytes());
            jpg.push(components);
            for c in 1..=components {
                jpg.extend_from_slice(&[c, 0]);
            }
            jpg.extend_from_slice(&[0, 63, 0, 0xFF, 0xD9]);
            jpg
        };

        assert!(inspect_jpeg_warnings(&make_header(65535, 65535, 3)).is_fatal());
        assert!(inspect_jpeg_warnings(&make_header(8193, 400, 3)).is_fatal());
        assert!(inspect_jpeg_warnings(&make_header(5001, 5000, 3)).is_fatal());
        assert!(inspect_jpeg_warnings(&make_header(400, 400, 5)).is_fatal());

        assert!(inspect_jpeg_full_decode(&[]).is_fatal());
        assert!(inspect_jpeg_full_decode(&[0xFF, 0xD8, 0x00, 0x01]).is_fatal());
        assert!(inspect_jpeg_full_decode(&make_header(65535, 65535, 3)).is_fatal());
        assert!(inspect_jpeg_full_decode(&make_header(8193, 400, 3)).is_fatal());
        assert!(inspect_jpeg_full_decode(&make_header(5001, 5000, 3)).is_fatal());
        assert!(inspect_jpeg_full_decode(&make_header(400, 400, 5)).is_fatal());
    }

    #[test]
    fn clean_jpeg_has_no_warnings() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/pwsh_scripts/G9RVg_rWEAAZXrk.jpeg"
        );
        let Ok(jpg) = std::fs::read(path) else {
            return;
        };
        assert!(!inspect_jpeg_warnings(&jpg).has_unsafe_tail_warning());
        assert!(!inspect_jpeg_full_decode(&jpg).has_unsafe_tail_warning());
    }
}
