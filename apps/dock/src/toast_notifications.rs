//! Custom frosted glass Muelle notification toast banners + live Windows DB watcher.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::Result;
use muelle_shell::{
    apps,
    notifications::{self, NotificationItem},
    system::{self, accent_color, primary_monitor},
};
use windows::{
    Foundation::TimeSpan,
    UI::{Color, Composition::Desktop::DesktopWindowTarget},
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Dwm::{DWMWA_USE_HOSTBACKDROPBRUSH, DwmSetWindowAttribute},
        Storage::FileSystem::{
            FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE, FindCloseChangeNotification,
            FindFirstChangeNotificationW, FindNextChangeNotification,
        },
        System::{
            LibraryLoader::GetModuleHandleW, Threading::WaitForSingleObject,
            WinRT::Composition::ICompositorDesktopInterop,
        },
        UI::{
            Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture},
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, HWND_TOPMOST,
                IDC_ARROW, KillTimer, LoadCursorW, MA_NOACTIVATE, PostMessageW, RegisterClassW,
                SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetTimer, SetWindowPos,
                ShowWindow, WM_APP, WM_CLOSE, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN,
                WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_RBUTTONUP, WM_SETCURSOR, WM_TIMER, WNDCLASSW,
                WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
                WS_POPUP,
            },
        },
    },
    core::{BOOL, HSTRING, Interface, h, w},
};
use windows_numerics::{Vector2, Vector3};

use crate::{
    appearance::Look,
    cursor::{HoverCursor, handle_set_cursor, set_zones},
    gfx::{Gfx, Ink},
    scene::Theme,
    start_menu::{
        ACTION_CLOSE, ACTION_PRESS_FLAG, DecodedEvent, add_rounded_box, add_sprite, contains,
        decode_event, post_window_event, rect_f,
    },
};

pub(crate) const TOAST_ARRIVED: u32 = WM_APP + 142;
pub(crate) const POPUP_EVENT: u32 = WM_APP + 143;
pub(crate) const TICK_TIMER: usize = 144;

const TOAST_WIDTH: f32 = 344.0;
const CARD_MIN_H: f32 = 82.0;
const CARD_GAP: f32 = 10.0;
const SCREEN_MARGIN: f32 = 14.0;
const MAX_VISIBLE: usize = 3;
const LIFETIME: Duration = Duration::from_secs(6);

/// Event-driven watcher over `%LOCALAPPDATA%\Microsoft\Windows\Notifications`.
pub struct ToastWatch {
    stopped: Arc<AtomicBool>,
}

impl ToastWatch {
    #[must_use]
    pub fn start(target_hwnd: isize) -> Option<Self> {
        let dir = notifications::windows_db_path()?.parent()?.to_path_buf();
        if !dir.is_dir() {
            return None;
        }
        let stopped = Arc::new(AtomicBool::new(false));
        let stop_flag = stopped.clone();
        thread::Builder::new()
            .name("muelle-toast-watch".into())
            .spawn(move || {
                let initial = notifications::load_recent();
                let mut last_id = initial.iter().map(|n| n.id).max().unwrap_or(0);
                let mut last_arrival = initial.iter().map(|n| n.arrival_unix).max().unwrap_or(0);

                // SAFETY: Valid folder path held across `FindFirstChangeNotificationW`.
                let handle = unsafe {
                    FindFirstChangeNotificationW(
                        &HSTRING::from(dir.to_string_lossy().as_ref()),
                        false,
                        FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_SIZE,
                    )
                };
                let Ok(handle) = handle else {
                    return;
                };
                while !stop_flag.load(Ordering::Acquire) {
                    // SAFETY: Bounded 1-second wait so shutdown exits promptly with 0% idle CPU.
                    let wait = unsafe { WaitForSingleObject(handle, 1_000) };
                    if stop_flag.load(Ordering::Acquire) {
                        break;
                    }
                    if wait.0 == 0 {
                        // Coalesce burst SQLite WAL writes slightly before snapshot read.
                        thread::sleep(Duration::from_millis(80));
                        let latest = notifications::load_recent();
                        let mut fresh: Vec<NotificationItem> = latest
                            .into_iter()
                            .filter(|item| item.id > last_id || item.arrival_unix > last_arrival)
                            .collect();
                        if !fresh.is_empty() {
                            fresh.sort_by_key(|i| i.id);
                            if let Some(top) = fresh.last() {
                                last_id = last_id.max(top.id);
                                last_arrival = last_arrival.max(top.arrival_unix);
                            }
                            let ptr = Box::into_raw(Box::new(fresh));
                            // SAFETY: Ownership transfers to UI message handler (`take_arrived`).
                            unsafe {
                                if PostMessageW(
                                    Some(HWND(target_hwnd as *mut _)),
                                    TOAST_ARRIVED,
                                    WPARAM(0),
                                    LPARAM(ptr as isize),
                                )
                                .is_err()
                                {
                                    drop(Box::from_raw(ptr));
                                }
                            }
                        }
                        // SAFETY: Re-arm directory change notification handle.
                        unsafe {
                            let _ = FindNextChangeNotification(handle);
                        }
                    }
                }
                // SAFETY: Paired cleanup with `FindFirstChangeNotificationW`.
                unsafe {
                    let _ = FindCloseChangeNotification(handle);
                }
            })
            .ok()?;
        Some(Self { stopped })
    }
}

