//! 轻量 WebDAV (RFC 4918) 服务端，基于 HTTP/1.1 与同步 socket。
//!
//! 复用 FTP 的虚拟路径映射（多分享目录按文件夹名作为顶层 alias）、`ftps` 的
//! rustls 证书与认证凭据；通过 `DavNet` trait 抽象底层网络，使物理网
//! (`TcpListener`) 与 ZeroTier 虚拟网 (`zts_bsd_*`) 共用同一套 WebDAV 会话逻辑。
//! 运行在独立线程中，不占用 NSH 引擎线程。

use std::collections::HashMap;
use std::fs::{self, File, Metadata};
use std::io::{self, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rustls::{ServerConfig, ServerConnection, StreamOwned};

use crate::ftp::{LogFn, normalize_virtual};
use crate::http::{basic_auth_ok, connect_close, read_request, send_response, Response};

/// WebDAV 服务配置。
#[derive(Debug, Clone)]
pub struct WebDavOptions {
    pub port: u16,
    pub share_dirs: Vec<PathBuf>,
    /// 只读分享目录（真实路径）；其下所有写方法被拒绝。
    pub readonly_dirs: Vec<PathBuf>,
    pub username: String,
    pub password: String,
    /// 可选 TLS 配置（Some 时强制 HTTPS，认证凭据与 FTPS 共用）。
    pub tls: Option<Arc<ServerConfig>>,
}

impl WebDavOptions {
    /// 某个 alias（虚拟顶层目录名）对应的真实路径。
    pub(crate) fn root_for_alias(&self, alias: &str) -> Option<&PathBuf> {
        self.share_dirs.iter().find(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy() == alias)
                .unwrap_or(false)
        })
    }

    /// 真实路径是否位于只读分享目录内（含子目录）。
    pub(crate) fn is_readonly(&self, real: &Path) -> bool {
        crate::config::is_readonly_path(&self.readonly_dirs, real)
    }
}

/// 把虚拟路径（如 `/Photos/sub/a.txt`）解析为真实路径，强制锁定在对应分享目录内。
pub(crate) fn resolve_virtual(opts: &WebDavOptions, arg: &str) -> Option<PathBuf> {
    let decoded = percent_decode(arg.split('?').next().unwrap_or(arg));
    let vpath = normalize_virtual(Path::new(&decoded));
    let mut comps = vpath.components().filter_map(|c| match c {
        Component::Normal(s) => Some(s.to_os_string()),
        _ => None,
    });
    let alias = comps.next()?;
    let root = opts.root_for_alias(&alias.to_string_lossy())?.clone();
    let mut result = root.clone();
    for c in comps {
        result.push(c);
    }
    if result.starts_with(&root) {
        Some(result)
    } else {
        Some(root)
    }
}

/// 真实路径 → WebDAV href（URL 编码的虚拟路径）；目录以 `/` 结尾。
fn real_to_href(opts: &WebDavOptions, real: &Path, is_dir: bool) -> String {
    for root in &opts.share_dirs {
        if let Some(alias) = root.file_name().map(|n| n.to_string_lossy().into_owned()) {
            if real == root {
                return format!("/{}/", percent_encode(&alias));
            }
            if let Ok(rel) = real.strip_prefix(root) {
                let mut out = format!("/{}", percent_encode(&alias));
                for comp in rel.components() {
                    if let Component::Normal(s) = comp {
                        out.push('/');
                        out.push_str(&percent_encode(&s.to_string_lossy()));
                    }
                }
                if is_dir {
                    out.push('/');
                }
                return out;
            }
        }
    }
    format!("/{}{}", percent_encode(&real.to_string_lossy()), if is_dir { "/" } else { "" })
}

/// WebDAV 会话所依赖的字节流能力。
pub(crate) trait DavStream: Read + Write + Send + 'static {}

impl<S: Read + Write + Send + 'static> DavStream for S {}

/// 强制关闭某条已建立连接的句柄，用于服务停止时断开 keep-alive 连接。
pub(crate) type CloseFn = Box<dyn Fn() + Send + Sync>;

/// 网络的 accept 抽象：物理网用 `TcpListener`，虚拟网用 `zts_bsd_*` fd。
pub(crate) trait DavNet: Send + 'static {
    type Stream: DavStream;
    /// 返回 `(连接, 强制关闭句柄)`；`None` 表示无新连接或已到停止条件。
    fn accept_stream(&mut self, stop: &AtomicBool) -> Option<(Self::Stream, CloseFn)>;
}

/// 物理网卡的 HTTP 监听实现（WebDAV 与远程管理 API 共用）。
pub(crate) struct TcpDavNet {
    listener: TcpListener,
}

impl TcpDavNet {
    pub(crate) fn new(listener: TcpListener) -> Self {
        Self { listener }
    }
}

