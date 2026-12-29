use super::controller::{Feed, Query};
use super::*;
use serde_json::{json, Value};
use windows_sys::Win32::UI::Shell::ShellExecuteW;

type Reply = Result<Value, String>;

// UI/bridge failures must stay visible after the notice is dismissed: keep the
// last ones and merge them into the tools-page log. Never store subscription
// URLs or tokens here; callers pass already-redacted reasons.
static ERRORS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

pub(super) fn record_error(source: &str, why: &str) {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() % 86400)
        .unwrap_or(0);
    let line = format!(
        "[{:02}:{:02}:{:02} UTC] {source}：{why}",
        stamp / 3600,
        stamp % 3600 / 60,
        stamp % 60
    );
    if let Ok(mut errors) = ERRORS.lock() {
        if errors.last() != Some(&line) {
            errors.push(line);
        }
        let excess = errors.len().saturating_sub(50);
        errors.drain(..excess);
    }
}

fn error_log() -> String {
    ERRORS.lock().map(|errors| errors.join("\n")).unwrap_or_default()
}

#[derive(Default)]
pub(super) struct Jobs {
    pending: Vec<(u32, String, Receiver<Reply>)>,
    traffic: Feed,
    memory: Feed,
}

const MAX_PENDING: usize = 24;

impl Jobs {
    fn start(&mut self, pid: u32, id: u32, query: Query) -> Reply {
        let label = query.label();
        if self.pending.len() >= MAX_PENDING
            || self.pending.iter().any(|(key, _, _)| *key == id)
        {
            return Err(format!(
                "{label}未发出：已有 {} 个请求正在处理（上限 {MAX_PENDING}），请稍后再试",
                self.pending.len()
            ));
        }
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new().spawn(move || {
            let _ = tx.send(query.run(pid));
        }).map_err(|why| format!("{label}未发出：无法创建请求线程（{why}）"))?;
        self.pending.push((id, label, rx));
        Ok(Value::Null)
    }

    fn completed(&mut self) -> Vec<Value> {
        let mut events = Vec::new();
        self.pending.retain(|(id, label, rx)| {
            let result = match rx.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => {
                    Err(format!("{label}已中断：请求线程提前结束（核心可能已停止或崩溃）"))
                }
            };
            let mut event = json!({"id":id});
            match result {
                Ok(data) => event["data"] = data,
                Err(why) => {
                    record_error(label, &why);
                    event["error"] = why.into();
                }
            }
            events.push(event);
            false
        });
        events
    }
}

fn with_app(f: impl FnOnce(&mut App) -> Reply) -> Reply {
    APP.with(|slot| {
        let mut slot = slot.try_borrow_mut().map_err(|_| "窗口正忙：上一操作尚未完成，请稍后再试")?;
        f(slot.as_mut().ok_or("窗口已关闭，操作未执行")?)
    })
}

fn connected_pid(app: &App) -> Option<u32> {
    app.core.as_ref().filter(|_| !app.checking).map(Child::id)
}

fn poll(app: &mut App) -> Reply {
    let pid = connected_pid(app);
    let profile = app.profile.as_ref().and_then(|path| path.file_name()).map(|s| s.to_string_lossy());
    let mut state = json!({
        "pid": pid, "running": pid.is_some(), "checking": app.checking,
        "mode": app.current_mode.map(|index| MODES[index]), "error": app.controller_error,
        "switching": app.requested_mode.is_some() || app.controller.as_ref().is_some_and(|(mode, _)| mode.is_some()),
        "proxy": app.proxy_on, "restoring": !app.proxy_on && app.saved_proxy.is_some(),
        "importing": app.import.is_some(), "profile": profile, "notice": app.notice.take(),
    });
    if let Some(pid) = pid {
        state["events"] = Value::Array(app.jobs.completed());
        state["traffic"] = app.jobs.traffic.sample(pid, "/traffic", &["up", "down", "upTotal", "downTotal"])
            .cloned().unwrap_or_default();
        state["memory"] = app.jobs.memory.sample(pid, "/memory", &["inuse"])
            .cloned().unwrap_or_default();
        state["feedErrors"] = json!({
            "traffic": app.jobs.traffic.error,
            "memory": app.jobs.memory.error,
        });
    }
    Ok(state)
}

fn profiles() -> Result<Vec<String>, String> {
    let path = base_dir().join("profiles");
    let dir = std::fs::read_dir(&path)
        .map_err(|err| format!("读取配置目录 {} 失败：{err}", path.display()))?;
    let mut files = Vec::new();
    for file in dir {
        let file = file.map_err(|err| format!("读取配置目录条目失败：{err}"))?;
        if file.file_type().map_err(|err| format!("读取配置 {} 类型失败：{err}", file.path().display()))?.is_file() {
            if let Ok(name) = file.file_name().into_string() { files.push(name); }
        }
    }
    files.sort();
    Ok(files)
}

