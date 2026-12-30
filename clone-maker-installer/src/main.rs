#![windows_subsystem = "windows"]
#![allow(static_mut_refs)]
//!
//! clone-maker-installer：Windows 母机本地镜像制作安装包（原生 Win32 GUI，零外部依赖）
//!
//! 用途：在 Windows 母机 D 盘安装一次性本地 Linux 镜像制作引导，sysprep 关机后
//! 开机自动进入镜像制作环境，恢复原引导、制作全量 + CDC 增量镜像并上传管理机。
//!
//! 编译：RUSTFLAGS="-C target-feature=+crt-static" cargo build --release
//! 运行：将 exe 与 payload/ 目录（vmlinuz、initramfs、grubx64.efi）放在同一目录，
//!       以管理员身份运行 clone-maker-installer.exe
//! 自测：clone-maker-installer.exe --selftest（仅创建窗口与控件，不操作系统）

use std::ffi::c_void;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::ptr;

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

const SW_SHOW: i32 = 5;
const SW_HIDE: i32 = 0;
const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_CHILD: u32 = 0x4000_0000;
const WS_TABSTOP: u32 = 0x0001_0000;
const WS_VSCROLL: u32 = 0x0020_0000;
const WS_BORDER: u32 = 0x0080_0000;
const ES_MULTILINE: u32 = 0x0000_0004;
const ES_AUTOVSCROLL: u32 = 0x0000_0040;
const ES_READONLY: u32 = 0x0000_0800;
const WM_CREATE: u32 = 0x0001;
const WM_DESTROY: u32 = 0x0002;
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
const WAIT_OBJECT_0: u32 = 0;
const HKEY_LOCAL_MACHINE: HKEY = 0x8000_0002usize as HKEY;
const KEY_READ: u32 = 0x0002_0019;
const TOKEN_ELEVATION: u32 = 22;
const TOKEN_QUERY: u32 = 0x0008;
const MB_OK: u32 = 0;
const MB_ICONERROR: u32 = 0x0010;
const MB_ICONINFORMATION: u32 = 0x0040;
const EM_SETSEL: u32 = 0x00B1;
const EM_REPLACESEL: u32 = 0x00C2;
const EM_SCROLLCARET: u32 = 0x00B7;

// 控件 ID
const ID_EDIT_NAME: u16 = 100;
const ID_EDIT_VERSION: u16 = 101;
const ID_EDIT_OS: u16 = 102;
const ID_EDIT_GROUP: u16 = 103;
const ID_EDIT_SERVER: u16 = 104;
const ID_EDIT_TOKEN: u16 = 105;
const ID_EDIT_DRIVE: u16 = 106;
const ID_LOG: u16 = 200;
const ID_BTN_CHECK: u16 = 300;
const ID_BTN_INSTALL: u16 = 301;
const ID_BTN_SYSPREP: u16 = 302;
const ID_BTN_RESTORE: u16 = 303;
const ID_BTN_FAILLOG: u16 = 304;
const ID_BTN_EXIT: u16 = 305;

