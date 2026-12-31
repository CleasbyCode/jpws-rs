#include <limits.h>
#include <stdint.h>
#include <stdio.h>
#include <jpeglib.h>
#include <setjmp.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>

#define JPWS_MAX_PROGRESSIVE_SCANS 100
#define JPWS_MAX_COVER_IMAGE_DIMENSION 8192U
#define JPWS_MAX_COVER_IMAGE_PIXELS 25000000UL
#define JPWS_MAX_JPEG_COMPONENTS 4
#define JPWS_MAX_LIBJPEG_MEMORY_BYTES (256L * 1024L * 1024L)

#define JPWS_COLOR_UNSUPPORTED 0
#define JPWS_COLOR_YCBCR 1
#define JPWS_COLOR_GRAYSCALE 2

typedef struct {
    int fatal_error;
    int has_warning;
} jpws_warning_summary;

typedef struct {
    int ok;
    int width;
    int height;
    int num_components;
    int max_h_samp_factor;
    int max_v_samp_factor;
    int color_family;
    int has_standard_subsamp;
    int is_411;
} jpws_header_metadata;

typedef struct {
    struct jpeg_error_mgr pub;
    struct jpeg_progress_mgr progress;
    jmp_buf jump;
    jpws_warning_summary summary;
    char error_text[JMSG_LENGTH_MAX];
} jpws_error_manager;

static void jpws_output_message(j_common_ptr cinfo) { (void)cinfo; }

static void jpws_error_exit(j_common_ptr cinfo) {
    jpws_error_manager* m = (jpws_error_manager*)cinfo->err;
    m->summary.fatal_error = 1;
    (*cinfo->err->format_message)(cinfo, m->error_text);
    longjmp(m->jump, 1);
}

static void jpws_progress_monitor(j_common_ptr cinfo) {
    if (((j_decompress_ptr)cinfo)->input_scan_number > JPWS_MAX_PROGRESSIVE_SCANS) {
        cinfo->err->error_exit(cinfo);
    }
}

static void jpws_emit_message(j_common_ptr cinfo, int msg_level) {
    if (msg_level < 0) {
        ((jpws_error_manager*)cinfo->err)->summary.has_warning = 1;
    }
}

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
        if (decompressor_created) jpeg_destroy_decompress(cinfo);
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

    int ok = cinfo->image_width > 0 && cinfo->image_height > 0 &&
             cinfo->image_width <= JPWS_MAX_COVER_IMAGE_DIMENSION &&
             cinfo->image_height <= JPWS_MAX_COVER_IMAGE_DIMENSION &&
             (size_t)cinfo->image_width * (size_t)cinfo->image_height <= JPWS_MAX_COVER_IMAGE_PIXELS &&
             cinfo->num_components > 0 && cinfo->num_components <= JPWS_MAX_JPEG_COMPONENTS;

    if (ok) {
        if (full_pixel_decode) {
            (void)jpeg_start_decompress(cinfo);
            ok = cinfo->output_width > 0 && cinfo->output_height > 0 && cinfo->output_components > 0 &&
                 (size_t)cinfo->output_width <= (size_t)UINT_MAX / (size_t)cinfo->output_components;
            if (ok) {
                JDIMENSION stride = (JDIMENSION)((size_t)cinfo->output_width * (size_t)cinfo->output_components);
                JSAMPARRAY row = cinfo->mem->alloc_sarray((j_common_ptr)cinfo, JPOOL_IMAGE, stride, 1);
                while (ok && cinfo->output_scanline < cinfo->output_height) {
                    ok = jpeg_read_scanlines(cinfo, row, 1) == 1;
                }
            }
        } else {
            ok = jpeg_read_coefficients(cinfo) != NULL;
        }
        if (ok) ok = jpeg_finish_decompress(cinfo) != FALSE;
    }

    if (!ok) manager->summary.fatal_error = 1;
    jpeg_destroy_decompress(cinfo);
    *out = manager->summary;
    free(manager);
    free(cinfo);
}

static void jpws_copy_error(char* err_buf, size_t err_buf_len, const char* msg) {
    if (err_buf == NULL || err_buf_len == 0) return;
    snprintf(err_buf, err_buf_len, "%s", msg != NULL ? msg : "");
}

