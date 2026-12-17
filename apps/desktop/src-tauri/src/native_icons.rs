//! Local decorations only. These keys never grant tracking or identify products.
use base64::{Engine, engine::general_purpose::STANDARD};
use hhh_core::app_session::Execution;
use sha2::{Digest, Sha256};
use std::{collections::VecDeque, sync::Mutex};

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub name: String,
    pub icon_key: Option<String>,
}
struct Source {
    key: String,
    id: String,
    png: Option<String>,
}
static SOURCES: Mutex<VecDeque<Source>> = Mutex::new(VecDeque::new());

// Persist bundle IDs only inside the sealed Mac record. Windows paths stay in memory.
pub fn register(id: &str) -> Option<String> {
    if id.is_empty() || id.len() > 32768 || id.contains('\0') {
        return None;
    }
    #[cfg(windows)]
    if !id.as_bytes()[0].is_ascii_alphabetic() || id.as_bytes().get(1..3) != Some(b":\\") {
        return None;
    }
    let key =
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(id.as_bytes()));
    let mut q = SOURCES.lock().ok()?;
    if !q.iter().any(|s| s.key == key) {
        if q.len() >= 256 {
            q.pop_front();
        }
        q.push_back(Source {
            key: key.clone(),
            id: id.into(),
            png: None,
        });
    }
    Some(key)
}
pub fn local_key(id: &str) -> Option<String> {
    #[cfg(windows)]
    return Some(id.to_owned());
    #[cfg(not(windows))]
    register(id)
}
pub fn identity(key: Execution) -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let app = objc2_app_kit::NSRunningApplication::runningApplicationWithProcessIdentifier(
            key.pid.try_into().ok()?,
        )?;
        if crate::macos::app_observer::start_token(&app)? != key.start {
            return None;
        }
        Some(app.bundleIdentifier()?.to_string())
    }
    #[cfg(windows)]
    {
        register(&crate::running::windows::path(
            key.pid,
            &mut vec![0; 32768],
            Some(key.start),
        )?)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = key;
        None
    }
}
pub fn read(key: &str) -> Option<String> {
    let id = {
        let q = SOURCES.lock().ok()?;
        let src = q.iter().find(|s| s.key == key)?;
        if src.png.is_some() {
            return src.png.clone();
        }
        src.id.clone()
    };
    let url = format!("data:image/png;base64,{}", STANDARD.encode(png(&id)?));
    if let Some(src) = SOURCES.lock().ok()?.iter_mut().find(|s| s.key == key) {
        src.png = Some(url.clone());
    }
    Some(url)
}
#[cfg(target_os = "macos")]
fn png(id: &str) -> Option<Vec<u8>> {
    unsafe extern "C" {
        fn hhh_png(id: *const std::ffi::c_char, out: *mut u8, limit: usize) -> usize;
    }
    let id = std::ffi::CString::new(id).ok()?;
    let mut buf = vec![0; 65536];
    // SAFETY: NUL-terminated ID and bounded output live until the synchronous call returns.
    let n = unsafe { hhh_png(id.as_ptr(), buf.as_mut_ptr(), buf.len()) };
    buf.truncate(n);
    (n > 0).then_some(buf)
}
#[cfg(any(windows, test))]
fn convert_bgra(buf: &mut [u8]) {
    for px in buf.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
        let alpha = u32::from(px[3]);
        for channel in &mut px[..3] {
            if let Some(value) = (u32::from(*channel) * 255).checked_div(alpha) {
                *channel = value.min(255) as u8;
            }
        }
    }
}

#[cfg(windows)]
fn png(id: &str) -> Option<Vec<u8>> {
    unsafe extern "C" {
        fn hhh_pixels(id: *const u16, out: *mut u8) -> i32;
    }
    let path: Vec<_> = id.encode_utf16().chain([0]).collect();
    let mut buf = vec![0u8; 64 * 64 * 4];
    // SAFETY: native renderer writes exactly 64×64 BGRA bytes on success.
    if unsafe { hhh_pixels(path.as_ptr(), buf.as_mut_ptr()) } == 0 {
        return None;
    }
    convert_bgra(&mut buf);
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, 64, 64);
    enc.set_color(png::ColorType::Rgba);
    enc.write_header().ok()?.write_image_data(&buf).ok()?;
    Some(out)
}
#[cfg(not(any(windows, target_os = "macos")))]
fn png(_: &str) -> Option<Vec<u8>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    fn windows_worker_loads_local_executable_icon() {
        let path = std::env::current_exe().unwrap();
        let key = register(path.to_str().unwrap()).unwrap();
        let cached = key.clone();
        let icon = std::thread::spawn(move || read(&key))
            .join()
            .unwrap()
            .unwrap();
        assert!(icon.starts_with("data:image/png;base64,iVBOR"));
        assert_eq!(read(&cached).as_deref(), Some(icon.as_str()));
    }

    #[test]
    fn windows_icon_keeps_alpha_and_unpremultiplies_rgb() {
        let mut bytes = [1, 2, 3, 255, 32, 64, 128, 128, 0, 0, 0, 0, 200, 90, 0, 90];
        convert_bgra(&mut bytes);
        assert_eq!(
            bytes,
            [3, 2, 1, 255, 255, 127, 63, 128, 0, 0, 0, 0, 0, 255, 255, 90]
        );
    }

    #[test]
    fn no_paths_from_webview() {
        assert_eq!(read("/Applications/test.app"), None);
        assert_eq!(read(r"C:\Tools\hello.exe"), None);
        assert_eq!(register(""), None);
        let id = r"C:\Tools\hello.exe";
        let k = register(id).unwrap();
        assert_eq!(register(id), Some(k.clone()));
        assert!(!k.contains("hello"));
        assert_ne!(register(r"D:\Tools\hello.exe"), Some(k));
    }
}
