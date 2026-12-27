//! Read-only media preview. One bounded decoder job; no file changes or shell commands.
use std::{path::{Path, PathBuf}, sync::mpsc};
use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer};
use crate::{controllers::lib::AppState::Shared, services::{FormatService::format_size, TransferService}, Actions, Dashboard, Store};

struct ResultData {
    detail: String,
    image: Option<(Vec<u8>, u32, u32)>,
    media: bool,
    external: bool,
}
struct Job { generation: u64, rx: mpsc::Receiver<Result<ResultData, String>> }
#[derive(Default)]
pub struct PreviewState {
    generation: u64,
    pending: Option<PathBuf>,
    job: Option<Job>,
    path: Option<PathBuf>,
    media: bool,
    external: bool,
    playing: bool,
}
impl Drop for PreviewState { fn drop(&mut self) { if self.playing { native::stop(); } } }

pub fn connect(ui: &Dashboard, st: &Shared) {
    let a = ui.global::<Actions>();
    {
        let (weak, st) = (ui.as_weak(), st.clone());
        a.on_preview_file(move |path| {
            let Some(ui) = weak.upgrade() else { return };
            let Some(path) = TransferService::local_path(Path::new(path.as_str())) else { return };
            close(&ui, &st);
            let store = ui.global::<Store>();
            store.set_preview_name(path.file_name().unwrap_or_default().to_string_lossy().as_ref().into());
            store.set_preview_path(path.to_string_lossy().as_ref().into());
            store.set_preview_detail("Loading preview…".into());
            store.set_preview_open(true);
            st.borrow_mut().preview.pending = Some(path);
            start_pending(&ui, &st);
        });
    }
    {
        let (weak, st) = (ui.as_weak(), st.clone());
        a.on_preview_close(move || { if let Some(ui) = weak.upgrade() { close(&ui, &st); } });
    }
    {
        let (weak, st) = (ui.as_weak(), st.clone());
        a.on_preview_play(move || {
            let Some(ui) = weak.upgrade() else { return };
            let store = ui.global::<Store>();
            let mut s = st.borrow_mut();
            let p = &mut s.preview;
            if p.playing { native::stop(); p.playing = false; store.set_preview_playing(false); return; }
            if !p.media { return; }
            let Some(path) = p.path.as_ref() else { return };
            if TransferService::inspect_source(path).map_or(true, |md| !md.is_file()) { store.set_preview_detail("Source is no longer available".into()); return; }
            match native::play(path) {
                Ok(()) => { p.playing = true; store.set_preview_playing(true); store.set_preview_detail("Playing · video opens in a native preview window. Stop or close to end playback.".into()); }
                Err(error) => store.set_preview_detail(format!("{error} · use Open in viewer if needed.").into()),
            }
        });
    }
    {
        let (weak, st) = (ui.as_weak(), st.clone());
        a.on_preview_external(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut s = st.borrow_mut();
            let p = &mut s.preview;
            if !p.external { return; }
            if p.playing { native::stop(); p.playing = false; ui.global::<Store>().set_preview_playing(false); }
            let Some(path) = p.path.as_ref() else { return };
            if TransferService::inspect_source(path).map_or(true, |md| !md.is_file()) { return; }
            if let Err(error) = native::external(path) { ui.global::<Store>().set_preview_detail(error.into()); }
        });
    }
}
fn close(ui: &Dashboard, st: &Shared) {
    let mut s = st.borrow_mut();
    let p = &mut s.preview;
    p.generation = p.generation.wrapping_add(1);
    p.pending = None; p.path = None; p.media = false; p.external = false;
    if p.playing { native::stop(); p.playing = false; }
    let store = ui.global::<Store>();
    store.set_preview_open(false); store.set_preview_has_image(false); store.set_preview_image(Image::default());
    store.set_preview_media(false); store.set_preview_playing(false); store.set_preview_can_open(false);
}
fn start_pending(ui: &Dashboard, st: &Shared) {
    let mut s = st.borrow_mut();
    let p = &mut s.preview;
    if p.job.is_some() { return; }
    let Some(path) = p.pending.take() else { return };
    let generation = p.generation;
    p.path = Some(path.clone());
    let (tx, rx) = mpsc::sync_channel(1);
    if std::thread::Builder::new().name("ghoghnoos-preview".into()).spawn(move || { let _ = tx.send(read_preview(&path)); }).is_ok() {
        p.job = Some(Job { generation, rx });
    } else { ui.global::<Store>().set_preview_detail("Couldn't start preview".into()); }
}
pub fn poll(ui: &Dashboard, st: &Shared) {
    let result = {
        let mut s = st.borrow_mut();
        let p = &mut s.preview;
        let Some(job) = p.job.as_ref() else { return };
        let result = match job.rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err("Preview ended early".into()),
        };
        let current = job.generation == p.generation;
        p.job = None;
        if current { Some(result) } else { None }
    };
    if let Some(result) = result {
        let store = ui.global::<Store>();
        match result {
            Ok(data) => {
                let mut s = st.borrow_mut();
                s.preview.media = data.media; s.preview.external = data.external;
                store.set_preview_media(data.media && cfg!(windows)); store.set_preview_can_open(data.external);
                store.set_preview_detail(data.detail.into());
                if let Some((bytes, w, h)) = data.image {
                    let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(w, h);
                    pixels.make_mut_bytes().copy_from_slice(&bytes);
                    store.set_preview_image(Image::from_rgba8(pixels)); store.set_preview_has_image(true);
                }
            }
            Err(error) => store.set_preview_detail(error.into()),
        }
    }
    start_pending(ui, st);
}
fn read_preview(path: &Path) -> Result<ResultData, String> {
    let md = TransferService::inspect_source(path).map_err(|e| e.to_string())?;
    if !md.is_file() { return Err("Select a regular, unprotected file".into()); }
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    let image = matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "bmp");
    let media = matches!(ext.as_str(), "wav" | "mp3" | "wma" | "mid" | "midi" | "avi" | "mpg" | "mpeg" | "mp4" | "mov" | "wmv" | "m4a" | "aac" | "flac" | "ogg" | "webm" | "mkv");
    let external = image || media || matches!(ext.as_str(), "gif" | "webp" | "tif" | "tiff" | "heic");
    let mut result = ResultData { detail: format!("{} · {}", ext.to_uppercase(), format_size(md.len())), image: None, media, external };
    if image {
        // Bound both compressed input and decoder allocation; downscale before passing to Slint.
        if md.len() > 64 * 1024 * 1024 { result.detail.push_str(" · Large image; use Open in viewer."); return Ok(result); }
        let decoded = (|| -> Result<_, String> {
            let mut reader = image::ImageReader::open(path).map_err(|e| e.to_string())?.with_guessed_format().map_err(|e| e.to_string())?;
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(8192); limits.max_image_height = Some(8192); limits.max_alloc = Some(128 * 1024 * 1024);
            reader.limits(limits);
            let img = reader.decode().map_err(|e| e.to_string())?;
            let (w, h) = (img.width(), img.height());
            let rgba = img.thumbnail(1200, 900).to_rgba8();
            Ok((rgba, w, h))
        })();
        match decoded {
            Ok((rgba, w, h)) => { result.detail.push_str(&format!(" · {w} × {h}")); let (w,h) = rgba.dimensions(); result.image = Some((rgba.into_raw(), w, h)); }
            Err(_) => result.detail.push_str(" · Image couldn't be decoded within preview limits. Open externally."),
        }
    } else if media { result.detail.push_str(" · Play to preview with Windows media support; codecs vary."); }
    else if external { result.detail.push_str(" · Open externally to view this format."); }
    else { result.detail.push_str(" · No visual preview for this format."); }
    Ok(result)
}

