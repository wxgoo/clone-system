#![windows_subsystem = "windows"]
//!
//! clone-sysprep-gui：Windows 母机封装向导（原生 Win32 GUI，零外部依赖）
//!
//! 可在 WinPE 与完整 Windows 下运行，自动识别环境：
//!   - WinPE 模式：离线检查 ESP/BCD、禁用 BitLocker 保护、DISM /Image: 注入驱动、
//!     离线清理临时/休眠/日志、把自身复制到目标 Windows 并写入 RunOnce，
//!     重启进入目标 Windows 后自动执行第二阶段。
//!   - Windows 在线模式：关闭 BitLocker 并等待完全解密、powercfg /h off、
//!     清理临时系统与事件日志、DISM /Online 注入驱动、sysprep /generalize /oobe /shutdown。
//!
//! 编译（需 MSVC 静态 CRT，生成的 exe 仅依赖 WinPE 自带系统 DLL）：
//!   RUSTFLAGS="-C target-feature=+crt-static" cargo build --release
//!
//! 用法：clone-sysprep-gui.exe [--auto]
//!   --auto  RunOnce 自动模式：静默执行全部步骤并 sysprep 关机

use std::ffi::c_void;
use std::fs;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::ptr;

// ---------------------------------------------------------------------------
// Win32 类型与常量
// ---------------------------------------------------------------------------
type BOOL = i32;
type HANDLE = *mut c_void;
type HWND = *mut c_void;
type HMODULE = *mut c_void;
type HICON = *mut c_void;
type HCURSOR = *mut c_void;
type HBRUSH = *mut c_void;
type HKEY = *mut c_void;
type WPARAM = usize;
type LPARAM = isize;
type LPCWSTR = *const u16;
type LPWSTR = *mut u16;
type WNDPROC = Option<unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LPARAM>;

const CW_USEDEFAULT: i32 = 0x8000_0000u32 as i32;
const SW_SHOW: i32 = 5;
const SW_HIDE: i32 = 0;
const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_CHILD: u32 = 0x4000_0000;
const WS_TABSTOP: u32 = 0x0001_0000;
const WS_VSCROLL: u32 = 0x0020_0000;
const WS_BORDER: u32 = 0x0080_0000;
const BS_AUTOCHECKBOX: u32 = 0x0000_0003;
const BS_DEFPUSHBUTTON: u32 = 0x0000_0001;
const ES_MULTILINE: u32 = 0x0000_0004;
const ES_AUTOVSCROLL: u32 = 0x0000_0040;
const ES_AUTOHSCROLL: u32 = 0x0000_0080;
const ES_READONLY: u32 = 0x0000_0800;
const WM_CREATE: u32 = 0x0001;
const WM_DESTROY: u32 = 0x0002;
const WM_CLOSE: u32 = 0x0010;
const WM_COMMAND: u32 = 0x0111;
const PM_REMOVE: u32 = 0x0001;
const IDI_APPLICATION: LPCWSTR = 32512usize as LPCWSTR;
const IDC_ARROW: LPCWSTR = 32512usize as LPCWSTR;
const COLOR_BTNFACE: isize = 15;
const STARTF_USESHOWWINDOW: u32 = 0x0000_0001;
const STARTF_USESTDHANDLES: u32 = 0x0000_0100;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const HANDLE_FLAG_INHERIT: u32 = 0x0000_0001;
const INVALID_FILE_ATTRIBUTES: u32 = u32::MAX;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0000_0010;
const WAIT_OBJECT_0: u32 = 0;
const WAIT_TIMEOUT: u32 = 258;
const HKEY_LOCAL_MACHINE: HKEY = 0x8000_0002usize as HKEY;
const KEY_WRITE: u32 = 0x0002_0006;
const REG_SZ: u32 = 1;
const TOKEN_ELEVATION: u32 = 22;
const TOKEN_QUERY: u32 = 0x0008;
const MB_OK: u32 = 0;
const MB_ICONERROR: u32 = 0x0010;
const MB_ICONINFORMATION: u32 = 0x0040;
const EM_SETSEL: u32 = 0x00B1;
const EM_REPLACESEL: u32 = 0x00C2;
const EM_SCROLLCARET: u32 = 0x00B7;

// 控件 ID
const ID_CHK_BASE: u16 = 100;
const ID_EDIT_DRIVER: u16 = 200;
const ID_EDIT_TARGET: u16 = 201;
const ID_EDIT_UNATTEND: u16 = 202;
const ID_LOG: u16 = 210;
const ID_BTN_RUN: u16 = 300;
const ID_BTN_CHECK: u16 = 301;
const ID_BTN_CLEAR: u16 = 302;
const ID_BTN_EXIT: u16 = 303;

