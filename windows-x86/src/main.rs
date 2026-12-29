//! Both Win32 front ends share the same Concord child, profile and proxy lease.

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(any(windows, test))]
mod controller_http;
#[cfg(any(windows, test))]
mod protocol;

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
    mod bridge;
    mod controller;
    mod sciter;

    use crate::controller_http::{set_controller_secret, CONTROLLER};
    use crate::protocol::MODES;
    use controller::controller_mode;
    use std::cell::RefCell;
    use std::ffi::{c_void, OsString};
    use std::io::{Read, Seek, SeekFrom, Write};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::mpsc::{self, Receiver, TryRecvError};
    use std::time::{Duration, Instant, SystemTime};

    use windows_sys::Win32::Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM,
    };
    use windows_sys::Win32::Graphics::Gdi::{GetStockObject, UpdateWindow, DEFAULT_GUI_FONT};
    use windows_sys::Win32::Networking::WinInet::{
        HttpQueryInfoW, InternetCloseHandle, InternetOpenUrlW, InternetOpenW, InternetReadFile,
        InternetSetOptionW, HTTP_QUERY_FLAG_NUMBER, HTTP_QUERY_STATUS_CODE,
        INTERNET_FLAG_NO_CACHE_WRITE, INTERNET_FLAG_NO_UI, INTERNET_FLAG_RELOAD,
        INTERNET_OPTION_CONNECT_TIMEOUT, INTERNET_OPTION_HTTP_DECODING,
        INTERNET_OPTION_RECEIVE_TIMEOUT, INTERNET_OPTION_REFRESH, INTERNET_OPTION_SEND_TIMEOUT,
        INTERNET_OPTION_SETTINGS_CHANGED,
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
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const MAX_PROFILE_BYTES: usize = 16 * 1024 * 1024;
    const MAX_REDIRECTS: usize = 5;
    const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
    const STOP_TIMEOUT: Duration = Duration::from_secs(5);
    const SESSION_STOP_TIMEOUT: Duration = Duration::from_secs(2);
    const LOG_ROTATE_BYTES: u64 = 1024 * 1024;
    // WinINet values spelled out like the window constants below.
    const INTERNET_OPEN_TYPE_DIRECT: u32 = 1;
    const INTERNET_FLAG_NO_AUTO_REDIRECT: u32 = 0x0020_0000;
    const INTERNET_FLAG_NO_COOKIES: u32 = 0x0008_0000;
    const INTERNET_OPTION_SECURE_PROTOCOLS: u32 = 84;
    const SECURE_PROTOCOL_TLS1_2: u32 = 0x0000_0800;
    const SECURE_PROTOCOL_TLS1_3: u32 = 0x0000_2000;
    const HTTP_QUERY_LOCATION: u32 = 33;
    const REG_EXPAND_SZ: u32 = 2;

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
    const WM_QUERYENDSESSION: u32 = 0x0011;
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

    const MODE_LABELS: [&str; 3] = ["规则", "全局", "直连"];
    const PROXY_NAMES: [&str; 4] = ["ProxyEnable", "ProxyServer", "ProxyOverride", "AutoConfigURL"];
    type ProxySnapshot = [Option<(u32, Vec<u8>)>; 4];
    type ControllerJob = (Option<usize>, Receiver<Result<usize, String>>);

    #[derive(Clone, Copy)]
    struct Controls {
        url: usize,
        start: usize,
        proxy: usize,
        mode: usize,
        status: usize,
        profile_label: usize,
        log: usize,
    }

    #[derive(Default)]
    struct App {
        window: usize,
        native: Option<Controls>,
        subscription_url: String,
        jobs: bridge::Jobs,
        notice: Option<String>,
        core: Option<Child>,
        job: Option<JobHandle>,
        job_warned: bool,
        secret: String,
        checking: bool,
        check_started: Option<Instant>,
        import: Option<Receiver<Result<PathBuf, String>>>,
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

    // Declared directly so no extra windows-sys feature (and no Cargo.toml
    // change) is needed; all of these exist on Windows 7.
    #[link(name = "kernel32")]
    extern "system" {
        fn CreateJobObjectW(attributes: *mut c_void, name: *const u16) -> *mut c_void;
        fn SetInformationJobObject(
            job: *mut c_void,
            class: u32,
            info: *const c_void,
            len: u32,
        ) -> i32;
        fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
        fn CreateMutexW(attributes: *mut c_void, owner: i32, name: *const u16) -> *mut c_void;
        fn CloseHandle(handle: *mut c_void) -> i32;
        fn GetLastError() -> u32;
    }

    #[link(name = "advapi32")]
    extern "system" {
        // RtlGenRandom.
        fn SystemFunction036(buffer: *mut c_void, len: u32) -> u8;
    }

    #[repr(C)]
    #[derive(Default)]
    struct JobBasicLimits {
        per_process_user_time: i64,
        per_job_user_time: i64,
        limit_flags: u32,
        min_working_set: usize,
        max_working_set: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct JobExtendedLimits {
        basic: JobBasicLimits,
        io: [u64; 6],
        process_memory: usize,
        job_memory: usize,
        peak_process_memory: usize,
        peak_job_memory: usize,
    }

    /// Closing the last job handle kills every assigned process, so the core
    /// cannot outlive the shell even if the shell is killed or crashes.
    struct JobHandle(*mut c_void);

    impl Drop for JobHandle {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }

    fn make_job() -> Result<JobHandle, String> {
        const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: u32 = 9;
        const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;
        let job = unsafe { CreateJobObjectW(null_mut(), null()) };
        if job.is_null() {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let job = JobHandle(job);
        let mut limits = JobExtendedLimits::default();
        limits.basic.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = unsafe {
            SetInformationJobObject(
                job.0,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                (&limits as *const JobExtendedLimits).cast(),
                std::mem::size_of::<JobExtendedLimits>() as u32,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        Ok(job)
    }

    fn assign_job(job: &JobHandle, child: &Child) -> Result<(), String> {
        let ok = unsafe { AssignProcessToJobObject(job.0, child.as_raw_handle()) };
        if ok == 0 {
            Err(std::io::Error::last_os_error().to_string())
        } else {
            Ok(())
        }
    }

    struct InstanceMutex(*mut c_void);

    impl Drop for InstanceMutex {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }

    enum Instance {
        First(InstanceMutex),
        AlreadyRunning,
        Failed(String),
    }

    fn acquire_instance() -> Instance {
        const ERROR_ALREADY_EXISTS: u32 = 183;
        let name = wide("Local\\FlClash32-single-instance");
        let handle = unsafe { CreateMutexW(null_mut(), 0, name.as_ptr()) };
        if handle.is_null() {
            return Instance::Failed(std::io::Error::last_os_error().to_string());
        }
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe { CloseHandle(handle) };
            return Instance::AlreadyRunning;
        }
        Instance::First(InstanceMutex(handle))
    }

    fn generate_secret() -> Result<String, String> {
        let mut bytes = [0u8; 32];
        if unsafe { SystemFunction036(bytes.as_mut_ptr().cast(), bytes.len() as u32) } == 0 {
            return Err("无法生成控制器随机密钥（RtlGenRandom 失败），未启动核心。".into());
        }
        Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
    }

    fn temp_sibling(path: &Path) -> PathBuf {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        path.with_file_name(format!(
            ".{name}.{}-{stamp}-{}.tmp",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ))
    }

    /// Write via a same-directory temp file, fsync, then rename over the
    /// target, so a crash never leaves a half-written file behind.
    fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let temp = temp_sibling(path);
        let result = (|| {
            let mut file = std::fs::File::create_new(&temp)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&temp, path)
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        result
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
        // The mutex comes first: a second instance must not touch the proxy
        // journal or the registry while the first instance owns them.
        let _instance = match acquire_instance() {
            Instance::First(mutex) => Some(mutex),
            Instance::AlreadyRunning => {
                message_box(0, "FlClash32 已在运行，未重复启动。", MB_OK | MB_ICONERROR);
                return;
            }
            Instance::Failed(why) => {
                message_box(0, &format!("无法创建单实例互斥量：{why}"), MB_OK | MB_ICONERROR);
                return;
            }
        };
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
        if let Some(message) = recover_proxy_journal() {
            message_box(0, &message, MB_OK);
        }
        unsafe {
            if sciter::run() { return; }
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
            message_loop();
        }
    }

    unsafe fn message_loop() {
        let mut message: MSG = std::mem::zeroed();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        let _ = cleanup();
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
        init_app(window, Some(Controls { url, start, proxy, mode, status, profile_label, log }));
        refresh(true);
    }

    fn init_app(window: HWND, native: Option<Controls>) {
        let mut app = App { window: window as usize, native, ..App::default() };
        restore_state(&mut app);
        APP.with(|slot| *slot.borrow_mut() = Some(app));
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
                app.subscription_url = url.to_string();
                if let Some(ui) = app.native { set_text(ui.url, url); }
            }
            if let Some(profile) = line.strip_prefix("profile=") {
                let path = PathBuf::from(profile);
                if path.is_file() {
                    app.profile = Some(path);
                }
            }
        }
        if let (Some(ui), Some(profile)) = (app.native, &app.profile) {
            set_text(ui.profile_label, &format!("配置：{}", profile.display()));
        }
    }

    fn save_state(app: &App) {
        let url = app.native.map_or_else(|| app.subscription_url.clone(), |ui| get_text(ui.url));
        let profile = app
            .profile
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_default();
        let _ = write_atomic(&state_path(), format!("url={url}\nprofile={profile}\n").as_bytes());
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
            WM_QUERYENDSESSION => {
                // Restore the proxy and stop the core now, while there is
                // still time; if the session end is cancelled by another
                // program the user can start the core again manually.
                let _ = cleanup_within(SESSION_STOP_TIMEOUT);
                refresh(true);
                1
            }
            WM_ENDSESSION => {
                if wparam != 0 {
                    let _ = cleanup_within(SESSION_STOP_TIMEOUT);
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
            ID_IMPORT => {
                let url = APP.with(|slot| slot.borrow().as_ref().and_then(|app| app.native).map(|ui| get_text(ui.url)));
                if let Some(url) = url { import_subscription(url); }
            }
            ID_FILE => import_file(),
            ID_START => toggle_core(),
            ID_PROXY => toggle_proxy(),
            ID_MODE if notify == CBN_SELCHANGE => change_mode(),
            _ => {}
        }
    }

    fn cleanup() -> Result<(), String> {
        cleanup_within(STOP_TIMEOUT)
    }

    fn cleanup_within(timeout: Duration) -> Result<(), String> {
        APP.with(|slot| {
            if let Some(app) = slot.borrow_mut().as_mut() {
                // Proxy first: it must not keep pointing at a dead core if
                // stopping the core then fails or the process is killed.
                let restored = restore_proxy(app);
                let stopped = stop_core(app, timeout);
                save_state(app);
                restored.and(stopped)?;
            }
            Ok(())
        })
    }

    fn report(window: usize, why: String) {
        bridge::record_error("界面", &why);
        let native = APP.with(|slot| {
            let mut slot = slot.borrow_mut();
            let Some(app) = slot.as_mut() else { return true };
            if app.native.is_some() { return true; }
            app.notice = Some(why.clone());
            false
        });
        if native { message_box(window, &why, MB_OK | MB_ICONERROR); }
    }

    fn import_subscription(url: String) {
        let url = url.trim().to_string();
        let window = APP.with(|slot| slot.borrow().as_ref().expect("app").window);
        if url.is_empty() || url.contains(['\r', '\n', '\0']) {
            report(window, "请填写有效的订阅链接。".into());
            return;
        }
        if let Err(why) = parse_https_url(&url) {
            report(window, why);
            return;
        }
        if APP.with(|slot| slot.borrow().as_ref().is_some_and(|app| app.import.is_some())) {
            return;
        }
        if APP.with(|slot| slot.borrow().as_ref().is_some_and(|app| app.core.is_some())) {
            report(window, "请先停止核心，再导入订阅。".into());
            return;
        }
        APP.with(|slot| slot.borrow_mut().as_mut().expect("app").subscription_url = url.clone());
        let (tx, rx) = mpsc::channel();
        match std::thread::Builder::new().spawn(move || {
            let result = download(&url)
                .and_then(subscription_content)
                .and_then(|bytes| store_validated(&bytes, "subscription.yaml"));
            let _ = tx.send(result);
        }) {
            Ok(_) => APP.with(|slot| slot.borrow_mut().as_mut().expect("app").import = Some(rx)),
            Err(why) => {
                report(window, format!("无法启动订阅下载：{why}"));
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
                Err(TryRecvError::Disconnected) => Err("导入已中断".into()),
            };
            app.import = None;
            Some((app.window, result))
        });
        if let Some((window, result)) = result {
            match result {
                Ok(path) => adopt_profile(path),
                Err(why) => {
                    report(window, format!("导入失败（原配置未替换）：{why}"));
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

        fn location(&self) -> Result<String, String> {
            let mut size = 0u32;
            for _ in 0..4 {
                let mut buffer = vec![0u16; (size as usize).div_ceil(2).max(256)];
                let mut len = (buffer.len() * 2) as u32;
                let ok = unsafe {
                    HttpQueryInfoW(self.0, HTTP_QUERY_LOCATION, buffer.as_mut_ptr().cast(),
                        &mut len, null_mut())
                };
                if ok != 0 {
                    let units = (len as usize / 2).min(buffer.len());
                    let text = String::from_utf16_lossy(&buffer[..units]);
                    return Ok(text.trim_end_matches('\0').trim().to_string());
                }
                let error = std::io::Error::last_os_error();
                if error.raw_os_error() != Some(122) || len <= size {
                    return Err(format!("重定向响应缺少 Location 头（{error}）"));
                }
                size = len;
            }
            Err("重定向 Location 头过长".into())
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

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct HttpsUrl {
        host: String,
        port: u16,
        path: String,
    }

    impl HttpsUrl {
        fn render(&self) -> String {
            let host = if self.host.contains(':') {
                format!("[{}]", self.host)
            } else {
                self.host.clone()
            };
            if self.port == 443 {
                format!("https://{host}{}", self.path)
            } else {
                format!("https://{host}:{}{}", self.port, self.path)
            }
        }
    }

    fn parse_https_url(url: &str) -> Result<HttpsUrl, String> {
        let Some((scheme, rest)) = url.split_once("://") else {
            return Err("订阅链接必须是完整的 HTTPS 链接（https://…）。".into());
        };
        if scheme.eq_ignore_ascii_case("http") {
            return Err("订阅链接是明文 HTTP，已拒绝：明文传输可被窃听或篡改，订阅令牌也会泄露。请向服务商索取 HTTPS 链接，或下载配置后用「导入本地配置」。".into());
        }
        if !scheme.eq_ignore_ascii_case("https") {
            return Err("订阅链接必须使用 HTTPS。".into());
        }
        let (authority, path) = match rest.find(['/', '?', '#']) {
            Some(index) => (&rest[..index], &rest[index..]),
            None => (rest, "/"),
        };
        if authority.contains('@') {
            return Err("订阅链接不允许内嵌用户名/密码（user:pass@），已拒绝。".into());
        }
        let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
            let Some((host, tail)) = rest.split_once(']') else {
                return Err("订阅链接的 IPv6 主机格式无效。".into());
            };
            let port = match tail.strip_prefix(':') {
                Some(port) => port.parse().map_err(|_| "订阅链接端口无效。")?,
                None if tail.is_empty() => 443,
                None => return Err("订阅链接主机格式无效。".into()),
            };
            (host.to_string(), port)
        } else {
            match authority.rsplit_once(':') {
                Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => {
                    (host.to_string(), port.parse().map_err(|_| "订阅链接端口无效。")?)
                }
                _ => (authority.to_string(), 443),
            }
        };
        if host.is_empty()
            || host.contains(['%', ' ', '\t', '/', '\\'])
            || (host.contains(':') && !authority.starts_with('['))
            || port == 0
        {
            return Err("订阅链接主机无效。".into());
        }
        let path = path.split('#').next().unwrap_or("/");
        let path = if path.is_empty() {
            "/".to_string()
        } else if let Some(query) = path.strip_prefix('?') {
            format!("/?{query}")
        } else {
            path.to_string()
        };
        if path.contains([' ', '\t', '\\']) {
            return Err("订阅链接路径包含未转义的空格或反斜杠。".into());
        }
        Ok(HttpsUrl { host: host.to_ascii_lowercase(), port, path })
    }

    fn private_ipv4(ip: [u8; 4]) -> bool {
        let [a, b, ..] = ip;
        a == 0
            || a == 10
            || a == 127
            || (a == 100 && (64..128).contains(&b))
            || (a == 169 && b == 254)
            || (a == 172 && (16..32).contains(&b))
            || (a == 192 && b == 0)
            || (a == 192 && b == 168)
            || (a == 198 && (18..20).contains(&b))
            || a >= 224
    }

    fn private_host(host: &str) -> bool {
        let host = host.trim_end_matches('.');
        if host.eq_ignore_ascii_case("localhost") || host.to_ascii_lowercase().ends_with(".localhost") {
            return true;
        }
        if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
            return private_ipv4(ip.octets());
        }
        if let Ok(ip) = host.parse::<std::net::Ipv6Addr>() {
            let seg = ip.segments();
            if let Some(v4) = ip.to_ipv4_mapped() {
                return private_ipv4(v4.octets());
            }
            return ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_multicast()
                || (seg[0] & 0xffc0) == 0xfe80
                || (seg[0] & 0xfe00) == 0xfc00;
        }
        // A bare number or 0x… form is an inet_aton spelling of an address.
        host.bytes().all(|b| b.is_ascii_digit() || b == b'.')
            || host.to_ascii_lowercase().starts_with("0x")
    }

    fn check_public_host(url: &HttpsUrl) -> Result<(), String> {
        if private_host(&url.host) {
            return Err(format!(
                "订阅链接指向内网/本机地址（{}），已拒绝，以防订阅服务把请求引向内网。",
                url.host
            ));
        }
        if url.host.parse::<std::net::IpAddr>().is_ok() {
            return Ok(());
        }
        // Resolve once here and reject if any answer is private. WinINet
        // resolves again for the connection, so a hostile DNS could still
        // rebind between the two lookups; this stops the plain cases.
        use std::net::ToSocketAddrs;
        let addrs: Vec<_> = (url.host.as_str(), url.port)
            .to_socket_addrs()
            .map_err(|why| format!("无法解析订阅域名 {}：{why}", url.host))?
            .collect();
        if addrs.is_empty() {
            return Err(format!("订阅域名 {} 没有解析结果。", url.host));
        }
        for addr in addrs {
            let private = match addr.ip() {
                std::net::IpAddr::V4(ip) => private_ipv4(ip.octets()),
                std::net::IpAddr::V6(ip) => private_host(&ip.to_string()),
            };
            if private {
                return Err(format!(
                    "订阅域名 {} 解析到内网/本机地址（{}），已拒绝。",
                    url.host,
                    addr.ip()
                ));
            }
        }
        Ok(())
    }

    fn resolve_redirect(base: &HttpsUrl, location: &str) -> Result<HttpsUrl, String> {
        let location = location.trim();
        if location.is_empty() || location.contains(['\r', '\n', '\0', ' ', '\t']) {
            return Err("订阅服务器返回了无效的重定向地址。".into());
        }
        if location.contains("://") {
            // parse_https_url rejects http: no downgrade from HTTPS.
            return parse_https_url(location)
                .map_err(|why| format!("订阅重定向被拒绝：{why}"));
        }
        if let Some(rest) = location.strip_prefix("//") {
            return parse_https_url(&format!("https://{rest}"));
        }
        let mut next = base.clone();
        if let Some(query) = location.strip_prefix('?') {
            let path = base.path.split('?').next().unwrap_or("/");
            next.path = format!("{path}?{}", query.split('#').next().unwrap_or(""));
            return Ok(next);
        }
        let (path, query) = match location.split_once('?') {
            Some((path, query)) => (path, Some(query.split('#').next().unwrap_or(""))),
            None => (location.split('#').next().unwrap_or(""), None),
        };
        let merged = if path.starts_with('/') {
            path.to_string()
        } else {
            let base_path = base.path.split('?').next().unwrap_or("/");
            let dir = base_path.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("");
            format!("{dir}/{path}")
        };
        let mut parts: Vec<&str> = Vec::new();
        for part in merged.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                part => parts.push(part),
            }
        }
        next.path = format!("/{}", parts.join("/"));
        if merged.ends_with('/') && !next.path.ends_with('/') {
            next.path.push('/');
        }
        if let Some(query) = query {
            next.path.push('?');
            next.path.push_str(query);
        }
        Ok(next)
    }

    fn download(url: &str) -> Result<Vec<u8>, String> {
        let mut current = parse_https_url(url)?;
        let deadline = Instant::now() + Duration::from_secs(90);
        // DIRECT: never fetch the subscription through the system proxy,
        // which may be this shell's own core (loop) or another program's.
        let session = InternetHandle::open(INTERNET_OPEN_TYPE_DIRECT, 15_000)?;
        session.option(INTERNET_OPTION_HTTP_DECODING, 1)?;
        // Explicit TLS 1.2 floor (Win7 needs the TLS 1.2 update); allow
        // TLS 1.3 where the OS offers it, fall back to 1.2-only.
        if session
            .option(INTERNET_OPTION_SECURE_PROTOCOLS, SECURE_PROTOCOL_TLS1_2 | SECURE_PROTOCOL_TLS1_3)
            .is_err()
        {
            session.option(INTERNET_OPTION_SECURE_PROTOCOLS, SECURE_PROTOCOL_TLS1_2).map_err(|why| {
                format!("无法启用 TLS 1.2（{why}）。Windows 7 需安装启用 TLS 1.2 的系统更新后再导入订阅。")
            })?;
        }
        for hop in 0..=MAX_REDIRECTS {
            if Instant::now() >= deadline {
                return Err("订阅下载超时。".into());
            }
            check_public_host(&current)?;
            let target = wide(&current.render());
            let headers = wide("Accept-Encoding: gzip, deflate\r\n");
            let request = InternetHandle::new(unsafe {
                InternetOpenUrlW(
                    session.0,
                    target.as_ptr(),
                    headers.as_ptr(),
                    (headers.len() - 1) as u32,
                    INTERNET_FLAG_RELOAD
                        | INTERNET_FLAG_NO_CACHE_WRITE
                        | INTERNET_FLAG_NO_UI
                        | INTERNET_FLAG_NO_AUTO_REDIRECT
                        | INTERNET_FLAG_NO_COOKIES,
                    0,
                )
            })
            .map_err(|why| format!("无法连接订阅服务器 {}：{why}", current.host))?;
            let status = request.status()?;
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                if hop == MAX_REDIRECTS {
                    return Err(format!("订阅重定向次数超过 {MAX_REDIRECTS} 次，已停止。"));
                }
                current = resolve_redirect(&current, &request.location()?)?;
                continue;
            }
            if status != 200 {
                return Err(format!("订阅服务器返回 HTTP {status}"));
            }
            return request
                .read(MAX_PROFILE_BYTES, deadline)
                .map_err(|why| format!("读取订阅失败：{why}（上限 {} MiB）", MAX_PROFILE_BYTES / 1024 / 1024));
        }
        Err("订阅重定向次数过多，已停止。".into())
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

    fn ensure_core_home() -> Result<PathBuf, String> {
        let home = core_home();
        std::fs::create_dir_all(&home)
            .map_err(|e| format!("无法创建核心目录 {}：{e}", home.display()))?;
        let package = exe_dir();
        for name in ["geoip.metadb", "GeoSite.dat", "ASN.mmdb"] {
            seed_geo(&package, &home, name).map_err(|e| format!("预置地理数据 {name} 失败：{e}"))?;
        }
        Ok(home)
    }

    fn wait_child(child: &mut Child, timeout: Duration) -> Result<std::process::ExitStatus, String> {
        let deadline = Instant::now() + timeout;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return Ok(status),
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Ok(None) => {
                    let _ = child.kill();
                    let grace = Instant::now() + Duration::from_secs(2);
                    while Instant::now() < grace {
                        if child.try_wait().ok().flatten().is_some() {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    return Err(format!("超时（{} 秒）", timeout.as_secs()));
                }
                Err(why) => return Err(why.to_string()),
            }
        }
    }

    /// Run the core's own `-t` check over the rewritten runtime form of a
    /// candidate profile. The check subcommand takes no `-d`, so the child
    /// runs with the core home as its working directory instead, matching
    /// how relative paths resolve when the core later runs with `-d home`.
    fn validate_profile_bytes(bytes: &[u8]) -> Result<(), String> {
        if bytes.len() > MAX_PROFILE_BYTES {
            return Err(format!("配置超过 {} MiB 上限。", MAX_PROFILE_BYTES / 1024 / 1024));
        }
        let text = std::str::from_utf8(bytes)
            .map_err(|_| "配置不是 UTF-8 文本。".to_string())?;
        let runtime = rewrite_runtime(text, "flclash32-validation")?;
        let core = core_exe();
        if !core.is_file() {
            return Err(format!(
                "同目录找不到核心 {}，无法校验配置，未导入。",
                core.display()
            ));
        }
        let home = ensure_core_home()?;
        let candidate = temp_sibling(&runtime_config());
        let log = temp_sibling(&log_path());
        let result = (|| {
            write_atomic(&candidate, runtime.as_bytes()).map_err(|e| e.to_string())?;
            let output = std::fs::File::create(&log).map_err(|e| e.to_string())?;
            let output_err = output.try_clone().map_err(|e| e.to_string())?;
            let mut child = Command::new(&core)
                .arg("-t")
                .arg("-c")
                .arg(&candidate)
                .current_dir(&home)
                .stdin(Stdio::null())
                .stdout(output)
                .stderr(output_err)
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .map_err(|e| format!("核心校验无法运行：{e}"))?;
            // Best effort: a validation child that outlives the shell exits
            // on its own within the timeout anyway.
            let _job = make_job().ok().filter(|job| assign_job(job, &child).is_ok());
            let status = wait_child(&mut child, CHECK_TIMEOUT)
                .map_err(|why| format!("核心校验{why}，未导入。"))?;
            if status.success() {
                Ok(())
            } else {
                let detail = std::fs::read_to_string(&log).unwrap_or_default();
                let detail: String = detail.trim().chars().take(600).collect();
                Err(format!("核心校验未通过（{status}）：{detail}"))
            }
        })();
        let _ = std::fs::remove_file(&candidate);
        let _ = std::fs::remove_file(&log);
        result
    }

    /// Validate first; only a profile the core accepts replaces the old one.
    fn store_validated(bytes: &[u8], name: &str) -> Result<PathBuf, String> {
        validate_profile_bytes(bytes)?;
        let path = base_dir().join("profiles").join(name);
        write_atomic(&path, bytes).map_err(|e| format!("保存配置失败：{e}"))?;
        Ok(path)
    }

    fn read_profile_file(path: &Path) -> Result<Vec<u8>, String> {
        let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let mut bytes = Vec::new();
        file.take(MAX_PROFILE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() > MAX_PROFILE_BYTES {
            return Err(format!("配置超过 {} MiB 上限。", MAX_PROFILE_BYTES / 1024 / 1024));
        }
        Ok(bytes)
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
                report(window, format!("无法选择配置文件（错误 {error:#x}）。"));
            }
            return;
        }
        let end = file.iter().position(|&unit| unit == 0).unwrap_or(file.len());
        let source = PathBuf::from(OsString::from_wide(&file[..end]));
        let Some(name) = source.file_name().map(|name| name.to_os_string()) else { return };
        if APP.with(|slot| slot.borrow().as_ref().is_some_and(|app| app.import.is_some())) {
            report(window, "已有导入正在进行，请等待完成。".into());
            return;
        }
        if APP.with(|slot| slot.borrow().as_ref().is_some_and(|app| app.core.is_some())) {
            report(window, "请先停止核心，再导入本地配置。".into());
            return;
        }
        let target = base_dir().join("profiles").join(&name);
        let in_place = std::fs::canonicalize(&source)
            .is_ok_and(|path| std::fs::canonicalize(&target).is_ok_and(|target| path == target));
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new().spawn(move || {
            let result = read_profile_file(&source).and_then(|bytes| {
                if in_place {
                    validate_profile_bytes(&bytes).map(|()| target.clone())
                } else {
                    let name = name.to_string_lossy();
                    store_validated(&bytes, &name)
                }
            });
            let _ = tx.send(result);
        });
        match spawned {
            Ok(_) => APP.with(|slot| {
                if let Some(app) = slot.borrow_mut().as_mut() {
                    app.import = Some(rx);
                }
            }),
            Err(why) => report(window, format!("无法启动导入：{why}")),
        }
        refresh(true);
    }

    fn adopt_profile(path: PathBuf) {
        // Final gate for every route (including picking an existing profile
        // in the UI): never adopt a profile the core has not accepted.
        let checked = read_profile_file(&path).and_then(|bytes| validate_profile_bytes(&bytes));
        if let Err(why) = checked {
            let window = APP.with(|slot| slot.borrow().as_ref().map_or(0, |app| app.window));
            report(window, format!("配置未采用（原配置不变）：{why}"));
            refresh(true);
            return;
        }
        APP.with(|slot| {
            if let Some(app) = slot.borrow_mut().as_mut() {
                if let Some(ui) = app.native {
                    set_text(ui.profile_label, &format!("配置：{}", path.display()));
                }
                app.profile = Some(path);
                app.import = None;
                save_state(app);
            }
        });
        refresh(true);
    }

    fn prepare_runtime(profile: &Path, secret: &str) -> Result<PathBuf, String> {
        let bytes = read_profile_file(profile)?;
        let text = std::str::from_utf8(&bytes).map_err(|_| "配置不是 UTF-8 文本。".to_string())?;
        let path = runtime_config();
        write_atomic(&path, rewrite_runtime(text, secret)?.as_bytes())
            .map_err(|e| e.to_string())?;
        Ok(path)
    }

    /// Top-level keys a profile may not set: every listener, the controller
    /// and its UI/auth, inbound servers, TUN/mesh/MITM and system-clock NTP.
    /// The shell injects its own values for the ones it needs. `mode` is
    /// stripped too so the core always starts in rule mode and the UI mode
    /// switch is the only way to change it.
    const STRIP_KEYS: &[&str] = &[
        "mixed-port", "port", "socks-port", "redir-port", "tproxy-port",
        "bind-address", "allow-lan", "lan-allowed-ips", "lan-disallowed-ips",
        "mode", "external-controller", "external-controller-tls",
        "external-controller-unix", "external-controller-pipe",
        "external-controller-cors", "external-controller-routing-mark",
        "external-ui", "external-ui-url", "external-ui-name", "secret",
        "authentication", "skip-auth-prefixes", "listeners", "tunnels",
        "tun", "ss-config", "vmess-config", "tuic-server", "tls", "mitm",
        "mesh", "ntp", "iptables", "clash-for-android", "external-doh-server",
        "inbound-tfo", "inbound-mptcp",
    ];

    #[derive(Default)]
    struct Scan {
        flow: i32,
        quote: Option<char>,
        block_parent: Option<usize>,
    }

    /// Track flow collections, quoted scalars and block scalars that span
    /// lines, so continuation lines are never mistaken for top-level keys
    /// (and a stripped value cannot leak back in through one). Only a quote
    /// or bracket in scalar position opens anything; plain scalars such as
    /// `it's` or `a[b]` stay plain.
    fn scan_line(line: &str, indent: usize, scan: &mut Scan) {
        let mut chars = line.char_indices().peekable();
        let mut expect_scalar = true;
        let mut after_space = true;
        while let Some((index, ch)) = chars.next() {
            if let Some(quote) = scan.quote {
                if quote == '"' && ch == '\\' {
                    chars.next();
                } else if ch == quote {
                    if quote == '\'' && chars.peek().is_some_and(|(_, next)| *next == '\'') {
                        chars.next();
                    } else {
                        scan.quote = None;
                        expect_scalar = false;
                    }
                }
                after_space = false;
                continue;
            }
            if ch == '#' && after_space {
                break;
            }
            if expect_scalar && (ch == '"' || ch == '\'') {
                scan.quote = Some(ch);
                expect_scalar = false;
                after_space = false;
                continue;
            }
            if expect_scalar && scan.flow == 0 && (ch == '|' || ch == '>') {
                let rest = line[index + ch.len_utf8()..].trim();
                let modifiers = rest.trim_start_matches(['+', '-', '1', '2', '3', '4', '5', '6', '7', '8', '9']);
                if modifiers.is_empty() || modifiers.starts_with('#') {
                    scan.block_parent = Some(indent);
                    return;
                }
            }
            if expect_scalar && (ch == '[' || ch == '{') {
                scan.flow += 1;
                after_space = false;
                continue;
            }
            if scan.flow > 0 && (ch == ']' || ch == '}') {
                scan.flow -= 1;
                expect_scalar = false;
                after_space = false;
                continue;
            }
            if expect_scalar && (ch == '&' || ch == '!') {
                // Anchor or tag: skip the token, a scalar still follows.
                for (_, next) in chars.by_ref() {
                    if next.is_whitespace() || matches!(next, ',' | ']' | '}') {
                        break;
                    }
                }
                after_space = true;
                continue;
            }
            let next_is_space = chars.peek().is_none_or(|(_, next)| *next == ' ' || *next == '\t');
            if ch == ':' && (next_is_space || scan.flow > 0) {
                expect_scalar = true;
                after_space = false;
                continue;
            }
            if scan.flow > 0 && ch == ',' {
                expect_scalar = true;
                after_space = false;
                continue;
            }
            if expect_scalar && ch == '-' && next_is_space {
                after_space = false;
                continue;
            }
            if ch == ' ' || ch == '\t' {
                after_space = true;
                continue;
            }
            expect_scalar = false;
            after_space = false;
        }
    }

    fn parse_quoted(line: &str) -> Option<(String, usize)> {
        let quote = line.chars().next()?;
        let mut key = String::new();
        let mut chars = line[quote.len_utf8()..].char_indices();
        while let Some((offset, ch)) = chars.next() {
            let index = quote.len_utf8() + offset;
            if quote == '\'' {
                if ch == '\'' {
                    let mut peek = chars.clone();
                    if peek.next().is_some_and(|(_, next)| next == '\'') {
                        key.push('\'');
                        chars.next();
                    } else {
                        return Some((key, index + 1));
                    }
                } else {
                    key.push(ch);
                }
            } else if ch == '"' {
                return Some((key, index + 1));
            } else if ch == '\\' {
                let (_, esc) = chars.next()?;
                let decoded = match esc {
                    '0' => '\0', 'a' => '\u{7}', 'b' => '\u{8}', 't' | '\t' => '\t',
                    'n' => '\n', 'v' => '\u{b}', 'f' => '\u{c}', 'r' => '\r',
                    'e' => '\u{1b}', ' ' => ' ', '"' => '"', '/' => '/',
                    '\\' => '\\', 'N' => '\u{85}', '_' => '\u{a0}',
                    'L' => '\u{2028}', 'P' => '\u{2029}',
                    'x' | 'u' | 'U' => {
                        let digits = match esc { 'x' => 2, 'u' => 4, _ => 8 };
                        let mut value = 0u32;
                        for _ in 0..digits {
                            value = value * 16 + chars.next()?.1.to_digit(16)?;
                        }
                        char::from_u32(value)?
                    }
                    _ => return None,
                };
                key.push(decoded);
            } else {
                key.push(ch);
            }
        }
        None
    }

    /// Parse a block-mapping key at the start of `line`, returning the
    /// decoded key and the byte index just past its colon. Quoted keys are
    /// decoded, so `"secr\x65t":` cannot smuggle a stripped key past.
    fn parse_key(line: &str) -> Option<(String, usize)> {
        if line.starts_with(['"', '\'']) {
            let (key, end) = parse_quoted(line)?;
            let tail = line[end..].trim_start_matches([' ', '\t']);
            let after = tail.strip_prefix(':')?;
            if after.is_empty() || after.starts_with([' ', '\t']) {
                return Some((key, line.len() - after.len()));
            }
            return None;
        }
        if line.starts_with(['[', '{', '?', ':', '!', '&', '*', '|', '>', '@', '`', '#', '%', '\t'])
            || line == "-"
            || line.starts_with("- ")
        {
            return None;
        }
        let delimiter = |rest: &str| {
            rest.strip_prefix(':')
                .is_some_and(|after| after.is_empty() || after.starts_with([' ', '\t']))
        };
        let (index, _) = line.match_indices(':').find(|(index, _)| delimiter(&line[*index..]))?;
        let key = line[..index].trim_end_matches([' ', '\t']);
        (!key.is_empty() && !key.contains(" #")).then(|| (key.to_string(), index + 1))
    }

    fn top_level_key(line: &str) -> Option<String> {
        parse_key(line).map(|(key, _)| key)
    }

    fn flow_entry_key(entry: &str) -> Option<String> {
        let entry = entry.trim();
        if entry.starts_with(['"', '\'']) {
            let (key, end) = parse_quoted(entry)?;
            let tail = entry[end..].trim_start_matches([' ', '\t']);
            return (tail.is_empty() || tail.starts_with(':')).then_some(key);
        }
        let key = entry.split(':').next()?.trim();
        (!key.is_empty()).then(|| key.to_string())
    }

    /// A flow-style `dns: {…, listen: …}` value: drop the listen entries,
    /// keep everything else byte-for-byte. Returns the text to emit.
    fn rewrite_dns_flow(lines: &[String]) -> Result<String, String> {
        let joined = lines.join("\n");
        let Some(open) = joined.find('{') else {
            return Ok(format!("{joined}\n"));
        };
        let mut scan = Scan::default();
        let mut close = None;
        let mut escaped = false;
        for (index, ch) in joined[open..].char_indices() {
            let at = open + index;
            if let Some(quote) = scan.quote {
                if escaped {
                    escaped = false;
                } else if quote == '"' && ch == '\\' {
                    escaped = true;
                } else if ch == quote {
                    scan.quote = None;
                }
                continue;
            }
            match ch {
                '"' | '\'' => scan.quote = Some(ch),
                '{' | '[' => scan.flow += 1,
                '}' | ']' => {
                    scan.flow -= 1;
                    if scan.flow == 0 {
                        close = Some(at);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(close) = close else {
            return Err("配置的 dns flow 映射未闭合。".into());
        };
        let inner = &joined[open + 1..close];
        let mut entries: Vec<&str> = Vec::new();
        let mut entry_scan = Scan::default();
        let mut start = 0;
        let mut escaped = false;
        for (index, ch) in inner.char_indices() {
            if let Some(quote) = entry_scan.quote {
                if escaped {
                    escaped = false;
                } else if quote == '"' && ch == '\\' {
                    escaped = true;
                } else if ch == quote {
                    entry_scan.quote = None;
                }
                continue;
            }
            match ch {
                '"' | '\'' => entry_scan.quote = Some(ch),
                '{' | '[' => entry_scan.flow += 1,
                '}' | ']' => entry_scan.flow -= 1,
                ',' if entry_scan.flow == 0 => {
                    entries.push(&inner[start..index]);
                    start = index + 1;
                }
                _ => {}
            }
        }
        entries.push(&inner[start..]);
        let mut kept: Vec<&str> = Vec::new();
        let mut dropped = false;
        for entry in entries {
            let entry = entry.trim();
            if entry.is_empty() {
                continue;
            }
            if entry.starts_with('?') {
                return Err("配置须为单文档 YAML 块映射；dns 中不支持复杂键或合并键。".into());
            }
            match flow_entry_key(entry).as_deref() {
                Some("<<") => {
                    return Err("配置须为单文档 YAML 块映射；dns 中不支持复杂键或合并键。".into());
                }
                Some("listen" | "listen-routing-mark") => dropped = true,
                _ => kept.push(entry),
            }
        }
        if !dropped {
            return Ok(format!("{joined}\n"));
        }
        let suffix = joined[close + 1..].trim();
        let suffix = if suffix.is_empty() { String::new() } else { format!(" {suffix}") };
        Ok(format!("{}{{{}}}{suffix}\n", &joined[..open], kept.join(", ")))
    }

    fn rewrite_runtime(text: &str, secret: &str) -> Result<String, String> {
        #[derive(PartialEq)]
        enum Ctx {
            Keep,
            Strip,
            Dns,
        }
        let unsupported = "配置须为单文档 YAML 块映射；不支持复杂顶层键或顶层合并键。";
        let fixed = |indent: &str| {
            format!(
                "{indent}mixed-port: {MIXED_PORT}\n{indent}port: 0\n{indent}socks-port: 0\n\
                 {indent}redir-port: 0\n{indent}tproxy-port: 0\n{indent}bind-address: 127.0.0.1\n\
                 {indent}allow-lan: false\n{indent}mode: rule\n\
                 {indent}external-controller: {CONTROLLER}\n{indent}secret: \"{secret}\"\n"
            )
        };
        let mut out = String::new();
        let mut root: Option<usize> = None;
        let mut ctx = Ctx::Keep;
        let mut dns_child: Option<usize> = None;
        let mut dns_skip = false;
        let mut dns_flow: Option<Vec<String>> = None;
        let mut scan = Scan::default();
        let mut started = false;
        let mut ended = false;
        for line in text.strip_prefix('\u{feff}').unwrap_or(text).lines() {
            if line.contains(['\r', '\u{feff}', '\u{85}', '\u{2028}', '\u{2029}']) {
                return Err(unsupported.into());
            }
            let trimmed = line.trim_start_matches(' ');
            let indent = line.len() - trimmed.len();
            let token = line.split_ascii_whitespace().next().unwrap_or("");
            let blank = trimmed.trim().is_empty() || trimmed.starts_with('#');
            if let Some(buffer) = dns_flow.as_mut() {
                buffer.push(line.to_string());
                scan_line(line, indent, &mut scan);
                if scan.flow == 0 && scan.quote.is_none() {
                    let buffer = dns_flow.take().unwrap();
                    out.push_str(&rewrite_dns_flow(&buffer)?);
                }
                continue;
            }
            if scan.quote.is_some() || scan.flow > 0 {
                if ctx != Ctx::Strip && !dns_skip {
                    out.push_str(line);
                    out.push('\n');
                }
                scan_line(line, indent, &mut scan);
                continue;
            }
            if let Some(parent) = scan.block_parent {
                if blank || indent > parent {
                    if ctx != Ctx::Strip && !dns_skip {
                        out.push_str(line);
                        out.push('\n');
                    }
                    continue;
                }
                scan.block_parent = None;
            }
            if blank {
                if (ctx == Ctx::Strip || dns_skip) && indent > root.unwrap_or(0) {
                    continue;
                }
                out.push_str(line);
                out.push('\n');
                continue;
            }
            if ended {
                return Err(unsupported.into());
            }
            if indent == 0 && matches!(token, "---" | "...") {
                let marker = line[3..].trim_start();
                if (!marker.is_empty() && !marker.starts_with('#'))
                    || (token == "---" && (started || root.is_some()))
                {
                    return Err(unsupported.into());
                }
                if token == "..." && root.is_none() {
                    out.push_str(&fixed(""));
                    root = Some(0);
                }
                started = true;
                ended = token == "...";
                ctx = Ctx::Keep;
                dns_skip = false;
                out.push_str(line);
                out.push('\n');
                continue;
            }
            let root_indent = match root {
                Some(root_indent) => root_indent,
                None => {
                    out.push_str(&fixed(&line[..indent]));
                    root = Some(indent);
                    indent
                }
            };
            if indent < root_indent {
                return Err(unsupported.into());
            }
            started = true;
            let seq_item = trimmed == "-" || trimmed.starts_with("- ");
            if indent == root_indent {
                if seq_item {
                    // A block sequence at root indent belongs to the
                    // previous top-level key's value.
                    if ctx != Ctx::Strip {
                        out.push_str(line);
                        out.push('\n');
                    }
                    scan_line(line, indent, &mut scan);
                    continue;
                }
                let (key, after_colon) = parse_key(trimmed).ok_or(unsupported)?;
                if key == "<<" {
                    return Err(unsupported.into());
                }
                dns_child = None;
                dns_skip = false;
                if STRIP_KEYS.contains(&key.as_str()) {
                    ctx = Ctx::Strip;
                    scan_line(line, indent, &mut scan);
                    continue;
                }
                if key == "dns" {
                    let mut value = trimmed[after_colon..].trim();
                    loop {
                        if let Some(rest) = value.strip_prefix(['&', '!']) {
                            value = rest
                                .split_once([' ', '\t'])
                                .map(|(_, rest)| rest.trim())
                                .unwrap_or("");
                        } else {
                            break;
                        }
                    }
                    if value.starts_with('*') {
                        return Err("dns 不支持别名引用（可能带入 listen 监听），请展开为映射。".into());
                    }
                    if value.starts_with('{') {
                        ctx = Ctx::Dns;
                        scan_line(line, indent, &mut scan);
                        if scan.flow == 0 && scan.quote.is_none() {
                            out.push_str(&rewrite_dns_flow(&[line.to_string()])?);
                        } else {
                            dns_flow = Some(vec![line.to_string()]);
                        }
                        continue;
                    }
                    // Block mapping follows only when nothing but an anchor,
                    // tag or comment is on the line.
                    ctx = if value.is_empty() || value.starts_with('#') {
                        Ctx::Dns
                    } else {
                        Ctx::Keep
                    };
                    out.push_str(line);
                    out.push('\n');
                    scan_line(line, indent, &mut scan);
                    continue;
                }
                ctx = Ctx::Keep;
                out.push_str(line);
                out.push('\n');
                scan_line(line, indent, &mut scan);
                continue;
            }
            // indent > root_indent
            match ctx {
                Ctx::Strip => {
                    scan_line(line, indent, &mut scan);
                }
                Ctx::Keep => {
                    out.push_str(line);
                    out.push('\n');
                    scan_line(line, indent, &mut scan);
                }
                Ctx::Dns => {
                    let child = *dns_child.get_or_insert(indent);
                    if indent == child && !seq_item {
                        match parse_key(trimmed) {
                            Some((key, _)) if key == "<<" => {
                                return Err(
                                    "配置须为单文档 YAML 块映射；dns 中不支持复杂键或合并键。".into(),
                                );
                            }
                            Some((key, _))
                                if key == "listen" || key == "listen-routing-mark" =>
                            {
                                dns_skip = true;
                                scan_line(line, indent, &mut scan);
                                continue;
                            }
                            Some(_) => dns_skip = false,
                            None => dns_skip = false,
                        }
                    } else if indent < child {
                        dns_skip = false;
                    }
                    if !dns_skip {
                        out.push_str(line);
                        out.push('\n');
                    }
                    scan_line(line, indent, &mut scan);
                }
            }
        }
        if dns_flow.is_some() || scan.flow > 0 || scan.quote.is_some() {
            return Err("配置的引号或 flow 集合未闭合。".into());
        }
        if root.is_none() {
            out.push_str(&fixed(""));
        }
        Ok(out)
    }

    fn toggle_core() {
        let complaint = APP.with(|slot| {
            let mut slot = slot.borrow_mut();
            let app = slot.as_mut()?;
            let result = if app.core.is_some() {
                let restored = restore_proxy(app);
                let stopped = stop_core(app, STOP_TIMEOUT);
                restored.and(stopped)
            } else {
                start_core(app)
            };
            result.err().map(|why| (app.window, why))
        });
        if let Some((window, why)) = complaint {
            report(window, why);
        }
        refresh(true);
    }

    fn start_core(app: &mut App) -> Result<(), String> {
        let profile = app.profile.clone().ok_or("先导入订阅或本地配置。")?;
        let core = core_exe();
        if !core.is_file() {
            return Err(format!("同目录找不到核心：{}", core.display()));
        }
        app.notice = None;
        app.secret = generate_secret()?;
        prepare_runtime(&profile, &app.secret)?;
        ensure_core_home()?;
        app.core = Some(spawn_core(app, true)?);
        app.checking = true;
        app.check_started = Some(Instant::now());
        Ok(())
    }

    fn rotate_log_at(path: &Path, limit: u64) {
        if std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0) <= limit {
            return;
        }
        let first = path.with_extension("log.1");
        let second = path.with_extension("log.2");
        let _ = std::fs::remove_file(&second);
        let _ = std::fs::rename(&first, &second);
        let _ = std::fs::rename(path, &first);
    }

    fn spawn_core(app: &mut App, check: bool) -> Result<Child, String> {
        if check {
            rotate_log_at(&log_path(), LOG_ROTATE_BYTES);
        }
        // The check run truncates (after rotation); the real run appends so
        // the check output stays in the same log.
        let log = if check {
            std::fs::File::create(log_path())
        } else {
            std::fs::OpenOptions::new().create(true).append(true).open(log_path())
        }
        .map_err(|e| e.to_string())?;
        let log_err = log.try_clone().map_err(|e| e.to_string())?;
        let mut command = Command::new(core_exe());
        command
            .arg(if check { "-t" } else { "run" })
            .arg("-c")
            .arg(runtime_config());
        if !check {
            command.arg("-d").arg(core_home());
        }
        // `-t` takes no `-d`; running it from the core home makes relative
        // paths resolve the same way as the real run.
        let child = command
            .current_dir(if check { core_home() } else { exe_dir() })
            .stdin(Stdio::null())
            .stdout(log)
            .stderr(log_err)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("核心{}无法运行：{e}", if check { "校验" } else { "" }))?;
        if app.job.is_none() {
            match make_job() {
                Ok(job) => app.job = Some(job),
                Err(why) => warn_job(app, &why),
            }
        }
        let assign_error = app
            .job
            .as_ref()
            .and_then(|job| assign_job(job, &child).err());
        if let Some(why) = assign_error {
            warn_job(app, &why);
        }
        if !check {
            set_controller_secret(Some(&app.secret));
        }
        Ok(child)
    }

    fn warn_job(app: &mut App, why: &str) {
        // On Windows 7 a shell already inside another job cannot assign the
        // core to a new one; keep running, but say the guarantee is missing.
        let message = format!(
            "无法把核心放入 Job Object（{why}）：壳异常退出时核心可能残留，请手动结束 concord.exe。"
        );
        bridge::record_error("核心", &message);
        if !app.job_warned {
            app.job_warned = true;
            app.notice = Some(message);
        }
    }

    fn stop_core(app: &mut App, timeout: Duration) -> Result<(), String> {
        if let Some(child) = app.core.as_mut() {
            let already = child.try_wait().map_err(|e| format!("无法停止核心：{e}"))?;
            if already.is_none() {
                if let Err(why) = child.kill() {
                    if child.try_wait().ok().flatten().is_none() {
                        return Err(format!("无法停止核心：{why}"));
                    }
                } else if let Err(why) = wait_child(child, timeout) {
                    // Keep the child handle so the user can retry; the job
                    // object still guarantees it dies with the shell.
                    return Err(format!(
                        "核心未能在 {} 秒内停止（{why}），可再次点击停止。",
                        timeout.as_secs()
                    ));
                }
            }
            clear_core(app);
            app.secret.clear();
            let _ = std::fs::remove_file(runtime_config());
        }
        Ok(())
    }

    fn clear_core(app: &mut App) {
        app.core = None;
        app.jobs = bridge::Jobs::default();
        app.checking = false;
        app.check_started = None;
        app.controller = None;
        app.requested_mode = None;
        app.current_mode = None;
        app.controller_error = None;
        set_controller_secret(None);
    }

    fn set_proxy_checkbox(app: &App, checked: bool) {
        let Some(ui) = app.native else { return };
        unsafe {
            SendMessageW(hwnd(ui.proxy), BM_SETCHECK, usize::from(checked), 0);
        }
    }

    fn toggle_proxy() {
        let complaint = APP.with(|slot| {
            let mut slot = slot.borrow_mut();
            let app = slot.as_mut()?;
            let checked = match app.native {
                Some(ui) => unsafe { SendMessageW(hwnd(ui.proxy), BM_GETCHECK, 0, 0) == 1 },
                None => !app.proxy_on && app.saved_proxy.is_none(),
            };
            let result = if checked { enable_proxy(app) } else { restore_proxy(app) };
            set_proxy_checkbox(app, app.proxy_on);
            result.err().map(|why| (app.window, why))
        });
        if let Some((window, why)) = complaint {
            report(window, why);
        }
        refresh(true);
    }

    fn ours_proxy() -> ProxySnapshot {
        let server: Vec<u8> = wide(&format!("127.0.0.1:{MIXED_PORT}"))
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect();
        [
            Some((REG_DWORD, 1u32.to_le_bytes().to_vec())),
            Some((REG_SZ, server)),
            None,
            None,
        ]
    }

    fn proxy_journal_path() -> PathBuf {
        base_dir().join("proxy-journal.txt")
    }

    fn journal_encode(saved: &ProxySnapshot, ours: &ProxySnapshot) -> String {
        fn line(tag: &str, name: &str, value: &Option<(u32, Vec<u8>)>) -> String {
            match value {
                None => format!("{tag} {name} absent\n"),
                Some((kind, data)) => {
                    let hex: String = data.iter().map(|byte| format!("{byte:02x}")).collect();
                    format!("{tag} {name} {kind} {hex}\n")
                }
            }
        }
        let mut text = String::from("flclash32-proxy-journal v1\n");
        for (name, value) in PROXY_NAMES.into_iter().zip(saved) {
            text.push_str(&line("saved", name, value));
        }
        for (name, value) in PROXY_NAMES.into_iter().zip(ours) {
            text.push_str(&line("ours", name, value));
        }
        text
    }

    fn journal_decode(text: &str) -> Option<(ProxySnapshot, ProxySnapshot)> {
        let mut lines = text.lines();
        if lines.next()? != "flclash32-proxy-journal v1" {
            return None;
        }
        let mut saved: ProxySnapshot = [None, None, None, None];
        let mut ours: ProxySnapshot = [None, None, None, None];
        let mut seen = [false; 8];
        for line in lines {
            let mut parts = line.split(' ');
            let tag = parts.next()?;
            let name = parts.next()?;
            let index = PROXY_NAMES.iter().position(|item| *item == name)?;
            let slot = match tag {
                "saved" => index,
                "ours" => index + 4,
                _ => return None,
            };
            if seen[slot] {
                return None;
            }
            seen[slot] = true;
            let value = match parts.next()? {
                "absent" => None,
                kind => {
                    let kind: u32 = kind.parse().ok()?;
                    let hex = parts.next().unwrap_or("");
                    if hex.len() % 2 != 0 || hex.len() > 2 * 1024 * 1024 {
                        return None;
                    }
                    let mut data = Vec::with_capacity(hex.len() / 2);
                    let bytes = hex.as_bytes();
                    for pair in bytes.chunks_exact(2) {
                        let text = std::str::from_utf8(pair).ok()?;
                        data.push(u8::from_str_radix(text, 16).ok()?);
                    }
                    Some((kind, data))
                }
            };
            if parts.next().is_some() {
                return None;
            }
            if slot < 4 {
                saved[index] = value;
            } else {
                ours[index] = value;
            }
        }
        seen.iter().all(|item| *item).then_some((saved, ours))
    }

    fn value_text(value: &Option<(u32, Vec<u8>)>) -> Option<String> {
        let (kind, data) = value.as_ref()?;
        if *kind != REG_SZ && *kind != REG_EXPAND_SZ {
            return None;
        }
        let units: Vec<u16> = data
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        Some(
            String::from_utf16_lossy(&units)
                .trim_end_matches('\0')
                .to_ascii_lowercase(),
        )
    }

    fn proxy_value_eq(a: &Option<(u32, Vec<u8>)>, b: &Option<(u32, Vec<u8>)>) -> bool {
        if a == b {
            return true;
        }
        // Another writer may store the same string without the trailing NUL
        // or with a different case; that is still our value.
        match (value_text(a), value_text(b)) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        }
    }

    enum RestoreOutcome {
        Restored,
        UserChanged,
    }

    /// Restore `saved` only where the current value is still the one we set
    /// (or already the saved one). If ProxyServer now points somewhere else,
    /// the user or another program took over: touch nothing.
    fn restore_snapshot(
        saved: &ProxySnapshot,
        ours: &ProxySnapshot,
    ) -> Result<RestoreOutcome, String> {
        let key = internet_settings()?;
        let mut current: ProxySnapshot = [None, None, None, None];
        for (index, name) in PROXY_NAMES.into_iter().enumerate() {
            current[index] = read_value(&key, name)?;
        }
        if !proxy_value_eq(&current[1], &ours[1]) && !proxy_value_eq(&current[1], &saved[1]) {
            return Ok(RestoreOutcome::UserChanged);
        }
        // Order: PAC and server first, ProxyEnable last, so traffic never
        // points at our (possibly dead) core with the old enable flag, and a
        // crash mid-restore leaves a state the journal can finish.
        let mut result = Ok(());
        for index in [3, 1, 2, 0] {
            if proxy_value_eq(&current[index], &saved[index]) {
                continue;
            }
            if !proxy_value_eq(&current[index], &ours[index]) {
                continue;
            }
            let value = saved[index]
                .as_ref()
                .map(|(kind, data)| (*kind, data.as_slice()));
            result = result.and(write_value(&key, PROXY_NAMES[index], value));
        }
        result.and(refresh_proxy())?;
        Ok(RestoreOutcome::Restored)
    }

    fn remove_journal() -> Result<(), String> {
        match std::fs::remove_file(proxy_journal_path()) {
            Ok(()) => Ok(()),
            Err(why) if why.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(why) => Err(why.to_string()),
        }
    }

    /// Startup recovery: a journal left behind means the previous run died
    /// with the system proxy pointing at us. Runs only in the instance that
    /// holds the single-instance mutex.
    fn recover_proxy_journal() -> Option<String> {
        let path = proxy_journal_path();
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(why) if why.kind() == std::io::ErrorKind::NotFound => return None,
            Err(why) => {
                return Some(format!(
                    "无法读取系统代理恢复记录 {}：{why}。请检查系统代理设置。",
                    path.display()
                ));
            }
        };
        let Some((saved, ours)) = journal_decode(&text) else {
            let _ = std::fs::rename(&path, path.with_extension("txt.bad"));
            return Some(
                "系统代理恢复记录已损坏，未修改注册表；原记录已改名为 proxy-journal.txt.bad，请手动检查系统代理设置。"
                    .into(),
            );
        };
        match restore_snapshot(&saved, &ours) {
            Ok(RestoreOutcome::Restored) => match remove_journal() {
                Ok(()) => Some("检测到上次异常退出，已恢复系统代理到开启前的设置。".into()),
                Err(why) => Some(format!("已恢复系统代理，但无法删除恢复记录：{why}")),
            },
            Ok(RestoreOutcome::UserChanged) => match remove_journal() {
                Ok(()) => Some(
                    "检测到系统代理已被其他程序修改，未覆盖当前设置（上次异常退出的恢复记录已清除）。"
                        .into(),
                ),
                Err(why) => Some(format!("系统代理已被其他程序修改，未覆盖；无法删除恢复记录：{why}")),
            },
            Err(why) => Some(format!(
                "恢复系统代理失败：{why}。恢复记录保留，下次启动会重试；也可手动检查系统代理设置。"
            )),
        }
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
        let saved: ProxySnapshot = [
            read_value(&key, PROXY_NAMES[0])?,
            read_value(&key, PROXY_NAMES[1])?,
            read_value(&key, PROXY_NAMES[2])?,
            read_value(&key, PROXY_NAMES[3])?,
        ];
        let ours = ours_proxy();
        // Journal first, atomically: if the shell dies after this point, the
        // next start can restore the snapshot (PAC included).
        write_atomic(
            &proxy_journal_path(),
            journal_encode(&saved, &ours).as_bytes(),
        )
        .map_err(|why| format!("无法保存系统代理快照，未修改注册表：{why}"))?;
        app.saved_proxy = Some(saved);
        let server = ours[1].as_ref().map(|(kind, data)| (*kind, data.as_slice()));
        let write = write_value(&key, PROXY_NAMES[1], server)
            .and_then(|()| write_value(&key, PROXY_NAMES[2], None))
            .and_then(|()| write_value(&key, PROXY_NAMES[3], None))
            .and_then(|()| {
                let enable = ours[0].as_ref().map(|(kind, data)| (*kind, data.as_slice()));
                write_value(&key, PROXY_NAMES[0], enable)
            })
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
        let Some(saved) = app.saved_proxy.clone() else { return Ok(()) };
        match restore_snapshot(&saved, &ours_proxy()) {
            Ok(RestoreOutcome::Restored) => {
                remove_journal().map_err(|why| format!("已恢复系统代理，但无法删除恢复记录，将重试：{why}"))?;
                app.saved_proxy = None;
                Ok(())
            }
            Ok(RestoreOutcome::UserChanged) => {
                let _ = remove_journal();
                app.saved_proxy = None;
                app.notice = Some(
                    "系统代理已被其他程序修改，未覆盖当前设置。".into(),
                );
                bridge::record_error("系统代理", "当前值已不是本程序设置的值，未覆盖");
                Ok(())
            }
            Err(why) => Err(format!("恢复系统代理失败，将重试：{why}")),
        }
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
            let Some(ui) = app.native else { return };
            let index = unsafe { SendMessageW(hwnd(ui.mode), CB_GETCURSEL, 0, 0) };
            if app.core.is_some() && !app.checking {
                app.requested_mode = usize::try_from(index).ok().filter(|i| *i < MODES.len());
            }
        });
        refresh(false);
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
                Err(TryRecvError::Disconnected) => Err("模式/配置读取已中断：控制器请求线程提前结束（核心可能已停止或崩溃）".into()),
            };
            match result {
                Err(why) if mode.is_some() => complaint = Some(format!("模式切换失败：{why}")),
                result => {
                    (app.current_mode, app.controller_error) = controller_state(app.current_mode, result);
                }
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
        if let Some(ui) = app.native.filter(|_| mode.is_none() || app.controller.is_none()) {
            let index = app.current_mode.unwrap_or(usize::MAX);
            unsafe { SendMessageW(hwnd(ui.mode), CB_SETCURSEL, index, 0) };
        }
        complaint
    }

    fn refresh(force: bool) {
        let complaint = APP.with(|slot| {
            let mut slot = slot.borrow_mut();
            let app = slot.as_mut()?;
            let mut complaint = None;
            let exited = app
                .core
                .as_mut()
                .and_then(|child| child.try_wait().ok().flatten());
            if let Some(exit) = exited {
                let checked = app.checking;
                clear_core(app);
                if checked && exit.success() {
                    match spawn_core(app, false) {
                        Ok(core) => app.core = Some(core),
                        Err(why) => {
                            complaint = Some(why);
                            app.secret.clear();
                            let _ = std::fs::remove_file(runtime_config());
                        }
                    }
                } else {
                    complaint = Some(if checked {
                        format!("配置校验未通过（{exit}）：\n{}", log_tail().trim())
                    } else {
                        format!(
                            "核心已意外退出（{exit}），系统代理已恢复。日志尾部：\n{}",
                            log_tail().trim()
                        )
                    });
                    app.secret.clear();
                    let _ = std::fs::remove_file(runtime_config());
                }
                if app.core.is_none() {
                    if let Err(why) = restore_proxy(app) {
                        complaint.get_or_insert(why);
                    }
                }
            } else if app.checking
                && app
                    .check_started
                    .is_some_and(|started| started.elapsed() > CHECK_TIMEOUT)
            {
                if let Some(child) = app.core.as_mut() {
                    let _ = child.kill();
                }
                clear_core(app);
                app.secret.clear();
                let _ = std::fs::remove_file(runtime_config());
                complaint = Some(format!(
                    "配置校验超过 {} 秒未完成，已终止核心，未启动。",
                    CHECK_TIMEOUT.as_secs()
                ));
                if let Err(why) = restore_proxy(app) {
                    complaint.get_or_insert(why);
                }
            }
            if !app.proxy_on && app.saved_proxy.is_some() {
                let _ = restore_proxy(app);
            }
            let running = app.core.is_some() && !app.checking;
            if let Some(why) = poll_controller(app) { complaint.get_or_insert(why); }
            let Some(ui) = app.native else {
                return complaint.map(|why| (app.window, why));
            };
            set_text(ui.start, if app.checking { "取消校验" } else if running { "停止核心" } else { "启动核心" });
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
            if app.import.is_some() { status.push_str("｜正在导入…"); }
            if let Some(notice) = &app.notice {
                status.push_str(&format!("｜{notice}"));
            }
            if force || status != app.last_status {
                set_text(ui.status, &status);
                app.last_status = status;
            }
            let tail = log_tail();
            if force || tail != app.last_log {
                set_text(ui.log, &tail.replace("\r\n", "\n").replace('\n', "\r\n"));
                let end = unsafe { GetWindowTextLengthW(hwnd(ui.log)) } as usize;
                unsafe {
                    SendMessageW(hwnd(ui.log), EM_SETSEL, end, end as LPARAM);
                    SendMessageW(hwnd(ui.log), EM_SCROLLCARET, 0, 0);
                }
                app.last_log = tail;
            }
            complaint.map(|why| (app.window, why))
        });
        if let Some((window, why)) = complaint {
            report(window, why);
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
            base64_decode, controller_state, geo_candidate, journal_decode, journal_encode,
            mode_status, ours_proxy, parse_https_url, private_host, proxy_value_eq,
            resolve_redirect, rewrite_runtime, rotate_log_at, seed_geo, subscription_content,
            write_atomic,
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

        const FIXED: &str = concat!(
            "mixed-port: 7890\nport: 0\nsocks-port: 0\nredir-port: 0\ntproxy-port: 0\n",
            "bind-address: 127.0.0.1\nallow-lan: false\nmode: rule\n",
            "external-controller: 127.0.0.1:9090\nsecret: \"s3cret\"\n"
        );

        #[test]
        fn rewrite_only_replaces_root_fields() {
            let input = concat!("\u{feff}--- # start\r\n'mixed-port' : 1080\r\nmixed-port: 8888\r\n",
                "\"secret\": |\r\n  old-value\r\nallow-lan: true\r\nexternal-controller: 0.0.0.0:80\r\n",
                "proxy-groups:\r\n- name: test\r\n  secret: keep\r\n  mixed-port: 1\r\nmode: global\r\n...");
            let expected = format!(
                "--- # start\n{FIXED}proxy-groups:\n- name: test\n  secret: keep\n  mixed-port: 1\n...\n"
            );
            let result = rewrite_runtime(input, "s3cret").unwrap();
            assert_eq!(result, expected);
            assert_eq!(rewrite_runtime(&result, "s3cret").unwrap(), result);
        }

        #[test]
        fn rewrite_strips_listeners_control_and_dns_listen() {
            let input = concat!(
                "port: 7891\nsocks-port: 7892\nredir-port: 7893\ntproxy-port: 7894\n",
                "bind-address: 0.0.0.0\nauthentication:\n- user:pass\n",
                "external-controller-tls: 0.0.0.0:9443\nexternal-controller-unix: /tmp/x.sock\n",
                "external-ui: /tmp/ui\nexternal-ui-url: https://example.com/ui.zip\n",
                "listeners:\n  - {name: in, type: socks, port: 1080}\n",
                "tun:\n  enable: true\n  device: utun\n",
                "\"secr\\x65t\": smuggled\n",
                "dns:\n  enable: true\n  listen: 0.0.0.0:53\n  listen-routing-mark: 7\n",
                "  nameserver:\n    - 223.5.5.5\n",
                "rules:\n  - MATCH,DIRECT\n",
            );
            let result = rewrite_runtime(input, "s3cret").unwrap();
            assert_eq!(
                result,
                format!(
                    "{FIXED}dns:\n  enable: true\n  nameserver:\n    - 223.5.5.5\nrules:\n  - MATCH,DIRECT\n"
                )
            );
            for leaked in ["7891", "0.0.0.0", "user:pass", "9443", "smuggled", "utun"] {
                assert!(!result.contains(leaked), "{leaked} in {result}");
            }
        }

        #[test]
        fn rewrite_strips_dns_flow_listen() {
            let input = "dns: {enable: true, listen: 0.0.0.0:53, nameserver: [223.5.5.5]}\nrules: []\n";
            let result = rewrite_runtime(input, "s3cret").unwrap();
            assert_eq!(
                result,
                format!("{FIXED}dns: {{enable: true, nameserver: [223.5.5.5]}}\nrules: []\n")
            );
            let multiline = "dns: {enable: true,\n  listen: '0.0.0.0:53'}\nrules: []\n";
            let result = rewrite_runtime(multiline, "s3cret").unwrap();
            assert!(!result.contains("listen"), "{result}");
            assert!(result.contains("enable: true"), "{result}");
        }

        #[test]
        fn rewrite_keeps_multiline_flow_and_quoted_scalars() {
            let input = concat!(
                "proxies: [{name: a,\n  type: ss, server: example.com},\n{name: b, type: ss}]\n",
                "rules: [\n- MATCH,DIRECT\n]\n",
                "global-ua: \"first\nsecond\"\n",
                "proxy-groups:\n  - name: it's fine\n    type: select\n",
            );
            let result = rewrite_runtime(input, "s3cret").unwrap();
            assert_eq!(result, format!("{FIXED}{input}"));
        }

        #[test]
        fn unsafe_root_forms_are_rejected() {
            for input in ["{secret: old}", "? secret\n: old", "<<: *parent",
                "rules: []\n---\nsecret: old", "dns: *anchored", "dns:\n  <<: *base\n"]
            {
                assert!(rewrite_runtime(input, "s3cret").is_err(), "{input}");
            }
        }

        #[test]
        fn subscription_urls_require_https_and_public_hosts() {
            assert!(parse_https_url("http://example.com/sub").is_err());
            assert!(parse_https_url("https://user:pass@example.com/sub").is_err());
            let url = parse_https_url("https://Example.COM:8443/sub?token=x#frag").unwrap();
            assert_eq!(url.render(), "https://example.com:8443/sub?token=x");
            for host in ["127.0.0.1", "10.0.0.1", "172.16.0.1", "192.168.1.1",
                "169.254.1.1", "100.64.0.1", "::1", "fe80::1", "fd00::1",
                "::ffff:127.0.0.1", "localhost", "x.localhost"]
            {
                assert!(private_host(host), "{host}");
            }
            for host in ["8.8.8.8", "example.com", "2606:4700:4700::1111"] {
                assert!(!private_host(host), "{host}");
            }
        }

        #[test]
        fn redirects_resolve_without_downgrade() {
            let base = parse_https_url("https://example.com/a/b?x=1").unwrap();
            assert_eq!(
                resolve_redirect(&base, "../c").unwrap().render(),
                "https://example.com/c"
            );
            assert_eq!(
                resolve_redirect(&base, "/d?y=2").unwrap().render(),
                "https://example.com/d?y=2"
            );
            assert_eq!(
                resolve_redirect(&base, "//other.example/e").unwrap().render(),
                "https://other.example/e"
            );
            assert!(resolve_redirect(&base, "http://example.com/c").is_err());
        }

        #[test]
        fn proxy_journal_round_trips_and_values_compare() {
            let saved = [
                Some((4, 0u32.to_le_bytes().to_vec())),
                None,
                Some((1, vec![0x61, 0, 0, 0])),
                Some((1, vec![0x62, 0, 0, 0])),
            ];
            let ours = ours_proxy();
            let (decoded_saved, decoded_ours) =
                journal_decode(&journal_encode(&saved, &ours)).unwrap();
            assert_eq!(decoded_saved, saved);
            assert_eq!(decoded_ours, ours);
            assert!(journal_decode("garbage").is_none());
            // Same server string without trailing NUL still counts as ours.
            let mut no_nul = ours[1].clone().unwrap();
            no_nul.1.truncate(no_nul.1.len() - 2);
            assert!(proxy_value_eq(&Some(no_nul), &ours[1]));
            assert!(!proxy_value_eq(&saved[1], &ours[1]));
        }

        #[test]
        fn atomic_write_and_log_rotation() {
            let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos();
            let dir = std::env::temp_dir().join(format!("flclash32-atomic-{stamp}"));
            fs::create_dir(&dir).unwrap();
            let path = dir.join("core.log");
            write_atomic(&path, b"one").unwrap();
            write_atomic(&path, b"two-two").unwrap();
            assert_eq!(fs::read(&path).unwrap(), b"two-two");
            assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
            rotate_log_at(&path, 3);
            assert!(!path.exists());
            assert_eq!(fs::read(dir.join("core.log.1")).unwrap(), b"two-two");
            fs::remove_dir_all(dir).unwrap();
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
    }
}
