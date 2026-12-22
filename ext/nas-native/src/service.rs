//! 服务管理层：统一编排 FTP 与 mDNS 的生命周期，并把后台事件汇聚给 UI。
//!
//! 线程模型：
//! - FTP / mDNS 运行在各自线程；
//! - 后台线程把事件发送到 `mpsc` channel；
//! - UI（引擎线程）通过 `poll_events()` 非阻塞拉取事件并写入 signal。

use crate::config::Config;
use crate::discovery::{channel, Discovery, DiscoveryEvent};
use crate::ftp::{start as ftp_start, FtpOptions, FtpServer};
use crate::netif;
use std::sync::{Arc, Mutex};

/// 汇聚到 UI 的事件。
#[derive(Debug, Clone)]
pub enum AppEvent {
    /// 一条日志。
    Log(String),
    /// FTP 运行状态变化。
    FtpState(bool),
    /// mDNS 注册状态变化。
    MdnsState(bool),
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
    discovery: Option<Discovery>,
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
                discovery: None,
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

    /// 启动 FTP 服务。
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
        let dirs: Vec<std::path::PathBuf> = cfg
            .effective_dirs()
            .into_iter()
            .map(std::path::PathBuf::from)
            .collect();
        let opts = FtpOptions {
            port: cfg.ftp_port,
            share_dirs: dirs,
            username: cfg.username.clone(),
            password: cfg.password.clone(),
        };
        let server = ftp_start(opts, Arc::new(log))?;
        inner.ftp = Some(server);
        let _ = self.tx.send(AppEvent::FtpState(true));
        Ok(())
    }

    /// 停止 FTP 服务。
    pub fn stop_ftp(&self) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(server) = inner.ftp.take() {
            server.stop();
            let _ = self.tx.send(AppEvent::FtpState(false));
        }
    }

    /// 启动 mDNS 注册与浏览。
    pub fn start_mdns(&self) -> Result<(), String> {
        let mut inner = self.inner.lock().unwrap();
        if inner.discovery.is_some() {
            return Ok(());
        }
        let mut discovery = Discovery::new(inner.disc_tx.clone())?;
        let cfg = inner.config.clone();
        let ip = netif::primary_ip().unwrap_or_else(|| "127.0.0.1".to_owned());
        discovery.register(&cfg.instance_name, &ip, cfg.ftp_port, 445)?;
        discovery.browse()?;
        inner.discovery = Some(discovery);
        let _ = self.tx.send(AppEvent::MdnsState(true));
        Ok(())
    }

    /// 停止 mDNS。
    pub fn stop_mdns(&self) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(mut d) = inner.discovery.take() {
            d.unregister();
            let _ = self.tx.send(AppEvent::MdnsState(false));
        }
    }

    /// 按当前配置同步服务状态（启动/停止）。
    pub fn apply_config(&self, cfg: &Config) -> Result<(), String> {
        // FTP。
        if cfg.ftp_enabled && !self.is_ftp_running() {
            self.start_ftp()?;
        } else if !cfg.ftp_enabled && self.is_ftp_running() {
            self.stop_ftp();
        }
        // mDNS。
        let mdns_on = self.inner.lock().unwrap().discovery.is_some();
        if cfg.mdns_enabled && !mdns_on {
            self.start_mdns()?;
        } else if !cfg.mdns_enabled && mdns_on {
            self.stop_mdns();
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
    }
}
