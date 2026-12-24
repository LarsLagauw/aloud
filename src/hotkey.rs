//! One system-wide shortcut. This old Carbon call is still the only way that
//! needs no permission and keeps the keys from reaching the app in front.

use std::ffi::c_void;
use std::ptr::{null, null_mut};

use objc2_app_kit::NSEventModifierFlags;

type Handler = extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> i32;

#[repr(C)]
struct EventType {
    class: u32,
    kind: u32,
}

#[repr(C)]
struct HotKeyId {
    signature: u32,
    id: u32,
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetApplicationEventTarget() -> *mut c_void;
    fn InstallEventHandler(target: *mut c_void, handler: Handler, count: usize, types: *const EventType, data: *mut c_void, out: *mut *mut c_void) -> i32;
    fn RegisterEventHotKey(key: u32, modifiers: u32, id: HotKeyId, target: *mut c_void, options: u32, out: *mut *mut c_void) -> i32;
    fn UnregisterEventHotKey(key: *mut c_void) -> i32;
    fn TISCopyCurrentKeyboardLayoutInputSource() -> *const c_void;
    fn TISGetInputSourceProperty(source: *const c_void, key: *const c_void) -> *const c_void;
    static kTISPropertyUnicodeKeyLayoutData: *const c_void;
    fn UCKeyTranslate(layout: *const c_void, key: u16, action: u16, modifiers: u32, keyboard: u32, options: u32, dead: *mut u32, max: usize, length: *mut usize, out: *mut u16) -> i32;
    fn LMGetKbdType() -> u8;
    fn CFDataGetBytePtr(data: *const c_void) -> *const c_void;
    fn CFRelease(object: *const c_void);
}

/// A key and what is held with it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Shortcut {
    pub key: u16,
    pub control: bool,
    pub option: bool,
    pub shift: bool,
    pub command: bool,
}

impl Shortcut {
    /// Control, Option, Command and the key that types a semicolon, wherever
    /// that is on this keyboard.
    pub fn standard() -> Self {
        let key = (0..50).find(|&key| typed(key).as_deref() == Some(";")).unwrap_or(41);
        Self { key, control: true, option: true, shift: false, command: true }
    }

    pub fn from_event(key: u16, flags: NSEventModifierFlags) -> Self {
        Self {
            key,
            control: flags.contains(NSEventModifierFlags::Control),
            option: flags.contains(NSEventModifierFlags::Option),
            shift: flags.contains(NSEventModifierFlags::Shift),
            command: flags.contains(NSEventModifierFlags::Command),
        }
    }

    /// A lone letter or Shift with one would make that letter impossible to type.
    pub fn is_usable(&self) -> bool {
        self.control || self.option || self.command || function_key(self.key).is_some()
    }

    /// For settings: the key and the held keys as two numbers in one.
    pub fn to_number(self) -> i64 {
        self.key as i64 | (self.carbon_modifiers() as i64) << 16
    }

    pub fn from_number(number: i64) -> Self {
        let held = (number >> 16) as u32;
        Self {
            key: number as u16,
            command: held & 0x100 != 0,
            shift: held & 0x200 != 0,
            option: held & 0x800 != 0,
            control: held & 0x1000 != 0,
        }
    }

    fn carbon_modifiers(self) -> u32 {
        (self.command as u32) << 8 | (self.shift as u32) << 9 | (self.option as u32) << 11 | (self.control as u32) << 12
    }
}

impl std::fmt::Display for Shortcut {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        for (held, sign) in [(self.control, "⌃"), (self.option, "⌥"), (self.shift, "⇧"), (self.command, "⌘")] {
            if held {
                f.write_str(sign)?;
            }
        }
        let named = match self.key {
            49 => Some("Space"),
            36 => Some("↩"),
            48 => Some("⇥"),
            51 => Some("⌫"),
            53 => Some("⎋"),
            123 => Some("←"),
            124 => Some("→"),
            125 => Some("↓"),
            126 => Some("↑"),
            key => function_key(key),
        };
        match named {
            Some(name) => f.write_str(name),
            None => f.write_str(&typed(self.key).unwrap_or_else(|| "?".into()).to_uppercase()),
        }
    }
}

fn function_key(key: u16) -> Option<&'static str> {
    Some(match key {
        122 => "F1", 120 => "F2", 99 => "F3", 118 => "F4", 96 => "F5", 97 => "F6", 98 => "F7", 100 => "F8",
        101 => "F9", 109 => "F10", 103 => "F11", 111 => "F12", 105 => "F13", 107 => "F14", 113 => "F15",
        106 => "F16", 64 => "F17", 79 => "F18", 80 => "F19",
        _ => return None,
    })
}

/// What a key types on the current keyboard layout.
fn typed(key: u16) -> Option<String> {
    unsafe {
        let source = TISCopyCurrentKeyboardLayoutInputSource();
        if source.is_null() {
            return None;
        }
        let data = TISGetInputSourceProperty(source, kTISPropertyUnicodeKeyLayoutData);
        let mut text = [0u16; 4];
        let (mut dead, mut length) = (0, 0);
        let status = if data.is_null() {
            -1
        } else {
            UCKeyTranslate(CFDataGetBytePtr(data), key, 3, 0, LMGetKbdType() as u32, 1, &mut dead, 4, &mut length, text.as_mut_ptr())
        };
        CFRelease(source);
        let text = String::from_utf16_lossy(&text[..length]);
        (status == 0 && !text.trim().is_empty()).then_some(text)
    }
}

/// Registered for as long as it lives.
pub struct Hotkey(*mut c_void);

impl Hotkey {
    /// Fails when another app already has this shortcut.
    pub fn register(shortcut: Shortcut) -> Option<Self> {
        let mut key = null_mut();
        let id = HotKeyId { signature: u32::from_be_bytes(*b"ALUD"), id: 1 };
        let status = unsafe {
            RegisterEventHotKey(shortcut.key as u32, shortcut.carbon_modifiers(), id, GetApplicationEventTarget(), 0, &mut key)
        };
        (status == 0).then_some(Self(key))
    }

    /// `pressed` is called on the main thread for every press. Once is enough.
    pub fn listen(pressed: fn()) {
        extern "C" fn handler(_: *mut c_void, _: *mut c_void, data: *mut c_void) -> i32 {
            // Safety: `data` is the function pointer handed over just below.
            let pressed: fn() = unsafe { std::mem::transmute(data) };
            pressed();
            0
        }
        let kind = EventType { class: u32::from_be_bytes(*b"keyb"), kind: 5 };
        unsafe { InstallEventHandler(GetApplicationEventTarget(), handler, 1, &kind, pressed as *mut c_void, null::<*mut c_void>().cast_mut()) };
    }
}

impl Drop for Hotkey {
    fn drop(&mut self) {
        unsafe { UnregisterEventHotKey(self.0) };
    }
}
