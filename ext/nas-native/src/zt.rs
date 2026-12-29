//! libzt（ZeroTier Sockets）FFI 封装：启动 ZeroTier 节点、加入/离开网络、
//! 查询虚拟 IP 与状态。虚拟网 FTP 监听在 `zt_ftp` 中基于 `zts_bsd_*` 实现。

#![allow(non_camel_case_types, non_upper_case_globals, dead_code)]

use std::ffi::{c_char, c_int, c_uint, c_void};
use std::io::{self, Read, Write};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::ftp::{self, FtpNet, FtpOptions, LogFn};

const ZTS_ERR_OK: c_int = 0;
const ZTS_AF_INET: c_int = 0x0002;
const ZTS_SOCK_STREAM: c_int = 0x0001;
const ZTS_SOL_SOCKET: c_int = 0x0fff;
const ZTS_SO_REUSEADDR: c_int = 0x0004;
const ZTS_SHUT_WR: c_int = 0x1;
const ZTS_SHUT_RDWR: c_int = 0x2;
const ZTS_IP_MAX_STR_LEN: c_uint = 46;
const ZTS_NETWORK_STATUS_OK: c_int = 1;
/// ZeroTier 默认 UDP 端口；与官方 ZeroTier One 客户端冲突时切换。
const ZTS_DEFAULT_PORT: u16 = 9993;
const ZTS_BACKUP_PORT: u16 = 19993;
const ZTS_F_SETFL: c_int = 0x0004;
const ZTS_O_NONBLOCK: c_int = 1;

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

#[cfg(libzt)]
unsafe extern "C" {
    fn zts_init_from_storage(path: *const c_char) -> c_int;
    fn zts_init_set_port(port: u16) -> c_int;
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
    fn zts_bsd_fcntl(fd: c_int, cmd: c_int, flags: c_int) -> c_int;
    fn zts_bsd_getsockname(fd: c_int, addr: *mut zts_sockaddr_in, addrlen: *mut u32) -> c_int;
    fn zts_bsd_recv(fd: c_int, buf: *mut c_void, len: usize, flags: c_int) -> isize;
    fn zts_bsd_send(fd: c_int, buf: *const c_void, len: usize, flags: c_int) -> isize;
    fn zts_bsd_shutdown(fd: c_int, how: c_int) -> c_int;
    fn zts_bsd_close(fd: c_int) -> c_int;
}

/// 检测 UDP 端口是否已被其他进程（如官方 ZeroTier One）占用。
fn udp_port_in_use(port: u16) -> bool {
    use std::net::UdpSocket;
    matches!(
        UdpSocket::bind(("0.0.0.0", port)),
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse
    )
}

/// 让阻塞的 accept 循环每 100ms 回到循环顶部检查 stop 标志。
#[cfg(libzt)]
fn set_nonblocking(fd: c_int) {
    unsafe {
        zts_bsd_fcntl(fd, ZTS_F_SETFL, ZTS_O_NONBLOCK);
    }
}

/// 启动时的端口提示（如 9993 冲突换端口），供上层写入日志。
static PORT_NOTICE: OnceLock<String> = OnceLock::new();
static NOTICE_EMITTED: AtomicBool = AtomicBool::new(false);

/// 取出节点启动时的端口切换提示（仅返回一次，避免重复刷日志）。
pub fn take_startup_notice() -> Option<&'static str> {
    if NOTICE_EMITTED.swap(true, Ordering::SeqCst) {
        return None;
    }
    PORT_NOTICE.get().map(|s| s.as_str())
}

