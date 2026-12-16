#import <AppKit/AppKit.h>

// Called on a blocking worker. Keep AppKit drawing on the main queue.
size_t hhh_png(const char *bundle, unsigned char *out, size_t limit) {
    __block size_t size = 0;
    void (^draw)(void) = ^{
        @autoreleasepool {
            NSString *key = [NSString stringWithUTF8String:bundle];
            NSRunningApplication *app = [NSRunningApplication runningApplicationsWithBundleIdentifier:key].firstObject;
            NSImage *image = app.icon;
            if (!image) {
                NSWorkspace *ws = NSWorkspace.sharedWorkspace;
                NSURL *url = [ws URLForApplicationWithBundleIdentifier:key];
                if (!url.isFileURL || ![NSFileManager.defaultManager fileExistsAtPath:url.path]) return;
                image = [ws iconForFile:url.path];
            }
            if (!image) return;
            NSBitmapImageRep *rep = [[NSBitmapImageRep alloc] initWithBitmapDataPlanes:NULL
                pixelsWide:64 pixelsHigh:64 bitsPerSample:8 samplesPerPixel:4 hasAlpha:YES
                isPlanar:NO colorSpaceName:NSDeviceRGBColorSpace bytesPerRow:0 bitsPerPixel:0];
            NSGraphicsContext *ctx = [NSGraphicsContext graphicsContextWithBitmapImageRep:rep];
            if (!ctx) return;
            [NSGraphicsContext saveGraphicsState];
            NSGraphicsContext.currentContext = ctx;
            [image drawInRect:NSMakeRect(0,0,64,64) fromRect:NSZeroRect operation:NSCompositingOperationCopy fraction:1];
            [NSGraphicsContext restoreGraphicsState];
            NSData *png = [rep representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
            if (png.length && png.length <= limit) {
                size = png.length;
                memcpy(out, png.bytes, size);
            }
        }
    };
    if (NSThread.isMainThread) draw();
    else dispatch_sync(dispatch_get_main_queue(), draw);
    return size;
}
