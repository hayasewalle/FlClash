mod response;

use crate::protocol::{self, DELAY_MS};
use serde_json::Value;
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream};
use std::sync::mpsc::{SyncSender, TrySendError};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const CONTROLLER: SocketAddr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 9090));
const CONNECT: Duration = Duration::from_secs(2);
pub const NORMAL: Duration = Duration::from_secs(5);
pub const PROBE: Duration = Duration::from_millis(DELAY_MS as u64 + 8000);

pub fn group_probe_timeout(members: usize) -> Duration {
    let extra = Duration::from_millis(250 * members.min(668) as u64);
    (PROBE + extra).min(Duration::from_secs(180))
}

static SECRET: Mutex<Option<String>> = Mutex::new(None);

pub fn set_controller_secret(secret: Option<&str>) -> bool {
    let value = match secret {
        None => None,
        Some(text) if !text.is_empty() && !text.chars().any(char::is_control) => {
            Some(text.to_string())
        }
        Some(_) => return false,
    };
    match SECRET.lock() {
        Ok(mut slot) => { *slot = value; true }
        Err(_) => false,
    }
}

fn controller_secret() -> Option<String> {
    SECRET.lock().ok().and_then(|slot| slot.clone())
}

fn authorization(secret: &Option<String>) -> String {
    secret.as_ref()
        .map(|text| format!("Authorization: Bearer {text}\r\n"))
        .unwrap_or_default()
}

