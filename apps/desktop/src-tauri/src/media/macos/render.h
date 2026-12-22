// Timelapse rendering, MP4 export and the native player on macOS.
// Rust owns every handle; nothing here keeps a reference to caller memory
// after a call returns. Times are microseconds on the stream's own axis.
#pragma once
#include <stddef.h>
#include <stdint.h>

typedef struct hhh_dec hhh_dec;
typedef struct hhh_enc hhh_enc;
typedef struct hhh_mp4 hhh_mp4;
typedef struct hhh_player hhh_player;

typedef struct {
    uint32_t x, y, w, h;
} hhh_rect;

// One decoded picture drawn into the canvas: the shown picture of `dec` at
// `pts_us`, `src` of it scaled into `dst`.
typedef struct {
    hhh_dec *dec;
    int64_t pts_us;
    hhh_rect dst;
    hhh_rect src;
} hhh_layer;

// Called on the caller's thread with one encoded AVCC sample.
typedef int (*hhh_sample_fn)(void *ctx, const uint8_t *data, size_t len,
                             int64_t pts_us, int64_t duration_us, int key);

hhh_dec *hhh_dec_new(const uint8_t *avcc, size_t len);
// Queues one sample in decode order. With `show`, its picture is kept for
// a coming frame; without, it is decoded only.
int hhh_dec_decode(hhh_dec *dec, const uint8_t *data, size_t len, int64_t pts_us,
                   int64_t duration_us, int key, int show);
// Waits for queued samples and makes the last shown picture current;
// returns 1 when there is one.
int hhh_dec_wait(hhh_dec *dec);
// Reads one BGRA pixel of the current picture; for tests.
int hhh_dec_pixel(hhh_dec *dec, uint32_t x, uint32_t y, uint8_t out[4]);
void hhh_dec_free(hhh_dec *dec);

hhh_enc *hhh_enc_new(uint32_t width, uint32_t height, uint32_t fps, uint32_t bitrate,
                     uint32_t keyframe_frames);
// Draws the layers over a neutral background and encodes the frame.
int hhh_enc_frame(hhh_enc *enc, const hhh_layer *layers, size_t count, int64_t pts_us,
                  int64_t duration_us, hhh_sample_fn out, void *ctx);
// Encodes a colour, varied per pixel by up to `noise`, with `number` drawn
// as 16 black or white blocks along the top; for synthetic test streams.
int hhh_enc_solid(hhh_enc *enc, uint32_t rgb, uint32_t number, uint32_t noise, int64_t pts_us,
                  int64_t duration_us, hhh_sample_fn out, void *ctx);
int hhh_enc_finish(hhh_enc *enc, hhh_sample_fn out, void *ctx);
size_t hhh_enc_avcc(hhh_enc *enc, uint8_t *out, size_t limit);
void hhh_enc_free(hhh_enc *enc);

// Writes samples as they are, without re-encoding, to a new MP4 at `path`.
hhh_mp4 *hhh_mp4_new(const char *path, const uint8_t *avcc, size_t len);
int hhh_mp4_add(hhh_mp4 *mp4, const uint8_t *data, size_t len, int64_t pts_us,
                int64_t duration_us, int key);
int hhh_mp4_finish(hhh_mp4 *mp4);
// Cancels an unfinished file; the caller removes it.
void hhh_mp4_free(hhh_mp4 *mp4);
// Counts the video samples of an MP4 and their total duration.
int hhh_mp4_inspect(const char *path, int64_t *frames, int64_t *duration_us,
                    uint32_t *width, uint32_t *height);

// parent is the native host of the main webview; zero is headless.
// box: full and visible rectangles (x, y, width, height), in viewport fractions.
hhh_player *hhh_player_new(uintptr_t parent);
void hhh_player_place(hhh_player *player, const double *box);
int hhh_player_format(hhh_player *player, const uint8_t *avcc, size_t len);
void hhh_player_flush(hhh_player *player);
int hhh_player_enqueue(hhh_player *player, const uint8_t *data, size_t len, int64_t pts_us,
                       int64_t duration_us, int key, int show);
void hhh_player_set_clock(hhh_player *player, int64_t at_us, float rate);
// Returns 0 once the surface was closed.
int hhh_player_clock(hhh_player *player, int64_t *at_us, float *rate);
int hhh_player_ready(hhh_player *player);
// 1 while rendering, 2 after a failure, 0 before the first sample.
int hhh_player_status(hhh_player *player);
void hhh_player_free(hhh_player *player);