fn field<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args[key].as_str().filter(|text| !text.is_empty() && !text.contains('\0'))
        .ok_or_else(|| format!("缺少有效参数：{key}"))
}

fn dispatch(method: &str, args: Value) -> Reply {
    match method {
        "init" => return with_app(|app| Ok(json!({
            "version": env!("CARGO_PKG_VERSION"), "url": app.subscription_url,
        }))),
        "poll" => return with_app(poll),
        "profiles" => return profiles().map(Value::from),
        "logTail" => {
            let errors = error_log();
            let core = log_tail();
            let text = if errors.is_empty() {
                core
            } else {
                format!("【界面/控制器错误】\n{errors}\n\n【核心日志】\n{core}")
            };
            return Ok(text.into());
        }
        "openProfiles" => {
            let dir = base_dir().join("profiles");
            let path: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
            let code = unsafe { ShellExecuteW(null_mut(), wide("open").as_ptr(), path.as_ptr(), null(), null(), SW_SHOW) };
            if code as isize <= 32 { return Err(format!("无法打开配置目录 {}（ShellExecute 返回 {}）", dir.display(), code as isize)); }
        }
        "useProfile" | "importUrl" | "importFile" => {
            with_app(|app| {
                if app.core.is_some() || app.import.is_some() { return Err("请先停止核心并等待导入完成".into()); }
                Ok(Value::Null)
            })?;
            match method {
                "importUrl" => import_subscription(field(&args, "url")?.to_string()),
                "importFile" => import_file(),
                _ => {
                    let name = field(&args, "name")?;
                    if !profiles()?.iter().any(|entry| entry == name) { return Err(format!("配置「{name}」已不存在，请刷新配置列表")); }
                    adopt_profile(base_dir().join("profiles").join(name));
                }
            }
        }
        "toggleCore" => {
            with_app(|app| {
                if app.import.is_some() { return Err("正在导入订阅".into()); }
                Ok(Value::Null)
            })?;
            toggle_core();
        }
        "toggleProxy" => toggle_proxy(),
        "setMode" => {
            let mode = field(&args, "mode")?;
            let index = MODES.iter().position(|item| *item == mode).ok_or("未知模式")?;
            with_app(|app| {
                connected_pid(app).ok_or("模式切换未发出：核心未连接（未运行或正在校验配置）")?;
                app.requested_mode = Some(index);
                Ok(Value::Null)
            })?;
            refresh(false);
        }
        _ => {
            let name = || field(&args, "name").map(str::to_string);
            let optional = |key: &str| {
                args[key].as_str()
                    .filter(|text| !text.is_empty() && !text.contains('\0'))
                    .map(str::to_string)
            };
            let query = match method {
                "groups" => Query::Groups,
                "histories" => Query::Histories,
                "select" => Query::Select(field(&args, "group")?.to_string(), name()?),
                "delay" => Query::Delay(
                    name()?, optional("testUrl"), optional("expectedStatus"),
                ),
                "groupDelay" => Query::GroupDelay(
                    name()?,
                    args["count"].as_u64().unwrap_or(1).clamp(1, 1000) as usize,
                    optional("testUrl"),
                    optional("expectedStatus"),
                ),
                "rules" => Query::Rules,
                "version" => Query::Version,
                _ => return Err(format!("不支持的操作：{method}")),
            };
            let id = args["id"].as_u64().and_then(|id| u32::try_from(id).ok()).ok_or("无效请求编号")?;
            return with_app(|app| {
                let pid = connected_pid(app).ok_or_else(|| format!("{}未发出：核心未连接（未运行或正在校验配置）", query.label()))?;
                app.jobs.start(pid, id, query)
            });
        }
    }
    Ok(Value::Null)
}

pub(super) fn call(method: &str, args: &str) -> String {
    let result = serde_json::from_str(args)
        .map_err(|why| format!("{method} 参数无效：{why}"))
        .and_then(|args| dispatch(method, args));
    if let Err(why) = &result {
        record_error(method, why);
    }
    match result {
        Ok(data) => format!("{{\"data\":{data}}}"),
        Err(why) => json!({"error":why}).to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unrecognized_calls_and_invalid_arguments_do_not_start_jobs() {
        assert!(dispatch("http", json!({"url":"/configs"})).is_err());
        assert!(dispatch("setMode", json!({"mode":"unknown"})).is_err());
        assert!(dispatch("delay", json!({"id":0,"name":42})).is_err());
        assert!(call("poll", "{").contains("error"));
    }
}
