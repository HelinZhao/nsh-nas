//! Android 直接共享原目录所需的“所有文件访问”权限与目录浏览。
//!
//! Android 的系统目录选择器（SAF）只返回 content URI；NSH 的跨平台
//! `pick_paths` 会把所选目录复制到应用缓存，不能作为 NAS 的共享原目录。
//! Android 11+ 授予 `MANAGE_EXTERNAL_STORAGE` 后，应用可直接遍历
//! `/storage/emulated/0`，因此这里提供状态、授权设置页和目录列表。

use std::path::{Path, PathBuf};

use crate::{
    AndroidDirEntryJs, AndroidDirectoryJs, AndroidStorageStatusJs, AndroidStorageVolumeJs,
};

const ANDROID_ROOT: &str = "/storage/emulated/0";

/// 设备名称，用作首次启动的 NAS 实例名。
pub fn device_name() -> Option<String> {
    #[cfg(target_os = "android")]
    {
        use jni::objects::{JObject, JString, JValue};
        use jni::JavaVM;

        let context = ndk_context::android_context();
        let vm = unsafe { JavaVM::from_raw(context.vm().cast()) }.ok()?;
        let mut env = vm.attach_current_thread().ok()?;
        let context_obj = unsafe { JObject::from_raw(context.context().cast()) };
        let from_settings = (|| -> Option<String> {
            let resolver = env
                .call_method(
                    &context_obj,
                    "getContentResolver",
                    "()Landroid/content/ContentResolver;",
                    &[],
                )
                .ok()?
                .l()
                .ok()?;
            let key = env.new_string("device_name").ok()?;
            let value = env
                .call_static_method(
                    "android/provider/Settings$Global",
                    "getString",
                    "(Landroid/content/ContentResolver;Ljava/lang/String;)Ljava/lang/String;",
                    &[JValue::Object(&resolver), JValue::Object(&key)],
                )
                .ok()?
                .l()
                .ok()?;
            if value.is_null() {
                return None;
            }
            let name: String = env.get_string(&JString::from(value)).ok()?.into();
            let name = name.trim();
            if name.is_empty() {
                None
            } else {
                Some(name.to_owned())
            }
        })();
        if from_settings.is_some() {
            return from_settings;
        }
        let model = env
            .get_static_field("android/os/Build", "MODEL", "Ljava/lang/String;")
            .ok()?
            .l()
            .ok()?;
        if model.is_null() {
            return None;
        }
        let name: String = env.get_string(&JString::from(model)).ok()?.into();
        let name = name.trim();
        (!name.is_empty()).then(|| name.to_owned())
    }
    #[cfg(target_os = "windows")]
    {
        return std::env::var("COMPUTERNAME")
            .ok()
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty());
    }
    #[cfg(not(any(target_os = "android", target_os = "windows")))]
    {
        let from_env = std::env::var("HOSTNAME").ok();
        let from_file = std::fs::read_to_string("/etc/hostname").ok();
        return from_env
            .or(from_file)
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty());
    }
}

