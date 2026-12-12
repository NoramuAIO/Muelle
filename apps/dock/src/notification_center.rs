//! Muelle Notification, Clock, Calendar & Focus Center.
//!
//! Draws a top-right DirectComposition glass flyout anchored cleanly under the
//! menu bar clock/bell, showing recent Windows toast notifications (read safely
//! in the background via snapshot), an interactive monthly calendar grid, and
//! a countdown Focus timer.

use std::{
    cell::Cell,
    sync::atomic::{AtomicIsize, Ordering},
    thread,
};

use anyhow::Result;
use chrono::{DateTime, Datelike, Local};
use muelle_core::calendar::{FocusState, FocusTimer, WeekStart, month_grid, shift_month};
use muelle_shell::{
    apps,
    notifications::{self, NotificationItem, NotificationState},
    system::accent_color,
};
use windows::{
    UI::{
        Color,
        Composition::{
            Compositor, ContainerVisual, Desktop::DesktopWindowTarget, VisualCollection,
        },
    },
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Dwm::{DWMWA_USE_HOSTBACKDROPBRUSH, DwmSetWindowAttribute},
        System::{LibraryLoader::GetModuleHandleW, WinRT::Composition::ICompositorDesktopInterop},
        UI::{
            Input::KeyboardAndMouse::{
                GetCapture, ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE,
            },
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetForegroundWindow,
                HWND_TOPMOST, IDC_ARROW, LoadCursorW, MA_NOACTIVATE, PostMessageW, RegisterClassW,
                SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetForegroundWindow,
                SetWindowPos, ShowWindow, WA_INACTIVE, WM_ACTIVATE, WM_APP, WM_CAPTURECHANGED,
                WM_CHAR, WM_CLOSE, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN,
                WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_SETCURSOR,
                WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
                WS_EX_TOPMOST, WS_POPUP,
            },
        },
    },
    core::{BOOL, Interface, w},
};
use windows_numerics::{Vector2, Vector3};

use crate::{
    appearance::Look,
    cursor::{HoverCursor, clip_to, handle_set_cursor, set_zones},
    gfx::{Gfx, Ink},
    scene::Theme,
    strings,
};

pub(crate) const POPUP_EVENT: u32 = WM_APP + 120;
pub(crate) const NOTIFS_READY: u32 = WM_APP + 121;
// Must not collide with `app::weather::TIMER` (21) or `app::clock_widget::TIMER` (27) on `App::input`.
pub(crate) const FOCUS_TIMER: usize = 28;

pub(crate) const ACTION_CLOSE: isize = -1;
const ACTION_CANCEL_PRESS: isize = -2;
const ACTION_PRESS_FLAG: isize = -16;

thread_local! {
    static RELEASING_CAPTURE: Cell<bool> = const { Cell::new(false) };
}

fn release_capture() {
    RELEASING_CAPTURE.with(|flag| flag.set(true));
    // SAFETY: Paired on UI thread so internal ReleaseCapture does not emit synthetic capture-loss cancel.
    unsafe {
        let _ = ReleaseCapture();
    }
    RELEASING_CAPTURE.with(|flag| flag.set(false));
}

const PANEL_WIDTH: f32 = 344.0;
const PANEL_RADIUS: f32 = 18.0;
const PANEL_GAP: f32 = 10.0;
const SCREEN_MARGIN: f32 = 12.0;
const BAR_GAP: f32 = 8.0;
const ITEM_HEIGHT: f32 = 70.0;
const ITEM_GAP: f32 = 8.0;
const HEADER_HEIGHT: f32 = 48.0;
const DND_BANNER_HEIGHT: f32 = 54.0;
const FOOTER_HEIGHT: f32 = 34.0;
const MAX_LIST_HEIGHT: f32 = 280.0;
const WHEEL_STEP: f32 = 36.0;

static MAIN_WINDOW: AtomicIsize = AtomicIsize::new(0);

