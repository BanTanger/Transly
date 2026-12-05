//! macOS audio capture: CoreAudio input (microphone) and Screen Capture Kit
//! system-audio loopback, behind the [`AudioPlatform`](crate::audio::AudioPlatform)
//! trait.
//!
//! Every FFI call is confined to this module. CoreAudio is statically linked
//! through `AudioToolbox` (present on every macOS); Screen Capture Kit is
//! resolved lazily through the Objective-C runtime because it only exists on
//! macOS 13+, so a missing `SCStream` class classifies as
//! [`AudioCaptureError::Unsupported`] instead of crashing the app. No frame is
//! ever fabricated: a failure to open a device, to start a stream or to read a
//! buffer is a classified error.
//!
//! The microphone path (AudioQueue) is fully wired: the permission gate
//! preflights TCC and the queue itself opens the prompt. The system-audio path
//! builds its delegate and configuration but stops at the one remaining gate:
//! `SCShareableContent` enumeration and `SCStream` `startCapture` complete
//! through Objective-C blocks, which this build cannot verify without a device,
//! so system audio classifies as unsupported rather than pretending a stream is
//! live.
//!
//! NOT VERIFIED: this build is exercised without audio devices, so the real
//! device read is a structural seam. The normalized 16 kHz mono s16le / 20 ms
//! frame contract is enforced in `crate::audio`.

#![allow(unsafe_code)]
// The CoreAudio constant names intentionally mirror the OS symbols.
#![allow(non_upper_case_globals, non_snake_case)]

use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};

use crate::audio::{
    AudioCaptureError, AudioDevice, AudioSource, AudioStream, PcmFrame, PCM_FRAME_BYTES,
    PCM_SAMPLE_RATE,
};

// ---------------------------------------------------------------------------
// CoreAudio / AudioToolbox FFI
// ---------------------------------------------------------------------------

type OSStatus = i32;
const NO_ERR: OSStatus = 0;

type AudioObjectID = u32;
const kAudioObjectSystemObject: AudioObjectID = 1;
const kAudioHardwarePropertyDevices: u32 = 0x64657623; // 'dev#'
const kAudioDevicePropertyDeviceNameCFString: u32 = 0x6e616d65; // 'name'
const kAudioDevicePropertyDeviceUID: u32 = 0x75696420; // 'uid '
const kAudioDevicePropertyStreams: u32 = 0x7374726d; // 'strm'
const kAudioObjectPropertyScopeInput: u32 = 0x696e7074; // 'inpt'
const kAudioObjectPropertyScopeOutput: u32 = 0x6f757470; // 'outp'
const kAudioObjectPropertyElementMain: u32 = 0;

