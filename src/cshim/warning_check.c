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

#define JPWS_SUBSAMP_UNKNOWN 0
#define JPWS_SUBSAMP_444 1
#define JPWS_SUBSAMP_422 2
#define JPWS_SUBSAMP_420 3
#define JPWS_SUBSAMP_440 4
#define JPWS_SUBSAMP_411 5
#define JPWS_SUBSAMP_GRAYSCALE 6

#define JPWS_EMBED_OK 0
#define JPWS_EMBED_UNSUITABLE 1
#define JPWS_EMBED_COMMENT_CLOSE_COLLISION 2
#define JPWS_EMBED_FATAL_ERROR 3

#define JPWS_MIN_REFINEMENT_BITS 48U
#define JPWS_MIN_REQUIRED_REFINEMENT_BITS 39U
#define JPWS_MAX_REFINEMENT_MODIFIED_BLOCKS 256U
#define JPWS_MAX_REFINEMENT_MODIFIED_BLOCK_PCT 5U
#define JPWS_MAX_REFINEMENT_ZEROED_ONES 512U
#define JPWS_MAX_REFINEMENT_LOW_FREQ_QUANT 16
#define JPWS_MAX_REFINEMENT_PROMOTE_QUANT 6
#define JPWS_MAX_REFINEMENT_PROMOTED_PER_BLOCK 8
#define JPWS_MAX_REFINEMENT_PIXEL_DIFF 20
#define JPWS_MAX_REFINEMENT_PROMOTE_PIXEL_DIFF 8
#define JPWS_DEST_CHUNK_SIZE 16384U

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
    int subsamp_id;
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
        out->subsamp_id = JPWS_SUBSAMP_GRAYSCALE;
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
            if (s444) out->subsamp_id = JPWS_SUBSAMP_444;
            else if (s422) out->subsamp_id = JPWS_SUBSAMP_422;
            else if (s420) out->subsamp_id = JPWS_SUBSAMP_420;
            else if (s440) out->subsamp_id = JPWS_SUBSAMP_440;
            else if (s411) out->subsamp_id = JPWS_SUBSAMP_411;
        }
    }

    jpeg_destroy_decompress(cinfo);
    free(manager);
    free(cinfo);
}

void jpws_inspect_jpeg_full_decode(const unsigned char* jpg, size_t jpg_size, jpws_warning_summary* out) {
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
        if (ok) ok = jpeg_finish_decompress(cinfo) != FALSE;
    }

    if (!ok) manager->summary.fatal_error = 1;
    jpeg_destroy_decompress(cinfo);
    *out = manager->summary;
    free(manager);
    free(cinfo);
}

static const unsigned char JPWS_TAIL_EMBED_PAYLOAD[4] = { 0x23, 0x3E, 0x0D, 0x23 };

static const int JPWS_ZIGZAG_TO_NATURAL[64] = {
     0,  1,  8, 16,  9,  2,  3, 10,
    17, 24, 32, 25, 18, 11,  4,  5,
    12, 19, 26, 33, 40, 48, 41, 34,
    27, 20, 13,  6,  7, 14, 21, 28,
    35, 42, 49, 56, 57, 50, 43, 36,
    29, 22, 15, 23, 30, 37, 44, 51,
    58, 59, 52, 45, 38, 31, 39, 46,
    53, 60, 61, 54, 47, 55, 62, 63
};

static const int32_t JPWS_IDCT_BASIS_Q14[8][8] = {
    {  5793,   8035,   7568,   6811,   5793,   4551,   3135,   1598 },
    {  5793,   6811,   3135,  -1598,  -5793,  -8035,  -7568,  -4551 },
    {  5793,   4551,  -3135,  -8035,  -5793,   1598,   7568,   6811 },
    {  5793,   1598,  -7568,  -4551,   5793,   6811,  -3135,  -8035 },
    {  5793,  -1598,  -7568,   4551,   5793,  -6811,  -3135,   8035 },
    {  5793,  -4551,  -3135,   8035,  -5793,  -1598,   7568,  -6811 },
    {  5793,  -6811,   3135,   1598,  -5793,   8035,  -7568,   4551 },
    {  5793,  -8035,   7568,  -6811,   5793,  -4551,   3135,  -1598 },
};

