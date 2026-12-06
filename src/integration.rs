use std::path::PathBuf;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone)]
pub struct AppSettings {
    pub fast_delete: bool,
    pub prefer_mft: bool,
    pub auto_check_updates: bool,
    pub window_width: f32,
    pub window_height: f32,
    pub last_path: String,
}

impl Default for AppSettings {
    fn default() -> Self {
        let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string());
        Self {
            fast_delete: false,
            prefer_mft: true,
            auto_check_updates: true,
            window_width: 1320.0,
            window_height: 840.0,
            last_path: format!("{drive}\\"),
        }
    }
}

fn settings_path() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join(".config")))?;
    Some(base.join("RustDisk").join("settings.cfg"))
}

impl AppSettings {
    pub fn load() -> Self {
        let mut s = Self::default();
        let Some(path) = settings_path() else {
            return s;
        };
        let Ok(raw) = std::fs::read_to_string(path) else {
            return s;
        };
        for line in raw.lines() {
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let v = v.trim();
            match k.trim() {
                "fast_delete" => s.fast_delete = v == "true",
                "prefer_mft" => s.prefer_mft = v == "true",
                "auto_check_updates" => s.auto_check_updates = v == "true",
                "window_width" => {
                    if let Ok(w) = v.parse::<f32>() {
                        s.window_width = w.clamp(800.0, 4096.0);
                    }
                }
                "window_height" => {
                    if let Ok(h) = v.parse::<f32>() {
                        s.window_height = h.clamp(540.0, 2560.0);
                    }
                }
                "last_path" if !v.is_empty() => s.last_path = v.to_string(),
                _ => {}
            }
        }
        s
    }

    pub fn save(&self) {
        let Some(path) = settings_path() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let body = format!(
            "fast_delete={}\nprefer_mft={}\nauto_check_updates={}\nwindow_width={:.0}\nwindow_height={:.0}\nlast_path={}\n",
            self.fast_delete,
            self.prefer_mft,
            self.auto_check_updates,
            self.window_width,
            self.window_height,
            self.last_path
        );
        let _ = std::fs::write(path, body);
    }
}

#[derive(Clone)]
pub struct UpdateInfo {
    pub tag: String,
    pub url: String,
}

fn parse_version_tuple(v: &str) -> (u64, u64, u64) {
    let clean = v.trim().trim_start_matches(['v', 'V']);
    let mut parts = clean.split('.').map(|p| {
        p.chars()
            .take_while(|c| c.is_ascii_digit())
            .collect::<String>()
            .parse::<u64>()
            .unwrap_or(0)
    });
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

fn extract_json_string(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let idx = json.find(&needle)?;
    let rest = &json[idx + needle.len()..];
    let colon = rest.find(':')?;
    let after_colon = rest[colon + 1..].trim_start();
    if !after_colon.starts_with('"') {
        return None;
    }
    let content = &after_colon[1..];
    let end = content.find('"')?;
    Some(content[..end].to_string())
}

pub fn check_for_updates(current_version: &str) -> Result<Option<UpdateInfo>, String> {
    let mut cmd = std::process::Command::new("curl.exe");
    cmd.args([
        "-sL",
        "-m",
        "6",
        "-H",
        "User-Agent: RustDisk",
        "https://api.github.com/repos/Swibzy64/RustDisk/releases/latest",
    ]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }

    let output = cmd
        .output()
        .map_err(|e| format!("Failed to run curl: {e}"))?;
    if !output.status.success() {
        return Err("Could not reach GitHub Releases.".to_string());
    }
    let body = String::from_utf8_lossy(&output.stdout);
    let Some(tag) = extract_json_string(&body, "tag_name") else {
        return Ok(None);
    };
    let url = extract_json_string(&body, "html_url")
        .unwrap_or_else(|| "https://github.com/Swibzy64/RustDisk/releases/latest".to_string());

    if parse_version_tuple(&tag) > parse_version_tuple(current_version) {
        Ok(Some(UpdateInfo { tag, url }))
    } else {
        Ok(None)
    }
}

pub fn open_url(url: &str) {
    if !url.starts_with("https://") && !url.starts_with("http://") {
        return;
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        let wide = |s: &str| -> Vec<u16> {
            std::ffi::OsStr::new(s)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect()
        };
        let verb = wide("open");
        let target = wide(url);
        unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            );
        }
    }
}

