// Window capture on macOS: the ScreenCaptureKit picker and streams, masking,
// thumbnails and VideoToolbox H.264. Rust makes every decision through the
// sink; this file owns every pixel buffer, copies each OS frame once into an
// output buffer and returns the OS buffer straight away. Only masked
// thumbnails, selected masked pictures and encoded samples cross into Rust.

#import <AppKit/AppKit.h>
#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <VideoToolbox/VideoToolbox.h>
#include <mach/mach.h>
#include <mach/mach_time.h>
#include <os/lock.h>
#include <stdatomic.h>

#define HHH_THUMB_W 160
#define HHH_THUMB_H 90
#define HHH_MAX_MASKS 16
#define HHH_TOKEN_SECONDS 60.0

// Sampler flags and event kinds, as media/sampler.rs and media/capture.rs.
enum { HHH_EMIT_HELD = 1, HHH_DROP_HELD = 2, HHH_ADOPT = 4, HHH_HOLD = 8, HHH_KEY = 16 };
enum {
    HHH_BOUNDARY = 1, HHH_SIGNAL_LOST = 2, HHH_STOPPED = 3, HHH_ENCODER = 4, HHH_STALE = 5, HHH_RESIZE = 6,
    HHH_DROPPED = 7, HHH_IMAGE_RESET = 8, HHH_IMAGE_UNMEASURED = 9,
};
// Pick and start results, as media/macos.rs.
enum {
    HHH_OK = 0, HHH_CANCELLED = 1, HHH_UNSUPPORTED = 2, HHH_REFUSED = 3, HHH_BUSY = 4,
    HHH_MAIN_THREAD = 5, HHH_EXPIRED = 6, HHH_FAILED = 7,
};

typedef struct {
    uint32_t width, height, count;
    uint32_t rects[HHH_MAX_MASKS * 4];
} hhh_layout;

// Called from the capture queue (arrive, event), the stream's work queue
// (layout, decide, confirm, event) and the encoder's thread (format, sample).
// After `release` nothing is called again.
typedef struct {
    void *ctx;
    int64_t (*arrive)(void *ctx, int64_t tick);
    int32_t (*layout)(void *ctx, uint32_t width, uint32_t height, hhh_layout *out);
    uint32_t (*decide)(void *ctx, int64_t pts, const uint8_t *thumb, size_t len);
    uint32_t (*confirm)(void *ctx, int32_t stop);
    void (*format)(void *ctx, const uint8_t *avcc, size_t len, uint32_t width, uint32_t height, int32_t hardware);
    void (*sample)(void *ctx, int64_t pts, int32_t key, const uint8_t *data, size_t len);
    void (*event)(void *ctx, uint32_t kind, int64_t tick, int64_t code);
    void (*release)(void *ctx);
    int32_t (*inspect_image)(void *, int64_t, const uint8_t *, size_t);
    void (*image_pixels)(void *, int64_t, const uint8_t *, uint32_t, uint32_t, size_t);
    int32_t (*image_idle)(void *);
    int32_t (*console_active)(void);
} hhh_sink;

typedef struct {
    int32_t stills;
    int64_t frame_interval_us;
    int64_t confirm_us;
    // Thumbnails at most this often (0: every frame); others pass none.
    int64_t measure_us;
    int32_t images;
    int64_t video_interval_us;
} hhh_config;

static void hhh_encoded(void *refcon, void *frame, OSStatus status, VTEncodeInfoFlags info, CMSampleBufferRef sample);

// One window's processing: masking, thumbnail, sampler verdicts, encoder.
// Every method runs on `queue`, except the encoder's output callback.
@interface HHHPipe : NSObject {
@public
    hhh_sink sink;
    hhh_config config;
    dispatch_queue_t queue;
    VTPixelTransferSessionRef transfer, shrink;
    VTCompressionSessionRef encoder;
    CMFormatDescriptionRef format;
    CVPixelBufferRef thumb, held, picture;
    CVPixelBufferPoolRef imagePool;
    uint32_t videoStarts;
    int64_t heldPts, measuredPts;
    uint64_t heldSerial, imageSerial;
    hhh_layout layout;
    uint32_t nativeW, nativeH;
    BOOL hardware, finished, dead;
    // Tests: masking fails as if the buffer could not be locked.
    BOOL failMask;
    void (^resized)(uint32_t width, uint32_t height);
    BOOL (^imageActive)(void);
    uint8_t pixels[HHH_THUMB_W * HHH_THUMB_H * 4];
}
@end

@implementation HHHPipe

- (instancetype)initWithSink:(const hhh_sink *)s config:(const hhh_config *)c {
    if ((self = [super init])) {
        sink = *s;
        config = *c;
        queue = dispatch_queue_create("hhh.media.work", DISPATCH_QUEUE_SERIAL);
        measuredPts = INT64_MIN;
    }
    return self;
}

- (void)dealloc {
    [self closeEncoder];
    if (transfer) { VTPixelTransferSessionInvalidate(transfer); CFRelease(transfer); }
    if (shrink) { VTPixelTransferSessionInvalidate(shrink); CFRelease(shrink); }
    if (thumb) CVPixelBufferRelease(thumb);
    if (format) CFRelease(format);
}

