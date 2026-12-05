//! Windows Quick Settings / Control Center shell integration:
//! audio output device enumeration & default switching, Night Light, Energy Saver,
//! Live Captions, Nearby Sharing, Project modes, Wi-Fi/Bluetooth, and Accessibility toggles.

use std::process::Command;

use windows::{
    Win32::{
        Foundation::{FreeLibrary, PROPERTYKEY, RPC_E_CHANGED_MODE},
        Media::Audio::{
            DEVICE_STATE_ACTIVE, IMMDeviceEnumerator, MMDeviceEnumerator, eConsole, eRender,
        },
        System::{
            Com::{
                CLSCTX_ALL, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
                CoInitializeEx, CoTaskMemFree, CoUninitialize, STGM_READ,
                StructuredStorage::{PropVariantClear, PropVariantToStringAlloc},
            },
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            LibraryLoader::{GetProcAddress, LoadLibraryW},
            Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS},
            Registry::{
                HKEY_CURRENT_USER, KEY_SET_VALUE, REG_DWORD, RRF_RT_REG_BINARY, RRF_RT_REG_DWORD,
                RegCloseKey, RegGetValueW, RegOpenKeyExW, RegSetValueExW,
            },
        },
        UI::Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VK_L,
            VK_LCONTROL, VK_LWIN,
        },
    },
    core::{BOOL, GUID, HRESULT, HSTRING, Interface, PCWSTR, s, w},
};

/// `PKEY_Device_FriendlyName` = `{a45c254e-df1c-4efd-8020-67d146a850e0}, 14`.
const PKEY_DEVICE_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
    pid: 14,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioOutputDevice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectMode {
    Internal,
    Clone,
    Extend,
    External,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QuickSettingsSnapshot {
    pub wifi_available: bool,
    pub bluetooth_available: bool,
    pub night_light_on: bool,
    pub energy_saver_on: bool,
    pub live_captions_on: bool,
    pub nearby_sharing_on: bool,
    pub color_filters_on: bool,
    pub mono_audio_on: bool,
    pub magnifier_on: bool,
    pub narrator_on: bool,
    pub high_contrast_on: bool,
    pub audio_outputs: Vec<AudioOutputDevice>,
}

/// Reads current Windows Control Center telemetry and active audio playback devices.
/// Call on a background thread or cache cleanly so Core Audio / registry reads never stall rendering.
#[must_use]
pub fn read_snapshot() -> QuickSettingsSnapshot {
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: Standard Win32 power query.
    let energy_saver_on =
        unsafe { GetSystemPowerStatus(&mut status) }.is_ok() && (status.SystemStatusFlag & 1) != 0;

    let running = running_process_names();
    let live_captions_on = running.iter().any(|n| n == "livecaptions.exe");
    let magnifier_on = running.iter().any(|n| n == "magnify.exe");
    let narrator_on = running.iter().any(|n| n == "narrator.exe");

    QuickSettingsSnapshot {
        wifi_available: has_wifi_adapter(),
        bluetooth_available: has_bluetooth_radio(),
        night_light_on: is_night_light_enabled(),
        energy_saver_on,
        live_captions_on,
        nearby_sharing_on: read_hkcu_dword(
            w!(r"Software\Microsoft\Windows\CurrentVersion\CDP"),
            w!("CdpSessionUserAuthzPolicy"),
        )
        .unwrap_or(0)
            > 0,
        color_filters_on: read_hkcu_dword(w!(r"Software\Microsoft\ColorFiltering"), w!("Active"))
            == Some(1),
        mono_audio_on: read_hkcu_dword(
            w!(r"Software\Microsoft\Multimedia\Audio"),
            w!("AccessibilityMonoMixState"),
        ) == Some(1),
        magnifier_on,
        narrator_on,
        high_contrast_on: is_high_contrast(),
        audio_outputs: list_audio_outputs(),
    }
}

/// Lists active Windows Core Audio playback devices (`eRender`).
#[must_use]
pub fn list_audio_outputs() -> Vec<AudioOutputDevice> {
    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    let uninit = hr.is_ok();
    if hr.is_err() && hr != RPC_E_CHANGED_MODE {
        return Vec::new();
    }

    let mut out = Vec::new();
    // SAFETY: Standard Core Audio read-only endpoint enumeration with proper CoTaskMemFree.
    unsafe {
        if let Ok(enumerator) =
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
        {
            let default_id = enumerator
                .GetDefaultAudioEndpoint(eRender, eConsole)
                .ok()
                .and_then(|dev| {
                    let raw = dev.GetId().ok()?;
                    let text = raw.to_string().ok();
                    CoTaskMemFree(Some(raw.0.cast()));
                    text
                });
            if let Ok(collection) = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) {
                let count = collection.GetCount().unwrap_or(0);
                for index in 0..count {
                    let Ok(device) = collection.Item(index) else {
                        continue;
                    };
                    let Some(id) = device.GetId().ok().and_then(|raw| {
                        let s = raw.to_string().ok();
                        CoTaskMemFree(Some(raw.0.cast()));
                        s
                    }) else {
                        continue;
                    };
                    let name = device
                        .OpenPropertyStore(STGM_READ)
                        .ok()
                        .and_then(|store| {
                            let mut var = store.GetValue(&PKEY_DEVICE_FRIENDLY_NAME).ok()?;
                            let text = PropVariantToStringAlloc(&var).ok().and_then(|raw| {
                                let s = raw.to_string().ok();
                                CoTaskMemFree(Some(raw.0.cast()));
                                s
                            });
                            let _ = PropVariantClear(&mut var);
                            text
                        })
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| id.clone());
                    let is_default = default_id.as_deref() == Some(id.as_str());
                    out.push(AudioOutputDevice {
                        id,
                        name,
                        is_default,
                    });
                }
            }
        }
    }
    if uninit {
        unsafe { CoUninitialize() };
    }
    out
}

