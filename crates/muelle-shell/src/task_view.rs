//! Windows Virtual Desktop enumeration and Task View (`Win+Tab`) actions.

use windows::{
    Win32::{
        Foundation::{HWND, RPC_E_CHANGED_MODE},
        System::{
            Com::{
                CLSCTX_ALL, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
                CoInitializeEx, CoUninitialize,
            },
            Registry::{HKEY_CURRENT_USER, RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegGetValueW},
        },
        UI::{
            Input::KeyboardAndMouse::{
                GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
                KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, MapVirtualKeyW, SendInput,
                VIRTUAL_KEY, VK_D, VK_F4, VK_LCONTROL, VK_LEFT, VK_LWIN, VK_RIGHT, VK_RWIN,
            },
            Shell::{IVirtualDesktopManager, VirtualDesktopManager},
        },
    },
    core::{GUID, PCWSTR, w},
};

const VIRTUAL_DESKTOPS_KEY: PCWSTR =
    w!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\VirtualDesktops");

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VirtualDesktopInfo {
    pub guid: String,
    pub index: usize,
    pub name: String,
    pub is_current: bool,
}

/// Formats a Windows 16-byte binary GUID (`Data1` LE, `Data2` LE, `Data3` LE, `Data4` BE)
/// into uppercase brace-wrapped Registry subkey format `{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}`.
#[must_use]
pub fn format_guid(bytes: &[u8]) -> Option<String> {
    if bytes.len() != 16 {
        return None;
    }
    let d1 = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let d2 = u16::from_le_bytes([bytes[4], bytes[5]]);
    let d3 = u16::from_le_bytes([bytes[6], bytes[7]]);
    Some(format!(
        "{{{d1:08X}-{d2:04X}-{d3:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    ))
}

/// Parses raw Windows `VirtualDesktopIDs` + `CurrentVirtualDesktop` registry blobs.
#[must_use]
pub fn parse_virtual_desktops(
    ids_blob: &[u8],
    current_blob: Option<&[u8]>,
    fallback_prefix: &str,
    mut read_name: impl FnMut(&str) -> Option<String>,
) -> Vec<VirtualDesktopInfo> {
    let current = current_blob.and_then(format_guid);
    let mut desktops = Vec::new();
    for (index, chunk) in ids_blob.as_chunks::<16>().0.iter().enumerate() {
        let Some(guid) = format_guid(chunk) else {
            continue;
        };
        let is_current =
            current.as_deref() == Some(guid.as_str()) || (current.is_none() && index == 0);
        let name = read_name(&guid)
            .map(|n| n.trim().to_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| format!("{fallback_prefix} {}", index + 1));
        desktops.push(VirtualDesktopInfo {
            guid,
            index,
            name,
            is_current,
        });
    }
    if desktops.is_empty() {
        desktops.push(VirtualDesktopInfo {
            guid: String::new(),
            index: 0,
            name: format!("{fallback_prefix} 1"),
            is_current: true,
        });
    }
    desktops
}

/// Lists Windows Virtual Desktops from Explorer's Registry state.
#[must_use]
pub fn list_virtual_desktops(fallback_prefix: &str) -> Vec<VirtualDesktopInfo> {
    let ids = read_hkcu_binary(VIRTUAL_DESKTOPS_KEY, w!("VirtualDesktopIDs"));
    let current = read_hkcu_binary(VIRTUAL_DESKTOPS_KEY, w!("CurrentVirtualDesktop"));
    parse_virtual_desktops(
        ids.as_deref().unwrap_or(&[]),
        current.as_deref(),
        fallback_prefix,
        |guid| {
            let subkey = format!(
                r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\VirtualDesktops\Desktops\{guid}"
            );
            read_hkcu_string_owned(&subkey, "Name")
        },
    )
}

/// Parses an uppercase/lowercase brace-wrapped or bare GUID string `{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}`
/// into a Windows `GUID` for COM calls such as `IVirtualDesktopManager`.
#[must_use]
pub fn parse_guid(value: &str) -> Option<GUID> {
    let trimmed = value.trim();
    let inner = trimmed
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        .unwrap_or(trimmed);
    let parts: Vec<&str> = inner.split('-').collect();
    if parts.len() != 5 {
        return None;
    }
    if parts[0].len() != 8
        || parts[1].len() != 4
        || parts[2].len() != 4
        || parts[3].len() != 4
        || parts[4].len() != 12
    {
        return None;
    }
    let data1 = u32::from_str_radix(parts[0], 16).ok()?;
    let data2 = u16::from_str_radix(parts[1], 16).ok()?;
    let data3 = u16::from_str_radix(parts[2], 16).ok()?;
    let hi = u16::from_str_radix(parts[3], 16).ok()?.to_be_bytes();
    let tail = u64::from_str_radix(parts[4], 16).ok()?.to_be_bytes();
    let data4 = [
        hi[0], hi[1], tail[2], tail[3], tail[4], tail[5], tail[6], tail[7],
    ];
    Some(GUID {
        data1,
        data2,
        data3,
        data4,
    })
}

fn format_windows_guid(g: &GUID) -> String {
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7],
    )
}

