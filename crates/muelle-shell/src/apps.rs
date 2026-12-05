//! Installed applications catalog (`shell:AppsFolder`), categorization, user
//! profile display name, and system power actions for Muelle's Start menu.

use std::{collections::HashSet, env, os::windows::process::CommandExt, process::Command};

use windows::{
    Win32::{
        Foundation::RPC_E_CHANGED_MODE,
        System::{
            Com::{
                COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoTaskMemFree,
                CoUninitialize,
            },
            Power::SetSuspendState,
            Shutdown::LockWorkStation,
        },
        UI::Shell::{
            BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, KF_FLAG_DEFAULT,
            SHCreateItemInKnownFolder, SHGetKnownFolderItem, SIGDN_DESKTOPABSOLUTEPARSING,
            SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING,
        },
    },
    core::{HSTRING, PWSTR},
};

use crate::icons::{self, IconImage};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Broad Start-menu grouping aligned with the redesigned launcher view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AppCategory {
    Productivity,
    Developer,
    Creativity,
    Utilities,
    Other,
}

/// One launchable application discovered under `shell:AppsFolder`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppEntry {
    pub id: String,
    pub name: String,
    pub category: AppCategory,
}

/// Power commands offered by the Start menu footer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerAction {
    Lock,
    Sleep,
    Restart,
    Shutdown,
}

/// Classifies an installed app deterministically by ID and display name.
#[must_use]
pub fn categorize_app(id: &str, name: &str) -> AppCategory {
    let hay = format!("{} {}", id.to_ascii_lowercase(), name.to_ascii_lowercase());
    let has_any = |needles: &[&str]| needles.iter().any(|needle| hay.contains(needle));

    if has_any(&[
        "visual studio",
        "vscode",
        "code.exe",
        "intellij",
        "pycharm",
        "clion",
        "rustrover",
        "webstorm",
        "android studio",
        "windowsterminal",
        "windows terminal",
        "powershell",
        "pwsh",
        "cmd.exe",
        "command prompt",
        "git",
        "github",
        "docker",
        "postman",
        "cursor",
        "antigravity",
        "neovim",
        "sublime",
    ]) {
        return AppCategory::Developer;
    }

    if has_any(&[
        "spotify",
        "apple music",
        "applemusic",
        "youtube music",
        "youtubemusic",
        "vlc",
        "photoshop",
        "premiere",
        "illustrator",
        "after effects",
        "audition",
        "canva",
        "gimp",
        "blender",
        "capcut",
        "paint",
        "photos",
        "obs",
        "cider",
        "tidal",
        "deezer",
        "clipchamp",
        "camera",
        "sound recorder",
        "media player",
    ]) {
        return AppCategory::Creativity;
    }

    if has_any(&[
        "chrome",
        "msedge",
        "edge",
        "firefox",
        "brave",
        "opera",
        "vivaldi",
        "arc",
        "discord",
        "whatsapp",
        "telegram",
        "unigram",
        "slack",
        "teams",
        "zoom",
        "outlook",
        "mail",
        "calendar",
        "onenote",
        "notion",
        "obsidian",
        "word",
        "excel",
        "powerpoint",
        "office",
        "libreoffice",
        "explorer",
        "notepad++",
    ]) {
        return AppCategory::Productivity;
    }

    if has_any(&[
        "settings",
        "calculator",
        "calc.exe",
        "notepad",
        "taskmgr",
        "task manager",
        "control panel",
        "snipping",
        "screen sketch",
        "magnifier",
        "narrator",
        "osk.exe",
        "regedit",
        "device manager",
        "disk cleanup",
        "resource monitor",
        "muelle settings",
        "muelle",
    ]) {
        return AppCategory::Utilities;
    }

    AppCategory::Other
}

/// Filters `apps` by case-insensitive prefix and substring match against `query`.
#[must_use]
pub fn filter_apps<'a>(apps: &'a [AppEntry], query: &str) -> Vec<&'a AppEntry> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return apps.iter().collect();
    }
    let mut prefix = Vec::new();
    let mut contains = Vec::new();
    for app in apps {
        let name = app.name.to_lowercase();
        if name.starts_with(&q) {
            prefix.push(app);
        } else if name.contains(&q) || app.id.to_lowercase().contains(&q) {
            contains.push(app);
        }
    }
    prefix.sort_by_key(|a| a.name.to_lowercase());
    contains.sort_by_key(|a| a.name.to_lowercase());
    prefix.extend(contains);
    prefix
}

/// Returns the signed-in Windows account name (or `User` fallback).
#[must_use]
pub fn current_user_name() -> String {
    env::var("USERNAME")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "User".to_owned())
}

