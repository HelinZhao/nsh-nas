//! 轻量 FTP/FTPS 服务端（跨平台）。
//!
//! 支持被动模式（PASV/EPSV）、显式 FTPS（AUTH TLS / PBSZ / PROT P）、用户认证、
//! 目录浏览、上传下载与删除。
//! 运行在独立线程中，不占用 NSH 的引擎线程；通过回调向 UI 报告状态。

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rustls::{ServerConfig, ServerConnection, StreamOwned};

/// 同一个控制/数据连接可以是明文，也可以在 AUTH TLS / PROT P 后升级为 rustls 流。
enum ControlStream<S: Read + Write> {
    Plain(S),
    Tls(Arc<Mutex<StreamOwned<ServerConnection, S>>>),
    Closed,
}

impl<S: Read + Write + Clone> Clone for ControlStream<S> {
    fn clone(&self) -> Self {
        match self {
            Self::Plain(stream) => Self::Plain(stream.clone()),
            Self::Tls(stream) => Self::Tls(Arc::clone(stream)),
            Self::Closed => Self::Closed,
        }
    }
}

/// 让 `TcpStream` 也可以像 ZT 流一样按句柄所需的方式克隆（共享同一个 socket）。
#[derive(Clone)]
struct SharedTcp(Arc<TcpStream>);

impl Read for SharedTcp {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut stream: &TcpStream = self.0.as_ref();
        stream.read(buf)
    }
}

impl Write for SharedTcp {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut stream: &TcpStream = self.0.as_ref();
        stream.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let mut stream: &TcpStream = self.0.as_ref();
        stream.flush()
    }
}

impl<S: Read + Write> Read for ControlStream<S> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Plain(stream) => stream.read(buf),
            Self::Tls(stream) => stream
                .lock()
                .map_err(|_| std::io::Error::other("TLS 连接锁失效"))?
                .read(buf),
            Self::Closed => Err(std::io::Error::new(std::io::ErrorKind::NotConnected, "连接已关闭")),
        }
    }
}

impl<S: Read + Write> Write for ControlStream<S> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Plain(stream) => stream.write(buf),
            Self::Tls(stream) => stream
                .lock()
                .map_err(|_| std::io::Error::other("TLS 连接锁失效"))?
                .write(buf),
            Self::Closed => Err(std::io::Error::new(std::io::ErrorKind::NotConnected, "连接已关闭")),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Plain(stream) => stream.flush(),
            Self::Tls(stream) => stream
                .lock()
                .map_err(|_| std::io::Error::other("TLS 连接锁失效"))?
                .flush(),
            Self::Closed => Ok(()),
        }
    }
}

impl<S: Read + Write> ControlStream<S> {
    /// 发送 TLS close_notify 并刷出，避免客户端把正常关闭视为连接被中止。
    fn send_close_notify(&mut self) -> std::io::Result<()> {
        if let Self::Tls(tls) = self {
            let mut tls = tls
                .lock()
                .map_err(|_| std::io::Error::other("TLS 连接锁失效"))?;
            tls.conn.send_close_notify();
            tls.flush()?;
            // 等对端回送 close_notify/关闭后再释放 socket。若服务端立即关闭，
            // Windows Schannel 会因未读入对端关闭报文而把已完成的下载判为 RST。
            let mut buf = [0u8; 256];
            loop {
                match tls.read(&mut buf) {
                    Ok(0) => break,
                    Ok(_) => continue,
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) =>
                    {
                        break;
                    }
                    Err(_) => break,
                }
            }
        }
        Ok(())
    }
}

/// 在当前连接上作为 TLS 服务端完成握手。
fn accept_tls<S: Read + Write>(
    stream: S,
    config: Arc<ServerConfig>,
) -> std::io::Result<Arc<Mutex<StreamOwned<ServerConnection, S>>>> {
    let connection = ServerConnection::new(config)
        .map_err(|e| std::io::Error::other(format!("创建 TLS 连接失败: {e}")))?;
    let mut tls = StreamOwned::new(connection, stream);
    while tls.conn.is_handshaking() {
        tls.conn.complete_io(&mut tls.sock)?;
    }
    Ok(Arc::new(Mutex::new(tls)))
}

/// FTP 服务句柄，用于停止服务。
pub struct FtpServer {
    stop: Arc<AtomicBool>,
    #[allow(dead_code)]
    bind_addr: SocketAddr,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl FtpServer {
    #[allow(dead_code)]
    pub fn bind_addr(&self) -> SocketAddr {
        self.bind_addr
    }

    /// 停止服务并等待监听线程退出，保证端口在重启前已经释放。
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.thread.lock().unwrap().take() {
            let _ = handle.join();
        }
    }
}

/// FTP 数据连接的网络抽象：物理网用 TcpListener，虚拟网用 zts_bsd_* socket。
pub(crate) trait FtpNet {
    type Data: Read + Write;
    /// 打开被动监听，返回要报告给客户端的地址。
    fn open_passive(&mut self, peer: SocketAddr) -> Result<SocketAddr, String>;
    /// 取出已接受的数据连接。
    fn take_passive(&mut self) -> Option<Self::Data>;
}

/// 物理网 FTP 数据连接实现。
pub(crate) struct TcpFtpNet {
    pasv: Option<TcpListener>,
    local_ip: IpAddr,
}

impl TcpFtpNet {
    pub fn new(local_ip: IpAddr) -> Self {
        Self {
            pasv: None,
            local_ip,
        }
    }
}

impl FtpNet for TcpFtpNet {
    type Data = TcpStream;
    fn open_passive(&mut self, _peer: SocketAddr) -> Result<SocketAddr, String> {
        // 被动监听必须绑定在服务端的本地接口，而不是控制连接的对端地址。
        // 否则跨主机访问时绑定对端 IP 会失败，回退到 0.0.0.0 后 PASV 又会把
        // 0.0.0.0 当成可连接地址发给客户端。
        let bind_ip = match self.local_ip {
            IpAddr::V4(ip) => ip,
            IpAddr::V6(_) => Ipv4Addr::UNSPECIFIED,
        };
        let listener = TcpListener::bind((bind_ip, 0))
            .or_else(|_| TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)))
            .map_err(|e| format!("无法打开被动端口: {e}"))?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        self.pasv = Some(listener);
        let advertised_ip = match self.local_ip {
            IpAddr::V4(ip) if !ip.is_unspecified() => ip,
            _ => Ipv4Addr::LOCALHOST,
        };
        Ok(SocketAddr::new(IpAddr::V4(advertised_ip), port))
    }
    fn take_passive(&mut self) -> Option<TcpStream> {
        let listener = self.pasv.take()?;
        let _ = listener.set_nonblocking(false);
        match listener.accept() {
            Ok((stream, _)) => Some(stream),
            Err(e) => {
                log::warn!("数据连接失败: {e}");
                None
            }
        }
    }
}