/// Sets the dock message HWND that receives deferred popup and snapshot events.
pub(crate) fn set_main_window(hwnd: HWND) {
    MAIN_WINDOW.store(hwnd.0 as isize, Ordering::Release);
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CenterConfig {
    pub show_notifications: bool,
    pub show_calendar: bool,
    pub show_focus: bool,
    pub week_start: WeekStart,
    pub width_px: f32,
    pub corner_radius_px: f32,
    pub max_notifications: usize,
}

impl Default for CenterConfig {
    fn default() -> Self {
        Self {
            show_notifications: true,
            show_calendar: true,
            show_focus: true,
            week_start: WeekStart::Monday,
            width_px: PANEL_WIDTH,
            corner_radius_px: PANEL_RADIUS,
            max_notifications: 12,
        }
    }
}

impl From<&muelle_config::Config> for CenterConfig {
    fn from(config: &muelle_config::Config) -> Self {
        Self {
            show_notifications: config.notification_center_show_notifications,
            show_calendar: config.notification_center_show_calendar,
            show_focus: config.notification_center_show_focus,
            week_start: match config.notification_center_week_start {
                muelle_config::WeekStart::Sunday => WeekStart::Sunday,
                muelle_config::WeekStart::Monday => WeekStart::Monday,
            },
            ..Self::default()
        }
    }
}

impl CenterConfig {
    #[must_use]
    pub fn from_configs(
        config: &muelle_config::Config,
        detailed: &muelle_config::CalendarDetailedConfig,
    ) -> Self {
        let mut base = Self::from(config);
        base.show_notifications =
            config.notification_center_show_notifications && detailed.show_notifications;
        base.show_calendar = config.notification_center_show_calendar && detailed.show_calendar;
        base.show_focus = config.notification_center_show_focus && detailed.show_focus;
        base.width_px = detailed.width_px;
        base.corner_radius_px = detailed.corner_radius_px;
        base.max_notifications = detailed.max_notifications;
        base
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CenterAction {
    ToggleDnd,
    ClearAll,
    OpenSettings,
    DismissItem(i64),
    InvokeAction(i64, usize),
    DismissEmpty,
    JumpToday,
    PrevMonth,
    NextMonth,
    FocusMinus,
    FocusPlus,
    FocusToggle,
    FocusReset,
}

#[derive(Clone, Debug)]
struct HitZone {
    rect: RECT,
    action: CenterAction,
    scrollable: bool,
}

/// Pure geometry and hit targets for Notification Center, testable without HWND/Gfx.
#[derive(Clone, Debug)]
pub struct CenterLayout {
    pub bounds: RECT,
    pub notif_panel: Option<RECT>,
    pub calendar_panel: Option<RECT>,
    pub list_viewport: Option<RECT>,
    pub scroll_max: f32,
    hits: Vec<HitZone>,
    notif_items: Vec<(usize, RECT)>,
    notif_actions: Vec<(usize, usize, RECT)>,
    focus_bar: Option<RECT>,
    calendar_top: f32,
}

impl CenterLayout {
    #[must_use]
    pub fn compute(
        screen: RECT,
        bar_bounds: RECT,
        scale: f32,
        cfg: &CenterConfig,
        item_count: usize,
        dnd: bool,
        timer_running_or_paused: bool,
    ) -> Self {
        let counts = vec![0usize; item_count];
        Self::compute_for_actions(
            screen,
            bar_bounds,
            scale,
            cfg,
            &counts,
            dnd,
            timer_running_or_paused,
        )
    }

    #[must_use]
    pub fn compute_for_actions(
        screen: RECT,
        bar_bounds: RECT,
        scale: f32,
        cfg: &CenterConfig,
        action_counts: &[usize],
        dnd: bool,
        timer_running_or_paused: bool,
    ) -> Self {
        let item_count = action_counts.len();
        let px = |v: f32| (v * scale).round();
        let pxi = |v: f32| px(v) as i32;
        let width_px = (cfg.width_px * scale)
            .min(((screen.right - screen.left) as f32 - 2.0 * SCREEN_MARGIN * scale).max(200.0))
            .round();
        let width = width_px as i32;
        let pad = px(16.0);
        let max_total_h =
            ((screen.bottom - bar_bounds.bottom) as f32 - 2.0 * SCREEN_MARGIN * scale).max(220.0);

        let mut hits = Vec::new();
        let mut notif_items = Vec::new();
        let mut notif_actions = Vec::new();
        let mut cursor_y = 0.0f32;

        let mut list_viewport = None;
        let mut scroll_max = 0.0;

        let has_bottom = cfg.show_calendar || cfg.show_focus;
        let show_top = cfg.show_notifications || !has_bottom;

        let cal_section_h = if cfg.show_calendar {
            px(44.0 + 38.0 + 26.0 + 6.0 * 32.0 + 12.0)
        } else {
            0.0
        };
        let focus_section_h = if cfg.show_focus { px(52.0) } else { 0.0 };
        let bottom_h = if has_bottom {
            (cal_section_h + focus_section_h).round()
        } else {
            0.0
        };
        let gap_between = if show_top && has_bottom {
            px(PANEL_GAP)
        } else {
            0.0
        };

        let notif_panel = if show_top {
            let max_notif_h = (max_total_h - bottom_h - gap_between).max(px(140.0));
            let header_h = px(HEADER_HEIGHT);
            let dnd_h = if dnd { px(DND_BANNER_HEIGHT) } else { 0.0 };
            let footer_h = px(FOOTER_HEIGHT);
            let empty_h = if item_count == 0 { px(48.0) } else { 0.0 };
            let list_content_h = if item_count == 0 {
                empty_h
            } else {
                let item_h = px(ITEM_HEIGHT);
                let extra_h = px(34.0);
                let item_gap = px(ITEM_GAP);
                let sum_items: f32 = action_counts
                    .iter()
                    .map(|&n| if n > 0 { item_h + extra_h } else { item_h })
                    .sum();
                sum_items + item_count.saturating_sub(1) as f32 * item_gap
            };
            let avail_for_list = (max_notif_h - header_h - dnd_h - footer_h - px(10.0))
                .min(px(MAX_LIST_HEIGHT))
                .max(px(48.0));
            let viewport_h = list_content_h.min(avail_for_list).round();
            if list_content_h > viewport_h {
                scroll_max = (list_content_h - viewport_h).max(0.0);
            }
            let panel_h = (header_h + dnd_h + viewport_h + footer_h + px(10.0)).round();

            // Header controls: DND button & Clear All pill on top right.
            let dnd_w = px(30.0);
            let dnd_h_btn = px(26.0);
            let clear_w = px(88.0);
            let clear_x = width_px - pad - clear_w;
            let dnd_x = clear_x - px(8.0) - dnd_w;
            let btn_y = (header_h - dnd_h_btn) / 2.0;

            hits.push(HitZone {
                rect: rect_f(dnd_x, btn_y, dnd_w, dnd_h_btn),
                action: CenterAction::ToggleDnd,
                scrollable: false,
            });
            hits.push(HitZone {
                rect: rect_f(clear_x, btn_y, clear_w, dnd_h_btn),
                action: CenterAction::ClearAll,
                scrollable: false,
            });

            let list_top = header_h + dnd_h;
            list_viewport = Some(rect_f(0.0, list_top, width_px, viewport_h));
            if item_count > 0 {
                let item_h = px(ITEM_HEIGHT);
                let extra_h = px(34.0);
                let item_gap = px(ITEM_GAP);
                let close_side = px(22.0);
                let mut iy = 0.0f32;
                for (index, &n_actions) in action_counts.iter().enumerate() {
                    let act_n = n_actions.min(3);
                    let card_h = if act_n > 0 { item_h + extra_h } else { item_h };
                    notif_items.push((index, rect_f(pad, iy, width_px - 2.0 * pad, card_h)));
                    let cx = width_px - pad - px(8.0) - close_side;
                    let cy = iy + px(8.0);
                    hits.push(HitZone {
                        rect: rect_f(cx, cy, close_side, close_side),
                        action: CenterAction::DismissItem(index as i64),
                        scrollable: true,
                    });
                    if act_n > 0 {
                        let inner_x = pad + px(12.0);
                        let inner_w = (width_px - 2.0 * pad - px(24.0)).max(60.0);
                        let gap = px(6.0);
                        let btn_w =
                            ((inner_w - gap * (act_n as f32 - 1.0)) / act_n as f32).max(32.0);
                        let btn_h = px(26.0);
                        let btn_y = iy + card_h - px(10.0) - btn_h;
                        for act_idx in 0..act_n {
                            let bx = inner_x + act_idx as f32 * (btn_w + gap);
                            let rect = rect_f(bx, btn_y, btn_w, btn_h);
                            notif_actions.push((index, act_idx, rect));
                            hits.push(HitZone {
                                rect,
                                action: CenterAction::InvokeAction(index as i64, act_idx),
                                scrollable: true,
                            });
                        }
                    }
                    iy += card_h + item_gap;
                }
            }

            let footer_top = list_top + viewport_h + px(2.0);
            hits.push(HitZone {
                rect: rect_f(pad, footer_top, px(170.0), footer_h),
                action: CenterAction::OpenSettings,
                scrollable: false,
            });

            cursor_y = panel_h;
            Some(RECT {
                left: 0,
                top: 0,
                right: width,
                bottom: panel_h as i32,
            })
        } else {
            None
        };

        let mut calendar_top = 0.0f32;
        let mut focus_bar = None;
        let calendar_panel = if has_bottom {
            let panel_top = cursor_y + gap_between;
            calendar_top = panel_top;
            let mut local_y = panel_top;
            if cfg.show_calendar {
                let today_h = px(44.0);
                hits.push(HitZone {
                    rect: rect_f(
                        pad,
                        local_y + px(4.0),
                        width_px - 2.0 * pad,
                        today_h - px(8.0),
                    ),
                    action: CenterAction::JumpToday,
                    scrollable: false,
                });
                local_y += today_h;

                let nav_h = px(38.0);
                let nav_side = px(28.0);
                let nav_y = local_y + (nav_h - nav_side) / 2.0;
                let next_x = width_px - pad - nav_side;
                let prev_x = next_x - px(6.0) - nav_side;
                hits.push(HitZone {
                    rect: rect_f(prev_x, nav_y, nav_side, nav_side),
                    action: CenterAction::PrevMonth,
                    scrollable: false,
                });
                hits.push(HitZone {
                    rect: rect_f(next_x, nav_y, nav_side, nav_side),
                    action: CenterAction::NextMonth,
                    scrollable: false,
                });
                local_y += nav_h + px(26.0 + 6.0 * 32.0 + 12.0);
            }
            if cfg.show_focus {
                let bar_rect = rect_f(0.0, local_y, width_px, focus_section_h);
                focus_bar = Some(bar_rect);
                let btn_side = px(28.0);
                let btn_y = local_y + (focus_section_h - btn_side) / 2.0;
                if timer_running_or_paused {
                    let reset_x = pad + px(72.0);
                    hits.push(HitZone {
                        rect: rect_f(reset_x, btn_y, btn_side, btn_side),
                        action: CenterAction::FocusReset,
                        scrollable: false,
                    });
                } else {
                    let minus_x = pad;
                    let plus_x = pad + btn_side + px(74.0);
                    hits.push(HitZone {
                        rect: rect_f(minus_x, btn_y, btn_side, btn_side),
                        action: CenterAction::FocusMinus,
                        scrollable: false,
                    });
                    hits.push(HitZone {
                        rect: rect_f(plus_x, btn_y, btn_side, btn_side),
                        action: CenterAction::FocusPlus,
                        scrollable: false,
                    });
                }
                let toggle_w = px(96.0);
                let toggle_h = px(30.0);
                let toggle_x = width_px - pad - toggle_w;
                let toggle_y = local_y + (focus_section_h - toggle_h) / 2.0;
                hits.push(HitZone {
                    rect: rect_f(toggle_x, toggle_y, toggle_w, toggle_h),
                    action: CenterAction::FocusToggle,
                    scrollable: false,
                });
                local_y += focus_section_h;
            }
            cursor_y = local_y;
            Some(RECT {
                left: 0,
                top: panel_top.round() as i32,
                right: width,
                bottom: local_y.round() as i32,
            })
        } else {
            None
        };

        let height = cursor_y.ceil() as i32;
        let right = (screen.right - pxi(SCREEN_MARGIN)).max(screen.left + width);
        let left = (right - width).max(screen.left);
        let top = (bar_bounds.bottom + pxi(BAR_GAP))
            .clamp(screen.top, (screen.bottom - height).max(screen.top));
        Self {
            bounds: RECT {
                left,
                top,
                right: left + width,
                bottom: top + height,
            },
            notif_panel,
            calendar_panel,
            list_viewport,
            scroll_max,
            hits,
            notif_items,
            notif_actions,
            focus_bar,
            calendar_top,
        }
    }

    /// Hit-tests `point` (window-local coordinates), taking active notification scroll into account.
    #[must_use]
    pub fn hit(
        &self,
        point: POINT,
        scroll_offset: f32,
        items: &[NotificationItem],
    ) -> Option<CenterAction> {
        for zone in &self.hits {
            if zone.scrollable {
                let Some(vp) = self.list_viewport else {
                    continue;
                };
                if !contains(vp, point) {
                    continue;
                }
                let shifted = RECT {
                    left: zone.rect.left,
                    top: vp.top + zone.rect.top - scroll_offset.round() as i32,
                    right: zone.rect.right,
                    bottom: vp.top + zone.rect.bottom - scroll_offset.round() as i32,
                };
                if contains(shifted, point) {
                    match zone.action {
                        CenterAction::DismissItem(index) => {
                            if let Some(item) = items.get(index as usize) {
                                return Some(CenterAction::DismissItem(item.id));
                            }
                        }
                        CenterAction::InvokeAction(index, action_idx) => {
                            if let Some(item) = items.get(index as usize) {
                                return Some(CenterAction::InvokeAction(item.id, action_idx));
                            }
                        }
                        _ => {}
                    }
                }
            } else if contains(zone.rect, point) {
                return Some(zone.action);
            }
        }
        None
    }

    /// Resolves press + release coordinates against panel bounds without dismissing on interior misses.
    #[must_use]
    pub fn resolve_release(
        &self,
        pressed: Option<CenterAction>,
        pressed_empty: bool,
        point: POINT,
        scroll_offset: f32,
        items: &[NotificationItem],
    ) -> Option<CenterAction> {
        let hit = self.hit(point, scroll_offset, items);
        if let Some(action) = pressed {
            return (hit == Some(action)).then_some(action);
        }
        let inside_panel = self.notif_panel.is_some_and(|r| contains(r, point))
            || self.calendar_panel.is_some_and(|r| contains(r, point));
        (pressed_empty && hit.is_none() && !inside_panel).then_some(CenterAction::DismissEmpty)
    }
}

/// Interactive window and state for Muelle's Notification, Calendar & Focus Center.
pub struct NotificationCenter {
    hwnd: HWND,
    target: DesktopWindowTarget,
    previous: HWND,
    pub screen: RECT,
    pub bar_bounds: RECT,
    pub scale: f32,
    pub look: Look,
    pub cfg: CenterConfig,
    raw_items: Vec<NotificationItem>,
    view_year: i32,
    view_month: u8,
    scroll_offset: f32,
    scroll_visual: Option<ContainerVisual>,
    pressed: Option<CenterAction>,
    pressed_empty: bool,
    layout: CenterLayout,
}

impl NotificationCenter {
    #[expect(
        clippy::too_many_arguments,
        reason = "Window opening takes display geometry, config, and live state"
    )]
    pub fn open(
        gfx: &Gfx,
        screen: RECT,
        bar_bounds: RECT,
        scale: f32,
        look: Look,
        cfg: CenterConfig,
        state: &NotificationState,
        timer: &FocusTimer,
    ) -> Result<Self> {
        let now = Local::now();
        let view_year = now.year();
        let view_month = now.month() as u8;
        let running = matches!(timer.state(), FocusState::Running | FocusState::Paused);
        let layout = CenterLayout::compute(screen, bar_bounds, scale, &cfg, 0, state.dnd, running);
        let hwnd = create_window(layout.bounds)?;
        // SAFETY: `self` owns the window handle and releases target on Drop.
        let target = unsafe {
            let enable = BOOL::from(true);
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_HOSTBACKDROPBRUSH,
                (&raw const enable).cast(),
                size_of::<BOOL>() as u32,
            );
            gfx.compositor
                .cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(hwnd, true)?
        };
        let mut center = Self {
            hwnd,
            target,
            previous: HWND::default(),
            screen,
            bar_bounds,
            scale,
            look,
            cfg,
            raw_items: Vec::new(),
            view_year,
            view_month,
            scroll_offset: 0.0,
            scroll_visual: None,
            pressed: None,
            pressed_empty: false,
            layout,
        };
        center.rebuild(gfx, state, timer)?;
        center.show();
        if cfg.show_notifications {
            spawn_notifications_reader(hwnd);
        }
        Ok(center)
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    fn show(&mut self) {
        // SAFETY: Show without focus activation flicker, then take focus without idle SetCapture
        // so WM_SETCURSOR tracks zones accurately and outside clicks trigger WA_INACTIVE cleanly.
        unsafe {
            self.previous = GetForegroundWindow();
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            let _ = SetForegroundWindow(self.hwnd);
            if GetForegroundWindow() == self.hwnd {
                let _ = SetFocus(Some(self.hwnd));
            }
        }
        crate::cursor::refresh(self.hwnd);
    }

    pub fn refresh_backdrops(&self, gfx: &Gfx) -> Result<()> {
        gfx.refresh_backdrops(&self.target.Root()?.cast()?)?;
        Ok(())
    }

    pub fn set_items(
        &mut self,
        gfx: &Gfx,
        items: Vec<NotificationItem>,
        state: &NotificationState,
        timer: &FocusTimer,
    ) -> Result<()> {
        self.raw_items = items;
        self.rebuild(gfx, state, timer)
    }

    pub fn visible_items(&self, state: &NotificationState) -> Vec<NotificationItem> {
        let mut items = notifications::filter_visible(&self.raw_items, state);
        items.truncate(self.cfg.max_notifications.max(1));
        items
    }

    pub fn latest_arrival(&self) -> i64 {
        self.raw_items
            .iter()
            .map(|item| item.arrival_unix)
            .max()
            .unwrap_or(0)
    }

    #[must_use]
    pub fn find_item(&self, id: i64) -> Option<NotificationItem> {
        self.raw_items.iter().find(|item| item.id == id).cloned()
    }

    pub fn reload_async(&self) {
        spawn_notifications_reader(self.hwnd);
    }

    pub fn rebuild(
        &mut self,
        gfx: &Gfx,
        state: &NotificationState,
        timer: &FocusTimer,
    ) -> Result<()> {
        let visible = self.visible_items(state);
        let running = matches!(timer.state(), FocusState::Running | FocusState::Paused);
        let action_counts: Vec<usize> = visible.iter().map(|i| i.actions.len().min(3)).collect();
        let next_layout = CenterLayout::compute_for_actions(
            self.screen,
            self.bar_bounds,
            self.scale,
            &self.cfg,
            &action_counts,
            state.dnd,
            running,
        );
        self.scroll_offset = self.scroll_offset.clamp(0.0, next_layout.scroll_max);
        if self.layout.bounds != next_layout.bounds {
            let b = next_layout.bounds;
            // SAFETY: Resize/reposition our owned window without altering activation.
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    b.left,
                    b.top,
                    b.right - b.left,
                    b.bottom - b.top,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
        }
        self.layout = next_layout;
        let root = self.build_visuals(gfx, &visible, state, timer)?;
        self.target.SetRoot(&root)?;
        self.register_cursors();
        Ok(())
    }

    pub fn scroll(&mut self, delta: i16) -> Result<()> {
        if self.layout.scroll_max <= 0.0 || delta == 0 {
            return Ok(());
        }
        let step = -f32::from(delta) / 120.0 * WHEEL_STEP * self.scale;
        let next = (self.scroll_offset + step).clamp(0.0, self.layout.scroll_max);
        if (next - self.scroll_offset).abs() < 0.5 {
            return Ok(());
        }
        self.scroll_offset = next;
        if let Some(visual) = &self.scroll_visual {
            visual.SetOffset(Vector3 {
                X: 0.0,
                Y: -self.scroll_offset.round(),
                Z: 0.0,
            })?;
        }
        self.register_cursors();
        Ok(())
    }

    fn register_cursors(&self) {
        let mut zones = Vec::new();
        for z in &self.layout.hits {
            if !z.scrollable {
                zones.push((z.rect, HoverCursor::Hand));
            } else if let Some(vp) = self.layout.list_viewport {
                let shifted = RECT {
                    left: z.rect.left,
                    top: vp.top + z.rect.top - self.scroll_offset.round() as i32,
                    right: z.rect.right,
                    bottom: vp.top + z.rect.bottom - self.scroll_offset.round() as i32,
                };
                if let Some(c) = clip_to(shifted, vp) {
                    zones.push((c, HoverCursor::Hand));
                }
            }
        }
        set_zones(self.hwnd, zones);
    }

    pub fn shift_month(
        &mut self,
        gfx: &Gfx,
        delta: i32,
        state: &NotificationState,
        timer: &FocusTimer,
    ) -> Result<()> {
        let (y, m) = shift_month(self.view_year, self.view_month, delta);
        self.view_year = y;
        self.view_month = m;
        self.rebuild(gfx, state, timer)
    }

    pub fn jump_today(
        &mut self,
        gfx: &Gfx,
        state: &NotificationState,
        timer: &FocusTimer,
    ) -> Result<()> {
        let now = Local::now();
        self.view_year = now.year();
        self.view_month = now.month() as u8;
        self.rebuild(gfx, state, timer)
    }

    pub fn cancel_press(&mut self) {
        self.pressed = None;
        self.pressed_empty = false;
    }

    pub fn handle_press(&mut self, point: POINT, state: &NotificationState) {
        let visible = self.visible_items(state);
        self.pressed = self.layout.hit(point, self.scroll_offset, &visible);
        self.pressed_empty = self.pressed.is_none();
    }

    pub fn handle_release(
        &mut self,
        point: POINT,
        state: &NotificationState,
    ) -> Option<CenterAction> {
        let empty = std::mem::take(&mut self.pressed_empty);
        let pressed = self.pressed.take();
        let visible = self.visible_items(state);
        self.layout
            .resolve_release(pressed, empty, point, self.scroll_offset, &visible)
    }

    fn build_visuals(
        &mut self,
        gfx: &Gfx,
        visible: &[NotificationItem],
        state: &NotificationState,
        timer: &FocusTimer,
    ) -> Result<ContainerVisual> {
        let c = &gfx.compositor;
        let root = c.CreateContainerVisual()?;
        let layers = root.Children()?;
        let theme = Theme::new(self.look);
        let ink = if theme.light { Ink::Dark } else { Ink::Light };
        let px = |v: f32| (v * self.scale).round();
        let t = strings::text();
        let accent = accent_color().unwrap_or(if theme.light {
            [0, 103, 192]
        } else {
            [96, 205, 255]
        });
        let accent_color_rgba = Color {
            A: 245,
            R: accent[0],
            G: accent[1],
            B: accent[2],
        };
        let subtle_fill = if theme.light {
            Color {
                A: 20,
                R: 18,
                G: 22,
                B: 28,
            }
        } else {
            Color {
                A: 26,
                R: 255,
                G: 255,
                B: 255,
            }
        };
        let card_fill = if theme.light {
            Color {
                A: 14,
                R: 18,
                G: 22,
                B: 28,
            }
        } else {
            Color {
                A: 18,
                R: 255,
                G: 255,
                B: 255,
            }
        };

        self.scroll_visual = None;

        if let Some(nr) = self.layout.notif_panel {
            let nw = (nr.right - nr.left) as f32;
            let nh = (nr.bottom - nr.top) as f32;
            let panel = theme.panel(
                gfx,
                Vector2 { X: nw, Y: nh },
                px(self.cfg.corner_radius_px),
                self.scale,
            )?;
            layers.InsertAtTop(&panel)?;

            let pad = px(16.0);
            let header_h = px(HEADER_HEIGHT);
            let title = gfx.text_brush_fitted(
                t.notif_title,
                self.scale,
                14.5,
                true,
                ink,
                (nw - 2.0 * pad - px(134.0)).max(60.0),
            )?;
            add_sprite(
                c,
                &layers,
                &title.brush,
                (pad, (header_h - title.height) / 2.0),
                (title.width, title.height),
                0.96,
            )?;

            // DND & Clear buttons inside header
            for zone in &self.layout.hits {
                match zone.action {
                    CenterAction::ToggleDnd => {
                        let fill = if state.dnd {
                            accent_color_rgba
                        } else {
                            subtle_fill
                        };
                        add_rounded_box(c, &layers, zone.rect, px(8.0), fill)?;
                        let glyph_ink = if state.dnd && is_dark_rgb(accent) {
                            Ink::Light
                        } else {
                            ink
                        };
                        let g = gfx.glyph_brush(&[('\u{E708}', 0.85)], self.scale, glyph_ink)?;
                        let bw = (zone.rect.right - zone.rect.left) as f32;
                        let bh = (zone.rect.bottom - zone.rect.top) as f32;
                        add_sprite(
                            c,
                            &layers,
                            &g.brush,
                            (
                                zone.rect.left as f32 + (bw - g.width) / 2.0,
                                zone.rect.top as f32 + (bh - g.height) / 2.0,
                            ),
                            (g.width, g.height),
                            0.95,
                        )?;
                    }
                    CenterAction::ClearAll => {
                        add_rounded_box(c, &layers, zone.rect, px(8.0), subtle_fill)?;
                        let bw = (zone.rect.right - zone.rect.left) as f32;
                        let bh = (zone.rect.bottom - zone.rect.top) as f32;
                        let lbl = gfx.text_brush_fitted(
                            t.notif_clear_all,
                            self.scale,
                            11.0,
                            false,
                            ink,
                            bw - px(10.0),
                        )?;
                        add_sprite(
                            c,
                            &layers,
                            &lbl.brush,
                            (
                                zone.rect.left as f32 + (bw - lbl.width) / 2.0,
                                zone.rect.top as f32 + (bh - lbl.height) / 2.0,
                            ),
                            (lbl.width, lbl.height),
                            if visible.is_empty() { 0.38 } else { 0.92 },
                        )?;
                    }
                    _ => {}
                }
            }

            if state.dnd {
                let banner_top = header_h;
                let banner_rect =
                    rect_f(pad, banner_top, nw - 2.0 * pad, px(DND_BANNER_HEIGHT - 8.0));
                add_rounded_box(c, &layers, banner_rect, px(10.0), card_fill)?;
                let icon = gfx.glyph_brush(&[('\u{E708}', 0.85)], self.scale, ink)?;
                add_sprite(
                    c,
                    &layers,
                    &icon.brush,
                    (pad + px(10.0), banner_top + px(11.0)),
                    (icon.width, icon.height),
                    0.85,
                )?;
                let dnd_lbl = gfx.text_brush_fitted(
                    t.notif_dnd_on,
                    self.scale,
                    12.0,
                    true,
                    ink,
                    nw - 2.0 * pad - px(44.0),
                )?;
                add_sprite(
                    c,
                    &layers,
                    &dnd_lbl.brush,
                    (pad + px(34.0), banner_top + px(7.0)),
                    (dnd_lbl.width, dnd_lbl.height),
                    0.94,
                )?;
                let sub = gfx.text_brush_fitted(
                    t.notif_dnd_sub,
                    self.scale,
                    10.5,
                    false,
                    ink,
                    nw - 2.0 * pad - px(44.0),
                )?;
                add_sprite(
                    c,
                    &layers,
                    &sub.brush,
                    (pad + px(34.0), banner_top + px(25.0)),
                    (sub.width, sub.height),
                    0.65,
                )?;
            }

            if let Some(vp) = self.layout.list_viewport {
                let vw = (vp.right - vp.left) as f32;
                let vh = (vp.bottom - vp.top) as f32;
                let vp_container = c.CreateContainerVisual()?;
                vp_container.SetSize(Vector2 { X: vw, Y: vh })?;
                vp_container.SetOffset(Vector3 {
                    X: vp.left as f32,
                    Y: vp.top as f32,
                    Z: 0.0,
                })?;
                let clip_geo = c.CreateRectangleGeometry()?;
                clip_geo.SetSize(Vector2 { X: vw, Y: vh })?;
                vp_container.SetClip(&c.CreateGeometricClipWithGeometry(&clip_geo)?)?;

                let scroll_container = c.CreateContainerVisual()?;
                scroll_container.SetOffset(Vector3 {
                    X: 0.0,
                    Y: -self.scroll_offset.round(),
                    Z: 0.0,
                })?;
                let scroll_layers = scroll_container.Children()?;

                if visible.is_empty() {
                    let empty = gfx.text_brush_fitted(
                        t.notif_empty,
                        self.scale,
                        12.0,
                        false,
                        ink,
                        vw - 2.0 * pad,
                    )?;
                    add_sprite(
                        c,
                        &scroll_layers,
                        &empty.brush,
                        ((vw - empty.width) / 2.0, (vh - empty.height) / 2.0),
                        (empty.width, empty.height),
                        0.55,
                    )?;
                } else {
                    for (idx, rect) in &self.layout.notif_items {
                        let Some(item) = visible.get(*idx) else {
                            continue;
                        };
                        add_rounded_box(c, &scroll_layers, *rect, px(12.0), card_fill)?;
                        let ix = rect.left as f32 + px(12.0);
                        let iy = rect.top as f32;
                        let iw = (rect.right - rect.left) as f32 - px(44.0);
                        let icon_side = px(16.0).max(12.0) as u32;
                        let icon_img = if !item.app_id.is_empty() {
                            if item.app_id.contains('!') {
                                apps::cached_app_icon(
                                    &format!("shell:AppsFolder\\{}", item.app_id),
                                    icon_side,
                                )
                            } else {
                                None
                            }
                            .or_else(|| apps::cached_app_icon(&item.app_id, icon_side))
                        } else {
                            None
                        };
                        let mut meta_x = ix;
                        let mut meta_w = iw;
                        if let Some(icon) = icon_img
                            && let Ok(brush) = gfx.icon_brush(&icon, icon_side)
                        {
                            add_sprite(
                                c,
                                &scroll_layers,
                                &brush,
                                (ix, iy + px(7.0)),
                                (icon_side as f32, icon_side as f32),
                                1.0,
                            )?;
                            meta_x += icon_side as f32 + px(6.0);
                            meta_w = (meta_w - icon_side as f32 - px(6.0)).max(40.0);
                        }
                        let time_str = format_unix_hm(item.arrival_unix);
                        let meta = if time_str.is_empty() {
                            item.app_name.clone()
                        } else {
                            format!("{} · {time_str}", item.app_name)
                        };
                        let meta_b =
                            gfx.text_brush_fitted(&meta, self.scale, 10.5, false, ink, meta_w)?;
                        add_sprite(
                            c,
                            &scroll_layers,
                            &meta_b.brush,
                            (meta_x, iy + px(8.0)),
                            (meta_b.width, meta_b.height),
                            0.62,
                        )?;

                        let title_b = gfx.text_brush_fitted(
                            &item.title,
                            self.scale,
                            12.0,
                            true,
                            ink,
                            iw + px(14.0),
                        )?;
                        add_sprite(
                            c,
                            &scroll_layers,
                            &title_b.brush,
                            (ix, iy + px(26.0)),
                            (title_b.width, title_b.height),
                            0.96,
                        )?;

                        if !item.body.is_empty() {
                            let one_line = item.body.replace('\n', " ");
                            let body_b = gfx.text_brush_fitted(
                                &one_line,
                                self.scale,
                                11.0,
                                false,
                                ink,
                                iw + px(14.0),
                            )?;
                            add_sprite(
                                c,
                                &scroll_layers,
                                &body_b.brush,
                                (ix, iy + px(45.0)),
                                (body_b.width, body_b.height),
                                0.74,
                            )?;
                        }
                        // Close 'x' glyph
                        let cx = rect.right as f32 - px(26.0);
                        let cy = iy + px(10.0);
                        let x_glyph = gfx.glyph_brush(&[('\u{E711}', 0.65)], self.scale, ink)?;
                        add_sprite(
                            c,
                            &scroll_layers,
                            &x_glyph.brush,
                            (cx, cy),
                            (x_glyph.width, x_glyph.height),
                            0.65,
                        )?;

                        for (item_idx, action_idx, pill_rect) in &self.layout.notif_actions {
                            if *item_idx != *idx {
                                continue;
                            }
                            let Some(btn) = item.actions.get(*action_idx) else {
                                continue;
                            };
                            let is_primary = btn.arguments.to_ascii_lowercase().contains("dismiss")
                                || (item.is_alarm_like()
                                    && !btn.arguments.to_ascii_lowercase().contains("snooze"));
                            let fill = if is_primary {
                                Color {
                                    A: if theme.light { 38 } else { 52 },
                                    R: accent[0],
                                    G: accent[1],
                                    B: accent[2],
                                }
                            } else {
                                subtle_fill
                            };
                            add_rounded_box(c, &scroll_layers, *pill_rect, px(8.0), fill)?;
                            let pw = (pill_rect.right - pill_rect.left) as f32;
                            let ph = (pill_rect.bottom - pill_rect.top) as f32;
                            let lbl = gfx.text_brush_fitted(
                                &btn.content,
                                self.scale,
                                11.0,
                                true,
                                ink,
                                (pw - px(10.0)).max(24.0),
                            )?;
                            add_sprite(
                                c,
                                &scroll_layers,
                                &lbl.brush,
                                (
                                    pill_rect.left as f32 + (pw - lbl.width).max(0.0) * 0.5,
                                    pill_rect.top as f32 + (ph - lbl.height).max(0.0) * 0.5,
                                ),
                                (lbl.width, lbl.height),
                                0.95,
                            )?;
                        }
                    }
                }

                vp_container.Children()?.InsertAtTop(&scroll_container)?;
                layers.InsertAtTop(&vp_container)?;
                self.scroll_visual = Some(scroll_container);
            }

            if let Some(settings_zone) = self
                .layout
                .hits
                .iter()
                .find(|z| z.action == CenterAction::OpenSettings)
            {
                let s_lbl = gfx.text_brush_fitted(
                    t.notif_settings,
                    self.scale,
                    11.5,
                    false,
                    ink,
                    (settings_zone.rect.right - settings_zone.rect.left) as f32,
                )?;
                let bh = (settings_zone.rect.bottom - settings_zone.rect.top) as f32;
                add_sprite(
                    c,
                    &layers,
                    &s_lbl.brush,
                    (
                        settings_zone.rect.left as f32,
                        settings_zone.rect.top as f32 + (bh - s_lbl.height) / 2.0,
                    ),
                    (s_lbl.width, s_lbl.height),
                    0.82,
                )?;
            }
        }

        if let Some(cr) = self.layout.calendar_panel {
            let cw = (cr.right - cr.left) as f32;
            let ch = (cr.bottom - cr.top) as f32;
            let cal_container = c.CreateContainerVisual()?;
            cal_container.SetSize(Vector2 { X: cw, Y: ch })?;
            cal_container.SetOffset(Vector3 {
                X: cr.left as f32,
                Y: cr.top as f32,
                Z: 0.0,
            })?;
            let cal_layers = cal_container.Children()?;
            let glass = theme.panel(
                gfx,
                Vector2 { X: cw, Y: ch },
                px(self.cfg.corner_radius_px),
                self.scale,
            )?;
            cal_layers.InsertAtTop(&glass)?;

            let pad = px(16.0);
            let mut local_y = 0.0f32;
            if self.cfg.show_calendar {
                let now = Local::now();
                let (ty, tm, td) = (now.year(), now.month() as u8, now.day() as u8);
                let wd_idx = now.weekday().num_days_from_sunday() as usize;
                let date_label = format!(
                    "{}, {} {}",
                    t.weekdays_full[wd_idx % 7],
                    t.months[(tm as usize).saturating_sub(1) % 12],
                    td
                );
                let date_b = gfx.text_brush_fitted(
                    &date_label,
                    self.scale,
                    13.5,
                    true,
                    ink,
                    cw - 2.0 * pad,
                )?;
                let header_h = px(44.0);
                add_sprite(
                    c,
                    &cal_layers,
                    &date_b.brush,
                    (pad, (header_h - date_b.height) / 2.0),
                    (date_b.width, date_b.height),
                    0.96,
                )?;
                local_y += header_h;

                add_hairline(c, &cal_layers, pad, local_y, cw - 2.0 * pad, theme.light)?;

                let nav_h = px(38.0);
                let month_title = format!(
                    "{} {}",
                    t.months[(self.view_month as usize).saturating_sub(1) % 12],
                    self.view_year
                );
                let month_b = gfx.text_brush_fitted(
                    &month_title,
                    self.scale,
                    13.0,
                    true,
                    ink,
                    cw - 2.0 * pad - px(74.0),
                )?;
                add_sprite(
                    c,
                    &cal_layers,
                    &month_b.brush,
                    (pad, local_y + (nav_h - month_b.height) / 2.0),
                    (month_b.width, month_b.height),
                    0.94,
                )?;

                for zone in &self.layout.hits {
                    let glyph = match zone.action {
                        CenterAction::PrevMonth => Some('\u{E70E}'),
                        CenterAction::NextMonth => Some('\u{E70D}'),
                        _ => None,
                    };
                    if let Some(ch_glyph) = glyph {
                        let rel =
                            offset_rect(zone.rect, 0, -(self.layout.calendar_top.round() as i32));
                        add_rounded_box(c, &cal_layers, rel, px(8.0), subtle_fill)?;
                        let g = gfx.glyph_brush(&[(ch_glyph, 0.72)], self.scale, ink)?;
                        let bw = (rel.right - rel.left) as f32;
                        let bh = (rel.bottom - rel.top) as f32;
                        add_sprite(
                            c,
                            &cal_layers,
                            &g.brush,
                            (
                                rel.left as f32 + (bw - g.width) / 2.0,
                                rel.top as f32 + (bh - g.height) / 2.0,
                            ),
                            (g.width, g.height),
                            0.88,
                        )?;
                    }
                }
                local_y += nav_h;

                // Weekday column headers
                let grid_w = cw - 2.0 * pad;
                let cell_w = grid_w / 7.0;
                let wd_order: [usize; 7] = match self.cfg.week_start {
                    WeekStart::Monday => [1, 2, 3, 4, 5, 6, 0],
                    WeekStart::Sunday => [0, 1, 2, 3, 4, 5, 6],
                };
                for (col, &idx) in wd_order.iter().enumerate() {
                    let wd_b =
                        gfx.text_brush_sized(t.weekdays_short[idx], self.scale, 11.0, true, ink)?;
                    let x = pad + col as f32 * cell_w + (cell_w - wd_b.width) / 2.0;
                    add_sprite(
                        c,
                        &cal_layers,
                        &wd_b.brush,
                        (x, local_y + px(3.0)),
                        (wd_b.width, wd_b.height),
                        0.62,
                    )?;
                }
                local_y += px(26.0);

                // 6x7 day grid
                let row_h = px(32.0);
                let cells = month_grid(
                    self.view_year,
                    self.view_month,
                    self.cfg.week_start,
                    Some((ty, tm, td)),
                );
                for (i, cell) in cells.iter().enumerate() {
                    let col = (i % 7) as f32;
                    let row = (i / 7) as f32;
                    let cx = pad + col * cell_w;
                    let cy = local_y + row * row_h;
                    if cell.is_today {
                        let circle_side = px(28.0);
                        let circ = rect_f(
                            cx + (cell_w - circle_side) / 2.0,
                            cy + (row_h - circle_side) / 2.0,
                            circle_side,
                            circle_side,
                        );
                        add_rounded_box(
                            c,
                            &cal_layers,
                            circ,
                            circle_side / 2.0,
                            accent_color_rgba,
                        )?;
                    }
                    let day_ink = if cell.is_today && is_dark_rgb(accent) {
                        Ink::Light
                    } else if cell.is_today {
                        Ink::Dark
                    } else {
                        ink
                    };
                    let day_text = cell.day.to_string();
                    let db =
                        gfx.text_brush_sized(&day_text, self.scale, 12.0, cell.is_today, day_ink)?;
                    let opacity = if cell.is_today {
                        1.0
                    } else if cell.in_month {
                        0.92
                    } else {
                        0.32
                    };
                    add_sprite(
                        c,
                        &cal_layers,
                        &db.brush,
                        (
                            cx + (cell_w - db.width) / 2.0,
                            cy + (row_h - db.height) / 2.0,
                        ),
                        (db.width, db.height),
                        opacity,
                    )?;
                }
                local_y += 6.0 * row_h + px(12.0);
            }

            if self.cfg.show_focus && self.layout.focus_bar.is_some() {
                if self.cfg.show_calendar {
                    add_hairline(c, &cal_layers, pad, local_y, cw - 2.0 * pad, theme.light)?;
                }
                let fb_top = local_y;
                let fb_h = px(52.0);
                let active = matches!(timer.state(), FocusState::Running | FocusState::Paused);
                if active {
                    let countdown = timer.formatted_remaining();
                    let cd_b = gfx.text_brush_sized(&countdown, self.scale, 14.5, true, ink)?;
                    add_sprite(
                        c,
                        &cal_layers,
                        &cd_b.brush,
                        (pad, fb_top + (fb_h - cd_b.height) / 2.0),
                        (cd_b.width, cd_b.height),
                        0.96,
                    )?;
                } else {
                    let mins_label = format!("{} {}", timer.minutes(), t.focus_mins);
                    let m_b =
                        gfx.text_brush_fitted(&mins_label, self.scale, 13.0, true, ink, px(68.0))?;
                    let center_x = pad + px(28.0) + (px(74.0) - m_b.width) / 2.0;
                    add_sprite(
                        c,
                        &cal_layers,
                        &m_b.brush,
                        (center_x, fb_top + (fb_h - m_b.height) / 2.0),
                        (m_b.width, m_b.height),
                        0.94,
                    )?;
                }

                for zone in &self.layout.hits {
                    let rel = offset_rect(zone.rect, 0, -(self.layout.calendar_top.round() as i32));
                    let bw = (rel.right - rel.left) as f32;
                    let bh = (rel.bottom - rel.top) as f32;
                    match zone.action {
                        CenterAction::FocusMinus
                        | CenterAction::FocusPlus
                        | CenterAction::FocusReset => {
                            add_rounded_box(c, &cal_layers, rel, px(8.0), subtle_fill)?;
                            let sym = match zone.action {
                                CenterAction::FocusMinus => '-',
                                CenterAction::FocusPlus => '+',
                                _ => '\u{E72C}',
                            };
                            let sb = if matches!(zone.action, CenterAction::FocusReset) {
                                gfx.glyph_brush(&[(sym, 0.78)], self.scale, ink)?
                            } else {
                                gfx.text_brush_sized(&sym.to_string(), self.scale, 14.0, true, ink)?
                            };
                            add_sprite(
                                c,
                                &cal_layers,
                                &sb.brush,
                                (
                                    rel.left as f32 + (bw - sb.width) / 2.0,
                                    rel.top as f32 + (bh - sb.height) / 2.0,
                                ),
                                (sb.width, sb.height),
                                0.92,
                            )?;
                        }
                        CenterAction::FocusToggle => {
                            let running = timer.state() == FocusState::Running;
                            let fill = if running {
                                accent_color_rgba
                            } else {
                                subtle_fill
                            };
                            add_rounded_box(c, &cal_layers, rel, px(10.0), fill)?;
                            let btn_ink = if running && is_dark_rgb(accent) {
                                Ink::Light
                            } else {
                                ink
                            };
                            let glyph = if running { '\u{E769}' } else { '\u{E768}' };
                            let label = match timer.state() {
                                FocusState::Running => t.focus_pause,
                                FocusState::Paused => t.focus_resume,
                                _ => t.focus_start,
                            };
                            let gb = gfx.glyph_brush(&[(glyph, 0.78)], self.scale, btn_ink)?;
                            let tb = gfx.text_brush_fitted(
                                label,
                                self.scale,
                                12.0,
                                true,
                                btn_ink,
                                (bw - gb.width - px(18.0)).max(20.0),
                            )?;
                            let total_w = gb.width + px(6.0) + tb.width;
                            let sx = rel.left as f32 + (bw - total_w) / 2.0;
                            add_sprite(
                                c,
                                &cal_layers,
                                &gb.brush,
                                (sx, rel.top as f32 + (bh - gb.height) / 2.0),
                                (gb.width, gb.height),
                                0.96,
                            )?;
                            add_sprite(
                                c,
                                &cal_layers,
                                &tb.brush,
                                (
                                    sx + gb.width + px(6.0),
                                    rel.top as f32 + (bh - tb.height) / 2.0,
                                ),
                                (tb.width, tb.height),
                                0.96,
                            )?;
                        }
                        _ => {}
                    }
                }
            }

            layers.InsertAtTop(&cal_container)?;
        }

        Ok(root)
    }
}

impl Drop for NotificationCenter {
    fn drop(&mut self) {
        crate::cursor::clear(self.hwnd);
        // SAFETY: Releases capture and destroys our own popup HWND in order.
        unsafe {
            if GetCapture() == self.hwnd {
                let _ = ReleaseCapture();
            }
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn spawn_notifications_reader(popup_hwnd: HWND) {
    let target_main = MAIN_WINDOW.load(Ordering::Acquire);
    let source = popup_hwnd.0 as isize;
    thread::Builder::new()
        .name("muelle-notifs".into())
        .spawn(move || {
            let items = Box::new(notifications::load_recent());
            let ptr = Box::into_raw(items);
            if target_main != 0 {
                // SAFETY: Transfers boxed Vec<NotificationItem> ownership to the UI thread.
                unsafe {
                    if PostMessageW(
                        Some(HWND(target_main as *mut _)),
                        NOTIFS_READY,
                        WPARAM(source as usize),
                        LPARAM(ptr as isize),
                    )
                    .is_err()
                    {
                        drop(Box::from_raw(ptr));
                    }
                }
            } else {
                // SAFETY: Main window unavailable, drop cleanly on this thread.
                unsafe { drop(Box::from_raw(ptr)) };
            }
        })
        .ok();
}

/// Reclaims a boxed snapshot transferred from the background notification reader.
pub(crate) fn take_loaded_items(ptr: isize) -> Vec<NotificationItem> {
    if ptr == 0 {
        return Vec::new();
    }
    // SAFETY: Paired exclusively with `Box::into_raw` in `spawn_notifications_reader`.
    let boxed: Box<Vec<NotificationItem>> = unsafe { Box::from_raw(ptr as *mut _) };
    *boxed
}

fn create_window(bounds: RECT) -> Result<HWND> {
    static CLASS: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    // SAFETY: Registers one window class on the UI thread and creates an unactivated popup.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = w!("MuelleNotificationCenter");
        CLASS.get_or_init(|| {
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: class,
                ..Default::default()
            });
        });
        let hwnd = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class,
            w!("Notifications"),
            WS_POPUP,
            bounds.left,
            bounds.top,
            bounds.right - bounds.left,
            bounds.bottom - bounds.top,
            None,
            None,
            Some(instance.into()),
            None,
        )?;
        crate::menu::apply_popup_frame(hwnd);
        Ok(hwnd)
    }
}

