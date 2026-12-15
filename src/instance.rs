// 单实例锁：同一时间只允许运行一个程序；重复启动时把已有窗口叫回前台
use std::fs::File;
use std::path::PathBuf;

/// 持有实例锁文件；程序退出（文件句柄关闭）时锁自动释放
pub struct InstanceLock {
    _file: File,
}

/// 尝试获取实例锁；拿不到说明已经有实例在运行
pub fn acquire() -> Option<InstanceLock> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    let dir = PathBuf::from(base).join("JungleLeopardDisplayLean");
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join("instance.lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .open(&path)
        .ok()?;
    file.try_lock().ok()?;
    Some(InstanceLock { _file: file })
}

fn flag_path() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    let dir = PathBuf::from(base).join("JungleLeopardDisplayLean");
    let _ = std::fs::create_dir_all(&dir);
    Some(dir.join("show.flag"))
}

/// 通知正在后台静默运行的实例：请求显示主窗口
pub fn request_show() {
    if let Some(path) = flag_path() {
        let _ = std::fs::write(path, b"show");
    }
}

/// 后台实例检查是否有「显示窗口」请求
pub fn take_show_request() -> bool {
    if let Some(path) = flag_path() {
        if path.is_file() {
            let _ = std::fs::remove_file(&path);
            return true;
        }
    }
    false
}

#[cfg(target_os = "windows")]
mod win {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetWindowTextW, SetForegroundWindow, SetWindowTextW,
        ShowWindow, SW_HIDE, SW_RESTORE, SW_SHOW,
    };

    /// 主窗口的窗口类名（winit 创建的顶层窗口）
    const MAIN_CLASS: &str = "Window Class";
    const TITLE: &str = "Deep Sea Shark";

    fn class_of(hwnd: *mut core::ffi::c_void) -> String {
        let mut buf = [0u16; 128];
        let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        if n <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..n as usize])
    }

    fn title_of(hwnd: *mut core::ffi::c_void) -> String {
        let mut buf = [0u16; 256];
        let n = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        if n <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..n as usize])
    }

    fn is_main_window(hwnd: *mut core::ffi::c_void) -> bool {
        class_of(hwnd) == MAIN_CLASS
    }

    unsafe extern "system" fn focus_proc(hwnd: *mut core::ffi::c_void, _lparam: isize) -> i32 {
        if is_main_window(hwnd) && title_of(hwnd).contains(TITLE) {
            ShowWindow(hwnd, SW_RESTORE);
            SetForegroundWindow(hwnd);
        }
        1
    }

    pub fn focus_existing() {
        unsafe {
            EnumWindows(Some(focus_proc), 0);
        }
    }

    unsafe extern "system" fn hide_proc(hwnd: *mut core::ffi::c_void, _lparam: isize) -> i32 {
        if is_main_window(hwnd) {
            ShowWindow(hwnd, SW_HIDE);
        }
        1
    }

    pub fn hide_window() {
        unsafe {
            EnumWindows(Some(hide_proc), 0);
        }
    }

    unsafe extern "system" fn title_proc(hwnd: *mut core::ffi::c_void, _lparam: isize) -> i32 {
        if is_main_window(hwnd) {
            let title: Vec<u16> = format!("{TITLE}\0").encode_utf16().collect();
            SetWindowTextW(hwnd, title.as_ptr());
        }
        1
    }

    pub fn set_window_title() {
        unsafe {
            EnumWindows(Some(title_proc), 0);
        }
    }

    unsafe extern "system" fn show_proc(hwnd: *mut core::ffi::c_void, _lparam: isize) -> i32 {
        if is_main_window(hwnd) && title_of(hwnd).contains(TITLE) {
            ShowWindow(hwnd, SW_SHOW);
        }
        1
    }

    pub fn show_window() {
        unsafe {
            EnumWindows(Some(show_proc), 0);
        }
    }
}

#[cfg(target_os = "windows")]
pub use win::{focus_existing, hide_window, set_window_title, show_window};

#[cfg(not(target_os = "windows"))]
pub fn focus_existing() {}

#[cfg(not(target_os = "windows"))]
pub fn hide_window() {}

#[cfg(not(target_os = "windows"))]
pub fn set_window_title() {}

#[cfg(not(target_os = "windows"))]
pub fn show_window() {}