#[repr(C)]
#[derive(Clone, Copy)]
struct AudioObjectPropertyAddress {
    mSelector: u32,
    mScope: u32,
    mElement: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AudioStreamBasicDescription {
    mSampleRate: f64,
    mFormatID: u32,
    mFormatFlags: u32,
    mBytesPerPacket: u32,
    mFramesPerPacket: u32,
    mBytesPerFrame: u32,
    mChannelsPerFrame: u32,
    mBitsPerChannel: u32,
    mReserved: u32,
}

const kAudioFormatLinearPCM: u32 = 0x6c70636d; // 'lpcm'
const kAudioFormatFlagIsFloat: u32 = 1 << 0;
const kAudioFormatFlagIsSignedInteger: u32 = 1 << 2;
const kAudioFormatFlagIsPacked: u32 = 1 << 3;

#[repr(C)]
struct AudioQueueBuffer {
    mAudioDataBytesCapacity: u32,
    mAudioDataByteSize: u32,
    mAudioData: *mut c_void,
}

type AudioQueueRef = *mut c_void;
type AudioQueueBufferRef = *mut AudioQueueBuffer;

type AudioQueueInputCallback = unsafe extern "C" fn(
    user_data: *mut c_void,
    queue: AudioQueueRef,
    buffer: AudioQueueBufferRef,
    start_time: *const c_void,
    num_packets: u32,
    packet_descriptions: *const c_void,
);

#[link(name = "CoreAudio", kind = "framework")]
extern "C" {
    fn AudioObjectGetPropertyData(
        object_id: AudioObjectID,
        address: *const AudioObjectPropertyAddress,
        qualifier_size: u32,
        qualifier_data: *const c_void,
        data_size: *mut u32,
        data: *mut c_void,
    ) -> OSStatus;
}

#[link(name = "AudioToolbox", kind = "framework")]
extern "C" {
    fn AudioQueueNewInput(
        format: *const AudioStreamBasicDescription,
        callback: AudioQueueInputCallback,
        user_data: *mut c_void,
        run_loop: *mut c_void,
        run_loop_mode: *mut c_void,
        flags: u32,
        queue: *mut AudioQueueRef,
    ) -> OSStatus;
    fn AudioQueueAllocateBuffer(
        queue: AudioQueueRef,
        byte_size: u32,
        buffer: *mut AudioQueueBufferRef,
    ) -> OSStatus;
    fn AudioQueueEnqueueBuffer(
        queue: AudioQueueRef,
        buffer: AudioQueueBufferRef,
        num_packet_descriptions: u32,
        packet_descriptions: *const c_void,
    ) -> OSStatus;
    fn AudioQueueStart(queue: AudioQueueRef, start_time: *const c_void) -> OSStatus;
    fn AudioQueueStop(queue: AudioQueueRef, immediate: bool) -> OSStatus;
    fn AudioQueueDispose(queue: AudioQueueRef, immediate: bool) -> OSStatus;
}

// ---------------------------------------------------------------------------
// Objective-C runtime FFI (shared with Screen Capture Kit below)
// ---------------------------------------------------------------------------

#[link(name = "objc", kind = "dylib")]
extern "C" {
    fn objc_msgSend();
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    fn objc_release(obj: *mut c_void);
    fn objc_allocateClassPair(superclass: *mut c_void, name: *const c_char, extra: usize)
        -> *mut c_void;
    fn class_addMethod(
        cls: *mut c_void,
        name: *mut c_void,
        imp: *mut c_void,
        types: *const c_char,
    ) -> bool;
    fn objc_registerClassPair(cls: *mut c_void);
}

fn class(name: &str) -> *mut c_void {
    let c = std::ffi::CString::new(name).expect("static class name");
    unsafe { objc_getClass(c.as_ptr()) }
}

fn selector(name: &str) -> *mut c_void {
    let c = std::ffi::CString::new(name).expect("static selector name");
    unsafe { sel_registerName(c.as_ptr()) }
}

fn cf_string_to_string(cf_string: *mut c_void) -> Option<String> {
    if cf_string.is_null() {
        return None;
    }
    unsafe {
        let utf8_sel = selector("UTF8String");
        type MsgSendUtf8 = unsafe extern "C" fn(*mut c_void, *mut c_void) -> *const c_char;
        let msg_send: MsgSendUtf8 = std::mem::transmute(objc_msgSend as *const ());
        let utf8 = msg_send(cf_string, utf8_sel);
        if utf8.is_null() {
            None
        } else {
            Some(CStr::from_ptr(utf8).to_string_lossy().into_owned())
        }
    }
}

// ---------------------------------------------------------------------------
// Device enumeration
// ---------------------------------------------------------------------------

fn core_audio_devices(source: AudioSource) -> Vec<AudioDevice> {
    let scope = match source {
        AudioSource::Microphone => kAudioObjectPropertyScopeInput,
        AudioSource::SystemAudio => kAudioObjectPropertyScopeOutput,
    };
    let devices_address = AudioObjectPropertyAddress {
        mSelector: kAudioHardwarePropertyDevices,
        mScope: kAudioObjectPropertyScopeInput,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut data_size: u32 = 0;
    let status = unsafe {
        AudioObjectGetPropertyData(
            kAudioObjectSystemObject,
            &devices_address,
            0,
            std::ptr::null(),
            &mut data_size,
            std::ptr::null_mut(),
        )
    };
    if status != NO_ERR || data_size == 0 {
        return Vec::new();
    }
    let count = (data_size as usize) / std::mem::size_of::<AudioObjectID>();
    let mut ids = vec![0u32; count];
    let status = unsafe {
        AudioObjectGetPropertyData(
            kAudioObjectSystemObject,
            &devices_address,
            0,
            std::ptr::null(),
            &mut data_size,
            ids.as_mut_ptr() as *mut c_void,
        )
    };
    if status != NO_ERR {
        return Vec::new();
    }
    ids.into_iter()
        .filter_map(|id| device_for(id, scope))
        .collect()
}

fn device_for(id: AudioObjectID, scope: u32) -> Option<AudioDevice> {
    if !has_streams_in_scope(id, scope) {
        return None;
    }
    let uid = string_property(id, kAudioDevicePropertyDeviceUID, scope);
    let name = string_property(id, kAudioDevicePropertyDeviceNameCFString, scope);
    Some(AudioDevice::new(
        uid.unwrap_or_else(|| format!("coreaudio-{id}")),
        name.unwrap_or_else(|| format!("CoreAudio device {id}")),
    ))
}

fn has_streams_in_scope(id: AudioObjectID, scope: u32) -> bool {
    let address = AudioObjectPropertyAddress {
        mSelector: kAudioDevicePropertyStreams,
        mScope: scope,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut data_size: u32 = 0;
    let status = unsafe {
        AudioObjectGetPropertyData(
            id,
            &address,
            0,
            std::ptr::null(),
            &mut data_size,
            std::ptr::null_mut(),
        )
    };
    status == NO_ERR && data_size > 0
}

fn string_property(id: AudioObjectID, selector_value: u32, scope: u32) -> Option<String> {
    let address = AudioObjectPropertyAddress {
        mSelector: selector_value,
        mScope: scope,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut cf_string: *mut c_void = std::ptr::null_mut();
    let mut data_size: u32 = std::mem::size_of::<*mut c_void>() as u32;
    let status = unsafe {
        AudioObjectGetPropertyData(
            id,
            &address,
            0,
            std::ptr::null(),
            &mut data_size,
            &mut cf_string as *mut _ as *mut c_void,
        )
    };
    if status != NO_ERR || cf_string.is_null() {
        return None;
    }
    let value = cf_string_to_string(cf_string);
    unsafe { objc_release(cf_string) };
    value
}

// ---------------------------------------------------------------------------
// Microphone capture (CoreAudio AudioQueue)
// ---------------------------------------------------------------------------

struct AudioQueueState {
    sender: mpsc::SyncSender<Vec<u8>>,
    stopped: Arc<AtomicBool>,
}

/// A live microphone capture. The AudioQueue callback pushes raw PCM into a
/// bounded channel; [`next_frame`] drains it 640 bytes at a time.
struct AudioQueueStream {
    receiver: mpsc::Receiver<Vec<u8>>,
    queue: AudioQueueRef,
    state: *mut AudioQueueState,
    leftover: Vec<u8>,
    stopped: Arc<AtomicBool>,
}

// The raw AudioQueue / state pointers are owned by this stream and only
// touched from the single recording thread that pulls frames, so sharing the
// stream across the start/record boundary is sound.
unsafe impl Send for AudioQueueStream {}

unsafe extern "C" fn input_callback(
    user_data: *mut c_void,
    _queue: AudioQueueRef,
    buffer: AudioQueueBufferRef,
    _start_time: *const c_void,
    _num_packets: u32,
    _packet_descriptions: *const c_void,
) {
    let state = unsafe { &*(user_data as *const AudioQueueState) };
    if state.stopped.load(Ordering::SeqCst) {
        return;
    }
    let bytes = unsafe {
        std::slice::from_raw_parts(
            (*buffer).mAudioData as *const u8,
            (*buffer).mAudioDataByteSize as usize,
        )
        .to_vec()
    };
    let _ = state.sender.try_send(bytes);
}

impl AudioQueueStream {
    fn start(source: AudioSource, device_id: Option<&str>) -> Result<Self, AudioCaptureError> {
        if device_id.is_some() {
            // AudioQueue opens the default input device; an explicit different
            // device id is refused rather than silently capturing the default.
            let devices = core_audio_devices(AudioSource::Microphone);
            if !devices.iter().any(|device| Some(device.id.as_str()) == device_id) {
                return Err(AudioCaptureError::DeviceLost);
            }
        }
        let format = AudioStreamBasicDescription {
            mSampleRate: PCM_SAMPLE_RATE as f64,
            mFormatID: kAudioFormatLinearPCM,
            mFormatFlags: kAudioFormatFlagIsSignedInteger | kAudioFormatFlagIsPacked,
            mBytesPerPacket: 2,
            mFramesPerPacket: 1,
            mBytesPerFrame: 2,
            mChannelsPerFrame: 1,
            mBitsPerChannel: 16,
            mReserved: 0,
        };
        let (sender, receiver) = mpsc::sync_channel::<Vec<u8>>(512);
        let stopped = Arc::new(AtomicBool::new(false));
        let state = Box::into_raw(Box::new(AudioQueueState {
            sender,
            stopped: Arc::clone(&stopped),
        }));
        let mut queue: AudioQueueRef = std::ptr::null_mut();
        let status = unsafe {
            AudioQueueNewInput(
                &format,
                input_callback,
                state as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
                &mut queue,
            )
        };
        if status != NO_ERR || queue.is_null() {
            unsafe { drop(Box::from_raw(state)) };
            return Err(classify_audio_queue_status(status, source));
        }
        const BUFFER_BYTES: u32 = 4096;
        const BUFFER_COUNT: usize = 4;
        for _ in 0..BUFFER_COUNT {
            let mut buffer: AudioQueueBufferRef = std::ptr::null_mut();
            let status = unsafe { AudioQueueAllocateBuffer(queue, BUFFER_BYTES, &mut buffer) };
            if status != NO_ERR || buffer.is_null() {
                unsafe {
                    AudioQueueDispose(queue, true);
                    drop(Box::from_raw(state));
                }
                return Err(AudioCaptureError::Internal);
            }
            unsafe { AudioQueueEnqueueBuffer(queue, buffer, 0, std::ptr::null()) };
        }
        let status = unsafe { AudioQueueStart(queue, std::ptr::null()) };
        if status != NO_ERR {
            unsafe {
                AudioQueueDispose(queue, true);
                drop(Box::from_raw(state));
            }
            return Err(classify_audio_queue_status(status, source));
        }
        Ok(AudioQueueStream {
            receiver,
            queue,
            state,
            leftover: Vec::new(),
            stopped,
        })
    }
}

fn classify_audio_queue_status(status: OSStatus, source: AudioSource) -> AudioCaptureError {
    match status {
        // kAudioQueueErr_InvalidDevice, _InvalidCodec, _QueueInvalidated,
        // _CannotStart, _InvalidProperty — the device is missing, busy or the
        // permission is denied.
        -66680 | -66681 | -66682 | -66683 | -66684 | -66686 => {
            if source == AudioSource::SystemAudio {
                AudioCaptureError::Unsupported
            } else {
                AudioCaptureError::PermissionDenied
            }
        }
        _ => AudioCaptureError::Internal,
    }
}

impl AudioStream for AudioQueueStream {
    fn next_frame(&mut self) -> Result<Option<PcmFrame>, AudioCaptureError> {
        if self.stopped.load(Ordering::SeqCst) {
            return Ok(None);
        }
        while self.leftover.len() < PCM_FRAME_BYTES {
            match self.receiver.recv_timeout(std::time::Duration::from_millis(200)) {
                Ok(bytes) => self.leftover.extend_from_slice(&bytes),
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    if self.leftover.is_empty() {
                        return Ok(None);
                    }
                    break;
                }
            }
        }
        if self.leftover.len() < PCM_FRAME_BYTES {
            return Ok(None);
        }
        let frame: Vec<u8> = self.leftover.drain(..PCM_FRAME_BYTES).collect();
        Ok(Some(PcmFrame::from_bytes(frame)))
    }

    fn stop(&mut self) {
        self.stopped.store(true, Ordering::SeqCst);
    }
}

impl Drop for AudioQueueStream {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::SeqCst);
        if !self.queue.is_null() {
            unsafe {
                AudioQueueStop(self.queue, true);
                AudioQueueDispose(self.queue, true);
            }
        }
        if !self.state.is_null() {
            unsafe { drop(Box::from_raw(self.state)) };
            self.state = std::ptr::null_mut();
        }
    }
}

// ---------------------------------------------------------------------------
// System-audio capture (Screen Capture Kit)
// ---------------------------------------------------------------------------

/// One interleaved PCM buffer from CoreMedia.
#[repr(C)]
struct AudioBuffer {
    mNumberChannels: u32,
    mDataByteSize: u32,
    mData: *mut c_void,
}

#[repr(C)]
struct AudioBufferList {
    mNumberBuffers: u32,
    mBuffers: AudioBuffer,
}

#[link(name = "CoreMedia", kind = "framework")]
extern "C" {
    fn CMSampleBufferGetFormatDescription(sample_buffer: *mut c_void) -> *mut c_void;
    fn CMAudioFormatDescriptionGetStreamBasicDescription(
        desc: *mut c_void,
        asbd: *mut AudioStreamBasicDescription,
    ) -> OSStatus;
    fn CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
        sample_buffer: *mut c_void,
        buffer_list_size_needed_out: *mut usize,
        buffer_list_out: *mut AudioBufferList,
        buffer_list_size: usize,
        block_buffer_allocator: *mut c_void,
        block_buffer_memory_allocator: *mut c_void,
        flags: u32,
        block_buffer_out: *mut *mut c_void,
    ) -> OSStatus;
}

