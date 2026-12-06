//! Separate floating glass widget displaying all applications inside a chosen
//! Start menu category, complete with a dedicated search toggle, live filter,
//! wheel scroll, and keyboard navigation.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use anyhow::Result;
use muelle_core::frame::DockEdge;
use muelle_shell::{
    apps::{AppEntry, filter_and_rank_apps},
    icons::IconImage,
    system::accent_color,
};
use windows::{
    UI::Composition::{
        Compositor, ContainerVisual, Desktop::DesktopWindowTarget, VisualCollection,
    },
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::{
            Dwm::{DWMWA_USE_HOSTBACKDROPBRUSH, DwmSetWindowAttribute},
            Gdi::ClientToScreen,
        },
        System::{LibraryLoader::GetModuleHandleW, WinRT::Composition::ICompositorDesktopInterop},
        UI::{
            Input::KeyboardAndMouse::{
                GetCapture, ReleaseCapture, SetCapture, SetFocus, VK_BACK, VK_DOWN, VK_ESCAPE,
                VK_LEFT, VK_RETURN, VK_RIGHT, VK_UP,
            },
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetWindowRect,
                HWND_TOPMOST, IDC_ARROW, LoadCursorW, MA_ACTIVATE, RegisterClassW, SW_SHOW,
                SWP_NOACTIVATE, SWP_SHOWWINDOW, SetForegroundWindow, SetWindowPos, ShowWindow,
                WA_INACTIVE, WM_ACTIVATE, WM_APP, WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE, WM_KEYDOWN,
                WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MOUSEACTIVATE, WM_MOUSEMOVE,
                WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR, WNDCLASSW,
                WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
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
    start_menu::{
        ACTION_CLOSE, ACTION_CLOSE_ALL, ACTION_PRESS_FLAG, ACTIVE_CAT_HWND, ACTIVE_START_HWND,
        CONTEXT_MENU_OPEN, CategoryKey, DecodedEvent, add_rounded_box, add_sprite, contains,
        decode_event, draw_app_tile_entry, is_dark_rgb, post_window_event, rect_f,
    },
    strings,
};

pub(crate) const POPUP_EVENT: u32 = WM_APP + 134;
const EDGE_MARGIN: f32 = 14.0;
const DOCK_GAP: f32 = 14.0;
const WHEEL_STEP: f32 = 42.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CategoryAction {
    Back,
    CloseAll,
    ToggleSearch,
    FocusSearch,
    ClearSearch,
    Launch(String),
}

#[derive(Clone, Debug)]
struct CatHitZone {
    rect: RECT,
    action: CategoryAction,
    scrollable: bool,
}

/// Pure geometry and hit-testing layout for the floating Category widget.
#[derive(Clone, Debug)]
pub struct CategoryLayout {
    pub bounds: RECT,
    pub width: f32,
    pub height: f32,
    pub header_rect: RECT,
    pub back_btn: RECT,
    pub search_btn: RECT,
    pub close_btn: RECT,
    pub search_box: Option<RECT>,
    pub viewport: RECT,
    pub tiles: Vec<(AppEntry, RECT)>,
    pub scroll_max: f32,
    pub columns: usize,
    hits: Vec<CatHitZone>,
}

impl CategoryLayout {
    #[cfg(test)]
    #[expect(
        clippy::too_many_arguments,
        reason = "Category widget layout aligns to screen/dock bounds, category filter, and search state"
    )]
    #[must_use]
    pub fn compute(
        screen: RECT,
        dock_rect: RECT,
        anchor_rect: RECT,
        edge: DockEdge,
        top_inset: i32,
        scale: f32,
        filtered: &[&AppEntry],
        search_open: bool,
        searching: bool,
    ) -> Self {
        Self::compute_with_style(
            screen,
            dock_rect,
            anchor_rect,
            edge,
            top_inset,
            scale,
            filtered,
            search_open,
            searching,
            472.0,
            4,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Styled category layout takes configurable panel width and column count"
    )]
    #[must_use]
    pub fn compute_with_style(
        screen: RECT,
        dock_rect: RECT,
        anchor_rect: RECT,
        edge: DockEdge,
        top_inset: i32,
        scale: f32,
        filtered: &[&AppEntry],
        search_open: bool,
        searching: bool,
        panel_width_px: f32,
        columns: usize,
    ) -> Self {
        let px = |v: f32| (v * scale).round();
        let dock_gap = px(DOCK_GAP) as i32;
        let margin = px(EDGE_MARGIN) as i32;
        let top_limit = screen.top + top_inset + margin;
        let max_w = match edge {
            DockEdge::Bottom => (screen.right - screen.left - 2 * margin).max(300),
            DockEdge::Left => (screen.right - dock_rect.right - dock_gap - margin).max(300),
            DockEdge::Right => (dock_rect.left - dock_gap - screen.left - margin).max(300),
        };
        let max_h = match edge {
            DockEdge::Bottom => (dock_rect.top - dock_gap - top_limit).max(260),
            DockEdge::Left | DockEdge::Right => (screen.bottom - margin - top_limit).max(260),
        };

        let width = (px(panel_width_px.clamp(360.0, 820.0)) as i32).min(max_w);
        let height = (px(500.0) as i32).min(max_h);
        let anchor_cx = (anchor_rect.left + anchor_rect.right) / 2;
        let anchor_cy = (anchor_rect.top + anchor_rect.bottom) / 2;
        let left = (anchor_cx - width / 2).clamp(
            match edge {
                DockEdge::Left => dock_rect.right + dock_gap,
                _ => screen.left + margin,
            },
            match edge {
                DockEdge::Right => (dock_rect.left - dock_gap - width).max(screen.left + margin),
                _ => (screen.right - margin - width).max(screen.left),
            },
        );
        let top = (anchor_cy - height / 2).clamp(
            top_limit,
            match edge {
                DockEdge::Bottom => (dock_rect.top - dock_gap - height).max(top_limit),
                _ => (screen.bottom - margin - height).max(top_limit),
            },
        );

        let w = width as f32;
        let h = height as f32;
        let pad = px(18.0);
        let btn_s = px(30.0);
        let header_h = px(38.0);
        let header_rect = rect_f(pad, pad, w - 2.0 * pad, header_h);
        let btn_y = pad + (header_h - btn_s) / 2.0;

        let mut hits = Vec::new();
        let back_btn = rect_f(pad, btn_y, btn_s, btn_s);
        hits.push(CatHitZone {
            rect: back_btn,
            action: CategoryAction::Back,
            scrollable: false,
        });

        let close_btn = rect_f(w - pad - btn_s, btn_y, btn_s, btn_s);
        hits.push(CatHitZone {
            rect: close_btn,
            action: CategoryAction::CloseAll,
            scrollable: false,
        });

        let search_btn = rect_f(close_btn.left as f32 - px(8.0) - btn_s, btn_y, btn_s, btn_s);
        hits.push(CatHitZone {
            rect: search_btn,
            action: CategoryAction::ToggleSearch,
            scrollable: false,
        });

        let mut y = pad + header_h + px(12.0);
        let search_box = if search_open {
            let bh = px(36.0);
            let sb = rect_f(pad, y, w - 2.0 * pad, bh);
            if searching {
                let clear_s = px(24.0);
                hits.push(CatHitZone {
                    rect: rect_f(
                        w - pad - px(8.0) - clear_s,
                        y + (bh - clear_s) / 2.0,
                        clear_s,
                        clear_s,
                    ),
                    action: CategoryAction::ClearSearch,
                    scrollable: false,
                });
            }
            hits.push(CatHitZone {
                rect: sb,
                action: CategoryAction::FocusSearch,
                scrollable: false,
            });
            y += bh + px(12.0);
            Some(sb)
        } else {
            None
        };

        let viewport = rect_f(pad, y, w - 2.0 * pad, (h - pad - y).max(px(80.0)));
        let inner_w = (viewport.right - viewport.left) as f32;
        let columns = columns.clamp(3, 8);
        let tile_w = inner_w / columns as f32;
        let tile_h = px(82.0);
        let row_gap = px(4.0);
        let mut tiles = Vec::with_capacity(filtered.len());
        for (idx, app) in filtered.iter().enumerate() {
            let col = idx % columns;
            let row = idx / columns;
            let tr = rect_f(
                col as f32 * tile_w,
                row as f32 * (tile_h + row_gap),
                tile_w,
                tile_h,
            );
            hits.push(CatHitZone {
                rect: tr,
                action: CategoryAction::Launch(app.id.clone()),
                scrollable: true,
            });
            tiles.push(((*app).clone(), tr));
        }
        let rows = filtered.len().div_ceil(columns).max(1);
        let content_h = rows as f32 * (tile_h + row_gap);
        let vp_h = (viewport.bottom - viewport.top) as f32;
        let scroll_max = (content_h - vp_h).max(0.0);

        Self {
            bounds: RECT {
                left,
                top,
                right: left + width,
                bottom: top + height,
            },
            width: w,
            height: h,
            header_rect,
            back_btn,
            search_btn,
            close_btn,
            search_box,
            viewport,
            tiles,
            scroll_max,
            columns,
            hits,
        }
    }

    #[must_use]
    pub fn hit(&self, point: POINT, scroll_offset: f32) -> Option<CategoryAction> {
        for zone in &self.hits {
            if zone.scrollable {
                if !contains(self.viewport, point) {
                    continue;
                }
                let shifted = RECT {
                    left: self.viewport.left + zone.rect.left,
                    top: self.viewport.top + zone.rect.top - scroll_offset.round() as i32,
                    right: self.viewport.left + zone.rect.right,
                    bottom: self.viewport.top + zone.rect.bottom - scroll_offset.round() as i32,
                };
                if contains(shifted, point) {
                    return Some(zone.action.clone());
                }
            } else if contains(zone.rect, point) {
                return Some(zone.action.clone());
            }
        }
        None
    }
}

