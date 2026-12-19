#import <AVFoundation/AVFoundation.h>
#import <AppKit/AppKit.h>
#import <CoreImage/CoreImage.h>
#import <CoreMedia/CoreMedia.h>
#import <QuartzCore/QuartzCore.h>
#import <VideoToolbox/VideoToolbox.h>
#include <pthread.h>
#include "render.h"

static CMTime us(int64_t value) { return CMTimeMake(value, 1000000); }

static int64_t to_us(CMTime time) {
    return CMTIME_IS_NUMERIC(time) ? CMTimeConvertScale(time, 1000000, kCMTimeRoundingMethod_RoundHalfAwayFromZero).value : 0;
}

// Reads SPS and PPS out of an avcC record into a format description.
static CMVideoFormatDescriptionRef describe(const uint8_t *avcc, size_t len) {
    if (len < 7) return NULL;
    int nal = (avcc[4] & 3) + 1;
    const uint8_t *sets[32];
    size_t sizes[32];
    size_t count = 0, at = 5;
    for (int pass = 0; pass < 2; pass++) {
        if (at >= len) return NULL;
        int n = pass == 0 ? (avcc[at] & 0x1f) : avcc[at];
        at += 1;
        for (int i = 0; i < n; i++) {
            if (at + 2 > len || count == 32) return NULL;
            size_t size = ((size_t)avcc[at] << 8) | avcc[at + 1];
            at += 2;
            if (at + size > len) return NULL;
            sets[count] = avcc + at;
            sizes[count] = size;
            count++;
            at += size;
        }
    }
    CMVideoFormatDescriptionRef format = NULL;
    if (CMVideoFormatDescriptionCreateFromH264ParameterSets(kCFAllocatorDefault, count, sets, sizes, nal, &format)) return NULL;
    return format;
}

// Copies caller memory into a sample buffer that may outlive the call.
static CMSampleBufferRef sample(CMFormatDescriptionRef format, const uint8_t *data, size_t len, int64_t pts,
                                int64_t duration, int key, int show) {
    CMBlockBufferRef block = NULL;
    if (CMBlockBufferCreateWithMemoryBlock(kCFAllocatorDefault, NULL, len, kCFAllocatorDefault, NULL, 0, len,
                                           kCMBlockBufferAssureMemoryNowFlag, &block))
        return NULL;
    if (CMBlockBufferReplaceDataBytes(data, block, 0, len)) {
        CFRelease(block);
        return NULL;
    }
    CMSampleTimingInfo timing = {.duration = us(duration), .presentationTimeStamp = us(pts), .decodeTimeStamp = kCMTimeInvalid};
    CMSampleBufferRef buffer = NULL;
    OSStatus status = CMSampleBufferCreateReady(kCFAllocatorDefault, block, format, 1, 1, &timing, 1, &len, &buffer);
    CFRelease(block);
    if (status) return NULL;
    CFArrayRef attachments = CMSampleBufferGetSampleAttachmentsArray(buffer, true);
    if (attachments && CFArrayGetCount(attachments)) {
        CFMutableDictionaryRef dict = (CFMutableDictionaryRef)CFArrayGetValueAtIndex(attachments, 0);
        if (!key) CFDictionarySetValue(dict, kCMSampleAttachmentKey_NotSync, kCFBooleanTrue);
        if (!show) CFDictionarySetValue(dict, kCMSampleAttachmentKey_DoNotDisplay, kCFBooleanTrue);
    }
    return buffer;
}

// Hands one encoded sample to Rust; returns its callback's answer.
static int deliver(CMSampleBufferRef buffer, hhh_sample_fn out, void *ctx) {
    CMBlockBufferRef block = CMSampleBufferGetDataBuffer(buffer);
    if (!block) return 0;
    size_t len = CMBlockBufferGetDataLength(block);
    NSMutableData *data = [NSMutableData dataWithLength:len];
    if (CMBlockBufferCopyDataBytes(block, 0, len, data.mutableBytes)) return -1;
    int key = 1;
    CFArrayRef attachments = CMSampleBufferGetSampleAttachmentsArray(buffer, false);
    if (attachments && CFArrayGetCount(attachments)) {
        CFDictionaryRef dict = CFArrayGetValueAtIndex(attachments, 0);
        CFBooleanRef notSync = CFDictionaryGetValue(dict, kCMSampleAttachmentKey_NotSync);
        key = !(notSync && CFBooleanGetValue(notSync));
    }
    return out(ctx, data.bytes, len, to_us(CMSampleBufferGetPresentationTimeStamp(buffer)),
               to_us(CMSampleBufferGetDuration(buffer)), key);
}

