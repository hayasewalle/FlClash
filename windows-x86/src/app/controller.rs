use super::owns_listener;
use crate::controller_http::{Client, NORMAL, PROBE};
use crate::protocol::{self, segment, DELAY_MS, MODES};
use serde_json::{json, Value};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

fn client(pid: u32) -> Client<impl Fn(u16) -> bool> {
    Client::new(move |port| owns_listener(pid, port))
}

pub(super) fn controller_mode(pid: u32, mode: Option<usize>) -> Result<usize, String> {
    let client = client(pid);
    if let Some(mode) = mode {
        client.update("PATCH", "/configs", json!({"mode": MODES[mode]}))?;
    }
    let confirmed = client.get("/configs", NORMAL, protocol::parse_mode)?;
    if mode.is_some_and(|mode| mode != confirmed) {
        return Err(format!("/configs：回读模式为 {}，与请求不符", MODES[confirmed]));
    }
    Ok(confirmed)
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
    Delay(String),
    GroupDelay(String),
    Rules,
    Version,
}

impl Query {
    pub(super) fn label(&self) -> String {
        match self {
            Self::Groups => "读取代理组（GET /group）".into(),
            Self::Histories => "读取延迟历史（GET /proxies）".into(),
            Self::Select(group, name) => format!("切换节点「{group}」→「{name}」（PUT /proxies）"),
            Self::Delay(name) => format!("测速节点「{name}」"),
            Self::GroupDelay(name) => format!("整组测速「{name}」"),
            Self::Rules => "读取规则（GET /rules）".into(),
            Self::Version => "读取核心版本（GET /version）".into(),
        }
    }

    pub(super) fn run(self, pid: u32) -> Result<Value, String> {
        match self {
            Self::Groups => groups(pid),
            Self::Histories => client(pid).get("/proxies", NORMAL, protocol::histories),
            Self::Select(group, name) => select(pid, &group, &name),
            Self::Delay(name) => {
                let path = format!("/proxies/{}/delay?timeout={DELAY_MS}", segment(&name));
                client(pid).get(&path, PROBE, |data| {
                    protocol::delay(&data["delay"]).ok_or_else(|| format!("控制器未返回有效延迟（delay={}）", data["delay"]))
                })
            }
            Self::GroupDelay(name) => {
                let path = format!("/group/{}/delay?timeout={DELAY_MS}", segment(&name));
                client(pid).get(&path, PROBE, protocol::group_delays)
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
    pub(super) error: Option<String>,
}

impl Feed {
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
            }
        }
        if let Some(err_rx) = &self.err_rx {
            while let Ok(why) = err_rx.try_recv() {
                self.error = Some(why);
            }
        }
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