/// Separate floating glass Category Detail widget opened when clicking a category title.
pub struct CategoryWidget {
    hwnd: HWND,
    target: DesktopWindowTarget,
    pub key: CategoryKey,
    pub title: String,
    pub apps: Vec<AppEntry>,
    screen: RECT,
    dock_rect: RECT,
    anchor_rect: RECT,
    edge: DockEdge,
    top_inset: i32,
    scale: f32,
    pub look: Look,
    icons: HashMap<String, Arc<IconImage>>,
    usage_scores: HashMap<String, (u64, u64)>,
    pinned_boost: HashSet<String>,
    prioritize_frequent: bool,
    pub search_open: bool,
    pub query: String,
    scroll_offset: f32,
    scroll_visual: Option<ContainerVisual>,
    selected_index: Option<usize>,
    pressed: Option<CategoryAction>,
    panel_width_px: f32,
    columns: usize,
    corner_radius_px: f32,
    layout: CategoryLayout,
}

impl CategoryWidget {
    #[expect(
        clippy::too_many_arguments,
        reason = "Styled category widget configures panel width, columns, and glass corner radius"
    )]
    pub fn open_with_style(
        gfx: &Gfx,
        key: CategoryKey,
        title: String,
        apps: Vec<AppEntry>,
        screen: RECT,
        dock_rect: RECT,
        anchor_rect: RECT,
        edge: DockEdge,
        top_inset: i32,
        scale: f32,
        look: Look,
        icons: HashMap<String, Arc<IconImage>>,
        usage_scores: HashMap<String, (u64, u64)>,
        pinned_boost: HashSet<String>,
        prioritize_frequent: bool,
        panel_width_px: f32,
        columns: usize,
        corner_radius_px: f32,
    ) -> Result<Self> {
        let filtered =
            filter_and_rank_apps(&apps, "", &usage_scores, &pinned_boost, prioritize_frequent);
        let layout = CategoryLayout::compute_with_style(
            screen,
            dock_rect,
            anchor_rect,
            edge,
            top_inset,
            scale,
            &filtered,
            false,
            false,
            panel_width_px,
            columns,
        );
        let hwnd = create_cat_window(layout.bounds)?;
        // SAFETY: `self` owns `hwnd` and releases `target` cleanly on drop.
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
        ACTIVE_CAT_HWND.store(hwnd.0 as isize, std::sync::atomic::Ordering::Release);
        let mut widget = Self {
            hwnd,
            target,
            key,
            title,
            apps,
            screen,
            dock_rect,
            anchor_rect,
            edge,
            top_inset,
            scale,
            look,
            icons,
            usage_scores,
            pinned_boost,
            prioritize_frequent,
            search_open: false,
            query: String::new(),
            scroll_offset: 0.0,
            scroll_visual: None,
            selected_index: None,
            pressed: None,
            panel_width_px,
            columns,
            corner_radius_px,
            layout,
        };
        widget.rebuild(gfx)?;
        widget.show();
        Ok(widget)
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    fn show(&self) {
        muelle_shell::launcher::allow_foreground();
        // SAFETY: Activates popup cleanly for keyboard search while preserving Start Menu behind it.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
            let _ = SetFocus(Some(self.hwnd));
        }
    }

    pub fn focus_search(&mut self, gfx: &Gfx) -> Result<()> {
        self.search_open = true;
        self.show();
        self.rebuild(gfx)
    }

    pub fn app_entry_at(&self, point: POINT) -> Option<(AppEntry, POINT)> {
        let Some(CategoryAction::Launch(id)) = self.layout.hit(point, self.scroll_offset) else {
            return None;
        };
        let entry = self
            .apps
            .iter()
            .find(|app| app.id.eq_ignore_ascii_case(&id))?
            .clone();
        let mut screen = point;
        // SAFETY: Translates client coordinates cleanly for context menu anchoring.
        unsafe {
            let _ = ClientToScreen(self.hwnd, &mut screen);
        }
        Some((entry, screen))
    }

    pub fn set_usage(
        &mut self,
        gfx: &Gfx,
        usage_scores: HashMap<String, (u64, u64)>,
        pinned_boost: HashSet<String>,
        prioritize_frequent: bool,
    ) -> Result<()> {
        self.usage_scores = usage_scores;
        self.pinned_boost = pinned_boost;
        self.prioritize_frequent = prioritize_frequent;
        self.rebuild(gfx)
    }

    pub fn refresh_backdrops(&self, gfx: &Gfx) -> Result<()> {
        gfx.refresh_backdrops(&self.target.Root()?.cast()?)?;
        Ok(())
    }

    pub fn update_apps(&mut self, gfx: &Gfx, title: String, apps: Vec<AppEntry>) -> Result<()> {
        self.title = title;
        self.apps = apps;
        self.rebuild(gfx)
    }

    pub fn merge_icons(&mut self, gfx: &Gfx, loaded: &[(String, Arc<IconImage>)]) -> Result<()> {
        if loaded.is_empty() {
            return Ok(());
        }
        for (id, img) in loaded {
            self.icons.insert(id.clone(), img.clone());
        }
        self.rebuild(gfx)
    }

    pub fn rebuild(&mut self, gfx: &Gfx) -> Result<()> {
        let searching = !self.query.trim().is_empty();
        let filtered = filter_and_rank_apps(
            &self.apps,
            &self.query,
            &self.usage_scores,
            &self.pinned_boost,
            self.prioritize_frequent,
        );
        let next = CategoryLayout::compute_with_style(
            self.screen,
            self.dock_rect,
            self.anchor_rect,
            self.edge,
            self.top_inset,
            self.scale,
            &filtered,
            self.search_open,
            searching,
            self.panel_width_px,
            self.columns,
        );
        self.scroll_offset = self.scroll_offset.clamp(0.0, next.scroll_max);
        if self.layout.bounds != next.bounds {
            let b = next.bounds;
            // SAFETY: Updates popup geometry without stealing activation.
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
        let (root, scroll_visual) = self.build_visuals(gfx, &filtered, searching)?;
        self.scroll_visual = Some(scroll_visual);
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
        zones.push((self.layout.back_btn, HoverCursor::Hand));
        zones.push((self.layout.search_btn, HoverCursor::Hand));
        zones.push((self.layout.close_btn, HoverCursor::Hand));
        if let Some(sb) = self.layout.search_box {
            zones.push((sb, HoverCursor::IBeam));
        }
        for z in &self.layout.hits {
            if !z.scrollable {
                if !matches!(z.action, CategoryAction::FocusSearch) {
                    zones.push((z.rect, HoverCursor::Hand));
                }
            } else {
                let shifted = RECT {
                    left: self.layout.viewport.left + z.rect.left,
                    top: self.layout.viewport.top + z.rect.top - self.scroll_offset.round() as i32,
                    right: self.layout.viewport.left + z.rect.right,
                    bottom: self.layout.viewport.top + z.rect.bottom
                        - self.scroll_offset.round() as i32,
                };
                if let Some(c) = clip_to(shifted, self.layout.viewport) {
                    zones.push((c, HoverCursor::Hand));
                }
            }
        }
        set_zones(self.hwnd, zones);
    }

    pub fn handle_press(&mut self, point: POINT) {
        self.pressed = self.layout.hit(point, self.scroll_offset);
    }

    pub fn handle_release(&mut self, point: POINT) -> Option<CategoryAction> {
        let pressed = self.pressed.take()?;
        (self.layout.hit(point, self.scroll_offset).as_ref() == Some(&pressed)).then_some(pressed)
    }

    pub fn toggle_search(&mut self, gfx: &Gfx) -> Result<()> {
        self.search_open = !self.search_open;
        if !self.search_open {
            self.query.clear();
            self.selected_index = None;
        } else {
            self.selected_index = (!self.query.is_empty()).then_some(0);
            self.show();
        }
        self.scroll_offset = 0.0;
        self.rebuild(gfx)
    }

    pub fn push_char(&mut self, gfx: &Gfx, ch: char) -> Result<()> {
        if ch.is_control() || self.query.chars().count() >= 48 {
            return Ok(());
        }
        self.search_open = true;
        self.query.push(ch);
        self.scroll_offset = 0.0;
        self.selected_index = Some(0);
        self.rebuild(gfx)
    }

    pub fn backspace(&mut self, gfx: &Gfx) -> Result<()> {
        if self.query.pop().is_none() {
            return Ok(());
        }
        self.scroll_offset = 0.0;
        self.selected_index = (!self.query.is_empty()).then_some(0);
        self.rebuild(gfx)
    }

    pub fn clear_search(&mut self, gfx: &Gfx) -> Result<()> {
        if self.query.is_empty() {
            return Ok(());
        }
        self.query.clear();
        self.scroll_offset = 0.0;
        self.selected_index = None;
        self.rebuild(gfx)
    }

    pub fn move_selection(&mut self, gfx: &Gfx, dx: i32, dy: i32) -> Result<()> {
        let count = self.layout.tiles.len();
        if count == 0 {
            return Ok(());
        }
        let cur = self.selected_index.unwrap_or(0) as i32;
        let next = (cur + dx + dy * self.layout.columns as i32)
            .clamp(0, count.saturating_sub(1) as i32) as usize;
        if self.selected_index != Some(next) {
            self.selected_index = Some(next);
            self.rebuild(gfx)?;
        }
        Ok(())
    }

    pub fn launch_selected(&self) -> Option<String> {
        let idx = self.selected_index.unwrap_or(0);
        self.layout.tiles.get(idx).map(|(app, _)| app.id.clone())
    }

    fn build_visuals(
        &self,
        gfx: &Gfx,
        filtered: &[&AppEntry],
        searching: bool,
    ) -> Result<(ContainerVisual, ContainerVisual)> {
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
        let accent_rgba = windows::UI::Color {
            A: 245,
            R: accent[0],
            G: accent[1],
            B: accent[2],
        };
        let subtle_fill = if theme.light {
            windows::UI::Color {
                A: 22,
                R: 18,
                G: 22,
                B: 28,
            }
        } else {
            windows::UI::Color {
                A: 26,
                R: 255,
                G: 255,
                B: 255,
            }
        };
        let card_fill = if theme.light {
            windows::UI::Color {
                A: 14,
                R: 18,
                G: 22,
                B: 28,
            }
        } else {
            windows::UI::Color {
                A: 18,
                R: 255,
                G: 255,
                B: 255,
            }
        };

        let glass = theme.panel(
            gfx,
            Vector2 {
                X: self.layout.width,
                Y: self.layout.height,
            },
            px(self.corner_radius_px),
            self.scale,
        )?;
        layers.InsertAtTop(&glass)?;

        // Header: [ < ]  Category · Count        [ 🔍 ] [ × ]
        draw_header_icon_btn(
            c,
            &layers,
            gfx,
            self.layout.back_btn,
            '\u{E72B}',
            self.scale,
            ink,
            subtle_fill,
            px(9.0),
        )?;
        let search_fill = if self.search_open {
            accent_rgba
        } else {
            subtle_fill
        };
        let search_ink = if self.search_open {
            if is_dark_rgb(accent) {
                Ink::Light
            } else {
                Ink::Dark
            }
        } else {
            ink
        };
        draw_header_icon_btn(
            c,
            &layers,
            gfx,
            self.layout.search_btn,
            '\u{E721}',
            self.scale,
            search_ink,
            search_fill,
            px(9.0),
        )?;
        draw_header_icon_btn(
            c,
            &layers,
            gfx,
            self.layout.close_btn,
            '\u{E711}',
            self.scale,
            ink,
            subtle_fill,
            px(9.0),
        )?;

        let title_left = self.layout.back_btn.right as f32 + px(12.0);
        let title_right = self.layout.search_btn.left as f32 - px(10.0);
        let title_avail = (title_right - title_left).max(40.0);
        let heading = format!("{} · {}", self.title, self.apps.len());
        let tb = gfx.text_brush_fitted(&heading, self.scale, 14.0, true, ink, title_avail)?;
        let hh = (self.layout.header_rect.bottom - self.layout.header_rect.top) as f32;
        add_sprite(
            c,
            &layers,
            &tb.brush,
            (
                title_left,
                self.layout.header_rect.top as f32 + (hh - tb.height) / 2.0,
            ),
            (tb.width, tb.height),
            0.96,
        )?;

        if let Some(sb) = self.layout.search_box {
            add_rounded_box(c, &layers, sb, px(18.0), subtle_fill)?;
            let mag = gfx.glyph_brush(&[('\u{E721}', 0.85)], self.scale, ink)?;
            let bh = (sb.bottom - sb.top) as f32;
            add_sprite(
                c,
                &layers,
                &mag.brush,
                (
                    sb.left as f32 + px(14.0),
                    sb.top as f32 + (bh - mag.height) / 2.0,
                ),
                (mag.width, mag.height),
                0.76,
            )?;
            let avail = ((sb.right - sb.left) as f32 - px(74.0)).max(60.0);
            let qtext = if self.query.is_empty() {
                t.start_cat_search
            } else {
                self.query.as_str()
            };
            let qb = gfx.text_brush_fitted(qtext, self.scale, 13.0, false, ink, avail)?;
            add_sprite(
                c,
                &layers,
                &qb.brush,
                (
                    sb.left as f32 + px(38.0),
                    sb.top as f32 + (bh - qb.height) / 2.0,
                ),
                (qb.width, qb.height),
                if self.query.is_empty() { 0.56 } else { 0.96 },
            )?;
            let caret_x = if self.query.is_empty() {
                sb.left as f32 + px(37.0)
            } else {
                (sb.left as f32 + px(38.0) + qb.width + px(2.0)).min(sb.right as f32 - px(32.0))
            };
            let caret_h = px(15.0);
            let caret_rect = RECT {
                left: caret_x.round() as i32,
                top: (sb.top as f32 + (bh - caret_h) * 0.5).round() as i32,
                right: (caret_x + px(2.0)).round() as i32,
                bottom: (sb.top as f32 + (bh + caret_h) * 0.5).round() as i32,
            };
            add_rounded_box(c, &layers, caret_rect, px(1.0), accent_rgba)?;
            if searching {
                let xg = gfx.glyph_brush(&[('\u{E711}', 0.65)], self.scale, ink)?;
                add_sprite(
                    c,
                    &layers,
                    &xg.brush,
                    (
                        sb.right as f32 - px(26.0),
                        sb.top as f32 + (bh - xg.height) / 2.0,
                    ),
                    (xg.width, xg.height),
                    0.70,
                )?;
            }
        }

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

        if filtered.is_empty() {
            let empty = gfx.text_brush_fitted(
                t.start_no_results,
                self.scale,
                13.0,
                false,
                ink,
                vw - px(24.0),
            )?;
            add_sprite(
                c,
                &scroll_layers,
                &empty.brush,
                ((vw - empty.width) / 2.0, (vh - empty.height) / 2.0),
                (empty.width, empty.height),
                0.58,
            )?;
        } else {
            for (idx, (app, rect)) in self.layout.tiles.iter().enumerate() {
                draw_app_tile_entry(
                    gfx,
                    c,
                    &scroll_layers,
                    &self.icons,
                    self.scale,
                    app,
                    *rect,
                    self.selected_index == Some(idx),
                    ink,
                    card_fill,
                    accent_rgba,
                )?;
            }
        }

        vp_container.Children()?.InsertAtTop(&scroll_container)?;
        layers.InsertAtTop(&vp_container)?;
        Ok((root, scroll_container))
    }
}

