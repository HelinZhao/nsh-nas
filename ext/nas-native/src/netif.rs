//! 网络接口枚举：列出物理局域网的 IPv4 地址。
//! 使用 `local-ip-address` 获取本机主要地址，并补充枚举所有网卡地址。

use std::net::IpAddr;

/// 网卡信息。
#[derive(Debug, Clone, PartialEq)]
pub struct Interface {
    pub name: String,
    pub ip: String,
}

/// 获取本机所有非回环 IPv4 地址。
pub fn list_interfaces() -> Vec<Interface> {
    let mut result = Vec::new();
    if let Ok(addrs) = local_ip_address::list_afinet_netifas() {
        for (name, ip) in addrs {
            if let IpAddr::V4(v4) = ip {
                if v4.is_loopback() || v4.is_link_local() {
                    continue;
                }
                result.push(Interface {
                    name,
                    ip: v4.to_string(),
                });
            }
        }
    }
    result.sort_by(|a, b| a.name.cmp(&b.name));
    result.dedup_by(|a, b| a.ip == b.ip && a.name == b.name);
    result
}

/// 获取用于 mDNS 广播的主要 LAN IPv4。
pub fn primary_ip() -> Option<String> {
    local_ip_address::local_ip().ok().map(|ip| match ip {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => v6.to_string(),
    })
}