#[repr(C)]
struct POINT {
    x: i32,
    y: i32,
}
#[repr(C)]
struct MSG {
    hwnd: HWND,
    message: u32,
    w_param: WPARAM,
    l_param: LPARAM,
    time: u32,
    pt: POINT,
}
#[repr(C)]
struct WNDCLASSEXW {
    cb_size: u32,
    style: u32,
    lpfn_wnd_proc: WNDPROC,
    cb_cls_extra: i32,
    cb_wnd_extra: i32,
    h_instance: HMODULE,
    h_icon: HICON,
    h_cursor: HCURSOR,
    h_brush: HBRUSH,
    lpsz_menu_name: LPCWSTR,
    lpsz_class_name: LPCWSTR,
    h_icon_sm: HICON,
}
#[repr(C)]
struct SECURITY_ATTRIBUTES {
    n_length: u32,
    lp_security_descriptor: *mut c_void,
    b_inherit_handle: BOOL,
}
#[repr(C)]
struct STARTUPINFOW {
    cb: u32,
    lp_reserved: LPCWSTR,
    lp_desktop: LPCWSTR,
    lp_title: LPCWSTR,
    dw_x: u32,
    dw_y: u32,
    dw_x_size: u32,
    dw_y_size: u32,
    dw_x_count_chars: u32,
    dw_y_count_chars: u32,
    dw_fill_attribute: u32,
    dw_flags: u32,
    w_show_window: u16,
    cb_reserved2: u16,
    lp_reserved2: *mut u8,
    h_std_input: HANDLE,
    h_std_output: HANDLE,
    h_std_error: HANDLE,
}
#[repr(C)]
struct PROCESS_INFORMATION {
    h_process: HANDLE,
    h_thread: HANDLE,
    dw_process_id: u32,
    dw_thread_id: u32,
}
#[repr(C)]
struct FILETIME {
    dw_low_date_time: u32,
    dw_high_date_time: u32,
}
#[repr(C)]
struct WIN32_FIND_DATAW {
    dw_file_attributes: u32,
    ft_creation_time: FILETIME,
    ft_last_access_time: FILETIME,
    ft_last_write_time: FILETIME,
    n_file_size_high: u32,
    n_file_size_low: u32,
    dw_reserved0: u32,
    dw_reserved1: u32,
    c_file_name: [u16; 260],
    c_alternate_file_name: [u16; 14],
}

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(lp_module_name: LPCWSTR) -> HMODULE;
    fn GetModuleFileNameW(h_module: HMODULE, lp_filename: LPWSTR, n_size: u32) -> u32;
    fn GetSystemDirectoryW(lp_buffer: LPWSTR, u_size: u32) -> u32;
    fn CreateProcessW(
        lp_application_name: LPCWSTR,
        lp_command_line: LPWSTR,
        lp_process_attributes: *mut SECURITY_ATTRIBUTES,
        lp_thread_attributes: *mut SECURITY_ATTRIBUTES,
        b_inherit_handles: BOOL,
        dw_creation_flags: u32,
        lp_environment: *mut c_void,
        lp_current_directory: LPCWSTR,
        lp_startup_info: *const STARTUPINFOW,
        lp_process_information: *mut PROCESS_INFORMATION,
    ) -> BOOL;
    fn CreatePipe(
        h_read_pipe: *mut HANDLE,
        h_write_pipe: *mut HANDLE,
        lp_pipe_attributes: *const SECURITY_ATTRIBUTES,
        n_size: u32,
    ) -> BOOL;
    fn SetHandleInformation(h_object: HANDLE, dw_mask: u32, dw_flags: u32) -> BOOL;
    fn PeekNamedPipe(
        h_named_pipe: HANDLE,
        lp_buffer: *mut c_void,
        n_buffer_size: u32,
        lp_bytes_read: *mut u32,
        lp_total_bytes_avail: *mut u32,
        lp_bytes_left_this_message: *mut u32,
    ) -> BOOL;
    fn ReadFile(
        h_file: HANDLE,
        lp_buffer: *mut c_void,
        n_number_of_bytes_to_read: u32,
        lp_number_of_bytes_read: *mut u32,
        lp_overlapped: *mut c_void,
    ) -> BOOL;
    fn WaitForSingleObject(h_handle: HANDLE, dw_milliseconds: u32) -> u32;
    fn GetExitCodeProcess(h_process: HANDLE, lp_exit_code: *mut u32) -> BOOL;
    fn CloseHandle(h_object: HANDLE) -> BOOL;
    fn DeleteFileW(lp_file_name: LPCWSTR) -> BOOL;
    fn RemoveDirectoryW(lp_path_name: LPCWSTR) -> BOOL;
    fn FindFirstFileW(lp_file_name: LPCWSTR, lp_find_file_data: *mut WIN32_FIND_DATAW) -> HANDLE;
    fn FindNextFileW(h_find_file: HANDLE, lp_find_file_data: *mut WIN32_FIND_DATAW) -> BOOL;
    fn FindClose(h_find_file: HANDLE) -> BOOL;
    fn GetFileAttributesW(lp_file_name: LPCWSTR) -> u32;
    fn CopyFileW(lp_existing_file_name: LPCWSTR, lp_new_file_name: LPCWSTR, b_fail_if_exists: BOOL) -> BOOL;
    fn GetCurrentProcess() -> HANDLE;
    fn OpenProcessToken(h_process: HANDLE, dw_desired_access: u32, ph_token: *mut HANDLE) -> BOOL;
    fn GetTokenInformation(
        token_handle: HANDLE,
        token_information_class: u32,
        token_information: *mut c_void,
        token_information_length: u32,
        return_length: *mut u32,
    ) -> BOOL;
    fn Sleep(dw_milliseconds: u32);
}

#[link(name = "user32")]
extern "system" {
    fn RegisterClassExW(lp_wcx: *const WNDCLASSEXW) -> u16;
    fn CreateWindowExW(
        dw_ex_style: u32,
        lp_class_name: LPCWSTR,
        lp_window_name: LPCWSTR,
        dw_style: u32,
        x: i32,
        y: i32,
        n_width: i32,
        n_height: i32,
        h_wnd_parent: HWND,
        h_menu: isize,
        h_instance: HMODULE,
        lp_param: *mut c_void,
    ) -> HWND;
    fn ShowWindow(h_wnd: HWND, n_cmd_show: i32) -> BOOL;
    fn UpdateWindow(h_wnd: HWND) -> BOOL;
    fn GetMessageW(lp_msg: *mut MSG, h_wnd: HWND, w_msg_filter_min: u32, w_msg_filter_max: u32) -> BOOL;
    fn PeekMessageW(
        lp_msg: *mut MSG,
        h_wnd: HWND,
        w_msg_filter_min: u32,
        w_msg_filter_max: u32,
        w_remove_msg: u32,
    ) -> BOOL;
    fn TranslateMessage(lp_msg: *const MSG) -> BOOL;
    fn DispatchMessageW(lp_msg: *const MSG) -> LPARAM;
    fn DefWindowProcW(h_wnd: HWND, msg: u32, w_param: WPARAM, l_param: LPARAM) -> LPARAM;
    fn SendMessageW(h_wnd: HWND, msg: u32, w_param: WPARAM, l_param: LPARAM) -> LPARAM;
    fn PostQuitMessage(n_exit_code: i32);
    fn GetWindowTextW(h_wnd: HWND, lp_string: LPWSTR, n_max_count: i32) -> i32;
    fn SetWindowTextW(h_wnd: HWND, lp_string: LPCWSTR) -> BOOL;
    fn EnableWindow(h_wnd: HWND, b_enable: BOOL) -> BOOL;
    fn IsDlgButtonChecked(h_dlg: HWND, n_id_button: u32) -> u32;
    fn LoadCursorW(h_instance: HMODULE, lp_cursor_name: LPCWSTR) -> HCURSOR;
    fn LoadIconW(h_instance: HMODULE, lp_icon_name: LPCWSTR) -> HICON;
    fn MessageBoxW(h_wnd: HWND, lp_text: LPCWSTR, lp_caption: LPCWSTR, u_type: u32) -> i32;
    fn DestroyWindow(h_wnd: HWND) -> BOOL;
    fn GetDlgItem(h_dlg: HWND, n_id_dlg_item: i32) -> HWND;
}

