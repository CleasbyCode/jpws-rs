#include <stdio.h>
#include <jerror.h>
#include <jpeglib.h>
#include <setjmp.h>
#include <stddef.h>
#include <stdlib.h>

typedef struct {
    int fatal_error;      /* bool */
    int extraneous_data;
    int premature_eof;
} jpws_warning_summary;

typedef struct {
    struct jpeg_error_mgr pub;
    jmp_buf jump;
    jpws_warning_summary summary;
} jpws_error_manager;

static void jpws_error_exit(j_common_ptr cinfo) {
    jpws_error_manager* manager = (jpws_error_manager*)cinfo->err;
    manager->summary.fatal_error = 1;
    longjmp(manager->jump, 1);
}

static void jpws_emit_message(j_common_ptr cinfo, int msg_level) {
    jpws_error_manager* manager;
    if (msg_level >= 0) {
        return;
    }
    manager = (jpws_error_manager*)cinfo->err;
    switch (cinfo->err->msg_code) {
        case JWRN_EXTRANEOUS_DATA:
            ++manager->summary.extraneous_data;
            break;
        case JWRN_JPEG_EOF:
            ++manager->summary.premature_eof;
            break;
        default:
            break;
    }
}

/* Full-decodes jpg and counts libjpeg warnings. Mirrors inspectJpegWarnings(). */
void jpws_inspect_jpeg_warnings(const unsigned char* jpg, size_t jpg_size,
                                jpws_warning_summary* out) {
    struct jpeg_decompress_struct cinfo;
    jpws_error_manager manager;
    unsigned char* row = NULL;
    int decompressor_created = 0;

    out->fatal_error = 0;
    out->extraneous_data = 0;
    out->premature_eof = 0;

    if (jpg == NULL || jpg_size == 0) {
        out->fatal_error = 1;
        return;
    }

    manager.summary = *out;
    cinfo.err = jpeg_std_error(&manager.pub);
    manager.pub.error_exit = jpws_error_exit;
    manager.pub.emit_message = jpws_emit_message;

    if (setjmp(manager.jump) != 0) {
        if (decompressor_created) {
            jpeg_destroy_decompress(&cinfo);
        }
        free(row);
        *out = manager.summary;
        return;
    }

    jpeg_create_decompress(&cinfo);
    decompressor_created = 1;

    jpeg_mem_src(&cinfo, jpg, jpg_size);
    (void)jpeg_read_header(&cinfo, TRUE);
    (void)jpeg_start_decompress(&cinfo);

    {
        size_t row_stride = (size_t)cinfo.output_width * (size_t)cinfo.output_components;
        row = (unsigned char*)malloc(row_stride ? row_stride : 1);
        if (row == NULL) {
            manager.summary.fatal_error = 1;
            longjmp(manager.jump, 1);
        }
        while (cinfo.output_scanline < cinfo.output_height) {
            unsigned char* row_ptr = row;
            (void)jpeg_read_scanlines(&cinfo, &row_ptr, 1);
        }
    }

    (void)jpeg_finish_decompress(&cinfo);
    jpeg_destroy_decompress(&cinfo);
    free(row);
    *out = manager.summary;
}
