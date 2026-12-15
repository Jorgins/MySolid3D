//! Регистрация расширения `.ms3d` в Windows (иконка в Проводнике и открытие двойным кликом).

#[cfg(target_os = "windows")]
mod imp {
    use std::ffi::c_void;
    use std::ptr;

    type HKEY = *mut c_void;
    const HKEY_CURRENT_USER: HKEY = 0x8000_0001u32 as usize as HKEY;
    const KEY_READ: u32 = 0x20019;
    const KEY_WRITE: u32 = 0x20006;
    const REG_SZ: u32 = 1;
    const SHCNE_ASSOCCHANGED: i32 = 0x0800_0000;
    const SHCNF_IDLIST: u32 = 0x0000;

    #[link(name = "advapi32")]
    extern "system" {
        fn RegCreateKeyExW(
            hKey: HKEY,
            lpSubKey: *const u16,
            Reserved: u32,
            lpClass: *const u16,
            dwOptions: u32,
            samDesired: u32,
            lpSecurityAttributes: *const c_void,
            phkResult: *mut HKEY,
            lpdwDisposition: *mut u32,
        ) -> i32;
        fn RegOpenKeyExW(
            hKey: HKEY,
            lpSubKey: *const u16,
            ulOptions: u32,
            samDesired: u32,
            phkResult: *mut HKEY,
        ) -> i32;
        fn RegQueryValueExW(
            hKey: HKEY,
            lpValueName: *const u16,
            lpReserved: *mut u32,
            lpType: *mut u32,
            lpData: *mut u8,
            lpcbData: *mut u32,
        ) -> i32;
        fn RegSetValueExW(
            hKey: HKEY,
            lpValueName: *const u16,
            Reserved: u32,
            dwType: u32,
            lpData: *const u8,
            cbData: u32,
        ) -> i32;
        fn RegCloseKey(hKey: HKEY) -> i32;
    }

