#include <stddef.h>
#include <stdlib.h>

typedef struct jpws_stbir_arena {
    void* buffer;
    size_t capacity;
    int in_use;
} jpws_stbir_arena;

static void* jpws_stbir_malloc(size_t size, void* user_data) {
    size_t req = size == 0 ? 1 : size;
    if (user_data != NULL) {
        jpws_stbir_arena* arena = (jpws_stbir_arena*)user_data;
        if (!arena->in_use) {
            if (req > arena->capacity) {
                void* grown = realloc(arena->buffer, req);
                if (grown == NULL) {
                    return NULL;
                }
                arena->buffer = grown;
                arena->capacity = req;
            }
            arena->in_use = 1;
            return arena->buffer;
        }
    }
    return malloc(req);
}

static void jpws_stbir_free(void* ptr, void* user_data) {
    if (ptr == NULL) {
        return;
    }
    if (user_data != NULL) {
        jpws_stbir_arena* arena = (jpws_stbir_arena*)user_data;
        if (ptr == arena->buffer) {
            arena->in_use = 0;
            return;
        }
    }
    free(ptr);
}

#if defined(__GNUC__) && !defined(__clang__)
#pragma GCC push_options
#endif
#pragma GCC diagnostic push
#pragma GCC diagnostic ignored "-Wunused-function"
#define STB_IMAGE_RESIZE_STATIC
#if defined(__GNUC__) || defined(__clang__)
#define STBIR_ASSERT(x) ((x) ? (void)0 : __builtin_trap())
#else
#define STBIR_ASSERT(x) ((x) ? (void)0 : abort())
#endif
#define STBIR_MALLOC(size, user_data) jpws_stbir_malloc((size), (user_data))
#define STBIR_FREE(ptr, user_data)    jpws_stbir_free((ptr), (user_data))
#define STB_IMAGE_RESIZE_IMPLEMENTATION
#include "../../../src/stb_image/include/stb_image_resize2.h"
#pragma GCC diagnostic pop
#if defined(__GNUC__) && !defined(__clang__)
#pragma GCC pop_options
#endif

jpws_stbir_arena* jpws_stbir_arena_create(void) {
    return (jpws_stbir_arena*)calloc(1, sizeof(jpws_stbir_arena));
}

void jpws_stbir_arena_destroy(jpws_stbir_arena* arena) {
    if (arena != NULL) {
        free(arena->buffer);
        free(arena);
    }
}

/* Mirrors STBIR_RESIZE + StbirScratchArena in jpeg_process.cpp (STBIR_RGB, sRGB).
   Returns nonzero on success. */
int jpws_stbir_resize_uint8_srgb_rgb_with_arena(
    jpws_stbir_arena* arena,
    const unsigned char* input,
    int input_w,
    int input_h,
    unsigned char* output,
    int output_w,
    int output_h) {
    STBIR_RESIZE resize;
    stbir_resize_init(
        &resize,
        input, input_w, input_h, 0,
        output, output_w, output_h, 0,
        STBIR_RGB, STBIR_TYPE_UINT8_SRGB);
    stbir_set_user_data(&resize, arena);
    return stbir_resize_extended(&resize) != 0;
}