#[repr(C)]
struct POINT { x: i32, y: i32 }
#[repr(C)]
struct MSG {
    hwnd: HWND, message: u32, w_param: WPARAM, l_param: LPARAM,
    time: u32, pt: POINT,
}
#[repr(C)]
struct WNDCLASSEXW {
    cb_size: u32, style: u32, lpfn_wnd_proc: WNDPROC,
    cb_cls_extra: i32, cb_wnd_extra: i32, h_instance: HMODULE,
    h_icon: HICON, h_cursor: HCURSOR, h_brush: HBRUSH,
    lpsz_menu_name: LPCWSTR, lpsz_class_name: LPCWSTR, h_icon_sm: HICON,
}
#[repr(C)]
struct SECURITY_ATTRIBUTES {
    n_length: u32, lp_security_descriptor: *mut c_void, b_inherit_handle: BOOL,
}
#[repr(C)]
struct STARTUPINFOW {
    cb: u32, lp_reserved: LPCWSTR, lp_desktop: LPCWSTR, lp_title: LPCWSTR,
    dw_x: u32, dw_y: u32, dw_x_size: u32, dw_y_size: u32,
    dw_x_count_chars: u32, dw_y_count_chars: u32, dw_fill_attribute: u32,
    dw_flags: u32, w_show_window: u16, cb_reserved2: u16, lp_reserved2: *mut u8,
    h_std_input: HANDLE, h_std_output: HANDLE, h_std_error: HANDLE,
}
#[repr(C)]
struct PROCESS_INFORMATION {
    h_process: HANDLE, h_thread: HANDLE, dw_process_id: u32, dw_thread_id: u32,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(lp_module_name: LPCWSTR) -> HMODULE;
    fn GetModuleFileNameW(h_module: HMODULE, lp_filename: LPWSTR, n_size: u32) -> u32;
    fn GetLogicalDrives() -> u32;
    fn GetLastError() -> u32;
    fn GetFirmwareEnvironmentVariableW(
        lp_name: LPCWSTR, lp_guid: LPCWSTR, lp_buffer: *mut c_void, n_size: u32,
    ) -> u32;
    fn CreateProcessW(
        lp_application_name: LPCWSTR, lp_command_line: LPWSTR,
        lp_process_attributes: *mut SECURITY_ATTRIBUTES,
        lp_thread_attributes: *mut SECURITY_ATTRIBUTES,
        b_inherit_handles: BOOL, dw_creation_flags: u32,
        lp_environment: *mut c_void, lp_current_directory: LPCWSTR,
        lp_startup_info: *const STARTUPINFOW, lp_process_information: *mut PROCESS_INFORMATION,
    ) -> BOOL;
    fn CreatePipe(
        h_read_pipe: *mut HANDLE, h_write_pipe: *mut HANDLE,
        lp_pipe_attributes: *const SECURITY_ATTRIBUTES, n_size: u32,
    ) -> BOOL;
    fn SetHandleInformation(h_object: HANDLE, dw_mask: u32, dw_flags: u32) -> BOOL;
    fn PeekNamedPipe(
        h_named_pipe: HANDLE, lp_buffer: *mut c_void, n_buffer_size: u32,
        lp_bytes_read: *mut u32, lp_total_bytes_avail: *mut u32, lp_bytes_left_this_message: *mut u32,
    ) -> BOOL;
    fn ReadFile(
        h_file: HANDLE, lp_buffer: *mut c_void, n_number_of_bytes_to_read: u32,
        lp_number_of_bytes_read: *mut u32, lp_overlapped: *mut c_void,
    ) -> BOOL;
    fn WaitForSingleObject(h_handle: HANDLE, dw_milliseconds: u32) -> u32;
    fn GetExitCodeProcess(h_process: HANDLE, lp_exit_code: *mut u32) -> BOOL;
    fn CloseHandle(h_object: HANDLE) -> BOOL;
    fn DeleteFileW(lp_file_name: LPCWSTR) -> BOOL;
    fn RemoveDirectoryW(lp_path_name: LPCWSTR) -> BOOL;
    fn GetFileAttributesW(lp_file_name: LPCWSTR) -> u32;
    fn CopyFileW(lp_existing_file_name: LPCWSTR, lp_new_file_name: LPCWSTR, b_fail_if_exists: BOOL) -> BOOL;
    fn CreateDirectoryW(lp_path_name: LPCWSTR, lp_security_attributes: *mut SECURITY_ATTRIBUTES) -> BOOL;
    fn GetCurrentProcess() -> HANDLE;
    fn OpenProcessToken(h_process: HANDLE, dw_desired_access: u32, ph_token: *mut HANDLE) -> BOOL;
    fn GetTokenInformation(
        token_handle: HANDLE, token_information_class: u32,
        token_information: *mut c_void, token_information_length: u32, return_length: *mut u32,
    ) -> BOOL;
}

#[link(name = "user32")]
extern "system" {
    fn RegisterClassExW(lp_wcx: *const WNDCLASSEXW) -> u16;
    fn CreateWindowExW(
        dw_ex_style: u32, lp_class_name: LPCWSTR, lp_window_name: LPCWSTR,
        dw_style: u32, x: i32, y: i32, n_width: i32, n_height: i32,
        h_wnd_parent: HWND, h_menu: isize, h_instance: HMODULE, lp_param: *mut c_void,
    ) -> HWND;
    fn ShowWindow(h_wnd: HWND, n_cmd_show: i32) -> BOOL;
    fn UpdateWindow(h_wnd: HWND) -> BOOL;
    fn GetMessageW(lp_msg: *mut MSG, h_wnd: HWND, w_msg_filter_min: u32, w_msg_filter_max: u32) -> BOOL;
    fn PeekMessageW(
        lp_msg: *mut MSG, h_wnd: HWND, w_msg_filter_min: u32, w_msg_filter_max: u32, w_remove_msg: u32,
    ) -> BOOL;
    fn TranslateMessage(lp_msg: *const MSG) -> BOOL;
    fn DispatchMessageW(lp_msg: *const MSG) -> LPARAM;
    fn DefWindowProcW(h_wnd: HWND, msg: u32, w_param: WPARAM, l_param: LPARAM) -> LPARAM;
    fn SendMessageW(h_wnd: HWND, msg: u32, w_param: WPARAM, l_param: LPARAM) -> LPARAM;
    fn PostQuitMessage(n_exit_code: i32);
    fn GetWindowTextW(h_wnd: HWND, lp_string: LPWSTR, n_max_count: i32) -> i32;
    fn SetWindowTextW(h_wnd: HWND, lp_string: LPCWSTR) -> BOOL;
    fn EnableWindow(h_wnd: HWND, b_enable: BOOL) -> BOOL;
    fn LoadCursorW(h_instance: HMODULE, lp_cursor_name: LPCWSTR) -> HCURSOR;
    fn LoadIconW(h_instance: HMODULE, lp_icon_name: LPCWSTR) -> HICON;
    fn MessageBoxW(h_wnd: HWND, lp_text: LPCWSTR, lp_caption: LPCWSTR, u_type: u32) -> i32;
    fn DestroyWindow(h_wnd: HWND) -> BOOL;
}

