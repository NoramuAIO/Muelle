//! Detailed Wireless Device Battery Popup Widget:
//! Displays each connected wireless peripheral's device-kind logo above its name
//! and battery percentage + progress bar below when clicking the accessory reading.

use anyhow::Result;
use muelle_config::AccessoryWidgetDetailedConfig;
use muelle_shell::accessories::{Device as AccessoryDevice, Kind as AccessoryKind};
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
            Input::KeyboardAndMouse::{SetFocus, VK_ESCAPE},
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetForegroundWindow,
                IDC_ARROW, LoadCursorW, MA_NOACTIVATE, RegisterClassW, SW_SHOWNOACTIVATE,
                SetCursor, SetForegroundWindow, ShowWindow, WA_INACTIVE, WM_ACTIVATE, WM_APP,
                WM_CLOSE, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_MOUSEACTIVATE,
                WM_MOUSEMOVE, WM_RBUTTONDOWN, WM_SETCURSOR, WNDCLASSW, WS_EX_NOACTIVATE,
                WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
            },
        },
    },
    core::{BOOL, Interface, w},
};
use windows_numerics::Vector2;

use crate::{
    appearance::Look,
    gfx::{Gfx, Ink},
    scene::Theme,
    start_menu::{ACTION_CLOSE, add_rounded_box, add_sprite, contains, post_window_event, rect_f},
    strings,
};

pub(crate) const POPUP_EVENT: u32 = WM_APP + 137;

const BAR_GAP: f32 = 8.0;
const SCREEN_MARGIN: f32 = 12.0;

#[derive(Clone, Debug)]
pub struct AccessoryCardRect {
    pub card_rect: RECT,
    pub logo_rect: Option<RECT>,
    pub name_rect: Option<RECT>,
    pub percent_rect: Option<RECT>,
    pub bar_rect: Option<RECT>,
}

#[derive(Clone, Debug)]
pub struct AccessoryLayout {
    pub bounds: RECT,
    pub width: f32,
    pub height: f32,
    pub header_rect: RECT,
    pub cards: Vec<AccessoryCardRect>,
}

impl AccessoryLayout {
    #[must_use]
    pub fn compute(
        screen: RECT,
        anchor_x: i32,
        bar_bottom: i32,
        scale: f32,
        cfg: &AccessoryWidgetDetailedConfig,
        count: usize,
    ) -> Self {
        let px = |v: f32| (v * scale).round();
        let w = px(cfg.width_px).min((screen.right - screen.left - 24).max(200) as f32);
        let pad = px(14.0);
        let mut y = pad;

        let hdr_h = px(26.0);
        let header_rect = rect_f(pad, y, w - 2.0 * pad, hdr_h);
        y += hdr_h + px(10.0);

        let mut cards = Vec::new();
        if count == 0 {
            let empty_h = px(64.0);
            cards.push(AccessoryCardRect {
                card_rect: rect_f(pad, y, w - 2.0 * pad, empty_h),
                logo_rect: None,
                name_rect: Some(rect_f(pad, y + px(18.0), w - 2.0 * pad, px(28.0))),
                percent_rect: None,
                bar_rect: None,
            });
            y += empty_h + pad;
        } else {
            for _ in 0..count {
                let card_top = y;
                let mut inner_y = card_top + px(14.0);

                let logo_rect = cfg.show_device_logo.then(|| {
                    let s = px(32.0);
                    let r = rect_f((w - s) * 0.5, inner_y, s, s);
                    inner_y += s + px(8.0);
                    r
                });
                let name_rect = cfg.show_device_name.then(|| {
                    let h = px(20.0);
                    let r = rect_f(pad + px(10.0), inner_y, w - 2.0 * pad - px(20.0), h);
                    inner_y += h + px(4.0);
                    r
                });
                let percent_rect = cfg.show_battery_percent.then(|| {
                    let h = px(26.0);
                    let r = rect_f(pad + px(10.0), inner_y, w - 2.0 * pad - px(20.0), h);
                    inner_y += h + px(6.0);
                    r
                });
                let bar_rect = cfg.show_battery_bar.then(|| {
                    let h = px(6.0);
                    let bw = (w - 2.0 * pad - px(44.0)).max(60.0);
                    let r = rect_f((w - bw) * 0.5, inner_y, bw, h);
                    inner_y += h + px(8.0);
                    r
                });

                let ch = (inner_y + px(6.0) - card_top).max(px(72.0));
                cards.push(AccessoryCardRect {
                    card_rect: rect_f(pad, card_top, w - 2.0 * pad, ch),
                    logo_rect,
                    name_rect,
                    percent_rect,
                    bar_rect,
                });
                y = card_top + ch + px(10.0);
            }
            y += px(4.0);
        }

        let width_i = w.round() as i32;
        let height_i = y.round() as i32;
        let margin = px(SCREEN_MARGIN) as i32;
        let left = (anchor_x - width_i / 2).clamp(
            screen.left + margin,
            (screen.right - margin - width_i).max(screen.left),
        );
        let top = (bar_bottom + px(BAR_GAP) as i32).clamp(
            screen.top + margin,
            (screen.bottom - margin - height_i).max(screen.top + margin),
        );

        Self {
            bounds: RECT {
                left,
                top,
                right: left + width_i,
                bottom: top + height_i,
            },
            width: w,
            height: y,
            header_rect,
            cards,
        }
    }
}

