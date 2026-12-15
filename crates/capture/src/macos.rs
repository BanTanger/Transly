//! macOS [`Platform`]: CoreGraphics capture and display geometry, AX focused
//! selection, NSPasteboard clipboard and Carbon global hotkeys.
//!
//! Every `unsafe` FFI call is confined to this module. The crate root is
//! `#![deny(unsafe_code)]`; this module opts back in because it is the one
//! place that talks to the operating system, and every call is behind the
//! [`Platform`] trait.

#![allow(unsafe_code)]
#![cfg(target_os = "macos")]
// The Carbon/CoreGraphics constant names intentionally mirror the OS symbols.
#![allow(non_upper_case_globals, non_snake_case)]

use std::collections::BTreeMap;
use std::ffi::{c_char, c_void, CStr};
use std::os::raw::{c_double, c_int};
use std::sync::Mutex;

use transly_core::Accelerator;

use crate::audio::{AudioCaptureError, AudioDevice, AudioPlatform, AudioSource, AudioStream};
use crate::clipboard::{ClipboardPlatform, ClipboardSnapshot};
use crate::geometry::{Display, DisplayId, DisplayLayout, Rect, Region};
use crate::permissions::{Capability, PermissionPlatform, PermissionStatus};
use crate::screenshot::{CapturedFrame, OverlayId, OverlayWindow, Screenshot};
use crate::selection::{ControlInfo, ControlKind};
use crate::shortcuts::keymap::parse_accelerator;
use crate::shortcuts::{RegisteredHotkeys, ShortcutAction, ShortcutPlatform};
use crate::{CaptureError, Platform};

type CGDirectDisplayID = u32;
type CGDisplayModeRef = *mut c_void;
type CGImageRef = *mut c_void;
type CGImageDestinationRef = *mut c_void;
type CFMutableDataRef = *mut c_void;
type CGEventRef = *mut c_void;
type CFTypeRef = *const c_void;
type CFStringRef = *const c_void;
type CFDictionaryRef = *const c_void;
type AXUIElementRef = *mut c_void;
type EventHotKeyRef = *mut c_void;

const kCFStringEncodingUTF8: u32 = 0x0800_0100;
const kCGHIDEventTap: u32 = 0;
const kCGEventSourceStateHIDSystemState: i32 = 1;
const kCGEventFlagMaskCommand: u64 = 1 << 20;
const kVK_ANSI_C: u16 = 0x08;