impl DavNet for TcpDavNet {
    type Stream = TcpStream;
    fn accept_stream(&mut self, stop: &AtomicBool) -> Option<(TcpStream, CloseFn)> {
        if stop.load(Ordering::SeqCst) {
            return None;
        }
        match self.listener.accept() {
            Ok((stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_nodelay(true);
                // 克隆一份共享底层 socket 的句柄，stop 时 shutdown 它会唤醒
                // session 线程阻塞中的 read_line，使其退出并关闭 keep-alive 连接。
                let closer_stream = stream.try_clone().ok();
                let closer: CloseFn = Box::new(move || {
                    if let Some(s) = &closer_stream {
                        let _ = s.shutdown(std::net::Shutdown::Both);
                    }
                });
                Some((stream, closer))
            }
            Err(_) => {
                std::thread::sleep(Duration::from_millis(100));
                None
            }
        }
    }
}

/// WebDAV 服务句柄，用于停止服务。
pub struct WebDavServer {
    stop: Arc<AtomicBool>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl WebDavServer {
    /// 供其他 HTTP 服务（如远程管理 API）复用同一启停句柄。
    pub(crate) fn from_parts(
        stop: Arc<AtomicBool>,
        thread: std::thread::JoinHandle<()>,
    ) -> Self {
        Self {
            stop,
            thread: Mutex::new(Some(thread)),
        }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.thread.lock().unwrap().take() {
            let _ = handle.join();
        }
    }
}

/// 启动物理网 WebDAV 服务（监听 0.0.0.0:port）。
pub fn start(opts: WebDavOptions, on_log: Arc<LogFn>) -> Result<WebDavServer, String> {
    for dir in &opts.share_dirs {
        fs::create_dir_all(dir)
            .map_err(|e| format!("无法创建分享目录 {}: {e}", dir.display()))?;
    }
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), opts.port);
    let listener = TcpListener::bind(addr)
        .map_err(|e| format!("无法绑定 WebDAV 端口 {}: {e}", opts.port))?;
    listener.set_nonblocking(true)
        .map_err(|e| format!("设置 WebDAV 监听非阻塞失败: {e}"))?;
    let stop = Arc::new(AtomicBool::new(false));
    let net = TcpDavNet::new(listener);
    let log = on_log;
    let thread = spawn_loop(
        net,
        Arc::new(move |stream, l| serve_connection(stream, &opts, l)),
        log,
        stop.clone(),
    );
    Ok(WebDavServer {
        stop,
        thread: Mutex::new(Some(thread)),
    })
}

/// 为任意 `DavNet` 启动 HTTP 监听循环（物理网与虚拟网共用）。
///
/// `handler` 决定每条连接的协议行为：WebDAV 会话或远程管理 API 均复用此
/// accept 循环与 keep-alive 强制断开机制。
pub(crate) fn spawn_loop<N: DavNet>(
    mut net: N,
    handler: Arc<dyn Fn(N::Stream, &LogFn) + Send + Sync>,
    log: Arc<LogFn>,
    stop: Arc<AtomicBool>,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("nsh-http-listen".to_owned())
        .spawn(move || {
            // 追踪所有活跃连接的强制关闭句柄。服务停止时逐一 shutdown，
            // 否则浏览器复用的 keep-alive 连接仍会被旧 session 线程响应。
            let closers: Arc<Mutex<Vec<(u64, CloseFn)>>> = Arc::new(Mutex::new(Vec::new()));
            let mut next_id: u64 = 1;
            while !stop.load(Ordering::SeqCst) {
                let Some((stream, closer)) = net.accept_stream(&stop) else {
                    continue;
                };
                let id = next_id;
                next_id += 1;
                closers.lock().unwrap().push((id, closer));
                let h = handler.clone();
                let l = log.clone();
                let c = closers.clone();
                std::thread::Builder::new()
                    .name("nsh-http-session".to_owned())
                    .spawn(move || {
                        h(stream, l.as_ref());
                        // 连接自然结束时移除对应关闭句柄，避免长期运行列表无限增长。
                        c.lock().unwrap().retain(|(k, _)| *k != id);
                    })
                    .ok();
            }
            // 停止监听后，强制断开所有仍存活的 keep-alive 连接。
            for (_, closer) in closers.lock().unwrap().drain(..) {
                closer();
            }
        })
        .expect("启动 HTTP 监听线程失败")
}

/// TLS 包装后的流：握手完成后按普通 Read/Write 使用。
enum MaybeTls<S: Read + Write> {
    Plain(S),
    Tls(StreamOwned<ServerConnection, S>),
}

impl<S: Read + Write> Read for MaybeTls<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Plain(s) => s.read(buf),
            Self::Tls(t) => t.read(buf),
        }
    }
}

impl<S: Read + Write> Write for MaybeTls<S> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Plain(s) => s.write(buf),
            Self::Tls(t) => t.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Plain(s) => s.flush(),
            Self::Tls(t) => t.flush(),
        }
    }
}

