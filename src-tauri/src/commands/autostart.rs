//! 开机自启动（Windows 注册表 HKCU Run）。
//!
//! 写 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 的
//! `JavaBootLauncher` 值 = 当前 exe 路径（带引号，兼容空格路径）。
//! 不引入 tauri-plugin-autostart（避免为单一注册表操作增加插件依赖）。

use crate::error::{AppError, AppResult};

/// 注册表值名
const RUN_VALUE_NAME: &str = "JavaBootLauncher";

#[cfg(windows)]
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// 读取开机自启状态
#[tauri::command]
pub fn get_autostart() -> bool {
    #[cfg(windows)]
    {
        read_run_value().is_some()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// 设置/取消开机自启
#[tauri::command]
pub fn set_autostart(enabled: bool) -> AppResult<()> {
    if !enabled {
        #[cfg(windows)]
        delete_run_value()?;
        #[cfg(not(windows))]
        return Err(AppError::Other("仅支持 Windows".into()));
        return Ok(());
    }
    #[cfg(windows)]
    {
        let exe = std::env::current_exe()
            .map_err(|e| AppError::Other(format!("无法定位当前程序: {}", e)))?;
        write_run_value(&format!("\"{}\"", exe.to_string_lossy()))
    }
    #[cfg(not(windows))]
    {
        Err(AppError::Other("仅支持 Windows".into()))
    }
}

// ================================================================
// 注册表操作
// ================================================================

#[cfg(windows)]
fn read_run_value() -> Option<String> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    };

    let subkey: Vec<u16> = RUN_KEY.encode_utf16().chain(std::iter::once(0)).collect();
    let value: Vec<u16> = RUN_VALUE_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    let mut hkey = HKEY::default();
    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(subkey.as_ptr()), 0, KEY_READ, &mut hkey)
            .is_err()
        {
            return None;
        }
    }
    // 先查长度
    let mut len: u32 = 0;
    let rc = unsafe {
        RegQueryValueExW(hkey, PCWSTR(value.as_ptr()), None, None, None, Some(&mut len))
    };
    if rc.is_err() || len == 0 {
        unsafe {
            let _ = RegCloseKey(hkey);
        }
        return None;
    }
    let mut buf = vec![0u8; len as usize];
    let rc = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(value.as_ptr()),
            None,
            None,
            Some(buf.as_mut_ptr()),
            Some(&mut len),
        )
    };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    if rc.is_err() {
        return None;
    }
    let wchars: Vec<u16> = buf[..len as usize]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&c| c != 0)
        .collect();
    Some(String::from_utf16_lossy(&wchars))
}

#[cfg(windows)]
fn write_run_value(value: &str) -> AppResult<()> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_SZ,
    };

    let subkey: Vec<u16> = RUN_KEY.encode_utf16().chain(std::iter::once(0)).collect();
    let name: Vec<u16> = RUN_VALUE_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let data: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();

    let mut hkey = HKEY::default();
    let rc = unsafe {
        RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(subkey.as_ptr()), 0, KEY_WRITE, &mut hkey)
    };
    if rc.is_err() {
        return Err(AppError::Other(format!(
            "打开注册表 Run 键失败 (code {})",
            rc.0
        )));
    }
    let rc = unsafe {
        RegSetValueExW(
            hkey,
            PCWSTR(name.as_ptr()),
            0,
            REG_SZ,
            Some(std::slice::from_raw_parts(
                data.as_ptr() as *const u8,
                data.len() * 2,
            )),
        )
    };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    if rc.is_err() {
        return Err(AppError::Other(format!("写注册表失败 (code {})", rc.0)));
    }
    Ok(())
}

#[cfg(windows)]
fn delete_run_value() -> AppResult<()> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_WRITE,
    };

    let subkey: Vec<u16> = RUN_KEY.encode_utf16().chain(std::iter::once(0)).collect();
    let name: Vec<u16> = RUN_VALUE_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    let mut hkey = HKEY::default();
    let rc = unsafe {
        RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(subkey.as_ptr()), 0, KEY_WRITE, &mut hkey)
    };
    if rc.is_err() {
        return Err(AppError::Other(format!(
            "打开注册表 Run 键失败 (code {})",
            rc.0
        )));
    }
    let rc = unsafe { RegDeleteValueW(hkey, PCWSTR(name.as_ptr())) };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    if rc.is_err() {
        return Err(AppError::Other(format!("删除注册表值失败 (code {})", rc.0)));
    }
    Ok(())
}