/// 初始化并启动 ZeroTier 节点（进程内只调用一次）。
#[cfg(libzt)]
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
            // 官方 ZeroTier One 默认占用 UDP 9993；被占时换备用端口，避免节点启动失败。
            if udp_port_in_use(ZTS_DEFAULT_PORT) {
                let set = unsafe { zts_init_set_port(ZTS_BACKUP_PORT) };
                if set != ZTS_ERR_OK {
                    return Err(format!("zts_init_set_port({ZTS_BACKUP_PORT}) 失败: {set}"));
                }
                let _ = PORT_NOTICE.set(format!(
                    "UDP {ZTS_DEFAULT_PORT} 已被占用（可能安装了官方 ZeroTier），内置节点已切换至 {ZTS_BACKUP_PORT}"
                ));
            }
            let err = unsafe { zts_node_start() };
            if err != ZTS_ERR_OK {
                return Err(format!("zts_node_start 失败: {err}"));
            }
            // zts_node_start 仅在后台线程里 new Node 后立即返回；此时 _node 仍可能为空。
            // 官方示例先等待节点就绪，再调用 zts_net_join（NodeService::join 不做空指针保护）。
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            loop {
                let id = unsafe { zts_node_get_id() };
                // ACQUIRE_SERVICE 在节点线程尚未开始运行时返回 ZTS_ERR_SERVICE (-2)，
                // 这里会被转成 u64 的 0xfffffffffffffffe；不能把它误判为节点 ID。
                if id != 0 && id != u64::MAX - 1 {
                    break;
                }
                if std::time::Instant::now() >= deadline {
                    return Err("ZeroTier 节点启动超时：服务线程尚未完成初始化".to_owned());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(())
        })
        .clone()
}

/// 节点是否在线。
#[cfg(libzt)]
pub fn is_online() -> bool {
    ensure_node_started().is_ok() && unsafe { zts_node_is_online() } != 0
}

/// 节点本机 ID（16 位十六进制字符串）。
#[cfg(libzt)]
pub fn node_id() -> String {
    if ensure_node_started().is_err() {
        return String::new();
    }
    format!("{:016x}", unsafe { zts_node_get_id() })
}

/// 加入网络（16 位十六进制网络 ID，如 `8056c2e21c000001`）。
#[cfg(libzt)]
pub fn join(net_id: u64) -> Result<(), String> {
    ensure_node_started()?;
    let err = unsafe { zts_net_join(net_id) };
    if err != ZTS_ERR_OK {
        return Err(format!("加入网络失败: {err}"));
    }
    Ok(())
}

/// 离开网络。
#[cfg(libzt)]
pub fn leave(net_id: u64) -> Result<(), String> {
    ensure_node_started()?;
    let err = unsafe { zts_net_leave(net_id) };
    if err != ZTS_ERR_OK {
        return Err(format!("离开网络失败: {err}"));
    }
    Ok(())
}

/// 网络状态码（1 = OK，0 = 请求配置中，其余为错误）。
#[cfg(libzt)]
pub fn network_status(net_id: u64) -> i32 {
    if ensure_node_started().is_err() {
        return -1;
    }
    unsafe { zts_net_get_status(net_id) }
}

/// 获取网络分配的虚拟 IPv4 字符串（未分配返回空串）。
#[cfg(libzt)]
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
#[cfg(libzt)]
#[derive(Clone)]
struct ZtStream(c_int, Arc<()>);

#[cfg(libzt)]
impl ZtStream {
    fn new(fd: c_int) -> Self {
        Self(fd, Arc::new(()))
    }
}

#[cfg(libzt)]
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

#[cfg(libzt)]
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

#[cfg(libzt)]
impl crate::smb_proxy::ProxyStream for ZtStream {
    fn shutdown_write(&mut self) {
        unsafe {
            zts_bsd_shutdown(self.0, ZTS_SHUT_WR);
        }
    }
}

#[cfg(libzt)]
impl Drop for ZtStream {
    fn drop(&mut self) {
        if Arc::strong_count(&self.1) == 1 {
            unsafe { zts_bsd_close(self.0); }
        }
    }
}

/// 把 IPv4 字符串转成 zts_sockaddr_in。
#[cfg(libzt)]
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
#[cfg(libzt)]
struct ZtFtpNet {
    ip: String,
    pasv: Option<c_int>,
}

