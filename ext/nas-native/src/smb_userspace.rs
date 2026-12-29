//! Android 的用户态 SMB2/3 服务端（基于 `smb-server` crate）。
//!
//! Android 没有系统 SMB 服务，且非 Root 不能绑定 445。这里用纯 Rust 服务端
//! 监听 `smb_port`（默认 1445），复用现有分享目录与访问用户名/密码。
//! 使用共享账号/密码认证（不支持 guest 匿名会话）。

use std::collections::HashSet;

#[cfg(target_os = "android")]
use std::net::{Ipv4Addr, SocketAddr};
#[cfg(target_os = "android")]
use std::sync::mpsc;
#[cfg(target_os = "android")]
use std::time::Duration;

#[cfg(target_os = "android")]
use crate::ftp::LogFn;

/// 一个已启动的 Android 用户态 SMB 服务。
#[cfg(target_os = "android")]
pub struct SmbUserspaceServer {
    shutdown: smb_server::ShutdownHandle,
    runtime: Option<tokio::runtime::Runtime>,
    thread: Option<std::thread::JoinHandle<()>>,
    pub port: u16,
    pub shares: Vec<String>,
}

#[cfg(not(target_os = "android"))]
pub struct SmbUserspaceServer;

#[cfg(target_os = "android")]
impl SmbUserspaceServer {
    pub fn is_running(&self) -> bool {
        self.thread.as_ref().is_some_and(|thread| !thread.is_finished())
    }

    /// 请求关闭；先优雅关闭，再在限定时间内停止 tokio runtime，保证端口可在变更后重绑。
    pub fn stop(&mut self) {
        self.shutdown.shutdown();
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(Duration::from_millis(800));
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(not(target_os = "android"))]
impl SmbUserspaceServer {
    pub fn is_running(&self) -> bool {
        false
    }
    pub fn stop(&mut self) {}
}

/// 启动 Android 用户态 SMB 服务；仅在 bind 成功后返回。
#[cfg(target_os = "android")]
pub fn start(
    port: u16,
    share_dirs: &[String],
    readonly_dirs: &[String],
    username: &str,
    password: &str,
    log: std::sync::Arc<LogFn>,
) -> Result<SmbUserspaceServer, String> {
    if share_dirs.is_empty() {
        return Err("至少需要一个分享目录".to_owned());
    }
    let username = username.trim();
    if username.is_empty() || password.is_empty() {
        return Err("Android 用户态 SMB 需要用户名和密码，请先在安全页设置访问凭据".to_owned());
    }

    let mut builder = smb_server::SmbServer::builder()
        .listen(SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)));
    builder = builder.user(username, password);
    let names = unique_share_names(share_dirs);
    for (dir, name) in share_dirs.iter().zip(names.iter()) {
        let backend = smb_server::LocalFsBackend::new(dir)
            .map_err(|e| format!("无法打开 SMB 分享目录 {dir}: {e}"))?;
        let access = if readonly_dirs.iter().any(|ro| ro == dir) {
            smb_server::Access::Read
        } else {
            smb_server::Access::ReadWrite
        };
        let mut share = smb_server::Share::new(name.clone(), backend);
        share = share.user(username, access);
        builder = builder.share(share);
    }
    let server = builder
        .build()
        .map_err(|e| format!("创建 Android SMB 服务失败: {e}"))?;
    let shutdown = server.shutdown_handle();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("nsh-smb-worker")
        .enable_all()
        .build()
        .map_err(|e| format!("创建 Android SMB 运行时失败: {e}"))?;
    let handle = runtime.handle().clone();
    let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<SocketAddr, String>>(1);
    let log_thread = log.clone();
    let share_label = names.join(", ");
    let thread = std::thread::Builder::new()
        .name("nsh-smb-userspace".to_owned())
        .spawn(move || {
            handle.block_on(async move {
                match server.bind().await {
                    Ok(addr) => {
                        let _ = ready_tx.send(Ok(addr));
                        log_thread(&format!(
                            "Android 用户态 SMB 已监听 {addr}，共享: {}",
                            share_label
                        ));
                        if let Err(e) = server.serve().await {
                            log_thread(&format!("Android 用户态 SMB 服务错误: {e}"));
                        }
                    }
                    Err(e) => {
                        let message = format!("Android 用户态 SMB 无法绑定端口 {port}: {e}");
                        let _ = ready_tx.send(Err(message.clone()));
                        log_thread(&message);
                    }
                }
            });
        })
        .map_err(|e| format!("启动 Android SMB 线程失败: {e}"))?;

    let mut runtime = Some(runtime);
    match ready_rx.recv_timeout(Duration::from_secs(8)) {
        Ok(Ok(_addr)) => Ok(SmbUserspaceServer {
            shutdown,
            runtime,
            thread: Some(thread),
            port,
            shares: names,
        }),
        Ok(Err(e)) => {
            shutdown.shutdown();
            if let Some(runtime) = runtime.take() {
                runtime.shutdown_timeout(Duration::from_millis(300));
            }
            let _ = thread.join();
            Err(e)
        }
        Err(_) => {
            shutdown.shutdown();
            if let Some(runtime) = runtime.take() {
                runtime.shutdown_timeout(Duration::from_millis(300));
            }
            let _ = thread.join();
            Err(format!("等待 Android SMB 监听端口 {port} 超时"))
        }
    }
}

#[cfg(not(target_os = "android"))]
pub fn start(
    _port: u16,
    _share_dirs: &[String],
    _readonly_dirs: &[String],
    _username: &str,
    _password: &str,
    _log: std::sync::Arc<crate::ftp::LogFn>,
) -> Result<SmbUserspaceServer, String> {
    Err("用户态 SMB 服务仅支持 Android".to_owned())
}

fn unique_share_names(share_dirs: &[String]) -> Vec<String> {
    let mut used = HashSet::new();
    let mut names = Vec::with_capacity(share_dirs.len());
    for (index, dir) in share_dirs.iter().enumerate() {
        let base = std::path::Path::new(dir)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let cleaned: String = base
            .chars()
            .filter(|c| !matches!(c, '/' | '\\' | '[' | ']' | ':' | '|' | '<' | '>' | '+' | '=' | ';' | ',' | '?' | '*'))
            .filter(|c| !c.is_control())
            .collect();
        let cleaned = cleaned.trim().trim_end_matches('.').trim().to_owned();
        let mut candidate = if cleaned.is_empty() {
            format!("share{}", index + 1)
        } else {
            cleaned
        };
        if candidate.chars().count() > 64 {
            candidate = candidate.chars().take(64).collect();
        }
        let original = candidate.clone();
        let mut suffix = 2;
        while !used.insert(candidate.to_lowercase()) {
            candidate = format!("{original}-{suffix}");
            suffix += 1;
        }
        names.push(candidate);
    }
    names
}

#[cfg(test)]
mod tests {
    use super::unique_share_names;

    #[test]
    fn smb_share_names_are_sanitized_and_unique() {
        let names = unique_share_names(&[
            "/storage/emulated/0/Photos".to_owned(),
            "/storage/UUID/Photos".to_owned(),
            "/storage/emulated/0/".to_owned(),
            "/storage/emulated/0/bad:name?".to_owned(),
        ]);
        assert_eq!(names[0], "Photos");
        assert_eq!(names[1], "Photos-2");
        assert_eq!(names[3], "badname");
        assert!(names.iter().all(|name| !name.is_empty()));
    }
}