#[repr(C)]
#[derive(Clone, Copy)]
struct CGPoint {
    x: c_double,
    y: c_double,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGSize {
    width: c_double,
    height: c_double,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

// CGDisplayPixelsWide can return the logical bounds width even on Retina.
fn display_scale(id: CGDirectDisplayID) -> Option<f64> {
    let mode = unsafe { CGDisplayCopyDisplayMode(id) };
    if mode.is_null() {
        return None;
    }
    let points = unsafe { CGDisplayModeGetWidth(mode) };
    let pixels = unsafe { CGDisplayModeGetPixelWidth(mode) };
    unsafe { CGDisplayModeRelease(mode) };
    (points > 0 && pixels > 0).then(|| pixels as f64 / points as f64)
}

// CGDisplayCreateImageForRect applies the display origin itself.
fn capture_rect(pixels: Rect, scale: f64) -> CGRect {
    CGRect {
        origin: CGPoint {
            x: pixels.x as f64 / scale,
            y: pixels.y as f64 / scale,
        },
        size: CGSize {
            width: pixels.width as f64 / scale,
            height: pixels.height as f64 / scale,
        },
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct EventHotKeyID {
    signature: u32,
    id: u32,
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGGetActiveDisplayList(max: u32, displays: *mut CGDirectDisplayID, count: *mut u32) -> c_int;
    fn CGDisplayBounds(display: CGDirectDisplayID) -> CGRect;
    fn CGDisplayCopyDisplayMode(display: CGDirectDisplayID) -> CGDisplayModeRef;
    fn CGDisplayModeGetWidth(mode: CGDisplayModeRef) -> usize;
    fn CGDisplayModeGetPixelWidth(mode: CGDisplayModeRef) -> usize;
    fn CGDisplayModeRelease(mode: CGDisplayModeRef);
    fn CGDisplayIsMain(display: CGDirectDisplayID) -> c_int;
    fn CGDisplayCreateImageForRect(display: CGDirectDisplayID, rect: CGRect) -> CGImageRef;
    fn CGImageGetWidth(image: CGImageRef) -> usize;
    fn CGImageGetHeight(image: CGImageRef) -> usize;
    fn CGImageRelease(image: CGImageRef);
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
    fn CGPreflightListenEventAccess() -> bool;
    fn CGRequestListenEventAccess() -> bool;
    fn CGEventSourceCreate(state_id: c_int) -> *mut c_void;
    fn CGEventCreateKeyboardEvent(
        source: *mut c_void,
        virtual_key: u16,
        key_down: bool,
    ) -> CGEventRef;
    fn CGEventSetFlags(event: CGEventRef, flags: u64);
    fn CGEventPost(tap: u32, event: CGEventRef);
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(cf: CFTypeRef);
    fn CFStringCreateWithCString(
        allocator: *const c_void,
        c_str: *const c_char,
        encoding: u32,
    ) -> CFStringRef;
    fn CFStringGetCStringPtr(string: CFStringRef, encoding: u32) -> *const c_char;
    fn CFStringGetLength(string: CFStringRef) -> isize;
    fn CFStringGetCString(
        string: CFStringRef,
        buffer: *mut c_char,
        buffer_size: isize,
        encoding: u32,
    ) -> bool;
    fn CFDictionaryCreate(
        allocator: *const c_void,
        keys: *const *const c_void,
        values: *const *const c_void,
        num_values: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> CFDictionaryRef;
    static kCFTypeDictionaryKeyCallBacks: *const c_void;
    static kCFTypeDictionaryValueCallBacks: *const c_void;
    fn CFDataCreateMutable(allocator: *const c_void, capacity: isize) -> CFMutableDataRef;
    fn CFDataGetLength(data: CFMutableDataRef) -> isize;
    fn CFDataGetBytePtr(data: CFMutableDataRef) -> *const u8;
}

#[link(name = "ImageIO", kind = "framework")]
extern "C" {
    fn CGImageDestinationCreateWithData(
        data: CFMutableDataRef,
        type_identifier: CFStringRef,
        count: usize,
        options: CFDictionaryRef,
    ) -> CGImageDestinationRef;
    fn CGImageDestinationAddImage(
        destination: CGImageDestinationRef,
        image: CGImageRef,
        properties: CFDictionaryRef,
    );
    fn CGImageDestinationFinalize(destination: CGImageDestinationRef) -> bool;
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXUIElementCreateSystemWide() -> AXUIElementRef;
    fn AXUIElementCopyAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: *mut CFTypeRef,
    ) -> c_int;
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> bool;
}

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn RegisterEventHotKey(
        key_code: u32,
        modifiers: u32,
        hot_key_id: EventHotKeyID,
        target: *mut c_void,
        options: u32,
        out_ref: *mut EventHotKeyRef,
    ) -> c_int;
    fn UnregisterEventHotKey(hot_key: EventHotKeyRef) -> c_int;
}

#[link(name = "objc", kind = "dylib")]
extern "C" {
    fn objc_msgSend();
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    fn objc_retain(obj: *mut c_void) -> *mut c_void;
}

// `dlopen` lives in libSystem, which is always linked. It is used to load the
// AVFoundation and ScreenCaptureKit frameworks on demand; both ship in the dyld
// shared cache, so a plain `-framework` link with no referenced symbol is
// dead-stripped and `objc_getClass` would never find their classes.
#[link(name = "System", kind = "dylib")]
extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
}

/// Load one system framework so [`objc_getClass`] finds its classes. Loading is
/// idempotent and the handle is intentionally leaked (the framework stays
/// loaded for the process lifetime, which is the point). Both frameworks are
/// present on the macOS 13+ baseline.
pub(crate) fn ensure_framework(name: &str) {
    let path = std::ffi::CString::new(format!(
        "/System/Library/Frameworks/{name}.framework/{name}"
    ))
    .expect("static framework name");
    unsafe {
        // RTLD_LAZY = 0x1.
        dlopen(path.as_ptr(), 0x1);
    }
}

type MsgSendId = unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void;
type MsgSendInt = unsafe extern "C" fn(*mut c_void, *mut c_void) -> isize;
type MsgSendStringForType =
    unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_void) -> *mut c_void;
type MsgSendSetString = unsafe extern "C" fn(
    *mut c_void,
    *mut c_void,
    *const c_void,
    *const c_void,
) -> bool;
type MsgSendUtf8 = unsafe extern "C" fn(*mut c_void, *mut c_void) -> *const c_char;

const HOTKEY_SIGNATURE: u32 = 0x5452_314c; // 'TR1L'

/// The production macOS platform. Screen capture uses the legacy CoreGraphics
/// snapshot path (`CGDisplayCreateImageForRect`); ScreenCaptureKit streaming is
/// a real-device upgrade that remains `NOT VERIFIED`.
pub struct MacosPlatform {
    hotkeys: Mutex<RegisteredHotkeys>,
}

impl MacosPlatform {
    pub fn new() -> Self {
        Self {
            hotkeys: Mutex::new(RegisteredHotkeys::default()),
        }
    }

