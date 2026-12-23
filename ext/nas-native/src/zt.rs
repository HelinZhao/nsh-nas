//! libzt（ZeroTier Sockets）FFI 封装：启动 ZeroTier 节点、加入/离开网络、
//! 查询虚拟 IP 与状态。虚拟网 FTP 监听在 `zt_ftp` 中基于 `zts_bsd_*` 实现。

#![allow(non_camel_case_types, non_upper_case_globals, dead_code)]

use std::ffi::{c_char, c_int, c_uint, c_void};
use std::io::{self, BufReader, Read, Write};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
#[cfg(target_os = "windows")]
use std::sync::Arc;
use std::time::Duration;

use crate::ftp::{self, FtpNet, FtpOptions, LogFn};

const ZTS_ERR_OK: c_int = 0;
const ZTS_AF_INET: c_int = 0x0002;
const ZTS_SOCK_STREAM: c_int = 0x0001;
const ZTS_SOL_SOCKET: c_int = 0x0fff;
const ZTS_SO_REUSEADDR: c_int = 0x0004;
const ZTS_IP_MAX_STR_LEN: c_uint = 46;
const ZTS_NETWORK_STATUS_OK: c_int = 1;

#[repr(C)]
struct zts_in_addr {
    s_addr: u32,
}

#[repr(C)]
struct zts_sockaddr_in {
    sin_len: u8,
    sin_family: u8,
    sin_port: u16,
    sin_addr: zts_in_addr,
    sin_zero: [c_char; 8],
}

#[cfg(target_os = "windows")]
unsafe extern "C" {
    fn zts_init_from_storage(path: *const c_char) -> c_int;
    fn zts_node_start() -> c_int;
    fn zts_node_stop() -> c_int;
    fn zts_node_is_online() -> c_int;
    fn zts_node_get_id() -> u64;
    fn zts_net_join(net_id: u64) -> c_int;
    fn zts_net_leave(net_id: u64) -> c_int;
    fn zts_net_get_status(net_id: u64) -> c_int;
    fn zts_addr_get_str(net_id: u64, family: c_uint, dst: *mut c_char, len: c_uint) -> c_int;
    fn zts_bsd_socket(family: c_int, kind: c_int, protocol: c_int) -> c_int;
    fn zts_bsd_bind(fd: c_int, addr: *const zts_sockaddr_in, addrlen: u32) -> c_int;
    fn zts_bsd_listen(fd: c_int, backlog: c_int) -> c_int;
    fn zts_bsd_accept(fd: c_int, addr: *mut zts_sockaddr_in, addrlen: *mut u32) -> c_int;
    fn zts_bsd_setsockopt(fd: c_int, level: c_int, optname: c_int, val: *const c_void, optlen: u32) -> c_int;
    fn zts_bsd_getsockname(fd: c_int, addr: *mut zts_sockaddr_in, addrlen: *mut u32) -> c_int;
    fn zts_bsd_recv(fd: c_int, buf: *mut c_void, len: usize, flags: c_int) -> isize;
    fn zts_bsd_send(fd: c_int, buf: *const c_void, len: usize, flags: c_int) -> isize;
    fn zts_bsd_close(fd: c_int) -> c_int;
}

/// 初始化并启动 ZeroTier 节点（进程内只调用一次）。
fn ensure_node_started() -> Result<(), String> {
    static STARTED: OnceLock<Result<(), String>> = OnceLock::new();
    STARTED
        .get_or_init(|| {
            let storage = crate::config::config_path()
                .parent()
                .unwrap_or(std::path::Path::new("."))
                .join("zt-storage");
            std::fs::create_dir_all(&storage)
                .map_err(|e| format!("无法创建 ZeroTier 存储目录: {e}"))?;
            let path = std::ffi::CString::new(storage.to_string_lossy().as_bytes())
                .map_err(|e| e.to_string())?;
            let err = unsafe { zts_init_from_storage(path.as_ptr()) };
            if err != ZTS_ERR_OK {
                return Err(format!("zts_init_from_storage 失败: {err}"));
            }
            let err = unsafe { zts_node_start() };
            if err != ZTS_ERR_OK {
                return Err(format!("zts_node_start 失败: {err}"));
            }
            Ok(())
        })
        .clone()
}

/// 节点是否在线。
pub fn is_online() -> bool {
    ensure_node_started().is_ok() && unsafe { zts_node_is_online() } != 0
}

