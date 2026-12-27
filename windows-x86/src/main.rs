//! FlClash32: a native Win32 shell for 32-bit Windows.
//!
//! Flutter has no ia32 desktop target, so the official GUI cannot be built for
//! 32-bit Windows at all. This shell covers the minimum usable set on top of
//! the Concord core (`concord.exe` beside this executable): import a
//! subscription or a local profile, start/stop the core, toggle the system
//! proxy, and switch rule/global/direct through the core's REST API.
//! Everything targets i686 with an SSE2 ceiling so every Xeon E5 runs it.

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {
    eprintln!("FlClash32 only builds for Windows (i686-pc-windows-msvc).");
}

#[cfg(windows)]
fn main() {
    app::run();
}

#[cfg(windows)]
mod app {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::ptr::{null, null_mut};
    use std::sync::Mutex;
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{GetStockObject, UpdateWindow, DEFAULT_GUI_FONT};
    use windows_sys::Win32::Networking::WinInet::{
        InternetCloseHandle, InternetOpenUrlW, InternetOpenW, InternetReadFile,
        InternetSetOptionW, INTERNET_FLAG_RELOAD, INTERNET_OPEN_TYPE_PRECONFIG,
        INTERNET_OPTION_REFRESH, INTERNET_OPTION_SETTINGS_CHANGED,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
        HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD, REG_SZ,
    };
    use windows_sys::Win32::UI::Controls::Dialogs::{GetOpenFileNameW, OPENFILENAMEW};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        GetWindowTextW, KillTimer, LoadCursorW, MessageBoxW, PostMessageW, PostQuitMessage,
        RegisterClassW, SendMessageW, SetTimer, SetWindowTextW, ShowWindow, TranslateMessage,
        IDC_ARROW, MSG, WNDCLASSW,
    };

    const MIXED_PORT: u16 = 7890;
    const CONTROLLER: &str = "127.0.0.1:9090";
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    // Window styles and messages, spelled out so the feature list stays small.
    const WS_CHILD: u32 = 0x4000_0000;
    const WS_VISIBLE: u32 = 0x1000_0000;
    const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000;
    const WS_BORDER: u32 = 0x0080_0000;
    const WS_VSCROLL: u32 = 0x0020_0000;
    const WS_TABSTOP: u32 = 0x0001_0000;
    const WS_EX_CLIENTEDGE: u32 = 0x0000_0200;
    const ES_AUTOHSCROLL: u32 = 0x0080;
    const ES_MULTILINE: u32 = 0x0004;
    const ES_READONLY: u32 = 0x0800;
    const ES_AUTOVSCROLL: u32 = 0x0040;
    const BS_DEFPUSHBUTTON: u32 = 0x0001;
    const BS_AUTOCHECKBOX: u32 = 0x0003;
    const CBS_DROPDOWNLIST: u32 = 0x0003;
    const WM_DESTROY: u32 = 0x0002;
    const WM_CLOSE: u32 = 0x0010;
    const WM_ENDSESSION: u32 = 0x0016;
    const WM_SETFONT: u32 = 0x0030;
    const WM_COMMAND: u32 = 0x0111;
    const WM_TIMER: u32 = 0x0113;
    const WM_APP: u32 = 0x8000;
    const WM_IMPORT_DONE: u32 = WM_APP + 1;
    const BM_GETCHECK: u32 = 0x00F0;
    const BM_SETCHECK: u32 = 0x00F1;
    const CB_ADDSTRING: u32 = 0x0143;
    const CB_GETCURSEL: u32 = 0x0147;
    const CB_SETCURSEL: u32 = 0x014E;
    const CBN_SELCHANGE: u32 = 1;
    const EM_SETSEL: u32 = 0x00B1;
    const EM_SCROLLCARET: u32 = 0x00B7;
    const MB_OK: u32 = 0x0000;
    const MB_YESNO: u32 = 0x0004;
    const MB_ICONERROR: u32 = 0x0010;
    const MB_ICONQUESTION: u32 = 0x0020;
    const MB_ICONINFORMATION: u32 = 0x0040;
    const IDYES: i32 = 6;
    const SW_SHOW: i32 = 5;
    const COLOR_WINDOW: i32 = 5;

    const ID_URL: usize = 101;
    const ID_IMPORT: usize = 102;
    const ID_FILE: usize = 103;
    const ID_START: usize = 104;
    const ID_PROXY: usize = 105;
    const ID_MODE: usize = 106;
    const ID_STATUS: usize = 107;
    const ID_LOG: usize = 108;
    const ID_PROFILE: usize = 109;
    const TIMER_ID: usize = 1;

    const MODES: [&str; 3] = ["rule", "global", "direct"];
    const MODE_LABELS: [&str; 3] = ["规则", "全局", "直连"];

    struct App {
        window: usize,
        url: usize,
        start: usize,
        proxy: usize,
        mode: usize,
        status: usize,
        profile_label: usize,
        log: usize,
        core: Option<Child>,
        profile: Option<PathBuf>,
        proxy_on: bool,
        saved_proxy: Option<(Option<u32>, Option<String>)>,
        last_log: String,
        last_status: String,
    }

    thread_local! {
        static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    }
    static IMPORT_RESULT: Mutex<Option<Result<PathBuf, String>>> = Mutex::new(None);

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn hwnd(value: usize) -> HWND {
        value as HWND
    }

    fn base_dir() -> PathBuf {
        match std::env::var_os("APPDATA") {
            Some(appdata) => PathBuf::from(appdata).join("FlClash32"),
            None => exe_dir().join("FlClash32-data"),
        }
    }

    fn exe_dir() -> PathBuf {
        std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."))
    }

    fn core_exe() -> PathBuf {
        exe_dir().join("concord.exe")
    }

    fn runtime_config() -> PathBuf {
        base_dir().join("config.yaml")
    }

    fn core_home() -> PathBuf {
        base_dir().join("home")
    }

    fn log_path() -> PathBuf {
        base_dir().join("core.log")
    }

    pub fn run() {
        let _ = std::fs::create_dir_all(base_dir().join("profiles"));
        let _ = std::fs::create_dir_all(core_home());
        unsafe {
            let instance = GetModuleHandleW(null());
            let class = wide("FlClash32Window");
            let mut window_class: WNDCLASSW = std::mem::zeroed();
            window_class.lpfnWndProc = Some(window_proc);
            window_class.hInstance = instance;
            window_class.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
            window_class.hbrBackground = ((COLOR_WINDOW + 1) as usize) as *mut c_void;
            window_class.lpszClassName = class.as_ptr();
            if RegisterClassW(&window_class) == 0 {
                return;
            }
            let title = wide("FlClash32（32 位）");
            let window = CreateWindowExW(
                0,
                class.as_ptr(),
                title.as_ptr(),
                WS_OVERLAPPEDWINDOW,
                100,
                100,
                760,
                560,
                null_mut(),
                null_mut(),
                instance,
                null(),
            );
            if window.is_null() {
                return;
            }
            build_controls(window, instance);
            ShowWindow(window, SW_SHOW);
            UpdateWindow(window);
            SetTimer(window, TIMER_ID, 1000, None);
            let mut message: MSG = std::mem::zeroed();
            while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }

    unsafe fn control(
        parent: HWND,
        instance: HINSTANCE,
        class: &str,
        text: &str,
        style: u32,
        ex_style: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        id: usize,
    ) -> usize {
        let class = wide(class);
        let text = wide(text);
        let handle = CreateWindowExW(
            ex_style,
            class.as_ptr(),
            text.as_ptr(),
            WS_CHILD | WS_VISIBLE | style,
            x,
            y,
            width,
            height,
            parent,
            id as *mut c_void,
            instance,
            null(),
        );
        let font = GetStockObject(DEFAULT_GUI_FONT);
        SendMessageW(handle, WM_SETFONT, font as WPARAM, 1);
        handle as usize
    }

    unsafe fn build_controls(window: HWND, instance: HINSTANCE) {
        control(window, instance, "STATIC", "订阅链接：", 0, 0, 12, 14, 72, 20, 0);
        let url = control(
            window, instance, "EDIT", "", ES_AUTOHSCROLL | WS_TABSTOP, WS_EX_CLIENTEDGE,
            88, 10, 500, 24, ID_URL,
        );
        control(
            window, instance, "BUTTON", "导入订阅", WS_TABSTOP, 0,
            596, 10, 84, 24, ID_IMPORT,
        );
        control(
            window, instance, "BUTTON", "导入本地配置…", WS_TABSTOP, 0,
            88, 44, 120, 26, ID_FILE,
        );
        let profile_label = control(
            window, instance, "STATIC", "未导入配置", 0, 0, 216, 48, 464, 20, ID_PROFILE,
        );
        let start = control(
            window, instance, "BUTTON", "启动核心", BS_DEFPUSHBUTTON | WS_TABSTOP, 0,
            12, 84, 100, 28, ID_START,
        );
        let proxy = control(
            window, instance, "BUTTON", "系统代理", BS_AUTOCHECKBOX | WS_TABSTOP, 0,
            128, 86, 92, 24, ID_PROXY,
        );
        control(window, instance, "STATIC", "模式：", 0, 0, 236, 88, 44, 20, 0);
        let mode = control(
            window, instance, "COMBOBOX", "", CBS_DROPDOWNLIST | WS_TABSTOP, 0,
            282, 84, 96, 120, ID_MODE,
        );
        for label in MODE_LABELS {
            let label = wide(label);
            SendMessageW(hwnd(mode), CB_ADDSTRING, 0, label.as_ptr() as LPARAM);
        }
        SendMessageW(hwnd(mode), CB_SETCURSEL, 0, 0);
        let status = control(
            window, instance, "STATIC", "核心：已停止", 0, 0, 12, 122, 668, 20, ID_STATUS,
        );
        let log = control(
            window,
            instance,
            "EDIT",
            "",
            ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL | WS_VSCROLL | WS_BORDER,
            WS_EX_CLIENTEDGE,
            12,
            148,
            716,
            356,
            ID_LOG,
        );
        let mut app = App {
            window: window as usize,
            url,
            start,
            proxy,
            mode,
            status,
            profile_label,
            log,
            core: None,
            profile: None,
            proxy_on: false,
            saved_proxy: None,
            last_log: String::new(),
            last_status: String::new(),
        };
        restore_state(&mut app);
        APP.with(|slot| *slot.borrow_mut() = Some(app));
        refresh(true);
    }

    fn state_path() -> PathBuf {
        base_dir().join("state.txt")
    }

    fn restore_state(app: &mut App) {
        let Ok(text) = std::fs::read_to_string(state_path()) else {
            return;
        };
        for line in text.lines() {
            if let Some(url) = line.strip_prefix("url=") {
                set_text(app.url, url);
            }
            if let Some(profile) = line.strip_prefix("profile=") {
                let path = PathBuf::from(profile);
                if path.is_file() {
                    app.profile = Some(path);
                }
            }
        }
        if let Some(profile) = &app.profile {
            set_text(app.profile_label, &format!("配置：{}", profile.display()));
        }
    }

    fn save_state(app: &App) {
        let url = get_text(app.url);
        let profile = app
            .profile
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_default();
        let _ = std::fs::write(state_path(), format!("url={url}\nprofile={profile}\n"));
    }

    fn set_text(handle: usize, text: &str) {
        let text = wide(text);
        unsafe { SetWindowTextW(hwnd(handle), text.as_ptr()) };
    }

    fn get_text(handle: usize) -> String {
        let mut buffer = vec![0u16; 8192];
        let len = unsafe {
            GetWindowTextW(hwnd(handle), buffer.as_mut_ptr(), buffer.len() as i32)
        };
        if len <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buffer[..len as usize])
    }

    fn message_box(window: usize, text: &str, style: u32) -> i32 {
        let text = wide(text);
        let caption = wide("FlClash32");
        unsafe { MessageBoxW(hwnd(window), text.as_ptr(), caption.as_ptr(), style) }
    }

    unsafe extern "system" fn window_proc(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match message {
            WM_COMMAND => {
                let id = wparam & 0xFFFF;
                let notify = (wparam >> 16) & 0xFFFF;
                on_command(id, notify as u32);
                0
            }
            WM_TIMER => {
                refresh(false);
                0
            }
            WM_IMPORT_DONE => {
                on_import_done();
                0
            }
            WM_CLOSE => {
                let running = APP.with(|slot| {
                    slot.borrow()
                        .as_ref()
                        .is_some_and(|app| app.core.is_some())
                });
                if running
                    && message_box(
                        window as usize,
                        "核心正在运行，退出将停止核心并恢复系统代理。继续退出？",
                        MB_YESNO | MB_ICONQUESTION,
                    ) != IDYES
                {
                    return 0;
                }
                DestroyWindow(window);
                0
            }
            WM_ENDSESSION => {
                if wparam != 0 {
                    cleanup();
                }
                0
            }
            WM_DESTROY => {
                KillTimer(window, TIMER_ID);
                cleanup();
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(window, message, wparam, lparam),
        }
    }

    fn on_command(id: usize, notify: u32) {
        match id {
            ID_IMPORT => import_subscription(),
            ID_FILE => import_file(),
            ID_START => toggle_core(),
            ID_PROXY => toggle_proxy(),
            ID_MODE if notify == CBN_SELCHANGE => change_mode(),
            _ => {}
        }
    }

    fn cleanup() {
        APP.with(|slot| {
            if let Some(app) = slot.borrow_mut().as_mut() {
                if app.proxy_on {
                    restore_proxy(app);
                }
                stop_core(app);
                save_state(app);
            }
        });
    }

    fn import_subscription() {
        let (window, url) = APP.with(|slot| {
            let slot = slot.borrow();
            let app = slot.as_ref().expect("app");
            (app.window, get_text(app.url).trim().to_string())
        });
        if url.is_empty() {
            message_box(window, "先填订阅链接。", MB_OK | MB_ICONINFORMATION);
            return;
        }
        set_status("正在下载订阅…");
        std::thread::spawn(move || {
            let result = download(&url).and_then(|bytes| store_subscription(&bytes));
            *IMPORT_RESULT.lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
            unsafe { PostMessageW(hwnd(window), WM_IMPORT_DONE, 0, 0) };
        });
    }

    fn on_import_done() {
        let result = IMPORT_RESULT
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        match result {
            Some(Ok(path)) => adopt_profile(path, "订阅已导入。点“启动核心”。"),
            Some(Err(why)) => {
                let window = APP.with(|slot| slot.borrow().as_ref().map_or(0, |app| app.window));
                message_box(window, &format!("订阅导入失败：{why}"), MB_OK | MB_ICONERROR);
                refresh(true);
            }
            None => {}
        }
    }

    /// WinINET does HTTPS with the system store; no TLS stack ships in the shell.
    fn download(url: &str) -> Result<Vec<u8>, String> {
        unsafe {
            let agent = wide("FlClash32/0.9.7");
            let session = InternetOpenW(
                agent.as_ptr(),
                INTERNET_OPEN_TYPE_PRECONFIG,
                null(),
                null(),
                0,
            );
            if session.is_null() {
                return Err("WinINET 初始化失败".into());
            }
            let url_wide = wide(url);
            let request = InternetOpenUrlW(
                session,
                url_wide.as_ptr(),
                null(),
                0,
                INTERNET_FLAG_RELOAD,
                0,
            );
            if request.is_null() {
                InternetCloseHandle(session);
                return Err("打开订阅链接失败（检查链接与网络）".into());
            }
            let mut body = Vec::new();
            let mut chunk = [0u8; 16384];
            let mut failed = false;
            loop {
                let mut read = 0u32;
                let ok = InternetReadFile(
                    request,
                    chunk.as_mut_ptr().cast::<c_void>(),
                    chunk.len() as u32,
                    &mut read,
                );
                if ok == 0 {
                    failed = true;
                    break;
                }
                if read == 0 {
                    break;
                }
                body.extend_from_slice(&chunk[..read as usize]);
                if body.len() > 64 * 1024 * 1024 {
                    failed = true;
                    break;
                }
            }
            InternetCloseHandle(request);
            InternetCloseHandle(session);
            if failed {
                Err("下载订阅时中断".into())
            } else if body.is_empty() {
                Err("订阅返回为空".into())
            } else {
                Ok(body)
            }
        }
    }

    fn store_subscription(bytes: &[u8]) -> Result<PathBuf, String> {
        let text = String::from_utf8_lossy(bytes).into_owned();
        let trimmed = text.trim();
        if trimmed.starts_with('<') {
            return Err("订阅返回的是网页而不是配置".into());
        }
        let content = if looks_like_profile(trimmed) {
            text
        } else if let Some(decoded) = base64_decode(trimmed) {
            let decoded = String::from_utf8_lossy(&decoded).into_owned();
            if looks_like_profile(decoded.trim()) {
                decoded
            } else {
                // Not recognisable either way: keep it verbatim and let the
                // core's own check (`concord -t`) be the judge at start.
                text
            }
        } else {
            text
        };
        let path = base_dir().join("profiles").join("subscription.yaml");
        std::fs::write(&path, content).map_err(|e| e.to_string())?;
        Ok(path)
    }

    fn looks_like_profile(text: &str) -> bool {
        text.contains("proxies:") || text.contains("proxy-groups:") || text.contains("proxy-providers:")
    }

    fn base64_decode(text: &str) -> Option<Vec<u8>> {
        let mut table = [255u8; 256];
        for (value, byte) in b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
            .iter()
            .enumerate()
        {
            table[*byte as usize] = value as u8;
        }
        table[b'-' as usize] = 62;
        table[b'_' as usize] = 63;
        let mut out = Vec::new();
        let mut acc = 0u32;
        let mut bits = 0u32;
        for byte in text.bytes() {
            if byte.is_ascii_whitespace() || byte == b'=' {
                continue;
            }
            let value = table[byte as usize];
            if value == 255 {
                return None;
            }
            acc = (acc << 6) | u32::from(value);
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((acc >> bits) as u8);
            }
        }
        (!out.is_empty()).then_some(out)
    }

    fn import_file() {
        let window = APP.with(|slot| slot.borrow().as_ref().map_or(0, |app| app.window));
        let mut file = vec![0u16; 4096];
        let filter: Vec<u16> = "YAML 配置\0*.yaml;*.yml\0所有文件\0*.*\0\0"
            .encode_utf16()
            .collect();
        let title = wide("选择 config.yaml");
        let mut dialog: OPENFILENAMEW = unsafe { std::mem::zeroed() };
        dialog.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
        dialog.hwndOwner = hwnd(window);
        dialog.lpstrFilter = filter.as_ptr();
        dialog.lpstrFile = file.as_mut_ptr();
        dialog.nMaxFile = file.len() as u32;
        dialog.lpstrTitle = title.as_ptr();
        // OFN_PATHMUSTEXIST | OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR
        dialog.Flags = 0x0000_0800 | 0x0000_1000 | 0x0000_0008;
        if unsafe { GetOpenFileNameW(&mut dialog) } == 0 {
            return;
        }
        let end = file.iter().position(|&unit| unit == 0).unwrap_or(file.len());
        let source = PathBuf::from(String::from_utf16_lossy(&file[..end]));
        let name = source
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "imported.yaml".into());
        let target = base_dir().join("profiles").join(name);
        match std::fs::copy(&source, &target) {
            Ok(_) => adopt_profile(target, "本地配置已导入。点“启动核心”。"),
            Err(why) => {
                message_box(window, &format!("导入失败：{why}"), MB_OK | MB_ICONERROR);
            }
        }
    }

    fn adopt_profile(path: PathBuf, note: &str) {
        APP.with(|slot| {
            if let Some(app) = slot.borrow_mut().as_mut() {
                set_text(app.profile_label, &format!("配置：{}", path.display()));
                app.profile = Some(path);
                save_state(app);
            }
        });
        set_status(note);
        refresh(true);
    }

    /// Writes the runtime copy the core actually runs: the user's file is
    /// never touched. Top-level `mixed-port`, `external-controller` and
    /// `allow-lan` are pinned to what this shell drives, and a top-level
    /// `secret` is dropped (the controller stays on loopback only) so the
    /// mode switch can talk to it. Plain line handling only: flow-style
    /// top-level mappings and anchors are not understood.
    fn prepare_runtime(profile: &Path) -> Result<PathBuf, String> {
        let text = std::fs::read_to_string(profile).map_err(|e| e.to_string())?;
        let mut seen = [false; 3];
        let mut out = String::new();
        for line in text.lines() {
            let key = top_level_key(line);
            match key {
                Some("mixed-port") => {
                    seen[0] = true;
                    out.push_str(&format!("mixed-port: {MIXED_PORT}\n"));
                }
                Some("external-controller") => {
                    seen[1] = true;
                    out.push_str(&format!("external-controller: {CONTROLLER}\n"));
                }
                Some("allow-lan") => {
                    seen[2] = true;
                    out.push_str("allow-lan: false\n");
                }
                Some("secret") => {}
                _ => {
                    out.push_str(line);
                    out.push('\n');
                }
            }
        }
        let mut head = String::new();
        if !seen[0] {
            head.push_str(&format!("mixed-port: {MIXED_PORT}\n"));
        }
        if !seen[1] {
            head.push_str(&format!("external-controller: {CONTROLLER}\n"));
        }
        if !seen[2] {
            head.push_str("allow-lan: false\n");
        }
        let path = runtime_config();
        std::fs::write(&path, format!("{head}{out}")).map_err(|e| e.to_string())?;
        Ok(path)
    }

    fn top_level_key(line: &str) -> Option<&str> {
        if line.starts_with([' ', '\t', '#', '-']) {
            return None;
        }
        let (key, _) = line.split_once(':')?;
        let key = key.trim();
        (!key.is_empty() && !key.contains(char::is_whitespace)).then_some(key)
    }

    fn toggle_core() {
        // The message box pumps messages, so it must not run under the borrow:
        // the timer's refresh would borrow again and panic.
        let mut complaint: Option<(usize, String)> = None;
        APP.with(|slot| {
            let mut slot = slot.borrow_mut();
            let Some(app) = slot.as_mut() else { return };
            if app.core.is_some() {
                stop_core(app);
                if app.proxy_on {
                    set_proxy_checkbox(app, false);
                    restore_proxy(app);
                }
            } else if let Err(why) = start_core(app) {
                complaint = Some((app.window, why));
            }
        });
        if let Some((window, why)) = complaint {
            message_box(window, &why, MB_OK | MB_ICONERROR);
        }
        refresh(true);
    }

    fn start_core(app: &mut App) -> Result<(), String> {
        let profile = app
            .profile
            .clone()
            .ok_or("先导入订阅或本地配置。")?;
        let core = core_exe();
        if !core.is_file() {
            return Err(format!("同目录找不到核心：{}", core.display()));
        }
        let config = prepare_runtime(&profile)?;
        let home = core_home();
        let _ = std::fs::create_dir_all(&home);
        let check = Command::new(&core)
            .arg("-t")
            .arg("-c")
            .arg(&config)
            .arg("-d")
            .arg(&home)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("核心校验无法运行：{e}"))?;
        if !check.status.success() {
            let detail = String::from_utf8_lossy(&check.stdout).into_owned()
                + &String::from_utf8_lossy(&check.stderr);
            return Err(format!("配置校验未通过：\n{}", detail.trim()));
        }
        let log = std::fs::File::create(log_path()).map_err(|e| e.to_string())?;
        let log_err = log.try_clone().map_err(|e| e.to_string())?;
        let child = Command::new(&core)
            .arg("run")
            .arg("-c")
            .arg(&config)
            .arg("-d")
            .arg(&home)
            .current_dir(exe_dir())
            .stdin(Stdio::null())
            .stdout(log)
            .stderr(log_err)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("核心启动失败：{e}"))?;
        app.core = Some(child);
        app.last_log.clear();
        Ok(())
    }

    fn stop_core(app: &mut App) {
        if let Some(mut child) = app.core.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn set_proxy_checkbox(app: &App, checked: bool) {
        unsafe {
            SendMessageW(hwnd(app.proxy), BM_SETCHECK, usize::from(checked), 0);
        }
    }

    fn toggle_proxy() {
        let mut complaint: Option<(usize, &'static str, u32)> = None;
        APP.with(|slot| {
            let mut slot = slot.borrow_mut();
            let Some(app) = slot.as_mut() else { return };
            let checked =
                unsafe { SendMessageW(hwnd(app.proxy), BM_GETCHECK, 0, 0) } == 1;
            if checked {
                if app.core.is_none() {
                    set_proxy_checkbox(app, false);
                    complaint = Some((app.window, "先启动核心，再开系统代理。", MB_ICONINFORMATION));
                    return;
                }
                app.saved_proxy = Some(read_proxy());
                if write_proxy(Some(1), Some(&format!("127.0.0.1:{MIXED_PORT}"))) {
                    app.proxy_on = true;
                } else {
                    set_proxy_checkbox(app, false);
                    complaint = Some((app.window, "写系统代理失败。", MB_ICONERROR));
                }
            } else {
                restore_proxy(app);
            }
        });
        if let Some((window, text, icon)) = complaint {
            message_box(window, text, MB_OK | icon);
        }
        refresh(true);
    }

    fn restore_proxy(app: &mut App) {
        if !app.proxy_on {
            return;
        }
        let (enable, server) = app.saved_proxy.take().unwrap_or((None, None));
        write_proxy(enable, server.as_deref());
        app.proxy_on = false;
    }

    struct RegKey(*mut c_void);

    impl Drop for RegKey {
        fn drop(&mut self) {
            unsafe { RegCloseKey(self.0) };
        }
    }

    fn internet_settings() -> Option<RegKey> {
        let path = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings");
        let mut key: *mut c_void = null_mut();
        let status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                path.as_ptr(),
                0,
                KEY_READ | KEY_WRITE,
                &mut key,
            )
        };
        (status == ERROR_SUCCESS).then_some(RegKey(key))
    }

    fn read_proxy() -> (Option<u32>, Option<String>) {
        let Some(key) = internet_settings() else {
            return (None, None);
        };
        (read_dword(&key, "ProxyEnable"), read_string(&key, "ProxyServer"))
    }

    fn read_dword(key: &RegKey, name: &str) -> Option<u32> {
        let name = wide(name);
        let mut value = 0u32;
        let mut size = 4u32;
        let status = unsafe {
            RegQueryValueExW(
                key.0,
                name.as_ptr(),
                null_mut(),
                null_mut(),
                (&mut value as *mut u32).cast::<u8>(),
                &mut size,
            )
        };
        (status == ERROR_SUCCESS && size == 4).then_some(value)
    }

    fn read_string(key: &RegKey, name: &str) -> Option<String> {
        let name = wide(name);
        let mut size = 0u32;
        let status = unsafe {
            RegQueryValueExW(key.0, name.as_ptr(), null_mut(), null_mut(), null_mut(), &mut size)
        };
        if status != ERROR_SUCCESS || size == 0 {
            return None;
        }
        let mut buffer = vec![0u8; size as usize];
        let status = unsafe {
            RegQueryValueExW(
                key.0,
                name.as_ptr(),
                null_mut(),
                null_mut(),
                buffer.as_mut_ptr(),
                &mut size,
            )
        };
        if status != ERROR_SUCCESS {
            return None;
        }
        let units: Vec<u16> = buffer[..size as usize]
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        let end = units.iter().position(|&unit| unit == 0).unwrap_or(units.len());
        Some(String::from_utf16_lossy(&units[..end]))
    }

    fn write_proxy(enable: Option<u32>, server: Option<&str>) -> bool {
        let Some(key) = internet_settings() else {
            return false;
        };
        let ok_enable = match enable {
            Some(value) => set_value(&key, "ProxyEnable", REG_DWORD, &value.to_le_bytes()),
            None => delete_value(&key, "ProxyEnable"),
        };
        let ok_server = match server {
            Some(value) => {
                let bytes: Vec<u8> = wide(value)
                    .iter()
                    .flat_map(|unit| unit.to_le_bytes())
                    .collect();
                set_value(&key, "ProxyServer", REG_SZ, &bytes)
            }
            None => delete_value(&key, "ProxyServer"),
        };
        unsafe {
            InternetSetOptionW(null(), INTERNET_OPTION_SETTINGS_CHANGED, null(), 0);
            InternetSetOptionW(null(), INTERNET_OPTION_REFRESH, null(), 0);
        }
        ok_enable && ok_server
    }

    fn set_value(key: &RegKey, name: &str, kind: u32, data: &[u8]) -> bool {
        let name = wide(name);
        let status = unsafe {
            RegSetValueExW(key.0, name.as_ptr(), 0, kind, data.as_ptr(), data.len() as u32)
        };
        status == ERROR_SUCCESS
    }

    fn delete_value(key: &RegKey, name: &str) -> bool {
        let name = wide(name);
        // ERROR_FILE_NOT_FOUND (2) means the value was already absent.
        let status = unsafe { RegDeleteValueW(key.0, name.as_ptr()) };
        status == ERROR_SUCCESS || status == 2
    }

    fn change_mode() {
        let (window, index, running) = APP.with(|slot| {
            let slot = slot.borrow();
            let app = slot.as_ref().expect("app");
            let index = unsafe { SendMessageW(hwnd(app.mode), CB_GETCURSEL, 0, 0) };
            (app.window, index, app.core.is_some())
        });
        if !running {
            return;
        }
        let Some(mode) = usize::try_from(index).ok().and_then(|i| MODES.get(i)) else {
            return;
        };
        let body = format!("{{\"mode\":\"{mode}\"}}");
        if http("PUT", "/configs", Some(&body)).is_none() {
            message_box(window, "模式切换失败（核心接口无响应）。", MB_OK | MB_ICONERROR);
        }
        refresh(true);
    }

    /// Plain HTTP/1.1 to the loopback controller; no TLS is involved.
    fn http(method: &str, path: &str, body: Option<&str>) -> Option<String> {
        let addr = CONTROLLER.parse().ok()?;
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(800)).ok()?;
        stream.set_read_timeout(Some(Duration::from_millis(1500))).ok()?;
        let body = body.unwrap_or("");
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {CONTROLLER}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(request.as_bytes()).ok()?;
        let mut response = String::new();
        stream.read_to_string(&mut response).ok()?;
        let (head, body) = response.split_once("\r\n\r\n")?;
        head.contains(" 200").then(|| body.to_string())
    }

    fn current_mode() -> Option<usize> {
        let body = http("GET", "/configs", None)?;
        let at = body.find("\"mode\"")?;
        let rest = &body[at..];
        MODES.iter().position(|mode| rest.contains(&format!("\"{mode}\"")))
    }

    fn set_status(text: &str) {
        APP.with(|slot| {
            if let Some(app) = slot.borrow_mut().as_mut() {
                set_text(app.status, text);
                app.last_status = text.to_string();
            }
        });
    }

    fn refresh(force: bool) {
        APP.with(|slot| {
            let mut slot = slot.borrow_mut();
            let Some(app) = slot.as_mut() else { return };
            let mut exited = false;
            if let Some(child) = app.core.as_mut() {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    exited = true;
                }
            }
            if exited {
                app.core = None;
                if app.proxy_on {
                    set_proxy_checkbox(app, false);
                    restore_proxy(app);
                }
            }
            let running = app.core.is_some();
            set_text(app.start, if running { "停止核心" } else { "启动核心" });
            let mode = if running { current_mode() } else { None };
            if let Some(mode) = mode {
                unsafe { SendMessageW(hwnd(app.mode), CB_SETCURSEL, mode, 0) };
            }
            let status = if running {
                format!(
                    "核心：运行中｜代理 127.0.0.1:{MIXED_PORT}｜模式 {}｜系统代理 {}",
                    mode.map_or("未知", |mode| MODE_LABELS[mode]),
                    if app.proxy_on { "开" } else { "关" }
                )
            } else {
                "核心：已停止".to_string()
            };
            if force || status != app.last_status {
                set_text(app.status, &status);
                app.last_status = status;
            }
            let tail = log_tail();
            if force || tail != app.last_log {
                set_text(app.log, &tail.replace('\n', "\r\n"));
                unsafe {
                    SendMessageW(hwnd(app.log), EM_SETSEL, usize::MAX, -1);
                    SendMessageW(hwnd(app.log), EM_SCROLLCARET, 0, 0);
                }
                app.last_log = tail;
            }
        });
    }

    fn log_tail() -> String {
        let Ok(bytes) = std::fs::read(log_path()) else {
            return String::new();
        };
        let start = bytes.len().saturating_sub(16 * 1024);
        String::from_utf8_lossy(&bytes[start..]).into_owned()
    }
}
