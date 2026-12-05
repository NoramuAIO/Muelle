//! Redesigned Muelle custom glass Alt+Tab window switcher.
//! Displays live DWM window thumbnails, app icons, window titles, close buttons,
//! and smooth keyboard/pointer selection cleanly configurable in Settings & `alt_tab.json`.

use std::{collections::HashMap, sync::Arc};

use anyhow::Result;
use muelle_config::AltTabDetailedConfig;
use muelle_shell::{icons::IconImage, system::accent_color};
use windows::{
    UI::{
        Color,
        Composition::{ContainerVisual, Desktop::DesktopWindowTarget},
    },
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
        Graphics::Dwm::{
            DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION,
            DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE, DWMWA_USE_HOSTBACKDROPBRUSH,
            DwmQueryThumbnailSourceSize, DwmRegisterThumbnail, DwmSetWindowAttribute,
            DwmUnregisterThumbnail, DwmUpdateThumbnailProperties,
        },
        System::{LibraryLoader::GetModuleHandleW, WinRT::Composition::ICompositorDesktopInterop},
        UI::{
            Input::KeyboardAndMouse::{VK_DOWN, VK_LEFT, VK_RIGHT, VK_UP},
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, HWND_TOPMOST, MA_NOACTIVATE,
                RegisterClassW, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetWindowPos,
                ShowWindow, WM_APP, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_SETCURSOR,
                WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
                WS_EX_TOPMOST, WS_POPUP,
            },
        },
    },
    core::{BOOL, Interface, w},
};
use windows_numerics::Vector2;

use crate::{
    appearance::Look,
    cursor::{HoverCursor, handle_set_cursor, set_zones},
    gfx::{Gfx, Ink},
    scene::Theme,
    start_menu::{add_rounded_box, add_sprite, contains, post_window_event, rect_f},
    strings,
};

pub(crate) const POPUP_EVENT: u32 = WM_APP + 138;
const ACTION_CLICK_FLAG: isize = 0x1_0000_0000;
const ACTION_HOVER_FLAG: isize = 0x2_0000_0000;

#[derive(Clone)]
pub struct SwitcherEntry {
    pub hwnd: isize,
    pub title: String,
    pub app_name: String,
    pub icon: Option<Arc<IconImage>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SwitcherHit {
    Select(usize),
    Close(usize),
}

#[derive(Clone, Debug)]
pub struct SwitcherCardRect {
    pub card_rect: RECT,
    pub thumb_rect: RECT,
    pub close_rect: Option<RECT>,
}

#[derive(Clone, Debug)]
pub struct AltTabLayout {
    pub bounds: RECT,
    pub width: f32,
    pub height: f32,
    pub columns: usize,
    pub cards: Vec<SwitcherCardRect>,
}

impl AltTabLayout {
    #[must_use]
    pub fn compute(screen: RECT, count: usize, cfg: &AltTabDetailedConfig, scale: f32) -> Self {
        let px = |v: f32| (v * scale).round();
        let pad = px(18.0);
        let gap = px(12.0);
        let max_cols = cfg.max_columns.clamp(2, 8) as usize;

        if count == 0 {
            let w = px(280.0);
            let h = px(100.0);
            let wi = w.round() as i32;
            let hi = h.round() as i32;
            let left = screen.left + (screen.right - screen.left - wi) / 2;
            let top = screen.top + (screen.bottom - screen.top - hi) / 2;
            return Self {
                bounds: RECT {
                    left,
                    top,
                    right: left + wi,
                    bottom: top + hi,
                },
                width: w,
                height: h,
                columns: 1,
                cards: Vec::new(),
            };
        }

        let cols = count.min(max_cols).max(1);
        let rows = count.div_ceil(cols);
        let avail_w = ((screen.right - screen.left) as f32 * 0.88).max(px(320.0));
        let card_w = px(cfg.card_width_px)
            .min(((avail_w - 2.0 * pad - (cols as f32 - 1.0) * gap) / cols as f32).max(px(120.0)));
        let card_h = px(cfg.card_height_px);
        let header_h = if cfg.show_window_titles || cfg.show_app_icons {
            px(32.0)
        } else {
            px(10.0)
        };

        let w = pad * 2.0 + cols as f32 * card_w + (cols - 1) as f32 * gap;
        let h = pad * 2.0 + rows as f32 * card_h + (rows - 1) as f32 * gap;

        let mut cards = Vec::with_capacity(count);
        for idx in 0..count {
            let col = idx % cols;
            let row = idx / cols;
            let x = pad + col as f32 * (card_w + gap);
            let y = pad + row as f32 * (card_h + gap);
            let card_rect = rect_f(x, y, card_w, card_h);
            let thumb_rect = rect_f(
                x + px(8.0),
                y + header_h + px(2.0),
                (card_w - px(16.0)).max(24.0),
                (card_h - header_h - px(10.0)).max(24.0),
            );
            let close_rect = cfg.show_close_button.then(|| {
                let bs = px(20.0);
                rect_f(x + card_w - bs - px(6.0), y + px(6.0), bs, bs)
            });
            cards.push(SwitcherCardRect {
                card_rect,
                thumb_rect,
                close_rect,
            });
        }

        let wi = w.round() as i32;
        let hi = h.round() as i32;
        let left = screen.left + (screen.right - screen.left - wi) / 2;
        let top = screen.top + (screen.bottom - screen.top - hi) / 2;

        Self {
            bounds: RECT {
                left,
                top,
                right: left + wi,
                bottom: top + hi,
            },
            width: w,
            height: h,
            columns: cols,
            cards,
        }
    }

