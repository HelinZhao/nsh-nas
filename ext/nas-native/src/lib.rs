//! NAS 应用的原生模块：供 TSX 调用的 FTP / mDNS 服务 API。
//! 服务运行在后台线程；TSX 通过定时器调用 `poll_events` 拉取事件。

mod config;
mod android_storage;
mod discovery;
mod ftp;
mod ftps;
mod multicast;
mod netif;
mod service;
mod webdav;
mod shell;
mod smb;
mod smb_account;
mod smb_proxy;
mod zt;

use nsh_core::prelude::*;
use service::ServiceManager;
use std::sync::OnceLock;

static MANAGER: OnceLock<ServiceManager> = OnceLock::new();

fn manager() -> &'static ServiceManager {
    MANAGER.get_or_init(|| {
        ServiceManager::new().unwrap_or_else(|e| {
            log::error!("初始化服务管理器失败: {e}");
            unreachable!()
        })
    })
}

/// 判断发现的设备地址里是否包含本机 IP（即本机自己广播的）。
fn is_self_device(addresses: &[String]) -> bool {
    let local: Vec<String> = netif::list_interfaces()
        .into_iter()
        .map(|i| i.ip)
        .collect();
    addresses.iter().any(|a| {
        let bare = a.split('%').next().unwrap_or(a);
        local.iter().any(|ip| ip == bare)
    })
}

/// 暴露给 TSX 的模块，从 `nas-native` 导入。
#[native_module("nas-native")]
fn native(registry: &mut Registry) {
    registry.module::<Nas>();
}

/// 配置项（TSX 对象）。
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct ConfigJs {
    pub instance_name: String,
    pub ftp_port: u16,
    pub share_dir: String,
    pub share_dirs: Vec<String>,
    pub ftp_enabled: bool,
    pub mdns_enabled: bool,
    pub username: String,
    pub password: String,
    pub zt_network_id: String,
    pub smb_enabled: bool,
    pub background_mode: bool,
    pub ftps_enabled: bool,
    pub smb_temp_account: bool,
    pub webdav_enabled: bool,
    pub webdav_port: u16,
}

/// 后台事件（TSX 对象）。
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct EventJs {
    /// 事件类型：log / ftp / mdns / device / lost / error。
    pub kind: String,
    /// 事件文本或设备显示名。
    pub text: String,
    /// 附加字段（如 IP:端口）。
    pub detail: String,
    /// 布尔状态（ftp / mdns 用）。
    pub on: bool,
    /// 发现的设备是否为本机。
    pub is_self: bool,
}

/// 网卡（TSX 对象）。
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct IfaceJs {
    pub name: String,
    pub ip: String,
}

/// Android 直接共享存储的权限状态（TSX 对象）。
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct AndroidStorageStatusJs {
    pub supported: bool,
    pub granted: bool,
    pub root: String,
    pub detail: String,
    pub volumes: Vec<AndroidStorageVolumeJs>,
}

/// Android 共享存储卷（内部存储 / SD 卡等，TSX 对象）。
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct AndroidStorageVolumeJs {
    pub path: String,
    pub label: String,
    pub removable: bool,
}

/// Android 目录项（TSX 对象）。
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct AndroidDirEntryJs {
    pub name: String,
    pub path: String,
}

/// Android 当前目录及子目录列表（TSX 对象）。
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct AndroidDirectoryJs {
    pub path: String,
    pub parent: String,
    pub entries: Vec<AndroidDirEntryJs>,
}

/// ZeroTier 状态（TSX 对象）。
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct ZtStatusJs {
    pub online: bool,
    pub node_id: String,
    pub network_id: String,
    pub virtual_ip: String,
}

/// SMB 状态（TSX 对象）。
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct SmbStatusJs {
    pub admin: bool,
    pub service_running: bool,
    pub shares: Vec<String>,
    pub temp_account_enabled: bool,
    pub temp_account_active: bool,
    pub temp_account_username: String,
    pub temp_account_password: String,
}

/// FTPS 证书与启用状态（TSX 对象）。
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct FtpsInfoJs {
    pub enabled: bool,
    pub fingerprint: String,
    pub cert_path: String,
}

