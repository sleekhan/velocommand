#import <AppKit/AppKit.h>
#import <math.h>

static NSEvent *mouse_down;
static BOOL mouse_up_seen;
static NSEvent *last_mouse_dragged;
static __weak NSView *armed_view;
static NSArray<NSURL *> *armed_urls;
static NSEventModifierFlags armed_hide_mask;
static BOOL armed_reserve_shift;
static BOOL external_drag_started;

@interface VeloCommandDragSource : NSObject <NSDraggingSource>
@property(nonatomic, weak) NSView *view;
@property(nonatomic, assign) NSEventModifierFlags hideModifierMask;
@property(nonatomic, assign) BOOL hideTriggeredOnStart;
@property(nonatomic, assign) BOOL windowHidden;
@property(nonatomic, assign) CGFloat savedAlpha;
@property(nonatomic, assign) NSPoint startScreenPoint;
@end

@implementation VeloCommandDragSource
- (NSDragOperation)draggingSession:(NSDraggingSession *)session
    sourceOperationMaskForDraggingContext:(NSDraggingContext)context {
    return context == NSDraggingContextOutsideApplication ? NSDragOperationCopy : NSDragOperationNone;
}

- (void)draggingSession:(NSDraggingSession *)session
       willBeginAtPoint:(NSPoint)screenPoint {
    self.startScreenPoint = screenPoint;
    self.windowHidden = NO;
}

- (void)draggingSession:(NSDraggingSession *)session
           movedToPoint:(NSPoint)screenPoint {
    if (self.hideModifierMask == 0 || self.windowHidden) return;
    NSWindow *window = self.view.window;
    if (!window) return;
    if ((window.styleMask & NSWindowStyleMaskFullScreen) != 0) return;

    NSEventModifierFlags activeFlags = NSEvent.modifierFlags;
    BOOL modifierHeld = self.hideTriggeredOnStart
        || ((activeFlags & self.hideModifierMask) == self.hideModifierMask);
    if (!modifierHeld) return;

    CGFloat dx = screenPoint.x - self.startScreenPoint.x;
    CGFloat dy = screenPoint.y - self.startScreenPoint.y;
    if (hypot(dx, dy) < 20.0) return;

    self.savedAlpha = window.alphaValue > 0.0 ? window.alphaValue : 1.0;
    window.ignoresMouseEvents = YES;
    window.alphaValue = 0.12;
    [window orderBack:nil];
    self.windowHidden = YES;
}

- (void)draggingSession:(NSDraggingSession *)session
             endedAtPoint:(NSPoint)screenPoint
                operation:(NSDragOperation)operation {
    NSView *view = self.view;
    BOOL wasHidden = self.windowHidden;
    CGFloat savedAlpha = self.savedAlpha > 0.0 ? self.savedAlpha : 1.0;
    self.view = nil;
    self.windowHidden = NO;
    self.hideModifierMask = 0;
    self.hideTriggeredOnStart = NO;

    NSWindow *window = view.window;
    if (wasHidden && window) {
        window.ignoresMouseEvents = NO;
        window.alphaValue = savedAlpha;
        if (operation == NSDragOperationNone) {
            [window orderFront:nil];
        }
    }

    // AppKit can consume the button release in its drag loop. Return it to the
    // winit view if it did not receive one, so the next click starts normally.
    dispatch_async(dispatch_get_main_queue(), ^{
        NSWindow *w = view.window;
        if (!w || mouse_up_seen || mouse_down) return;
        NSEvent *release = [NSEvent mouseEventWithType:NSEventTypeLeftMouseUp
            location:[w convertPointFromScreen:screenPoint]
            modifierFlags:NSEvent.modifierFlags timestamp:NSProcessInfo.processInfo.systemUptime
            windowNumber:w.windowNumber context:nil eventNumber:0 clickCount:1 pressure:0.0];
        if (release) [view mouseUp:release];
    });
}
@end

static VeloCommandDragSource *drag_source;

void velocommand_disarm_file_drag(void) {
    armed_view = nil;
    armed_urls = nil;
}

bool velocommand_take_external_drag_start(void) {
    BOOL started = external_drag_started;
    external_drag_started = NO;
    return started;
}

