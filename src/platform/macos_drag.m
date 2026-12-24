#import <AppKit/AppKit.h>
#import <math.h>
#import <objc/runtime.h>

static NSEvent *mouse_down;
static BOOL mouse_up_seen;

extern void velocommand_on_file_drag_ended(int outcome);

@interface VeloCommandDragSource : NSObject <NSDraggingSource>
@property(nonatomic, weak) NSView *view;
@property(nonatomic, assign) NSRect paneDropFrame;
@property(nonatomic, assign) NSDragOperation preparedPaneOperation;
@property(nonatomic, assign) NSDragOperation acceptedPaneOperation;
@property(nonatomic, assign) NSEventModifierFlags hideModifierMask;
@property(nonatomic, assign) BOOL hideTriggeredOnStart;
@property(nonatomic, assign) BOOL windowHidden;
@property(nonatomic, assign) CGFloat savedAlpha;
@property(nonatomic, assign) NSPoint startScreenPoint;
@end

static VeloCommandDragSource *drag_source;

typedef NSDragOperation (*DragOperationMethod)(NSWindow *, SEL, id<NSDraggingInfo>);
typedef BOOL (*AcceptDragMethod)(NSWindow *, SEL, id<NSDraggingInfo>);
static DragOperationMethod original_dragging_entered;
static DragOperationMethod original_dragging_updated;
static AcceptDragMethod original_prepare_drop;
static AcceptDragMethod original_perform_drop;

static BOOL is_own_drag(NSWindow *window, id<NSDraggingInfo> sender) {
    return window == drag_source.view.window && sender.draggingSource == drag_source;
}

static NSDragOperation pane_operation(id<NSDraggingInfo> sender) {
    if (drag_source.windowHidden || !NSPointInRect(sender.draggingLocation, drag_source.paneDropFrame)) {
        return NSDragOperationNone;
    }
    return (NSEvent.modifierFlags & NSEventModifierFlagShift) ? NSDragOperationMove : NSDragOperationCopy;
}

static NSDragOperation dragging_entered(NSWindow *window, SEL cmd, id<NSDraggingInfo> sender) {
    return is_own_drag(window, sender) ? pane_operation(sender)
        : original_dragging_entered(window, cmd, sender);
}

static NSDragOperation dragging_updated(NSWindow *window, SEL cmd, id<NSDraggingInfo> sender) {
    return is_own_drag(window, sender) ? pane_operation(sender)
        : original_dragging_updated(window, cmd, sender);
}

static BOOL prepare_drop(NSWindow *window, SEL cmd, id<NSDraggingInfo> sender) {
    if (!is_own_drag(window, sender)) return original_prepare_drop(window, cmd, sender);
    drag_source.preparedPaneOperation = pane_operation(sender);
    return drag_source.preparedPaneOperation != NSDragOperationNone;
}

static BOOL perform_drop(NSWindow *window, SEL cmd, id<NSDraggingInfo> sender) {
    if (!is_own_drag(window, sender)) return original_perform_drop(window, cmd, sender);
    if (drag_source.preparedPaneOperation == NSDragOperationNone
        || pane_operation(sender) == NSDragOperationNone) return NO;
    drag_source.acceptedPaneOperation = drag_source.preparedPaneOperation;
    return YES;
}

// The native window already receives drag-and-drop for Winit. Handle our own
// source here, and forward all other drags to the original AppKit methods.
static BOOL install_pane_drop_methods(NSWindow *window) {
    static Class installed_class;
    Class cls = object_getClass(window);
    if (installed_class == cls) return YES;
    if (installed_class) return NO;

    const SEL selectors[] = { @selector(draggingEntered:), @selector(draggingUpdated:),
        @selector(prepareForDragOperation:), @selector(performDragOperation:) };
    const IMP replacements[] = { (IMP)dragging_entered, (IMP)dragging_updated,
        (IMP)prepare_drop, (IMP)perform_drop };
    Method methods[4];
    for (size_t i = 0; i < 4; i++) {
        methods[i] = class_getInstanceMethod(cls, selectors[i]);
        if (!methods[i]) return NO;
    }
    original_dragging_entered = (DragOperationMethod)method_getImplementation(methods[0]);
    original_dragging_updated = (DragOperationMethod)method_getImplementation(methods[1]);
    original_prepare_drop = (AcceptDragMethod)method_getImplementation(methods[2]);
    original_perform_drop = (AcceptDragMethod)method_getImplementation(methods[3]);
    for (size_t i = 0; i < 4; i++) {
        class_replaceMethod(cls, selectors[i], replacements[i], method_getTypeEncoding(methods[i]));
    }
    installed_class = cls;
    return YES;
}

