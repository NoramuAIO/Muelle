//! UI Automation and Win32 bridge to Windows' native `ShellExperienceHost` /
//! `ShellHost` toast banners and Notification Center actions.

use std::time::Duration;

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, POINT, RECT, RPC_E_CHANGED_MODE},
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
            CoCreateInstance, CoInitializeEx, CoUninitialize,
        },
        UI::{
            Accessibility::{
                CUIAutomation, ExpandCollapseState_Collapsed, IUIAutomation, IUIAutomationElement,
                IUIAutomationExpandCollapsePattern, IUIAutomationInvokePattern,
                IUIAutomationLegacyIAccessiblePattern, IUIAutomationTogglePattern,
                TreeScope_Descendants, UIA_ButtonControlTypeId, UIA_CalendarControlTypeId,
                UIA_ControlTypePropertyId, UIA_ExpandCollapsePatternId, UIA_InvokePatternId,
                UIA_LegacyIAccessiblePatternId, UIA_SplitButtonControlTypeId,
                UIA_TextControlTypeId, UIA_TogglePatternId,
            },
            WindowsAndMessaging::{
                EnumWindows, GetClassNameW, GetSystemMetrics, GetWindowRect, GetWindowTextW,
                GetWindowThreadProcessId, IsWindowVisible, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
                SW_HIDE, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos, ShowWindowAsync,
            },
        },
    },
    core::BOOL,
};

use crate::notifications::{NotificationItem, ToastActionButton};

struct ComApartment {
    uninit: bool,
}

