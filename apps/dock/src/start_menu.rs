//! Redesigned Muelle glass Start launcher with live search, Grid & Categories
//! views, pinned apps, user footer, and Power popover, positioned cleanly away
//! from the Dock.

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicIsize, Ordering},
    },
    thread,
};

use anyhow::Result;
use muelle_config::{Config, CustomStartCategory, StartMenuLayout as ConfigLayout, StartMenuSize};
use muelle_core::frame::DockEdge;
use muelle_shell::{
    apps::{self, AppCategory, AppEntry, PowerAction, current_user_name, filter_and_rank_apps},
    icons::IconImage,
    names::display_name,
    system::{accent_color, animations_enabled},
};
use windows::{
    Foundation::TimeSpan,
    UI::{
        Color,
        Composition::{
            Compositor, ContainerVisual, Desktop::DesktopWindowTarget, SpriteVisual,
            VisualCollection,
        },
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
                CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetCursorPos,
                HWND_TOPMOST, IDC_ARROW, LoadCursorW, MA_ACTIVATE, PostMessageW, RegisterClassW,
                SW_SHOW, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetForegroundWindow, SetWindowPos,
                ShowWindow, WA_INACTIVE, WM_ACTIVATE, WM_APP, WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE,
                WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MOUSEACTIVATE,
                WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR, WNDCLASSW,
                WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
            },
        },
    },
    core::{BOOL, Interface, h, w},
};
use windows_numerics::{Vector2, Vector3};

use crate::{
    appearance::Look,
    category_widget::CategoryWidget,
    cursor::{HoverCursor, clip_to, handle_set_cursor, set_zones},
    gfx::{Gfx, Ink},
    scene::Theme,
    strings::{self, Strings},
};

pub(crate) const POPUP_EVENT: u32 = WM_APP + 130;
pub(crate) const APPS_READY: u32 = WM_APP + 131;
pub(crate) const ICONS_READY: u32 = WM_APP + 132;
pub(crate) const TOGGLE_KEY: u32 = WM_APP + 133;

pub(crate) const ACTION_CLOSE: isize = -1;
pub(crate) const ACTION_CLOSE_ALL: isize = -2;
pub(crate) const ACTION_PRESS_FLAG: isize = -16;
const DOCK_GAP: f32 = 14.0;
const EDGE_MARGIN: f32 = 14.0;
const WHEEL_STEP: f32 = 42.0;

static MAIN_WINDOW: AtomicIsize = AtomicIsize::new(0);
pub(crate) static ACTIVE_START_HWND: AtomicIsize = AtomicIsize::new(0);
pub(crate) static ACTIVE_CAT_HWND: AtomicIsize = AtomicIsize::new(0);
pub(crate) static CONTEXT_MENU_OPEN: AtomicBool = AtomicBool::new(false);

/// Sets the dock message HWND receiving Start popup events and background app loads.
pub(crate) fn set_main_window(hwnd: HWND) {
    MAIN_WINDOW.store(hwnd.0 as isize, Ordering::Release);
}

#[derive(Clone, Debug, PartialEq)]
pub struct StartMenuConfig {
    pub layout: ConfigLayout,
    pub size: StartMenuSize,
    pub show_search: bool,
    pub show_pinned: bool,
    pub pinned_scroll: bool,
    pub pinned_max: u32,
    pub show_footer: bool,
    pub category_show_all: bool,
    pub category_limit: usize,
    pub custom_categories: Vec<CustomStartCategory>,
    pub hidden_categories: Vec<String>,
    pub panel_width_scale: f32,
    pub panel_max_height_ratio: f32,
    pub corner_radius_px: f32,
    pub columns: usize,
    pub category_widget_width_px: f32,
    pub category_widget_columns: usize,
    pub prioritize_frequent: bool,
}

impl Default for StartMenuConfig {
    fn default() -> Self {
        Self {
            layout: ConfigLayout::Grid,
            size: StartMenuSize::Normal,
            show_search: true,
            show_pinned: true,
            pinned_scroll: true,
            pinned_max: 0,
            show_footer: true,
            category_show_all: false,
            category_limit: 6,
            custom_categories: Vec::new(),
            hidden_categories: Vec::new(),
            panel_width_scale: 1.0,
            panel_max_height_ratio: 0.78,
            corner_radius_px: 22.0,
            columns: 0,
            category_widget_width_px: 520.0,
            category_widget_columns: 4,
            prioritize_frequent: true,
        }
    }
}

impl From<&Config> for StartMenuConfig {
    fn from(config: &Config) -> Self {
        Self {
            layout: config.start_menu_layout,
            size: config.start_menu_size,
            show_search: config.start_menu_show_search,
            show_pinned: config.start_menu_show_pinned,
            pinned_scroll: config.start_menu_pinned_scroll,
            pinned_max: config.start_menu_pinned_max,
            show_footer: config.start_menu_show_footer,
            category_show_all: config.start_menu_category_show_all,
            category_limit: config.start_menu_category_limit.max(3) as usize,
            custom_categories: config.start_menu_custom_categories.clone(),
            hidden_categories: config.start_menu_hidden_categories.clone(),
            prioritize_frequent: config.start_menu_prioritize_frequent,
            ..Self::default()
        }
    }
}

