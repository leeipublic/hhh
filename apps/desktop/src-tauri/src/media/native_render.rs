//! Native video processing for both platforms. Only encoded samples cross
//! this interface in production. The player has its own native surface.

use super::clock::{Span, Us};
use super::player::Surface;
use super::render::{self, EncodedSample, Engine, Layer, Output, Probe, SampleSource, TrackInfo};
use std::ffi::{CString, c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};

#[repr(C)]
struct Dec {
    _private: [u8; 0],
}
#[repr(C)]
struct Enc {
    _private: [u8; 0],
}
#[repr(C)]
struct Mp4 {
    _private: [u8; 0],
}
#[repr(C)]
struct PlayerHandle {
    _private: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CRect {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

#[repr(C)]
struct CLayer {
    dec: *mut Dec,
    pts: i64,
    dst: CRect,
    src: CRect,
}

type SampleFn = unsafe extern "C" fn(*mut c_void, *const u8, usize, i64, i64, c_int) -> c_int;

// The frameworks render.m uses, linked only by this build.
#[cfg(target_os = "macos")]
#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {}
#[cfg(target_os = "macos")]
#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {}
#[cfg(target_os = "macos")]
#[link(name = "CoreImage", kind = "framework")]
unsafe extern "C" {}
#[cfg(target_os = "macos")]
#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {}
#[cfg(target_os = "macos")]
#[link(name = "QuartzCore", kind = "framework")]
unsafe extern "C" {}
#[cfg(target_os = "macos")]
#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {}

#[cfg_attr(target_os = "macos", link(name = "VideoToolbox", kind = "framework"))]
unsafe extern "C" {
    fn hhh_dec_new(avcc: *const u8, len: usize) -> *mut Dec;
    fn hhh_dec_decode(
        dec: *mut Dec,
        data: *const u8,
        len: usize,
        pts: i64,
        duration: i64,
        key: c_int,
        show: c_int,
    ) -> c_int;
    fn hhh_dec_wait(dec: *mut Dec) -> c_int;
    fn hhh_dec_pixel(dec: *mut Dec, x: u32, y: u32, out: *mut u8) -> c_int;
    fn hhh_dec_free(dec: *mut Dec);

    fn hhh_enc_new(width: u32, height: u32, fps: u32, bitrate: u32, keyframe: u32) -> *mut Enc;
    fn hhh_enc_frame(
        enc: *mut Enc,
        layers: *const CLayer,
        count: usize,
        pts: i64,
        duration: i64,
        out: SampleFn,
        ctx: *mut c_void,
    ) -> c_int;
    fn hhh_enc_solid(
        enc: *mut Enc,
        rgb: u32,
        number: u32,
        noise: u32,
        pts: i64,
        duration: i64,
        out: SampleFn,
        ctx: *mut c_void,
    ) -> c_int;
    fn hhh_enc_finish(enc: *mut Enc, out: SampleFn, ctx: *mut c_void) -> c_int;
    fn hhh_enc_avcc(enc: *mut Enc, out: *mut u8, limit: usize) -> usize;
    fn hhh_enc_free(enc: *mut Enc);

    fn hhh_mp4_new(path: *const c_char, avcc: *const u8, len: usize) -> *mut Mp4;
    fn hhh_mp4_add(
        mp4: *mut Mp4,
        data: *const u8,
        len: usize,
        pts: i64,
        duration: i64,
        key: c_int,
    ) -> c_int;
    fn hhh_mp4_finish(mp4: *mut Mp4) -> c_int;
    fn hhh_mp4_free(mp4: *mut Mp4);
    fn hhh_mp4_inspect(
        path: *const c_char,
        frames: *mut i64,
        duration: *mut i64,
        width: *mut u32,
        height: *mut u32,
    ) -> c_int;

    fn hhh_player_new(window: c_int, title: *const c_char) -> *mut PlayerHandle;
    fn hhh_player_format(player: *mut PlayerHandle, avcc: *const u8, len: usize) -> c_int;
    fn hhh_player_flush(player: *mut PlayerHandle);
    fn hhh_player_enqueue(
        player: *mut PlayerHandle,
        data: *const u8,
        len: usize,
        pts: i64,
        duration: i64,
        key: c_int,
        show: c_int,
    ) -> c_int;
    fn hhh_player_set_clock(player: *mut PlayerHandle, at: i64, rate: f32);
    fn hhh_player_clock(player: *mut PlayerHandle, at: *mut i64, rate: *mut f32) -> c_int;
    fn hhh_player_ready(player: *mut PlayerHandle) -> c_int;
    fn hhh_player_status(player: *mut PlayerHandle) -> c_int;
    fn hhh_player_free(player: *mut PlayerHandle);
}

/// Passes encoded samples from a native call back to a Rust closure.
struct Sink<'a> {
    out: &'a mut dyn FnMut(EncodedSample) -> Result<(), String>,
    error: Option<String>,
}

unsafe extern "C" fn take(
    ctx: *mut c_void,
    data: *const u8,
    len: usize,
    pts: i64,
    duration: i64,
    key: c_int,
) -> c_int {
    // SAFETY: `ctx` is the `Sink` borrowed for the duration of the native
    // call that invokes this, on the same thread; `data` holds `len` bytes.
    let sink = unsafe { &mut *ctx.cast::<Sink>() };
    let data = unsafe { std::slice::from_raw_parts(data, len) }.to_vec();
    let sample = EncodedSample {
        pts_us: pts,
        duration_us: duration,
        key: key != 0,
        data,
    };
    match (sink.out)(sample) {
        Ok(()) => 0,
        Err(e) => {
            sink.error = Some(e);
            1
        }
    }
}

fn with_sink(
    out: &mut dyn FnMut(EncodedSample) -> Result<(), String>,
    call: impl FnOnce(SampleFn, *mut c_void) -> c_int,
) -> Result<(), String> {
    let mut sink = Sink { out, error: None };
    let status = call(take, (&raw mut sink).cast());
    match (status, sink.error) {
        (_, Some(e)) => Err(e),
        (0, None) => Ok(()),
        (-4, None) => Err("a picture could not be decoded".into()),
        (status, None) => Err(format!("encoder error {status}")),
    }
}

/// An H.264 decoder holding its current picture.
pub struct Decoder(NonNull<Dec>);

// SAFETY: a decoder is used by one thread at a time; VideoToolbox sessions
// may move between threads.
unsafe impl Send for Decoder {}

impl Decoder {
    pub fn new(avcc: &[u8]) -> Result<Self, String> {
        // SAFETY: the record is read during the call only.
        NonNull::new(unsafe { hhh_dec_new(avcc.as_ptr(), avcc.len()) })
            .map(Self)
            .ok_or_else(|| "unsupported video format".into())
    }

