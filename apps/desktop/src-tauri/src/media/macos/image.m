#import <AppKit/AppKit.h>

// Local still viewer. The decoded picture never enters a web view or a file.
int hhh_show_image(const uint8_t *data, size_t len) {
    __block int ok = 0;
    dispatch_sync(dispatch_get_main_queue(), ^{
        NSImage *image = [[NSImage alloc] initWithData:[NSData dataWithBytes:data length:len]];
        if (!image.isValid) return;
        NSAlert *sheet = [[NSAlert alloc] init];
        sheet.messageText = @"hhh";
        NSSize size = NSScreen.mainScreen.visibleFrame.size;
        double scale = MIN(1, MIN(size.width * .7 / image.size.width, size.height * .65 / image.size.height));
        NSImageView *view = [[NSImageView alloc] initWithFrame:NSMakeRect(0, 0, image.size.width*scale, image.size.height*scale)];
        view.imageScaling = NSImageScaleProportionallyUpOrDown;
        view.image = image;
        sheet.accessoryView = view;
        [sheet runModal];
        ok = 1;
    });
    return ok;
}