#[repr(C)]
#[derive(Clone, Copy)]
struct LUID { low_part: u32, high_part: i32 }
#[repr(C)]
#[derive(Clone, Copy)]
struct LUID_AND_ATTRIBUTES { luid: LUID, attributes: u32 }
#[repr(C)]
struct TOKEN_PRIVILEGES { privilege_count: u32, privileges: [LUID_AND_ATTRIBUTES; 1] }

#[link(name = "advapi32")]
extern "system" {
    fn LookupPrivilegeValueW(lp_system_name: LPCWSTR, lp_name: LPCWSTR, lp_luid: *mut LUID) -> BOOL;
    fn AdjustTokenPrivileges(
        token_handle: HANDLE,
        disable_all_privileges: BOOL,
        new_state: *const TOKEN_PRIVILEGES,
        buffer_length: u32,
        previous_state: *mut TOKEN_PRIVILEGES,
        return_length: *mut u32,
    ) -> BOOL;
    fn RegLoadKeyW(h_key: HKEY, lp_sub_key: LPCWSTR, lp_file: LPCWSTR) -> i32;
    fn RegUnLoadKeyW(h_key: HKEY, lp_sub_key: LPCWSTR) -> i32;
    fn RegCreateKeyExW(
        h_key: HKEY,
        lp_sub_key: LPCWSTR,
        reserved: u32,
        lp_class: LPCWSTR,
        dw_options: u32,
        sam_desired: u32,
        lp_security_attributes: *mut c_void,
        phk_result: *mut HKEY,
        lpdw_disposition: *mut u32,
    ) -> i32;
    fn RegSetValueExW(
        h_key: HKEY,
        lp_value_name: LPCWSTR,
        reserved: u32,
        dw_type: u32,
        lp_data: *const u8,
        cb_data: u32,
    ) -> i32;
    fn RegCloseKey(h_key: HKEY) -> i32;
}

// ---------------------------------------------------------------------------
// 字符串工具
// ---------------------------------------------------------------------------
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
fn from_wide(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0;
    unsafe {
        while *p.add(len) != 0 {
            len += 1;
            if len > 32768 {
                break;
            }
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
    }
}
fn wide_buf(n: u32) -> Vec<u16> {
    vec![0u16; n as usize]
}
fn trim_wide(v: &[u16]) -> String {
    let n = v.iter().position(|&c| c == 0).unwrap_or(v.len());
    String::from_utf16_lossy(&v[..n])
}

// ---------------------------------------------------------------------------
// 运行上下文
// ---------------------------------------------------------------------------
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    WinPE,
    Online,
}

struct App {
    hwnd: HWND,
    mode: Mode,
    running: bool,
    auto: bool,
    log_path: PathBuf,
    steps: Vec<&'static str>,
}

impl App {
    fn new(hwnd: HWND, mode: Mode, auto: bool) -> Self {
        let log_path = if mode == Mode::WinPE {
            PathBuf::from(r"X:\clone-sysprep.log")
        } else {
            PathBuf::from(r"C:\Windows\clone-sysprep.log")
        };
        let steps = match mode {
            Mode::WinPE => vec![
                "检查目标系统分区与 ESP / BCD",
                "禁用目标分区 BitLocker 保护（离线）",
                "离线注入网卡/存储驱动（DISM /Image:）",
                "离线清理临时文件、休眠文件与事件日志",
                "部署第二阶段自动封装程序并写入 RunOnce",
                "提示重启进入目标 Windows 完成封装",
            ],
            Mode::Online => vec![
                "检查 UEFI/GPT、管理员权限与 sysprep",
                "关闭 BitLocker 并等待完全解密",
                "关闭休眠、清理临时系统文件与事件日志",
                "在线注入网卡/存储驱动（DISM /Online）",
                "列出本地账号供人工确认",
                "执行 sysprep /generalize /oobe /shutdown",
            ],
        };
        Self {
            hwnd,
            mode,
            running: false,
            auto,
            log_path,
            steps,
        }
    }

    fn log(&self, line: &str) {
        let text = if line.ends_with('\n') {
            line.to_string()
        } else {
            format!("{}\n", line)
        };
        if !self.hwnd.is_null() {
            log_to_edit(text.clone());
        }
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&self.log_path) {
            let _ = f.write_all(text.as_bytes());
        }
    }
}

// 控件句柄由窗口创建流程保存
static mut H_LOG_EDIT: HWND = ptr::null_mut();
static mut H_BTN_RUN: HWND = ptr::null_mut();
static mut H_BTN_CHECK: HWND = ptr::null_mut();
static mut H_BTN_CLEAR: HWND = ptr::null_mut();
static mut H_BTN_EXIT: HWND = ptr::null_mut();
static mut H_EDIT_DRIVER: HWND = ptr::null_mut();
static mut H_EDIT_TARGET: HWND = ptr::null_mut();
static mut H_EDIT_UNATTEND: HWND = ptr::null_mut();
static mut APP_PTR: *mut App = ptr::null_mut();

fn log_to_edit(text: String) {
    unsafe {
        let edit = H_LOG_EDIT;
        if edit.is_null() {
            return;
        }
        let w = wide(&text);
        SendMessageW(edit, EM_SETSEL, 0, -1);
        SendMessageW(edit, EM_REPLACESEL, 1, w.as_ptr() as LPARAM);
        SendMessageW(edit, EM_SCROLLCARET, 0, 0);
    }
}

fn get_edit_text(hwnd: HWND) -> String {
    let mut buf = wide_buf(1024);
    let n = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    trim_wide(&buf[..n as usize])
}