impl StartMenuConfig {
    #[must_use]
    pub fn from_configs(config: &Config, detailed: &muelle_config::StartDetailedConfig) -> Self {
        let mut cfg = Self::from(config);
        cfg.show_pinned = config.start_menu_show_pinned && detailed.enable_pins;
        cfg.pinned_scroll = detailed.pinned_scroll;
        cfg.pinned_max = detailed.pinned_max;
        cfg.show_search = config.start_menu_show_search && detailed.show_search;
        cfg.show_footer = config.start_menu_show_footer && detailed.show_footer;
        cfg.category_show_all = config.start_menu_category_show_all || detailed.category_show_all;
        cfg.category_limit = detailed.category_item_limit.max(3) as usize;
        if !detailed.custom_categories.is_empty() || cfg.custom_categories.is_empty() {
            cfg.custom_categories = detailed.custom_categories.clone();
        }
        if !detailed.hidden_categories.is_empty() || cfg.hidden_categories.is_empty() {
            cfg.hidden_categories = detailed.hidden_categories.clone();
        }
        cfg.panel_width_scale = detailed.panel_width_scale;
        cfg.panel_max_height_ratio = detailed.panel_max_height_ratio;
        cfg.corner_radius_px = detailed.corner_radius_px;
        cfg.columns = detailed.columns;
        cfg.category_widget_width_px = detailed.category_widget_width_px;
        cfg.category_widget_columns = detailed.category_widget_columns;
        cfg.prioritize_frequent =
            config.start_menu_prioritize_frequent && detailed.prioritize_frequent;
        cfg
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CategoryKey {
    BuiltIn(AppCategory),
    Custom(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartAction {
    Launch(String),
    FocusSearch,
    ClearSearch,
    SwitchLayout(ConfigLayout),
    OpenCategory(CategoryKey),
    OpenSettings,
    TogglePowerMenu,
    ExecutePower(PowerAction),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScrollZone {
    Fixed,
    AllApps,
    Pinned,
}

#[derive(Clone, Debug)]
struct HitZone {
    rect: RECT,
    action: StartAction,
    zone: ScrollZone,
}

#[derive(Clone, Debug)]
pub struct CategoryBlock {
    pub key: CategoryKey,
    pub title: String,
    pub count: usize,
    pub header_rect: RECT,
    pub card_rect: RECT,
    pub tiles: Vec<(AppEntry, RECT)>,
}

/// Pure Start-menu layout and hit-testing model (testable without HWND/Gfx).
#[derive(Clone, Debug)]
pub struct StartLayout {
    pub bounds: RECT,
    pub width: f32,
    pub height: f32,
    pub search_box: Option<RECT>,
    pub pinned_viewport: Option<RECT>,
    pub pinned_tiles: Vec<(AppEntry, RECT)>,
    pub pinned_top: f32,
    pub pinned_scroll_max: f32,
    pub section_top: f32,
    pub viewport: RECT,
    pub grid_tiles: Vec<(AppEntry, RECT)>,
    pub categories: Vec<CategoryBlock>,
    pub scroll_max: f32,
    pub footer: Option<RECT>,
    pub power_menu: Option<RECT>,
    pub columns: usize,
    hits: Vec<HitZone>,
}

impl StartLayout {
    #[expect(
        clippy::too_many_arguments,
        reason = "Pure Start menu layout maps display metrics, dock bounds, config flags, and filtered catalog items"
    )]
    #[must_use]
    pub fn compute(
        screen: RECT,
        dock_rect: RECT,
        edge: DockEdge,
        top_inset: i32,
        scale: f32,
        cfg: &StartMenuConfig,
        pinned: &[AppEntry],
        filtered: &[&AppEntry],
        searching: bool,
        power_menu_open: bool,
    ) -> Self {
        let px = |v: f32| (v * scale).round();
        let (base_w, base_h, default_columns) = match cfg.size {
            StartMenuSize::Compact => (480.0, 500.0, 5usize),
            StartMenuSize::Normal => (576.0, 580.0, 6usize),
            StartMenuSize::Large => (680.0, 640.0, 7usize),
        };
        let columns = if cfg.columns == 0 {
            default_columns
        } else {
            cfg.columns.clamp(4, 10)
        };
        let scaled_w = base_w * cfg.panel_width_scale.clamp(0.75, 1.5);
        let target_h = if cfg.panel_max_height_ratio > 0.78 {
            base_h * (cfg.panel_max_height_ratio.clamp(0.5, 0.92) / 0.78)
        } else {
            base_h
        };
        let dock_gap = px(DOCK_GAP) as i32;
        let margin = px(EDGE_MARGIN) as i32;

        let avail_w = (screen.right - screen.left - 2 * margin).max(240);
        let max_w = match edge {
            DockEdge::Bottom => avail_w,
            DockEdge::Left => {
                (screen.right - dock_rect.right - dock_gap - margin).clamp(240, avail_w)
            }
            DockEdge::Right => {
                (dock_rect.left - dock_gap - screen.left - margin).clamp(240, avail_w)
            }
        };
        let top_limit = screen.top + top_inset + margin;
        let max_h = match edge {
            DockEdge::Bottom => (dock_rect.top - dock_gap - top_limit).max(240),
            DockEdge::Left | DockEdge::Right => (screen.bottom - margin - top_limit).max(240),
        };
        let ratio_cap = (((screen.bottom - screen.top - top_inset - 2 * margin).max(240) as f32)
            * cfg.panel_max_height_ratio.clamp(0.5, 0.92))
        .round() as i32;

        let width = (px(scaled_w) as i32).min(max_w);
        let height = (px(target_h) as i32).min(max_h).min(ratio_cap.max(240));
        let left = match edge {
            DockEdge::Bottom => (screen.left + (screen.right - screen.left - width) / 2).clamp(
                screen.left + margin,
                (screen.right - margin - width).max(screen.left),
            ),
            DockEdge::Left => {
                (dock_rect.right + dock_gap).min((screen.right - margin - width).max(screen.left))
            }
            DockEdge::Right => (dock_rect.left - dock_gap - width).max(screen.left + margin),
        };
        let top = match edge {
            DockEdge::Bottom => (dock_rect.top - dock_gap - height).max(top_limit),
            DockEdge::Left | DockEdge::Right => {
                let mid = (dock_rect.top + dock_rect.bottom - height) / 2;
                mid.clamp(top_limit, (screen.bottom - margin - height).max(top_limit))
            }
        };

        let w = width as f32;
        let h = height as f32;
        let pad = px(20.0);
        let mut y = pad;
        let mut hits = Vec::new();

        let search_box = cfg.show_search.then(|| {
            let bh = px(38.0);
            let rect = rect_f(pad, y, w - 2.0 * pad, bh);
            if searching {
                let clear_s = px(26.0);
                hits.push(HitZone {
                    rect: rect_f(
                        w - pad - px(8.0) - clear_s,
                        y + (bh - clear_s) / 2.0,
                        clear_s,
                        clear_s,
                    ),
                    action: StartAction::ClearSearch,
                    zone: ScrollZone::Fixed,
                });
            }
            hits.push(HitZone {
                rect,
                action: StartAction::FocusSearch,
                zone: ScrollZone::Fixed,
            });
            y += bh + px(14.0);
            rect
        });

        let show_pinned_now = cfg.show_pinned && !searching && !pinned.is_empty();
        let pinned_top = y;
        let mut pinned_tiles = Vec::new();
        let mut pinned_scroll_max = 0.0;
        let pinned_viewport = if show_pinned_now {
            y += px(24.0); // Pinned heading
            let count = if cfg.pinned_max == 0 {
                pinned.len()
            } else {
                pinned.len().min(cfg.pinned_max as usize)
            };
            let inner_w = w - 2.0 * pad;
            let tile_w = inner_w / columns as f32;
            let tile_h = px(74.0);
            let total_rows = count.div_ceil(columns).max(1);
            let shown_rows = if cfg.pinned_scroll { 1 } else { total_rows };
            let vp_h = shown_rows as f32 * tile_h;
            let vp = rect_f(pad, y, inner_w, vp_h);
            pinned_scroll_max = (total_rows as f32 * tile_h - vp_h).max(0.0);
            for (i, app) in pinned.iter().take(count).enumerate() {
                let col = i % columns;
                let row = i / columns;
                let r = rect_f(col as f32 * tile_w, row as f32 * tile_h, tile_w, tile_h);
                hits.push(HitZone {
                    rect: r,
                    action: StartAction::Launch(app.id.clone()),
                    zone: ScrollZone::Pinned,
                });
                pinned_tiles.push((app.clone(), r));
            }
            y += vp_h + px(12.0);
            Some(vp)
        } else {
            None
        };

        let section_top = y;
        let header_h = px(28.0);
        // Layout mode toggle buttons on right of "All apps" header
        if !searching {
            let pill_w = px(78.0);
            let pill_h = px(24.0);
            let cat_x = w - pad - pill_w;
            let grid_x = cat_x - px(6.0) - pill_w;
            let py = y + (header_h - pill_h) / 2.0;
            hits.push(HitZone {
                rect: rect_f(grid_x, py, pill_w, pill_h),
                action: StartAction::SwitchLayout(ConfigLayout::Grid),
                zone: ScrollZone::Fixed,
            });
            hits.push(HitZone {
                rect: rect_f(cat_x, py, pill_w, pill_h),
                action: StartAction::SwitchLayout(ConfigLayout::Categories),
                zone: ScrollZone::Fixed,
            });
        }
        y += header_h + px(8.0);

        let footer_h = if cfg.show_footer { px(52.0) } else { px(12.0) };
        let footer = cfg.show_footer.then(|| {
            let fy = h - footer_h;
            let btn_side = px(32.0);
            let by = fy + (footer_h - btn_side) / 2.0;
            let power_x = w - pad - btn_side;
            let settings_x = power_x - px(8.0) - btn_side;
            hits.push(HitZone {
                rect: rect_f(settings_x, by, btn_side, btn_side),
                action: StartAction::OpenSettings,
                zone: ScrollZone::Fixed,
            });
            hits.push(HitZone {
                rect: rect_f(power_x, by, btn_side, btn_side),
                action: StartAction::TogglePowerMenu,
                zone: ScrollZone::Fixed,
            });
            rect_f(0.0, fy, w, footer_h)
        });

        let vp_top = y;
        let vp_h = (h - footer_h - vp_top - px(6.0)).max(px(80.0));
        let viewport = rect_f(pad, vp_top, w - 2.0 * pad, vp_h);
        let inner_w = (viewport.right - viewport.left) as f32;

        let mut grid_tiles = Vec::new();
        let mut categories = Vec::new();

        let content_h: f32 = if cfg.layout == ConfigLayout::Grid || searching {
            let tile_w = inner_w / columns as f32;
            let tile_h = px(82.0);
            let row_gap = px(4.0);
            for (idx, app) in filtered.iter().enumerate() {
                let col = idx % columns;
                let row = idx / columns;
                let tr = rect_f(
                    col as f32 * tile_w,
                    row as f32 * (tile_h + row_gap),
                    tile_w,
                    tile_h,
                );
                hits.push(HitZone {
                    rect: tr,
                    action: StartAction::Launch(app.id.clone()),
                    zone: ScrollZone::AllApps,
                });
                grid_tiles.push(((*app).clone(), tr));
            }
            let rows = filtered.len().div_ceil(columns).max(1);
            rows as f32 * (tile_h + row_gap)
        } else {
            // Categories 2-column masonry grouped cards: custom categories first, then built-in.
            let t = strings::text();
            let card_gap = px(12.0);
            let card_w = (inner_w - card_gap) / 2.0;
            let tile_cols = if cfg.size == StartMenuSize::Large {
                4usize
            } else {
                3usize
            };
            let tile_pad = px(10.0);
            let header_off = px(34.0);
            let tile_w = (card_w - 2.0 * tile_pad) / tile_cols as f32;
            let tile_h = px(58.0);
            let groups = resolve_category_groups(filtered, cfg, searching, t);
            let mut col_y = [0.0f32; 2];
            for (key, title, group) in groups {
                let col = usize::from(col_y[1] < col_y[0]);
                let visible_cap = if cfg.category_show_all {
                    group.len()
                } else {
                    cfg.category_limit.max(1).min(group.len())
                };
                let rows = visible_cap.div_ceil(tile_cols).max(1);
                let card_h = header_off + rows as f32 * tile_h + px(12.0);
                let cx = col as f32 * (card_w + card_gap);
                let cy = col_y[col];
                col_y[col] = cy + card_h + card_gap;
                let card_rect = rect_f(cx, cy, card_w, card_h);
                let header_rect = rect_f(cx, cy, card_w, header_off);
                hits.push(HitZone {
                    rect: header_rect,
                    action: StartAction::OpenCategory(key.clone()),
                    zone: ScrollZone::AllApps,
                });
                let mut tiles = Vec::with_capacity(visible_cap);
                for (ti, app) in group.iter().take(visible_cap).enumerate() {
                    let tc = ti % tile_cols;
                    let tr_i = ti / tile_cols;
                    let tr = rect_f(
                        cx + tile_pad + tc as f32 * tile_w,
                        cy + header_off + tr_i as f32 * tile_h,
                        tile_w,
                        tile_h,
                    );
                    hits.push(HitZone {
                        rect: tr,
                        action: StartAction::Launch(app.id.clone()),
                        zone: ScrollZone::AllApps,
                    });
                    tiles.push((app.clone(), tr));
                }
                categories.push(CategoryBlock {
                    key,
                    title,
                    count: group.len(),
                    header_rect,
                    card_rect,
                    tiles,
                });
            }
            col_y[0].max(col_y[1])
        };

        let scroll_max = (content_h - vp_h).max(0.0);

        let power_menu = if cfg.show_footer && power_menu_open {
            let pm_w = px(162.0);
            let row_h = px(32.0);
            let pm_pad = px(6.0);
            let pm_h = 4.0 * row_h + 2.0 * pm_pad;
            let pm_x = w - pad - pm_w;
            let pm_y = h - footer_h - pm_h - px(6.0);
            let actions = [
                PowerAction::Lock,
                PowerAction::Sleep,
                PowerAction::Restart,
                PowerAction::Shutdown,
            ];
            for (idx, act) in actions.into_iter().enumerate() {
                hits.push(HitZone {
                    rect: rect_f(
                        pm_x + pm_pad,
                        pm_y + pm_pad + idx as f32 * row_h,
                        pm_w - 2.0 * pm_pad,
                        row_h,
                    ),
                    action: StartAction::ExecutePower(act),
                    zone: ScrollZone::Fixed,
                });
            }
            Some(rect_f(pm_x, pm_y, pm_w, pm_h))
        } else {
            None
        };

        Self {
            bounds: RECT {
                left,
                top,
                right: left + width,
                bottom: top + height,
            },
            width: w,
            height: h,
            search_box,
            pinned_viewport,
            pinned_tiles,
            pinned_top,
            pinned_scroll_max,
            section_top,
            viewport,
            grid_tiles,
            categories,
            scroll_max,
            footer,
            power_menu,
            columns,
            hits,
        }
    }

    /// Hit-tests `point` in popup window coordinates with scroll awareness.
    #[cfg(test)]
    #[must_use]
    pub fn hit(&self, point: POINT, scroll_offset: f32) -> Option<StartAction> {
        self.hit_at(point, scroll_offset, 0.0)
    }

    /// Hit-tests `point` accounting for both All Apps and Pinned vertical scroll offsets.
    #[must_use]
    pub fn hit_at(
        &self,
        point: POINT,
        scroll_offset: f32,
        pinned_scroll_offset: f32,
    ) -> Option<StartAction> {
        // Power menu overlay sits above all lower hits when open.
        if let Some(pm) = self.power_menu
            && contains(pm, point)
        {
            return self
                .hits
                .iter()
                .find(|z| {
                    matches!(z.action, StartAction::ExecutePower(_)) && contains(z.rect, point)
                })
                .map(|z| z.action.clone());
        }
        for zone in &self.hits {
            if matches!(zone.action, StartAction::ExecutePower(_)) {
                continue;
            }
            match zone.zone {
                ScrollZone::AllApps => {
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
                }
                ScrollZone::Pinned => {
                    let Some(pvp) = self.pinned_viewport else {
                        continue;
                    };
                    if !contains(pvp, point) {
                        continue;
                    }
                    let shifted = RECT {
                        left: pvp.left + zone.rect.left,
                        top: pvp.top + zone.rect.top - pinned_scroll_offset.round() as i32,
                        right: pvp.left + zone.rect.right,
                        bottom: pvp.top + zone.rect.bottom - pinned_scroll_offset.round() as i32,
                    };
                    if contains(shifted, point) {
                        return Some(zone.action.clone());
                    }
                }
                ScrollZone::Fixed => {
                    if contains(zone.rect, point) {
                        return Some(zone.action.clone());
                    }
                }
            }
        }
        None
    }
}

/// Interactive DirectComposition glass Start Launcher window.
pub struct StartMenu {
    hwnd: HWND,
    target: DesktopWindowTarget,
    pub screen: RECT,
    pub dock_rect: RECT,
    pub edge: DockEdge,
    pub top_inset: i32,
    pub scale: f32,
    pub look: Look,
    pub cfg: StartMenuConfig,
    pinned_ids: Vec<String>,
    pinned_names: HashMap<String, String>,
    user_name: String,
    catalog: Vec<AppEntry>,
    icons: HashMap<String, Arc<IconImage>>,
    usage_scores: HashMap<String, (u64, u64)>,
    pinned_boost: HashSet<String>,
    loading_icons: HashSet<String>,
    query: String,
    search_focused: bool,
    scroll_offset: f32,
    scroll_visual: Option<ContainerVisual>,
    pinned_scroll_offset: f32,
    pinned_scroll_visual: Option<ContainerVisual>,
    pinned_hover_bg: Option<(SpriteVisual, RECT)>,
    scroll_hover_bg: Option<(SpriteVisual, RECT)>,
    hovered_tile: Option<(bool, RECT)>,
    power_menu_open: bool,
    selected_index: Option<usize>,
    pressed: Option<StartAction>,
    layout: StartLayout,
    pub category_widget: Option<CategoryWidget>,
}

impl StartMenu {
    #[expect(
        clippy::too_many_arguments,
        reason = "Opening requires monitor geometry, look, config, and cached app catalog"
    )]
    pub fn open(
        gfx: &Gfx,
        screen: RECT,
        dock_rect: RECT,
        edge: DockEdge,
        top_inset: i32,
        scale: f32,
        look: Look,
        cfg: StartMenuConfig,
        pinned_ids: Vec<String>,
        pinned_names: HashMap<String, String>,
        catalog: Vec<AppEntry>,
        icons: HashMap<String, Arc<IconImage>>,
        usage_scores: HashMap<String, (u64, u64)>,
        pinned_boost: HashSet<String>,
    ) -> Result<Self> {
        let user_name = current_user_name();
        let needs_catalog = catalog.is_empty();
        let pinned_entries = resolve_pinned(&pinned_ids, &catalog, &pinned_names);
        let filtered = filter_and_rank_apps(
            &catalog,
            "",
            &usage_scores,
            &pinned_boost,
            cfg.prioritize_frequent,
        );
        let layout = StartLayout::compute(
            screen,
            dock_rect,
            edge,
            top_inset,
            scale,
            &cfg,
            &pinned_entries,
            &filtered,
            false,
            false,
        );
        let hwnd = create_window(layout.bounds)?;
        // SAFETY: `self` owns the window handle and releases target cleanly in Drop.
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
        ACTIVE_START_HWND.store(hwnd.0 as isize, Ordering::Release);
        let search_focused = cfg.show_search;
        let mut menu = Self {
            hwnd,
            target,
            screen,
            dock_rect,
            edge,
            top_inset,
            scale,
            look,
            cfg,
            pinned_ids,
            pinned_names,
            user_name,
            catalog,
            icons,
            usage_scores,
            pinned_boost,
            loading_icons: HashSet::new(),
            query: String::new(),
            search_focused,
            scroll_offset: 0.0,
            scroll_visual: None,
            pinned_scroll_offset: 0.0,
            pinned_scroll_visual: None,
            pinned_hover_bg: None,
            scroll_hover_bg: None,
            hovered_tile: None,
            power_menu_open: false,
            selected_index: None,
            pressed: None,
            layout,
            category_widget: None,
        };
        menu.rebuild(gfx)?;
        menu.show();
        if needs_catalog {
            spawn_apps_loader(hwnd);
        } else {
            menu.queue_missing_icons();
        }
        Ok(menu)
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn focus_from_widget(&self) {
        self.show();
    }

    fn show(&self) {
        muelle_shell::launcher::allow_foreground();
        // SAFETY: Activates Start window so typing filters immediately while keeping Dock clickable.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
            let _ = SetFocus(Some(self.hwnd));
        }
        crate::cursor::refresh(self.hwnd);
        self.animate_open();
    }

    fn animate_open(&self) {
        if !animations_enabled() {
            return;
        }
        let Ok(root) = self.target.Root() else {
            return;
        };
        let Ok(c) = root.Compositor() else {
            return;
        };
        let (dx, dy) = match self.edge {
            DockEdge::Bottom => (0.0, 14.0 * self.scale),
            DockEdge::Left => (-14.0 * self.scale, 0.0),
            DockEdge::Right => (14.0 * self.scale, 0.0),
        };
        let _ = root.SetOffset(Vector3 {
            X: dx,
            Y: dy,
            Z: 0.0,
        });
        let _ = root.SetOpacity(0.0);
        if let (Ok(ease), Ok(ax), Ok(ay), Ok(ao)) = (
            c.CreateCubicBezierEasingFunction(Vector2::new(0.16, 1.0), Vector2::new(0.3, 1.0)),
            c.CreateScalarKeyFrameAnimation(),
            c.CreateScalarKeyFrameAnimation(),
            c.CreateScalarKeyFrameAnimation(),
        ) {
            let dur = TimeSpan {
                Duration: 165 * 10_000,
            };
            let _ = ao.SetDuration(dur);
            let _ = ao.InsertKeyFrame(0.0, 0.0);
            let _ = ao.InsertKeyFrameWithEasingFunction(1.0, 1.0, &ease);
            let _ = root.StartAnimation(h!("Opacity"), &ao);
            if dx.abs() > 0.1 {
                let _ = ax.SetDuration(dur);
                let _ = ax.InsertKeyFrame(0.0, dx);
                let _ = ax.InsertKeyFrameWithEasingFunction(1.0, 0.0, &ease);
                let _ = root.StartAnimation(h!("Offset.X"), &ax);
            }
            if dy.abs() > 0.1 {
                let _ = ay.SetDuration(dur);
                let _ = ay.InsertKeyFrame(0.0, dy);
                let _ = ay.InsertKeyFrameWithEasingFunction(1.0, 0.0, &ease);
                let _ = root.StartAnimation(h!("Offset.Y"), &ay);
            }
        }
    }

    pub fn focus_search(&mut self, gfx: &Gfx) -> Result<()> {
        self.search_focused = true;
        self.show();
        self.rebuild(gfx)
    }

    pub fn set_pinned_ids(
        &mut self,
        gfx: &Gfx,
        pinned_ids: Vec<String>,
        pinned_names: HashMap<String, String>,
    ) -> Result<()> {
        self.pinned_ids = pinned_ids;
        self.pinned_names = pinned_names;
        self.queue_missing_icons();
        self.rebuild(gfx)
    }

    pub fn set_usage(
        &mut self,
        gfx: &Gfx,
        usage_scores: HashMap<String, (u64, u64)>,
        pinned_boost: HashSet<String>,
    ) -> Result<()> {
        self.usage_scores = usage_scores.clone();
        self.pinned_boost = pinned_boost.clone();
        let prioritize = self.cfg.prioritize_frequent;
        if let Some(widget) = &mut self.category_widget {
            widget.set_usage(gfx, usage_scores, pinned_boost, prioritize)?;
        }
        self.rebuild(gfx)
    }

    pub fn app_entry_at(&self, point: POINT) -> Option<(AppEntry, POINT)> {
        let Some(StartAction::Launch(id)) =
            self.layout
                .hit_at(point, self.scroll_offset, self.pinned_scroll_offset)
        else {
            return None;
        };
        let entry = self
            .catalog
            .iter()
            .find(|app| app.id.eq_ignore_ascii_case(&id))
            .cloned()
            .unwrap_or_else(|| {
                let name = self
                    .pinned_names
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(&id))
                    .map(|(_, v)| v.clone())
                    .unwrap_or_else(|| display_name(&id));
                AppEntry {
                    id: id.clone(),
                    name,
                    category: apps::categorize_app(&id, ""),
                }
            });
        let mut screen = point;
        // SAFETY: Translates popup client coordinates to screen coordinates for menu anchoring.
        unsafe {
            let _ = ClientToScreen(self.hwnd, &mut screen);
        }
        Some((entry, screen))
    }

