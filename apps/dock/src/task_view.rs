//! Redesigned DirectComposition glass Task View (`Win+Tab`) overlay with
//! Virtual Desktops switcher, live DWM thumbnails, search filtering, and close controls.

use std::{
    collections::HashMap,
    sync::{Arc, OnceLock},
};

use anyhow::Result;
use muelle_config::WinTabDetailedConfig;
use muelle_shell::{
    icons::IconImage, launcher, system::accent_color, task_view::VirtualDesktopInfo,
};
use windows::{
    UI::{
        Color,
        Composition::{ContainerVisual, Desktop::DesktopWindowTarget},
    },
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Dwm::{DWMWA_USE_HOSTBACKDROPBRUSH, DwmSetWindowAttribute},
        System::{LibraryLoader::GetModuleHandleW, WinRT::Composition::ICompositorDesktopInterop},
        UI::{
            Input::KeyboardAndMouse::{
                SetCapture, SetFocus, VK_BACK, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT,
                VK_TAB, VK_UP,
            },
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, HWND_TOPMOST,
                MA_ACTIVATE, RegisterClassW, SW_SHOW, SWP_NOACTIVATE, SWP_SHOWWINDOW,
                SetForegroundWindow, SetWindowPos, ShowWindow, WA_INACTIVE, WM_ACTIVATE, WM_APP,
                WM_CHAR, WM_CLOSE, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE,
                WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONUP, WM_SETCURSOR, WNDCLASSW,
                WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
            },
        },
    },
    core::{BOOL, Interface, w},
};
use windows_numerics::{Vector2, Vector3};

use crate::{
    alt_tab::{LiveThumb, update_live_thumbnail},
    appearance::Look,
    cursor::{HoverCursor, clip_to, handle_set_cursor, set_zones},
    gfx::{Gfx, Ink},
    scene::Theme,
    start_menu::{add_rounded_box, add_sprite, contains, post_window_event, rect_f},
    strings,
};

pub(crate) static CONTEXT_MENU_OPEN: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub(crate) const POPUP_EVENT: u32 = WM_APP + 139;

const ACTION_CLOSE: isize = -1;
const ACTION_KEY_FLAG: isize = -0x2_0000_0000;
const ACTION_CHAR_FLAG: isize = -0x4_0000_0000;
const ACTION_SCROLL_FLAG: isize = -0x6_0000_0000;
const ACTION_HOVER_FLAG: isize = 0x1_0000_0000;
const ACTION_CLICK_FLAG: isize = 0x2_0000_0000;
const ACTION_PRESS_FLAG: isize = 0x3_0000_0000;
const ACTION_RCLICK_FLAG: isize = 0x4_0000_0000;