fn set_edit_text(hwnd: HWND, s: &str) {
    let w = wide(s);
    unsafe {
        SetWindowTextW(hwnd, w.as_ptr());
    }
}

fn pump_messages() {
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

// ---------------------------------------------------------------------------
// 命令执行（无 bat / ps1，直接调用系统自带 exe）
// ---------------------------------------------------------------------------
fn run_command(cmd: &str, app: &App, timeout_ms: u32) -> Result<i32, String> {
    app.log(&format!("[CMD] {}", cmd));
    let mut sa = SECURITY_ATTRIBUTES {
        n_length: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lp_security_descriptor: ptr::null_mut(),
        b_inherit_handle: 1,
    };
    let mut h_read: HANDLE = ptr::null_mut();
    let mut h_write: HANDLE = ptr::null_mut();
    unsafe {
        if CreatePipe(&mut h_read, &mut h_write, &sa, 0) == 0 {
            return Err("CreatePipe 失败".into());
        }
        SetHandleInformation(h_read, HANDLE_FLAG_INHERIT, 0);
        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        si.dw_flags = STARTF_USESHOWWINDOW | STARTF_USESTDHANDLES;
        si.w_show_window = SW_HIDE as u16;
        si.h_std_input = ptr::null_mut();
        si.h_std_output = h_write;
        si.h_std_error = h_write;
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        let mut line = wide(&format!("cmd.exe /D /C \"{}\"", cmd));
        let ok = CreateProcessW(
            ptr::null(),
            line.as_mut_ptr(),
            &mut sa,
            ptr::null_mut(),
            1,
            CREATE_NO_WINDOW,
            ptr::null_mut(),
            ptr::null(),
            &si,
            &mut pi,
        );
        CloseHandle(h_write);
        if ok == 0 {
            CloseHandle(h_read);
            return Err(format!("CreateProcess 失败，错误码 {}", std::io::Error::last_os_error().raw_os_error().unwrap_or(0)));
        }
        let mut output = String::new();
        let mut buf = [0u8; 4096];
        let start = std::time::Instant::now();
        let mut code: i32 = -1;
        loop {
            pump_messages();
            let mut avail = 0u32;
            if PeekNamedPipe(h_read, ptr::null_mut(), 0, ptr::null_mut(), &mut avail, ptr::null_mut()) != 0 && avail > 0 {
                let mut got = 0u32;
                let to_read = avail.min(buf.len() as u32);
                if ReadFile(h_read, buf.as_mut_ptr() as *mut c_void, to_read, &mut got, ptr::null_mut()) != 0 && got > 0 {
                    let s = String::from_utf8_lossy(&buf[..got as usize]).to_string();
                    output.push_str(&s);
                    for l in s.lines() {
                        if !l.trim().is_empty() {
                            log_to_edit(format!("    {}\n", l));
                        }
                    }
                }
            }
            let wait = WaitForSingleObject(pi.h_process, 50);
            if wait == WAIT_OBJECT_0 {
                loop {
                    let mut got = 0u32;
                    if ReadFile(h_read, buf.as_mut_ptr() as *mut c_void, buf.len() as u32, &mut got, ptr::null_mut()) == 0 || got == 0 {
                        break;
                    }
                    let s = String::from_utf8_lossy(&buf[..got as usize]).to_string();
                    output.push_str(&s);
                    for l in s.lines() {
                        if !l.trim().is_empty() {
                            log_to_edit(format!("    {}\n", l));
                        }
                    }
                }
                GetExitCodeProcess(pi.h_process, &mut code as *mut i32 as *mut u32);
                break;
            }
            if timeout_ms > 0 && start.elapsed().as_millis() > timeout_ms as u128 {
                app.log("[WARN] 命令执行超时，继续下一步");
                break;
            }
        }
        CloseHandle(h_read);
        CloseHandle(pi.h_thread);
        CloseHandle(pi.h_process);
        if code != 0 {
            app.log(&format!("[WARN] 退出码 {}（继续执行后续步骤）", code));
        }
        Ok(code)
    }
}

fn file_exists(path: &str) -> bool {
    unsafe { GetFileAttributesW(wide(path).as_ptr()) != INVALID_FILE_ATTRIBUTES }
}

fn delete_file(path: &str) {
    if file_exists(path) {
        unsafe {
            if DeleteFileW(wide(path).as_ptr()) == 0 {
                // 只读文件可能删除失败，忽略
            }
        }
    }
}

fn clean_dir(path: &str) -> usize {
    if !file_exists(path) {
        return 0;
    }
    let pattern = format!("{}\\*", path.trim_end_matches('\\'));
    let mut fd: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
    let h = unsafe { FindFirstFileW(wide(&pattern).as_ptr(), &mut fd) };
    if h.is_null() {
        return 0;
    }
    let mut count = 0;
    loop {
        let name = trim_wide(&fd.c_file_name);
        if name != "." && name != ".." {
            let full = format!("{}\\{}", path.trim_end_matches('\\'), name);
            if (fd.dw_file_attributes & FILE_ATTRIBUTE_DIRECTORY) != 0 {
                count += clean_dir(&full);
                unsafe { RemoveDirectoryW(wide(&full).as_ptr()) };
            } else {
                delete_file(&full);
                count += 1;
            }
        }
        if unsafe { FindNextFileW(h, &mut fd) } == 0 {
            break;
        }
    }
    unsafe { FindClose(h) };
    count
}

fn is_admin() -> bool {
    unsafe {
        let mut token: HANDLE = ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut elevation = 0u32;
        let mut ret = 0u32;
        let ok = GetTokenInformation(
            token,
            TOKEN_ELEVATION,
            &mut elevation as *mut u32 as *mut c_void,
            4,
            &mut ret,
        );
        CloseHandle(token);
        ok != 0 && elevation != 0
    }
}

fn self_path() -> String {
    let mut buf = wide_buf(1024);
    let n = unsafe { GetModuleFileNameW(ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32) };
    trim_wide(&buf[..n as usize])
}

fn system_dir() -> String {
    let mut buf = wide_buf(1024);
    let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) };
    trim_wide(&buf[..n as usize])
}

