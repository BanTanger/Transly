//! The launcher's Windows drop target.
//!
//! Wry registers its own OLE `IDropTarget` and accepts a drag only when it can
//! read `CF_HDROP` paths. A browser publishes a dragged picture as a *file
//! contents promise* instead: `CFSTR_FILEDESCRIPTORW` for the name and
//! `CFSTR_FILECONTENTS` for the bytes, never a path. Wry answers
//! `DROPEFFECT_NONE` and emits no event, so the launcher never saw the image.
//!
//! This module registers a replacement target on the launcher window that keeps
//! the path drop and adds the promise. The bytes are copied into the staging
//! directory while the drag operation is still live (the source owns the stream
//! until `Drop` returns), and the page receives the same payload shape the
//! built-in event carries, under `transly:drop`.
//!
//! The window is built with `disable_drag_drop_handler()`, so wry registers
//! nothing here, and `AllowExternalDrop` is turned off so WebView2 does not
//! answer the drag either. Both are required: a window has one drop target.

#![cfg(target_os = "windows")]
#![allow(unsafe_code)]

use std::cell::UnsafeCell;
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::ptr;
use std::rc::Rc;

use serde_json::json;
use tauri::{Emitter, Manager, WebviewWindow};
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Controller4;
use windows::core::{implement, Interface, Ref};
use windows::Win32::Foundation::{LPARAM, POINTL, HWND};
use windows::Win32::System::Com::{
    CoTaskMemFree, DVASPECT_CONTENT, FORMATETC, IDataObject, STGMEDIUM, TYMED_HGLOBAL,
    TYMED_ISTREAM,
};
use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::System::Ole::{
    ReleaseStgMedium, CF_HDROP, CF_UNICODETEXT, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE,
    IDropTarget, IDropTarget_Impl, RegisterDragDrop,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::{
    DragFinish, DragQueryFileW, FILEGROUPDESCRIPTORW, HDROP, IShellItemArray,
    SHCreateShellItemArrayFromDataObject, SIGDN_FILESYSPATH, CFSTR_FILECONTENTS,
    CFSTR_FILEDESCRIPTORW, CFSTR_INETURLW,
};
use windows::Win32::UI::WindowsAndMessaging::EnumChildWindows;

use crate::drop_stage;

/// The event the page listens for. It carries the same payload shape as Tauri's
/// built-in drag-drop event, so one front-end handler serves both platforms.
const DROP_EVENT: &str = "transly:drop";

/// Install the launcher's drop target.
///
/// Runs on the main thread after the webview exists. The window must have been
/// built with `disable_drag_drop_handler()`, and `AllowExternalDrop` is turned
/// off here so WebView2 does not answer the drag itself: a window has one drop
/// target, and this one replaces wry's.
pub(crate) fn install(window: &WebviewWindow) -> tauri::Result<()> {
    let app = window.app_handle().clone();
    let label = window.label().to_owned();
    let drops_dir = app
        .path()
        .app_cache_dir()
        .map(|dir| dir.join("drops"))
        .unwrap_or_else(|_| std::env::temp_dir().join("transly-drops"));
    window.with_webview(move |platform| {
        // The page never sees a path it can read; it gets the same payload the
        // built-in event carries, and runs the same Job creators.
        let deliver: Rc<dyn Fn(DropEvent)> = Rc::new(move |event| {
            let payload = match event {
                DropEvent::Enter => json!({ "type": "enter", "paths": [] }),
                DropEvent::Over => json!({ "type": "over", "paths": [] }),
                DropEvent::Leave => json!({ "type": "leave", "paths": [] }),
                DropEvent::Drop { paths, url, text } => {
                    let paths: Vec<String> = paths
                        .iter()
                        .map(|path| path.to_string_lossy().into_owned())
                        .collect();
                    json!({ "type": "drop", "paths": paths, "url": url, "text": text })
                }
            };
            let _ = app.emit_to(label.as_str(), DROP_EVENT, payload);
        });
        // SAFETY: the closure runs on the main thread with the webview live. It
        // reads the WebView2 controller and registers a COM target on that
        // controller's window tree, which this same thread owns.
        unsafe {
            let controller = platform.controller();
            if let Ok(controller4) = controller.cast::<ICoreWebView2Controller4>() {
                let _ = controller4.SetAllowExternalDrop(false);
            }
            let mut hwnd = HWND::default();
            if controller.ParentWindow(&mut hwnd).is_err() {
                return;
            }
            let targets = register_tree(
                hwnd,
                TargetSetup {
                    deliver,
                    drops_dir,
                    max_bytes: crate::jobs::text::MAX_IMAGE_BYTES,
                },
            );
            // OLE holds its own reference to a registered target; the local
            // ones are leaked on purpose so the target never outlives its
            // Rust state while a window still exists. Nothing revokes them: the
            // launcher is hidden, never destroyed, before the process exits.
            std::mem::forget(targets);
        }
    })
}

/// What one drag publishes, read off the OLE data object.
enum DropData {
    /// Real file-system paths, the shape an Explorer drop takes.
    Paths(Vec<PathBuf>),
    /// A file-contents promise: a name the source chose and the bytes.
    Image {
        name: Option<String>,
        bytes: Vec<u8>,
    },
    /// A dragged link, published through the shell URL format.
    Url(String),
    /// A dragged selection, published as plain Unicode text.
    Text(String),
}

/// One drag state change, as the window reports it to the page.
pub(crate) enum DropEvent {
    Enter,
    Over,
    Leave,
    Drop {
        paths: Vec<PathBuf>,
        url: Option<String>,
        text: Option<String>,
    },
}

/// Everything the target needs from the shell: where a promise is staged, the
/// size it may reach, and how an event reaches the page.
pub(crate) struct TargetSetup {
    pub(crate) deliver: Rc<dyn Fn(DropEvent)>,
    pub(crate) drops_dir: PathBuf,
    pub(crate) max_bytes: u64,
}

/// Build the target for one window tree and register it on `root` and every
/// child. A window whose target another process already owns keeps its own; the
/// root registration still answers a drag over the webview.
///
/// The returned targets must stay alive for as long as the windows exist.
pub(crate) unsafe fn register_tree(
    root: HWND,
    setup: TargetSetup,
) -> Vec<(HWND, IDropTarget)> {
    let mut windows = vec![root];
    unsafe { collect_children(root, &mut windows) };
    let mut registered = Vec::new();
    for hwnd in windows {
        let target: IDropTarget =
            WinDropTarget::new(setup.deliver.clone(), setup.drops_dir.clone(), setup.max_bytes)
                .into();
        if unsafe { RegisterDragDrop(hwnd, &target) }.is_ok() {
            registered.push((hwnd, target));
        }
    }
    registered
}

unsafe fn collect_children(parent: HWND, out: &mut Vec<HWND>) {
    unsafe extern "system" fn callback(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
        // SAFETY: `lparam` is the `&mut Vec<HWND>` handed to `EnumChildWindows`
        // below, and the enumeration finishes before that borrow ends.
        let out = unsafe { &mut *(lparam.0 as *mut Vec<HWND>) };
        out.push(hwnd);
        windows::core::BOOL(1)
    }
    let _ = unsafe {
        EnumChildWindows(
            Some(parent),
            Some(callback),
            LPARAM(out as *mut Vec<HWND> as isize),
        )
    };
}

#[implement(IDropTarget)]
struct WinDropTarget {
    deliver: Rc<dyn Fn(DropEvent)>,
    drops_dir: PathBuf,
    max_bytes: u64,
    // Held through `UnsafeCell` like wry's own target: the OLE vtable takes
    // `&self` and offers no interior mutability of its own.
    cursor_effect: UnsafeCell<DROPEFFECT>,
    enter_is_valid: UnsafeCell<bool>,
}

impl WinDropTarget {
    fn new(deliver: Rc<dyn Fn(DropEvent)>, drops_dir: PathBuf, max_bytes: u64) -> Self {
        Self {
            deliver,
            drops_dir,
            max_bytes,
            cursor_effect: UnsafeCell::new(DROPEFFECT_NONE),
            enter_is_valid: UnsafeCell::new(false),
        }
    }

    fn emit(&self, event: DropEvent) {
        (self.deliver)(event);
    }

    /// Turn one drop into the page payload: stage a promise into a path the
    /// image Job can read, and carry a link or selection as text.
    ///
    /// A promise that cannot be staged (too large, or no cache directory) keeps
    /// no path; the page then answers the drop as unreadable.
    fn stage(&self, data: Option<DropData>) -> DropEvent {
        let mut paths = Vec::new();
        let mut url = None;
        let mut text = None;
        match data {
            Some(DropData::Paths(dropped)) => paths = dropped,
            Some(DropData::Image { name, bytes }) => {
                let stem = name.as_deref().and_then(drop_stage::safe_stem);
                let extension = drop_stage::stage_extension(name.as_deref());
                if let Some(path) = drop_stage::stage_at(
                    &self.drops_dir,
                    stem,
                    extension,
                    &bytes,
                    self.max_bytes,
                ) {
                    paths.push(path);
                }
            }
            Some(DropData::Url(value)) => url = Some(value),
            Some(DropData::Text(value)) => text = Some(value),
            None => {}
        }
        DropEvent::Drop { paths, url, text }
    }
}

#[allow(non_snake_case)]
impl IDropTarget_Impl for WinDropTarget_Impl {
    fn DragEnter(
        &self,
        pDataObj: Ref<'_, IDataObject>,
        _grfKeyState: MODIFIERKEYS_FLAGS,
        _pt: &POINTL,
        pdwEffect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        // A drag that carries neither paths nor a file promise is not ours.
        let droppable = unsafe { classify(pDataObj.as_ref()) };
        unsafe {
            *self.enter_is_valid.get() = droppable;
            *self.cursor_effect.get() = if droppable {
                DROPEFFECT_COPY
            } else {
                DROPEFFECT_NONE
            };
            *pdwEffect = *self.cursor_effect.get();
        }
        if droppable {
            self.emit(DropEvent::Enter);
        }
        Ok(())
    }

    fn DragOver(
        &self,
        _grfKeyState: MODIFIERKEYS_FLAGS,
        _pt: &POINTL,
        pdwEffect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        if unsafe { *self.enter_is_valid.get() } {
            self.emit(DropEvent::Over);
        }
        unsafe { *pdwEffect = *self.cursor_effect.get() };
        Ok(())
    }

    fn DragLeave(&self) -> windows::core::Result<()> {
        if unsafe { *self.enter_is_valid.get() } {
            // The next enter validates again; a leave ends this drag.
            unsafe { *self.enter_is_valid.get() = false };
            self.emit(DropEvent::Leave);
        }
        Ok(())
    }

    fn Drop(
        &self,
        pDataObj: Ref<'_, IDataObject>,
        _grfKeyState: MODIFIERKEYS_FLAGS,
        _pt: &POINTL,
        _pdwEffect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        if !unsafe { *self.enter_is_valid.get() } {
            return Ok(());
        }
        unsafe { *self.enter_is_valid.get() = false };
        let event = self.stage(unsafe { read_drop(pDataObj.as_ref(), self.max_bytes) });
        self.emit(event);
        Ok(())
    }
}

/// Whether this drag carries something the launcher accepts.
///
/// A file promise counts only when the name says it is a picture, or when the
/// source left the name empty (a browser drags a page image that way). A promise
/// for any other type would stage bytes the image Job then fails to decode, and
/// wry rejected it before, so it stays rejected here.
unsafe fn classify(data: Option<&IDataObject>) -> bool {
    let Some(data) = data else {
        return false;
    };
    if unsafe { data.QueryGetData(&hdrop_format()) }.is_ok() {
        return true;
    }
    if unsafe { data.QueryGetData(&contents_format()) }.is_ok() {
        // A file-contents promise is the drag's payload. A non-image promise
        // (a virtual PDF, an attachment) is refused even when the source also
        // publishes its name as plain text; translating that name is not the
        // file the user dragged.
        return unsafe { promise_is_image(data) };
    }
    let has_url = unsafe { data.QueryGetData(&url_format()).is_ok() };
    let has_text = unsafe { data.QueryGetData(&text_format()).is_ok() };
    has_url || has_text
}

/// Whether a file-contents promise names an image the job can read.
///
/// An unnamed promise is how a browser drags a page picture. A named promise is
/// accepted only for an image extension, so a virtual PDF never becomes a
/// staged `.png`.
unsafe fn promise_is_image(data: &IDataObject) -> bool {
    match unsafe { read_promised_name(data) } {
        Some(name) => drop_stage::image_extension(&name).is_some(),
        None => true,
    }
}

/// Read one drop: file-system paths first, then a picture promise, a link and a
/// plain-text selection.
unsafe fn read_drop(data: Option<&IDataObject>, max_bytes: u64) -> Option<DropData> {
    let data = data?;
    if let Some(paths) = unsafe { read_paths(data) } {
        return Some(DropData::Paths(paths));
    }
    if unsafe { data.QueryGetData(&contents_format()) }.is_ok() {
        if !unsafe { promise_is_image(data) } {
            return None;
        }
        if let Some(image) = unsafe { read_file_contents(data, max_bytes) } {
            return Some(image);
        }
    }
    if let Some(url) = unsafe { read_url(data) } {
        return Some(DropData::Url(url));
    }
    unsafe { read_text(data) }.map(DropData::Text)
}

/// Every file-system path, from `CF_HDROP` or the shell item fallback.
unsafe fn read_paths(data: &IDataObject) -> Option<Vec<PathBuf>> {
    let mut paths = Vec::new();
    match unsafe { data.GetData(&hdrop_format()) } {
        Ok(medium) => {
            let hdrop = HDROP(unsafe { medium.u.hGlobal }.0 as _);
            let count = unsafe { DragQueryFileW(hdrop, u32::MAX, None) };
            for index in 0..count {
                let character_count = unsafe { DragQueryFileW(hdrop, index, None) } as usize;
                let mut buffer = vec![0u16; character_count + 1];
                unsafe { DragQueryFileW(hdrop, index, Some(&mut buffer)) };
                paths.push(OsString::from_wide(&buffer[..character_count]).into());
            }
            unsafe { DragFinish(hdrop) };
        }
        // File Explorer cannot build `CF_HDROP` for a path of 260 characters or
        // more; the shell item array has no such limit.
        Err(_) if unsafe { read_shell_items(data, &mut paths) } => {}
        Err(_) => return None,
    }
    (!paths.is_empty()).then_some(paths)
}

unsafe fn read_shell_items(data: &IDataObject, out: &mut Vec<PathBuf>) -> bool {
    unsafe {
        let Ok(items) = SHCreateShellItemArrayFromDataObject::<_, IShellItemArray>(data) else {
            return false;
        };
        let count = items.GetCount().unwrap_or(0);
        let mut found = false;
        for index in 0..count {
            let Ok(item) = items.GetItemAt(index) else {
                continue;
            };
            // Fails for items with no file-system path (virtual or device items).
            let Ok(name) = item.GetDisplayName(SIGDN_FILESYSPATH) else {
                continue;
            };
            out.push(OsString::from_wide(name.as_wide()).into());
            CoTaskMemFree(Some(name.0 as _));
            found = true;
        }
        found
    }
}

/// The bytes a browser promises for a dragged picture, plus the name it chose.
unsafe fn read_file_contents(data: &IDataObject, max_bytes: u64) -> Option<DropData> {
    let name = unsafe { read_promised_name(data) };
    let mut medium = unsafe { data.GetData(&contents_format()) }.ok()?;
    let bytes = if medium.tymed == TYMED_ISTREAM.0 as u32 {
        unsafe { read_stream(&medium, max_bytes) }
    } else if medium.tymed == TYMED_HGLOBAL.0 as u32 {
        unsafe { read_global(medium.u.hGlobal, max_bytes) }
    } else {
        None
    };
    // The medium owns the stream (or the global block) the source handed over;
    // the bytes are copied out, so the reference is released here.
    unsafe { ReleaseStgMedium(&mut medium) };
    Some(DropData::Image { name, bytes: bytes? })
}

/// One plain drag string, at most `max_bytes` of UTF-16.
const MAX_DRAG_TEXT_BYTES: usize = 256 * 1024;

/// The shell URL a browser publishes for a dragged link.
unsafe fn read_url(data: &IDataObject) -> Option<String> {
    let value = unsafe { read_global_string(data, &url_format(), MAX_DRAG_TEXT_BYTES) }?;
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// Plain Unicode text a drag carries (a link's title or a selection).
unsafe fn read_text(data: &IDataObject) -> Option<String> {
    let value = unsafe { read_global_string(data, &text_format(), MAX_DRAG_TEXT_BYTES) }?;
    (!value.trim().is_empty()).then_some(value)
}

/// Read one NUL-terminated UTF-16 block from a `TYMED_HGLOBAL` format.
unsafe fn read_global_string(
    data: &IDataObject,
    format: &FORMATETC,
    max_bytes: usize,
) -> Option<String> {
    let mut medium = unsafe { data.GetData(format) }.ok()?;
    if medium.tymed != TYMED_HGLOBAL.0 as u32 {
        unsafe { ReleaseStgMedium(&mut medium) };
        return None;
    }
    let global = medium.u.hGlobal;
    let size = unsafe { GlobalSize(global) };
    if size == 0 || size > max_bytes {
        unsafe { ReleaseStgMedium(&mut medium) };
        return None;
    }
    let locked = unsafe { GlobalLock(global) };
    if locked.is_null() {
        unsafe { ReleaseStgMedium(&mut medium) };
        return None;
    }
    // SAFETY: `GlobalSize` is the byte length of the locked block; the string is
    // copied out before the block is unlocked and released.
    let units = unsafe { std::slice::from_raw_parts(locked.cast::<u16>(), size / 2) };
    let end = units.iter().position(|unit| *unit == 0).unwrap_or(units.len());
    let value = String::from_utf16(&units[..end]).ok();
    let _ = unsafe { GlobalUnlock(global) };
    unsafe { ReleaseStgMedium(&mut medium) };
    value
}

unsafe fn read_promised_name(data: &IDataObject) -> Option<String> {
    let mut medium = unsafe {
        data.GetData(&registered(CFSTR_FILEDESCRIPTORW, TYMED_HGLOBAL.0 as u32))
    }
    .ok()?;
    let global = unsafe { medium.u.hGlobal };
    if unsafe { GlobalSize(global) } < std::mem::size_of::<FILEGROUPDESCRIPTORW>() {
        return None;
    }
    let locked = unsafe { GlobalLock(global) };
    if locked.is_null() {
        return None;
    }
    // SAFETY: the buffer holds a whole group descriptor, read unaligned because
    // the locked block is only byte-aligned; the name is copied out before the
    // memory is unlocked.
    let group = unsafe { ptr::read_unaligned(locked.cast::<FILEGROUPDESCRIPTORW>()) };
    let _ = unsafe { GlobalUnlock(global) };
    let items = group.cItems;
    // Both descriptor structs are packed, so each field is copied out whole
    // instead of being borrowed in place.
    let units: [u16; 260] = if items == 0 {
        [0; 260]
    } else {
        group.fgd[0].cFileName
    };
    unsafe { ReleaseStgMedium(&mut medium) };
    let end = units.iter().position(|unit| *unit == 0).unwrap_or(units.len());
    let name = String::from_utf16_lossy(&units[..end]);
    (!name.trim().is_empty()).then_some(name)
}

unsafe fn read_stream(medium: &STGMEDIUM, max_bytes: u64) -> Option<Vec<u8>> {
    // SAFETY: a `TYMED_ISTREAM` medium owns this stream reference; the caller
    // releases the medium once the bytes are copied out.
    let stream = unsafe { (&*medium.u.pstm).as_ref() }?;
    let mut bytes = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let mut read = 0u32;
        if unsafe { stream.Read(chunk.as_mut_ptr().cast(), chunk.len() as u32, Some(&mut read)) }
            .is_err()
        {
            return None;
        }
        if read == 0 {
            return Some(bytes);
        }
        if bytes.len() as u64 + read as u64 > max_bytes {
            // Over the Job's own limit: refuse instead of holding a larger
            // picture in memory.
            return None;
        }
        bytes.extend_from_slice(&chunk[..read as usize]);
    }
}

unsafe fn read_global(
    global: windows::Win32::Foundation::HGLOBAL,
    max_bytes: u64,
) -> Option<Vec<u8>> {
    let size = unsafe { GlobalSize(global) };
    if size == 0 || size as u64 > max_bytes {
        return None;
    }
    let locked = unsafe { GlobalLock(global) };
    if locked.is_null() {
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(locked.cast::<u8>(), size) }.to_vec();
    let _ = unsafe { GlobalUnlock(global) };
    Some(bytes)
}

fn hdrop_format() -> FORMATETC {
    FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

/// `FileContents`, the promise a browser publishes for a dragged picture.
fn contents_format() -> FORMATETC {
    registered(CFSTR_FILECONTENTS, TYMED_ISTREAM.0 as u32)
}

/// `CF_UNICODETEXT`, the plain text a selection and most links publish.
fn text_format() -> FORMATETC {
    FORMATETC {
        cfFormat: CF_UNICODETEXT.0,
        ptd: ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

/// `UniformResourceLocatorW`, the URL a browser publishes for a dragged link.
fn url_format() -> FORMATETC {
    registered(CFSTR_INETURLW, TYMED_HGLOBAL.0 as u32)
}

/// One registered clipboard format.
fn registered(name: windows::core::PCWSTR, tymed: u32) -> FORMATETC {
    FORMATETC {
        // A format name to id lookup, not memory an owner must release.
        cfFormat: unsafe { RegisterClipboardFormatW(name) } as u16,
        ptd: ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: 0,
        tymed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::ManuallyDrop;
    use windows::core::BOOL;
    use windows::Win32::Foundation::{DV_E_FORMATETC, E_NOTIMPL, HGLOBAL};
    use windows::Win32::System::Com::{
        IAdviseSink, IDataObject_Impl, IEnumFORMATETC, IEnumSTATDATA,
    };
    use windows::Win32::System::Memory::{GlobalAlloc, GMEM_MOVEABLE};
    use windows::Win32::UI::Shell::{SHCreateMemStream, DROPFILES};

    /// What a drag source publishes, one entry per clipboard format.
    enum Published {
        /// `CF_HDROP`: real file-system paths.
        Paths(Vec<&'static str>),
        /// `FileGroupDescriptorW`: the name the source chose.
        Name(&'static str),
        /// `FileContents`: the bytes a browser promises.
        Bytes(&'static [u8]),
        /// `UniformResourceLocatorW`: a dragged link.
        Url(&'static str),
        /// `CF_UNICODETEXT`: a dragged selection or a link's title.
        Text(&'static str),
    }

    #[implement(IDataObject)]
    struct FakeDrag {
        published: Vec<Published>,
    }

    impl FakeDrag {
        fn format_of(&self, item: &Published) -> u16 {
            match item {
                Published::Paths(_) => CF_HDROP.0,
                Published::Name(_) => descriptor_format().cfFormat,
                Published::Bytes(_) => contents_format().cfFormat,
                Published::Url(_) => url_format().cfFormat,
                Published::Text(_) => CF_UNICODETEXT.0,
            }
        }

        fn medium_for(item: &Published) -> STGMEDIUM {
            match item {
                Published::Paths(paths) => unsafe {
                    global_medium(drop_files_bytes(paths))
                },
                Published::Name(name) => unsafe {
                    global_medium(descriptor_bytes(name))
                },
                Published::Url(url) => unsafe { global_medium(utf16_bytes(url)) },
                Published::Text(text) => unsafe { global_medium(utf16_bytes(text)) },
                Published::Bytes(bytes) => {
                    let stream = unsafe { SHCreateMemStream(Some(bytes)) }
                        .expect("memory stream");
                    let mut medium = STGMEDIUM::default();
                    medium.tymed = TYMED_ISTREAM.0 as u32;
                    // The stream moves into the medium, which the reader
                    // releases after copying the bytes out.
                    medium.u.pstm = ManuallyDrop::new(Some(stream));
                    medium
                }
            }
        }
    }

    #[allow(non_snake_case)]
    impl IDataObject_Impl for FakeDrag_Impl {
        fn GetData(&self, formatetc: *const FORMATETC) -> windows::core::Result<STGMEDIUM> {
            let wanted = unsafe { *formatetc };
            let Some(item) = self
                .published
                .iter()
                .find(|item| self.format_of(item) == wanted.cfFormat)
            else {
                return Err(DV_E_FORMATETC.into());
            };
            Ok(FakeDrag::medium_for(item))
        }

        fn GetDataHere(
            &self,
            _formatetc: *const FORMATETC,
            _medium: *mut STGMEDIUM,
        ) -> windows::core::Result<()> {
            Err(E_NOTIMPL.into())
        }

        fn QueryGetData(&self, formatetc: *const FORMATETC) -> windows::core::HRESULT {
            let wanted = unsafe { *formatetc };
            if self
                .published
                .iter()
                .any(|item| self.format_of(item) == wanted.cfFormat)
            {
                windows::Win32::Foundation::S_OK
            } else {
                DV_E_FORMATETC
            }
        }

        fn GetCanonicalFormatEtc(
            &self,
            _formatetc: *const FORMATETC,
            _out: *mut FORMATETC,
        ) -> windows::core::HRESULT {
            E_NOTIMPL
        }

        fn SetData(
            &self,
            _formatetc: *const FORMATETC,
            _medium: *const STGMEDIUM,
            _release: BOOL,
        ) -> windows::core::Result<()> {
            Err(E_NOTIMPL.into())
        }

        fn EnumFormatEtc(&self, _direction: u32) -> windows::core::Result<IEnumFORMATETC> {
            Err(E_NOTIMPL.into())
        }

        fn DAdvise(
            &self,
            _formatetc: *const FORMATETC,
            _flags: u32,
            _sink: Ref<'_, IAdviseSink>,
        ) -> windows::core::Result<u32> {
            Err(E_NOTIMPL.into())
        }

        fn DUnadvise(&self, _connection: u32) -> windows::core::Result<()> {
            Err(E_NOTIMPL.into())
        }

        fn EnumDAdvise(&self) -> windows::core::Result<IEnumSTATDATA> {
            Err(E_NOTIMPL.into())
        }
    }

    fn descriptor_format() -> FORMATETC {
        registered(CFSTR_FILEDESCRIPTORW, TYMED_HGLOBAL.0 as u32)
    }

    /// A `CF_HDROP` block: header, then the wide paths, then a second terminator.
    fn drop_files_bytes(paths: &[&str]) -> Vec<u8> {
        let header = DROPFILES {
            pFiles: std::mem::size_of::<DROPFILES>() as u32,
            pt: Default::default(),
            fNC: BOOL(0),
            fWide: BOOL(1),
        };
        let mut bytes = vec![0u8; std::mem::size_of::<DROPFILES>()];
        // SAFETY: `bytes` is at least one `DROPFILES` wide and `header` is a
        // plain struct with no references.
        unsafe {
            ptr::copy_nonoverlapping(
                (&header as *const DROPFILES).cast::<u8>(),
                bytes.as_mut_ptr(),
                std::mem::size_of::<DROPFILES>(),
            );
        }
        for path in paths {
            for unit in path.encode_utf16().chain(std::iter::once(0)) {
                bytes.extend_from_slice(&unit.to_le_bytes());
            }
        }
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes
    }

    /// A `FileGroupDescriptorW` block holding one descriptor with that name.
    fn descriptor_bytes(name: &str) -> Vec<u8> {
        // Both structs are packed, so the block is written as bytes in
        // declaration order: item count, one descriptor, then the name, which
        // is the descriptor's last field.
        let mut bytes = vec![0u8; std::mem::size_of::<FILEGROUPDESCRIPTORW>()];
        bytes[..4].copy_from_slice(&1u32.to_le_bytes());
        let name_offset = std::mem::size_of::<FILEGROUPDESCRIPTORW>()
            - std::mem::size_of::<[u16; 260]>();
        for (index, unit) in name.encode_utf16().take(259).enumerate() {
            let at = name_offset + index * 2;
            bytes[at..at + 2].copy_from_slice(&unit.to_le_bytes());
        }
        bytes
    }

    /// A NUL-terminated UTF-16 block, the shape `CF_UNICODETEXT` and the shell
    /// URL format carry.
    fn utf16_bytes(value: &str) -> Vec<u8> {
        value
            .encode_utf16()
            .chain(std::iter::once(0))
            .flat_map(u16::to_le_bytes)
            .collect()
    }

    unsafe fn global_medium(bytes: Vec<u8>) -> STGMEDIUM {
        let global: HGLOBAL = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) }
            .expect("global block");
        let locked = unsafe { GlobalLock(global) };
        assert!(!locked.is_null());
        // SAFETY: the block is exactly `bytes.len()` wide.
        unsafe {
            ptr::copy_nonoverlapping(bytes.as_ptr(), locked.cast::<u8>(), bytes.len());
        }
        let _ = unsafe { GlobalUnlock(global) };
        let mut medium = STGMEDIUM::default();
        medium.tymed = TYMED_HGLOBAL.0 as u32;
        // A `TYMED_HGLOBAL` medium carries this block and the reader releases
        // it.
        medium.u.hGlobal = global;
        medium
    }

    fn drag(published: Vec<Published>) -> IDataObject {
        FakeDrag { published }.into()
    }

    #[test]
    fn a_path_drop_is_read_back_as_its_paths() {
        let object = drag(vec![Published::Paths(vec![r"C:\Users\zz\page.png"])]);
        let data = unsafe { read_drop(Some(&object), 1024) }.expect("paths");
        let DropData::Paths(paths) = data else {
            panic!("a CF_HDROP drop must read as paths");
        };
        assert_eq!(paths, vec![PathBuf::from(r"C:\Users\zz\page.png")]);
    }

    #[test]
    fn a_browser_picture_promise_yields_its_name_and_bytes() {
        let object = drag(vec![
            Published::Name("photo.png"),
            Published::Bytes(b"\x89PNG\r\n\x1a\n"),
        ]);
        let data = unsafe { read_drop(Some(&object), 1024) }.expect("promise");
        let DropData::Image { name, bytes } = data else {
            panic!("a file-contents promise must read as an image");
        };
        assert_eq!(name.as_deref(), Some("photo.png"));
        assert_eq!(bytes, b"\x89PNG\r\n\x1a\n".to_vec());
    }

    #[test]
    fn a_promise_without_a_name_still_yields_the_bytes() {
        let object = drag(vec![Published::Bytes(b"raw")]);
        let data = unsafe { read_drop(Some(&object), 1024) }.expect("promise");
        let DropData::Image { name, bytes } = data else {
            panic!("a file-contents promise must read as an image");
        };
        assert_eq!(name, None);
        assert_eq!(bytes, b"raw".to_vec());
    }

    #[test]
    fn a_promise_larger_than_the_image_limit_is_refused() {
        let object = drag(vec![Published::Bytes(b"0123456789")]);
        assert!(unsafe { read_drop(Some(&object), 4) }.is_none());
    }

    #[test]
    fn a_dragged_link_is_read_back_as_a_url() {
        let object = drag(vec![Published::Url(
            "https://hitomi.la/reader/4349321.html#2",
        )]);
        assert!(unsafe { classify(Some(&object)) });
        let data = unsafe { read_drop(Some(&object), 1024) }.expect("url");
        let DropData::Url(url) = data else {
            panic!("a shell URL drop must read as a url");
        };
        assert_eq!(url, "https://hitomi.la/reader/4349321.html#2");
    }

    #[test]
    fn a_dragged_selection_is_read_back_as_text() {
        let object = drag(vec![Published::Text("要翻什么？")]);
        assert!(unsafe { classify(Some(&object)) });
        let data = unsafe { read_drop(Some(&object), 1024) }.expect("text");
        let DropData::Text(text) = data else {
            panic!("a plain-text drop must read as text");
        };
        assert_eq!(text, "要翻什么？");
    }

    #[test]
    fn a_link_title_beside_the_url_does_not_win() {
        // A browser publishes the link and its visible title together; the URL
        // format is the link, and the title must not be submitted instead.
        let object = drag(vec![
            Published::Url("https://example.com/article"),
            Published::Text("Example article"),
        ]);
        let data = unsafe { read_drop(Some(&object), 1024) }.expect("url");
        let DropData::Url(url) = data else {
            panic!("the shell URL format must win over plain text");
        };
        assert_eq!(url, "https://example.com/article");
    }

    #[test]
    fn a_pdf_promise_is_not_turned_into_its_name_as_text() {
        // A browser drags a virtual PDF as a promise and may also publish the
        // file name as text. The promise is the payload; treating the name as a
        // text job would translate "attach.pdf" instead of the file.
        let object = drag(vec![
            Published::Name("attach.pdf"),
            Published::Bytes(b"%PDF-1.7"),
            Published::Text("attach.pdf"),
        ]);
        assert!(!unsafe { classify(Some(&object)) });
        assert!(unsafe { read_drop(Some(&object), 1024) }.is_none());
    }

    #[test]
    fn a_drag_with_no_accepted_format_is_not_ours() {
        let object = drag(vec![]);
        assert!(!unsafe { classify(Some(&object)) });
        assert!(unsafe { classify(None) } == false);
        let picture = drag(vec![Published::Bytes(b"x")]);
        assert!(unsafe { classify(Some(&picture)) });
    }

    #[test]
    fn a_promise_for_a_file_the_image_job_cannot_read_is_not_ours() {
        // wry rejected every promise; accepting one only for a picture keeps a
        // virtual PDF from becoming a staged `.png` the OCR stage then fails on.
        let pdf = drag(vec![
            Published::Name("attach.pdf"),
            Published::Bytes(b"%PDF-1.7"),
        ]);
        assert!(!unsafe { classify(Some(&pdf)) });
        let picture = drag(vec![
            Published::Name("page.jpg"),
            Published::Bytes(b"\xff\xd8\xff"),
        ]);
        assert!(unsafe { classify(Some(&picture)) });
        let unnamed = drag(vec![Published::Bytes(b"\x89PNG")]);
        assert!(unsafe { classify(Some(&unnamed)) });
    }

    #[test]
    fn a_named_promise_stages_the_bytes_under_the_named_extension() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = drop_stage::stage_at(
            dir.path(),
            Some("photo".to_owned()),
            "jpg",
            b"jpeg-bytes",
            1024,
        )
        .expect("staged");
        assert_eq!(path.file_name().and_then(|name| name.to_str()), Some("photo.jpg"));
        assert_eq!(std::fs::read(&path).expect("staged bytes"), b"jpeg-bytes");
    }

    #[test]
    fn a_promise_over_the_limit_is_not_staged() {
        let dir = tempfile::tempdir().expect("temp dir");
        assert!(drop_stage::stage_at(dir.path(), None, "png", b"12345", 4).is_none());
    }

    #[test]
    fn the_descriptor_name_is_read_from_the_group() {
        // `read_promised_name` reads the same block a browser publishes; a name
        // with a separator must still arrive as the name only.
        let object = drag(vec![Published::Name("漫画 第1话.png")]);
        let name = unsafe { read_promised_name(&object) }.expect("name");
        assert_eq!(name, "漫画 第1话.png");
    }
}