#[link(name = "advapi32")]
extern "system" {
    fn RegOpenKeyExW(
        h_key: HKEY, lp_sub_key: LPCWSTR, ul_options: u32,
        sam_desired: u32, phk_result: *mut HKEY,
    ) -> i32;
    fn RegQueryValueExW(
        h_key: HKEY, lp_value_name: LPCWSTR, lp_reserved: *mut u32,
        lp_type: *mut u32, lp_data: *mut u8, lpcb_data: *mut u32,
    ) -> i32;
    fn RegCloseKey(h_key: HKEY) -> i32;
}

// ---------------------------------------------------------------------------
// 字符串与日志
// ---------------------------------------------------------------------------
fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() }

fn trim_wide(v: &[u16]) -> String {
    let n = v.iter().position(|&c| c == 0).unwrap_or(v.len());
    String::from_utf16_lossy(&v[..n])
}

static mut H_LOG: HWND = ptr::null_mut();
static mut H_EDITS: [HWND; 7] = [ptr::null_mut(); 7];
static mut H_BTNS: [HWND; 6] = [ptr::null_mut(); 6];
static mut G_LOG_PATH: PathBuf = PathBuf::new();

fn log_to_edit(text: &str) {
    unsafe {
        let h = H_LOG;
        if h.is_null() { return; }
        let w = wide(text);
        SendMessageW(h, EM_SETSEL, 0, -1);
        SendMessageW(h, EM_REPLACESEL, 1, w.as_ptr() as LPARAM);
        SendMessageW(h, EM_SCROLLCARET, 0, 0);
    }
}

fn log(line: &str) {
    let text = if line.ends_with('\n') { line.to_string() } else { format!("{}\n", line) };
    log_to_edit(&text);
    unsafe {
        if !G_LOG_PATH.as_os_str().is_empty() {
            if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&G_LOG_PATH) {
                let _ = f.write_all(text.as_bytes());
            }
        }
    }
}

fn get_edit(idx: usize) -> String {
    let mut buf = vec![0u16; 1024];
    let n = unsafe {
        let h = H_EDITS[idx];
        if h.is_null() { return String::new(); }
        GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32)
    };
    trim_wide(&buf[..n as usize]).trim().to_string()
}

