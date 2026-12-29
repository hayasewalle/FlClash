use super::*;
use std::cell::Cell;
use std::ffi::{c_char, CStr};
use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

const SCRIPT_CALL: u32 = 0x0400;
const HANDLE_ALL: u32 = 0xffff;
const SCRIPT_FEATURES: u32 = 8;
const SC_LOAD_DATA: u32 = 1;
const SC_ENGINE_DESTROYED: u32 = 5;
const LOAD_DISCARD: u32 = 1;
const MONITOR_TIMER: usize = 0xFC32;
const BOOT_TIMER: usize = 0xFC33;
const HTML: &[u8] = include_bytes!("../../ui/index.html");

thread_local! {
    static READY: Cell<bool> = const { Cell::new(false) };
}

#[link(name = "ole32")]
extern "system" {
    fn OleInitialize(reserved: *mut c_void) -> i32;
    fn OleUninitialize();
}

type Delegate = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM, *mut c_void, *mut i32) -> LRESULT;
type Callback = unsafe extern "system" fn(*mut Notification, *mut c_void) -> u32;
type Event = unsafe extern "system" fn(*mut c_void, *mut c_void, u32, *mut c_void) -> i32;

// ISciterAPI v9, counting pointer slots from SciterClassName (0), including platform placeholders.
#[repr(C)]
struct Api {
    version: u32,
    _0: [usize; 7],
    load_html: Option<unsafe extern "system" fn(HWND, *const u8, u32, *const u16) -> i32>,
    set_callback: Option<unsafe extern "system" fn(HWND, Callback, *mut c_void)>,
    _9: [usize; 11],
    set_option: Option<unsafe extern "system" fn(HWND, u32, usize) -> i32>,
    _21: [usize; 9],
    create_window: Option<unsafe extern "system" fn(u32, *mut RECT, Delegate, *mut c_void, HWND) -> HWND>,
    _31: [usize; 51],
    attach: Option<unsafe extern "system" fn(HWND, Event, *mut c_void, u32) -> i32>,
    _83: [usize; 51],
    string: Option<unsafe extern "system" fn(*const Value, *mut *const u16, *mut u32) -> u32>,
    set_string: Option<unsafe extern "system" fn(*mut Value, *const u16, u32, u32) -> u32>,
}

#[repr(C)]
struct Value {
    kind: u32,
    units: u32,
    data: u64,
}

#[repr(C)]
struct ScriptCall {
    name: *const c_char,
    argv: *const Value,
    argc: u32,
    result: Value,
}

#[repr(C)]
struct Notification {
    code: u32,
    window: HWND,
}

#[repr(C)]
struct LoadData {
    header: Notification,
    uri: *const u16,
    data: *const u8,
    size: u32,
}

unsafe extern "system" fn notify(note: *mut Notification, _: *mut c_void) -> u32 {
    match (*note).code {
        SC_LOAD_DATA => {
            let load = &mut *note.cast::<LoadData>();
            if load.uri.is_null() { return LOAD_DISCARD; }
            let matches = |name: &str| name.encode_utf16().chain([0]).enumerate()
                .all(|(index, unit)| *load.uri.add(index) == unit);
            let bytes: &[u8] = if matches("this://app/ui.css") {
                include_bytes!("../../ui/ui.css")
            } else if matches("this://app/ui.js") {
                include_bytes!("../../ui/ui.js")
            } else {
                return LOAD_DISCARD;
            };
            load.data = bytes.as_ptr();
            load.size = bytes.len() as u32;
        }
        SC_ENGINE_DESTROYED if READY.get() => PostQuitMessage(0),
        _ => {}
    }
    0
}

unsafe extern "system" fn event(tag: *mut c_void, _: *mut c_void, group: u32, params: *mut c_void) -> i32 {
    if params.is_null() { return 0; }
    if group == u32::MAX {
        *params.cast::<u32>() = HANDLE_ALL;
        return 1;
    }
    if group == 0 { return 1; }
    if group != SCRIPT_CALL { return 0; }
    let api = &*tag.cast::<Api>();
    let (Some(string), Some(set_string)) = (api.string, api.set_string) else { return 0 };
    let call = &mut *params.cast::<ScriptCall>();
    if call.name.is_null() || call.argc != 1 || call.argv.is_null() { return 0; }
    let Ok(name) = CStr::from_ptr(call.name).to_str() else { return 0 };
    let mut chars = null();
    let mut len = 0;
    if string(call.argv, &mut chars, &mut len) != 0 || chars.is_null() || len > 65536 { return 0; }
    let Ok(args) = String::from_utf16(std::slice::from_raw_parts(chars, len as usize)) else { return 0 };
    let reply = if name == "ready" {
        READY.set(true);
        "{\"data\":true}".to_string()
    } else if READY.get() || matches!(name, "init" | "poll") {
        bridge::call(name, &args)
    } else {
        return 0;
    };
    let text: Vec<u16> = reply.encode_utf16().collect();
    i32::from(set_string(&mut call.result, text.as_ptr(), text.len() as u32, 0) == 0)
}