// MARK: decoding

// Shown pictures wait here, oldest first, until a frame draws them.
#define KEPT 8

struct hhh_dec {
    VTDecompressionSessionRef session;
    CMVideoFormatDescriptionRef format;
    pthread_mutex_t lock;
    pthread_cond_t arrived;
    int64_t kept_pts[KEPT];
    CVPixelBufferRef kept[KEPT];
    int count;
    _Atomic int failed;
    // The picture drawn last, or read by tests.
    CVPixelBufferRef picture;
};

hhh_dec *hhh_dec_new(const uint8_t *avcc, size_t len) {
    CMVideoFormatDescriptionRef format = describe(avcc, len);
    if (!format) return NULL;
    NSDictionary *attrs = @{
        (id)kCVPixelBufferPixelFormatTypeKey : @(kCVPixelFormatType_32BGRA),
        (id)kCVPixelBufferIOSurfacePropertiesKey : @{},
    };
    NSDictionary *spec = @{(id)kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder : @YES};
    VTDecompressionSessionRef session = NULL;
    if (VTDecompressionSessionCreate(kCFAllocatorDefault, format, (__bridge CFDictionaryRef)spec,
                                     (__bridge CFDictionaryRef)attrs, NULL, &session)) {
        CFRelease(format);
        return NULL;
    }
    VTSessionSetProperty(session, kVTDecompressionPropertyKey_RealTime, kCFBooleanFalse);
    hhh_dec *dec = calloc(1, sizeof(hhh_dec));
    dec->session = session;
    dec->format = format;
    pthread_mutex_init(&dec->lock, NULL);
    pthread_cond_init(&dec->arrived, NULL);
    return dec;
}

static void set_picture(hhh_dec *dec, CVPixelBufferRef picture) {
    if (picture) CVPixelBufferRetain(picture);
    if (dec->picture) CVPixelBufferRelease(dec->picture);
    dec->picture = picture;
}

// Runs on the decoder's thread; a failed picture is kept as NULL so a
// waiting frame never hangs.
static void arrive(hhh_dec *dec, int64_t pts, CVPixelBufferRef picture) {
    pthread_mutex_lock(&dec->lock);
    if (dec->count == KEPT) {
        if (dec->kept[0]) CVPixelBufferRelease(dec->kept[0]);
        memmove(dec->kept_pts, dec->kept_pts + 1, sizeof(int64_t) * (KEPT - 1));
        memmove(dec->kept, dec->kept + 1, sizeof(CVPixelBufferRef) * (KEPT - 1));
        dec->count--;
    }
    dec->kept_pts[dec->count] = pts;
    dec->kept[dec->count] = picture ? CVPixelBufferRetain(picture) : NULL;
    dec->count++;
    pthread_cond_broadcast(&dec->arrived);
    pthread_mutex_unlock(&dec->lock);
}

// Queues one sample; the hardware decodes while the caller moves on.
// Pictures that are not shown are never converted or kept.
int hhh_dec_decode(hhh_dec *dec, const uint8_t *data, size_t len, int64_t pts_us, int64_t duration_us, int key,
                   int show) {
    @autoreleasepool {
        if (dec->failed) return -3;
        CMSampleBufferRef buffer = sample(dec->format, data, len, pts_us, duration_us, key, 1);
        if (!buffer) return -1;
        VTDecodeFrameFlags flags = kVTDecodeFrame_EnableAsynchronousDecompression;
        if (!show) flags |= kVTDecodeFrame_DoNotOutputFrame;
        hhh_dec *owner = dec;
        OSStatus status = VTDecompressionSessionDecodeFrameWithOutputHandler(
            dec->session, buffer, flags, NULL,
            ^(OSStatus result, VTDecodeInfoFlags info, CVImageBufferRef image, CMTime pts, CMTime duration) {
              (void)info, (void)pts, (void)duration;
              if (result) owner->failed = result;
              if (show) arrive(owner, pts_us, result ? NULL : image);
            });
        CFRelease(buffer);
        return status ? -2 : 0;
    }
}