typedef struct {
    JDIMENSION by;
    JDIMENSION bx;
    int nat_idx;
} jpws_refinement_bit_loc;

typedef struct {
    JDIMENSION by;
    JDIMENSION bx;
    JCOEF orig[64];
} jpws_mod_block;

typedef struct {
    unsigned char* data;
    size_t len;
    size_t cap;
} jpws_byte_buf;

typedef struct {
    struct jpeg_destination_mgr pub;
    jpws_byte_buf* out;
    JOCTET chunk[JPWS_DEST_CHUNK_SIZE];
} jpws_buf_dest;

static int jpws_byte_buf_append(jpws_byte_buf* buf, const unsigned char* src, size_t n) {
    if (n == 0) return 1;
    if (buf->len > SIZE_MAX - n) return 0;
    size_t needed = buf->len + n;
    if (needed > buf->cap) {
        size_t next_cap = buf->cap == 0 ? JPWS_DEST_CHUNK_SIZE : buf->cap;
        while (next_cap < needed) {
            if (next_cap > SIZE_MAX / 2U) {
                next_cap = needed;
                break;
            }
            next_cap *= 2U;
        }
        unsigned char* grown = (unsigned char*)realloc(buf->data, next_cap);
        if (grown == NULL) return 0;
        buf->data = grown;
        buf->cap = next_cap;
    }
    memcpy(buf->data + buf->len, src, n);
    buf->len += n;
    return 1;
}

static void jpws_dest_init(j_compress_ptr cinfo) {
    jpws_buf_dest* dest = (jpws_buf_dest*)cinfo->dest;
    dest->out->len = 0;
    dest->pub.next_output_byte = dest->chunk;
    dest->pub.free_in_buffer = JPWS_DEST_CHUNK_SIZE;
}

static boolean jpws_dest_empty(j_compress_ptr cinfo) {
    jpws_buf_dest* dest = (jpws_buf_dest*)cinfo->dest;
    if (!jpws_byte_buf_append(dest->out, dest->chunk, JPWS_DEST_CHUNK_SIZE)) {
        cinfo->err->error_exit((j_common_ptr)cinfo);
        return FALSE;
    }
    dest->pub.next_output_byte = dest->chunk;
    dest->pub.free_in_buffer = JPWS_DEST_CHUNK_SIZE;
    return TRUE;
}

static void jpws_dest_term(j_compress_ptr cinfo) {
    jpws_buf_dest* dest = (jpws_buf_dest*)cinfo->dest;
    size_t used = JPWS_DEST_CHUNK_SIZE - dest->pub.free_in_buffer;
    if (used > 0 && !jpws_byte_buf_append(dest->out, dest->chunk, used)) {
        cinfo->err->error_exit((j_common_ptr)cinfo);
    }
}

static int jpws_max_block_idct_diff(const int delta[64]) {
    int64_t tmp[8][8];
    for (size_t v = 0; v < 8; ++v) {
        for (size_t x = 0; x < 8; ++x) {
            int64_t sum = 0;
            for (size_t u = 0; u < 8; ++u) {
                int d = delta[v * 8 + u];
                if (d != 0) sum += (int64_t)d * (int64_t)JPWS_IDCT_BASIS_Q14[x][u];
            }
            tmp[v][x] = sum;
        }
    }
    int64_t max_abs = 0;
    for (size_t y = 0; y < 8; ++y) {
        for (size_t x = 0; x < 8; ++x) {
            int64_t sum = 0;
            for (size_t v = 0; v < 8; ++v) {
                sum += tmp[v][x] * (int64_t)JPWS_IDCT_BASIS_Q14[y][v];
            }
            int64_t mag = sum < 0 ? -sum : sum;
            if (mag > max_abs) max_abs = mag;
        }
    }
    return (int)((max_abs + (INT64_C(1) << 27)) >> 28);
}