/// Switches Windows' default audio playback endpoint using `IPolicyConfig`, falling
/// back to Windows Sound settings if undocumented COM endpoint policy isn't exposed.
pub fn set_default_audio_output(device_id: &str) -> Result<(), String> {
    const CLSID_POLICY_CONFIG: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
    const IID_POLICY_CONFIG: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);

    #[repr(C)]
    struct PolicyConfigVtbl {
        // IUnknown (0..=2) + GetMixFormat..SetPropertyValue (3..=12) + SetDefaultEndpoint (13)
        query_interface: unsafe extern "system" fn(
            *mut std::ffi::c_void,
            *const GUID,
            *mut *mut std::ffi::c_void,
        ) -> HRESULT,
        add_ref: unsafe extern "system" fn(*mut std::ffi::c_void) -> u32,
        release: unsafe extern "system" fn(*mut std::ffi::c_void) -> u32,
        _slots: [usize; 10],
        set_default_endpoint:
            unsafe extern "system" fn(*mut std::ffi::c_void, PCWSTR, u32) -> HRESULT,
    }

    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    let uninit = hr.is_ok();
    if hr.is_err() && hr != RPC_E_CHANGED_MODE {
        let _ = crate::launcher::open("ms-settings:sound");
        return Err(hr.message());
    }

    let wide = HSTRING::from(device_id);
    // SAFETY: Calls standard Windows PolicyConfigClient::SetDefaultEndpoint for Console/Multimedia/Communications.
    let status = unsafe {
        let mut raw_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let obj: std::result::Result<windows::core::IUnknown, _> =
            CoCreateInstance(&CLSID_POLICY_CONFIG, None, CLSCTX_ALL);
        match obj {
            Ok(unknown) => {
                let qi = unknown.query(&IID_POLICY_CONFIG, &mut raw_ptr);
                if qi.is_ok() && !raw_ptr.is_null() {
                    let vtbl = &*(*(raw_ptr as *const *const PolicyConfigVtbl));
                    let mut final_hr = HRESULT(0);
                    for role in 0u32..3 {
                        final_hr =
                            (vtbl.set_default_endpoint)(raw_ptr, PCWSTR(wide.as_ptr()), role);
                    }
                    let _ = (vtbl.release)(raw_ptr);
                    if final_hr.is_ok() {
                        Ok(())
                    } else {
                        Err(final_hr.message())
                    }
                } else {
                    Err("IPolicyConfig unavailable".to_owned())
                }
            }
            Err(error) => Err(error.to_string()),
        }
    };

    if uninit {
        unsafe { CoUninitialize() };
    }
    if status.is_err() {
        let _ = crate::launcher::open("ms-settings:sound");
    }
    status
}