// Makes the shown picture at `pts` current, waiting for it to be decoded,
// and drops older ones. Returns 1 when there is a picture, -1 when the
// decoder failed or the picture never came.
static int take(hhh_dec *dec, int64_t pts) {
    pthread_mutex_lock(&dec->lock);
    int i = -1;
    for (int tries = 0; tries < 2; tries++) {
        struct timespec until;
        clock_gettime(CLOCK_REALTIME, &until);
        until.tv_sec += 5;
        for (;;) {
            i = -1;
            for (int k = 0; k < dec->count; k++)
                if (dec->kept_pts[k] == pts) i = k;
            if (i >= 0 || dec->failed) break;
            if (pthread_cond_timedwait(&dec->arrived, &dec->lock, &until)) break;
        }
        if (i >= 0 || dec->failed) break;
        // Not queued as shown: make sure nothing is still in flight.
        pthread_mutex_unlock(&dec->lock);
        VTDecompressionSessionWaitForAsynchronousFrames(dec->session);
        pthread_mutex_lock(&dec->lock);
    }
    CVPixelBufferRef picture = i >= 0 && !dec->failed ? dec->kept[i] : NULL;
    if (i > 0) {
        for (int k = 0; k < i; k++)
            if (dec->kept[k]) CVPixelBufferRelease(dec->kept[k]);
        memmove(dec->kept_pts, dec->kept_pts + i, sizeof(int64_t) * (dec->count - i));
        memmove(dec->kept, dec->kept + i, sizeof(CVPixelBufferRef) * (dec->count - i));
        dec->count -= i;
    }
    set_picture(dec, picture);
    pthread_mutex_unlock(&dec->lock);
    return picture ? 1 : -1;
}

int hhh_dec_wait(hhh_dec *dec) {
    VTDecompressionSessionWaitForAsynchronousFrames(dec->session);
    if (dec->failed) return -1;
    pthread_mutex_lock(&dec->lock);
    int64_t last = dec->count ? dec->kept_pts[dec->count - 1] : INT64_MIN;
    int some = dec->count > 0;
    pthread_mutex_unlock(&dec->lock);
    return some ? take(dec, last) : 0;
}

int hhh_dec_pixel(hhh_dec *dec, uint32_t x, uint32_t y, uint8_t out[4]) {
    CVPixelBufferRef pb = dec->picture;
    if (!pb || x >= CVPixelBufferGetWidth(pb) || y >= CVPixelBufferGetHeight(pb)) return 0;
    CVPixelBufferLockBaseAddress(pb, kCVPixelBufferLock_ReadOnly);
    const uint8_t *row = (const uint8_t *)CVPixelBufferGetBaseAddress(pb) + y * CVPixelBufferGetBytesPerRow(pb);
    memcpy(out, row + x * 4, 4);
    CVPixelBufferUnlockBaseAddress(pb, kCVPixelBufferLock_ReadOnly);
    return 1;
}

void hhh_dec_free(hhh_dec *dec) {
    if (!dec) return;
    VTDecompressionSessionWaitForAsynchronousFrames(dec->session);
    VTDecompressionSessionInvalidate(dec->session);
    CFRelease(dec->session);
    CFRelease(dec->format);
    for (int k = 0; k < dec->count; k++)
        if (dec->kept[k]) CVPixelBufferRelease(dec->kept[k]);
    set_picture(dec, NULL);
    pthread_mutex_destroy(&dec->lock);
    pthread_cond_destroy(&dec->arrived);
    free(dec);
}

// MARK: compositing and encoding

struct hhh_enc {
    VTCompressionSessionRef session;
    uint32_t width, height;
    CIContext *context;
    CIImage *background;
    NSMutableArray *pending;
    NSData *avcc;
    _Atomic int failed;
};