typedef struct {
    struct jpeg_decompress_struct dinfo;
    struct jpeg_compress_struct cinfo;
    jpws_error_manager dman;
    jpws_error_manager cman;
    jpws_buf_dest dest;
    int d_created;
    int c_created;
    jpws_refinement_bit_loc* locs;
    size_t locs_len;
    size_t locs_cap;
    jpws_mod_block* mod_blocks;
    size_t mod_blocks_len;
    size_t mod_blocks_cap;
    jpws_byte_buf base0;
    jpws_byte_buf base1;
    jpws_byte_buf candidate;
} jpws_refinement_embed_state;

static void jpws_destroy_embed_state(jpws_refinement_embed_state* st) {
    if (st == NULL) return;
    if (st->c_created) {
        jpeg_destroy_compress(&st->cinfo);
        st->c_created = 0;
    }
    if (st->d_created) {
        jpeg_destroy_decompress(&st->dinfo);
        st->d_created = 0;
    }
    free(st->locs);
    free(st->mod_blocks);
    free(st->base0.data);
    free(st->base1.data);
    free(st->candidate.data);
    free(st);
}

static int jpws_locs_push(jpws_refinement_embed_state* st, JDIMENSION by, JDIMENSION bx, int nat_idx) {
    if (st->locs_len == st->locs_cap) {
        size_t next_cap = st->locs_cap == 0 ? 128U : st->locs_cap * 2U;
        if (next_cap < st->locs_cap || next_cap > SIZE_MAX / sizeof(*st->locs)) return 0;
        jpws_refinement_bit_loc* grown = (jpws_refinement_bit_loc*)realloc(
            st->locs, next_cap * sizeof(*st->locs));
        if (grown == NULL) return 0;
        st->locs = grown;
        st->locs_cap = next_cap;
    }
    st->locs[st->locs_len].by = by;
    st->locs[st->locs_len].bx = bx;
    st->locs[st->locs_len].nat_idx = nat_idx;
    st->locs_len += 1;
    return 1;
}

static int jpws_mod_blocks_push(jpws_refinement_embed_state* st, JDIMENSION by, JDIMENSION bx, const JCOEF blk[64]) {
    if (st->mod_blocks_len == st->mod_blocks_cap) {
        size_t next_cap = st->mod_blocks_cap == 0 ? 64U : st->mod_blocks_cap * 2U;
        if (next_cap < st->mod_blocks_cap || next_cap > SIZE_MAX / sizeof(*st->mod_blocks)) return 0;
        jpws_mod_block* grown = (jpws_mod_block*)realloc(
            st->mod_blocks, next_cap * sizeof(*st->mod_blocks));
        if (grown == NULL) return 0;
        st->mod_blocks = grown;
        st->mod_blocks_cap = next_cap;
    }
    st->mod_blocks[st->mod_blocks_len].by = by;
    st->mod_blocks[st->mod_blocks_len].bx = bx;
    memcpy(st->mod_blocks[st->mod_blocks_len].orig, blk, sizeof(st->mod_blocks[0].orig));
    st->mod_blocks_len += 1;
    return 1;
}

static void jpws_set_refinement_bit(jpws_refinement_embed_state* st, jvirt_barray_ptr* coeffs,
                                    size_t idx, int bit) {
    jpws_refinement_bit_loc loc = st->locs[idx];
    JBLOCKARRAY row = (*st->dinfo.mem->access_virt_barray)(
        (j_common_ptr)&st->dinfo, coeffs[0], loc.by, 1, TRUE);
    JCOEF c = row[0][loc.bx][loc.nat_idx];
    int mag = (c >= 0) ? (int)c : -(int)c;
    mag = (mag & ~1) | (bit & 1);
    row[0][loc.bx][loc.nat_idx] = (JCOEF)((c >= 0) ? mag : -mag);
}

