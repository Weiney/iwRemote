use std::path::Path;

pub const AUTOSTART_RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const AUTOSTART_VALUE_NAME: &str = "iwRemote";

fn clean_exe_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let stripped = if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw.into_owned()
    };
    #[cfg(target_os = "windows")]
    {
        stripped.replace('/', "\\")
    }
    #[cfg(not(target_os = "windows"))]
    {
        stripped
    }
}

pub fn build_autostart_command(exe_path: &Path) -> String {
    let clean = clean_exe_path(exe_path);
    format!("\"{clean}\" --autostart")
}

#[cfg(target_os = "windows")]
mod win32_reg {
    use core::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::sync::OnceLock;

    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };

    #[expect(
        clippy::upper_case_acronyms,
        reason = "matches Win32 SDK HKEY handle type"
    )]
    type HKEY = *mut c_void;

    // ((HKEY)(ULONG_PTR)((LONG)0x80000001)) — sign-extended on 64-bit Windows
    const HKEY_CURRENT_USER: HKEY = (-2147483647i32 as isize) as HKEY;
    const KEY_QUERY_VALUE: u32 = 0x0001;
    const KEY_SET_VALUE: u32 = 0x0002;
    const REG_SZ: u32 = 1;
    const ERROR_SUCCESS: u32 = 0;
    const ERROR_FILE_NOT_FOUND: u32 = 2;

    type RegCreateKeyExWFn = unsafe extern "system" fn(
        HKEY,
        *const u16,
        u32,
        *const u16,
        u32,
        u32,
        *const c_void,
        *mut HKEY,
        *mut u32,
    ) -> u32;
    type RegOpenKeyExWFn =
        unsafe extern "system" fn(HKEY, *const u16, u32, u32, *mut HKEY) -> u32;
    type RegSetValueExWFn =
        unsafe extern "system" fn(HKEY, *const u16, u32, u32, *const u8, u32) -> u32;
    type RegDeleteValueWFn = unsafe extern "system" fn(HKEY, *const u16) -> u32;
    type RegQueryValueExWFn =
        unsafe extern "system" fn(HKEY, *const u16, *mut u32, *mut u32, *mut u8, *mut u32) -> u32;
    type RegCloseKeyFn = unsafe extern "system" fn(HKEY) -> u32;
    #[cfg(test)]
    type RegDeleteKeyWFn = unsafe extern "system" fn(HKEY, *const u16) -> u32;

    struct Advapi32Fns {
        reg_create_key_ex_w: RegCreateKeyExWFn,
        reg_open_key_ex_w: RegOpenKeyExWFn,
        reg_set_value_ex_w: RegSetValueExWFn,
        reg_delete_value_w: RegDeleteValueWFn,
        reg_query_value_ex_w: RegQueryValueExWFn,
        reg_close_key: RegCloseKeyFn,
        #[cfg(test)]
        reg_delete_key_w: RegDeleteKeyWFn,
    }

    fn advapi32() -> Result<&'static Advapi32Fns, String> {
        static FNS: OnceLock<Result<Advapi32Fns, String>> = OnceLock::new();
        FNS.get_or_init(|| unsafe {
            let dll: Vec<u16> = "advapi32.dll\0".encode_utf16().collect();
            let hmod = LoadLibraryExW(dll.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
            if hmod.is_null() {
                return Err("failed to load advapi32.dll from System32".to_string());
            }

            macro_rules! resolve {
                ($cname:expr, $ty:ty) => {{
                    let proc = GetProcAddress(hmod, $cname.as_ptr().cast::<u8>()).ok_or_else(
                        || format!("missing symbol {} in advapi32.dll", $cname.to_string_lossy()),
                    )?;
                    core::mem::transmute::<unsafe extern "system" fn() -> isize, $ty>(proc)
                }};
            }

            Ok(Advapi32Fns {
                reg_create_key_ex_w: resolve!(c"RegCreateKeyExW", RegCreateKeyExWFn),
                reg_open_key_ex_w: resolve!(c"RegOpenKeyExW", RegOpenKeyExWFn),
                reg_set_value_ex_w: resolve!(c"RegSetValueExW", RegSetValueExWFn),
                reg_delete_value_w: resolve!(c"RegDeleteValueW", RegDeleteValueWFn),
                reg_query_value_ex_w: resolve!(c"RegQueryValueExW", RegQueryValueExWFn),
                reg_close_key: resolve!(c"RegCloseKey", RegCloseKeyFn),
                #[cfg(test)]
                reg_delete_key_w: resolve!(c"RegDeleteKeyW", RegDeleteKeyWFn),
            })
        })
        .as_ref()
        .map_err(Clone::clone)
    }

    struct RegKeyGuard {
        hkey: HKEY,
        close_fn: RegCloseKeyFn,
    }

    impl Drop for RegKeyGuard {
        fn drop(&mut self) {
            if !self.hkey.is_null() {
                unsafe {
                    let _ = (self.close_fn)(self.hkey);
                }
            }
        }
    }

    fn to_wide_nul(s: &str) -> Vec<u16> {
        let mut out: Vec<u16> = s.encode_utf16().collect();
        out.push(0);
        out
    }

    pub fn sync_autostart_at_subkey(
        subkey: &str,
        value_name: &str,
        command: &str,
        enabled: bool,
    ) -> Result<(), String> {
        let api = advapi32()?;
        let subkey_w = to_wide_nul(subkey);
        let name_w = to_wide_nul(value_name);

        if enabled {
            let mut hkey: HKEY = null_mut();
            let rc = unsafe {
                (api.reg_create_key_ex_w)(
                    HKEY_CURRENT_USER,
                    subkey_w.as_ptr(),
                    0,
                    null(),
                    0,
                    KEY_SET_VALUE | KEY_QUERY_VALUE,
                    null(),
                    &mut hkey,
                    null_mut(),
                )
            };
            if rc != ERROR_SUCCESS || hkey.is_null() {
                return Err(format!("RegCreateKeyExW failed with Win32 code {rc}"));
            }
            let _guard = RegKeyGuard {
                hkey,
                close_fn: api.reg_close_key,
            };

            let cmd_w = to_wide_nul(command);
            let byte_len = (cmd_w.len() * core::mem::size_of::<u16>()) as u32;
            let set_rc = unsafe {
                (api.reg_set_value_ex_w)(
                    hkey,
                    name_w.as_ptr(),
                    0,
                    REG_SZ,
                    cmd_w.as_ptr().cast::<u8>(),
                    byte_len,
                )
            };
            if set_rc != ERROR_SUCCESS {
                return Err(format!("RegSetValueExW failed with Win32 code {set_rc}"));
            }
            Ok(())
        } else {
            let mut hkey: HKEY = null_mut();
            let rc = unsafe {
                (api.reg_open_key_ex_w)(
                    HKEY_CURRENT_USER,
                    subkey_w.as_ptr(),
                    0,
                    KEY_SET_VALUE,
                    &mut hkey,
                )
            };
            if rc == ERROR_FILE_NOT_FOUND {
                return Ok(());
            }
            if rc != ERROR_SUCCESS || hkey.is_null() {
                return Err(format!("RegOpenKeyExW failed with Win32 code {rc}"));
            }
            let _guard = RegKeyGuard {
                hkey,
                close_fn: api.reg_close_key,
            };

            let del_rc = unsafe { (api.reg_delete_value_w)(hkey, name_w.as_ptr()) };
            if del_rc == ERROR_SUCCESS || del_rc == ERROR_FILE_NOT_FOUND {
                Ok(())
            } else {
                Err(format!("RegDeleteValueW failed with Win32 code {del_rc}"))
            }
        }
    }

    pub fn query_autostart_at_subkey(
        subkey: &str,
        value_name: &str,
    ) -> Result<Option<String>, String> {
        let api = advapi32()?;
        let subkey_w = to_wide_nul(subkey);
        let name_w = to_wide_nul(value_name);

        let mut hkey: HKEY = null_mut();
        let rc = unsafe {
            (api.reg_open_key_ex_w)(
                HKEY_CURRENT_USER,
                subkey_w.as_ptr(),
                0,
                KEY_QUERY_VALUE,
                &mut hkey,
            )
        };
        if rc == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if rc != ERROR_SUCCESS || hkey.is_null() {
            return Err(format!("RegOpenKeyExW failed with Win32 code {rc}"));
        }
        let _guard = RegKeyGuard {
            hkey,
            close_fn: api.reg_close_key,
        };

        let mut value_type: u32 = 0;
        let mut byte_len: u32 = 0;
        let probe_rc = unsafe {
            (api.reg_query_value_ex_w)(
                hkey,
                name_w.as_ptr(),
                null_mut(),
                &mut value_type,
                null_mut(),
                &mut byte_len,
            )
        };
        if probe_rc == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if probe_rc != ERROR_SUCCESS {
            return Err(format!(
                "RegQueryValueExW size probe failed with Win32 code {probe_rc}"
            ));
        }
        if value_type != REG_SZ {
            return Ok(None);
        }
        if byte_len == 0 {
            return Ok(Some(String::new()));
        }

        let u16_cap = (byte_len as usize).div_ceil(2);
        let mut buf = vec![0u16; u16_cap];
        let mut actual_bytes = (buf.len() * 2) as u32;
        let read_rc = unsafe {
            (api.reg_query_value_ex_w)(
                hkey,
                name_w.as_ptr(),
                null_mut(),
                &mut value_type,
                buf.as_mut_ptr().cast::<u8>(),
                &mut actual_bytes,
            )
        };
        if read_rc == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if read_rc != ERROR_SUCCESS {
            return Err(format!("RegQueryValueExW failed with Win32 code {read_rc}"));
        }

        let u16_len = (actual_bytes as usize / 2).min(buf.len());
        let nul_pos = buf[..u16_len]
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(u16_len);
        Ok(Some(String::from_utf16_lossy(&buf[..nul_pos])))
    }

    #[cfg(test)]
    pub fn delete_subkey_best_effort(subkey: &str) {
        if let Ok(api) = advapi32() {
            let subkey_w = to_wide_nul(subkey);
            unsafe {
                let _ = (api.reg_delete_key_w)(HKEY_CURRENT_USER, subkey_w.as_ptr());
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod macos_launch_agent {
    use std::fs;
    use std::io::ErrorKind;
    use std::path::{Path, PathBuf};

    use super::clean_exe_path;

    pub const MACOS_LAUNCH_AGENT_LABEL: &str = "com.iwremote.desktop";
    pub const MACOS_LAUNCH_AGENT_FILENAME: &str = "com.iwremote.desktop.plist";

    fn escape_xml(input: &str) -> String {
        let mut out = String::with_capacity(input.len());
        for ch in input.chars() {
            match ch {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                '"' => out.push_str("&quot;"),
                '\'' => out.push_str("&apos;"),
                _ => out.push(ch),
            }
        }
        out
    }

    fn unescape_xml(input: &str) -> String {
        input
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&amp;", "&")
    }

    pub fn macos_launch_agent_path() -> Result<PathBuf, String> {
        let home = std::env::var("HOME")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .ok_or_else(|| "HOME environment variable is not set".to_string())?;
        Ok(PathBuf::from(home)
            .join("Library")
            .join("LaunchAgents")
            .join(MACOS_LAUNCH_AGENT_FILENAME))
    }

    pub fn build_launch_agent_plist(exe_path: &Path) -> String {
        let clean_exe = clean_exe_path(exe_path);
        let escaped_exe = escape_xml(&clean_exe);
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
             <plist version=\"1.0\">\n\
             <dict>\n\
             \t<key>Label</key>\n\
             \t<string>{MACOS_LAUNCH_AGENT_LABEL}</string>\n\
             \t<key>ProgramArguments</key>\n\
             \t<array>\n\
             \t\t<string>{escaped_exe}</string>\n\
             \t\t<string>--autostart</string>\n\
             \t</array>\n\
             \t<key>RunAtLoad</key>\n\
             \t<true/>\n\
             </dict>\n\
             </plist>\n"
        )
    }

    pub fn sync_launch_agent_at(
        plist_path: &Path,
        exe_path: &Path,
        enabled: bool,
    ) -> Result<(), String> {
        if enabled {
            if let Some(parent) = plist_path.parent().filter(|p| !p.as_os_str().is_empty()) {
                fs::create_dir_all(parent).map_err(|e| {
                    format!(
                        "failed creating LaunchAgents dir {}: {e}",
                        parent.display()
                    )
                })?;
            }
            let plist = build_launch_agent_plist(exe_path);
            crate::store::write_atomic_bytes(plist_path, plist.as_bytes()).map_err(|e| {
                format!(
                    "failed writing LaunchAgent plist {}: {e}",
                    plist_path.display()
                )
            })
        } else {
            match fs::remove_file(plist_path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
                Err(e) => Err(format!(
                    "failed removing LaunchAgent plist {}: {e}",
                    plist_path.display()
                )),
            }
        }
    }

    pub fn query_launch_agent_at(plist_path: &Path) -> Result<Option<String>, String> {
        let raw = match fs::read_to_string(plist_path) {
            Ok(s) => s,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                return Err(format!(
                    "failed reading LaunchAgent plist {}: {e}",
                    plist_path.display()
                ))
            }
        };

        let has_run_at_load = raw.contains("<key>RunAtLoad</key>") && raw.contains("<true/>");
        if !has_run_at_load || !raw.contains("<string>--autostart</string>") {
            return Ok(None);
        }

        let Some(prog_idx) = raw.find("<key>ProgramArguments</key>") else {
            return Ok(None);
        };
        let after_prog = &raw[prog_idx..];
        let Some(arr_start) = after_prog.find("<array>") else {
            return Ok(None);
        };
        let after_arr = &after_prog[arr_start..];
        let Some(str_start) = after_arr.find("<string>") else {
            return Ok(None);
        };
        let val_start = str_start + "<string>".len();
        let Some(str_end) = after_arr[val_start..].find("</string>") else {
            return Ok(None);
        };
        let exe = unescape_xml(after_arr[val_start..val_start + str_end].trim());
        Ok(Some(format!("\"{exe}\" --autostart")))
    }
}

#[cfg(target_os = "macos")]
pub use macos_launch_agent::{
    build_launch_agent_plist, query_launch_agent_at, sync_launch_agent_at,
    MACOS_LAUNCH_AGENT_FILENAME, MACOS_LAUNCH_AGENT_LABEL,
};

pub fn sync_autostart_at_subkey(
    subkey: &str,
    value_name: &str,
    command: &str,
    enabled: bool,
) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        win32_reg::sync_autostart_at_subkey(subkey, value_name, command, enabled)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (subkey, value_name, command, enabled);
        Ok(())
    }
}