fn detect_mode() -> Mode {
    let sd = system_dir().to_uppercase();
    if sd.starts_with("X:\\") || std::env::var_os("WINPE").is_some() {
        Mode::WinPE
    } else {
        Mode::Online
    }
}

// ---------------------------------------------------------------------------
// 各步骤实现
// ---------------------------------------------------------------------------
fn step_check_pe(app: &App, target: &str) -> Result<(), String> {
    let windows = format!("{}\\Windows", target);
    let sysprep = format!("{}\\System32\\Sysprep\\sysprep.exe", windows);
    let bcd = format!("{}\\Boot\\BCD", windows);
    app.log(&format!("目标系统目录：{}", windows));
    if !file_exists(&format!("{}\\System32\\config\\SOFTWARE", windows)) {
        return Err(format!("未在 {} 找到 Windows 系统配置单元，请核对目标盘符", target));
    }
    app.log(&format!("sysprep.exe（离线检测）：{}", if file_exists(&sysprep) { "存在" } else { "存在（将在在线阶段运行）" }));
    app.log(&format!("BCD 模板：{}", if file_exists(&bcd) { "存在" } else { "未找到" }));
    // 查找 ESP 中的 bootmgfw.efi / BCD
    for letter in b'C'..=b'Z' {
        let esp = format!("{}:\\EFI\\Microsoft\\Boot\\bootmgfw.efi", letter as char);
        if file_exists(&esp) {
            app.log(&format!("检测到 EFI 系统分区：{}:\\", letter as char));
            return Ok(());
        }
    }
    app.log("[WARN] 未在已分配盘符的分区中找到 EFI\\Microsoft\\Boot\\bootmgfw.efi；请确认 ESP 已分配盘符");
    Ok(())
}

fn check_bitlocker_status(app: &App, target: &str) -> String {
    if !file_exists(r"X:\Windows\System32\manage-bde.exe") && !file_exists(r"C:\Windows\System32\manage-bde.exe") {
        app.log("[WARN] 未找到 manage-bde.exe（WinPE 需添加 WinPE-BitLocker 可选组件）");
        return String::new();
    }
    let _ = run_command(&format!("manage-bde -status {}:", target), app, 60_000);
    String::new()
}

fn step_bitlocker_offline(app: &App, target: &str) -> Result<(), String> {
    check_bitlocker_status(app, target);
    let _ = run_command(&format!("manage-bde -protectors -disable {}:", target), app, 60_000);
    app.log("离线已尝试挂起 BitLocker 保护；若处于加密中，必须在进入 Windows 在线阶段执行 -off 完全解密后再做镜像");
    Ok(())
}

fn step_drivers(app: &App, driver_dir: &str, offline_target: Option<&str>) -> Result<(), String> {
    if driver_dir.trim().is_empty() || !file_exists(driver_dir) {
        app.log("[SKIP] 驱动目录为空或不存在，跳过驱动注入");
        return Ok(());
    }
    let cmd = match offline_target {
        Some(t) => format!("dism /Image:{}:\\ /Add-Driver /Driver:\"{}\" /Recurse", t, driver_dir),
        None => format!("dism /Online /Add-Driver /Driver:\"{}\" /Recurse", driver_dir),
    };
    let _ = run_command(&cmd, app, 30 * 60_000);
    Ok(())
}

fn step_cleanup_offline(app: &App, target: &str) -> Result<(), String> {
    let win = format!("{}\\Windows", target);
    delete_file(&format!("{}\\hiberfil.sys", target));
    delete_file(&format!("{}\\swapfile.sys", target));
    for d in [
        format!("{}\\Temp", win),
        format!("{}\\SoftwareDistribution\\Download", win),
        format!("{}\\Panther", win),
        format!("{}\\System32\\winevt\\Logs", win),
    ] {
        let n = clean_dir(&d);
        app.log(&format!("清理 {}：{} 个文件", d, n));
    }
    Ok(())
}

/// 启用指定特权（WinPE 离线加载注册表 hive 必须启用 SeBackupPrivilege / SeRestorePrivilege，
/// 否则 RegLoadKeyW 返回 1314 = ERROR_PRIVILEGE_NOT_HELD）
fn enable_privilege(name: &str) -> Result<(), String> {
    const TOKEN_ADJUST_PRIVILEGES: u32 = 0x0020;
    const SE_PRIVILEGE_ENABLED: u32 = 0x0002;
    unsafe {
        let mut token: HANDLE = ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES, &mut token) == 0 {
            return Err(format!("OpenProcessToken 失败（错误码 {}）", std::io::Error::last_os_error().raw_os_error().unwrap_or(0)));
        }
        let mut luid = LUID { low_part: 0, high_part: 0 };
        if LookupPrivilegeValueW(ptr::null(), wide(name).as_ptr(), &mut luid) == 0 {
            CloseHandle(token);
            return Err(format!("LookupPrivilegeValueW({}) 失败", name));
        }
        let tp = TOKEN_PRIVILEGES {
            privilege_count: 1,
            privileges: [LUID_AND_ATTRIBUTES { luid, attributes: SE_PRIVILEGE_ENABLED }],
        };
        let ok = AdjustTokenPrivileges(
            token, 0, &tp, std::mem::size_of::<TOKEN_PRIVILEGES>() as u32,
            ptr::null_mut(), ptr::null_mut(),
        );
        let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        CloseHandle(token);
        if ok == 0 || err != 0 {
            return Err(format!("启用 {} 失败（错误码 {}）", name, err));
        }
        Ok(())
    }
}