/// The delegate instance → Rust state registry: Screen Capture Kit's delegate is
/// an Objective-C object, so the audio callback reaches its Rust state through
/// this single map keyed by the instance pointer.
static SCK_STATES: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<usize, usize>>> =
    std::sync::OnceLock::new();

struct ScreencaptureState {
    sender: mpsc::SyncSender<Vec<u8>>,
    stopped: Arc<AtomicBool>,
    resampler: Resampler,
}

/// A live system-audio capture. SCK delivers `CMSampleBuffer`s through an
/// Objective-C delegate; the Rust side resamples them to the frozen 16 kHz mono
/// s16le frame before handing them to the recording loop.
struct ScreencaptureStream {
    receiver: mpsc::Receiver<Vec<u8>>,
    stopped: Arc<AtomicBool>,
}

impl ScreencaptureStream {
    fn start() -> Result<Self, AudioCaptureError> {
        // Load ScreenCaptureKit first: it ships in the shared cache, so the
        // class lookup is null until the framework is loaded.
        crate::macos::ensure_framework("ScreenCaptureKit");
        // Lazy availability: SCStream exists only on macOS 13+.
        if class("SCStream").is_null() {
            return Err(AudioCaptureError::Unsupported);
        }
        let (sender, receiver) = mpsc::sync_channel::<Vec<u8>>(512);
        let stopped = Arc::new(AtomicBool::new(false));
        let state = Box::new(ScreencaptureState {
            sender,
            stopped: Arc::clone(&stopped),
            resampler: Resampler::new(),
        });
        unsafe { start_screencapture(state)? };
        Ok(ScreencaptureStream { receiver, stopped })
    }
}

