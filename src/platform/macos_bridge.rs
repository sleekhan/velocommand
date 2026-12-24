use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};

static PENDING_PATHS: OnceLock<Mutex<Vec<PathBuf>>> = OnceLock::new();
static REPAINT_CTX: OnceLock<Mutex<Option<egui::Context>>> = OnceLock::new();

fn queue() -> &'static Mutex<Vec<PathBuf>> {
    PENDING_PATHS.get_or_init(|| Mutex::new(Vec::new()))
}

fn repaint_slot() -> &'static Mutex<Option<egui::Context>> {
    REPAINT_CTX.get_or_init(|| Mutex::new(None))
}

pub fn register_egui_context(ctx: egui::Context) {
    if let Ok(mut guard) = repaint_slot().lock() {
        *guard = Some(ctx);
    }
}

pub fn push_open_path(path: PathBuf) {
    if let Ok(mut guard) = queue().lock() {
        guard.push(path);
    }
    if let Ok(guard) = repaint_slot().lock() {
        if let Some(ctx) = guard.as_ref() {
            ctx.request_repaint();
        }
    }
}

pub fn drain_pending_open_paths() -> Vec<PathBuf> {
    if let Ok(mut guard) = queue().lock() {
        std::mem::take(&mut *guard)
    } else {
        Vec::new()
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use std::ffi::{c_void, CStr, CString, OsStr};
    use std::os::raw::{c_char, c_int};
    use std::os::unix::ffi::OsStrExt;
    use std::sync::atomic::{AtomicBool, Ordering};

    static PASTE_REQUESTED: AtomicBool = AtomicBool::new(false);

    extern "C" {
        fn velocommand_install_macos_open_handler();
        fn velocommand_install_drag_monitor();
        fn velocommand_attach_delegate_open_methods();
        fn velocommand_reveal_in_finder(utf8_path: *const c_char);
        fn velocommand_trash_file(utf8_path: *const c_char) -> c_int;
        fn velocommand_detect_macos_lang(buf: *mut c_char, buf_len: c_int);
        fn velocommand_copy_text(utf8_text: *const c_char);
        fn velocommand_install_paste_monitor();
        fn velocommand_copy_files(paths: *const *const c_char, count: usize) -> bool;
        fn velocommand_read_files(
            context: *mut c_void,
            append: extern "C" fn(*mut c_void, *const c_char),
        );
    }

    #[no_mangle]
    pub extern "C" fn velocommand_on_macos_open_file(path: *const c_char) {
        if path.is_null() {
            return;
        }
        let cstr = unsafe { CStr::from_ptr(path) };
        if let Ok(s) = cstr.to_str() {
            push_open_path(PathBuf::from(s));
        }
    }

    pub fn install_open_handler() {
        unsafe {
            velocommand_install_macos_open_handler();
            velocommand_install_drag_monitor();
            velocommand_install_paste_monitor();
        }
    }

    #[no_mangle]
    extern "C" fn velocommand_on_macos_paste() {
        PASTE_REQUESTED.store(true, Ordering::Relaxed);
        if let Ok(guard) = repaint_slot().lock() {
            if let Some(ctx) = guard.as_ref() {
                ctx.request_repaint();
            }
        }
    }

    pub fn take_file_paste_request() -> bool {
        PASTE_REQUESTED.swap(false, Ordering::Relaxed)
    }

    pub fn copy_files(paths: &[PathBuf]) -> bool {
        let Ok(paths) = paths
            .iter()
            .map(|path| CString::new(path.as_os_str().as_bytes()))
            .collect::<Result<Vec<_>, _>>()
        else {
            return false;
        };
        let pointers: Vec<_> = paths.iter().map(|path| path.as_ptr()).collect();
        // The UI thread owns the pasteboard operation, and AppKit copies the URLs.
        unsafe { velocommand_copy_files(pointers.as_ptr(), pointers.len()) }
    }

    pub fn read_files() -> Vec<PathBuf> {
        extern "C" fn append(context: *mut c_void, path: *const c_char) {
            // Both pointers are valid for this synchronous callback.
            let paths = unsafe { &mut *context.cast::<Vec<PathBuf>>() };
            let path = unsafe { CStr::from_ptr(path) };
            paths.push(PathBuf::from(OsStr::from_bytes(path.to_bytes())));
        }

        let mut paths = Vec::new();
        unsafe { velocommand_read_files((&mut paths as *mut Vec<PathBuf>).cast(), append) };
        paths
    }

    pub fn attach_delegate_open_methods() {
        unsafe {
            velocommand_attach_delegate_open_methods();
        }
    }

    pub fn reveal_in_finder(path: &Path) {
        if let Some(s) = path.to_str() {
            if let Ok(cs) = CString::new(s) {
                unsafe {
                    velocommand_reveal_in_finder(cs.as_ptr());
                }
            }
        }
    }

    pub fn trash_file(path: &Path) -> bool {
        if let Some(s) = path.to_str() {
            if let Ok(cs) = CString::new(s) {
                return unsafe { velocommand_trash_file(cs.as_ptr()) != 0 };
            }
        }
        false
    }

    pub fn copy_text(text: &str) {
        if let Ok(cs) = CString::new(text) {
            unsafe {
                velocommand_copy_text(cs.as_ptr());
            }
        }
    }

    pub fn detect_system_lang() -> Option<String> {
        let mut buf = [0i8; 64];
        unsafe {
            velocommand_detect_macos_lang(buf.as_mut_ptr() as *mut c_char, buf.len() as c_int);
        }
        let s = unsafe { CStr::from_ptr(buf.as_ptr() as *const c_char) }
            .to_string_lossy()
            .into_owned();
        if s.is_empty() {
            None
        } else {
            Some(s)
        }
    }

    pub fn open_with_default_app(path: &Path) {
        let _ = Command::new("open").arg(path).spawn();
    }

    pub fn open_in_editor(path: &Path, editor: &str) {
        let ed = editor.trim();
        if ed.is_empty() {
            let _ = Command::new("open").arg("-t").arg(path).spawn();
        } else if ed.starts_with('/') || ed.contains(' ') {
            let _ = Command::new(ed).arg(path).spawn();
        } else {
            let _ = Command::new("open").arg("-a").arg(ed).arg(path).spawn();
        }
    }

    pub fn open_terminal_at(dir: &Path) {
        let _ = Command::new("open")
            .arg("-a")
            .arg("Terminal")
            .arg(dir)
            .spawn();
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use super::*;

    pub fn install_open_handler() {}
    pub fn attach_delegate_open_methods() {}
    pub fn reveal_in_finder(_path: &Path) {}

    pub fn trash_file(path: &Path) -> bool {
        if path.is_dir() && !path.is_symlink() {
            std::fs::remove_dir_all(path).is_ok()
        } else {
            std::fs::remove_file(path).is_ok()
        }
    }

    pub fn copy_text(_text: &str) {}

    pub fn detect_system_lang() -> Option<String> {
        std::env::var("LC_ALL")
            .or_else(|_| std::env::var("LANG"))
            .ok()
    }

    pub fn open_with_default_app(path: &Path) {
        let _ = Command::new("xdg-open").arg(path).spawn();
    }

    pub fn open_in_editor(path: &Path, editor: &str) {
        let ed = if editor.trim().is_empty() {
            "xdg-open"
        } else {
            editor.trim()
        };
        let _ = Command::new(ed).arg(path).spawn();
    }

    pub fn open_terminal_at(_dir: &Path) {}
}

pub fn install_open_handler() {
    imp::install_open_handler();
}

pub fn attach_delegate_open_methods() {
    imp::attach_delegate_open_methods();
}

pub fn reveal_in_finder(path: &Path) {
    imp::reveal_in_finder(path);
}

pub fn trash_file(path: &Path) -> bool {
    imp::trash_file(path)
}

pub fn detect_system_lang() -> Option<String> {
    imp::detect_system_lang()
}

pub fn copy_text(text: &str) {
    imp::copy_text(text);
}

#[cfg(target_os = "macos")]
pub(crate) use imp::{copy_files, read_files, take_file_paste_request};

pub fn open_with_default_app(path: &Path) {
    imp::open_with_default_app(path);
}

pub fn open_in_editor(path: &Path, editor: &str) {
    imp::open_in_editor(path, editor);
}

pub fn open_terminal_at(dir: &Path) {
    imp::open_terminal_at(dir);
}

pub fn quick_look(paths: Vec<PathBuf>) -> Result<(), String> {
    if paths.is_empty() {
        return Err("Select files to preview.".to_string());
    }
    let paths: Vec<_> = paths
        .into_iter()
        .filter_map(|path| {
            if path.is_absolute() {
                Some(path)
            } else {
                std::env::current_dir().ok().map(|dir| dir.join(path))
            }
        })
        .collect();
    let mut child = Command::new("/usr/bin/qlmanage")
        .arg("-p")
        .args(paths)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|error| format!("Open Quick Look: {error}"))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

pub fn open_smb_share(address: &str) -> Result<(), String> {
    let address = address.trim();
    let host = address
        .strip_prefix("smb://")
        .and_then(|rest| rest.split('/').next());
    if !host.is_some_and(|host| !host.is_empty()) || address.contains(char::is_control) {
        return Err("Enter an SMB address such as smb://server/share.".to_string());
    }
    let mut child = Command::new("/usr/bin/open")
        .arg(address)
        .spawn()
        .map_err(|error| format!("Open SMB share: {error}"))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Register the actual eframe main window with AppKit's frame autosaving.
pub fn restore_window_frame(context: &eframe::CreationContext<'_>) {
    #[cfg(not(target_os = "macos"))]
    let _ = context;
    #[cfg(target_os = "macos")]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        extern "C" {
            fn velocommand_restore_window_frame(view: *const std::ffi::c_void);
        }

        if let Ok(handle) = context.window_handle() {
            if let RawWindowHandle::AppKit(handle) = handle.as_raw() {
                // eframe creates this context on the AppKit thread, and the handle
                // guarantees the view stays alive for the duration of the call.
                unsafe { velocommand_restore_window_frame(handle.ns_view.as_ptr()) };
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileDragOutcome {
    Cancelled,
    CopiedToPane,
    MovedToPane,
}

#[cfg(target_os = "macos")]
static FILE_DRAG_OUTCOME: Mutex<Option<FileDragOutcome>> = Mutex::new(None);

#[cfg(target_os = "macos")]
#[no_mangle]
extern "C" fn velocommand_on_file_drag_ended(outcome: std::ffi::c_int) {
    let outcome = match outcome {
        1 => FileDragOutcome::CopiedToPane,
        2 => FileDragOutcome::MovedToPane,
        _ => FileDragOutcome::Cancelled,
    };
    if let Ok(mut pending) = FILE_DRAG_OUTCOME.lock() {
        *pending = Some(outcome);
    }
    if let Ok(guard) = repaint_slot().lock() {
        if let Some(ctx) = guard.as_ref() {
            ctx.request_repaint();
        }
    }
}

pub(crate) fn take_file_drag_outcome() -> Option<FileDragOutcome> {
    #[cfg(target_os = "macos")]
    return FILE_DRAG_OUTCOME.lock().ok()?.take();
    #[cfg(not(target_os = "macos"))]
    None
}

pub(crate) fn begin_file_drag(
    frame: &eframe::Frame,
    paths: &[PathBuf],
    hide_modifier_mask: u64,
    destination_pixels: Option<[f64; 4]>,
) -> bool {
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (frame, paths, hide_modifier_mask, destination_pixels);
        false
    }
    #[cfg(target_os = "macos")]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use std::ffi::{c_char, c_void, CString};
        use std::os::unix::ffi::OsStrExt;

        extern "C" {
            fn velocommand_begin_file_drag(
                view: *const c_void,
                paths: *const *const c_char,
                count: usize,
                hide_modifier_mask: u64,
                destination_rect: *const f64,
            ) -> bool;
        }

        let Ok(handle) = frame.window_handle() else {
            return false;
        };
        let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
            return false;
        };
        let Ok(paths) = paths
            .iter()
            .map(|path| CString::new(path.as_os_str().as_bytes()))
            .collect::<Result<Vec<_>, _>>()
        else {
            return false;
        };
        let pointers: Vec<_> = paths.iter().map(|path| path.as_ptr()).collect();
        // AppKit copies the paths into URLs on the main thread before returning.
        unsafe {
            velocommand_begin_file_drag(
                handle.ns_view.as_ptr(),
                pointers.as_ptr(),
                pointers.len(),
                hide_modifier_mask,
                destination_pixels.as_ref().map_or(std::ptr::null(), |rect| rect.as_ptr()),
            )
        }
    }
}
