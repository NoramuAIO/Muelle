//! Global low-level Windows key (`VK_LWIN` / `VK_RWIN`) hook that intercepts
//! bare Start-key taps to toggle Muelle's custom Start menu while preserving all
//! `Win+<key>` system shortcuts (`Win+E`, `Win+R`, `Win+Tab`, `Win+Shift+S`, ...).

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};

use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Input::KeyboardAndMouse::{
            GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
            SendInput, VIRTUAL_KEY, VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_LMENU, VK_LWIN,
            VK_MENU, VK_RETURN, VK_RIGHT, VK_RMENU, VK_RWIN, VK_SHIFT, VK_TAB, VK_UP,
        },
        WindowsAndMessaging::{
            CallNextHookEx, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT, LLKHF_ALTDOWN, LLKHF_INJECTED,
            PostMessageW, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_KEYDOWN,
            WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
        },
    },
};

/// Unassigned virtual key injected to mask a bare `Win` release from Explorer's Start trigger.
const VK_MASK_UNASSIGNED: u16 = 0xE8;

pub const ALT_TAB_STEP: usize = 1;
pub const ALT_TAB_NAV: usize = 2;
pub const ALT_TAB_COMMIT: usize = 3;
pub const ALT_TAB_CANCEL: usize = 4;

static HOOK_HANDLE: AtomicIsize = AtomicIsize::new(0);
static TARGET_HWND: AtomicIsize = AtomicIsize::new(0);
static TOGGLE_MSG: AtomicU32 = AtomicU32::new(0);
static ALT_TAB_MSG: AtomicU32 = AtomicU32::new(0);
static WIN_TAB_MSG: AtomicU32 = AtomicU32::new(0);
static INTERCEPT_ENABLED: AtomicBool = AtomicBool::new(false);
static ALT_TAB_ENABLED: AtomicBool = AtomicBool::new(false);
static WIN_TAB_ENABLED: AtomicBool = AtomicBool::new(false);
static ALT_TAB_ACTIVE: AtomicBool = AtomicBool::new(false);
static WIN_DOWN: AtomicBool = AtomicBool::new(false);
static COMBO_USED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AltTabOutcome {
    Pass,
    Swallow(usize, isize),
    PassAndPost(usize, isize),
}

#[derive(Default)]
struct AltTabTracker {
    enabled: bool,
    active: bool,
}

impl AltTabTracker {
    #[expect(
        clippy::too_many_arguments,
        reason = "Pure keyboard hook transition evaluator covers modifier flags explicitly"
    )]
    fn on_key(
        &mut self,
        vk: u16,
        is_down: bool,
        is_up: bool,
        injected: bool,
        alt_down: bool,
        ctrl_held: bool,
        win_held: bool,
        shift_held: bool,
    ) -> AltTabOutcome {
        if injected {
            return AltTabOutcome::Pass;
        }
        if !self.enabled {
            self.active = false;
            return AltTabOutcome::Pass;
        }
        let is_alt = vk == VK_LMENU.0 || vk == VK_RMENU.0 || vk == VK_MENU.0;
        if is_up && is_alt && self.active {
            self.active = false;
            return AltTabOutcome::PassAndPost(ALT_TAB_COMMIT, 0);
        }
        if is_down {
            if alt_down && !ctrl_held && !win_held {
                if vk == VK_TAB.0 {
                    self.active = true;
                    return AltTabOutcome::Swallow(ALT_TAB_STEP, isize::from(shift_held));
                }
                if self.active {
                    if vk == VK_LEFT.0 || vk == VK_RIGHT.0 || vk == VK_UP.0 || vk == VK_DOWN.0 {
                        return AltTabOutcome::Swallow(ALT_TAB_NAV, vk as isize);
                    }
                    if vk == VK_RETURN.0 {
                        self.active = false;
                        return AltTabOutcome::Swallow(ALT_TAB_COMMIT, 0);
                    }
                    if vk == VK_ESCAPE.0 {
                        self.active = false;
                        return AltTabOutcome::Swallow(ALT_TAB_CANCEL, 0);
                    }
                }
            } else if self.active && vk == VK_ESCAPE.0 {
                self.active = false;
                return AltTabOutcome::Swallow(ALT_TAB_CANCEL, 0);
            }
        }
        AltTabOutcome::Pass
    }
}