impl Drop for ToastWatch {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
    }
}

/// Reclaims boxed items transferred from [`ToastWatch`].
pub(crate) fn take_arrived(ptr: isize) -> Vec<NotificationItem> {
    if ptr == 0 {
        return Vec::new();
    }
    // SAFETY: Paired exclusively with `Box::into_raw` inside `ToastWatch`.
    let boxed: Box<Vec<NotificationItem>> = unsafe { Box::from_raw(ptr as *mut _) };
    *boxed
}

#[derive(Clone)]
struct LiveToast {
    item: NotificationItem,
    card_rect: RECT,
    close_rect: RECT,
    expires_at: Instant,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToastAction {
    OpenCenter,
    DismissToast(i64),
    DismissAll,
}

pub struct ToastOverlay {
    hwnd: HWND,
    target: DesktopWindowTarget,
    scale: f32,
    look: Look,
    bounds: RECT,
    toasts: Vec<LiveToast>,
    pressed: Option<ToastAction>,
    pressed_empty: bool,
}

impl ToastOverlay {
    pub fn push(
        existing: Option<Self>,
        gfx: &Gfx,
        items: Vec<NotificationItem>,
        look: Look,
        top_inset: i32,
    ) -> Result<Option<Self>> {
        let Some(mon) = primary_monitor() else {
            return Ok(existing);
        };
        let scale = mon.scale.max(0.5);
        let px = |v: f32| (v * scale).round();
        let now = Instant::now();
        let mut live: Vec<NotificationItem> = existing
            .as_ref()
            .map(|o| o.toasts.iter().map(|t| t.item.clone()).collect())
            .unwrap_or_default();
        for item in items {
            if !live.iter().any(|e| e.id == item.id) {
                live.insert(0, item);
            }
        }
        live.truncate(MAX_VISIBLE);
        if live.is_empty() {
            return Ok(None);
        }

        let card_h = px(CARD_MIN_H) as i32;
        let gap = px(CARD_GAP) as i32;
        let width = px(TOAST_WIDTH) as i32;
        let height = live.len() as i32 * card_h + (live.len() as i32 - 1).max(0) * gap;
        let margin = px(SCREEN_MARGIN) as i32;
        let left = (mon.screen.right - margin - width).max(mon.screen.left + margin);
        let top = mon.screen.top + top_inset + margin;
        let bounds = RECT {
            left,
            top,
            right: left + width,
            bottom: top + height,
        };

        let close_side = px(20.0);
        let toasts: Vec<LiveToast> = live
            .into_iter()
            .enumerate()
            .map(|(i, item)| {
                let cy = i as f32 * (card_h + gap) as f32;
                let card_rect = rect_f(0.0, cy, width as f32, card_h as f32);
                let close_rect = rect_f(
                    width as f32 - px(10.0) - close_side,
                    cy + px(10.0),
                    close_side,
                    close_side,
                );
                LiveToast {
                    item,
                    card_rect,
                    close_rect,
                    expires_at: now + LIFETIME,
                }
            })
            .collect();

        let mut overlay = if let Some(mut old) = existing {
            old.scale = scale;
            old.look = look;
            old.bounds = bounds;
            old.toasts = toasts;
            old.pressed = None;
            old.pressed_empty = false;
            unsafe {
                let _ = SetWindowPos(
                    old.hwnd,
                    Some(HWND_TOPMOST),
                    bounds.left,
                    bounds.top,
                    width,
                    height,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
            old
        } else {
            let hwnd = create_window(bounds)?;
            let enable = BOOL::from(true);
            // SAFETY: Enables frosted glass backdrop without stealing focus.
            unsafe {
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_USE_HOSTBACKDROPBRUSH,
                    (&raw const enable).cast(),
                    size_of::<BOOL>() as u32,
                );
            }
            // SAFETY: Composition target bound to this UI thread.
            let target = unsafe {
                gfx.compositor
                    .cast::<ICompositorDesktopInterop>()?
                    .CreateDesktopWindowTarget(hwnd, true)?
            };
            let ov = Self {
                hwnd,
                target,
                scale,
                look,
                bounds,
                toasts,
                pressed: None,
                pressed_empty: false,
            };
            unsafe {
                let _ = ShowWindow(ov.hwnd, SW_SHOWNOACTIVATE);
            }
            ov
        };

        overlay.rebuild(gfx, true)?;
        crate::cursor::refresh(overlay.hwnd);
        Ok(Some(overlay))
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn prune_expired(&mut self, gfx: &Gfx, pointer: POINT) -> Result<bool> {
        let now = Instant::now();
        let hovering = contains(self.bounds, pointer);
        if hovering {
            return Ok(true);
        }
        let before = self.toasts.len();
        self.toasts.retain(|t| t.expires_at > now);
        if self.toasts.is_empty() {
            return Ok(false);
        }
        if self.toasts.len() != before {
            self.relayout(gfx)?;
        }
        Ok(true)
    }

    pub fn dismiss(&mut self, gfx: &Gfx, id: i64) -> Result<bool> {
        self.toasts.retain(|t| t.item.id != id);
        if self.toasts.is_empty() {
            return Ok(false);
        }
        self.relayout(gfx)?;
        Ok(true)
    }

    fn relayout(&mut self, gfx: &Gfx) -> Result<()> {
        let px = |v: f32| (v * self.scale).round();
        let card_h = px(CARD_MIN_H) as i32;
        let gap = px(CARD_GAP) as i32;
        let width = self.bounds.right - self.bounds.left;
        let height =
            self.toasts.len() as i32 * card_h + (self.toasts.len() as i32 - 1).max(0) * gap;
        self.bounds.bottom = self.bounds.top + height;
        let close_side = px(20.0);
        for (i, toast) in self.toasts.iter_mut().enumerate() {
            let cy = i as f32 * (card_h + gap) as f32;
            toast.card_rect = rect_f(0.0, cy, width as f32, card_h as f32);
            toast.close_rect = rect_f(
                width as f32 - px(10.0) - close_side,
                cy + px(10.0),
                close_side,
                close_side,
            );
        }
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                self.bounds.left,
                self.bounds.top,
                width,
                height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
        self.rebuild(gfx, false)
    }

    fn hit(&self, point: POINT) -> Option<ToastAction> {
        for t in &self.toasts {
            if contains(t.close_rect, point) {
                return Some(ToastAction::DismissToast(t.item.id));
            }
            if contains(t.card_rect, point) {
                return Some(ToastAction::OpenCenter);
            }
        }
        None
    }

    pub fn handle_press(&mut self, point: POINT) {
        self.pressed = self.hit(point);
        self.pressed_empty = self.pressed.is_none();
    }

    pub fn handle_release(&mut self, point: POINT) -> Option<ToastAction> {
        let empty = std::mem::take(&mut self.pressed_empty);
        let pressed = self.pressed.take();
        let hit = self.hit(point);
        if let Some(action) = pressed {
            return (hit == Some(action.clone())).then_some(action);
        }
        (empty && hit.is_none()).then_some(ToastAction::DismissAll)
    }

    pub fn rebuild(&mut self, gfx: &Gfx, animate_enter: bool) -> Result<()> {
        let c = &gfx.compositor;
        let root = c.CreateContainerVisual()?;
        let layers = root.Children()?;
        let px = |v: f32| (v * self.scale).round();
        let theme = Theme::for_popup_look(self.look);
        let ink = if theme.light { Ink::Dark } else { Ink::Light };
        let sys_accent = accent_color().unwrap_or(if theme.light {
            [0, 103, 192]
        } else {
            [96, 205, 255]
        });
        let pill_fill = if theme.light {
            Color {
                A: 18,
                R: 0,
                G: 0,
                B: 0,
            }
        } else {
            Color {
                A: 24,
                R: 255,
                G: 255,
                B: 255,
            }
        };
        let accent_bg = Color {
            A: if theme.light { 36 } else { 48 },
            R: sys_accent[0],
            G: sys_accent[1],
            B: sys_accent[2],
        };

        let mut zones = Vec::new();
        let icon_side = px(22.0).max(16.0) as u32;
        for toast in &self.toasts {
            let r = toast.card_rect;
            let cw = (r.right - r.left) as f32;
            let ch = (r.bottom - r.top) as f32;
            let card = theme.panel(gfx, Vector2 { X: cw, Y: ch }, px(16.0), self.scale)?;
            card.SetOffset(Vector3 {
                X: r.left as f32,
                Y: r.top as f32,
                Z: 0.0,
            })?;
            let cl = card.Children()?;

            let badge = rect_f(px(12.0), px(10.0), icon_side as f32, icon_side as f32);
            if !toast.item.app_id.is_empty()
                && let Some(icon) = apps::cached_app_icon(&toast.item.app_id, icon_side)
                && let Ok(brush) = gfx.icon_brush(&icon, icon_side)
            {
                add_sprite(
                    c,
                    &cl,
                    &brush,
                    (badge.left as f32, badge.top as f32),
                    (icon_side as f32, icon_side as f32),
                    1.0,
                )?;
            } else {
                add_rounded_box(c, &cl, badge, px(6.0), accent_bg)?;
                let bell = gfx.glyph_brush(&[('\u{EA8F}', 0.85)], self.scale, ink)?;
                add_sprite(
                    c,
                    &cl,
                    &bell.brush,
                    (
                        badge.left as f32 + (icon_side as f32 - bell.width) * 0.5,
                        badge.top as f32 + (icon_side as f32 - bell.height) * 0.5,
                    ),
                    (bell.width, bell.height),
                    0.92,
                )?;
            }

            let text_left = px(12.0) + icon_side as f32 + px(8.0);
            let close_local = rect_f(
                toast.close_rect.left as f32 - r.left as f32,
                toast.close_rect.top as f32 - r.top as f32,
                (toast.close_rect.right - toast.close_rect.left) as f32,
                (toast.close_rect.bottom - toast.close_rect.top) as f32,
            );
            let header_w = (close_local.left as f32 - text_left - px(8.0)).max(60.0);
            let app_brush =
                gfx.text_brush_fitted(&toast.item.app_name, self.scale, 11.0, true, ink, header_w)?;
            add_sprite(
                c,
                &cl,
                &app_brush.brush,
                (text_left, px(12.0)),
                (app_brush.width, app_brush.height),
                0.78,
            )?;

            add_rounded_box(c, &cl, close_local, px(10.0), pill_fill)?;
            let cg = gfx.glyph_brush(&[('\u{E711}', 0.72)], self.scale, ink)?;
            let cside = (close_local.right - close_local.left) as f32;
            add_sprite(
                c,
                &cl,
                &cg.brush,
                (
                    close_local.left as f32 + (cside - cg.width) * 0.5,
                    close_local.top as f32 + (cside - cg.height) * 0.5,
                ),
                (cg.width, cg.height),
                0.85,
            )?;

            let title_w = cw - px(24.0);
            let title_brush =
                gfx.text_brush_fitted(&toast.item.title, self.scale, 12.5, true, ink, title_w)?;
            add_sprite(
                c,
                &cl,
                &title_brush.brush,
                (px(12.0), px(36.0)),
                (title_brush.width, title_brush.height),
                0.98,
            )?;
            if !toast.item.body.trim().is_empty() {
                let single_line = toast.item.body.replace('\n', " ");
                let body_brush = gfx.text_brush_fitted(
                    single_line.trim(),
                    self.scale,
                    11.0,
                    false,
                    ink,
                    title_w,
                )?;
                add_sprite(
                    c,
                    &cl,
                    &body_brush.brush,
                    (px(12.0), px(57.0)),
                    (body_brush.width, body_brush.height),
                    0.76,
                )?;
            }

            zones.push((toast.card_rect, HoverCursor::Hand));
            zones.push((toast.close_rect, HoverCursor::Hand));
            layers.InsertAtTop(&card)?;
        }

        set_zones(self.hwnd, zones);
        if animate_enter && system::animations_enabled() {
            let start_x = 28.0 * self.scale;
            let _ = root.SetOffset(Vector3 {
                X: start_x,
                Y: 0.0,
                Z: 0.0,
            });
            let _ = root.SetOpacity(0.0);
            if let (Ok(ease), Ok(ax), Ok(ao)) = (
                c.CreateCubicBezierEasingFunction(Vector2::new(0.16, 1.0), Vector2::new(0.3, 1.0)),
                c.CreateScalarKeyFrameAnimation(),
                c.CreateScalarKeyFrameAnimation(),
            ) {
                let dur = TimeSpan {
                    Duration: 220 * 10_000,
                };
                let _ = ax.SetDuration(dur);
                let _ = ax.InsertKeyFrame(0.0, start_x);
                let _ = ax.InsertKeyFrameWithEasingFunction(1.0, 0.0, &ease);
                let _ = ao.SetDuration(dur);
                let _ = ao.InsertKeyFrame(0.0, 0.0);
                let _ = ao.InsertKeyFrameWithEasingFunction(1.0, 1.0, &ease);
                let _ = root.StartAnimation(h!("Offset.X"), &ax);
                let _ = root.StartAnimation(h!("Opacity"), &ao);
            }
        }
        self.target.SetRoot(&root)?;
        Ok(())
    }

    pub fn refresh_backdrops(&self, gfx: &Gfx) -> Result<()> {
        gfx.refresh_backdrops(&self.target.Root()?.cast()?)?;
        Ok(())
    }
}

impl Drop for ToastOverlay {
    fn drop(&mut self) {
        crate::cursor::clear(self.hwnd);
        // SAFETY: Releases capture if held and destroys our owned HWND.
        unsafe {
            if GetCapture() == self.hwnd {
                let _ = ReleaseCapture();
            }
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn create_window(bounds: RECT) -> Result<HWND> {
    static CLASS: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    // SAFETY: Standard Win32 non-activating topmost overlay creation on UI thread.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = w!("MuelleToastOverlay");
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
        Ok(hwnd)
    }
}

pub(crate) fn arm_timer(main_hwnd: HWND, active: bool) {
    // SAFETY: One-shot / interval timer owned cleanly by `main_hwnd`.
    unsafe {
        if active {
            SetTimer(Some(main_hwnd), TICK_TIMER, 500, None);
        } else {
            let _ = KillTimer(Some(main_hwnd), TICK_TIMER);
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
        WM_CLOSE | WM_RBUTTONUP => {
            post_window_event(POPUP_EVENT, hwnd, ACTION_CLOSE);
            return LRESULT(0);
        }
        WM_LBUTTONDOWN | WM_MBUTTONDOWN => {
            let mut rect = RECT::default();
            // SAFETY: Valid rect output for live toast HWND.
            let _ = unsafe { GetClientRect(hwnd, &mut rect) };
            if !contains(rect, point) {
                post_window_event(POPUP_EVENT, hwnd, ACTION_CLOSE);
            } else if msg == WM_LBUTTONDOWN {
                unsafe {
                    SetCapture(hwnd);
                }
                post_window_event(POPUP_EVENT, hwnd, ACTION_PRESS_FLAG - (l.0 as u32 as isize));
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            unsafe {
                if GetCapture() == hwnd {
                    let _ = ReleaseCapture();
                }
            }
            post_window_event(POPUP_EVENT, hwnd, l.0 as u32 as isize);
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            crate::cursor::refresh(hwnd);
            return LRESULT(0);
        }
        WM_SETCURSOR => {
            if let Some(res) = handle_set_cursor(hwnd, l) {
                return res;
            }
        }
        WM_TIMER => return LRESULT(0),
        _ => {}
    }
    // SAFETY: Standard Win32 default handling.
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

pub(crate) fn decode(raw: isize) -> DecodedEvent {
    decode_event(raw)
}