/// 节点本机 ID（16 位十六进制字符串）。
pub fn node_id() -> String {
    if ensure_node_started().is_err() {
        return String::new();
    }
    format!("{:016x}", unsafe { zts_node_get_id() })
}

/// 加入网络（16 位十六进制网络 ID，如 `8056c2e21c000001`）。
pub fn join(net_id: u64) -> Result<(), String> {
    ensure_node_started()?;
    let err = unsafe { zts_net_join(net_id) };
    if err != ZTS_ERR_OK {
        return Err(format!("加入网络失败: {err}"));
    }
    Ok(())
}

/// 离开网络。
pub fn leave(net_id: u64) -> Result<(), String> {
    ensure_node_started()?;
    let err = unsafe { zts_net_leave(net_id) };
    if err != ZTS_ERR_OK {
        return Err(format!("离开网络失败: {err}"));
    }
    Ok(())
}

/// 网络状态码（1 = OK，0 = 请求配置中，其余为错误）。
pub fn network_status(net_id: u64) -> i32 {
    if ensure_node_started().is_err() {
        return -1;
    }
    unsafe { zts_net_get_status(net_id) }
}

/// 获取网络分配的虚拟 IPv4 字符串（未分配返回空串）。
pub fn virtual_ip(net_id: u64) -> String {
    if ensure_node_started().is_err() {
        return String::new();
    }
    let mut buf = [0 as c_char; 64];
    let err = unsafe {
        zts_addr_get_str(net_id, ZTS_AF_INET as c_uint, buf.as_mut_ptr(), ZTS_IP_MAX_STR_LEN)
    };
    if err != ZTS_ERR_OK {
        return String::new();
    }
    unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}

/// 把 zts_bsd_* fd 包装为 Rust 的 Read + Write。
#[cfg(target_os = "windows")]
#[derive(Clone)]
struct ZtStream(c_int, Arc<()>);

#[cfg(target_os = "windows")]
impl ZtStream {
    fn new(fd: c_int) -> Self {
        Self(fd, Arc::new(()))
    }
}

#[cfg(target_os = "windows")]
impl Read for ZtStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = unsafe { zts_bsd_recv(self.0, buf.as_mut_ptr() as *mut c_void, buf.len(), 0) };
        if n < 0 {
            Err(io::Error::other("zts_bsd_recv failed"))
        } else {
            Ok(n as usize)
        }
    }
}

#[cfg(target_os = "windows")]
impl Write for ZtStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = unsafe { zts_bsd_send(self.0, buf.as_ptr() as *const c_void, buf.len(), 0) };
        if n < 0 {
            Err(io::Error::other("zts_bsd_send failed"))
        } else {
            Ok(n as usize)
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(target_os = "windows")]
impl Drop for ZtStream {
    fn drop(&mut self) {
        if Arc::strong_count(&self.1) == 1 {
            unsafe { zts_bsd_close(self.0); }
        }
    }
}

/// 把 IPv4 字符串转成 zts_sockaddr_in。
#[cfg(target_os = "windows")]
fn sockaddr(ip: &str, port: u16) -> Option<zts_sockaddr_in> {
    let parts: Vec<u8> = ip.split('.').filter_map(|s| s.parse().ok()).collect();
    if parts.len() != 4 {
        return None;
    }
    Some(zts_sockaddr_in {
        sin_len: std::mem::size_of::<zts_sockaddr_in>() as u8,
        sin_family: ZTS_AF_INET as u8,
        sin_port: port.to_be(),
        sin_addr: zts_in_addr {
            s_addr: u32::from_ne_bytes([parts[0], parts[1], parts[2], parts[3]]),
        },
        sin_zero: [0; 8],
    })
}

/// 虚拟网 FTP 被动数据连接实现。
#[cfg(target_os = "windows")]
struct ZtFtpNet {
    ip: String,
    pasv: Option<c_int>,
}