impl Drop for CategoryWidget {
    fn drop(&mut self) {
        crate::cursor::clear(self.hwnd);
        let raw = self.hwnd.0 as isize;
        let _ = ACTIVE_CAT_HWND.compare_exchange(
            raw,
            0,
            std::sync::atomic::Ordering::AcqRel,
            std::sync::atomic::Ordering::Acquire,
        );
        // SAFETY: Releases capture and destroys our own category popup window.
        unsafe {
            if GetCapture() == self.hwnd {
                let _ = ReleaseCapture();
            }
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Compact icon button drawer shares DComp parent, geometry, glyph, scale, and palette"
)]
fn draw_header_icon_btn(
    c: &Compositor,
    layers: &VisualCollection,
    gfx: &Gfx,
    rect: RECT,
    glyph: char,
    scale: f32,
    ink: Ink,
    fill: windows::UI::Color,
    radius: f32,
) -> Result<()> {
    add_rounded_box(c, layers, rect, radius, fill)?;
    let gb = gfx.glyph_brush(&[(glyph, 0.85)], scale, ink)?;
    let bw = (rect.right - rect.left) as f32;
    let bh = (rect.bottom - rect.top) as f32;
    add_sprite(
        c,
        layers,
        &gb.brush,
        (
            rect.left as f32 + (bw - gb.width) / 2.0,
            rect.top as f32 + (bh - gb.height) / 2.0,
        ),
        (gb.width, gb.height),
        0.94,
    )
}

fn create_cat_window(bounds: RECT) -> Result<HWND> {
    static CLASS: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    // SAFETY: Registers one popup class and creates an unactivated category popup window.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = w!("MuelleStartCategory");
        CLASS.get_or_init(|| {
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(cat_window_proc),
                hInstance: instance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: class,
                ..Default::default()
            });
        });
        let hwnd = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class,
            w!("Category"),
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