    /// Queues a sample; `show` makes its picture current once decoded.
    pub fn decode(&mut self, sample: &EncodedSample, show: bool) -> Result<(), String> {
        // SAFETY: the sample is copied before the call returns.
        let status = unsafe {
            hhh_dec_decode(
                self.0.as_ptr(),
                sample.data.as_ptr(),
                sample.data.len(),
                sample.pts_us,
                sample.duration_us,
                c_int::from(sample.key),
                c_int::from(show),
            )
        };
        if status < 0 {
            return Err(format!("decode error {status}"));
        }
        Ok(())
    }

    /// Waits for queued samples and makes the last shown picture current;
    /// whether there is one.
    pub fn wait(&mut self) -> Result<bool, String> {
        // SAFETY: the handle is live.
        match unsafe { hhh_dec_wait(self.0.as_ptr()) } {
            status if status < 0 => Err(format!("decode error {status}")),
            status => Ok(status == 1),
        }
    }

    /// One BGRA pixel of the current picture.
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        let mut out = [0u8; 4];
        // SAFETY: `out` has room for four bytes.
        (unsafe { hhh_dec_pixel(self.0.as_ptr(), x, y, out.as_mut_ptr()) } == 1).then_some(out)
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: freed once, here.
        unsafe { hhh_dec_free(self.0.as_ptr()) }
    }
}