#[cfg(target_os = "windows")]
impl FtpNet for ZtFtpNet {
    type Data = ZtStream;
    fn open_passive(&mut self, _peer: SocketAddr) -> Result<SocketAddr, String> {
        let fd = unsafe { zts_bsd_socket(ZTS_AF_INET, ZTS_SOCK_STREAM, 0) };
        if fd < 0 {
            return Err(format!("zts_bsd_socket 失败: {fd}"));
        }
        let one: c_int = 1;
        unsafe {
            zts_bsd_setsockopt(fd, ZTS_SOL_SOCKET, ZTS_SO_REUSEADDR, &one as *const _ as *const c_void, 4);
        }
        // 端口 0 让 lwIP 自动分配。
        let addr = sockaddr(&self.ip, 0).ok_or_else(|| format!("无效的虚拟 IP: {}", self.ip))?;
        let err = unsafe { zts_bsd_bind(fd, &addr, std::mem::size_of::<zts_sockaddr_in>() as u32) };
        if err != ZTS_ERR_OK {
            unsafe { zts_bsd_close(fd); }
            return Err(format!("zts_bsd_bind 失败: {err}"));
        }
        if unsafe { zts_bsd_listen(fd, 1) } != ZTS_ERR_OK {
            unsafe { zts_bsd_close(fd); }
            return Err("zts_bsd_listen 失败".into());
        }
        // 取实际分配的端口（getsockname）
        let mut bound = sockaddr("0.0.0.0", 0).unwrap();
        let mut len = std::mem::size_of::<zts_sockaddr_in>() as u32;
        if unsafe { zts_bsd_getsockname(fd, &mut bound, &mut len) } != ZTS_ERR_OK {
            unsafe { zts_bsd_close(fd); }
            return Err("zts_bsd_getsockname 失败".into());
        }
        let port = u16::from_be(bound.sin_port);
        let ip: std::net::Ipv4Addr = self.ip.parse().unwrap_or(std::net::Ipv4Addr::LOCALHOST);
        self.pasv = Some(fd);
        Ok(SocketAddr::from((ip, port)))
    }

    fn take_passive(&mut self) -> Option<ZtStream> {
        let fd = self.pasv.take()?;
        let mut addr = sockaddr("0.0.0.0", 0).unwrap();
        let mut len = std::mem::size_of::<zts_sockaddr_in>() as u32;
        let cfd = unsafe { zts_bsd_accept(fd, &mut addr, &mut len) };
        unsafe { zts_bsd_close(fd); }
        if cfd < 0 {
            return None;
        }
        Some(ZtStream::new(cfd))
    }
}

/// 虚拟网 FTP 服务句柄。
pub struct ZtFtpService {
    stop: Arc<AtomicBool>,
}

