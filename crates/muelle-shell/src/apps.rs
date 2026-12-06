//! Installed applications catalog (`shell:AppsFolder`), categorization, user
//! profile display name, and system power actions for Muelle's Start menu.

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    env,
    os::windows::process::CommandExt,
    path::Path,
    process::Command,
};

use windows::{
    Win32::{
        Foundation::RPC_E_CHANGED_MODE,
        Storage::EnhancedStorage::{PKEY_Link_Arguments, PKEY_Link_TargetParsingPath},
        System::{
            Com::{
                COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoTaskMemFree,
                CoUninitialize,
            },
            Power::SetSuspendState,
            Shutdown::LockWorkStation,
        },
        UI::Shell::{
            BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, IShellItem2,
            KF_FLAG_DEFAULT, SHCreateItemInKnownFolder, SHGetKnownFolderItem,
            SIGDN_DESKTOPABSOLUTEPARSING, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING,
        },
    },
    core::{HSTRING, Interface, PWSTR},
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

/// Returns `true` when `s` is already a filesystem path, URI scheme, or `shell:` target.
#[must_use]
pub fn is_filesystem_or_uri(s: &str) -> bool {
    let bytes = s.as_bytes();
    let is_drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/');
    let is_unc = s.starts_with("\\\\");
    let lower = s.to_ascii_lowercase();
    let is_scheme =
        s.contains("://") || lower.starts_with("shell:") || lower.starts_with("ms-settings:");
    is_drive || is_unc || is_scheme
}

fn id_search_stem(id: &str) -> Option<String> {
    if !is_filesystem_or_uri(id) || crate::pins::strip_apps_folder(id).is_some() {
        return None;
    }
    Path::new(id)
        .file_stem()
        .and_then(|s| s.to_str())
        .map(str::to_lowercase)
}

fn word_prefix_match(name: &str, q: &str) -> bool {
    name.split(|c: char| !c.is_alphanumeric())
        .any(|word| !word.is_empty() && word.starts_with(q))
}

type RankedMatch<'a> = (&'a AppEntry, u8, bool, (u64, u64, u8), String);

fn usage_score_for(
    app: &AppEntry,
    usage: &HashMap<String, (u64, u64)>,
    pinned_boost: &HashSet<String>,
) -> (u64, u64, u8) {
    let lower = app.id.trim().to_ascii_lowercase();
    let best = usage.get(&lower).copied().unwrap_or((0, 0));
    let is_pinned = u8::from(pinned_boost.contains(&lower));
    (best.0, best.1, is_pinned)
}

/// Filters `apps` and ranks exact/prefix/word matches together with optional
/// launch-frequency prioritization (`prioritize_frequent`).
#[must_use]
pub fn filter_and_rank_apps<'a>(
    apps: &'a [AppEntry],
    query: &str,
    usage: &HashMap<String, (u64, u64)>,
    pinned_boost: &HashSet<String>,
    prioritize_frequent: bool,
) -> Vec<&'a AppEntry> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        let mut all: Vec<(&'a AppEntry, (u64, u64, u8), String)> = apps
            .iter()
            .map(|app| {
                let score = if prioritize_frequent {
                    usage_score_for(app, usage, pinned_boost)
                } else {
                    (0, 0, 0)
                };
                (app, score, app.name.to_lowercase())
            })
            .collect();
        if prioritize_frequent {
            all.sort_by(|a, b| {
                Reverse(a.1.0)
                    .cmp(&Reverse(b.1.0))
                    .then_with(|| Reverse(a.1.1).cmp(&Reverse(b.1.1)))
                    .then_with(|| Reverse(a.1.2).cmp(&Reverse(b.1.2)))
                    .then_with(|| a.2.cmp(&b.2))
            });
        }
        return all.into_iter().map(|(app, _, _)| app).collect();
    }

    let q_chars = q.chars().count();
    let mut matches: Vec<RankedMatch<'a>> = Vec::new();
    for app in apps {
        let name = app.name.to_lowercase();
        let starts = name.starts_with(&q);
        let tier = if name == q {
            3
        } else if starts || word_prefix_match(&name, &q) {
            2
        } else if name.contains(&q) {
            1
        } else if q_chars >= 2 && id_search_stem(&app.id).is_some_and(|stem| stem.contains(&q)) {
            0
        } else {
            continue;
        };
        let score = if prioritize_frequent {
            usage_score_for(app, usage, pinned_boost)
        } else {
            (0, 0, 0)
        };
        matches.push((app, tier, starts, score, name));
    }

    matches.sort_by(|a, b| {
        Reverse(a.1)
            .cmp(&Reverse(b.1))
            .then_with(|| Reverse(a.3.0).cmp(&Reverse(b.3.0)))
            .then_with(|| Reverse(a.3.1).cmp(&Reverse(b.3.1)))
            .then_with(|| Reverse(a.2).cmp(&Reverse(b.2)))
            .then_with(|| Reverse(a.3.2).cmp(&Reverse(b.3.2)))
            .then_with(|| a.4.cmp(&b.4))
    });
    matches.into_iter().map(|(app, _, _, _, _)| app).collect()
}

