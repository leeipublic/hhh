// Supplement notify with file IDs. No file content is opened by this stream.
#include <CoreServices/CoreServices.h>
#include <limits.h>
#include <stdlib.h>

typedef struct {
    FSEventStreamRef stream;
    dispatch_queue_t queue;
    void *owner;
    void (*receive)(void *, const char *, uint64_t, uint64_t, uint32_t);
} Listener;

static void events(ConstFSEventStreamRef stream, void *ctx, size_t n, void *data,
                   const FSEventStreamEventFlags *flags, const FSEventStreamEventId *ids) {
    (void)stream;
    Listener *l = ctx;
    for (size_t i = 0; i < n; ++i) {
        if (flags[i] & (kFSEventStreamEventFlagMustScanSubDirs | kFSEventStreamEventFlagUserDropped |
                        kFSEventStreamEventFlagKernelDropped | kFSEventStreamEventFlagEventIdsWrapped |
                        kFSEventStreamEventFlagRootChanged | kFSEventStreamEventFlagUnmount |
                        kFSEventStreamEventFlagMount)) {
            l->receive(l->owner, NULL, 0, 0, 0);
            continue;
        }
        if (!(flags[i] & (kFSEventStreamEventFlagItemIsFile | kFSEventStreamEventFlagItemIsDir)) ||
            !(flags[i] & (kFSEventStreamEventFlagItemRenamed | kFSEventStreamEventFlagItemRemoved))) continue;
        CFDictionaryRef d = CFArrayGetValueAtIndex(data, i);
        CFNumberRef number = CFDictionaryGetValue(d, kFSEventStreamEventExtendedFileIDKey);
        CFStringRef name = CFDictionaryGetValue(d, kFSEventStreamEventExtendedDataPathKey);
        char path[PATH_MAX];
        int64_t ino;
        if (!number || !name || !CFNumberGetValue(number, kCFNumberSInt64Type, &ino) ||
            !CFStringGetFileSystemRepresentation(name, path, sizeof path)) {
            l->receive(l->owner, NULL, 0, 0, 0);
            continue;
        }
        l->receive(l->owner, path, ino, ids[i], flags[i]);
    }
}

static void barrier(void *ctx) { (void)ctx; }
void hhh_stop(Listener *l) {
    FSEventStreamStop(l->stream);
    FSEventStreamInvalidate(l->stream);
    dispatch_sync_f(l->queue, NULL, barrier);
    FSEventStreamRelease(l->stream);
    dispatch_release(l->queue);
    free(l);
}

Listener *hhh_start(const char *root, void *owner,
                    void (*receive)(void *, const char *, uint64_t, uint64_t, uint32_t)) {
    CFStringRef path = CFStringCreateWithFileSystemRepresentation(NULL, root);
    if (!path) return NULL;
    CFArrayRef paths = CFArrayCreate(NULL, (const void **)&path, 1, &kCFTypeArrayCallBacks);
    CFRelease(path);
    if (!paths) return NULL;
    Listener *l = calloc(1, sizeof *l);
    if (!l) { CFRelease(paths); return NULL; }
    l->owner = owner;
    l->receive = receive;
    FSEventStreamContext ctx = {0, l, NULL, NULL, NULL};
    l->stream = FSEventStreamCreate(NULL, events, &ctx, paths, kFSEventStreamEventIdSinceNow,
        0.02, kFSEventStreamCreateFlagUseCFTypes | kFSEventStreamCreateFlagUseExtendedData |
        kFSEventStreamCreateFlagWatchRoot | kFSEventStreamCreateFlagFileEvents | kFSEventStreamCreateFlagNoDefer);
    CFRelease(paths);
    if (!l->stream) { free(l); return NULL; }
    l->queue = dispatch_queue_create("hhh.fileIDs", DISPATCH_QUEUE_SERIAL);
    FSEventStreamSetDispatchQueue(l->stream, l->queue);
    if (!FSEventStreamStart(l->stream)) { hhh_stop(l); return NULL; }
    return l;
}