/// 当前平台是否有 Android 直接共享能力，以及是否已授予所有文件访问。
pub fn status() -> AndroidStorageStatusJs {
    #[cfg(target_os = "android")]
    {
        let volumes = storage_volumes();
        let granted = match manager_granted() {
            Ok(v) => v,
            Err(e) => {
                return AndroidStorageStatusJs {
                    supported: true,
                    granted: false,
                    root: ANDROID_ROOT.to_owned(),
                    detail: e,
                    volumes,
                };
            }
        };
        AndroidStorageStatusJs {
            supported: true,
            granted,
            root: ANDROID_ROOT.to_owned(),
            detail: if granted {
                "已允许直接访问原目录".to_owned()
            } else {
                "需要授权“所有文件访问”，才能直接共享原目录".to_owned()
            },
            volumes,
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        AndroidStorageStatusJs {
            supported: false,
            granted: false,
            root: String::new(),
            detail: String::new(),
            volumes: Vec::new(),
        }
    }
}

/// 打开当前应用的“所有文件访问”系统设置页。
pub fn open_settings() -> Result<(), String> {
    #[cfg(target_os = "android")]
    {
        use jni::objects::{JObject, JValue};
        use jni::JavaVM;

        let context = ndk_context::android_context();
        // SAFETY: NSH installs the process JavaVM and a global Application
        // Context before app code runs; both live for the process lifetime.
        let vm = unsafe { JavaVM::from_raw(context.vm().cast()) }
            .map_err(|e| format!("JNI JavaVM 无效: {e}"))?;
        let mut env = vm
            .attach_current_thread()
            .map_err(|e| format!("JNI 附加线程失败: {e}"))?;
        let context_obj = unsafe { JObject::from_raw(context.context().cast()) };
        let package = env
            .call_method(&context_obj, "getPackageName", "()Ljava/lang/String;", &[])
            .and_then(|value| value.l())
            .map_err(|e| format!("获取包名失败: {e}"))?;
        let package: String = env
            .get_string(&jni::objects::JString::from(package))
            .map_err(|e| format!("读取包名失败: {e}"))?
            .into();
        let uri_text = format!("package:{package}");
        let uri_text = env
            .new_string(uri_text)
            .map_err(|e| format!("创建设置 URI 失败: {e}"))?;
        let uri = env
            .call_static_method(
                "android/net/Uri",
                "parse",
                "(Ljava/lang/String;)Landroid/net/Uri;",
                &[JValue::Object(&uri_text)],
            )
            .and_then(|value| value.l())
            .map_err(|e| format!("解析设置 URI 失败: {e}"))?;
        let action = env
            .new_string("android.settings.MANAGE_APP_ALL_FILES_ACCESS_PERMISSION")
            .map_err(|e| format!("创建设置 Action 失败: {e}"))?;
        let intent = env
            .new_object(
                "android/content/Intent",
                "(Ljava/lang/String;Landroid/net/Uri;)V",
                &[JValue::Object(&action), JValue::Object(&uri)],
            )
            .map_err(|e| format!("创建设置 Intent 失败: {e}"))?;
        env.call_method(
            &intent,
            "addFlags",
            "(I)Landroid/content/Intent;",
            &[JValue::Int(0x10000000)],
        )
        .map_err(|e| format!("设置 Intent 标志失败: {e}"))?;
        if let Err(e) = env.call_method(
            &context_obj,
            "startActivity",
            "(Landroid/content/Intent;)V",
            &[JValue::Object(&intent)],
        ) {
            let _ = env.exception_clear();
            return Err(format!("无法打开所有文件访问设置页: {e}"));
        }
        Ok(())
    }
    #[cfg(not(target_os = "android"))]
    {
        Err("仅 Android 支持所有文件访问设置".to_owned())
    }
}

/// 列出 `requested` 下的直接子目录；空串表示 Android 共享存储根目录。
pub fn list_directories(requested: &str) -> Result<AndroidDirectoryJs, String> {
    #[cfg(target_os = "android")]
    {
        if !manager_granted().map_err(|e| format!("检查存储权限失败: {e}"))? {
            return Err("请先在本应用的“所有文件访问”系统设置中允许访问".to_owned());
        }
        let volumes: Vec<PathBuf> = storage_volumes().into_iter().map(|v| v.path.into()).collect();
        list_in_volumes(&volumes, requested)
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = requested;
        Err("仅 Android 支持内置目录浏览器".to_owned())
    }
}

#[cfg(target_os = "android")]
fn manager_granted() -> Result<bool, String> {
    use jni::JavaVM;

    let context = ndk_context::android_context();
    let vm = unsafe { JavaVM::from_raw(context.vm().cast()) }
        .map_err(|e| format!("JNI JavaVM 无效: {e}"))?;
    let mut env = vm
        .attach_current_thread()
        .map_err(|e| format!("JNI 附加线程失败: {e}"))?;
    match env.call_static_method(
        "android/os/Environment",
        "isExternalStorageManager",
        "()Z",
        &[],
    ) {
        Ok(value) => value
            .z()
            .map_err(|e| format!("读取所有文件访问权限状态失败: {e}")),
        Err(_) => {
            let _ = env.exception_clear();
            Ok(false)
        }
    }
}

#[cfg(target_os = "android")]
fn storage_volumes() -> Vec<AndroidStorageVolumeJs> {
    let mut volumes = vec![AndroidStorageVolumeJs {
        path: ANDROID_ROOT.to_owned(),
        label: "内部存储".to_owned(),
        removable: false,
    }];
    let storage = Path::new("/storage");
    let Ok(read_dir) = std::fs::read_dir(storage) else {
        return volumes;
    };
    let mut extra = Vec::new();
    for entry in read_dir.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() || file_type.is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == "emulated" || name == "self" || name == "sdcard" {
            continue;
        }
        let path = entry.path().to_string_lossy().into_owned();
        if path == ANDROID_ROOT {
            continue;
        }
        let label = if name.len() == 9 && name.as_bytes().get(4) == Some(&b'-') {
            format!("存储卡 · {name}")
        } else {
            format!("外置存储 · {name}")
        };
        extra.push(AndroidStorageVolumeJs {
            path,
            label,
            removable: true,
        });
    }
    extra.sort_by(|a, b| a.label.cmp(&b.label));
    volumes.extend(extra);
    volumes
}

