//! 多客户端传输层。
//!
//! 每个编辑器窗口都通过 stdin/stdout 启动一个本程序。为了让所有窗口共享一份
//! 分析状态（尤其是 JDK 索引），第一个启动的进程在 Unix socket 上监听
//! （daemon），其余进程把自己 stdin/stdout 上的字节原样转发给这个 socket
//! （proxy）。对编辑器来说，每个窗口仍然只是"起了一个 stdio 语言的服务器"。
//!
//! daemon 为 socket 上的每条连接起一对读写线程：读线程把 LSP 消息转成
//! [`Inbound`] 送进主循环，写线程把主循环发给该客户端的消息按帧写回去。

use std::collections::HashMap;
use std::io::{BufReader, BufWriter, Read as _, Write as _};
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crossbeam_channel::{unbounded, Sender};
use lsp_server::Message;

/// 客户端编号。0 是 stdio 上的主连接，socket 上的连接从 1 开始编号。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ClientId(pub u64);

/// 进入主循环的事件：转发的 LSP 消息，或某条连接已断开。
pub enum Inbound {
    /// 某条连接转发的 LSP 消息。
    Message(ClientId, Message),
    /// 某条连接已断开。
    Closed(ClientId),
}

/// 客户端编号到"发回该客户端"的通道的映射。
pub type ClientMap = Arc<Mutex<HashMap<ClientId, Sender<Message>>>>;

/// socket 文件名。权限控制到本人，临时目录在 macOS 上是每用户的。
pub fn socket_path() -> PathBuf {
    // 固定放 /tmp，方便跨窗口（以及排查时）命中同一个文件
    PathBuf::from("/tmp/java-analyzer-daemon.sock")
}

/// 进程退出时删掉 socket 文件，避免留下连不上的残骸。
pub struct SocketGuard(pub PathBuf);

impl Drop for SocketGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// daemon 已经起来、但还没开始 accept 时，连接会得到 ECONNREFUSED；
/// 在竞态窗口里多试几次。
pub fn connect_retry(path: &PathBuf) -> std::io::Result<UnixStream> {
    let mut last = None;
    for _ in 0..40 {
        match UnixStream::connect(path) {
            Ok(stream) => return Ok(stream),
            Err(err) => last = Some(err),
        }
        thread::sleep(Duration::from_millis(50));
    }
    Err(last.unwrap_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::NotFound, "java-analyzer daemon socket")
    }))
}

/// 在 daemon 里为每条 socket 连接起接收线程，把消息汇入主循环。
pub fn spawn_accept(listener: UnixListener, inbound: Sender<Inbound>, clients: ClientMap) {
    thread::spawn(move || {
        let mut next = ClientId(1);
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let id = next;
            next.0 += 1;
            let inbound = inbound.clone();
            let clients = clients.clone();
            thread::spawn(move || socket_reader(stream, id, inbound, clients));
        }
    });
}

/// 一条 socket 连接：写线程把发往该客户端的消息写回去，当前线程负责读。
fn socket_reader(
    stream: UnixStream,
    id: ClientId,
    inbound: Sender<Inbound>,
    clients: ClientMap,
) {
    let Ok(read_half) = stream.try_clone() else {
        return;
    };
    let write_half = stream;
    let (out_tx, out_rx) = unbounded::<Message>();
    clients.lock().unwrap().insert(id, out_tx);

    let writer = thread::spawn(move || {
        let mut writer = BufWriter::new(write_half);
        for message in out_rx {
            if message.write(&mut writer).is_err() {
                break;
            }
            if writer.flush().is_err() {
                break;
            }
        }
        let _ = writer.get_ref().shutdown(Shutdown::Write);
    });

    let mut reader = BufReader::new(read_half);
    loop {
        match Message::read(&mut reader) {
            Ok(Some(message)) => {
                if inbound
                    .send(Inbound::Message(id, message))
                    .is_err()
                {
                    break;
                }
            }
            Ok(None) | Err(_) => break,
        }
    }
    let _ = reader.get_ref().shutdown(Shutdown::Read);
    let _ = inbound.send(Inbound::Closed(id));
    clients.lock().unwrap().remove(&id);
    let _ = writer.join();
}

/// proxy 模式：把 stdin/stdout 的字节原样接到 daemon 的 socket 上。
///
/// 不解析 LSP 帧：daemon 那一侧本来就是按帧读的，这里只搬字节。
pub fn run_proxy(stream: UnixStream) -> anyhow::Result<()> {
    let mut socket_in = stream.try_clone()?;
    let socket_out = stream;

    let up = thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut locked = stdin.lock();
        let _ = std::io::copy(&mut locked, &mut socket_in);
        let _ = socket_in.shutdown(Shutdown::Write);
    });

    let down = thread::spawn(move || {
        let stdout = std::io::stdout();
        let mut locked = stdout.lock();
        let mut reader = BufReader::new(socket_out);
        let mut buf = [0u8; 65536];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => {
                    // daemon 关闭：proxy 已无用，直接退出（不能只 break，否则会卡在 up.join）
                    eprintln!("[proxy] daemon 连接关闭，proxy 退出");
                    std::process::exit(0);
                }
                Ok(n) => {
                    if locked.write_all(&buf[..n]).is_err() || locked.flush().is_err() {
                        std::process::exit(0);
                    }
                }
            }
        }
    });

    let _ = up.join();
    let _ = down.join();
    Ok(())
}
