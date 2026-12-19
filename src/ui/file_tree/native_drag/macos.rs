use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use objc2::{
    AnyThread, MainThreadOnly, define_class, msg_send, rc::Retained, runtime::ProtocolObject,
};
use objc2_app_kit::{
    NSApplication, NSDragOperation, NSDraggingContext, NSDraggingItem, NSDraggingSession,
    NSDraggingSource, NSEvent, NSEventType, NSView, NSWorkspace,
};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSObject, NSObjectProtocol, NSRect, NSSize, NSURL,
};
use raw_window_handle::AppKitWindowHandle;

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "HittyFileDragSource"]
    #[thread_kind = MainThreadOnly]
    struct FileDragSource;

    unsafe impl NSObjectProtocol for FileDragSource {}
    unsafe impl NSDraggingSource for FileDragSource {
        #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
        fn operations(&self, _: &NSDraggingSession, _: NSDraggingContext) -> NSDragOperation {
            NSDragOperation::Copy
        }
    }
);

pub(super) fn start(handle: AppKitWindowHandle, paths: &[PathBuf]) -> Result<()> {
    let mtm = MainThreadMarker::new().context("drag outside AppKit main thread")?;
    let event = NSApplication::sharedApplication(mtm)
        .currentEvent()
        .context("missing drag event")?;
    ensure!(
        event.r#type() == NSEventType::LeftMouseDragged,
        "expected a left drag"
    );
    // GPUI lends its live content view for the duration of this callback.
    let view = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
    ensure!(
        view.window()
            .is_some_and(|window| window.windowNumber() == event.windowNumber()),
        "drag event belongs to another window"
    );
    let mut point = view.convertPoint_fromView(event.locationInWindow(), None);
    point.x -= 16.;
    point.y -= 16.;
    let workspace = NSWorkspace::sharedWorkspace();
    let mut items = Vec::with_capacity(paths.len());
    for path in paths {
        let url = NSURL::from_file_path(path).context("invalid file URL")?;
        let icon = workspace.iconForFile(&*url.path().context("missing URL path")?);
        let item = NSDraggingItem::initWithPasteboardWriter(
            NSDraggingItem::alloc(),
            ProtocolObject::from_ref(&*url),
        );
        // AppKit accepts an NSImage as the item's visual contents.
        unsafe {
            item.setDraggingFrame_contents(NSRect::new(point, NSSize::new(32., 32.)), Some(&icon))
        };
        items.push(item);
        point.x += 3.;
        point.y += 3.;
    }
    // AppKit may consult the source after the mouse callback returns.
    thread_local! {
        static SOURCE: Retained<FileDragSource> = unsafe {
            msg_send![FileDragSource::alloc(MainThreadMarker::new().unwrap()), init]
        };
    }
    SOURCE.with(|source| {
        view.beginDraggingSessionWithItems_event_source(
            &NSArray::from_retained_slice(&items),
            &event,
            ProtocolObject::from_ref(&**source),
        );
    });
    // AppKit owns the button release now. End GPUI's synthetic drag timer
    // on the originating view, or it keeps replaying this motion at 60 Hz.
    // Do this inside the drag callback and never post to the system queue.
    if let Some(release) = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::LeftMouseUp,
        event.locationInWindow(),
        event.modifierFlags(),
        event.timestamp(),
        event.windowNumber(),
        None,
        event.eventNumber(),
        1,
        0.,
    ) {
        view.mouseUp(&release);
    }
    Ok(())
}