/// NAS 原生服务 API。
#[module]
pub struct Nas;

#[module]
impl Nas {
    /// 启动时按配置恢复服务（FTP / mDNS）。返回空串或错误。
    pub fn restore() -> Result<(), String> {
        let mgr = manager();
        mgr.apply_config(&mgr.config())
    }

    /// 当前配置。
    pub fn config() -> ConfigJs {
        let c = manager().config();
        let share_dirs = c.effective_dirs();
        ConfigJs {
            instance_name: c.instance_name,
            ftp_port: c.ftp_port,
            share_dir: c.share_dir,
            share_dirs,
            ftp_enabled: c.ftp_enabled,
            mdns_enabled: c.mdns_enabled,
            username: c.username,
            password: c.password,
            zt_network_id: c.zt_network_id,
            smb_enabled: c.smb_enabled,
            background_mode: c.background_mode,
            ftps_enabled: c.ftps_enabled,
            smb_temp_account: c.smb_temp_account,
            webdav_enabled: c.webdav_enabled,
            webdav_port: c.webdav_port,
        }
    }

    /// 设置 FTP 启停。返回错误文本（成功返回空串）。
    pub fn set_ftp(enabled: bool) -> Result<(), String> {
        let mgr = manager();
        let mut cfg = mgr.config();
        cfg.ftp_enabled = enabled;
        mgr.set_config(cfg)?;
        if enabled {
            mgr.start_ftp()?;
        } else {
            mgr.stop_ftp();
        }
        Ok(())
    }

    /// 设置 mDNS 启停。返回错误文本（成功返回空串）。
    pub fn set_mdns(enabled: bool) -> Result<(), String> {
        let mgr = manager();
        let mut cfg = mgr.config();
        cfg.mdns_enabled = enabled;
        mgr.set_config(cfg)?;
        if enabled {
            mgr.start_mdns()?;
        } else {
            mgr.stop_mdns();
        }
        Ok(())
    }

    /// 拉取待处理事件（非阻塞）。TSX 定时器每 300ms 调用。
    pub fn poll_events() -> Vec<EventJs> {
        manager()
            .poll_events()
            .into_iter()
            .map(|e| match e {
                service::AppEvent::Log(text) => EventJs {
                    kind: "log".into(),
                    text: text.clone(),
                    detail: String::new(),
                    on: false,
                    is_self: false,
                },
                service::AppEvent::FtpState(on) => EventJs {
                    kind: "ftp".into(),
                    text: String::new(),
                    detail: String::new(),
                    on,
                    is_self: false,
                },
                service::AppEvent::WebDavState(on) => EventJs {
                    kind: "webdav".into(),
                    text: String::new(),
                    detail: String::new(),
                    on,
                    is_self: false,
                },
                service::AppEvent::MdnsState(on) => EventJs {
                    kind: "mdns".into(),
                    text: String::new(),
                    detail: String::new(),
                    on,
                    is_self: false,
                },
                service::AppEvent::ZtState(on) => EventJs {
                    kind: "zt".into(),
                    text: String::new(),
                    detail: String::new(),
                    on,
                    is_self: false,
                },
                service::AppEvent::Device(d) => EventJs {
                    kind: "device".into(),
                    text: d.name,
                    detail: d
                        .addresses
                        .first()
                        .cloned()
                        .map(|ip| format!("{}:{}", ip, d.port))
                        .unwrap_or_default(),
                    on: true,
                    is_self: is_self_device(&d.addresses),
                },
                service::AppEvent::DeviceLost(name) => EventJs {
                    kind: "lost".into(),
                    text: name,
                    detail: String::new(),
                    on: false,
                    is_self: false,
                },
                service::AppEvent::Error(text) => EventJs {
                    kind: "error".into(),
                    text: text.clone(),
                    detail: String::new(),
                    on: false,
                    is_self: false,
                },
            })
            .collect()
    }

    /// 主动重新发起局域网 mDNS 查询；界面保留当前设备列表，随后由新事件更新。
    pub fn refresh_discovery() -> Result<(), String> {
        manager().refresh_discovery()
    }

    /// 使用系统文件管理器打开一个分享目录。
    pub fn open_folder(path: String) -> Result<(), String> {
        shell::open_folder(&path)
    }