    pub fn refresh_backdrops(&self, gfx: &Gfx) -> Result<()> {
        gfx.refresh_backdrops(&self.target.Root()?.cast()?)?;
        if let Some(widget) = &self.category_widget {
            widget.refresh_backdrops(gfx)?;
        }
        Ok(())
    }

    pub fn set_catalog(&mut self, gfx: &Gfx, apps: Vec<AppEntry>) -> Result<()> {
        self.catalog = apps;
        self.rebuild(gfx)?;
        self.queue_missing_icons();
        Ok(())
    }

    pub fn merge_icons(&mut self, gfx: &Gfx, loaded: Vec<(String, Arc<IconImage>)>) -> Result<()> {
        if loaded.is_empty() {
            return Ok(());
        }
        for (id, icon) in &loaded {
            self.loading_icons.remove(id);
            self.icons.insert(id.clone(), icon.clone());
        }
        self.rebuild(gfx)?;
        if let Some(widget) = &mut self.category_widget {
            widget.merge_icons(gfx, &loaded)?;
        }
        Ok(())
    }

    pub fn open_category(&mut self, gfx: &Gfx, key: CategoryKey) -> Result<()> {
        if self.category_widget.as_ref().is_some_and(|w| w.key == key) {
            self.category_widget = None;
            self.focus_from_widget();
            return Ok(());
        }
        let refs = filter_and_rank_apps(
            &self.catalog,
            "",
            &self.usage_scores,
            &self.pinned_boost,
            self.cfg.prioritize_frequent,
        );
        let groups = resolve_category_groups(&refs, &self.cfg, false, strings::text());
        let Some((_, title, apps)) = groups.into_iter().find(|(k, _, _)| k == &key) else {
            return Ok(());
        };
        self.category_widget = None;
        let widget = CategoryWidget::open_with_style(
            gfx,
            key,
            title,
            apps,
            self.screen,
            self.dock_rect,
            self.layout.bounds,
            self.edge,
            self.top_inset,
            self.scale,
            self.look,
            self.icons.clone(),
            self.usage_scores.clone(),
            self.pinned_boost.clone(),
            self.cfg.prioritize_frequent,
            self.cfg.category_widget_width_px,
            self.cfg.category_widget_columns,
            self.cfg.corner_radius_px,
        )?;
        self.category_widget = Some(widget);
        Ok(())
    }