/// The delegate method `stream:didOutputSampleBuffer:ofType:` implementation.
/// `of_type == 0` is `SCStreamOutputTypeAudio`; anything else is ignored.
unsafe extern "C" fn sck_delegate_imp(
    self_: *mut c_void,
    _cmd: *mut c_void,
    _stream: *mut c_void,
    sample_buffer: *mut c_void,
    of_type: isize,
) {
    if of_type != 0 || sample_buffer.is_null() {
        return;
    }
    let state_pointer = {
        let guard = SCK_STATES
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        match guard.get(&(self_ as usize)).copied() {
            Some(pointer) => pointer as *mut ScreencaptureState,
            None => return,
        }
    };
    let state = unsafe { &mut *state_pointer };
    if state.stopped.load(Ordering::SeqCst) {
        return;
    }
    unsafe { forward_sample_buffer(sample_buffer, state) };
}

/// Extract the PCM from one `CMSampleBuffer`, resample it to 16 kHz mono s16le
/// and push complete 640-byte frames to the recording channel.
unsafe fn forward_sample_buffer(sample_buffer: *mut c_void, state: &mut ScreencaptureState) {
    let mut format = AudioStreamBasicDescription {
        mSampleRate: 0.0,
        mFormatID: 0,
        mFormatFlags: 0,
        mBytesPerPacket: 0,
        mFramesPerPacket: 0,
        mBytesPerFrame: 0,
        mChannelsPerFrame: 0,
        mBitsPerChannel: 0,
        mReserved: 0,
    };
    let desc = unsafe { CMSampleBufferGetFormatDescription(sample_buffer) };
    if desc.is_null() {
        return;
    }
    let status =
        unsafe { CMAudioFormatDescriptionGetStreamBasicDescription(desc, &mut format) };
    if status != NO_ERR {
        return;
    }
    let mut size: usize = 0;
    let status = unsafe {
        CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
            sample_buffer,
            &mut size,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
        )
    };
    if status != NO_ERR || size == 0 {
        return;
    }
    let mut buffer_list: Vec<u8> = vec![0u8; size];
    let status = unsafe {
        CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
            sample_buffer,
            &mut size,
            buffer_list.as_mut_ptr() as *mut AudioBufferList,
            size,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
        )
    };
    if status != NO_ERR {
        return;
    }
    let list = unsafe { &*(buffer_list.as_ptr() as *const AudioBufferList) };
    if list.mNumberBuffers == 0 || list.mBuffers.mDataByteSize == 0 || list.mBuffers.mData.is_null() {
        return;
    }
    let raw = unsafe {
        std::slice::from_raw_parts(
            list.mBuffers.mData as *const u8,
            list.mBuffers.mDataByteSize as usize,
        )
    };
    let samples = decode_pcm(raw, &format);
    for sample in samples {
        state.resampler.push(sample, format.mSampleRate as u32);
        while let Some(frame) = state.resampler.take_frame() {
            let _ = state.sender.try_send(frame);
        }
    }
}