/// Composites decoded pictures and encodes H.264 without B-frames.
pub struct Encoder(NonNull<Enc>);

// SAFETY: as for `Decoder`.
unsafe impl Send for Encoder {}

/// About 0.15 bits a pixel at 30 fps: 9.3 Mbit/s at 1080p. Timelapse
/// frames differ a lot from one to the next.
pub fn bitrate(width: u32, height: u32, fps: u32) -> u32 {
    let bits = u64::from(width) * u64::from(height) * u64::from(fps) * 15 / 100;
    u32::try_from(bits).unwrap_or(u32::MAX).max(500_000)
}

impl Encoder {
    /// Keyframes every two seconds.
    pub fn new(width: u32, height: u32, fps: u32) -> Result<Self, String> {
        // SAFETY: plain values.
        NonNull::new(unsafe {
            hhh_enc_new(width, height, fps, bitrate(width, height, fps), fps * 2)
        })
        .map(Self)
        .ok_or_else(|| "the video encoder is not available".into())
    }

    fn frame(
        &mut self,
        layers: &[CLayer],
        pts: Us,
        duration: Us,
        out: &mut dyn FnMut(EncodedSample) -> Result<(), String>,
    ) -> Result<(), String> {
        with_sink(out, |f, ctx| {
            // SAFETY: layers and their decoders are live during the call.
            unsafe {
                hhh_enc_frame(
                    self.0.as_ptr(),
                    layers.as_ptr(),
                    layers.len(),
                    pts,
                    duration,
                    f,
                    ctx,
                )
            }
        })
    }

    /// Encodes a colour (`0xRRGGBB`), varied per pixel by up to `noise`,
    /// with `number` drawn as 16 black or white blocks along the top
    /// eighth; for synthetic streams.
    pub fn solid(
        &mut self,
        rgb: u32,
        number: u32,
        noise: u32,
        pts: Us,
        duration: Us,
        out: &mut dyn FnMut(EncodedSample) -> Result<(), String>,
    ) -> Result<(), String> {
        with_sink(out, |f, ctx| {
            // SAFETY: the handle is live.
            unsafe { hhh_enc_solid(self.0.as_ptr(), rgb, number, noise, pts, duration, f, ctx) }
        })
    }

    /// Flushes the encoder and returns the stream's `avcC`.
    pub fn finish(
        &mut self,
        out: &mut dyn FnMut(EncodedSample) -> Result<(), String>,
    ) -> Result<Vec<u8>, String> {
        with_sink(out, |f, ctx| {
            // SAFETY: the handle is live.
            unsafe { hhh_enc_finish(self.0.as_ptr(), f, ctx) }
        })?;
        let mut avcc = vec![0; 4096];
        // SAFETY: the buffer is `avcc.len()` bytes.
        let len = unsafe { hhh_enc_avcc(self.0.as_ptr(), avcc.as_mut_ptr(), avcc.len()) };
        if len == 0 {
            return Err("the encoder produced nothing".into());
        }
        avcc.truncate(len);
        Ok(avcc)
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: freed once, here.
        unsafe { hhh_enc_free(self.0.as_ptr()) }
    }
}

fn rect(r: super::edit::Rect) -> CRect {
    CRect {
        x: r.x,
        y: r.y,
        w: r.w,
        h: r.h,
    }
}

/// The render engine: one decoder per lane and one encoder.
pub struct Native {
    lanes: Vec<Option<Decoder>>,
    encoder: Encoder,
}

impl Native {
    pub fn new(output: &Output) -> Result<Self, String> {
        Ok(Self {
            lanes: Vec::new(),
            encoder: Encoder::new(output.width, output.height, output.fps)?,
        })
    }

    fn lane(&mut self, lane: usize) -> Result<&mut Decoder, String> {
        self.lanes
            .get_mut(lane)
            .and_then(Option::as_mut)
            .ok_or_else(|| format!("lane {lane} is not open"))
    }
}