    fn displays_vec(&self) -> Vec<Display> {
        let mut count: u32 = 0;
        // First call discovers the count; the second fills the buffer.
        if unsafe { CGGetActiveDisplayList(0, std::ptr::null_mut(), &mut count) } != 0 {
            return Vec::new();
        }
        let mut ids = vec![0u32; count as usize];
        let mut actual: u32 = 0;
        if unsafe { CGGetActiveDisplayList(count, ids.as_mut_ptr(), &mut actual) } != 0 {
            return Vec::new();
        }
        ids.truncate(actual as usize);
        ids.into_iter()
            .filter_map(|id| {
                let bounds = unsafe { CGDisplayBounds(id) };
                if bounds.size.width <= 0.0 || bounds.size.height <= 0.0 {
                    return None;
                }
                Some(Display {
                    id: DisplayId(id),
                    bounds: Rect::new(
                        bounds.origin.x.round() as i32,
                        bounds.origin.y.round() as i32,
                        bounds.size.width.round() as u32,
                        bounds.size.height.round() as u32,
                    ),
                    scale: display_scale(id)?,
                    primary: unsafe { CGDisplayIsMain(id) } != 0,
                })
            })
            .collect()
    }

    fn display(&self, id: DisplayId) -> Option<Display> {
        self.displays_vec().into_iter().find(|d| d.id == id)
    }

    /// Grab one region as a CGImage plus its pixel size. The caller owns the
    /// returned image and must release it.
    fn capture_image(
        &self,
        region: Region,
    ) -> Result<(CGImageRef, u32, u32), CaptureError> {
        let display = self.display(region.display_id).ok_or(CaptureError::Cancelled)?;
        let rect = capture_rect(region.rect, display.scale);
        let image = unsafe { CGDisplayCreateImageForRect(region.display_id.0, rect) };
        if image.is_null() {
            return Err(CaptureError::Internal);
        }
        let width = unsafe { CGImageGetWidth(image) };
        let height = unsafe { CGImageGetHeight(image) };
        if width == 0 || height == 0 {
            unsafe { CGImageRelease(image) };
            return Err(CaptureError::Internal);
        }
        Ok((image, width as u32, height as u32))
    }
}

impl Default for MacosPlatform {
    fn default() -> Self {
        Self::new()
    }
}

impl Platform for MacosPlatform {
    fn displays(&self) -> DisplayLayout {
        DisplayLayout::new(self.displays_vec())
    }

    fn overlays(&self) -> Vec<OverlayWindow> {
        // Real overlay exclusion for the T22 floating ball rests on
        // `content_protected`, not on this list: the Tauri window sets
        // `NSWindowSharingNone`, so CoreGraphics and ScreenCaptureKit already
        // blank it from any frame. This crate never holds a Tauri window handle,
        // so it cannot enumerate the ball's bounds; the plan-level `hide` list
        // stays for windows that are *not* content-protected (the quick-result
        // overlay hides itself before capture). NOT VERIFIED on a real device.
        Vec::new()
    }

    fn capture(&self, region: Region, _hide: &[OverlayId]) -> Result<Screenshot, CaptureError> {
        let (image, width, height) = self.capture_image(region)?;
        unsafe { CGImageRelease(image) };
        Ok(Screenshot {
            width,
            height,
            region,
        })
    }

    fn capture_png(
        &self,
        region: Region,
        _hide: &[OverlayId],
    ) -> Result<CapturedFrame, CaptureError> {
        // `hide` is the plan's overlay exclusion, but this platform owns no
        // app-window handles: `overlays()` is empty until T22/T33 deliver the
        // floating ball and speech bar, and the quick-result window is a Tauri
        // `WebviewWindow` the capture crate never sees. The quick-result trigger
        // hides its own window before it calls this, so the frame cannot contain
        // it; the exclusion is asserted against the plan, not re-hid here.
        let (image, width, height) = self.capture_image(region)?;
        let png = encode_png(image);
        unsafe { CGImageRelease(image) };
        let png = png.ok_or(CaptureError::Internal)?;
        Ok(CapturedFrame {
            width,
            height,
            region,
            png,
        })
    }

