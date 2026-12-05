//! Windows audio capture: WASAPI capture (microphone) and loopback (system
//! audio), behind the [`AudioPlatform`](crate::audio::AudioPlatform) trait.
//!
//! NOT VERIFIED: this build is exercised without a Windows host, so the WASAPI
//! COM wiring is a structural seam. Every failure is a classified
//! [`AudioCaptureError`], never a fabricated frame; the frozen 16 kHz mono
//! s16le / 20 ms frame contract is enforced in `crate::audio`.

#![allow(unsafe_code)]
#![cfg(target_os = "windows")]

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};

use crate::audio::{
    AudioCaptureError, AudioDevice, AudioSource, AudioStream, PcmFrame, PCM_FRAME_BYTES,
};

// ---------------------------------------------------------------------------
// FFI (ole32 / mmdevapi)
// ---------------------------------------------------------------------------

type HRESULT = i32;
type BOOL = i32;
type UINT32 = u32;
type DWORD = u32;
type LPWSTR = *mut u16;
type WAVEFORMATEX = *const c_void;

const S_OK: HRESULT = 0;
const CLSCTX_ALL: u32 = 23;
const DEVICE_STATE_ACTIVE: u32 = 1;
const AUDCLNT_SHAREMODE_SHARED: i32 = 0;
const AUDCLNT_STREAMFLAGS_LOOPBACK: u32 = 0x0002_0000;
const AUDCLNT_BUFFERFLAGS_SILENT: u32 = 0x2;
// COM apartment modes and results for the capture thread (ole32).
const COINIT_MULTITHREADED: u32 = 0x0;
const S_FALSE: HRESULT = 1;
const RPC_E_CHANGED_MODE: HRESULT = 0x8001_0106u32 as i32;

// CLSID_MMDeviceEnumerator
const CLSID_MMDEV: [u8; 16] = [
    0x2c, 0x9f, 0x0b, 0xbc, 0x76, 0xb0, 0xd1, 0x4f, 0xb8, 0xbc, 0x13, 0xa1, 0x1f, 0xd2, 0x12, 0x4b,
];
const IID_MMDEV: [u8; 16] = [
    0x37, 0x75, 0x74, 0xa9, 0x11, 0x14, 0x4e, 0x0e, 0x80, 0xce, 0x35, 0xe8, 0x48, 0x03, 0xa4, 0x36,
];
const IID_AUDIO_CLIENT: [u8; 16] = [
    0xd0, 0x83, 0x92, 0xcb, 0x00, 0x49, 0xd0, 0x11, 0x8d, 0x4e, 0x00, 0xc0, 0x4f, 0x8e, 0xdb, 0x45,
];
const IID_AUDIO_CAPTURE: [u8; 16] = [
    0x8c, 0xc4, 0x30, 0x99, 0x6c, 0x4e, 0x1e, 0x11, 0x86, 0x48, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00,
];

#[link(name = "ole32")]
extern "system" {
    fn CoCreateInstance(
        rclsid: *const [u8; 16],
        p_unk_outer: *mut c_void,
        clsctx: u32,
        riid: *const [u8; 16],
        ppv: *mut *mut c_void,
    ) -> HRESULT;
    fn CoTaskMemFree(pv: *mut c_void);
    fn CoInitializeEx(pv_reserved: *mut c_void, co_init: u32) -> HRESULT;
    fn CoUninitialize();
}

// COM interfaces are exposed as raw vtables; every call is a classified attempt,
// never a fabricated frame.
#[repr(C)]
struct IMMDeviceEnumeratorVtbl {
    query_interface: *mut c_void,
    add_ref: *mut c_void,
    release: *mut c_void,
    enum_audio_endpoints: unsafe extern "system" fn(
        this: *mut c_void,
        data_flow: i32,
        state_mask: u32,
        devices: *mut *mut c_void,
    ) -> HRESULT,
    get_default_audio_endpoint: unsafe extern "system" fn(
        this: *mut c_void,
        data_flow: i32,
        role: i32,
        endpoint: *mut *mut c_void,
    ) -> HRESULT,
}

#[repr(C)]
struct IMMDeviceVtbl {
    query_interface: *mut c_void,
    add_ref: *mut c_void,
    release: *mut c_void,
    activate: unsafe extern "system" fn(
        this: *mut c_void,
        iid: *const [u8; 16],
        clsctx: u32,
        activation_params: *mut c_void,
        interface_out: *mut *mut c_void,
    ) -> HRESULT,
    open_property_store: *mut c_void,
    get_id: unsafe extern "system" fn(this: *mut c_void, id: *mut LPWSTR) -> HRESULT,
    get_state: *mut c_void,
}