fn upgrade_tls<S: Read + Write>(
    stream: S,
    config: Arc<ServerConfig>,
) -> io::Result<MaybeTls<S>> {
    let conn = ServerConnection::new(config)
        .map_err(|e| io::Error::other(format!("创建 TLS 连接失败: {e}")))?;
    let mut tls = StreamOwned::new(conn, stream);
    while tls.conn.is_handshaking() {
        tls.conn.complete_io(&mut tls.sock)?;
    }
    Ok(MaybeTls::Tls(tls))
}

/// 处理单个 WebDAV 连接（支持 HTTP/1.1 keep-alive 多请求）。
pub(crate) fn serve_connection<S: DavStream>(stream: S, opts: &WebDavOptions, log: &LogFn) {
    let stream = match &opts.tls {
        Some(config) => match upgrade_tls(stream, config.clone()) {
            Ok(s) => s,
            Err(e) => {
                log(&format!("WebDAV TLS 握手失败: {e}"));
                return;
            }
        },
        None => MaybeTls::Plain(stream),
    };

    // 复用 BufReader 逐行读请求；写响应时通过 get_mut() 拿回底层流。
    let mut reader = BufReader::new(stream);
    loop {
        let Some(req) = read_request(&mut reader) else {
            break;
        };

        if !basic_auth_ok(&opts.username, &opts.password, &req.headers) {
            let resp = Response::unauthorized();
            if send_response(reader.get_mut(), resp, false).is_err() {
                break;
            }
            continue;
        }

        let close = connect_close(&req.headers, &req.version);
        let resp = dispatch(&req.method, &req.target, &req.headers, &req.body, opts);
        if send_response(reader.get_mut(), resp, close).is_err() || close {
            break;
        }
    }
}

fn dispatch(
    method: &str,
    target: &str,
    headers: &HashMap<String, String>,
    body: &[u8],
    opts: &WebDavOptions,
) -> Response {
    match method {
        "OPTIONS" => Response::new(200, "OK")
            .with_header("DAV", "1, 2")
            .with_header(
                "Allow",
                "OPTIONS, PROPFIND, GET, HEAD, PUT, DELETE, MKCOL, COPY, MOVE, LOCK, UNLOCK, PROPPATCH",
            ),
        "PROPFIND" => handle_propfind(target, headers, opts),
        "GET" | "HEAD" => handle_get(target, method == "HEAD", headers, opts),
        "PUT" => handle_put(target, body, opts),
        "DELETE" => handle_delete(target, opts),
        "MKCOL" => handle_mkcol(target, opts),
        "COPY" | "MOVE" => handle_copy_move(method, target, headers, opts),
        "LOCK" => match resolve_virtual(opts, target) {
            Some(real) if opts.is_readonly(&real) => {
                Response::text(403, "Forbidden", "Read-only share")
            }
            _ => handle_lock(target),
        },
        "UNLOCK" => Response::new(204, "No Content"),
        "PROPPATCH" => match resolve_virtual(opts, target) {
            Some(real) if opts.is_readonly(&real) => {
                Response::text(403, "Forbidden", "Read-only share")
            }
            _ => handle_proppatch(body),
        },
        _ => Response::text(405, "Method Not Allowed", "Method not allowed"),
    }
}

fn handle_propfind(target: &str, headers: &HashMap<String, String>, opts: &WebDavOptions) -> Response {
    let depth = headers.get("depth").map(|s| s.trim()).unwrap_or("1");
    let depth = match depth {
        "0" => 0usize,
        "1" => 1,
        _ => 8, // infinity：限制最大递归深度，避免误用导致目录树爆炸
    };

    let mut entries: Vec<(String, String, bool, Option<Metadata>)> = Vec::new();
    if target == "/" {
        entries.push(("/".to_owned(), "/".to_owned(), true, None));
        if depth >= 1 {
            for root in &opts.share_dirs {
                if let Ok(meta) = fs::metadata(root) {
                    let name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let href = format!("/{}/", percent_encode(&name));
                    entries.push((href, name, true, Some(meta)));
                }
            }
        }
    } else {
        let Some(real) = resolve_virtual(opts, target) else {
            return Response::text(404, "Not Found", "Not found");
        };
        let Ok(meta) = fs::metadata(&real) else {
            return Response::text(404, "Not Found", "Not found");
        };
        let name = real
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "/".to_owned());
        let href = real_to_href(opts, &real, meta.is_dir());
        entries.push((href, name, meta.is_dir(), Some(meta.clone())));
        if meta.is_dir() && depth >= 1 {
            collect_children(opts, &real, depth - 1, &mut entries);
        }
    }

    let mut xml = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<D:multistatus xmlns:D=\"DAV:\">\n");
    for (href, name, is_dir, meta) in entries {
        xml.push_str("<D:response>");
        xml.push_str(&format!("<D:href>{}</D:href>", xml_escape(&href)));
        xml.push_str("<D:propstat><D:prop>");
        xml.push_str(&format!("<D:displayname>{}</D:displayname>", xml_escape(&name)));
        if is_dir {
            xml.push_str("<D:resourcetype><D:collection/></D:resourcetype>");
        } else {
            xml.push_str("<D:resourcetype/>");
            if let Some(m) = &meta {
                xml.push_str(&format!("<D:getcontentlength>{}</D:getcontentlength>", m.len()));
                xml.push_str(&format!(
                    "<D:getcontenttype>{}</D:getcontenttype>",
                    xml_escape(content_type(&name))
                ));
            }
        }
        if let Some(m) = &meta {
            if let Ok(modified) = m.modified() {
                xml.push_str(&format!("<D:getlastmodified>{}</D:getlastmodified>", http_date(modified)));
                xml.push_str(&format!("<D:creationdate>{}</D:creationdate>", iso_date(modified)));
                let etag = format!("\"{:x}-{}\"", modified.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs(), m.len());
                xml.push_str(&format!("<D:getetag>{}</D:getetag>", xml_escape(&etag)));
            }
        }
        xml.push_str("</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat>");
        xml.push_str("</D:response>\n");
    }
    xml.push_str("</D:multistatus>\n");
    Response::new(207, "Multi-Status")
        .with_header("Content-Type", "application/xml; charset=utf-8")
        .with_body(xml.into_bytes())
}