#[cfg(libzt)]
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
#[cfg(libzt)]
pub struct ZtFtpService {
    stop: Arc<AtomicBool>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

#[cfg(libzt)]
impl ZtFtpService {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.lock().unwrap().take() {
            let _ = thread.join();
        }
    }
}

/// 在已加入的 ZeroTier 网络上启动 FTP 监听（复用物理网的 FTP 命令逻辑）。
#[cfg(libzt)]
pub fn start_ftp(net_id: u64, opts: FtpOptions, log: Arc<LogFn>) -> Result<ZtFtpService, String> {
    ensure_node_started()?;
    let stop = Arc::new(AtomicBool::new(false));
    let stop_inner = stop.clone();

    let thread = std::thread::Builder::new()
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
            set_nonblocking(fd);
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
                        ftp::serve_session(stream, net, fake_peer, o, l.as_ref());
                    })
                    .ok();
            }
            unsafe { zts_bsd_close(fd); }
            log("虚拟网 FTP 已停止");
        })
        .map_err(|e| format!("启动虚拟网 FTP 线程失败: {e}"))?;

    Ok(ZtFtpService { stop, thread: Mutex::new(Some(thread)) })
}

/// ZeroTier 虚拟网上的 WebDAV 监听适配器（实现 `webdav::DavNet`）。
#[cfg(libzt)]
struct ZtDavNet {
    fd: c_int,
    stop: Arc<AtomicBool>,
}

#[cfg(libzt)]
impl crate::webdav::DavNet for ZtDavNet {
    type Stream = ZtStream;
    fn accept_stream(&mut self, stop: &AtomicBool) -> Option<(ZtStream, crate::webdav::CloseFn)> {
        if stop.load(Ordering::SeqCst) {
            return None;
        }
        let mut peer = sockaddr("0.0.0.0", 0).unwrap();
        let mut len = std::mem::size_of::<zts_sockaddr_in>() as u32;
        let cfd = unsafe { zts_bsd_accept(self.fd, &mut peer, &mut len) };
        if cfd < 0 {
            std::thread::sleep(Duration::from_millis(100));
            return None;
        }
        let closer: crate::webdav::CloseFn = Box::new(move || {
            unsafe { zts_bsd_shutdown(cfd, ZTS_SHUT_RDWR); }
        });
        Some((ZtStream::new(cfd), closer))
    }
}

#[cfg(libzt)]
impl Drop for ZtDavNet {
    fn drop(&mut self) {
        unsafe { zts_bsd_close(self.fd); }
    }
}