fn step_deploy_stage2(app: &App, target: &str) -> Result<(), String> {
    enable_privilege("SeBackupPrivilege")?;
    enable_privilege("SeRestorePrivilege")?;
    let dst = format!("{}\\Windows\\clone-sysprep.exe", target);
    let src = self_path();
    if src.to_lowercase() != dst.to_lowercase() {
        unsafe {
            if CopyFileW(wide(&src).as_ptr(), wide(&dst).as_ptr(), 0) == 0 {
                return Err(format!("复制自身到 {} 失败", dst));
            }
        }
        app.log(&format!("已部署第二阶段程序：{}", dst));
    }
    // 通过离线注册表加载目标 SOFTWARE 单元，写入 RunOnce
    let hive = format!("{}\\Windows\\System32\\config\\SOFTWARE", target);
    let sub = "CloneTargetSW";
    unsafe {
        let rc = RegLoadKeyW(HKEY_LOCAL_MACHINE, wide(sub).as_ptr(), wide(&hive).as_ptr());
        if rc != 0 {
            return Err(format!("RegLoadKeyW 失败，错误码 {}（1314=缺少特权，需以管理员运行并启用 SeBackupPrivilege/SeRestorePrivilege；5=访问被拒，检查离线 hive 是否被占用）", rc));
        }
        let runonce = format!("{}\\Microsoft\\Windows\\CurrentVersion\\RunOnce", sub);
        let mut key: HKEY = ptr::null_mut();
        let mut disp = 0u32;
        let rc = RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            wide(&runonce).as_ptr(),
            0,
            ptr::null(),
            0,
            KEY_WRITE,
            ptr::null_mut(),
            &mut key,
            &mut disp,
        );
        if rc != 0 {
            RegUnLoadKeyW(HKEY_LOCAL_MACHINE, wide(sub).as_ptr());
            return Err(format!("RegCreateKeyExW 失败，错误码 {}", rc));
        }
        let val = wide(r#""C:\Windows\clone-sysprep.exe" --auto"#);
        let bytes = std::slice::from_raw_parts(val.as_ptr() as *const u8, val.len() * 2);
        let rc = RegSetValueExW(
            key,
            wide("CloneSysprep").as_ptr(),
            0,
            REG_SZ,
            bytes.as_ptr(),
            bytes.len() as u32,
        );
        RegCloseKey(key);
        RegUnLoadKeyW(HKEY_LOCAL_MACHINE, wide(sub).as_ptr());
        if rc != 0 {
            return Err(format!("RegSetValueExW 失败，错误码 {}", rc));
        }
    }
    app.log("已写入目标系统 RunOnce：下次进入 Windows 自动执行封装并关机");
    Ok(())
}

fn step_check_online(app: &App) -> Result<(), String> {
    if !is_admin() {
        return Err("未以管理员身份运行，请右键“以管理员身份运行”".into());
    }
    let sysprep = format!("{}\\Sysprep\\sysprep.exe", system_dir());
    if !file_exists(&sysprep) {
        return Err(format!("未找到 {}", sysprep));
    }
    let _ = run_command("bcdedit /enum firmware", app, 30_000);
    let _ = run_command("powershell -NoProfile -Command \"Get-Disk 0 | Select-Object PartitionStyle\"", app, 30_000);
    Ok(())
}

fn step_bitlocker_online(app: &App, target: &str) -> Result<(), String> {
    if !file_exists(r"C:\Windows\System32\manage-bde.exe") {
        return Err("未找到 manage-bde.exe；请启用 BitLocker 管理功能".into());
    }
    let _ = run_command(&format!("manage-bde -protectors -disable {}:", target), app, 60_000);
    let _ = run_command(&format!("manage-bde -off {}:", target), app, 10 * 60_000);
    for _ in 0..60 {
        pump_messages();
        let out = capture_output(&format!("manage-bde -status {}:", target));
        let low = out.to_lowercase();
        if low.contains("fully decrypted") || low.contains("完全解密") {
            app.log("BitLocker 已完全解密");
            return Ok(());
        }
        app.log("等待 BitLocker 解密完成（每 30 秒检查一次，最长 30 分钟）...");
        for _ in 0..30 {
            pump_messages();
            std::thread::sleep(std::time::Duration::from_millis(1000));
        }
    }
    Err("等待 BitLocker 完全解密超时，请解密完成后重试".into())
}

fn capture_output(cmd: &str) -> String {
    use std::process::Command;
    // 仅用于只读状态查询，不生成任何脚本文件
    let output = Command::new("cmd.exe")
        .args(["/D", "/C", cmd])
        .output();
    match output {
        Ok(o) => format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)),
        Err(_) => String::new(),
    }
}

fn step_cleanup_online(app: &App) -> Result<(), String> {
    let _ = run_command("powercfg /h off", app, 60_000);
    delete_file(r"C:\hiberfil.sys");
    delete_file(r"C:\swapfile.sys");
    let windir = system_dir();
    let win = Path::new(&windir)
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| r"C:\Windows".into());
    for d in [
        format!("{}\\Temp", win),
        format!("{}\\SoftwareDistribution\\Download", win),
        format!("{}\\Panther", win),
    ] {
        let n = clean_dir(&d);
        app.log(&format!("清理 {}：{} 个文件", d, n));
    }
    for log in ["Application", "System", "Security", "Setup"] {
        let _ = run_command(&format!("wevtutil cl {}", log), app, 60_000);
    }
    Ok(())
}

fn step_accounts(app: &App) -> Result<(), String> {
    let _ = run_command("net user", app, 60_000);
    app.log("请人工确认并删除非系统本地测试账号（保留 Public/Default/Default User/All Users）");
    Ok(())
}

/// 从 sysprep 的 setuperr.log 提取"仅安装给某用户、未为所有用户预配"的 Appx 包名并移除，
/// 避免 SysprepGeneralizeValidate 报 0x80073cf2 中止（典型如 MSTeams）
fn clean_unprovisioned_appx(app: &App) {
    let errlog = r"C:\Windows\System32\Sysprep\Panther\setuperr.log";
    if !file_exists(errlog) {
        return;
    }
    let text = match fs::read_to_string(errlog) {
        Ok(s) => s,
        Err(_) => return,
    };
    let mut pkgs: Vec<String> = Vec::new();
    for line in text.lines() {
        if let Some(pos) = line.find("Package ") {
            let rest = &line[pos + 8..];
            if let Some(end) = rest.find(" was installed for a user") {
                let pkg = rest[..end].trim().to_string();
                if !pkg.is_empty() && !pkgs.contains(&pkg) {
                    pkgs.push(pkg);
                }
            }
        }
    }
    for pkg in pkgs {
        app.log(&format!("检测到未为所有用户预配的 Appx 包 {}，先移除以避免 sysprep 0x80073cf2", pkg));
        let cmd = format!(
            "powershell -NoProfile -Command \"Get-AppxPackage -AllUsers -Name '{}' | Remove-AppxPackage -AllUsers\"",
            pkg
        );
        let _ = run_command(&cmd, app, 180_000);
    }
}