/// Filters `apps` by case-insensitive prefix and substring match against `query`.
#[must_use]
pub fn filter_apps<'a>(apps: &'a [AppEntry], query: &str) -> Vec<&'a AppEntry> {
    let empty_usage = HashMap::new();
    let empty_pins = HashSet::new();
    filter_and_rank_apps(apps, query, &empty_usage, &empty_pins, false)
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
    let parsing = display_name(item, SIGDN_DESKTOPABSOLUTEPARSING)
        .or_else(|| display_name(item, SIGDN_PARENTRELATIVEPARSING))?;

    let (prop_target, prop_args) =
        item.cast::<IShellItem2>()
            .ok()
            .map_or((None, String::new()), |i2| {
                // SAFETY: Read-only shell property lookups freed via CoTaskMemFree.
                unsafe {
                    let t = i2
                        .GetString(&PKEY_Link_TargetParsingPath)
                        .ok()
                        .and_then(|p| take_pwstr(p));
                    let a = i2
                        .GetString(&PKEY_Link_Arguments)
                        .ok()
                        .and_then(|p| take_pwstr(p))
                        .map_or_else(String::new, |s| s.trim().to_owned());
                    (t, a)
                }
            });

    let launch_id = if parsing.starts_with('{') {
        if prop_args.is_empty()
            && let Some(tgt) = prop_target.as_deref()
            && is_filesystem_or_uri(tgt)
            && !crate::pins::is_separate_app(&parsing, tgt)
            && Path::new(tgt).exists()
        {
            tgt.to_owned()
        } else if prop_args.is_empty()
            && let Some(expanded) = crate::pins::expand_known_folder_path(&parsing)
            && Path::new(&expanded).exists()
        {
            expanded
        } else {
            format!("shell:AppsFolder\\{parsing}")
        }
    } else if is_filesystem_or_uri(&parsing) {
        parsing
    } else {
        format!("shell:AppsFolder\\{parsing}")
    };
    Some((trimmed.to_owned(), launch_id))
}

unsafe fn take_pwstr(ptr: PWSTR) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: Caller passes COM-allocated PWSTR.
    unsafe {
        let s = ptr.to_string().ok();
        CoTaskMemFree(Some(ptr.0.cast()));
        s.filter(|v| !v.is_empty())
    }
}

/// Opens Windows Installed Apps settings (or direct uninstaller when matched cleanly)
/// so the user can uninstall `id` safely with native Windows confirmation.
pub fn uninstall_app(id: &str) -> Result<(), String> {
    let resolved = crate::pins::expand_known_folder_path(id)
        .or_else(|| crate::pins::apps_folder_target(id).map(|(t, _)| t))
        .unwrap_or_else(|| id.to_owned());
    if let Some(uninstall_cmd) = lookup_uninstall_command(&resolved) {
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