/// FTP 服务配置快照。
#[derive(Clone)]
pub struct FtpOptions {
    pub port: u16,
    /// 多个分享目录；每个以其文件夹名作为 FTP 根下的虚拟目录名。
    pub share_dirs: Vec<PathBuf>,
    /// 只读分享目录（真实路径）；其下所有写操作被拒绝。
    pub readonly_dirs: Vec<PathBuf>,
    pub username: String,
    pub password: String,
    /// `Some`：在现有端口启用并强制显式 FTPS；`None`：明文 FTP。
    pub tls: Option<Arc<ServerConfig>>,
}

impl FtpOptions {
    /// 某个 alias（虚拟顶层目录名）对应的真实路径。
    fn root_for_alias(&self, alias: &str) -> Option<&PathBuf> {
        self.share_dirs.iter().find(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy() == alias)
                .unwrap_or(false)
        })
    }
}

pub(crate) type LogFn = dyn Fn(&str) + Send + Sync + 'static;

/// 规范化虚拟路径：以 `/` 开头，消解 `.` 与 `..`（不允许越过根）。
pub(crate) fn normalize_virtual(p: &Path) -> PathBuf {
    let mut out = PathBuf::from("/");
    for comp in p.components() {
        match comp {
            Component::RootDir | Component::Prefix(_) | Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
                if out.as_os_str().is_empty() {
                    out = PathBuf::from("/");
                }
            }
            Component::Normal(s) => out.push(s),
        }
    }
    out
}

/// 启动 FTP 服务，返回句柄。服务在后台线程运行。
pub fn start(opts: FtpOptions, on_log: Arc<LogFn>) -> Result<FtpServer, String> {
    // 确保所有共享目录存在。
    if opts.share_dirs.is_empty() {
        return Err("至少需要一个分享目录".to_owned());
    }
    for dir in &opts.share_dirs {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("无法创建共享目录 {}: {e}", dir.display()))?;
    }

    let bind_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), opts.port);
    let listener = TcpListener::bind(bind_addr)
        .map_err(|e| format!("无法绑定端口 {}: {}", opts.port, e))?;
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("设置非阻塞失败: {e}"))?;

    let stop = Arc::new(AtomicBool::new(false));
    let stop_inner = stop.clone();
    let bind_inner = bind_addr;

        let ftps = opts.tls.is_some();
        let thread = std::thread::Builder::new()
            .name("nsh-ftp-server".to_owned())
            .spawn(move || {
            on_log(&format!(
                "{} 服务已启动，监听 0.0.0.0:{}",
                if ftps { "FTPS（强制 TLS）" } else { "FTP" },
                opts.port
            ));
            while !stop_inner.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, peer)) => {
                        let o = opts.clone();
                        let log = on_log.clone();
                        let local_ip = stream
                            .local_addr()
                            .map(|addr| addr.ip())
                            .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
                        std::thread::Builder::new()
                            .name("nsh-ftp-session".to_owned())
                            .spawn(move || {
                                // Windows 上 accept 出的连接继承监听 socket 的非阻塞标志，
                                // 必须设回阻塞，否则 read_line 立即 WouldBlock。
                                let _ = stream.set_nonblocking(false);
                                let _ = stream.set_nodelay(true);
                                let net = TcpFtpNet::new(local_ip);
                                serve_session(SharedTcp(Arc::new(stream)), net, peer, o, log.as_ref());
                            })
                            .ok();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    Err(e) => {
                        on_log(&format!("accept 错误: {e}"));
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
            }
            on_log("FTP 服务已停止");
        })
        .map_err(|e| format!("启动服务线程失败: {e}"))?;

    Ok(FtpServer {
        stop,
        bind_addr: bind_inner,
        thread: Mutex::new(Some(thread)),
    })
}