/// 在 ZeroTier 虚拟 IP 上启动 WebDAV 监听（复用物理网 WebDAV 会话逻辑）。
#[cfg(libzt)]
pub fn start_webdav(
    net_id: u64,
    opts: crate::webdav::WebDavOptions,
    log: Arc<LogFn>,
) -> Result<ZtFtpService, String> {
    ensure_node_started()?;
    let stop = Arc::new(AtomicBool::new(false));
    let stop_inner = stop.clone();

    let thread = std::thread::Builder::new()
        .name("nsh-zt-webdav".to_owned())
        .spawn(move || {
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
                log("ZeroTier 尚未获得虚拟 IP，虚拟网 WebDAV 未启动");
                return;
            }
            let fd = unsafe { zts_bsd_socket(ZTS_AF_INET, ZTS_SOCK_STREAM, 0) };
            if fd < 0 {
                log(&format!("WebDAV zts_bsd_socket 失败: {fd}"));
                return;
            }
            let one: c_int = 1;
            unsafe {
                zts_bsd_setsockopt(fd, ZTS_SOL_SOCKET, ZTS_SO_REUSEADDR, &one as *const _ as *const c_void, 4);
            }
            let addr = match sockaddr(&ip, opts.port) {
                Some(a) => a,
                None => {
                    log(&format!("无效的虚拟 IP: {ip}"));
                    unsafe { zts_bsd_close(fd); }
                    return;
                }
            };
            let err = unsafe { zts_bsd_bind(fd, &addr, std::mem::size_of::<zts_sockaddr_in>() as u32) };
            if err != ZTS_ERR_OK || unsafe { zts_bsd_listen(fd, 8) } != ZTS_ERR_OK {
                log(&format!("虚拟网 WebDAV 绑定失败: {ip}:{} (err={err})", opts.port));
                unsafe { zts_bsd_close(fd); }
                return;
            }
            log(&format!("ZeroTier 虚拟网 WebDAV 监听 {ip}:{}", opts.port));
            set_nonblocking(fd);
            let net = ZtDavNet { fd, stop: stop_inner.clone() };
            // spawn_loop 在当前线程运行 accept 循环直到 stop 置位，随后 net 释放并关闭 fd。
            let handler: std::sync::Arc<dyn Fn(ZtStream, &crate::ftp::LogFn) + Send + Sync> =
                std::sync::Arc::new(move |stream, l| {
                    crate::webdav::serve_connection(stream, &opts, l);
                });
            let _ = crate::webdav::spawn_loop(net, handler, log, stop_inner).join();
        })
        .map_err(|e| format!("启动虚拟网 WebDAV 线程失败: {e}"))?;

    Ok(ZtFtpService { stop, thread: Mutex::new(Some(thread)) })
}

/// 在 ZeroTier 虚拟 IP 上启动远程管理 HTTP 监听（复用物理网的 HTTP 管理会话逻辑）。
#[cfg(libzt)]
pub fn start_admin(
    net_id: u64,
    opts: crate::admin::AdminOptions,
    log: Arc<LogFn>,
) -> Result<ZtFtpService, String> {
    ensure_node_started()?;
    let stop = Arc::new(AtomicBool::new(false));
    let stop_inner = stop.clone();

    let thread = std::thread::Builder::new()
        .name("nsh-zt-admin".to_owned())
        .spawn(move || {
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
                log("ZeroTier 尚未获得虚拟 IP，虚拟网远程管理未启动");
                return;
            }
            let fd = unsafe { zts_bsd_socket(ZTS_AF_INET, ZTS_SOCK_STREAM, 0) };
            if fd < 0 {
                log(&format!("远程管理 zts_bsd_socket 失败: {fd}"));
                return;
            }
            let one: c_int = 1;
            unsafe {
                zts_bsd_setsockopt(fd, ZTS_SOL_SOCKET, ZTS_SO_REUSEADDR, &one as *const _ as *const c_void, 4);
            }
            let addr = match sockaddr(&ip, opts.port) {
                Some(a) => a,
                None => {
                    log(&format!("无效的虚拟 IP: {ip}"));
                    unsafe { zts_bsd_close(fd); }
                    return;
                }
            };
            let bind_err = unsafe { zts_bsd_bind(fd, &addr, std::mem::size_of::<zts_sockaddr_in>() as u32) };
            let listen_err = if bind_err == ZTS_ERR_OK {
                unsafe { zts_bsd_listen(fd, 8) }
            } else {
                bind_err
            };
            if bind_err != ZTS_ERR_OK || listen_err != ZTS_ERR_OK {
                log(&format!(
                    "虚拟网远程管理绑定失败: {ip}:{} (bind={bind_err}, listen={listen_err})",
                    opts.port
                ));
                unsafe { zts_bsd_close(fd); }
                return;
            }
            log(&format!("ZeroTier 虚拟网 远程管理监听 {ip}:{}", opts.port));
            set_nonblocking(fd);
            let net = ZtDavNet { fd, stop: stop_inner.clone() };
            let handler: std::sync::Arc<dyn Fn(ZtStream, &crate::ftp::LogFn) + Send + Sync> =
                std::sync::Arc::new(move |stream, l| {
                    crate::admin::serve_connection(stream, &opts, l);
                });
            let _ = crate::webdav::spawn_loop(net, handler, log, stop_inner).join();
        })
        .map_err(|e| format!("启动虚拟网远程管理线程失败: {e}"))?;

    Ok(ZtFtpService { stop, thread: Mutex::new(Some(thread)) })
}