    /// 设置后台任务模式：关闭主窗口时隐藏到系统托盘并保持服务运行。
    pub fn set_background_mode(enabled: bool) -> Result<(), String> {
        let mgr = manager();
        let mut cfg = mgr.config();
        cfg.background_mode = enabled;
        mgr.set_config(cfg)
    }

    /// 开启/关闭 FTPS 强制加密；开启前先确保自签证书可用。
    pub fn set_ftps(enabled: bool) -> Result<(), String> {
        let mgr = manager();
        let mut cfg = mgr.config();
        cfg.ftps_enabled = enabled;
        if enabled {
            ftps::server_config(&cfg)?;
        }
        mgr.set_config(cfg)
    }

    /// 当前 FTPS 启用状态、证书 SHA-256 指纹与证书路径。
    pub fn ftps_info() -> FtpsInfoJs {
        let info = ftps::summary(&manager().config());
        FtpsInfoJs {
            enabled: info.enabled,
            fingerprint: info.fingerprint,
            cert_path: info.cert_path,
        }
    }

    /// 本机主要 IP。
    pub fn primary_ip() -> String {
        manager().primary_ip()
    }

    /// 网卡列表。
    pub fn interfaces() -> Vec<IfaceJs> {
        manager()
            .interfaces()
            .into_iter()
            .map(|i| IfaceJs { name: i.name, ip: i.ip })
            .collect()
    }

    /// 打开系统文件夹选择对话框，返回用户选中的目录路径（取消返回空数组）。
    pub async fn pick_folder() -> Vec<String> {
        let answer = pick_paths(
            nsh_core::file_dialog::OpenDialog::folders()
                .multiple(true)
                .title("选择要分享的文件夹"),
        )
        .await;
        match answer {
            Ok(Some(paths)) => paths
                .into_iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect(),
            _ => Vec::new(),
        }
    }

    /// Android：所有文件访问权限状态与共享存储根目录。
    pub fn android_storage_status() -> AndroidStorageStatusJs {
        android_storage::status()
    }

    /// Android：打开本应用的“所有文件访问”系统设置页。
    pub fn open_android_storage_settings() -> Result<(), String> {
        android_storage::open_settings()
    }

    /// Android：列出共享存储中的直接子目录；空路径表示根目录。
    pub fn list_android_directories(path: String) -> Result<AndroidDirectoryJs, String> {
        android_storage::list_directories(&path)
    }

    /// 添加一个分享目录（自动去重、保存配置；若 FTP 正在运行需重启生效）。
    pub fn add_share_dir(path: String) -> Result<(), String> {
        let mgr = manager();
        let mut cfg = mgr.config();
        let dirs = cfg.effective_dirs();
        if dirs.iter().any(|d| d == &path) {
            return Ok(());
        }
        std::fs::create_dir_all(&path).map_err(|e| format!("无法创建目录: {e}"))?;
        let mut dirs = dirs;
        dirs.push(path);
        cfg.share_dirs = dirs;
        mgr.set_config(cfg)
    }

    /// 删除一个分享目录。
    pub fn remove_share_dir(path: String) -> Result<(), String> {
        let mgr = manager();
        let mut cfg = mgr.config();
        cfg.share_dirs.retain(|d| d != &path);
        mgr.set_config(cfg)
    }

    /// 设置 FTP 访问密码（用户名 + 密码；都为空表示匿名）。
    pub fn set_password(username: String, password: String) -> Result<(), String> {
        let mgr = manager();
        let mut cfg = mgr.config();
        cfg.username = username;
        cfg.password = password;
        mgr.set_config(cfg)
    }

    /// 设置 ZeroTier 网络 ID（16 位十六进制；空串表示离开）。
    pub fn set_zt_network(network_id: String) -> Result<(), String> {
        manager().set_zt_network(network_id)
    }

    /// 当前 ZeroTier 状态（在线、节点 ID、网络 ID、虚拟 IP）。
    pub fn zt_status() -> ZtStatusJs {
        let (online, node_id, network_id, virtual_ip) = manager().zt_status();
        ZtStatusJs {
            online,
            node_id,
            network_id,
            virtual_ip,
        }
    }

