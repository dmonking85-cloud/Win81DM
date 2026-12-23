//! Strict Windows 8.1-only operating system gate.
//!
//! Uses `RtlGetVersion` directly from `ntdll.dll` rather than `GetVersionExW`,
//! so Windows compatibility shims and manifests cannot bypass or spoof the check.

/// NT `VER_NT_WORKSTATION` product type (desktop client, not Windows Server).
pub const VER_NT_WORKSTATION: u8 = 1;

/// Windows 8.1 kernel version is NT 6.3 (build 9600).
pub const REQUIRED_MAJOR: u32 = 6;
pub const REQUIRED_MINOR: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OsVersionInfo {
    pub major: u32,
    pub minor: u32,
    pub build: u32,
    pub product_type: u8,
}

impl OsVersionInfo {
    /// Returns true if and only if the OS is Windows 8.1 client (NT 6.3 workstation).
    pub fn is_windows_8_1(self) -> bool {
        is_windows_8_1(self.major, self.minor, self.product_type)
    }

    pub fn friendly_name(self) -> String {
        match (self.major, self.minor, self.product_type) {
            (6, 3, VER_NT_WORKSTATION) => format!("Windows 8.1 (NT {}.{} build {})", self.major, self.minor, self.build),
            (6, 3, _) => format!("Windows Server 2012 R2 (NT {}.{} build {})", self.major, self.minor, self.build),
            (6, 2, VER_NT_WORKSTATION) => format!("Windows 8 (NT {}.{} build {})", self.major, self.minor, self.build),
            (6, 1, VER_NT_WORKSTATION) => format!("Windows 7 (NT {}.{} build {})", self.major, self.minor, self.build),
            (6, 0, VER_NT_WORKSTATION) => format!("Windows Vista (NT {}.{} build {})", self.major, self.minor, self.build),
            (10, 0, VER_NT_WORKSTATION) if self.build >= 22000 => {
                format!("Windows 11 (NT {}.{} build {})", self.major, self.minor, self.build)
            }
            (10, 0, VER_NT_WORKSTATION) => format!("Windows 10 (NT {}.{} build {})", self.major, self.minor, self.build),
            (10, 0, _) => format!("Windows Server 2016+ (NT {}.{} build {})", self.major, self.minor, self.build),
            _ => format!("Windows NT {}.{} build {} (type {})", self.major, self.minor, self.build, self.product_type),
        }
    }
}

/// Pure predicate so the version gate can be unit-tested on any platform.
pub fn is_windows_8_1(major: u32, minor: u32, product_type: u8) -> bool {
    major == REQUIRED_MAJOR && minor == REQUIRED_MINOR && product_type == VER_NT_WORKSTATION
}

#[cfg(windows)]
pub fn detect_os_version() -> Result<OsVersionInfo, String> {
    use std::ffi::c_void;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};

    #[repr(C)]
    struct RtlOsVersionInfoExW {
        dw_os_version_info_size: u32,
        dw_major_version: u32,
        dw_minor_version: u32,
        dw_build_number: u32,
        dw_platform_id: u32,
        sz_csd_version: [u16; 128],
        w_service_pack_major: u16,
        w_service_pack_minor: u16,
        w_suite_mask: u16,
        w_product_type: u8,
        w_reserved: u8,
    }

    type RtlGetVersionFn = unsafe extern "system" fn(*mut RtlOsVersionInfoExW) -> i32;

    unsafe {
        let ntdll_name: Vec<u16> = "ntdll.dll\0".encode_utf16().collect();
        let hmod = GetModuleHandleW(ntdll_name.as_ptr());
        if hmod == 0 {
            return Err("Failed to obtain module handle for ntdll.dll.".to_string());
        }
        let proc = GetProcAddress(hmod, b"RtlGetVersion\0".as_ptr());
        let Some(proc_fn) = proc else {
            return Err("Failed to resolve RtlGetVersion from ntdll.dll.".to_string());
        };
        let rtl_get_version: RtlGetVersionFn =
            std::mem::transmute::<unsafe extern "system" fn() -> isize, RtlGetVersionFn>(proc_fn);

        let mut info: RtlOsVersionInfoExW = std::mem::zeroed();
        info.dw_os_version_info_size = std::mem::size_of::<RtlOsVersionInfoExW>() as u32;
        let _keep: *mut c_void = &mut info as *mut _ as *mut c_void;

        let status = rtl_get_version(&mut info);
        if status != 0 {
            return Err(format!("RtlGetVersion returned NTSTATUS 0x{:08X}.", status as u32));
        }

        Ok(OsVersionInfo {
            major: info.dw_major_version,
            minor: info.dw_minor_version,
            build: info.dw_build_number,
            product_type: info.w_product_type,
        })
    }
}

#[cfg(windows)]
pub fn show_error_box(title: &str, message: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK, MB_TOPMOST};
    let title_w: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let msg_w: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        MessageBoxW(0, msg_w.as_ptr(), title_w.as_ptr(), MB_OK | MB_ICONERROR | MB_TOPMOST);
    }
}

/// Enforces that this executable only runs on Windows 8.1 (NT 6.3 workstation).
/// On any other OS (including Windows 7, 8.0, Server 2012 R2, 10, 11), displays
/// a native Win32 error dialog and exits immediately with code 1.
#[cfg(windows)]
pub fn enforce_windows_8_1_or_exit() -> OsVersionInfo {
    match detect_os_version() {
        Ok(ver) if ver.is_windows_8_1() => ver,
        Ok(ver) => {
            let msg = format!(
                "Win81DM runs exclusively on Windows 8.1 (NT 6.3 Workstation).\n\n\
                 Detected OS:\n{}\n\n\
                 Application will now exit.",
                ver.friendly_name()
            );
            show_error_box("Win81DM — Unsupported Operating System", &msg);
            std::process::exit(1);
        }
        Err(err) => {
            let msg = format!(
                "Unable to verify operating system version:\n{}\n\n\
                 Win81DM requires Windows 8.1 (NT 6.3 Workstation) and will now exit.",
                err
            );
            show_error_box("Win81DM — OS Verification Failed", &msg);
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_windows_8_1_client() {
        assert!(is_windows_8_1(6, 3, VER_NT_WORKSTATION));
        // Reject Windows Server 2012 R2 (NT 6.3 server)
        assert!(!is_windows_8_1(6, 3, 2));
        assert!(!is_windows_8_1(6, 3, 3));
        // Reject Windows 7, 8.0, Vista
        assert!(!is_windows_8_1(6, 1, VER_NT_WORKSTATION));
        assert!(!is_windows_8_1(6, 2, VER_NT_WORKSTATION));
        assert!(!is_windows_8_1(6, 0, VER_NT_WORKSTATION));
        // Reject Windows 10 and Windows 11
        assert!(!is_windows_8_1(10, 0, VER_NT_WORKSTATION));
        assert!(!is_windows_8_1(11, 0, VER_NT_WORKSTATION));
    }

    #[test]
    fn friendly_names_match_versions() {
        let win81 = OsVersionInfo { major: 6, minor: 3, build: 9600, product_type: 1 };
        assert!(win81.friendly_name().contains("Windows 8.1"));
        let win11 = OsVersionInfo { major: 10, minor: 0, build: 22631, product_type: 1 };
        assert!(win11.friendly_name().contains("Windows 11"));
        let win10 = OsVersionInfo { major: 10, minor: 0, build: 19045, product_type: 1 };
        assert!(win10.friendly_name().contains("Windows 10"));
    }
}
