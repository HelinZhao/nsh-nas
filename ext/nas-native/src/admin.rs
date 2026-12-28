//! 远程管理 HTTP 服务：暴露 `/api/*` 供另一台机器的浏览器或客户端管理本机 NAS 配置。
//!
//! 复用 `http.rs` 的 HTTP/1.1 原语与 `webdav.rs` 的 accept 循环（含 keep-alive 强制断开），
//! 通过 `Basic Auth` 复用现有 FTP/WebDAV 账号密码；所有操作直接调用 `ServiceManager`，
//! 与本地 native API 共用同一套实现，保证本机与远程行为一致。
//!
//! 注意：管理接口不放行匿名访问。若未设置用户名/密码，一律 401，
//! 避免局域网内任意设备改写配置。

use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use serde_json::{Value, json};

use crate::ftp::LogFn;
use crate::http::{Response, basic_auth_ok, connect_close, read_request, send_response};
use crate::webdav::{self, TcpDavNet, WebDavServer};

/// 管理服务配置。
#[derive(Debug, Clone)]
pub struct AdminOptions {
    pub port: u16,
    pub username: String,
    pub password: String,
    /// nsh web 静态包目录；存在时由 `GET /` 与静态路径提供远程管理界面。
    pub web_dir: PathBuf,
}

/// 管理服务的启停句柄（复用 WebDavServer 的 stop/join 语义）。
pub type AdminServer = WebDavServer;

/// 启动物理网管理服务（监听 0.0.0.0:port）。
pub fn start(opts: AdminOptions, on_log: Arc<LogFn>) -> Result<AdminServer, String> {
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), opts.port);
    let listener = TcpListener::bind(addr)
        .map_err(|e| format!("无法绑定管理端口 {}: {e}", opts.port))?;
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("设置管理监听非阻塞失败: {e}"))?;
    let stop = Arc::new(AtomicBool::new(false));
    let net = TcpDavNet::new(listener);
    let log = on_log;
    let thread = webdav::spawn_loop(
        net,
        Arc::new(move |stream, l| serve_connection(stream, &opts, l)),
        log,
        stop.clone(),
    );
    Ok(WebDavServer::from_parts(stop, thread))
}

fn serve_connection<S: webdav::DavStream>(stream: S, opts: &AdminOptions, log: &LogFn) {
    let mut reader = std::io::BufReader::new(stream);
    loop {
        let Some(req) = read_request(&mut reader) else {
            break;
        };
        // 所有 /api/* 强制要求凭据，禁止匿名访问；静态界面资源免认证（仅 UI 壳，不含数据）。
        let is_api = req.target.starts_with("/api/");
        if is_api {
            let authed =
                !(opts.username.is_empty() && opts.password.is_empty())
                    && basic_auth_ok(&opts.username, &opts.password, &req.headers);
            if !authed {
                let resp = Response::unauthorized();
                if send_response(reader.get_mut(), resp, false).is_err() {
                    break;
                }
                continue;
            }
        }
        let close = connect_close(&req.headers, &req.version);
        let resp = dispatch(&req.method, &req.target, &req.body, opts, log);
        if send_response(reader.get_mut(), resp, close).is_err() || close {
            break;
        }
    }
}

fn json_resp(status: u16, reason: &'static str, value: Value) -> Response {
    Response::json(status, reason, &value)
}

fn dispatch(method: &str, target: &str, body: &[u8], opts: &AdminOptions, log: &LogFn) -> Response {
    let path = target.split('?').next().unwrap_or(target);
    match (method, path) {
        ("GET", "/api/health") => json_resp(200, "OK", json!({ "ok": true, "service": "NSH NAS" })),
        ("GET", "/api/state") => json_resp(200, "OK", state_snapshot()),
        ("POST", "/api/call") => handle_call(body, log),
        ("GET", _) => serve_static(path, &opts.web_dir),
        _ => json_resp(404, "Not Found", json!({ "ok": false, "error": "Not found" })),
    }
}

