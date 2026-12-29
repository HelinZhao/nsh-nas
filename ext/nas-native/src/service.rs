//! 服务管理层：统一编排 FTP 与 mDNS 的生命周期，并把后台事件汇聚给 UI。
//!
//! 线程模型：
//! - FTP / mDNS 运行在各自线程；
//! - 后台线程把事件发送到 `mpsc` channel；
//! - UI（引擎线程）通过 `poll_events()` 非阻塞拉取事件并写入 signal。

use crate::admin::{self, AdminOptions, AdminServer};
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
    admin: Option<AdminServer>,
    zt_admin: Option<ZtFtpService>,
    zt_ftp: Option<ZtFtpService>,
    zt_webdav: Option<ZtFtpService>,
    zt_smb: Option<ZtFtpService>,
    smb_userspace: Option<crate::smb_userspace::SmbUserspaceServer>,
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
                admin: None,
                zt_admin: None,
                zt_ftp: None,
                zt_webdav: None,
                zt_smb: None,
                smb_userspace: None,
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
        let readonly_dirs: Vec<std::path::PathBuf> = cfg
            .effective_readonly_dirs()
            .into_iter()
            .map(std::path::PathBuf::from)
            .collect();
        Ok(FtpOptions {
            port: cfg.ftp_port,
            share_dirs: dirs,
            readonly_dirs,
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
        let local_port = inner.config.smb_port;
        match zt::start_smb_proxy(net_id, local_port, Arc::new(std::sync::atomic::AtomicBool::new(false)), Arc::new(log)) {
            Ok(svc) => inner.zt_smb = Some(svc),
            Err(e) => {
                let _ = tx.send(AppEvent::Log(format!("虚拟网 SMB 代理启动失败: {e}")));
            }
        }
    }

    #[cfg(target_os = "android")]
    fn start_smb_userspace(
        inner: &mut Inner,
        cfg: &Config,
        tx: &std::sync::mpsc::Sender<AppEvent>,
    ) -> Result<(), String> {
        if inner.smb_userspace.as_ref().is_some_and(|server| server.is_running()) {
            return Ok(());
        }
        Self::stop_smb_userspace(inner);
        if cfg.smb_port == 0 {
            return Err("SMB 端口必须在 1-65535 之间".to_owned());
        }
        let dirs = cfg.effective_dirs();
        if dirs.is_empty() {
            return Err("至少需要一个分享目录".to_owned());
        }
        let log_tx = tx.clone();
        let log: Arc<crate::ftp::LogFn> = Arc::new(move |msg: &str| {
            let _ = log_tx.send(AppEvent::Log(msg.to_owned()));
        });
        let readonly = cfg.effective_readonly_dirs();
        let server = crate::smb_userspace::start(
            cfg.smb_port,
            &dirs,
            &readonly,
            &cfg.username,
            &cfg.password,
            log,
        )?;
        inner.smb_userspace = Some(server);
        Ok(())
    }

    #[cfg(target_os = "android")]
    fn stop_smb_userspace(inner: &mut Inner) {
        if let Some(mut server) = inner.smb_userspace.take() {
            server.stop();
        }
    }

    /// Android 用户态 SMB 是否运行及共享名称（用于状态展示与日志）。
    #[cfg(target_os = "android")]
    pub fn smb_userspace_status(&self) -> (bool, Vec<String>) {
        let inner = self.inner.lock().unwrap();
        match inner.smb_userspace.as_ref() {
            Some(server) if server.is_running() => (true, server.shares.clone()),
            _ => (false, Vec::new()),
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
        let readonly_dirs: Vec<std::path::PathBuf> = cfg
            .effective_readonly_dirs()
            .into_iter()
            .map(std::path::PathBuf::from)
            .collect();
        Ok(WebDavOptions {
            port: cfg.webdav_port,
            share_dirs: dirs,
            readonly_dirs,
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

    /// 按远程管理开关与 ZeroTier 入网状态同步虚拟网 HTTP 管理入口。
    fn sync_zt_admin(inner: &mut Inner, tx: &std::sync::mpsc::Sender<AppEvent>) {
        let should_run = inner.admin.is_some() && inner.zt_net_id.is_some();
        if !should_run {
            if let Some(svc) = inner.zt_admin.take() {
                svc.stop();
            }
            return;
        }
        if inner.zt_admin.is_some() {
            return;
        }
        let net_id = inner.zt_net_id.unwrap();
        let cfg = &inner.config;
        let opts = AdminOptions {
            port: cfg.admin_port,
            username: cfg.username.clone(),
            password: cfg.password.clone(),
            web_dir: cfg.admin_web_dir(),
        };
        let log_tx = tx.clone();
        let log = move |msg: &str| {
            let _ = log_tx.send(AppEvent::Log(msg.to_owned()));
        };
        match zt::start_admin(net_id, opts, Arc::new(log)) {
            Ok(svc) => inner.zt_admin = Some(svc),
            Err(e) => {
                let _ = tx.send(AppEvent::Log(format!("虚拟网远程管理启动失败: {e}")));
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

    /// 开启/关闭远程管理 HTTP 服务（物理网；Basic Auth 复用现有账号密码）。
    pub fn set_admin(&self, enabled: bool) -> Result<(), String> {
        let mut inner = self.inner.lock().unwrap();
        let mut cfg = inner.config.clone();
        if enabled {
            if cfg.username.is_empty() && cfg.password.is_empty() {
                return Err("远程管理需要登录凭据，请先在“安全”页设置访问用户名和密码".to_owned());
            }
            if inner.admin.is_none() {
                let opts = AdminOptions {
                    port: cfg.admin_port,
                    username: cfg.username.clone(),
                    password: cfg.password.clone(),
                    web_dir: cfg.admin_web_dir(),
                };
                let log_tx = self.tx.clone();
                let log = move |msg: &str| {
                    let _ = log_tx.send(AppEvent::Log(msg.to_owned()));
                };
                let server = admin::start(opts, Arc::new(log))?;
                inner.admin = Some(server);
            }
            cfg.admin_enabled = true;
        } else {
            if let Some(server) = inner.admin.take() {
                server.stop();
            }
            if let Some(svc) = inner.zt_admin.take() {
                svc.stop();
            }
            cfg.admin_enabled = false;
        }
        cfg.save()?;
        inner.config = cfg;
        if enabled {
            Self::sync_zt_admin(&mut inner, &self.tx);
        }
        Ok(())
    }

    /// 设置远程管理监听端口（1-65535），运行中会自动重启生效。
    pub fn set_admin_port(&self, port: u16) -> Result<(), String> {
        if port == 0 {
            return Err("端口需在 1-65535 之间".into());
        }
        let mut cfg = self.config();
        cfg.admin_port = port;
        self.set_config(cfg.clone())?;
        if cfg.admin_enabled {
            self.set_admin(false)?;
            self.set_admin(true)?;
        }
        Ok(())
    }

    /// 远程管理地址（`http://<本机IP>:<端口>`）；未开启时返回空串。
    pub fn admin_url(&self) -> String {
        let cfg = self.config();
        if !cfg.admin_enabled {
            return String::new();
        }
        let ip = netif::primary_ip().unwrap_or_else(|| "127.0.0.1".to_owned());
        format!("http://{ip}:{}", cfg.admin_port)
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
        Self::sync_zt_admin(&mut inner, &self.tx);
        let mut cfg = inner.config.clone();
        cfg.zt_network_id = new_id.map(|id| format!("{id:016x}")).unwrap_or_default();
        cfg.save()?;
        inner.config = cfg;
        Ok(())
    }

    /// 开启/关闭 SMB 共享，并同步虚拟网 SMB 代理。
    /// Windows 使用系统 SMB，Android 使用内置用户态 SMB 服务端。
    pub fn set_smb(&self, enabled: bool) -> Result<(), String> {
        let mut inner = self.inner.lock().unwrap();
        let mut cfg = inner.config.clone();
        #[cfg(target_os = "android")]
        {
            if enabled {
                Self::start_smb_userspace(&mut inner, &cfg, &self.tx)?;
                cfg.smb_enabled = true;
                cfg.smb_temp_account = false;
            } else {
                Self::stop_smb_userspace(&mut inner);
                cfg.smb_enabled = false;
                cfg.smb_temp_account = false;
            }
            cfg.save()?;
            inner.config = cfg;
            Self::sync_zt_smb(&mut inner, &self.tx);
            return Ok(());
        }
        #[cfg(not(target_os = "android"))]
        {
        if enabled {
            let dirs = cfg.effective_dirs();
            let readonly = cfg.effective_readonly_dirs();
            crate::smb::apply(&dirs, &readonly)?;
            if cfg.smb_temp_account {
                if let Err(e) = crate::smb_account::activate(&dirs, &readonly) {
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
        discovery.register(&cfg.instance_name, &ip, cfg.ftp_port, cfg.smb_port)?;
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
        #[cfg(target_os = "android")]
        {
            let running = self
                .inner
                .lock()
                .unwrap()
                .smb_userspace
                .as_ref()
                .is_some_and(|server| server.is_running());
            if cfg.smb_enabled && !running {
                let mut inner = self.inner.lock().unwrap();
                let cfg_owned = inner.config.clone();
                if let Err(e) = Self::start_smb_userspace(&mut inner, &cfg_owned, &self.tx) {
                    let _ = self
                        .tx
                        .send(AppEvent::Log(format!("Android SMB 共享未启用: {e}")));
                }
            } else if !cfg.smb_enabled && running {
                let mut inner = self.inner.lock().unwrap();
                Self::stop_smb_userspace(&mut inner);
            }
        }
        #[cfg(not(target_os = "android"))]
        {
        if cfg.smb_enabled {
            let dirs = cfg.effective_dirs();
            let readonly = cfg.effective_readonly_dirs();
            match crate::smb::apply(&dirs, &readonly) {
                Ok(names) => {
                    let _ = self.tx.send(AppEvent::Log(format!("SMB 共享已就绪: {}", names.join(", "))));
                    if cfg.smb_temp_account {
                        match crate::smb_account::activate(&dirs, &readonly) {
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
        }
        // 远程管理服务：按配置恢复（未设置凭据时仅记录提示，不阻断其他服务）。
        if cfg.admin_enabled && self.inner.lock().unwrap().admin.is_none() {
            if cfg.username.is_empty() && cfg.password.is_empty() {
                let _ = self.tx.send(AppEvent::Log("远程管理未启用：请先设置访问用户名和密码".to_owned()));
            } else if let Err(e) = self.set_admin(true) {
                let _ = self.tx.send(AppEvent::Log(format!("远程管理启动失败: {e}")));
            }
        } else if !cfg.admin_enabled && self.inner.lock().unwrap().admin.is_some() {
            let _ = self.set_admin(false);
        }
        {
            let mut inner = self.inner.lock().unwrap();
            Self::sync_zt_smb(&mut inner, &self.tx);
            Self::sync_zt_webdav(&mut inner, &self.tx);
            Self::sync_zt_admin(&mut inner, &self.tx);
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

    // ---- 以下为配置与服务的组合操作，供本地 native API 与远程管理 API 共用 ----

    /// 设置 FTP 启停并同步虚拟网。
    pub fn set_ftp(&self, enabled: bool) -> Result<(), String> {
        let mgr = self;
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

    /// 设置 mDNS 启停。
    pub fn set_mdns(&self, enabled: bool) -> Result<(), String> {
        let mgr = self;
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

    /// 设置后台任务模式（关闭主窗口时隐藏到托盘）。
    pub fn set_background_mode(&self, enabled: bool) -> Result<(), String> {
        let mut cfg = self.config();
        cfg.background_mode = enabled;
        self.set_config(cfg)
    }

    /// 设置 FTPS 强制加密；开启前先确保自签证书可用。
    pub fn set_ftps(&self, enabled: bool) -> Result<(), String> {
        let mut cfg = self.config();
        cfg.ftps_enabled = enabled;
        if enabled {
            ftps::server_config(&cfg)?;
        }
        self.set_config(cfg)
    }

    /// 分享目录增删/权限切换后，让所有已启用的文件协议按新配置重建（含各自 ZT 代理）。
    fn restart_file_services(&self, cfg: &Config) -> Result<(), String> {
        let mut errors = Vec::new();
        if cfg.ftp_enabled {
            self.stop_ftp();
            if let Err(e) = self.start_ftp() {
                errors.push(format!("FTP 重启失败: {e}"));
            }
        }
        if cfg.webdav_enabled
            && let Err(e) = self
                .set_webdav(false)
                .and_then(|_| self.set_webdav(true))
        {
            errors.push(format!("WebDAV 重启失败: {e}"));
        }
        if cfg.smb_enabled {
            #[cfg(target_os = "android")]
            {
                let mut inner = self.inner.lock().unwrap();
                Self::stop_smb_userspace(&mut inner);
                if let Err(e) = Self::start_smb_userspace(&mut inner, cfg, &self.tx) {
                    errors.push(format!("Android SMB 重启失败: {e}"));
                } else if let Some(svc) = inner.zt_smb.take() {
                    svc.stop();
                    Self::sync_zt_smb(&mut inner, &self.tx);
                }
            }
            #[cfg(not(target_os = "android"))]
            {
                let dirs = cfg.effective_dirs();
                let readonly = cfg.effective_readonly_dirs();
                if let Err(e) = crate::smb::apply(&dirs, &readonly) {
                    errors.push(format!("SMB 共享权限刷新失败: {e}"));
                } else if cfg.smb_temp_account
                    && let Err(e) = crate::smb_account::activate(&dirs, &readonly)
                {
                    errors.push(format!("SMB 临时账号权限刷新失败: {e}"));
                }
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }

    /// 添加一个分享目录（自动去重、创建目录、保存配置并刷新已运行的文件服务）。
    pub fn add_share_dir(&self, path: String) -> Result<(), String> {
        let mut cfg = self.config();
        let dirs = cfg.effective_dirs();
        if dirs.iter().any(|d| d == &path) {
            return Ok(());
        }
        std::fs::create_dir_all(&path).map_err(|e| format!("无法创建目录: {e}"))?;
        let mut dirs = dirs;
        dirs.push(path);
        cfg.share_dirs = dirs;
        self.set_config(cfg.clone())?;
        self.restart_file_services(&cfg)
    }

    /// 删除一个分享目录，并刷新已运行的文件服务。
    pub fn remove_share_dir(&self, path: String) -> Result<(), String> {
        let mut cfg = self.config();
        cfg.share_dirs.retain(|d| d != &path);
        cfg.readonly_dirs.retain(|d| d != &path);
        self.set_config(cfg.clone())?;
        self.restart_file_services(&cfg)
    }

    /// 设置某个分享目录的只读权限（只读对其所有子目录生效）。
    /// FTP/WebDAV/SMB 在启动时快照目录权限，变更后需重启已运行的服务。
    pub fn set_share_readonly(&self, path: String, read_only: bool) -> Result<(), String> {
        let mut cfg = self.config();
        if !cfg.effective_dirs().contains(&path) {
            return Err("该目录不在分享目录中".to_owned());
        }
        cfg.readonly_dirs.retain(|d| d != &path);
        if read_only {
            cfg.readonly_dirs.push(path);
        }
        self.set_config(cfg.clone())?;
        self.restart_file_services(&cfg)
    }

    /// 设置 FTP / WebDAV / 远程管理的访问凭据（都为空表示匿名；
    /// 但远程管理不接受匿名，凭据清空会自动关闭管理服务）。
    pub fn set_password(&self, username: String, password: String) -> Result<(), String> {
        let mut cfg = self.config();
        cfg.username = username;
        cfg.password = password;
        self.set_config(cfg.clone())?;
        let mut errors = Vec::new();
        // 所有协议的凭据都在启动时快照；改密码后统一重启已运行的服务，包含各自 ZT 代理。
        // 管理服务的凭据在启动时快照，密码变更后需重启以生效。
        if cfg.admin_enabled {
            match self.set_admin(false) {
                Ok(()) => {
                    if cfg.username.is_empty() && cfg.password.is_empty() {
                        cfg.admin_enabled = false;
                        if let Err(e) = self.set_config(cfg.clone()) {
                            errors.push(format!("保存远程管理关闭状态失败: {e}"));
                        }
                    } else if let Err(e) = self.set_admin(true) {
                        errors.push(format!("远程管理重启失败: {e}"));
                    }
                }
                Err(e) => errors.push(format!("远程管理停止失败: {e}")),
            }
        }
        if cfg.ftp_enabled {
            self.stop_ftp();
            if let Err(e) = self.start_ftp() {
                errors.push(format!("FTP 重启失败: {e}"));
            }
        }
        if cfg.webdav_enabled
            && let Err(e) = self
                .set_webdav(false)
                .and_then(|_| self.set_webdav(true))
        {
            errors.push(format!("WebDAV 重启失败: {e}"));
        }
        // Android 用户态 SMB 的用户表在启动时快照；凭据变化后立即按新配置重启。
        #[cfg(target_os = "android")]
        if cfg.smb_enabled {
            let mut inner = self.inner.lock().unwrap();
            Self::stop_smb_userspace(&mut inner);
            match Self::start_smb_userspace(&mut inner, &cfg, &self.tx) {
                Ok(()) => {
                    if let Some(svc) = inner.zt_smb.take() {
                        svc.stop();
                    }
                    Self::sync_zt_smb(&mut inner, &self.tx);
                }
                Err(e) => errors.push(format!("Android SMB 重启失败: {e}")),
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }

    /// 设置 WebDAV 监听端口（1-65535），运行中自动重启生效。
    pub fn set_webdav_port(&self, port: u16) -> Result<(), String> {
        if port == 0 {
            return Err("端口需在 1-65535 之间".into());
        }
        let mut cfg = self.config();
        cfg.webdav_port = port;
        self.set_config(cfg.clone())?;
        if cfg.webdav_enabled {
            self.set_webdav(false)?;
            self.set_webdav(true)?;
        }
        Ok(())
    }

    /// Android 用户态 SMB 监听端口；开启时安全地重启服务与虚拟网代理。
    #[cfg(target_os = "android")]
    pub fn set_smb_port(&self, port: u16) -> Result<(), String> {
        if port == 0 {
            return Err("端口需在 1-65535 之间".into());
        }
        let mut inner = self.inner.lock().unwrap();
        let old_cfg = inner.config.clone();
        if old_cfg.smb_port == port {
            return Ok(());
        }
        let mut new_cfg = old_cfg.clone();
        new_cfg.smb_port = port;
        let was_enabled = new_cfg.smb_enabled;
        if was_enabled {
            Self::stop_smb_userspace(&mut inner);
        }
        if let Err(e) = new_cfg.save() {
            if was_enabled {
                let _ = Self::start_smb_userspace(&mut inner, &old_cfg, &self.tx);
            }
            return Err(e);
        }
        inner.config = new_cfg.clone();
        if was_enabled {
            if let Err(e) = Self::start_smb_userspace(&mut inner, &new_cfg, &self.tx) {
                inner.config = old_cfg.clone();
                let _ = old_cfg.save();
                if let Err(re) = Self::start_smb_userspace(&mut inner, &old_cfg, &self.tx) {
                    let _ = self.tx.send(AppEvent::Log(format!(
                        "SMB 端口回滚后重启失败: {re}"
                    )));
                }
                return Err(e);
            }
        }
        if let Some(svc) = inner.zt_smb.take() {
            svc.stop();
        }
        Self::sync_zt_smb(&mut inner, &self.tx);
        Ok(())
    }

    #[cfg(not(target_os = "android"))]
    pub fn set_smb_port(&self, _port: u16) -> Result<(), String> {
        Err("Windows 系统 SMB 固定使用 445，端口设置仅适用于 Android 用户态 SMB".to_owned())
    }

    /// 开启/关闭本次会话的 SMB 临时专用账号。
    pub fn set_smb_temp_account(&self, enabled: bool) -> Result<(), String> {
        if cfg!(target_os = "android") {
            let _ = enabled;
            return Err("Android 用户态 SMB 不使用 Windows 临时账号；请使用共享用户名和密码".to_owned());
        }
        let mut cfg = self.config();
        if enabled {
            if !cfg.smb_enabled {
                return Err("请先开启 SMB 文件共享，再启用临时专用账号".to_owned());
            }
            let dirs = cfg.effective_dirs();
            let readonly = cfg.effective_readonly_dirs();
            crate::smb_account::activate(&dirs, &readonly)?;
            cfg.smb_temp_account = true;
        } else {
            crate::smb_account::cleanup()?;
            cfg.smb_temp_account = false;
        }
        self.set_config(cfg)
    }

    /// 退出时清理 SMB 临时账号并撤销其目录权限；成功后关闭临时账号开关。
    pub fn cleanup_smb_account_on_quit(&self) {
        match crate::smb_account::cleanup() {
            Ok(_) => {
                let mut cfg = self.config();
                if cfg.smb_temp_account {
                    cfg.smb_temp_account = false;
                    if let Err(e) = self.set_config(cfg) {
                        log::warn!("退出时保存 SMB 临时账号关闭状态失败: {e}");
                    }
                }
            }
            Err(e) => log::warn!("退出时清理 SMB 临时账号失败: {e}"),
        }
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
        #[cfg(target_os = "android")]
        Self::stop_smb_userspace(&mut inner);
        if let Some(server) = inner.webdav.take() {
            server.stop();
        }
        if let Some(svc) = inner.zt_webdav.take() {
            svc.stop();
        }
        if let Some(server) = inner.admin.take() {
            server.stop();
        }
        if let Some(svc) = inner.zt_admin.take() {
            svc.stop();
        }
    }
}