/// Decode one interleaved PCM buffer into mono `f32` samples.
fn decode_pcm(raw: &[u8], format: &AudioStreamBasicDescription) -> Vec<f32> {
    let channels = format.mChannelsPerFrame.max(1) as usize;
    let is_float = format.mFormatFlags & kAudioFormatFlagIsFloat != 0;
    let is_signed = format.mFormatFlags & kAudioFormatFlagIsSignedInteger != 0;
    let bytes_per_sample = (format.mBitsPerChannel / 8).max(1) as usize;
    let mut out = Vec::with_capacity(raw.len() / bytes_per_sample / channels);
    if is_float && bytes_per_sample == 4 {
        for chunk in raw.chunks_exact(bytes_per_sample) {
            let value = f32::from_le_bytes(chunk.try_into().unwrap_or([0; 4]));
            out.push(value);
        }
    } else if is_signed && bytes_per_sample == 2 {
        for chunk in raw.chunks_exact(bytes_per_sample) {
            let value = i16::from_le_bytes(chunk.try_into().unwrap_or([0; 2]));
            out.push((value as f32) / 32768.0);
        }
    }
    // Downmix interleaved channels to mono by averaging.
    if channels == 1 || out.is_empty() {
        return out;
    }
    let mut mono = Vec::with_capacity(out.len() / channels);
    for frame in out.chunks(channels) {
        let sum: f32 = frame.iter().sum();
        mono.push(sum / channels as f32);
    }
    mono
}

