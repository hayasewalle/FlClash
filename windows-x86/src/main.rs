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
    use std::ffi::{c_void, OsString};
    use std::io::{Read, Seek, SeekFrom, Write};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::ptr::{null, null_mut};
    use std::sync::mpsc::{self, Receiver, TryRecvError};
    use std::time::{Duration, Instant, SystemTime};

    use windows_sys::Win32::Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM,
    };
    use windows_sys::Win32::Graphics::Gdi::{GetStockObject, UpdateWindow, DEFAULT_GUI_FONT};
    use windows_sys::Win32::Networking::WinInet::{
        HttpOpenRequestW, HttpQueryInfoW, HttpSendRequestW, InternetCloseHandle, InternetConnectW,
        InternetOpenUrlW, InternetOpenW, InternetReadFile, InternetSetOptionW,
        HTTP_QUERY_FLAG_NUMBER, HTTP_QUERY_STATUS_CODE, INTERNET_FLAG_NO_AUTH,
        INTERNET_FLAG_NO_AUTO_REDIRECT, INTERNET_FLAG_NO_CACHE_WRITE, INTERNET_FLAG_NO_COOKIES,
        INTERNET_FLAG_NO_UI, INTERNET_FLAG_RELOAD, INTERNET_OPEN_TYPE_DIRECT,
        INTERNET_OPEN_TYPE_PRECONFIG, INTERNET_OPTION_CONNECT_TIMEOUT, INTERNET_OPTION_HTTP_DECODING,
        INTERNET_OPTION_RECEIVE_TIMEOUT, INTERNET_OPTION_REFRESH, INTERNET_OPTION_SEND_TIMEOUT,
        INTERNET_OPTION_SETTINGS_CHANGED, INTERNET_SERVICE_HTTP,
    };
    use windows_sys::Win32::Storage::FileSystem::MoveFileW;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
        HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD, REG_SZ,
    };
    use windows_sys::Win32::UI::Controls::Dialogs::{
        CommDlgExtendedError, GetOpenFileNameW, OPENFILENAMEW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        GetWindowTextLengthW, GetWindowTextW, KillTimer, LoadCursorW, MessageBoxW, PostQuitMessage,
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
    const PROXY_NAMES: [&str; 3] = ["ProxyEnable", "ProxyServer", "ProxyOverride"];
    type ProxySnapshot = [Option<(u32, Vec<u8>)>; 3];
    type ControllerJob = (Option<usize>, Receiver<Result<usize, String>>);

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
        checking: bool,
        import: Option<Receiver<Result<Vec<u8>, String>>>,
        controller: Option<ControllerJob>,
        requested_mode: Option<usize>,
        current_mode: Option<usize>,
        controller_error: Option<String>,
        profile: Option<PathBuf>,
        proxy_on: bool,
        saved_proxy: Option<ProxySnapshot>,
        last_log: String,
        last_status: String,
    }

    thread_local! {
        static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn hwnd(value: usize) -> HWND {
        value as HWND
    }

    fn base_dir() -> PathBuf {
        match std::env::var_os("APPDATA").filter(|path| Path::new(path).is_absolute()) {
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

    fn geo_candidate(bundled: &str, name: &str) -> bool {
        name.eq_ignore_ascii_case(bundled)
            || (bundled == "geoip.metadb"
                && (name.eq_ignore_ascii_case("Country.mmdb") || name.eq_ignore_ascii_case("geoip.db")))
    }

    fn has_geo(home: &Path, bundled: &str) -> std::io::Result<bool> {
        for entry in std::fs::read_dir(home)? {
            let entry = entry?;
            if entry.file_name().to_str().is_some_and(|name| geo_candidate(bundled, name))
                && !entry.file_type()?.is_dir()
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn seed_geo(package: &Path, home: &Path, name: &str) -> std::io::Result<()> {
        if has_geo(home, name)? {
            return Ok(());
        }
        let mut source = match std::fs::File::open(package.join(name)) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let temp = home.join(format!(".{name}.{stamp}.tmp"));
        let mut output = std::fs::File::create_new(&temp)?;
        let result = (|| {
            std::io::copy(&mut source, &mut output)?;
            output.sync_all()?;
            drop(output);
            if has_geo(home, name)? {
                return std::fs::remove_file(&temp);
            }
            // Unlike std::fs::rename, MoveFileW never replaces a racing destination.
            let wide_path = |path: &Path| path.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
            let from = wide_path(&temp);
            let to = wide_path(&home.join(name));
            if unsafe { MoveFileW(from.as_ptr(), to.as_ptr()) } == 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        result
    }

    fn log_path() -> PathBuf {
        base_dir().join("core.log")
    }

    pub fn run() {
        let dir = base_dir();
        let lock = std::fs::create_dir_all(dir.join("profiles")).and_then(|()| {
            std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(0)
                .open(dir.join("instance.lock"))
        });
        let _lock = match lock {
            Ok(lock) => lock,
            Err(why) => {
                message_box(0, &format!("无法打开数据目录（可能已有实例运行）：{why}"), MB_OK | MB_ICONERROR);
                return;
            }
        };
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
            if SetTimer(window, TIMER_ID, 1000, None) == 0 {
                DestroyWindow(window);
                message_box(0, "无法创建核心状态监视定时器。", MB_OK | MB_ICONERROR);
                return;
            }
            let mut message: MSG = std::mem::zeroed();
            while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            let _ = cleanup();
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
        if !handle.is_null() {
            SendMessageW(handle, WM_SETFONT, font as WPARAM, 1);
        }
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
            window, instance, "STATIC", "核心：已停止", 0, 0, 12, 122, 716, 40, ID_STATUS,
        );
        let log = control(
            window,
            instance,
            "EDIT",
            "",
            ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL | WS_VSCROLL | WS_BORDER,
            WS_EX_CLIENTEDGE,
            12,
            168,
            716,
            336,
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
            checking: false,
            import: None,
            controller: None,
            requested_mode: None,
            current_mode: None,
            controller_error: None,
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
        let capacity = unsafe { GetWindowTextLengthW(hwnd(handle)) }.saturating_add(1);
        let mut buffer = vec![0u16; capacity as usize];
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
                on_import_done();
                refresh(false);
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
                if let Err(why) = cleanup() {
                    message_box(window as usize, &why, MB_OK | MB_ICONERROR);
                } else {
                    DestroyWindow(window);
                }
                0
            }
            WM_ENDSESSION => {
                if wparam != 0 {
                    let _ = cleanup();
                }
                0
            }
            WM_DESTROY => {
                KillTimer(window, TIMER_ID);
                let _ = cleanup();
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

    fn cleanup() -> Result<(), String> {
        APP.with(|slot| {
            if let Some(app) = slot.borrow_mut().as_mut() {
                let restored = restore_proxy(app);
                let stopped = stop_core(app);
                save_state(app);
                restored.and(stopped)?;
            }
            Ok(())
        })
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
        if APP.with(|slot| slot.borrow().as_ref().is_some_and(|app| app.import.is_some())) {
            return;
        }
        let (tx, rx) = mpsc::channel();
        match std::thread::Builder::new().spawn(move || {
            let _ = tx.send(download(&url).and_then(subscription_content));
        }) {
            Ok(_) => APP.with(|slot| slot.borrow_mut().as_mut().expect("app").import = Some(rx)),
            Err(why) => {
                message_box(window, &format!("无法启动订阅下载：{why}"), MB_OK | MB_ICONERROR);
            }
        }
    }

    fn on_import_done() {
        let result = APP.with(|slot| {
            let mut slot = slot.borrow_mut();
            let app = slot.as_mut()?;
            let result = match app.import.as_ref()?.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => Err("下载已中断".into()),
            };
            app.import = None;
            Some((app.window, result))
        });
        if let Some((window, result)) = result {
            match result.and_then(|bytes| store_subscription(&bytes)) {
                Ok(path) => adopt_profile(path),
                Err(why) => {
                    message_box(window, &format!("订阅导入失败：{why}"), MB_OK | MB_ICONERROR);
                }
            }
        }
    }

    struct InternetHandle(*mut c_void);

    impl InternetHandle {
        fn new(handle: *mut c_void) -> Result<Self, String> {
            if handle.is_null() {
                Err(std::io::Error::last_os_error().to_string())
            } else {
                Ok(Self(handle))
            }
        }

        fn option(&self, option: u32, value: u32) -> Result<(), String> {
            let ok = unsafe { InternetSetOptionW(self.0, option, (&value as *const u32).cast(), 4) };
            if ok == 0 { Err(std::io::Error::last_os_error().to_string()) } else { Ok(()) }
        }

        fn open(access: u32, timeout: u32) -> Result<Self, String> {
            let agent = wide(concat!("FlClash32/", env!("CARGO_PKG_VERSION")));
            let session = Self::new(unsafe { InternetOpenW(agent.as_ptr(), access, null(), null(), 0) })?;
            for option in [INTERNET_OPTION_CONNECT_TIMEOUT, INTERNET_OPTION_SEND_TIMEOUT, INTERNET_OPTION_RECEIVE_TIMEOUT] {
                session.option(option, timeout)?;
            }
            Ok(session)
        }

        fn status(&self) -> Result<u32, String> {
            let mut status = 0u32;
            let mut size = 4;
            let ok = unsafe {
                HttpQueryInfoW(self.0, HTTP_QUERY_STATUS_CODE | HTTP_QUERY_FLAG_NUMBER,
                    (&mut status as *mut u32).cast(), &mut size, null_mut())
            };
            if ok == 0 { Err(std::io::Error::last_os_error().to_string()) } else { Ok(status) }
        }

        fn read(&self, limit: usize, deadline: Instant) -> Result<Vec<u8>, String> {
            let mut body = Vec::new();
            let mut chunk = [0u8; 16384];
            loop {
                if Instant::now() >= deadline {
                    return Err("读取响应超时".into());
                }
                let mut read = 0;
                let ok = unsafe { InternetReadFile(self.0, chunk.as_mut_ptr().cast(), chunk.len() as u32, &mut read) };
                if ok == 0 {
                    return Err(std::io::Error::last_os_error().to_string());
                }
                if read == 0 {
                    return Ok(body);
                }
                if read as usize > limit - body.len() {
                    return Err("响应超过大小限制".into());
                }
                body.extend_from_slice(&chunk[..read as usize]);
            }
        }
    }

    impl Drop for InternetHandle {
        fn drop(&mut self) {
            unsafe { InternetCloseHandle(self.0) };
        }
    }

    fn download(url: &str) -> Result<Vec<u8>, String> {
        if !url.split_once("://").is_some_and(|(scheme, _)| {
            scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http")
        }) {
            return Err("订阅链接必须使用 HTTP 或 HTTPS".into());
        }
        let start = Instant::now();
        let session = InternetHandle::open(INTERNET_OPEN_TYPE_PRECONFIG, 15_000)?;
        session.option(INTERNET_OPTION_HTTP_DECODING, 1)?;
        let url = wide(url);
        let headers = wide("Accept-Encoding: gzip, deflate\r\n");
        let request = InternetHandle::new(unsafe {
            InternetOpenUrlW(session.0, url.as_ptr(), headers.as_ptr(), (headers.len() - 1) as u32,
                INTERNET_FLAG_RELOAD | INTERNET_FLAG_NO_CACHE_WRITE | INTERNET_FLAG_NO_UI, 0)
        })?;
        let status = request.status()?;
        if status != 200 {
            return Err(format!("订阅服务器返回 HTTP {status}"));
        }
        request.read(64 * 1024 * 1024, start + Duration::from_secs(60))
    }

    fn subscription_content(bytes: Vec<u8>) -> Result<Vec<u8>, String> {
        fn text(bytes: &[u8]) -> Result<&str, String> {
            std::str::from_utf8(bytes)
                .map(|text| text.trim_start_matches('\u{feff}').trim())
                .map_err(|_| "订阅不是 UTF-8 文本（或服务器返回了不支持的压缩格式）".into())
        }
        fn check(text: &str) -> Result<(), String> {
            if text.is_empty() || text.contains('\0') {
                return Err("订阅为空或包含二进制数据".into());
            }
            if text.starts_with('<') {
                return Err("订阅返回的是网页而不是配置".into());
            }
            Ok(())
        }
        let trimmed = text(&bytes)?;
        check(trimmed)?;
        if let Some(decoded) = base64_decode(trimmed) {
            if let Ok(trimmed) = text(&decoded) {
                if trimmed.starts_with('<') || trimmed.lines().any(|line| top_level_key(line.trim_start()).is_some()) {
                    check(trimmed)?;
                    return Ok(decoded);
                }
            }
        }
        Ok(bytes)
    }

    fn store_subscription(bytes: &[u8]) -> Result<PathBuf, String> {
        let path = base_dir().join("profiles").join("subscription.yaml");
        let temporary = base_dir().join("subscription.tmp");
        if let Err(why) = std::fs::write(&temporary, bytes).and_then(|()| std::fs::rename(&temporary, &path)) {
            let _ = std::fs::remove_file(temporary);
            return Err(why.to_string());
        }
        Ok(path)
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
        let mut padding = 0;
        for byte in text.bytes() {
            if byte.is_ascii_whitespace() {
                continue;
            }
            if byte == b'=' {
                padding += 1;
                if padding > 2 { return None; }
                continue;
            }
            if padding != 0 { return None; }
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
        (!out.is_empty() && bits != 6 && acc & ((1 << bits) - 1) == 0
            && (padding == 0 || padding * 2 == bits)).then_some(out)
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
            let error = unsafe { CommDlgExtendedError() };
            if error != 0 {
                message_box(window, &format!("无法选择配置文件（错误 {error:#x}）。"), MB_OK | MB_ICONERROR);
            }
            return;
        }
        let end = file.iter().position(|&unit| unit == 0).unwrap_or(file.len());
        let source = PathBuf::from(OsString::from_wide(&file[..end]));
        let Some(name) = source.file_name() else { return };
        let target = base_dir().join("profiles").join(name);
        if std::fs::canonicalize(&source).is_ok_and(|path| std::fs::canonicalize(&target).is_ok_and(|target| path == target)) {
            adopt_profile(target);
            return;
        }
        match std::fs::copy(&source, &target) {
            Ok(_) => adopt_profile(target),
            Err(why) => {
                message_box(window, &format!("导入失败：{why}"), MB_OK | MB_ICONERROR);
            }
        }
    }

    fn adopt_profile(path: PathBuf) {
        APP.with(|slot| {
            if let Some(app) = slot.borrow_mut().as_mut() {
                set_text(app.profile_label, &format!("配置：{}", path.display()));
                app.profile = Some(path);
                app.import = None;
                save_state(app);
            }
        });
        refresh(true);
    }

    fn prepare_runtime(profile: &Path) -> Result<PathBuf, String> {
        let text = std::fs::read_to_string(profile).map_err(|e| e.to_string())?;
        let path = runtime_config();
        std::fs::write(&path, rewrite_runtime(&text)?).map_err(|e| e.to_string())?;
        Ok(path)
    }

    fn rewrite_runtime(text: &str) -> Result<String, String> {
        let mut out = String::new();
        let mut root = None;
        let mut skipping = false;
        let mut started = false;
        let mut ended = false;
        let unsupported = "配置须为单文档 YAML 块映射；不支持复杂顶层键或顶层合并键。";
        let fixed = |indent: &str| {
            let mut fields = format!(
                "{indent}mixed-port: {MIXED_PORT}\n{indent}external-controller: {CONTROLLER}\n{indent}allow-lan: false\n"
            );
            fields
        };
        for line in text.strip_prefix('\u{feff}').unwrap_or(text).lines() {
            if line.contains(['\r', '\u{feff}', '\u{85}', '\u{2028}', '\u{2029}']) {
                return Err(unsupported.into());
            }
            let trimmed = line.trim_start_matches(' ');
            let indent = line.len() - trimmed.len();
            let token = line.split_ascii_whitespace().next().unwrap_or("");
            let blank = trimmed.trim().is_empty() || trimmed.starts_with('#');
            if !blank {
                if ended { return Err(unsupported.into()); }
                if indent == 0 && matches!(token, "---" | "...") {
                    let marker = line[3..].trim_start();
                    if (!marker.is_empty() && !marker.starts_with('#')) || (token == "---" && (started || root.is_some())) {
                        return Err(unsupported.into());
                    }
                    if token == "..." && root.is_none() {
                        out.push_str(&fixed(""));
                        root = Some(0);
                    }
                    started = true;
                    ended = token == "...";
                    skipping = false;
                } else {
                    let first = root.is_none();
                    let root_indent = *root.get_or_insert_with(|| {
                        out.push_str(&fixed(&line[..indent]));
                        indent
                    });
                    if indent < root_indent { return Err(unsupported.into()); }
                    if indent == root_indent && (first || token != "-") {
                        let key = top_level_key(trimmed).filter(|key| *key != "<<").ok_or(unsupported)?;
                        skipping = matches!(key, "mixed-port" | "external-controller" | "allow-lan" | "secret");
                    }
                    started = true;
                    if skipping { continue; }
                }
            } else if skipping && indent > root.unwrap_or(0) {
                continue;
            }
            out.push_str(line);
            out.push('\n');
        }
        if root.is_none() { out.push_str(&fixed("")); }
        Ok(out)
    }

    fn top_level_key(line: &str) -> Option<&str> {
        let delimiter = |rest: &str| {
            rest.strip_prefix(':').is_some_and(|after| after.is_empty() || after.starts_with([' ', '\t']))
        };
        if line.starts_with(['"', char::from(39)]) {
            let quote = line.chars().next()?;
            let (key, tail) = line[1..].split_once(quote)?;
            if quote == '"' && key.contains('\\') { return None; }
            return delimiter(tail.trim_start_matches([' ', '\t'])).then_some(key);
        }
        if line.starts_with(['[', '{', '?', ':', '!', '&', '*', '|', '>', '@', '`', '#', '%', '\t']) || line == "-" || line.starts_with("- ") {
            return None;
        }
        let (i, _) = line.match_indices(':').find(|(i, _)| delimiter(&line[*i..]))?;
        let key = line[..i].trim_end_matches([' ', '\t']);
        (!key.is_empty() && !key.contains(" #")).then_some(key)
    }

    fn toggle_core() {
        let complaint = APP.with(|slot| {
            let mut slot = slot.borrow_mut();
            let app = slot.as_mut()?;
            let result = if app.core.is_some() {
                let restored = restore_proxy(app);
                let stopped = stop_core(app);
                restored.and(stopped)
            } else {
                start_core(app)
            };
            result.err().map(|why| (app.window, why))
        });
        if let Some((window, why)) = complaint {
            message_box(window, &why, MB_OK | MB_ICONERROR);
        }
        refresh(true);
    }

    fn start_core(app: &mut App) -> Result<(), String> {
        let profile = app.profile.as_ref().ok_or("先导入订阅或本地配置。")?;
        let core = core_exe();
        if !core.is_file() {
            return Err(format!("同目录找不到核心：{}", core.display()));
        }
        prepare_runtime(profile)?;
        let home = core_home();
        std::fs::create_dir_all(&home).map_err(|e| format!("无法创建核心目录 {}：{e}", home.display()))?;
        let package = exe_dir();
        for name in ["geoip.metadb", "GeoSite.dat", "ASN.mmdb"] {
            seed_geo(&package, &home, name).map_err(|e| format!("预置地理数据 {name} 失败：{e}"))?;
        }
        app.core = Some(spawn_core(true)?);
        app.checking = true;
        Ok(())
    }

    fn spawn_core(check: bool) -> Result<Child, String> {
        let log = std::fs::File::create(log_path()).map_err(|e| e.to_string())?;
        let log_err = log.try_clone().map_err(|e| e.to_string())?;
        let mut command = Command::new(core_exe());
        command
            .arg(if check { "-t" } else { "run" })
            .arg("-c")
            .arg(runtime_config());
        if !check {
            command.arg("-d").arg(core_home());
        }
        command
            .current_dir(exe_dir())
            .stdin(Stdio::null())
            .stdout(log)
            .stderr(log_err)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("核心{}无法运行：{e}", if check { "校验" } else { "" }))
    }

    fn stop_core(app: &mut App) -> Result<(), String> {
        if let Some(child) = app.core.as_mut() {
            let stop = (|| -> std::io::Result<()> {
                if child.try_wait()?.is_none() {
                    if let Err(why) = child.kill() {
                        if child.try_wait()?.is_none() { return Err(why); }
                    } else {
                        child.wait()?;
                    }
                }
                Ok(())
            })();
            stop.map_err(|e| format!("无法停止核心：{e}"))?;
            clear_core(app);
        }
        Ok(())
    }

    fn clear_core(app: &mut App) {
        app.core = None;
        app.checking = false;
        app.controller = None;
        app.requested_mode = None;
        app.current_mode = None;
        app.controller_error = None;
    }

    fn set_proxy_checkbox(app: &App, checked: bool) {
        unsafe {
            SendMessageW(hwnd(app.proxy), BM_SETCHECK, usize::from(checked), 0);
        }
    }

    fn toggle_proxy() {
        let complaint = APP.with(|slot| {
            let mut slot = slot.borrow_mut();
            let app = slot.as_mut()?;
            let checked = unsafe { SendMessageW(hwnd(app.proxy), BM_GETCHECK, 0, 0) } == 1;
            let result = if checked { enable_proxy(app) } else { restore_proxy(app) };
            set_proxy_checkbox(app, app.proxy_on);
            result.err().map(|why| (app.window, why))
        });
        if let Some((window, why)) = complaint {
            message_box(window, &why, MB_OK | MB_ICONERROR);
        }
        refresh(true);
    }

    fn enable_proxy(app: &mut App) -> Result<(), String> {
        let Some(child) = app.core.as_ref().filter(|_| !app.checking) else {
            return Err("先启动核心，再开系统代理。".into());
        };
        if !owns_listener(child.id(), MIXED_PORT) {
            return Err("核心尚未监听代理端口，或端口已被其他程序占用。".into());
        }
        if app.proxy_on { return Ok(()); }
        restore_proxy(app)?;
        let key = internet_settings()?;
        app.saved_proxy = Some([
            read_value(&key, PROXY_NAMES[0])?,
            read_value(&key, PROXY_NAMES[1])?,
            read_value(&key, PROXY_NAMES[2])?,
        ]);
        let server: Vec<u8> = wide(&format!("127.0.0.1:{MIXED_PORT}"))
            .into_iter().flat_map(u16::to_le_bytes).collect();
        let write = write_value(&key, PROXY_NAMES[1], Some((REG_SZ, &server)))
            .and_then(|()| write_value(&key, PROXY_NAMES[2], None))
            .and_then(|()| write_value(&key, PROXY_NAMES[0], Some((REG_DWORD, &1u32.to_le_bytes()))))
            .and_then(|()| refresh_proxy());
        if let Err(why) = write {
            return Err(match restore_proxy(app) {
                Ok(()) => format!("设置系统代理失败：{why}"),
                Err(rollback) => format!("设置系统代理失败：{why}；{rollback}"),
            });
        }
        app.proxy_on = true;
        Ok(())
    }

    fn restore_proxy(app: &mut App) -> Result<(), String> {
        app.proxy_on = false;
        set_proxy_checkbox(app, false);
        let Some(saved) = app.saved_proxy.as_ref() else { return Ok(()) };
        let restore = (|| {
            let key = internet_settings()?;
            let mut result = Ok(());
            for (name, value) in PROXY_NAMES.into_iter().zip(saved) {
                let value = value.as_ref().map(|(kind, data)| (*kind, data.as_slice()));
                result = result.and(write_value(&key, name, value));
            }
            result.and(refresh_proxy())
        })();
        restore.map_err(|e| format!("恢复系统代理失败，将重试：{e}"))?;
        app.saved_proxy = None;
        Ok(())
    }

    struct RegKey(*mut c_void);

    impl Drop for RegKey {
        fn drop(&mut self) {
            unsafe { RegCloseKey(self.0) };
        }
    }

    fn registry_result(code: u32) -> Result<(), String> {
        if code == ERROR_SUCCESS { Ok(()) } else { Err(std::io::Error::from_raw_os_error(code as i32).to_string()) }
    }

    fn internet_settings() -> Result<RegKey, String> {
        let path = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings");
        let mut key = null_mut();
        let status = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, KEY_READ | KEY_WRITE, &mut key) };
        registry_result(status)?;
        Ok(RegKey(key))
    }

    fn read_value(key: &RegKey, name: &str) -> Result<Option<(u32, Vec<u8>)>, String> {
        let name = wide(name);
        let mut size = 0;
        let status = unsafe { RegQueryValueExW(key.0, name.as_ptr(), null(), null_mut(), null_mut(), &mut size) };
        if status == ERROR_FILE_NOT_FOUND { return Ok(None); }
        registry_result(status)?;
        for _ in 0..3 {
            if size > 1024 * 1024 { return Err("原代理设置过大，未修改注册表".into()); }
            let mut data = vec![0u8; size as usize];
            let mut kind = 0;
            let status = unsafe { RegQueryValueExW(key.0, name.as_ptr(), null(), &mut kind, data.as_mut_ptr(), &mut size) };
            if status == ERROR_MORE_DATA { continue; }
            if status == ERROR_FILE_NOT_FOUND { return Ok(None); }
            registry_result(status)?;
            data.truncate(size as usize);
            return Ok(Some((kind, data)));
        }
        Err("读取时系统代理设置反复变化，未修改注册表".into())
    }

    fn write_value(key: &RegKey, name: &str, value: Option<(u32, &[u8])>) -> Result<(), String> {
        let name = wide(name);
        match value {
            Some((kind, data)) => registry_result(unsafe {
                RegSetValueExW(key.0, name.as_ptr(), 0, kind, data.as_ptr(), data.len() as u32)
            }),
            None => match unsafe { RegDeleteValueW(key.0, name.as_ptr()) } {
                ERROR_FILE_NOT_FOUND => Ok(()),
                code => registry_result(code),
            },
        }
    }

    fn refresh_proxy() -> Result<(), String> {
        let mut result = Ok(());
        for option in [INTERNET_OPTION_SETTINGS_CHANGED, INTERNET_OPTION_REFRESH] {
            if unsafe { InternetSetOptionW(null(), option, null(), 0) } == 0 {
                result = Err(std::io::Error::last_os_error().to_string());
            }
        }
        result
    }

    fn owns_listener(pid: u32, port: u16) -> bool {
        use windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
        use windows_sys::Win32::NetworkManagement::IpHelper::{GetExtendedTcpTable, TCP_TABLE_OWNER_PID_LISTENER};
        const AF_INET: u32 = 2;
        let mut size = 0;
        if unsafe { GetExtendedTcpTable(null_mut(), &mut size, 0, AF_INET, TCP_TABLE_OWNER_PID_LISTENER, 0) } != ERROR_INSUFFICIENT_BUFFER {
            return false;
        }
        for _ in 0..3 {
            if !(4..=16 * 1024 * 1024).contains(&size) { return false; }
            let mut table = vec![0u32; (size as usize).div_ceil(4)];
            let code = unsafe { GetExtendedTcpTable(table.as_mut_ptr().cast(), &mut size, 0, AF_INET, TCP_TABLE_OWNER_PID_LISTENER, 0) };
            if code == ERROR_INSUFFICIENT_BUFFER { continue; }
            if code != ERROR_SUCCESS { return false; }
            let mut found = false;
            for row in table[1..].chunks_exact(6).take(table[0] as usize) {
                let [_, addr, bound, _, _, owner] = row else { return false };
                if u16::from_be(*bound as u16) != port || (*addr != 0 && addr.to_ne_bytes() != [127, 0, 0, 1]) { continue; }
                if *owner != pid { return false; }
                found = true;
            }
            return found;
        }
        false
    }

    fn change_mode() {
        APP.with(|slot| {
            let mut slot = slot.borrow_mut();
            let Some(app) = slot.as_mut() else { return };
            let index = unsafe { SendMessageW(hwnd(app.mode), CB_GETCURSEL, 0, 0) };
            if app.core.is_some() && !app.checking {
                app.requested_mode = usize::try_from(index).ok().filter(|i| *i < MODES.len());
            }
        });
        refresh(false);
    }

    fn controller_mode(pid: u32, mode: Option<usize>) -> Result<usize, String> {
        const CONTROLLER_PORT: u16 = 9090;
        if !owns_listener(pid, CONTROLLER_PORT) {
            return Err("核心尚未监听控制端口，或端口已被其他程序占用".into());
        }
        let session = InternetHandle::open(INTERNET_OPEN_TYPE_DIRECT, 1500)?;
        let host = wide("127.0.0.1");
        let connection = InternetHandle::new(unsafe {
            InternetConnectW(session.0, host.as_ptr(), CONTROLLER_PORT, null(), null(), INTERNET_SERVICE_HTTP, 0, 0)
        })?;
        let verb = wide(if mode.is_some() { "PATCH" } else { "GET" });
        let path = wide("/configs");
        let request = InternetHandle::new(unsafe {
            HttpOpenRequestW(connection.0, verb.as_ptr(), path.as_ptr(), null(), null(), null(),
                INTERNET_FLAG_RELOAD | INTERNET_FLAG_NO_CACHE_WRITE | INTERNET_FLAG_NO_UI
                    | INTERNET_FLAG_NO_AUTO_REDIRECT | INTERNET_FLAG_NO_AUTH | INTERNET_FLAG_NO_COOKIES, 0)
        })?;
        // PATCH changes general settings such as mode; PUT reloads a profile.
        let body = mode.map_or_else(String::new, |mode| format!("{{\"mode\":\"{}\"}}", MODES[mode]));
        let headers = wide("Content-Type: application/json\r\n");
        if mode.is_some() && !owns_listener(pid, CONTROLLER_PORT) {
            return Err("核心控制器已停止".into());
        }
        if unsafe { HttpSendRequestW(request.0, headers.as_ptr(), (headers.len() - 1) as u32,
            body.as_ptr().cast(), body.len() as u32) } == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let status = request.status()?;
        if !(200..300).contains(&status) { return Err(controller_http_error(status)); }
        if let Some(mode) = mode { return Ok(mode); }
        let bytes = request.read(1024 * 1024, Instant::now() + Duration::from_secs(3))?;
        parse_mode(&bytes).ok_or_else(|| "控制器没有返回已知的 mode".into())
    }

    fn controller_http_error(status: u32) -> String {
        let reason = match status {
            401 | 403 => "鉴权被拒绝",
            404 => "找不到配置接口",
            503 => "服务暂不可用，配置可能尚未应用",
            _ => "请求失败",
        };
        format!("{reason}（HTTP {status}）")
    }

    fn parse_mode(bytes: &[u8]) -> Option<usize> {
        let text = std::str::from_utf8(bytes).ok()?;
        for (at, key) in text.match_indices("\"mode\"") {
            let tail = &text[at + key.len()..];
            if let Some((value, _)) = tail.trim_start().strip_prefix(':').and_then(|tail| tail.trim_start().strip_prefix('"')).and_then(|tail| tail.split_once('"')) {
                return MODES.iter().position(|mode| value.eq_ignore_ascii_case(mode));
            }
        }
        None
    }

    fn controller_state(
        previous: Option<usize>,
        result: Result<usize, String>,
    ) -> (Option<usize>, Option<String>) {
        match result {
            Ok(index) => (Some(index), None),
            Err(why) => (previous, Some(why)),
        }
    }

    fn mode_status(mode: Option<usize>, error: Option<&str>) -> String {
        let label = mode.map_or("未知", |index| MODE_LABELS[index]);
        match error {
            Some(why) if mode.is_some() => format!("模式 {label}（控制器：{why}）"),
            Some(why) => format!("模式 {label}（{why}）"),
            None => format!("模式 {label}"),
        }
    }

    fn poll_controller(app: &mut App) -> Option<String> {
        let pid = app.core.as_ref().filter(|_| !app.checking)?.id();
        let mut complaint = None;
        if let Some((mode, rx)) = app.controller.as_ref() {
            let result = match rx.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => Err("请求已中断".into()),
            };
            (app.current_mode, app.controller_error) = controller_state(app.current_mode, result);
            if mode.is_some() {
                complaint = app.controller_error.as_ref().map(|why| format!("模式切换失败：{why}"));
            }
            app.controller = None;
        }
        let mode = app.requested_mode.take();
        let (tx, rx) = mpsc::channel();
        match std::thread::Builder::new().spawn(move || {
            let _ = tx.send(controller_mode(pid, mode));
        }) {
            Ok(_) => app.controller = Some((mode, rx)),
            Err(why) => {
                app.controller_error = Some(format!("无法创建控制器请求线程：{why}"));
                if mode.is_some() {
                    complaint = Some(format!("无法执行模式切换：{why}"));
                }
            }
        }
        if mode.is_none() || app.controller.is_none() {
            let index = app.current_mode.unwrap_or(usize::MAX);
            unsafe { SendMessageW(hwnd(app.mode), CB_SETCURSEL, index, 0) };
        }
        complaint
    }

    fn refresh(force: bool) {
        let complaint = APP.with(|slot| {
            let mut slot = slot.borrow_mut();
            let app = slot.as_mut()?;
            let mut complaint = None;
            if let Some(child) = app.core.as_mut() {
                if let Ok(Some(exit)) = child.try_wait() {
                    let checked = app.checking;
                    clear_core(app);
                    if checked {
                        if exit.success() {
                            match spawn_core(false) {
                                Ok(core) => app.core = Some(core),
                                Err(why) => complaint = Some(why),
                            }
                        } else {
                            complaint = Some(format!("配置校验未通过（{exit}）：\n{}", log_tail().trim()));
                        }
                    }
                    if let Err(why) = restore_proxy(app) {
                        complaint.get_or_insert(why);
                    }
                }
            }
            if !app.proxy_on && app.saved_proxy.is_some() {
                let _ = restore_proxy(app);
            }
            let running = app.core.is_some() && !app.checking;
            set_text(app.start, if app.checking { "取消校验" } else if running { "停止核心" } else { "启动核心" });
            if let Some(why) = poll_controller(app) { complaint.get_or_insert(why); }
            let mut status = if app.checking {
                "核心：正在校验配置".to_string()
            } else if running {
                format!(
                    "核心：运行中｜代理 127.0.0.1:{MIXED_PORT}｜{}｜系统代理 {}",
                    mode_status(app.current_mode, app.controller_error.as_deref()),
                    if app.proxy_on { "开" } else { "关" }
                )
            } else {
                "核心：已停止".to_string()
            };
            if !app.proxy_on && app.saved_proxy.is_some() { status.push_str("｜代理待恢复"); }
            if app.import.is_some() { status.push_str("｜正在下载订阅…"); }
            if force || status != app.last_status {
                set_text(app.status, &status);
                app.last_status = status;
            }
            let tail = log_tail();
            if force || tail != app.last_log {
                set_text(app.log, &tail.replace("\r\n", "\n").replace('\n', "\r\n"));
                let end = unsafe { GetWindowTextLengthW(hwnd(app.log)) } as usize;
                unsafe {
                    SendMessageW(hwnd(app.log), EM_SETSEL, end, end as LPARAM);
                    SendMessageW(hwnd(app.log), EM_SCROLLCARET, 0, 0);
                }
                app.last_log = tail;
            }
            complaint.map(|why| (app.window, why))
        });
        if let Some((window, why)) = complaint {
            message_box(window, &why, MB_OK | MB_ICONERROR);
        }
    }

    fn log_tail() -> String {
        fn read_tail() -> std::io::Result<String> {
            const LIMIT: u64 = 16 * 1024;
            let mut file = std::fs::File::open(log_path())?;
            let start = file.metadata()?.len().saturating_sub(LIMIT);
            file.seek(SeekFrom::Start(start))?;
            let mut bytes = Vec::new();
            file.take(LIMIT).read_to_end(&mut bytes)?;
            let mut slice = bytes.as_slice();
            if start != 0 {
                while slice.first().is_some_and(|byte| byte & 0xc0 == 0x80) { slice = &slice[1..]; }
            }
            if let Err(error) = std::str::from_utf8(slice) {
                if error.error_len().is_none() { slice = &slice[..error.valid_up_to()]; }
            }
            Ok(String::from_utf8_lossy(slice).replace('\0', "�"))
        }
        read_tail().unwrap_or_default()
    }

    #[cfg(test)]
    mod tests {
        use super::{
            base64_decode, controller_http_error, controller_state, geo_candidate, mode_status,
            parse_mode, rewrite_runtime, seed_geo, subscription_content,
        };
        use std::fs;
        use std::time::SystemTime;

        #[test]
        fn geo_candidates_match_core_names_case_insensitively() {
            for name in ["COUNTRY.mmdb", "GeoIP.db", "geoip.metadb", "GEOIP.METADB"] {
                assert!(geo_candidate("geoip.metadb", name), "{name}");
            }
            assert!(geo_candidate("GeoSite.dat", "geosite.DAT"));
            assert!(geo_candidate("ASN.mmdb", "asn.MMDB"));
            assert!(!geo_candidate("ASN.mmdb", "GeoLite2-ASN.mmdb"));
            assert!(!geo_candidate("geoip.metadb", "ASN.mmdb"));
            assert!(!geo_candidate("GeoSite.dat", "GeoSite.dat.tmp"));
        }

        #[test]
        fn geo_seed_only_fills_gaps_and_cleans_up_failed_moves() {
            let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos();
            let package = std::env::temp_dir().join(format!("flclash32-geo-{stamp}"));
            let home = package.join("home");
            fs::create_dir(&package).unwrap();
            fs::create_dir(&home).unwrap();
            seed_geo(&package, &home, "ASN.mmdb").unwrap();
            assert_eq!(fs::read_dir(&home).unwrap().count(), 0);

            fs::write(package.join("geoip.metadb"), b"bundled").unwrap();
            fs::write(home.join("Country.MMDB"), b"user").unwrap();
            seed_geo(&package, &home, "geoip.metadb").unwrap();
            assert!(!home.join("geoip.metadb").exists());
            assert_eq!(fs::read(home.join("Country.MMDB")).unwrap(), b"user");

            fs::write(package.join("ASN.mmdb"), b"bundled").unwrap();
            seed_geo(&package, &home, "ASN.mmdb").unwrap();
            assert_eq!(fs::read(home.join("ASN.mmdb")).unwrap(), b"bundled");
            fs::write(home.join("ASN.mmdb"), b"updated").unwrap();
            seed_geo(&package, &home, "ASN.mmdb").unwrap();
            assert_eq!(fs::read(home.join("ASN.mmdb")).unwrap(), b"updated");

            fs::write(package.join("GeoSite.dat"), b"bundled").unwrap();
            fs::create_dir(home.join("GeoSite.dat")).unwrap();
            assert!(seed_geo(&package, &home, "GeoSite.dat").is_err());
            assert_eq!(fs::read_dir(&home).unwrap().count(), 3);
            fs::remove_dir_all(package).unwrap();
        }

        #[test]
        fn controller_errors_keep_the_last_confirmed_mode_until_recovery() {
            let (mode, error) = controller_state(None, Err("未监听".into()));
            assert_eq!(mode_status(mode, error.as_deref()), "模式 未知（未监听）");
            let (mode, error) = controller_state(mode, Ok(0));
            assert_eq!(mode_status(mode, error.as_deref()), "模式 规则");
            let (mode, error) = controller_state(mode, Err("请求已中断".into()));
            assert_eq!(mode_status(mode, error.as_deref()), "模式 规则（控制器：请求已中断）");
            assert_eq!(controller_state(mode, Ok(1)), (Some(1), None));
        }

        #[test]
        fn controller_http_errors_explain_status_codes() {
            for status in [401, 403] {
                assert!(controller_http_error(status).contains("鉴权"));
            }
            assert!(controller_http_error(503).contains("配置可能尚未应用"));
            assert!(controller_http_error(502).contains("HTTP 502"));
        }

        #[test]
        fn rewrite_only_replaces_root_fields() {
            let input = concat!("\u{feff}--- # start\r\n'mixed-port' : 1080\r\nmixed-port: 8888\r\n",
                "\"secret\": |\r\n  old-value\r\nallow-lan: true\r\nexternal-controller: 0.0.0.0:80\r\n",
                "proxy-groups:\r\n- name: test\r\n  secret: keep\r\n  mixed-port: 1\r\nmode: global\r\n...");
            let expected = concat!("--- # start\nmixed-port: 7890\nexternal-controller: 127.0.0.1:9090\n",
                "allow-lan: false\nproxy-groups:\n- name: test\n  secret: keep\n  mixed-port: 1\nmode: global\n...\n");
            let result = rewrite_runtime(input).unwrap();
            assert_eq!(result, expected);
            assert_eq!(rewrite_runtime(&result).unwrap(), result);
        }

        #[test]
        fn unsafe_root_forms_are_rejected() {
            for input in ["{secret: old}", "? secret\n: old", "<<: *parent",
                "rules: []\n---\nsecret: old", "\"secr\\x65t\": old"]
            {
                assert!(rewrite_runtime(input).is_err(), "{input}");
            }
        }

        #[test]
        fn subscription_distinguishes_yaml_and_error_pages() {
            let plain = b"rules:\n- MATCH,DIRECT\n";
            assert_eq!(subscription_content(plain.to_vec()).unwrap().as_slice(), plain);
            let wrapped = b"cnVsZXM6Ci0gTUFUQ0gsRElSRUNUCg==";
            assert_eq!(subscription_content(wrapped.to_vec()).unwrap().as_slice(), plain);
            assert!(subscription_content(b"77u/PGh0bWw+YmFkPC9odG1sPg==".to_vec()).is_err());
            assert!(base64_decode("Y=Q=").is_none());
        }

        #[test]
        fn current_mode_is_the_value_not_a_later_rule_string() {
            assert_eq!(parse_mode(br#"{"mode":"Global","other":"rule"}"#), Some(1));
            assert_eq!(parse_mode(br#"{"mode":"unknown","other":"direct"}"#), None);
        }
    }
}