/// 处理一个客户端会话（物理网与虚拟网共用，支持在会话中升级到 FTPS）。
pub(crate) fn serve_session<S: Read + Write + Clone, N: FtpNet>(
    stream: S,
    mut net: N,
    peer: SocketAddr,
    opts: FtpOptions,
    log: &(LogFn),
) {
    let mut session = Session {
        cwd: PathBuf::from("/"),
        authenticated: opts.username.is_empty(),
        opts: &opts,
        log,
        net: &mut net,
        peer,
        type_binary: false,
        secure: false,
        pbsz: false,
        prot_private: false,
    };

    let initial = ControlStream::Plain(stream);
    let mut reader = BufReader::new(initial.clone());
    let mut writer = initial;
    let _ = writer.write_all(b"220 NSH-NAS FTP Server ready\r\n");

    loop {
        let mut raw = String::new();
        match reader.read_line(&mut raw) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let line = raw.trim_end_matches(|c| c == '\r' || c == '\n');
        let (cmd, arg) = split_command(line);
        let upper = cmd.to_ascii_uppercase();

        // 启用 FTPS 后，登录前必须先完成 AUTH TLS；明文 USER/PASS 一律拒绝。
        if opts.tls.is_some() && !session.secure {
            if matches!(upper.as_str(), "USER" | "PASS") {
                let _ = writer.write_all(b"534 TLS required; use AUTH TLS before login\r\n");
                continue;
            }
            if !matches!(
                upper.as_str(),
                "AUTH" | "FEAT" | "SYST" | "OPTS" | "NOOP" | "QUIT" | "PBSZ" | "PROT"
            ) {
                let _ = writer.write_all(b"534 TLS required; use AUTH TLS\r\n");
                continue;
            }
        }

        // 认证之前只允许少量命令。
        if !session.authenticated
            && !matches!(
                upper.as_str(),
                "USER" | "PASS" | "QUIT" | "FEAT" | "SYST" | "OPTS" | "NOOP" | "AUTH" | "PBSZ" | "PROT"
            )
        {
            let _ = writer.write_all(b"530 Please login with USER and PASS\r\n");
            continue;
        }

        match upper.as_str() {
            "AUTH" => {
                if session.secure {
                    let _ = writer.write_all(b"503 Already using TLS\r\n");
                } else if let Some(tls_cfg) = session.opts.tls.clone() {
                    if arg.eq_ignore_ascii_case("TLS") || arg.eq_ignore_ascii_case("SSL") {
                        let _ = writer.write_all(b"234 AUTH TLS successful\r\n");
                        let _ = writer.flush();
                        let old_writer = std::mem::replace(&mut writer, ControlStream::Closed);
                        let old_reader =
                            std::mem::replace(&mut reader, BufReader::new(ControlStream::Closed));
                        // 客户端在收到 234 后才开始握手，不应有缓冲的明文命令。
                        drop(old_reader);
                        let raw_stream = match old_writer {
                            ControlStream::Plain(stream) => stream,
                            _ => break,
                        };
                        match accept_tls(raw_stream, tls_cfg) {
                            Ok(tls) => {
                                writer = ControlStream::Tls(Arc::clone(&tls));
                                reader = BufReader::new(ControlStream::Tls(tls));
                                session.secure = true;
                                session.log("TLS 控制通道握手成功");
                            }
                            Err(e) => {
                                session.log(&format!("TLS 控制通道握手失败: {e}"));
                                break;
                            }
                        }
                    } else {
                        let _ = writer.write_all(b"504 Unsupported security mechanism\r\n");
                    }
                } else {
                    let _ = writer.write_all(b"502 AUTH not available; FTPS is disabled\r\n");
                }
            }
            "PBSZ" => {
                if !session.secure {
                    let _ = writer.write_all(b"503 Use AUTH TLS first\r\n");
                } else {
                    session.pbsz = true;
                    let _ = writer.write_all(b"200 PBSZ=0\r\n");
                }
            }
            "PROT" => {
                if !session.secure {
                    let _ = writer.write_all(b"503 Use AUTH TLS first\r\n");
                } else if arg.eq_ignore_ascii_case("P") {
                    if !session.pbsz {
                        let _ = writer.write_all(b"503 Send PBSZ 0 first\r\n");
                    } else {
                        session.prot_private = true;
                        let _ = writer.write_all(b"200 Protection level set to P\r\n");
                    }
                } else if arg.eq_ignore_ascii_case("C") {
                    session.prot_private = false;
                    let _ = writer
                        .write_all(b"534 Data connection must be encrypted; use PROT P\r\n");
                } else {
                    let _ = writer.write_all(b"504 Unsupported protection level\r\n");
                }
            }
            "USER" => {
                if opts.username.is_empty() || arg == opts.username {
                    let _ = writer.write_all(b"331 Password required\r\n");
                } else {
                    let _ = writer.write_all(b"530 Login incorrect\r\n");
                }
            }
            "PASS" => {
                if opts.password.is_empty() || arg == opts.password {
                    session.authenticated = true;
                    let _ = writer.write_all(b"230 Logged in\r\n");
                } else {
                    let _ = writer.write_all(b"530 Login incorrect\r\n");
                }
            }
            "PWD" | "XPWD" => {
                let _ = writer.write_all(format!("257 \"{}\" is current directory\r\n", session.cwd.display()).as_bytes());
            }
            "CWD" | "XCWD" => {
                let v = if arg.starts_with('/') {
                    normalize_virtual(Path::new(arg))
                } else {
                    normalize_virtual(&session.cwd.join(arg))
                };
                let real = session.resolve(&v.to_string_lossy());
                // 虚拟根本身总是有效；否则要求真实目录存在。
                if v == Path::new("/") || real.is_dir() {
                    session.cwd = v;
                    let _ = writer.write_all(b"250 Directory changed\r\n");
                } else {
                    let _ = writer.write_all(b"550 No such directory\r\n");
                }
            }
            "CDUP" | "XCUP" => {
                // 在虚拟路径上向上一级；虚拟根 `/` 保持不变。
                let mut v = normalize_virtual(&session.cwd);
                v.pop();
                if v.as_os_str().is_empty() {
                    v = PathBuf::from("/");
                }
                session.cwd = v;
                let _ = writer.write_all(b"250 Directory changed\r\n");
            }
            "TYPE" => {
                session.type_binary = arg.eq_ignore_ascii_case("I");
                let _ = writer.write_all(b"200 Type set\r\n");
            }
            "PASV" => {
                match session.net.open_passive(session.peer) {
                    Ok(addr) => {
                        let ip = match addr.ip() {
                            IpAddr::V4(v4) => v4,
                            _ => Ipv4Addr::LOCALHOST,
                        };
                        let p = addr.port();
                        let o = ip.octets();
                        let _ = writer.write_all(
                            format!("227 Entering Passive Mode ({},{},{},{},{},{})\r\n", o[0], o[1], o[2], o[3], p >> 8, p & 0xff).as_bytes(),
                        );
                    }
                    Err(e) => {
                        let _ = writer.write_all(format!("425 {e}\r\n").as_bytes());
                    }
                }
            }
            "EPSV" => {
                match session.net.open_passive(session.peer) {
                    Ok(addr) => {
                        let _ = writer.write_all(format!("229 Entering Extended Passive Mode (|||{}|)\r\n", addr.port()).as_bytes());
                    }
                    Err(e) => {
                        let _ = writer.write_all(format!("425 {e}\r\n").as_bytes());
                    }
                }
            }
            "LIST" | "NLST" => {
                let simplified = upper == "NLST";
                let entries = session.list_entries(arg);
                if let Some(raw) = session.net.take_passive() {
                    if session.secure && !session.prot_private {
                        drop(raw);
                        let _ = writer
                            .write_all(b"534 Data connection must be protected with PROT P\r\n");
                        continue;
                    }
                    let _ = writer.write_all(b"150 Opening data connection\r\n");
                    let mut data = match session.protect_data(raw) {
                        Ok(data) => data,
                        Err(e) => {
                            session.log(&format!("数据通道 TLS 握手失败: {e}"));
                            let _ = writer
                                .write_all(b"522 TLS negotiation failed on data connection\r\n");
                            continue;
                        }
                    };
                    for entry in entries {
                        let line = if simplified {
                            format!("{}\r\n", entry.name)
                        } else {
                            format!("{}\r\n", entry.display(session.type_binary))
                        };
                        let _ = data.write_all(line.as_bytes());
                    }
                    if let Err(e) = data.send_close_notify() {
                        session.log(&format!("关闭 TLS 数据通道失败: {e}"));
                    }
                    drop(data);
                    let _ = writer.write_all(b"226 Transfer complete\r\n");
                } else {
                    let _ = writer.write_all(b"425 Use PASV first\r\n");
                }
            }
            "RETR" => {
                let path = session.resolve(arg);
                match std::fs::File::open(&path) {
                    Ok(mut file) => {
                        if let Some(raw) = session.net.take_passive() {
                            if session.secure && !session.prot_private {
                                drop(raw);
                                let _ = writer.write_all(
                                    b"534 Data connection must be protected with PROT P\r\n",
                                );
                                continue;
                            }
                            let _ = writer.write_all(b"150 Opening data connection\r\n");
                            let mut data = match session.protect_data(raw) {
                                Ok(data) => data,
                                Err(e) => {
                                    session.log(&format!("数据通道 TLS 握手失败: {e}"));
                                    let _ = writer.write_all(
                                        b"522 TLS negotiation failed on data connection\r\n",
                                    );
                                    continue;
                                }
                            };
                            let mut buf = [0u8; 64 * 1024];
                            loop {
                                match file.read(&mut buf) {
                                    Ok(0) => break,
                                    Ok(n) => {
                                        if data.write_all(&buf[..n]).is_err() {
                                            break;
                                        }
                                    }
                                    Err(_) => break,
                                }
                            }
                            if let Err(e) = data.send_close_notify() {
                                session.log(&format!("关闭 TLS 数据通道失败: {e}"));
                            }
                            drop(data);
                            let _ = writer.write_all(b"226 Transfer complete\r\n");
                            session.log(&format!("下载: {}", path.display()));
                        } else {
                            let _ = writer.write_all(b"425 Use PASV first\r\n");
                        }
                    }
                    Err(_) => {
                        let _ = writer.write_all(b"550 File not found\r\n");
                    }
                }
            }
            "STOR" | "APPE" => {
                let path = session.resolve(arg);
                if session.is_readonly(&path) {
                    let _ = writer.write_all(b"550 Permission denied: read-only share\r\n");
                    continue;
                }
                let append = upper == "APPE";
                match std::fs::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .append(append)
                    .truncate(!append)
                    .open(&path)
                {
                    Ok(mut file) => {
                        if let Some(raw) = session.net.take_passive() {
                            if session.secure && !session.prot_private {
                                drop(raw);
                                let _ = writer.write_all(
                                    b"534 Data connection must be protected with PROT P\r\n",
                                );
                                continue;
                            }
                            let _ = writer.write_all(b"150 Opening data connection\r\n");
                            let mut data = match session.protect_data(raw) {
                                Ok(data) => data,
                                Err(e) => {
                                    session.log(&format!("数据通道 TLS 握手失败: {e}"));
                                    let _ = writer.write_all(
                                        b"522 TLS negotiation failed on data connection\r\n",
                                    );
                                    continue;
                                }
                            };
                            let mut buf = [0u8; 64 * 1024];
                            loop {
                                match data.read(&mut buf) {
                                    Ok(0) => break,
                                    Ok(n) => {
                                        if file.write_all(&buf[..n]).is_err() {
                                            break;
                                        }
                                    }
                                    Err(e) => {
                                        session.log(&format!("上传数据读取错误: {e}"));
                                        break;
                                    }
                                }
                            }
                            drop(file);
                            if let Err(e) = data.send_close_notify() {
                                session.log(&format!("关闭 TLS 数据通道失败: {e}"));
                            }
                            drop(data);
                            let _ = writer.write_all(b"226 Transfer complete\r\n");
                            session.log(&format!("上传: {}", path.display()));
                        } else {
                            let _ = writer.write_all(b"425 Use PASV first\r\n");
                        }
                    }
                    Err(e) => {
                        let _ = writer.write_all(format!("550 {e}\r\n").as_bytes());
                    }
                }
            }
            "MKD" | "XMKD" => {
                let path = session.resolve(arg);
                if session.is_readonly(&path) {
                    let _ = writer.write_all(b"550 Permission denied: read-only share\r\n");
                    continue;
                }
                match std::fs::create_dir(&path) {
                    Ok(_) => {
                        let _ = writer.write_all(format!("257 \"{}\" created\r\n", arg).as_bytes());
                    }
                    Err(e) => {
                        let _ = writer.write_all(format!("550 {e}\r\n").as_bytes());
                    }
                }
            }
            "RMD" | "XRMD" => {
                let path = session.resolve(arg);
                if session.is_readonly(&path) {
                    let _ = writer.write_all(b"550 Permission denied: read-only share\r\n");
                    continue;
                }
                match std::fs::remove_dir(&path) {
                    Ok(_) => {
                        let _ = writer.write_all(b"250 Directory removed\r\n");
                    }
                    Err(e) => {
                        let _ = writer.write_all(format!("550 {e}\r\n").as_bytes());
                    }
                }
            }
            "DELE" => {
                let path = session.resolve(arg);
                if session.is_readonly(&path) {
                    let _ = writer.write_all(b"550 Permission denied: read-only share\r\n");
                    continue;
                }
                match std::fs::remove_file(&path) {
                    Ok(_) => {
                        let _ = writer.write_all(b"250 File deleted\r\n");
                        session.log(&format!("删除: {}", path.display()));
                    }
                    Err(e) => {
                        let _ = writer.write_all(format!("550 {e}\r\n").as_bytes());
                    }
                }
            }
            "SIZE" => {
                let path = session.resolve(arg);
                match std::fs::metadata(&path) {
                    Ok(m) => {
                        let _ = writer.write_all(format!("213 {}\r\n", m.len()).as_bytes());
                    }
                    Err(_) => {
                        let _ = writer.write_all(b"550 File not found\r\n");
                    }
                }
            }
            "MDTM" => {
                let path = session.resolve(arg);
                match std::fs::metadata(&path).and_then(|m| m.modified()) {
                    Ok(_) => {
                        let _ = writer.write_all(b"213 20260101000000\r\n");
                    }
                    Err(_) => {
                        let _ = writer.write_all(b"550 File not found\r\n");
                    }
                }
            }
            "FEAT" => {
                let features: &[u8] = if session.opts.tls.is_some() {
                    b"211-Features:\r\n AUTH TLS\r\n PBSZ\r\n PROT\r\n PASV\r\n EPSV\r\n SIZE\r\n MDTM\r\n UTF8\r\n211 End\r\n"
                } else {
                    b"211-Features:\r\n PASV\r\n EPSV\r\n SIZE\r\n MDTM\r\n UTF8\r\n211 End\r\n"
                };
                let _ = writer.write_all(features);
            }
            "SYST" => {
                let _ = writer.write_all(b"215 UNIX Type: L8\r\n");
            }
            "OPTS" => {
                let _ = writer.write_all(b"200 OK\r\n");
            }
            "NOOP" => {
                let _ = writer.write_all(b"200 OK\r\n");
            }
            "QUIT" => {
                let _ = writer.write_all(b"221 Goodbye\r\n");
                break;
            }
            _ => {
                let _ = writer.write_all(b"502 Command not implemented\r\n");
            }
        }
    }

    let _ = writer.send_close_notify();
    session.log(&format!("会话结束: {peer}"));
}