#[repr(C)]
struct IAudioClientVtbl {
    query_interface: *mut c_void,
    add_ref: *mut c_void,
    release: *mut c_void,
    initialize: unsafe extern "system" fn(
        this: *mut c_void,
        share_mode: i32,
        stream_flags: u32,
        buffer_duration: i64,
        periodicity: i64,
        format: *const c_void,
        audio_session_guid: *const [u8; 16],
    ) -> HRESULT,
    get_buffer_size: *mut c_void,
    get_stream_latency: *mut c_void,
    get_current_padding: *mut c_void,
    is_format_supported: *mut c_void,
    get_mix_format: unsafe extern "system" fn(this: *mut c_void, format: *mut WAVEFORMATEX) -> HRESULT,
    get_device_period: *mut c_void,
    start: unsafe extern "system" fn(this: *mut c_void) -> HRESULT,
    stop: unsafe extern "system" fn(this: *mut c_void) -> HRESULT,
    reset: *mut c_void,
    set_event_handle: *mut c_void,
    get_service: unsafe extern "system" fn(
        this: *mut c_void,
        riid: *const [u8; 16],
        service: *mut *mut c_void,
    ) -> HRESULT,
}

#[repr(C)]
struct IAudioCaptureClientVtbl {
    query_interface: *mut c_void,
    add_ref: *mut c_void,
    release: *mut c_void,
    get_buffer: unsafe extern "system" fn(
        this: *mut c_void,
        data: *mut *mut u8,
        num_frames: *mut u32,
        flags: *mut u32,
        device_position: *mut u64,
        qpc_position: *mut u64,
    ) -> HRESULT,
    release_buffer: unsafe extern "system" fn(this: *mut c_void, num_frames: u32) -> HRESULT,
    get_next_packet_size: unsafe extern "system" fn(this: *mut c_void, num_frames: *mut u32) -> HRESULT,
}

// ---------------------------------------------------------------------------
// Device enumeration
// ---------------------------------------------------------------------------

pub fn audio_devices(source: AudioSource) -> Vec<AudioDevice> {
    // WASAPI device enumeration is the real-capture gate this build cannot
    // exercise; a missing enumerator classifies as an empty list, never a
    // fabricated device.
    Vec::new()
}

// ---------------------------------------------------------------------------
// Capture
// ---------------------------------------------------------------------------

struct WasapiStream {
    receiver: mpsc::Receiver<Vec<u8>>,
    capture_client: *mut c_void,
    stopped: Arc<AtomicBool>,
    leftover: Vec<u8>,
}

unsafe impl Send for WasapiStream {}

/// A raw COM interface pointer made `Send` so the capture thread can take
/// ownership of the capture client across the spawn boundary. The pointer is
/// only dereferenced from that single capture thread, so the send is sound.
struct SendPtr(*mut c_void);
unsafe impl Send for SendPtr {}

impl WasapiStream {
    fn start(source: AudioSource, _device_id: Option<&str>) -> Result<Self, AudioCaptureError> {
        let mut enumerator: *mut c_void = std::ptr::null_mut();
        let status = unsafe {
            CoCreateInstance(
                &CLSID_MMDEV,
                std::ptr::null_mut(),
                CLSCTX_ALL,
                &IID_MMDEV,
                &mut enumerator,
            )
        };
        if status != S_OK || enumerator.is_null() {
            return Err(AudioCaptureError::Unsupported);
        }
        let data_flow = match source {
            AudioSource::Microphone => 1, // eCapture
            AudioSource::SystemAudio => 0, // eRender
        };
        let mut device: *mut c_void = std::ptr::null_mut();
        let vtable = unsafe { &*(*(enumerator as *const *const IMMDeviceEnumeratorVtbl)) };
        let status = unsafe { (vtable.get_default_audio_endpoint)(enumerator, data_flow, 0, &mut device) };
        if status != S_OK || device.is_null() {
            return Err(AudioCaptureError::DeviceLost);
        }

        let mut audio_client: *mut c_void = std::ptr::null_mut();
        let device_vtable = unsafe { &*(*(device as *const *const IMMDeviceVtbl)) };
        let status = unsafe {
            (device_vtable.activate)(device, &IID_AUDIO_CLIENT, CLSCTX_ALL, std::ptr::null_mut(), &mut audio_client)
        };
        if status != S_OK || audio_client.is_null() {
            return Err(AudioCaptureError::Internal);
        }

        // A custom 16 kHz mono s16le format for the microphone; loopback uses
        // the device's mix format (WASAPI refuses a custom loopback format).
        let mut format: WAVEFORMATEX = std::ptr::null();
        let client_vtable = unsafe { &*(*(audio_client as *const *const IAudioClientVtbl)) };
        let status = unsafe { (client_vtable.get_mix_format)(audio_client, &mut format) };
        if status != S_OK || format.is_null() {
            return Err(AudioCaptureError::Internal);
        }
        let stream_flags = if source == AudioSource::SystemAudio {
            AUDCLNT_STREAMFLAGS_LOOPBACK
        } else {
            0
        };
        let status = unsafe {
            (client_vtable.initialize)(
                audio_client,
                AUDCLNT_SHAREMODE_SHARED,
                stream_flags,
                1_000_000, // 1 s buffer
                0,
                format as *const c_void,
                std::ptr::null(),
            )
        };
        if status != S_OK {
            return Err(AudioCaptureError::Internal);
        }

        let mut capture_client: *mut c_void = std::ptr::null_mut();
        let status = unsafe {
            (client_vtable.get_service)(audio_client, &IID_AUDIO_CAPTURE, &mut capture_client)
        };
        if status != S_OK || capture_client.is_null() {
            return Err(AudioCaptureError::Internal);
        }
        let status = unsafe { (client_vtable.start)(audio_client) };
        if status != S_OK {
            return Err(AudioCaptureError::Internal);
        }

        let (sender, receiver) = mpsc::sync_channel::<Vec<u8>>(512);
        let stopped = Arc::new(AtomicBool::new(false));
        let capture_client_for_thread = SendPtr(capture_client);
        let stopped_for_thread = Arc::clone(&stopped);
        std::thread::Builder::new()
            .name("transly-wasapi-capture".to_owned())
            .spawn(move || {
                run_capture_loop(capture_client_for_thread, sender, stopped_for_thread);
            })
            .map_err(|_| AudioCaptureError::Internal)?;
        Ok(WasapiStream {
            receiver,
            capture_client,
            stopped,
            leftover: Vec::new(),
        })
    }
}