fn set_edit(idx: usize, s: &str) {
    unsafe {
        let h = H_EDITS[idx];
        if !h.is_null() {
            let w = wide(s);
            SetWindowTextW(h, w.as_ptr());
        }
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

fn message_box(text: &str, error: bool) {
    unsafe {
        let title = wide("Clone Maker 安装器");
        let body = wide(text);
        MessageBoxW(ptr::null_mut(), body.as_ptr(), title.as_ptr(), MB_OK | if error { MB_ICONERROR } else { MB_ICONINFORMATION });
    }
}

// ---------------------------------------------------------------------------
// 系统命令执行（无 bat / ps1 文件，直接调用系统自带 exe）
// ---------------------------------------------------------------------------
fn run_cmd(cmd: &str, timeout_ms: u32) -> Result<i32, String> {
    log(&format!("[CMD] {}", cmd));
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
        si.h_std_output = h_write;
        si.h_std_error = h_write;
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        let mut line = wide(&format!("cmd.exe /D /C \"{}\"", cmd));
        let ok = CreateProcessW(
            ptr::null(), line.as_mut_ptr(), &mut sa, ptr::null_mut(), 1,
            CREATE_NO_WINDOW, ptr::null_mut(), ptr::null(), &si, &mut pi,
        );
        CloseHandle(h_write);
        if ok == 0 {
            CloseHandle(h_read);
            return Err("CreateProcess 失败".into());
        }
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
                    for l in s.lines() {
                        if !l.trim().is_empty() { log_to_edit(&format!("    {}\n", l)); }
                    }
                }
            }
            if WaitForSingleObject(pi.h_process, 50) == WAIT_OBJECT_0 {
                loop {
                    let mut got = 0u32;
                    if ReadFile(h_read, buf.as_mut_ptr() as *mut c_void, buf.len() as u32, &mut got, ptr::null_mut()) == 0 || got == 0 { break; }
                    let s = String::from_utf8_lossy(&buf[..got as usize]).to_string();
                    for l in s.lines() {
                        if !l.trim().is_empty() { log_to_edit(&format!("    {}\n", l)); }
                    }
                }
                let mut raw = 0u32;
                GetExitCodeProcess(pi.h_process, &mut raw);
                code = raw as i32;
                break;
            }
            if timeout_ms > 0 && start.elapsed().as_millis() > timeout_ms as u128 {
                log("[WARN] 命令等待超时，继续");
                break;
            }
        }
        CloseHandle(h_read);
        CloseHandle(pi.h_thread);
        CloseHandle(pi.h_process);
        Ok(code)
    }
}

/// 仅用于只读状态查询（如 manage-bde -status），不生成任何脚本文件
fn capture_cmd(cmd: &str) -> String {
    use std::process::Command;
    match Command::new("cmd.exe").args(["/D", "/C", cmd]).output() {
        Ok(o) => format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)),
        Err(_) => String::new(),
    }
}

fn file_exists(path: &str) -> bool {
    unsafe { GetFileAttributesW(wide(path).as_ptr()) != INVALID_FILE_ATTRIBUTES }
}

fn dir_exists(path: &str) -> bool {
    let attr = unsafe { GetFileAttributesW(wide(path).as_ptr()) };
    attr != INVALID_FILE_ATTRIBUTES && (attr & 0x10) != 0
}

fn copy_file(src: &str, dst: &str) -> Result<(), String> {
    if unsafe { CopyFileW(wide(src).as_ptr(), wide(dst).as_ptr(), 0) } == 0 {
        return Err(format!("复制失败: {} -> {}", src, dst));
    }
    Ok(())
}

fn remove_tree(dir: &str) {
    if !dir_exists(dir) { return; }
    // 用 cmd 的 rd /s /q 清理安装目录（非脚本文件）
    let _ = run_cmd(&format!("rd /s /q \"{}\"", dir), 60000);
}

fn exe_dir() -> PathBuf {
    let mut buf = vec![0u16; 2048];
    let n = unsafe { GetModuleFileNameW(ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32) };
    let s = trim_wide(&buf[..n as usize]);
    Path::new(&s).parent().unwrap_or(Path::new(".")).to_path_buf()
}

fn is_admin() -> bool {
    unsafe {
        let mut token: HANDLE = ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 { return false; }
        let mut elev: i32 = 0;
        let mut ret: u32 = 0;
        let ok = GetTokenInformation(token, TOKEN_ELEVATION, &mut elev as *mut i32 as *mut c_void, 4, &mut ret);
        CloseHandle(token);
        ok != 0 && elev != 0
    }
}

fn is_uefi() -> bool {
    let mut buf = [0u8; 4];
    let guid = wide("{00000000-0000-0000-0000-000000000000}");
    let rc = unsafe { GetFirmwareEnvironmentVariableW(wide("").as_ptr(), guid.as_ptr(), buf.as_mut_ptr() as *mut c_void, 4) };
    if rc == 0 {
        unsafe { GetLastError() != 1 } // ERROR_INVALID_FUNCTION 表示传统 BIOS
    } else {
        true
    }
}

fn secure_boot_enabled() -> bool {
    unsafe {
        let mut hkey: HKEY = ptr::null_mut();
        let sub = wide("SYSTEM\\CurrentControlSet\\Control\\SecureBoot\\State");
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, sub.as_ptr(), 0, KEY_READ, &mut hkey) != 0 { return false; }
        let mut val = 0u32;
        let mut len = 4u32;
        let mut ty = 0u32;
        let rc = RegQueryValueExW(hkey, wide("UEFISecureBootEnabled").as_ptr(), ptr::null_mut(), &mut ty, &mut val as *mut u32 as *mut u8, &mut len);
        RegCloseKey(hkey);
        rc == 0 && ty == 4 && val == 1
    }
}

