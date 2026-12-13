#import <Foundation/Foundation.h>
#import <dispatch/dispatch.h>
#import <objc/runtime.h>
#import <stdio.h>
#import <string.h>

@interface NSApplication : NSObject
+ (NSApplication *)sharedApplication;
- (id)delegate;
- (void)setDelegate:(id)delegate;
- (void)activateIgnoringOtherApps:(BOOL)flag;
- (void)setServicesProvider:(id)provider;
- (void)replyToOpenOrPrint:(NSUInteger)reply;
@end

@interface NSWindow : NSObject
- (BOOL)setFrameUsingName:(NSString *)name;
- (BOOL)setFrameAutosaveName:(NSString *)name;
@end

@interface NSView : NSObject
- (NSWindow *)window;
@end

void velocommand_restore_window_frame(const void *view_ptr) {
    NSView *view = (__bridge NSView *)view_ptr;
    NSWindow *window = [view window];
    if (window != nil) {
        NSString *name = @"VeloCommand Main Window";
        [window setFrameUsingName:name];
        [window setFrameAutosaveName:name];
    }
}

@interface NSWorkspace : NSObject
+ (NSWorkspace *)sharedWorkspace;
- (void)activateFileViewerSelectingURLs:(NSArray<NSURL *> *)fileURLs;
@end

@interface NSPasteboard : NSObject
+ (NSPasteboard *)generalPasteboard;
- (NSArray *)readObjectsForClasses:(NSArray<Class> *)classArray
                           options:(NSDictionary *)options;
- (id)propertyListForType:(NSString *)dataType;
- (void)clearContents;
- (BOOL)setString:(NSString *)string forType:(NSString *)dataType;
@end

extern NSString *const NSPasteboardURLReadingFileURLsOnlyKey;
extern NSString *const NSPasteboardTypeString;
extern NSString *const NSApplicationWillFinishLaunchingNotification;
extern NSString *const NSApplicationDidFinishLaunchingNotification;

extern void velocommand_on_macos_open_file(const char *path);

static void velocommand_dispatch_path(NSString *path) {
    if (path && [path length] > 0) {
        velocommand_on_macos_open_file([path UTF8String]);
    }
}

static void velocommand_dispatch_url(NSURL *url) {
    if (url && [url isFileURL]) {
        velocommand_dispatch_path([url path]);
    }
}

static void velocommand_activate_app(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        [[NSApplication sharedApplication] activateIgnoringOtherApps:YES];
    });
}

static void velocommand_delegate_open_urls(id self, SEL _cmd, NSApplication *app, NSArray<NSURL *> *urls) {
    (void)self;
    (void)_cmd;
    (void)app;
    for (id obj in urls) {
        if ([obj isKindOfClass:[NSURL class]]) {
            velocommand_dispatch_url((NSURL *)obj);
        }
    }
    velocommand_activate_app();
}

static void velocommand_delegate_open_files(id self, SEL _cmd, NSApplication *app, NSArray<NSString *> *filenames) {
    (void)self;
    (void)_cmd;
    for (id obj in filenames) {
        if ([obj isKindOfClass:[NSString class]]) {
            velocommand_dispatch_path((NSString *)obj);
        }
    }
    [app replyToOpenOrPrint:0];
    velocommand_activate_app();
}

static BOOL velocommand_delegate_open_file(id self, SEL _cmd, NSApplication *app, NSString *filename) {
    (void)self;
    (void)_cmd;
    (void)app;
    if ([filename isKindOfClass:[NSString class]]) {
        velocommand_dispatch_path(filename);
    }
    velocommand_activate_app();
    return YES;
}

void velocommand_attach_delegate_open_methods(void) {
    @autoreleasepool {
        NSApplication *app = [NSApplication sharedApplication];
        id strongDelegate = [app delegate];
        if (!strongDelegate) return;
        Class cls = object_getClass(strongDelegate);
        if (!cls) return;

        BOOL added = NO;
        added |= class_addMethod(cls, @selector(application:openURLs:), (IMP)velocommand_delegate_open_urls, "v@:@@");
        added |= class_addMethod(cls, @selector(application:openFiles:), (IMP)velocommand_delegate_open_files, "v@:@@");
        char openFileEnc[16];
        snprintf(openFileEnc, sizeof(openFileEnc), "%s@:@@", @encode(BOOL));
        added |= class_addMethod(cls, @selector(application:openFile:), (IMP)velocommand_delegate_open_file, openFileEnc);

        if (added) {
            [app setDelegate:nil];
            [app setDelegate:strongDelegate];
        }
    }
}