/// Enables or disables custom Alt+Tab interception at runtime.
pub fn set_alt_tab_enabled(enabled: bool) {
    ALT_TAB_ENABLED.store(enabled, Ordering::Release);
    if !enabled {
        ALT_TAB_ACTIVE.store(false, Ordering::Release);
    }
}

/// Synchronizes active switcher flag (e.g. when user clicks/cancels with mouse).
pub fn set_alt_tab_active(active: bool) {
    ALT_TAB_ACTIVE.store(active, Ordering::Release);
}

/// Configures the custom Alt+Tab window message delivered via the active keyboard hook.
pub fn configure_alt_tab(alt_tab_msg: u32, enabled: bool) {
    ALT_TAB_MSG.store(alt_tab_msg, Ordering::Release);
    set_alt_tab_enabled(enabled);
}

/// Enables or disables custom `Win+Tab` Task View interception at runtime.
pub fn set_win_tab_enabled(enabled: bool) {
    WIN_TAB_ENABLED.store(enabled, Ordering::Release);
    if !enabled && !INTERCEPT_ENABLED.load(Ordering::Acquire) {
        WIN_DOWN.store(false, Ordering::Release);
        COMBO_USED.store(false, Ordering::Release);
    }
}

/// Configures the custom `Win+Tab` Task View window message delivered via the hook.
pub fn configure_win_tab(win_tab_msg: u32, enabled: bool) {
    WIN_TAB_MSG.store(win_tab_msg, Ordering::Release);
    set_win_tab_enabled(enabled);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WinAction {
    Pass,
    SuppressAndToggle,
    SwallowAndPostWinTab,
}

#[derive(Default)]
struct WinKeyTracker {
    enabled: bool,
    win_tab_enabled: bool,
    win_down: bool,
    combo_used: bool,
}

impl WinKeyTracker {
    fn on_key(
        &mut self,
        vk: u16,
        is_down: bool,
        is_up: bool,
        injected: bool,
        modifier_held: bool,
    ) -> WinAction {
        if injected {
            return WinAction::Pass;
        }
        if !self.enabled && !self.win_tab_enabled {
            self.win_down = false;
            self.combo_used = false;
            return WinAction::Pass;
        }
        let is_win = vk == VK_LWIN.0 || vk == VK_RWIN.0;
        if is_win {
            if is_down {
                if !self.win_down {
                    self.win_down = true;
                    self.combo_used = modifier_held;
                }
                return WinAction::Pass;
            }
            if is_up {
                let lone = self.enabled && self.win_down && !self.combo_used;
                self.win_down = false;
                self.combo_used = false;
                return if lone {
                    WinAction::SuppressAndToggle
                } else {
                    WinAction::Pass
                };
            }
            return WinAction::Pass;
        }
        if self.win_down && is_down {
            self.combo_used = true;
            if self.win_tab_enabled && vk == VK_TAB.0 && !modifier_held {
                return WinAction::SwallowAndPostWinTab;
            }
        }
        WinAction::Pass
    }
}

/// Enables or disables Windows-key interception at runtime (no hook reinstall needed).
pub fn set_enabled(enabled: bool) {
    INTERCEPT_ENABLED.store(enabled, Ordering::Release);
    if !enabled && !WIN_TAB_ENABLED.load(Ordering::Acquire) {
        WIN_DOWN.store(false, Ordering::Release);
        COMBO_USED.store(false, Ordering::Release);
    }
}

/// Owned `WH_KEYBOARD_LL` registration; unhooks cleanly on drop.
pub struct WinkeyHook {
    hook: HHOOK,
}

impl WinkeyHook {
    /// Installs the Windows-key hook on the current UI message-loop thread.
    #[must_use]
    pub fn install(target: HWND, toggle_msg: u32, enabled: bool) -> Option<Self> {
        TARGET_HWND.store(target.0 as isize, Ordering::Release);
        TOGGLE_MSG.store(toggle_msg, Ordering::Release);
        set_enabled(enabled);
        // SAFETY: Registers a low-level keyboard hook processed by the UI message loop.
        let hook = unsafe {
            let module = GetModuleHandleW(None).ok().map(Into::into);
            SetWindowsHookExW(WH_KEYBOARD_LL, Some(low_level_keyboard_proc), module, 0).ok()?
        };
        HOOK_HANDLE.store(hook.0 as isize, Ordering::Release);
        Some(Self { hook })
    }
}

impl Drop for WinkeyHook {
    fn drop(&mut self) {
        HOOK_HANDLE.store(0, Ordering::Release);
        TARGET_HWND.store(0, Ordering::Release);
        // SAFETY: Matches the hook handle returned by `SetWindowsHookExW`.
        unsafe {
            let _ = UnhookWindowsHookEx(self.hook);
        }
    }
}

fn modifier_held() -> bool {
    // SAFETY: Read-only key state checks.
    unsafe {
        GetAsyncKeyState(i32::from(VK_CONTROL.0)) < 0
            || GetAsyncKeyState(i32::from(VK_MENU.0)) < 0
            || GetAsyncKeyState(i32::from(VK_SHIFT.0)) < 0
    }
}

fn send_mask_key() {
    let inputs = [
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(VK_MASK_UNASSIGNED),
                    wScan: 0,
                    dwFlags: Default::default(),
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(VK_MASK_UNASSIGNED),
                    wScan: 0,
                    dwFlags: KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        },
    ];
    // SAFETY: Well-formed INPUT slice for a harmless unassigned virtual key tap.
    unsafe {
        let _ = SendInput(&inputs, size_of::<INPUT>() as i32);
    }
}