    /// 开启/关闭 Windows SMB 共享（物理网系统共享 + ZeroTier 虚拟网透明代理）。
    pub fn set_smb(enabled: bool) -> Result<(), String> {
        manager().set_smb(enabled)
    }

    /// 开启/关闭本次会话的 SMB 临时专用账号（需管理员权限，且 SMB 已开启）。
    pub fn set_smb_temp_account(enabled: bool) -> Result<(), String> {
        let mgr = manager();
        let mut cfg = mgr.config();
        if enabled {
            if !cfg.smb_enabled {
                return Err("请先开启 SMB 文件共享，再启用临时专用账号".to_owned());
            }
            let dirs = cfg.effective_dirs();
            crate::smb_account::activate(&dirs)?;
            cfg.smb_temp_account = true;
        } else {
            crate::smb_account::cleanup()?;
            cfg.smb_temp_account = false;
        }
        mgr.set_config(cfg)
    }

    /// 应用退出时清理 SMB 临时账号并撤销其目录权限；成功后关闭临时账号开关。
    pub fn cleanup_smb_account_on_quit() {
        let mgr = manager();
        match crate::smb_account::cleanup() {
            Ok(_) => {
                let mut cfg = mgr.config();
                if cfg.smb_temp_account {
                    cfg.smb_temp_account = false;
                    if let Err(e) = mgr.set_config(cfg) {
                        log::warn!("退出时保存 SMB 临时账号关闭状态失败: {e}");
                    }
                }
            }
            Err(e) => log::warn!("退出时清理 SMB 临时账号失败: {e}"),
        }
    }

    /// 非管理员时：保存 SMB 开启意图并弹 UAC 以管理员身份重启应用，
    /// 重启后自动恢复 SMB 共享与虚拟网代理。用户取消授权则回滚。
    pub fn elevate_and_enable_smb() -> Result<(), String> {
        let mgr = manager();
        let mut cfg = mgr.config();
        cfg.smb_enabled = true;
        mgr.set_config(cfg.clone())?;
        // 先停止本进程的服务，释放 FTP/mDNS/ZeroTier 端口与文件锁，
        // 让随后以管理员身份启动的新进程能顺利绑定。
        mgr.shutdown();
        if let Err(e) = smb::relaunch_as_admin() {
            // 用户取消 UAC：回滚 SMB 意图并恢复本进程服务。
            cfg.smb_enabled = false;
            let _ = mgr.set_config(cfg.clone());
            let _ = mgr.apply_config(&cfg);
            return Err(e);
        }
        // 新进程已由 Shell 创建，由 TSX 侧调用 Application.quit() 优雅退出旧进程。
        Ok(())
    }

    /// Windows SMB 状态（是否管理员、服务是否运行、本应用共享名）。
    pub fn smb_status() -> SmbStatusJs {
        let cfg = manager().config();
        let credentials = crate::smb_account::active();
        SmbStatusJs {
            admin: smb::is_admin(),
            service_running: smb::service_running(),
            shares: smb::our_shares().unwrap_or_default(),
            temp_account_enabled: cfg.smb_temp_account,
            temp_account_active: credentials.is_some(),
            temp_account_username: credentials
                .as_ref()
                .map(|c| c.username.clone())
                .unwrap_or_default(),
            temp_account_password: credentials
                .as_ref()
                .map(|c| c.password.clone())
                .unwrap_or_default(),
        }
    }

    /// 开启/关闭 WebDAV 服务（物理网 + ZeroTier 虚拟网）。
    pub fn set_webdav(enabled: bool) -> Result<(), String> {
        manager().set_webdav(enabled)
    }

    /// 设置 WebDAV 监听端口（1-65535），运行中会自动重启生效。
    pub fn set_webdav_port(port: u16) -> Result<(), String> {
        if port == 0 {
            return Err("端口需在 1-65535 之间".into());
        }
        let mgr = manager();
        let mut cfg = mgr.config();
        cfg.webdav_port = port;
        mgr.set_config(cfg.clone())?;
        if cfg.webdav_enabled {
            mgr.set_webdav(false)?;
            mgr.set_webdav(true)?;
        }
        Ok(())
    }
}