fn post(hwnd: HWND, action: isize) {
    let target = MAIN_WINDOW.load(Ordering::Acquire);
    if target != 0 {
        // SAFETY: Posts popup event asynchronously to `app.input` to prevent re-entrant borrows.
        unsafe {
            let _ = PostMessageW(
                Some(HWND(target as *mut _)),
                POPUP_EVENT,
                WPARAM(hwnd.0 as usize),
                LPARAM(action),
            );
        }
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let point = POINT {
        x: (l.0 as u32 & 0xffff) as i16 as i32,
        y: ((l.0 as u32 >> 16) & 0xffff) as i16 as i32,
    };
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_CLOSE => {
            post(hwnd, ACTION_CLOSE);
            return LRESULT(0);
        }
        WM_ACTIVATE if w.0 & 0xffff == WA_INACTIVE as usize => post(hwnd, ACTION_CLOSE),
        WM_CAPTURECHANGED => {
            if l.0 != hwnd.0 as isize && !RELEASING_CAPTURE.with(Cell::get) {
                post(hwnd, ACTION_CANCEL_PRESS);
            }
            return LRESULT(0);
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
            let mut rect = RECT::default();
            // SAFETY: Valid rect output on our live popup window.
            let _ = unsafe { GetClientRect(hwnd, &mut rect) };
            if !contains(rect, point) {
                post(hwnd, ACTION_CLOSE);
            } else if msg == WM_LBUTTONDOWN {
                unsafe {
                    SetCapture(hwnd);
                }
                post(hwnd, ACTION_PRESS_FLAG - (l.0 as u32 as isize));
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            unsafe {
                if GetCapture() == hwnd {
                    release_capture();
                }
            }
            post(hwnd, l.0 as u32 as isize);
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            let delta = ((w.0 >> 16) as u16 as i16) as isize;
            let encoded = 0x1_0000_0000_isize + delta;
            post(hwnd, encoded);
            return LRESULT(0);
        }
        WM_KEYDOWN if w.0 == usize::from(VK_ESCAPE.0) => {
            post(hwnd, ACTION_CLOSE);
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            crate::cursor::refresh(hwnd);
            return LRESULT(0);
        }
        WM_CHAR => return LRESULT(0),
        WM_SETCURSOR => {
            if let Some(res) = handle_set_cursor(hwnd, l) {
                return res;
            }
        }
        _ => {}
    }
    // SAFETY: Standard Win32 default handling for all other messages.
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

pub(crate) fn decode_event(action: isize) -> DecodedEvent {
    if action == ACTION_CLOSE {
        DecodedEvent::Close
    } else if action == ACTION_CANCEL_PRESS {
        DecodedEvent::CancelPress
    } else if action <= ACTION_PRESS_FLAG {
        DecodedEvent::Press(unpack(-(action - ACTION_PRESS_FLAG)))
    } else if action >= 0x0FFF_0000 {
        let delta = (action - 0x1_0000_0000_isize) as i16;
        DecodedEvent::Scroll(delta)
    } else {
        DecodedEvent::Release(unpack(action))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum DecodedEvent {
    Close,
    CancelPress,
    Press(POINT),
    Release(POINT),
    Scroll(i16),
}

fn unpack(value: isize) -> POINT {
    POINT {
        x: (value as u32 & 0xffff) as i16 as i32,
        y: ((value as u32 >> 16) & 0xffff) as i16 as i32,
    }
}

fn format_unix_hm(unix_secs: i64) -> String {
    if unix_secs <= 0 {
        return String::new();
    }
    DateTime::from_timestamp(unix_secs, 0)
        .map(|dt| dt.with_timezone(&Local).format("%H:%M").to_string())
        .unwrap_or_default()
}

fn is_dark_rgb(rgb: [u8; 3]) -> bool {
    let luma = 0.299 * f32::from(rgb[0]) + 0.587 * f32::from(rgb[1]) + 0.114 * f32::from(rgb[2]);
    luma < 168.0
}

fn add_sprite(
    c: &Compositor,
    layers: &VisualCollection,
    brush: &windows::UI::Composition::CompositionSurfaceBrush,
    pos: (f32, f32),
    size: (f32, f32),
    opacity: f32,
) -> Result<()> {
    let visual = c.CreateSpriteVisual()?;
    visual.SetBrush(brush)?;
    visual.SetSize(Vector2 {
        X: size.0,
        Y: size.1,
    })?;
    visual.SetOffset(Vector3 {
        X: pos.0,
        Y: pos.1,
        Z: 0.0,
    })?;
    visual.SetOpacity(opacity)?;
    layers.InsertAtTop(&visual)?;
    Ok(())
}

fn add_rounded_box(
    c: &Compositor,
    layers: &VisualCollection,
    rect: RECT,
    radius: f32,
    color: Color,
) -> Result<()> {
    let w = (rect.right - rect.left).max(1) as f32;
    let h = (rect.bottom - rect.top).max(1) as f32;
    let visual = c.CreateSpriteVisual()?;
    visual.SetSize(Vector2 { X: w, Y: h })?;
    visual.SetOffset(Vector3 {
        X: rect.left as f32,
        Y: rect.top as f32,
        Z: 0.0,
    })?;
    let clip = c.CreateRoundedRectangleGeometry()?;
    clip.SetSize(Vector2 { X: w, Y: h })?;
    clip.SetCornerRadius(Vector2 {
        X: radius,
        Y: radius,
    })?;
    visual.SetClip(&c.CreateGeometricClipWithGeometry(&clip)?)?;
    visual.SetBrush(&c.CreateColorBrushWithColor(color)?)?;
    layers.InsertAtTop(&visual)?;
    Ok(())
}

fn add_hairline(
    c: &Compositor,
    layers: &VisualCollection,
    x: f32,
    y: f32,
    w: f32,
    light: bool,
) -> Result<()> {
    let visual = c.CreateSpriteVisual()?;
    visual.SetSize(Vector2 { X: w, Y: 1.0 })?;
    visual.SetOffset(Vector3 { X: x, Y: y, Z: 0.0 })?;
    visual.SetBrush(&c.CreateColorBrushWithColor(if light {
        Color {
            A: 24,
            R: 18,
            G: 22,
            B: 28,
        }
    } else {
        Color {
            A: 26,
            R: 255,
            G: 255,
            B: 255,
        }
    })?)?;
    layers.InsertAtTop(&visual)?;
    Ok(())
}

fn rect_f(x: f32, y: f32, w: f32, h: f32) -> RECT {
    RECT {
        left: x.round() as i32,
        top: y.round() as i32,
        right: (x + w).round() as i32,
        bottom: (y + h).round() as i32,
    }
}

fn offset_rect(r: RECT, dx: i32, dy: i32) -> RECT {
    RECT {
        left: r.left + dx,
        top: r.top + dy,
        right: r.right + dx,
        bottom: r.bottom + dy,
    }
}

fn contains(r: RECT, p: POINT) -> bool {
    p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_screen() -> RECT {
        RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        }
    }

    fn test_bar() -> RECT {
        RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 28,
        }
    }

    fn center(r: RECT) -> POINT {
        POINT {
            x: (r.left + r.right) / 2,
            y: (r.top + r.bottom) / 2,
        }
    }

    #[test]
    fn notification_center_stacks_cards_with_gap_and_hits_controls() {
        let cfg = CenterConfig {
            show_notifications: true,
            show_calendar: true,
            show_focus: true,
            week_start: WeekStart::Monday,
            ..Default::default()
        };
        let layout = CenterLayout::compute(test_screen(), test_bar(), 1.0, &cfg, 5, false, false);
        let Some(notif) = layout.notif_panel else {
            panic!("notifications card present");
        };
        let Some(cal) = layout.calendar_panel else {
            panic!("calendar card present");
        };
        // Floating gap between the notifications card and calendar card.
        assert!(cal.top > notif.bottom);
        // Anchored below top bar and inside right margin.
        assert!(layout.bounds.top > test_bar().bottom);
        assert!(layout.bounds.right < test_screen().right);
        assert!(layout.scroll_max > 0.0);

        let items: Vec<NotificationItem> = (10..15)
            .map(|id| NotificationItem {
                id,
                app_id: "app".into(),
                app_name: "App".into(),
                title: "Title".into(),
                body: "Body".into(),
                arrival_unix: 1000,
                image_path: None,
                scenario: None,
                actions: Vec::new(),
            })
            .collect();

        for expected in [
            CenterAction::ToggleDnd,
            CenterAction::ClearAll,
            CenterAction::OpenSettings,
            CenterAction::PrevMonth,
            CenterAction::NextMonth,
            CenterAction::FocusMinus,
            CenterAction::FocusPlus,
            CenterAction::FocusToggle,
        ] {
            let Some(zone) = layout.hits.iter().find(|z| z.action == expected) else {
                panic!("missing hit zone for {expected:?}");
            };
            assert_eq!(layout.hit(center(zone.rect), 0.0, &items), Some(expected));
        }

        // Dismiss button hit resolves notification id accurately.
        let Some(dismiss) = layout
            .hits
            .iter()
            .find(|z| matches!(z.action, CenterAction::DismissItem(0)))
        else {
            panic!("missing dismiss zone");
        };
        let Some(vp) = layout.list_viewport else {
            panic!("missing scroll viewport");
        };
        let pt = POINT {
            x: (dismiss.rect.left + dismiss.rect.right) / 2,
            y: vp.top + (dismiss.rect.top + dismiss.rect.bottom) / 2,
        };
        assert_eq!(
            layout.hit(pt, 0.0, &items),
            Some(CenterAction::DismissItem(10))
        );
    }

    #[test]
    fn notification_center_toggles_sections_and_decodes_scroll_and_clicks() {
        let cal_only = CenterConfig {
            show_notifications: false,
            show_calendar: true,
            show_focus: false,
            week_start: WeekStart::Sunday,
            ..Default::default()
        };
        let layout =
            CenterLayout::compute(test_screen(), test_bar(), 1.25, &cal_only, 0, false, false);
        assert!(layout.notif_panel.is_none());
        assert!(layout.calendar_panel.is_some());

        assert_eq!(decode_event(ACTION_CLOSE), DecodedEvent::Close);
        assert_eq!(decode_event(ACTION_CANCEL_PRESS), DecodedEvent::CancelPress);
        assert_eq!(
            decode_event(0x1_0000_0000_isize + 120),
            DecodedEvent::Scroll(120)
        );
        assert_eq!(
            decode_event(0x1_0000_0000_isize - 120),
            DecodedEvent::Scroll(-120)
        );

        let full = CenterLayout::compute(
            test_screen(),
            test_bar(),
            1.0,
            &CenterConfig::default(),
            0,
            false,
            false,
        );
        let Some(cal) = full.calendar_panel else {
            panic!("missing calendar panel");
        };
        let Some(notif) = full.notif_panel else {
            panic!("missing notif panel");
        };
        // Clicking empty interior area of a card must not dismiss Notification Center.
        let cal_interior = POINT {
            x: (cal.left + cal.right) / 2,
            y: (cal.top + cal.bottom) / 2,
        };
        assert_eq!(
            full.resolve_release(None, true, cal_interior, 0.0, &[]),
            None
        );
        // Clicking the transparent gap outside both cards may dismiss empty space.
        let gap_pt = POINT {
            x: (notif.left + notif.right) / 2,
            y: notif.bottom + 2,
        };
        assert_eq!(
            full.resolve_release(None, true, gap_pt, 0.0, &[]),
            Some(CenterAction::DismissEmpty)
        );
    }

    #[test]
    fn notification_center_computes_and_hits_action_buttons() {
        let cfg = CenterConfig::default();
        let alarm = NotificationItem {
            id: 77,
            app_id: "Microsoft.WindowsAlarms_8wekyb3d8bbwe!App".into(),
            app_name: "Saat".into(),
            title: "Süre doldu".into(),
            body: "Zamanlayıcı (2)".into(),
            arrival_unix: 1000,
            image_path: None,
            scenario: Some("alarm".into()),
            actions: vec![
                notifications::ToastActionButton {
                    content: "Kapat".into(),
                    arguments: "?type=timer&id=2&action=dismiss".into(),
                    activation_type: "background".into(),
                },
                notifications::ToastActionButton {
                    content: "Ertele".into(),
                    arguments: "?type=timer&id=2&action=snooze".into(),
                    activation_type: "background".into(),
                },
            ],
        };
        let layout = CenterLayout::compute_for_actions(
            test_screen(),
            test_bar(),
            1.0,
            &cfg,
            &[alarm.actions.len()],
            false,
            false,
        );
        let Some(vp) = layout.list_viewport else {
            panic!("missing scroll viewport");
        };
        let Some(act_zone) = layout
            .hits
            .iter()
            .find(|z| matches!(z.action, CenterAction::InvokeAction(0, 0)))
        else {
            panic!("missing action hit zone");
        };
        let pt = POINT {
            x: (act_zone.rect.left + act_zone.rect.right) / 2,
            y: vp.top + (act_zone.rect.top + act_zone.rect.bottom) / 2,
        };
        assert_eq!(
            layout.hit(pt, 0.0, &[alarm]),
            Some(CenterAction::InvokeAction(77, 0))
        );
    }
}