unsafe extern "system" fn low_level_keyboard_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let hook = HHOOK(HOOK_HANDLE.load(Ordering::Relaxed) as *mut _);
    if code != HC_ACTION as i32 || lparam.0 == 0 {
        // SAFETY: Standard Win32 hook forwarding.
        return unsafe { CallNextHookEx(Some(hook), code, wparam, lparam) };
    }
    // SAFETY: `lparam` points to `KBDLLHOOKSTRUCT` when `code == HC_ACTION`.
    let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
    let msg = wparam.0 as u32;
    let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
    let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
    let injected = kb.flags.0 & LLKHF_INJECTED.0 != 0;

    let mut alt_state = AltTabTracker {
        enabled: ALT_TAB_ENABLED.load(Ordering::Acquire),
        active: ALT_TAB_ACTIVE.load(Ordering::Acquire),
    };
    let (alt_held, ctrl_held, win_held, shift_held) = unsafe {
        (
            (kb.flags.0 & LLKHF_ALTDOWN.0) != 0 || GetAsyncKeyState(i32::from(VK_MENU.0)) < 0,
            GetAsyncKeyState(i32::from(VK_CONTROL.0)) < 0,
            GetAsyncKeyState(i32::from(VK_LWIN.0)) < 0
                || GetAsyncKeyState(i32::from(VK_RWIN.0)) < 0,
            GetAsyncKeyState(i32::from(VK_SHIFT.0)) < 0,
        )
    };
    let alt_outcome = alt_state.on_key(
        kb.vkCode as u16,
        is_down,
        is_up,
        injected,
        alt_held,
        ctrl_held,
        win_held,
        shift_held,
    );
    ALT_TAB_ACTIVE.store(alt_state.active, Ordering::Release);
    match alt_outcome {
        AltTabOutcome::Swallow(kind, param) => {
            let target = TARGET_HWND.load(Ordering::Acquire);
            let msg_id = ALT_TAB_MSG.load(Ordering::Acquire);
            if target != 0 && msg_id != 0 {
                // SAFETY: Asynchronous notification onto main UI thread.
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(target as *mut _)),
                        msg_id,
                        WPARAM(kind),
                        LPARAM(param),
                    );
                }
            }
            return LRESULT(1);
        }
        AltTabOutcome::PassAndPost(kind, param) => {
            let target = TARGET_HWND.load(Ordering::Acquire);
            let msg_id = ALT_TAB_MSG.load(Ordering::Acquire);
            if target != 0 && msg_id != 0 {
                // SAFETY: Asynchronous commit/close notification onto main UI thread.
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(target as *mut _)),
                        msg_id,
                        WPARAM(kind),
                        LPARAM(param),
                    );
                }
            }
        }
        AltTabOutcome::Pass => {}
    }

    let mut state = WinKeyTracker {
        enabled: INTERCEPT_ENABLED.load(Ordering::Acquire),
        win_tab_enabled: WIN_TAB_ENABLED.load(Ordering::Acquire),
        win_down: WIN_DOWN.load(Ordering::Acquire),
        combo_used: COMBO_USED.load(Ordering::Acquire),
    };
    let mod_held = if is_down { modifier_held() } else { false };
    let action = state.on_key(kb.vkCode as u16, is_down, is_up, injected, mod_held);
    WIN_DOWN.store(state.win_down, Ordering::Release);
    COMBO_USED.store(state.combo_used, Ordering::Release);

    match action {
        WinAction::SuppressAndToggle => {
            send_mask_key();
            let target = TARGET_HWND.load(Ordering::Acquire);
            let toggle_msg = TOGGLE_MSG.load(Ordering::Acquire);
            if target != 0 && toggle_msg != 0 {
                // SAFETY: Asynchronous notification onto the main UI message loop.
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(target as *mut _)),
                        toggle_msg,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }
        WinAction::SwallowAndPostWinTab => {
            send_mask_key();
            let target = TARGET_HWND.load(Ordering::Acquire);
            let win_tab_msg = WIN_TAB_MSG.load(Ordering::Acquire);
            if target != 0 && win_tab_msg != 0 {
                // SAFETY: Asynchronous Win+Tab toggle notification onto main UI loop.
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(target as *mut _)),
                        win_tab_msg,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
            return LRESULT(1);
        }
        WinAction::Pass => {}
    }
    // Always forward key-up cleanly after mask injection so Windows never sticks the Win modifier.
    // SAFETY: Standard Win32 hook forwarding.
    unsafe { CallNextHookEx(Some(hook), code, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use windows::Win32::UI::Input::KeyboardAndMouse::{VK_LWIN, VK_RWIN};

    use super::{WinAction, WinKeyTracker};

    #[test]
    fn winkey_state_machine_triggers_only_on_lone_win_tap() {
        let mut tracker = WinKeyTracker {
            enabled: true,
            ..Default::default()
        };

        // Bare Left-Win down then up triggers Muelle Start.
        assert_eq!(
            tracker.on_key(VK_LWIN.0, true, false, false, false),
            WinAction::Pass
        );
        assert_eq!(
            tracker.on_key(VK_LWIN.0, false, true, false, false),
            WinAction::SuppressAndToggle
        );

        // Bare Right-Win tap also triggers Muelle Start.
        assert_eq!(
            tracker.on_key(VK_RWIN.0, true, false, false, false),
            WinAction::Pass
        );
        assert_eq!(
            tracker.on_key(VK_RWIN.0, false, true, false, false),
            WinAction::SuppressAndToggle
        );

        // Win + E shortcut must NOT trigger Start.
        assert_eq!(
            tracker.on_key(VK_LWIN.0, true, false, false, false),
            WinAction::Pass
        );
        assert_eq!(
            tracker.on_key(u16::from(b'E'), true, false, false, false),
            WinAction::Pass
        );
        assert_eq!(
            tracker.on_key(u16::from(b'E'), false, true, false, false),
            WinAction::Pass
        );
        assert_eq!(
            tracker.on_key(VK_LWIN.0, false, true, false, false),
            WinAction::Pass
        );

        // Ctrl+Win or Shift+Win held before Win down passes through.
        assert_eq!(
            tracker.on_key(VK_LWIN.0, true, false, false, true),
            WinAction::Pass
        );
        assert_eq!(
            tracker.on_key(VK_LWIN.0, false, true, false, false),
            WinAction::Pass
        );

        // Injected events and disabled tracker pass cleanly.
        assert_eq!(
            tracker.on_key(VK_LWIN.0, true, false, true, false),
            WinAction::Pass
        );
        tracker.enabled = false;
        assert_eq!(
            tracker.on_key(VK_LWIN.0, true, false, false, false),
            WinAction::Pass
        );
        assert_eq!(
            tracker.on_key(VK_LWIN.0, false, true, false, false),
            WinAction::Pass
        );
    }

    #[test]
    fn win_tab_intercepts_when_enabled_without_triggering_start() {
        use windows::Win32::UI::Input::KeyboardAndMouse::{VK_LWIN, VK_TAB};

        let mut tracker = WinKeyTracker {
            enabled: true,
            win_tab_enabled: true,
            ..Default::default()
        };
        assert_eq!(
            tracker.on_key(VK_LWIN.0, true, false, false, false),
            WinAction::Pass
        );
        assert_eq!(
            tracker.on_key(VK_TAB.0, true, false, false, false),
            WinAction::SwallowAndPostWinTab
        );
        assert_eq!(
            tracker.on_key(VK_TAB.0, false, true, false, false),
            WinAction::Pass
        );
        // Releasing Win after Win+Tab must not toggle Start Menu.
        assert_eq!(
            tracker.on_key(VK_LWIN.0, false, true, false, false),
            WinAction::Pass
        );

        // Ctrl+Win+Tab or modifier held does not hijack.
        assert_eq!(
            tracker.on_key(VK_LWIN.0, true, false, false, false),
            WinAction::Pass
        );
        assert_eq!(
            tracker.on_key(VK_TAB.0, true, false, false, true),
            WinAction::Pass
        );
        assert_eq!(
            tracker.on_key(VK_LWIN.0, false, true, false, false),
            WinAction::Pass
        );
    }

    #[test]
    fn alt_tab_state_machine_steps_navigates_and_commits_without_sticking_alt() {
        use super::{
            ALT_TAB_CANCEL, ALT_TAB_COMMIT, ALT_TAB_NAV, ALT_TAB_STEP, AltTabOutcome, AltTabTracker,
        };
        use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_LMENU, VK_RIGHT, VK_TAB};

        let mut tracker = AltTabTracker {
            enabled: true,
            active: false,
        };

        // Alt+Tab initiates switcher and swallows Tab.
        assert_eq!(
            tracker.on_key(VK_TAB.0, true, false, false, true, false, false, false),
            AltTabOutcome::Swallow(ALT_TAB_STEP, 0)
        );
        assert!(tracker.active);

        // Alt+Shift+Tab steps backward cleanly.
        assert_eq!(
            tracker.on_key(VK_TAB.0, true, false, false, true, false, false, true),
            AltTabOutcome::Swallow(ALT_TAB_STEP, 1)
        );

        // Arrow navigation while switcher is open.
        assert_eq!(
            tracker.on_key(VK_RIGHT.0, true, false, false, true, false, false, false),
            AltTabOutcome::Swallow(ALT_TAB_NAV, VK_RIGHT.0 as isize)
        );

        // Releasing Alt posts COMMIT AND passes the Alt-up event to Windows.
        assert_eq!(
            tracker.on_key(VK_LMENU.0, false, true, false, false, false, false, false),
            AltTabOutcome::PassAndPost(ALT_TAB_COMMIT, 0)
        );
        assert!(!tracker.active);

        // Esc cancels active switcher cleanly.
        assert_eq!(
            tracker.on_key(VK_TAB.0, true, false, false, true, false, false, false),
            AltTabOutcome::Swallow(ALT_TAB_STEP, 0)
        );
        assert_eq!(
            tracker.on_key(VK_ESCAPE.0, true, false, false, true, false, false, false),
            AltTabOutcome::Swallow(ALT_TAB_CANCEL, 0)
        );
        assert!(!tracker.active);

        // Win+Alt+Tab / Ctrl+Alt+Tab / disabled tracker never hijack.
        assert_eq!(
            tracker.on_key(VK_TAB.0, true, false, false, true, true, false, false),
            AltTabOutcome::Pass
        );
        assert_eq!(
            tracker.on_key(VK_TAB.0, true, false, false, true, false, true, false),
            AltTabOutcome::Pass
        );
    }
}