impl Engine for Native {
    fn open_lane(&mut self, lane: usize, avcc: &[u8]) -> Result<(), String> {
        if self.lanes.len() <= lane {
            self.lanes.resize_with(lane + 1, || None);
        }
        // A decoder that failed after its last drawn picture still fails
        // the render.
        if let Some(mut old) = self.lanes[lane].take() {
            old.wait()?;
        }
        self.lanes[lane] = Some(Decoder::new(avcc)?);
        Ok(())
    }

    fn decode(&mut self, lane: usize, sample: &EncodedSample, show: bool) -> Result<(), String> {
        self.lane(lane)?.decode(sample, show)
    }

    fn frame(
        &mut self,
        pts_us: Us,
        duration_us: Us,
        layers: &[Layer],
        out: &mut dyn FnMut(EncodedSample) -> Result<(), String>,
    ) -> Result<(), String> {
        let layers: Vec<CLayer> = layers
            .iter()
            .map(|layer| {
                let dec = self.lanes.get(layer.lane).and_then(Option::as_ref);
                let dec = dec.ok_or_else(|| format!("lane {} is not open", layer.lane))?;
                Ok(CLayer {
                    dec: dec.0.as_ptr(),
                    pts: layer.picture,
                    dst: rect(layer.place.dst),
                    src: rect(layer.place.src),
                })
            })
            .collect::<Result<_, String>>()?;
        self.encoder.frame(&layers, pts_us, duration_us, out)
    }

    fn finish(
        &mut self,
        out: &mut dyn FnMut(EncodedSample) -> Result<(), String>,
    ) -> Result<Vec<u8>, String> {
        for dec in self.lanes.iter_mut().flatten() {
            dec.wait()?;
        }
        self.encoder.finish(out)
    }
}

/// Decodes results for [`render::verify`].
#[derive(Default)]
pub struct NativeProbe(Option<Decoder>);

impl Probe for NativeProbe {
    fn open(&mut self, avcc: &[u8]) -> Result<(), String> {
        self.0 = Some(Decoder::new(avcc)?);
        Ok(())
    }

    fn decode(&mut self, sample: &EncodedSample, show: bool) -> Result<bool, String> {
        let dec = self.0.as_mut().ok_or("not open")?;
        dec.decode(sample, show)?;
        if show { dec.wait() } else { Ok(false) }
    }
}

#[cfg(windows)]
#[unsafe(no_mangle)]
unsafe extern "C" fn hhh_avcc_size(data: *const u8, len: usize, w: *mut u32, h: *mut u32) -> c_int {
    if data.is_null() || w.is_null() || h.is_null() || len > 1 << 20 {
        return 0;
    }
    // SAFETY: the native MP4 writer passes a live configuration and two output slots.
    let Some((width, height)) = render::avcc_size(unsafe { std::slice::from_raw_parts(data, len) })
    else {
        return 0;
    };
    unsafe {
        *w = width;
        *h = height;
    }
    1
}

#[cfg(windows)]
fn c_path(path: &Path) -> Result<CString, String> {
    CString::new(path.to_str().ok_or("bad path")?).map_err(|_| "bad path".into())
}

#[cfg(target_os = "macos")]
fn c_path(path: &Path) -> Result<CString, String> {
    use std::os::unix::ffi::OsStrExt;
    CString::new(path.as_os_str().as_bytes()).map_err(|_| "bad path".into())
}

/// What an MP4 holds, read back by the native backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mp4Info {
    pub frames: u64,
    pub duration_us: Us,
    pub width: u32,
    pub height: u32,
}

pub fn inspect_mp4(path: &Path) -> Result<Mp4Info, String> {
    let path = c_path(path)?;
    let (mut frames, mut duration, mut width, mut height) = (0i64, 0i64, 0u32, 0u32);
    // SAFETY: out-pointers are live locals.
    let status = unsafe {
        hhh_mp4_inspect(
            path.as_ptr(),
            &mut frames,
            &mut duration,
            &mut width,
            &mut height,
        )
    };
    if status != 0 {
        return Err(format!("the MP4 could not be read ({status})"));
    }
    Ok(Mp4Info {
        frames: frames.max(0) as u64,
        duration_us: duration,
        width,
        height,
    })
}