    fn focused_control(&self) -> ControlInfo {
        let system = unsafe { AXUIElementCreateSystemWide() };
        if system.is_null() {
            return ControlInfo::new(ControlKind::Unknown, None);
        }
        let mut focused: CFTypeRef = std::ptr::null();
        let focused_error = unsafe {
            AXUIElementCopyAttributeValue(system, ax_constant("AXFocusedUIElement"), &mut focused)
        };
        if focused_error != 0 || focused.is_null() {
            unsafe { CFRelease(system) };
            return ControlInfo::new(ControlKind::Unknown, None);
        }
        let focused_element = focused as AXUIElementRef;

        let mut role_value: CFTypeRef = std::ptr::null();
        let role_error =
            unsafe { AXUIElementCopyAttributeValue(focused_element, ax_constant("AXRole"), &mut role_value) };
        let role = if role_error == 0 && !role_value.is_null() {
            let text = cfstring_to_string(role_value as CFStringRef);
            unsafe { CFRelease(role_value) };
            text
        } else {
            None
        };

        let kind = match role.as_deref() {
            Some("AXTextField") | Some("AXTextArea") => ControlKind::TextField,
            Some("AXSecureTextField") => ControlKind::Password,
            Some(_) => ControlKind::Unsupported,
            None => ControlKind::Unknown,
        };

        // Only a non-password control exposes a readable selection.
        let selected = if matches!(kind, ControlKind::TextField | ControlKind::TextArea) {
            let mut text_value: CFTypeRef = std::ptr::null();
            let text_error = unsafe {
                AXUIElementCopyAttributeValue(
                    focused_element,
                    ax_constant("AXSelectedText"),
                    &mut text_value,
                )
            };
            if text_error == 0 && !text_value.is_null() {
                let text = cfstring_to_string(text_value as CFStringRef);
                unsafe { CFRelease(text_value) };
                text
            } else {
                None
            }
        } else {
            None
        };

        unsafe {
            CFRelease(focused);
            CFRelease(system);
        }

        ControlInfo::new(kind, selected)
    }
}

impl ClipboardPlatform for MacosPlatform {
    fn snapshot(&self) -> ClipboardSnapshot {
        let pasteboard = pasteboard();
        if pasteboard.is_null() {
            return ClipboardSnapshot::new(0, "", false);
        }
        let sequence = unsafe { change_count(pasteboard) } as u64;
        let text = unsafe { string_for_type(pasteboard, NSPasteboardTypeString()) };
        match text {
            Some(text) => ClipboardSnapshot::new(sequence, text, true),
            None => ClipboardSnapshot::new(sequence, String::new(), true),
        }
    }

    fn restore(&self, snapshot: ClipboardSnapshot) -> Result<(), CaptureError> {
        let pasteboard = pasteboard();
        if pasteboard.is_null() {
            return Err(CaptureError::Internal);
        }
        unsafe {
            clear_contents(pasteboard);
            let c = c_string(&snapshot.text);
            set_string(pasteboard, c.as_ptr(), NSPasteboardTypeString());
        }
        Ok(())
    }

    fn synthesize_copy(&self) -> Result<(), CaptureError> {
        let source = unsafe { CGEventSourceCreate(kCGEventSourceStateHIDSystemState) };
        let down = unsafe { CGEventCreateKeyboardEvent(source, kVK_ANSI_C, true) };
        let up = unsafe { CGEventCreateKeyboardEvent(source, kVK_ANSI_C, false) };
        if down.is_null() || up.is_null() {
            if !source.is_null() {
                unsafe { CFRelease(source) };
            }
            if !down.is_null() {
                unsafe { CFRelease(down) };
            }
            if !up.is_null() {
                unsafe { CFRelease(up) };
            }
            return Err(CaptureError::Internal);
        }
        unsafe {
            CGEventSetFlags(down, kCGEventFlagMaskCommand);
            CGEventSetFlags(up, kCGEventFlagMaskCommand);
            CGEventPost(kCGHIDEventTap, down);
            CGEventPost(kCGHIDEventTap, up);
            CFRelease(down);
            CFRelease(up);
            if !source.is_null() {
                CFRelease(source);
            }
        }
        Ok(())
    }
}

impl PermissionPlatform for MacosPlatform {
    fn status(&self, capability: Capability) -> PermissionStatus {
        match capability {
            Capability::ScreenCapture => {
                if unsafe { CGPreflightScreenCaptureAccess() } {
                    PermissionStatus::Granted
                } else {
                    PermissionStatus::Unknown
                }
            }
            Capability::Accessibility => {
                if unsafe { AXIsProcessTrusted() } {
                    PermissionStatus::Granted
                } else {
                    PermissionStatus::Denied
                }
            }
            Capability::InputMonitoring => {
                if unsafe { CGPreflightListenEventAccess() } {
                    PermissionStatus::Granted
                } else {
                    PermissionStatus::Unknown
                }
            }
            Capability::Microphone => microphone_permission_status(),
            Capability::SystemAudio => system_audio_permission_status(),
        }
    }