- (BOOL)openBuffers {
    uint32_t w = layout.width, h = layout.height;
    NSDictionary *source = @{
        (id)kCVPixelBufferPixelFormatTypeKey: @(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange),
        (id)kCVPixelBufferWidthKey: @(w),
        (id)kCVPixelBufferHeightKey: @(h),
        (id)kCVPixelBufferIOSurfacePropertiesKey: @{},
    };
    if (!transfer && VTPixelTransferSessionCreate(NULL, &transfer) != noErr) return NO;
    if (!shrink && VTPixelTransferSessionCreate(NULL, &shrink) != noErr) shrink = NULL;
    if (!thumb) {
        NSDictionary *attrs = @{(id)kCVPixelBufferIOSurfacePropertiesKey: @{}};
        if (CVPixelBufferCreate(NULL, HHH_THUMB_W, HHH_THUMB_H, kCVPixelFormatType_32BGRA,
                (__bridge CFDictionaryRef)attrs, &thumb) != kCVReturnSuccess) thumb = NULL;
    }
    if (!config.video_interval_us) {
        // Images alone must work without creating a compression session.
        return CVPixelBufferPoolCreate(NULL, NULL, (__bridge CFDictionaryRef)source, &imagePool)
            == kCVReturnSuccess;
    }
    ++videoStarts;
    NSDictionary *spec = @{(id)kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder: @YES};
    OSStatus status = VTCompressionSessionCreate(NULL, (int32_t)w, (int32_t)h, kCMVideoCodecType_H264,
        (__bridge CFDictionaryRef)spec, (__bridge CFDictionaryRef)source, NULL, hhh_encoded,
        (__bridge void *)self, &encoder);
    hardware = status == noErr;
    if (status != noErr) {
        // No free hardware encoder: fall back and report it with the format.
        status = VTCompressionSessionCreate(NULL, (int32_t)w, (int32_t)h, kCMVideoCodecType_H264, NULL,
            (__bridge CFDictionaryRef)source, NULL, hhh_encoded, (__bridge void *)self, &encoder);
    }
    if (status != noErr) {
        encoder = NULL;
        sink.event(sink.ctx, HHH_ENCODER, 0, status);
        return NO;
    }
    VTSessionSetProperty(encoder, kVTCompressionPropertyKey_RealTime, kCFBooleanTrue);
    // No B-frames: decode order is presentation order and dts == pts.
    VTSessionSetProperty(encoder, kVTCompressionPropertyKey_AllowFrameReordering, kCFBooleanFalse);
    VTSessionSetProperty(encoder, kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_H264_High_AutoLevel);
    VTSessionSetProperty(encoder, kVTCompressionPropertyKey_ColorPrimaries, kCVImageBufferColorPrimaries_ITU_R_709_2);
    VTSessionSetProperty(encoder, kVTCompressionPropertyKey_TransferFunction, kCVImageBufferTransferFunction_ITU_R_709_2);
    VTSessionSetProperty(encoder, kVTCompressionPropertyKey_YCbCrMatrix, kCVImageBufferYCbCrMatrix_ITU_R_709_2);
    if (config.stills) {
        // Interval and smart samples are independent images in the same
        // H.264 stream type, so one decoder path serves every mode.
        VTSessionSetProperty(encoder, kVTCompressionPropertyKey_AllowTemporalCompression, kCFBooleanFalse);
        VTSessionSetProperty(encoder, kVTCompressionPropertyKey_Quality, (__bridge CFNumberRef)@0.6);
    } else {
        double area = (double)w * h / (1920.0 * 1080.0);
        int64_t rate = (int64_t)(4000000.0 * area);
        VTSessionSetProperty(encoder, kVTCompressionPropertyKey_AverageBitRate, (__bridge CFNumberRef)@(MAX(rate, 500000)));
        VTSessionSetProperty(encoder, kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration, (__bridge CFNumberRef)@2.0);
        VTSessionSetProperty(encoder, kVTCompressionPropertyKey_ExpectedFrameRate, (__bridge CFNumberRef)@30);
    }
    CFBooleanRef used = NULL;
    if (VTSessionCopyProperty(encoder, kVTCompressionPropertyKey_UsingHardwareAcceleratedVideoEncoder, NULL, &used) == noErr && used) {
        hardware = CFBooleanGetValue(used);
        CFRelease(used);
    }
    VTCompressionSessionPrepareToEncodeFrames(encoder);
    return YES;
}

- (void)closeEncoder {
    if (held) { CVPixelBufferRelease(held); held = NULL; }
    if (picture) { CVPixelBufferRelease(picture); picture = NULL; }
    if (imagePool) { CVPixelBufferPoolRelease(imagePool); imagePool = NULL; }
    if (encoder) {
        VTCompressionSessionCompleteFrames(encoder, kCMTimeInvalid);
        VTCompressionSessionInvalidate(encoder);
        CFRelease(encoder);
        encoder = NULL;
    }
}

- (void)fail:(OSStatus)status {
    if (config.images) sink.event(sink.ctx, HHH_IMAGE_RESET, 0, status);
    sink.event(sink.ctx, HHH_ENCODER, 0, status);
    if (status == kVTInvalidSessionErr) {
        // The session died (GPU reset, sleep): one fresh try, else stop.
        [self closeEncoder];
        if (![self openBuffers]) {
            dead = YES;
            sink.event(sink.ctx, HHH_STOPPED, 0, status);
        }
    }
}

- (void)encode:(CVPixelBufferRef)frame pts:(int64_t)pts key:(BOOL)key {
    if (!encoder) return;
    NSDictionary *options = key ? @{(id)kVTEncodeFrameOptionKey_ForceKeyFrame: @YES} : nil;
    OSStatus status = VTCompressionSessionEncodeFrame(encoder, frame, CMTimeMake(pts, 1000000), kCMTimeInvalid,
        (__bridge CFDictionaryRef)options, NULL, NULL);
    if (status != noErr) [self fail:status];
}

- (void)apply:(uint32_t)flags frame:(CVPixelBufferRef)frame pts:(int64_t)pts {
    BOOL key = (flags & HHH_KEY) != 0;
    if ((flags & HHH_DROP_HELD) && held) {
        CVPixelBufferRelease(held);
        held = NULL;
    }
    if ((flags & HHH_EMIT_HELD) && held) {
        [self encode:held pts:heldPts key:key];
        CVPixelBufferRelease(held);
        held = NULL;
    }
    if ((flags & HHH_ADOPT) && frame) [self encode:frame pts:pts key:key];
    if ((flags & HHH_HOLD) && frame) {
        if (held) CVPixelBufferRelease(held);
        held = CVPixelBufferRetain(frame);
        heldPts = pts;
        uint64_t serial = ++heldSerial;
        __weak HHHPipe *weak = self;
        // No newer frame by then means the picture stayed: confirm it.
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, config.confirm_us * NSEC_PER_USEC), queue, ^{
            HHHPipe *pipe = weak;
            if (pipe && !pipe->finished && pipe->held && pipe->heldSerial == serial) {
                [pipe apply:pipe->sink.confirm(pipe->sink.ctx, 0) frame:NULL pts:0];
            }
        });
    }
}

// Keeps the last held picture and drains the encoder before a boundary.
- (void)flush {
    if (finished) return;
    [self apply:sink.confirm(sink.ctx, 1) frame:NULL pts:0];
    if (encoder) VTCompressionSessionCompleteFrames(encoder, kCMTimeInvalid);
}

// Black in video range: luma 16, chroma 128. Rects are even, so the
// half-resolution chroma rows and pairs are covered exactly. Returns NO when
// the masks could not be drawn; the frame must then never be read.
- (BOOL)mask:(CVPixelBufferRef)frame {
    if (!layout.count) return YES;
    if (failMask || CVPixelBufferGetPlaneCount(frame) < 2) return NO;
    if (CVPixelBufferLockBaseAddress(frame, 0) != kCVReturnSuccess) return NO;
    uint8_t *luma = CVPixelBufferGetBaseAddressOfPlane(frame, 0);
    uint8_t *chroma = CVPixelBufferGetBaseAddressOfPlane(frame, 1);
    size_t lumaRow = CVPixelBufferGetBytesPerRowOfPlane(frame, 0);
    size_t chromaRow = CVPixelBufferGetBytesPerRowOfPlane(frame, 1);
    size_t w = CVPixelBufferGetWidth(frame), h = CVPixelBufferGetHeight(frame);
    if (!luma || !chroma) {
        CVPixelBufferUnlockBaseAddress(frame, 0);
        return NO;
    }
    for (uint32_t i = 0; i < layout.count; i++) {
        const uint32_t *r = &layout.rects[i * 4];
        size_t x0 = MIN(r[0], w), y0 = MIN(r[1], h), x1 = MIN(r[2], w), y1 = MIN(r[3], h);
        if (x1 <= x0 || y1 <= y0) continue;
        for (size_t y = y0; y < y1; y++) memset(luma + y * lumaRow + x0, 16, x1 - x0);
        for (size_t y = y0 / 2; y < (y1 + 1) / 2; y++) memset(chroma + y * chromaRow + x0, 128, x1 - x0);
    }
    CVPixelBufferUnlockBaseAddress(frame, 0);
    return YES;
}

