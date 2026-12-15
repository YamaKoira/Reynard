//! Yile (a file manager by the same author), when it's installed: "Folder" can show the download there instead of in
//! Explorer / the system file manager (settings: general.use_yile). Yile is started as `yile --tab <path>`: a running
//! Yile opens it in a new tab, otherwise a new Yile window opens.

use std::path::{Path, PathBuf};

/// Where yile(.exe) is, if it's installed.
pub fn find() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        // Yile's install.bat registers it under App Paths: per-user now (no admin), machine-wide in older installs.
        for root in [win::HKEY_CURRENT_USER, win::HKEY_LOCAL_MACHINE] {
            if let Some(p) = win::app_path(root).filter(|p| p.is_file()) {
                return Some(p);
            }
        }
        if let Some(d) = std::env::var_os("LOCALAPPDATA") {
            let p = PathBuf::from(d).join("Programs").join("Yile").join("yile.exe");
            if p.is_file() {
                return Some(p);
            }
        }
        if let Some(pf) = std::env::var_os("ProgramFiles") {
            let p = PathBuf::from(pf).join("Yile").join("yile.exe");
            if p.is_file() {
                return Some(p);
            }
        }
        on_path("yile.exe")
    }
    #[cfg(not(windows))]
    {
        on_path("yile").or_else(|| {
            let p = PathBuf::from(std::env::var_os("HOME")?).join(".local/bin/yile");
            p.is_file().then_some(p)
        })
    }
}

fn on_path(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(name)).find(|p| p.is_file())
}

/// `yile --tab <path>`: a file is shown selected in its folder, a folder is opened.
pub fn command(yile: &Path, target: &Path) -> std::process::Command {
    let mut cmd = std::process::Command::new(yile);
    cmd.arg("--tab").arg(target);
    #[cfg(windows)]
    win::allow_foreground();
    cmd
}

#[cfg(windows)]
mod win {
    use std::path::PathBuf;

    // HKEY values are sign-extended 32-bit constants.
    pub const HKEY_CURRENT_USER: isize = 0x8000_0001u32 as i32 as isize;
    pub const HKEY_LOCAL_MACHINE: isize = 0x8000_0002u32 as i32 as isize;
    const RRF_RT_REG_SZ: u32 = 0x0000_0002;
    const ASFW_ANY: u32 = u32::MAX;

    #[link(name = "advapi32")]
    extern "system" {
        fn RegGetValueW(key: isize, sub_key: *const u16, value: *const u16, flags: u32, kind: *mut u32, data: *mut core::ffi::c_void, size: *mut u32) -> i32;
    }

    #[link(name = "user32")]
    extern "system" {
        fn AllowSetForegroundWindow(process_id: u32) -> i32;
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// The default value of App Paths\yile.exe under `root`.
    pub fn app_path(root: isize) -> Option<PathBuf> {
        let key = wide(r"Software\Microsoft\Windows\CurrentVersion\App Paths\yile.exe");
        let mut buf = vec![0u16; 1024];
        let mut size = (buf.len() * 2) as u32;
        // SAFETY: plain Win32 call; `buf` holds `size` bytes, a null value name means the default value.
        let status = unsafe { RegGetValueW(root, key.as_ptr(), std::ptr::null(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut size) };
        if status != 0 {
            return None;
        }
        let len = (size as usize / 2).min(buf.len());
        let text = String::from_utf16_lossy(&buf[..len]);
        let text = text.trim_end_matches('\0').trim().trim_matches('"');
        (!text.is_empty()).then(|| PathBuf::from(text))
    }

    /// Lets the Yile that is already running come to the front when it gets the new tab.
    pub fn allow_foreground() {
        // SAFETY: plain Win32 call.
        unsafe { AllowSetForegroundWindow(ASFW_ANY) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_asks_for_a_tab() {
        let cmd = command(Path::new("yile"), Path::new("/dl/a.mp4"));
        let args: Vec<_> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(args, ["--tab", "/dl/a.mp4"]);
    }
}
