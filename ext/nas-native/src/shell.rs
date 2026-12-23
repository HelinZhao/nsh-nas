//! 系统文件管理器集成：打开分享目录所在位置。

use std::path::Path;

/// 用系统文件管理器打开 `path` 指向的目录。
#[cfg(target_os = "windows")]
pub fn open_folder(path: &str) -> Result<(), String> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};

    let path = path.trim();
    if path.is_empty() {
        return Err("分享目录为空".to_owned());
    }
    let folder = Path::new(path);
    if !folder.is_absolute() {
        return Err(format!("分享目录不是绝对路径: {path}"));
    }
    if !folder.is_dir() {
        return Err(format!("目录不存在或无法访问: {path}"));
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            hwnd: *mut c_void,
            operation: *const u16,
            file: *const u16,
            parameters: *const u16,
            directory: *const u16,
            show_cmd: i32,
        ) -> *mut c_void;
    }

    let verb: Vec<u16> = "open".encode_utf16().chain(std::iter::once(0)).collect();
    let file: Vec<u16> = folder.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let result = unsafe {
        ShellExecuteW(
            null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            null(),
            null(),
            1, // SW_SHOWNORMAL
        )
    };
    if (result as isize) > 32 {
        Ok(())
    } else {
        Err(format!("无法打开文件管理器（ShellExecuteW 返回 {}）", result as isize))
    }
}

#[cfg(not(target_os = "windows"))]
pub fn open_folder(path: &str) -> Result<(), String> {
    let path = path.trim();
    let folder = Path::new(path);
    if path.is_empty() || !folder.is_dir() {
        return Err(format!("目录不存在或无法访问: {path}"));
    }
    let program = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    std::process::Command::new(program)
        .arg(folder)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("无法打开文件管理器: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_missing_or_relative_folder() {
        assert!(open_folder("").is_err());
        assert!(open_folder("relative/folder").is_err());
        let missing = std::env::temp_dir().join(format!("nsh-nas-missing-dir-{}", std::process::id()));
        assert!(open_folder(&missing.to_string_lossy()).is_err());
    }
}
