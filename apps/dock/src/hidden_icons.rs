//! Redesigned frosted glass Hidden Icons widget for Menu Bar tray overflow.

use anyhow::Result;
use windows::{
    Foundation::TimeSpan,
    UI::{Color, Composition::Desktop::DesktopWindowTarget},
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Dwm::DwmSetWindowAttribute,
        System::{LibraryLoader::GetModuleHandleW, WinRT::Composition::ICompositorDesktopInterop},
        UI::{
            Input::KeyboardAndMouse::{
                GetCapture, ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE,
            },
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetForegroundWindow,
                IDC_ARROW, LoadCursorW, MA_NOACTIVATE, RegisterClassW, SW_SHOWNOACTIVATE,
                SetForegroundWindow, ShowWindow, WA_INACTIVE, WM_ACTIVATE, WM_APP, WM_CLOSE,
                WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MOUSEACTIVATE,
                WM_MOUSEMOVE, WM_RBUTTONDOWN, WM_SETCURSOR, WNDCLASSW, WS_EX_NOACTIVATE,
                WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
            },
        },
    },
    core::{BOOL, Interface, h, w},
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
    strings,
    tray::HiddenIcon,
};

pub(crate) const POPUP_EVENT: u32 = WM_APP + 141;

const BAR_GAP: f32 = 8.0;
const SCREEN_MARGIN: f32 = 12.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HiddenIconAction {
    ActivateIcon(usize),
    OpenSystemOverflow,
    OpenSettings,
    DismissEmpty,
}

#[derive(Clone, Debug)]
struct HitZone {
    rect: RECT,
    action: HiddenIconAction,
}

#[derive(Clone, Debug)]
pub struct HiddenIconsLayout {
    pub bounds: RECT,
    pub width: f32,
    pub height: f32,
    pub title_pos: (f32, f32),
    pub system_btn: RECT,
    pub settings_btn: RECT,
    pub footer_btn: RECT,
    pub tiles: Vec<(usize, RECT)>,
    hits: Vec<HitZone>,
}

impl HiddenIconsLayout {
    #[must_use]
    pub fn compute(screen: RECT, anchor_x: i32, bar_bottom: i32, scale: f32, count: usize) -> Self {
        let px = |v: f32| (v * scale).round();
        let pad = px(14.0);
        let header_h = px(32.0);
        let cols = if count <= 3 { count.max(2) } else { 4 };
        let tile_w = px(66.0);
        let tile_h = px(64.0);
        let gap = px(8.0);
        let grid_w = if count == 0 {
            px(236.0)
        } else {
            cols as f32 * tile_w + cols.saturating_sub(1) as f32 * gap
        };
        let width_f = (2.0 * pad + grid_w).max(px(264.0));
        let rows = if count == 0 {
            1
        } else {
            count.div_ceil(cols).min(4)
        };
        let body_h = if count == 0 {
            px(52.0)
        } else {
            rows as f32 * tile_h + rows.saturating_sub(1) as f32 * gap
        };
        let footer_h = px(28.0);
        let height_f = pad + header_h + px(6.0) + body_h + px(10.0) + footer_h + pad;
        let width = width_f.round() as i32;
        let height = height_f.round() as i32;
        let margin = px(SCREEN_MARGIN) as i32;
        let left = (anchor_x - width / 2).clamp(
            screen.left + margin,
            (screen.right - margin - width).max(screen.left + margin),
        );
        let top = (bar_bottom + px(BAR_GAP) as i32)
            .min((screen.bottom - margin - height).max(screen.top));
        let bounds = RECT {
            left,
            top,
            right: left + width,
            bottom: top + height,
        };

        let mut hits = Vec::new();
        let btn_side = px(26.0);
        let settings_btn = rect_f(width_f - pad - btn_side, pad, btn_side, btn_side);
        hits.push(HitZone {
            rect: settings_btn,
            action: HiddenIconAction::OpenSettings,
        });
        let sys_w = px(26.0);
        let system_btn = rect_f(
            settings_btn.left as f32 - px(6.0) - sys_w,
            pad,
            sys_w,
            btn_side,
        );
        hits.push(HitZone {
            rect: system_btn,
            action: HiddenIconAction::OpenSystemOverflow,
        });

        let mut tiles = Vec::new();
        let grid_top = pad + header_h + px(6.0);
        for index in 0..count.min(cols * 4) {
            let col = index % cols;
            let row = index / cols;
            let tr = rect_f(
                pad + col as f32 * (tile_w + gap),
                grid_top + row as f32 * (tile_h + gap),
                tile_w,
                tile_h,
            );
            hits.push(HitZone {
                rect: tr,
                action: HiddenIconAction::ActivateIcon(index),
            });
            tiles.push((index, tr));
        }

        let footer_btn = rect_f(
            pad,
            grid_top + body_h + px(10.0),
            width_f - 2.0 * pad,
            footer_h,
        );
        hits.push(HitZone {
            rect: footer_btn,
            action: HiddenIconAction::OpenSystemOverflow,
        });

        Self {
            bounds,
            width: width_f,
            height: height_f,
            title_pos: (pad, pad + px(3.0)),
            system_btn,
            settings_btn,
            footer_btn,
            tiles,
            hits,
        }
    }