- (BOOL)thumbnail:(CVPixelBufferRef)frame {
    if (!shrink || !thumb || VTPixelTransferSessionTransferImage(shrink, frame, thumb) != noErr) return NO;
    if (CVPixelBufferLockBaseAddress(thumb, kCVPixelBufferLock_ReadOnly) != kCVReturnSuccess) return NO;
    const uint8_t *base = CVPixelBufferGetBaseAddress(thumb);
    size_t row = CVPixelBufferGetBytesPerRow(thumb);
    for (size_t y = 0; base && y < HHH_THUMB_H; y++) memcpy(pixels + y * HHH_THUMB_W * 4, base + y * row, HHH_THUMB_W * 4);
    CVPixelBufferUnlockBaseAddress(thumb, kCVPixelBufferLock_ReadOnly);
    return base != NULL;
}

// A static window can stop delivering complete frames. Check the selected
// window and console again on the same queue before advancing a quiet timer.
- (void)checkImage:(uint64_t)serial {
    if (!imageActive) return;
    __weak HHHPipe *weak = self;
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 250 * NSEC_PER_MSEC), queue, ^{
        HHHPipe *p = weak;
        if (!p || p->finished || p->dead || p->imageSerial != serial) return;
        if (!p->imageActive || !p->imageActive()) {
            p->sink.event(p->sink.ctx, HHH_IMAGE_RESET, 0, 0);
            return;
        }
        if (p->sink.image_idle(p->sink.ctx)) [p checkImage:serial];
    });
}

// Only an actual candidate incurs this conversion. Transfer from the same
// masked frame that supplied the thumbnail, never a later screen read.
- (BOOL)copyImage:(CVPixelBufferRef)frame pts:(int64_t)pts {
    uint32_t edge = MAX(768, MAX(layout.width, layout.height));
    uint32_t width = MAX(1, 768 * layout.width / edge);
    uint32_t height = MAX(1, 768 * layout.height / edge);
    if (!picture) {
        NSDictionary *attrs = @{(id)kCVPixelBufferIOSurfacePropertiesKey: @{}};
        if (CVPixelBufferCreate(NULL, width, height, kCVPixelFormatType_32BGRA,
                (__bridge CFDictionaryRef)attrs, &picture) != kCVReturnSuccess) return NO;
    }
    if (VTPixelTransferSessionTransferImage(shrink, frame, picture) != noErr ||
        CVPixelBufferLockBaseAddress(picture, kCVPixelBufferLock_ReadOnly) != kCVReturnSuccess) return NO;
    const uint8_t *base = CVPixelBufferGetBaseAddress(picture);
    if (base) sink.image_pixels(sink.ctx, pts, base, width, height, CVPixelBufferGetBytesPerRow(picture));
    CVPixelBufferUnlockBaseAddress(picture, kCVPixelBufferLock_ReadOnly);
    if (base) [self checkImage:++imageSerial];
    return base != NULL;
}

// A new content size: close the segment, then size the buffers for it.
- (BOOL)resize:(uint32_t)w height:(uint32_t)h {
    hhh_layout next = {0};
    if (!sink.layout(sink.ctx, w, h, &next)) return NO;
    nativeW = w;
    nativeH = h;
    if (config.images) sink.event(sink.ctx, HHH_IMAGE_RESET, 0, 0);
    if ((encoder || imagePool) && next.width == layout.width && next.height == layout.height) {
        layout = next;
        return YES;
    }
    if (encoder || imagePool) {
        [self flush];
        [self closeEncoder];
        sink.event(sink.ctx, HHH_BOUNDARY, 0, 0);
    }
    layout = next;
    measuredPts = INT64_MIN;
    if (resized) resized(layout.width, layout.height);
    return [self openBuffers];
}

// One admitted frame. `source` is the OS buffer; it is only read here.
- (void)frame:(CVPixelBufferRef)source native:(CGSize)native full:(BOOL)full pts:(int64_t)pts {
    if (finished || dead) return;
    uint32_t w = (uint32_t)llround(native.width), h = (uint32_t)llround(native.height);
    if ((w != nativeW || h != nativeH || (!encoder && !imagePool)) && ![self resize:w height:h]) {
        if (config.images) sink.event(sink.ctx, HHH_IMAGE_RESET, 0, 0);
        return;
    }
    if (!encoder && !imagePool) return;
    // Until the source catches up with a new size its frames are scaled or
    // letterboxed for the old one; skip them rather than stretch or upscale.
    if (!full || CVPixelBufferGetWidth(source) + 2 < layout.width || CVPixelBufferGetHeight(source) + 2 < layout.height) {
        sink.event(sink.ctx, HHH_RESIZE, 0, 0);
        return;
    }
    CVPixelBufferPoolRef pool = imagePool ?: VTCompressionSessionGetPixelBufferPool(encoder);
    CVPixelBufferRef frame = NULL;
    if (!pool || CVPixelBufferPoolCreatePixelBuffer(NULL, pool, &frame) != kCVReturnSuccess) {
        [self fail:kCVReturnPoolAllocationFailed];
        return;
    }
    OSStatus status = VTPixelTransferSessionTransferImage(transfer, source, frame);
    if (status != noErr) {
        CVPixelBufferRelease(frame);
        [self fail:status];
        return;
    }
    // Masks go first: the thumbnail, the sampler and the encoder only ever
    // read the masked copy. A frame whose masks cannot be drawn is never
    // read at all; the encoder error makes Rust record a gap until the next
    // keyframe, so nothing from before it stands in for this time.
    if (![self mask:frame]) {
        CVPixelBufferRelease(frame);
        if (config.images) sink.event(sink.ctx, HHH_IMAGE_RESET, 0, 0);
        sink.event(sink.ctx, HHH_ENCODER, 0, kCVReturnError);
        return;
    }
    BOOL measure = config.measure_us <= 0 || measuredPts == INT64_MIN || pts - measuredPts >= config.measure_us;
    BOOL ok = measure && [self thumbnail:frame];
    if (ok) measuredPts = pts;
    if (config.images && !measure) sink.event(sink.ctx, HHH_IMAGE_UNMEASURED, 0, 0);
    if (config.images && measure) {
        if (!ok || (imageActive && !imageActive())) {
            sink.event(sink.ctx, HHH_IMAGE_RESET, 0, 0);
        } else if (sink.inspect_image(sink.ctx, pts, pixels, sizeof pixels) &&
                   ![self copyImage:frame pts:pts]) {
            sink.event(sink.ctx, HHH_IMAGE_RESET, 0, 0);
        }
    }
    if (encoder) {
        uint32_t flags = sink.decide(sink.ctx, pts, ok ? pixels : NULL, ok ? sizeof pixels : 0);
        [self apply:flags frame:frame pts:pts];
    }
    CVPixelBufferRelease(frame);
}

