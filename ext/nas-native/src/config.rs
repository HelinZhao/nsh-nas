//! 应用配置：持久化到用户目录下的 JSON 文件。
//! 不使用任何 "C 盘空间规避" 的路径重定向（按需求忽略该项）。

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// FTP 服务端口（非特权端口，全平台无需管理员权限）。
pub const DEFAULT_FTP_PORT: u16 = 2121;
/// Windows 系统 SMB 端口。
pub const DEFAULT_SMB_PORT: u16 = 445;
/// Android 用户态 SMB 的非特权默认端口（免 Root）。
pub const ANDROID_SMB_PORT: u16 = 1445;
pub const DEFAULT_WEBDAV_PORT: u16 = 8080;
/// 远程管理 HTTP 服务端口（默认 8088，与 WebDAV 8080 区分）。
pub const DEFAULT_ADMIN_PORT: u16 = 8088;
/// mDNS 服务类型。
pub const SERVICE_TYPE: &str = "_nasapp._tcp.local.";
/// 无法读取设备名称时的回退实例名。
pub const DEFAULT_INSTANCE: &str = "NSH-NAS";

/// 设备名称（Windows 计算机名 / Android 系统设备名），作为默认实例名。
pub fn default_instance_name() -> String {
    crate::android_storage::device_name().unwrap_or_else(|| DEFAULT_INSTANCE.to_owned())
}

/// 外观模式：跟随系统 / 浅色 / 深色。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum AppearanceMode {
    /// 跟随系统（默认）。
    #[default]
    System,
    /// 始终浅色。
    Light,
    /// 始终深色。
    Dark,
}

impl AppearanceMode {
    pub fn label(self) -> &'static str {
        match self {
            AppearanceMode::System => "跟随系统",
            AppearanceMode::Light => "浅色",
            AppearanceMode::Dark => "深色",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    /// 实例名（mDNS 广播名）。
    pub instance_name: String,
    /// FTP 监听端口。
    pub ftp_port: u16,
    /// 共享目录（旧版单目录，保留兼容）。
    pub share_dir: String,
    /// 共享目录列表（可多个）。
    #[serde(default)]
    pub share_dirs: Vec<String>,
    /// 只读分享目录列表（路径与 share_dirs 一致；这些目录禁止上传/修改/删除，对所有访问者生效）。
    #[serde(default)]
    pub readonly_dirs: Vec<String>,
    /// 是否启用 FTP。
    pub ftp_enabled: bool,
    /// 是否启用 mDNS 广播。
    pub mdns_enabled: bool,
    /// 用户名（可选，空表示匿名）。
    pub username: String,
    /// 密码（可选）。
    pub password: String,
    /// 外观模式（跟随系统 / 浅色 / 深色）。
    #[serde(default)]
    pub appearance: AppearanceMode,
    /// ZeroTier 网络 ID（16 位十六进制，空表示未加入）。
    #[serde(default)]
    pub zt_network_id: String,
    /// 是否启用 Windows SMB 共享。
    #[serde(default)]
    pub smb_enabled: bool,
    /// 后台任务模式：关闭主窗口时隐藏到系统托盘，服务继续运行。
    #[serde(default)]
    pub background_mode: bool,
    /// 显式 FTPS（AUTH TLS）：同端口强制加密 FTP 控制与数据通道。
    #[serde(default)]
    pub ftps_enabled: bool,
    /// SMB 开启时同时创建仅限分享目录的 Windows 临时专用账号。
    #[serde(default)]
    pub smb_temp_account: bool,
    /// SMB 监听端口；Windows 系统 SMB 固定 445，Android 用户态 SMB 默认 1445。
    #[serde(default = "default_smb_port")]
    pub smb_port: u16,
    /// 是否启用 WebDAV 服务。
    #[serde(default)]
    pub webdav_enabled: bool,
    /// WebDAV 监听端口（默认 8080）。
    #[serde(default = "default_webdav_port")]
    pub webdav_port: u16,
    /// 是否启用远程管理 HTTP 服务。
    #[serde(default)]
    pub admin_enabled: bool,
    /// 远程管理监听端口（默认 8088）。
    #[serde(default = "default_admin_port")]
    pub admin_port: u16,
    /// 远程管理界面静态文件目录（nsh package --target web 的产物；空表示默认目录）。
    #[serde(default)]
    pub admin_web_dir: String,
}

fn default_webdav_port() -> u16 {
    DEFAULT_WEBDAV_PORT
}

fn default_admin_port() -> u16 {
    DEFAULT_ADMIN_PORT
}

pub fn default_smb_port() -> u16 {
    if cfg!(target_os = "android") {
        ANDROID_SMB_PORT
    } else {
        DEFAULT_SMB_PORT
    }
}

impl Default for Config {
    fn default() -> Self {
        let share = default_share_dir();
        Self {
            instance_name: default_instance_name(),
            ftp_port: DEFAULT_FTP_PORT,
            share_dir: share.to_string_lossy().into_owned(),
            share_dirs: vec![share.to_string_lossy().into_owned()],
            readonly_dirs: Vec::new(),
            ftp_enabled: false,
            mdns_enabled: true,
            username: String::new(),
            password: String::new(),
            appearance: AppearanceMode::System,
            zt_network_id: String::new(),
            smb_enabled: false,
            background_mode: false,
            ftps_enabled: false,
            smb_temp_account: false,
            smb_port: default_smb_port(),
            webdav_enabled: false,
            webdav_port: DEFAULT_WEBDAV_PORT,
            admin_enabled: false,
            admin_port: DEFAULT_ADMIN_PORT,
            admin_web_dir: String::new(),
        }
    }
}

/// 真实路径是否位于任一只读分享目录内（含其所有子目录与文件）。
/// `Path::starts_with` 按路径组件比较，子目录自动生效且不会误匹配同前缀目录。
pub fn is_readonly_path(readonly_dirs: &[PathBuf], path: &Path) -> bool {
    readonly_dirs.iter().any(|ro| path.starts_with(ro))
}

/// Android 应用数据目录。`nsh_core::data_dir()` 只在 NSH 引擎线程上有值，
/// 远程管理等后台线程调用时必须使用启动时缓存的路径，否则会退回到只读的 `/`。
#[cfg(target_os = "android")]
static ANDROID_DATA_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// 在 NSH 引擎线程上缓存 Android 应用数据目录，供后台线程使用。
#[cfg(target_os = "android")]
pub fn remember_app_data_dir() {
    if let Some(dir) = nsh_core::data_dir() {
        let _ = ANDROID_DATA_DIR.set(dir);
    }
}

#[cfg(target_os = "android")]
fn app_data_dir() -> Option<PathBuf> {
    ANDROID_DATA_DIR
        .get()
        .cloned()
        .or_else(nsh_core::data_dir)
}

/// 默认共享目录：用户主目录下的 `NSH-NAS-Share`。
pub fn default_share_dir() -> PathBuf {
    #[cfg(target_os = "android")]
    if let Some(dir) = app_data_dir() {
        return dir.join("shares");
    }
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join("NSH-NAS-Share")
}

/// 配置文件路径：`%APPDATA%\NSH-NAS\config.json`（Windows）或 `~/.config/NSH-NAS/config.json`。
pub fn config_path() -> PathBuf {
    #[cfg(target_os = "windows")]
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("USERPROFILE")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."))
                .join("AppData\\Roaming")
        });
    #[cfg(target_os = "android")]
    let base = app_data_dir().unwrap_or_else(|| PathBuf::from("."));
    #[cfg(all(not(target_os = "windows"), not(target_os = "android")))]
    let base = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".config");

    base.join("NSH-NAS").join("config.json")
}