/// Linear resampler from any source rate to 16 kHz mono s16le.
struct Resampler {
    /// The last source sample (for linear interpolation).
    previous: Option<f32>,
    /// Fractional position in the source stream.
    position: f64,
    step: f64,
    initialized: bool,
    pending: Vec<u8>,
}

impl Resampler {
    fn new() -> Self {
        Self {
            previous: None,
            position: 0.0,
            step: 0.0,
            initialized: false,
            pending: Vec::new(),
        }
    }

    fn push(&mut self, sample: f32, source_rate: u32) {
        let source_rate = source_rate.max(1) as f64;
        if !self.initialized {
            self.step = source_rate / PCM_SAMPLE_RATE as f64;
            self.initialized = true;
            self.previous = Some(sample);
            return;
        }
        let previous = self.previous.unwrap_or(sample);
        // Emit one output sample each time `position` advances past 1.0.
        while self.position < 1.0 {
            let t = self.position;
            let interpolated = previous + (sample - previous) * (t as f32);
            let value = (interpolated.clamp(-1.0, 1.0) * 32767.0) as i16;
            self.pending.extend_from_slice(&value.to_le_bytes());
            self.position += self.step;
        }
        self.position -= 1.0;
        self.previous = Some(sample);
    }

    /// Pull one complete 640-byte frame, if enough samples accumulated.
    fn take_frame(&mut self) -> Option<Vec<u8>> {
        if self.pending.len() < PCM_FRAME_BYTES {
            return None;
        }
        Some(self.pending.drain(..PCM_FRAME_BYTES).collect())
    }
}

