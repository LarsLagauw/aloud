//! The text selected in whatever app is in front.

use std::ffi::c_void;
use std::ptr::null;
use std::thread::sleep;
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSPasteboard, NSPasteboardItem, NSPasteboardTypeString, NSPasteboardWriting};
use objc2_core_foundation::{CFBoolean, CFDictionary, CFRetained, CFString, CFType};
use objc2_foundation::NSArray;

type Ref = *const c_void;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrustedWithOptions(options: Option<&CFDictionary>) -> bool;
    fn AXUIElementCreateSystemWide() -> Ref;
    fn AXUIElementSetMessagingTimeout(element: Ref, seconds: f32) -> i32;
    fn AXUIElementCopyAttributeValue(element: Ref, attribute: &CFString, value: *mut Ref) -> i32;
    fn CGEventSourceCreate(state: i32) -> Ref;
    fn CGEventCreateKeyboardEvent(source: Ref, key: u16, down: bool) -> Ref;
    fn CGEventSetFlags(event: Ref, flags: u64);
    fn CGEventPost(tap: u32, event: Ref);
    fn CFRelease(object: Ref);
}

/// Whether macOS lets this app see selections. `ask` shows its own dialog, with
/// the button that opens the right settings page.
pub fn allowed(ask: bool) -> bool {
    let key = CFString::from_static_str("AXTrustedCheckOptionPrompt");
    let options = CFDictionary::from_slices(&[&*key], &[CFBoolean::new(ask)]);
    unsafe { AXIsProcessTrustedWithOptions(Some(options.as_opaque())) }
}

/// Takes up to about a second, so not for the main thread.
pub fn read() -> Option<String> {
    let text = from_accessibility().or_else(from_copying)?;
    (!text.trim().is_empty()).then_some(text)
}

/// Most Mac apps simply tell.
fn from_accessibility() -> Option<String> {
    unsafe fn attribute(element: Ref, name: &'static str) -> Option<CFRetained<CFType>> {
        let mut value = null();
        let name = CFString::from_static_str(name);
        // Safety: `element` is alive, and the value comes back owned by us.
        unsafe {
            let status = AXUIElementCopyAttributeValue(element, &name, &mut value);
            let value = std::ptr::NonNull::new(value.cast_mut().cast::<CFType>())?;
            (status == 0).then(|| CFRetained::from_raw(value))
        }
    }
    unsafe {
        let system = AXUIElementCreateSystemWide();
        AXUIElementSetMessagingTimeout(system, 0.3);
        let focused = attribute(system, "AXFocusedUIElement");
        CFRelease(system);
        let text = attribute(CFRetained::as_ptr(&focused?).as_ptr() as Ref, "AXSelectedText")?;
        let text = text.downcast_ref::<CFString>()?.to_string();
        (!text.trim().is_empty()).then_some(text)
    }
}

/// Browsers and many others don't, so this copies, reads the clipboard, and puts
/// back everything that was on it.
fn from_copying() -> Option<String> {
    const C_KEY: u16 = 8;
    const COMMAND: u64 = 1 << 20;
    let board = NSPasteboard::generalPasteboard();
    let before: Vec<Retained<NSPasteboardItem>> = board
        .pasteboardItems()
        .iter()
        .flat_map(|items| items.to_vec())
        .map(|item| {
            let copy = NSPasteboardItem::new();
            for kind in item.types() {
                if let Some(data) = item.dataForType(&kind) {
                    copy.setData_forType(&data, &kind);
                }
            }
            copy
        })
        .collect();
    let count = board.changeCount();

    unsafe {
        // A private source: keys still held from the shortcut don't mix in.
        let source = CGEventSourceCreate(-1);
        for down in [true, false] {
            let event = CGEventCreateKeyboardEvent(source, C_KEY, down);
            CGEventSetFlags(event, COMMAND);
            CGEventPost(0, event);
            CFRelease(event);
        }
        if !source.is_null() {
            CFRelease(source);
        }
    }
    let start = Instant::now();
    while board.changeCount() == count {
        if start.elapsed() > Duration::from_millis(500) {
            return None;
        }
        sleep(Duration::from_millis(10));
    }
    sleep(Duration::from_millis(30));
    let text = clipboard();
    board.clearContents();
    if !before.is_empty() {
        let items: Vec<&ProtocolObject<dyn NSPasteboardWriting>> =
            before.iter().map(|item| ProtocolObject::from_ref(&**item)).collect();
        board.writeObjects(&NSArray::from_slice(&items));
    }
    text
}

pub fn clipboard() -> Option<String> {
    let text = NSPasteboard::generalPasteboard().stringForType(unsafe { NSPasteboardTypeString })?;
    Some(text.to_string())
}