hhh_enc *hhh_enc_new(uint32_t width, uint32_t height, uint32_t fps, uint32_t bitrate, uint32_t keyframe_frames) {
    NSDictionary *spec = @{(id)kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder : @YES};
    NSDictionary *source = @{
        (id)kCVPixelBufferPixelFormatTypeKey : @(kCVPixelFormatType_32BGRA),
        (id)kCVPixelBufferWidthKey : @(width),
        (id)kCVPixelBufferHeightKey : @(height),
        (id)kCVPixelBufferIOSurfacePropertiesKey : @{},
    };
    VTCompressionSessionRef session = NULL;
    if (VTCompressionSessionCreate(kCFAllocatorDefault, (int32_t)width, (int32_t)height, kCMVideoCodecType_H264,
                                   (__bridge CFDictionaryRef)spec, (__bridge CFDictionaryRef)source, NULL, NULL, NULL,
                                   &session))
        return NULL;
    NSDictionary *props = @{
        (id)kVTCompressionPropertyKey_RealTime : @NO,
        (id)kVTCompressionPropertyKey_AllowFrameReordering : @NO,
        (id)kVTCompressionPropertyKey_ProfileLevel : (id)kVTProfileLevel_H264_High_AutoLevel,
        (id)kVTCompressionPropertyKey_AverageBitRate : @(bitrate),
        (id)kVTCompressionPropertyKey_MaxKeyFrameInterval : @(keyframe_frames),
        (id)kVTCompressionPropertyKey_ExpectedFrameRate : @(fps),
        // One colour description end to end, so a round trip keeps colours.
        (id)kVTCompressionPropertyKey_ColorPrimaries : (id)kCVImageBufferColorPrimaries_ITU_R_709_2,
        (id)kVTCompressionPropertyKey_TransferFunction : (id)kCVImageBufferTransferFunction_ITU_R_709_2,
        (id)kVTCompressionPropertyKey_YCbCrMatrix : (id)kCVImageBufferYCbCrMatrix_ITU_R_709_2,
    };
    if (VTSessionSetProperties(session, (__bridge CFDictionaryRef)props) ||
        VTCompressionSessionPrepareToEncodeFrames(session)) {
        VTCompressionSessionInvalidate(session);
        CFRelease(session);
        return NULL;
    }
    hhh_enc *enc = calloc(1, sizeof(hhh_enc));
    enc->session = session;
    enc->width = width;
    enc->height = height;
    // No colour management: decoded values pass through unchanged.
    enc->context = [CIContext contextWithOptions:@{
        kCIContextWorkingColorSpace : [NSNull null],
        kCIContextOutputColorSpace : [NSNull null],
        kCIContextCacheIntermediates : @NO,
    }];
    CIColor *neutral = [CIColor colorWithRed:0.125 green:0.125 blue:0.125 alpha:1];
    enc->background = [[CIImage imageWithColor:neutral] imageByCroppingToRect:CGRectMake(0, 0, width, height)];
    enc->pending = [NSMutableArray array];
    return enc;
}

// Hands every finished sample to Rust, in order.
static int drain(hhh_enc *enc, hhh_sample_fn out, void *ctx) {
    NSArray *ready;
    @synchronized(enc->pending) {
        ready = [enc->pending copy];
        [enc->pending removeAllObjects];
    }
    for (id item in ready) {
        CMSampleBufferRef buffer = (__bridge CMSampleBufferRef)item;
        if (!enc->avcc) {
            CFDictionaryRef atoms = CMFormatDescriptionGetExtension(
                CMSampleBufferGetFormatDescription(buffer), kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms);
            NSData *avcc = atoms ? ((__bridge NSDictionary *)atoms)[@"avcC"] : nil;
            if ([avcc isKindOfClass:NSData.class]) enc->avcc = [avcc copy];
        }
        int result = deliver(buffer, out, ctx);
        if (result) return result;
    }
    return enc->failed ? -3 : 0;
}

static int encode(hhh_enc *enc, CVPixelBufferRef pb, int64_t pts_us, int64_t duration_us, hhh_sample_fn out,
                  void *ctx) {
    NSMutableArray *pending = enc->pending;
    hhh_enc *owner = enc;
    OSStatus status = VTCompressionSessionEncodeFrameWithOutputHandler(
        enc->session, pb, us(pts_us), us(duration_us), NULL, NULL,
        ^(OSStatus result, VTEncodeInfoFlags flags, CMSampleBufferRef buffer) {
          (void)flags;
          if (result) owner->failed = result;
          if (result || !buffer) return;
          @synchronized(pending) {
              [pending addObject:(__bridge id)buffer];
          }
        });
    if (status) return -2;
    return drain(enc, out, ctx);
}

static CVPixelBufferRef canvas(hhh_enc *enc) {
    CVPixelBufferPoolRef pool = VTCompressionSessionGetPixelBufferPool(enc->session);
    CVPixelBufferRef pb = NULL;
    if (!pool || CVPixelBufferPoolCreatePixelBuffer(kCFAllocatorDefault, pool, &pb)) return NULL;
    CVBufferSetAttachment(pb, kCVImageBufferColorPrimariesKey, kCVImageBufferColorPrimaries_ITU_R_709_2,
                          kCVAttachmentMode_ShouldPropagate);
    CVBufferSetAttachment(pb, kCVImageBufferTransferFunctionKey, kCVImageBufferTransferFunction_ITU_R_709_2,
                          kCVAttachmentMode_ShouldPropagate);
    CVBufferSetAttachment(pb, kCVImageBufferYCbCrMatrixKey, kCVImageBufferYCbCrMatrix_ITU_R_709_2,
                          kCVAttachmentMode_ShouldPropagate);
    return pb;
}