#[cfg(windows)]
mod native {
    use std::{ffi::c_void, os::windows::ffi::OsStrExt, path::Path, ptr};
    #[link(name = "winmm")]
    extern "system" { fn mciSendStringW(command: *const u16, result: *mut u16, len: u32, callback: *mut c_void) -> u32; }
    #[link(name = "shell32")]
    extern "system" { fn ShellExecuteW(hwnd: *mut c_void, operation: *const u16, file: *const u16, parameters: *const u16, directory: *const u16, show: i32) -> isize; }
    fn command(s: &str) -> u32 { let wide: Vec<u16> = s.encode_utf16().chain(Some(0)).collect(); unsafe { mciSendStringW(wide.as_ptr(), ptr::null_mut(), 0, ptr::null_mut()) } }
    pub fn stop() { command("stop ghoghnoos_preview"); command("close ghoghnoos_preview"); }
    pub fn play(path: &Path) -> Result<(), String> {
        stop();
        let path = path.to_str().ok_or("Unsupported filename")?;
        if path.contains(['"', '\0', '\n', '\r']) { return Err("Unsupported filename".into()); }
        let code = command(&format!("open \"{path}\" alias ghoghnoos_preview"));
        if code != 0 { return Err(format!("Windows cannot decode this media ({code})")); }
        let code = command("play ghoghnoos_preview");
        if code != 0 { stop(); return Err(format!("Playback failed ({code})")); }
        Ok(())
    }
    pub fn external(path: &Path) -> Result<(), String> {
        let path: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let verb: Vec<u16> = "open".encode_utf16().chain(Some(0)).collect();
        let code = unsafe { ShellExecuteW(ptr::null_mut(), verb.as_ptr(), path.as_ptr(), ptr::null(), ptr::null(), 1) };
        if code <= 32 { Err("No associated viewer could be opened".into()) } else { Ok(()) }
    }
}
#[cfg(not(windows))]
mod native {
    use std::path::Path;
    pub fn stop() {}
    pub fn play(_: &Path) -> Result<(), String> { Err("Native playback is Windows-only".into()) }
    pub fn external(path: &Path) -> Result<(), String> {
        let app = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
        std::process::Command::new(app).arg(path).spawn().map(|_| ()).map_err(|e| e.to_string())
    }
}
