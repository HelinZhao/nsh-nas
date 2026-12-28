//! 服务管理层：统一编排 FTP 与 mDNS 的生命周期，并把后台事件汇聚给 UI。
//!
//! 线程模型：
//! - FTP / mDNS 运行在各自线程；
//! - 后台线程把事件发送到 `mpsc` channel；
//! - UI（引擎线程）通过 `poll_events()` 非阻塞拉取事件并写入 signal。

use crate::config::Config;
use crate::discovery::{channel, Discovery, DiscoveryEvent};
use crate::ftp::{start as ftp_start, FtpOptions, FtpServer};
use crate::ftps;
use crate::webdav::{self, WebDavOptions, WebDavServer};
use crate::netif;
use crate::zt::{self, ZtFtpService};
use std::sync::{Arc, Mutex};

/// 汇聚到 UI 的事件。
#[derive(Debug, Clone)]
pub enum AppEvent {
    /// 一条日志。
    Log(String),
    /// FTP 运行状态变化。
    FtpState(bool),
    /// WebDAV 运行状态变化。
    WebDavState(bool),
    /// mDNS 注册状态变化。
    MdnsState(bool),
    /// ZeroTier 状态变化（节点在线 / 已入网）。
    ZtState(bool),
    /// 发现的设备。
    Device(crate::discovery::DiscoveredDevice),
    /// 设备消失。
    DeviceLost(String),
    /// 服务出现错误。
    Error(String),
}

/// 服务控制器。整个应用共享一个实例。
pub struct ServiceManager {
    inner: Mutex<Inner>,
    tx: std::sync::mpsc::Sender<AppEvent>,
    rx: Mutex<std::sync::mpsc::Receiver<AppEvent>>,
}

struct Inner {
    config: Config,
    ftp: Option<FtpServer>,
    webdav: Option<WebDavServer>,
    zt_ftp: Option<ZtFtpService>,
    zt_webdav: Option<ZtFtpService>,
    zt_smb: Option<ZtFtpService>,
    zt_net_id: Option<u64>,
    discovery: Option<Discovery>,
    multicast: Option<crate::multicast::MulticastLock>,
    disc_tx: std::sync::mpsc::Sender<DiscoveryEvent>,
    disc_rx: Option<std::sync::mpsc::Receiver<DiscoveryEvent>>,
}

impl ServiceManager {
    pub fn new() -> Result<Self, String> {
        let (tx, rx) = std::sync::mpsc::channel();
        let (disc_tx, disc_rx) = channel();
        Ok(Self {
            inner: Mutex::new(Inner {
                config: Config::load(),
                ftp: None,
                webdav: None,
                zt_ftp: None,
                zt_webdav: None,
                zt_smb: None,
                zt_net_id: None,
                discovery: None,
                multicast: None,
                disc_tx,
                disc_rx: Some(disc_rx),
            }),
            tx,
            rx: Mutex::new(rx),
        })
    }

