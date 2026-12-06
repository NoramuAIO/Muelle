//! Custom frosted glass Muelle notification toast banners + live Windows DB watcher.

use std::{
    collections::HashSet,
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::Result;
use chrono::{DateTime, Local};
use muelle_shell::{
    apps,
    icons::{self, IconImage},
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
    gfx::{Gfx, Ink, LabelBrush},
    scene::Theme,
    start_menu::{
        ACTION_CLOSE, ACTION_PRESS_FLAG, DecodedEvent, add_rounded_box, add_sprite, contains,
        decode_event, post_window_event, rect_f,
    },
};

pub(crate) const TOAST_ARRIVED: u32 = WM_APP + 142;
pub(crate) const POPUP_EVENT: u32 = WM_APP + 143;
pub(crate) const TICK_TIMER: usize = 144;

const TOAST_WIDTH: f32 = 360.0;
const CARD_MIN_H: f32 = 74.0;
const CARD_MAX_H: f32 = 146.0;
const CARD_GAP: f32 = 10.0;
const SCREEN_MARGIN: f32 = 14.0;
const MAX_VISIBLE: usize = 3;
const LIFETIME: Duration = Duration::from_secs(6);
const MAX_SEEN_IDS: usize = 128;

#[derive(Default, PartialEq, Eq)]
struct DbWalFingerprint {
    db_len: u64,
    db_change_counter: [u8; 4],
    wal_len: u64,
    wal_head: [u8; 32],
    wal_tail: [u8; 32],
}

fn read_db_wal_fingerprint(dir: &Path) -> DbWalFingerprint {
    let mut fp = DbWalFingerprint::default();
    if let Ok(mut db) = File::open(dir.join("wpndatabase.db")) {
        fp.db_len = db.metadata().map(|m| m.len()).unwrap_or(0);
        if fp.db_len >= 28 && db.seek(SeekFrom::Start(24)).is_ok() {
            let _ = db.read_exact(&mut fp.db_change_counter);
        }
    }
    if let Ok(mut wal) = File::open(dir.join("wpndatabase.db-wal")) {
        fp.wal_len = wal.metadata().map(|m| m.len()).unwrap_or(0);
        let head_n = fp.wal_len.min(32) as usize;
        if head_n > 0 {
            let _ = wal.read_exact(&mut fp.wal_head[..head_n]);
        }
        if fp.wal_len > 32 && wal.seek(SeekFrom::Start(fp.wal_len - 32)).is_ok() {
            let _ = wal.read_exact(&mut fp.wal_tail);
        }
    }
    fp
}

fn warm_app_icons(items: &[NotificationItem]) {
    for item in items {
        if item.app_id.is_empty() {
            continue;
        }
        let query = if item.app_id.contains('!') {
            format!("shell:AppsFolder\\{}", item.app_id)
        } else {
            item.app_id.clone()
        };
        let _ = apps::load_app_icon_cached(&query, 48);
    }
}

/// Event-driven + WAL-fingerprint watcher over `%LOCALAPPDATA%\Microsoft\Windows\Notifications`.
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
                let mut seen: HashSet<i64> = initial.iter().map(|n| n.id).collect();
                let mut last_fp = read_db_wal_fingerprint(&dir);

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
                    // Bounded wait catches both directory change events and open SQLite WAL
                    // appends that bypass NTFS directory mtime notifications.
                    // SAFETY: Valid notification handle for this thread's watch loop.
                    let wait = unsafe { WaitForSingleObject(handle, 350) };
                    if stop_flag.load(Ordering::Acquire) {
                        break;
                    }
                    let signaled = wait.0 == 0;
                    if signaled {
                        thread::sleep(Duration::from_millis(70));
                        // SAFETY: Re-arm directory change notification handle.
                        unsafe {
                            let _ = FindNextChangeNotification(handle);
                        }
                    }
                    let fp = read_db_wal_fingerprint(&dir);
                    if !signaled && fp == last_fp {
                        continue;
                    }
                    last_fp = fp;
                    let latest = notifications::load_recent();
                    let mut fresh: Vec<NotificationItem> = latest
                        .into_iter()
                        .filter(|item| {
                            !seen.contains(&item.id)
                                && (item.id > last_id || item.arrival_unix > last_arrival)
                        })
                        .collect();
                    if !fresh.is_empty() {
                        fresh.sort_by_key(|i| i.id);
                        if seen.len() > MAX_SEEN_IDS {
                            seen.retain(|&id| id >= last_id.saturating_sub(40));
                        }
                        for item in &fresh {
                            seen.insert(item.id);
                            last_id = last_id.max(item.id);
                            last_arrival = last_arrival.max(item.arrival_unix);
                        }
                        warm_app_icons(&fresh);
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

struct PreparedToast {
    app_brush: LabelBrush,
    title_brush: LabelBrush,
    body_brush: Option<LabelBrush>,
    icon: Option<IconImage>,
    card_h: i32,
}

fn format_toast_time(arrival_unix: i64) -> String {
    if arrival_unix <= 0 {
        return String::new();
    }
    let now_unix = chrono::Utc::now().timestamp();
    if (now_unix - arrival_unix).abs() < 90 {
        return crate::strings::text().toast_now.to_owned();
    }
    DateTime::from_timestamp(arrival_unix, 0)
        .map(|dt| dt.with_timezone(&Local).format("%H:%M").to_string())
        .unwrap_or_default()
}

fn load_toast_visual_icon(item: &NotificationItem, side: u32) -> Option<IconImage> {
    if let Some(path) = item.image_path.as_deref()
        && let Some(img) = icons::load_file_image(Path::new(path), side)
    {
        return Some(img);
    }
    if item.app_id.is_empty() {
        return None;
    }
    if item.app_id.contains('!') {
        let aumid = format!("shell:AppsFolder\\{}", item.app_id);
        if let Some(img) =
            apps::cached_app_icon(&aumid, side).or_else(|| apps::load_app_icon_cached(&aumid, side))
        {
            return Some(img);
        }
    }
    apps::cached_app_icon(&item.app_id, side)
        .or_else(|| apps::load_app_icon_cached(&item.app_id, side))
}

fn prepare_card(
    gfx: &Gfx,
    scale: f32,
    card_width: f32,
    ink: Ink,
    item: &NotificationItem,
) -> Result<PreparedToast> {
    let px = |v: f32| (v * scale).round();
    let icon_side = px(38.0).max(24.0) as u32;
    let text_left = px(14.0) + icon_side as f32 + px(12.0);
    let text_w = (card_width - text_left - px(14.0)).max(80.0);
    let header_w = (text_w - px(26.0)).max(60.0);

    let time = format_toast_time(item.arrival_unix);
    let header = if time.is_empty() {
        item.app_name.clone()
    } else {
        format!("{} · {time}", item.app_name)
    };
    let app_brush = gfx.text_brush_fitted(&header, scale, 10.5, true, ink, header_w)?;
    let title_brush =
        gfx.text_brush_wrapped(&item.title, scale, 12.5, true, ink, (text_w, px(38.0)))?;
    let body_trimmed = item.body.trim();
    let body_brush = if body_trimmed.is_empty() {
        None
    } else {
        Some(gfx.text_brush_wrapped(body_trimmed, scale, 11.5, false, ink, (text_w, px(54.0)))?)
    };
    let mut content_h = px(28.0) + title_brush.height + px(12.0);
    if let Some(body) = &body_brush {
        content_h += px(3.0) + body.height;
    }
    let card_h = content_h.clamp(px(CARD_MIN_H), px(CARD_MAX_H)).round() as i32;
    let icon = load_toast_visual_icon(item, icon_side);
    Ok(PreparedToast {
        app_brush,
        title_brush,
        body_brush,
        icon,
        card_h,
    })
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

        let theme = Theme::for_popup_look(look);
        let ink = if theme.light { Ink::Dark } else { Ink::Light };
        let width = px(TOAST_WIDTH) as i32;
        let gap = px(CARD_GAP) as i32;
        let prepared: Vec<PreparedToast> = live
            .iter()
            .map(|item| prepare_card(gfx, scale, width as f32, ink, item))
            .collect::<Result<_>>()?;
        let height: i32 = prepared.iter().map(|p| p.card_h).sum::<i32>()
            + (prepared.len() as i32 - 1).max(0) * gap;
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
        let mut cy = 0.0f32;
        let toasts: Vec<LiveToast> = live
            .into_iter()
            .zip(prepared.iter())
            .map(|(item, prep)| {
                let card_h = prep.card_h as f32;
                let card_rect = rect_f(0.0, cy, width as f32, card_h);
                let close_rect = rect_f(
                    width as f32 - px(10.0) - close_side,
                    cy + px(10.0),
                    close_side,
                    close_side,
                );
                cy += card_h + gap as f32;
                LiveToast {
                    item,
                    card_rect,
                    close_rect,
                    expires_at: now + LIFETIME,
                }
            })
            .collect();

        let is_new = existing.is_none();
        let mut overlay = if let Some(mut old) = existing {
            old.scale = scale;
            old.look = look;
            old.bounds = bounds;
            old.toasts = toasts;
            old.pressed = None;
            old.pressed_empty = false;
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
            Self {
                hwnd,
                target,
                scale,
                look,
                bounds,
                toasts,
                pressed: None,
                pressed_empty: false,
            }
        };

        // Compose root visuals BEFORE making the window visible to prevent any white/blank frame flash.
        overlay.rebuild_prepared(gfx, &prepared, true)?;
        // SAFETY: Repositions/reveals non-activating topmost overlay on UI thread.
        unsafe {
            if is_new {
                let _ = ShowWindow(overlay.hwnd, SW_SHOWNOACTIVATE);
            } else {
                let _ = SetWindowPos(
                    overlay.hwnd,
                    Some(HWND_TOPMOST),
                    bounds.left,
                    bounds.top,
                    width,
                    height,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
        }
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
        let theme = Theme::for_popup_look(self.look);
        let ink = if theme.light { Ink::Dark } else { Ink::Light };
        let width = self.bounds.right - self.bounds.left;
        let gap = px(CARD_GAP) as i32;
        let prepared: Vec<PreparedToast> = self
            .toasts
            .iter()
            .map(|t| prepare_card(gfx, self.scale, width as f32, ink, &t.item))
            .collect::<Result<_>>()?;
        let height: i32 = prepared.iter().map(|p| p.card_h).sum::<i32>()
            + (prepared.len() as i32 - 1).max(0) * gap;
        self.bounds.bottom = self.bounds.top + height;
        let close_side = px(20.0);
        let mut cy = 0.0f32;
        for (toast, prep) in self.toasts.iter_mut().zip(prepared.iter()) {
            let card_h = prep.card_h as f32;
            toast.card_rect = rect_f(0.0, cy, width as f32, card_h);
            toast.close_rect = rect_f(
                width as f32 - px(10.0) - close_side,
                cy + px(10.0),
                close_side,
                close_side,
            );
            cy += card_h + gap as f32;
        }
        self.rebuild_prepared(gfx, &prepared, false)?;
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
        Ok(())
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

    fn rebuild_prepared(
        &mut self,
        gfx: &Gfx,
        prepared: &[PreparedToast],
        animate_enter: bool,
    ) -> Result<()> {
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
            A: if theme.light { 38 } else { 52 },
            R: sys_accent[0],
            G: sys_accent[1],
            B: sys_accent[2],
        };

        let mut zones = Vec::new();
        let icon_side = px(38.0).max(24.0) as u32;
        for (toast, prep) in self.toasts.iter().zip(prepared.iter()) {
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

            let badge_x = px(14.0);
            let badge_y = px(14.0);
            if let Some(icon) = &prep.icon
                && let Ok(brush) = gfx.icon_brush(icon, icon_side)
            {
                let icon_wrap = c.CreateContainerVisual()?;
                icon_wrap.SetSize(Vector2::new(icon_side as f32, icon_side as f32))?;
                icon_wrap.SetOffset(Vector3::new(badge_x, badge_y, 0.0))?;
                let clip_geo = c.CreateRoundedRectangleGeometry()?;
                clip_geo.SetSize(Vector2::new(icon_side as f32, icon_side as f32))?;
                clip_geo.SetCornerRadius(Vector2::new(px(9.0), px(9.0)))?;
                icon_wrap.SetClip(&c.CreateGeometricClipWithGeometry(&clip_geo)?)?;
                let icon_layers = icon_wrap.Children()?;
                add_sprite(
                    c,
                    &icon_layers,
                    &brush,
                    (0.0, 0.0),
                    (icon_side as f32, icon_side as f32),
                    1.0,
                )?;
                cl.InsertAtTop(&icon_wrap)?;
            } else {
                let badge = rect_f(badge_x, badge_y, icon_side as f32, icon_side as f32);
                add_rounded_box(c, &cl, badge, px(9.0), accent_bg)?;
                let bell = gfx.glyph_brush(&[('\u{EA8F}', 0.88)], self.scale, ink)?;
                add_sprite(
                    c,
                    &cl,
                    &bell.brush,
                    (
                        badge_x + (icon_side as f32 - bell.width) * 0.5,
                        badge_y + (icon_side as f32 - bell.height) * 0.5,
                    ),
                    (bell.width, bell.height),
                    0.94,
                )?;
            }

            let text_left = badge_x + icon_side as f32 + px(12.0);
            let close_local = rect_f(
                toast.close_rect.left as f32 - r.left as f32,
                toast.close_rect.top as f32 - r.top as f32,
                (toast.close_rect.right - toast.close_rect.left) as f32,
                (toast.close_rect.bottom - toast.close_rect.top) as f32,
            );
            add_sprite(
                c,
                &cl,
                &prep.app_brush.brush,
                (text_left, px(11.0)),
                (prep.app_brush.width, prep.app_brush.height),
                0.66,
            )?;

            let cside = (close_local.right - close_local.left) as f32;
            add_rounded_box(c, &cl, close_local, cside * 0.5, pill_fill)?;
            let cg = gfx.glyph_brush(&[('\u{E711}', 0.72)], self.scale, ink)?;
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

            let title_y = px(28.0);
            add_sprite(
                c,
                &cl,
                &prep.title_brush.brush,
                (text_left, title_y),
                (prep.title_brush.width, prep.title_brush.height),
                0.98,
            )?;
            if let Some(body) = &prep.body_brush {
                let body_y = title_y + prep.title_brush.height + px(3.0);
                add_sprite(
                    c,
                    &cl,
                    &body.brush,
                    (text_left, body_y),
                    (body.width, body.height),
                    0.78,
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
