#include <limits.h>
#include <stdint.h>
#include <stdio.h>
#include <jpeglib.h>
#include <setjmp.h>
#include <stddef.h>
#include <stdlib.h>

#define JPWS_MAX_PROGRESSIVE_SCANS 100
#define JPWS_MAX_COVER_IMAGE_DIMENSION 8192U
#define JPWS_MAX_COVER_IMAGE_PIXELS 25000000UL
#define JPWS_MAX_JPEG_COMPONENTS 4
#define JPWS_MAX_LIBJPEG_MEMORY_BYTES (256L * 1024L * 1024L)

typedef struct {
    int fatal_error; /* bool */
    int has_warning; /* bool */
} jpws_warning_summary;

typedef struct {
    struct jpeg_error_mgr pub;
    struct jpeg_progress_mgr progress;
    jmp_buf jump;
    jpws_warning_summary summary;
} jpws_error_manager;

static void jpws_output_message(j_common_ptr cinfo) {
    (void)cinfo;
}

static void jpws_error_exit(j_common_ptr cinfo) {
    jpws_error_manager* manager = (jpws_error_manager*)cinfo->err;
    manager->summary.fatal_error = 1;
    longjmp(manager->jump, 1);
}

static void jpws_progress_monitor(j_common_ptr cinfo) {
    j_decompress_ptr decomp = (j_decompress_ptr)cinfo;
    if (decomp->input_scan_number > JPWS_MAX_PROGRESSIVE_SCANS) {
        cinfo->err->error_exit(cinfo);
    }
}

static void jpws_emit_message(j_common_ptr cinfo, int msg_level) {
    if (msg_level < 0) {
        jpws_error_manager* manager = (jpws_error_manager*)cinfo->err;
        manager->summary.has_warning = 1;
    }
}

/* Inspects jpg via coefficient decode (full_pixel_decode == 0) or complete
   scanline pixel decode (full_pixel_decode != 0) and records libjpeg warnings.
   Mirrors inspectJpegWarnings() / inspectJpegFullDecode(). */
static void jpws_inspect_jpeg_impl(const unsigned char* jpg, size_t jpg_size,
                                   jpws_warning_summary* out, int full_pixel_decode) {
    struct jpeg_decompress_struct* cinfo = NULL;
    jpws_error_manager* manager = NULL;
    volatile int decompressor_created = 0;

    out->fatal_error = 0;
    out->has_warning = 0;

    if (jpg == NULL || jpg_size == 0 || jpg_size > (size_t)ULONG_MAX) {
        out->fatal_error = 1;
        return;
    }

    /* Keep every object mutated after setjmp in stable heap storage so
       longjmp never reads indeterminate automatic locals. */
    cinfo = (struct jpeg_decompress_struct*)calloc(1, sizeof(*cinfo));
    manager = (jpws_error_manager*)calloc(1, sizeof(*manager));
    if (cinfo == NULL || manager == NULL) {
        free(cinfo);
        free(manager);
        out->fatal_error = 1;
        return;
    }

    cinfo->err = jpeg_std_error(&manager->pub);
    manager->pub.error_exit = jpws_error_exit;
    manager->pub.emit_message = jpws_emit_message;
    manager->pub.output_message = jpws_output_message;

    if (setjmp(manager->jump) != 0) {
        if (decompressor_created) {
            jpeg_destroy_decompress(cinfo);
        }
        *out = manager->summary;
        free(manager);
        free(cinfo);
        return;
    }

    jpeg_create_decompress(cinfo);
    decompressor_created = 1;
    cinfo->mem->max_memory_to_use = JPWS_MAX_LIBJPEG_MEMORY_BYTES;

    manager->progress.progress_monitor = jpws_progress_monitor;
    cinfo->progress = &manager->progress;

    jpeg_mem_src(cinfo, jpg, (unsigned long)jpg_size);
    (void)jpeg_read_header(cinfo, TRUE);
    if (cinfo->image_width == 0 || cinfo->image_height == 0 ||
        cinfo->image_width > JPWS_MAX_COVER_IMAGE_DIMENSION ||
        cinfo->image_height > JPWS_MAX_COVER_IMAGE_DIMENSION ||
        (size_t)cinfo->image_width * (size_t)cinfo->image_height > JPWS_MAX_COVER_IMAGE_PIXELS ||
        cinfo->num_components <= 0 || cinfo->num_components > JPWS_MAX_JPEG_COMPONENTS) {
        jpeg_destroy_decompress(cinfo);
        free(manager);
        free(cinfo);
        out->fatal_error = 1;
        return;
    }

    if (full_pixel_decode) {
        /* Perform a complete scanline decode (Huffman, IDCT, upsampling, and
           color conversion) for final output validation. */
        (void)jpeg_start_decompress(cinfo);
        if (cinfo->output_width == 0 || cinfo->output_height == 0 ||
            cinfo->output_components <= 0 ||
            (size_t)cinfo->output_width > (size_t)UINT_MAX / (size_t)cinfo->output_components) {
            manager->summary.fatal_error = 1;
            jpeg_destroy_decompress(cinfo);
            *out = manager->summary;
            free(manager);
            free(cinfo);
            return;
        }
        {
            JDIMENSION row_stride = (JDIMENSION)((size_t)cinfo->output_width * (size_t)cinfo->output_components);
            JSAMPARRAY row_buf = cinfo->mem->alloc_sarray(
                (j_common_ptr)cinfo, JPOOL_IMAGE, row_stride, 1);
            while (cinfo->output_scanline < cinfo->output_height) {
                if (jpeg_read_scanlines(cinfo, row_buf, 1) != 1) {
                    manager->summary.fatal_error = 1;
                    jpeg_destroy_decompress(cinfo);
                    *out = manager->summary;
                    free(manager);
                    free(cinfo);
                    return;
                }
            }
        }
    } else {
        /* Consume all Huffman scans and markers via jpeg_read_coefficients without
           running IDCT or YCbCr-to-RGB color conversion on discarded pixels. */
        if (jpeg_read_coefficients(cinfo) == NULL) {
            manager->summary.fatal_error = 1;
            jpeg_destroy_decompress(cinfo);
            *out = manager->summary;
            free(manager);
            free(cinfo);
            return;
        }
    }

    if (jpeg_finish_decompress(cinfo) == FALSE) {
        manager->summary.fatal_error = 1;
    }
    jpeg_destroy_decompress(cinfo);
    *out = manager->summary;
    free(manager);
    free(cinfo);
}

void jpws_inspect_jpeg_warnings(const unsigned char* jpg, size_t jpg_size,
                                jpws_warning_summary* out) {
    jpws_inspect_jpeg_impl(jpg, jpg_size, out, 0);
}

void jpws_inspect_jpeg_full_decode(const unsigned char* jpg, size_t jpg_size,
                                   jpws_warning_summary* out) {
    jpws_inspect_jpeg_impl(jpg, jpg_size, out, 1);
}
