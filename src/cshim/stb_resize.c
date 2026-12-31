#include <stddef.h>
#include <stdlib.h>

typedef struct jpws_stbir_arena {
    void* buffer;
    size_t capacity;
    int in_use;
} jpws_stbir_arena;

static void* jpws_stbir_malloc(size_t size, void* user_data) {
    size_t req = size ? size : 1;
    if (user_data != NULL) {
        jpws_stbir_arena* a = (jpws_stbir_arena*)user_data;
        if (!a->in_use) {
            if (req > a->capacity) {
                void* grown = realloc(a->buffer, req);
                if (grown == NULL) return NULL;
                a->buffer = grown;
                a->capacity = req;
            }
            a->in_use = 1;
            return a->buffer;
        }
    }
    return malloc(req);
}

static void jpws_stbir_free(void* ptr, void* user_data) {
    if (ptr == NULL) return;
    if (user_data != NULL) {
        jpws_stbir_arena* a = (jpws_stbir_arena*)user_data;
        if (ptr == a->buffer) { a->in_use = 0; return; }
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
#include "../stb_image/include/stb_image_resize2.h"
#pragma GCC diagnostic pop
#if defined(__GNUC__) && !defined(__clang__)
#pragma GCC pop_options
#endif

jpws_stbir_arena* jpws_stbir_arena_create(void) {
    return (jpws_stbir_arena*)calloc(1, sizeof(jpws_stbir_arena));
}

void jpws_stbir_arena_destroy(jpws_stbir_arena* arena) {
    if (arena != NULL) { free(arena->buffer); free(arena); }
}

int jpws_stbir_resize_uint8_srgb_rgb_with_arena(
    jpws_stbir_arena* arena, const unsigned char* input, int input_w, int input_h,
    unsigned char* output, int output_w, int output_h) {
    STBIR_RESIZE resize;
    stbir_resize_init(&resize, input, input_w, input_h, 0, output, output_w, output_h, 0,
                      STBIR_RGB, STBIR_TYPE_UINT8_SRGB);
    stbir_set_user_data(&resize, arena);
    return stbir_resize_extended(&resize) != 0;
}