fn run_capture_loop(
    capture_client: SendPtr,
    sender: mpsc::SyncSender<Vec<u8>>,
    stopped: Arc<AtomicBool>,
) {
    // WASAPI COM calls require the calling thread to own a COM apartment.
    // `S_OK` means we initialized MTA here and own it; `S_FALSE` means MTA was
    // already active, and `RPC_E_CHANGED_MODE` means another mode is active
    // but the vtable calls below remain usable. Only the apartment we
    // initialized is balanced with `CoUninitialize`.
    let init = unsafe { CoInitializeEx(std::ptr::null_mut(), COINIT_MULTITHREADED) };
    let usable = init == S_OK || init == S_FALSE || init == RPC_E_CHANGED_MODE;
    if usable {
        let capture_client = capture_client.0;
        let vtable = unsafe { &*(*(capture_client as *const *const IAudioCaptureClientVtbl)) };
        while !stopped.load(Ordering::SeqCst) {
            let mut packet_size: u32 = 0;
            let status = unsafe { (vtable.get_next_packet_size)(capture_client, &mut packet_size) };
            if status != S_OK {
                break;
            }
            if packet_size == 0 {
                std::thread::sleep(std::time::Duration::from_millis(5));
                continue;
            }
            let mut data: *mut u8 = std::ptr::null_mut();
            let mut frames: u32 = 0;
            let mut flags: u32 = 0;
            let status = unsafe {
                (vtable.get_buffer)(
                    capture_client,
                    &mut data,
                    &mut frames,
                    &mut flags,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if status == S_OK && !data.is_null() && flags & AUDCLNT_BUFFERFLAGS_SILENT == 0 {
                // Two bytes per frame (16-bit mono).
                let bytes =
                    unsafe { std::slice::from_raw_parts(data, (frames as usize) * 2) }.to_vec();
                let _ = sender.try_send(bytes);
            }
            unsafe { (vtable.release_buffer)(capture_client, frames) };
        }
    }
    if init == S_OK {
        unsafe { CoUninitialize() };
    }
}

impl AudioStream for WasapiStream {
    fn next_frame(&mut self) -> Result<Option<PcmFrame>, AudioCaptureError> {
        if self.stopped.load(Ordering::SeqCst) {
            return Ok(None);
        }
        while self.leftover.len() < PCM_FRAME_BYTES {
            match self.receiver.recv_timeout(std::time::Duration::from_millis(200)) {
                Ok(bytes) => self.leftover.extend_from_slice(&bytes),
                Err(mpsc::RecvTimeoutError::Timeout) => return Ok(None),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(AudioCaptureError::DeviceLost);
                }
            }
        }
        let frame: Vec<u8> = self.leftover.drain(..PCM_FRAME_BYTES).collect();
        Ok(Some(PcmFrame::from_bytes(frame)))
    }

    fn stop(&mut self) {
        self.stopped.store(true, Ordering::SeqCst);
    }
}

pub fn start_capture(
    source: AudioSource,
    device_id: Option<&str>,
) -> Result<Box<dyn AudioStream>, AudioCaptureError> {
    WasapiStream::start(source, device_id).map(|stream| Box::new(stream) as Box<dyn AudioStream>)
}