int hhh_enc_frame(hhh_enc *enc, const hhh_layer *layers, size_t count, int64_t pts_us, int64_t duration_us,
                  hhh_sample_fn out, void *ctx) {
    @autoreleasepool {
        CVPixelBufferRef pb = canvas(enc);
        if (!pb) return -1;
        CIImage *image = enc->background;
        double height = enc->height;
        for (size_t i = 0; i < count; i++) {
            const hhh_layer *layer = &layers[i];
            if (!layer->dec) continue;
            // A missing picture fails the frame: drawing on without it would
            // leave the window out of the result.
            if (take(layer->dec, layer->pts_us) != 1) {
                CVPixelBufferRelease(pb);
                return -4;
            }
            CVPixelBufferRef picture = layer->dec->picture;
            if (!layer->src.w || !layer->src.h || !layer->dst.w || !layer->dst.h) continue;
            // Core Image counts y from the bottom.
            double source_h = CVPixelBufferGetHeight(picture);
            CGRect src = CGRectMake(layer->src.x, source_h - layer->src.y - layer->src.h, layer->src.w, layer->src.h);
            CGRect dst = CGRectMake(layer->dst.x, height - layer->dst.y - layer->dst.h, layer->dst.w, layer->dst.h);
            CIImage *part = [[CIImage imageWithCVPixelBuffer:picture] imageByCroppingToRect:src];
            CGAffineTransform t = CGAffineTransformMakeTranslation(-src.origin.x, -src.origin.y);
            t = CGAffineTransformConcat(t, CGAffineTransformMakeScale(dst.size.width / src.size.width,
                                                                      dst.size.height / src.size.height));
            t = CGAffineTransformConcat(t, CGAffineTransformMakeTranslation(dst.origin.x, dst.origin.y));
            part = [[part imageByApplyingTransform:t] imageByCroppingToRect:dst];
            image = [part imageByCompositingOverImage:image];
        }
        [enc->context render:image toCVPixelBuffer:pb bounds:CGRectMake(0, 0, enc->width, enc->height) colorSpace:nil];
        int result = encode(enc, pb, pts_us, duration_us, out, ctx);
        CVPixelBufferRelease(pb);
        return result;
    }
}

int hhh_enc_solid(hhh_enc *enc, uint32_t rgb, uint32_t number, uint32_t noise, int64_t pts_us, int64_t duration_us,
                  hhh_sample_fn out, void *ctx) {
    @autoreleasepool {
        CVPixelBufferRef pb = canvas(enc);
        if (!pb) return -1;
        CVPixelBufferLockBaseAddress(pb, 0);
        uint8_t *base = CVPixelBufferGetBaseAddress(pb);
        size_t stride = CVPixelBufferGetBytesPerRow(pb);
        uint32_t band = enc->height / 8, cell = enc->width / 16;
        uint32_t fill = 0xff000000u | rgb; // B G R A in memory
        for (uint32_t y = 0; y < enc->height; y++) {
            uint32_t *row = (uint32_t *)(base + y * stride);
            memset_pattern4(row, &fill, enc->width * 4);
            for (uint32_t x = 0; noise && y >= band && x < enc->width; x++) {
                static uint32_t seed = 2463534242u;
                seed ^= seed << 13, seed ^= seed >> 17, seed ^= seed << 5;
                row[x] ^= seed % (noise + 1) * 0x010101u;
            }
            for (uint32_t bit = 0; y < band && bit < 16; bit++) {
                uint32_t value = 0xff000000u | ((number >> (15 - bit)) & 1 ? 0xffffff : 0);
                memset_pattern4(row + bit * cell, &value, cell * 4);
            }
        }
        CVPixelBufferUnlockBaseAddress(pb, 0);
        int result = encode(enc, pb, pts_us, duration_us, out, ctx);
        CVPixelBufferRelease(pb);
        return result;
    }
}

int hhh_enc_finish(hhh_enc *enc, hhh_sample_fn out, void *ctx) {
    if (VTCompressionSessionCompleteFrames(enc->session, kCMTimeInvalid)) return -2;
    return drain(enc, out, ctx);
}

size_t hhh_enc_avcc(hhh_enc *enc, uint8_t *out, size_t limit) {
    NSData *avcc = enc->avcc;
    if (!avcc || avcc.length > limit) return 0;
    memcpy(out, avcc.bytes, avcc.length);
    return avcc.length;
}

