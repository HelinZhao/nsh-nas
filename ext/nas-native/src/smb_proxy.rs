//! 平台无关的 SMB TCP 透明代理。
//!
//! 平台层只负责提供一个已经建立的 ZeroTier 流（Windows 的 `ZtStream`，后续 Linux /
//! Android 的 libzt 流）；本模块把该流与 `127.0.0.1:<smb_port>` 的本地 SMB 服务连接，
//! 双向转发原始字节，并传播半关闭，避免客户端在传输结束时等待。

use crate::ftp::LogFn;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

/// 透明代理所需的流能力：可读写、可克隆为读写两个方向，并可关闭写半部。
pub trait ProxyStream: Read + Write + Clone + Send + 'static {
    fn shutdown_write(&mut self);
}

fn pump<R: Read, W: Write>(reader: &mut R, writer: &mut W) -> io::Result<()> {
    let mut buffer = [0u8; 64 * 1024];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(n) => writer.write_all(&buffer[..n])?,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}

/// 并发转发两个方向；一侧读到 EOF 后关闭另一侧的写半部，让对端也收到 EOF。
pub fn relay_bidirectional<Z: ProxyStream>(
    mut zt_reader: Z,
    mut zt_writer: Z,
    mut local_reader: TcpStream,
    mut local_writer: TcpStream,
) {
    std::thread::scope(|scope| {
        let zt_to_local = scope.spawn(move || {
            let result = pump(&mut zt_reader, &mut local_writer);
            let _ = local_writer.shutdown(Shutdown::Write);
            result
        });
        let local_to_zt = scope.spawn(move || {
            let result = pump(&mut local_reader, &mut zt_writer);
            zt_writer.shutdown_write();
            result
        });
        let _ = zt_to_local.join();
        let _ = local_to_zt.join();
    });
}

/// 为一个已接受的 ZeroTier 连接启动代理线程，连接本机 SMB 端口并双向转发。
pub fn spawn_relay<Z: ProxyStream>(
    zt_stream: Z,
    local: TcpStream,
    log: Arc<LogFn>,
) -> io::Result<JoinHandle<()>> {
    let zt_other = zt_stream.clone();
    let local_reader = local.try_clone()?;
    let local_writer = local;
    std::thread::Builder::new()
        .name("nsh-zt-smb-relay".to_owned())
        .spawn(move || {
            relay_bidirectional(zt_stream, zt_other, local_reader, local_writer);
            let _ = log("SMB 代理连接结束");
        })
}

/// 接受平台提供的 ZeroTier 流，连接到本机 SMB 端口并为每个连接启动双向转发。
///
/// `accept` 返回 `None` 表示当前没有可接受的连接（平台适配器负责短暂让出 CPU）；
/// 返回的流可以是 Windows `ZtStream`，也可以是后续 Linux/Android 的 libzt 流。
/// 该函数在 `stop` 被置位后返回，监听 socket 的关闭由平台适配器负责。
pub fn serve_connections<Z, F>(
    stop: Arc<AtomicBool>,
    log: Arc<LogFn>,
    local_port: u16,
    mut accept: F,
) where
    Z: ProxyStream,
    F: FnMut() -> Option<Z>,
{
    while !stop.load(Ordering::SeqCst) {
        let Some(zt_stream) = accept() else {
            continue;
        };
        match TcpStream::connect(("127.0.0.1", local_port)) {
            Ok(local) => {
                if let Err(e) = spawn_relay(zt_stream, local, log.clone()) {
                    let _ = log(&format!("启动 SMB 代理连接线程失败: {e}"));
                }
            }
            Err(e) => {
                let _ = log(&format!("SMB 代理连接本机 {local_port} 失败: {e}"));
                drop(zt_stream);
            }
        }
    }
    let _ = log("虚拟网 SMB 代理已停止");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::time::Duration;

    /// TcpStream 的标准库类型没有 Clone；用共享 socket 包装，与 ZtStream 的句柄语义一致。
    #[derive(Clone)]
    struct SharedTcp(Arc<TcpStream>);

    impl Read for SharedTcp {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let mut stream: &TcpStream = self.0.as_ref();
            stream.read(buf)
        }
    }

    impl Write for SharedTcp {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let mut stream: &TcpStream = self.0.as_ref();
            stream.write(buf)
        }

        fn flush(&mut self) -> io::Result<()> {
            let mut stream: &TcpStream = self.0.as_ref();
            stream.flush()
        }
    }

    impl ProxyStream for SharedTcp {
        fn shutdown_write(&mut self) {
            let _ = self.0.shutdown(Shutdown::Write);
        }
    }

    #[test]
    fn proxy_relays_both_directions_and_propagates_half_close() {
        let local_listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let local_addr = local_listener.local_addr().unwrap();
        let local_server = std::thread::spawn(move || {
            let (mut socket, _) = local_listener.accept().unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut request = Vec::new();
            socket.read_to_end(&mut request).unwrap();
            socket.write_all(b"pong:").unwrap();
            socket.write_all(&request).unwrap();
            socket.flush().unwrap();
        });

        // 模拟 ZeroTier 虚拟网 socket 的两端：客户端与代理接收端。
        let zt_listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let zt_addr = zt_listener.local_addr().unwrap();
        let mut virtual_client = TcpStream::connect(zt_addr).unwrap();
        virtual_client.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let (virtual_server, _) = zt_listener.accept().unwrap();
        let virtual_server = SharedTcp(Arc::new(virtual_server));
        let local = TcpStream::connect(local_addr).unwrap();

        let relay = spawn_relay(virtual_server, local, Arc::new(|_| {})).unwrap();
        virtual_client.write_all(b"ping").unwrap();
        virtual_client.shutdown(Shutdown::Write).unwrap();
        let mut response = Vec::new();
        virtual_client.read_to_end(&mut response).unwrap();
        assert_eq!(response, b"pong:ping");

        relay.join().unwrap();
        local_server.join().unwrap();
    }

    #[test]
    fn accept_loop_connects_to_local_port_and_stops() {
        let local_listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let local_port = local_listener.local_addr().unwrap().port();
        let local_server = std::thread::spawn(move || {
            let (mut socket, _) = local_listener.accept().unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut request = [0u8; 4];
            socket.read_exact(&mut request).unwrap();
            assert_eq!(&request, b"ping");
            socket.write_all(b"pong").unwrap();
            socket.flush().unwrap();
        });

        let zt_listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let zt_addr = zt_listener.local_addr().unwrap();
        let mut client = TcpStream::connect(zt_addr).unwrap();
        client.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let (server_side, _) = zt_listener.accept().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_for_accept = stop.clone();
        let mut served = false;
        let mut pending = Some(server_side);
        let accept = move || {
            if served {
                return None;
            }
            served = true;
            stop_for_accept.store(true, Ordering::SeqCst);
            pending.take().map(|stream| SharedTcp(Arc::new(stream)))
        };
        let serve = std::thread::spawn(move || {
            serve_connections(stop, Arc::new(|_| {}), local_port, accept);
        });

        client.write_all(b"ping").unwrap();
        let mut response = [0u8; 4];
        client.read_exact(&mut response).unwrap();
        assert_eq!(&response, b"pong");
        serve.join().unwrap();
        local_server.join().unwrap();
    }
}
