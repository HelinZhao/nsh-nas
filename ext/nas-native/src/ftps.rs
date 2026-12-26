//! 显式 FTPS（AUTH TLS / PBSZ / PROT P）的证书管理与 TLS 服务端配置。
//!
//! 首次启用时生成自签 ECDSA P-256 证书，保存在应用配置目录的 `ftps/` 下。
//! 证书 SAN 覆盖 localhost、本机主机名、当前网卡 IPv4 与已知 ZeroTier 虚拟 IP；
//! SAN 集合变化（例如刚获得虚拟 IP）时自动换发证书，因此客户端应核对新指纹。

use crate::config::{Config, config_path};
use crate::netif;
use crate::zt;
use ring::digest::{SHA256, digest};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use time::{Duration, OffsetDateTime};

/// 提供给 UI 的 FTPS 证书摘要。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FtpsSummary {
    pub enabled: bool,
    pub fingerprint: String,
    pub cert_path: String,
}

fn tls_dir() -> PathBuf {
    config_path()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("ftps")
}

fn cert_path() -> PathBuf {
    tls_dir().join("cert.pem")
}

fn cert_der_path() -> PathBuf {
    tls_dir().join("cert.der")
}

fn key_der_path() -> PathBuf {
    tls_dir().join("key.der")
}

fn sans_path() -> PathBuf {
    tls_dir().join("sans.txt")
}

/// 当前证书需要覆盖的主机名与 IP 地址集合。
fn desired_sans(cfg: &Config) -> Vec<String> {
    let mut names = BTreeSet::new();
    names.insert("localhost".to_owned());
    if let Ok(host) = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")) {
        let host = host.trim().to_ascii_lowercase();
        if !host.is_empty() {
            names.insert(host.clone());
            if !host.ends_with(".local") {
                names.insert(format!("{host}.local"));
            }
        }
    }
    for iface in netif::list_interfaces() {
        let ip = iface.ip.trim();
        if !ip.is_empty() && ip != "0.0.0.0" {
            names.insert(ip.to_owned());
        }
    }
    let zt_id = cfg.zt_network_id.trim().replace(['-', ' '], "");
    if let Ok(id) = u64::from_str_radix(&zt_id, 16) {
        let ip = zt::virtual_ip(id);
        if !ip.is_empty() {
            names.insert(ip);
        }
    }
    names.into_iter().collect()
}

fn generate_certificate(cfg: &Config) -> Result<(Vec<u8>, Vec<u8>, Vec<String>), String> {
    let sans = desired_sans(cfg);
    generate_certificate_for_sans(sans)
}

fn generate_certificate_for_sans(
    sans: Vec<String>,
) -> Result<(Vec<u8>, Vec<u8>, Vec<String>), String> {
    let mut params = rcgen::CertificateParams::new(sans.clone())
        .map_err(|e| format!("生成 FTPS 证书参数失败: {e}"))?;
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "NSH NAS");
    let now = OffsetDateTime::now_utc();
    params.not_before = now - Duration::days(1);
    params.not_after = now + Duration::days(825);
    let key = rcgen::KeyPair::generate().map_err(|e| format!("生成 FTPS 私钥失败: {e}"))?;
    let cert = params
        .self_signed(&key)
        .map_err(|e| format!("签发 FTPS 自签证书失败: {e}"))?;
    Ok((cert.der().to_vec(), key.serialize_der(), sans))
}

fn pem_encode(label: &str, der: &[u8]) -> String {
    use base64::Engine as _;
    let encoded = base64::engine::general_purpose::STANDARD.encode(der);
    let mut out = format!("-----BEGIN {label}-----\n");
    for chunk in encoded.as_bytes().chunks(64) {
        out.push_str(std::str::from_utf8(chunk).expect("base64 is ASCII"));
        out.push('\n');
    }
    out.push_str(&format!("-----END {label}-----\n"));
    out
}

fn build_config(cert_der: Vec<u8>, key_der: Vec<u8>) -> Result<Arc<ServerConfig>, String> {
    let certs = vec![CertificateDer::from(cert_der)];
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_der));
    let config = ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("初始化 FTPS 协议版本失败: {e}"))?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| format!("创建 FTPS TLS 配置失败: {e}"))?;
    Ok(Arc::new(config))
}

/// 确保证书存在且匹配当前地址集，并返回 rustls 服务端配置。
pub fn server_config(cfg: &Config) -> Result<Arc<ServerConfig>, String> {
    let dir = tls_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("创建 FTPS 目录 {} 失败: {e}", dir.display()))?;
    let cert = cert_path();
    let cert_der = cert_der_path();
    let key_der = key_der_path();
    let sans_file = sans_path();
    let desired = desired_sans(cfg).join("\n");
    let reusable = cert_der.is_file()
        && key_der.is_file()
        && fs::read_to_string(&sans_file)
            .map(|saved| saved.trim() == desired.trim())
            .unwrap_or(false);
    if reusable {
        if let (Ok(cert_bytes), Ok(key_bytes)) = (fs::read(&cert_der), fs::read(&key_der)) {
            if let Ok(config) = build_config(cert_bytes, key_bytes) {
                return Ok(config);
            }
        }
        // 文件损坏时重新生成。
    }

    let (cert_bytes, key_bytes, sans) = generate_certificate(cfg)?;
    fs::write(&cert_der, &cert_bytes).map_err(|e| format!("写入 FTPS 证书失败: {e}"))?;
    fs::write(&key_der, &key_bytes).map_err(|e| format!("写入 FTPS 私钥失败: {e}"))?;
    fs::write(&cert, pem_encode("CERTIFICATE", &cert_bytes))
        .map_err(|e| format!("写入 FTPS 证书 PEM 失败: {e}"))?;
    fs::write(&sans_file, sans.join("\n")).map_err(|e| format!("写入 FTPS 地址清单失败: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = fs::metadata(&key_der) {
            let mut permissions = meta.permissions();
            permissions.set_mode(0o600);
            let _ = fs::set_permissions(&key_der, permissions);
        }
    }
    build_config(cert_bytes, key_bytes)
}

/// SHA-256 指纹（大写十六进制、冒号分隔），供客户端首次连接时核对。
pub fn fingerprint(cert_der_file: &Path) -> Result<String, String> {
    let cert_der = fs::read(cert_der_file).map_err(|e| format!("读取 FTPS 证书失败: {e}"))?;
    let sum = digest(&SHA256, &cert_der);
    Ok(sum
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect::<Vec<_>>()
        .join(":"))
}

/// 当前配置与证书摘要；仅在启用 FTPS 时确保证书存在。
pub fn summary(cfg: &Config) -> FtpsSummary {
    if !cfg.ftps_enabled {
        return FtpsSummary::default();
    }
    let cert = cert_path();
    let fingerprint = match server_config(cfg).and_then(|_| fingerprint(&cert_der_path())) {
        Ok(fp) => fp,
        Err(e) => {
            log::error!("FTPS 证书不可用: {e}");
            String::new()
        }
    };
    FtpsSummary {
        enabled: true,
        fingerprint,
        cert_path: cert.to_string_lossy().into_owned(),
    }
}

#[cfg(test)]
pub(crate) fn test_server_config() -> Arc<ServerConfig> {
    let sans = vec!["localhost".to_owned(), "127.0.0.1".to_owned()];
    let (cert, key, _) = generate_certificate_for_sans(sans).expect("生成测试证书");
    build_config(cert, key).expect("建立测试 TLS 配置")
}
