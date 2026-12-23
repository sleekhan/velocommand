#import <AppKit/AppKit.h>
#import <Carbon/Carbon.h>

extern void velocommand_on_macos_paste(void);

void velocommand_install_paste_monitor(void) {
    static id monitor;
    if (monitor) return;
    monitor = [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskKeyDown
        handler:^NSEvent *(NSEvent *event) {
            const NSEventModifierFlags modifiers = NSEventModifierFlagCommand
                | NSEventModifierFlagShift | NSEventModifierFlagOption | NSEventModifierFlagControl;
            if (!event.window || event.isARepeat
                || (event.modifierFlags & modifiers) != NSEventModifierFlagCommand) {
                return event;
            }
            NSString *key = event.charactersIgnoringModifiers.lowercaseString;
            BOOL latinLetter = key.length == 1 && [key characterAtIndex:0] >= 'a'
                && [key characterAtIndex:0] <= 'z';
            if ([key isEqualToString:@"v"] || (!latinLetter && event.keyCode == kVK_ANSI_V)) {
                // Winit only emits a paste event for text. Signal file panes separately
                // and leave the native event available to text fields.
                velocommand_on_macos_paste();
            }
            return event;
        }];
}

bool velocommand_copy_files(const char *const *paths, size_t count) {
    if (count == 0) return false;
    @autoreleasepool {
        NSMutableArray<NSURL *> *urls = [NSMutableArray arrayWithCapacity:count];
        for (size_t i = 0; i < count; i++) {
            NSURL *url = [NSURL fileURLWithFileSystemRepresentation:paths[i]
                isDirectory:NO relativeToURL:nil];
            if (!url) return false;
            [urls addObject:url];
        }
        NSPasteboard *board = NSPasteboard.generalPasteboard;
        [board clearContents];
        return [board writeObjects:urls];
    }
}

void velocommand_read_files(void *context, void (*append)(void *, const char *)) {
    @autoreleasepool {
        NSPasteboard *board = NSPasteboard.generalPasteboard;
        NSArray<NSURL *> *urls = [board readObjectsForClasses:@[NSURL.class]
            options:@{NSPasteboardURLReadingFileURLsOnlyKey: @YES}];
        if (urls.count > 0) {
            for (NSURL *url in urls) {
                const char *path = url.fileSystemRepresentation;
                if (path) append(context, path);
            }
            return;
        }
        // Accept the legacy filename list still published by some applications.
        id filenames = [board propertyListForType:NSFilenamesPboardType];
        if ([filenames isKindOfClass:NSArray.class]) {
            for (id filename in filenames) {
                if ([filename isKindOfClass:NSString.class] && [filename isAbsolutePath]) {
                    const char *path = [filename fileSystemRepresentation];
                    if (path) append(context, path);
                }
            }
        }
    }
}