    fn request(&self, capability: Capability) -> PermissionStatus {
        match capability {
            Capability::ScreenCapture => {
                if unsafe { CGRequestScreenCaptureAccess() } {
                    PermissionStatus::Granted
                } else {
                    PermissionStatus::Denied
                }
            }
            Capability::Accessibility => {
                let options = trusted_options(true);
                if unsafe { AXIsProcessTrustedWithOptions(options) } {
                    PermissionStatus::Granted
                } else {
                    PermissionStatus::Denied
                }
            }
            Capability::InputMonitoring => {
                if unsafe { CGRequestListenEventAccess() } {
                    PermissionStatus::Granted
                } else {
                    PermissionStatus::Denied
                }
            }
            Capability::Microphone => microphone_permission_request(),
            Capability::SystemAudio => system_audio_permission_request(),
        }
    }
}

/// The `AVMediaTypeAudio` media-type string (`@"soun"`), created once and
/// retained for the process lifetime. `AVCaptureDevice` reads it as an
/// `NSString` through toll-free bridging.
fn av_media_type_audio() -> *const c_void {
    static TYPE: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let ptr = *TYPE.get_or_init(|| {
        let class = unsafe { objc_getClass(b"NSString\0".as_ptr() as *const c_char) };
        let sel = unsafe { sel_registerName(b"stringWithUTF8String:\0".as_ptr() as *const c_char) };
        type MsgSendString =
            unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_char) -> *mut c_void;
        let msg_send: MsgSendString = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        let string =
            unsafe { msg_send(class, sel, b"soun\0".as_ptr() as *const c_char) };
        // Retain once: the autoreleased NSString must survive for the process.
        unsafe { objc_retain(string) as usize }
    });
    ptr as *const c_void
}

/// Map one AVFoundation `AVAuthorizationStatus` (from `AVCaptureDevice`) to the
/// platform-independent [`PermissionStatus`]:
/// `0` = NotDetermined, `1` = Restricted, `2` = Denied, `3` = Authorized.
fn map_authorization_status(raw: isize) -> PermissionStatus {
    match raw {
        0 => PermissionStatus::Unknown,
        1 => PermissionStatus::Restricted,
        2 => PermissionStatus::Denied,
        3 => PermissionStatus::Granted,
        _ => PermissionStatus::Unknown,
    }
}

/// The microphone's TCC status through `AVCaptureDevice`. A missing AVFoundation
/// class is [`PermissionStatus::Unsupported`], never a fabricated grant.
fn microphone_permission_status() -> PermissionStatus {
    // AVFoundation ships in the shared cache; load it so the lazy lookup below
    // actually finds `AVCaptureDevice`.
    ensure_framework("AVFoundation");
    let class = unsafe { objc_getClass(b"AVCaptureDevice\0".as_ptr() as *const c_char) };
    if class.is_null() {
        return PermissionStatus::Unsupported;
    }
    let sel = unsafe {
        sel_registerName(b"authorizationStatusForMediaType:\0".as_ptr() as *const c_char)
    };
    type MsgSendStatus =
        unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_void) -> isize;
    let msg_send: MsgSendStatus = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    let raw = unsafe { msg_send(class, sel, av_media_type_audio()) };
    map_authorization_status(raw)
}

/// The microphone's prompt is the AudioQueue creation in `start_capture`: a
/// previous denial or a managed restriction is surfaced here and sticks, and a
/// not-yet-determined capability proceeds so the capture layer can open the
/// real TCC prompt and classify a denial as `PermissionDenied`. No frame is
/// fabricated by treating "not determined" as "granted".
fn microphone_permission_request() -> PermissionStatus {
    microphone_request_from_status(microphone_permission_status())
}

/// The request decision for one microphone preflight status, kept pure so the
/// mapping is testable without a live TCC state.
fn microphone_request_from_status(status: PermissionStatus) -> PermissionStatus {
    match status {
        PermissionStatus::Denied => PermissionStatus::Denied,
        PermissionStatus::Restricted => PermissionStatus::Restricted,
        PermissionStatus::Unsupported => PermissionStatus::Unsupported,
        _ => PermissionStatus::Granted,
    }
}

