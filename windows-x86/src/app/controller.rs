use super::*;
use crate::protocol::{self, parse_mode, segment, DELAY_MS};
use serde_json::{json, Value};
use windows_sys::Win32::Networking::WinInet::InternetQueryDataAvailable;

const PORT: u16 = 9090;
const NORMAL_MS: u32 = 3000;
const PROBE_MS: u32 = DELAY_MS as u32 + 8000;

fn request<T>(
    pid: u32,
    verb: &str,
    path: &str,
    body: &str,
    timeout: u32,
    read: impl FnOnce(&InternetHandle) -> Result<T, String>,
) -> Result<T, String> {
    if !owns_listener(pid, PORT) {
        return Err("核心尚未监听控制端口，或端口已被其他程序占用".into());
    }
    let session = InternetHandle::open(INTERNET_OPEN_TYPE_DIRECT, timeout)?;
    let host = wide("127.0.0.1");
    let connection = InternetHandle::new(unsafe {
        InternetConnectW(session.0, host.as_ptr(), PORT, null(), null(), INTERNET_SERVICE_HTTP, 0, 0)
    })?;
    let verb = wide(verb);
    let path = wide(path);
    let request = InternetHandle::new(unsafe {
        HttpOpenRequestW(connection.0, verb.as_ptr(), path.as_ptr(), null(), null(), null(),
            INTERNET_FLAG_RELOAD | INTERNET_FLAG_NO_CACHE_WRITE | INTERNET_FLAG_NO_UI
                | INTERNET_FLAG_NO_AUTO_REDIRECT | INTERNET_FLAG_NO_AUTH | INTERNET_FLAG_NO_COOKIES, 0)
    })?;
    let headers = wide("Content-Type: application/json\r\n");
    if !body.is_empty() && !owns_listener(pid, PORT) {
        return Err("核心控制器已停止".into());
    }
    if unsafe { HttpSendRequestW(request.0, headers.as_ptr(), (headers.len() - 1) as u32,
        body.as_ptr().cast(), body.len() as u32) } == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let status = request.status()?;
    if !(200..300).contains(&status) {
        let reason = controller_http_error(status);
        let error = request.read(64 * 1024, Instant::now() + Duration::from_secs(2))
            .ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
        return Err(match error.as_ref().and_then(|value| value["message"].as_str()) {
            Some(message) => format!("{reason}：{message}"),
            None => reason,
        });
    }
    read(&request)
}

fn update(pid: u32, verb: &str, path: &str, body: Value) -> Result<(), String> {
    request(pid, verb, path, &body.to_string(), NORMAL_MS, |_| Ok(()))
}

pub(super) fn controller_mode(pid: u32, mode: Option<usize>) -> Result<usize, String> {
    if let Some(mode) = mode {
        update(pid, "PATCH", "/configs", json!({"mode": MODES[mode]}))?;
    }
    let confirmed = request(pid, "GET", "/configs", "", 1500, |response| {
        let bytes = response.read(1024 * 1024, Instant::now() + Duration::from_secs(3))?;
        parse_mode(&bytes).ok_or_else(|| "控制器没有返回已知的 mode".into())
    })?;
    if mode.is_some_and(|mode| mode != confirmed) {
        return Err(format!("回读模式为 {}，与请求不符", MODES[confirmed]));
    }
    Ok(confirmed)
}

fn get(pid: u32, path: &str, timeout: u32) -> Result<Value, String> {
    request(pid, "GET", path, "", timeout, |response| {
        let deadline = Instant::now() + Duration::from_millis(timeout.into());
        let bytes = response.read(16 * 1024 * 1024, deadline)?;
        serde_json::from_slice(&bytes).map_err(|_| "控制器返回了无效的 JSON".into())
    })
}

fn groups(pid: u32) -> Result<Value, String> {
    protocol::groups(get(pid, "/group", NORMAL_MS)?)
}

fn select(pid: u32, group: &str, name: &str) -> Result<Value, String> {
    fn find<'a>(groups: &'a Value, name: &str) -> Result<&'a Value, String> {
        groups.as_array().and_then(|list| list.iter().find(|g| g["name"] == name))
            .ok_or_else(|| "找不到代理组".into())
    }
    let before = groups(pid)?;
    let target = find(&before, group)?;
    if target["selectable"] != true { return Err("自动组不可手选".into()); }
    if !target["all"].as_array().is_some_and(|list| list.iter().any(|item| item == name)) {
        return Err("该节点不在组内".into());
    }
    update(pid, "PUT", &format!("/proxies/{}", segment(group)), json!({"name":name}))?;
    let after = groups(pid)?;
    let current = &find(&after, group)?["now"];
    if current != name {
        return Err(format!("切换未确认，核心当前选择：{}", current.as_str().unwrap_or("未知")));
    }
    Ok(after)
}