    pub fn rebuild(&mut self, gfx: &Gfx) -> Result<()> {
        let searching = !self.query.trim().is_empty();
        let pinned_entries = resolve_pinned(&self.pinned_ids, &self.catalog, &self.pinned_names);
        let filtered = filter_and_rank_apps(
            &self.catalog,
            &self.query,
            &self.usage_scores,
            &self.pinned_boost,
            self.cfg.prioritize_frequent,
        );
        let next = StartLayout::compute(
            self.screen,
            self.dock_rect,
            self.edge,
            self.top_inset,
            self.scale,
            &self.cfg,
            &pinned_entries,
            &filtered,
            searching,
            self.power_menu_open,
        );
        self.scroll_offset = self.scroll_offset.clamp(0.0, next.scroll_max);
        self.pinned_scroll_offset = self.pinned_scroll_offset.clamp(0.0, next.pinned_scroll_max);
        if self.layout.bounds != next.bounds {
            let b = next.bounds;
            // SAFETY: Reposition owned Start window without changing activation.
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
        self.hovered_tile = None;
        let built = self.build_visuals(gfx, &filtered, searching)?;
        self.scroll_visual = Some(built.scroll);
        self.pinned_scroll_visual = built.pinned_scroll;
        self.scroll_hover_bg = built.scroll_hover_bg;
        self.pinned_hover_bg = built.pinned_hover_bg;
        self.target.SetRoot(&built.root)?;
        self.register_cursors();
        if self.category_widget.is_some() {
            let refs: Vec<&AppEntry> = self.catalog.iter().collect();
            let groups = resolve_category_groups(&refs, &self.cfg, false, strings::text());
            if let Some(widget) = &mut self.category_widget {
                widget.look = self.look;
                if let Some((_, title, apps)) =
                    groups.into_iter().find(|(k, _, _)| k == &widget.key)
                {
                    widget.update_apps(gfx, title, apps)?;
                } else {
                    widget.rebuild(gfx)?;
                }
            }
        }
        Ok(())
    }

    pub fn scroll(&mut self, delta: i16) -> Result<()> {
        if delta == 0 {
            return Ok(());
        }
        let over_pinned = if let Some(pvp) = self.layout.pinned_viewport
            && self.layout.pinned_scroll_max > 0.0
        {
            let mut pt = POINT::default();
            // SAFETY: Read-only pointer query and client coordinate transform.
            let ok = unsafe {
                GetCursorPos(&mut pt).is_ok()
                    && windows::Win32::Graphics::Gdi::ScreenToClient(self.hwnd, &mut pt).as_bool()
            };
            ok && contains(pvp, pt)
        } else {
            false
        };
        let step = -f32::from(delta) / 120.0 * WHEEL_STEP * self.scale;
        if over_pinned {
            let next = (self.pinned_scroll_offset + step).clamp(0.0, self.layout.pinned_scroll_max);
            if (next - self.pinned_scroll_offset).abs() < 0.5 {
                return Ok(());
            }
            self.pinned_scroll_offset = next;
            if let Some(visual) = &self.pinned_scroll_visual {
                visual.SetOffset(Vector3 {
                    X: 0.0,
                    Y: -self.pinned_scroll_offset.round(),
                    Z: 0.0,
                })?;
            }
            self.register_cursors();
            return Ok(());
        }
        if self.layout.scroll_max <= 0.0 {
            return Ok(());
        }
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

    pub fn hit_action(&self, point: POINT) -> Option<StartAction> {
        self.layout
            .hit_at(point, self.scroll_offset, self.pinned_scroll_offset)
    }

    pub fn clear_pressed(&mut self) {
        self.pressed = None;
    }

    pub fn handle_press(&mut self, point: POINT) {
        self.pressed = self
            .layout
            .hit_at(point, self.scroll_offset, self.pinned_scroll_offset);
    }

    pub fn handle_release(&mut self, point: POINT) -> Option<StartAction> {
        let pressed = self.pressed.take()?;
        (self
            .layout
            .hit_at(point, self.scroll_offset, self.pinned_scroll_offset)
            .as_ref()
            == Some(&pressed))
        .then_some(pressed)
    }

    fn register_cursors(&self) {
        let mut zones = Vec::new();
        for z in &self.layout.hits {
            match z.zone {
                ScrollZone::Fixed => {
                    if let Some(pm) = self.layout.power_menu
                        && contains(
                            pm,
                            POINT {
                                x: (z.rect.left + z.rect.right) / 2,
                                y: (z.rect.top + z.rect.bottom) / 2,
                            },
                        )
                        && !matches!(z.action, StartAction::ExecutePower(_))
                    {
                        continue;
                    }
                    let cursor = match z.action {
                        StartAction::FocusSearch => HoverCursor::IBeam,
                        _ => HoverCursor::Hand,
                    };
                    zones.push((z.rect, cursor));
                }
                ScrollZone::Pinned => {
                    let Some(pvp) = self.layout.pinned_viewport else {
                        continue;
                    };
                    let shifted = RECT {
                        left: pvp.left + z.rect.left,
                        top: pvp.top + z.rect.top - self.pinned_scroll_offset.round() as i32,
                        right: pvp.left + z.rect.right,
                        bottom: pvp.top + z.rect.bottom - self.pinned_scroll_offset.round() as i32,
                    };
                    if let Some(c) = clip_to(shifted, pvp) {
                        zones.push((c, HoverCursor::Hand));
                    }
                }
                ScrollZone::AllApps => {
                    let shifted = RECT {
                        left: self.layout.viewport.left + z.rect.left,
                        top: self.layout.viewport.top + z.rect.top
                            - self.scroll_offset.round() as i32,
                        right: self.layout.viewport.left + z.rect.right,
                        bottom: self.layout.viewport.top + z.rect.bottom
                            - self.scroll_offset.round() as i32,
                    };
                    if let Some(c) = clip_to(shifted, self.layout.viewport) {
                        zones.push((c, HoverCursor::Hand));
                    }
                }
            }
        }
        set_zones(self.hwnd, zones);
    }

    pub fn push_char(&mut self, gfx: &Gfx, ch: char) -> Result<()> {
        if !self.cfg.show_search || ch.is_control() {
            return Ok(());
        }
        if self.query.chars().count() >= 48 {
            return Ok(());
        }
        self.search_focused = true;
        self.query.push(ch);
        self.scroll_offset = 0.0;
        self.selected_index = (!self.query.is_empty()).then_some(0);
        self.rebuild(gfx)
    }

    pub fn backspace(&mut self, gfx: &Gfx) -> Result<()> {
        if !self.cfg.show_search || self.query.pop().is_none() {
            return Ok(());
        }
        self.scroll_offset = 0.0;
        self.selected_index = (!self.query.is_empty()).then_some(0);
        self.rebuild(gfx)
    }

    pub fn clear_search(&mut self, gfx: &Gfx) -> Result<()> {
        self.search_focused = true;
        if self.query.is_empty() {
            self.show();
            return self.rebuild(gfx);
        }
        self.query.clear();
        self.scroll_offset = 0.0;
        self.selected_index = None;
        self.rebuild(gfx)
    }

    pub fn set_layout_mode(&mut self, gfx: &Gfx, mode: ConfigLayout) -> Result<()> {
        if self.cfg.layout == mode {
            return Ok(());
        }
        self.cfg.layout = mode;
        self.scroll_offset = 0.0;
        self.selected_index = None;
        self.rebuild(gfx)
    }

    pub fn toggle_power_menu(&mut self, gfx: &Gfx) -> Result<()> {
        self.power_menu_open = !self.power_menu_open;
        self.rebuild(gfx)
    }

    pub fn has_power_menu_open(&self) -> bool {
        self.power_menu_open
    }

    pub fn close_power_menu(&mut self, gfx: &Gfx) -> Result<()> {
        if self.power_menu_open {
            self.power_menu_open = false;
            self.rebuild(gfx)?;
        }
        Ok(())
    }

    pub fn handle_hover(&mut self, point: POINT) -> Result<()> {
        if self.layout.power_menu.is_some_and(|pm| contains(pm, point)) {
            return self.update_tile_hover(None);
        }
        if let Some(pvp) = self.layout.pinned_viewport
            && contains(pvp, point)
        {
            let local = POINT {
                x: point.x - pvp.left,
                y: point.y - pvp.top + self.pinned_scroll_offset.round() as i32,
            };
            let hit = self
                .layout
                .pinned_tiles
                .iter()
                .find(|(_, r)| contains(*r, local))
                .map(|(_, r)| (true, *r));
            return self.update_tile_hover(hit);
        }
        let vp = self.layout.viewport;
        if contains(vp, point) {
            let local = POINT {
                x: point.x - vp.left,
                y: point.y - vp.top + self.scroll_offset.round() as i32,
            };
            let grid_hit = self
                .layout
                .grid_tiles
                .iter()
                .find(|(_, r)| contains(*r, local))
                .map(|(_, r)| (false, *r));
            let cat_hit = grid_hit.or_else(|| {
                self.layout
                    .categories
                    .iter()
                    .flat_map(|c| c.tiles.iter())
                    .find(|(_, r)| contains(*r, local))
                    .map(|(_, r)| (false, *r))
            });
            return self.update_tile_hover(cat_hit);
        }
        self.update_tile_hover(None)
    }

    fn update_tile_hover(&mut self, next: Option<(bool, RECT)>) -> Result<()> {
        if self.hovered_tile == next {
            return Ok(());
        }
        let prev = self.hovered_tile;
        self.hovered_tile = next;
        let animate = animations_enabled();
        let glide = |pair: &Option<(SpriteVisual, RECT)>,
                     target: Option<RECT>,
                     was_active: bool| {
            let Some((vis, base_rect)) = pair else {
                return;
            };
            let Ok(c) = vis.Compositor() else {
                return;
            };
            match target {
                Some(rect) => {
                    let bw = ((base_rect.right - base_rect.left) as f32).max(1.0);
                    let bh = ((base_rect.bottom - base_rect.top) as f32).max(1.0);
                    let sx = ((rect.right - rect.left) as f32 / bw).max(0.1);
                    let sy = ((rect.bottom - rect.top) as f32 / bh).max(0.1);
                    if animate
                        && let (Ok(ease), Ok(ax), Ok(ay), Ok(ao)) = (
                            c.CreateCubicBezierEasingFunction(
                                Vector2::new(0.16, 1.0),
                                Vector2::new(0.3, 1.0),
                            ),
                            c.CreateScalarKeyFrameAnimation(),
                            c.CreateScalarKeyFrameAnimation(),
                            c.CreateScalarKeyFrameAnimation(),
                        )
                    {
                        let dur = TimeSpan {
                            Duration: 115 * 10_000,
                        };
                        let _ = vis.SetScale(Vector3 {
                            X: sx,
                            Y: sy,
                            Z: 1.0,
                        });
                        if was_active {
                            let _ = ax.SetDuration(dur);
                            let _ = ax.InsertExpressionKeyFrame(0.0, h!("this.StartingValue"));
                            let _ =
                                ax.InsertKeyFrameWithEasingFunction(1.0, rect.left as f32, &ease);
                            let _ = ay.SetDuration(dur);
                            let _ = ay.InsertExpressionKeyFrame(0.0, h!("this.StartingValue"));
                            let _ =
                                ay.InsertKeyFrameWithEasingFunction(1.0, rect.top as f32, &ease);
                            let _ = vis.StartAnimation(h!("Offset.X"), &ax);
                            let _ = vis.StartAnimation(h!("Offset.Y"), &ay);
                        } else {
                            let _ = vis.SetOffset(Vector3 {
                                X: rect.left as f32,
                                Y: rect.top as f32,
                                Z: 0.0,
                            });
                        }
                        let _ = ao.SetDuration(dur);
                        let _ = ao.InsertExpressionKeyFrame(0.0, h!("this.StartingValue"));
                        let _ = ao.InsertKeyFrameWithEasingFunction(1.0, 1.0, &ease);
                        let _ = vis.StartAnimation(h!("Opacity"), &ao);
                    } else {
                        let _ = vis.SetScale(Vector3 {
                            X: sx,
                            Y: sy,
                            Z: 1.0,
                        });
                        let _ = vis.SetOffset(Vector3 {
                            X: rect.left as f32,
                            Y: rect.top as f32,
                            Z: 0.0,
                        });
                        let _ = vis.SetOpacity(1.0);
                    }
                }
                None => {
                    if animate
                        && let (Ok(ease), Ok(ao)) = (
                            c.CreateCubicBezierEasingFunction(
                                Vector2::new(0.16, 1.0),
                                Vector2::new(0.3, 1.0),
                            ),
                            c.CreateScalarKeyFrameAnimation(),
                        )
                    {
                        let dur = TimeSpan {
                            Duration: 140 * 10_000,
                        };
                        let _ = ao.SetDuration(dur);
                        let _ = ao.InsertExpressionKeyFrame(0.0, h!("this.StartingValue"));
                        let _ = ao.InsertKeyFrameWithEasingFunction(1.0, 0.0, &ease);
                        let _ = vis.StartAnimation(h!("Opacity"), &ao);
                    } else {
                        let _ = vis.SetOpacity(0.0);
                    }
                }
            }
        };
        let pinned_target = next.and_then(|(is_pinned, r)| is_pinned.then_some(r));
        let scroll_target = next.and_then(|(is_pinned, r)| (!is_pinned).then_some(r));
        let was_pinned = prev.is_some_and(|(is_pinned, _)| is_pinned);
        let was_scroll = prev.is_some_and(|(is_pinned, _)| !is_pinned);
        glide(&self.pinned_hover_bg, pinned_target, was_pinned);
        glide(&self.scroll_hover_bg, scroll_target, was_scroll);
        Ok(())
    }

    pub fn move_selection(&mut self, gfx: &Gfx, dx: i32, dy: i32) -> Result<()> {
        let count = if !self.layout.grid_tiles.is_empty() {
            self.layout.grid_tiles.len()
        } else {
            return Ok(());
        };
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
        self.layout
            .grid_tiles
            .get(idx)
            .map(|(app, _)| app.id.clone())
    }

    fn queue_missing_icons(&mut self) {
        let mut needed: Vec<String> = Vec::new();
        for id in &self.pinned_ids {
            if !self.icons.contains_key(id) && self.loading_icons.insert(id.clone()) {
                needed.push(id.clone());
            }
        }
        for app in &self.catalog {
            if !self.icons.contains_key(&app.id) && self.loading_icons.insert(app.id.clone()) {
                needed.push(app.id.clone());
            }
        }
        if !needed.is_empty() {
            spawn_icon_loader(
                self.hwnd,
                needed,
                (40.0 * self.scale).round().max(24.0) as u32,
            );
        }
    }

    fn build_visuals(
        &self,
        gfx: &Gfx,
        filtered: &[&AppEntry],
        searching: bool,
    ) -> Result<BuiltStartVisuals> {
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
        let accent_rgba = Color {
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
                A: 24,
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
        let pad = px(20.0);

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

        if let Some(sb) = self.layout.search_box {
            add_rounded_box(c, &layers, sb, px(19.0), subtle_fill)?;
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
            let text_str = if self.query.is_empty() {
                t.start_search_placeholder
            } else {
                self.query.as_str()
            };
            let tb = gfx.text_brush_fitted(text_str, self.scale, 13.0, false, ink, avail)?;
            add_sprite(
                c,
                &layers,
                &tb.brush,
                (
                    sb.left as f32 + px(40.0),
                    sb.top as f32 + (bh - tb.height) / 2.0,
                ),
                (tb.width, tb.height),
                if self.query.is_empty() { 0.56 } else { 0.96 },
            )?;
            if self.search_focused {
                let caret_x = if self.query.is_empty() {
                    sb.left as f32 + px(39.0)
                } else {
                    (sb.left as f32 + px(40.0) + tb.width + px(2.0)).min(sb.right as f32 - px(34.0))
                };
                let caret_h = px(16.0);
                let caret_rect = RECT {
                    left: caret_x.round() as i32,
                    top: (sb.top as f32 + (bh - caret_h) * 0.5).round() as i32,
                    right: (caret_x + px(2.0)).round() as i32,
                    bottom: (sb.top as f32 + (bh + caret_h) * 0.5).round() as i32,
                };
                add_rounded_box(c, &layers, caret_rect, px(1.0), accent_rgba)?;
            }
            if searching {
                let xg = gfx.glyph_brush(&[('\u{E711}', 0.65)], self.scale, ink)?;
                add_sprite(
                    c,
                    &layers,
                    &xg.brush,
                    (
                        sb.right as f32 - px(28.0),
                        sb.top as f32 + (bh - xg.height) / 2.0,
                    ),
                    (xg.width, xg.height),
                    0.70,
                )?;
            }
        }

        let mut pinned_scroll_visual = None;
        let mut pinned_hover_bg = None;
        if let Some(pvp) = self.layout.pinned_viewport
            && !self.layout.pinned_tiles.is_empty()
        {
            let ph = gfx.text_brush_sized(t.start_pinned, self.scale, 12.5, true, ink)?;
            add_sprite(
                c,
                &layers,
                &ph.brush,
                (pad, self.layout.pinned_top),
                (ph.width, ph.height),
                0.92,
            )?;
            let pw = (pvp.right - pvp.left) as f32;
            let pv_h = (pvp.bottom - pvp.top) as f32;
            let pvp_container = c.CreateContainerVisual()?;
            pvp_container.SetSize(Vector2 { X: pw, Y: pv_h })?;
            pvp_container.SetOffset(Vector3 {
                X: pvp.left as f32,
                Y: pvp.top as f32,
                Z: 0.0,
            })?;
            let pclip = c.CreateRectangleGeometry()?;
            pclip.SetSize(Vector2 { X: pw, Y: pv_h })?;
            pvp_container.SetClip(&c.CreateGeometricClipWithGeometry(&pclip)?)?;

            let p_scroll = c.CreateContainerVisual()?;
            p_scroll.SetOffset(Vector3 {
                X: 0.0,
                Y: -self.pinned_scroll_offset.round(),
                Z: 0.0,
            })?;
            let p_layers = p_scroll.Children()?;
            if let Some((_, first_rect)) = self.layout.pinned_tiles.first() {
                pinned_hover_bg = Some((
                    create_hover_pill(c, &p_layers, *first_rect, px(12.0), theme.light)?,
                    *first_rect,
                ));
            }
            for (app, rect) in &self.layout.pinned_tiles {
                self.draw_app_tile(
                    gfx,
                    c,
                    &p_layers,
                    app,
                    *rect,
                    false,
                    ink,
                    card_fill,
                    accent_rgba,
                )?;
            }
            pvp_container.Children()?.InsertAtTop(&p_scroll)?;
            layers.InsertAtTop(&pvp_container)?;
            pinned_scroll_visual = Some(p_scroll);

            if self.layout.pinned_scroll_max > 0.0 {
                let track_h = pv_h - px(8.0);
                let total_h = pv_h + self.layout.pinned_scroll_max;
                let thumb_h = (track_h * (pv_h / total_h)).max(px(16.0));
                let ratio = self.pinned_scroll_offset / self.layout.pinned_scroll_max;
                let thumb_y = pvp.top as f32 + px(4.0) + ratio * (track_h - thumb_h);
                add_rounded_box(
                    c,
                    &layers,
                    rect_f(pvp.right as f32 - px(3.0), thumb_y, px(3.0), thumb_h),
                    px(1.5),
                    subtle_fill,
                )?;
            }
        }

        let section_title = gfx.text_brush_sized(t.start_all, self.scale, 12.5, true, ink)?;
        add_sprite(
            c,
            &layers,
            &section_title.brush,
            (pad, self.layout.section_top + px(5.0)),
            (section_title.width, section_title.height),
            0.92,
        )?;
        if !searching {
            for zone in &self.layout.hits {
                let (label, active) = match zone.action {
                    StartAction::SwitchLayout(ConfigLayout::Grid) => {
                        (t.start_view_grid, self.cfg.layout == ConfigLayout::Grid)
                    }
                    StartAction::SwitchLayout(ConfigLayout::Categories) => (
                        t.start_view_categories,
                        self.cfg.layout == ConfigLayout::Categories,
                    ),
                    _ => continue,
                };
                let fill = if active { subtle_fill } else { card_fill };
                add_rounded_box(c, &layers, zone.rect, px(12.0), fill)?;
                let bw = (zone.rect.right - zone.rect.left) as f32;
                let bh = (zone.rect.bottom - zone.rect.top) as f32;
                let lb =
                    gfx.text_brush_fitted(label, self.scale, 11.0, active, ink, bw - px(10.0))?;
                add_sprite(
                    c,
                    &layers,
                    &lb.brush,
                    (
                        zone.rect.left as f32 + (bw - lb.width) / 2.0,
                        zone.rect.top as f32 + (bh - lb.height) / 2.0,
                    ),
                    (lb.width, lb.height),
                    if active { 0.96 } else { 0.65 },
                )?;
            }
        }

        // Scrollable catalog viewport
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
        let scroll_tile_sample = self.layout.grid_tiles.first().map(|(_, r)| *r).or_else(|| {
            self.layout
                .categories
                .iter()
                .find_map(|b| b.tiles.first().map(|(_, r)| *r))
        });
        let scroll_hover_bg = if let Some(sample_rect) = scroll_tile_sample {
            Some((
                create_hover_pill(c, &scroll_layers, sample_rect, px(12.0), theme.light)?,
                sample_rect,
            ))
        } else {
            None
        };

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
        } else if !self.layout.grid_tiles.is_empty() {
            for (idx, (app, rect)) in self.layout.grid_tiles.iter().enumerate() {
                let selected = self.selected_index == Some(idx);
                self.draw_app_tile(
                    gfx,
                    c,
                    &scroll_layers,
                    app,
                    *rect,
                    selected,
                    ink,
                    card_fill,
                    accent_rgba,
                )?;
            }
        } else {
            for block in &self.layout.categories {
                add_rounded_box(c, &scroll_layers, block.card_rect, px(16.0), card_fill)?;
                let hdr_pressed =
                    self.pressed.as_ref() == Some(&StartAction::OpenCategory(block.key.clone()));
                if hdr_pressed {
                    add_rounded_box(
                        c,
                        &scroll_layers,
                        block.header_rect,
                        px(12.0),
                        Color {
                            A: 56,
                            ..accent_rgba
                        },
                    )?;
                }
                let cw = (block.header_rect.right - block.header_rect.left) as f32;
                let extra = block.count.saturating_sub(block.tiles.len());
                let badge = if extra > 0 {
                    format!("+{extra}  ›")
                } else {
                    "›".to_owned()
                };
                let bb = gfx.text_brush_sized(&badge, self.scale, 11.5, true, ink)?;
                let bx = block.header_rect.right as f32 - px(14.0) - bb.width;
                add_sprite(
                    c,
                    &scroll_layers,
                    &bb.brush,
                    (bx, block.header_rect.top as f32 + px(10.0)),
                    (bb.width, bb.height),
                    0.68,
                )?;
                let lbl = format!("{} · {}", block.title, block.count);
                let lb = gfx.text_brush_fitted(
                    &lbl,
                    self.scale,
                    12.0,
                    true,
                    ink,
                    (cw - px(36.0) - bb.width).max(40.0),
                )?;
                add_sprite(
                    c,
                    &scroll_layers,
                    &lb.brush,
                    (
                        block.header_rect.left as f32 + px(14.0),
                        block.header_rect.top as f32 + px(10.0),
                    ),
                    (lb.width, lb.height),
                    0.92,
                )?;
                for (app, tr) in &block.tiles {
                    self.draw_app_tile(
                        gfx,
                        c,
                        &scroll_layers,
                        app,
                        *tr,
                        false,
                        ink,
                        card_fill,
                        accent_rgba,
                    )?;
                }
            }
        }

        vp_container.Children()?.InsertAtTop(&scroll_container)?;
        layers.InsertAtTop(&vp_container)?;

        if let Some(footer_rect) = self.layout.footer {
            let fy = footer_rect.top as f32;
            let fh = (footer_rect.bottom - footer_rect.top) as f32;
            let hairline = c.CreateSpriteVisual()?;
            hairline.SetSize(Vector2 {
                X: self.layout.width - 2.0 * pad,
                Y: 1.0,
            })?;
            hairline.SetOffset(Vector3 {
                X: pad,
                Y: fy,
                Z: 0.0,
            })?;
            hairline.SetBrush(&c.CreateColorBrushWithColor(card_fill)?)?;
            layers.InsertAtTop(&hairline)?;

            let avatar_s = px(28.0);
            let avatar_rect = rect_f(pad, fy + (fh - avatar_s) / 2.0, avatar_s, avatar_s);
            add_rounded_box(c, &layers, avatar_rect, avatar_s / 2.0, accent_rgba)?;
            let initial = self
                .user_name
                .chars()
                .next()
                .map(|ch| ch.to_uppercase().to_string())
                .unwrap_or_else(|| "U".to_owned());
            let avatar_ink = if is_dark_rgb(accent) {
                Ink::Light
            } else {
                Ink::Dark
            };
            let init_b = gfx.text_brush_sized(&initial, self.scale, 12.5, true, avatar_ink)?;
            add_sprite(
                c,
                &layers,
                &init_b.brush,
                (
                    avatar_rect.left as f32 + (avatar_s - init_b.width) / 2.0,
                    avatar_rect.top as f32 + (avatar_s - init_b.height) / 2.0,
                ),
                (init_b.width, init_b.height),
                0.98,
            )?;
            let name_b = gfx.text_brush_fitted(
                &self.user_name,
                self.scale,
                12.5,
                false,
                ink,
                (self.layout.width - 2.0 * pad - px(120.0)).max(60.0),
            )?;
            add_sprite(
                c,
                &layers,
                &name_b.brush,
                (pad + avatar_s + px(10.0), fy + (fh - name_b.height) / 2.0),
                (name_b.width, name_b.height),
                0.92,
            )?;

            for zone in &self.layout.hits {
                let glyph = match zone.action {
                    StartAction::OpenSettings => '\u{E713}',
                    StartAction::TogglePowerMenu => '\u{E7E8}',
                    _ => continue,
                };
                add_rounded_box(c, &layers, zone.rect, px(8.0), subtle_fill)?;
                let gb = gfx.glyph_brush(&[(glyph, 0.85)], self.scale, ink)?;
                let bw = (zone.rect.right - zone.rect.left) as f32;
                let bh = (zone.rect.bottom - zone.rect.top) as f32;
                add_sprite(
                    c,
                    &layers,
                    &gb.brush,
                    (
                        zone.rect.left as f32 + (bw - gb.width) / 2.0,
                        zone.rect.top as f32 + (bh - gb.height) / 2.0,
                    ),
                    (gb.width, gb.height),
                    0.92,
                )?;
            }
        }

        if let Some(pm_rect) = self.layout.power_menu {
            let pm_w = (pm_rect.right - pm_rect.left) as f32;
            let pm_h = (pm_rect.bottom - pm_rect.top) as f32;
            let pm_glass = theme.panel(gfx, Vector2 { X: pm_w, Y: pm_h }, px(14.0), self.scale)?;
            pm_glass.SetOffset(Vector3 {
                X: pm_rect.left as f32,
                Y: pm_rect.top as f32,
                Z: 0.0,
            })?;
            layers.InsertAtTop(&pm_glass)?;
            for zone in &self.layout.hits {
                let StartAction::ExecutePower(act) = zone.action else {
                    continue;
                };
                let (glyph, label) = match act {
                    PowerAction::Lock => ('\u{E72E}', t.start_power_lock),
                    PowerAction::Sleep => ('\u{E708}', t.start_power_sleep),
                    PowerAction::Restart => ('\u{E777}', t.start_power_restart),
                    PowerAction::Shutdown => ('\u{E7E8}', t.start_power_shutdown),
                };
                let bh = (zone.rect.bottom - zone.rect.top) as f32;
                let bw = (zone.rect.right - zone.rect.left) as f32;
                let gb = gfx.glyph_brush(&[(glyph, 0.82)], self.scale, ink)?;
                add_sprite(
                    c,
                    &layers,
                    &gb.brush,
                    (
                        zone.rect.left as f32 + px(10.0),
                        zone.rect.top as f32 + (bh - gb.height) / 2.0,
                    ),
                    (gb.width, gb.height),
                    0.90,
                )?;
                let lb = gfx.text_brush_fitted(
                    label,
                    self.scale,
                    12.0,
                    false,
                    ink,
                    (bw - px(38.0)).max(30.0),
                )?;
                add_sprite(
                    c,
                    &layers,
                    &lb.brush,
                    (
                        zone.rect.left as f32 + px(34.0),
                        zone.rect.top as f32 + (bh - lb.height) / 2.0,
                    ),
                    (lb.width, lb.height),
                    0.94,
                )?;
            }
        }

        Ok(BuiltStartVisuals {
            root,
            scroll: scroll_container,
            pinned_scroll: pinned_scroll_visual,
            scroll_hover_bg,
            pinned_hover_bg,
        })
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Tile painter delegates directly to shared entry renderer"
    )]
    fn draw_app_tile(
        &self,
        gfx: &Gfx,
        c: &Compositor,
        layers: &VisualCollection,
        app: &AppEntry,
        rect: RECT,
        selected: bool,
        ink: Ink,
        card_fill: Color,
        accent_rgba: Color,
    ) -> Result<()> {
        draw_app_tile_entry(
            gfx,
            c,
            layers,
            &self.icons,
            self.scale,
            app,
            rect,
            selected,
            ink,
            card_fill,
            accent_rgba,
        )
    }
}

impl Drop for StartMenu {
    fn drop(&mut self) {
        crate::cursor::clear(self.hwnd);
        self.category_widget = None;
        let raw = self.hwnd.0 as isize;
        let _ = ACTIVE_START_HWND.compare_exchange(raw, 0, Ordering::AcqRel, Ordering::Acquire);
        // SAFETY: Releases capture and destroys our own popup HWND in order.
        unsafe {
            if GetCapture() == self.hwnd {
                let _ = ReleaseCapture();
            }
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

struct BuiltStartVisuals {
    root: ContainerVisual,
    scroll: ContainerVisual,
    pinned_scroll: Option<ContainerVisual>,
    scroll_hover_bg: Option<(SpriteVisual, RECT)>,
    pinned_hover_bg: Option<(SpriteVisual, RECT)>,
}

fn resolve_category_groups(
    filtered: &[&AppEntry],
    cfg: &StartMenuConfig,
    searching: bool,
    t: &Strings,
) -> Vec<(CategoryKey, String, Vec<AppEntry>)> {
    let mut custom_assigned = HashSet::new();
    let mut groups = Vec::new();
    for custom in &cfg.custom_categories {
        let mut items = Vec::new();
        for app in filtered {
            if custom
                .apps
                .iter()
                .any(|assigned| app.id.eq_ignore_ascii_case(assigned))
            {
                custom_assigned.insert(app.id.to_lowercase());
                items.push((*app).clone());
            }
        }
        if !items.is_empty() || !searching {
            groups.push((
                CategoryKey::Custom(custom.id.clone()),
                custom.name.clone(),
                items,
            ));
        }
    }
    let order = [
        AppCategory::Productivity,
        AppCategory::Developer,
        AppCategory::Creativity,
        AppCategory::Utilities,
        AppCategory::Other,
    ];
    for cat in order {
        let cat_id = match cat {
            AppCategory::Productivity => "productivity",
            AppCategory::Developer => "developer",
            AppCategory::Creativity => "creativity",
            AppCategory::Utilities => "utilities",
            AppCategory::Other => "other",
        };
        if !searching
            && cfg
                .hidden_categories
                .iter()
                .any(|h| h.eq_ignore_ascii_case(cat_id))
        {
            continue;
        }
        let items: Vec<AppEntry> = filtered
            .iter()
            .copied()
            .filter(|app| app.category == cat && !custom_assigned.contains(&app.id.to_lowercase()))
            .cloned()
            .collect();
        if !items.is_empty() {
            let title = match cat {
                AppCategory::Productivity => t.start_cat_productivity,
                AppCategory::Developer => t.start_cat_developer,
                AppCategory::Creativity => t.start_cat_creativity,
                AppCategory::Utilities => t.start_cat_utilities,
                AppCategory::Other => t.start_cat_other,
            };
            groups.push((CategoryKey::BuiltIn(cat), title.to_owned(), items));
        }
    }
    groups
}

fn resolve_pinned(
    pinned_ids: &[String],
    catalog: &[AppEntry],
    pinned_names: &HashMap<String, String>,
) -> Vec<AppEntry> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for id in pinned_ids {
        if let Some(found) = catalog
            .iter()
            .find(|entry| entry.id.eq_ignore_ascii_case(id))
        {
            if seen.insert(found.id.to_lowercase()) {
                out.push(found.clone());
            }
        } else if !id.starts_with("group:") {
            let clean = pinned_names
                .get(id)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    let shell_name = display_name(id);
                    if !shell_name.trim().is_empty() && !shell_name.eq_ignore_ascii_case(id) {
                        shell_name
                    } else {
                        id.rsplit(['\\', '/'])
                            .next()
                            .unwrap_or(id)
                            .strip_suffix(".exe")
                            .unwrap_or(id)
                            .to_owned()
                    }
                });
            if !clean.is_empty() && seen.insert(id.to_lowercase()) {
                out.push(AppEntry {
                    id: id.clone(),
                    name: clean.clone(),
                    category: apps::categorize_app(id, &clean),
                });
            }
        }
    }
    out
}

pub(crate) fn spawn_apps_loader(popup_hwnd: HWND) {
    let target = MAIN_WINDOW.load(Ordering::Acquire);
    let source = popup_hwnd.0 as isize;
    thread::Builder::new()
        .name("muelle-start-apps".into())
        .spawn(move || {
            let entries = Box::new(apps::enumerate_installed_apps());
            let ptr = Box::into_raw(entries);
            if target != 0 {
                // SAFETY: Transfers boxed Vec<AppEntry> ownership cleanly to UI thread.
                unsafe {
                    if PostMessageW(
                        Some(HWND(target as *mut _)),
                        APPS_READY,
                        WPARAM(source as usize),
                        LPARAM(ptr as isize),
                    )
                    .is_err()
                    {
                        drop(Box::from_raw(ptr));
                    }
                }
            } else {
                // SAFETY: Main window gone; free directly.
                unsafe { drop(Box::from_raw(ptr)) };
            }
        })
        .ok();
}

fn post_icons_batch(target: isize, source: isize, batch: Vec<(String, Arc<IconImage>)>) {
    if batch.is_empty() {
        return;
    }
    let ptr = Box::into_raw(Box::new(batch));
    if target != 0 {
        // SAFETY: Transfers boxed icon batch ownership cleanly to UI thread.
        unsafe {
            if PostMessageW(
                Some(HWND(target as *mut _)),
                ICONS_READY,
                WPARAM(source as usize),
                LPARAM(ptr as isize),
            )
            .is_err()
            {
                drop(Box::from_raw(ptr));
            }
        }
    } else {
        // SAFETY: Main window gone; free directly.
        unsafe { drop(Box::from_raw(ptr)) };
    }
}

pub(crate) fn spawn_icon_loader(popup_hwnd: HWND, ids: Vec<String>, side: u32) {
    let target = MAIN_WINDOW.load(Ordering::Acquire);
    let source = popup_hwnd.0 as isize;
    thread::Builder::new()
        .name("muelle-start-icons".into())
        .spawn(move || {
            use windows::Win32::System::Com::{
                COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
            };

            let mut cached = Vec::new();
            let mut uncached = Vec::new();
            for id in ids {
                if let Some(img) = apps::cached_app_icon(&id, side) {
                    cached.push((id, Arc::new(img)));
                } else {
                    uncached.push(id);
                }
            }
            post_icons_batch(target, source, cached);
            if uncached.is_empty() {
                return;
            }

            let workers = uncached.len().min(4);
            let chunk_size = uncached.len().div_ceil(workers);
            thread::scope(|scope| {
                for chunk in uncached.chunks(chunk_size) {
                    scope.spawn(move || {
                        // SAFETY: Initialize COM STA once per worker slice to speed shell calls.
                        let com = unsafe {
                            CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)
                        };
                        let mut batch = Vec::with_capacity(8);
                        for id in chunk {
                            if let Some(img) = apps::load_app_icon_cached(id, side) {
                                batch.push((id.clone(), Arc::new(img)));
                                if batch.len() >= 8 {
                                    post_icons_batch(target, source, std::mem::take(&mut batch));
                                }
                            }
                        }
                        post_icons_batch(target, source, batch);
                        if com.is_ok() {
                            // SAFETY: Balances CoInitializeEx above on this worker thread.
                            unsafe { CoUninitialize() };
                        }
                    });
                }
            });
        })
        .ok();
}

