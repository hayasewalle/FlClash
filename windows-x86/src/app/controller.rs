use super::owns_listener;
use crate::controller_http::{group_probe_timeout, Client, NORMAL, PROBE};
use crate::protocol::{self, segment, DELAY_MS, MODES};
use serde_json::{json, Value};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

fn client(pid: u32) -> Client<impl Fn(u16) -> bool> {
    Client::new(move |port| owns_listener(pid, port))
}

fn resolve_mode(
    requested: Option<usize>,
    patched: Result<(), String>,
    readback: Result<usize, String>,
) -> (Result<usize, String>, Option<String>) {
    if let Err(why) = patched { return (Err(why), None); }
    match (requested, readback) {
        (Some(mode), Err(why)) => (Ok(mode), Some(format!(
            "模式已切换为 {}，但回读确认失败：{why}（下次轮询将重新读取）", MODES[mode]
        ))),
        (Some(mode), Ok(confirmed)) if mode != confirmed => (Err(format!(
            "/configs：回读模式为 {}，与请求不符", MODES[confirmed]
        )), None),
        (_, result) => (result, None),
    }
}

pub(super) fn controller_mode(pid: u32, mode: Option<usize>) -> Result<usize, String> {
    let client = client(pid);
    let patched = match mode {
        Some(mode) => client.update("PATCH", "/configs", json!({"mode": MODES[mode]})),
        None => Ok(()),
    };
    let readback = if patched.is_ok() {
        client.get("/configs", NORMAL, protocol::parse_mode)
    } else {
        Err(String::new())
    };
    let (result, warning) = resolve_mode(mode, patched, readback);
    if let Some(warning) = warning {
        super::bridge::record_error("模式切换", &warning);
    }
    result
}

fn delay_path(
    kind: &str,
    name: &str,
    test_url: Option<&str>,
    expected: Option<&str>,
) -> String {
    let mut path = format!("/{kind}/{}/delay?timeout={DELAY_MS}", segment(name));
    if let Some(url) = test_url.filter(|url| {
        (url.starts_with("http://") || url.starts_with("https://"))
            && !url.chars().any(char::is_control)
    }) {
        path += &format!("&url={}", segment(url));
    }
    if let Some(status) = expected.filter(|status| {
        !status.is_empty()
            && status.bytes().all(|byte| byte.is_ascii_digit() || matches!(byte, b'-' | b','))
    }) {
        path += &format!("&expected={}", segment(status));
    }
    path
}

fn groups(pid: u32) -> Result<Value, String> {
    client(pid).get("/group", NORMAL, protocol::groups)
}

fn select(pid: u32, group: &str, name: &str) -> Result<Value, String> {
    fn find<'a>(groups: &'a Value, name: &str) -> Result<&'a Value, String> {
        groups.as_array().and_then(|list| list.iter().find(|g| g["name"] == name))
            .ok_or_else(|| format!("找不到代理组「{name}」（/group 回读无此组）"))
    }
    let before = groups(pid)?;
    let target = find(&before, group)?;
    if target["selectable"] != true { return Err(format!("代理组「{group}」是自动组，不可手选（类型 {}）", target["type"].as_str().unwrap_or("未知"))); }
    if !target["all"].as_array().is_some_and(|list| list.iter().any(|item| item == name)) {
        return Err(format!("节点「{name}」不在代理组「{group}」内"));
    }
    client(pid).update("PUT", &format!("/proxies/{}", segment(group)), json!({"name":name}))?;
    let after = groups(pid)?;
    let current = &find(&after, group)?["now"];
    if current != name {
        return Err(format!("切换未确认：请求「{group}」→「{name}」，核心当前选择：{}", current.as_str().unwrap_or("未知")));
    }
    Ok(after)
}

pub(super) enum Query {
    Groups,
    Histories,
    Select(String, String),
    Delay(String, Option<String>, Option<String>),
    GroupDelay(String, usize, Option<String>, Option<String>),
    Rules,
    Version,
}

impl Query {
    pub(super) fn label(&self) -> String {
        match self {
            Self::Groups => "读取代理组（GET /group）".into(),
            Self::Histories => "读取延迟历史（GET /proxies）".into(),
            Self::Select(group, name) => format!("切换节点「{group}」→「{name}」（PUT /proxies）"),
            Self::Delay(name, ..) => format!("测速节点「{name}」"),
            Self::GroupDelay(name, ..) => format!("整组测速「{name}」"),
            Self::Rules => "读取规则（GET /rules）".into(),
            Self::Version => "读取核心版本（GET /version）".into(),
        }
    }

    pub(super) fn run(self, pid: u32) -> Result<Value, String> {
        match self {
            Self::Groups => groups(pid),
            Self::Histories => client(pid).get("/proxies", NORMAL, protocol::histories),
            Self::Select(group, name) => select(pid, &group, &name),
            Self::Delay(name, test_url, expected) => {
                let path = delay_path("proxies", &name, test_url.as_deref(), expected.as_deref());
                client(pid).get_no_retry(&path, PROBE, |data| {
                    protocol::delay(&data["delay"]).ok_or_else(|| format!("控制器未返回有效延迟（delay={}）", data["delay"]))
                })
            }
            Self::GroupDelay(name, members, test_url, expected) => {
                let path = delay_path("group", &name, test_url.as_deref(), expected.as_deref());
                client(pid).get_no_retry(&path, group_probe_timeout(members), protocol::group_delays)
            }
            Self::Rules => client(pid).get("/rules", NORMAL, |mut data| {
                if !data["rules"].is_array() { return Err(format!("控制器未返回规则列表（响应字段：{}）", data.as_object().map(|o| o.keys().cloned().collect::<Vec<_>>().join(",")).unwrap_or_default())); }
                Ok(data["rules"].take())
            }),
            Self::Version => client(pid).get("/version", NORMAL, |data| {
                data["version"].as_str().map(Value::from).ok_or_else(|| format!("控制器未返回版本（响应：{}）", data.to_string().chars().take(200).collect::<String>()))
            }),
        }
    }
}