@implementation VeloCommandDragSource
- (NSDragOperation)draggingSession:(NSDraggingSession *)session
    sourceOperationMaskForDraggingContext:(NSDraggingContext)context {
    if (context == NSDraggingContextOutsideApplication) return NSDragOperationCopy;
    return NSIsEmptyRect(self.paneDropFrame) ? NSDragOperationNone
        : NSDragOperationCopy | NSDragOperationMove;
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
    // A Shift-only drag within the window belongs to the pane move gesture.
    if (!NSIsEmptyRect(self.paneDropFrame) && self.hideModifierMask == NSEventModifierFlagShift
        && NSPointInRect(screenPoint, window.frame)) return;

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
    NSDragOperation paneOperation = self.acceptedPaneOperation;
    [self unregister_pane_drop];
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
    int outcome = 0;
    if (paneOperation == NSDragOperationCopy) outcome = 1;
    if (paneOperation == NSDragOperationMove) outcome = 2;
    velocommand_on_file_drag_ended(outcome);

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
- (void)unregister_pane_drop {
    if (!NSIsEmptyRect(self.paneDropFrame)) {
        NSWindow *window = self.view.window;
        [window unregisterDraggedTypes];
        // Restore the drag types Winit registers for drops from other apps.
        [window registerForDraggedTypes:@[NSFilenamesPboardType]];
    }
    self.paneDropFrame = NSZeroRect;
    self.preparedPaneOperation = NSDragOperationNone;
    self.acceptedPaneOperation = NSDragOperationNone;
}
@end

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

bool velocommand_begin_file_drag(
    const void *view_ptr,
    const char *const *paths,
    size_t count,
    uint64_t hide_modifier_mask,
    const double *destination_rect
) {
    NSView *view = (__bridge NSView *)view_ptr;
    NSEvent *event = mouse_down;
    if (!view.window || event.window != view.window || !(NSEvent.pressedMouseButtons & 1)
        || drag_source.view || count == 0) return false;

    NSMutableArray<NSDraggingItem *> *items = [NSMutableArray arrayWithCapacity:count];
    NSPoint origin = [view convertPoint:event.locationInWindow fromView:nil];
    NSRect frame = NSMakeRect(origin.x - 16.0, origin.y - 16.0, 32.0, 32.0);
    for (size_t i = 0; i < count; i++) {
        NSURL *url = [NSURL fileURLWithFileSystemRepresentation:paths[i]
            isDirectory:NO relativeToURL:nil];
        if (!url) return false;
        NSDraggingItem *item = [[NSDraggingItem alloc] initWithPasteboardWriter:url];
        NSImage *icon = i == 0 && url.path ? [NSWorkspace.sharedWorkspace iconForFile:url.path] : nil;
        [item setDraggingFrame:frame contents:icon];
        [items addObject:item];
    }

    NSEventModifierFlags mask = (NSEventModifierFlags)hide_modifier_mask;
    NSEventModifierFlags startFlags = event.modifierFlags | NSEvent.modifierFlags;
    mouse_down = nil;
    drag_source.view = view;
    drag_source.hideModifierMask = mask;
    drag_source.hideTriggeredOnStart = (mask != 0) && ((startFlags & mask) == mask);
    drag_source.windowHidden = NO;
    drag_source.savedAlpha = view.window.alphaValue > 0.0 ? view.window.alphaValue : 1.0;
    if (destination_rect && install_pane_drop_methods(view.window)) {
        NSRect backing = NSMakeRect(destination_rect[0], destination_rect[1],
            destination_rect[2], destination_rect[3]);
        // Winit's content view, like egui, puts its origin in the upper-left corner.
        NSRect targetFrame = NSIntersectionRect(view.bounds, [view convertRectFromBacking:backing]);
        if (!NSIsEmptyRect(targetFrame)) {
            drag_source.paneDropFrame = [view convertRect:targetFrame toView:nil];
            [view.window registerForDraggedTypes:@[NSFilenamesPboardType, NSPasteboardTypeFileURL]];
        }
    }
    NSDraggingSession *session = [view beginDraggingSessionWithItems:items event:event source:drag_source];
    if (session) {
        session.draggingFormation = NSDraggingFormationStack;
        session.animatesToStartingPositionsOnCancelOrFail = YES;
    } else {
        [drag_source unregister_pane_drop];
        drag_source.view = nil;
        drag_source.hideModifierMask = 0;
        drag_source.hideTriggeredOnStart = NO;
    }
    return session != nil;
}