pub struct AccessoryWidget {
    hwnd: HWND,
    target: DesktopWindowTarget,
    pub screen: RECT,
    pub anchor_x: i32,
    pub bar_bottom: i32,
    pub scale: f32,
    pub look: Look,
    pub cfg: AccessoryWidgetDetailedConfig,
    pub devices: Vec<AccessoryDevice>,
    layout: AccessoryLayout,
}

impl AccessoryWidget {
    #[expect(
        clippy::too_many_arguments,
        reason = "Popup construction maps anchor geometry, theme, config, and active devices"
    )]
    pub fn open(
        gfx: &Gfx,
        screen: RECT,
        anchor_x: i32,
        bar_bottom: i32,
        scale: f32,
        look: Look,
        cfg: AccessoryWidgetDetailedConfig,
        devices: Vec<AccessoryDevice>,
    ) -> Result<Self> {
        let layout =
            AccessoryLayout::compute(screen, anchor_x, bar_bottom, scale, &cfg, devices.len());
        let hwnd = create_acc_window(layout.bounds)?;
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
        let mut widget = Self {
            hwnd,
            target,
            screen,
            anchor_x,
            bar_bottom,
            scale,
            look,
            cfg,
            devices,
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
        // SAFETY: Shows accessory battery widget without stealing idle clicks from Dock.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            let _ = SetForegroundWindow(self.hwnd);
            if GetForegroundWindow() == self.hwnd {
                let _ = SetFocus(Some(self.hwnd));
            }
        }
    }

    pub fn refresh_backdrops(&self, gfx: &Gfx) -> Result<()> {
        gfx.refresh_backdrops(&self.target.Root()?.cast()?)?;
        Ok(())
    }

    pub fn rebuild(&mut self, gfx: &Gfx) -> Result<()> {
        self.layout = AccessoryLayout::compute(
            self.screen,
            self.anchor_x,
            self.bar_bottom,
            self.scale,
            &self.cfg,
            self.devices.len(),
        );
        let root = self.build_visuals(gfx)?;
        self.target.SetRoot(&root)?;
        Ok(())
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

        let card_fill = if theme.light {
            Color {
                A: 18,
                R: 18,
                G: 22,
                B: 28,
            }
        } else {
            Color {
                A: 22,
                R: 255,
                G: 255,
                B: 255,
            }
        };
        let track_fill = if theme.light {
            Color {
                A: 34,
                R: 0,
                G: 0,
                B: 0,
            }
        } else {
            Color {
                A: 40,
                R: 255,
                G: 255,
                B: 255,
            }
        };

        let hdr = gfx.text_brush_fitted(
            t.acc_title,
            self.scale,
            12.5,
            true,
            ink,
            (self.layout.header_rect.right - self.layout.header_rect.left) as f32,
        )?;
        let hh = (self.layout.header_rect.bottom - self.layout.header_rect.top) as f32;
        add_sprite(
            c,
            &layers,
            &hdr.brush,
            (
                self.layout.header_rect.left as f32,
                self.layout.header_rect.top as f32 + (hh - hdr.height) * 0.5,
            ),
            (hdr.width, hdr.height),
            0.88,
        )?;

        if self.devices.is_empty() {
            if let Some(card) = self.layout.cards.first() {
                add_rounded_box(c, &layers, card.card_rect, px(12.0), card_fill)?;
                let cw = (card.card_rect.right - card.card_rect.left) as f32;
                let ch = (card.card_rect.bottom - card.card_rect.top) as f32;
                let eb =
                    gfx.text_brush_fitted(t.acc_none, self.scale, 12.0, false, ink, cw - px(16.0))?;
                add_sprite(
                    c,
                    &layers,
                    &eb.brush,
                    (
                        card.card_rect.left as f32 + (cw - eb.width) * 0.5,
                        card.card_rect.top as f32 + (ch - eb.height) * 0.5,
                    ),
                    (eb.width, eb.height),
                    0.65,
                )?;
            }
            return Ok(root);
        }

        for (device, slot) in self.devices.iter().zip(&self.layout.cards) {
            add_rounded_box(c, &layers, slot.card_rect, px(14.0), card_fill)?;
            let pct = device.percent;
            let low = pct.is_some_and(|p| p <= self.cfg.low_battery_threshold);
            let bar_color = if low {
                Color {
                    A: 245,
                    R: 255,
                    G: 82,
                    B: 82,
                }
            } else {
                Color {
                    A: 245,
                    R: 72,
                    G: 204,
                    B: 120,
                }
            };

            if let Some(lr) = slot.logo_rect {
                let glyph = match device.kind {
                    AccessoryKind::Mouse => '\u{E962}',
                    AccessoryKind::Keyboard => '\u{E765}',
                    AccessoryKind::Headset => '\u{E95B}',
                    AccessoryKind::Gamepad => '\u{E7FC}',
                };
                let gb = gfx.glyph_brush(&[(glyph, 1.0)], self.scale * 1.65, ink)?;
                let lw = (lr.right - lr.left) as f32;
                let lh = (lr.bottom - lr.top) as f32;
                add_sprite(
                    c,
                    &layers,
                    &gb.brush,
                    (
                        lr.left as f32 + (lw - gb.width) * 0.5,
                        lr.top as f32 + (lh - gb.height) * 0.5,
                    ),
                    (gb.width, gb.height),
                    0.96,
                )?;
            }

            if let Some(nr) = slot.name_rect {
                let nw = (nr.right - nr.left) as f32;
                let nh = (nr.bottom - nr.top) as f32;
                let nb = gfx.text_brush_fitted(&device.name, self.scale, 13.0, true, ink, nw)?;
                add_sprite(
                    c,
                    &layers,
                    &nb.brush,
                    (
                        nr.left as f32 + (nw - nb.width) * 0.5,
                        nr.top as f32 + (nh - nb.height) * 0.5,
                    ),
                    (nb.width, nb.height),
                    0.95,
                )?;
            }

            if let Some(pr) = slot.percent_rect {
                let label = match pct {
                    Some(p) if low => format!("{p}% · {}", t.acc_low_battery),
                    Some(p) => format!("{p}%"),
                    None => "—".to_owned(),
                };
                let pw = (pr.right - pr.left) as f32;
                let ph = (pr.bottom - pr.top) as f32;
                let pb = gfx.text_brush_fitted(&label, self.scale, 18.0, true, ink, pw)?;
                add_sprite(
                    c,
                    &layers,
                    &pb.brush,
                    (
                        pr.left as f32 + (pw - pb.width) * 0.5,
                        pr.top as f32 + (ph - pb.height) * 0.5,
                    ),
                    (pb.width, pb.height),
                    0.98,
                )?;
            }

            if let Some(br) = slot.bar_rect {
                let bh = (br.bottom - br.top) as f32;
                add_rounded_box(c, &layers, br, bh * 0.5, track_fill)?;
                if let Some(p) = pct {
                    let full_w = (br.right - br.left) as f32;
                    let fill_w = (full_w * f32::from(p.min(100)) / 100.0).max(bh);
                    add_rounded_box(
                        c,
                        &layers,
                        rect_f(br.left as f32, br.top as f32, fill_w, bh),
                        bh * 0.5,
                        bar_color,
                    )?;
                }
            }
        }

        Ok(root)
    }
}