fn list_in_volumes(volumes: &[PathBuf], requested: &str) -> Result<AndroidDirectoryJs, String> {
    let canonical_volumes: Vec<PathBuf> = volumes
        .iter()
        .filter_map(|volume| std::fs::canonicalize(volume).ok())
        .collect();
    let primary = canonical_volumes
        .first()
        .cloned()
        .ok_or_else(|| "无法访问共享存储".to_owned())?;
    let requested = requested.trim();
    let candidate: PathBuf = if requested.is_empty() {
        primary.clone()
    } else {
        PathBuf::from(requested)
    };
    let current =
        std::fs::canonicalize(&candidate).map_err(|e| format!("无法打开目录: {e}"))?;
    if !canonical_volumes.iter().any(|root| current.starts_with(root)) || !current.is_dir() {
        return Err("只能浏览设备共享存储中的目录".to_owned());
    }
    let mut entries = Vec::new();
    let read_dir = std::fs::read_dir(&current).map_err(|e| format!("读取目录失败: {e}"))?;
    for entry in read_dir.flatten() {
        let file_type = match entry.file_type() {
            Ok(file_type) if file_type.is_dir() => file_type,
            _ => continue,
        };
        if file_type.is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        entries.push(AndroidDirEntryJs {
            name,
            path: entry.path().to_string_lossy().into_owned(),
        });
    }
    entries.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    let parent = if canonical_volumes.iter().any(|root| &current == root) {
        String::new()
    } else {
        current
            .parent()
            .filter(|parent| canonical_volumes.iter().any(|root| parent.starts_with(root)))
            .map(|parent| parent.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    Ok(AndroidDirectoryJs {
        path: current.to_string_lossy().into_owned(),
        parent,
        entries,
    })
}

#[cfg(test)]
mod tests {
    use super::list_in_volumes;

    #[test]
    fn directory_browser_lists_only_child_directories_within_root() {
        let root = std::env::temp_dir().join(format!(
            "nsh-nas-storage-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let beta = root.join("Beta");
        let alpha = root.join("alpha");
        std::fs::create_dir_all(&alpha).unwrap();
        std::fs::create_dir_all(&beta).unwrap();
        std::fs::write(root.join("file.txt"), b"x").unwrap();
        let volumes = vec![root.clone()];
        let listing = list_in_volumes(&volumes, "").unwrap();
        let names: Vec<_> = listing.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["alpha", "Beta"]);
        assert!(listing.parent.is_empty());
        let nested = list_in_volumes(&volumes, &alpha.to_string_lossy()).unwrap();
        assert_eq!(std::fs::canonicalize(listing.path).unwrap(), std::fs::canonicalize(&root).unwrap());
        assert_eq!(std::fs::canonicalize(nested.parent).unwrap(), std::fs::canonicalize(&root).unwrap());
        assert!(list_in_volumes(&volumes, &root.parent().unwrap().to_string_lossy()).is_err());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