- (void)lost:(int64_t)tick {
    if (finished) return;
    [self flush];
    sink.event(sink.ctx, HHH_SIGNAL_LOST, tick, 0);
}

- (void)finish {
    if (finished) return;
    [self flush];
    [self closeEncoder];
    finished = YES;
    sink.release(sink.ctx);
}

@end

static void hhh_encoded(void *refcon, void *frame, OSStatus status, VTEncodeInfoFlags info, CMSampleBufferRef sample) {
    (void)frame;
    HHHPipe *pipe = (__bridge HHHPipe *)refcon;
    if (status != noErr) {
        pipe->sink.event(pipe->sink.ctx, HHH_ENCODER, 0, status);
        return;
    }
    // Rate control may drop a frame; the encoder keeps its references valid.
    if (!sample || (info & kVTEncodeInfo_FrameDropped)) {
        pipe->sink.event(pipe->sink.ctx, HHH_DROPPED, 0, 0);
        return;
    }
    CMFormatDescriptionRef format = CMSampleBufferGetFormatDescription(sample);
    if (!format) return;
    if (!pipe->format || !CMFormatDescriptionEqual(format, pipe->format)) {
        CFDictionaryRef atoms = CMFormatDescriptionGetExtension(format, kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms);
        CFDataRef avcc = atoms && CFGetTypeID(atoms) == CFDictionaryGetTypeID() ? CFDictionaryGetValue(atoms, CFSTR("avcC")) : NULL;
        if (!avcc || CFGetTypeID(avcc) != CFDataGetTypeID()) {
            pipe->sink.event(pipe->sink.ctx, HHH_ENCODER, 0, kVTParameterErr);
            return;
        }
        if (pipe->format) CFRelease(pipe->format);
        pipe->format = (CMFormatDescriptionRef)CFRetain(format);
        CMVideoDimensions size = CMVideoFormatDescriptionGetDimensions(format);
        pipe->sink.format(pipe->sink.ctx, CFDataGetBytePtr(avcc), (size_t)CFDataGetLength(avcc),
            (uint32_t)size.width, (uint32_t)size.height, pipe->hardware);
    }
    BOOL key = YES;
    CFArrayRef list = CMSampleBufferGetSampleAttachmentsArray(sample, false);
    if (list && CFArrayGetCount(list)) {
        CFDictionaryRef attachments = CFArrayGetValueAtIndex(list, 0);
        CFBooleanRef notSync = CFDictionaryGetValue(attachments, kCMSampleAttachmentKey_NotSync);
        key = !(notSync && CFBooleanGetValue(notSync));
    }
    CMBlockBufferRef block = CMSampleBufferGetDataBuffer(sample);
    size_t length = block ? CMBlockBufferGetDataLength(block) : 0;
    if (!length) return;
    char *data = NULL;
    size_t contiguous = 0;
    void *copy = NULL;
    if (CMBlockBufferGetDataPointer(block, 0, &contiguous, NULL, &data) != kCMBlockBufferNoErr || contiguous != length) {
        copy = malloc(length);
        if (!copy || CMBlockBufferCopyDataBytes(block, 0, length, copy) != kCMBlockBufferNoErr) {
            free(copy);
            pipe->sink.event(pipe->sink.ctx, HHH_ENCODER, 0, kVTParameterErr);
            return;
        }
        data = copy;
    }
    CMTime pts = CMTimeConvertScale(CMSampleBufferGetPresentationTimeStamp(sample), 1000000,
        kCMTimeRoundingMethod_RoundHalfAwayFromZero);
    pipe->sink.sample(pipe->sink.ctx, pts.value, key, (const uint8_t *)data, length);
    free(copy);
}

// One stream per picked window. The capture queue keeps at most one frame
// waiting while the work queue processes another; a newer frame replaces
// the waiting one.
@interface HHHStream : NSObject <SCStreamOutput, SCStreamDelegate> {
@public
    HHHPipe *pipe;
    SCStream *stream;
    SCStreamConfiguration *configuration;
    dispatch_queue_t capture;
    os_unfair_lock lock;
    CVPixelBufferRef pending;
    int64_t pendingPts;
    CGSize pendingNative;
    double lastScale;
    CGWindowID windowID;
    BOOL pendingFull, busy, closed, lost;
    atomic_bool stopping;
    NSRunningApplication *owner;
    NSTimeInterval returnDeadline;
}
@end

@implementation HHHStream

// The stream retains its output (this object), which retains the stream:
// break the cycle once no callback can come any more.
- (void)detach {
    [stream removeStreamOutput:self type:SCStreamOutputTypeScreen error:nil];
    stream = nil;
    pipe->resized = nil;
}

- (void)drain {
    for (;;) {
        os_unfair_lock_lock(&lock);
        CVPixelBufferRef frame = pending;
        int64_t pts = pendingPts;
        CGSize native = pendingNative;
        BOOL full = pendingFull;
        pending = NULL;
        if (!frame) busy = NO;
        os_unfair_lock_unlock(&lock);
        if (!frame) return;
        [pipe frame:frame native:native full:full pts:pts];
        CVPixelBufferRelease(frame);
        if (pipe->dead && !stopping) {
            stopping = YES;
            [stream stopCaptureWithCompletionHandler:nil];
        }
    }
}

