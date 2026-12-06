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
                CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationInvokePattern,
                TreeScope_Descendants, UIA_ButtonControlTypeId, UIA_CalendarControlTypeId,
                UIA_ControlTypePropertyId, UIA_InvokePatternId, UIA_TextControlTypeId,
            },
            WindowsAndMessaging::{
                EnumWindows, GetClassNameW, GetSystemMetrics, GetWindowRect,
                GetWindowThreadProcessId, IsWindowVisible, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
                SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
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

fn inspect_core_window(uia: &IUIAutomation, hwnd: HWND) -> Option<ShellWindowInspect> {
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

    // SAFETY: Read-only UIA queries against a validated CoreWindow HWND.
    unsafe {
        let root = uia.ElementFromHandle(hwnd).ok()?;
        let button_cond = uia
            .CreatePropertyCondition(UIA_ControlTypePropertyId, &UIA_ButtonControlTypeId.0.into())
            .ok()?;
        let found = root.FindAll(TreeScope_Descendants, &button_cond).ok()?;
        let count = found.Length().ok()?.min(80);
        let mut buttons = Vec::with_capacity(count as usize);
        let mut has_dismiss_button = false;
        let mut has_action_center = false;
        let mut has_quick_settings = false;

        for idx in 0..count {
            let Ok(el) = found.GetElement(idx) else {
                continue;
            };
            let auto_id = el
                .CurrentAutomationId()
                .map(|b| b.to_string())
                .unwrap_or_default();
            let name = el.CurrentName().map(|b| b.to_string()).unwrap_or_default();
            if auto_id.eq_ignore_ascii_case("DismissButton") {
                has_dismiss_button = true;
            }
            if auto_id.starts_with("AC_NotificationCenter")
                || auto_id.contains("ClearAll")
                || auto_id.contains("DoNotDisturb")
                || auto_id.contains("FocusAssist")
                || auto_id.eq_ignore_ascii_case("ExpandButton")
                || auto_id.eq_ignore_ascii_case("CollapseButton")
            {
                has_action_center = true;
            }
            if auto_id.starts_with("QuickActions")
                || auto_id.contains("VolumeSlider")
                || auto_id.contains("BrightnessSlider")
            {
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

        let compact = width <= (mon_w * 2) / 3 && height <= (mon_h * 2) / 3;
        let kind = if has_action_center && !has_quick_settings {
            ShellWindowKind::ActionCenter
        } else if !has_action_center && !has_quick_settings && has_dismiss_button && compact {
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
    // SAFETY: Standard UIA pattern invocation on a button element.
    unsafe {
        element
            .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
            .and_then(|pattern| pattern.Invoke())
            .is_ok()
    }
}

/// Suppresses Windows' native duplicate `ToastCenter` popup when Muelle's custom
/// toasts are active: closes normal popups via UIA `DismissButton`, and moves
/// active alarm popups offscreen so their audio & UIA actions stay live.
pub(crate) fn suppress_native_toast_banner(has_live_alarm: bool) -> bool {
    with_uia(|uia| {
        let windows = enum_shell_core_windows();
        let mut acted = false;
        if has_live_alarm {
            // SAFETY: Read-only virtual screen bounds.
            let (virt_x, virt_y) = unsafe {
                (
                    GetSystemMetrics(SM_XVIRTUALSCREEN),
                    GetSystemMetrics(SM_YVIRTUALSCREEN),
                )
            };
            let target_x = virt_x - 4000;
            let target_y = virt_y - 4000;
            for hwnd in windows {
                let Some(info) = inspect_core_window(uia, hwnd) else {
                    continue;
                };
                if info.kind != ShellWindowKind::ToastBanner {
                    continue;
                }
                if info.rect.right > virt_x - 500 {
                    // SAFETY: Moves ShellExperienceHost ToastBanner offscreen without altering Z-order or focus.
                    let moved = unsafe {
                        SetWindowPos(
                            info.hwnd,
                            None,
                            target_x,
                            target_y,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                        )
                        .is_ok()
                    };
                    if moved {
                        acted = true;
                    }
                } else {
                    acted = true;
                }
            }
            return Some(acted);
        }

        for _ in 0..6 {
            let mut round_acted = false;
            for hwnd in enum_shell_core_windows() {
                let Some(info) = inspect_core_window(uia, hwnd) else {
                    continue;
                };
                if info.kind != ShellWindowKind::ToastBanner {
                    continue;
                }
                for btn in info
                    .buttons
                    .iter()
                    .filter(|b| b.auto_id.eq_ignore_ascii_case("DismissButton"))
                {
                    if invoke_element(&btn.element) {
                        round_acted = true;
                        acted = true;
                    }
                }
            }
            if !round_acted {
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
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
    for _depth in 0..5 {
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
        if len == 0 || len > 24 {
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
    if let Some(btn) = action {
        let target_clean = btn.content.replace('&', "");
        let target = target_clean.trim();
        if target.is_empty() {
            return 0;
        }
        if name_trimmed.eq_ignore_ascii_case(target) {
            return 20;
        }
        if name_trimmed
            .to_ascii_lowercase()
            .contains(&target.to_ascii_lowercase())
            && !entry.auto_id.eq_ignore_ascii_case("DismissButton")
        {
            return 10;
        }
        return 0;
    }

    if item.is_alarm_like() {
        for candidate in item
            .actions
            .iter()
            .filter(|a| a.arguments.to_ascii_lowercase().contains("dismiss"))
            .map(|a| a.content.as_str())
            .chain(["Kapat", "Dismiss", "Stop", "Close", "Turn off"])
        {
            if name_trimmed.eq_ignore_ascii_case(candidate.trim())
                && !entry.auto_id.eq_ignore_ascii_case("DismissButton")
            {
                return 25;
            }
        }
    }

    if entry.auto_id.eq_ignore_ascii_case("DismissButton") {
        if item.is_alarm_like() { 5 } else { 15 }
    } else {
        0
    }
}

fn try_invoke_in_open_windows(item: &NotificationItem, action: Option<&ToastActionButton>) -> bool {
    with_uia(|uia| {
        let mut best: Option<(i32, IUIAutomationElement)> = None;
        for hwnd in enum_shell_core_windows() {
            let Some(info) = inspect_core_window(uia, hwnd) else {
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

    let is_foreground = action.is_some_and(|b| {
        b.activation_type.is_empty() || b.activation_type.eq_ignore_ascii_case("foreground")
    });
    if is_foreground {
        return open_toast_app(&item.app_id);
    }

    if item.is_alarm_like()
        || action.is_some_and(|b| b.activation_type.eq_ignore_ascii_case("background"))
    {
        crate::launcher::open_notifications();
        let mut invoked = false;
        for _ in 0..12 {
            std::thread::sleep(Duration::from_millis(40));
            if try_invoke_in_open_windows(item, action) {
                invoked = true;
                std::thread::sleep(Duration::from_millis(60));
                break;
            }
        }
        crate::launcher::dismiss_active_popup();
        return invoked;
    }

    false
}