/// Returns the Virtual Desktop `{GUID}` owning `hwnd` via COM `IVirtualDesktopManager`.
#[must_use]
pub fn window_desktop_guid(hwnd: isize) -> Option<String> {
    let mut found = None;
    with_sta(|| {
        // SAFETY: Official COM VirtualDesktopManager query on STA thread.
        let mgr: Result<IVirtualDesktopManager, _> =
            unsafe { CoCreateInstance(&VirtualDesktopManager, None, CLSCTX_ALL) };
        if let Ok(mgr) = mgr
            && let Ok(guid) = unsafe { mgr.GetWindowDesktopId(HWND(hwnd as *mut _)) }
            && guid != GUID::zeroed()
        {
            found = Some(format_windows_guid(&guid));
        }
    });
    found
}

/// Moves a window `hwnd` onto the Virtual Desktop identified by `desktop_guid`.
pub fn move_window_to_desktop(hwnd: isize, desktop_guid: &str) -> Result<(), String> {
    let guid = parse_guid(desktop_guid).ok_or_else(|| "GUID inválido".to_owned())?;
    let mut outcome: Result<(), String> = Err("COM unavailable".to_owned());
    with_sta(|| {
        // SAFETY: Official COM `IVirtualDesktopManager::MoveWindowToDesktop`.
        outcome = (|| -> Result<(), String> {
            unsafe {
                let mgr: IVirtualDesktopManager =
                    CoCreateInstance(&VirtualDesktopManager, None, CLSCTX_ALL)
                        .map_err(|e| e.to_string())?;
                mgr.MoveWindowToDesktop(HWND(hwnd as *mut _), &guid)
                    .map_err(|e| e.to_string())
            }
        })();
    });
    outcome
}

/// Switches from `current_index` to `target_index` using Windows' built-in
/// `Ctrl+Win+Left` / `Ctrl+Win+Right` transitions reliably across Windows 10 & 11.
pub fn switch_virtual_desktop(current_index: usize, target_index: usize) {
    if current_index == target_index {
        return;
    }
    let (vk, steps) = if target_index > current_index {
        (VK_RIGHT.0, target_index - current_index)
    } else {
        (VK_LEFT.0, current_index - target_index)
    };
    send_win_ctrl_combo(vk, steps.min(16));
}

/// Creates and switches to a new Windows Virtual Desktop (`Ctrl+Win+D`).
pub fn create_virtual_desktop() {
    send_win_ctrl_combo(VK_D.0, 1);
}

/// Closes the current Windows Virtual Desktop (`Ctrl+Win+F4`).
pub fn close_current_virtual_desktop() {
    send_win_ctrl_combo(VK_F4.0, 1);
}

/// Ensures COM apartment initialization when needed around shell actions.
pub fn with_sta(action: impl FnOnce()) {
    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    let uninit = hr.is_ok();
    if hr.is_ok() || hr == RPC_E_CHANGED_MODE {
        action();
    }
    if uninit {
        unsafe { CoUninitialize() };
    }
}

fn is_extended_vk(vk: u16) -> bool {
    vk == VK_LWIN.0 || vk == VK_RWIN.0 || vk == VK_LEFT.0 || vk == VK_RIGHT.0
}

