//! Native Windows 8.1 Win32 helpers: system tray icon, clipboard polling,
//! Shell open/reveal, and crash log.

#![cfg(windows)]

use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::OnceLock;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, GetClipboardData, GetClipboardSequenceNumber, OpenClipboard,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows_sys::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO,
    NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DispatchMessageW,
    GetCursorPos, GetMessageW, LoadIconW, PostQuitMessage, RegisterClassW, SetForegroundWindow,
    TrackPopupMenu, TranslateMessage, CW_USEDEFAULT, IDI_APPLICATION, MF_SEPARATOR, MF_STRING,
    MSG, TPM_BOTTOMALIGN, TPM_LEFTALIGN, WM_APP, WM_COMMAND, WM_DESTROY, WM_LBUTTONDBLCLK,
    WM_LBUTTONUP, WM_RBUTTONUP, WNDCLASSW,
};

const WM_TRAYICON: u32 = WM_APP + 42;
const CMD_SHOW: usize = 1001;
const CMD_ADD_URL: usize = 1002;
const CMD_PAUSE_ALL: usize = 1003;
const CMD_TOGGLE_CLIPBOARD: usize = 1004;
const CMD_EXIT: usize = 1005;

const CF_UNICODETEXT: u32 = 13;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    ShowWindow,
    AddUrl,
    PauseAll,
    ToggleClipboard,
    ExitApp,
}

static TRAY_SENDER: OnceLock<Sender<TrayCommand>> = OnceLock::new();
static TRAY_HWND: OnceLock<isize> = OnceLock::new();

pub struct TrayHandle {
    pub rx: Receiver<TrayCommand>,
}

fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn copy_wide_fixed<const N: usize>(dest: &mut [u16; N], s: &str) {
    let encoded: Vec<u16> = s.encode_utf16().collect();
    let len = encoded.len().min(N - 1);
    dest[..len].copy_from_slice(&encoded[..len]);
    dest[len] = 0;
}

/// Spawns a dedicated lightweight Win32 message thread hosting the system tray icon.
pub fn spawn_tray_icon() -> TrayHandle {
    let (tx, rx) = mpsc::channel();
    let _ = TRAY_SENDER.set(tx);

    std::thread::Builder::new()
        .name("win81dm-tray".to_string())
        .spawn(|| unsafe {
            let class_name = wide_null("Win81DM_TrayHost");
            let hinst = GetModuleHandleW(std::ptr::null());

            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(tray_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: LoadIconW(0, IDI_APPLICATION),
                hCursor: 0,
                hbrBackground: 0,
                lpszMenuName: std::ptr::null(),
                lpszClassName: class_name.as_ptr(),
            };
            RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                wide_null("Win81DM Tray").as_ptr(),
                0,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                0,
                0,
                0,
                0,
                hinst,
                std::ptr::null(),
            );
            if hwnd == 0 {
                return;
            }
            let _ = TRAY_HWND.set(hwnd);

            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = hwnd;
            nid.uID = 1;
            nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
            nid.uCallbackMessage = WM_TRAYICON;
            nid.hIcon = LoadIconW(0, IDI_APPLICATION);
            copy_wide_fixed(&mut nid.szTip, "Win81DM — Windows 8.1 Download Manager");
            Shell_NotifyIconW(NIM_ADD, &nid);

            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, 0, 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            Shell_NotifyIconW(NIM_DELETE, &nid);
        })
        .ok();

    TrayHandle { rx }
}