/// 提供 nsh web 打包的静态文件；目录不存在时给出内置提示页。
/// 严格限制在 web_dir 内，防止路径穿越。
fn serve_static(target: &str, web_dir: &Path) -> Response {
    let rel = target.trim_start_matches('/');
    let rel = if rel.is_empty() { "index.html" } else { rel };
    let mime = mime_for(rel);
    let fallback = || {
        Response::new(200, "OK")
            .with_header("Content-Type", "text/html; charset=utf-8")
            .with_body(
                "<html><head><meta charset=\"utf-8\"><title>NSH NAS Admin</title></head>\
<body><h1>NSH NAS 远程管理</h1><p>管理 API 已就绪：GET /api/state、POST /api/call</p>\
<p>将 nsh web 打包产物放入管理服务的 web 目录后，即可在此直接使用完整管理界面。</p></body></html>"
                    .as_bytes()
                    .to_vec(),
            )
    };
    // 只允许普通相对路径分量，拒绝 `..` 与绝对路径。
    if Path::new(rel).components().any(|c| !matches!(c, Component::Normal(_))) {
        return json_resp(400, "Bad Request", json!({ "ok": false, "error": "Invalid path" }));
    }
    let full = web_dir.join(rel);
    let Ok(bytes) = fs::read(&full) else {
        return if rel == "index.html" { fallback() } else { json_resp(404, "Not Found", json!({ "ok": false, "error": "Not found" })) };
    };
    // 内容寻址资源可长缓存；index.html 不缓存，保证更新即时生效。
    let cache = if rel == "index.html" {
        "no-cache"
    } else {
        "public, max-age=31536000, immutable"
    };
    Response::new(200, "OK")
        .with_header("Content-Type", mime)
        .with_header("Cache-Control", cache)
        .with_body(bytes)
}

fn mime_for(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("").to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "wasm" => "application/wasm",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// 一次性返回界面初始化所需的全部只读状态。
fn state_snapshot() -> Value {
    let mgr = crate::manager();
    json!({
        "config": config_json(),
        "primaryIp": mgr.primary_ip(),
        "interfaces": interfaces_json(),
        "ztStatus": zt_status_json(),
        "smbStatus": smb_status_json(),
        "ftpsInfo": ftps_info_json(),
        "androidStorageStatus": android_storage_status_json(),
        "events": events_json(),
    })
}

fn config_json() -> Value {
    let c = crate::manager().config();
    json!({
        "instanceName": c.instance_name,
        "ftpPort": c.ftp_port,
        "shareDir": c.share_dir,
        "shareDirs": c.effective_dirs(),
        "ftpEnabled": c.ftp_enabled,
        "mdnsEnabled": c.mdns_enabled,
        "username": c.username,
        // 不通过管理 API 回传明文密码；远程界面无需显示真实密码。
        "password": "",
        "ztNetworkId": c.zt_network_id,
        "smbEnabled": c.smb_enabled,
        "backgroundMode": c.background_mode,
        "ftpsEnabled": c.ftps_enabled,
        "smbTempAccount": c.smb_temp_account,
        "smbPort": c.smb_port,
        "webdavEnabled": c.webdav_enabled,
        "webdavPort": c.webdav_port,
        "adminEnabled": c.admin_enabled,
        "adminPort": c.admin_port,
    })
}

fn interfaces_json() -> Value {
    Value::Array(
        crate::manager()
            .interfaces()
            .into_iter()
            .map(|i| json!({ "name": i.name, "ip": i.ip }))
            .collect(),
    )
}

fn zt_status_json() -> Value {
    let (online, node_id, network_id, virtual_ip) = crate::manager().zt_status();
    json!({
        "online": online,
        "nodeId": node_id,
        "networkId": network_id,
        "virtualIp": virtual_ip,
    })
}

fn smb_status_json() -> Value {
    #[cfg(target_os = "android")]
    {
        let (running, shares) = crate::manager().smb_userspace_status();
        return json!({
            "admin": false,
            "serviceRunning": running,
            "shares": shares,
            "tempAccountEnabled": false,
            "tempAccountActive": false,
            "tempAccountUsername": "",
            "tempAccountPassword": "",
            "userspace": true,
        });
    }
    #[cfg(not(target_os = "android"))]
    {
    let cfg = crate::manager().config();
    let creds = crate::smb_account::active();
    json!({
        "admin": crate::smb::is_admin(),
        "serviceRunning": crate::smb::service_running(),
        "shares": crate::smb::our_shares().unwrap_or_default(),
        "tempAccountEnabled": cfg.smb_temp_account,
        "tempAccountActive": creds.is_some(),
        "tempAccountUsername": creds.as_ref().map(|c| c.username.clone()).unwrap_or_default(),
        "tempAccountPassword": creds.as_ref().map(|c| c.password.clone()).unwrap_or_default(),
        "userspace": false,
    })
    }
}

fn ftps_info_json() -> Value {
    let info = crate::ftps::summary(&crate::manager().config());
    json!({
        "enabled": info.enabled,
        "fingerprint": info.fingerprint,
        "certPath": info.cert_path,
    })
}

fn android_storage_status_json() -> Value {
    let s = crate::android_storage::status();
    json!({
        "supported": s.supported,
        "granted": s.granted,
        "root": s.root,
        "detail": s.detail,
        "volumes": s.volumes.into_iter().map(|v| json!({
            "path": v.path, "label": v.label, "removable": v.removable
        })).collect::<Vec<_>>(),
    })
}

fn events_json() -> Value {
    let events = crate::manager().poll_events().into_iter().map(|e| {
        let (kind, text, detail, on, is_self) = match e {
            crate::service::AppEvent::Log(t) => ("log", t, String::new(), false, false),
            crate::service::AppEvent::FtpState(on) => ("ftp", String::new(), String::new(), on, false),
            crate::service::AppEvent::WebDavState(on) => ("webdav", String::new(), String::new(), on, false),
            crate::service::AppEvent::MdnsState(on) => ("mdns", String::new(), String::new(), on, false),
            crate::service::AppEvent::ZtState(on) => ("zt", String::new(), String::new(), on, false),
            crate::service::AppEvent::Device(d) => {
                let detail = d.addresses.first().cloned().map(|ip| format!("{ip}:{}", d.port)).unwrap_or_default();
                let is_self = crate::is_self_device(&d.addresses);
                ("device", d.name, detail, true, is_self)
            }
            crate::service::AppEvent::DeviceLost(name) => ("lost", name, String::new(), false, false),
            crate::service::AppEvent::Error(t) => ("error", t, String::new(), false, false),
        };
        json!({ "kind": kind, "text": text, "detail": detail, "on": on, "isSelf": is_self })
    }).collect::<Vec<_>>();
    Value::Array(events)
}

fn arg_bool(args: &[Value], idx: usize) -> Result<bool, String> {
    args.get(idx)
        .and_then(Value::as_bool)
        .ok_or_else(|| format!("参数 {idx} 应为布尔值"))
}

fn arg_str(args: &[Value], idx: usize) -> Result<String, String> {
    args.get(idx)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("参数 {idx} 应为字符串"))
}

