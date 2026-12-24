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

/// Reads plain Unicode text from the Windows clipboard with brief retry
/// in case Chrome or another process briefly holds the clipboard lock.
pub fn read_clipboard_text() -> Option<String> {
    unsafe {
        let mut opened = false;
        for _ in 0..6 {
            if OpenClipboard(0) != 0 {
                opened = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(12));
        }
        if !opened {
            return None;
        }
        let handle = GetClipboardData(CF_UNICODETEXT);
        let result = if handle != 0 {
            let hglobal = handle as *mut std::ffi::c_void;
            let ptr = GlobalLock(hglobal) as *const u16;
            if !ptr.is_null() {
                let mut len = 0usize;
                // Support long signed CDN / media URLs (up to 64 Ki UTF-16 code units)
                while len < 65_536 && *ptr.add(len) != 0 {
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

/// Copies Unicode text to the Windows clipboard using native Win32 APIs.
pub fn write_clipboard_text(text: &str) -> bool {
    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::System::DataExchange::{EmptyClipboard, SetClipboardData};
    use windows_sys::Win32::System::Memory::{GlobalAlloc, GMEM_MOVEABLE};

    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = wide.len() * std::mem::size_of::<u16>();

    unsafe {
        let mut opened = false;
        for _ in 0..6 {
            if OpenClipboard(0) != 0 {
                opened = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(12));
        }
        if !opened {
            return false;
        }
        EmptyClipboard();
        let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
        if hmem.is_null() {
            CloseClipboard();
            return false;
        }
        let ptr = GlobalLock(hmem) as *mut u16;
        if ptr.is_null() {
            GlobalFree(hmem);
            CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
        GlobalUnlock(hmem);
        let ok = SetClipboardData(CF_UNICODETEXT, hmem as isize) != 0;
        if !ok {
            GlobalFree(hmem);
        }
        CloseClipboard();
        ok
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

const CHROME_NMH_SUBKEY: &str = "SOFTWARE\\Google\\Chrome\\NativeMessagingHosts\\com.win81dm.bridge";

fn chrome_manifest_path() -> std::path::PathBuf {
    win81dm_core::config::PersistedState::data_dir().join("com.win81dm.bridge.json")
}

/// Registers the Win81DM Chrome Native Messaging Host manifest under HKCU (no admin required).
pub fn register_chrome_native_host(extension_id: &str) -> Result<std::path::PathBuf, String> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, REG_SZ,
    };

    let exe_dir = std::env::current_exe()
        .map_err(|e| format!("Cannot locate Win81DM.exe: {}", e))?
        .parent()
        .ok_or_else(|| "Cannot locate executable directory".to_string())?
        .to_path_buf();
    let nmh_exe = exe_dir.join("win81dm-nmh.exe");
    if !nmh_exe.exists() {
        return Err(format!(
            "Companion bridge binary not found:\n{}\nKeep win81dm-nmh.exe in the same folder as Win81DM.exe.",
            nmh_exe.display()
        ));
    }

    let manifest_json = win81dm_core::ipc::build_native_host_manifest(&nmh_exe, extension_id)?;
    let manifest_path = chrome_manifest_path();
    if let Some(parent) = manifest_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("Failed to create config dir: {}", e))?;
    }
    std::fs::write(&manifest_path, manifest_json)
        .map_err(|e| format!("Failed to write host manifest: {}", e))?;

    let subkey_w = wide_null(CHROME_NMH_SUBKEY);
    let value_w = wide_null(&manifest_path.to_string_lossy());
    let mut hkey: HKEY = 0;

    unsafe {
        let status = RegCreateKeyW(HKEY_CURRENT_USER, subkey_w.as_ptr(), &mut hkey);
        if status != 0 {
            return Err(format!("Failed to create Chrome registry key (error {})", status));
        }

        let byte_len = (value_w.len() * std::mem::size_of::<u16>()) as u32;
        let set_status = RegSetValueExW(
            hkey,
            std::ptr::null(),
            0,
            REG_SZ,
            value_w.as_ptr() as *const u8,
            byte_len,
        );
        RegCloseKey(hkey);

        if set_status != 0 {
            return Err(format!("Failed to write Chrome registry value (error {})", set_status));
        }
    }

    Ok(manifest_path)
}

/// Removes the Win81DM Chrome Native Messaging Host registration and manifest file.
pub fn unregister_chrome_native_host() -> Result<(), String> {
    use windows_sys::Win32::System::Registry::{RegDeleteKeyW, HKEY_CURRENT_USER};

    let subkey_w = wide_null(CHROME_NMH_SUBKEY);
    unsafe {
        let _ = RegDeleteKeyW(HKEY_CURRENT_USER, subkey_w.as_ptr());
    }
    let _ = std::fs::remove_file(chrome_manifest_path());
    Ok(())
}

/// Checks whether the Chrome Native Messaging Host manifest file and registry key exist.
pub fn is_chrome_native_host_registered() -> bool {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    };

    if !chrome_manifest_path().exists() {
        return false;
    }
    let subkey_w = wide_null(CHROME_NMH_SUBKEY);
    let mut hkey: HKEY = 0;
    unsafe {
        let status = RegOpenKeyExW(HKEY_CURRENT_USER, subkey_w.as_ptr(), 0, KEY_READ, &mut hkey);
        if status == 0 {
            RegCloseKey(hkey);
            true
        } else {
            false
        }
    }
}