    /// 非阻塞拉取所有待处理事件。
    pub fn poll_events(&self) -> Vec<AppEvent> {
        // 先抽取发现事件。
        {
            let inner = self.inner.lock().unwrap();
            if let Some(rx) = inner.disc_rx.as_ref() {
                while let Ok(event) = rx.try_recv() {
                    let app_event = match event {
                        DiscoveryEvent::Device(d) => AppEvent::Device(d),
                        DiscoveryEvent::Lost(name) => AppEvent::DeviceLost(name),
                        DiscoveryEvent::Error(e) => AppEvent::Error(e),
                    };
                    let _ = self.tx.send(app_event);
                }
            }
        }
        let rx = self.rx.lock().unwrap();
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }
        events
    }

    /// 当前配置快照。
    pub fn config(&self) -> Config {
        self.inner.lock().unwrap().config.clone()
    }

    /// 更新并保存配置。
    pub fn set_config(&self, config: Config) -> Result<(), String> {
        config.save()?;
        self.inner.lock().unwrap().config = config;
        Ok(())
    }

    /// FTP 是否在运行。
    pub fn is_ftp_running(&self) -> bool {
        self.inner.lock().unwrap().ftp.is_some()
    }

    /// 根据配置构造 FTP 选项。
    fn ftp_options(cfg: &Config) -> Result<FtpOptions, String> {
        let dirs: Vec<std::path::PathBuf> = cfg
            .effective_dirs()
            .into_iter()
            .map(std::path::PathBuf::from)
            .collect();
        let tls = if cfg.ftps_enabled {
            Some(ftps::server_config(cfg)?)
        } else {
            None
        };
        Ok(FtpOptions {
            port: cfg.ftp_port,
            share_dirs: dirs,
            username: cfg.username.clone(),
            password: cfg.password.clone(),
            tls,
        })
    }

    /// 启动虚拟网 FTP（若已加入 ZeroTier 网络）。
    fn start_zt_ftp(inner: &mut Inner, tx: &std::sync::mpsc::Sender<AppEvent>) -> Result<(), String> {
        if inner.zt_ftp.is_some() {
            return Ok(());
        }
        let Some(net_id) = inner.zt_net_id else {
            return Ok(());
        };
        let opts = Self::ftp_options(&inner.config)?;
        let log_tx = tx.clone();
        let log = move |msg: &str| {
            let _ = log_tx.send(AppEvent::Log(msg.to_owned()));
        };
        let svc = zt::start_ftp(net_id, opts, Arc::new(log))?;
        inner.zt_ftp = Some(svc);
        Ok(())
    }

    /// 按 SMB 开关与 ZeroTier 入网状态同步虚拟网 SMB 代理。
    fn sync_zt_smb(inner: &mut Inner, tx: &std::sync::mpsc::Sender<AppEvent>) {
        let should_run = inner.config.smb_enabled && inner.zt_net_id.is_some();
        if !should_run {
            if let Some(svc) = inner.zt_smb.take() {
                svc.stop();
            }
            return;
        }
        if inner.zt_smb.is_some() {
            return;
        }
        let net_id = inner.zt_net_id.unwrap();
        let log_tx = tx.clone();
        let log = move |msg: &str| {
            let _ = log_tx.send(AppEvent::Log(msg.to_owned()));
        };
        match zt::start_smb_proxy(net_id, 445, Arc::new(std::sync::atomic::AtomicBool::new(false)), Arc::new(log)) {
            Ok(svc) => inner.zt_smb = Some(svc),
            Err(e) => {
                let _ = tx.send(AppEvent::Log(format!("虚拟网 SMB 代理启动失败: {e}")));
            }
        }
    }

    /// 启动 FTP 服务（物理网 + ZeroTier 虚拟网）。
    pub fn start_ftp(&self) -> Result<(), String> {
        let mut inner = self.inner.lock().unwrap();
        if inner.ftp.is_some() {
            return Ok(());
        }
        let cfg = inner.config.clone();
        let tx = self.tx.clone();
        let log = move |msg: &str| {
            let _ = tx.send(AppEvent::Log(msg.to_owned()));
        };
        let opts = Self::ftp_options(&cfg)?;
        let server = ftp_start(opts, Arc::new(log))?;
        inner.ftp = Some(server);
        let _ = Self::start_zt_ftp(&mut inner, &self.tx);
        let _ = self.tx.send(AppEvent::FtpState(true));
        Ok(())
    }

    /// 停止 FTP 服务（物理网 + 虚拟网）。
    pub fn stop_ftp(&self) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(server) = inner.ftp.take() {
            server.stop();
        }
        if let Some(svc) = inner.zt_ftp.take() {
            svc.stop();
        }
        let _ = self.tx.send(AppEvent::FtpState(false));
    }

    /// 构造 WebDAV 服务选项（目录与认证、TLS 与 FTP 共用）。
    fn webdav_options(cfg: &Config) -> Result<WebDavOptions, String> {
        let dirs: Vec<std::path::PathBuf> = cfg
            .effective_dirs()
            .into_iter()
            .map(std::path::PathBuf::from)
            .collect();
        let tls = if cfg.ftps_enabled {
            Some(ftps::server_config(cfg)?)
        } else {
            None
        };
        Ok(WebDavOptions {
            port: cfg.webdav_port,
            share_dirs: dirs,
            username: cfg.username.clone(),
            password: cfg.password.clone(),
            tls,
        })
    }

    /// 按 WebDAV 开关与 ZeroTier 入网状态同步虚拟网 WebDAV。
    fn sync_zt_webdav(inner: &mut Inner, tx: &std::sync::mpsc::Sender<AppEvent>) {
        let should_run = inner.webdav.is_some() && inner.zt_net_id.is_some();
        if !should_run {
            if let Some(svc) = inner.zt_webdav.take() {
                svc.stop();
            }
            return;
        }
        if inner.zt_webdav.is_some() {
            return;
        }
        let net_id = inner.zt_net_id.unwrap();
        let opts = match Self::webdav_options(&inner.config) {
            Ok(o) => o,
            Err(e) => {
                let _ = tx.send(AppEvent::Log(format!("虚拟网 WebDAV 配置失败: {e}")));
                return;
            }
        };
        let log_tx = tx.clone();
        let log = move |msg: &str| {
            let _ = log_tx.send(AppEvent::Log(msg.to_owned()));
        };
        match zt::start_webdav(net_id, opts, Arc::new(log)) {
            Ok(svc) => inner.zt_webdav = Some(svc),
            Err(e) => {
                let _ = tx.send(AppEvent::Log(format!("虚拟网 WebDAV 启动失败: {e}")));
            }
        }
    }

    /// 开启/关闭 WebDAV 服务（物理网 + ZeroTier 虚拟网）。
    pub fn set_webdav(&self, enabled: bool) -> Result<(), String> {
        let mut inner = self.inner.lock().unwrap();
        let mut cfg = inner.config.clone();
        if enabled {
            if inner.webdav.is_none() {
                let opts = Self::webdav_options(&cfg)?;
                let log_tx = self.tx.clone();
                let log = move |msg: &str| {
                    let _ = log_tx.send(AppEvent::Log(msg.to_owned()));
                };
                let server = webdav::start(opts, Arc::new(log))?;
                inner.webdav = Some(server);
            }
            cfg.webdav_enabled = true;
        } else {
            if let Some(server) = inner.webdav.take() {
                server.stop();
            }
            if let Some(svc) = inner.zt_webdav.take() {
                svc.stop();
            }
            cfg.webdav_enabled = false;
        }
        cfg.save()?;
        inner.config = cfg;
        Self::sync_zt_webdav(&mut inner, &self.tx);
        let _ = self.tx.send(AppEvent::WebDavState(enabled));
        Ok(())
    }

    /// 设置 ZeroTier 网络 ID（16 位十六进制；空串表示离开）。
    pub fn set_zt_network(&self, id_str: String) -> Result<(), String> {
        let trimmed = id_str.trim().replace(['-', ' '], "");
        let new_id: Option<u64> = if trimmed.is_empty() {
            None
        } else {
            Some(u64::from_str_radix(&trimmed, 16)
                .map_err(|_| "网络 ID 应为 16 位十六进制字符".to_owned())?)
        };
        let mut inner = self.inner.lock().unwrap();
        let old_id = inner.zt_net_id;
        if old_id != new_id {
            let log_tx = self.tx.clone();
            let log = move |msg: &str| {
                let _ = log_tx.send(AppEvent::Log(msg.to_owned()));
            };
            if let Some(old) = old_id {
                let _ = zt::leave(old);
            }
            if let Some(svc) = inner.zt_ftp.take() {
                svc.stop();
            }
            inner.zt_net_id = new_id;
            if let Some(id) = new_id {
                zt::join(id)?;
                let _ = log(&format!("已加入 ZeroTier 网络 {:016x}", id));
                if inner.ftp.is_some() {
                    let _ = Self::start_zt_ftp(&mut inner, &self.tx);
                }
            } else {
                let _ = log("已离开 ZeroTier 网络");
            }
            let _ = self.tx.send(AppEvent::ZtState(new_id.is_some()));
        }
        Self::sync_zt_smb(&mut inner, &self.tx);
        Self::sync_zt_webdav(&mut inner, &self.tx);
        let mut cfg = inner.config.clone();
        cfg.zt_network_id = new_id.map(|id| format!("{id:016x}")).unwrap_or_default();
        cfg.save()?;
        inner.config = cfg;
        Ok(())
    }

    /// 开启/关闭 Windows SMB 共享，并同步虚拟网 SMB 代理。
    pub fn set_smb(&self, enabled: bool) -> Result<(), String> {
        let mut inner = self.inner.lock().unwrap();
        let mut cfg = inner.config.clone();
        if enabled {
            let dirs = cfg.effective_dirs();
            crate::smb::apply(&dirs)?;
            if cfg.smb_temp_account {
                if let Err(e) = crate::smb_account::activate(&dirs) {
                    // 账号/授权失败时不留下没有专用凭据的共享半成品。
                    let _ = crate::smb::clear();
                    let _ = crate::smb_account::cleanup();
                    return Err(format!("SMB 临时账号设置失败: {e}"));
                }
            }
            cfg.smb_enabled = true;
        } else {
            let mut errors = Vec::new();
            if let Err(e) = crate::smb::clear() {
                errors.push(e);
            }
            if let Err(e) = crate::smb_account::cleanup() {
                errors.push(format!("清理 SMB 临时账号失败: {e}"));
            }
            if !errors.is_empty() {
                return Err(errors.join("; "));
            }
            cfg.smb_enabled = false;
            cfg.smb_temp_account = false;
        }
        cfg.save()?;
        inner.config = cfg;
        Self::sync_zt_smb(&mut inner, &self.tx);
        Ok(())
    }

    /// ZeroTier 状态：(在线, 节点 ID, 当前网络 ID, 虚拟 IP)。
    pub fn zt_status(&self) -> (bool, String, String, String) {
        let inner = self.inner.lock().unwrap();
        let online = zt::is_online();
        if let Some(notice) = zt::take_startup_notice() {
            let _ = self.tx.send(AppEvent::Log(notice.to_owned()));
        }
        let node = zt::node_id();
        let (net_str, ip) = match inner.zt_net_id {
            Some(id) => (format!("{id:016x}"), zt::virtual_ip(id)),
            None => (String::new(), String::new()),
        };
        (online, node, net_str, ip)
    }

    /// 启动 mDNS 注册与浏览。
    pub fn start_mdns(&self) -> Result<(), String> {
        let mut inner = self.inner.lock().unwrap();
        if inner.discovery.is_some() {
            return Ok(());
        }
        let multicast = crate::multicast::MulticastLock::acquire()?;
        let mut discovery = Discovery::new(inner.disc_tx.clone())?;
        let cfg = inner.config.clone();
        let ip = netif::primary_ip().unwrap_or_else(|| "127.0.0.1".to_owned());
        discovery.register(&cfg.instance_name, &ip, cfg.ftp_port, 445)?;
        discovery.browse()?;
        inner.discovery = Some(discovery);
        inner.multicast = Some(multicast);
        let _ = self.tx.send(AppEvent::MdnsState(true));
        Ok(())
    }

    /// 停止 mDNS。
    pub fn stop_mdns(&self) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(mut d) = inner.discovery.take() {
            d.unregister();
        }
        inner.multicast.take();
        let _ = self.tx.send(AppEvent::MdnsState(false));
    }

    /// 主动重新发起局域网发现查询；未开启 mDNS 时返回错误。
    pub fn refresh_discovery(&self) -> Result<(), String> {
        let mut inner = self.inner.lock().unwrap();
        match inner.discovery.as_mut() {
            Some(discovery) => discovery.refresh(),
            None => Err("mDNS 自动发现未开启".to_owned()),
        }
    }

    /// 按当前配置同步服务状态（启动/停止）。
    pub fn apply_config(&self, cfg: &Config) -> Result<(), String> {
        // ZeroTier：先把网络 ID 设置好（不启动 FTP），再按 ftp_enabled 启动双网 FTP。
        let trimmed = cfg.zt_network_id.trim().replace(['-', ' '], "");
        if !trimmed.is_empty() {
            if let Ok(id) = u64::from_str_radix(&trimmed, 16) {
                if self.inner.lock().unwrap().zt_net_id != Some(id) {
                    let _ = self.set_zt_network(trimmed.clone());
                }
            }
        }
        // FTP。
        if cfg.ftp_enabled && !self.is_ftp_running() {
            self.start_ftp()?;
        } else if !cfg.ftp_enabled && self.is_ftp_running() {
            self.stop_ftp();
        }
        // WebDAV。
        if cfg.webdav_enabled && !self.inner.lock().unwrap().webdav.is_some() {
            self.set_webdav(true)?;
        } else if !cfg.webdav_enabled && self.inner.lock().unwrap().webdav.is_some() {
            self.set_webdav(false)?;
        }
        // mDNS。
        let mdns_on = self.inner.lock().unwrap().discovery.is_some();
        if cfg.mdns_enabled && !mdns_on {
            self.start_mdns()?;
        } else if !cfg.mdns_enabled && mdns_on {
            self.stop_mdns();
        }
        // SMB：按配置恢复（未提权时仅记录提示，不阻断 FTP/mDNS）。
        if cfg.smb_enabled {
            let dirs = cfg.effective_dirs();
            match crate::smb::apply(&dirs) {
                Ok(names) => {
                    let _ = self.tx.send(AppEvent::Log(format!("SMB 共享已就绪: {}", names.join(", "))));
                    if cfg.smb_temp_account {
                        match crate::smb_account::activate(&dirs) {
                            Ok(credentials) => {
                                let _ = self.tx.send(AppEvent::Log(format!(
                                    "SMB 临时专用账号已启用: {}",
                                    credentials.username
                                )));
                            }
                            Err(e) => {
                                let _ = crate::smb_account::cleanup();
                                let _ = self.tx.send(AppEvent::Log(format!(
                                    "SMB 临时账号未启用: {e}"
                                )));
                            }
                        }
                    } else if let Err(e) = crate::smb_account::cleanup() {
                        let _ = self.tx.send(AppEvent::Log(format!(
                            "清理旧 SMB 临时账号失败: {e}"
                        )));
                    }
                }
                Err(e) => {
                    let _ = crate::smb_account::cleanup();
                    let _ = self.tx.send(AppEvent::Log(format!("SMB 共享未启用: {e}")));
                }
            }
        } else if let Err(e) = crate::smb_account::cleanup() {
            let _ = self.tx.send(AppEvent::Log(format!(
                "清理旧 SMB 临时账号失败: {e}"
            )));
        }
        {
            let mut inner = self.inner.lock().unwrap();
            Self::sync_zt_smb(&mut inner, &self.tx);
            Self::sync_zt_webdav(&mut inner, &self.tx);
        }
        Ok(())
    }

    /// 本机主要 IP。
    pub fn primary_ip(&self) -> String {
        netif::primary_ip().unwrap_or_else(|| "未检测到".to_owned())
    }

    /// 网卡列表。
    pub fn interfaces(&self) -> Vec<netif::Interface> {
        netif::list_interfaces()
    }

    /// 关闭所有服务。
    #[allow(dead_code)]
    pub fn shutdown(&self) {
        self.stop_ftp();
        self.stop_mdns();
        let mut inner = self.inner.lock().unwrap();
        if let Some(svc) = inner.zt_smb.take() {
            svc.stop();
        }
        if let Some(server) = inner.webdav.take() {
            server.stop();
        }
        if let Some(svc) = inner.zt_webdav.take() {
            svc.stop();
        }
    }
}