void hhh_enc_free(hhh_enc *enc) {
    if (!enc) return;
    VTCompressionSessionInvalidate(enc->session);
    CFRelease(enc->session);
    enc->context = nil;
    enc->background = nil;
    enc->pending = nil;
    enc->avcc = nil;
    free(enc);
}

// MARK: MP4 export

struct hhh_mp4 {
    AVAssetWriter *writer;
    AVAssetWriterInput *input;
    CMVideoFormatDescriptionRef format;
    int started, finished;
};

hhh_mp4 *hhh_mp4_new(const char *path, const uint8_t *avcc, size_t len) {
    @autoreleasepool {
        CMVideoFormatDescriptionRef format = describe(avcc, len);
        if (!format) return NULL;
        NSURL *url = [NSURL fileURLWithPath:[NSString stringWithUTF8String:path]];
        NSError *error = nil;
        AVAssetWriter *writer = [[AVAssetWriter alloc] initWithURL:url fileType:AVFileTypeMPEG4 error:&error];
        if (!writer) {
            CFRelease(format);
            return NULL;
        }
        // No location, device or user metadata.
        writer.metadata = @[];
        writer.shouldOptimizeForNetworkUse = NO;
        AVAssetWriterInput *input = [AVAssetWriterInput assetWriterInputWithMediaType:AVMediaTypeVideo
                                                                       outputSettings:nil
                                                                     sourceFormatHint:format];
        input.expectsMediaDataInRealTime = NO;
        input.metadata = @[];
        if (![writer canAddInput:input]) {
            CFRelease(format);
            return NULL;
        }
        [writer addInput:input];
        if (![writer startWriting]) {
            CFRelease(format);
            return NULL;
        }
        hhh_mp4 *mp4 = calloc(1, sizeof(hhh_mp4));
        mp4->writer = writer;
        mp4->input = input;
        mp4->format = format;
        return mp4;
    }
}

int hhh_mp4_add(hhh_mp4 *mp4, const uint8_t *data, size_t len, int64_t pts_us, int64_t duration_us, int key) {
    @autoreleasepool {
        if (!mp4->started) {
            [mp4->writer startSessionAtSourceTime:us(pts_us)];
            mp4->started = 1;
        }
        CMSampleBufferRef buffer = sample(mp4->format, data, len, pts_us, duration_us, key, 1);
        if (!buffer) return -1;
        // Not real time: wait for the writer, up to ten seconds.
        for (int i = 0; !mp4->input.readyForMoreMediaData && i < 10000; i++) {
            if (mp4->writer.status != AVAssetWriterStatusWriting) break;
            usleep(1000);
        }
        BOOL ok = mp4->input.readyForMoreMediaData && [mp4->input appendSampleBuffer:buffer];
        CFRelease(buffer);
        return ok ? 0 : -2;
    }
}

int hhh_mp4_finish(hhh_mp4 *mp4) {
    @autoreleasepool {
        if (!mp4->started) return -1;
        [mp4->input markAsFinished];
        dispatch_semaphore_t done = dispatch_semaphore_create(0);
        [mp4->writer finishWritingWithCompletionHandler:^{
          dispatch_semaphore_signal(done);
        }];
        dispatch_semaphore_wait(done, DISPATCH_TIME_FOREVER);
        mp4->finished = 1;
        return mp4->writer.status == AVAssetWriterStatusCompleted ? 0 : -2;
    }
}

void hhh_mp4_free(hhh_mp4 *mp4) {
    if (!mp4) return;
    @autoreleasepool {
        if (!mp4->finished && mp4->writer.status == AVAssetWriterStatusWriting) [mp4->writer cancelWriting];
        mp4->writer = nil;
        mp4->input = nil;
        CFRelease(mp4->format);
    }
    free(mp4);
}