pub fn query_autostart_at_subkey(subkey: &str, value_name: &str) -> Result<Option<String>, String> {
    #[cfg(target_os = "windows")]
    {
        win32_reg::query_autostart_at_subkey(subkey, value_name)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (subkey, value_name);
        Ok(None)
    }
}

pub fn sync_autostart(enabled: bool) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        let exe = std::env::current_exe()
            .map_err(|e| format!("failed to locate current executable: {e}"))?;
        let command = build_autostart_command(&exe);
        sync_autostart_at_subkey(AUTOSTART_RUN_SUBKEY, AUTOSTART_VALUE_NAME, &command, enabled)
    }
    #[cfg(target_os = "macos")]
    {
        let exe = std::env::current_exe()
            .map_err(|e| format!("failed to locate current executable: {e}"))?;
        let plist_path = macos_launch_agent::macos_launch_agent_path()?;
        macos_launch_agent::sync_launch_agent_at(&plist_path, &exe, enabled)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = enabled;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn autostart_command_quotes_exe_path_and_strips_verbatim_prefix() {
        let cmd = build_autostart_command(Path::new(r"\\?\C:\Program Files\iwRemote\iwRemote.exe"));
        assert_eq!(cmd, r#""C:\Program Files\iwRemote\iwRemote.exe" --autostart"#);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn registry_autostart_subkey_set_query_delete_round_trip() {
        let subkey = format!(r"Software\iwRemote_UnitTest_AutoStart_{}", std::process::id());
        struct Cleanup(String);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                win32_reg::delete_subkey_best_effort(&self.0);
            }
        }
        let _cleanup = Cleanup(subkey.clone());

        let expected_cmd = r#""C:\Program Files\iwRemote\iwRemote.exe" --autostart"#;

        // Initial state is absent
        assert_eq!(
            query_autostart_at_subkey(&subkey, AUTOSTART_VALUE_NAME).expect("initial query"),
            None
        );

        // Enable writes REG_SZ command
        sync_autostart_at_subkey(&subkey, AUTOSTART_VALUE_NAME, expected_cmd, true)
            .expect("enable autostart in test subkey");
        assert_eq!(
            query_autostart_at_subkey(&subkey, AUTOSTART_VALUE_NAME).expect("query after enable"),
            Some(expected_cmd.to_string())
        );

        // Disable deletes the value cleanly
        sync_autostart_at_subkey(&subkey, AUTOSTART_VALUE_NAME, expected_cmd, false)
            .expect("disable autostart in test subkey");
        assert_eq!(
            query_autostart_at_subkey(&subkey, AUTOSTART_VALUE_NAME).expect("query after disable"),
            None
        );

        // Disabling again is idempotent
        sync_autostart_at_subkey(&subkey, AUTOSTART_VALUE_NAME, expected_cmd, false)
            .expect("idempotent second disable");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_launch_agent_plist_sync_query_delete_round_trip() {
        let dir = std::env::temp_dir().join(format!(
            "iwr-autostart-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(dir.clone());

        let plist_path = dir
            .join("Library")
            .join("LaunchAgents")
            .join(MACOS_LAUNCH_AGENT_FILENAME);
        let exe = Path::new("/Applications/iwRemote & Co/iwRemote.app/Contents/MacOS/iwRemote");

        assert_eq!(
            query_launch_agent_at(&plist_path).expect("initial plist query"),
            None
        );

        sync_launch_agent_at(&plist_path, exe, true).expect("enable LaunchAgent plist");
        assert!(plist_path.is_file(), "LaunchAgent plist must be created");
        let content = std::fs::read_to_string(&plist_path).expect("read LaunchAgent plist");
        assert!(content.contains("<key>Label</key>"));
        assert!(content.contains(MACOS_LAUNCH_AGENT_LABEL));
        assert!(content.contains("<key>ProgramArguments</key>"));
        assert!(content.contains("iwRemote &amp; Co"));
        assert!(content.contains("<string>--autostart</string>"));
        assert!(content.contains("<key>RunAtLoad</key>"));
        assert!(content.contains("<true/>"));

        assert_eq!(
            query_launch_agent_at(&plist_path).expect("query enabled plist"),
            Some(r#""/Applications/iwRemote & Co/iwRemote.app/Contents/MacOS/iwRemote" --autostart"#.to_string())
        );

        sync_launch_agent_at(&plist_path, exe, false).expect("disable LaunchAgent plist");
        assert!(!plist_path.exists(), "LaunchAgent plist must be removed");
        assert_eq!(
            query_launch_agent_at(&plist_path).expect("query disabled plist"),
            None
        );

        sync_launch_agent_at(&plist_path, exe, false).expect("idempotent second disable");
    }
}