fn collect_children(
    opts: &WebDavOptions,
    dir: &Path,
    remaining: usize,
    out: &mut Vec<(String, String, bool, Option<Metadata>)>,
) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<_> = rd.filter_map(|e| e.ok()).collect();
    children.sort_by_key(|e| e.file_name());
    for entry in children {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        let href = real_to_href(opts, &path, meta.is_dir());
        out.push((href, name, meta.is_dir(), Some(meta.clone())));
        if meta.is_dir() && remaining > 0 {
            collect_children(opts, &path, remaining - 1, out);
        }
    }
}

fn handle_get(target: &str, head_only: bool, headers: &HashMap<String, String>, opts: &WebDavOptions) -> Response {
    if target == "/" {
        // 根目录 HTML 索引：列出所有分享目录（与 PROPFIND / 一致），便于浏览器直接打开。
        let mut html = String::from(
            "<html><head><meta charset=\"utf-8\"><title>NSH NAS WebDAV</title></head><body><h1>NSH NAS WebDAV</h1><ul>\n",
        );
        for root in &opts.share_dirs {
            if let Some(alias) = root.file_name().map(|n| n.to_string_lossy().into_owned()) {
                let href = format!("/{}/", percent_encode(&alias));
                html.push_str(&format!(
                    "<li><a href=\"{}\">{}</a></li>\n",
                    xml_escape(&href),
                    xml_escape(&alias)
                ));
            }
        }
        html.push_str("</ul></body></html>\n");
        let mut resp = Response::new(200, "OK")
            .with_header("Content-Type", "text/html; charset=utf-8");
        if !head_only {
            resp.body = html.into_bytes();
        }
        return resp;
    }
    let Some(real) = resolve_virtual(opts, target) else {
        return Response::text(404, "Not Found", "Not found");
    };
    let Ok(meta) = fs::metadata(&real) else {
        return Response::text(404, "Not Found", "Not found");
    };
    if meta.is_dir() {
        // 目录 GET 返回一个简单的 HTML 索引，便于浏览器直接打开。
        let href = real_to_href(opts, &real, true);
        let mut html = format!("<html><head><meta charset=\"utf-8\"><title>{}</title></head><body><h1>{}</h1><ul>\n", xml_escape(&href), xml_escape(&href));
        if let Ok(rd) = fs::read_dir(&real) {
            let mut children: Vec<_> = rd.filter_map(|e| e.ok()).collect();
            children.sort_by_key(|e| e.file_name());
            for entry in children {
                let name = entry.file_name().to_string_lossy().into_owned();
                let child_href = real_to_href(opts, &entry.path(), entry.metadata().map(|m| m.is_dir()).unwrap_or(false));
                html.push_str(&format!("<li><a href=\"{}\">{}</a></li>\n", xml_escape(&child_href), xml_escape(&name)));
            }
        }
        html.push_str("</ul></body></html>\n");
        return Response::new(200, "OK")
            .with_header("Content-Type", "text/html; charset=utf-8")
            .with_body(html.into_bytes());
    }

    let file = match File::open(&real) {
        Ok(f) => f,
        Err(_) => return Response::text(404, "Not Found", "Not found"),
    };
    let size = meta.len();
    let name = real.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut resp = Response::new(200, "OK")
        .with_header("Content-Type", content_type(&name))
        .with_header("Accept-Ranges", "bytes");
    if let Ok(modified) = meta.modified() {
        resp = resp.with_header("Last-Modified", http_date(modified));
    }
    if let Some(range) = headers.get("range").and_then(|r| parse_range(r, size)) {
        let (start, end) = range;
        resp = resp
            .with_header("Content-Range", format!("bytes {start}-{end}/{size}"))
            .with_header("Content-Length", (end - start + 1).to_string());
        resp.status = 206;
        resp.reason = "Partial Content";
        if head_only {
            return resp;
        }
        use std::io::Seek;
        let mut file = file;
        if file.seek(io::SeekFrom::Start(start)).is_ok() {
            let mut limited = file.take(end - start + 1);
            let mut out = Vec::new();
            if limited.read_to_end(&mut out).is_ok() {
                resp.body = out;
                return resp;
            }
        }
        return Response::text(500, "Internal Server Error", "Range read failed");
    }
    if head_only {
        return resp;
    }
    resp.file = Some((file, size));
    resp
}