static int jpws_exceeds_pixel_distortion(jpws_refinement_embed_state* st, jvirt_barray_ptr* coeffs,
                                         const JQUANT_TBL* qtbl, int used_promotion) {
    for (size_t i = 0; i < st->mod_blocks_len; ++i) {
        const jpws_mod_block* snap = &st->mod_blocks[i];
        JBLOCKARRAY row = (*st->dinfo.mem->access_virt_barray)(
            (j_common_ptr)&st->dinfo, coeffs[0], snap->by, 1, FALSE);
        const JCOEF* cur = row[0][snap->bx];
        int delta[64];
        memset(delta, 0, sizeof(delta));
        int64_t orig_ac_energy = 0;
        int64_t delta_ac_energy = 0;
        int any_diff = 0;
        for (size_t nat = 1; nat < 64; ++nat) {
            int64_t qv = (int64_t)qtbl->quantval[nat];
            int64_t orig_deq = (int64_t)snap->orig[nat] * qv;
            orig_ac_energy += orig_deq * orig_deq;
            int diff = (int)cur[nat] - (int)snap->orig[nat];
            if (diff != 0) {
                int64_t d_deq = (int64_t)diff * qv;
                delta[nat] = (int)d_deq;
                delta_ac_energy += d_deq * d_deq;
                any_diff = 1;
            }
        }
        if (any_diff) {
            int block_diff = jpws_max_block_idct_diff(delta);
            if (used_promotion) {
                if (block_diff > JPWS_MAX_REFINEMENT_PIXEL_DIFF ||
                    (block_diff > JPWS_MAX_REFINEMENT_PROMOTE_PIXEL_DIFF && delta_ac_energy * 4 > orig_ac_energy)) {
                    return 1;
                }
            } else if (block_diff > JPWS_MAX_REFINEMENT_PIXEL_DIFF &&
                       delta_ac_energy * 4 > orig_ac_energy) {
                return 1;
            }
        }
    }
    return 0;
}

static void jpws_restore_modified_blocks(jpws_refinement_embed_state* st, jvirt_barray_ptr* coeffs) {
    for (size_t i = 0; i < st->mod_blocks_len; ++i) {
        const jpws_mod_block* snap = &st->mod_blocks[i];
        JBLOCKARRAY row = (*st->dinfo.mem->access_virt_barray)(
            (j_common_ptr)&st->dinfo, coeffs[0], snap->by, 1, TRUE);
        memcpy(row[0][snap->bx], snap->orig, sizeof(snap->orig));
    }
    st->mod_blocks_len = 0;
    st->locs_len = 0;
}

/* Returns 1 if >= JPWS_MIN_REQUIRED_REFINEMENT_BITS collected, 0 if unsuitable, -1 on OOM. */
static int jpws_collect_refinement_locs(jpws_refinement_embed_state* st, jvirt_barray_ptr* coeffs,
                                        const JQUANT_TBL* qtbl, JDIMENSION wb, size_t total_blocks,
                                        size_t max_mod_blocks, int promote_ones) {
    size_t zeroed_ones = 0;
    for (size_t step = 0; step < total_blocks; ++step) {
        size_t b = total_blocks - 1 - step;
        JDIMENSION by = (JDIMENSION)(b / wb);
        JDIMENSION bx = (JDIMENSION)(b % wb);
        JBLOCKARRAY row = (*st->dinfo.mem->access_virt_barray)(
            (j_common_ptr)&st->dinfo, coeffs[0], by, 1, TRUE);
        JCOEF* blk = row[0][bx];

        int block_touched = 0;
        for (int k = 1; k < 64; ++k) {
            if (blk[JPWS_ZIGZAG_TO_NATURAL[k]] != 0) {
                block_touched = 1;
                break;
            }
        }
        if (!block_touched) continue;

        if (st->mod_blocks_len >= max_mod_blocks) {
            return 0;
        }
        if (!jpws_mod_blocks_push(st, by, bx, blk)) {
            return -1;
        }

        int promoted_in_block = 0;
        for (int k = 1; k < 64; ++k) {
            int nat = JPWS_ZIGZAG_TO_NATURAL[k];
            JCOEF c = blk[nat];
            if (c == 1 || c == -1) {
                if (promote_ones &&
                    (int)qtbl->quantval[nat] <= JPWS_MAX_REFINEMENT_PROMOTE_QUANT &&
                    promoted_in_block < JPWS_MAX_REFINEMENT_PROMOTED_PER_BLOCK) {
                    blk[nat] = (JCOEF)((c > 0) ? 2 : -2);
                    ++promoted_in_block;
                } else {
                    blk[nat] = 0;
                    if (++zeroed_ones > JPWS_MAX_REFINEMENT_ZEROED_ONES) {
                        return 0;
                    }
                }
            }
        }
        for (int k = 63; k >= 1; --k) {
            int nat = JPWS_ZIGZAG_TO_NATURAL[k];
            JCOEF c = blk[nat];
            if (c >= 2 || c <= -2) {
                if (!jpws_locs_push(st, by, bx, nat)) {
                    return -1;
                }
            }
        }
        if (st->locs_len >= JPWS_MIN_REFINEMENT_BITS) break;
    }
    return st->locs_len >= JPWS_MIN_REQUIRED_REFINEMENT_BITS ? 1 : 0;
}