void jpws_read_jpeg_header_metadata(const unsigned char* jpg, size_t jpg_size,
                                    jpws_header_metadata* out,
                                    char* err_buf, size_t err_buf_len) {
    struct jpeg_decompress_struct* volatile cinfo = NULL;
    jpws_error_manager* volatile manager = NULL;
    volatile int decompressor_created = 0;

    memset(out, 0, sizeof(*out));
    if (err_buf != NULL && err_buf_len > 0) err_buf[0] = '\0';

    if (jpg == NULL || jpg_size == 0 || jpg_size > (size_t)ULONG_MAX) {
        jpws_copy_error(err_buf, err_buf_len, "JPEG buffer size is unsupported.");
        return;
    }

    cinfo = (struct jpeg_decompress_struct*)calloc(1, sizeof(*cinfo));
    manager = (jpws_error_manager*)calloc(1, sizeof(*manager));
    if (cinfo == NULL || manager == NULL) {
        free(cinfo);
        free(manager);
        jpws_copy_error(err_buf, err_buf_len, "Unable to allocate JPEG decompressor.");
        return;
    }

    cinfo->err = jpeg_std_error(&manager->pub);
    manager->pub.error_exit = jpws_error_exit;
    manager->pub.emit_message = jpws_emit_message;
    manager->pub.output_message = jpws_output_message;

    if (setjmp(manager->jump) != 0) {
        if (decompressor_created) jpeg_destroy_decompress(cinfo);
        jpws_copy_error(
            err_buf,
            err_buf_len,
            manager->error_text[0] != '\0' ? manager->error_text : "Invalid JPEG header");
        free(manager);
        free(cinfo);
        return;
    }

    jpeg_create_decompress(cinfo);
    decompressor_created = 1;
    cinfo->mem->max_memory_to_use = JPWS_MAX_LIBJPEG_MEMORY_BYTES;

    jpeg_mem_src(cinfo, jpg, (unsigned long)jpg_size);
    (void)jpeg_read_header(cinfo, TRUE);

    if (cinfo->image_width == 0 || cinfo->image_height == 0 ||
        cinfo->image_width > (JDIMENSION)INT_MAX ||
        cinfo->image_height > (JDIMENSION)INT_MAX ||
        cinfo->num_components <= 0 || cinfo->num_components > JPWS_MAX_JPEG_COMPONENTS ||
        cinfo->max_h_samp_factor <= 0 || cinfo->max_v_samp_factor <= 0) {
        jpeg_destroy_decompress(cinfo);
        free(manager);
        free(cinfo);
        jpws_copy_error(err_buf, err_buf_len, "Invalid JPEG header dimensions or components");
        return;
    }

    out->ok = 1;
    out->width = (int)cinfo->image_width;
    out->height = (int)cinfo->image_height;
    out->num_components = cinfo->num_components;
    out->max_h_samp_factor = cinfo->max_h_samp_factor;
    out->max_v_samp_factor = cinfo->max_v_samp_factor;

    if (cinfo->jpeg_color_space == JCS_YCbCr) {
        out->color_family = JPWS_COLOR_YCBCR;
    } else if (cinfo->jpeg_color_space == JCS_GRAYSCALE) {
        out->color_family = JPWS_COLOR_GRAYSCALE;
    } else {
        out->color_family = JPWS_COLOR_UNSUPPORTED;
    }

    if (out->color_family == JPWS_COLOR_GRAYSCALE && cinfo->num_components == 1) {
        out->has_standard_subsamp = 1;
    } else if (out->color_family == JPWS_COLOR_YCBCR && cinfo->num_components == 3 &&
               cinfo->comp_info != NULL) {
        int h0 = cinfo->comp_info[0].h_samp_factor;
        int v0 = cinfo->comp_info[0].v_samp_factor;
        int h1 = cinfo->comp_info[1].h_samp_factor;
        int v1 = cinfo->comp_info[1].v_samp_factor;
        int h2 = cinfo->comp_info[2].h_samp_factor;
        int v2 = cinfo->comp_info[2].v_samp_factor;
        if (h0 > 0 && h0 <= 4 && v0 > 0 && v0 <= 4 &&
            h1 > 0 && h1 <= 4 && v1 > 0 && v1 <= 4 &&
            h1 == h2 && v1 == v2 &&
            h0 * v0 + h1 * v1 + h2 * v2 <= 10) {
            int s444 = (h0 == h1 && v0 == v1);
            int s422 = (h0 == 2 && h1 == 1 && v0 == v1);
            int s420 = (h0 == 2 && h1 == 1 && v0 == 2 && v1 == 1);
            int s440 = (h0 == h1 && v0 == 2 && v1 == 1);
            int s411 = (h0 == 4 && h1 == 1 && v0 == v1);
            out->has_standard_subsamp = s444 || s422 || s420 || s440 || s411;
            out->is_411 = s411;
        }
    }

    jpeg_destroy_decompress(cinfo);
    free(manager);
    free(cinfo);
}