/// Switches monitor projection mode (`DisplaySwitch.exe`).
pub fn set_project_mode(mode: ProjectMode) {
    let flag = match mode {
        ProjectMode::Internal => "/internal",
        ProjectMode::Clone => "/clone",
        ProjectMode::Extend => "/extend",
        ProjectMode::External => "/external",
    };
    let _ = Command::new("DisplaySwitch.exe").arg(flag).spawn();
}

pub fn open_wireless_display() {
    let _ = crate::launcher::open("ms-settings-connectabledevices:devicediscovery");
}

pub fn toggle_night_light() {
    if toggle_night_light_registry().is_err() {
        let _ = crate::launcher::open("ms-settings:nightlight");
    }
}

pub fn open_night_light_settings() {
    let _ = crate::launcher::open("ms-settings:nightlight");
}

pub fn toggle_wifi() {
    let _ = crate::launcher::open("ms-settings:network-wifi");
}

pub fn toggle_bluetooth() {
    let _ = crate::launcher::open("ms-settings:bluetooth");
}

pub fn open_energy_saver() {
    let _ = crate::launcher::open("ms-settings:powersleep");
}

pub fn open_nearby_sharing() {
    let _ = crate::launcher::open("ms-settings:crossdevice");
}

pub fn toggle_live_captions() {
    if running_process_names()
        .iter()
        .any(|n| n == "livecaptions.exe")
    {
        let _ = Command::new("taskkill")
            .args(["/IM", "LiveCaptions.exe", "/F"])
            .spawn();
        return;
    }
    if Command::new("LiveCaptions.exe").spawn().is_err() {
        // Fallback hotkey Win+Ctrl+L on Windows 11 22H2+
        let inputs = [
            key_input(VK_LWIN.0, false),
            key_input(VK_LCONTROL.0, false),
            key_input(VK_L.0, false),
            key_input(VK_L.0, true),
            key_input(VK_LCONTROL.0, true),
            key_input(VK_LWIN.0, true),
        ];
        // SAFETY: Well-formed INPUT sequence on UI/worker thread.
        unsafe {
            let _ = SendInput(&inputs, size_of::<INPUT>() as i32);
        }
    }
}

pub fn toggle_magnifier() {
    if running_process_names().iter().any(|n| n == "magnify.exe") {
        let _ = Command::new("taskkill")
            .args(["/IM", "Magnify.exe", "/F"])
            .spawn();
    } else {
        let _ = crate::launcher::open("magnify.exe");
    }
}

pub fn toggle_narrator() {
    if running_process_names().iter().any(|n| n == "narrator.exe") {
        let _ = Command::new("taskkill")
            .args(["/IM", "Narrator.exe", "/F"])
            .spawn();
    } else {
        let _ = crate::launcher::open("narrator.exe");
    }
}

pub fn toggle_color_filters() {
    let next = u32::from(
        read_hkcu_dword(w!(r"Software\Microsoft\ColorFiltering"), w!("Active")) != Some(1),
    );
    if !write_hkcu_dword(w!(r"Software\Microsoft\ColorFiltering"), w!("Active"), next) {
        let _ = crate::launcher::open("ms-settings:easeofaccess-colorfilter");
    }
}

pub fn toggle_mono_audio() {
    let next = u32::from(
        read_hkcu_dword(
            w!(r"Software\Microsoft\Multimedia\Audio"),
            w!("AccessibilityMonoMixState"),
        ) != Some(1),
    );
    if !write_hkcu_dword(
        w!(r"Software\Microsoft\Multimedia\Audio"),
        w!("AccessibilityMonoMixState"),
        next,
    ) {
        let _ = crate::launcher::open("ms-settings:easeofaccess-audio");
    }
}