fn parse_range(header: &str, size: u64) -> Option<(u64, u64)> {
    let spec = header.strip_prefix("bytes=")?;
    let (s, e) = spec.split_once('-')?;
    if size == 0 {
        return None;
    }
    if s.is_empty() {
        // suffix range：bytes=-N 表示最后 N 个字节
        let suffix: u64 = e.parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = size.saturating_sub(suffix);
        return Some((start, size - 1));
    }
    let start: u64 = s.parse().ok()?;
    let end = if e.is_empty() {
        size - 1
    } else {
        e.parse::<u64>().ok()?.min(size - 1)
    };
    if start > end || start >= size {
        return None;
    }
    Some((start, end))
}

fn handle_put(target: &str, body: &[u8], opts: &WebDavOptions) -> Response {
    let Some(real) = resolve_virtual(opts, target) else {
        return Response::text(403, "Forbidden", "Forbidden");
    };
    if opts.is_readonly(&real) {
        return Response::text(403, "Forbidden", "Read-only share");
    }
    if let Some(parent) = real.parent() {
        if fs::create_dir_all(parent).is_err() {
            return Response::text(409, "Conflict", "Cannot create parent");
        }
    }
    let existed = real.exists();
    match fs::write(&real, body) {
        Ok(()) => Response::new(if existed { 204 } else { 201 }, if existed { "No Content" } else { "Created" }),
        Err(e) => Response::text(500, "Internal Server Error", &format!("Write failed: {e}")),
    }
}

fn handle_delete(target: &str, opts: &WebDavOptions) -> Response {
    let Some(real) = resolve_virtual(opts, target) else {
        return Response::text(403, "Forbidden", "Forbidden");
    };
    if opts.is_readonly(&real) {
        return Response::text(403, "Forbidden", "Read-only share");
    }
    // 不允许删除分享目录本身。
    if opts.share_dirs.iter().any(|r| r == &real) {
        return Response::text(403, "Forbidden", "Cannot delete share root");
    }
    let meta = match fs::symlink_metadata(&real) {
        Ok(m) => m,
        Err(_) => return Response::text(404, "Not Found", "Not found"),
    };
    let result = if meta.is_dir() {
        fs::remove_dir_all(&real)
    } else {
        fs::remove_file(&real)
    };
    match result {
        Ok(()) => Response::new(204, "No Content"),
        Err(e) => Response::text(500, "Internal Server Error", &format!("Delete failed: {e}")),
    }
}

fn handle_mkcol(target: &str, opts: &WebDavOptions) -> Response {
    let Some(real) = resolve_virtual(opts, target) else {
        return Response::text(403, "Forbidden", "Forbidden");
    };
    if opts.is_readonly(&real) {
        return Response::text(403, "Forbidden", "Read-only share");
    }
    if real.exists() {
        return Response::text(405, "Method Not Allowed", "Already exists");
    }
    let Some(parent) = real.parent() else {
        return Response::text(409, "Conflict", "No parent");
    };
    if !parent.is_dir() {
        return Response::text(409, "Conflict", "Parent does not exist");
    }
    match fs::create_dir(&real) {
        Ok(()) => Response::new(201, "Created"),
        Err(e) => Response::text(500, "Internal Server Error", &format!("MKCOL failed: {e}")),
    }
}

fn handle_copy_move(
    method: &str,
    target: &str,
    headers: &HashMap<String, String>,
    opts: &WebDavOptions,
) -> Response {
    let Some(dest) = headers.get("destination").and_then(|d| destination_path(d)) else {
        return Response::text(400, "Bad Request", "Missing Destination");
    };
    let overwrite = headers
        .get("overwrite")
        .map(|v| !v.eq_ignore_ascii_case("F"))
        .unwrap_or(true);
    let (Some(src), Some(dst)) = (resolve_virtual(opts, target), resolve_virtual(opts, &dest)) else {
        return Response::text(403, "Forbidden", "Forbidden");
    };
    // MOVE 会删除源，COPY/MOVE 都会写入目标；任一侧只读都必须拒绝。
    if opts.is_readonly(&src) || opts.is_readonly(&dst) {
        return Response::text(403, "Forbidden", "Read-only share");
    }
    if opts.share_dirs.iter().any(|r| r == &src) || opts.share_dirs.iter().any(|r| r == &dst) {
        return Response::text(403, "Forbidden", "Cannot move share root");
    }
    if !src.exists() {
        return Response::text(404, "Not Found", "Not found");
    }
    let dst_existed = dst.exists();
    if dst_existed {
        if !overwrite {
            return Response::text(412, "Precondition Failed", "Destination exists");
        }
        let is_dir = fs::symlink_metadata(&dst).map(|m| m.is_dir()).unwrap_or(false);
        let res = if is_dir { fs::remove_dir_all(&dst) } else { fs::remove_file(&dst) };
        if res.is_err() {
            return Response::text(500, "Internal Server Error", "Cannot overwrite destination");
        }
    }
    if let Some(parent) = dst.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let result = if method == "MOVE" {
        fs::rename(&src, &dst)
    } else {
        copy_recursive(&src, &dst)
    };
    match result {
        Ok(()) => Response::new(if dst_existed { 204 } else { 201 }, if dst_existed { "No Content" } else { "Created" }),
        Err(e) => Response::text(500, "Internal Server Error", &format!("{method} failed: {e}")),
    }
}