static int jpws_write_progressive_coeffs(jpws_refinement_embed_state* st, jvirt_barray_ptr* coeffs,
                                         jpws_byte_buf* dst) {
    dst->len = 0;
    memset(&st->cman.summary, 0, sizeof(st->cman.summary));
    st->cman.error_text[0] = '\0';
    memset(&st->cinfo, 0, sizeof(st->cinfo));
    st->cinfo.err = jpeg_std_error(&st->cman.pub);
    st->cman.pub.error_exit = jpws_error_exit;
    st->cman.pub.emit_message = jpws_emit_message;
    st->cman.pub.output_message = jpws_output_message;

    if (setjmp(st->cman.jump) != 0) {
        if (st->c_created) {
            jpeg_destroy_compress(&st->cinfo);
            st->c_created = 0;
        }
        dst->len = 0;
        return 0;
    }

    jpeg_create_compress(&st->cinfo);
    st->c_created = 1;
    st->cinfo.mem->max_memory_to_use = JPWS_MAX_LIBJPEG_MEMORY_BYTES;
    st->dest.pub.init_destination = jpws_dest_init;
    st->dest.pub.empty_output_buffer = jpws_dest_empty;
    st->dest.pub.term_destination = jpws_dest_term;
    st->dest.out = dst;
    st->cinfo.dest = &st->dest.pub;

    jpeg_copy_critical_parameters(&st->dinfo, &st->cinfo);
    st->cinfo.optimize_coding = TRUE;
    jpeg_simple_progression(&st->cinfo);
    jpeg_write_coefficients(&st->cinfo, coeffs);
    jpeg_finish_compress(&st->cinfo);
    jpeg_destroy_compress(&st->cinfo);
    st->c_created = 0;

    return dst->len > 0 && !st->cman.summary.fatal_error && !st->cman.summary.has_warning;
}

static int jpws_has_close_before(const unsigned char* bytes, size_t len, size_t limit) {
    size_t max_i = len > 0 ? len - 1 : 0;
    size_t end = limit < max_i ? limit : max_i;
    for (size_t i = 0; i < end; ++i) {
        if (bytes[i] == 0x23 && bytes[i + 1] == 0x3E) return 1;
    }
    return 0;
}

static int jpws_has_forbidden_trailer_after(const unsigned char* bytes, size_t len, size_t start) {
    for (size_t i = start; i < len; ++i) {
        if (bytes[i] == 0x0A || bytes[i] == 0x0D) return 1;
        if (i + 1 < len && bytes[i] == 0x23 && bytes[i + 1] == 0x3E) return 1;
    }
    return 0;
}