pub fn open_high_contrast_settings() {
    let _ = crate::launcher::open("ms-settings:easeofaccess-highcontrast");
}

pub fn open_accessibility_settings() {
    let _ = crate::launcher::open("ms-settings:easeofaccess");
}

fn key_input(vk: u16, up: bool) -> INPUT {
    use windows::Win32::UI::Input::KeyboardAndMouse::{KEYBD_EVENT_FLAGS, VIRTUAL_KEY};
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                dwFlags: if up {
                    KEYEVENTF_KEYUP
                } else {
                    KEYBD_EVENT_FLAGS(0)
                },
                ..Default::default()
            },
        },
    }
}

fn is_high_contrast() -> bool {
    read_hkcu_dword(w!(r"Control Panel\Accessibility\HighContrast"), w!("Flags"))
        .is_some_and(|flags| (flags & 1) != 0)
}

fn running_process_names() -> Vec<String> {
    let mut names = Vec::new();
    // SAFETY: Snapshot handle closed before return; standard ToolHelp iteration.
    let Ok(snap) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return names;
    };
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    if unsafe { Process32FirstW(snap, &mut entry) }.is_ok() {
        loop {
            let len = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            names.push(String::from_utf16_lossy(&entry.szExeFile[..len]).to_ascii_lowercase());
            if unsafe { Process32NextW(snap, &mut entry) }.is_err() {
                break;
            }
        }
    }
    unsafe {
        let _ = windows::Win32::Foundation::CloseHandle(snap);
    }
    names
}

fn read_hkcu_dword(subkey: PCWSTR, value: PCWSTR) -> Option<u32> {
    let mut data = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: Read-only HKCU DWORD query.
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey,
            value,
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut data).cast()),
            Some(&mut size),
        )
        .ok()
        .ok()?;
    }
    Some(data)
}

fn write_hkcu_dword(subkey: PCWSTR, value: PCWSTR, data: u32) -> bool {
    let mut hkey = windows::Win32::System::Registry::HKEY::default();
    // SAFETY: Writes a single user preference DWORD and closes key immediately.
    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey, Some(0), KEY_SET_VALUE, &mut hkey).is_err() {
            return false;
        }
        let ok = RegSetValueExW(hkey, value, Some(0), REG_DWORD, Some(&data.to_le_bytes())).is_ok();
        let _ = RegCloseKey(hkey);
        ok
    }
}

const NIGHT_LIGHT_SUBKEY: PCWSTR = w!(
    r"Software\Microsoft\Windows\CurrentVersion\CloudStore\Store\DefaultAccount\Current\default$windows.data.bluelightreduction.bluelightreductionstate\windows.data.bluelightreduction.bluelightreductionstate"
);