impl Drop for AccessoryWidget {
    fn drop(&mut self) {
        let _ = self
            .target
            .SetRoot(None::<&windows::UI::Composition::Visual>);
        let _ = self.target.Close();
        // SAFETY: Destroys popup HWND owned by this struct.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn create_acc_window(bounds: RECT) -> Result<HWND> {
    static CLASS: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    // SAFETY: Registers one popup class for wireless battery widget.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = w!("MuelleAccessoryWidget");
        CLASS.get_or_init(|| {
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(acc_window_proc),
                hInstance: instance.into(),
                lpszClassName: class,
                ..Default::default()
            });
        });
        let hwnd = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class,
            w!("Accessories"),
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

unsafe extern "system" fn acc_window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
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
            let _ = unsafe { GetClientRect(hwnd, &mut rect) };
            if !contains(rect, point) {
                post_window_event(POPUP_EVENT, hwnd, ACTION_CLOSE);
            }
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            if w.0 as u16 == VK_ESCAPE.0 {
                post_window_event(POPUP_EVENT, hwnd, ACTION_CLOSE);
                return LRESULT(0);
            }
        }
        WM_MOUSEMOVE => {
            crate::cursor::refresh(hwnd);
            return LRESULT(0);
        }
        WM_SETCURSOR => {
            if let Ok(arrow) = unsafe { LoadCursorW(None, IDC_ARROW) } {
                unsafe { SetCursor(Some(arrow)) };
                return LRESULT(1);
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
    fn accessory_widget_layout_places_logo_name_and_percent_for_multiple_devices() {
        let screen = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let cfg = AccessoryWidgetDetailedConfig::default();
        let layout = AccessoryLayout::compute(screen, 1650, 28, 1.0, &cfg, 2);
        assert_eq!(layout.cards.len(), 2);
        for card in &layout.cards {
            let Some(logo) = card.logo_rect else {
                panic!("logo rect present");
            };
            let Some(name) = card.name_rect else {
                panic!("name rect present");
            };
            let Some(pct) = card.percent_rect else {
                panic!("percent rect present");
            };
            assert!(logo.bottom <= name.top, "logo above name");
            assert!(name.bottom <= pct.top, "name above percentage");
        }
    }
}