int jpws_embed_refinement_tail(const unsigned char* jpg, size_t jpg_size,
                               unsigned char** out_buf, size_t* out_size) {
    *out_buf = NULL;
    *out_size = 0;
    if (jpg == NULL || jpg_size == 0 || jpg_size > (size_t)ULONG_MAX) {
        return JPWS_EMBED_FATAL_ERROR;
    }

    jpws_refinement_embed_state* st =
        (jpws_refinement_embed_state*)calloc(1, sizeof(*st));
    if (st == NULL) {
        return JPWS_EMBED_FATAL_ERROR;
    }

    st->dinfo.err = jpeg_std_error(&st->dman.pub);
    st->dman.pub.error_exit = jpws_error_exit;
    st->dman.pub.emit_message = jpws_emit_message;
    st->dman.pub.output_message = jpws_output_message;

    if (setjmp(st->dman.jump) != 0) {
        jpws_destroy_embed_state(st);
        return JPWS_EMBED_FATAL_ERROR;
    }

    jpeg_create_decompress(&st->dinfo);
    st->d_created = 1;
    st->dinfo.mem->max_memory_to_use = JPWS_MAX_LIBJPEG_MEMORY_BYTES;
    st->dman.progress.progress_monitor = jpws_progress_monitor;
    st->dinfo.progress = &st->dman.progress;

    jpeg_mem_src(&st->dinfo, jpg, (unsigned long)jpg_size);
    (void)jpeg_read_header(&st->dinfo, TRUE);

    int header_ok =
        st->dinfo.image_width > 0 && st->dinfo.image_height > 0 &&
        st->dinfo.image_width <= JPWS_MAX_COVER_IMAGE_DIMENSION &&
        st->dinfo.image_height <= JPWS_MAX_COVER_IMAGE_DIMENSION &&
        (size_t)st->dinfo.image_width * (size_t)st->dinfo.image_height <= JPWS_MAX_COVER_IMAGE_PIXELS &&
        (st->dinfo.num_components == 1 || st->dinfo.num_components == 3) &&
        st->dinfo.comp_info != NULL;
    if (!header_ok) {
        jpws_destroy_embed_state(st);
        return JPWS_EMBED_FATAL_ERROR;
    }

    int qno = st->dinfo.comp_info[0].quant_tbl_no;
    if (qno < 0 || qno >= NUM_QUANT_TBLS || st->dinfo.quant_tbl_ptrs[qno] == NULL) {
        jpws_destroy_embed_state(st);
        return JPWS_EMBED_FATAL_ERROR;
    }
    const JQUANT_TBL* qtbl = st->dinfo.quant_tbl_ptrs[qno];
    if ((int)qtbl->quantval[1] > JPWS_MAX_REFINEMENT_LOW_FREQ_QUANT ||
        (int)qtbl->quantval[8] > JPWS_MAX_REFINEMENT_LOW_FREQ_QUANT) {
        jpws_destroy_embed_state(st);
        return JPWS_EMBED_UNSUITABLE;
    }

    jvirt_barray_ptr* coeffs = jpeg_read_coefficients(&st->dinfo);
    if (coeffs == NULL || st->dman.summary.fatal_error || st->dman.summary.has_warning) {
        jpws_destroy_embed_state(st);
        return JPWS_EMBED_FATAL_ERROR;
    }

    JDIMENSION wb = st->dinfo.comp_info[0].width_in_blocks;
    JDIMENSION hb = st->dinfo.comp_info[0].height_in_blocks;
    if (wb == 0 || hb == 0) {
        jpws_destroy_embed_state(st);
        return JPWS_EMBED_UNSUITABLE;
    }
    size_t total_blocks = (size_t)wb * (size_t)hb;
    size_t pct_limit = (total_blocks * JPWS_MAX_REFINEMENT_MODIFIED_BLOCK_PCT) / 100U;
    size_t max_mod_blocks = pct_limit < JPWS_MAX_REFINEMENT_MODIFIED_BLOCKS
        ? pct_limit : JPWS_MAX_REFINEMENT_MODIFIED_BLOCKS;
    if (max_mod_blocks == 0) {
        jpws_destroy_embed_state(st);
        return JPWS_EMBED_UNSUITABLE;
    }

    int used_promotion = 0;
    int collect_rc = jpws_collect_refinement_locs(st, coeffs, qtbl, wb, total_blocks, max_mod_blocks, 0);
    if (collect_rc < 0) {
        jpws_destroy_embed_state(st);
        return JPWS_EMBED_FATAL_ERROR;
    }
    if (collect_rc == 0) {
        jpws_restore_modified_blocks(st, coeffs);
        if ((int)qtbl->quantval[1] <= JPWS_MAX_REFINEMENT_PROMOTE_QUANT &&
            (int)qtbl->quantval[8] <= JPWS_MAX_REFINEMENT_PROMOTE_QUANT) {
            collect_rc = jpws_collect_refinement_locs(st, coeffs, qtbl, wb, total_blocks, max_mod_blocks, 1);
            if (collect_rc < 0) {
                jpws_destroy_embed_state(st);
                return JPWS_EMBED_FATAL_ERROR;
            }
            if (collect_rc > 0) {
                used_promotion = 1;
            }
        }
        if (!used_promotion) {
            jpws_destroy_embed_state(st);
            return JPWS_EMBED_UNSUITABLE;
        }
    }

    for (size_t i = 0; i < st->locs_len / 2; ++i) {
        jpws_refinement_bit_loc tmp = st->locs[i];
        st->locs[i] = st->locs[st->locs_len - 1 - i];
        st->locs[st->locs_len - 1 - i] = tmp;
    }

    for (size_t i = 0; i < st->locs_len; ++i) jpws_set_refinement_bit(st, coeffs, i, 0);
    if (!jpws_write_progressive_coeffs(st, coeffs, &st->base0)) {
        jpws_destroy_embed_state(st);
        return JPWS_EMBED_FATAL_ERROR;
    }
    jpws_set_refinement_bit(st, coeffs, 0, 1);
    if (!jpws_write_progressive_coeffs(st, coeffs, &st->base1)) {
        jpws_destroy_embed_state(st);
        return JPWS_EMBED_FATAL_ERROR;
    }
    jpws_set_refinement_bit(st, coeffs, 0, 0);

    size_t min_len = st->base0.len < st->base1.len ? st->base0.len : st->base1.len;
    size_t diff_byte = 0;
    while (diff_byte < min_len && st->base0.data[diff_byte] == st->base1.data[diff_byte]) ++diff_byte;
    if (diff_byte >= min_len) {
        jpws_destroy_embed_state(st);
        return JPWS_EMBED_UNSUITABLE;
    }

    unsigned char xor_mask = (unsigned char)(st->base0.data[diff_byte] ^ st->base1.data[diff_byte]);
    if (xor_mask == 0 || (xor_mask & (unsigned char)(xor_mask - 1)) != 0) {
        jpws_destroy_embed_state(st);
        return JPWS_EMBED_UNSUITABLE;
    }
    int bit_in_byte = 0;
    while (bit_in_byte < 8 && ((xor_mask >> (7 - bit_in_byte)) & 1) == 0) ++bit_in_byte;
    size_t align_skip = (bit_in_byte == 0) ? 0U : (size_t)(8 - bit_in_byte);
    size_t base_payload_byte = diff_byte + (align_skip > 0 ? 1U : 0U);

    int saw_close_collision = 0;
    for (size_t extra_bytes = 0; extra_bytes <= 1; ++extra_bytes) {
        size_t start_bit = align_skip + extra_bytes * 8U;
        if (start_bit + sizeof(JPWS_TAIL_EMBED_PAYLOAD) * 8U > st->locs_len) break;

        for (size_t i = 0; i < st->locs_len; ++i) jpws_set_refinement_bit(st, coeffs, i, 0);
        if (align_skip > 0 && diff_byte > 0 &&
            st->base0.data[diff_byte - 1] == 0x23 && st->base0.data[diff_byte] == 0x3E) {
            jpws_set_refinement_bit(st, coeffs, align_skip - 1, 1);
        }
        for (size_t b = 0; b < sizeof(JPWS_TAIL_EMBED_PAYLOAD); ++b) {
            for (int k = 0; k < 8; ++k) {
                jpws_set_refinement_bit(st, coeffs, start_bit + b * 8U + (size_t)k,
                                        (JPWS_TAIL_EMBED_PAYLOAD[b] >> (7 - k)) & 1);
            }
        }
        if (jpws_exceeds_pixel_distortion(st, coeffs, qtbl, used_promotion)) {
            continue;
        }
        if (!jpws_write_progressive_coeffs(st, coeffs, &st->candidate)) {
            jpws_destroy_embed_state(st);
            return JPWS_EMBED_FATAL_ERROR;
        }

        size_t expected_pos = base_payload_byte + extra_bytes;
        if (st->candidate.len < expected_pos + sizeof(JPWS_TAIL_EMBED_PAYLOAD) + 2U ||
            st->candidate.data[st->candidate.len - 2] != 0xFF ||
            st->candidate.data[st->candidate.len - 1] != 0xD9) {
            continue;
        }
        if (memcmp(st->candidate.data + expected_pos, JPWS_TAIL_EMBED_PAYLOAD, sizeof(JPWS_TAIL_EMBED_PAYLOAD)) != 0) {
            continue;
        }
        if (jpws_has_close_before(st->candidate.data, st->candidate.len, expected_pos)) {
            saw_close_collision = 1;
            continue;
        }
        if (jpws_has_forbidden_trailer_after(st->candidate.data, st->candidate.len,
                                             expected_pos + sizeof(JPWS_TAIL_EMBED_PAYLOAD))) {
            continue;
        }

        if (jpeg_finish_decompress(&st->dinfo) == FALSE ||
            st->dman.summary.fatal_error || st->dman.summary.has_warning) {
            jpws_destroy_embed_state(st);
            return JPWS_EMBED_FATAL_ERROR;
        }
        *out_buf = st->candidate.data;
        *out_size = st->candidate.len;
        st->candidate.data = NULL;
        st->candidate.len = 0;
        st->candidate.cap = 0;
        jpws_destroy_embed_state(st);
        return JPWS_EMBED_OK;
    }

    jpws_destroy_embed_state(st);
    return saw_close_collision ? JPWS_EMBED_COMMENT_CLOSE_COLLISION : JPWS_EMBED_UNSUITABLE;
}