#[cfg(windows)]
mod explorer_reg {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegOpenKeyExW, RegSetValueExW, HKEY,
        HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ,
    };

    const SHELL_KEYS: [(&str, &str); 3] = [
        (r"Software\Classes\Drive\shell\RustDisk", "\"%1\""),
        (r"Software\Classes\Directory\shell\RustDisk", "\"%1\""),
        (
            r"Software\Classes\Directory\Background\shell\RustDisk",
            "\"%V\"",
        ),
    ];

    fn wide(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn set_sz(hkey: HKEY, name: Option<&str>, value: &str) -> Result<(), String> {
        let name_w = name.map(wide);
        let val_w = wide(value);
        let rc = unsafe {
            RegSetValueExW(
                hkey,
                name_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
                0,
                REG_SZ,
                val_w.as_ptr().cast(),
                (val_w.len() * 2) as u32,
            )
        };
        if rc == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(format!("Registry error code {rc}"))
        }
    }

    pub fn is_explorer_menu_installed() -> bool {
        let key_w = wide(SHELL_KEYS[1].0);
        let mut hkey: HKEY = std::ptr::null_mut();
        let rc =
            unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, key_w.as_ptr(), 0, KEY_READ, &mut hkey) };
        if rc == ERROR_SUCCESS {
            unsafe { RegCloseKey(hkey) };
            true
        } else {
            false
        }
    }

    pub fn install_explorer_menu() -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let exe_str = exe.display().to_string();
        let icon_val = format!("{exe_str},0");

        for (base_key, arg_pattern) in SHELL_KEYS {
            let base_w = wide(base_key);
            let mut hkey: HKEY = std::ptr::null_mut();
            let rc = unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    base_w.as_ptr(),
                    0,
                    std::ptr::null(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_WRITE,
                    std::ptr::null(),
                    &mut hkey,
                    std::ptr::null_mut(),
                )
            };
            if rc != ERROR_SUCCESS {
                return Err(format!("Failed to create key {base_key}: {rc}"));
            }
            let r1 = set_sz(hkey, None, "Scan with RustDisk");
            let r2 = set_sz(hkey, Some("Icon"), &icon_val);
            unsafe { RegCloseKey(hkey) };
            r1?;
            r2?;

            let cmd_key = format!(r"{base_key}\command");
            let cmd_w = wide(&cmd_key);
            let mut hcmd: HKEY = std::ptr::null_mut();
            let rc_cmd = unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    cmd_w.as_ptr(),
                    0,
                    std::ptr::null(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_WRITE,
                    std::ptr::null(),
                    &mut hcmd,
                    std::ptr::null_mut(),
                )
            };
            if rc_cmd != ERROR_SUCCESS {
                return Err(format!("Failed to create command key: {rc_cmd}"));
            }
            let cmd_val = format!("\"{exe_str}\" {arg_pattern}");
            let r3 = set_sz(hcmd, None, &cmd_val);
            unsafe { RegCloseKey(hcmd) };
            r3?;
        }
        Ok(())
    }

    pub fn remove_explorer_menu() -> Result<(), String> {
        for (base_key, _) in SHELL_KEYS {
            let base_w = wide(base_key);
            let rc = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, base_w.as_ptr()) };
            // ERROR_FILE_NOT_FOUND (2) is fine if already absent
            if rc != ERROR_SUCCESS && rc != 2 {
                return Err(format!("Failed to remove key {base_key}: {rc}"));
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
pub use explorer_reg::{install_explorer_menu, is_explorer_menu_installed, remove_explorer_menu};

#[cfg(not(windows))]
pub fn is_explorer_menu_installed() -> bool {
    false
}
#[cfg(not(windows))]
pub fn install_explorer_menu() -> Result<(), String> {
    Err("Windows only".to_string())
}
#[cfg(not(windows))]
pub fn remove_explorer_menu() -> Result<(), String> {
    Err("Windows only".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_works() {
        assert!(parse_version_tuple("v0.3.1") > parse_version_tuple("0.3.0"));
        assert!(parse_version_tuple("v1.0.0") > parse_version_tuple("v0.9.9"));
        assert_eq!(parse_version_tuple("v0.3.0"), parse_version_tuple("0.3.0"));
    }

    #[test]
    fn json_string_extractor_reads_tag_and_url() {
        let sample = r#"{"tag_name": "v0.4.0", "html_url": "https://github.com/Swibzy64/RustDisk/releases/tag/v0.4.0"}"#;
        assert_eq!(
            extract_json_string(sample, "tag_name").as_deref(),
            Some("v0.4.0")
        );
        assert_eq!(
            extract_json_string(sample, "html_url").as_deref(),
            Some("https://github.com/Swibzy64/RustDisk/releases/tag/v0.4.0")
        );
    }
}