fn send_win_ctrl_combo(vk: u16, repeats: usize) {
    // Run on a tiny background thread so TaskView focus/dismiss settles before Explorer
    // processes `Ctrl+Win+Left/Right` with extended scan flags and clean inter-key delays.
    let _ = std::thread::Builder::new()
        .name("muelle-vdesktop-switch".into())
        .spawn(move || {
            // If user just tapped/held Win+Tab, wait briefly for Win key release before injecting.
            for _ in 0..12 {
                let win_held = unsafe {
                    GetAsyncKeyState(i32::from(VK_LWIN.0)) < 0
                        || GetAsyncKeyState(i32::from(VK_RWIN.0)) < 0
                };
                if !win_held {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(12));
            }
            let mut release = Vec::new();
            unsafe {
                if GetAsyncKeyState(i32::from(VK_LWIN.0)) < 0 {
                    release.push(key_input(VK_LWIN.0, true));
                }
                if GetAsyncKeyState(i32::from(VK_RWIN.0)) < 0 {
                    release.push(key_input(VK_RWIN.0, true));
                }
                if !release.is_empty() {
                    let _ = SendInput(&release, size_of::<INPUT>() as i32);
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }
            for step in 0..repeats {
                let down = [
                    key_input(VK_LCONTROL.0, false),
                    key_input(VK_LWIN.0, false),
                    key_input(vk, false),
                ];
                let up = [
                    key_input(vk, true),
                    key_input(VK_LWIN.0, true),
                    key_input(VK_LCONTROL.0, true),
                ];
                // SAFETY: Valid INPUT arrays sent with explicit inter-key timing.
                unsafe {
                    let _ = SendInput(&down, size_of::<INPUT>() as i32);
                }
                std::thread::sleep(std::time::Duration::from_millis(22));
                unsafe {
                    let _ = SendInput(&up, size_of::<INPUT>() as i32);
                }
                if step + 1 < repeats {
                    std::thread::sleep(std::time::Duration::from_millis(38));
                }
            }
        });
}

fn key_input(vk: u16, up: bool) -> INPUT {
    // SAFETY: Pure virtual-key to hardware scan-code translation.
    let scan = unsafe { MapVirtualKeyW(u32::from(vk), MAPVK_VK_TO_VSC) } as u16;
    let mut flags = if up {
        KEYEVENTF_KEYUP
    } else {
        KEYBD_EVENT_FLAGS(0)
    };
    if is_extended_vk(vk) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: scan,
                dwFlags: flags,
                ..Default::default()
            },
        },
    }
}

fn read_hkcu_binary(subkey: PCWSTR, value: PCWSTR) -> Option<Vec<u8>> {
    let mut len = 0u32;
    // SAFETY: Read-only HKCU REG_BINARY size query then read.
    unsafe {
        if RegGetValueW(
            HKEY_CURRENT_USER,
            subkey,
            value,
            RRF_RT_REG_BINARY,
            None,
            None,
            Some(&mut len),
        )
        .is_err()
            || len == 0
        {
            return None;
        }
        let mut buf = vec![0u8; len as usize];
        if RegGetValueW(
            HKEY_CURRENT_USER,
            subkey,
            value,
            RRF_RT_REG_BINARY,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut len),
        )
        .is_err()
        {
            return None;
        }
        buf.truncate(len as usize);
        Some(buf)
    }
}

fn read_hkcu_string_owned(subkey: &str, value: &str) -> Option<String> {
    let wide_key: Vec<u16> = subkey.encode_utf16().chain(Some(0)).collect();
    let wide_val: Vec<u16> = value.encode_utf16().chain(Some(0)).collect();
    let mut bytes = 0u32;
    // SAFETY: Read-only HKCU REG_SZ size query then UTF-16 read.
    unsafe {
        if RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(wide_key.as_ptr()),
            PCWSTR(wide_val.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut bytes),
        )
        .is_err()
            || bytes < 2
        {
            return None;
        }
        let mut buf = vec![0u16; (bytes as usize) / 2];
        if RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(wide_key.as_ptr()),
            PCWSTR(wide_val.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
        .is_err()
        {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_desktops_registry_parser_resolves_names_and_current() {
        let g1 = [
            0x78, 0x56, 0x34, 0x12, 0xBC, 0x9A, 0xF0, 0xDE, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66,
            0x77, 0x88,
        ];
        let g2 = [
            0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF,
            0x00, 0x11,
        ];
        let mut blob = Vec::new();
        blob.extend_from_slice(&g1);
        blob.extend_from_slice(&g2);

        let parsed = parse_virtual_desktops(&blob, Some(&g2), "Desktop", |guid| {
            (guid == "{12345678-9ABC-DEF0-1122-334455667788}").then(|| "Work".to_owned())
        });
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].guid, "{12345678-9ABC-DEF0-1122-334455667788}");
        assert_eq!(parsed[0].name, "Work");
        assert!(!parsed[0].is_current);
        assert_eq!(parsed[1].name, "Desktop 2");
        assert!(parsed[1].is_current);
    }

    #[test]
    fn parse_guid_round_trips_formatted_guid() {
        let raw = "{12345678-9ABC-DEF0-1122-334455667788}";
        let Some(parsed) = parse_guid(raw) else {
            panic!("valid GUID should parse");
        };
        assert_eq!(format_windows_guid(&parsed), raw);
        assert_eq!(parse_guid("bad-guid"), None);
    }
}
