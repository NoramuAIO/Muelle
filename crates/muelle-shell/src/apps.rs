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

/// Opens Windows Installed Apps settings navigated to the app (default), or attempts
/// direct app uninstallation first without opening Settings when `direct` is enabled.
pub fn uninstall_app(id: &str, name: &str, direct: bool) -> Result<(), String> {
    let resolved = crate::pins::expand_known_folder_path(id)
        .or_else(|| crate::pins::apps_folder_target(id).map(|(t, _)| t))
        .unwrap_or_else(|| id.to_owned());

    if direct {
        if let Some((cmd, args)) = lookup_uninstall_command(&resolved, name, true) {
            if let Err(err) = crate::launcher::open_with_args(&cmd, args.as_deref()) {
                return Err(err.to_string());
            }
            return Ok(());
        }
        if let Some(pkg_family) = id
            .strip_prefix("shell:AppsFolder\\")
            .and_then(|s| s.split('!').next())
            .filter(|p| {
                p.contains('_')
                    && p.len() <= 160
                    && p.chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
            })
        {
            let pkg_prefix = pkg_family.rsplit_once('_').map_or(pkg_family, |(p, _)| p);
            if !pkg_prefix.is_empty()
                && Command::new("powershell.exe")
                    .args([
                        "-NoProfile",
                        "-WindowStyle",
                        "Hidden",
                        "-Command",
                        &format!(
                            "Get-AppxPackage -Name '{pkg_prefix}' | Remove-AppxPackage -ErrorAction Stop"
                        ),
                    ])
                    .creation_flags(CREATE_NO_WINDOW)
                    .spawn()
                    .is_ok()
            {
                return Ok(());
            }
        }
    }

    let search_term = if !name.trim().is_empty() {
        name.trim().to_owned()
    } else {
        Path::new(&resolved)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_owned()
    };
    crate::launcher::open("ms-settings:appsfeatures").map_err(|e| e.to_string())?;
    if !search_term.is_empty() {
        std::thread::Builder::new()
            .name("muelle-settings-search".into())
            .spawn(move || {
                focus_installed_apps_search(&search_term);
            })
            .ok();
    }
    Ok(())
}

fn split_command_and_args(raw: &str) -> Option<(String, Option<String>)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('"') {
        let end = rest.find('"')?;
        let exe = rest[..end].trim().to_owned();
        let args = rest[end + 1..].trim();
        return (!exe.is_empty()).then(|| (exe, (!args.is_empty()).then(|| args.to_owned())));
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(pos) = lower.find(".exe") {
        let split_at = pos + 4;
        let exe = trimmed[..split_at].trim().to_owned();
        let args = trimmed[split_at..].trim();
        return (!exe.is_empty()).then(|| (exe, (!args.is_empty()).then(|| args.to_owned())));
    }
    None
}

fn lookup_uninstall_command(
    id: &str,
    app_name: &str,
    quiet: bool,
) -> Option<(String, Option<String>)> {
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_SZ, RegCloseKey,
        RegEnumKeyExW, RegGetValueW, RegOpenKeyExW,
    };

    let exe_name = Path::new(id)
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_ascii_lowercase)
        .filter(|s| s.ends_with(".exe"));
    let exe_stem = exe_name
        .as_deref()
        .map(|s| s.trim_end_matches(".exe").to_owned())
        .unwrap_or_default();
    let app_name_lc = app_name.trim().to_ascii_lowercase();
    if exe_name.is_none() && app_name_lc.is_empty() {
        return None;
    }

    let roots: [(HKEY, windows::core::PCWSTR); 3] = [
        (
            HKEY_CURRENT_USER,
            windows::core::w!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall"),
        ),
        (
            HKEY_LOCAL_MACHINE,
            windows::core::w!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall"),
        ),
        (
            HKEY_LOCAL_MACHINE,
            windows::core::w!(r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall"),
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
                    Some(PWSTR(name_buf.as_mut_ptr())),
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
            let matched = exe_name
                .as_deref()
                .is_some_and(|exe| display_icon.contains(exe))
                || (!exe_stem.is_empty() && display_name == exe_stem)
                || (!app_name_lc.is_empty()
                    && (display_name == app_name_lc
                        || (app_name_lc.len() >= 4 && display_name.starts_with(&app_name_lc))));
            let cmd_raw = if matched {
                quiet
                    .then(|| read_sz(windows::core::w!("QuietUninstallString")))
                    .flatten()
                    .or_else(|| read_sz(windows::core::w!("UninstallString")))
            } else {
                None
            };
            unsafe {
                let _ = RegCloseKey(child);
            }
            if let Some(raw) = cmd_raw
                && let Some((exe, args)) = split_command_and_args(&raw)
            {
                let fixed_args = if exe.to_ascii_lowercase().ends_with("msiexec.exe") {
                    args.map(|a| a.replace("/I{", "/X{").replace("/i{", "/X{"))
                } else {
                    args
                };
                unsafe {
                    let _ = RegCloseKey(parent);
                }
                return Some((exe, fixed_args));
            }
        }
        unsafe {
            let _ = RegCloseKey(parent);
        }
    }
    None
}

fn focus_installed_apps_search(query: &str) {
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationValuePattern, TreeScope_Descendants,
        UIA_ControlTypePropertyId, UIA_EditControlTypeId, UIA_ValuePatternId,
    };
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetWindowTextW};
    use windows::core::w;

    // SAFETY: Balanced STA COM init on this one-shot worker thread for UIA navigation.
    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    if hr.is_err() && hr != RPC_E_CHANGED_MODE {
        return;
    }
    for _ in 0..24 {
        std::thread::sleep(std::time::Duration::from_millis(160));
        // SAFETY: Read-only window enumeration matching Windows Settings frame.
        let settings_hwnd = unsafe {
            let mut title = [0u16; 128];
            let hwnd = FindWindowW(w!("ApplicationFrameWindow"), None).ok();
            hwnd.filter(|&w| {
                let len = GetWindowTextW(w, &mut title);
                let text = String::from_utf16_lossy(&title[..len as usize]);
                text.contains("Settings") || text.contains("Ayarlar") || !text.is_empty()
            })
        };
        let Some(hwnd) = settings_hwnd else {
            continue;
        };
        let filled = (|| -> windows::core::Result<bool> {
            // SAFETY: UIA queries on the Settings window we just located.
            unsafe {
                let uia: IUIAutomation = windows::Win32::System::Com::CoCreateInstance(
                    &CUIAutomation,
                    None,
                    windows::Win32::System::Com::CLSCTX_INPROC_SERVER,
                )?;
                let root = uia.ElementFromHandle(hwnd)?;
                let edit_cond = uia.CreatePropertyCondition(
                    UIA_ControlTypePropertyId,
                    &UIA_EditControlTypeId.0.into(),
                )?;
                let edits = root.FindAll(TreeScope_Descendants, &edit_cond)?;
                let count = edits.Length()?;
                for idx in 0..count {
                    let el = edits.GetElement(idx)?;
                    if let Ok(vp) =
                        el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    {
                        let _ = el.SetFocus();
                        vp.SetValue(&windows::core::BSTR::from(query))?;
                        return Ok(true);
                    }
                }
                Ok(false)
            }
        })();
        if matches!(filled, Ok(true)) {
            break;
        }
    }
    if hr.is_ok() {
        // SAFETY: Balances successful CoInitializeEx above.
        unsafe { CoUninitialize() };
    }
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