pub(crate) fn take_loaded_apps(ptr: isize) -> Vec<AppEntry> {
    if ptr == 0 {
        return Vec::new();
    }
    // SAFETY: Paired with Box::into_raw in `spawn_apps_loader`.
    let boxed: Box<Vec<AppEntry>> = unsafe { Box::from_raw(ptr as *mut _) };
    *boxed
}

pub(crate) fn take_loaded_icons(ptr: isize) -> Vec<(String, Arc<IconImage>)> {
    if ptr == 0 {
        return Vec::new();
    }
    // SAFETY: Paired with Box::into_raw in `spawn_icon_loader`.
    let boxed: Box<Vec<(String, Arc<IconImage>)>> = unsafe { Box::from_raw(ptr as *mut _) };
    *boxed
}

fn create_window(bounds: RECT) -> Result<HWND> {
    static CLASS: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    // SAFETY: Registers one popup class and creates an unactivated Start window.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = w!("MuelleStartMenu");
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
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class,
            w!("Start"),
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

pub(crate) fn post_window_event(event_msg: u32, hwnd: HWND, action: isize) {
    let target = MAIN_WINDOW.load(Ordering::Acquire);
    if target != 0 {
        // SAFETY: Asynchronous message post prevents re-entrant RefCell borrow on UI thread.
        unsafe {
            let _ = PostMessageW(
                Some(HWND(target as *mut _)),
                event_msg,
                WPARAM(hwnd.0 as usize),
                LPARAM(action),
            );
        }
    }
}

fn post(hwnd: HWND, action: isize) {
    post_window_event(POPUP_EVENT, hwnd, action);
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let point = POINT {
        x: (l.0 as u32 & 0xffff) as i16 as i32,
        y: ((l.0 as u32 >> 16) & 0xffff) as i16 as i32,
    };
    let cat_hwnd = ACTIVE_CAT_HWND.load(Ordering::Acquire);
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_ACTIVATE as isize),
        WM_CLOSE => {
            post(hwnd, ACTION_CLOSE);
            return LRESULT(0);
        }
        WM_ACTIVATE if w.0 & 0xffff == WA_INACTIVE as usize => {
            if CONTEXT_MENU_OPEN.load(Ordering::Acquire) || (cat_hwnd != 0 && l.0 == cat_hwnd) {
                return LRESULT(0);
            }
            post(hwnd, ACTION_CLOSE);
        }
        WM_CAPTURECHANGED if l.0 != hwnd.0 as isize => {
            if CONTEXT_MENU_OPEN.load(Ordering::Acquire) || (cat_hwnd != 0 && l.0 == cat_hwnd) {
                return LRESULT(0);
            }
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
            let mut rect = RECT::default();
            // SAFETY: Queries client area of live popup window.
            let _ = unsafe { GetClientRect(hwnd, &mut rect) };
            if !contains(rect, point) {
                post(hwnd, ACTION_CLOSE);
            } else if msg == WM_LBUTTONDOWN {
                // SAFETY: Focus and capture only while pressing inside popup so keyboard input works.
                unsafe {
                    let _ = SetFocus(Some(hwnd));
                    SetCapture(hwnd);
                }
                post(hwnd, ACTION_PRESS_FLAG - (l.0 as u32 as isize));
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            // SAFETY: Release pointer capture taken on button-down cleanly.
            unsafe {
                let _ = ReleaseCapture();
            }
            post(hwnd, l.0 as u32 as isize);
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            let mut rect = RECT::default();
            // SAFETY: Queries client area of live popup window.
            let _ = unsafe { GetClientRect(hwnd, &mut rect) };
            if contains(rect, point) {
                post(hwnd, 0x4_0000_0000_isize + (l.0 as u32 as isize));
            }
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            let delta = ((w.0 >> 16) as u16 as i16) as isize;
            post(hwnd, 0x1_0000_0000_isize + delta);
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
                post(hwnd, 0x2_0000_0000_isize + (vk as isize));
                return LRESULT(0);
            }
        }
        WM_CHAR => {
            if let Some(ch) = char::from_u32(w.0 as u32)
                && !ch.is_control()
            {
                post(hwnd, 0x3_0000_0000_isize + (w.0 as isize));
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            crate::cursor::refresh(hwnd);
            post(hwnd, 0x5_0000_0000_isize + (l.0 as u32 as isize));
            return LRESULT(0);
        }
        WM_SETCURSOR => {
            if let Some(res) = handle_set_cursor(hwnd, l) {
                return res;
            }
        }
        _ => {}
    }
    // SAFETY: Standard Win32 default handling for remaining messages.
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum DecodedEvent {
    Close,
    CloseAll,
    Press(POINT),
    Release(POINT),
    RightClick(POINT),
    Hover(POINT),
    Scroll(i16),
    Key(u16),
    Char(char),
}

pub(crate) fn decode_event(raw: isize) -> DecodedEvent {
    if raw == ACTION_CLOSE {
        DecodedEvent::Close
    } else if raw == ACTION_CLOSE_ALL {
        DecodedEvent::CloseAll
    } else if raw <= ACTION_PRESS_FLAG {
        DecodedEvent::Press(unpack(-(raw - ACTION_PRESS_FLAG)))
    } else if raw >= 0x5_0000_0000 {
        DecodedEvent::Hover(unpack(raw - 0x5_0000_0000))
    } else if raw >= 0x4_0000_0000 {
        DecodedEvent::RightClick(unpack(raw - 0x4_0000_0000))
    } else if raw >= 0x3_0000_0000 {
        let code = (raw - 0x3_0000_0000) as u32;
        DecodedEvent::Char(char::from_u32(code).unwrap_or(' '))
    } else if raw >= 0x2_0000_0000 {
        DecodedEvent::Key((raw - 0x2_0000_0000) as u16)
    } else if raw >= 0x0FFF_0000 {
        DecodedEvent::Scroll((raw - 0x1_0000_0000_isize) as i16)
    } else {
        DecodedEvent::Release(unpack(raw))
    }
}

fn unpack(value: isize) -> POINT {
    POINT {
        x: (value as u32 & 0xffff) as i16 as i32,
        y: ((value as u32 >> 16) & 0xffff) as i16 as i32,
    }
}

pub(crate) fn is_dark_rgb(rgb: [u8; 3]) -> bool {
    let luma = 0.299 * f32::from(rgb[0]) + 0.587 * f32::from(rgb[1]) + 0.114 * f32::from(rgb[2]);
    luma < 168.0
}

#[expect(
    clippy::too_many_arguments,
    reason = "Shared Start/Category tile painter renders icon/glyph and fitted label"
)]
pub(crate) fn draw_app_tile_entry(
    gfx: &Gfx,
    c: &Compositor,
    layers: &VisualCollection,
    icons: &HashMap<String, Arc<IconImage>>,
    scale: f32,
    app: &AppEntry,
    rect: RECT,
    selected: bool,
    ink: Ink,
    card_fill: Color,
    accent_rgba: Color,
) -> Result<()> {
    let px = |v: f32| (v * scale).round();
    let tw = (rect.right - rect.left) as f32;
    if selected {
        let sel = Color {
            A: 55,
            R: accent_rgba.R,
            G: accent_rgba.G,
            B: accent_rgba.B,
        };
        add_rounded_box(c, layers, rect, px(12.0), sel)?;
    }
    let icon_s = px(32.0).min(tw - px(12.0));
    let ix = rect.left as f32 + (tw - icon_s) / 2.0;
    let iy = rect.top as f32 + px(6.0);
    if let Some(img) = icons.get(&app.id) {
        let brush = gfx.icon_brush(img, icon_s as u32)?;
        add_sprite(c, layers, &brush, (ix, iy), (icon_s, icon_s), 1.0)?;
    } else {
        add_rounded_box(
            c,
            layers,
            rect_f(ix, iy, icon_s, icon_s),
            px(8.0),
            card_fill,
        )?;
        let ch = app
            .name
            .chars()
            .next()
            .map(|ch| ch.to_uppercase().to_string())
            .unwrap_or_else(|| "•".to_owned());
        let lb = gfx.text_brush_sized(&ch, scale, 13.0, true, ink)?;
        add_sprite(
            c,
            layers,
            &lb.brush,
            (
                ix + (icon_s - lb.width) / 2.0,
                iy + (icon_s - lb.height) / 2.0,
            ),
            (lb.width, lb.height),
            0.78,
        )?;
    }
    let name_b =
        gfx.text_brush_fitted(&app.name, scale, 10.5, false, ink, (tw - px(8.0)).max(20.0))?;
    add_sprite(
        c,
        layers,
        &name_b.brush,
        (
            rect.left as f32 + (tw - name_b.width) / 2.0,
            iy + icon_s + px(4.0),
        ),
        (name_b.width, name_b.height),
        0.90,
    )?;
    Ok(())
}