@interface VeloCommandOpenHandler : NSObject
- (void)onAppLaunching:(NSNotification *)note;
- (void)openInVeloCommand:(NSPasteboard *)pboard
                 userData:(NSString *)userData
                    error:(NSString **)error;
@end

@implementation VeloCommandOpenHandler

- (void)onAppLaunching:(NSNotification *)note {
    (void)note;
    velocommand_attach_delegate_open_methods();
    [[NSApplication sharedApplication] setServicesProvider:self];
}

- (void)openInVeloCommand:(NSPasteboard *)pboard
                 userData:(NSString *)userData
                    error:(NSString **)error {
    (void)userData;
    (void)error;
    BOOL dispatched = NO;
    NSArray<Class> *classes = @[ [NSURL class] ];
    NSDictionary *options = @{ NSPasteboardURLReadingFileURLsOnlyKey : @YES };
    NSArray *urls = [pboard readObjectsForClasses:classes options:options];
    for (id obj in urls) {
        if ([obj isKindOfClass:[NSURL class]]) {
            velocommand_dispatch_url((NSURL *)obj);
            dispatched = YES;
        }
    }
    if (!dispatched) {
        id filenames = [pboard propertyListForType:@"NSFilenamesPboardType"];
        if ([filenames isKindOfClass:[NSArray class]]) {
            for (id item in (NSArray *)filenames) {
                if ([item isKindOfClass:[NSString class]]) {
                    velocommand_dispatch_path((NSString *)item);
                    dispatched = YES;
                }
            }
        }
    }
    velocommand_activate_app();
}

@end

static VeloCommandOpenHandler *g_handler = nil;

void velocommand_install_macos_open_handler(void) {
    @autoreleasepool {
        NSApplication *app = [NSApplication sharedApplication];
        if (!g_handler) {
            g_handler = [[VeloCommandOpenHandler alloc] init];
        }
        NSNotificationCenter *nc = [NSNotificationCenter defaultCenter];
        [nc addObserver:g_handler
               selector:@selector(onAppLaunching:)
                   name:NSApplicationWillFinishLaunchingNotification
                 object:nil];
        [nc addObserver:g_handler
               selector:@selector(onAppLaunching:)
                   name:NSApplicationDidFinishLaunchingNotification
                 object:nil];
        [app setServicesProvider:g_handler];
        velocommand_attach_delegate_open_methods();
    }
}

void velocommand_reveal_in_finder(const char *utf8_path) {
    if (!utf8_path) return;
    @autoreleasepool {
        NSString *path = [NSString stringWithUTF8String:utf8_path];
        if (!path) return;
        NSURL *url = [NSURL fileURLWithPath:path];
        if (url) {
            [[NSWorkspace sharedWorkspace] activateFileViewerSelectingURLs:@[ url ]];
        }
    }
}

int velocommand_trash_file(const char *utf8_path) {
    if (!utf8_path) return 0;
    @autoreleasepool {
        NSString *path = [NSString stringWithUTF8String:utf8_path];
        if (!path) return 0;
        NSURL *url = [NSURL fileURLWithPath:path];
        NSError *err = nil;
        BOOL ok = [[NSFileManager defaultManager] trashItemAtURL:url
                                                resultingItemURL:nil
                                                           error:&err];
        return ok ? 1 : 0;
    }
}

void velocommand_detect_macos_lang(char *buf, int buf_len) {
    if (!buf || buf_len <= 1) return;
    buf[0] = '\0';
    @autoreleasepool {
        NSArray<NSString *> *langs = [NSLocale preferredLanguages];
        if (langs && [langs count] > 0) {
            NSString *first = [langs objectAtIndex:0];
            const char *utf8 = [first UTF8String];
            if (utf8) {
                strncpy(buf, utf8, (size_t)(buf_len - 1));
                buf[buf_len - 1] = '\0';
            }
        }
    }
}

void velocommand_copy_text(const char *utf8_text) {
    if (!utf8_text) return;
    @autoreleasepool {
        NSString *text = [NSString stringWithUTF8String:utf8_text];
        if (!text) return;
        NSPasteboard *pasteboard = [NSPasteboard generalPasteboard];
        [pasteboard clearContents];
        [pasteboard setString:text forType:NSPasteboardTypeString];
    }
}
