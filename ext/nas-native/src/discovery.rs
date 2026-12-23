//! mDNS/DNS-SD 自动发现：服务端注册 + 客户端浏览。
//! 基于纯 Rust 的 `mdns-sd` crate，不依赖系统守护进程。

use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;

use crate::config::SERVICE_TYPE;

/// 发现的设备信息。
#[derive(Debug, Clone, PartialEq)]
pub struct DiscoveredDevice {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub addresses: Vec<String>,
}

/// 发现事件，用于回传 UI。
pub enum DiscoveryEvent {
    Device(DiscoveredDevice),
    Lost(String),
    Error(String),
}

/// mDNS 服务控制器（同时承担注册与浏览）。
pub struct Discovery {
    daemon: ServiceDaemon,
    registered: bool,
    browsing: bool,
    tx: Sender<DiscoveryEvent>,
}

impl Discovery {
    /// 创建发现控制器。
    pub fn new(tx: Sender<DiscoveryEvent>) -> Result<Self, String> {
        let daemon = ServiceDaemon::new().map_err(|e| format!("创建 mDNS 守护进程失败: {e}"))?;
        Ok(Self {
            daemon,
            registered: false,
            browsing: false,
            tx,
        })
    }

    /// 注册本机 NAS 服务。
    pub fn register(&mut self, instance: &str, ipv4: &str, ftp_port: u16, smb_port: u16) -> Result<(), String> {
        if self.registered {
            return Ok(());
        }
        let mut props: HashMap<String, String> = HashMap::new();
        props.insert("ftp".to_owned(), ftp_port.to_string());
        props.insert("smb".to_owned(), smb_port.to_string());
        props.insert("app".to_owned(), "nsh-nas".to_owned());

        let service = ServiceInfo::new(
            SERVICE_TYPE,
            instance,
            &format!("{}.local.", instance),
            ipv4,
            ftp_port,
            props,
        )
        .map_err(|e| format!("构造服务信息失败: {e}"))?;

        self.daemon.register(service).map_err(|e| format!("注册服务失败: {e}"))?;
        self.registered = true;
        Ok(())
    }

    /// 注销本机服务。
    pub fn unregister(&mut self) {
        if self.registered {
            let _ = self.daemon.unregister(SERVICE_TYPE);
            self.registered = false;
        }
    }

    /// 开始浏览局域网内的 NAS 服务。
    pub fn browse(&mut self) -> Result<(), String> {
        if self.browsing {
            return Ok(());
        }
        self.start_browser()
    }

    /// 重新发起一次浏览查询；旧订阅被同名浏览替换，设备重新解析后会继续上报事件。
    pub fn refresh(&mut self) -> Result<(), String> {
        if !self.browsing {
            return self.browse();
        }
        self.start_browser()
    }

    fn start_browser(&mut self) -> Result<(), String> {
        let receiver = self
            .daemon
            .browse(SERVICE_TYPE)
            .map_err(|e| format!("浏览服务失败: {e}"))?;
        self.browsing = true;
        let tx = self.tx.clone();
        std::thread::Builder::new()
            .name("nsh-mdns-browser".to_owned())
            .spawn(move || {
                while let Ok(event) = receiver.recv() {
                    match event {
                        ServiceEvent::ServiceResolved(info) => {
                            let addresses: Vec<String> = info
                                .get_addresses()
                                .iter()
                                .map(|a| a.to_string())
                                .collect();
                            let device = DiscoveredDevice {
                                name: info.get_fullname().to_string(),
                                host: info.get_hostname().to_string(),
                                port: info.get_port(),
                                addresses,
                            };
                            let _ = tx.send(DiscoveryEvent::Device(device));
                        }
                        ServiceEvent::ServiceRemoved(_, fullname) => {
                            let _ = tx.send(DiscoveryEvent::Lost(fullname));
                        }
                        ServiceEvent::SearchStopped(_) => break,
                        _ => {}
                    }
                }
            })
            .map_err(|e| format!("启动浏览线程失败: {e}"))?;
        Ok(())
    }

    /// 是否有注册的服务。
    #[allow(dead_code)]
    pub fn is_registered(&self) -> bool {
        self.registered
    }
}

impl Drop for Discovery {
    fn drop(&mut self) {
        if self.registered {
            let _ = self.daemon.unregister(SERVICE_TYPE);
        }
        if self.browsing {
            let _ = self.daemon.stop_browse(SERVICE_TYPE);
        }
    }
}

/// 便捷函数：创建事件通道。
pub fn channel() -> (Sender<DiscoveryEvent>, Receiver<DiscoveryEvent>) {
    mpsc::channel()
}