#[derive(Clone, Debug)]
pub struct TaskViewEntry {
    pub hwnd: isize,
    pub title: String,
    pub app_id: String,
    pub app_name: String,
    pub icon: Option<Arc<IconImage>>,
    pub desktop_guid: Option<String>,
    pub desktop_name: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TaskViewHit {
    Dismiss,
    FocusSearch,
    ClearSearch,
    SelectDesktop(usize),
    NewDesktop,
    CloseDesktop,
    SelectWindow(isize),
    CloseWindow(isize),
    MoveToNextDesktop(isize),
    MoveWindowToDesktop { hwnd: isize, desktop_index: usize },
    MoveWindowToNewDesktop(isize),
    ContextMenu { hwnd: isize, screen_anchor: POINT },
}

#[derive(Clone, Debug)]
pub struct TaskViewCardSlot {
    pub hwnd: isize,
    pub card_rect: RECT,
    pub thumb_rect: RECT,
    pub close_rect: Option<RECT>,
    pub move_rect: Option<RECT>,
}

#[derive(Clone, Debug)]
pub struct TaskViewLayout {
    pub bounds: RECT,
    pub width: f32,
    pub height: f32,
    pub dismiss_rect: RECT,
    pub desktops_bar_rect: Option<RECT>,
    pub desktop_pills: Vec<(usize, RECT, bool)>,
    pub close_desktop_rect: Option<RECT>,
    pub new_desktop_rect: Option<RECT>,
    pub search_box: Option<RECT>,
    pub clear_search_rect: Option<RECT>,
    pub viewport: RECT,
    pub cards: Vec<TaskViewCardSlot>,
    pub scroll_max: f32,
    pub columns: usize,
}

impl TaskViewLayout {
    #[must_use]
    pub fn compute(
        screen: RECT,
        dock_rect: Option<RECT>,
        desktops: &[VirtualDesktopInfo],
        filtered_hwnds: &[isize],
        cfg: &WinTabDetailedConfig,
        scale: f32,
        searching: bool,
    ) -> Self {
        let px = |v: f32| (v * scale).round();
        let sw = (screen.right - screen.left).max(400) as f32;
        let top_margin = px(44.0) as i32;
        let bottom_limit = dock_rect
            .filter(|r| r.top > screen.top + (screen.bottom - screen.top) / 2)
            .map_or(screen.bottom - px(24.0) as i32, |r| r.top - px(16.0) as i32);
        let avail_h = (bottom_limit - (screen.top + top_margin)).max(px(320.0) as i32) as f32;

        let pad = px(22.0);
        let gap = px(14.0);
        let cols = (cfg.max_columns as usize)
            .clamp(2, 6)
            .min(filtered_hwnds.len().max(1));
        let max_w = (sw * 0.88).max(px(460.0));
        let raw_card_w = px(cfg.card_width_px.clamp(150.0, 360.0));
        let card_w = ((max_w - 2.0 * pad - gap * (cols.saturating_sub(1) as f32)) / cols as f32)
            .min(raw_card_w)
            .max(px(140.0));
        let card_h = px(cfg.card_height_px.clamp(110.0, 280.0));

        let min_panel_w = px(if desktops.len() > 1 { 640.0 } else { 540.0 }).min(max_w);
        let grid_w = cols as f32 * card_w + gap * (cols.saturating_sub(1) as f32);
        let width = (grid_w + 2.0 * pad).clamp(min_panel_w, max_w).round();
        let inner_w = width - 2.0 * pad;

        let mut y = pad;
        let title_row_h = px(34.0);
        let btn_s = px(28.0);
        let dismiss_rect = rect_f(
            width - pad - btn_s,
            y + (title_row_h - btn_s) * 0.5,
            btn_s,
            btn_s,
        );

        let search_box = cfg.show_search.then(|| {
            let sw_box = px(220.0).min((inner_w - px(210.0)).max(px(140.0)));
            let right_x = dismiss_rect.left as f32 - px(10.0);
            rect_f(right_x - sw_box, y + px(1.0), sw_box, title_row_h - px(2.0))
        });
        let clear_search_rect = search_box.filter(|_| searching).map(|sb| {
            let cs = px(20.0);
            rect_f(
                sb.right as f32 - px(6.0) - cs,
                sb.top as f32 + ((sb.bottom - sb.top) as f32 - cs) * 0.5,
                cs,
                cs,
            )
        });
        y += title_row_h + px(12.0);

        let mut desktop_pills = Vec::new();
        let mut new_desktop_rect = None;
        let mut close_desktop_rect = None;
        let desktops_bar_rect = if cfg.show_desktops {
            let bar_h = px(36.0);
            let bar = rect_f(pad, y, inner_w, bar_h);
            let new_w = px(112.0);
            let pill_h = px(28.0);
            let pill_y = y + (bar_h - pill_h) * 0.5;
            let new_r = rect_f(width - pad - new_w, pill_y, new_w, pill_h);
            new_desktop_rect = Some(new_r);

            let max_pills_w = (new_r.left as f32 - pad - px(10.0)).max(px(140.0));
            let count = desktops.len().max(1);
            let pill_gap = px(8.0);
            let each_w = ((max_pills_w - pill_gap * (count.saturating_sub(1) as f32))
                / count as f32)
                .min(px(154.0))
                .max(px(74.0));
            let mut px_x = pad;
            for (idx, d) in desktops.iter().enumerate() {
                if px_x + each_w > pad + max_pills_w + 1.0 {
                    break;
                }
                let r = rect_f(px_x, pill_y, each_w, pill_h);
                if d.is_current && desktops.len() > 1 {
                    let cs = px(18.0);
                    close_desktop_rect = Some(rect_f(
                        r.right as f32 - px(5.0) - cs,
                        pill_y + (pill_h - cs) * 0.5,
                        cs,
                        cs,
                    ));
                }
                desktop_pills.push((idx, r, d.is_current));
                px_x += each_w + pill_gap;
            }
            y += bar_h + px(14.0);
            Some(bar)
        } else {
            None
        };

        let rows = if filtered_hwnds.is_empty() {
            1
        } else {
            filtered_hwnds.len().div_ceil(cols)
        };
        let grid_total_h = if filtered_hwnds.is_empty() {
            px(130.0)
        } else {
            rows as f32 * card_h + gap * (rows.saturating_sub(1) as f32)
        };
        let desired_h = (y + grid_total_h + pad).round();
        let max_panel_h = (avail_h * 0.88).max(y + px(140.0));
        let height = desired_h.min(max_panel_h).round();
        let viewport_h = (height - y - pad).max(px(110.0));
        let viewport = rect_f(pad, y, inner_w, viewport_h);
        let scroll_max = (grid_total_h - viewport_h).max(0.0);

        let actual_grid_w = cols as f32 * card_w + gap * (cols.saturating_sub(1) as f32);
        let x_start = ((inner_w - actual_grid_w) * 0.5).max(0.0);
        let mut cards = Vec::with_capacity(filtered_hwnds.len());
        let header_h = px(32.0);
        let pad_thumb = px(8.0);
        for (idx, &hwnd) in filtered_hwnds.iter().enumerate() {
            let col = idx % cols;
            let row = idx / cols;
            let cx = x_start + col as f32 * (card_w + gap);
            let cy = row as f32 * (card_h + gap);
            let card_rect = rect_f(cx, cy, card_w, card_h);
            let thumb_rect = RECT {
                left: viewport.left + (cx + pad_thumb).round() as i32,
                top: viewport.top + (cy + header_h).round() as i32,
                right: viewport.left + (cx + card_w - pad_thumb).round() as i32,
                bottom: viewport.top + (cy + card_h - pad_thumb).round() as i32,
            };
            let close_rect = cfg.show_close_button.then(|| {
                let cs = px(20.0);
                rect_f(cx + card_w - cs - px(6.0), cy + px(6.0), cs, cs)
            });
            let move_rect = (cfg.show_desktops && desktops.len() > 1).then(|| {
                let ms = px(20.0);
                let right_limit =
                    close_rect.map_or(cx + card_w - px(6.0), |r| r.left as f32 - px(4.0));
                rect_f(right_limit - ms, cy + px(6.0), ms, ms)
            });
            cards.push(TaskViewCardSlot {
                hwnd,
                card_rect,
                thumb_rect,
                close_rect,
                move_rect,
            });
        }

        let left = screen.left + ((screen.right - screen.left - width as i32) / 2);
        let top = (screen.top + top_margin + ((avail_h - height) * 0.5).round() as i32)
            .clamp(screen.top + px(28.0) as i32, bottom_limit - height as i32);

        Self {
            bounds: RECT {
                left,
                top,
                right: left + width as i32,
                bottom: top + height as i32,
            },
            width,
            height,
            dismiss_rect,
            desktops_bar_rect,
            desktop_pills,
            close_desktop_rect,
            new_desktop_rect,
            search_box,
            clear_search_rect,
            viewport,
            cards,
            scroll_max,
            columns: cols,
        }
    }

    #[must_use]
    pub fn hit(&self, point: POINT, scroll_offset: f32) -> Option<TaskViewHit> {
        if contains(self.dismiss_rect, point) {
            return Some(TaskViewHit::Dismiss);
        }
        if let Some(cr) = self.clear_search_rect
            && contains(cr, point)
        {
            return Some(TaskViewHit::ClearSearch);
        }
        if let Some(sb) = self.search_box
            && contains(sb, point)
        {
            return Some(TaskViewHit::FocusSearch);
        }
        if let Some(cr) = self.close_desktop_rect
            && contains(cr, point)
        {
            return Some(TaskViewHit::CloseDesktop);
        }
        if let Some(nr) = self.new_desktop_rect
            && contains(nr, point)
        {
            return Some(TaskViewHit::NewDesktop);
        }
        for &(idx, r, _) in &self.desktop_pills {
            if contains(r, point) {
                return Some(TaskViewHit::SelectDesktop(idx));
            }
        }
        if contains(self.viewport, point) {
            let vp_pt = POINT {
                x: point.x - self.viewport.left,
                y: point.y - self.viewport.top + scroll_offset.round() as i32,
            };
            for slot in &self.cards {
                if let Some(cr) = slot.close_rect
                    && contains(cr, vp_pt)
                {
                    return Some(TaskViewHit::CloseWindow(slot.hwnd));
                }
                if let Some(mr) = slot.move_rect
                    && contains(mr, vp_pt)
                {
                    return Some(TaskViewHit::MoveToNextDesktop(slot.hwnd));
                }
                if contains(slot.card_rect, vp_pt) {
                    return Some(TaskViewHit::SelectWindow(slot.hwnd));
                }
            }
        }
        None
    }