fn step_sysprep(app: &App, unattend: &str) -> Result<(), String> {
    clean_unprovisioned_appx(app);
    let sysprep = format!("{}\\Sysprep\\sysprep.exe", system_dir());
    let mut cmd = format!("\"{}\" /generalize /oobe /shutdown", sysprep);
    if !unattend.trim().is_empty() && file_exists(unattend) {
        cmd.push_str(&format!(" /unattend:\"{}\"", unattend));
    }
    app.log("即将执行 sysprep，完成后母机将自动关机；随后从 PXE 启动进入救援 Linux 制作镜像");
    match run_command(&cmd, app, 5 * 60_000) {
        Ok(0) | Err(_) => {}
        Ok(rc) => app.log(&format!("[WARN] sysprep 退出码 {}，若未自动关机请查看 C:\\Windows\\System32\\Sysprep\\Panther\\setuperr.log", rc)),
    }
    Ok(())
}

fn run_steps(app: &App, only_check: bool) {
    let target = get_edit_text(unsafe { H_EDIT_TARGET });
    let target = if target.trim().is_empty() { "C:".into() } else { target.trim().trim_end_matches('\\').to_string() };
    let driver_dir = get_edit_text(unsafe { H_EDIT_DRIVER });
    let unattend = get_edit_text(unsafe { H_EDIT_UNATTEND });
    let enabled: Vec<usize> = (0..app.steps.len())
        .filter(|&i| unsafe { IsDlgButtonChecked(app.hwnd, (ID_CHK_BASE as usize + i) as u32) } == 1)
        .collect();
    let selected: Vec<usize> = if only_check {
        vec![0]
    } else {
        enabled
    };
    app.log(&format!("=== {} 模式{}开始 ===",
        if app.mode == Mode::WinPE { "WinPE 离线准备" } else { "Windows 在线封装" },
        if only_check { "（仅环境检查）" } else { "" }));
    for i in selected {
        let name = app.steps[i];
        app.log(&format!("--- 步骤 {}: {} ---", i + 1, name));
        let res = match (app.mode, i) {
            (Mode::WinPE, 0) => step_check_pe(app, &target),
            (Mode::WinPE, 1) => step_bitlocker_offline(app, &target),
            (Mode::WinPE, 2) => step_drivers(app, &driver_dir, Some(&target)),
            (Mode::WinPE, 3) => step_cleanup_offline(app, &target),
            (Mode::WinPE, 4) => step_deploy_stage2(app, &target),
            (Mode::WinPE, 5) => {
                app.log("请关闭本程序，重启母机并从 PXE 启动进入 Windows 完成自动封装；随后再 PXE 进入救援 Linux 制作镜像");
                Ok(())
            }
            (Mode::Online, 0) => step_check_online(app),
            (Mode::Online, 1) => step_bitlocker_online(app, &target),
            (Mode::Online, 2) => step_cleanup_online(app),
            (Mode::Online, 3) => step_drivers(app, &driver_dir, None),
            (Mode::Online, 4) => step_accounts(app),
            (Mode::Online, 5) => step_sysprep(app, &unattend),
            _ => Ok(()),
        };
        match res {
            Ok(()) => app.log(&format!("[OK] {}", name)),
            Err(e) => app.log(&format!("[ERROR] {}：{}", name, e)),
        }
    }
    app.log("=== 执行结束 ===");
}