unsafe extern "system" fn delegate(
    window: HWND, message: u32, wp: WPARAM, lp: LPARAM, _: *mut c_void, handled: *mut i32,
) -> LRESULT {
    if READY.get() && matches!(message, WM_CLOSE | WM_QUERYENDSESSION | WM_ENDSESSION) {
        *handled = 1;
        return window_proc(window, message, wp, lp);
    }
    0
}

unsafe extern "system" fn monitor(window: HWND, msg: u32, id: usize, _: u32) {
    window_proc(window, msg, id, 0);
}

unsafe fn bootstrap(window: HWND) -> bool {
    if READY.get() { return true; }
    if SetTimer(window, BOOT_TIMER, 4000, None) == 0 { return false; }
    let mut msg: MSG = std::mem::zeroed();
    while !READY.get() && GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
        if msg.hwnd == window && msg.message == WM_TIMER && msg.wParam == BOOT_TIMER { break; }
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    KillTimer(window, BOOT_TIMER);
    READY.get()
}

unsafe fn load() -> Option<HWND> {
    let path = std::env::current_exe().ok()?.with_file_name("sciter.dll");
    if !path.is_absolute() || !path.is_file() { return None; }
    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // The DLL owns registered window procedures; keep it mapped until process exit.
    let library = LoadLibraryW(path.as_ptr());
    if library.is_null() { return None; }
    let entry = GetProcAddress(library, c"SciterAPI".as_ptr().cast())?;
    let get_api: unsafe extern "system" fn() -> *const Api = std::mem::transmute(entry);
    let raw = get_api();
    if raw.is_null() || (*raw).version != 9 { return None; }
    let api = &*raw;
    let (create, option, callback, attach, load_html) = (
        api.create_window?, api.set_option?, api.set_callback?, api.attach?, api.load_html?,
    );
    if api.string.is_none() || api.set_string.is_none() || option(null_mut(), SCRIPT_FEATURES, 0) == 0 {
        return None;
    }
    let mut frame = RECT { left: 40, top: 32, right: 1010, bottom: 702 };
    let window = create(2 | 4 | 16, &mut frame, delegate, null_mut(), null_mut());
    if window.is_null() { return None; }
    init_app(window, None);
    callback(window, notify, null_mut());
    let base = wide("this://app/index.html");
    if attach(window, event, raw.cast_mut().cast(), HANDLE_ALL) != 0
        || load_html(window, HTML.as_ptr(), HTML.len() as u32, base.as_ptr()) == 0
        || !bootstrap(window) || SetTimer(window, MONITOR_TIMER, 1000, Some(monitor)) == 0
    {
        READY.set(false);
        DestroyWindow(window);
        return None;
    }
    Some(window)
}

pub(super) unsafe fn run() -> bool {
    let ole = OleInitialize(null_mut()) >= 0;
    let window = load();
    if let Some(window) = window {
        ShowWindow(window, SW_SHOW);
        UpdateWindow(window);
        message_loop();
    }
    if ole { OleUninitialize(); }
    window.is_some()
}

#[cfg(all(test, target_pointer_width = "32"))]
#[test]
fn sdk_x86_layout() {
    use std::mem::{offset_of, size_of};
    assert_eq!(offset_of!(Api, load_html), 32);
    assert_eq!(offset_of!(Api, set_callback), 36);
    assert_eq!(offset_of!(Api, set_option), 84);
    assert_eq!(offset_of!(Api, create_window), 124);
    assert_eq!(offset_of!(Api, attach), 332);
    assert_eq!(offset_of!(Api, string), 540);
    assert_eq!(offset_of!(Api, set_string), 544);
    assert_eq!(offset_of!(LoadData, data), 12);
    assert_eq!(offset_of!(ScriptCall, result), 16);
    assert_eq!(size_of::<ScriptCall>(), 32);
}