- (void)stream:(SCStream *)s didOutputSampleBuffer:(CMSampleBufferRef)sample ofType:(SCStreamOutputType)type {
    if (type != SCStreamOutputTypeScreen || closed) return;
    CFArrayRef list = CMSampleBufferGetSampleAttachmentsArray(sample, false);
    id info = list && CFArrayGetCount(list) ? (__bridge id)CFArrayGetValueAtIndex(list, 0) : nil;
    id value = [info isKindOfClass:NSDictionary.class] ? info[SCStreamFrameInfoStatus] : nil;
    // A missing NSNumber would return zero and appear to be a complete frame.
    if (![value isKindOfClass:NSNumber.class]) {
        if (pipe->config.images) pipe->sink.event(pipe->sink.ctx, HHH_IMAGE_RESET, 0, 0);
        return;
    }
    SCFrameStatus status = (SCFrameStatus)[value integerValue];
    if (status == SCFrameStatusBlank || status == SCFrameStatusSuspended ||
        (pipe->config.images && status == SCFrameStatusStopped)) {
        if (!lost) {
            lost = YES;
            int64_t tick = (int64_t)mach_absolute_time();
            HHHPipe *p = pipe;
            dispatch_async(p->queue, ^{ [p lost:tick]; });
        }
        return;
    }
    // Idle frames mean nothing changed; started and stopped carry no image.
    if (status != SCFrameStatusComplete) {
        if (pipe->config.images && status != SCFrameStatusIdle)
            pipe->sink.event(pipe->sink.ctx, HHH_IMAGE_RESET, 0, 0);
        return;
    }
    lost = NO;
    uint64_t tick = [info[SCStreamFrameInfoDisplayTime] unsignedLongLongValue];
    CVPixelBufferRef image = CMSampleBufferGetImageBuffer(sample);
    if (!image || !tick) {
        if (pipe->config.images) pipe->sink.event(pipe->sink.ctx, HHH_IMAGE_RESET, 0, 0);
        return;
    }
    int64_t pts = pipe->sink.arrive(pipe->sink.ctx, (int64_t)tick);
    if (pts < 0) {
        if (pipe->config.images) pipe->sink.event(pipe->sink.ctx, HHH_IMAGE_UNMEASURED, 0, 0);
        return;
    }
    // The content's rect in the buffer is in points; contentScale is how
    // much the source scaled it to fit, scaleFactor the display's backing.
    CGRect rect = CGRectZero;
    id rectInfo = info[SCStreamFrameInfoContentRect];
    if (!rectInfo || !CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)rectInfo, &rect)) {
        if (pipe->config.images) pipe->sink.event(pipe->sink.ctx, HHH_IMAGE_RESET, 0, 0);
        return;
    }
    double scale = [info[SCStreamFrameInfoScaleFactor] doubleValue];
    double content = [info[SCStreamFrameInfoContentScale] doubleValue];
    if (pipe->config.images && lastScale && scale != lastScale) {
        pipe->sink.event(pipe->sink.ctx, HHH_IMAGE_RESET, 0, 0);
    }
    lastScale = scale;
    if (scale <= 0) scale = 1;
    if (content <= 0) content = 1;
    CGSize native = CGSizeMake(rect.size.width / content * scale, rect.size.height / content * scale);
    double bw = (double)CVPixelBufferGetWidth(image), bh = (double)CVPixelBufferGetHeight(image);
    // Within 2 px (FIT_SLACK in capture.rs, which widens every mask by as
    // much) the content counts as filling the buffer.
    BOOL full = fabs(rect.origin.x * scale) <= 2 && fabs(rect.origin.y * scale) <= 2
        && fabs(rect.size.width * scale - bw) <= 2 && fabs(rect.size.height * scale - bh) <= 2;
    os_unfair_lock_lock(&lock);
    BOOL replaced = pending != NULL;
    if (pending) CVPixelBufferRelease(pending);
    pending = CVPixelBufferRetain(image);
    pendingPts = pts;
    pendingNative = native;
    pendingFull = full;
    BOOL start = !busy;
    busy = YES;
    os_unfair_lock_unlock(&lock);
    if (replaced) pipe->sink.event(pipe->sink.ctx, HHH_STALE, 0, 0);
    if (start) dispatch_async(pipe->queue, ^{ [self drain]; });
}

- (void)stream:(SCStream *)s didStopWithError:(NSError *)error {
    HHHPipe *p = pipe;
    NSInteger code = error.code;
    dispatch_async(p->queue, ^{
        if (p->finished) return;
        [p flush];
        p->sink.event(p->sink.ctx, HHH_STOPPED, 0, code);
    });
}

@end

// Picked windows wait here, keyed by a random token, until a stream claims
// them once. Rust only ever holds the token.
@interface HHHPicked : NSObject {
@public
    SCContentFilter *filter;
    CFAbsoluteTime expires;
}
@end
@implementation HHHPicked
@end

static os_unfair_lock tokens_lock = OS_UNFAIR_LOCK_INIT;
static NSMutableDictionary<NSNumber *, HHHPicked *> *tokens;
static atomic_bool picking;

static uint64_t hhh_keep(SCContentFilter *filter) {
    uint64_t token = 0;
    while (!token) arc4random_buf(&token, sizeof token);
    HHHPicked *entry = [HHHPicked new];
    entry->filter = filter;
    entry->expires = CFAbsoluteTimeGetCurrent() + HHH_TOKEN_SECONDS;
    os_unfair_lock_lock(&tokens_lock);
    if (!tokens) tokens = [NSMutableDictionary new];
    tokens[@(token)] = entry;
    os_unfair_lock_unlock(&tokens_lock);
    // Release an abandoned pick without waiting for another picker. The
    // timer must not retain a filter after an explicit discard or start.
    __weak HHHPicked *weak = entry;
    dispatch_after(dispatch_walltime(NULL, (int64_t)(HHH_TOKEN_SECONDS * NSEC_PER_SEC)),
                   dispatch_get_global_queue(QOS_CLASS_UTILITY, 0), ^{
        os_unfair_lock_lock(&tokens_lock);
        if (tokens[@(token)] == weak) [tokens removeObjectForKey:@(token)];
        os_unfair_lock_unlock(&tokens_lock);
    });
    return token;
}

void hhh_media_discard(uint64_t token) {
    @autoreleasepool {
        os_unfair_lock_lock(&tokens_lock);
        [tokens removeObjectForKey:@(token)];
        os_unfair_lock_unlock(&tokens_lock);
    }
}

static SCContentFilter *hhh_claim(uint64_t token) {
    os_unfair_lock_lock(&tokens_lock);
    HHHPicked *entry = tokens[@(token)];
    [tokens removeObjectForKey:@(token)];
    os_unfair_lock_unlock(&tokens_lock);
    if (!entry || entry->expires < CFAbsoluteTimeGetCurrent()) return nil;
    return entry->filter;
}

@interface HHHPicker : NSObject <SCContentSharingPickerObserver> {
@public
    dispatch_semaphore_t done;
    atomic_bool answered;
    SCContentFilter *filter;
    int32_t result;
}
@end

@implementation HHHPicker
- (void)answer:(int32_t)answer filter:(SCContentFilter *)f {
    if (atomic_exchange(&answered, true)) return;
    result = answer;
    filter = f;
    dispatch_semaphore_signal(done);
}
- (void)contentSharingPicker:(SCContentSharingPicker *)picker didCancelForStream:(SCStream *)stream {
    if (!stream) [self answer:HHH_CANCELLED filter:nil];
}
- (void)contentSharingPicker:(SCContentSharingPicker *)picker didUpdateWithFilter:(SCContentFilter *)f forStream:(SCStream *)stream {
    if (!stream) [self answer:HHH_OK filter:f];
}
- (void)contentSharingPickerStartDidFailWithError:(NSError *)error {
    [self answer:HHH_FAILED filter:nil];
}
@end