pub(super) enum Query {
    Groups,
    Histories,
    Select(String, String),
    Delay(String),
    GroupDelay(String),
    Rules,
    Version,
}

impl Query {
    pub(super) fn run(self, pid: u32) -> Result<Value, String> {
        match self {
            Self::Groups => groups(pid),
            Self::Histories => protocol::histories(get(pid, "/proxies", NORMAL_MS)?),
            Self::Select(group, name) => select(pid, &group, &name),
            Self::Delay(name) => {
                let path = format!("/proxies/{}/delay?timeout={DELAY_MS}", segment(&name));
                protocol::delay(&get(pid, &path, PROBE_MS)?["delay"])
                    .ok_or_else(|| "控制器未返回延迟".into())
            }
            Self::GroupDelay(name) => {
                let path = format!("/group/{}/delay?timeout={DELAY_MS}", segment(&name));
                protocol::group_delays(get(pid, &path, PROBE_MS)?)
            }
            Self::Rules => {
                let mut data = get(pid, "/rules", NORMAL_MS)?;
                if !data["rules"].is_array() { return Err("控制器未返回规则列表".into()); }
                Ok(data["rules"].take())
            }
            Self::Version => get(pid, "/version", NORMAL_MS)?["version"].as_str()
                .map(Value::from).ok_or_else(|| "控制器未返回版本".into()),
        }
    }
}

#[derive(Default)]
pub(super) struct Feed {
    rx: Option<Receiver<(Instant, Value)>>,
    latest: Option<(Instant, Value)>,
    retry: Option<Instant>,
}

impl Feed {
    pub(super) fn sample(&mut self, pid: u32, path: &'static str, keys: &'static [&'static str]) -> Option<&Value> {
        let now = Instant::now();
        if self.rx.is_none() && self.retry.is_none_or(|time| time <= now) {
            let (tx, rx) = mpsc::sync_channel(2);
            self.retry = Some(now + Duration::from_secs(1));
            if std::thread::Builder::new().spawn(move || {
                let _ = request(pid, "GET", path, "", 4000, |response| {
                    read_frames(response, keys, tx)
                });
            }).is_ok() {
                self.rx = Some(rx);
            }
        }
        if let Some(rx) = &self.rx {
            let mut received = false;
            loop {
                match rx.try_recv() {
                    Ok(frame) => {
                        received = true;
                        self.latest = Some(frame);
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.rx = None;
                        if !received || path != "/memory" { self.latest = None; }
                        break;
                    }
                }
            }
        }
        self.latest.as_ref().filter(|(time, _)| time.elapsed() < Duration::from_secs(4))
            .map(|(_, frame)| frame)
    }
}

fn read_frames(
    response: &InternetHandle,
    keys: &[&str],
    tx: mpsc::SyncSender<(Instant, Value)>,
) -> Result<(), String> {
    let mut line = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let mut available = 0;
        if unsafe { InternetQueryDataAvailable(response.0, &mut available, 0, 0) } == 0 {
            return Err("数据流已断开".into());
        }
        if available == 0 {
            if !line.is_empty() {
                let _ = tx.try_send((Instant::now(), protocol::frame(&line, keys)?));
            }
            return Ok(());
        }
        let mut read = 0;
        let size = available.min(chunk.len() as u32);
        if unsafe { InternetReadFile(response.0, chunk.as_mut_ptr().cast(), size, &mut read) } == 0 || read == 0 {
            return Err("无法读取数据流".into());
        }
        for &byte in &chunk[..read as usize] {
            if byte == b'\n' {
                let data = protocol::frame(&line, keys)?;
                if let Err(mpsc::TrySendError::Disconnected(_)) = tx.try_send((Instant::now(), data)) {
                    return Ok(());
                }
                line.clear();
            } else if line.len() < 16 * 1024 {
                line.push(byte);
            } else {
                return Err("控制器数据帧过大".into());
            }
        }
    }
}
