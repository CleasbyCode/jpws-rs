#define STB_IMAGE_RESIZE_IMPLEMENTATION
#include "../../../src/stb_image/include/stb_image_resize2.h"

/* Mirrors the single stb call in jpeg_process.cpp (STBIR_RGB layout).
   Returns nonzero on success, like stbir_resize_uint8_srgb (v2 returns pointer != NULL). */
int jpws_stbir_resize_uint8_srgb_rgb(const unsigned char* input, int input_w, int input_h,
                                     unsigned char* output, int output_w, int output_h) {
    return stbir_resize_uint8_srgb(input, input_w, input_h, 0,
                                   output, output_w, output_h, 0,
                                   STBIR_RGB) != NULL;
}