// Exactly one window of another app. Below macOS 15.2 the filter cannot
// say which windows it holds, so the pick cannot be verified and is refused.
static int32_t hhh_verify(SCContentFilter *filter, NSArray<NSString *> *excluded) {
    if (@available(macOS 15.2, *)) {
        if (filter.style != SCShareableContentStyleWindow || filter.includedWindows.count != 1) return HHH_REFUSED;
        SCRunningApplication *app = filter.includedWindows.firstObject.owningApplication;
        if (!app || app.processID == getpid() || [excluded containsObject:app.bundleIdentifier]) return HHH_REFUSED;
        return HHH_OK;
    }
    return HHH_UNSUPPORTED;
}

static NSArray<NSString *> *hhh_excluded(const char *const *ids, size_t count) {
    NSMutableOrderedSet<NSString *> *list = [NSMutableOrderedSet new];
    for (size_t i = 0; i < count; i++) {
        NSString *id = ids[i] ? [NSString stringWithUTF8String:ids[i]] : nil;
        if (id.length) [list addObject:id];
    }
    NSString *own = NSBundle.mainBundle.bundleIdentifier;
    if (own.length) [list addObject:own];
    return list.array;
}

// AppKit can return -1 for a window without a window server number.
// ScreenCaptureKit expects unique CGWindowIDs, never signed sentinels.
static void hhh_exclude_window(NSMutableOrderedSet<NSNumber *> *ids, NSInteger number) {
    if (number > 0 && number <= UINT32_MAX) [ids addObject:@((CGWindowID)number)];
}

// Control Center defaults to one stream. Each additional window still
// needs its own single-window selection and explicit recording consent.
static void hhh_set_picker_limit(SCContentSharingPicker *picker, size_t maxStreams) {
    picker.maximumStreamCount = @(maxStreams);
}

// Shows the system picker for one window and waits for the answer. Called
// on a blocking worker, never the main thread, which presents the picker.
int32_t hhh_media_pick(const char *const *excluded, size_t count, size_t maxStreams,
                       uint64_t *token, uint8_t *app, size_t capacity, size_t *written) {
    if (NSThread.isMainThread) return HHH_MAIN_THREAD;
    if (@available(macOS 15.2, *)) {
    } else {
        return HHH_UNSUPPORTED;
    }
    if (atomic_exchange(&picking, true)) return HHH_BUSY;
    int32_t result;
    @autoreleasepool {
        NSArray<NSString *> *bundles = hhh_excluded(excluded, count);
        HHHPicker *observer = [HHHPicker new];
        observer->done = dispatch_semaphore_create(0);
        dispatch_async(dispatch_get_main_queue(), ^{
            SCContentSharingPicker *picker = SCContentSharingPicker.sharedPicker;
            SCContentSharingPickerConfiguration *config = [SCContentSharingPickerConfiguration new];
            config.allowedPickerModes = SCContentSharingPickerModeSingleWindow;
            config.allowsChangingSelectedContent = NO;
            config.excludedBundleIDs = bundles;
            NSMutableOrderedSet<NSNumber *> *own = [NSMutableOrderedSet new];
            for (NSWindow *window in NSApp.windows) hhh_exclude_window(own, window.windowNumber);
            config.excludedWindowIDs = own.array;
            hhh_set_picker_limit(picker, maxStreams);
            picker.defaultConfiguration = config;
            [picker addObserver:observer];
            picker.active = YES;
            [picker presentPickerUsingContentStyle:SCShareableContentStyleWindow];
        });
        // A picker that never answers (it failed to show) must not block
        // picking for good; ten minutes is longer than anyone deliberates.
        if (dispatch_semaphore_wait(observer->done, dispatch_time(DISPATCH_TIME_NOW, 600 * NSEC_PER_SEC))) {
            [observer answer:HHH_CANCELLED filter:nil];
        }
        dispatch_sync(dispatch_get_main_queue(), ^{
            SCContentSharingPicker *picker = SCContentSharingPicker.sharedPicker;
            [picker removeObserver:observer];
            picker.active = NO;
        });
        result = observer->result;
        if (result == HHH_OK) result = hhh_verify(observer->filter, bundles);
        if (result == HHH_OK) {
            *token = hhh_keep(observer->filter);
            // Only the verified single window. Copy the application name, not
            // the window title. An absent or oversized name leaves no label.
            *written = 0;
            if (@available(macOS 15.2, *)) {
                NSString *name = observer->filter.includedWindows.firstObject.owningApplication.applicationName;
                NSUInteger count = [name lengthOfBytesUsingEncoding:NSUTF8StringEncoding];
                if (count && count <= capacity) {
                    NSData *data = [name dataUsingEncoding:NSUTF8StringEncoding];
                    if (data.length == count) {
                        [data getBytes:app length:count];
                        *written = count;
                    }
                }
            }
        }
    }
    atomic_store(&picking, false);
    return result;
}