int hhh_mp4_inspect(const char *path, int64_t *frames, int64_t *duration_us, uint32_t *width, uint32_t *height) {
    @autoreleasepool {
        if (@available(macOS 12.0, *)) {
            NSURL *url = [NSURL fileURLWithPath:[NSString stringWithUTF8String:path]];
            AVURLAsset *asset = [AVURLAsset URLAssetWithURL:url options:nil];
            dispatch_semaphore_t done = dispatch_semaphore_create(0);
            __block NSArray<AVAssetTrack *> *tracks = nil;
            [asset loadTracksWithMediaType:AVMediaTypeVideo
                         completionHandler:^(NSArray<AVAssetTrack *> *found, NSError *error) {
                           (void)error;
                           tracks = found;
                           dispatch_semaphore_signal(done);
                         }];
            dispatch_semaphore_wait(done, DISPATCH_TIME_FOREVER);
            if (tracks.count != 1) return -1;
            AVAssetTrack *track = tracks.firstObject;
            NSError *error = nil;
            AVAssetReader *reader = [AVAssetReader assetReaderWithAsset:asset error:&error];
            AVAssetReaderTrackOutput *output = [AVAssetReaderTrackOutput assetReaderTrackOutputWithTrack:track
                                                                                          outputSettings:nil];
            if (!reader || ![reader canAddOutput:output]) return -2;
            [reader addOutput:output];
            if (![reader startReading]) return -3;
            int64_t count = 0, end = 0;
            CMSampleBufferRef buffer;
            while ((buffer = [output copyNextSampleBuffer])) {
                CMItemCount n = CMSampleBufferGetNumSamples(buffer);
                if (n > 0) {
                    count += n;
                    CMTime last = CMTimeAdd(CMSampleBufferGetOutputPresentationTimeStamp(buffer),
                                            CMSampleBufferGetOutputDuration(buffer));
                    int64_t t = to_us(last);
                    if (t > end) end = t;
                }
                CFRelease(buffer);
            }
            if (reader.status != AVAssetReaderStatusCompleted) return -4;
            CMFormatDescriptionRef format = (__bridge CMFormatDescriptionRef)track.formatDescriptions.firstObject;
            CMVideoDimensions size = format ? CMVideoFormatDescriptionGetDimensions(format) : (CMVideoDimensions){0, 0};
            *frames = count;
            *duration_us = end;
            *width = (uint32_t)size.width;
            *height = (uint32_t)size.height;
            return 0;
        }
        return -5;
    }
}

// MARK: player

@interface HHHPlayerView : NSView
@property(nonatomic, assign) hhh_player *player;
@end

struct hhh_player {
    AVSampleBufferDisplayLayer *layer;
    CMTimebaseRef clock;
    CMVideoFormatDescriptionRef format;
    NSPanel *panel;
    id delegate;
    _Atomic int closed;
};

static void on_main(void (^block)(void)) {
    if (NSThread.isMainThread) block();
    else dispatch_sync(dispatch_get_main_queue(), block);
}

@implementation HHHPlayerView
- (BOOL)acceptsFirstResponder {
    return YES;
}
- (void)keyDown:(NSEvent *)event {
    hhh_player *player = self.player;
    if (!player) return;
    if ([event.charactersIgnoringModifiers isEqualToString:@" "]) {
        // Space plays and pauses; the Rust side reads the clock back.
        Float64 rate = CMTimebaseGetRate(player->clock);
        CMTimebaseSetRate(player->clock, rate > 0 ? 0 : 1);
    } else if (event.keyCode == 53) {
        [self.window performClose:nil];
    } else {
        [super keyDown:event];
    }
}
@end

@interface HHHPlayerDelegate : NSObject <NSWindowDelegate>
@property(nonatomic, assign) hhh_player *player;
@end

@implementation HHHPlayerDelegate
- (void)windowWillClose:(NSNotification *)note {
    (void)note;
    if (self.player) {
        self.player->closed = 1;
        CMTimebaseSetRate(self.player->clock, 0);
    }
}
@end

hhh_player *hhh_player_new(int window, const char *title) {
    CMTimebaseRef clock = NULL;
    if (@available(macOS 12.0, *)) {
        if (CMTimebaseCreateWithSourceClock(kCFAllocatorDefault, CMClockGetHostTimeClock(), &clock)) return NULL;
    } else {
        return NULL;
    }
    CMTimebaseSetRate(clock, 0);
    CMTimebaseSetTime(clock, kCMTimeZero);
    hhh_player *player = calloc(1, sizeof(hhh_player));
    player->clock = clock;
    NSString *name = title ? [NSString stringWithUTF8String:title] : @"";
    __block BOOL ok = YES;
    void (^build)(void) = ^{
      AVSampleBufferDisplayLayer *layer = [AVSampleBufferDisplayLayer layer];
      layer.videoGravity = AVLayerVideoGravityResizeAspect;
      layer.backgroundColor = CGColorGetConstantColor(kCGColorBlack);
      layer.controlTimebase = clock;
      player->layer = layer;
      if (!window) return;
      NSPanel *panel = [[NSPanel alloc] initWithContentRect:NSMakeRect(0, 0, 960, 540)
                                                  styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskClosable |
                                                            NSWindowStyleMaskResizable |
                                                            NSWindowStyleMaskMiniaturizable
                                                    backing:NSBackingStoreBuffered
                                                      defer:NO];
      if (!panel) {
          ok = NO;
          return;
      }
      panel.title = name;
      panel.releasedWhenClosed = NO;
      panel.hidesOnDeactivate = NO;
      panel.contentMinSize = NSMakeSize(320, 180);
      HHHPlayerView *view = [[HHHPlayerView alloc] initWithFrame:panel.contentView.bounds];
      view.player = player;
      view.wantsLayer = YES;
      view.layer = [CALayer layer];
      layer.frame = view.bounds;
      layer.autoresizingMask = kCALayerWidthSizable | kCALayerHeightSizable;
      [view.layer addSublayer:layer];
      view.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
      panel.contentView = view;
      HHHPlayerDelegate *delegate = [HHHPlayerDelegate new];
      delegate.player = player;
      panel.delegate = delegate;
      player->delegate = delegate;
      player->panel = panel;
      [panel center];
      [panel makeKeyAndOrderFront:nil];
      [panel makeFirstResponder:view];
    };
    if (window) on_main(build);
    else build();
    if (!ok) {
        hhh_player_free(player);
        return NULL;
    }
    return player;
}