/// 在 ZeroTier 虚拟 IP 的 445 端口上做 TCP 透明代理，把 SMB 流量转发到本机系统 SMB 服务。
///
/// Windows 系统 SMB（LanmanServer）是独立系统服务，无法直接加入 libzt 用户态网络；
/// 这里用 libzt 的 zts_bsd_* socket 接收虚拟网连接，再连本机 127.0.0.1:445 双向转发字节。
/// SMB 协议本身无需解析，对客户端完全透明。仅物理网系统 SMB 可用时才有意义（需管理员建共享）。
#[cfg(libzt)]
pub fn start_smb_proxy(
    net_id: u64,
    local_port: u16,
    stop: Arc<AtomicBool>,
    log: Arc<LogFn>,
) -> Result<ZtFtpService, String> {
    ensure_node_started()?;
    let stop_inner = stop.clone();
    let thread = std::thread::Builder::new()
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
            set_nonblocking(fd);
            crate::smb_proxy::serve_connections(stop_inner.clone(), log.clone(), local_port, || {
                let mut peer = sockaddr("0.0.0.0", 0).unwrap();
                let mut len = std::mem::size_of::<zts_sockaddr_in>() as u32;
                let cfd = unsafe { zts_bsd_accept(fd, &mut peer, &mut len) };
                if cfd < 0 {
                    std::thread::sleep(Duration::from_millis(100));
                    return None;
                }
                Some(ZtStream::new(cfd))
            });
            unsafe { zts_bsd_close(fd); }
        })
        .map_err(|e| format!("启动虚拟网 SMB 代理线程失败: {e}"))?;
    Ok(ZtFtpService { stop, thread: Mutex::new(Some(thread)) })
}

#[cfg(not(libzt))]
pub fn start_smb_proxy(_: u64, _: u16, _: Arc<AtomicBool>, _: Arc<LogFn>) -> Result<ZtFtpService, String> {
    Err("当前平台未配置 libzt 原生库".into())
}

#[cfg(not(libzt))]
pub struct ZtFtpService;
#[cfg(not(libzt))]
impl ZtFtpService { pub fn stop(&self) {} }
#[cfg(not(libzt))]
pub fn start_ftp(_: u64, _: FtpOptions, _: Arc<LogFn>) -> Result<ZtFtpService, String> {
    Err("当前平台未配置 libzt 原生库".into())
}
#[cfg(not(libzt))]
pub fn start_webdav(_: u64, _: crate::webdav::WebDavOptions, _: Arc<LogFn>) -> Result<ZtFtpService, String> {
    Err("当前平台未配置 libzt 原生库".into())
}
#[cfg(not(libzt))]
pub fn start_admin(_: u64, _: crate::admin::AdminOptions, _: Arc<LogFn>) -> Result<ZtFtpService, String> {
    Err("当前平台未配置 libzt 原生库".into())
}

#[cfg(not(libzt))]
pub fn is_online() -> bool { false }
#[cfg(not(libzt))]
pub fn node_id() -> String { String::new() }
#[cfg(not(libzt))]
pub fn join(_: u64) -> Result<(), String> { Err("当前平台未配置 libzt 原生库".into()) }
#[cfg(not(libzt))]
pub fn leave(_: u64) -> Result<(), String> { Err("当前平台未配置 libzt 原生库".into()) }
#[cfg(not(libzt))]
pub fn network_status(_: u64) -> i32 { -1 }
#[cfg(not(libzt))]
pub fn virtual_ip(_: u64) -> String { String::new() }

#[cfg(all(test, libzt))]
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