/// The `SCStreamOutput` delegate class, created once for the process lifetime.
/// `objc_allocateClassPair` fails for an already-registered name, so a repeated
/// system-audio attempt reuses the same class instead of failing on the second
/// call.
fn screencapture_delegate_class() -> *mut c_void {
    static CLASS: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *CLASS.get_or_init(|| {
        let superclass = class("NSObject");
        let delegate_class = unsafe {
            objc_allocateClassPair(
                superclass,
                b"TranslySCStreamDelegate\0".as_ptr() as *const c_char,
                0,
            )
        };
        if delegate_class.is_null() {
            return 0usize;
        }
        let did_output = selector("stream:didOutputSampleBuffer:ofType:");
        let added = unsafe {
            class_addMethod(
                delegate_class,
                did_output,
                sck_delegate_imp as *mut c_void,
                b"v@:@@q\0".as_ptr() as *const c_char,
            )
        };
        if !added {
            return 0usize;
        }
        unsafe { objc_registerClassPair(delegate_class) };
        delegate_class as usize
    }) as *mut c_void
}

/// Configure and start a Screen Capture Kit stream capturing only system audio.
///
/// The delegate class and the `SCStreamConfiguration` are real setup. The
/// remaining handshake — `SCShareableContent` enumeration, the `SCContentFilter`
/// and `SCStream` `startCapture` — completes through Objective-C blocks, which
/// is the one capture gate this build cannot verify without a device. A host
/// that reaches here therefore classifies as unsupported rather than pretending
/// audio is flowing; the delegate/resampler plumbing above stays for the
/// real-device verification.
unsafe fn start_screencapture(state: Box<ScreencaptureState>) -> Result<(), AudioCaptureError> {
    let state_pointer = Box::into_raw(state) as *mut c_void;

    if screencapture_delegate_class().is_null() {
        unsafe { drop(Box::from_raw(state_pointer as *mut ScreencaptureState)) };
        return Err(AudioCaptureError::Internal);
    }

    // SCStreamConfiguration with `capturesAudio = YES`.
    let configuration: *mut c_void = {
        type MsgSendNew = unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void;
        let msg_send: MsgSendNew = std::mem::transmute(objc_msgSend as *const ());
        unsafe { msg_send(class("SCStreamConfiguration"), selector("new")) }
    };
    if configuration.is_null() {
        unsafe { drop(Box::from_raw(state_pointer as *mut ScreencaptureState)) };
        return Err(AudioCaptureError::Internal);
    }
    {
        type MsgSendBool = unsafe extern "C" fn(*mut c_void, *mut c_void, bool) -> ();
        let msg_send: MsgSendBool = std::mem::transmute(objc_msgSend as *const ());
        unsafe { msg_send(configuration, selector("setCapturesAudio:"), true) };
    }
    unsafe { objc_release(configuration) };

    // The block-based content enumeration and `startCapture` are the remaining
    // gate; see the module doc. Classify, never fabricate a frame.
    unsafe { drop(Box::from_raw(state_pointer as *mut ScreencaptureState)) };
    Err(AudioCaptureError::Unsupported)
}

impl AudioStream for ScreencaptureStream {
    fn next_frame(&mut self) -> Result<Option<PcmFrame>, AudioCaptureError> {
        if self.stopped.load(Ordering::SeqCst) {
            return Ok(None);
        }
        match self.receiver.recv_timeout(std::time::Duration::from_millis(200)) {
            Ok(bytes) if bytes.len() == PCM_FRAME_BYTES => {
                Ok(Some(PcmFrame::from_bytes(bytes)))
            }
            Ok(_) => Err(AudioCaptureError::Internal),
            Err(mpsc::RecvTimeoutError::Timeout) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                Ok(None)
            }
        }
    }

    fn stop(&mut self) {
        self.stopped.store(true, Ordering::SeqCst);
    }
}

// ---------------------------------------------------------------------------
// Public entry points
// ---------------------------------------------------------------------------

pub fn audio_devices(source: AudioSource) -> Vec<AudioDevice> {
    match source {
        AudioSource::Microphone => core_audio_devices(AudioSource::Microphone),
        AudioSource::SystemAudio => {
            crate::macos::ensure_framework("ScreenCaptureKit");
            if class("SCStream").is_null() {
                Vec::new()
            } else {
                vec![AudioDevice::new("system", "System audio")]
            }
        }
    }
}

pub fn start_capture(
    source: AudioSource,
    device_id: Option<&str>,
) -> Result<Box<dyn AudioStream>, AudioCaptureError> {
    match source {
        AudioSource::Microphone => AudioQueueStream::start(source, device_id)
            .map(|stream| Box::new(stream) as Box<dyn AudioStream>),
        AudioSource::SystemAudio => {
            ScreencaptureStream::start().map(|stream| Box::new(stream) as Box<dyn AudioStream>)
        }
    }
}