#[derive(Debug)]
enum Failure {
    Io(io::Error),
    Message(String),
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl Failure {
    fn retryable(&self) -> bool {
        matches!(self, Self::Io(error)
            if matches!(error.kind(), ErrorKind::ConnectionRefused | ErrorKind::TimedOut | ErrorKind::WouldBlock))
    }

    fn message(self) -> String {
        match self {
            Self::Io(error) => {
                let reason = match error.kind() {
                    ErrorKind::ConnectionRefused => "控制器拒绝连接，请检查核心是否已启动",
                    ErrorKind::TimedOut | ErrorKind::WouldBlock => "请求控制器超时，请稍后重试",
                    ErrorKind::InvalidData => "控制器返回了无效的 HTTP 响应",
                    ErrorKind::UnexpectedEof => "控制器响应不完整",
                    _ => "与控制器通信失败，请检查核心是否仍在运行",
                };
                // Keep the raw OS code: it is the only evidence a field report can quote.
                match error.raw_os_error() {
                    Some(code) => format!("{reason}（os error {code}：{error}）"),
                    None => format!("{reason}（{error}）"),
                }
            }
            Self::Message(message) => message,
        }
    }
}

fn request<T>(
    verb: &str,
    path: &str,
    retry: bool,
    mut attempt: impl FnMut() -> Result<T, Failure>,
) -> Result<T, String> {
    let result = match attempt() {
        Err(error) if retry && verb == "GET" && error.retryable() => {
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
    secret: Option<String>,
}

impl<F: Fn(u16) -> bool> Client<F> {
    pub fn new(owns_listener: F) -> Self {
        Self { address: CONTROLLER, owns_listener, secret: controller_secret() }
    }

    fn send<T>(
        &self,
        verb: &str,
        path: &str,
        body: &str,
        timeout: Option<Duration>,
        retry: bool,
        read: impl Fn(&mut dyn Read) -> Result<T, Failure>,
    ) -> Result<T, String> {
        request(verb, path, retry, || {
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
                "{verb} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n{}\
                 Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                self.address, authorization(&self.secret), body.len(),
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
        self.get_retry(path, timeout, true, decode)
    }

    pub fn get_no_retry<T>(
        &self,
        path: &str,
        timeout: Duration,
        decode: impl Fn(Value) -> Result<T, String>,
    ) -> Result<T, String> {
        self.get_retry(path, timeout, false, decode)
    }

    fn get_retry<T>(
        &self,
        path: &str,
        timeout: Duration,
        retry: bool,
        decode: impl Fn(Value) -> Result<T, String>,
    ) -> Result<T, String> {
        let limit = if path == "/configs" { 1024 * 1024 } else { 16 * 1024 * 1024 };
        self.send("GET", path, "", Some(timeout), retry, |body| {
            decode(read_json(body, limit)?).map_err(Failure::Message)
        })
    }

    pub fn update(&self, verb: &str, path: &str, body: Value) -> Result<(), String> {
        self.send(verb, path, &body.to_string(), Some(NORMAL), false, |_| Ok(()))
    }

    pub fn feed(&self, path: &str, keys: &[&str], tx: &SyncSender<(Instant, Value)>) -> Result<(), String> {
        self.send("GET", path, "", None, true, |body| read_frames(body, keys, tx))
    }
}

fn read_json(body: &mut dyn Read, limit: usize) -> Result<Value, Failure> {
    let mut bytes = Vec::new();
    body.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit { return Err(Failure::Message("控制器响应超过大小限制".into())); }
    serde_json::from_slice(&bytes).map_err(|e| Failure::Message(format!("控制器返回了无效的 JSON：{e}")))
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
        // Never filter the core's own message: an embedded os error is the diagnosis.
        Some(message) => format!("{reason}：{}", message.chars().take(300).collect::<String>()),
        None => match error.as_ref() {
            Some(value) => format!("{reason}：{}", value.to_string().chars().take(300).collect::<String>()),
            None => reason,
        },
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn io_failures_keep_the_raw_os_code() {
        let failure = Failure::from(io::Error::from_raw_os_error(10061));
        let message = failure.message();
        assert!(message.contains("os error 10061"), "{message}");
        assert!(Failure::from(io::Error::from_raw_os_error(10060)).retryable());
    }

    #[test]
    fn http_errors_keep_the_core_message_including_os_errors() {
        let mut body = &br#"{"message":"dial failed: os error 10060"}"#[..];
        let message = http_error(504, &mut body);
        assert!(message.contains("HTTP 504"), "{message}");
        assert!(message.contains("os error 10060"), "{message}");
    }

    #[test]
    fn request_errors_name_the_path() {
        let result: Result<(), String> = request("PUT", "/proxies/G", true, || {
            Err(Failure::from(io::Error::from_raw_os_error(10061)))
        });
        let message = result.unwrap_err();
        assert!(message.starts_with("/proxies/G："), "{message}");
        assert!(message.contains("10061"), "{message}");
    }

    #[test]
    fn probe_gets_are_not_retried_but_plain_gets_are() {
        for (retry, expected) in [(false, 1), (true, 2)] {
            let mut attempts = 0;
            let result: Result<(), String> = request("GET", "/group/G/delay", retry, || {
                attempts += 1;
                Err(Failure::from(io::Error::from_raw_os_error(10060)))
            });
            assert!(result.is_err());
            assert_eq!(attempts, expected);
        }
    }

    #[test]
    fn group_deadline_scales_with_members_and_caps() {
        assert_eq!(group_probe_timeout(0), PROBE);
        assert!(group_probe_timeout(40) > group_probe_timeout(4));
        assert_eq!(group_probe_timeout(40), PROBE + Duration::from_secs(10));
        assert_eq!(group_probe_timeout(100_000), Duration::from_secs(180));
    }

    #[test]
    fn secret_becomes_a_bearer_header_and_controls_are_rejected() {
        assert_eq!(authorization(&None), "");
        assert_eq!(
            authorization(&Some("abc".into())),
            "Authorization: Bearer abc\r\n"
        );
        assert!(!set_controller_secret(Some("bad\r\nInjected: 1")));
        assert!(!set_controller_secret(Some("")));
        assert!(set_controller_secret(Some("abc")));
        assert_eq!(controller_secret().as_deref(), Some("abc"));
        assert!(set_controller_secret(None));
        assert_eq!(controller_secret(), None);
    }
}