// Starts a stream for a picked window, consuming its token. Returns an
// owned handle for hhh_media_stop, or NULL with `*status` set; on NULL the
// sink's context stays with the caller and is never called again.
void *hhh_media_start(uint64_t token, const hhh_config *config, const hhh_sink *sink, int32_t *status, int64_t *code) {
    *code = 0;
    if (NSThread.isMainThread) {
        *status = HHH_MAIN_THREAD;
        return NULL;
    }
    SCContentFilter *filter = hhh_claim(token);
    if (!filter) {
        *status = HHH_EXPIRED;
        return NULL;
    }
    HHHStream *s = [HHHStream new];
    if (@available(macOS 15.2, *)) {
        SCRunningApplication *app = filter.includedWindows.firstObject.owningApplication;
        s->owner = [NSRunningApplication runningApplicationWithProcessIdentifier:app.processID];
        s->windowID = filter.includedWindows.firstObject.windowID;
        s->returnDeadline = NSProcessInfo.processInfo.systemUptime + 5;
    }
    s->lock = OS_UNFAIR_LOCK_INIT;
    s->capture = dispatch_queue_create("hhh.media.capture", DISPATCH_QUEUE_SERIAL);
    s->pipe = [[HHHPipe alloc] initWithSink:sink config:config];
    hhh_layout first = {0};
    uint32_t w = (uint32_t)llround(filter.contentRect.size.width * filter.pointPixelScale);
    uint32_t h = (uint32_t)llround(filter.contentRect.size.height * filter.pointPixelScale);
    if (!sink->layout(sink->ctx, w, h, &first)) {
        *status = HHH_REFUSED;
        return NULL;
    }
    SCStreamConfiguration *c = [SCStreamConfiguration new];
    // The source scales to the encoded size on the GPU, so the OS buffer
    // pool holds output-sized frames, not full 4K ones.
    c.width = first.width;
    c.height = first.height;
    c.pixelFormat = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange;
    c.colorMatrix = kCGDisplayStreamYCbCrMatrix_ITU_R_709_2;
    c.colorSpaceName = kCGColorSpaceSRGB;
    c.queueDepth = 3;
    c.minimumFrameInterval = CMTimeMake(config->frame_interval_us, 1000000);
    c.showsCursor = NO;
    c.capturesAudio = NO;
    c.scalesToFit = YES;
    c.preservesAspectRatio = YES;
    c.ignoreShadowsSingleWindow = YES;
    s->configuration = c;
    __weak HHHStream *weak = s;
    if (config->images) {
        s->pipe->imageActive = ^BOOL{
            HHHStream *strong = weak;
            if (!strong || strong->stopping || !strong->owner || strong->owner.terminated ||
                !strong->pipe->sink.console_active()) return NO;
            @autoreleasepool {
                NSArray *windows = CFBridgingRelease(CGWindowListCopyWindowInfo(
                    kCGWindowListOptionIncludingWindow, strong->windowID));
                NSDictionary *info = windows.firstObject;
                return windows.count == 1 && [info[(id)kCGWindowIsOnscreen] boolValue] &&
                    [info[(id)kCGWindowOwnerPID] intValue] == strong->owner.processIdentifier;
            }
        };
    }
    s->pipe->resized = ^(uint32_t width, uint32_t height) {
        HHHStream *strong = weak;
        if (!strong || strong->stopping) return;
        strong->configuration.width = width;
        strong->configuration.height = height;
        [strong->stream updateConfiguration:strong->configuration completionHandler:nil];
    };
    s->stream = [[SCStream alloc] initWithFilter:filter configuration:c delegate:s];
    NSError *error = nil;
    if (![s->stream addStreamOutput:s type:SCStreamOutputTypeScreen sampleHandlerQueue:s->capture error:&error]) {
        s->stream = nil;
        *status = HHH_FAILED;
        *code = error.code;
        return NULL;
    }
    dispatch_semaphore_t started = dispatch_semaphore_create(0);
    __block NSInteger failure = 0;
    [s->stream startCaptureWithCompletionHandler:^(NSError *e) {
        failure = e ? (e.code ? e.code : -1) : 0;
        dispatch_semaphore_signal(started);
    }];
    dispatch_semaphore_wait(started, DISPATCH_TIME_FOREVER);
    if (failure) {
        // Nothing reached Rust's context once this returns: close the queues.
        dispatch_sync(s->capture, ^{ s->closed = YES; });
        dispatch_sync(s->pipe->queue, ^{
            os_unfair_lock_lock(&s->lock);
            if (s->pending) CVPixelBufferRelease(s->pending);
            s->pending = NULL;
            os_unfair_lock_unlock(&s->lock);
            [s->pipe closeEncoder];
            s->pipe->finished = YES;
        });
        [s detach];
        *status = failure == SCStreamErrorUserDeclined ? HHH_REFUSED : HHH_FAILED;
        *code = failure;
        return NULL;
    }
    *status = HHH_OK;
    return (__bridge_retained void *)s;
}

// Called once by the writer after it accepts this window's first encoded
// sample. Only hand off while hhh still has focus and the start is fresh.
void hhh_media_first_frame(void *handle) {
    HHHStream *s = (__bridge HHHStream *)handle;
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!NSApp.isActive || !NSApp.keyWindow || NSApp.modalWindow || atomic_load(&picking)
            || atomic_load(&s->stopping) || !s->owner || s->owner.terminated
            || NSProcessInfo.processInfo.systemUptime > s->returnDeadline) return;
        // The editor is a third-party app and does not participate in a
        // coordinated activation exchange. Request activation directly.
        [s->owner activateWithOptions:0];
    });
}

// Stops a stream; the sink is released once the last sample is out.
void hhh_media_stop(void *handle) {
    HHHStream *s = (__bridge_transfer HHHStream *)handle;
    s->stopping = YES;
    [s->stream stopCaptureWithCompletionHandler:^(NSError *e) {
        (void)e;
        dispatch_async(s->capture, ^{
            s->closed = YES;
            dispatch_async(s->pipe->queue, ^{
                os_unfair_lock_lock(&s->lock);
                if (s->pending) CVPixelBufferRelease(s->pending);
                s->pending = NULL;
                os_unfair_lock_unlock(&s->lock);
                [s->pipe finish];
                [s detach];
            });
        });
    }];
}

// Bytes of physical memory this process uses, as Activity Monitor counts.
uint64_t hhh_media_footprint(void) {
    task_vm_info_data_t info;
    mach_msg_type_number_t count = TASK_VM_INFO_COUNT;
    if (task_info(mach_task_self(), TASK_VM_INFO, (task_info_t)&info, &count) != KERN_SUCCESS) return 0;
    return info.phys_footprint;
}

// ---- Test support: no screen, no picker. ----

// Never activate or present the system picker in this test.
size_t hhh_media_test_picker_limit(size_t limit) {
    @autoreleasepool {
        SCContentSharingPicker *picker = SCContentSharingPicker.sharedPicker;
        NSNumber *previous = picker.maximumStreamCount;
        hhh_set_picker_limit(picker, limit);
        size_t applied = picker.maximumStreamCount.unsignedIntegerValue;
        picker.maximumStreamCount = previous;
        return applied;
    }
}

int32_t hhh_media_test_picker_exclusions(void) {
    @autoreleasepool {
        const char *excluded[] = {"fixture.app", "", "fixture.app"};
        NSArray *bundles = hhh_excluded(excluded, 3);
        if (bundles.count != [NSSet setWithArray:bundles].count ||
            ![bundles.firstObject isEqual:@"fixture.app"] || [bundles containsObject:@""]) return 0;
        NSMutableOrderedSet<NSNumber *> *ids = [NSMutableOrderedSet new];
        for (NSNumber *number in @[@(-1), @0, @42, @42, @(UINT32_MAX + 1LL), @7]) {
            hhh_exclude_window(ids, number.integerValue);
        }
        return [ids.array isEqualToArray:@[@42, @7]];
    }
}

// A token for a window by id, skipping the picker. Tests only call it, and
// only windows they own; it needs the screen-capture permission.
int32_t hhh_media_test_token(uint32_t window, uint64_t *token) {
    CGMainDisplayID();
    dispatch_semaphore_t done = dispatch_semaphore_create(0);
    __block SCWindow *found = nil;
    __block NSInteger code = 0;
    [SCShareableContent getShareableContentExcludingDesktopWindows:YES onScreenWindowsOnly:NO
        completionHandler:^(SCShareableContent *content, NSError *error) {
            code = error.code;
            for (SCWindow *w in content.windows) {
                if (w.windowID == window) found = w;
            }
            dispatch_semaphore_signal(done);
        }];
    dispatch_semaphore_wait(done, DISPATCH_TIME_FOREVER);
    if (!found) return code ? HHH_REFUSED : HHH_FAILED;
    SCContentFilter *filter = [[SCContentFilter alloc] initWithDesktopIndependentWindow:found];
    if (hhh_verify(filter, @[]) == HHH_REFUSED) return HHH_REFUSED;
    *token = hhh_keep(filter);
    return HHH_OK;
}