fn arg_u16(args: &[Value], idx: usize) -> Result<u16, String> {
    args.get(idx)
        .and_then(Value::as_u64)
        .and_then(|v| u16::try_from(v).ok())
        .ok_or_else(|| format!("参数 {idx} 应为 1-65535 的整数"))
}

/// 执行 `/api/call` 请求：body 为 `{"method": "setFtp", "args": [true]}`。
fn handle_call(body: &[u8], log: &LogFn) -> Response {
    let req: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(e) => return json_resp(400, "Bad Request", json!({ "ok": false, "error": format!("请求 JSON 无效: {e}") })),
    };
    let Some(method) = req.get("method").and_then(Value::as_str) else {
        return json_resp(400, "Bad Request", json!({ "ok": false, "error": "缺少 method" }));
    };
    let args: &[Value] = req.get("args").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    let mgr = crate::manager();

    let result: Result<Value, String> = (|| match method {
        // 只读
        "config" => Ok(config_json()),
        "primaryIp" => Ok(json!(mgr.primary_ip())),
        "interfaces" => Ok(interfaces_json()),
        "ztStatus" => Ok(zt_status_json()),
        "smbStatus" => Ok(smb_status_json()),
        "ftpsInfo" => Ok(ftps_info_json()),
        "androidStorageStatus" => Ok(android_storage_status_json()),
        "pollEvents" => Ok(events_json()),
        "listAndroidDirectories" => {
            let path = arg_str(args, 0)?;
            let d = crate::android_storage::list_directories(&path)?;
            Ok(json!({
                "path": d.path,
                "parent": d.parent,
                "entries": d.entries.into_iter().map(|e| json!({ "name": e.name, "path": e.path })).collect::<Vec<_>>(),
            }))
        }
        // 写操作：全部委托给 ServiceManager，与本地 native API 同源
        "restore" => mgr.apply_config(&mgr.config()).map(|_| json!(null)),
        "setFtp" => mgr.set_ftp(arg_bool(args, 0)?).map(|_| json!(null)),
        "setMdns" => mgr.set_mdns(arg_bool(args, 0)?).map(|_| json!(null)),
        "setBackgroundMode" => mgr.set_background_mode(arg_bool(args, 0)?).map(|_| json!(null)),
        "setFtps" => mgr.set_ftps(arg_bool(args, 0)?).map(|_| json!(null)),
        "setWebdav" => mgr.set_webdav(arg_bool(args, 0)?).map(|_| json!(null)),
        "setWebdavPort" => mgr.set_webdav_port(arg_u16(args, 0)?).map(|_| json!(null)),
        "setSmb" => mgr.set_smb(arg_bool(args, 0)?).map(|_| json!(null)),
        "setSmbPort" => mgr.set_smb_port(arg_u16(args, 0)?).map(|_| json!(null)),
        "setSmbTempAccount" => mgr.set_smb_temp_account(arg_bool(args, 0)?).map(|_| json!(null)),
        "setPassword" => mgr.set_password(arg_str(args, 0)?, arg_str(args, 1)?).map(|_| json!(null)),
        "setZtNetwork" => mgr.set_zt_network(arg_str(args, 0)?).map(|_| json!(null)),
        "addShareDir" => mgr.add_share_dir(arg_str(args, 0)?).map(|_| json!(null)),
        "removeShareDir" => mgr.remove_share_dir(arg_str(args, 0)?).map(|_| json!(null)),
        "refreshDiscovery" => mgr.refresh_discovery().map(|_| json!(null)),
        // 仅本机可用的能力：不通过远程接口暴露
        "pickFolder" | "openFolder" | "openAndroidStorageSettings" | "elevateAndEnableSmb"
        | "cleanupSmbAccountOnQuit" => Err("该方法仅限本机调用，不支持远程管理".to_owned()),
        _ => Err(format!("未知方法: {method}")),
    })();

    match result {
        Ok(value) => json_resp(200, "OK", json!({ "ok": true, "result": value })),
        Err(e) => {
            log(&format!("管理 API {method} 失败: {e}"));
            json_resp(200, "OK", json!({ "ok": false, "error": e }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn arg_helpers_validate_types() {
        let args = vec![json!(true), json!("abc"), json!(8080)];
        assert_eq!(arg_bool(&args, 0), Ok(true));
        assert_eq!(arg_str(&args, 1), Ok("abc".to_owned()));
        assert_eq!(arg_u16(&args, 2), Ok(8080));
        assert!(arg_bool(&args, 1).is_err());
        assert!(arg_u16(&args, 0).is_err());
        assert!(arg_str(&args, 9).is_err());
    }

    #[test]
    fn health_and_unknown_route() {
        let opts = AdminOptions {
            port: 0,
            username: "u".into(),
            password: "p".into(),
            web_dir: PathBuf::new(),
        };
        let resp = dispatch("GET", "/api/health", &[], &opts, &|_| {});
        assert_eq!(resp.status, 200);
        assert!(String::from_utf8_lossy(&resp.body).contains("\"ok\":true"));
        let resp = dispatch("GET", "/api/none", &[], &opts, &|_| {});
        assert_eq!(resp.status, 404);
    }

    #[test]
    fn call_validates_method_and_args() {
        let opts = AdminOptions {
            port: 0,
            username: "u".into(),
            password: "p".into(),
            web_dir: PathBuf::new(),
        };
        let resp = dispatch("POST", "/api/call", b"{}", &opts, &|_| {});
        assert!(String::from_utf8_lossy(&resp.body).contains("缺少 method"));

        let resp = dispatch(
            "POST",
            "/api/call",
            br#"{"method":"setFtp","args":["not-bool"]}"#,
            &opts,
            &|_| {},
        );
        assert!(String::from_utf8_lossy(&resp.body).contains("应为布尔值"));

        let resp = dispatch(
            "POST",
            "/api/call",
            br#"{"method":"openFolder","args":["C:\\"]}"#,
            &opts,
            &|_| {},
        );
        assert!(String::from_utf8_lossy(&resp.body).contains("仅限本机调用"));
    }

    #[test]
    fn admin_requires_credentials_even_when_ftp_is_anonymous() {
        // 管理接口不允许匿名；即使 FTP 凭据为空，也必须提供非空 Basic Auth。
        let opts = AdminOptions {
            port: 0,
            username: String::new(),
            password: String::new(),
            web_dir: PathBuf::new(),
        };
        let mut headers = HashMap::new();
        let authed =
            !(opts.username.is_empty() && opts.password.is_empty())
                && basic_auth_ok(&opts.username, &opts.password, &headers);
        assert!(!authed);
        headers.insert("authorization".into(), "Basic Og==".into());
        let authed =
            !(opts.username.is_empty() && opts.password.is_empty())
                && basic_auth_ok(&opts.username, &opts.password, &headers);
        assert!(!authed);
    }

    #[test]
    fn static_files_are_served_and_traversal_is_blocked() {
        let dir = std::env::temp_dir().join(format!("nsh-admin-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        fs::write(dir.join("index.html"), b"<h1>UI</h1>").unwrap();
        fs::write(dir.join("bundle.js"), b"console.log(1)").unwrap();

        let resp = serve_static("/", &dir);
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, b"<h1>UI</h1>");
        assert!(String::from_utf8_lossy(resp.headers.iter().find(|(k, _)| k == "Content-Type").unwrap().1.as_bytes()).contains("text/html"));

        let resp = serve_static("/bundle.js", &dir);
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, b"console.log(1)");

        let resp = serve_static("/../config.json", &dir);
        assert_eq!(resp.status, 400);

        let resp = serve_static("/missing.js", &dir);
        assert_eq!(resp.status, 404);

        let _ = fs::remove_dir_all(&dir);
    }
}
