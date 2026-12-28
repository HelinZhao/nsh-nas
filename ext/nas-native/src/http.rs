//! 通用 HTTP/1.1 原语：请求解析、响应构建、Basic Auth 与 keep-alive 判定。
//!
//! 由 WebDAV 与远程管理 API 共用；传输层（物理网 / ZeroTier 虚拟网）由
//! `DavNet` trait 抽象，见 `webdav.rs`。

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Write};

use base64::Engine as _;

/// 解析后的 HTTP 请求。
pub(crate) struct HttpRequest {
    pub method: String,
    pub target: String,
    pub version: String,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

/// 从带缓冲的流中读取一条完整 HTTP 请求（含 headers 与 Content-Length 指定的 body）。
/// 返回 `None` 表示连接结束、读取出错或请求体超限。
pub(crate) fn read_request<S: Read>(reader: &mut BufReader<S>) -> Option<HttpRequest> {
    // 跳过空行，直到读到请求行或 EOF。
    let req_line = loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => return None,
            Ok(_) => {}
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if !line.is_empty() {
            break line.to_owned();
        }
    };
    let mut parts = req_line.splitn(3, ' ');
    let method = parts.next().unwrap_or("").to_ascii_uppercase();
    let target = parts.next().unwrap_or("/").to_owned();
    let version = parts.next().unwrap_or("HTTP/1.1").to_owned();

    let mut headers = HashMap::new();
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Err(_) => return None,
            Ok(_) => {}
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }

    let content_length: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut body = Vec::new();
    if content_length > 0 && content_length <= 256 * 1024 * 1024 {
        let mut limited = reader.by_ref().take(content_length as u64);
        if limited.read_to_end(&mut body).is_err() {
            return None;
        }
    } else if content_length > 256 * 1024 * 1024 {
        return None;
    }

    Some(HttpRequest {
        method,
        target,
        version,
        headers,
        body,
    })
}

/// 是否应在本次响应后关闭连接（HTTP/1.0 或显式 Connection: close）。
pub(crate) fn connect_close(headers: &HashMap<String, String>, version: &str) -> bool {
    headers
        .get("connection")
        .map(|v| v.eq_ignore_ascii_case("close"))
        .unwrap_or(false)
        || !version.starts_with("HTTP/1.")
}

/// 一条 HTTP 响应。
pub(crate) struct Response {
    pub status: u16,
    pub reason: &'static str,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub file: Option<(File, u64)>,
}

impl Response {
    pub fn new(status: u16, reason: &'static str) -> Self {
        Self {
            status,
            reason,
            headers: Vec::new(),
            body: Vec::new(),
            file: None,
        }
    }
    pub fn with_header(mut self, k: &str, v: impl Into<String>) -> Self {
        self.headers.push((k.to_owned(), v.into()));
        self
    }
    pub fn with_body(mut self, body: Vec<u8>) -> Self {
        self.body = body;
        self
    }
    pub fn unauthorized() -> Self {
        Self::new(401, "Unauthorized")
            .with_header("WWW-Authenticate", "Basic realm=\"NSH NAS\"")
            .with_body(b"Authentication required".to_vec())
    }
    pub fn text(status: u16, reason: &'static str, msg: &str) -> Self {
        Self::new(status, reason)
            .with_header("Content-Type", "text/plain; charset=utf-8")
            .with_body(msg.as_bytes().to_vec())
    }
    pub fn json(status: u16, reason: &'static str, value: &serde_json::Value) -> Self {
        let text = value.to_string();
        Self::new(status, reason)
            .with_header("Content-Type", "application/json; charset=utf-8")
            .with_body(text.into_bytes())
    }
}

/// 写出响应；若响应未自带 Content-Length 则按 body / file 长度补齐。
pub(crate) fn send_response<S: Write>(stream: &mut S, resp: Response, close: bool) -> io::Result<()> {
    let len = resp.file.as_ref().map(|(_, n)| *n).unwrap_or(resp.body.len() as u64);
    write!(stream, "HTTP/1.1 {} {}\r\n", resp.status, resp.reason)?;
    let has_len = resp.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-length"));
    for (k, v) in &resp.headers {
        write!(stream, "{k}: {v}\r\n")?;
    }
    if !has_len {
        write!(stream, "Content-Length: {len}\r\n")?;
    }
    write!(
        stream,
        "Connection: {}\r\n",
        if close { "close" } else { "keep-alive" }
    )?;
    write!(stream, "\r\n")?;
    if let Some((mut file, _)) = resp.file {
        io::copy(&mut file, stream)?;
    } else {
        stream.write_all(&resp.body)?;
    }
    stream.flush()
}

/// 校验 Basic Auth；用户名与密码均为空时放行（匿名）。
pub(crate) fn basic_auth_ok(
    username: &str,
    password: &str,
    headers: &HashMap<String, String>,
) -> bool {
    if username.is_empty() && password.is_empty() {
        return true;
    }
    let Some(auth) = headers.get("authorization") else {
        return false;
    };
    let Some(b64) = auth.strip_prefix("Basic ").or_else(|| auth.strip_prefix("basic ")) else {
        return false;
    };
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64.trim()) else {
        return false;
    };
    let Ok(got) = String::from_utf8(bytes) else {
        return false;
    };
    got == format!("{username}:{password}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn read_request_parses_line_headers_and_body() {
        let raw = b"POST /api/call HTTP/1.1\r\nHost: localhost\r\nContent-Length: 5\r\n\r\nhello";
        let mut reader = BufReader::new(Cursor::new(raw));
        let req = read_request(&mut reader).unwrap();
        assert_eq!(req.method, "POST");
        assert_eq!(req.target, "/api/call");
        assert_eq!(req.version, "HTTP/1.1");
        assert_eq!(req.headers.get("host").map(String::as_str), Some("localhost"));
        assert_eq!(req.body, b"hello");
        assert!(!connect_close(&req.headers, &req.version));
    }

    #[test]
    fn basic_auth_checks_credentials() {
        let mut h = HashMap::new();
        assert!(basic_auth_ok("", "", &h));
        assert!(!basic_auth_ok("u", "p", &h));
        h.insert(
            "authorization".into(),
            format!("Basic {}", base64::engine::general_purpose::STANDARD.encode("u:p")),
        );
        assert!(basic_auth_ok("u", "p", &h));
        assert!(!basic_auth_ok("u", "wrong", &h));
    }

    #[test]
    fn json_response_writes_content_length_once() {
        let mut out = Vec::new();
        let resp = Response::json(200, "OK", &serde_json::json!({ "ok": true }));
        send_response(&mut out, resp, true).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text.matches("Content-Length:").count(), 1);
        assert!(text.contains("Connection: close"));
        assert!(text.ends_with("{\"ok\":true}"));
    }
}