fn split_command(line: &str) -> (&str, &str) {
    match line.split_once(' ') {
        Some((c, a)) => (c.trim(), a.trim()),
        None => (line.trim(), ""),
    }
}

/// 单个 FTP 会话的状态。
struct Session<'a, N: FtpNet> {
    cwd: PathBuf,
    authenticated: bool,
    opts: &'a FtpOptions,
    log: &'a LogFn,
    net: &'a mut N,
    peer: SocketAddr,
    type_binary: bool,
    secure: bool,
    pbsz: bool,
    prot_private: bool,
}

impl<N: FtpNet> Session<'_, N> {
    /// 解析后的真实路径是否命中只读分享目录。
    fn is_readonly(&self, real: &std::path::Path) -> bool {
        crate::config::is_readonly_path(&self.opts.readonly_dirs, real)
    }
}

struct FileEntry {
    name: String,
    is_dir: bool,
    size: u64,
}

impl FileEntry {
    fn display(&self, _binary: bool) -> String {
        let kind = if self.is_dir { "d" } else { "-" };
        // 使用标准 Unix `ls -l` 列格式。Windows WinINet（资源管理器）要求
        // 链接数、属主、属组、大小和日期列齐全，否则会静默丢弃目录项。
        format!(
            "{}{} 1 owner group {:>10} Jan 01 00:00 {}",
            kind,
            if self.is_dir { "rwxr-xr-x" } else { "rw-r--r--" },
            self.size,
            self.name
        )
    }
}