/// Executes a Windows Lock, Sleep, Restart, or Shut down action.
pub fn execute_power_action(action: PowerAction) {
    match action {
        PowerAction::Lock => {
            // SAFETY: Parameterless Win32 session lock call.
            unsafe {
                let _ = LockWorkStation();
            }
        }
        PowerAction::Sleep => {
            // SAFETY: Requests system suspend without forcing wake or hibernate.
            unsafe {
                let _ = SetSuspendState(false, false, false);
            }
        }
        PowerAction::Restart => {
            let _ = Command::new("shutdown.exe")
                .args(["/r", "/t", "0"])
                .creation_flags(CREATE_NO_WINDOW)
                .spawn();
        }
        PowerAction::Shutdown => {
            let _ = Command::new("shutdown.exe")
                .args(["/s", "/t", "0"])
                .creation_flags(CREATE_NO_WINDOW)
                .spawn();
        }
    }
}

/// Enumerates installed launchable applications from `shell:AppsFolder` off the UI thread.
#[must_use]
pub fn enumerate_installed_apps() -> Vec<AppEntry> {
    let mut entries = Vec::new();
    let mut seen_names = HashSet::new();
    // SAFETY: Balanced COM initialization for enumeration on this thread.
    let com_hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    let uninit = com_hr.is_ok();
    if com_hr.is_err() && com_hr != RPC_E_CHANGED_MODE {
        return entries;
    }
    // SAFETY: Queries the virtual Apps folder and steps an IEnumShellItems cursor.
    let items_result: windows::core::Result<IEnumShellItems> = unsafe {
        SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)
            .and_then(|folder: IShellItem| folder.BindToHandler(None, &BHID_EnumItems))
    };
    if let Ok(enumerator) = items_result {
        let mut batch = [const { None::<IShellItem> }; 32];
        loop {
            let mut fetched = 0u32;
            // SAFETY: Valid output array matching `batch.len()`.
            let hr = unsafe { enumerator.Next(&mut batch, Some(&mut fetched)) };
            if fetched == 0 {
                break;
            }
            for item in batch.iter_mut().take(fetched as usize) {
                let Some(shell_item) = item.take() else {
                    continue;
                };
                if let Some((name, id)) = read_shell_app(&shell_item) {
                    let key = name.to_lowercase();
                    if seen_names.insert(key) {
                        let category = categorize_app(&id, &name);
                        entries.push(AppEntry { id, name, category });
                    }
                }
            }
            if hr.is_err() || (fetched as usize) < batch.len() {
                break;
            }
        }
    }
    if uninit {
        // SAFETY: Matches successful CoInitializeEx on this thread.
        unsafe { CoUninitialize() };
    }
    entries.sort_by_key(|a| a.name.to_lowercase());
    entries
}

/// Reads an already-cached icon image for `id` on disk (< 1 ms), or `None` if not yet cached.
#[must_use]
pub fn cached_app_icon(id: &str, size: u32) -> Option<IconImage> {
    crate::icon_cache::IconCache::default().get_cached(id, size)
}

/// Resolves an icon image for an `AppEntry.id` via disk cache and Windows Shell on an initialized STA thread.
#[must_use]
pub fn load_app_icon_cached(id: &str, size: u32) -> Option<IconImage> {
    if let Ok(visual) = crate::icon_cache::IconCache::default().get(id, size) {
        return Some(visual.icon);
    }
    load_app_icon(id, size)
}

/// Resolves an icon image for an `AppEntry.id` on a background thread.
#[must_use]
pub fn load_app_icon(id: &str, size: u32) -> Option<IconImage> {
    if let Ok(icon) = icons::load_icon(id, size) {
        return Some(icon);
    }
    let clean = id
        .strip_prefix("shell:AppsFolder\\")
        .or_else(|| id.strip_prefix("shell:appsfolder\\"))
        .unwrap_or(id);
    let com_hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    let uninit = com_hr.is_ok();
    let icon = if com_hr.is_ok() || com_hr == RPC_E_CHANGED_MODE {
        // SAFETY: Resolves child item inside AppsFolder for icon extraction.
        let item = unsafe {
            SHCreateItemInKnownFolder::<_, IShellItem>(
                &FOLDERID_AppsFolder,
                KF_FLAG_DEFAULT,
                &HSTRING::from(clean),
            )
        }
        .ok();
        item.and_then(|item| icons::item_icon(&item, size))
    } else {
        None
    };
    if uninit {
        // SAFETY: Matches successful CoInitializeEx on this thread.
        unsafe { CoUninitialize() };
    }
    icon
}