void jpws_inspect_jpeg_warnings(const unsigned char* jpg, size_t jpg_size, jpws_warning_summary* out) {
    jpws_inspect_jpeg_impl(jpg, jpg_size, out, 0);
}

void jpws_inspect_jpeg_full_decode(const unsigned char* jpg, size_t jpg_size, jpws_warning_summary* out) {
    jpws_inspect_jpeg_impl(jpg, jpg_size, out, 1);
}

int jpws_test_encode_custom_sampling_jpeg(
    const unsigned char* pixels, int width, int height,
    int h0, int v0, int h1, int v1, int h2, int v2, int grayscale,
    unsigned char** out_buf, unsigned long* out_size) {
    struct jpeg_compress_struct cinfo;
    struct jpeg_error_mgr jerr;
    unsigned char* encoded = NULL;
    unsigned long encoded_size = 0;
    unsigned char* gray_row = NULL;

    *out_buf = NULL;
    *out_size = 0;
    if (pixels == NULL || width <= 0 || height <= 0) return -1;

    cinfo.err = jpeg_std_error(&jerr);
    jpeg_create_compress(&cinfo);
    jpeg_mem_dest(&cinfo, &encoded, &encoded_size);

    cinfo.image_width = (JDIMENSION)width;
    cinfo.image_height = (JDIMENSION)height;
    cinfo.input_components = (grayscale == 1) ? 1 : 3;
    cinfo.in_color_space = (grayscale == 1) ? JCS_GRAYSCALE : JCS_RGB;
    jpeg_set_defaults(&cinfo);
    if (grayscale == 1) {
        cinfo.comp_info[0].h_samp_factor = h0;
        cinfo.comp_info[0].v_samp_factor = v0;
        gray_row = (unsigned char*)malloc((size_t)width);
        if (gray_row == NULL) {
            jpeg_destroy_compress(&cinfo);
            free(encoded);
            return -1;
        }
    } else if (grayscale == 2) {
        jpeg_set_colorspace(&cinfo, JCS_RGB);
    } else {
        jpeg_set_colorspace(&cinfo, JCS_YCbCr);
        cinfo.comp_info[0].h_samp_factor = h0;
        cinfo.comp_info[0].v_samp_factor = v0;
        cinfo.comp_info[1].h_samp_factor = h1;
        cinfo.comp_info[1].v_samp_factor = v1;
        cinfo.comp_info[2].h_samp_factor = h2;
        cinfo.comp_info[2].v_samp_factor = v2;
    }
    jpeg_set_quality(&cinfo, 95, TRUE);
    jpeg_start_compress(&cinfo, TRUE);

    while (cinfo.next_scanline < cinfo.image_height) {
        size_t y = (size_t)cinfo.next_scanline;
        if (grayscale == 1) {
            for (int x = 0; x < width; ++x) {
                gray_row[x] = pixels[(y * (size_t)width + (size_t)x) * 3];
            }
            JSAMPROW row_ptr = gray_row;
            (void)jpeg_write_scanlines(&cinfo, &row_ptr, 1);
        } else {
            JSAMPROW row_ptr = (JSAMPROW)(pixels + y * (size_t)width * 3);
            (void)jpeg_write_scanlines(&cinfo, &row_ptr, 1);
        }
    }
    jpeg_finish_compress(&cinfo);
    jpeg_destroy_compress(&cinfo);
    free(gray_row);

    *out_buf = encoded;
    *out_size = encoded_size;
    return 0;
}

void jpws_test_free(void* ptr) { free(ptr); }