// Let AppKit take over at the first drag event over another window or outside
// our content bounds. In-app gestures keep their original mouse-up event.
static BOOL start_if_dragging_outside(NSEvent *event) {
    NSView *view = armed_view;
    NSWindow *window = view.window;
    if (!window || event.window != window || drag_source.view
        || !mouse_down || !(NSEvent.pressedMouseButtons & 1)) return NO;

    NSPoint origin = [view convertPoint:event.locationInWindow fromView:nil];
    NSPoint screenPoint = [window convertPointToScreen:event.locationInWindow];
    NSInteger windowAtPoint = [NSWindow windowNumberAtPoint:screenPoint belowWindowWithWindowNumber:0];
    BOOL outside = !NSPointInRect(origin, view.bounds)
        || (windowAtPoint > 0 && windowAtPoint != window.windowNumber);
    NSEventModifierFlags flags = mouse_down.modifierFlags | event.modifierFlags;
    BOOL hideRequested = armed_hide_mask != 0 && (flags & armed_hide_mask) == armed_hide_mask
        && !(window.styleMask & NSWindowStyleMaskFullScreen)
        && !(armed_reserve_shift && armed_hide_mask == NSEventModifierFlagShift);
    if (!outside && !hideRequested) return NO;

    NSMutableArray<NSDraggingItem *> *items = [NSMutableArray arrayWithCapacity:armed_urls.count];
    NSRect frame = NSMakeRect(origin.x - 16.0, origin.y - 16.0, 32.0, 32.0);
    for (NSURL *url in armed_urls) {
        NSDraggingItem *item = [[NSDraggingItem alloc] initWithPasteboardWriter:url];
        NSImage *icon = items.count == 0 && url.path ? [NSWorkspace.sharedWorkspace iconForFile:url.path] : nil;
        [item setDraggingFrame:frame contents:icon];
        [items addObject:item];
    }

    drag_source.view = view;
    drag_source.hideModifierMask = armed_hide_mask;
    drag_source.hideTriggeredOnStart = armed_hide_mask != 0 && (flags & armed_hide_mask) == armed_hide_mask;
    drag_source.windowHidden = NO;
    drag_source.savedAlpha = window.alphaValue > 0.0 ? window.alphaValue : 1.0;
    NSDraggingSession *session = [view beginDraggingSessionWithItems:items event:event source:drag_source];
    if (!session) {
        drag_source.view = nil;
        drag_source.hideModifierMask = 0;
        drag_source.hideTriggeredOnStart = NO;
        return NO;
    }

    external_drag_started = YES;
    mouse_down = nil;
    last_mouse_dragged = nil;
    velocommand_disarm_file_drag();
    session.draggingFormation = NSDraggingFormationStack;
    session.animatesToStartingPositionsOnCancelOrFail = YES;
    return YES;
}

void velocommand_install_drag_monitor(void) {
    if (drag_source) return;
    drag_source = [[VeloCommandDragSource alloc] init];
    [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskLeftMouseDown
            | NSEventMaskLeftMouseDragged | NSEventMaskLeftMouseUp
        handler:^NSEvent *(NSEvent *event) {
            switch (event.type) {
                case NSEventTypeLeftMouseDown:
                    velocommand_disarm_file_drag();
                    mouse_down = event;
                    last_mouse_dragged = nil;
                    mouse_up_seen = NO;
                    break;
                case NSEventTypeLeftMouseDragged:
                    if (mouse_down) last_mouse_dragged = event;
                    if (armed_view && start_if_dragging_outside(event)) return nil;
                    break;
                case NSEventTypeLeftMouseUp:
                    velocommand_disarm_file_drag();
                    mouse_down = nil;
                    last_mouse_dragged = nil;
                    if (event.window == drag_source.view.window) mouse_up_seen = YES;
                    break;
                default:
                    break;
            }
            return event;
        }];
}

void velocommand_arm_file_drag(
    const void *view_ptr,
    const char *const *paths,
    size_t count,
    uint64_t hide_modifier_mask,
    bool reserve_shift
) {
    NSView *view = (__bridge NSView *)view_ptr;
    if (!view.window || mouse_down.window != view.window || drag_source.view || count == 0) return;

    NSMutableArray<NSURL *> *urls = [NSMutableArray arrayWithCapacity:count];
    for (size_t i = 0; i < count; i++) {
        NSURL *url = [NSURL fileURLWithFileSystemRepresentation:paths[i]
            isDirectory:NO relativeToURL:nil];
        if (!url) return;
        [urls addObject:url];
    }
    armed_view = view;
    armed_urls = urls;
    armed_hide_mask = (NSEventModifierFlags)hide_modifier_mask;
    armed_reserve_shift = reserve_shift;
    // The threshold-crossing mouse movement may already have left the window.
    if (last_mouse_dragged) start_if_dragging_outside(last_mouse_dragged);
}