pub(crate) fn add_sprite(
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

fn create_hover_pill(
    c: &Compositor,
    layers: &VisualCollection,
    rect: RECT,
    radius: f32,
    light: bool,
) -> Result<SpriteVisual> {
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
    let color = if light {
        Color {
            A: 26,
            R: 18,
            G: 22,
            B: 28,
        }
    } else {
        Color {
            A: 36,
            R: 255,
            G: 255,
            B: 255,
        }
    };
    visual.SetBrush(&c.CreateColorBrushWithColor(color)?)?;
    visual.SetOpacity(0.0)?;
    layers.InsertAtBottom(&visual)?;
    Ok(visual)
}

pub(crate) fn add_rounded_box(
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

pub(crate) fn rect_f(x: f32, y: f32, w: f32, h: f32) -> RECT {
    RECT {
        left: x.round() as i32,
        top: y.round() as i32,
        right: (x + w).round() as i32,
        bottom: (y + h).round() as i32,
    }
}

pub(crate) fn contains(r: RECT, p: POINT) -> bool {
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

    fn test_dock() -> RECT {
        RECT {
            left: 560,
            top: 1004,
            right: 1360,
            bottom: 1072,
        }
    }

    fn sample_apps() -> Vec<AppEntry> {
        vec![
            AppEntry {
                id: "chrome.exe".into(),
                name: "Google Chrome".into(),
                category: AppCategory::Productivity,
            },
            AppEntry {
                id: "code.exe".into(),
                name: "Visual Studio Code".into(),
                category: AppCategory::Developer,
            },
            AppEntry {
                id: "spotify.exe".into(),
                name: "Spotify".into(),
                category: AppCategory::Creativity,
            },
            AppEntry {
                id: "calc.exe".into(),
                name: "Calculator".into(),
                category: AppCategory::Utilities,
            },
        ]
    }

    #[test]
    fn start_menu_floats_cleanly_above_bottom_dock_and_hits_tiles_and_power_menu() {
        let cfg = StartMenuConfig {
            layout: ConfigLayout::Grid,
            size: StartMenuSize::Normal,
            show_search: true,
            show_pinned: true,
            pinned_scroll: true,
            pinned_max: 0,
            show_footer: true,
            category_show_all: false,
            category_limit: 6,
            custom_categories: Vec::new(),
            ..Default::default()
        };
        let apps = sample_apps();
        let refs: Vec<&AppEntry> = apps.iter().collect();
        let layout = StartLayout::compute(
            test_screen(),
            test_dock(),
            DockEdge::Bottom,
            28,
            1.0,
            &cfg,
            &apps[..2],
            &refs,
            false,
            true,
        );
        // Zero overlap with bottom Dock AND zero overlap with top MenuBar.
        assert!(layout.bounds.bottom <= test_dock().top - 14);
        assert!(layout.bounds.top >= 28 + 14);
        assert!(layout.search_box.is_some());
        if let Some(sb) = layout.search_box {
            assert_eq!(
                layout.hit(
                    POINT {
                        x: (sb.left + sb.right) / 2,
                        y: (sb.top + sb.bottom) / 2,
                    },
                    0.0
                ),
                Some(StartAction::FocusSearch)
            );
        }
        assert_eq!(layout.pinned_tiles.len(), 2);
        assert_eq!(layout.grid_tiles.len(), 4);
        assert!(layout.power_menu.is_some());

        // Clicking a grid tile returns Launch(id), respecting viewport transform.
        let (_, tile_rect) = &layout.grid_tiles[1];
        let pt = POINT {
            x: layout.viewport.left + (tile_rect.left + tile_rect.right) / 2,
            y: layout.viewport.top + (tile_rect.top + tile_rect.bottom) / 2,
        };
        assert_eq!(
            layout.hit(pt, 0.0),
            Some(StartAction::Launch("code.exe".into()))
        );

        // Power menu overlay receives Lock action cleanly.
        let Some(lock_zone) = layout
            .hits
            .iter()
            .find(|z| z.action == StartAction::ExecutePower(PowerAction::Lock))
        else {
            panic!("lock zone present when power menu open");
        };
        assert_eq!(
            layout.hit(
                POINT {
                    x: (lock_zone.rect.left + lock_zone.rect.right) / 2,
                    y: (lock_zone.rect.top + lock_zone.rect.bottom) / 2,
                },
                0.0
            ),
            Some(StartAction::ExecutePower(PowerAction::Lock))
        );
    }

    #[test]
    fn categories_layout_shows_all_apps_without_six_item_cap_and_stays_beside_side_docks() {
        let cfg = StartMenuConfig {
            layout: ConfigLayout::Categories,
            size: StartMenuSize::Compact,
            show_search: false,
            show_pinned: false,
            show_footer: false,
            category_show_all: true,
            category_limit: 6,
            custom_categories: Vec::new(),
            ..Default::default()
        };
        let left_dock = RECT {
            left: 8,
            top: 200,
            right: 76,
            bottom: 880,
        };
        let mut apps = sample_apps();
        // Add 10 productivity apps to verify all 11 show cleanly beyond the old 6-item limit.
        for i in 0..10 {
            apps.push(AppEntry {
                id: format!("word-{i}.exe"),
                name: format!("Word Tool {i}"),
                category: AppCategory::Productivity,
            });
        }
        let refs: Vec<&AppEntry> = apps.iter().collect();
        let layout = StartLayout::compute(
            test_screen(),
            left_dock,
            DockEdge::Left,
            28,
            1.0,
            &cfg,
            &[],
            &refs,
            false,
            false,
        );
        assert!(layout.bounds.left >= left_dock.right + 14);
        assert!(layout.search_box.is_none());
        assert!(layout.footer.is_none());
        assert_eq!(layout.categories.len(), 4);
        let Some(prod) = layout
            .categories
            .iter()
            .find(|block| block.key == CategoryKey::BuiltIn(AppCategory::Productivity))
        else {
            panic!("productivity category block exists");
        };
        assert_eq!(prod.count, 11);
        assert_eq!(prod.tiles.len(), 11);
    }

    #[test]
    fn categories_layout_respects_item_limit_custom_categories_and_header_hit() {
        let mut apps = sample_apps();
        for i in 0..10 {
            apps.push(AppEntry {
                id: format!("word-{i}.exe"),
                name: format!("Word Tool {i}"),
                category: AppCategory::Productivity,
            });
        }
        let refs: Vec<&AppEntry> = apps.iter().collect();

        // 1. Respect configured limit (4) while preserving total category count (11) and header hit.
        let limited_cfg = StartMenuConfig {
            layout: ConfigLayout::Categories,
            size: StartMenuSize::Normal,
            show_search: false,
            show_pinned: false,
            show_footer: false,
            category_show_all: false,
            category_limit: 4,
            custom_categories: Vec::new(),
            ..Default::default()
        };
        let limited = StartLayout::compute(
            test_screen(),
            test_dock(),
            DockEdge::Bottom,
            28,
            1.0,
            &limited_cfg,
            &[],
            &refs,
            false,
            false,
        );
        let Some(prod) = limited
            .categories
            .iter()
            .find(|block| block.key == CategoryKey::BuiltIn(AppCategory::Productivity))
        else {
            panic!("productivity category block exists");
        };
        assert_eq!(prod.count, 11);
        assert_eq!(prod.tiles.len(), 4);

        let header_pt = POINT {
            x: limited.viewport.left + (prod.header_rect.left + prod.header_rect.right) / 2,
            y: limited.viewport.top + (prod.header_rect.top + prod.header_rect.bottom) / 2,
        };
        assert_eq!(
            limited.hit(header_pt, 0.0),
            Some(StartAction::OpenCategory(CategoryKey::BuiltIn(
                AppCategory::Productivity
            )))
        );

        // 2. Custom categories render first and move assigned apps out of built-in categories.
        let custom_cfg = StartMenuConfig {
            custom_categories: vec![CustomStartCategory {
                id: "work".into(),
                name: "Work Tools".into(),
                apps: vec!["code.exe".into(), "calc.exe".into()],
            }],
            ..limited_cfg
        };
        let custom_layout = StartLayout::compute(
            test_screen(),
            test_dock(),
            DockEdge::Bottom,
            28,
            1.0,
            &custom_cfg,
            &[],
            &refs,
            false,
            false,
        );
        assert_eq!(
            custom_layout.categories.first().map(|b| (&b.key, b.count)),
            Some((&CategoryKey::Custom("work".into()), 2))
        );
        assert!(
            !custom_layout
                .categories
                .iter()
                .any(|b| b.key == CategoryKey::BuiltIn(AppCategory::Developer))
        );
        let first_hdr = custom_layout.categories[0].header_rect;
        let custom_hdr_pt = POINT {
            x: custom_layout.viewport.left + (first_hdr.left + first_hdr.right) / 2,
            y: custom_layout.viewport.top + (first_hdr.top + first_hdr.bottom) / 2,
        };
        assert_eq!(
            custom_layout.hit(custom_hdr_pt, 0.0),
            Some(StartAction::OpenCategory(CategoryKey::Custom(
                "work".into()
            )))
        );
    }

    #[test]
    fn start_menu_pinned_scroll_caps_height_while_scrolling_overflow_and_pinned_max_caps() {
        let mut many_pinned = sample_apps();
        many_pinned.extend(sample_apps()); // 8 apps across 6 columns -> 2 rows
        let refs: Vec<&AppEntry> = many_pinned[..4].iter().collect();

        let scroll_cfg = StartMenuConfig {
            size: StartMenuSize::Normal,
            pinned_scroll: true,
            pinned_max: 0,
            ..Default::default()
        };
        let scroll_layout = StartLayout::compute(
            test_screen(),
            test_dock(),
            DockEdge::Bottom,
            28,
            1.0,
            &scroll_cfg,
            &many_pinned,
            &refs,
            false,
            false,
        );
        assert!(scroll_layout.pinned_scroll_max > 0.0);
        let Some(pvp) = scroll_layout.pinned_viewport else {
            panic!("pinned viewport exists");
        };
        // Second row item (index 6) is unreachable at offset 0 and reachable when scrolled.
        let (_, r6) = &scroll_layout.pinned_tiles[6];
        let hit_pt = POINT {
            x: pvp.left + (r6.left + r6.right) / 2,
            y: pvp.top + 30,
        };
        assert_ne!(
            scroll_layout.hit_at(hit_pt, 0.0, scroll_layout.pinned_scroll_max),
            None
        );

        let limited_cfg = StartMenuConfig {
            size: StartMenuSize::Normal,
            pinned_scroll: false,
            pinned_max: 7,
            ..Default::default()
        };
        let limited_layout = StartLayout::compute(
            test_screen(),
            test_dock(),
            DockEdge::Bottom,
            28,
            1.0,
            &limited_cfg,
            &many_pinned,
            &refs,
            false,
            false,
        );
        assert_eq!(limited_layout.pinned_tiles.len(), 7);
        assert_eq!(limited_layout.pinned_scroll_max, 0.0);
    }

    #[test]
    fn start_menu_config_respects_prioritize_frequent_flag() {
        let mut config = Config::default();
        let mut detailed = muelle_config::StartDetailedConfig::default();
        assert!(StartMenuConfig::from_configs(&config, &detailed).prioritize_frequent);

        config.start_menu_prioritize_frequent = false;
        assert!(!StartMenuConfig::from_configs(&config, &detailed).prioritize_frequent);

        config.start_menu_prioritize_frequent = true;
        detailed.prioritize_frequent = false;
        assert!(!StartMenuConfig::from_configs(&config, &detailed).prioritize_frequent);
    }
}