    #[link(name = "shell32")]
    extern "system" {
        fn SHChangeNotify(
            wEventId: i32,
            uFlags: u32,
            dwItem1: *const c_void,
            dwItem2: *const c_void,
        );
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn read_named_sz(subkey: &str, name: Option<&str>) -> Option<String> {
        let key_w = to_wide(subkey);
        let name_w = name.map(to_wide);
        let name_ptr = name_w.as_ref().map_or(ptr::null(), |v| v.as_ptr());
        let mut hkey: HKEY = ptr::null_mut();
        let rc =
            unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, key_w.as_ptr(), 0, KEY_READ, &mut hkey) };
        if rc != 0 {
            return None;
        }
        let mut kind = 0u32;
        let mut bytes = 0u32;
        let rc2 = unsafe {
            RegQueryValueExW(
                hkey,
                name_ptr,
                ptr::null_mut(),
                &mut kind,
                ptr::null_mut(),
                &mut bytes,
            )
        };
        let out = if rc2 == 0 && (kind == REG_SZ || kind == 2) && bytes >= 2 {
            let mut buf = vec![0u16; (bytes as usize + 1) / 2];
            let mut b = (buf.len() * 2) as u32;
            let rc3 = unsafe {
                RegQueryValueExW(
                    hkey,
                    name_ptr,
                    ptr::null_mut(),
                    &mut kind,
                    buf.as_mut_ptr() as *mut u8,
                    &mut b,
                )
            };
            if rc3 == 0 {
                let len = (b as usize / 2).min(buf.len());
                let slice = &buf[..len];
                let trimmed = slice
                    .iter()
                    .position(|&c| c == 0)
                    .map_or(slice, |i| &slice[..i]);
                Some(String::from_utf16_lossy(trimmed))
            } else {
                None
            }
        } else {
            None
        };
        unsafe { RegCloseKey(hkey) };
        out
    }

    fn write_named_sz(subkey: &str, name: Option<&str>, value: &str) -> Result<bool, String> {
        if read_named_sz(subkey, name).as_deref() == Some(value) {
            return Ok(false);
        }
        let key_w = to_wide(subkey);
        let name_w = name.map(to_wide);
        let name_ptr = name_w.as_ref().map_or(ptr::null(), |v| v.as_ptr());
        let val_w = to_wide(value);
        let mut hkey: HKEY = ptr::null_mut();
        let rc = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                key_w.as_ptr(),
                0,
                ptr::null(),
                0,
                KEY_WRITE,
                ptr::null(),
                &mut hkey,
                ptr::null_mut(),
            )
        };
        if rc != 0 {
            return Err(format!(
                "не удалось открыть ключ реестра {subkey} (код {rc})"
            ));
        }
        let rc2 = unsafe {
            RegSetValueExW(
                hkey,
                name_ptr,
                0,
                REG_SZ,
                val_w.as_ptr() as *const u8,
                (val_w.len() * 2) as u32,
            )
        };
        unsafe { RegCloseKey(hkey) };
        if rc2 != 0 {
            return Err(format!(
                "не удалось записать ключ реестра {subkey} (код {rc2})"
            ));
        }
        Ok(true)
    }

    fn find_thumb_dll(exe: &std::path::Path) -> Option<std::path::PathBuf> {
        if let Some(dir) = exe.parent() {
            let direct = dir.join("mysolid3d_thumb.dll");
            if direct.is_file() {
                return Some(direct);
            }
            for anc in dir.ancestors().take(4) {
                let candidate = anc.join("mysolid3d_thumb.dll");
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        None
    }

    /// Регистрирует `.ms3d` в `HKCU\Software\Classes` (иконка, миниатюры и открытие двойным кликом).
    pub fn ensure_registered(force: bool) -> Result<bool, String> {
        const THUMB_CLSID: &str = "{A7C4E910-5B3D-4F82-9C1A-3E6D28F40195}";
        const THUMB_IID: &str = "{E357FCCD-A995-4576-B01F-234630154E96}";

        let exe = std::env::current_exe().map_err(|e| format!("не определён путь к exe: {e}"))?;
        let exe_str = exe.to_string_lossy();
        let icon = format!("{exe_str},0");
        let cmd = format!("\"{exe_str}\" \"%1\"");

        let mut changed = false;
        changed |= write_named_sz(r"Software\Classes\.ms3d", None, "MySolid3D.Part")?;
        changed |= write_named_sz(r"Software\Classes\MySolid3D.Part", None, "Деталь MySolid3D")?;
        changed |= write_named_sz(r"Software\Classes\MySolid3D.Part\DefaultIcon", None, &icon)?;
        changed |= write_named_sz(
            r"Software\Classes\MySolid3D.Part\shell\open\command",
            None,
            &cmd,
        )?;

        if let Some(dll) = find_thumb_dll(&exe) {
            let dll_path = std::path::absolute(&dll).unwrap_or(dll);
            let dll_str = dll_path.to_string_lossy();
            let dll_str = dll_str.strip_prefix(r"\\?\").unwrap_or(&dll_str);
            let clsid_key = format!(r"Software\Classes\CLSID\{THUMB_CLSID}");
            let inproc_key = format!(r"{clsid_key}\InprocServer32");
            changed |= write_named_sz(&clsid_key, None, "MySolid3D Thumbnail Provider")?;
            changed |= write_named_sz(&inproc_key, None, dll_str)?;
            changed |= write_named_sz(&inproc_key, Some("ThreadingModel"), "Both")?;
            changed |= write_named_sz(
                &format!(r"Software\Classes\.ms3d\ShellEx\{THUMB_IID}"),
                None,
                THUMB_CLSID,
            )?;
            changed |= write_named_sz(
                &format!(r"Software\Classes\MySolid3D.Part\ShellEx\{THUMB_IID}"),
                None,
                THUMB_CLSID,
            )?;
            changed |= write_named_sz(
                r"Software\Microsoft\Windows\CurrentVersion\Shell Extensions\Approved",
                Some(THUMB_CLSID),
                "MySolid3D Thumbnail Provider",
            )?;
        }

        if changed || force {
            unsafe {
                SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, ptr::null(), ptr::null());
            }
        }
        Ok(changed)
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    pub fn ensure_registered(_force: bool) -> Result<bool, String> {
        Ok(false)
    }
}

pub use imp::ensure_registered;