void jpws_free_buffer(void* ptr) { free(ptr); }

int jpws_test_lossless_progressive_roundtrip(const unsigned char* jpg, size_t jpg_size,
                                             int preserve_app,
                                             unsigned char** out_buf, size_t* out_size) {
    *out_buf = NULL;
    *out_size = 0;
    if (jpg == NULL || jpg_size == 0 || jpg_size > (size_t)ULONG_MAX) return -1;

    struct jpeg_decompress_struct dinfo;
    struct jpeg_error_mgr djerr;
    memset(&dinfo, 0, sizeof(dinfo));
    dinfo.err = jpeg_std_error(&djerr);
    jpeg_create_decompress(&dinfo);
    if (preserve_app) {
        jpeg_save_markers(&dinfo, JPEG_APP0, 0xFFFF);
        jpeg_save_markers(&dinfo, JPEG_APP0 + 2, 0xFFFF);
    }
    jpeg_mem_src(&dinfo, jpg, (unsigned long)jpg_size);
    (void)jpeg_read_header(&dinfo, TRUE);
    jvirt_barray_ptr* coeffs = jpeg_read_coefficients(&dinfo);
    if (coeffs == NULL) {
        jpeg_destroy_decompress(&dinfo);
        return -1;
    }

    struct jpeg_compress_struct cinfo;
    struct jpeg_error_mgr cjerr;
    unsigned char* out = NULL;
    unsigned long out_sz = 0;
    memset(&cinfo, 0, sizeof(cinfo));
    cinfo.err = jpeg_std_error(&cjerr);
    jpeg_create_compress(&cinfo);
    jpeg_mem_dest(&cinfo, &out, &out_sz);
    jpeg_copy_critical_parameters(&dinfo, &cinfo);
    if (preserve_app) {
        cinfo.write_JFIF_header = FALSE;
    }
    cinfo.optimize_coding = TRUE;
    jpeg_simple_progression(&cinfo);
    jpeg_write_coefficients(&cinfo, coeffs);
    if (preserve_app) {
        for (jpeg_saved_marker_ptr m = dinfo.marker_list; m != NULL; m = m->next) {
            jpeg_write_marker(&cinfo, m->marker, m->data, m->data_length);
        }
    }
    jpeg_finish_compress(&cinfo);
    jpeg_destroy_compress(&cinfo);
    (void)jpeg_finish_decompress(&dinfo);
    jpeg_destroy_decompress(&dinfo);

    *out_buf = out;
    *out_size = (size_t)out_sz;
    return 0;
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