fn free_drive_letter() -> Option<char> {
    let mask = unsafe { GetLogicalDrives() };
    for i in (2..=25).rev() {
        if mask & (1u32 << i) == 0 {
            return Some((b'A' + i as u8) as char);
        }
    }
    None
}

/// 挂载 EFI 系统分区到临时盘符，返回 (盘符, 清理闭包用的盘符字符串)
fn mount_esp() -> Result<String, String> {
    let letter = free_drive_letter().ok_or_else(|| "无可用盘符挂载 ESP".to_string())?;
    let arg = format!("{}: /S", letter);
    let rc = run_cmd(&format!("mountvol {}", arg), 30000)?;
    if rc != 0 || !dir_exists(&format!("{}:\\EFI\\Microsoft\\Boot", letter)) {
        let _ = run_cmd(&format!("mountvol {}: /D", letter), 30000);
        return Err(format!("挂载 ESP 失败（mountvol {} {}）", letter, arg));
    }
    Ok(format!("{}:", letter))
}

fn unmount_esp(esp: &str) {
    let _ = run_cmd(&format!("mountvol {} /D", esp), 30000);
}

struct Config {
    name: String, version: String, os: String, group: String,
    server: String, token: String, drive: String,
}

impl Config {
    fn from_ui() -> Self {
        Self {
            name: get_edit(0), version: get_edit(1), os: get_edit(2).to_lowercase(),
            group: get_edit(3).to_lowercase(), server: get_edit(4), token: get_edit(5),
            drive: get_edit(6).to_uppercase(),
        }
    }
    fn validate(&self) -> Result<(), String> {
        let ok_seg = |s: &str| !s.is_empty() && s.len() <= 64
            && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
            && !s.contains("..");
        if !ok_seg(&self.name) { return Err("镜像名称仅允许字母数字和 - _ .".into()); }
        if !ok_seg(&self.version) { return Err("版本号仅允许字母数字和 - _ .".into()); }
        if self.os != "windows" && self.os != "linux" { return Err("系统类型只能是 windows 或 linux".into()); }
        if !self.group.is_empty() && !ok_seg(&self.group) { return Err("型号组名包含非法字符".into()); }
        if !self.server.starts_with("http://") && !self.server.starts_with("https://") {
            return Err("管理机地址应以 http:// 或 https:// 开头".into());
        }
        if self.token.is_empty() { return Err("Token 不能为空".into()); }
        if self.drive.len() != 2 || !self.drive.ends_with(':') || !self.drive.as_bytes()[0].is_ascii_alphabetic() {
            return Err("安装盘符格式应为 D:".into());
        }
        Ok(())
    }
}

fn set_busy(busy: bool) {
    unsafe {
        for h in H_BTNS { if !h.is_null() { EnableWindow(h, if busy { 0 } else { 1 }); } }
    }
}

fn check_env() {
    log("=== 环境检查 ===");
    log(&format!("管理员权限: {}", if is_admin() { "OK" } else { "否（请以管理员身份运行）" }));
    log(&format!("固件模式: {}", if is_uefi() { "UEFI" } else { "Legacy BIOS（不支持，需 UEFI）" }));
    log(&format!("Secure Boot: {}", if secure_boot_enabled() { "已开启（需关闭，否则 GRUB 无法加载）" } else { "已关闭" }));
    let payload = exe_dir().join("payload");
    for f in ["vmlinuz", "initramfs", "grubx64.efi"] {
        let p = payload.join(f);
        log(&format!("payload/{}: {}", f, if p.is_file() {
            format!("OK ({} bytes)", fs::metadata(&p).map(|m| m.len()).unwrap_or(0))
        } else { "缺失".to_string() }));
    }
    let cfg = Config::from_ui();
    let root = format!("{}\\", cfg.drive);
    log(&format!("安装盘符 {}: {}", cfg.drive, if dir_exists(&root) { "OK" } else { "不存在" }));
    match mount_esp() {
        Ok(esp) => {
            let bcd = format!("{}\\EFI\\Microsoft\\Boot\\bootmgfw.efi", esp);
            log(&format!("ESP 挂载: {} ({}), bootmgfw.efi: {}", esp, "OK", if file_exists(&bcd) { "存在" } else { "缺失" }));
            unmount_esp(&esp);
        }
        Err(e) => log(&format!("ESP 挂载失败: {}", e)),
    }
    log("检查完成");
}

