#pragma once

extern "C" {
#include "../macos/render.h"

// Only masked, tightly sized pictures may be passed by the capture worker.
// The callback can read avcC on the first sample. All times are microseconds.
int hhh_enc_bgra(hhh_enc *enc, const uint8_t *bgra, uint32_t stride,
                 int64_t pts_us, int64_t duration_us, int force_key,
                 hhh_sample_fn out, void *ctx);
int hhh_enc_hardware(hhh_enc *enc);

// Top-down BGRA, valid until the next decode or free on this decoder.
const uint8_t *hhh_dec_bgra(hhh_dec *dec, uint32_t *width, uint32_t *height);
}