    fn hover_state(&self, point: POINT, scroll_offset: f32) -> (Option<usize>, Option<usize>) {
        if !contains(self.viewport, point) {
            return (None, None);
        }
        let vp_pt = POINT {
            x: point.x - self.viewport.left,
            y: point.y - self.viewport.top + scroll_offset.round() as i32,
        };
        for (idx, slot) in self.cards.iter().enumerate() {
            if let Some(cr) = slot.close_rect
                && contains(cr, vp_pt)
            {
                return (Some(idx), Some(idx));
            }
            if contains(slot.card_rect, vp_pt) {
                return (Some(idx), None);
            }
        }
        (None, None)
    }
}

pub enum TaskViewWindowEvent {
    Hover(POINT),
    Press(POINT),
    Click(POINT),
    RightClick(POINT),
    Char(char),
    Key(u16),
    Scroll(i16),
    Close,
}

pub(crate) fn decode_task_view_event(raw: isize) -> Option<TaskViewWindowEvent> {
    if raw == ACTION_CLOSE {
        Some(TaskViewWindowEvent::Close)
    } else if raw >= ACTION_RCLICK_FLAG {
        Some(TaskViewWindowEvent::RightClick(unpack_pt(
            raw - ACTION_RCLICK_FLAG,
        )))
    } else if raw >= ACTION_PRESS_FLAG {
        Some(TaskViewWindowEvent::Press(unpack_pt(
            raw - ACTION_PRESS_FLAG,
        )))
    } else if raw >= ACTION_CLICK_FLAG {
        Some(TaskViewWindowEvent::Click(unpack_pt(
            raw - ACTION_CLICK_FLAG,
        )))
    } else if raw >= ACTION_HOVER_FLAG {
        Some(TaskViewWindowEvent::Hover(unpack_pt(
            raw - ACTION_HOVER_FLAG,
        )))
    } else if raw <= ACTION_SCROLL_FLAG {
        let delta = (-(raw - ACTION_SCROLL_FLAG)) as i32 as i16;
        Some(TaskViewWindowEvent::Scroll(delta))
    } else if raw <= ACTION_CHAR_FLAG {
        let code = (-(raw - ACTION_CHAR_FLAG)) as u32;
        char::from_u32(code).map(TaskViewWindowEvent::Char)
    } else if raw <= ACTION_KEY_FLAG {
        Some(TaskViewWindowEvent::Key((-(raw - ACTION_KEY_FLAG)) as u16))
    } else {
        None
    }
}

fn unpack_pt(val: isize) -> POINT {
    POINT {
        x: (val as u32 & 0xffff) as i16 as i32,
        y: ((val as u32 >> 16) & 0xffff) as i16 as i32,
    }
}

pub struct TaskView {
    hwnd: HWND,
    target: DesktopWindowTarget,
    pub screen: RECT,
    pub dock_rect: Option<RECT>,
    pub scale: f32,
    pub look: Look,
    pub cfg: WinTabDetailedConfig,
    pub desktops: Vec<VirtualDesktopInfo>,
    pub entries: Vec<TaskViewEntry>,
    pub query: String,
    pub scroll_offset: f32,
    pub selected: usize,
    hovered_card: Option<usize>,
    hovered_close: Option<usize>,
    hovered_move: Option<usize>,
    drag_candidate: Option<(isize, POINT)>,
    dragging_hwnd: Option<isize>,
    drag_point: POINT,
    drag_desktop: Option<usize>,
    drag_new_desktop: bool,
    thumbs: HashMap<isize, LiveThumb>,
    pub layout: TaskViewLayout,
}

impl TaskView {
    #[expect(
        clippy::too_many_arguments,
        reason = "Task View window requires display placement, theme, config, virtual desktops, and open windows"
    )]
    pub fn open(
        gfx: &Gfx,
        screen: RECT,
        dock_rect: Option<RECT>,
        scale: f32,
        look: Look,
        cfg: WinTabDetailedConfig,
        desktops: Vec<VirtualDesktopInfo>,
        entries: Vec<TaskViewEntry>,
    ) -> Result<Self> {
        let filtered: Vec<isize> = entries.iter().map(|e| e.hwnd).collect();
        let layout =
            TaskViewLayout::compute(screen, dock_rect, &desktops, &filtered, &cfg, scale, false);
        let hwnd = Self::create_window(layout.bounds)?;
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
        let mut view = Self {
            hwnd,
            target,
            screen,
            dock_rect,
            scale,
            look,
            cfg,
            desktops,
            entries,
            query: String::new(),
            scroll_offset: 0.0,
            selected: 0,
            hovered_card: None,
            hovered_close: None,
            hovered_move: None,
            drag_candidate: None,
            dragging_hwnd: None,
            drag_point: POINT::default(),
            drag_desktop: None,
            drag_new_desktop: false,
            thumbs: HashMap::new(),
            layout,
        };
        view.rebuild(gfx)?;
        view.show();
        Ok(view)
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn refresh_backdrops(&self, gfx: &Gfx) -> Result<()> {
        gfx.refresh_backdrops(&self.target.Root()?.cast()?)?;
        Ok(())
    }

    fn filtered_indices(&self) -> Vec<usize> {
        let q = self.query.trim().to_lowercase();
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                q.is_empty()
                    || e.title.to_lowercase().contains(&q)
                    || e.app_name.to_lowercase().contains(&q)
                    || e.app_id.to_lowercase().contains(&q)
            })
            .map(|(idx, _)| idx)
            .collect()
    }

    #[must_use]
    pub fn selected_hwnd(&self) -> Option<isize> {
        self.layout.cards.get(self.selected).map(|c| c.hwnd)
    }

    pub fn focus_search(&mut self, gfx: &Gfx) -> Result<()> {
        self.show();
        self.rebuild_visual_only(gfx)
    }

    pub fn push_char(&mut self, gfx: &Gfx, ch: char) -> Result<()> {
        if !self.cfg.show_search || ch.is_control() || self.query.chars().count() >= 48 {
            return Ok(());
        }
        self.query.push(ch);
        self.scroll_offset = 0.0;
        self.selected = 0;
        self.rebuild(gfx)
    }

    pub fn pop_char(&mut self, gfx: &Gfx) -> Result<()> {
        if self.query.pop().is_some() {
            self.scroll_offset = 0.0;
            self.selected = 0;
            self.rebuild(gfx)?;
        }
        Ok(())
    }

    pub fn clear_search(&mut self, gfx: &Gfx) -> Result<()> {
        if self.query.is_empty() {
            return Ok(());
        }
        self.query.clear();
        self.scroll_offset = 0.0;
        self.selected = 0;
        self.rebuild(gfx)
    }

    pub fn scroll(&mut self, gfx: &Gfx, delta: i16) -> Result<()> {
        if self.layout.scroll_max <= 0.0 || delta == 0 {
            return Ok(());
        }
        let next = (self.scroll_offset - f32::from(delta) / 120.0 * 56.0 * self.scale)
            .clamp(0.0, self.layout.scroll_max);
        if (next - self.scroll_offset).abs() >= 0.5 {
            self.scroll_offset = next;
            self.rebuild_visual_only(gfx)?;
            self.sync_thumbnails();
        }
        Ok(())
    }

    pub fn move_dir(&mut self, gfx: &Gfx, vk: u16) -> Result<()> {
        let len = self.layout.cards.len();
        if len == 0 {
            return Ok(());
        }
        let cols = self.layout.columns.max(1);
        let next = match vk {
            v if v == VK_LEFT.0 => (self.selected + len - 1) % len,
            v if v == VK_RIGHT.0 || v == VK_TAB.0 => (self.selected + 1) % len,
            v if v == VK_UP.0 => {
                if self.selected >= cols {
                    self.selected - cols
                } else {
                    self.selected
                }
            }
            v if v == VK_DOWN.0 => {
                if self.selected + cols < len {
                    self.selected + cols
                } else {
                    len - 1
                }
            }
            _ => self.selected,
        };
        if next != self.selected {
            self.selected = next;
            self.ensure_selected_visible();
            self.rebuild_visual_only(gfx)?;
            self.sync_thumbnails();
        }
        Ok(())
    }

    fn ensure_selected_visible(&mut self) {
        if self.layout.scroll_max <= 0.0 {
            self.scroll_offset = 0.0;
            return;
        }
        let Some(slot) = self.layout.cards.get(self.selected) else {
            return;
        };
        let vh = (self.layout.viewport.bottom - self.layout.viewport.top) as f32;
        if (slot.card_rect.top as f32) < self.scroll_offset {
            self.scroll_offset = (slot.card_rect.top as f32).max(0.0);
        } else if (slot.card_rect.bottom as f32) > self.scroll_offset + vh {
            self.scroll_offset = (slot.card_rect.bottom as f32 - vh).min(self.layout.scroll_max);
        }
    }

    pub fn handle_press(&mut self, point: POINT) {
        self.dragging_hwnd = None;
        self.drag_desktop = None;
        self.drag_new_desktop = false;
        self.drag_candidate = match self.layout.hit(point, self.scroll_offset) {
            Some(TaskViewHit::SelectWindow(hwnd)) => Some((hwnd, point)),
            _ => None,
        };
    }

    pub fn handle_hover(&mut self, gfx: &Gfx, point: POINT) -> Result<bool> {
        if let Some((drag_hwnd, origin)) = self.drag_candidate {
            let dx = (point.x - origin.x).abs();
            let dy = (point.y - origin.y).abs();
            if self.dragging_hwnd.is_some() || dx + dy > (8.0 * self.scale).round() as i32 {
                self.dragging_hwnd = Some(drag_hwnd);
                self.drag_point = point;
                self.drag_desktop = self
                    .layout
                    .desktop_pills
                    .iter()
                    .find(|&&(_, r, _)| contains(r, point))
                    .map(|&(idx, _, _)| idx);
                self.drag_new_desktop = self
                    .layout
                    .new_desktop_rect
                    .is_some_and(|r| contains(r, point));
                self.rebuild_visual_only(gfx)?;
                return Ok(false);
            }
        }
        let (next_card, next_close) = self.layout.hover_state(point, self.scroll_offset);
        let next_move = if contains(self.layout.viewport, point) {
            let vp_pt = POINT {
                x: point.x - self.layout.viewport.left,
                y: point.y - self.layout.viewport.top + self.scroll_offset.round() as i32,
            };
            self.layout
                .cards
                .iter()
                .position(|slot| slot.move_rect.is_some_and(|mr| contains(mr, vp_pt)))
        } else {
            None
        };
        let changed_sel = next_card.is_some_and(|c| c != self.selected);
        if next_card.is_some()
            && (changed_sel
                || next_close != self.hovered_close
                || next_move != self.hovered_move
                || next_card != self.hovered_card)
        {
            self.hovered_card = next_card;
            self.hovered_close = next_close;
            self.hovered_move = next_move;
            if let Some(c) = next_card {
                self.selected = c;
            }
            self.rebuild_visual_only(gfx)?;
            return Ok(changed_sel);
        }
        if next_close != self.hovered_close
            || next_move != self.hovered_move
            || next_card != self.hovered_card
        {
            self.hovered_card = next_card;
            self.hovered_close = next_close;
            self.hovered_move = next_move;
            self.rebuild_visual_only(gfx)?;
        }
        Ok(false)
    }

    pub fn handle_release_or_click(
        &mut self,
        gfx: &Gfx,
        point: POINT,
    ) -> Result<Option<TaskViewHit>> {
        self.drag_candidate = None;
        if let Some(drag_hwnd) = self.dragging_hwnd.take() {
            self.drag_desktop = None;
            self.drag_new_desktop = false;
            if let Some(&(target_idx, _, _)) = self
                .layout
                .desktop_pills
                .iter()
                .find(|&&(_, r, _)| contains(r, point))
            {
                self.rebuild_visual_only(gfx)?;
                return Ok(Some(TaskViewHit::MoveWindowToDesktop {
                    hwnd: drag_hwnd,
                    desktop_index: target_idx,
                }));
            }
            if self
                .layout
                .new_desktop_rect
                .is_some_and(|r| contains(r, point))
            {
                self.rebuild_visual_only(gfx)?;
                return Ok(Some(TaskViewHit::MoveWindowToNewDesktop(drag_hwnd)));
            }
            self.rebuild_visual_only(gfx)?;
            return Ok(None);
        }
        Ok(self.layout.hit(point, self.scroll_offset))
    }

    pub fn handle_right_click(&self, point: POINT) -> Option<TaskViewHit> {
        let hit = self.layout.hit(point, self.scroll_offset)?;
        let hwnd = match hit {
            TaskViewHit::SelectWindow(h)
            | TaskViewHit::MoveToNextDesktop(h)
            | TaskViewHit::CloseWindow(h) => h,
            _ => return None,
        };
        let screen_anchor = POINT {
            x: self.layout.bounds.left + point.x,
            y: self.layout.bounds.top + point.y,
        };
        Some(TaskViewHit::ContextMenu {
            hwnd,
            screen_anchor,
        })
    }

    #[allow(dead_code)]
    pub fn handle_click(&self, point: POINT) -> Option<TaskViewHit> {
        self.layout.hit(point, self.scroll_offset)
    }

    pub fn remove_hwnd(&mut self, gfx: &Gfx, hwnd: isize) -> Result<()> {
        self.entries.retain(|e| e.hwnd != hwnd);
        self.thumbs.remove(&hwnd);
        if self.selected >= self.entries.len() {
            self.selected = self.entries.len().saturating_sub(1);
        }
        self.rebuild(gfx)
    }

    pub fn rebuild(&mut self, gfx: &Gfx) -> Result<()> {
        let indices = self.filtered_indices();
        let hwnds: Vec<isize> = indices.iter().map(|&i| self.entries[i].hwnd).collect();
        if !hwnds.is_empty() && self.selected >= hwnds.len() {
            self.selected = hwnds.len() - 1;
        }
        let searching = !self.query.trim().is_empty();
        let next = TaskViewLayout::compute(
            self.screen,
            self.dock_rect,
            &self.desktops,
            &hwnds,
            &self.cfg,
            self.scale,
            searching,
        );
        self.scroll_offset = self.scroll_offset.clamp(0.0, next.scroll_max);
        if self.layout.bounds != next.bounds {
            let b = next.bounds;
            // SAFETY: Updates Task View bounds cleanly.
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
        self.layout = next;
        self.rebuild_visual_only(gfx)?;
        self.sync_thumbnails();
        Ok(())
    }

    fn rebuild_visual_only(&self, gfx: &Gfx) -> Result<()> {
        let root = self.build_visuals(gfx)?;
        self.target.SetRoot(&root)?;
        self.register_cursors();
        Ok(())
    }

    fn register_cursors(&self) {
        let mut zones = Vec::new();
        zones.push((self.layout.dismiss_rect, HoverCursor::Hand));
        if let Some(cs) = self.layout.clear_search_rect {
            zones.push((cs, HoverCursor::Hand));
        }
        if let Some(sb) = self.layout.search_box {
            zones.push((sb, HoverCursor::IBeam));
        }
        if let Some(cd) = self.layout.close_desktop_rect {
            zones.push((cd, HoverCursor::Hand));
        }
        if let Some(nd) = self.layout.new_desktop_rect {
            zones.push((nd, HoverCursor::Hand));
        }
        for &(_, r, _) in &self.layout.desktop_pills {
            zones.push((r, HoverCursor::Hand));
        }
        let vp = self.layout.viewport;
        let off = self.scroll_offset.round() as i32;
        for slot in &self.layout.cards {
            let shifted = RECT {
                left: vp.left + slot.card_rect.left,
                top: vp.top + slot.card_rect.top - off,
                right: vp.left + slot.card_rect.right,
                bottom: vp.top + slot.card_rect.bottom - off,
            };
            if let Some(clipped) = clip_to(shifted, vp) {
                zones.push((clipped, HoverCursor::Hand));
            }
        }
        set_zones(self.hwnd, zones);
    }

    fn sync_thumbnails(&mut self) {
        if !self.cfg.show_thumbnails {
            self.thumbs.clear();
            return;
        }
        let vp = self.layout.viewport;
        let offset = self.scroll_offset.round() as i32;
        let visible_hwnds: Vec<isize> = self
            .layout
            .cards
            .iter()
            .filter(|slot| {
                let top = slot.thumb_rect.top - offset;
                let bottom = slot.thumb_rect.bottom - offset;
                top >= vp.top && bottom <= vp.bottom
            })
            .map(|slot| slot.hwnd)
            .collect();
        self.thumbs.retain(|h, _| visible_hwnds.contains(h));

        for slot in &self.layout.cards {
            let dst = RECT {
                top: slot.thumb_rect.top - offset,
                bottom: slot.thumb_rect.bottom - offset,
                ..slot.thumb_rect
            };
            if dst.top < vp.top || dst.bottom > vp.bottom {
                continue;
            }
            update_live_thumbnail(self.hwnd, slot.hwnd, dst, &mut self.thumbs);
        }
    }

    fn show(&self) {
        launcher::allow_foreground();
        // SAFETY: Activates Task View so typing and arrow keys work immediately.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
            let _ = SetFocus(Some(self.hwnd));
        }
    }

    fn build_visuals(&self, gfx: &Gfx) -> Result<ContainerVisual> {
        let c = &gfx.compositor;
        let root = c.CreateContainerVisual()?;
        let layers = root.Children()?;
        let theme = Theme::new(self.look);
        let ink = if theme.light { Ink::Dark } else { Ink::Light };
        let px = |v: f32| (v * self.scale).round();
        let t = strings::text();

        let glass = theme.panel(
            gfx,
            Vector2 {
                X: self.layout.width,
                Y: self.layout.height,
            },
            px(self.cfg.corner_radius_px),
            self.scale,
        )?;
        layers.InsertAtTop(&glass)?;

        let accent = accent_color().unwrap_or(if theme.light {
            [0, 103, 192]
        } else {
            [96, 205, 255]
        });
        let accent_rgba = Color {
            A: 245,
            R: accent[0],
            G: accent[1],
            B: accent[2],
        };
        let subtle_fill = if theme.light {
            Color {
                A: 22,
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
        let active_pill_fill = if theme.light {
            Color {
                A: 48,
                R: accent[0],
                G: accent[1],
                B: accent[2],
            }
        } else {
            Color {
                A: 72,
                R: accent[0],
                G: accent[1],
                B: accent[2],
            }
        };
        let selected_fill = if theme.light {
            Color {
                A: 56,
                R: 255,
                G: 255,
                B: 255,
            }
        } else {
            Color {
                A: 52,
                R: 255,
                G: 255,
                B: 255,
            }
        };

        // Title
        let pad = px(22.0);
        let title_b = gfx.text_brush_sized(t.task_view_title, self.scale, 15.0, true, ink)?;
        add_sprite(
            c,
            &layers,
            &title_b.brush,
            (pad, pad + (px(34.0) - title_b.height) * 0.5),
            (title_b.width, title_b.height),
            0.96,
        )?;

        // Search box
        if let Some(sb) = self.layout.search_box {
            add_rounded_box(c, &layers, sb, px(14.0), subtle_fill)?;
            let bh = (sb.bottom - sb.top) as f32;
            let mag = gfx.glyph_brush(&[('\u{E721}', 0.78)], self.scale, ink)?;
            add_sprite(
                c,
                &layers,
                &mag.brush,
                (
                    sb.left as f32 + px(10.0),
                    sb.top as f32 + (bh - mag.height) * 0.5,
                ),
                (mag.width, mag.height),
                0.76,
            )?;
            let avail = ((sb.right - sb.left) as f32 - px(58.0)).max(50.0);
            let qtext = if self.query.is_empty() {
                t.task_view_search
            } else {
                self.query.as_str()
            };
            let qb = gfx.text_brush_fitted(qtext, self.scale, 12.0, false, ink, avail)?;
            add_sprite(
                c,
                &layers,
                &qb.brush,
                (
                    sb.left as f32 + px(30.0),
                    sb.top as f32 + (bh - qb.height) * 0.5,
                ),
                (qb.width, qb.height),
                if self.query.is_empty() { 0.58 } else { 0.96 },
            )?;
            let caret_x = if self.query.is_empty() {
                sb.left as f32 + px(29.0)
            } else {
                (sb.left as f32 + px(30.0) + qb.width + px(1.5)).min(sb.right as f32 - px(26.0))
            };
            let caret_h = px(14.0);
            add_rounded_box(
                c,
                &layers,
                RECT {
                    left: caret_x.round() as i32,
                    top: (sb.top as f32 + (bh - caret_h) * 0.5).round() as i32,
                    right: (caret_x + px(1.8)).round() as i32,
                    bottom: (sb.top as f32 + (bh + caret_h) * 0.5).round() as i32,
                },
                px(1.0),
                accent_rgba,
            )?;
            if let Some(cr) = self.layout.clear_search_rect {
                let xg = gfx.glyph_brush(&[('\u{E711}', 0.58)], self.scale, ink)?;
                let cw = (cr.right - cr.left) as f32;
                let ch = (cr.bottom - cr.top) as f32;
                add_sprite(
                    c,
                    &layers,
                    &xg.brush,
                    (
                        cr.left as f32 + (cw - xg.width) * 0.5,
                        cr.top as f32 + (ch - xg.height) * 0.5,
                    ),
                    (xg.width, xg.height),
                    0.74,
                )?;
            }
        }

        // Top-right close button
        let dr = self.layout.dismiss_rect;
        add_rounded_box(c, &layers, dr, px(9.0), subtle_fill)?;
        let dw = (dr.right - dr.left) as f32;
        let dh = (dr.bottom - dr.top) as f32;
        let close_g = gfx.glyph_brush(&[('\u{E711}', 0.72)], self.scale, ink)?;
        add_sprite(
            c,
            &layers,
            &close_g.brush,
            (
                dr.left as f32 + (dw - close_g.width) * 0.5,
                dr.top as f32 + (dh - close_g.height) * 0.5,
            ),
            (close_g.width, close_g.height),
            0.85,
        )?;

        // Virtual Desktops strip
        if self.layout.desktops_bar_rect.is_some() {
            for &(idx, r, current) in &self.layout.desktop_pills {
                let drop_hover = self.dragging_hwnd.is_some() && self.drag_desktop == Some(idx);
                if current || drop_hover {
                    add_rounded_box(
                        c,
                        &layers,
                        RECT {
                            left: r.left - px(1.5) as i32,
                            top: r.top - px(1.5) as i32,
                            right: r.right + px(1.5) as i32,
                            bottom: r.bottom + px(1.5) as i32,
                        },
                        px(11.0),
                        accent_rgba,
                    )?;
                }
                add_rounded_box(
                    c,
                    &layers,
                    r,
                    px(10.0),
                    if current || drop_hover {
                        active_pill_fill
                    } else {
                        subtle_fill
                    },
                )?;
                if let Some(d) = self.desktops.get(idx) {
                    let rw = (r.right - r.left) as f32;
                    let rh = (r.bottom - r.top) as f32;
                    let reserve = if current && self.layout.close_desktop_rect.is_some() {
                        px(24.0)
                    } else {
                        px(14.0)
                    };
                    let lb = gfx.text_brush_fitted(
                        &d.name,
                        self.scale,
                        11.5,
                        current,
                        ink,
                        (rw - reserve).max(32.0),
                    )?;
                    add_sprite(
                        c,
                        &layers,
                        &lb.brush,
                        (
                            r.left as f32 + px(10.0),
                            r.top as f32 + (rh - lb.height) * 0.5,
                        ),
                        (lb.width, lb.height),
                        if current { 0.98 } else { 0.78 },
                    )?;
                }
            }
            if let Some(cr) = self.layout.close_desktop_rect {
                let cw = (cr.right - cr.left) as f32;
                let ch = (cr.bottom - cr.top) as f32;
                let xg = gfx.glyph_brush(&[('\u{E711}', 0.55)], self.scale, ink)?;
                add_sprite(
                    c,
                    &layers,
                    &xg.brush,
                    (
                        cr.left as f32 + (cw - xg.width) * 0.5,
                        cr.top as f32 + (ch - xg.height) * 0.5,
                    ),
                    (xg.width, xg.height),
                    0.82,
                )?;
            }
            if let Some(nr) = self.layout.new_desktop_rect {
                let drop_new = self.dragging_hwnd.is_some() && self.drag_new_desktop;
                if drop_new {
                    add_rounded_box(
                        c,
                        &layers,
                        RECT {
                            left: nr.left - px(1.5) as i32,
                            top: nr.top - px(1.5) as i32,
                            right: nr.right + px(1.5) as i32,
                            bottom: nr.bottom + px(1.5) as i32,
                        },
                        px(11.0),
                        accent_rgba,
                    )?;
                }
                add_rounded_box(
                    c,
                    &layers,
                    nr,
                    px(10.0),
                    if drop_new {
                        active_pill_fill
                    } else {
                        subtle_fill
                    },
                )?;
                let nw = (nr.right - nr.left) as f32;
                let nh = (nr.bottom - nr.top) as f32;
                let label = format!("+ {}", t.task_view_new_desktop);
                let nb = gfx.text_brush_fitted(
                    &label,
                    self.scale,
                    11.5,
                    false,
                    ink,
                    (nw - px(14.0)).max(36.0),
                )?;
                add_sprite(
                    c,
                    &layers,
                    &nb.brush,
                    (
                        nr.left as f32 + (nw - nb.width) * 0.5,
                        nr.top as f32 + (nh - nb.height) * 0.5,
                    ),
                    (nb.width, nb.height),
                    0.90,
                )?;
            }
        }

        // Scrollable card grid viewport
        let vp = self.layout.viewport;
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

        if self.layout.cards.is_empty() {
            let empty_text = if self.query.trim().is_empty() {
                t.alt_tab_empty
            } else {
                t.task_view_empty
            };
            let eb =
                gfx.text_brush_fitted(empty_text, self.scale, 13.5, false, ink, vw - px(24.0))?;
            add_sprite(
                c,
                &scroll_layers,
                &eb.brush,
                ((vw - eb.width) * 0.5, (vh - eb.height) * 0.5),
                (eb.width, eb.height),
                0.68,
            )?;
        } else {
            for (idx, slot) in self.layout.cards.iter().enumerate() {
                let Some(entry) = self.entries.iter().find(|e| e.hwnd == slot.hwnd) else {
                    continue;
                };
                let active = idx == self.selected;
                if active {
                    add_rounded_box(
                        c,
                        &scroll_layers,
                        RECT {
                            left: slot.card_rect.left - px(2.5) as i32,
                            top: slot.card_rect.top - px(2.5) as i32,
                            right: slot.card_rect.right + px(2.5) as i32,
                            bottom: slot.card_rect.bottom + px(2.5) as i32,
                        },
                        px(14.5),
                        accent_rgba,
                    )?;
                }
                add_rounded_box(
                    c,
                    &scroll_layers,
                    slot.card_rect,
                    px(12.0),
                    if active { selected_fill } else { subtle_fill },
                )?;

                let mut title_left = slot.card_rect.left as f32 + px(10.0);
                if self.cfg.show_app_icons
                    && let Some(icon) = &entry.icon
                {
                    let is = px(18.0);
                    let ib = gfx.icon_brush(icon, is as u32)?;
                    add_sprite(
                        c,
                        &scroll_layers,
                        &ib,
                        (title_left, slot.card_rect.top as f32 + px(7.0)),
                        (is, is),
                        0.98,
                    )?;
                    title_left += is + px(7.0);
                }
                let header_end = slot
                    .move_rect
                    .or(slot.close_rect)
                    .map_or(slot.card_rect.right as f32 - px(8.0), |r| {
                        r.left as f32 - px(4.0)
                    });
                if self.cfg.show_window_titles {
                    let base_label = if entry.title.trim().is_empty() {
                        entry.app_name.as_str()
                    } else {
                        entry.title.as_str()
                    };
                    let with_desktop;
                    let label = if self.desktops.len() > 1
                        && let Some(dn) = &entry.desktop_name
                    {
                        with_desktop = format!("{base_label}  [{dn}]");
                        with_desktop.as_str()
                    } else {
                        base_label
                    };
                    let tb = gfx.text_brush_fitted(
                        label,
                        self.scale,
                        11.5,
                        active,
                        ink,
                        (header_end - title_left).max(24.0),
                    )?;
                    add_sprite(
                        c,
                        &scroll_layers,
                        &tb.brush,
                        (title_left, slot.card_rect.top as f32 + px(8.0)),
                        (tb.width, tb.height),
                        0.95,
                    )?;
                }

                // Fallback icon inside preview body when thumbnails are off
                if !self.cfg.show_thumbnails
                    && let Some(icon) = &entry.icon
                {
                    let big = px(44.0);
                    let ib = gfx.icon_brush(icon, big as u32)?;
                    let tw = (slot.thumb_rect.right - slot.thumb_rect.left) as f32;
                    let th = (slot.thumb_rect.bottom - slot.thumb_rect.top) as f32;
                    let tx = (slot.thumb_rect.left - vp.left) as f32 + (tw - big) * 0.5;
                    let ty = (slot.thumb_rect.top - vp.top) as f32 + (th - big) * 0.5;
                    add_sprite(c, &scroll_layers, &ib, (tx, ty), (big, big), 0.96)?;
                }

                if let Some(mr) = slot.move_rect {
                    let hovered_m = self.hovered_move == Some(idx);
                    if hovered_m || active {
                        add_rounded_box(
                            c,
                            &scroll_layers,
                            mr,
                            px(6.0),
                            if hovered_m {
                                active_pill_fill
                            } else {
                                subtle_fill
                            },
                        )?;
                        let mb = gfx.glyph_brush(&[('\u{E8AB}', 0.65)], self.scale, ink)?;
                        let mw = (mr.right - mr.left) as f32;
                        let mh = (mr.bottom - mr.top) as f32;
                        add_sprite(
                            c,
                            &scroll_layers,
                            &mb.brush,
                            (
                                mr.left as f32 + (mw - mb.width) * 0.5,
                                mr.top as f32 + (mh - mb.height) * 0.5,
                            ),
                            (mb.width, mb.height),
                            0.90,
                        )?;
                    }
                }

                if let Some(cr) = slot.close_rect {
                    let hovered = self.hovered_close == Some(idx);
                    if hovered || active {
                        let close_bg = if hovered {
                            Color {
                                A: 220,
                                R: 232,
                                G: 65,
                                B: 55,
                            }
                        } else {
                            subtle_fill
                        };
                        add_rounded_box(c, &scroll_layers, cr, px(6.0), close_bg)?;
                        let x_ink = if hovered { Ink::Light } else { ink };
                        let xb = gfx.glyph_brush(&[('\u{E711}', 0.65)], self.scale, x_ink)?;
                        let cw = (cr.right - cr.left) as f32;
                        let ch = (cr.bottom - cr.top) as f32;
                        add_sprite(
                            c,
                            &scroll_layers,
                            &xb.brush,
                            (
                                cr.left as f32 + (cw - xb.width) * 0.5,
                                cr.top as f32 + (ch - xb.height) * 0.5,
                            ),
                            (xb.width, xb.height),
                            0.90,
                        )?;
                    }
                }
            }
        }

        vp_container.Children()?.InsertAtTop(&scroll_container)?;
        layers.InsertAtTop(&vp_container)?;
        if let Some(drag_hwnd) = self.dragging_hwnd
            && let Some(entry) = self.entries.iter().find(|e| e.hwnd == drag_hwnd)
        {
            let ghost_w = px(150.0);
            let ghost_h = px(28.0);
            let gx = (self.drag_point.x as f32 - ghost_w * 0.5).clamp(
                px(8.0),
                (self.layout.width - ghost_w - px(8.0)).max(px(8.0)),
            ) as i32;
            let gy = (self.drag_point.y as f32 - ghost_h * 0.5).clamp(
                px(8.0),
                (self.layout.height - ghost_h - px(8.0)).max(px(8.0)),
            ) as i32;
            let gr = RECT {
                left: gx,
                top: gy,
                right: gx + ghost_w as i32,
                bottom: gy + ghost_h as i32,
            };
            add_rounded_box(c, &layers, gr, px(10.0), active_pill_fill)?;
            let label = if entry.app_name.trim().is_empty() {
                entry.title.as_str()
            } else {
                entry.app_name.as_str()
            };
            let gb = gfx.text_brush_fitted(
                label,
                self.scale,
                11.0,
                true,
                ink,
                (ghost_w - px(16.0)).max(24.0),
            )?;
            add_sprite(
                c,
                &layers,
                &gb.brush,
                (
                    gr.left as f32 + px(8.0),
                    gr.top as f32 + (ghost_h - gb.height) * 0.5,
                ),
                (gb.width, gb.height),
                0.98,
            )?;
        }
        Ok(root)
    }

    fn create_window(bounds: RECT) -> Result<HWND> {
        static CLASS: OnceLock<()> = OnceLock::new();
        // SAFETY: Registers Task View glass overlay class once on UI thread.
        unsafe {
            let instance = GetModuleHandleW(None)?;
            let class = w!("MuelleTaskView");
            CLASS.get_or_init(|| {
                RegisterClassW(&WNDCLASSW {
                    lpfnWndProc: Some(task_view_window_proc),
                    hInstance: instance.into(),
                    lpszClassName: class,
                    ..Default::default()
                });
            });
            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                class,
                w!("Muelle Task View"),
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
}

impl Drop for TaskView {
    fn drop(&mut self) {
        crate::cursor::clear(self.hwnd);
        self.thumbs.clear();
        let _ = self
            .target
            .SetRoot(None::<&windows::UI::Composition::Visual>);
        let _ = self.target.Close();
        // SAFETY: Destroys Task View HWND owned by this struct.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe extern "system" fn task_view_window_proc(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
) -> LRESULT {
    let point = POINT {
        x: (l.0 as u32 & 0xffff) as i16 as i32,
        y: ((l.0 as u32 >> 16) & 0xffff) as i16 as i32,
    };
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_ACTIVATE as isize),
        WM_CLOSE => {
            post_window_event(POPUP_EVENT, hwnd, ACTION_CLOSE);
            return LRESULT(0);
        }
        WM_ACTIVATE if w.0 & 0xffff == WA_INACTIVE as usize => {
            if !CONTEXT_MENU_OPEN.load(std::sync::atomic::Ordering::Acquire) {
                post_window_event(POPUP_EVENT, hwnd, ACTION_CLOSE);
            }
        }
        WM_MOUSEMOVE => {
            post_window_event(POPUP_EVENT, hwnd, ACTION_HOVER_FLAG + (l.0 as u32 as isize));
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let mut rect = RECT::default();
            let _ = unsafe { GetClientRect(hwnd, &mut rect) };
            if !contains(rect, point) {
                post_window_event(POPUP_EVENT, hwnd, ACTION_CLOSE);
            } else {
                unsafe {
                    let _ = SetFocus(Some(hwnd));
                    SetCapture(hwnd);
                }
                post_window_event(POPUP_EVENT, hwnd, ACTION_PRESS_FLAG + (l.0 as u32 as isize));
            }
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            let mut rect = RECT::default();
            let _ = unsafe { GetClientRect(hwnd, &mut rect) };
            if contains(rect, point) {
                post_window_event(
                    POPUP_EVENT,
                    hwnd,
                    ACTION_RCLICK_FLAG + (l.0 as u32 as isize),
                );
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            unsafe {
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture();
            }
            post_window_event(POPUP_EVENT, hwnd, ACTION_CLICK_FLAG + (l.0 as u32 as isize));
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            let delta = ((w.0 >> 16) as u16 as i16) as i32;
            post_window_event(POPUP_EVENT, hwnd, ACTION_SCROLL_FLAG - delta as isize);
            return LRESULT(0);
        }
        WM_CHAR => {
            if let Some(ch) = char::from_u32(w.0 as u32)
                && !ch.is_control()
            {
                post_window_event(POPUP_EVENT, hwnd, ACTION_CHAR_FLAG - ch as isize);
            }
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            let vk = w.0 as u16;
            if matches!(
                vk,
                x if x == VK_ESCAPE.0
                    || x == VK_RETURN.0
                    || x == VK_BACK.0
                    || x == VK_LEFT.0
                    || x == VK_RIGHT.0
                    || x == VK_UP.0
                    || x == VK_DOWN.0
                    || x == VK_TAB.0
            ) {
                post_window_event(POPUP_EVENT, hwnd, ACTION_KEY_FLAG - vk as isize);
                return LRESULT(0);
            }
        }
        WM_SETCURSOR => {
            if let Some(res) = handle_set_cursor(hwnd, l) {
                return res;
            }
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_desktops() -> Vec<VirtualDesktopInfo> {
        vec![
            VirtualDesktopInfo {
                guid: "{111}".into(),
                index: 0,
                name: "Desktop 1".into(),
                is_current: true,
            },
            VirtualDesktopInfo {
                guid: "{222}".into(),
                index: 1,
                name: "Desktop 2".into(),
                is_current: false,
            },
        ]
    }

    #[test]
    fn task_view_layout_hits_desktops_search_cards_and_close_buttons() {
        let screen = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let dock = RECT {
            left: 600,
            top: 1004,
            right: 1320,
            bottom: 1072,
        };
        let cfg = WinTabDetailedConfig::default();
        let hwnds = vec![101, 202, 303];
        let layout = TaskViewLayout::compute(
            screen,
            Some(dock),
            &test_desktops(),
            &hwnds,
            &cfg,
            1.0,
            true,
        );
        assert!(layout.bounds.bottom <= dock.top);
        assert_eq!(layout.desktop_pills.len(), 2);
        assert_eq!(layout.cards.len(), 3);

        // Select second desktop pill
        let d2 = layout.desktop_pills[1].1;
        assert_eq!(
            layout.hit(
                POINT {
                    x: (d2.left + d2.right) / 2,
                    y: (d2.top + d2.bottom) / 2,
                },
                0.0
            ),
            Some(TaskViewHit::SelectDesktop(1))
        );

        // New desktop & close desktop controls
        let Some(nd) = layout.new_desktop_rect else {
            panic!("new desktop button present");
        };
        assert_eq!(
            layout.hit(
                POINT {
                    x: (nd.left + nd.right) / 2,
                    y: (nd.top + nd.bottom) / 2,
                },
                0.0
            ),
            Some(TaskViewHit::NewDesktop)
        );
        let Some(cd) = layout.close_desktop_rect else {
            panic!("close desktop button present when multiple desktops exist");
        };
        assert_eq!(
            layout.hit(
                POINT {
                    x: (cd.left + cd.right) / 2,
                    y: (cd.top + cd.bottom) / 2,
                },
                0.0
            ),
            Some(TaskViewHit::CloseDesktop)
        );

        // Search clear + focus
        let Some(cs) = layout.clear_search_rect else {
            panic!("clear search button present while searching");
        };
        assert_eq!(
            layout.hit(
                POINT {
                    x: (cs.left + cs.right) / 2,
                    y: (cs.top + cs.bottom) / 2,
                },
                0.0
            ),
            Some(TaskViewHit::ClearSearch)
        );

        // Window card body + close button inside viewport
        let card1 = &layout.cards[1];
        assert_eq!(
            layout.hit(
                POINT {
                    x: (card1.thumb_rect.left + card1.thumb_rect.right) / 2,
                    y: (card1.thumb_rect.top + card1.thumb_rect.bottom) / 2,
                },
                0.0
            ),
            Some(TaskViewHit::SelectWindow(202))
        );
        let Some(wc) = card1.close_rect else {
            panic!("window close button present");
        };
        assert_eq!(
            layout.hit(
                POINT {
                    x: layout.viewport.left + (wc.left + wc.right) / 2,
                    y: layout.viewport.top + (wc.top + wc.bottom) / 2,
                },
                0.0
            ),
            Some(TaskViewHit::CloseWindow(202))
        );
    }
}