#[derive(Default)]
pub(super) struct Feed {
    rx: Option<Receiver<(Instant, Value)>>,
    err_rx: Option<Receiver<String>>,
    latest: Option<(Instant, Value)>,
    retry: Option<Instant>,
    logged: Option<(String, Instant)>,
    pub(super) error: Option<String>,
}

fn feed_log_due(last: &Option<(String, Instant)>, why: &str, now: Instant) -> bool {
    match last {
        None => true,
        Some((message, at)) => {
            let elapsed = now.duration_since(*at);
            elapsed >= Duration::from_secs(60)
                || (message != why && elapsed >= Duration::from_secs(10))
        }
    }
}

impl Feed {
    fn log_disconnect(&mut self, path: &str, why: &str) {
        let now = Instant::now();
        if feed_log_due(&self.logged, why, now) {
            super::bridge::record_error(&format!("实时数据 {path}"), why);
            self.logged = Some((why.to_string(), now));
        }
    }

    pub(super) fn sample(&mut self, pid: u32, path: &'static str, keys: &'static [&'static str]) -> Option<&Value> {
        let now = Instant::now();
        if self.rx.is_none() && self.retry.is_none_or(|time| time <= now) {
            let (tx, rx) = mpsc::sync_channel(2);
            let (err_tx, err_rx) = mpsc::channel();
            self.retry = Some(now + Duration::from_secs(1));
            if std::thread::Builder::new().spawn(move || {
                if let Err(why) = client(pid).feed(path, keys, &tx) {
                    let _ = err_tx.send(why);
                }
            }).is_ok() {
                self.rx = Some(rx);
                self.err_rx = Some(err_rx);
            } else {
                self.log_disconnect(path, "无法创建实时数据线程，正在重试");
            }
        }
        let mut feed_errors = Vec::new();
        if let Some(err_rx) = &self.err_rx {
            while let Ok(why) = err_rx.try_recv() {
                feed_errors.push(why);
            }
        }
        for why in feed_errors {
            self.log_disconnect(path, &why);
            self.error = Some(why);
        }
        let mut disconnected = false;
        if let Some(rx) = &self.rx {
            let mut received = false;
            loop {
                match rx.try_recv() {
                    Ok(frame) => {
                        received = true;
                        self.error = None;
                        self.latest = Some(frame);
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        if !received || path != "/memory" { self.latest = None; }
                        break;
                    }
                }
            }
        }
        if disconnected {
            self.rx = None;
            if self.error.is_none() {
                self.log_disconnect(path, "连接已断开，正在重试");
            }
        }
        self.latest.as_ref().filter(|(time, _)| time.elapsed() < Duration::from_secs(4))
            .map(|(_, frame)| frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patched_mode_survives_a_failed_readback() {
        let (result, warning) = resolve_mode(
            Some(1), Ok(()), Err("/configs：请求控制器超时".into()),
        );
        assert_eq!(result, Ok(1));
        assert!(warning.unwrap().contains("回读确认失败"));
        let (result, _) = resolve_mode(Some(1), Err("PATCH 失败".into()), Err(String::new()));
        assert_eq!(result, Err("PATCH 失败".into()));
        assert!(resolve_mode(Some(1), Ok(()), Ok(0)).0.is_err());
        assert!(resolve_mode(None, Ok(()), Err("读取失败".into())).0.is_err());
    }

    #[test]
    fn delay_path_uses_group_url_and_expected_status() {
        assert_eq!(
            delay_path("group", "港 A", Some("https://example.com/204?x=1&y=2"), Some("200-204")),
            "/group/%E6%B8%AF%20A/delay?timeout=5000&url=https%3A%2F%2Fexample.com%2F204%3Fx%3D1%26y%3D2&expected=200-204"
        );
        assert_eq!(
            delay_path("proxies", "A", Some("javascript:alert(1)"), Some("200;drop")),
            "/proxies/A/delay?timeout=5000"
        );
        assert_eq!(delay_path("proxies", "A", None, None), "/proxies/A/delay?timeout=5000");
    }

    #[test]
    fn feed_disconnect_logging_is_throttled_per_message() {
        let start = Instant::now();
        let last = Some(("断开".to_string(), start));
        assert!(!feed_log_due(&last, "断开", start + Duration::from_secs(59)));
        assert!(feed_log_due(&last, "断开", start + Duration::from_secs(60)));
        assert!(!feed_log_due(&last, "拒绝连接", start));
        assert!(feed_log_due(&last, "拒绝连接", start + Duration::from_secs(10)));
        assert!(feed_log_due(&None, "断开", start));
    }
}