/// System-audio capture is Screen Capture Kit (macOS 13+). SCK has no
/// independent TCC permission; the Screen Recording gate it shares with screen
/// capture is surfaced through [`Capability::ScreenCapture`], and the SCK start
/// classifies a denial. A host without the `SCStream` class has no system-audio
/// path and is [`PermissionStatus::Unsupported`].
fn system_audio_permission_status() -> PermissionStatus {
    // ScreenCaptureKit ships in the shared cache; load it so `SCStream` is
    // findable (see the microphone counterpart above).
    ensure_framework("ScreenCaptureKit");
    if unsafe { objc_getClass(b"SCStream\0".as_ptr() as *const c_char) }.is_null() {
        PermissionStatus::Unsupported
    } else {
        PermissionStatus::NotRequired
    }
}

fn system_audio_permission_request() -> PermissionStatus {
    system_audio_permission_status()
}

impl ShortcutPlatform for MacosPlatform {
    fn register(&self, action: ShortcutAction, binding: &Accelerator) -> Result<(), CaptureError> {
        let Some((key_code, modifiers)) = parse_accelerator(binding) else {
            return Err(CaptureError::Unsupported);
        };
        let mut hot_key_ref: EventHotKeyRef = std::ptr::null_mut();
        let id = EventHotKeyID {
            signature: HOTKEY_SIGNATURE,
            id: action_id(action),
        };
        // T22/T33 own the Carbon event handler that turns these events into
        // capture actions. Until it exists a registered combination is claimed
        // by the app and ignored, so registration stays behind the explicit
        // `desktop_bind_shortcut` command; the deferral is recorded in PR #102.
        let status = unsafe {
            RegisterEventHotKey(key_code, modifiers, id, std::ptr::null_mut(), 0, &mut hot_key_ref)
        };
        if status != 0 || hot_key_ref.is_null() {
            return Err(CaptureError::HotkeyConflict);
        }
        self.hotkeys
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(action, binding, hot_key_ref as usize);
        Ok(())
    }

    fn unregister(&self, action: ShortcutAction, binding: &Accelerator) {
        // The registry registers the new binding before releasing the old one,
        // so the ref must be looked up by the binding being released, never by
        // the action alone.
        let ref_ptr = self
            .hotkeys
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take(action, binding);
        if let Some(hot_key) = ref_ptr {
            unsafe { UnregisterEventHotKey(hot_key as EventHotKeyRef) };
        }
    }
}

// Real CoreAudio (microphone) and Screen Capture Kit (system-audio loopback)
// capture. The FFI lives in `macos_audio` and is lazy/classified: a missing
// device or Screen Capture Kit class is a classified error, never a fabricated
// frame (real device read remains NOT VERIFIED on a build without devices).
impl AudioPlatform for MacosPlatform {
    fn audio_devices(&self, source: AudioSource) -> Vec<AudioDevice> {
        crate::macos_audio::audio_devices(source)
    }

    fn start_capture(
        &self,
        source: AudioSource,
        device_id: Option<&str>,
    ) -> Result<Box<dyn AudioStream>, AudioCaptureError> {
        crate::macos_audio::start_capture(source, device_id)
    }
}

/// Encode one captured image as PNG through ImageIO. The caller keeps ownership
/// of `image`; `None` means the OS encoder refused the frame.
fn encode_png(image: CGImageRef) -> Option<Vec<u8>> {
    unsafe {
        let data = CFDataCreateMutable(std::ptr::null(), 0);
        if data.is_null() {
            return None;
        }
        let kind = CFStringCreateWithCString(
            std::ptr::null(),
            b"public.png\0".as_ptr() as *const c_char,
            kCFStringEncodingUTF8,
        );
        if kind.is_null() {
            CFRelease(data as CFTypeRef);
            return None;
        }
        let destination = CGImageDestinationCreateWithData(data, kind, 1, std::ptr::null());
        CFRelease(kind as CFTypeRef);
        if destination.is_null() {
            CFRelease(data as CFTypeRef);
            return None;
        }
        CGImageDestinationAddImage(destination, image, std::ptr::null());
        let encoded = CGImageDestinationFinalize(destination);
        CFRelease(destination as CFTypeRef);
        let bytes = if encoded {
            let length = CFDataGetLength(data);
            let pointer = CFDataGetBytePtr(data);
            if pointer.is_null() || length <= 0 {
                None
            } else {
                Some(std::slice::from_raw_parts(pointer, length as usize).to_vec())
            }
        } else {
            None
        };
        CFRelease(data as CFTypeRef);
        bytes
    }
}

fn action_id(action: ShortcutAction) -> u32 {
    match action {
        ShortcutAction::Launcher => 1,
        ShortcutAction::Selection => 2,
        ShortcutAction::Screenshot => 3,
        ShortcutAction::Speech => 4,
    }
}