    #[must_use]
    pub fn hit(&self, point: POINT) -> Option<SwitcherHit> {
        for (idx, card) in self.cards.iter().enumerate() {
            if let Some(cr) = card.close_rect
                && contains(cr, point)
            {
                return Some(SwitcherHit::Close(idx));
            }
            if contains(card.card_rect, point) {
                return Some(SwitcherHit::Select(idx));
            }
        }
        None
    }
}

pub(crate) struct LiveThumb {
    pub(crate) handle: isize,
    pub(crate) source: SIZE,
}

impl Drop for LiveThumb {
    fn drop(&mut self) {
        // SAFETY: Releases DWM thumbnail handle registered against switcher HWND.
        unsafe {
            let _ = DwmUnregisterThumbnail(self.handle);
        }
    }
}

pub struct AltTabSwitcher {
    hwnd: HWND,
    target: DesktopWindowTarget,
    pub screen: RECT,
    pub scale: f32,
    pub look: Look,
    pub cfg: AltTabDetailedConfig,
    pub entries: Vec<SwitcherEntry>,
    pub selected: usize,
    hovered_close: Option<usize>,
    layout: AltTabLayout,
    thumbs: HashMap<isize, LiveThumb>,
}

impl AltTabSwitcher {
    pub fn open(
        gfx: &Gfx,
        screen: RECT,
        scale: f32,
        look: Look,
        cfg: AltTabDetailedConfig,
        entries: Vec<SwitcherEntry>,
        initial_selected: usize,
    ) -> Result<Self> {
        let selected = initial_selected.min(entries.len().saturating_sub(1));
        let layout = AltTabLayout::compute(screen, entries.len(), &cfg, scale);
        let hwnd = create_switcher_window(layout.bounds)?;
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
        let mut switcher = Self {
            hwnd,
            target,
            screen,
            scale,
            look,
            cfg,
            entries,
            selected,
            hovered_close: None,
            layout,
            thumbs: HashMap::new(),
        };
        switcher.rebuild(gfx)?;
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        Ok(switcher)
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn step(&mut self, gfx: &Gfx, forward: bool) -> Result<()> {
        if self.entries.is_empty() {
            return Ok(());
        }
        self.selected = if forward {
            (self.selected + 1) % self.entries.len()
        } else {
            (self.selected + self.entries.len() - 1) % self.entries.len()
        };
        self.rebuild_visual_only(gfx)
    }

    pub fn move_dir(&mut self, gfx: &Gfx, vk: u16) -> Result<()> {
        if self.entries.is_empty() {
            return Ok(());
        }
        let cols = self.layout.columns.max(1) as i32;
        let len = self.entries.len() as i32;
        let delta = if vk == VK_LEFT.0 {
            -1
        } else if vk == VK_RIGHT.0 {
            1
        } else if vk == VK_UP.0 {
            -cols
        } else if vk == VK_DOWN.0 {
            cols
        } else {
            0
        };
        if delta != 0 {
            let next = (self.selected as i32 + delta).rem_euclid(len) as usize;
            if next != self.selected {
                self.selected = next;
                self.rebuild_visual_only(gfx)?;
            }
        }
        Ok(())
    }

    pub fn selected_hwnd(&self) -> Option<isize> {
        self.entries.get(self.selected).map(|e| e.hwnd)
    }

    pub fn remove_hwnd(&mut self, gfx: &Gfx, hwnd: isize) -> Result<()> {
        if let Some(pos) = self.entries.iter().position(|e| e.hwnd == hwnd) {
            self.entries.remove(pos);
            self.thumbs.remove(&hwnd);
            if !self.entries.is_empty() {
                self.selected = self.selected.min(self.entries.len() - 1);
            } else {
                self.selected = 0;
            }
            self.rebuild(gfx)?;
        }
        Ok(())
    }

    pub fn handle_hover(&mut self, gfx: &Gfx, point: POINT) -> Result<()> {
        let hit = self.layout.hit(point);
        let new_hover_close = match hit {
            Some(SwitcherHit::Close(i)) => Some(i),
            _ => None,
        };
        let new_selected = match hit {
            Some(SwitcherHit::Select(i)) => Some(i),
            _ => None,
        };
        if new_hover_close != self.hovered_close || new_selected.is_some_and(|s| s != self.selected)
        {
            self.hovered_close = new_hover_close;
            if let Some(s) = new_selected {
                self.selected = s;
            }
            self.rebuild_visual_only(gfx)?;
        }
        Ok(())
    }

    pub fn handle_click(&mut self, point: POINT) -> Option<SwitcherHit> {
        self.layout.hit(point)
    }

    pub fn refresh_backdrops(&self, gfx: &Gfx) -> Result<()> {
        gfx.refresh_backdrops(&self.target.Root()?.cast()?)?;
        Ok(())
    }

    pub fn rebuild(&mut self, gfx: &Gfx) -> Result<()> {
        let next = AltTabLayout::compute(self.screen, self.entries.len(), &self.cfg, self.scale);
        if self.layout.bounds != next.bounds {
            let b = next.bounds;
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
        Ok(())
    }

    fn sync_thumbnails(&mut self) {
        if !self.cfg.show_thumbnails {
            self.thumbs.clear();
            return;
        }
        let live_hwnds: Vec<isize> = self.entries.iter().map(|e| e.hwnd).collect();
        self.thumbs.retain(|hwnd, _| live_hwnds.contains(hwnd));

        for (entry, slot) in self.entries.iter().zip(&self.layout.cards) {
            update_live_thumbnail(self.hwnd, entry.hwnd, slot.thumb_rect, &mut self.thumbs);
        }
    }

    fn build_visuals(&self, gfx: &Gfx) -> Result<ContainerVisual> {
        let mut cursor_zones = Vec::new();
        for slot in &self.layout.cards {
            if let Some(cr) = slot.close_rect {
                cursor_zones.push((cr, HoverCursor::Hand));
            }
            cursor_zones.push((slot.card_rect, HoverCursor::Hand));
        }
        set_zones(self.hwnd, cursor_zones);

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

        if self.entries.is_empty() {
            let eb = gfx.text_brush_fitted(
                t.alt_tab_empty,
                self.scale,
                13.5,
                false,
                ink,
                self.layout.width - px(28.0),
            )?;
            add_sprite(
                c,
                &layers,
                &eb.brush,
                (
                    (self.layout.width - eb.width) * 0.5,
                    (self.layout.height - eb.height) * 0.5,
                ),
                (eb.width, eb.height),
                0.75,
            )?;
            return Ok(root);
        }

        let accent = accent_color().unwrap_or(if theme.light {
            [0, 103, 192]
        } else {
            [96, 205, 255]
        });
        let selected_ring = Color {
            A: 245,
            R: accent[0],
            G: accent[1],
            B: accent[2],
        };
        let card_fill = if theme.light {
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
        let selected_fill = if theme.light {
            Color {
                A: 56,
                R: 255,
                G: 255,
                B: 255,
            }
        } else {
            Color {
                A: 54,
                R: 255,
                G: 255,
                B: 255,
            }
        };

        for (idx, (entry, slot)) in self.entries.iter().zip(&self.layout.cards).enumerate() {
            let active = idx == self.selected;
            if active {
                let outer = RECT {
                    left: slot.card_rect.left - px(2.5) as i32,
                    top: slot.card_rect.top - px(2.5) as i32,
                    right: slot.card_rect.right + px(2.5) as i32,
                    bottom: slot.card_rect.bottom + px(2.5) as i32,
                };
                add_rounded_box(c, &layers, outer, px(14.5), selected_ring)?;
            }
            add_rounded_box(
                c,
                &layers,
                slot.card_rect,
                px(12.0),
                if active { selected_fill } else { card_fill },
            )?;

            let mut title_left = slot.card_rect.left as f32 + px(10.0);
            if self.cfg.show_app_icons
                && let Some(icon) = &entry.icon
            {
                let is = px(18.0);
                let ib = gfx.icon_brush(icon, is as u32)?;
                add_sprite(
                    c,
                    &layers,
                    &ib,
                    (title_left, slot.card_rect.top as f32 + px(7.0)),
                    (is, is),
                    0.98,
                )?;
                title_left += is + px(7.0);
            }

            let close_left = slot
                .close_rect
                .map_or(slot.card_rect.right as f32 - px(8.0), |r| {
                    r.left as f32 - px(4.0)
                });
            if self.cfg.show_window_titles {
                let label = if entry.title.trim().is_empty() {
                    entry.app_name.as_str()
                } else {
                    entry.title.as_str()
                };
                let tb = gfx.text_brush_fitted(
                    label,
                    self.scale,
                    11.5,
                    active,
                    ink,
                    (close_left - title_left).max(24.0),
                )?;
                add_sprite(
                    c,
                    &layers,
                    &tb.brush,
                    (title_left, slot.card_rect.top as f32 + px(8.0)),
                    (tb.width, tb.height),
                    0.95,
                )?;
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
                        card_fill
                    };
                    add_rounded_box(c, &layers, cr, px(6.0), close_bg)?;
                    let x_ink = if hovered { Ink::Light } else { ink };
                    let xb = gfx.glyph_brush(&[('\u{E711}', 0.65)], self.scale, x_ink)?;
                    let cw = (cr.right - cr.left) as f32;
                    let ch = (cr.bottom - cr.top) as f32;
                    add_sprite(
                        c,
                        &layers,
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

        Ok(root)
    }
}

impl Drop for AltTabSwitcher {
    fn drop(&mut self) {
        crate::cursor::clear(self.hwnd);
        self.thumbs.clear();
        let _ = self
            .target
            .SetRoot(None::<&windows::UI::Composition::Visual>);
        let _ = self.target.Close();
        // SAFETY: Destroys switcher popup HWND owned by this struct.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

pub(crate) fn decode_switcher_event(raw: isize) -> Option<SwitcherWindowEvent> {
    if raw >= ACTION_HOVER_FLAG {
        Some(SwitcherWindowEvent::Hover(unpack_pt(
            raw - ACTION_HOVER_FLAG,
        )))
    } else if raw >= ACTION_CLICK_FLAG {
        Some(SwitcherWindowEvent::Click(unpack_pt(
            raw - ACTION_CLICK_FLAG,
        )))
    } else {
        None
    }
}

pub(crate) enum SwitcherWindowEvent {
    Hover(POINT),
    Click(POINT),
}

fn unpack_pt(val: isize) -> POINT {
    POINT {
        x: (val as u32 & 0xffff) as i16 as i32,
        y: ((val as u32 >> 16) & 0xffff) as i16 as i32,
    }
}

pub(crate) fn update_live_thumbnail(
    owner: HWND,
    target_hwnd: isize,
    slot_rect: RECT,
    thumbs: &mut HashMap<isize, LiveThumb>,
) {
    if !thumbs.contains_key(&target_hwnd)
        && let Ok(handle) = unsafe { DwmRegisterThumbnail(owner, HWND(target_hwnd as *mut _)) }
    {
        let source = unsafe { DwmQueryThumbnailSourceSize(handle) }.unwrap_or_default();
        thumbs.insert(target_hwnd, LiveThumb { handle, source });
    }
    if let Some(thumb) = thumbs.get(&target_hwnd) {
        let dst = fit_aspect(slot_rect, thumb.source);
        let props = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION
                | DWM_TNP_VISIBLE
                | DWM_TNP_OPACITY
                | DWM_TNP_SOURCECLIENTAREAONLY,
            rcDestination: dst,
            opacity: 255,
            fVisible: BOOL::from(true),
            fSourceClientAreaOnly: BOOL::from(false),
            ..Default::default()
        };
        // SAFETY: `thumb.handle` is an active live DWM thumbnail handle registered against `owner`.
        unsafe {
            let _ = DwmUpdateThumbnailProperties(thumb.handle, &props);
        }
    }
}

pub(crate) fn fit_aspect(slot: RECT, src: SIZE) -> RECT {
    let sw = (slot.right - slot.left).max(1) as f32;
    let sh = (slot.bottom - slot.top).max(1) as f32;
    if src.cx <= 0 || src.cy <= 0 {
        return slot;
    }
    let scale = (sw / src.cx as f32).min(sh / src.cy as f32);
    let dw = (src.cx as f32 * scale).round() as i32;
    let dh = (src.cy as f32 * scale).round() as i32;
    let left = slot.left + ((slot.right - slot.left) - dw) / 2;
    let top = slot.top + ((slot.bottom - slot.top) - dh) / 2;
    RECT {
        left,
        top,
        right: left + dw,
        bottom: top + dh,
    }
}

fn create_switcher_window(bounds: RECT) -> Result<HWND> {
    static CLASS: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    // SAFETY: Registers switcher popup class safely once.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = w!("MuelleAltTab");
        CLASS.get_or_init(|| {
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(switcher_window_proc),
                hInstance: instance.into(),
                lpszClassName: class,
                ..Default::default()
            });
        });
        let hwnd = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class,
            w!("Switcher"),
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

unsafe extern "system" fn switcher_window_proc(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE => {
            post_window_event(POPUP_EVENT, hwnd, ACTION_HOVER_FLAG + (l.0 as u32 as isize));
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            post_window_event(POPUP_EVENT, hwnd, ACTION_CLICK_FLAG + (l.0 as u32 as isize));
            return LRESULT(0);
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

    #[test]
    fn alt_tab_layout_centers_grid_respects_max_columns_and_hit_tests_cards() {
        let screen = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let cfg = AltTabDetailedConfig {
            max_columns: 3,
            ..AltTabDetailedConfig::default()
        };
        let layout = AltTabLayout::compute(screen, 5, &cfg, 1.0);
        assert_eq!(layout.columns, 3);
        assert_eq!(layout.cards.len(), 5);
        // Centered horizontally & vertically on 1920x1080
        let cx = (layout.bounds.left + layout.bounds.right) / 2;
        let cy = (layout.bounds.top + layout.bounds.bottom) / 2;
        assert!((cx - 960).abs() <= 1);
        assert!((cy - 540).abs() <= 1);

        // Hit-testing close button vs card body
        let c1 = &layout.cards[1];
        let body_pt = POINT {
            x: (c1.thumb_rect.left + c1.thumb_rect.right) / 2,
            y: (c1.thumb_rect.top + c1.thumb_rect.bottom) / 2,
        };
        assert_eq!(layout.hit(body_pt), Some(SwitcherHit::Select(1)));
        let Some(close_r) = c1.close_rect else {
            panic!("close button present");
        };
        let close_pt = POINT {
            x: (close_r.left + close_r.right) / 2,
            y: (close_r.top + close_r.bottom) / 2,
        };
        assert_eq!(layout.hit(close_pt), Some(SwitcherHit::Close(1)));
    }
}