// Runs the processing path on synthetic frames: a solid picture of luma
// `level` at `width`x`height`, as the source would deliver it.
void *hhh_media_pipe_open(const hhh_config *config, const hhh_sink *sink) {
    return (__bridge_retained void *)[[HHHPipe alloc] initWithSink:sink config:config];
}

int32_t hhh_media_pipe_feed(void *handle, uint32_t width, uint32_t height, uint8_t level, int64_t tick) {
    HHHPipe *pipe = (__bridge HHHPipe *)handle;
    int64_t pts = pipe->sink.arrive(pipe->sink.ctx, tick);
    if (pts < 0) return 0;
    // A pool, as the source has: three buffers in turn. Tests feed pipes
    // from several threads, so the shared pool is locked.
    static CVPixelBufferPoolRef pool;
    static uint32_t poolW, poolH;
    static os_unfair_lock poolLock = OS_UNFAIR_LOCK_INIT;
    os_unfair_lock_lock(&poolLock);
    if (!pool || poolW != width || poolH != height) {
        if (pool) CVPixelBufferPoolRelease(pool);
        NSDictionary *attrs = @{
            (id)kCVPixelBufferPixelFormatTypeKey: @(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange),
            (id)kCVPixelBufferWidthKey: @(width),
            (id)kCVPixelBufferHeightKey: @(height),
            (id)kCVPixelBufferIOSurfacePropertiesKey: @{},
        };
        pool = NULL;
        CVPixelBufferPoolCreate(NULL, (__bridge CFDictionaryRef)@{(id)kCVPixelBufferPoolMinimumBufferCountKey: @3},
            (__bridge CFDictionaryRef)attrs, &pool);
        poolW = width;
        poolH = height;
    }
    CVPixelBufferRef source = NULL;
    CVReturn made = pool ? CVPixelBufferPoolCreatePixelBuffer(NULL, pool, &source) : kCVReturnError;
    os_unfair_lock_unlock(&poolLock);
    if (made != kCVReturnSuccess) return -1;
    CVPixelBufferLockBaseAddress(source, 0);
    for (size_t plane = 0; plane < 2; plane++) {
        uint8_t *base = CVPixelBufferGetBaseAddressOfPlane(source, plane);
        size_t row = CVPixelBufferGetBytesPerRowOfPlane(source, plane);
        size_t rows = CVPixelBufferGetHeightOfPlane(source, plane);
        memset(base, plane ? 128 : level, row * rows);
    }
    CVPixelBufferUnlockBaseAddress(source, 0);
    dispatch_sync(pipe->queue, ^{
        [pipe frame:source native:CGSizeMake(width, height) full:YES pts:pts];
    });
    CVPixelBufferRelease(source);
    return 1;
}

uint32_t hhh_media_pipe_video_starts(void *handle) {
    HHHPipe *pipe = (__bridge HHHPipe *)handle;
    return pipe->videoStarts;
}

// Makes every later mask of this pipe fail, as a buffer that cannot be locked.
void hhh_media_pipe_fail_mask(void *handle) {
    HHHPipe *pipe = (__bridge HHHPipe *)handle;
    dispatch_sync(pipe->queue, ^{ pipe->failMask = YES; });
}

// What the frame timer does when no newer frame came.
void hhh_media_pipe_idle(void *handle) {
    HHHPipe *pipe = (__bridge HHHPipe *)handle;
    dispatch_sync(pipe->queue, ^{
        if (pipe->held) [pipe apply:pipe->sink.confirm(pipe->sink.ctx, 0) frame:NULL pts:0];
    });
}

void hhh_media_pipe_close(void *handle) {
    HHHPipe *pipe = (__bridge_transfer HHHPipe *)handle;
    dispatch_sync(pipe->queue, ^{ [pipe finish]; });
}

// Decodes samples with VideoToolbox. Returns the number of decoded frames
// and writes each frame's luma at (x, y) to `probe`.
int64_t hhh_media_decode(const uint8_t *avcc, size_t avcc_len, uint32_t width, uint32_t height,
    const uint8_t *const *data, const size_t *lens, size_t count, uint32_t x, uint32_t y, uint8_t *probe) {
    CFDataRef record = CFDataCreate(NULL, avcc, (CFIndex)avcc_len);
    NSDictionary *atoms = @{@"avcC": (__bridge NSData *)record};
    NSDictionary *extensions = @{(id)kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms: atoms};
    CFRelease(record);
    CMVideoFormatDescriptionRef format = NULL;
    if (CMVideoFormatDescriptionCreate(NULL, kCMVideoCodecType_H264, (int32_t)width, (int32_t)height,
            (__bridge CFDictionaryRef)extensions, &format) != noErr) return -1;
    NSDictionary *out = @{(id)kCVPixelBufferPixelFormatTypeKey: @(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange)};
    VTDecompressionSessionRef session = NULL;
    if (VTDecompressionSessionCreate(NULL, format, NULL, (__bridge CFDictionaryRef)out, NULL, &session) != noErr) {
        CFRelease(format);
        return -2;
    }
    __block int64_t decoded = 0;
    for (size_t i = 0; i < count; i++) {
        CMBlockBufferRef block = NULL;
        CMSampleBufferRef sample = NULL;
        if (CMBlockBufferCreateWithMemoryBlock(NULL, (void *)data[i], lens[i], kCFAllocatorNull, NULL, 0, lens[i], 0, &block) != noErr) break;
        size_t size = lens[i];
        OSStatus status = CMSampleBufferCreateReady(NULL, block, format, 1, 0, NULL, 1, &size, &sample);
        CFRelease(block);
        if (status != noErr) break;
        VTDecompressionSessionDecodeFrameWithOutputHandler(session, sample, 0, NULL,
            ^(OSStatus s, VTDecodeInfoFlags flags, CVImageBufferRef image, CMTime pts, CMTime duration) {
                (void)flags; (void)pts; (void)duration;
                if (s != noErr || !image) return;
                CVPixelBufferLockBaseAddress(image, kCVPixelBufferLock_ReadOnly);
                const uint8_t *luma = CVPixelBufferGetBaseAddressOfPlane(image, 0);
                size_t row = CVPixelBufferGetBytesPerRowOfPlane(image, 0);
                if (luma && x < CVPixelBufferGetWidth(image) && y < CVPixelBufferGetHeight(image)) {
                    probe[decoded] = luma[y * row + x];
                }
                CVPixelBufferUnlockBaseAddress(image, kCVPixelBufferLock_ReadOnly);
                decoded++;
            });
        VTDecompressionSessionWaitForAsynchronousFrames(session);
        CFRelease(sample);
    }
    VTDecompressionSessionInvalidate(session);
    CFRelease(session);
    CFRelease(format);
    return decoded;
}