    #[must_use]
    pub fn hit(&self, point: POINT) -> Option<HiddenIconAction> {
        self.hits
            .iter()
            .find(|z| contains(z.rect, point))
            .map(|z| z.action.clone())
    }
}

pub struct HiddenIconsWidget {
    hwnd: HWND,
    target: DesktopWindowTarget,
    pub system_anchor: (i32, i32),
    pub scale: f32,
    pub look: Look,
    pub icons: Vec<HiddenIcon>,
    layout: HiddenIconsLayout,
    pressed: Option<HiddenIconAction>,
    pressed_empty: bool,
}

impl HiddenIconsWidget {
    #[expect(
        clippy::too_many_arguments,
        reason = "Popup construction maps anchor geometry, look theme, and enumerated hidden icons"
    )]
    pub fn open(
        gfx: &Gfx,
        screen: RECT,
        anchor_x: i32,
        bar_bottom: i32,
        system_anchor: (i32, i32),
        scale: f32,
        look: Look,
        icons: Vec<HiddenIcon>,
    ) -> Result<Self> {
        let layout = HiddenIconsLayout::compute(screen, anchor_x, bar_bottom, scale, icons.len());
        let hwnd = create_window(layout.bounds)?;
        let enable = BOOL::from(true);
        // SAFETY: Host backdrop attribute for frosted glass on our owned HWND.
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                windows::Win32::Graphics::Dwm::DWMWA_USE_HOSTBACKDROPBRUSH,
                (&raw const enable).cast(),
                size_of::<BOOL>() as u32,
            );
        }
        // SAFETY: Desktop window target bound to this UI thread.
        let target = unsafe {
            gfx.compositor
                .cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(hwnd, true)?
        };
        let mut widget = Self {
            hwnd,
            target,
            system_anchor,
            scale,
            look,
            icons,
            layout,
            pressed: None,
            pressed_empty: false,
        };
        widget.rebuild(gfx)?;
        widget.show();
        Ok(widget)
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    fn show(&mut self) {
        // SAFETY: Activate lightly for outside click WA_INACTIVE dismissal without idle SetCapture.
        unsafe {
            let _ = GetForegroundWindow();
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            let _ = SetForegroundWindow(self.hwnd);
            if GetForegroundWindow() == self.hwnd {
                let _ = SetFocus(Some(self.hwnd));
            }
        }
        crate::cursor::refresh(self.hwnd);
        if muelle_shell::system::animations_enabled()
            && let Ok(root) = self.target.Root()
            && let Ok(c) = root.Compositor()
        {
            let slide_y = -10.0 * self.scale;
            let _ = root.SetOffset(Vector3 {
                X: 0.0,
                Y: slide_y,
                Z: 0.0,
            });
            let _ = root.SetOpacity(0.0);
            if let (Ok(ease), Ok(anim_y), Ok(anim_o)) = (
                c.CreateCubicBezierEasingFunction(Vector2::new(0.16, 1.0), Vector2::new(0.3, 1.0)),
                c.CreateScalarKeyFrameAnimation(),
                c.CreateScalarKeyFrameAnimation(),
            ) {
                let dur = TimeSpan {
                    Duration: 180 * 10_000,
                };
                let _ = anim_y.SetDuration(dur);
                let _ = anim_y.InsertKeyFrame(0.0, slide_y);
                let _ = anim_y.InsertKeyFrameWithEasingFunction(1.0, 0.0, &ease);
                let _ = anim_o.SetDuration(dur);
                let _ = anim_o.InsertKeyFrame(0.0, 0.0);
                let _ = anim_o.InsertKeyFrameWithEasingFunction(1.0, 1.0, &ease);
                let _ = root.StartAnimation(h!("Offset.Y"), &anim_y);
                let _ = root.StartAnimation(h!("Opacity"), &anim_o);
            }
        }
    }

    pub fn rebuild(&mut self, gfx: &Gfx) -> Result<()> {
        let c = &gfx.compositor;
        let theme = Theme::for_popup_look(self.look);
        let ink = if theme.light { Ink::Dark } else { Ink::Light };
        let px = |v: f32| (v * self.scale).round();
        let root = theme.panel(
            gfx,
            Vector2 {
                X: self.layout.width,
                Y: self.layout.height,
            },
            px(18.0),
            self.scale,
        )?;
        let layers = root.Children()?;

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
        let t = strings::text();
        let title_brush = gfx.text_brush_fitted(
            t.hidden_icons_title,
            self.scale,
            13.0,
            true,
            ink,
            (self.layout.system_btn.left as f32 - self.layout.title_pos.0 - px(10.0)).max(60.0),
        )?;
        add_sprite(
            c,
            &layers,
            &title_brush.brush,
            self.layout.title_pos,
            (title_brush.width, title_brush.height),
            0.96,
        )?;

        for (rect, glyph) in [
            (self.layout.system_btn, '\u{E712}'),
            (self.layout.settings_btn, '\u{E713}'),
        ] {
            add_rounded_box(c, &layers, rect, px(13.0), pill_fill)?;
            let g = gfx.glyph_brush(&[(glyph, 0.85)], self.scale, ink)?;
            let rw = (rect.right - rect.left) as f32;
            let rh = (rect.bottom - rect.top) as f32;
            add_sprite(
                c,
                &layers,
                &g.brush,
                (
                    rect.left as f32 + (rw - g.width) * 0.5,
                    rect.top as f32 + (rh - g.height) * 0.5,
                ),
                (g.width, g.height),
                0.88,
            )?;
        }

        if self.icons.is_empty() {
            let empty = gfx.text_brush_fitted(
                t.hidden_icons_empty,
                self.scale,
                11.5,
                false,
                ink,
                self.layout.width - px(28.0),
            )?;
            let top = self.layout.title_pos.1 + px(42.0);
            add_sprite(
                c,
                &layers,
                &empty.brush,
                ((self.layout.width - empty.width) * 0.5, top),
                (empty.width, empty.height),
                0.62,
            )?;
        } else {
            let side = px(28.0).max(16.0) as u32;
            for (idx, tr) in &self.layout.tiles {
                let Some(icon) = self.icons.get(*idx) else {
                    continue;
                };
                add_rounded_box(c, &layers, *tr, px(12.0), pill_fill)?;
                let tw = (tr.right - tr.left) as f32;
                let th = (tr.bottom - tr.top) as f32;
                let brush = match &icon.image {
                    Some(img) => gfx.icon_brush(img, side)?,
                    None => gfx.placeholder_brush(side, theme.light)?,
                };
                add_sprite(
                    c,
                    &layers,
                    &brush,
                    (
                        tr.left as f32 + (tw - side as f32) * 0.5,
                        tr.top as f32 + px(8.0),
                    ),
                    (side as f32, side as f32),
                    1.0,
                )?;
                let lbl =
                    gfx.text_brush_fitted(&icon.name, self.scale, 9.5, false, ink, tw - px(8.0))?;
                add_sprite(
                    c,
                    &layers,
                    &lbl.brush,
                    (
                        tr.left as f32 + (tw - lbl.width) * 0.5,
                        tr.top as f32 + th - lbl.height - px(6.0),
                    ),
                    (lbl.width, lbl.height),
                    0.84,
                )?;
            }
        }

        let fb = self.layout.footer_btn;
        add_rounded_box(c, &layers, fb, px(10.0), pill_fill)?;
        let fb_w = (fb.right - fb.left) as f32;
        let fb_h = (fb.bottom - fb.top) as f32;
        let chevron = gfx.glyph_brush(&[('\u{E70E}', 0.85)], self.scale, ink)?;
        let native_lbl = gfx.text_brush_fitted(
            t.hidden_icons_native,
            self.scale,
            10.5,
            false,
            ink,
            (fb_w - chevron.width - px(24.0)).max(60.0),
        )?;
        let gap_w = px(6.0);
        let group_w = chevron.width + gap_w + native_lbl.width;
        let gx = fb.left as f32 + (fb_w - group_w) * 0.5;
        add_sprite(
            c,
            &layers,
            &chevron.brush,
            (gx, fb.top as f32 + (fb_h - chevron.height) * 0.5),
            (chevron.width, chevron.height),
            0.84,
        )?;
        add_sprite(
            c,
            &layers,
            &native_lbl.brush,
            (
                gx + chevron.width + gap_w,
                fb.top as f32 + (fb_h - native_lbl.height) * 0.5,
            ),
            (native_lbl.width, native_lbl.height),
            0.88,
        )?;

        let zones: Vec<(RECT, HoverCursor)> = self
            .layout
            .hits
            .iter()
            .map(|z| (z.rect, HoverCursor::Hand))
            .collect();
        set_zones(self.hwnd, zones);
        self.target.SetRoot(&root)?;
        Ok(())
    }

    pub fn handle_press(&mut self, point: POINT) {
        self.pressed = self.layout.hit(point);
        self.pressed_empty = self.pressed.is_none();
    }

    pub fn handle_release(&mut self, point: POINT) -> Option<HiddenIconAction> {
        let empty = std::mem::take(&mut self.pressed_empty);
        let pressed = self.pressed.take();
        let hit = self.layout.hit(point);
        if let Some(action) = pressed {
            return (hit == Some(action.clone())).then_some(action);
        }
        (empty && hit.is_none()).then_some(HiddenIconAction::DismissEmpty)
    }

    pub fn refresh_backdrops(&self, gfx: &Gfx) -> Result<()> {
        gfx.refresh_backdrops(&self.target.Root()?.cast()?)?;
        Ok(())
    }
}

impl Drop for HiddenIconsWidget {
    fn drop(&mut self) {
        crate::cursor::clear(self.hwnd);
        // SAFETY: Releases pointer capture if held and destroys our owned HWND.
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
    // SAFETY: Standard Win32 popup registration on the UI thread.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = w!("MuelleHiddenIcons");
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
            w!("Hidden Icons"),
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

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let point = POINT {
        x: (l.0 as u32 & 0xffff) as i16 as i32,
        y: ((l.0 as u32 >> 16) & 0xffff) as i16 as i32,
    };
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_CLOSE => {
            post_window_event(POPUP_EVENT, hwnd, ACTION_CLOSE);
            return LRESULT(0);
        }
        WM_ACTIVATE if w.0 & 0xffff == WA_INACTIVE as usize => {
            post_window_event(POPUP_EVENT, hwnd, ACTION_CLOSE);
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
            let mut rect = RECT::default();
            // SAFETY: Valid rect query for owned popup HWND.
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
        WM_KEYDOWN if w.0 as u16 == VK_ESCAPE.0 => {
            post_window_event(POPUP_EVENT, hwnd, ACTION_CLOSE);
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
