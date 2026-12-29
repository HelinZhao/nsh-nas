//! 通用目录浏览：供远程管理「选择分享目录」使用。
//! 只返回子目录（不列文件、不跟随符号链接），降低远程枚举的信息暴露面。
//! 复用 `AndroidDirectoryJs` / `AndroidDirEntryJs` 结构，桌面与 Android 共用同一数据契约。

use crate::{AndroidDirEntryJs, AndroidDirectoryJs};

/// 列出指定目录的子目录；`requested` 为空时返回根（Windows 盘符列表 / Unix 根目录）。
pub fn list_dir(requested: &str) -> Result<AndroidDirectoryJs, String> {
    let requested = requested.trim();
    if requested.is_empty() {
        return root_listing();
    }
    let current =
        std::fs::canonicalize(requested).map_err(|e| format!("无法打开目录: {e}"))?;
    if !current.is_dir() {
        return Err("只能浏览目录".to_owned());
    }
    let mut entries = Vec::new();
    let read_dir = std::fs::read_dir(&current).map_err(|e| format!("读取目录失败: {e}"))?;
    for entry in read_dir.flatten() {
        match entry.file_type() {
            Ok(ft) if ft.is_dir() && !ft.is_symlink() => {
                let name = entry.file_name().to_string_lossy().into_owned();
                entries.push(AndroidDirEntryJs {
                    name,
                    path: display_path(entry.path()),
                });
            }
            _ => continue,
        }
    }
    entries.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    let parent = current
        .parent()
        .filter(|p| *p != current && !p.as_os_str().is_empty())
        .map(|p| display_path(p.to_path_buf()))
        .filter(|s| !s.is_empty())
        // Windows 盘符根（如 C:\）再向上没有有效目录，回空串表示返回盘符列表。
        .filter(|s| {
            #[cfg(windows)]
            {
                let bytes = s.as_bytes();
                !(bytes.len() == 2 && bytes[1] == b':')
            }
            #[cfg(not(windows))]
            {
                true
            }
        })
        .unwrap_or_default();
    Ok(AndroidDirectoryJs {
        path: display_path(current),
        parent,
        entries,
    })
}

fn root_listing() -> Result<AndroidDirectoryJs, String> {
    #[cfg(windows)]
    {
        let mut entries = Vec::new();
        for c in b'A'..=b'Z' {
            let letter = c as char;
            let path = format!("{letter}:\\");
            if std::fs::metadata(&path).map(|m| m.is_dir()).unwrap_or(false) {
                entries.push(AndroidDirEntryJs {
                    name: path.clone(),
                    path,
                });
            }
        }
        Ok(AndroidDirectoryJs {
            path: String::new(),
            parent: String::new(),
            entries,
        })
    }
    #[cfg(not(windows))]
    {
        let current = std::fs::canonicalize("/").map_err(|e| format!("无法打开根目录: {e}"))?;
        let mut entries = Vec::new();
        let read_dir = std::fs::read_dir(&current).map_err(|e| format!("读取根目录失败: {e}"))?;
        for entry in read_dir.flatten() {
            match entry.file_type() {
                Ok(ft) if ft.is_dir() && !ft.is_symlink() => {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    entries.push(AndroidDirEntryJs {
                        name,
                        path: display_path(entry.path()),
                    });
                }
                _ => continue,
            }
        }
        entries.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        Ok(AndroidDirectoryJs {
            path: display_path(current),
            parent: String::new(),
            entries,
        })
    }
}

/// Windows `canonicalize` 会加 `\\?\` 前缀，展示与回填路径时去掉它。
fn display_path(p: std::path::PathBuf) -> String {
    let s = p.to_string_lossy().into_owned();
    #[cfg(windows)]
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s).to_owned();
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_dir_returns_only_subdirectories_sorted() {
        let base = std::env::temp_dir().join(format!("nsh-dir-browser-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("b_dir")).unwrap();
        std::fs::create_dir_all(base.join("a_dir")).unwrap();
        std::fs::write(base.join("file.txt"), b"x").unwrap();

        let d = list_dir(base.to_string_lossy().as_ref()).unwrap();
        let names: Vec<&str> = d.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["a_dir", "b_dir"]);
        assert!(d.entries.iter().all(|e| std::path::Path::new(&e.path).is_dir()));
        assert_eq!(d.path, display_path(std::fs::canonicalize(&base).unwrap()));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn list_dir_rejects_missing_path() {
        let missing = format!("nsh-no-such-dir-{}", std::process::id());
        assert!(list_dir(&missing).is_err());
    }
}
