//! 轻量 FTP 服务端（纯标准库实现，与平台无关）。
//!
//! 支持被动模式（PASV/EPSV）数据传输、用户认证、目录浏览、上传下载与删除。
//! 运行在独立线程中，不占用 NSH 的引擎线程；通过回调向 UI 报告状态。

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// FTP 服务句柄，用于停止服务。
pub struct FtpServer {
    stop: Arc<AtomicBool>,
    #[allow(dead_code)]
    bind_addr: SocketAddr,
}

impl FtpServer {
    #[allow(dead_code)]
    pub fn bind_addr(&self) -> SocketAddr {
        self.bind_addr
    }

    /// 请求停止服务（异步：accept 循环会在下一个 200ms 周期退出）。
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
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
#[derive(Debug, Clone)]
pub struct FtpOptions {
    pub port: u16,
    /// 多个分享目录；每个以其文件夹名作为 FTP 根下的虚拟目录名。
    pub share_dirs: Vec<PathBuf>,
    pub username: String,
    pub password: String,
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
fn normalize_virtual(p: &Path) -> PathBuf {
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

    std::thread::Builder::new()
        .name("nsh-ftp-server".to_owned())
        .spawn(move || {
            on_log(&format!("FTP 服务已启动，监听 0.0.0.0:{}", opts.port));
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
                                let reader = BufReader::new(match stream.try_clone() {
                                    Ok(s) => s,
                                    Err(e) => {
                                        log(&format!("克隆连接失败: {e}"));
                                        return;
                                    }
                                });
                                serve_session(reader, stream, net, peer, o, log.as_ref());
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

    Ok(FtpServer { stop, bind_addr: bind_inner })
}

/// 处理一个客户端会话（物理网与虚拟网共用）。
pub(crate) fn serve_session<R: BufRead, W: Write, N: FtpNet>(
    reader: R,
    mut writer: W,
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
    };

    let _ = writer.write_all(b"220 NSH-NAS FTP Server ready\r\n");

    for line in reader.lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => break,
        };
        let line = line.trim_end_matches('\r');
        let (cmd, arg) = split_command(line);
        let upper = cmd.to_ascii_uppercase();

        // 认证之前只允许少量命令。
        if !session.authenticated && !matches!(upper.as_str(), "USER" | "PASS" | "QUIT" | "FEAT" | "SYST" | "OPTS" | "NOOP") {
            let _ = writer.write_all(b"530 Please login with USER and PASS\r\n");
            continue;
        }

        match upper.as_str() {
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
                if let Some(data) = session.net.take_passive() {
                    let _ = writer.write_all(b"150 Opening data connection\r\n");
                    let mut data = data;
                    for entry in entries {
                        let line = if simplified {
                            format!("{}\r\n", entry.name)
                        } else {
                            format!("{}\r\n", entry.display(session.type_binary))
                        };
                        let _ = data.write_all(line.as_bytes());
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
                        if let Some(mut data) = session.net.take_passive() {
                            let _ = writer.write_all(b"150 Opening data connection\r\n");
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
                let append = upper == "APPE";
                match std::fs::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .append(append)
                    .truncate(!append)
                    .open(&path)
                {
                    Ok(mut file) => {
                        if let Some(mut data) = session.net.take_passive() {
                            let _ = writer.write_all(b"150 Opening data connection\r\n");
                            let mut buf = [0u8; 64 * 1024];
                            loop {
                                match data.read(&mut buf) {
                                    Ok(0) => break,
                                    Ok(n) => {
                                        if file.write_all(&buf[..n]).is_err() {
                                            break;
                                        }
                                    }
                                    Err(_) => break,
                                }
                            }
                            drop(file);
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
                let _ = writer.write_all(
                    b"211-Features:\r\n PASV\r\n EPSV\r\n SIZE\r\n MDTM\r\n UTF8\r\n211 End\r\n",
                );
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
                username: String::new(),
                password: String::new(),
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
                username: String::new(),
                password: String::new(),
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
}