impl Config {
    /// 远程管理界面静态文件根目录：优先自定义，否则用配置文件同级的 `web` 目录。
    pub fn admin_web_dir(&self) -> PathBuf {
        if self.admin_web_dir.trim().is_empty() {
            config_path()
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join("web")
        } else {
            PathBuf::from(&self.admin_web_dir)
        }
    }

    /// 从磁盘加载；不存在或损坏时返回默认值。
    pub fn load() -> Self {
        let path = config_path();
        let mut cfg = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
                log::warn!("配置文件解析失败，使用默认值: {e}");
                Self::default()
            }),
            Err(_) => Self::default(),
        };
        // 兼容旧配置：没有 share_dirs 时用 share_dir 迁移。
        if cfg.share_dirs.is_empty() && !cfg.share_dir.is_empty() {
            cfg.share_dirs = vec![cfg.share_dir.clone()];
        }
        // 旧版默认实例名迁移为设备名；空值同样回填。
        if cfg.instance_name.trim().is_empty() || cfg.instance_name == DEFAULT_INSTANCE {
            cfg.instance_name = default_instance_name();
        }
        cfg
    }

    /// 有效的分享目录列表（去重、过滤空串）。
    pub fn effective_dirs(&self) -> Vec<String> {
        let mut seen = std::collections::HashSet::new();
        self.share_dirs
            .iter()
            .filter(|d| !d.is_empty() && seen.insert(d.as_str()))
            .cloned()
            .collect()
    }

    /// 有效的只读分享目录列表（去重、过滤空串，且只保留仍是分享目录的项）。
    pub fn effective_readonly_dirs(&self) -> Vec<String> {
        let dirs = self.effective_dirs();
        let mut seen = std::collections::HashSet::new();
        self.readonly_dirs
            .iter()
            .filter(|d| dirs.contains(d) && seen.insert(d.as_str()))
            .cloned()
            .collect()
    }

    /// 保存到磁盘。
    pub fn save(&self) -> Result<(), String> {
        let path = config_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&path, text).map_err(|e| e.to_string())
    }
}