/// Shows a native Windows 8.1 balloon notification from the tray icon.
pub fn show_balloon(title: &str, body: &str) {
    let Some(&hwnd) = TRAY_HWND.get() else { return };
    unsafe {
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid.uFlags = NIF_INFO;
        nid.dwInfoFlags = NIIF_INFO;
        copy_wide_fixed(&mut nid.szInfoTitle, title);
        copy_wide_fixed(&mut nid.szInfo, body);
        Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

pub fn remove_tray_icon() {
    let Some(&hwnd) = TRAY_HWND.get() else { return };
    unsafe {
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TRAYICON => {
            let evt = (lparam & 0xFFFF) as u32;
            match evt {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                    if let Some(tx) = TRAY_SENDER.get() {
                        let _ = tx.send(TrayCommand::ShowWindow);
                    }
                }
                WM_RBUTTONUP => {
                    let hmenu = CreatePopupMenu();
                    if hmenu != 0 {
                        AppendMenuW(hmenu, MF_STRING, CMD_SHOW, wide_null("Open Win81DM").as_ptr());
                        AppendMenuW(hmenu, MF_STRING, CMD_ADD_URL, wide_null("Add URL...").as_ptr());
                        AppendMenuW(hmenu, MF_SEPARATOR, 0, std::ptr::null());
                        AppendMenuW(hmenu, MF_STRING, CMD_PAUSE_ALL, wide_null("Pause All Downloads").as_ptr());
                        AppendMenuW(
                            hmenu,
                            MF_STRING,
                            CMD_TOGGLE_CLIPBOARD,
                            wide_null("Toggle Clipboard Monitor").as_ptr(),
                        );
                        AppendMenuW(hmenu, MF_SEPARATOR, 0, std::ptr::null());
                        AppendMenuW(hmenu, MF_STRING, CMD_EXIT, wide_null("Exit").as_ptr());

                        let mut pt: POINT = std::mem::zeroed();
                        GetCursorPos(&mut pt);
                        SetForegroundWindow(hwnd);
                        TrackPopupMenu(
                            hmenu,
                            TPM_LEFTALIGN | TPM_BOTTOMALIGN,
                            pt.x,
                            pt.y,
                            0,
                            hwnd,
                            std::ptr::null(),
                        );
                        DestroyMenu(hmenu);
                    }
                }
                _ => {}
            }
            0
        }
        WM_COMMAND => {
            let cmd = wparam & 0xFFFF;
            if let Some(tx) = TRAY_SENDER.get() {
                match cmd {
                    CMD_SHOW => { let _ = tx.send(TrayCommand::ShowWindow); }
                    CMD_ADD_URL => { let _ = tx.send(TrayCommand::AddUrl); }
                    CMD_PAUSE_ALL => { let _ = tx.send(TrayCommand::PauseAll); }
                    CMD_TOGGLE_CLIPBOARD => { let _ = tx.send(TrayCommand::ToggleClipboard); }
                    CMD_EXIT => { let _ = tx.send(TrayCommand::ExitApp); }
                    _ => {}
                }
            }
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Returns the monotonically changing Windows clipboard sequence number.
pub fn clipboard_sequence() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

/// Reads plain Unicode text from the Windows clipboard if present.
pub fn read_clipboard_text() -> Option<String> {
    unsafe {
        if OpenClipboard(0) == 0 {
            return None;
        }
        let handle = GetClipboardData(CF_UNICODETEXT);
        let result = if handle != 0 {
            let hglobal = handle as *mut std::ffi::c_void;
            let ptr = GlobalLock(hglobal) as *const u16;
            if !ptr.is_null() {
                let mut len = 0usize;
                // Cap read to 8192 UTF-16 code units for safety
                while len < 8192 && *ptr.add(len) != 0 {
                    len += 1;
                }
                let slice = std::slice::from_raw_parts(ptr, len);
                let text = String::from_utf16_lossy(slice);
                GlobalUnlock(hglobal);
                Some(text)
            } else {
                None
            }
        } else {
            None
        };
        CloseClipboard();
        result
    }
}

/// Opens a file with its default Windows handler.
pub fn open_file(path: &Path) {
    let op = wide_null("open");
    let target = wide_null(&path.to_string_lossy());
    unsafe {
        ShellExecuteW(0, op.as_ptr(), target.as_ptr(), std::ptr::null(), std::ptr::null(), 1);
    }
}

/// Opens Windows Explorer and highlights the specified file.
pub fn reveal_in_explorer(path: &Path) {
    let op = wide_null("open");
    let explorer = wide_null("explorer.exe");
    let arg = wide_null(&format!("/select,\"{}\"", path.to_string_lossy()));
    unsafe {
        ShellExecuteW(0, op.as_ptr(), explorer.as_ptr(), arg.as_ptr(), std::ptr::null(), 1);
    }
}