impl<'a, N: FtpNet> Session<'a, N> {
    fn log(&self, msg: &str) {
        (self.log)(&format!("[{}] {}", self.peer, msg));
    }

    /// 数据通道在 `PROT P` 下作为 TLS 服务端握手；明文模式下原样返回。
    fn protect_data(&self, raw: N::Data) -> Result<ControlStream<N::Data>, String> {
        if !self.secure {
            return Ok(ControlStream::Plain(raw));
        }
        let config = self
            .opts
            .tls
            .clone()
            .ok_or_else(|| "FTPS TLS 配置缺失".to_owned())?;
        accept_tls(raw, config)
            .map(ControlStream::Tls)
            .map_err(|e| e.to_string())
    }

    /// 把虚拟路径（如 `/Photos/sub/a.txt`）解析为真实路径。
    /// 第一段是分享目录的 alias，其余是相对该目录的路径；`..` 不允许越过该目录根。
    fn resolve(&self, arg: &str) -> PathBuf {
        let virtual_path = if arg.starts_with('/') {
            normalize_virtual(Path::new(arg))
        } else {
            normalize_virtual(&self.cwd.join(arg))
        };
        let mut comps = virtual_path.components().filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_os_string()),
            _ => None,
        });
        let alias = match comps.next() {
            Some(a) => a.to_string_lossy().into_owned(),
            None => return PathBuf::new(), // 虚拟根，没有对应真实路径
        };
        let root = match self.opts.root_for_alias(&alias) {
            Some(r) => r.clone(),
            None => return PathBuf::new(),
        };
        let mut result = root.clone();
        for c in comps {
            result.push(c);
        }
        // 强制锁定在该分享目录内。
        if result.starts_with(&root) { result } else { root }
    }

    /// 把虚拟路径解析为其真实目录（用于 LIST 空参数）。
    fn resolve_virtual(&self, v: &Path) -> PathBuf {
        let s = v.to_string_lossy();
        self.resolve(&s)
    }

    /// 保留兼容：把一个真实路径限定在某个分享目录内（用于旧调用点）。
    fn safe_path(&self, p: PathBuf) -> PathBuf {
        for root in &self.opts.share_dirs {
            if p.starts_with(root) {
                return p;
            }
        }
        self.opts.share_dirs.first().cloned().unwrap_or_default()
    }

    /// 真实路径 → 虚拟路径（仅在上传/下载日志里展示用）。
    fn to_virtual(&self, real: &Path) -> PathBuf {
        for root in &self.opts.share_dirs {
            if let Ok(rel) = real.strip_prefix(root) {
                if let Some(alias) = root.file_name() {
                    return PathBuf::from("/").join(alias).join(rel);
                }
            }
        }
        PathBuf::from("/")
    }

    fn list_entries(&self, arg: &str) -> Vec<FileEntry> {
        let target = if arg.is_empty() {
            normalize_virtual(&self.cwd)
        } else if arg.starts_with('/') {
            normalize_virtual(Path::new(arg))
        } else {
            normalize_virtual(&self.cwd.join(arg))
        };

        // 虚拟根：列出所有分享目录（按其文件夹名作为 alias）。
        if target == Path::new("/") {
            return self
                .opts
                .share_dirs
                .iter()
                .filter_map(|root| {
                    root.file_name().map(|name| FileEntry {
                        name: name.to_string_lossy().into_owned(),
                        is_dir: true,
                        size: 0,
                    })
                })
                .collect();
        }

        let path = self.resolve(&target.to_string_lossy());
        let mut entries = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&path) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if let Ok(meta) = e.metadata() {
                    entries.push(FileEntry {
                        name,
                        is_dir: meta.is_dir(),
                        size: meta.len(),
                    });
                }
            }
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        entries
    }

}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use rustls::client::danger::{
        HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier,
    };
    use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
    use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme};

    #[test]
    fn ftp_server_accepts_login_and_basic_commands() {
        let dir = std::env::temp_dir().join("nsh-nas-ftp-test");
        let _ = std::fs::create_dir_all(&dir);
        let port = 21299;

        let (tx, rx) = mpsc::channel();
        let log = move |s: &str| {
            let _ = tx.send(s.to_string());
        };
        let server = start(
            FtpOptions {
                port,
                share_dirs: vec![dir.clone()],
                readonly_dirs: Vec::new(),
                username: String::new(),
                password: String::new(),
                tls: None,
            },
            Arc::new(log),
        )
        .expect("FTP 服务应能启动");

        std::thread::sleep(Duration::from_millis(200));
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("应能连接");
        let mut reader = BufReader::new(stream.try_clone().unwrap());

        let mut banner = String::new();
        reader.read_line(&mut banner).unwrap();
        assert!(banner.starts_with("220"), "欢迎横幅: {banner}");

        stream.write_all(b"USER test\r\n").unwrap();
        let mut r = String::new(); reader.read_line(&mut r).unwrap();
        assert!(r.starts_with("331"), "USER 响应: {r}");

        stream.write_all(b"PASS test\r\n").unwrap();
        r.clear(); reader.read_line(&mut r).unwrap();
        assert!(r.starts_with("230"), "PASS 响应: {r}");

        stream.write_all(b"PWD\r\n").unwrap();
        r.clear(); reader.read_line(&mut r).unwrap();
        assert!(r.starts_with("257"), "PWD 响应: {r}");

        stream.write_all(b"SYST\r\n").unwrap();
        r.clear(); reader.read_line(&mut r).unwrap();
        assert!(r.starts_with("215"), "SYST 响应: {r}");

        stream.write_all(b"QUIT\r\n").unwrap();
        r.clear(); reader.read_line(&mut r).unwrap();
        assert!(r.starts_with("221"), "QUIT 响应: {r}");

        // 确认收到启动日志
        let got_start = rx.try_iter().any(|l| l.contains("FTP 服务已启动"));
        assert!(got_start, "应收到启动日志");

        server.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ftp_write_commands_reject_readonly_share() {
        let dir = std::env::temp_dir().join("nsh-nas-ftp-readonly-test");
        std::fs::create_dir_all(&dir).unwrap();
        let probe = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);
        let opts = FtpOptions {
            port,
            share_dirs: vec![dir.clone()],
            readonly_dirs: vec![dir.clone()],
            username: String::new(),
            password: String::new(),
            tls: None,
        };
        let log: Arc<LogFn> = Arc::new(|_: &str| {});
        let server = start(opts, log).expect("FTP 服务应能启动");
        std::thread::sleep(Duration::from_millis(150));
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert!(line.starts_with("220"));
        for cmd in [
            "MKD /nsh-nas-ftp-readonly-test/newdir\r\n",
            "DELE /nsh-nas-ftp-readonly-test/x.txt\r\n",
            "RMD /nsh-nas-ftp-readonly-test/olddir\r\n",
            "STOR /nsh-nas-ftp-readonly-test/upload.txt\r\n",
        ] {
            line.clear();
            stream.write_all(cmd.as_bytes()).unwrap();
            reader.read_line(&mut line).unwrap();
            assert!(line.starts_with("550"), "只读目录应拒绝 {cmd:?}，实际: {line}");
        }
        drop(reader);
        drop(stream);
        server.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ftp_restart_releases_port_immediately_after_stop() {
        let dir = std::env::temp_dir().join("nsh-nas-ftp-restart-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let probe = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);
        let opts = FtpOptions {
            port,
            share_dirs: vec![dir.clone()],
            readonly_dirs: Vec::new(),
            username: String::new(),
            password: String::new(),
            tls: None,
        };
        let log: Arc<LogFn> = Arc::new(|_: &str| {});
        let first = start(opts.clone(), log.clone()).expect("首次启动 FTP 应成功");
        first.stop();
        let second = start(opts, log).expect("停止后应能立即在同一端口重启 FTP");
        second.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 读取一次 PASV LIST 的数据内容。
    fn pasv_list(stream: &mut TcpStream, reader: &mut BufReader<TcpStream>, cmd: &str) -> String {
        stream.write_all(b"PASV\r\n").unwrap();
        let mut r = String::new();
        reader.read_line(&mut r).unwrap();
        assert!(r.starts_with("227"), "PASV 响应: {r}");
        // 解析 (h1,h2,h3,h4,p1,p2)
        let nums: Vec<u16> = r
            .split('(')
            .nth(1)
            .unwrap()
            .split(')')
            .next()
            .unwrap()
            .split(',')
            .filter_map(|s| s.trim().parse().ok())
            .collect();
        let ip = Ipv4Addr::new(
            nums[0] as u8,
            nums[1] as u8,
            nums[2] as u8,
            nums[3] as u8,
        );
        assert!(!ip.is_unspecified(), "PASV 不应广播 0.0.0.0: {r}");
        let port = nums[4] * 256 + nums[5];
        let mut data = TcpStream::connect((ip, port)).unwrap();
        stream.write_all(cmd.as_bytes()).unwrap();
        let mut content = String::new();
        data.read_to_string(&mut content).unwrap();
        // 读取 150 / 226 两条控制响应
        r.clear(); reader.read_line(&mut r).unwrap();
        r.clear(); reader.read_line(&mut r).unwrap();
        content
    }

    #[test]
    fn passive_listener_uses_local_interface_not_remote_peer() {
        let mut net = TcpFtpNet::new(IpAddr::V4(Ipv4Addr::LOCALHOST));
        // 模拟远端客户端地址；它未配置在服务端，不能作为被动监听绑定地址。
        let peer: SocketAddr = "203.0.113.5:50000".parse().unwrap();
        let addr = net.open_passive(peer).unwrap();
        assert_eq!(addr.ip(), IpAddr::V4(Ipv4Addr::LOCALHOST));
        assert_ne!(addr.port(), 0);
    }

    #[test]
    fn listing_uses_standard_unix_columns() {
        let dir = FileEntry {
            name: "FixedShare".to_owned(),
            is_dir: true,
            size: 0,
        };
        let file = FileEntry {
            name: "hello.txt".to_owned(),
            is_dir: false,
            size: 18,
        };
        assert_eq!(
            dir.display(false),
            "drwxr-xr-x 1 owner group          0 Jan 01 00:00 FixedShare"
        );
        assert_eq!(
            file.display(false),
            "-rw-r--r-- 1 owner group         18 Jan 01 00:00 hello.txt"
        );
    }

    #[test]
    fn ftp_lists_multiple_share_dirs_and_their_files() {
        let base = std::env::temp_dir().join("nsh-nas-ftp-multi-test");
        let dir_a = base.join("Photos");
        let dir_b = base.join("Documents");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();
        std::fs::write(dir_a.join("a.txt"), "aaa").unwrap();
        std::fs::write(dir_b.join("b.txt"), "bbbb").unwrap();

        let port = 21300;
        let (tx, _rx) = mpsc::channel();
        let log = move |s: &str| { let _ = tx.send(s.to_string()); };
        let server = start(
            FtpOptions {
                port,
                share_dirs: vec![dir_a.clone(), dir_b.clone()],
                readonly_dirs: Vec::new(),
                username: String::new(),
                password: String::new(),
                tls: None,
            },
            Arc::new(log),
        )
        .expect("FTP 服务应能启动");

        std::thread::sleep(Duration::from_millis(200));
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut r = String::new();
        reader.read_line(&mut r).unwrap();
        stream.write_all(b"USER test\r\n").unwrap();
        r.clear(); reader.read_line(&mut r).unwrap();
        stream.write_all(b"PASS test\r\n").unwrap();
        r.clear(); reader.read_line(&mut r).unwrap();

        // 根 LIST 应显示两个分享目录 alias
        let root_list = pasv_list(&mut stream, &mut reader, "LIST\r\n");
        assert!(root_list.contains("Photos"), "根应含 Photos: {root_list}");
        assert!(root_list.contains("Documents"), "根应含 Documents: {root_list}");

        // 进入 Photos 后 LIST 应显示 a.txt
        stream.write_all(b"CWD /Photos\r\n").unwrap();
        r.clear(); reader.read_line(&mut r).unwrap();
        assert!(r.starts_with("250"), "CWD 响应: {r}");
        let photos_list = pasv_list(&mut stream, &mut reader, "LIST\r\n");
        assert!(photos_list.contains("a.txt"), "Photos 应含 a.txt: {photos_list}");

        // 进入 Documents 后 LIST 应显示 b.txt（且不含 a.txt）
        stream.write_all(b"CWD /Documents\r\n").unwrap();
        r.clear(); reader.read_line(&mut r).unwrap();
        assert!(r.starts_with("250"), "CWD 响应: {r}");
        let docs_list = pasv_list(&mut stream, &mut reader, "LIST\r\n");
        assert!(docs_list.contains("b.txt"), "Documents 应含 b.txt: {docs_list}");
        assert!(!docs_list.contains("a.txt"), "Documents 不应含 a.txt: {docs_list}");

        stream.write_all(b"QUIT\r\n").unwrap();
        server.stop();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[derive(Debug)]
    struct AcceptAnyServerCertificate;

    impl ServerCertVerifier for AcceptAnyServerCertificate {
        fn verify_server_cert(
            &self,
            _end_entity: &CertificateDer<'_>,
            _intermediates: &[CertificateDer<'_>],
            _server_name: &ServerName<'_>,
            _ocsp_response: &[u8],
            _now: UnixTime,
        ) -> Result<ServerCertVerified, rustls::Error> {
            Ok(ServerCertVerified::assertion())
        }

        fn verify_tls12_signature(
            &self,
            _message: &[u8],
            _cert: &CertificateDer<'_>,
            _dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            Ok(HandshakeSignatureValid::assertion())
        }

        fn verify_tls13_signature(
            &self,
            _message: &[u8],
            _cert: &CertificateDer<'_>,
            _dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            Ok(HandshakeSignatureValid::assertion())
        }

        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            rustls::crypto::ring::default_provider()
                .signature_verification_algorithms
                .supported_schemes()
        }
    }

    fn test_tls_client_config() -> Arc<ClientConfig> {
        let config = ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AcceptAnyServerCertificate))
        .with_no_client_auth();
        Arc::new(config)
    }

    fn connect_tls(stream: TcpStream) -> StreamOwned<ClientConnection, TcpStream> {
        let connection =
            ClientConnection::new(test_tls_client_config(), ServerName::try_from("localhost").unwrap())
                .unwrap();
        let mut tls = StreamOwned::new(connection, stream);
        while tls.conn.is_handshaking() {
            tls.conn.complete_io(&mut tls.sock).unwrap();
        }
        tls
    }

    struct TlsClient {
        io: BufReader<StreamOwned<ClientConnection, TcpStream>>,
    }

    impl TlsClient {
        fn new(stream: TcpStream) -> Self {
            Self {
                io: BufReader::new(connect_tls(stream)),
            }
        }

        fn send(&mut self, command: &str) {
            self.io.get_mut().write_all(command.as_bytes()).unwrap();
            self.io.get_mut().flush().unwrap();
        }

        fn read_line_raw(&mut self) -> String {
            let mut line = String::new();
            let n = self.io.read_line(&mut line).unwrap();
            assert!(n > 0, "FTPS 控制连接意外关闭");
            line
        }

        fn expect(&mut self, prefix: &str) -> String {
            let line = self.read_line_raw();
            assert!(line.starts_with(prefix), "期待 {prefix}，实际: {line}");
            line
        }

    }

    fn parse_pasv(reply: &str) -> SocketAddr {
        let nums: Vec<u16> = reply
            .split('(')
            .nth(1)
            .unwrap()
            .split(')')
            .next()
            .unwrap()
            .split(',')
            .filter_map(|s| s.trim().parse().ok())
            .collect();
        let ip = Ipv4Addr::new(
            nums[0] as u8,
            nums[1] as u8,
            nums[2] as u8,
            nums[3] as u8,
        );
        SocketAddr::new(IpAddr::V4(ip), nums[4] * 256 + nums[5])
    }

    fn tls_read_all(stream: &mut StreamOwned<ClientConnection, TcpStream>) -> Vec<u8> {
        let mut out = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            match stream.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => out.extend_from_slice(&buf[..n]),
                Err(e) => panic!("TLS 数据读取失败: {e}"),
            }
        }
        out
    }

    fn prepare_tls_data(client: &mut TlsClient) -> TcpStream {
        client.send("PASV\r\n");
        let reply = client.expect("227");
        let addr = parse_pasv(&reply);
        let raw = TcpStream::connect(addr).expect("连接 FTPS 被动端口");
        raw.set_nodelay(true).unwrap();
        raw
    }

    #[test]
    fn ftps_requires_tls_and_encrypts_listing_download_upload() {
        let base = std::env::temp_dir().join("nsh-nas-ftps-test");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(base.join("secret.txt"), "top secret").unwrap();
        let alias = base.file_name().unwrap().to_string_lossy().into_owned();
        let port = 21301;
        let captured = Arc::new(Mutex::new(Vec::<String>::new()));
        let captured_log = captured.clone();
        let server = start(
            FtpOptions {
                port,
                share_dirs: vec![base.clone()],
                readonly_dirs: Vec::new(),
                username: "tester".to_owned(),
                password: "s3cret".to_owned(),
                tls: Some(crate::ftps::test_server_config()),
            },
            Arc::new(move |msg: &str| {
                captured_log
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(msg.to_owned());
            }),
        )
        .expect("FTPS 服务应能启动");

        std::thread::sleep(Duration::from_millis(200));
        let mut plain = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let mut plain_reader = BufReader::new(plain.try_clone().unwrap());
        let mut reply = String::new();
        plain_reader.read_line(&mut reply).unwrap();
        assert!(reply.starts_with("220"), "横幅: {reply}");

        // 启用 FTPS 后，明文 USER/PASS 必须被拒绝。
        plain.write_all(b"USER tester\r\n").unwrap();
        reply.clear();
        plain_reader.read_line(&mut reply).unwrap();
        assert!(reply.starts_with("534"), "明文 USER 应被拒绝: {reply}");
        plain.write_all(b"PASS s3cret\r\n").unwrap();
        reply.clear();
        plain_reader.read_line(&mut reply).unwrap();
        assert!(reply.starts_with("534"), "明文 PASS 应被拒绝: {reply}");

        plain.write_all(b"FEAT\r\n").unwrap();
        let mut features = String::new();
        loop {
            reply.clear();
            plain_reader.read_line(&mut reply).unwrap();
            features.push_str(&reply);
            if reply.starts_with("211 ") || reply.starts_with("211 End") {
                break;
            }
        }
        assert!(features.contains("AUTH TLS"), "FEAT 应广告 AUTH TLS: {features}");
        assert!(features.contains("PROT"), "FEAT 应广告 PROT: {features}");

        plain.write_all(b"AUTH TLS\r\n").unwrap();
        reply.clear();
        plain_reader.read_line(&mut reply).unwrap();
        assert!(reply.starts_with("234"), "AUTH TLS 响应: {reply}");
        drop(plain_reader);

        let mut client = TlsClient::new(plain);
        client.send("USER tester\r\n");
        client.expect("331");
        client.send("PASS s3cret\r\n");
        client.expect("230");
        client.send("PBSZ 0\r\n");
        client.expect("200");

        // 仅加密控制通道还不够：未设置 PROT P 时必须拒绝数据连接。
        client.send("PASV\r\n");
        let addr = parse_pasv(&client.expect("227"));
        let raw = TcpStream::connect(addr).unwrap();
        client.send("LIST\r\n");
        client.expect("534");
        drop(raw);

        client.send("PROT P\r\n");
        client.expect("200");

        // 根 LIST 经过 TLS 数据通道读取。
        let raw = prepare_tls_data(&mut client);
        client.send("LIST\r\n");
        client.expect("150");
        let mut data = connect_tls(raw);
        let listing = String::from_utf8(tls_read_all(&mut data)).unwrap();
        drop(data);
        assert!(listing.contains(&alias), "根目录列表应含分享目录: {listing}");
        client.expect("226");

        // RETR 下载。
        client.send(&format!("CWD /{alias}\r\n"));
        client.expect("250");
        let raw = prepare_tls_data(&mut client);
        client.send("RETR secret.txt\r\n");
        client.expect("150");
        let mut data = connect_tls(raw);
        let downloaded = String::from_utf8(tls_read_all(&mut data)).unwrap();
        drop(data);
        assert_eq!(downloaded, "top secret");
        client.expect("226");

        // STOR 上传。
        let raw = prepare_tls_data(&mut client);
        client.send("STOR uploaded.txt\r\n");
        client.expect("150");
        let mut data = connect_tls(raw);
        data.write_all(b"encrypted upload").unwrap();
        data.flush().unwrap();
        data.conn.send_close_notify();
        data.flush().unwrap();
        // 读取服务端的 close_notify/新会话票据，避免 Windows 以 RST 结束导致
        // 服务端还没来得及读取已发送的密文记录。
        let _ = tls_read_all(&mut data);
        drop(data);
        client.expect("226");
        let actual = std::fs::read_to_string(base.join("uploaded.txt")).unwrap();
        assert_eq!(
            actual,
            "encrypted upload",
            "server logs: {:#?}",
            captured.lock().unwrap()
        );

        client.send("QUIT\r\n");
        client.expect("221");
        server.stop();
        let _ = std::fs::remove_dir_all(&base);
    }
}