fn do_install() -> Result<(), String> {
    let cfg = Config::from_ui();
    cfg.validate()?;
    if !is_admin() { return Err("需要管理员权限".into()); }
    if !is_uefi() { return Err("仅支持 UEFI 主板".into()); }
    if secure_boot_enabled() { return Err("Secure Boot 已开启，请先在 BIOS 中关闭后再安装".into()); }

    let payload = exe_dir().join("payload");
    for f in ["vmlinuz", "initramfs", "grubx64.efi"] {
        if !payload.join(f).is_file() { return Err(format!("缺少 payload/{}", f)); }
    }
    let install_dir = format!("{}\\clone-maker", cfg.drive);
    fs::create_dir_all(&install_dir).map_err(|e| e.to_string())?;
    unsafe { G_LOG_PATH = PathBuf::from(&install_dir).join("install.log"); }

    log("=== 安装本地镜像制作引导 ===");
    copy_file(payload.join("vmlinuz").to_str().unwrap_or(""), &format!("{}\\vmlinuz", install_dir))?;
    copy_file(payload.join("initramfs").to_str().unwrap_or(""), &format!("{}\\initramfs", install_dir))?;
    copy_file(payload.join("grubx64.efi").to_str().unwrap_or(""), &format!("{}\\grubx64.efi", install_dir))?;

    let maker_conf = format!(
        "NAME={}\nVERSION={}\nOS={}\nGROUP={}\nSERVER={}\nTOKEN={}\nDISK=/dev/sda\n",
        cfg.name, cfg.version, cfg.os, cfg.group, cfg.server, cfg.token
    );
    fs::write(format!("{}\\maker.conf", install_dir), maker_conf).map_err(|e| e.to_string())?;
    let _ = fs::remove_file(format!("{}\\clone-maker-fail.log", cfg.drive));
    log(&format!("已写入 {} 与 maker.conf", install_dir));

    let esp = mount_esp()?;
    let boot_dir = format!("{}\\EFI\\Microsoft\\Boot", esp);
    let orig = format!("{}\\bootmgfw.efi", boot_dir);
    let bak = format!("{}\\bootmgfw.clonebak", boot_dir);
    if !file_exists(&orig) { unmount_esp(&esp); return Err("ESP 缺少 bootmgfw.efi".into()); }
    if !file_exists(&bak) {
        copy_file(&orig, &bak)?;
        log("已备份原 bootmgfw.efi -> bootmgfw.clonebak");
    } else {
        log("保留已有 bootmgfw.clonebak 备份");
    }
    let _ = run_cmd(&format!("attrib -r -s -h \"{}\"", orig), 15000);
    copy_file(&format!("{}\\grubx64.efi", install_dir), &orig)?;
    let _ = run_cmd(&format!("attrib -r -s -h \"{}\"", bak), 15000);
    unmount_esp(&esp);
    log("已完成一次性 GRUB 引导安装（3 秒后自动进入 Linux 制作环境，按 Esc 可返回 Windows）");
    log("下一步：执行系统封装（sysprep /generalize /oobe /shutdown）后关机，开机即自动制作并上传镜像");
    Ok(())
}

fn do_restore() -> Result<(), String> {
    if !is_admin() { return Err("需要管理员权限".into()); }
    log("=== 恢复原引导并卸载 ===");
    let esp = mount_esp()?;
    let boot_dir = format!("{}\\EFI\\Microsoft\\Boot", esp);
    let orig = format!("{}\\bootmgfw.efi", boot_dir);
    let bak = format!("{}\\bootmgfw.clonebak", boot_dir);
    if file_exists(&bak) {
        let _ = run_cmd(&format!("attrib -r -s -h \"{}\"", orig), 15000);
        copy_file(&bak, &orig)?;
        let _ = run_cmd(&format!("attrib -r -s -h \"{}\"", bak), 15000);
        let _ = fs::remove_file(&bak);
        log("已恢复原 bootmgfw.efi");
    } else {
        log("未找到 bootmgfw.clonebak，跳过 ESP 恢复");
    }
    let _ = run_cmd(&format!("rd /s /q \"{}\\EFI\\clone\"", esp), 15000);
    unmount_esp(&esp);
    let drive = get_edit(6).to_uppercase();
    remove_tree(&format!("{}\\clone-maker", drive));
    log("卸载完成");
    Ok(())
}