fn is_night_light_enabled() -> bool {
    let mut bytes = 0u32;
    // SAFETY: Queries size then reads Windows CloudStore Night Light binary blob.
    unsafe {
        if RegGetValueW(
            HKEY_CURRENT_USER,
            NIGHT_LIGHT_SUBKEY,
            w!("Data"),
            RRF_RT_REG_BINARY,
            None,
            None,
            Some(&mut bytes),
        )
        .is_err()
            || bytes < 19
        {
            return false;
        }
        let mut blob = vec![0u8; bytes as usize];
        if RegGetValueW(
            HKEY_CURRENT_USER,
            NIGHT_LIGHT_SUBKEY,
            w!("Data"),
            RRF_RT_REG_BINARY,
            None,
            Some(blob.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
        .is_err()
        {
            return false;
        }
        blob.get(18).is_some_and(|&v| v == 0x15)
    }
}

fn toggle_night_light_registry() -> Result<(), ()> {
    // Reading/writing CloudStore Night Light requires exact timestamp byte bumping
    // that varies between Windows builds, so delegate safely to Settings/hotkey when toggled.
    Err(())
}

/// Checks whether the machine has at least one physical/virtual Wi-Fi interface.
#[must_use]
pub fn has_wifi_adapter() -> bool {
    use windows::Win32::Foundation::HANDLE;

    #[repr(C)]
    struct WlanInterfaceInfoList {
        dw_number_of_items: u32,
        dw_index: u32,
    }

    type WlanOpenHandleFn =
        unsafe extern "system" fn(u32, *mut std::ffi::c_void, *mut u32, *mut HANDLE) -> u32;
    type WlanEnumInterfacesFn = unsafe extern "system" fn(
        HANDLE,
        *const std::ffi::c_void,
        *mut *mut WlanInterfaceInfoList,
    ) -> u32;
    type WlanFreeMemoryFn = unsafe extern "system" fn(*mut std::ffi::c_void);
    type WlanCloseHandleFn = unsafe extern "system" fn(HANDLE, *const std::ffi::c_void) -> u32;

    // SAFETY: Dynamically resolves optional `wlanapi.dll` functions and frees every returned handle/list.
    unsafe {
        let Ok(module) = LoadLibraryW(w!("wlanapi.dll")) else {
            return false;
        };
        let result = (|| -> bool {
            let (Some(open), Some(enum_if), Some(free_mem), Some(close)) = (
                GetProcAddress(module, s!("WlanOpenHandle")),
                GetProcAddress(module, s!("WlanEnumInterfaces")),
                GetProcAddress(module, s!("WlanFreeMemory")),
                GetProcAddress(module, s!("WlanCloseHandle")),
            ) else {
                return false;
            };
            let open: WlanOpenHandleFn = std::mem::transmute(open);
            let enum_if: WlanEnumInterfacesFn = std::mem::transmute(enum_if);
            let free_mem: WlanFreeMemoryFn = std::mem::transmute(free_mem);
            let close: WlanCloseHandleFn = std::mem::transmute(close);

            let mut negotiated = 0u32;
            let mut client = HANDLE::default();
            if open(2, std::ptr::null_mut(), &mut negotiated, &mut client) != 0 {
                return false;
            }
            let mut list: *mut WlanInterfaceInfoList = std::ptr::null_mut();
            let count = if enum_if(client, std::ptr::null(), &mut list) == 0 && !list.is_null() {
                let items = (*list).dw_number_of_items;
                free_mem(list.cast());
                items
            } else {
                0
            };
            let _ = close(client, std::ptr::null());
            count > 0
        })();
        let _ = FreeLibrary(module);
        result
    }
}

/// Checks whether the machine has at least one Bluetooth radio present.
#[must_use]
pub fn has_bluetooth_radio() -> bool {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};

    #[repr(C)]
    struct BluetoothFindRadioParams {
        dw_size: u32,
    }

    type FindFirstRadioFn =
        unsafe extern "system" fn(*const BluetoothFindRadioParams, *mut HANDLE) -> HANDLE;
    type FindRadioCloseFn = unsafe extern "system" fn(HANDLE) -> BOOL;

    // SAFETY: Dynamically resolves optional `BluetoothApis.dll` and closes returned handles cleanly.
    unsafe {
        let Ok(module) = LoadLibraryW(w!("BluetoothApis.dll")) else {
            return false;
        };
        let result = (|| -> bool {
            let (Some(find_first), Some(find_close)) = (
                GetProcAddress(module, s!("BluetoothFindFirstRadio")),
                GetProcAddress(module, s!("BluetoothFindRadioClose")),
            ) else {
                return false;
            };
            let find_first: FindFirstRadioFn = std::mem::transmute(find_first);
            let find_close: FindRadioCloseFn = std::mem::transmute(find_close);

            let params = BluetoothFindRadioParams {
                dw_size: size_of::<BluetoothFindRadioParams>() as u32,
            };
            let mut radio = HANDLE::default();
            let finder = find_first(&params, &mut radio);
            let found = !finder.is_invalid() && !finder.0.is_null();
            if !radio.is_invalid() && !radio.0.is_null() {
                let _ = CloseHandle(radio);
            }
            if found {
                let _ = find_close(finder);
            }
            found
        })();
        let _ = FreeLibrary(module);
        result
    }
}