int hhh_player_format(hhh_player *player, const uint8_t *avcc, size_t len) {
    CMVideoFormatDescriptionRef format = describe(avcc, len);
    if (!format) return -1;
    if (player->format) CFRelease(player->format);
    player->format = format;
    return 0;
}

void hhh_player_flush(hhh_player *player) {
    if (@available(macOS 14.0, *)) [player->layer.sampleBufferRenderer flushWithRemovalOfDisplayedImage:YES completionHandler:nil];
}

int hhh_player_enqueue(hhh_player *player, const uint8_t *data, size_t len, int64_t pts_us, int64_t duration_us,
                       int key, int show) {
    if (@available(macOS 14.0, *)) {
        if (!player->format) return -1;
        CMSampleBufferRef buffer = sample(player->format, data, len, pts_us, duration_us, key, show);
        if (!buffer) return -2;
        AVSampleBufferVideoRenderer *renderer = player->layer.sampleBufferRenderer;
        [renderer enqueueSampleBuffer:buffer];
        CFRelease(buffer);
        return renderer.status == AVQueuedSampleBufferRenderingStatusFailed ? -3 : 0;
    }
    return -4;
}

void hhh_player_set_clock(hhh_player *player, int64_t at_us, float rate) {
    CMTimebaseSetRateAndAnchorTime(player->clock, rate, us(at_us), CMClockGetTime(CMClockGetHostTimeClock()));
}

int hhh_player_clock(hhh_player *player, int64_t *at_us, float *rate) {
    if (player->closed) return 0;
    *at_us = to_us(CMTimebaseGetTime(player->clock));
    *rate = (float)CMTimebaseGetRate(player->clock);
    return 1;
}

int hhh_player_ready(hhh_player *player) {
    if (@available(macOS 14.0, *)) return player->layer.sampleBufferRenderer.readyForMoreMediaData ? 1 : 0;
    return 0;
}

int hhh_player_status(hhh_player *player) {
    if (@available(macOS 14.0, *)) {
        switch (player->layer.sampleBufferRenderer.status) {
        case AVQueuedSampleBufferRenderingStatusRendering:
            return 1;
        case AVQueuedSampleBufferRenderingStatusFailed:
            return 2;
        default:
            return 0;
        }
    }
    return 2;
}

void hhh_player_free(hhh_player *player) {
    if (!player) return;
    if (player->panel) {
        // Every AppKit reference is taken and dropped on the main thread, so
        // the panel, its view and layers are never deallocated elsewhere,
        // and nothing there points at `player` once it is freed.
        on_main(^{
          NSPanel *panel = player->panel;
          AVSampleBufferDisplayLayer *layer = player->layer;
          HHHPlayerDelegate *delegate = player->delegate;
          player->panel = nil;
          player->layer = nil;
          player->delegate = nil;
          if ([panel.contentView isKindOfClass:HHHPlayerView.class]) ((HHHPlayerView *)panel.contentView).player = NULL;
          delegate.player = NULL;
          panel.delegate = nil;
          [panel close];
          if (@available(macOS 14.0, *)) [layer.sampleBufferRenderer flushWithRemovalOfDisplayedImage:YES completionHandler:nil];
          panel.contentView = nil;
          panel = nil;
          layer = nil;
          delegate = nil;
        });
    } else {
        player->layer = nil;
        player->delegate = nil;
    }
    if (player->format) CFRelease(player->format);
    if (player->clock) CFRelease(player->clock);
    free(player);
}