fn cfstring_to_string(string: CFStringRef) -> Option<String> {
    if string.is_null() {
        return None;
    }
    unsafe {
        let ptr = CFStringGetCStringPtr(string, kCFStringEncodingUTF8);
        if !ptr.is_null() {
            return Some(CStr::from_ptr(ptr).to_string_lossy().into_owned());
        }
        let length = CFStringGetLength(string);
        if length <= 0 {
            return Some(String::new());
        }
        let mut buffer = vec![0u8; length as usize * 4 + 1];
        if CFStringGetCString(
            string,
            buffer.as_mut_ptr() as *mut c_char,
            buffer.len() as isize,
            kCFStringEncodingUTF8,
        ) {
            return Some(
                CStr::from_ptr(buffer.as_ptr() as *const c_char)
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        None
    }
}

/// The `public.utf8-plain-text` pasteboard type as a CF/NSString, created
/// lazily so a pasteboard read never depends on a framework global symbol.
fn NSPasteboardTypeString() -> *const c_void {
    static TYPE: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let ptr = *TYPE.get_or_init(|| {
        let class = unsafe { objc_getClass(b"NSString\0".as_ptr() as *const c_char) };
        let sel = unsafe { sel_registerName(b"stringWithUTF8String:\0".as_ptr() as *const c_char) };
        type MsgSendString =
            unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_char) -> *mut c_void;
        let msg_send: MsgSendString = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        let string =
            unsafe { msg_send(class, sel, b"public.utf8-plain-text\0".as_ptr() as *const c_char) };
        // Retain once: the autoreleased NSString must survive for the process.
        unsafe { objc_retain(string) as usize }
    });
    ptr as *const c_void
}

fn pasteboard() -> *mut c_void {
    unsafe {
        let class = objc_getClass(b"NSPasteboard\0".as_ptr() as *const c_char);
        if class.is_null() {
            return std::ptr::null_mut();
        }
        let sel = sel_registerName(b"generalPasteboard\0".as_ptr() as *const c_char);
        let msg_send: MsgSendId = std::mem::transmute(objc_msgSend as *const ());
        msg_send(class, sel)
    }
}

unsafe fn change_count(pasteboard: *mut c_void) -> isize {
    let sel = sel_registerName(b"changeCount\0".as_ptr() as *const c_char);
    let msg_send: MsgSendInt = std::mem::transmute(objc_msgSend as *const ());
    msg_send(pasteboard, sel)
}

unsafe fn string_for_type(pasteboard: *mut c_void, type_id: *const c_void) -> Option<String> {
    let sel = sel_registerName(b"stringForType:\0".as_ptr() as *const c_char);
    let msg_send: MsgSendStringForType = std::mem::transmute(objc_msgSend as *const ());
    let result = msg_send(pasteboard, sel, type_id);
    if result.is_null() {
        return None;
    }
    let utf8_sel = sel_registerName(b"UTF8String\0".as_ptr() as *const c_char);
    let utf8_send: MsgSendUtf8 = std::mem::transmute(objc_msgSend as *const ());
    let utf8 = utf8_send(result, utf8_sel);
    if utf8.is_null() {
        None
    } else {
        Some(CStr::from_ptr(utf8).to_string_lossy().into_owned())
    }
}

unsafe fn clear_contents(pasteboard: *mut c_void) {
    let sel = sel_registerName(b"clearContents\0".as_ptr() as *const c_char);
    let msg_send: MsgSendInt = std::mem::transmute(objc_msgSend as *const ());
    msg_send(pasteboard, sel);
}

unsafe fn set_string(pasteboard: *mut c_void, string: *const c_char, type_id: *const c_void) {
    let sel = sel_registerName(b"setString:forType:\0".as_ptr() as *const c_char);
    let msg_send: MsgSendSetString = std::mem::transmute(objc_msgSend as *const ());
    msg_send(pasteboard, sel, string as *const c_void, type_id);
}

/// Build the options dictionary `{ kAXTrustedCheckOptionPrompt: prompt }`.
fn trusted_options(prompt: bool) -> CFDictionaryRef {
    let prompt_key = ax_constant("AXTrustedCheckOptionPrompt");
    let value: *const c_void = if prompt {
        prompt_key as *const c_void
    } else {
        std::ptr::null()
    };
    unsafe {
        CFDictionaryCreate(
            std::ptr::null(),
            &prompt_key as *const CFStringRef as *const *const c_void,
            &value as *const *const c_void,
            1,
            kCFTypeDictionaryKeyCallBacks,
            kCFTypeDictionaryValueCallBacks,
        )
    }
}

/// A process-lifetime `CFStringRef` for one AX attribute name, created once and
/// cached. The `kAX*Attribute` names are `CFSTR("...")` macros, not exported
/// symbols, so they are materialised here instead of declared as externs.
fn ax_constant(text: &'static str) -> CFStringRef {
    static CACHE: std::sync::OnceLock<Mutex<BTreeMap<&'static str, usize>>> =
        std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(BTreeMap::new()));
    let mut guard = cache.lock().unwrap_or_else(|poison| poison.into_inner());
    let entry = guard.entry(text).or_insert_with(|| {
        let c = std::ffi::CString::new(text).expect("static AX attribute name");
        unsafe {
            CFStringCreateWithCString(std::ptr::null(), c.as_ptr(), kCFStringEncodingUTF8) as usize
        }
    });
    *entry as CFStringRef
}