fn do_sysprep() -> Result<(), String> {
    if !is_admin() { return Err("需要管理员权限".into()); }
    log("=== 封装母机并关机 ===");

    // sysprep 前置检查 1：BitLocker 必须完全解密（否则 0x80310039）
    let bde = capture_cmd("manage-bde -status C:").to_lowercase();
    if (bde.contains("protection on") || bde.contains("保护已启用")
        || bde.contains("encrypted") || bde.contains("已加密"))
        && !bde.contains("fully decrypted") && !bde.contains("完全解密")
    {
        return Err("系统盘 BitLocker 尚未完全解密，请先执行 manage-bde -off C: 并等待完全解密后再封装".into());
    }
    log("BitLocker 状态检查通过");

    // sysprep 前置检查 2：移除"仅安装给某用户、未为所有用户预配"的 Appx（否则 0x80073cf2，典型如 MSTeams）
    let errlog = r"C:\Windows\System32\Sysprep\Panther\setuperr.log";
    if file_exists(errlog) {
        if let Ok(text) = fs::read_to_string(errlog) {
            let mut pkgs: Vec<String> = Vec::new();
            for line in text.lines() {
                if let Some(pos) = line.find("Package ") {
                    let rest = &line[pos + 8..];
                    if let Some(end) = rest.find(" was installed for a user") {
                        let pkg = rest[..end].trim().to_string();
                        if !pkg.is_empty() && !pkgs.contains(&pkg) { pkgs.push(pkg); }
                    }
                }
            }
            for pkg in pkgs {
                log(&format!("检测到未为所有用户预配的 Appx 包 {}，先移除以避免 sysprep 0x80073cf2", pkg));
                let cmd = format!("powershell -NoProfile -Command \"Get-AppxPackage -AllUsers -Name '{}' | Remove-AppxPackage -AllUsers\"", pkg);
                let _ = run_cmd(&cmd, 180000);
            }
        }
    }

    let _ = run_cmd("powercfg /h off", 60000);
    let _ = run_cmd("dism /Online /Cleanup-Image /StartComponentCleanup", 600000);
    let _ = run_cmd("wevtutil cl System", 60000);
    let _ = run_cmd("wevtutil cl Application", 60000);
    let _ = run_cmd("wevtutil cl Security", 60000);
    let _ = run_cmd("del /f /s /q C:\\Windows\\Temp\\*", 120000);
    let _ = run_cmd("del /f /s /q C:\\Windows\\SoftwareDistribution\\Download\\*", 120000);
    log("执行 sysprep /generalize /oobe /shutdown ...");
    let sysprep = r"C:\Windows\System32\sysprep\sysprep.exe /generalize /oobe /shutdown /quiet";
    let _ = run_cmd(sysprep, 600000);
    let _ = run_cmd("shutdown /s /t 0", 30000);
    Ok(())
}

fn show_fail_log() {
    let drive = get_edit(6).to_uppercase();
    let path = format!("{}\\clone-maker-fail.log", drive);
    if file_exists(&path) {
        match fs::read_to_string(&path) {
            Ok(s) => { log("=== 上次制作失败原因 ==="); log(&s); }
            Err(e) => log(&format!("读取失败日志出错: {}", e)),
        }
    } else {
        log("未发现失败日志（上次制作成功或尚未执行）");
    }
}