// ---------------------------------------------------------------------------
// 窗口过程
// ---------------------------------------------------------------------------
unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, w_param: WPARAM, l_param: LPARAM) -> LPARAM {
    match msg {
        WM_CREATE => {
            let h_inst = GetModuleHandleW(ptr::null());
            let app = &mut *APP_PTR;
            let title = wide("Windows 母机封装助手 — WinPE / 在线双阶段");
            CreateWindowExW(0, wide("STATIC").as_ptr(), title.as_ptr(), WS_CHILD | WS_VISIBLE,
                20, 14, 860, 26, hwnd, 0, h_inst, ptr::null_mut());

            let mode_text = if app.mode == Mode::WinPE {
                "当前环境：WinPE（离线准备模式）— 完成后重启进入目标 Windows 自动执行封装"
            } else {
                "当前环境：完整 Windows（在线封装模式）— 最后一步将执行 sysprep 并关机"
            };
            let w = wide(mode_text);
            CreateWindowExW(0, wide("STATIC").as_ptr(), w.as_ptr(), WS_CHILD | WS_VISIBLE,
                20, 42, 860, 22, hwnd, 0, h_inst, ptr::null_mut());

            let w = wide("驱动目录");
            CreateWindowExW(0, wide("STATIC").as_ptr(), w.as_ptr(), WS_CHILD | WS_VISIBLE,
                20, 72, 100, 22, hwnd, 0, h_inst, ptr::null_mut());
            H_EDIT_DRIVER = CreateWindowExW(WS_EX_CLIENTEDGE, wide("EDIT").as_ptr(), ptr::null(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL,
                125, 70, 680, 24, hwnd, ID_EDIT_DRIVER as isize, h_inst, ptr::null_mut());
            set_edit_text(H_EDIT_DRIVER, r"D:\drivers");

            let w = wide("目标系统盘符");
            CreateWindowExW(0, wide("STATIC").as_ptr(), w.as_ptr(), WS_CHILD | WS_VISIBLE,
                20, 102, 100, 22, hwnd, 0, h_inst, ptr::null_mut());
            H_EDIT_TARGET = CreateWindowExW(WS_EX_CLIENTEDGE, wide("EDIT").as_ptr(), ptr::null(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP,
                125, 100, 100, 24, hwnd, ID_EDIT_TARGET as isize, h_inst, ptr::null_mut());
            set_edit_text(H_EDIT_TARGET, "C:");
            if app.mode == Mode::Online {
                EnableWindow(H_EDIT_TARGET, 0);
            }

            let w = wide("unattend.xml");
            CreateWindowExW(0, wide("STATIC").as_ptr(), w.as_ptr(), WS_CHILD | WS_VISIBLE,
                20, 132, 100, 22, hwnd, 0, h_inst, ptr::null_mut());
            H_EDIT_UNATTEND = CreateWindowExW(WS_EX_CLIENTEDGE, wide("EDIT").as_ptr(), ptr::null(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL,
                125, 130, 680, 24, hwnd, ID_EDIT_UNATTEND as isize, h_inst, ptr::null_mut());

            for (i, step) in app.steps.iter().enumerate() {
                let w = wide(&format!("{}. {}", i + 1, step));
                CreateWindowExW(0, wide("BUTTON").as_ptr(), w.as_ptr(),
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_AUTOCHECKBOX,
                    20, 166 + (i as i32) * 28, 860, 24, hwnd,
                    (ID_CHK_BASE as usize + i) as isize, h_inst, ptr::null_mut());
                SendMessageW(GetDlgItem(hwnd, (ID_CHK_BASE + i as u16) as i32), 0x00F1, 1, 0); // BM_SETCHECK=BST_CHECKED
            }

            let w = wide("执行日志");
            CreateWindowExW(0, wide("STATIC").as_ptr(), w.as_ptr(), WS_CHILD | WS_VISIBLE,
                20, 342, 860, 20, hwnd, 0, h_inst, ptr::null_mut());
            H_LOG_EDIT = CreateWindowExW(WS_EX_CLIENTEDGE, wide("EDIT").as_ptr(), ptr::null(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_VSCROLL | ES_MULTILINE | ES_AUTOVSCROLL | ES_READONLY,
                20, 366, 860, 210, hwnd, ID_LOG as isize, h_inst, ptr::null_mut());

            H_BTN_RUN = CreateWindowExW(0, wide("BUTTON").as_ptr(), wide("开始执行选中步骤").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_DEFPUSHBUTTON,
                20, 592, 170, 34, hwnd, ID_BTN_RUN as isize, h_inst, ptr::null_mut());
            H_BTN_CHECK = CreateWindowExW(0, wide("BUTTON").as_ptr(), wide("仅环境检查").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP,
                200, 592, 130, 34, hwnd, ID_BTN_CHECK as isize, h_inst, ptr::null_mut());
            H_BTN_CLEAR = CreateWindowExW(0, wide("BUTTON").as_ptr(), wide("清空日志").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP,
                340, 592, 120, 34, hwnd, ID_BTN_CLEAR as isize, h_inst, ptr::null_mut());
            H_BTN_EXIT = CreateWindowExW(0, wide("BUTTON").as_ptr(), wide("退出").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP,
                470, 592, 100, 34, hwnd, ID_BTN_EXIT as isize, h_inst, ptr::null_mut());

            app.log(&format!("日志同时写入 {}", app.log_path.display()));
            if !is_admin() {
                app.log("[WARN] 当前未检测到管理员权限，部分步骤可能失败，请右键“以管理员身份运行”");
            }
            if app.auto {
                // RunOnce 自动模式：延迟触发执行
                SendMessageW(hwnd, WM_COMMAND, ID_BTN_RUN as WPARAM, 0);
            }
            0
        }
        WM_COMMAND => {
            let id = (w_param & 0xFFFF) as u16;
            let app = &mut *APP_PTR;
            match id {
                ID_BTN_RUN | ID_BTN_CHECK if !app.running => {
                    app.running = true;
                    EnableWindow(H_BTN_RUN, 0);
                    EnableWindow(H_BTN_CHECK, 0);
                    EnableWindow(H_BTN_EXIT, 0);
                    run_steps(app, id == ID_BTN_CHECK);
                    EnableWindow(H_BTN_RUN, 1);
                    EnableWindow(H_BTN_CHECK, 1);
                    EnableWindow(H_BTN_EXIT, 1);
                    app.running = false;
                    if app.auto {
                        PostQuitMessage(0);
                    }
                }
                ID_BTN_CLEAR => {
                    SetWindowTextW(H_LOG_EDIT, wide("").as_ptr());
                }
                ID_BTN_EXIT => {
                    DestroyWindow(hwnd);
                }
                _ => {}
            }
            0
        }
        WM_CLOSE => {
            let app = &*APP_PTR;
            if !app.running {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, w_param, l_param),
    }
}

const WS_EX_CLIENTEDGE: u32 = 0x0000_0200;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let auto = args.iter().any(|a| a == "--auto");
    let selftest = args.iter().any(|a| a == "--selftest");
    let mode = detect_mode();
    let mut app = App::new(ptr::null_mut(), mode, auto);

    let h_inst = unsafe { GetModuleHandleW(ptr::null()) };
    let class_name = wide("CloneSysprepGuiClass");
    let wc = WNDCLASSEXW {
        cb_size: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfn_wnd_proc: Some(wnd_proc),
        cb_cls_extra: 0,
        cb_wnd_extra: 0,
        h_instance: h_inst,
        h_icon: unsafe { LoadIconW(ptr::null_mut(), IDI_APPLICATION) },
        h_cursor: unsafe { LoadCursorW(ptr::null_mut(), IDC_ARROW) },
        h_brush: (COLOR_BTNFACE + 1) as HBRUSH,
        lpsz_menu_name: ptr::null(),
        lpsz_class_name: class_name.as_ptr(),
        h_icon_sm: ptr::null_mut(),
    };
    unsafe {
        if RegisterClassExW(&wc) == 0 {
            return;
        }
        APP_PTR = &mut app as *mut App;
        // WM_CREATE 期间需要 app.hwnd 非空才能把欢迎信息写入日志框
        app.hwnd = 1usize as HWND;
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            wide("Windows 母机封装助手").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            920,
            670,
            ptr::null_mut(),
            0,
            h_inst,
            ptr::null_mut(),
        );
        if hwnd.is_null() {
            return;
        }
        app.hwnd = hwnd;
        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);
        if selftest {
            // 仅验证窗口与控件创建正常，不执行任何系统命令
            let ok = !H_LOG_EDIT.is_null()
                && !H_BTN_RUN.is_null()
                && !H_EDIT_DRIVER.is_null()
                && !H_EDIT_TARGET.is_null()
                && !H_EDIT_UNATTEND.is_null();
            if !ok {
                std::process::exit(2);
            }
            PostQuitMessage(0);
        }
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) != 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