fn handle_lock(target: &str) -> Response {
    let token = format!("opaquelocktoken:{:x}", SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos());
    let path = percent_encode(target);
    let xml = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<D:prop xmlns:D=\"DAV:\"><D:lockdiscovery><D:activelock>\
<D:locktype><D:write/></D:locktype><D:lockscope><D:exclusive/></D:lockscope>\
<D:depth>0</D:depth><D:owner>NSH NAS</D:owner>\
<D:locktoken><D:href>{token}</D:href></D:locktoken>\
<D:lockroot><D:href>{}</D:href></D:lockroot>\
</D:activelock></D:lockdiscovery></D:prop>",
        xml_escape(&path)
    );
    Response::new(200, "OK")
        .with_header("Content-Type", "application/xml; charset=utf-8")
        .with_header("Lock-Token", format!("<{token}>"))
        .with_body(xml.into_bytes())
}

fn handle_proppatch(body: &[u8]) -> Response {
    // 不持久化自定义 dead 属性，按 RFC 返回 207 并标记请求属性不可写。
    let text = String::from_utf8_lossy(body).to_string();
    let mut xml = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<D:multistatus xmlns:D=\"DAV:\">\n");
    // 尽量从请求中提取属性节点名，构造对应的 403 状态；失败则给通用响应。
    let mut props = Vec::new();
    let mut rest = text.as_str();
    while let Some(start) = rest.find('<') {
        let after = &rest[start + 1..];
        let end = after.find('>').unwrap_or(0);
        let tag = &after[..end];
        if !tag.starts_with('/') && !tag.starts_with('?') && !tag.starts_with("D:") && !tag.contains('/') {
            props.push(tag.to_owned());
        }
        rest = &after[end + 1..];
    }
    if props.is_empty() {
        xml.push_str("<D:response><D:href>/</D:href><D:status>HTTP/1.1 200 OK</D:status></D:response>");
    } else {
        for p in props {
            xml.push_str(&format!(
                "<D:response><D:href>/</D:href><D:propstat><D:prop><{}/></D:prop>\
<D:status>HTTP/1.1 403 Forbidden</D:status></D:propstat></D:response>",
                xml_escape(&p)
            ));
        }
    }
    xml.push_str("\n</D:multistatus>\n");
    Response::new(207, "Multi-Status")
        .with_header("Content-Type", "application/xml; charset=utf-8")
        .with_body(xml.into_bytes())
}

fn copy_recursive(src: &Path, dst: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(src)?;
    if meta.is_dir() {
        fs::create_dir_all(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            copy_recursive(&entry.path(), &dst.join(entry.file_name()))?;
        }
    } else {
        fs::copy(src, dst)?;
    }
    Ok(())
}

/// 从 `Destination` 头（完整 URL）中取出路径部分。
fn destination_path(dest: &str) -> Option<String> {
    let after_scheme = dest.split_once("://").map(|(_, r)| r).unwrap_or(dest);
    let slash = after_scheme.find('/')?;
    Some(after_scheme[slash..].to_owned())
}

fn content_type(name: &str) -> &'static str {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "txt" | "md" | "log" | "csv" => "text/plain; charset=utf-8",
        "json" => "application/json",
        "xml" => "application/xml",
        "css" => "text/css",
        "js" => "application/javascript",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "mp4" => "video/mp4",
        "mp3" => "audio/mpeg",
        _ => "application/octet-stream",
    }
}

/// 把 Unix 秒分解为 (年, 月, 日, 时, 分, 秒, 星期)，按 UTC 计算。
fn civil_from_days(days: i64) -> (i64, u32, u32, u32) {
    // Howard Hinnant 的 civil_from_days 算法。
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    // 1970-01-01 是星期四（4）；0=周日
    let wday = ((days + 4).rem_euclid(7)) as u32;
    (y, m as u32, d as u32, wday)
}

