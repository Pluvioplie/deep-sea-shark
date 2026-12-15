// 开机自动启动：写入当前用户的 Run 注册表项（不需要管理员权限）
// 只在勾选开关时改动注册表，取消勾选就删除该项

#[cfg(target_os = "windows")]
pub use win::{is_enabled, set_enabled};

#[cfg(target_os = "windows")]
mod win {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
        HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ,
    };

    const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const VALUE_NAME: &str = "Deep Sea Shark";

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// 当前程序的启动命令：自启动时带上 --autostart（隐藏窗口、自动上屏）
    fn exe_command() -> Option<String> {
        let exe = std::env::current_exe().ok()?;
        Some(format!("\"{}\" --autostart", exe.display()))
    }

    /// 从启动命令里提取 exe 路径（兼容带引号和不带引号的写法）
    fn command_exe(cmd: &str) -> String {
        let t = cmd.trim();
        let p = if let Some(rest) = t.strip_prefix('"') {
            rest.split('"').next().unwrap_or("")
        } else {
            t.split_whitespace().next().unwrap_or("")
        };
        p.to_lowercase()
    }

    /// 注册表里的值是否已经指向当前 exe
    pub fn is_enabled() -> bool {
        unsafe {
            let subkey = wide(RUN_KEY);
            let name = wide(VALUE_NAME);
            let mut hkey: windows_sys::Win32::System::Registry::HKEY = std::ptr::null_mut();
            let rc = RegOpenKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                KEY_QUERY_VALUE,
                &mut hkey,
            );
            if rc != 0 {
                return false;
            }
            let mut buf = [0u16; 1024];
            let mut len = (buf.len() * 2) as u32;
            let mut ty = 0;
            let rc = RegQueryValueExW(
                hkey,
                name.as_ptr(),
                std::ptr::null(),
                &mut ty,
                buf.as_mut_ptr() as *mut u8,
                &mut len,
            );
            RegCloseKey(hkey);
            if rc != 0 || ty != REG_SZ {
                return false;
            }
            let n = (len as usize / 2).min(buf.len());
            let stored = String::from_utf16_lossy(&buf[..n]);
            let stored = stored.trim_end_matches('\0').trim();
            let current = std::env::current_exe()
                .map(|p| p.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            !current.is_empty() && command_exe(stored) == current
        }
    }

    /// 打开或关闭开机自启动
    pub fn set_enabled(on: bool) {
        unsafe {
            let subkey = wide(RUN_KEY);
            let name = wide(VALUE_NAME);
            let mut hkey: windows_sys::Win32::System::Registry::HKEY = std::ptr::null_mut();
            let rc = RegOpenKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                KEY_SET_VALUE,
                &mut hkey,
            );
            if rc != 0 {
                return;
            }
            if on {
                if let Some(cmd) = exe_command() {
                    let data = wide(&cmd);
                    RegSetValueExW(
                        hkey,
                        name.as_ptr(),
                        0,
                        REG_SZ,
                        data.as_ptr() as *const u8,
                        (data.len() * 2) as u32,
                    );
                }
            } else {
                RegDeleteValueW(hkey, name.as_ptr());
            }
            RegCloseKey(hkey);
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub fn is_enabled() -> bool {
    false
}

#[cfg(not(target_os = "windows"))]
pub fn set_enabled(_on: bool) {}