impl ComApartment {
    fn enter() -> Option<Self> {
        // SAFETY: STA init for UIA COM calls; paired strictly with CoUninitialize in Drop.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        if hr.is_ok() {
            Some(Self { uninit: true })
        } else if hr == RPC_E_CHANGED_MODE {
            Some(Self { uninit: false })
        } else {
            None
        }
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.uninit {
            // SAFETY: Balances successful CoInitializeEx on this thread.
            unsafe { CoUninitialize() };
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ShellWindowKind {
    ToastBanner,
    ActionCenter,
    Other,
}

struct UiaButtonEntry {
    auto_id: String,
    name: String,
    element: IUIAutomationElement,
}

struct ShellWindowInspect {
    hwnd: HWND,
    rect: RECT,
    kind: ShellWindowKind,
    buttons: Vec<UiaButtonEntry>,
}

fn core_window_class_matches(hwnd: HWND) -> bool {
    const TARGET: &str = "Windows.UI.Core.CoreWindow";
    let mut buf = [0u16; 48];
    // SAFETY: Bounded stack buffer filled by Win32 GetClassNameW.
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len <= 0 {
        return false;
    }
    let slice = &buf[..(len as usize).min(buf.len())];
    slice.iter().copied().eq(TARGET.encode_utf16())
}

fn is_shell_notification_host(hwnd: HWND) -> bool {
    let mut pid = 0u32;
    // SAFETY: Read-only thread/PID query for a top-level HWND.
    unsafe {
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == 0 {
        return false;
    }
    let Some(image) = crate::tracker::process_image(pid) else {
        return false;
    };
    let name = image.rsplit(['\\', '/']).next().unwrap_or(image.as_str());
    name.eq_ignore_ascii_case("ShellExperienceHost.exe")
        || name.eq_ignore_ascii_case("ShellHost.exe")
}

fn enum_shell_core_windows() -> Vec<HWND> {
    unsafe extern "system" fn callback(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: lparam points to a valid Vec<HWND> for the duration of EnumWindows.
        let list = unsafe { &mut *(lparam.0 as *mut Vec<HWND>) };
        // SAFETY: Read-only visibility check on enumerated top-level window.
        let visible = unsafe { IsWindowVisible(hwnd).as_bool() };
        if visible && core_window_class_matches(hwnd) && is_shell_notification_host(hwnd) {
            list.push(hwnd);
        }
        BOOL(1)
    }

    let mut windows = Vec::new();
    // SAFETY: Synchronously enumerates top-level windows until callback completes.
    let _ = unsafe {
        EnumWindows(
            Some(callback),
            LPARAM(std::ptr::from_mut(&mut windows) as isize),
        )
    };
    windows
}

fn is_action_center_marker(auto_id: &str, class_name: &str) -> bool {
    auto_id.starts_with("AC_NotificationCenter")
        || auto_id.starts_with("NC_")
        || auto_id.contains("ClearAll")
        || auto_id.contains("DoNotDisturb")
        || auto_id.contains("FocusAssist")
        || auto_id.eq_ignore_ascii_case("ExpandButton")
        || auto_id.eq_ignore_ascii_case("CollapseButton")
        || auto_id.eq_ignore_ascii_case("ActionCenterPage")
        || auto_id.eq_ignore_ascii_case("NotificationCenterView")
        || class_name.contains("NotificationCenter")
}

fn is_quick_settings_marker(auto_id: &str, class_name: &str) -> bool {
    auto_id.starts_with("QuickActions")
        || auto_id.contains("VolumeSlider")
        || auto_id.contains("BrightnessSlider")
        || auto_id.contains("BatteryFlyout")
        || class_name.contains("QuickActions")
        || class_name.contains("ControlCenter")
}

fn is_toast_window_title(auto_id: &str, class_name: &str, name: &str) -> bool {
    if is_action_center_marker(auto_id, class_name) || is_quick_settings_marker(auto_id, class_name)
    {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    auto_id.contains("Toast")
        || class_name.contains("Toast")
        || lower.contains("new notification")
        || lower.contains("yeni bildirim")
}

fn is_banner_close_auto_id(auto_id: &str) -> bool {
    auto_id.eq_ignore_ascii_case("DismissButton")
        || auto_id.eq_ignore_ascii_case("NormalDismissButton")
        || auto_id.eq_ignore_ascii_case("AC_ToastCenter_Toast_Dismiss")
        || auto_id.contains("Toast_Dismiss")
        || auto_id.eq_ignore_ascii_case("CloseButton")
}

fn is_chrome_aux_auto_id(auto_id: &str) -> bool {
    is_banner_close_auto_id(auto_id)
        || auto_id.contains("MoreOptions")
        || auto_id.contains("ContextMenu")
        || auto_id.contains("NotificationSetting")
        || auto_id.eq_ignore_ascii_case("SettingsButton")
}

fn is_banner_close_entry(entry: &UiaButtonEntry, items: &[NotificationItem]) -> bool {
    if is_banner_close_auto_id(&entry.auto_id) {
        return true;
    }
    if !entry.auto_id.is_empty()
        && (entry.auto_id.contains("Verb") || entry.auto_id.contains("Action"))
    {
        return false;
    }
    let label = entry.name.replace('&', "");
    let trimmed = label.trim();
    if items.iter().any(|item| {
        item.actions.iter().any(|action| {
            action
                .content
                .replace('&', "")
                .trim()
                .eq_ignore_ascii_case(trimmed)
        })
    }) {
        return false;
    }
    trimmed.eq_ignore_ascii_case("Close notification")
        || trimmed.eq_ignore_ascii_case("Bildirimi kapat")
        || trimmed.eq_ignore_ascii_case("Dismiss notification")
}

fn is_toast_marker(auto_id: &str, class_name: &str, name: &str) -> bool {
    if is_action_center_marker(auto_id, class_name) {
        return false;
    }
    auto_id.eq_ignore_ascii_case("DismissButton")
        || auto_id.eq_ignore_ascii_case("NormalDismissButton")
        || auto_id.eq_ignore_ascii_case("AC_ToastCenter_Toast_Dismiss")
        || auto_id.contains("Toast")
        || auto_id.contains("Dismiss")
        || class_name.contains("Toast")
        || name.contains("Toast")
        || name.eq_ignore_ascii_case("Dismiss")
        || name.eq_ignore_ascii_case("Close notification")
        || name.eq_ignore_ascii_case("Bildirimi kapat")
        || name.to_ascii_lowercase().contains("new notification")
        || name.to_ascii_lowercase().contains("yeni bildirim")
}

fn text_matches_live_items(text: &str, live_items: &[NotificationItem]) -> bool {
    let trimmed = text.trim();
    if trimmed.len() < 2 {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    live_items.iter().any(|item| {
        let title = item.title.trim();
        let app = item.app_name.trim();
        let title_hit = title.len() >= 3 && {
            let tl = title.to_ascii_lowercase();
            lower == tl || (tl.len() >= 5 && (lower.contains(&tl) || tl.contains(&lower)))
        };
        let app_hit = app.len() >= 3 && lower == app.to_ascii_lowercase();
        let action_hit = item.actions.iter().any(|a| {
            !a.content.trim().is_empty() && lower == a.content.trim().to_ascii_lowercase()
        });
        title_hit || app_hit || action_hit
    })
}

fn inspect_core_window(
    uia: &IUIAutomation,
    hwnd: HWND,
    live_items: &[NotificationItem],
) -> Option<ShellWindowInspect> {
    let mut rect = RECT::default();
    // SAFETY: Queries current window bounding box.
    unsafe { GetWindowRect(hwnd, &mut rect).ok()? };
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    if width <= 0 || height <= 0 {
        return None;
    }

    let center = POINT {
        x: rect.left + width / 2,
        y: rect.top + height / 2,
    };
    let (mon_w, mon_h) = crate::system::monitor_at(center)
        .or_else(crate::system::primary_monitor)
        .map_or((1920, 1080), |m| {
            (
                (m.screen.right - m.screen.left).max(640),
                (m.screen.bottom - m.screen.top).max(480),
            )
        });

    let mut title_buf = [0u16; 96];
    // SAFETY: Bounded stack buffer filled by Win32 GetWindowTextW.
    let title_len = unsafe { GetWindowTextW(hwnd, &mut title_buf) }.max(0) as usize;
    let win_title = String::from_utf16_lossy(&title_buf[..title_len.min(title_buf.len())]);

    // SAFETY: Read-only UIA queries against a validated CoreWindow HWND.
    unsafe {
        let root = uia.ElementFromHandle(hwnd).ok()?;
        let root_id = root
            .CurrentAutomationId()
            .map(|b| b.to_string())
            .unwrap_or_default();
        let root_cls = root
            .CurrentClassName()
            .map(|b| b.to_string())
            .unwrap_or_default();
        let root_name = root
            .CurrentName()
            .map(|b| b.to_string())
            .unwrap_or_default();

        let mut has_dismiss_button = false;
        let explicit_toast_host = is_toast_window_title(&root_id, &root_cls, &root_name)
            || is_toast_window_title("", "", &win_title);
        let mut has_toast_marker =
            is_toast_marker(&root_id, &root_cls, &root_name) || is_toast_marker("", "", &win_title);
        let mut has_action_center = is_action_center_marker(&root_id, &root_cls);
        let mut has_quick_settings = is_quick_settings_marker(&root_id, &root_cls);

        let button_cond = uia
            .CreatePropertyCondition(UIA_ControlTypePropertyId, &UIA_ButtonControlTypeId.0.into())
            .ok()?;
        let search_cond = uia
            .CreatePropertyCondition(
                UIA_ControlTypePropertyId,
                &UIA_SplitButtonControlTypeId.0.into(),
            )
            .ok()
            .and_then(|split_cond| uia.CreateOrCondition(&button_cond, &split_cond).ok())
            .unwrap_or(button_cond);
        let found = root.FindAll(TreeScope_Descendants, &search_cond).ok()?;
        // Action Center includes a full monthly calendar grid (~42 day buttons),
        // so scan generously before capping to avoid missing notification actions.
        let count = found.Length().ok()?.min(512);
        let mut buttons = Vec::with_capacity(count as usize);

        for idx in 0..count {
            let Ok(el) = found.GetElement(idx) else {
                continue;
            };
            let auto_id = el
                .CurrentAutomationId()
                .map(|b| b.to_string())
                .unwrap_or_default();
            let cls = el
                .CurrentClassName()
                .map(|b| b.to_string())
                .unwrap_or_default();
            let name = el.CurrentName().map(|b| b.to_string()).unwrap_or_default();
            if is_banner_close_auto_id(&auto_id) {
                has_dismiss_button = true;
            }
            if is_toast_marker(&auto_id, &cls, &name) || text_matches_live_items(&name, live_items)
            {
                has_toast_marker = true;
            }
            if is_action_center_marker(&auto_id, &cls) {
                has_action_center = true;
            }
            if is_quick_settings_marker(&auto_id, &cls) {
                has_quick_settings = true;
            }
            buttons.push(UiaButtonEntry {
                auto_id,
                name,
                element: el,
            });
        }

        if !has_action_center
            && !has_quick_settings
            && let Ok(cal_cond) = uia.CreatePropertyCondition(
                UIA_ControlTypePropertyId,
                &UIA_CalendarControlTypeId.0.into(),
            )
            && root.FindFirst(TreeScope_Descendants, &cal_cond).is_ok()
        {
            has_action_center = true;
        }

        let fits_banner_width = width <= (mon_w * 2) / 3;
        let compact = fits_banner_width && height <= (mon_h * 2) / 3;
        if !has_action_center
            && !has_quick_settings
            && !has_dismiss_button
            && !has_toast_marker
            && (compact || fits_banner_width)
            && !live_items.is_empty()
            && let Ok(text_cond) = uia
                .CreatePropertyCondition(UIA_ControlTypePropertyId, &UIA_TextControlTypeId.0.into())
            && let Ok(texts) = root.FindAll(TreeScope_Descendants, &text_cond)
            && let Ok(tcount) = texts.Length()
        {
            for idx in 0..tcount.min(64) {
                let Ok(el) = texts.GetElement(idx) else {
                    continue;
                };
                let t = el.CurrentName().map(|b| b.to_string()).unwrap_or_default();
                if text_matches_live_items(&t, live_items) {
                    has_toast_marker = true;
                    break;
                }
            }
        }

        let kind = if has_action_center && !has_quick_settings {
            ShellWindowKind::ActionCenter
        } else if !has_action_center
            && !has_quick_settings
            && (has_dismiss_button || has_toast_marker)
            && (compact || fits_banner_width || explicit_toast_host)
        {
            ShellWindowKind::ToastBanner
        } else {
            ShellWindowKind::Other
        };

        Some(ShellWindowInspect {
            hwnd,
            rect,
            kind,
            buttons,
        })
    }
}

fn with_uia<T>(f: impl FnOnce(&IUIAutomation) -> Option<T>) -> Option<T> {
    let _com = ComApartment::enter()?;
    // SAFETY: Creates UIA client within active COM apartment.
    let uia: IUIAutomation =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()? };
    f(&uia)
}

fn invoke_element(element: &IUIAutomationElement) -> bool {
    // SAFETY: Standard UIA pattern invocation on a button element; focuses and falls
    // back across Toggle / LegacyIAccessible for WinUI 3 / XAML toast templates.
    unsafe {
        if let Ok(pattern) =
            element.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
        {
            if pattern.Invoke().is_ok() {
                return true;
            }
            if element.SetFocus().is_ok() && pattern.Invoke().is_ok() {
                return true;
            }
        }
        if element
            .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
            .and_then(|pattern| pattern.Toggle())
            .is_ok()
        {
            return true;
        }
        element
            .GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(
                UIA_LegacyIAccessiblePatternId,
            )
            .and_then(|pattern| pattern.DoDefaultAction())
            .is_ok()
    }
}

fn hide_toast_banner_offscreen(hwnd: HWND, virt_x: i32, _virt_y: i32) -> bool {
    let target_x = virt_x - 4000;
    // SAFETY: Moves ShellExperienceHost ToastBanner offscreen only if Windows honors the band.
    let _ = unsafe {
        SetWindowPos(
            hwnd,
            None,
            target_x,
            0,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        )
    };
    let mut after = RECT::default();
    // SAFETY: Never report success unless the window actually moved offscreen.
    unsafe { GetWindowRect(hwnd, &mut after) }.is_ok() && after.right <= virt_x - 500
}

/// Suppresses Windows' native duplicate `ToastCenter` banner when Muelle's custom
/// toasts are active by closing only its popup chrome (`X` / `DismissButton`,
/// never alarm/action verb buttons), moving the notification silently to Action Center
/// while leaving alarm audio and toast action buttons intact.
pub(crate) fn suppress_native_toast_banner(
    live_items: &[NotificationItem],
    has_live_alarm: bool,
) -> bool {
    with_uia(|uia| {
        // SAFETY: Read-only virtual screen origin.
        let (virt_x, virt_y) = unsafe {
            (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
            )
        };
        let mut acted = false;
        let rounds = if has_live_alarm { 2 } else { 4 };
        for _ in 0..rounds {
            let mut round_acted = false;
            for hwnd in enum_shell_core_windows() {
                let Some(info) = inspect_core_window(uia, hwnd, live_items) else {
                    continue;
                };
                if info.kind != ShellWindowKind::ToastBanner {
                    continue;
                }
                if info.rect.right > virt_x - 500
                    && hide_toast_banner_offscreen(info.hwnd, virt_x, virt_y)
                {
                    acted = true;
                    continue;
                }
                let mut dismissed = false;
                for btn in info
                    .buttons
                    .iter()
                    .filter(|b| is_banner_close_entry(b, live_items))
                {
                    if invoke_element(&btn.element) {
                        dismissed = true;
                        round_acted = true;
                        acted = true;
                    }
                }
                if !dismissed && !has_live_alarm {
                    // SAFETY: Only verify true window hide; cross-band SW_HIDE may fail silently.
                    let _ = unsafe { ShowWindowAsync(info.hwnd, SW_HIDE) };
                    if unsafe { !IsWindowVisible(info.hwnd).as_bool() } {
                        acted = true;
                    }
                }
            }
            if !round_acted {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Some(acted)
    })
    .unwrap_or(false)
}

fn button_context_score(
    uia: &IUIAutomation,
    element: &IUIAutomationElement,
    item: &NotificationItem,
) -> i32 {
    let Ok(walker) = (unsafe { uia.ControlViewWalker() }) else {
        return 0;
    };
    let Ok(text_cond) = (unsafe {
        uia.CreatePropertyCondition(UIA_ControlTypePropertyId, &UIA_TextControlTypeId.0.into())
    }) else {
        return 0;
    };

    let title_lower = item.title.trim().to_ascii_lowercase();
    let app_lower = item.app_name.trim().to_ascii_lowercase();
    let body_first = item
        .body
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();

    let mut current = element.clone();
    for _depth in 0..10 {
        let Ok(parent) = (unsafe { walker.GetParentElement(&current) }) else {
            break;
        };
        current = parent;
        let Ok(texts) = (unsafe { current.FindAll(TreeScope_Descendants, &text_cond) }) else {
            continue;
        };
        let Ok(len) = (unsafe { texts.Length() }) else {
            continue;
        };
        if len == 0 || len > 64 {
            continue;
        }
        let mut score = 0i32;
        for idx in 0..len {
            let Ok(text_el) = (unsafe { texts.GetElement(idx) }) else {
                continue;
            };
            let text = unsafe { text_el.CurrentName() }
                .map(|b| b.to_string().trim().to_ascii_lowercase())
                .unwrap_or_default();
            if text.is_empty() {
                continue;
            }
            if !title_lower.is_empty() && (text == title_lower || text.contains(&title_lower)) {
                score += 6;
            }
            if !body_first.is_empty() && (text == body_first || text.contains(&body_first)) {
                score += 4;
            }
            if !app_lower.is_empty() && (text == app_lower || text.contains(&app_lower)) {
                score += 2;
            }
        }
        if score > 0 {
            return score;
        }
    }
    0
}

fn button_match_score(
    entry: &UiaButtonEntry,
    item: &NotificationItem,
    action: Option<&ToastActionButton>,
) -> i32 {
    let name_clean = entry.name.replace('&', "");
    let name_trimmed = name_clean.trim();
    let is_chrome = is_chrome_aux_auto_id(&entry.auto_id);
    if let Some(btn) = action {
        if is_chrome {
            return 0;
        }
        let target_clean = btn.content.replace('&', "");
        let target = target_clean.trim();
        if target.is_empty() {
            return 0;
        }
        let verb_bonus = if entry.auto_id.contains("Verb") || entry.auto_id.contains("Action") {
            2
        } else {
            0
        };
        if name_trimmed.eq_ignore_ascii_case(target) {
            return 20 + verb_bonus;
        }
        if btn.activation_type.eq_ignore_ascii_case("system") {
            let args_lower = btn.arguments.to_ascii_lowercase();
            let candidates: &[&str] = if args_lower.contains("dismiss") {
                &["Dismiss", "Kapat", "Close", "Bildirimi kapat"]
            } else if args_lower.contains("snooze") {
                &["Snooze", "Ertele"]
            } else {
                &[]
            };
            if candidates
                .iter()
                .any(|c| name_trimmed.eq_ignore_ascii_case(c))
            {
                return 18 + verb_bonus;
            }
        }
        if name_trimmed
            .to_ascii_lowercase()
            .contains(&target.to_ascii_lowercase())
        {
            return 10 + verb_bonus;
        }
        return 0;
    }

    if item.is_alarm_like() && !is_chrome {
        for candidate in item
            .actions
            .iter()
            .filter(|a| a.arguments.to_ascii_lowercase().contains("dismiss"))
            .map(|a| a.content.as_str())
            .chain(["Kapat", "Dismiss", "Stop", "Close", "Turn off"])
        {
            if name_trimmed.eq_ignore_ascii_case(candidate.trim()) {
                return 25;
            }
        }
    }

    if is_banner_close_auto_id(&entry.auto_id) {
        if item.is_alarm_like() { 5 } else { 15 }
    } else if !item.is_alarm_like()
        && !is_chrome
        && (name_trimmed.eq_ignore_ascii_case("Clear")
            || name_trimmed.eq_ignore_ascii_case("Bildirimi kapat")
            || name_trimmed.eq_ignore_ascii_case("Close notification")
            || name_trimmed.eq_ignore_ascii_case("Dismiss notification"))
    {
        12
    } else {
        0
    }
}

fn has_open_action_center() -> bool {
    with_uia(|uia| {
        let open = enum_shell_core_windows().into_iter().any(|hwnd| {
            inspect_core_window(uia, hwnd, &[])
                .is_some_and(|info| info.kind == ShellWindowKind::ActionCenter)
        });
        Some(open)
    })
    .unwrap_or(false)
}

fn expand_collapsed_action_center_groups() -> bool {
    with_uia(|uia| {
        let mut expanded = false;
        for hwnd in enum_shell_core_windows() {
            let Some(info) = inspect_core_window(uia, hwnd, &[]) else {
                continue;
            };
            if info.kind != ShellWindowKind::ActionCenter {
                continue;
            }
            for btn in &info.buttons {
                // Only expand collapsed notification groups, not calendar toggles.
                let is_group_expand = btn.auto_id.contains("Expand")
                    || btn.auto_id.contains("Group")
                    || btn.name.to_ascii_lowercase().contains("expand")
                    || btn.name.to_ascii_lowercase().contains("genişlet")
                    || btn.name.to_ascii_lowercase().contains("daha fazla")
                    || btn.name.to_ascii_lowercase().contains("see more");
                if !is_group_expand {
                    continue;
                }
                // SAFETY: Standard UIA ExpandCollapse check/invocation on group button.
                unsafe {
                    if let Ok(pattern) = btn
                        .element
                        .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(
                            UIA_ExpandCollapsePatternId,
                        )
                        && pattern.CurrentExpandCollapseState().ok()
                            == Some(ExpandCollapseState_Collapsed)
                        && pattern.Expand().is_ok()
                    {
                        expanded = true;
                    }
                }
            }
        }
        Some(expanded)
    })
    .unwrap_or(false)
}

fn try_clear_all_in_open_windows() -> bool {
    with_uia(|uia| {
        for hwnd in enum_shell_core_windows() {
            let Some(info) = inspect_core_window(uia, hwnd, &[]) else {
                continue;
            };
            if info.kind != ShellWindowKind::ActionCenter {
                continue;
            }
            for btn in &info.buttons {
                let lower = btn.name.replace('&', "").trim().to_ascii_lowercase();
                let is_clear = btn.auto_id.contains("ClearAll")
                    || lower == "clear all"
                    || lower == "clear all notifications"
                    || lower == "tümünü temizle"
                    || lower == "bildirimleri temizle";
                if is_clear && invoke_element(&btn.element) {
                    return Some(true);
                }
            }
        }
        Some(false)
    })
    .unwrap_or(false)
}

fn try_invoke_in_open_windows(item: &NotificationItem, action: Option<&ToastActionButton>) -> bool {
    let single = std::slice::from_ref(item);
    with_uia(|uia| {
        let mut best: Option<(i32, IUIAutomationElement)> = None;
        for hwnd in enum_shell_core_windows() {
            let Some(info) = inspect_core_window(uia, hwnd, single) else {
                continue;
            };
            if info.kind == ShellWindowKind::Other {
                continue;
            }
            for entry in &info.buttons {
                let label_score = button_match_score(entry, item, action);
                if label_score <= 0 {
                    continue;
                }
                let ctx_score = button_context_score(uia, &entry.element, item);
                let total = label_score + ctx_score;
                let replace = best
                    .as_ref()
                    .is_none_or(|(best_score, _)| total > *best_score);
                if replace {
                    best = Some((total, entry.element.clone()));
                }
            }
        }
        let (_, element) = best?;
        Some(invoke_element(&element))
    })
    .unwrap_or(false)
}

fn open_toast_app(app_id: &str) -> bool {
    let trimmed = app_id.trim();
    if trimmed.is_empty() {
        return false;
    }
    let target = if trimmed.contains('!') && !trimmed.starts_with("shell:") {
        format!("shell:AppsFolder\\{trimmed}")
    } else {
        trimmed.to_owned()
    };
    crate::launcher::open(&target).is_ok()
}

/// Invokes a real toast action button (or alarm dismiss) via protocol launch,
/// live UIA against `ToastCenter` / `ActionCenter`, or app foreground fallback.
pub(crate) fn invoke_toast_action(
    item: &NotificationItem,
    action: Option<&ToastActionButton>,
) -> bool {
    if let Some(btn) = action
        && btn.activation_type.eq_ignore_ascii_case("protocol")
        && !btn.arguments.trim().is_empty()
    {
        return crate::launcher::open(btn.arguments.trim()).is_ok();
    }

    if try_invoke_in_open_windows(item, action) {
        return true;
    }

    let is_live = item.is_alarm_like() || crate::notifications::is_item_live(item.id);
    if is_live {
        let already_open = has_open_action_center();
        if !already_open {
            crate::launcher::open_notifications();
        }
        let mut invoked = false;
        let mut expanded_tried = false;
        for step in 0..20 {
            std::thread::sleep(Duration::from_millis(45));
            if try_invoke_in_open_windows(item, action) {
                invoked = true;
                std::thread::sleep(Duration::from_millis(60));
                break;
            }
            if step == 3 && !expanded_tried {
                expanded_tried = true;
                if expand_collapsed_action_center_groups() {
                    std::thread::sleep(Duration::from_millis(50));
                    if try_invoke_in_open_windows(item, action) {
                        invoked = true;
                        std::thread::sleep(Duration::from_millis(60));
                        break;
                    }
                }
            }
        }
        if !already_open {
            crate::launcher::dismiss_active_popup();
        }
        if invoked {
            return true;
        }
    }

    let is_foreground = action.is_some_and(|b| {
        b.activation_type.is_empty() || b.activation_type.eq_ignore_ascii_case("foreground")
    });
    if is_foreground {
        return open_toast_app(&item.app_id);
    }

    false
}

/// Dismisses live Windows alarms cleanly and clicks Windows Action Center's Clear All
/// when live OS notifications are present.
pub(crate) fn clear_all_in_action_center(items: &[NotificationItem]) -> bool {
    let mut acted = false;
    for item in items.iter().filter(|i| i.is_alarm_like()) {
        if try_invoke_in_open_windows(item, None) {
            acted = true;
        }
    }
    let has_live = !crate::notifications::load_live().is_empty();
    if !has_live {
        return acted;
    }
    if try_clear_all_in_open_windows() {
        return true;
    }
    let already_open = has_open_action_center();
    if !already_open {
        crate::launcher::open_notifications();
    }
    let mut cleared = false;
    for _ in 0..18 {
        std::thread::sleep(Duration::from_millis(45));
        for item in items.iter().filter(|i| i.is_alarm_like()) {
            let _ = try_invoke_in_open_windows(item, None);
        }
        if try_clear_all_in_open_windows() {
            cleared = true;
            std::thread::sleep(Duration::from_millis(60));
            break;
        }
    }
    if !already_open {
        crate::launcher::dismiss_active_popup();
    }
    acted || cleared
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_invocation_skips_banner_dismiss_chrome_even_on_localized_label_overlap() {
        let item = NotificationItem {
            id: 35980,
            app_id: "Microsoft.WindowsAlarms_8wekyb3d8bbwe!App".to_owned(),
            app_name: "Saat".to_owned(),
            title: "Süre doldu".to_owned(),
            body: "Zamanlayıcı (2)".to_owned(),
            arrival_unix: 100,
            image_path: None,
            scenario: Some("alarm".to_owned()),
            actions: vec![ToastActionButton {
                content: "Kapat".to_owned(),
                arguments: "?type=timer&action=dismiss".to_owned(),
                activation_type: "background".to_owned(),
            }],
        };
        let uia = unsafe {
            let _ = ComApartment::enter();
            CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
        };
        if let Ok(uia) = uia
            && let Ok(root) = unsafe { uia.GetRootElement() }
        {
            let close_btn = UiaButtonEntry {
                auto_id: "DismissButton".to_owned(),
                name: "Kapat".to_owned(),
                element: root.clone(),
            };
            let verb_btn = UiaButtonEntry {
                auto_id: "VerbButton".to_owned(),
                name: "Kapat".to_owned(),
                element: root,
            };
            let btn = &item.actions[0];
            assert_eq!(button_match_score(&close_btn, &item, Some(btn)), 0);
            assert!(button_match_score(&verb_btn, &item, Some(btn)) >= 20);
            assert_eq!(button_match_score(&verb_btn, &item, None), 25);
            assert!(is_banner_close_entry(
                &close_btn,
                std::slice::from_ref(&item)
            ));
            assert!(!is_banner_close_entry(
                &verb_btn,
                std::slice::from_ref(&item)
            ));
        }
    }

    #[test]
    fn shell_window_markers_distinguish_toast_from_action_center_and_quick_settings() {
        assert!(is_action_center_marker("AC_NotificationCenter_Item", ""));
        assert!(!is_toast_marker(
            "AC_NotificationCenter_Item",
            "",
            "Clear all"
        ));
        assert!(is_quick_settings_marker("QuickActions_Toggle", ""));
        assert!(is_toast_marker("FlexibleToastView", "", ""));
        assert!(is_toast_marker("", "ToastContentView", ""));
        assert!(is_toast_marker("AC_ToastCenter_Toast_Dismiss", "", ""));

        let alarm = NotificationItem {
            id: 1,
            app_id: "Microsoft.WindowsAlarms_8wekyb3d8bbwe!App".into(),
            app_name: "Saat".into(),
            title: "Süre doldu".into(),
            body: "Zamanlayıcı (2)".into(),
            arrival_unix: 1000,
            image_path: None,
            scenario: Some("alarm".into()),
            actions: vec![ToastActionButton {
                content: "Kapat".into(),
                arguments: "?type=timer&id=2&action=dismiss".into(),
                activation_type: "background".into(),
            }],
        };
        assert!(text_matches_live_items(
            "Süre doldu",
            std::slice::from_ref(&alarm)
        ));
        assert!(text_matches_live_items(
            "Kapat",
            std::slice::from_ref(&alarm)
        ));
        assert!(!text_matches_live_items(
            "Random Unrelated",
            std::slice::from_ref(&alarm)
        ));
    }
}