// ---------------------------------------------------------------------------
// Win32 窗口
// ---------------------------------------------------------------------------
unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, w_param: WPARAM, l_param: LPARAM) -> LPARAM {
    match msg {
        WM_CREATE => {
            let h_inst = GetModuleHandleW(ptr::null());
            let labels = [
                "镜像名称", "版本", "系统类型(windows/linux)", "型号组(留空自动)",
                "管理机地址", "Token", "安装盘符",
            ];
            let defaults = ["lab-a", "v1", "windows", "", "http://192.168.10.1:8000", "change-me", "D:"];
            let ids = [ID_EDIT_NAME, ID_EDIT_VERSION, ID_EDIT_OS, ID_EDIT_GROUP,
                       ID_EDIT_SERVER, ID_EDIT_TOKEN, ID_EDIT_DRIVE];
            for i in 0..7usize {
                let y = 56 + i as i32 * 34;
                let lbl = CreateWindowExW(0, wide("STATIC").as_ptr(), wide(labels[i]).as_ptr(),
                    WS_CHILD | WS_VISIBLE, 20, y + 4, 190, 24, hwnd, 0, h_inst, ptr::null_mut());
                let _ = lbl;
                let edit = CreateWindowExW(WS_EX_CLIENTEDGE, wide("EDIT").as_ptr(), wide(defaults[i]).as_ptr(),
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP, 215, y, 520, 26, hwnd,
                    ids[i] as isize, h_inst, ptr::null_mut());
                H_EDITS[i] = edit;
            }
            let intro = CreateWindowExW(0, wide("STATIC").as_ptr(),
                wide("母机 D 盘本地镜像制作安装包：安装后执行 sysprep 关机，下次开机自动制作并上传镜像（无需 WinPE / PXE Debug Shell）").as_ptr(),
                WS_CHILD | WS_VISIBLE, 20, 14, 730, 34, hwnd, 0, h_inst, ptr::null_mut());
            let _ = intro;

            let btns = [
                ("环境检查", ID_BTN_CHECK), ("安装本地引导", ID_BTN_INSTALL),
                ("安装并封装关机", ID_BTN_SYSPREP), ("恢复原引导/卸载", ID_BTN_RESTORE),
                ("查看失败日志", ID_BTN_FAILLOG), ("退出", ID_BTN_EXIT),
            ];
            for (i, (text, id)) in btns.iter().enumerate() {
                let b = CreateWindowExW(0, wide("BUTTON").as_ptr(), wide(text).as_ptr(),
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP, 20 + i as i32 * 124, 306, 116, 32,
                    hwnd, *id as isize, h_inst, ptr::null_mut());
                H_BTNS[i] = b;
            }
            H_LOG = CreateWindowExW(WS_EX_CLIENTEDGE, wide("EDIT").as_ptr(), ptr::null(),
                WS_CHILD | WS_VISIBLE | WS_VSCROLL | ES_MULTILINE | ES_AUTOVSCROLL | ES_READONLY,
                20, 352, 715, 240, hwnd, ID_LOG as isize, h_inst, ptr::null_mut());
            log("Clone Maker 安装器已就绪。请先确认已关闭 Secure Boot、BitLocker 已解密，并以管理员身份运行。");
            0
        }
        WM_COMMAND => {
            let id = (w_param & 0xFFFF) as u16;
            if id == ID_BTN_EXIT { DestroyWindow(hwnd); return 0; }
            set_busy(true);
            match id {
                ID_BTN_CHECK => check_env(),
                ID_BTN_INSTALL => match do_install() {
                    Ok(()) => message_box("本地镜像制作引导安装成功。\n请执行 sysprep 封装并关机，开机后自动制作并上传镜像。", false),
                    Err(e) => { log(&format!("[ERROR] {}", e)); message_box(&e, true); }
                },
                ID_BTN_SYSPREP => match do_install().and_then(|_| do_sysprep()) {
                    Ok(()) => log("封装流程已触发，母机即将关机"),
                    Err(e) => { log(&format!("[ERROR] {}", e)); message_box(&e, true); }
                },
                ID_BTN_RESTORE => match do_restore() {
                    Ok(()) => message_box("已恢复原 Windows 引导并卸载克隆器文件。", false),
                    Err(e) => { log(&format!("[ERROR] {}", e)); message_box(&e, true); }
                },
                ID_BTN_FAILLOG => show_fail_log(),
                _ => {}
            }
            set_busy(false);
            0
        }
        WM_DESTROY => { PostQuitMessage(0); 0 }
        _ => DefWindowProcW(hwnd, msg, w_param, l_param),
    }
}

const WS_EX_CLIENTEDGE: u32 = 0x0000_0200;

fn main() {
    let selftest = std::env::args().any(|a| a == "--selftest");
    unsafe {
        let h_inst = GetModuleHandleW(ptr::null());
        let cls = wide("CloneMakerInstallerClass");
        let wc = WNDCLASSEXW {
            cb_size: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfn_wnd_proc: Some(wnd_proc),
            cb_cls_extra: 0, cb_wnd_extra: 0, h_instance: h_inst,
            h_icon: LoadIconW(ptr::null_mut(), IDI_APPLICATION),
            h_cursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
            h_brush: COLOR_BTNFACE as HBRUSH,
            lpsz_menu_name: ptr::null(),
            lpsz_class_name: cls.as_ptr(),
            h_icon_sm: ptr::null_mut(),
        };
        RegisterClassExW(&wc);
        let title = wide("Clone Maker 安装器 - Windows 母机本地镜像制作");
        let hwnd = CreateWindowExW(0, cls.as_ptr(), title.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE, 80, 60, 760, 640,
            ptr::null_mut(), 0, h_inst, ptr::null_mut());
        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);
        if selftest {
            // 验证窗口与所有控件创建成功，不执行任何系统操作
            let edits = ptr::addr_of!(H_EDITS);
            let btns = ptr::addr_of!(H_BTNS);
            let ok = !H_LOG.is_null()
                && (0..7).all(|i| !(*edits)[i].is_null())
                && (0..6).all(|i| !(*btns)[i].is_null());
            log(&format!("SELFTEST {}", if ok { "OK" } else { "FAILED" }));
            PostQuitMessage(if ok { 0 } else { 1 });
        }
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) != 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