fn http_date(t: SystemTime) -> String {
    let secs = t.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (y, m, d, wday) = civil_from_days(days);
    const WD: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MO: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    format!(
        "{}, {:02} {} {:04} {:02}:{:02}:{:02} GMT",
        WD[wday as usize],
        d,
        MO[(m - 1) as usize],
        y,
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

fn iso_date(t: SystemTime) -> String {
    let secs = t.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (y, m, d, _) = civil_from_days(days);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        y,
        m,
        d,
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts() -> WebDavOptions {
        WebDavOptions {
            port: 0,
            share_dirs: vec![PathBuf::from("/tmp/photos"), PathBuf::from("/tmp/docs")],
            readonly_dirs: Vec::new(),
            username: String::new(),
            password: String::new(),
            tls: None,
        }
    }

    #[test]
    fn resolve_maps_alias_and_blocks_traversal() {
        let o = opts();
        assert_eq!(resolve_virtual(&o, "/photos/a/b.txt"), Some(PathBuf::from("/tmp/photos/a/b.txt")));
        assert_eq!(resolve_virtual(&o, "/photos/%E4%B8%AD%E6%96%87.txt"), Some(PathBuf::from("/tmp/photos/中文.txt")));
        // 越过虚拟根的路径 normalization 后 alias 不再属于任何分享目录，直接拒绝。
        assert_eq!(resolve_virtual(&o, "/photos/../../etc/passwd"), None);
        assert_eq!(resolve_virtual(&o, "/unknown/x"), None);
        assert_eq!(resolve_virtual(&o, "/"), None);
    }

    #[test]
    fn href_roundtrip_and_xml_escape() {
        let o = opts();
        assert_eq!(real_to_href(&o, Path::new("/tmp/photos"), true), "/photos/");
        assert_eq!(real_to_href(&o, Path::new("/tmp/photos/a b.txt"), false), "/photos/a%20b.txt");
        assert_eq!(percent_decode("/photos/%E4%B8%AD.txt"), "/photos/中.txt");
        assert_eq!(xml_escape("<a&b>"), "&lt;a&amp;b&gt;");
    }

    #[test]
    fn destination_and_range() {
        assert_eq!(destination_path("http://192.168.1.2:8080/photos/new.txt"), Some("/photos/new.txt".into()));
        assert_eq!(parse_range("bytes=0-4", 100), Some((0, 4)));
        assert_eq!(parse_range("bytes=-5", 100), Some((95, 99)));
        assert_eq!(parse_range("bytes=10-", 100), Some((10, 99)));
        assert_eq!(parse_range("bytes=200-300", 100), None);
    }

    #[test]
    fn basic_auth_checks_credentials() {
        use base64::Engine as _;
        let mut h = HashMap::new();
        assert!(!basic_auth_ok("u", "p", &h));
        h.insert("authorization".into(), format!("Basic {}", base64::engine::general_purpose::STANDARD.encode("u:p")));
        assert!(basic_auth_ok("u", "p", &h));
        h.insert("authorization".into(), format!("Basic {}", base64::engine::general_purpose::STANDARD.encode("u:wrong")));
        assert!(!basic_auth_ok("u", "p", &h));
    }

    #[test]
    fn end_to_end_http_workflow() {
        let base = std::env::temp_dir().join(format!("nsh-webdav-test-{}", std::process::id()));
        let root = base.join("share");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&root).unwrap();

        // 找一个空闲端口。
        let probe = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);

        let o = WebDavOptions {
            port,
            share_dirs: vec![root.clone()],
            readonly_dirs: Vec::new(),
            username: String::new(),
            password: String::new(),
            tls: None,
        };
        let server = start(o, Arc::new(|_| {})).unwrap();
        let addr = ("127.0.0.1", port);

        let request = |raw: &str| -> (u16, String) {
            let mut s = TcpStream::connect(addr).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            s.write_all(raw.as_bytes()).unwrap();
            s.flush().unwrap();
            let mut all = Vec::new();
            s.read_to_end(&mut all).unwrap();
            let text = String::from_utf8_lossy(&all).into_owned();
            let status = text
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            (status, text)
        };

        let (st, body) = request("OPTIONS / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
        assert_eq!(st, 200);
        assert!(body.contains("DAV: 1, 2"));
        assert!(body.contains("PROPFIND"));

        let (st, body) = request("GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
        assert_eq!(st, 200);
        assert!(body.contains("NSH NAS WebDAV"));
        assert!(body.contains("/share/"));

        let (st, body) = request("PROPFIND / HTTP/1.1\r\nHost: localhost\r\nDepth: 1\r\nConnection: close\r\n\r\n");
        assert_eq!(st, 207);
        assert!(body.contains("<D:multistatus"));
        assert!(body.contains("/share/"));

        let (st, _) = request("PUT /share/hello.txt HTTP/1.1\r\nHost: localhost\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello");
        assert_eq!(st, 201);
        assert_eq!(fs::read_to_string(root.join("hello.txt")).unwrap(), "hello");

        let (st, body) = request("GET /share/hello.txt HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
        assert_eq!(st, 200);
        assert!(body.ends_with("hello"));

        let (st, body) = request("PROPFIND /share/hello.txt HTTP/1.1\r\nHost: localhost\r\nDepth: 0\r\nConnection: close\r\n\r\n");
        assert_eq!(st, 207);
        assert!(body.contains("<D:getcontentlength>5</D:getcontentlength>"));

        let (st, _) = request("MKCOL /share/sub HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
        assert_eq!(st, 201);

        let (st, _) = request("MOVE /share/hello.txt HTTP/1.1\r\nHost: localhost\r\nDestination: http://localhost/share/sub/moved.txt\r\nConnection: close\r\n\r\n");
        assert_eq!(st, 201);
        assert!(root.join("sub/moved.txt").exists());

        let (st, body) = request("GET /share/hello.txt HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
        assert_eq!(st, 404);
        assert!(body.contains("404 Not Found"));

        let (st, _) = request("DELETE /share/sub HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
        assert_eq!(st, 204);
        assert!(!root.join("sub").exists());

        server.stop();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn write_methods_reject_readonly_share() {
        let base = std::env::temp_dir().join(format!("nsh_webdav_readonly_{}", std::process::id()));
        let root = base.join("share");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("existing.txt"), b"keep").unwrap();
        let probe = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);
        let o = WebDavOptions {
            port,
            share_dirs: vec![root.clone()],
            readonly_dirs: vec![root.clone()],
            username: String::new(),
            password: String::new(),
            tls: None,
        };
        let server = start(o, Arc::new(|_| {})).unwrap();
        let addr = ("127.0.0.1", port);
        let request = |raw: &str| -> u16 {
            let mut s = TcpStream::connect(addr).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            s.write_all(raw.as_bytes()).unwrap();
            let mut all = Vec::new();
            s.read_to_end(&mut all).unwrap();
            String::from_utf8_lossy(&all)
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|n| n.parse().ok())
                .unwrap_or(0)
        };

        // 读操作仍正常。
        assert_eq!(request("GET /share/existing.txt HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"), 200);
        // 写操作全部拒绝，且子目录同样生效。
        assert_eq!(request("PUT /share/new.txt HTTP/1.1\r\nHost: localhost\r\nContent-Length: 1\r\nConnection: close\r\n\r\nx"), 403);
        assert_eq!(request("MKCOL /share/sub HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"), 403);
        assert_eq!(request("DELETE /share/existing.txt HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"), 403);
        assert_eq!(request("MOVE /share/existing.txt HTTP/1.1\r\nHost: localhost\r\nDestination: http://localhost/share/moved.txt\r\nConnection: close\r\n\r\n"), 403);
        assert_eq!(request("LOCK /share/existing.txt HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"), 403);
        assert_eq!(fs::read_to_string(root.join("existing.txt")).unwrap(), "keep");
        assert!(!root.join("new.txt").exists());

        server.stop();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn stop_closes_keep_alive_connections() {
        let base = std::env::temp_dir().join(format!("nsh_webdav_keepalive_{}", std::process::id()));
        let root = base.join("share");
        fs::create_dir_all(&root).unwrap();
        let probe = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);

        let o = WebDavOptions {
            port,
            share_dirs: vec![root],
            readonly_dirs: Vec::new(),
            username: String::new(),
            password: String::new(),
            tls: None,
        };
        let server = start(o, Arc::new(|_| {})).unwrap();
        let addr = ("127.0.0.1", port);

        // 建立一条 keep-alive 连接（不发送 Connection: close），此时 session 线程阻塞在下一次读取。
        let mut live = TcpStream::connect(addr).unwrap();
        live.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        live.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
        live.flush().unwrap();
        // 按 Content-Length 把第一个响应（头 + body）完整读走，
        // 避免已缓冲的响应体残留到 stop 之后误判为「连接未断开」。
        let mut buf = [0u8; 4096];
        let mut got = Vec::new();
        let (header_end, content_len) = loop {
            let n = live.read(&mut buf).unwrap();
            assert!(n > 0, "读取响应时连接意外关闭，已收到: {:?}", String::from_utf8_lossy(&got));
            got.extend_from_slice(&buf[..n]);
            if let Some(pos) = got.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&got[..pos]);
                assert!(head.contains("200 OK"), "期望 200 OK，实际: {head}");
                let len = head
                    .lines()
                    .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0)))
                    .unwrap_or(0);
                break (pos + 4, len);
            }
        };
        while got.len() < header_end + content_len {
            let n = live.read(&mut buf).unwrap();
            assert!(n > 0, "读取响应体时连接意外关闭");
            got.extend_from_slice(&buf[..n]);
        }

        // 停止服务：应主动断开仍存活的 keep-alive 连接。
        server.stop();

        let second = live.read(&mut buf);
        assert!(matches!(second, Ok(0) | Err(_)), "停止后旧 keep-alive 连接应断开: {second:?}");
        assert!(TcpStream::connect(addr).is_err(), "停止后应无法再建立新连接");

        let _ = fs::remove_dir_all(&base);
    }
}
