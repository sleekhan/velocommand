#import <AppKit/AppKit.h>

static NSEvent *mouse_down;
static BOOL mouse_up_seen;

@interface VeloCommandDragSource : NSObject <NSDraggingSource>
@property(nonatomic, weak) NSView *view;
@end

@implementation VeloCommandDragSource
- (NSDragOperation)draggingSession:(NSDraggingSession *)session
    sourceOperationMaskForDraggingContext:(NSDraggingContext)context {
    return context == NSDraggingContextOutsideApplication ? NSDragOperationCopy : NSDragOperationNone;
}

- (void)draggingSession:(NSDraggingSession *)session
             endedAtPoint:(NSPoint)screenPoint
                operation:(NSDragOperation)operation {
    NSView *view = self.view;
    self.view = nil;
    // AppKit can consume the button release in its drag loop. Return it to the
    // winit view if it did not receive one, so the next click starts normally.
    dispatch_async(dispatch_get_main_queue(), ^{
        NSWindow *window = view.window;
        if (!window || mouse_up_seen || mouse_down) return;
        NSEvent *release = [NSEvent mouseEventWithType:NSEventTypeLeftMouseUp
            location:[window convertPointFromScreen:screenPoint]
            modifierFlags:NSEvent.modifierFlags timestamp:NSProcessInfo.processInfo.systemUptime
            windowNumber:window.windowNumber context:nil eventNumber:0 clickCount:1 pressure:0.0];
        if (release) [view mouseUp:release];
    });
}
@end

static VeloCommandDragSource *drag_source;

void velocommand_install_drag_monitor(void) {
    if (drag_source) return;
    drag_source = [[VeloCommandDragSource alloc] init];
    [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskLeftMouseDown | NSEventMaskLeftMouseUp
        handler:^NSEvent *(NSEvent *event) {
            if (event.type == NSEventTypeLeftMouseDown) {
                mouse_down = event;
                mouse_up_seen = NO;
            } else {
                mouse_down = nil;
                if (event.window == drag_source.view.window) mouse_up_seen = YES;
            }
            return event;
        }];
}

void velocommand_begin_file_drag(const void *view_ptr, const char *const *paths, size_t count) {
    NSView *view = (__bridge NSView *)view_ptr;
    NSEvent *event = mouse_down;
    if (!view.window || event.window != view.window || !(NSEvent.pressedMouseButtons & 1)
        || drag_source.view || count == 0) return;

    NSMutableArray<NSDraggingItem *> *items = [NSMutableArray arrayWithCapacity:count];
    NSPoint origin = [view convertPoint:event.locationInWindow fromView:nil];
    NSRect frame = NSMakeRect(origin.x - 16.0, origin.y - 16.0, 32.0, 32.0);
    for (size_t i = 0; i < count; i++) {
        NSURL *url = [NSURL fileURLWithFileSystemRepresentation:paths[i]
            isDirectory:NO relativeToURL:nil];
        if (!url) return;
        NSDraggingItem *item = [[NSDraggingItem alloc] initWithPasteboardWriter:url];
        NSImage *icon = i == 0 && url.path ? [NSWorkspace.sharedWorkspace iconForFile:url.path] : nil;
        [item setDraggingFrame:frame contents:icon];
        [items addObject:item];
    }

    mouse_down = nil;
    drag_source.view = view;
    NSDraggingSession *session = [view beginDraggingSessionWithItems:items event:event source:drag_source];
    if (session) {
        session.draggingFormation = NSDraggingFormationStack;
        session.animatesToStartingPositionsOnCancelOrFail = YES;
    } else {
        drag_source.view = nil;
    }
}