fn read_shell_app(item: &IShellItem) -> Option<(String, String)> {
    let name = display_name(item, SIGDN_NORMALDISPLAY)?;
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.starts_with("ms-resource:") || trimmed.starts_with("@{") {
        return None;
    }
    let parsing = display_name(item, SIGDN_DESKTOPABSOLUTEPARSING).or_else(|| {
        display_name(item, SIGDN_PARENTRELATIVEPARSING)
            .map(|rel| format!("shell:AppsFolder\\{rel}"))
    })?;
    let launch_id = if parsing.contains('\\') || parsing.contains(':') {
        parsing
    } else {
        format!("shell:AppsFolder\\{parsing}")
    };
    Some((trimmed.to_owned(), launch_id))
}

/// Opens Windows Installed Apps settings (or direct uninstaller when matched cleanly)
/// so the user can uninstall `id` safely with native Windows confirmation.
pub fn uninstall_app(id: &str) -> Result<(), String> {
    if let Some(uninstall_cmd) = lookup_uninstall_command(id) {
        return crate::launcher::open(&uninstall_cmd).map_err(|e| e.to_string());
    }
    crate::launcher::open("ms-settings:appsfeatures").map_err(|e| e.to_string())
}

fn lookup_uninstall_command(id: &str) -> Option<String> {
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_SZ, RegCloseKey,
        RegEnumKeyExW, RegGetValueW, RegOpenKeyExW,
    };

    let exe_name = std::path::Path::new(id)
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_ascii_lowercase)
        .filter(|s| s.ends_with(".exe"));
    let exe_name = exe_name?;
    let needle = exe_name.trim_end_matches(".exe");
    let roots: [(HKEY, windows::core::PCWSTR); 2] = [
        (
            HKEY_CURRENT_USER,
            windows::core::w!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall"),
        ),
        (
            HKEY_LOCAL_MACHINE,
            windows::core::w!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall"),
        ),
    ];

    for (root, subkey) in roots {
        let mut parent = HKEY::default();
        // SAFETY: Read-only registry enumeration; key handles always closed.
        if unsafe { RegOpenKeyExW(root, subkey, Some(0), KEY_READ, &mut parent) }.is_err() {
            continue;
        }
        let mut idx = 0u32;
        loop {
            let mut name_buf = [0u16; 260];
            let mut len = name_buf.len() as u32;
            let hr = unsafe {
                RegEnumKeyExW(
                    parent,
                    idx,
                    Some(windows::core::PWSTR(name_buf.as_mut_ptr())),
                    &mut len,
                    None,
                    None,
                    None,
                    None,
                )
            };
            if hr.is_err() {
                break;
            }
            idx += 1;
            let entry_name = String::from_utf16_lossy(&name_buf[..len as usize]);
            let mut child = HKEY::default();
            if unsafe {
                RegOpenKeyExW(
                    parent,
                    &HSTRING::from(entry_name.as_str()),
                    Some(0),
                    KEY_READ,
                    &mut child,
                )
            }
            .is_err()
            {
                continue;
            }
            let read_sz = |val: windows::core::PCWSTR| -> Option<String> {
                let mut bytes = 0u32;
                unsafe {
                    RegGetValueW(
                        child,
                        None,
                        val,
                        RRF_RT_REG_SZ,
                        None,
                        None,
                        Some(&mut bytes),
                    )
                    .ok()
                    .ok()?;
                }
                if bytes < 2 {
                    return None;
                }
                let mut buf = vec![0u16; (bytes as usize) / 2 + 1];
                unsafe {
                    RegGetValueW(
                        child,
                        None,
                        val,
                        RRF_RT_REG_SZ,
                        None,
                        Some(buf.as_mut_ptr().cast()),
                        Some(&mut bytes),
                    )
                    .ok()
                    .ok()?;
                }
                let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                Some(String::from_utf16_lossy(&buf[..n]))
            };
            let display_icon = read_sz(windows::core::w!("DisplayIcon"))
                .unwrap_or_default()
                .to_ascii_lowercase();
            let display_name = read_sz(windows::core::w!("DisplayName"))
                .unwrap_or_default()
                .to_ascii_lowercase();
            let cmd = if display_icon.contains(&exe_name) || display_name == needle {
                read_sz(windows::core::w!("UninstallString"))
            } else {
                None
            };
            unsafe {
                let _ = RegCloseKey(child);
            }
            if let Some(cmd) =
                cmd.filter(|s| s.to_ascii_lowercase().contains(".exe") && !s.contains(' '))
            {
                unsafe {
                    let _ = RegCloseKey(parent);
                }
                return Some(cmd);
            }
        }
        unsafe {
            let _ = RegCloseKey(parent);
        }
    }
    None
}

fn display_name(item: &IShellItem, sigdn: windows::Win32::UI::Shell::SIGDN) -> Option<String> {
    // SAFETY: Transfers and frees COM-allocated PWSTR cleanly.
    unsafe {
        let ptr: PWSTR = item.GetDisplayName(sigdn).ok()?;
        let s = ptr.to_string().ok();
        CoTaskMemFree(Some(ptr.0.cast()));
        s
    }
}