fn c_string(text: &str) -> std::ffi::CString {
    std::ffi::CString::new(text).unwrap_or_else(|_| {
        // Strip interior NULs; the clipboard text is already validated at the
        // boundary, so this is a defensive fallback only.
        std::ffi::CString::new(text.replace('\0', "")).expect("clipboard text")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screenshot_crop_is_relative_to_the_selected_retina_display() {
        let display = Display {
            id: DisplayId(27),
            bounds: Rect::new(-1200, -100, 1200, 800),
            scale: 2.0,
            primary: false,
        };
        let selection = Rect::new(-1195, -90, 50, 25);
        let pixels = display.logical_rect_to_physical(&selection);
        assert_eq!(pixels, Rect::new(10, 20, 100, 50));
        let rect = capture_rect(pixels, display.scale);
        assert_eq!((rect.origin.x, rect.origin.y), (5.0, 10.0));
        assert_eq!((rect.size.width, rect.size.height), (50.0, 25.0));
    }

    /// The AVFoundation `AVAuthorizationStatus` values map to the tracker's
    /// terminal states so a previous denial sticks and a not-yet-determined
    /// capability is treated as unknown (prompt), never as an unconditional
    /// `Unsupported` that would make the CoreAudio capture unreachable.
    #[test]
    fn authorization_status_maps_not_determined_to_unknown() {
        assert_eq!(map_authorization_status(0), PermissionStatus::Unknown);
    }

    #[test]
    fn authorization_status_maps_restricted_and_denied_terminal() {
        assert_eq!(map_authorization_status(1), PermissionStatus::Restricted);
        assert_eq!(map_authorization_status(2), PermissionStatus::Denied);
    }

    #[test]
    fn authorization_status_maps_authorized_to_granted() {
        assert_eq!(map_authorization_status(3), PermissionStatus::Granted);
    }

    /// An out-of-range value is defensive `Unknown`, never a fabricated grant.
    #[test]
    fn authorization_status_maps_unknown_values_to_unknown() {
        assert_eq!(map_authorization_status(-1), PermissionStatus::Unknown);
        assert_eq!(map_authorization_status(99), PermissionStatus::Unknown);
    }

    /// On macOS the microphone permission gate reaches `start_capture`: the
    /// AVFoundation preflight returns a real TCC state (unknown/granted/denied/
    /// restricted), never the `Unsupported` that would make the CoreAudio
    /// capture unreachable. The preflight is read-only and opens no prompt.
    #[test]
    fn microphone_status_is_never_unsupported() {
        let platform = MacosPlatform::new();
        assert_ne!(
            PermissionPlatform::status(&platform, Capability::Microphone),
            PermissionStatus::Unsupported
        );
    }

    /// On the macOS 13+ baseline Screen Capture Kit is present, so system audio
    /// reaches `start_capture` as `NotRequired` instead of being blocked as
    /// `Unsupported` at the permission gate.
    #[test]
    fn system_audio_status_is_not_required_when_sck_is_present() {
        let platform = MacosPlatform::new();
        assert_eq!(
            PermissionPlatform::status(&platform, Capability::SystemAudio),
            PermissionStatus::NotRequired
        );
    }

    /// The microphone request gate never reports `Unsupported` for a
    /// not-yet-determined capability: it proceeds so the AudioQueue creation
    /// opens the real TCC prompt. A previous denial or restriction sticks.
    #[test]
    fn microphone_request_never_blocks_a_not_determined_capability() {
        assert_eq!(
            microphone_request_from_status(PermissionStatus::Unknown),
            PermissionStatus::Granted
        );
        assert_eq!(
            microphone_request_from_status(PermissionStatus::Denied),
            PermissionStatus::Denied
        );
        assert_eq!(
            microphone_request_from_status(PermissionStatus::Restricted),
            PermissionStatus::Restricted
        );
    }
}