/// Why an export stopped.
#[derive(Debug, PartialEq, Eq)]
pub enum ExportError {
    Cancelled,
    Failed(String),
}

/// Writes a stored stream to a new MP4 in `dir`, chosen by the user, as it
/// is (no re-encoding). The file is written under a hidden temporary name
/// in the same folder, checked (frame count, duration, no metadata boxes),
/// then given a free name; an existing file is never replaced. On cancel or
/// failure only the temporary file is removed.
pub fn export_mp4(
    source: &dyn SampleSource,
    track: u64,
    dir: &Path,
    name: &str,
    cancel: &AtomicBool,
) -> Result<PathBuf, ExportError> {
    let fail = |e: String| ExportError::Failed(e);
    if !dir.is_dir() {
        return Err(fail("the folder is not available".into()));
    }
    let info = source
        .tracks()
        .into_iter()
        .find(|t| t.id == track)
        .ok_or_else(|| fail("the video is not available".into()))?;
    let stem = render::export_stem(name);
    let temp = render::export_temp(dir, &stem);
    let mut created = false;
    let result = write_mp4(source, &info, &temp, cancel, &mut created).and_then(|frames| {
        check_mp4(&temp, &info, frames)?;
        if cancel.load(Ordering::Acquire) {
            return Err(ExportError::Cancelled);
        }
        render::publish(&temp, dir, &stem).map_err(|e| fail(e.to_string()))
    });
    if created && result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

fn write_mp4(
    source: &dyn SampleSource,
    info: &TrackInfo,
    temp: &Path,
    cancel: &AtomicBool,
    created: &mut bool,
) -> Result<u64, ExportError> {
    const CHUNK: Us = 10_000_000;
    let fail = |e: String| ExportError::Failed(e);
    let path = c_path(temp).map_err(fail)?;
    // SAFETY: path and record are read during the call only.
    let mp4 = unsafe { hhh_mp4_new(path.as_ptr(), info.avcc.as_ptr(), info.avcc.len()) };
    let Some(mp4) = NonNull::new(mp4) else {
        return Err(fail("the MP4 could not be created".into()));
    };
    *created = true;
    struct Writer(NonNull<Mp4>);
    impl Drop for Writer {
        fn drop(&mut self) {
            // SAFETY: freed once; cancels an unfinished file.
            unsafe { hhh_mp4_free(self.0.as_ptr()) }
        }
    }
    let writer = Writer(mp4);
    let mut frames = 0u64;
    let mut from = info.span.start;
    while from < info.span.end {
        let span = Span {
            start: from,
            end: (from + CHUNK).min(info.span.end),
        };
        let runs = source.runs(info.id, span).map_err(fail)?;
        // One MP4 track has one setup; results never change theirs.
        if runs.iter().any(|run| run.avcc != info.avcc) {
            return Err(fail("the video changes format part way".into()));
        }
        for sample in runs.into_iter().flat_map(|run| run.samples) {
            if sample.pts_us < span.start {
                continue;
            }
            if cancel.load(Ordering::Acquire) {
                return Err(ExportError::Cancelled);
            }
            // SAFETY: the sample is copied before the call returns.
            let status = unsafe {
                hhh_mp4_add(
                    writer.0.as_ptr(),
                    sample.data.as_ptr(),
                    sample.data.len(),
                    sample.pts_us - info.span.start,
                    sample.duration_us,
                    c_int::from(sample.key),
                )
            };
            if status != 0 {
                return Err(fail(format!("the MP4 could not be written ({status})")));
            }
            frames += 1;
        }
        from = span.end;
    }
    if cancel.load(Ordering::Acquire) {
        return Err(ExportError::Cancelled);
    }
    // SAFETY: the handle is live.
    if unsafe { hhh_mp4_finish(writer.0.as_ptr()) } != 0 {
        return Err(fail("the MP4 could not be finished".into()));
    }
    Ok(frames)
}

fn check_mp4(path: &Path, info: &TrackInfo, frames: u64) -> Result<(), ExportError> {
    let fail = |e: String| ExportError::Failed(e);
    let got = inspect_mp4(path).map_err(fail)?;
    if got.frames != frames || (got.duration_us - info.span.len()).abs() > 1_000 {
        return Err(fail(format!(
            "the MP4 has {} frames over {} µs",
            got.frames, got.duration_us
        )));
    }
    let boxes = render::mp4_boxes(path).map_err(|e| fail(e.to_string()))?;
    let private = render::private_boxes(&boxes);
    if !private.is_empty() {
        return Err(fail(format!("the MP4 carries metadata: {private:?}")));
    }
    Ok(())
}

/// The native player panel.
pub struct NativeSurface(NonNull<PlayerHandle>);

// SAFETY: AppKit work inside is sent to the main queue; the layer and
// clock may be used from one other thread at a time.
unsafe impl Send for NativeSurface {}

impl NativeSurface {
    /// Opens the panel. Call only from an explicit user command.
    pub fn open(title: &str) -> Result<Self, String> {
        Self::new(true, title)
    }

    /// The display layer without a window, for tests.
    pub fn headless() -> Result<Self, String> {
        Self::new(false, "")
    }

    fn new(window: bool, title: &str) -> Result<Self, String> {
        let title = CString::new(title.replace('\0', "")).map_err(|_| "bad title")?;
        // SAFETY: the title is read during the call only.
        NonNull::new(unsafe { hhh_player_new(c_int::from(window), title.as_ptr()) })
            .map(Self)
            .ok_or_else(|| "the player is not available".into())
    }

    /// Whether the layer failed to show what it was given.
    pub fn failed(&self) -> bool {
        // SAFETY: the handle is live.
        unsafe { hhh_player_status(self.0.as_ptr()) == 2 }
    }
}

impl Drop for NativeSurface {
    fn drop(&mut self) {
        // SAFETY: freed once, here.
        unsafe { hhh_player_free(self.0.as_ptr()) }
    }
}

impl Surface for NativeSurface {
    fn format(&mut self, track: &TrackInfo) -> Result<(), String> {
        // SAFETY: the record is copied before the call returns.
        let status =
            unsafe { hhh_player_format(self.0.as_ptr(), track.avcc.as_ptr(), track.avcc.len()) };
        (status == 0)
            .then_some(())
            .ok_or_else(|| "unsupported video format".into())
    }

    fn flush(&mut self) {
        // SAFETY: the handle is live.
        unsafe { hhh_player_flush(self.0.as_ptr()) }
    }

    fn enqueue(&mut self, sample: &EncodedSample, show: bool) -> Result<(), String> {
        // SAFETY: the sample is copied before the call returns.
        let status = unsafe {
            hhh_player_enqueue(
                self.0.as_ptr(),
                sample.data.as_ptr(),
                sample.data.len(),
                sample.pts_us,
                sample.duration_us,
                c_int::from(sample.key),
                c_int::from(show),
            )
        };
        (status == 0)
            .then_some(())
            .ok_or_else(|| format!("the player failed ({status})"))
    }

    fn set_clock(&mut self, at: Us, rate: f32) {
        // SAFETY: the handle is live.
        unsafe { hhh_player_set_clock(self.0.as_ptr(), at, rate) }
    }

    fn clock(&self) -> Option<(Us, f32)> {
        let (mut at, mut rate) = (0i64, 0f32);
        // SAFETY: out-pointers are live locals.
        (unsafe { hhh_player_clock(self.0.as_ptr(), &mut at, &mut rate) } == 1)
            .then_some((at, rate))
    }

    fn ready(&self) -> bool {
        // SAFETY: the handle is live.
        unsafe { hhh_player_ready(self.0.as_ptr()) == 1 }
    }
}

#[cfg(test)]
#[path = "native_render_tests.rs"]
mod tests;

#[cfg(all(test, windows))]
#[path = "windows/codec_tests.rs"]
mod codec_tests;