impl ZtFtpService {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// 在已加入的 ZeroTier 网络上启动 FTP 监听（复用物理网的 FTP 命令逻辑）。
#[cfg(target_os = "windows")]
pub fn start_ftp(net_id: u64, opts: FtpOptions, log: Arc<LogFn>) -> Result<ZtFtpService, String> {
    ensure_node_started()?;
    let stop = Arc::new(AtomicBool::new(false));
    let stop_inner = stop.clone();

    std::thread::Builder::new()
        .name("nsh-zt-ftp".to_owned())
        .spawn(move || {
            // 等待控制器分配虚拟 IP（最多 ~20 秒）
            let mut ip = String::new();
            for _ in 0..100 {
                if stop_inner.load(Ordering::SeqCst) {
                    return;
                }
                if unsafe { zts_net_get_status(net_id) } == ZTS_NETWORK_STATUS_OK {
                    ip = virtual_ip(net_id);
                    if !ip.is_empty() {
                        break;
                    }
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            if ip.is_empty() {
                log("ZeroTier 尚未获得虚拟 IP，虚拟网 FTP 未启动");
                return;
            }
            let fd = unsafe { zts_bsd_socket(ZTS_AF_INET, ZTS_SOCK_STREAM, 0) };
            if fd < 0 {
                log(&format!("zts_bsd_socket 失败: {fd}"));
                return;
            }
            let one: c_int = 1;
            unsafe {
                zts_bsd_setsockopt(fd, ZTS_SOL_SOCKET, ZTS_SO_REUSEADDR, &one as *const _ as *const c_void, 4);
            }
            let addr = match sockaddr(&ip, opts.port as u16) {
                Some(a) => a,
                None => {
                    log(&format!("无效的虚拟 IP: {ip}"));
                    unsafe { zts_bsd_close(fd); }
                    return;
                }
            };
            let err = unsafe { zts_bsd_bind(fd, &addr, std::mem::size_of::<zts_sockaddr_in>() as u32) };
            if err != ZTS_ERR_OK || unsafe { zts_bsd_listen(fd, 8) } != ZTS_ERR_OK {
                log(&format!("虚拟网 FTP 绑定失败: {ip}:{} (err={err})", opts.port));
                unsafe { zts_bsd_close(fd); }
                return;
            }
            log(&format!("ZeroTier 虚拟网 FTP 监听 {ip}:{}", opts.port));
            let fake_peer = SocketAddr::from(([0, 0, 0, 0], 0));
            while !stop_inner.load(Ordering::SeqCst) {
                let mut peer = sockaddr("0.0.0.0", 0).unwrap();
                let mut len = std::mem::size_of::<zts_sockaddr_in>() as u32;
                let cfd = unsafe { zts_bsd_accept(fd, &mut peer, &mut len) };
                if cfd < 0 {
                    std::thread::sleep(Duration::from_millis(100));
                    continue;
                }
                    let o = opts.clone();
                    let l = log.clone();
                    let ip_for_session = ip.clone();
                    std::thread::Builder::new()
                        .name("nsh-zt-ftp-session".to_owned())
                        .spawn(move || {
                            let net = ZtFtpNet { ip: ip_for_session, pasv: None };
                        let stream = ZtStream::new(cfd);
                        let reader = BufReader::new(stream.clone());
                        ftp::serve_session(reader, stream, net, fake_peer, o, l.as_ref());
                    })
                    .ok();
            }
            unsafe { zts_bsd_close(fd); }
            log("虚拟网 FTP 已停止");
        })
        .map_err(|e| format!("启动虚拟网 FTP 线程失败: {e}"))?;

    Ok(ZtFtpService { stop })
}

/// 在 ZeroTier 虚拟 IP 的 445 端口上做 TCP 透明代理，把 SMB 流量转发到本机系统 SMB 服务。
///
/// Windows 系统 SMB（LanmanServer）是独立系统服务，无法直接加入 libzt 用户态网络；
/// 这里用 libzt 的 zts_bsd_* socket 接收虚拟网连接，再连本机 127.0.0.1:445 双向转发字节。
/// SMB 协议本身无需解析，对客户端完全透明。仅物理网系统 SMB 可用时才有意义（需管理员建共享）。
#[cfg(target_os = "windows")]
pub fn start_smb_proxy(
    net_id: u64,
    local_port: u16,
    stop: Arc<AtomicBool>,
    log: Arc<LogFn>,
) -> Result<ZtFtpService, String> {
    ensure_node_started()?;
    let stop_inner = stop.clone();
    std::thread::Builder::new()
        .name("nsh-zt-smb-proxy".to_owned())
        .spawn(move || {
            // 等待虚拟 IP 分配。
            let mut ip = String::new();
            for _ in 0..100 {
                if stop_inner.load(Ordering::SeqCst) {
                    return;
                }
                if unsafe { zts_net_get_status(net_id) } == ZTS_NETWORK_STATUS_OK {
                    ip = virtual_ip(net_id);
                    if !ip.is_empty() {
                        break;
                    }
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            if ip.is_empty() {
                log("ZeroTier 尚未获得虚拟 IP，虚拟网 SMB 代理未启动");
                return;
            }
            let fd = unsafe { zts_bsd_socket(ZTS_AF_INET, ZTS_SOCK_STREAM, 0) };
            if fd < 0 {
                log(&format!("SMB 代理 zts_bsd_socket 失败: {fd}"));
                return;
            }
            let one: c_int = 1;
            unsafe {
                zts_bsd_setsockopt(fd, ZTS_SOL_SOCKET, ZTS_SO_REUSEADDR, &one as *const _ as *const c_void, 4);
            }
            let addr = match sockaddr(&ip, 445) {
                Some(a) => a,
                None => {
                    log(&format!("无效的虚拟 IP: {ip}"));
                    unsafe { zts_bsd_close(fd); }
                    return;
                }
            };
            let err = unsafe { zts_bsd_bind(fd, &addr, std::mem::size_of::<zts_sockaddr_in>() as u32) };
            if err != ZTS_ERR_OK || unsafe { zts_bsd_listen(fd, 8) } != ZTS_ERR_OK {
                log(&format!("虚拟网 SMB 代理绑定失败: {ip}:445 (err={err})"));
                unsafe { zts_bsd_close(fd); }
                return;
            }
            log(&format!("ZeroTier 虚拟网 SMB 代理监听 {ip}:445 -> 127.0.0.1:{local_port}"));
            while !stop_inner.load(Ordering::SeqCst) {
                let mut peer = sockaddr("0.0.0.0", 0).unwrap();
                let mut len = std::mem::size_of::<zts_sockaddr_in>() as u32;
                let cfd = unsafe { zts_bsd_accept(fd, &mut peer, &mut len) };
                if cfd < 0 {
                    std::thread::sleep(Duration::from_millis(100));
                    continue;
                }
                let local = match std::net::TcpStream::connect(("127.0.0.1", local_port)) {
                    Ok(s) => s,
                    Err(e) => {
                        log(&format!("SMB 代理连接本机 {local_port} 失败: {e}"));
                        unsafe { zts_bsd_close(cfd); }
                        continue;
                    }
                };
                let zt_a = ZtStream::new(cfd);
                let zt_b = zt_a.clone();
                let mut local_r = match local.try_clone() {
                    Ok(s) => s,
                    Err(e) => {
                        log(&format!("SMB 代理克隆本地连接失败: {e}"));
                        drop(zt_a);
                        drop(zt_b);
                        continue;
                    }
                };
                let mut local_w = local;
                let l = log.clone();
                std::thread::Builder::new()
                    .name("nsh-zt-smb-relay".to_owned())
                    .spawn(move || {
                        // 两个方向并发转发，任一方向结束就 shutdown 对端写半，让另一方向也退出。
                        std::thread::scope(|scope| {
                            let h1 = scope.spawn(move || {
                                let mut zt_r = zt_a;
                                let mut buf = [0u8; 64 * 1024];
                                loop {
                                    match zt_r.read(&mut buf) {
                                        Ok(0) => break,
                                        Ok(n) => {
                                            if local_w.write_all(&buf[..n]).is_err() {
                                                break;
                                            }
                                        }
                                        Err(_) => break,
                                    }
                                }
                                let _ = local_w.shutdown(std::net::Shutdown::Write);
                            });
                            let h2 = scope.spawn(move || {
                                let mut zt_w = zt_b;
                                let mut buf = [0u8; 64 * 1024];
                                loop {
                                    match local_r.read(&mut buf) {
                                        Ok(0) => break,
                                        Ok(n) => {
                                            if zt_w.write_all(&buf[..n]).is_err() {
                                                break;
                                            }
                                        }
                                        Err(_) => break,
                                    }
                                }
                            });
                            let _ = h1.join();
                            let _ = h2.join();
                        });
                        let _ = l("SMB 代理连接结束");
                    })
                    .ok();
            }
            unsafe { zts_bsd_close(fd); }
            log("虚拟网 SMB 代理已停止");
        })
        .map_err(|e| format!("启动虚拟网 SMB 代理线程失败: {e}"))?;
    Ok(ZtFtpService { stop })
}

#[cfg(not(target_os = "windows"))]
pub fn start_smb_proxy(_: u64, _: u16, _: Arc<AtomicBool>, _: Arc<LogFn>) -> Result<ZtFtpService, String> {
    Err("libzt 仅支持 Windows".into())
}

#[cfg(not(target_os = "windows"))]
pub struct ZtFtpService;
#[cfg(not(target_os = "windows"))]
impl ZtFtpService { pub fn stop(&self) {} }
#[cfg(not(target_os = "windows"))]
pub fn start_ftp(_: u64, _: FtpOptions, _: Arc<LogFn>) -> Result<ZtFtpService, String> {
    Err("libzt 仅支持 Windows".into())
}

#[cfg(not(target_os = "windows"))]
pub fn is_online() -> bool { false }
#[cfg(not(target_os = "windows"))]
pub fn node_id() -> String { String::new() }
#[cfg(not(target_os = "windows"))]
pub fn join(_: u64) -> Result<(), String> { Err("libzt 仅支持 Windows".into()) }
#[cfg(not(target_os = "windows"))]
pub fn leave(_: u64) -> Result<(), String> { Err("libzt 仅支持 Windows".into()) }
#[cfg(not(target_os = "windows"))]
pub fn network_status(_: u64) -> i32 { -1 }
#[cfg(not(target_os = "windows"))]
pub fn virtual_ip(_: u64) -> String { String::new() }

#[cfg(test)]
mod tests {
    #[test]
    fn zt_node_can_start_and_report_id() {
        // 只验证 FFI 符号能链接、节点能启动并返回 ID，不加入任何网络。
        let id = super::node_id();
        assert_eq!(id.len(), 16, "节点 ID 应为 16 位十六进制: {id}");
        assert!(id.chars().all(|c| c.is_ascii_hexdigit()), "节点 ID 格式: {id}");
        eprintln!("ZT NODE ID = {id}, online = {}", super::is_online());
    }
}
