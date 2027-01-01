//! Native window capture. Each backend owns the pixels and passes masked
//! thumbnails and encoded samples through the same admission and timing rules.

use super::capture::{
    Capture, CaptureError, Event, Format, Handle, MAX_MASKS, Picked, Stream, StreamAction,
    StreamConfig, Token,
};
use super::clock::SourceClock;
use std::ffi::{CString, c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::mpsc::SyncSender;

// Mirror PickerText in capture.cpp. The dialog reads these NUL-terminated
// UTF-16 strings synchronously and never stores them in a selected target.
#[cfg(windows)]
#[repr(C)]
struct PickerText {
    title: *const u16,
    hint: *const u16,
    select: *const u16,
    cancel: *const u16,
}

#[cfg(windows)]
fn picker_labels(language: &str) -> Result<[Vec<u16>; 4], CaptureError> {
    let label = |key| {
        crate::shell::native_text(language, key)
            .map(|text| text.encode_utf16().chain([0]).collect())
            .ok_or(CaptureError::Invalid)
    };
    Ok([
        label("native.pickerTitle")?,
        label("native.pickerHint")?,
        label("native.pickerSelect")?,
        label("native.pickerCancel")?,
    ])
}

#[cfg(all(test, windows))]
#[test]
fn picker_uses_the_complete_menu_catalog_as_terminated_utf16() {
    let menus: serde_json::Value =
        serde_json::from_str(include_str!(concat!(env!("OUT_DIR"), "/menus.json"))).unwrap();
    for (tag, menu) in menus.as_object().unwrap() {
        let labels = picker_labels(tag).unwrap();
        for (field, text) in ["Title", "Hint", "Select", "Cancel"]
            .into_iter()
            .zip(labels)
        {
            let content = text.strip_suffix(&[0]).unwrap();
            assert!(!content.contains(&0));
            assert_eq!(
                String::from_utf16(content).unwrap(),
                menu[format!("native.picker{field}")],
                "{tag}: {field}"
            );
        }
    }
    assert_eq!(picker_labels(""), Err(CaptureError::Invalid));
}

#[repr(C)]
struct RawLayout {
    width: u32,
    height: u32,
    count: u32,
    rects: [[u32; 4]; MAX_MASKS],
}

/// Mirrors `hhh_sink` in capture.m.
#[repr(C)]
struct Sink {
    ctx: *const c_void,
    arrive: extern "C" fn(*const c_void, i64) -> i64,
    layout: extern "C" fn(*const c_void, u32, u32, *mut RawLayout) -> i32,
    decide: extern "C" fn(*const c_void, i64, *const u8, usize) -> u32,
    confirm: extern "C" fn(*const c_void, i32) -> u32,
    format: extern "C" fn(*const c_void, *const u8, usize, u32, u32, i32),
    sample: extern "C" fn(*const c_void, i64, i32, *const u8, usize),
    event: extern "C" fn(*const c_void, u32, i64, i64),
    release: extern "C" fn(*const c_void),
    inspect_image: extern "C" fn(*const c_void, i64, *const u8, usize) -> i32,
    image_pixels: extern "C" fn(*const c_void, i64, *const u8, u32, u32, usize),
    image_idle: extern "C" fn(*const c_void) -> i32,
    #[cfg(target_os = "macos")]
    console_active: extern "C" fn() -> i32,
}

/// Mirrors `hhh_config` in capture.m.
#[repr(C)]
struct RawConfig {
    stills: i32,
    frame_interval_us: i64,
    confirm_us: i64,
    measure_us: i64,
    images: i32,
    video_interval_us: i64,
}

// The frameworks capture.m uses, linked only with this module.
#[cfg(target_os = "macos")]
#[link(name = "ScreenCaptureKit", kind = "framework")]
unsafe extern "C" {}
#[cfg(target_os = "macos")]
#[link(name = "VideoToolbox", kind = "framework")]
unsafe extern "C" {}
#[cfg(target_os = "macos")]
#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {}
#[cfg(target_os = "macos")]
#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {}
#[cfg(target_os = "macos")]
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {}
#[cfg(target_os = "macos")]
#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {}

unsafe extern "C" {
    fn hhh_media_pick(
        excluded: *const *const c_char,
        count: usize,
        #[cfg(target_os = "macos")] max_streams: usize,
        #[cfg(windows)] text: *const PickerText,
        token: *mut u64,
        app: *mut u8,
        capacity: usize,
        written: *mut usize,
    ) -> i32;
    fn hhh_media_discard(token: u64);
    fn hhh_media_start(
        token: u64,
        config: *const RawConfig,
        sink: *const Sink,
        status: *mut i32,
        code: *mut i64,
    ) -> *mut c_void;
    #[cfg(target_os = "macos")]
    fn hhh_media_first_frame(handle: *mut c_void);
    fn hhh_media_stop(handle: *mut c_void);
    fn hhh_media_footprint() -> u64;
    #[cfg(target_os = "macos")]
    fn mach_absolute_time() -> u64;
    #[cfg(target_os = "macos")]
    fn mach_timebase_info(info: *mut [u32; 2]) -> i32;
}

/// Results of `hhh_media_pick` and `hhh_media_start`.
fn status(status: i32, code: i64) -> Result<(), CaptureError> {
    Err(match status {
        0 => return Ok(()),
        1 => CaptureError::Cancelled,
        2 => CaptureError::Unsupported,
        3 if code == -3801 => CaptureError::Permission,
        3 => CaptureError::Refused,
        4 => CaptureError::Busy,
        6 => CaptureError::Expired,
        8 => CaptureError::Blocked,
        _ => CaptureError::Failed(if code != 0 { code } else { -i64::from(status) }),
    })
}

#[cfg(windows)]
pub(super) fn supported() -> bool {
    unsafe extern "C" {
        fn hhh_media_supported() -> i32;
    }
    // SAFETY: the probe takes no arguments and retains no resources.
    std::thread::Builder::new()
        .name("media-probe".into())
        .spawn(|| unsafe { hhh_media_supported() != 0 })
        .is_ok_and(|worker| worker.join().unwrap_or(false))
}

#[cfg(windows)]
fn host_clock(anchor_us: i64) -> Option<SourceClock> {
    unsafe extern "C" {
        fn hhh_media_tick() -> i64;
    }
    // SAFETY: reads the same QPC time base as SystemRelativeTime, in microseconds.
    let now = unsafe { hhh_media_tick() };
    if now <= 0 {
        return None;
    }
    SourceClock::new(anchor_us, now, 1_000_000)
}

/// The host clock that ScreenCaptureKit stamps frames with, anchored now.
#[cfg(target_os = "macos")]
fn host_clock(anchor_us: i64) -> Option<SourceClock> {
    let mut base = [0u32; 2];
    // SAFETY: both calls only read the kernel clock into local memory.
    let (tick, ok) = unsafe { (mach_absolute_time(), mach_timebase_info(&mut base) == 0) };
    let [numer, denom] = base;
    if !ok || numer == 0 {
        return None;
    }
    let per_second = 1_000_000_000i64 * i64::from(denom) / i64::from(numer);
    SourceClock::new(anchor_us, i64::try_from(tick).ok()?, per_second)
}

/// Physical memory used by this process.
pub fn footprint() -> u64 {
    // SAFETY: fills a local struct from task_info.
    unsafe { hhh_media_footprint() }
}

fn stream<'a>(ctx: *const c_void) -> &'a Stream {
    // SAFETY: ctx comes from Arc::into_raw and stays valid until `release`,
    // after which the native side makes no further calls.
    unsafe { &*ctx.cast::<Stream>() }
}

/// A panic must not cross the native boundary; the callback then answers as if
/// the frame were refused.
fn guard<T>(fallback: T, f: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(fallback)
}

fn bytes<'a>(data: *const u8, len: usize) -> &'a [u8] {
    if data.is_null() || len == 0 {
        &[]
    } else {
        // SAFETY: the native side passes a live buffer of `len` bytes for
        // the duration of the call.
        unsafe { std::slice::from_raw_parts(data, len) }
    }
}

extern "C" fn arrive(ctx: *const c_void, tick: i64) -> i64 {
    guard(-1, || stream(ctx).arrive(tick).unwrap_or(-1))
}

extern "C" fn layout(ctx: *const c_void, width: u32, height: u32, out: *mut RawLayout) -> i32 {
    guard(0, || {
        let Some(layout) = stream(ctx).layout(width, height) else {
            return 0;
        };
        let mut raw = RawLayout {
            width: layout.width,
            height: layout.height,
            count: layout.rects.len() as u32,
            rects: [[0; 4]; MAX_MASKS],
        };
        raw.rects[..layout.rects.len()].copy_from_slice(&layout.rects);
        // SAFETY: out points to the caller's hhh_layout.
        unsafe { out.write(raw) };
        1
    })
}

extern "C" fn decide(ctx: *const c_void, pts: i64, thumb: *const u8, len: usize) -> u32 {
    guard(0, || stream(ctx).decide(pts, bytes(thumb, len)))
}

extern "C" fn inspect_image(ctx: *const c_void, pts: i64, thumb: *const u8, len: usize) -> i32 {
    guard(0, || {
        i32::from(stream(ctx).inspect_image(pts, bytes(thumb, len)))
    })
}

extern "C" fn image_pixels(
    ctx: *const c_void,
    pts: i64,
    data: *const u8,
    w: u32,
    h: u32,
    pitch: usize,
) {
    guard((), || {
        let len = pitch
            .checked_mul(h as usize)
            .filter(|&len| len <= isize::MAX as usize)
            .unwrap_or(0);
        stream(ctx).image_pixels(pts, bytes(data, len), w as usize, h as usize, pitch);
    })
}

extern "C" fn image_idle(ctx: *const c_void) -> i32 {
    guard(0, || i32::from(stream(ctx).image_idle()))
}

#[cfg(target_os = "macos")]
extern "C" fn console_active() -> i32 {
    guard(0, || i32::from(crate::macos::console::console().is_ok()))
}

extern "C" fn confirm(ctx: *const c_void, stop: i32) -> u32 {
    guard(0, || stream(ctx).confirm(stop != 0))
}

extern "C" fn format(ctx: *const c_void, avcc: *const u8, len: usize, w: u32, h: u32, hw: i32) {
    guard((), || {
        stream(ctx).format(Format {
            avcc: bytes(avcc, len).to_vec(),
            width: w,
            height: h,
            hardware: hw != 0,
        })
    })
}

extern "C" fn sample(ctx: *const c_void, pts: i64, key: i32, data: *const u8, len: usize) {
    guard((), || {
        stream(ctx).sample(pts, key != 0, bytes(data, len).to_vec())
    })
}

extern "C" fn event(ctx: *const c_void, kind: u32, tick: i64, code: i64) {
    guard((), || stream(ctx).event(kind, tick, code))
}

extern "C" fn release(ctx: *const c_void) {
    // SAFETY: balances the Arc::into_raw made when the sink was built.
    drop(unsafe { Arc::from_raw(ctx.cast::<Stream>()) });
}

fn sink(stream: &Arc<Stream>) -> Sink {
    Sink {
        ctx: Arc::into_raw(stream.clone()).cast(),
        arrive,
        layout,
        decide,
        confirm,
        format,
        sample,
        event,
        release,
        inspect_image,
        image_pixels,
        image_idle,
        #[cfg(target_os = "macos")]
        console_active,
    }
}

fn config(stream: &Stream) -> RawConfig {
    let mode = stream.mode();
    RawConfig {
        stills: i32::from(mode.stills()),
        frame_interval_us: mode.frame_interval_us(),
        confirm_us: mode.confirm_us(),
        measure_us: mode.measure_us(),
        images: i32::from(mode.images()),
        video_interval_us: mode.video().map_or(0, |v| v.frame_interval_us()),
    }
}

struct Native(*mut c_void);
// SAFETY: only the owner invokes these operations, on any thread.
unsafe impl Send for Native {}

impl Native {
    fn control(&mut self, action: StreamAction) {
        // SAFETY: Handle owns a successful start. FirstFrame borrows the
        // stream before Drop, which releases it exactly once.
        unsafe {
            match action {
                StreamAction::FirstFrame => {
                    #[cfg(target_os = "macos")]
                    hhh_media_first_frame(self.0);
                }
                StreamAction::Stop => hhh_media_stop(self.0),
            }
        }
    }
}

pub struct Platform;
#[cfg(all(test, target_os = "macos"))]
pub use Platform as Mac;

impl Capture for Platform {
    fn discard(&self, token: Token) {
        // SAFETY: removes only the matching, unclaimed native selection.
        unsafe { hhh_media_discard(token.0) }
    }

    fn pick(&self, excluded: &[&str]) -> Result<Picked, CaptureError> {
        let ids: Vec<CString> = excluded
            .iter()
            .map(|id| CString::new(*id).map_err(|_| CaptureError::Invalid))
            .collect::<Result<_, _>>()?;
        let pointers: Vec<*const c_char> = ids.iter().map(|id| id.as_ptr()).collect();
        let mut app = [0u8; 320];
        let (mut token, mut written) = (0, 0);
        // Snapshot the tray's selected language once. A later menu switch
        // cannot invalidate these buffers while the modal picker is open.
        #[cfg(windows)]
        let [title, hint, select, cancel] = picker_labels(crate::shell::language())?;
        // SAFETY: the strings and output slots outlive the blocking call.
        let result = unsafe {
            hhh_media_pick(
                pointers.as_ptr(),
                pointers.len(),
                #[cfg(target_os = "macos")]
                super::service::MAX_WINDOWS,
                #[cfg(windows)]
                &PickerText {
                    title: title.as_ptr(),
                    hint: hint.as_ptr(),
                    select: select.as_ptr(),
                    cancel: cancel.as_ptr(),
                },
                &mut token,
                app.as_mut_ptr(),
                app.len(),
                &mut written,
            )
        };
        status(result, 0)?;
        Ok(Picked {
            token: Token(token),
            app: app
                .get(..written)
                .and_then(|bytes| std::str::from_utf8(bytes).ok())
                .filter(|name| !name.is_empty())
                .map(str::to_owned),
        })
    }

    fn start(
        &self,
        token: Token,
        config: StreamConfig,
        sink: SyncSender<Event>,
    ) -> Result<Handle, CaptureError> {
        // Anchor before the stream starts, so every frame is after it.
        let source = host_clock(config.clock.now_us()).ok_or(CaptureError::Failed(-1))?;
        let stream = Arc::new(Stream::new(config, source, sink)?);
        let raw = self::config(&stream);
        let callbacks = self::sink(&stream);
        let (mut result, mut code) = (0, 0);
        // SAFETY: the config and sink are copied by the call; on success the
        // native side owns the sink's Arc reference and releases it once.
        let handle = unsafe { hhh_media_start(token.0, &raw, &callbacks, &mut result, &mut code) };
        if handle.is_null() {
            // A worker that the OS still holds keeps the reference and
            // releases it when that call returns. The service revokes the
            // track's gate, so nothing it does later is admitted.
            let held = result == 8 && code != 0;
            if !held {
                // SAFETY: on any other failure the reference stays with the caller.
                drop(unsafe { Arc::from_raw(callbacks.ctx.cast::<Stream>()) });
            }
            status(result, code)?;
            return Err(CaptureError::Failed(code));
        }
        let mut native = Native(handle);
        Ok(Handle::new(
            stream,
            Box::new(move |action| native.control(action)),
        ))
    }
}

#[cfg(all(test, target_os = "macos"))]
#[path = "macos/tests.rs"]
pub(super) mod tests;
