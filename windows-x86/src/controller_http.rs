mod response;

use crate::protocol::{self, DELAY_MS};
use serde_json::Value;
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream};
use std::sync::mpsc::{SyncSender, TrySendError};
use std::time::{Duration, Instant};

pub const CONTROLLER: SocketAddr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 9090));
const CONNECT: Duration = Duration::from_secs(2);
pub const NORMAL: Duration = Duration::from_secs(5);
pub const PROBE: Duration = Duration::from_millis(DELAY_MS as u64 + 8000);

#[derive(Debug)]
enum Failure {
    Io(ErrorKind),
    Message(String),
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self::Io(error.kind())
    }
}

impl Failure {
    fn message(self) -> String {
        match self {
            Self::Io(ErrorKind::ConnectionRefused) => "控制器拒绝连接，请检查核心是否已启动".into(),
            Self::Io(ErrorKind::TimedOut | ErrorKind::WouldBlock) => "请求控制器超时，请稍后重试".into(),
            Self::Io(ErrorKind::InvalidData) => "控制器返回了无效的 HTTP 响应".into(),
            Self::Io(ErrorKind::UnexpectedEof) => "控制器响应不完整".into(),
            Self::Io(_) => "与控制器通信失败，请检查核心是否仍在运行".into(),
            Self::Message(message) => message,
        }
    }
}

fn request<T>(verb: &str, path: &str, mut attempt: impl FnMut() -> Result<T, Failure>) -> Result<T, String> {
    let result = match attempt() {
        Err(Failure::Io(ErrorKind::ConnectionRefused | ErrorKind::TimedOut | ErrorKind::WouldBlock))
            if verb == "GET" =>
        {
            std::thread::sleep(Duration::from_millis(300));
            attempt()
        }
        result => result,
    };
    result.map_err(|error| format!("{path}：{}", error.message()))
}

struct ResponseSocket {
    stream: TcpStream,
    deadline: Option<Instant>,
}

impl Read for ResponseSocket {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(deadline) = self.deadline {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() { return Err(ErrorKind::TimedOut.into()); }
            self.stream.set_read_timeout(Some(left))?;
        }
        self.stream.read(buf)
    }
}

pub struct Client<F> {
    address: SocketAddr,
    owns_listener: F,
}

impl<F: Fn(u16) -> bool> Client<F> {
    pub fn new(owns_listener: F) -> Self {
        Self { address: CONTROLLER, owns_listener }
    }

    fn send<T>(
        &self,
        verb: &str,
        path: &str,
        body: &str,
        timeout: Option<Duration>,
        read: impl Fn(&mut dyn Read) -> Result<T, Failure>,
    ) -> Result<T, String> {
        request(verb, path, || {
            if !(self.owns_listener)(self.address.port()) {
                return Err(Failure::Message("核心尚未监听控制端口，或端口已被其他程序占用".into()));
            }
            let mut stream = TcpStream::connect_timeout(&self.address, CONNECT)?;
            stream.set_write_timeout(Some(NORMAL))?;
            if timeout.is_none() {
                stream.set_read_timeout(Some(NORMAL))?;
            }
            if !(self.owns_listener)(self.address.port()) {
                return Err(Failure::Message("核心已停止或控制端口已更换".into()));
            }
            let message = format!(
                "{verb} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\
                 Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                self.address, body.len(),
            );
            stream.write_all(message.as_bytes())?;
            let socket = ResponseSocket { stream, deadline: timeout.map(|t| Instant::now() + t) };
            let (status, mut response) = response::read(BufReader::new(socket))?;
            if !(200..300).contains(&status) {
                return Err(Failure::Message(http_error(status, &mut response)));
            }
            read(&mut response)
        })
    }

    pub fn get<T>(
        &self,
        path: &str,
        timeout: Duration,
        decode: impl Fn(Value) -> Result<T, String>,
    ) -> Result<T, String> {
        let limit = if path == "/configs" { 1024 * 1024 } else { 16 * 1024 * 1024 };
        self.send("GET", path, "", Some(timeout), |body| {
            decode(read_json(body, limit)?).map_err(Failure::Message)
        })
    }

    pub fn update(&self, verb: &str, path: &str, body: Value) -> Result<(), String> {
        self.send(verb, path, &body.to_string(), Some(NORMAL), |_| Ok(()))
    }

    pub fn feed(&self, path: &str, keys: &[&str], tx: &SyncSender<(Instant, Value)>) -> Result<(), String> {
        self.send("GET", path, "", None, |body| read_frames(body, keys, tx))
    }
}

fn read_json(body: &mut dyn Read, limit: usize) -> Result<Value, Failure> {
    let mut bytes = Vec::new();
    body.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit { return Err(Failure::Message("控制器响应超过大小限制".into())); }
    serde_json::from_slice(&bytes).map_err(|_| Failure::Message("控制器返回了无效的 JSON".into()))
}

fn http_error(status: u16, body: &mut dyn Read) -> String {
    let reason = match status {
        401 | 403 => "鉴权被拒绝",
        404 => "找不到接口、代理组或节点",
        504 => "测速超时",
        503 => "服务暂不可用，配置可能尚未应用",
        _ => "请求失败",
    };
    let reason = format!("{reason}（HTTP {status}）");
    let error = read_json(body, 64 * 1024).ok();
    match error.as_ref().and_then(|value| value["message"].as_str()) {
        Some(message) if !message.to_ascii_lowercase().contains("os error") => format!("{reason}：{message}"),
        _ => reason,
    }
}

fn read_frames(
    body: &mut dyn Read,
    keys: &[&str],
    tx: &SyncSender<(Instant, Value)>,
) -> Result<(), Failure> {
    const LIMIT: usize = 16 * 1024;
    let mut input = BufReader::new(body);
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = input.by_ref().take(LIMIT as u64 + 1).read_until(b'\n', &mut line)?;
        if n == 0 { return Ok(()); }
        if n > LIMIT && !line.ends_with(b"\n") {
            return Err(Failure::Message("控制器数据帧过大".into()));
        }
        let data = protocol::frame(&line, keys).map_err(Failure::Message)?;
        if let Err(TrySendError::Disconnected(_)) = tx.try_send((Instant::now(), data)) {
            return Ok(());
        }
    }
}