fn click_hits_start_menu(cat_hwnd: HWND, point: POINT) -> bool {
    let start_raw = ACTIVE_START_HWND.load(std::sync::atomic::Ordering::Acquire);
    if start_raw == 0 {
        return false;
    }
    let mut pt = point;
    let mut start_rect = RECT::default();
    // SAFETY: Read-only Win32 coordinate check between owned popups.
    unsafe {
        if !ClientToScreen(cat_hwnd, &mut pt).as_bool() {
            return false;
        }
        if GetWindowRect(HWND(start_raw as *mut _), &mut start_rect).is_err() {
            return false;
        }
    }
    contains(start_rect, pt)
}

unsafe extern "system" fn cat_window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let point = POINT {
        x: (l.0 as u32 & 0xffff) as i16 as i32,
        y: ((l.0 as u32 >> 16) & 0xffff) as i16 as i32,
    };
    let start_hwnd = ACTIVE_START_HWND.load(std::sync::atomic::Ordering::Acquire);
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_ACTIVATE as isize),
        WM_CLOSE => {
            post_window_event(POPUP_EVENT, hwnd, ACTION_CLOSE);
            return LRESULT(0);
        }
        WM_ACTIVATE if w.0 & 0xffff == WA_INACTIVE as usize => {
            if CONTEXT_MENU_OPEN.load(std::sync::atomic::Ordering::Acquire) {
                return LRESULT(0);
            }
            let action = if start_hwnd != 0 && l.0 == start_hwnd {
                ACTION_CLOSE
            } else {
                ACTION_CLOSE_ALL
            };
            post_window_event(POPUP_EVENT, hwnd, action);
        }
        WM_CAPTURECHANGED if l.0 != hwnd.0 as isize => {
            return LRESULT(0);
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
            let mut rect = RECT::default();
            // SAFETY: Queries client area of owned Category widget.
            let _ = unsafe { GetClientRect(hwnd, &mut rect) };
            if !contains(rect, point) {
                let action = if click_hits_start_menu(hwnd, point) {
                    ACTION_CLOSE
                } else {
                    ACTION_CLOSE_ALL
                };
                post_window_event(POPUP_EVENT, hwnd, action);
            } else if msg == WM_LBUTTONDOWN {
                // SAFETY: Focus and capture while pressing inside widget.
                unsafe {
                    let _ = SetFocus(Some(hwnd));
                    SetCapture(hwnd);
                }
                post_window_event(POPUP_EVENT, hwnd, ACTION_PRESS_FLAG - (l.0 as u32 as isize));
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            // SAFETY: Release capture from press.
            unsafe {
                let _ = ReleaseCapture();
            }
            post_window_event(POPUP_EVENT, hwnd, l.0 as u32 as isize);
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            let mut rect = RECT::default();
            // SAFETY: Queries client area of owned Category widget.
            let _ = unsafe { GetClientRect(hwnd, &mut rect) };
            if contains(rect, point) {
                post_window_event(
                    POPUP_EVENT,
                    hwnd,
                    0x4_0000_0000_isize + (l.0 as u32 as isize),
                );
            }
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            let delta = ((w.0 >> 16) as u16 as i16) as isize;
            post_window_event(POPUP_EVENT, hwnd, 0x1_0000_0000_isize + delta);
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            let vk = w.0 as u16;
            if vk == VK_ESCAPE.0
                || vk == VK_BACK.0
                || vk == VK_RETURN.0
                || vk == VK_LEFT.0
                || vk == VK_RIGHT.0
                || vk == VK_UP.0
                || vk == VK_DOWN.0
            {
                post_window_event(POPUP_EVENT, hwnd, 0x2_0000_0000_isize + (vk as isize));
                return LRESULT(0);
            }
        }
        WM_CHAR => {
            if let Some(ch) = char::from_u32(w.0 as u32)
                && !ch.is_control()
            {
                post_window_event(POPUP_EVENT, hwnd, 0x3_0000_0000_isize + (w.0 as isize));
            }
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
        _ => {}
    }
    // SAFETY: Standard Win32 default handling.
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

pub(crate) fn decode(raw: isize) -> DecodedEvent {
    decode_event(raw)
}

#[cfg(test)]
mod tests {
    use muelle_shell::apps::AppCategory;

    use super::*;

    #[test]
    fn category_widget_layout_renders_header_search_button_and_all_apps() {
        let screen = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let dock = RECT {
            left: 560,
            top: 1004,
            right: 1360,
            bottom: 1072,
        };
        let anchor = RECT {
            left: 672,
            top: 390,
            right: 1248,
            bottom: 970,
        };
        let apps: Vec<AppEntry> = (0..18)
            .map(|i| AppEntry {
                id: format!("app-{i}.exe"),
                name: format!("App {i}"),
                category: AppCategory::Productivity,
            })
            .collect();
        let refs: Vec<&AppEntry> = apps.iter().collect();

        // Collapsed search shows header search toggle button and all 18 apps in scrollable 4-col grid.
        let closed = CategoryLayout::compute(
            screen,
            dock,
            anchor,
            DockEdge::Bottom,
            28,
            1.0,
            &refs,
            false,
            false,
        );
        assert!(closed.bounds.bottom <= dock.top - 14);
        assert!(closed.search_box.is_none());
        assert_eq!(closed.tiles.len(), 18);

        let search_pt = POINT {
            x: (closed.search_btn.left + closed.search_btn.right) / 2,
            y: (closed.search_btn.top + closed.search_btn.bottom) / 2,
        };
        assert_eq!(
            closed.hit(search_pt, 0.0),
            Some(CategoryAction::ToggleSearch)
        );

        let back_pt = POINT {
            x: (closed.back_btn.left + closed.back_btn.right) / 2,
            y: (closed.back_btn.top + closed.back_btn.bottom) / 2,
        };
        assert_eq!(closed.hit(back_pt, 0.0), Some(CategoryAction::Back));

        // Opening search reveals the search bar inside the widget cleanly.
        let opened = CategoryLayout::compute(
            screen,
            dock,
            anchor,
            DockEdge::Bottom,
            28,
            1.0,
            &refs[..3],
            true,
            true,
        );
        if let Some(sb) = opened.search_box {
            assert_eq!(
                opened.hit(
                    POINT {
                        x: (sb.left + sb.right) / 2,
                        y: (sb.top + sb.bottom) / 2,
                    },
                    0.0
                ),
                Some(CategoryAction::FocusSearch)
            );
        }
        assert!(opened.search_box.is_some());
        assert_eq!(opened.tiles.len(), 3);
    }
}
