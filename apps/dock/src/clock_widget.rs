//! Retained GPU Composition clock & date capsule rendered either inside the
//! Dock glass strip or as a matching corner capsule (`FarLeft` / `FarRight`).
use std::sync::OnceLock;

use anyhow::Result;
use windows::{
    UI::{
        Color,
        Composition::{ContainerVisual, Desktop::DesktopWindowTarget, Visual},
    },
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Dwm::{DWMWA_BORDER_COLOR, DWMWA_USE_HOSTBACKDROPBRUSH, DwmSetWindowAttribute},
        System::{LibraryLoader::GetModuleHandleW, WinRT::Composition::ICompositorDesktopInterop},
        UI::{
            Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent},
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetWindowLongPtrW,
                HWND_TOPMOST, IDC_HAND, LoadCursorW, MA_NOACTIVATE, RegisterClassW,
                SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetCursor,
                SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, WM_LBUTTONDOWN,
                WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_RBUTTONDOWN, WM_RBUTTONUP,
                WM_SETCURSOR, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
                WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
            },
        },
    },
    core::{BOOL, HSTRING, Interface, w},
};
use windows_numerics::{Vector2, Vector3};

use crate::{
    gfx::{Gfx, Ink, LabelBrush},
    scene::DockStyle,
    weather::{Key as WeatherKey, Placement},
};

const WM_MOUSELEAVE: u32 = 0x02A3;

#[derive(Clone, Copy, PartialEq)]
pub struct Key {
    pub placement: Placement,
    pub screen: RECT,
    pub style: DockStyle,
    pub scale: f32,
    pub revision: u64,
}

impl Key {
    pub fn visible_bounds(self) -> Option<RECT> {
        let visible = RECT {
            left: self.placement.bounds.left.max(self.screen.left),
            top: self.placement.bounds.top.max(self.screen.top),
            right: self.placement.bounds.right.min(self.screen.right),
            bottom: self.placement.bounds.bottom.min(self.screen.bottom),
        };
        (visible.left < visible.right && visible.top < visible.bottom).then_some(visible)
    }

    pub fn same_surface(self, other: Self) -> bool {
        let a = self.placement.bounds;
        let b = other.placement.bounds;
        a.right - a.left == b.right - b.left
            && a.bottom - a.top == b.bottom - b.top
            && self.placement.compact == other.placement.compact
            && self.placement.edge == other.placement.edge
            && self.placement.anchor == other.placement.anchor
            && self.placement.standalone == other.placement.standalone
            && self.style == other.style
            && self.scale == other.scale
            && self.revision == other.revision
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    pub time: String,
    pub date_full: String,
    pub date_short: String,
}

pub struct Card {
    hwnd: HWND,
    target: DesktopWindowTarget,
    pub key: Key,
    hover_scale: f32,
    applied_rect: RECT,
}

impl Card {
    pub fn new(gfx: &Gfx, key: Key, model: &Model) -> Result<Self> {
        let root = surface(gfx, key, model)?;
        let visible = key
            .visible_bounds()
            .ok_or_else(|| anyhow::anyhow!("clock outside monitor"))?;
        let hwnd = create(visible)?;
        let target = unsafe {
            gfx.compositor
                .cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(hwnd, true)
        };
        let target = match target {
            Ok(target) => target,
            Err(error) => {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                return Err(error.into());
            }
        };
        let view = Self {
            hwnd,
            target,
            key,
            hover_scale: 1.0,
            applied_rect: visible,
        };
        view.target.SetRoot(&root)?;
        view.crop(key)?;
        view.caption(model)?;
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        Ok(view)
    }

    pub fn update(&mut self, gfx: &Gfx, key: Key, model: &Model) -> Result<()> {
        if !self.key.same_surface(key) {
            let previous = self.target.Root()?.cast()?;
            self.target.SetRoot(&surface(gfx, key, model)?)?;
            close_tree(&previous);
            self.key = key;
            self.apply_hover_transform()?;
        }
        if self.key.revision != key.revision {
            self.caption(model)?;
        }
        self.reposition(key)
    }

    pub fn set_hover_scale(&mut self, scale: f32) -> Result<()> {
        let clamped = scale.clamp(1.0, 1.3);
        if (self.hover_scale - clamped).abs() <= 0.0005 {
            return Ok(());
        }
        self.hover_scale = clamped;
        self.apply_hover_transform()
    }

    pub fn reposition(&mut self, key: Key) -> Result<()> {
        if self.key.placement != key.placement || self.key.screen != key.screen {
            self.key = key;
            self.apply_hover_transform()?;
        } else {
            self.key = key;
        }
        Ok(())
    }

    fn apply_hover_transform(&mut self) -> Result<()> {
        let full = self.key.placement.bounds;
        let eff = WeatherKey::effective_scale(self.key.placement.edge, self.hover_scale);
        let scaled = WeatherKey::hover_bounds_for(self.key.placement, self.key.screen, eff);
        let r = Key {
            placement: Placement {
                bounds: scaled,
                ..self.key.placement
            },
            ..self.key
        }
        .visible_bounds()
        .ok_or_else(|| anyhow::anyhow!("clock outside monitor"))?;
        let base_w = (full.right - full.left).max(1) as f32;
        let base_h = (full.bottom - full.top).max(1) as f32;
        let root = self.target.Root()?;
        root.SetCenterPoint(Vector3::new(base_w * 0.5, base_h * 0.5, 0.0))?;
        root.SetScale(Vector3::new(eff, eff, 1.0))?;
        root.SetOffset(Vector3::new(
            (scaled.left - r.left) as f32 + base_w * (eff - 1.0) * 0.5,
            (scaled.top - r.top) as f32 + base_h * (eff - 1.0) * 0.5,
            0.0,
        ))?;
        if r != self.applied_rect {
            self.applied_rect = r;
            unsafe {
                SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOACTIVATE,
                )?;
            }
        }
        Ok(())
    }

    fn crop(&self, key: Key) -> Result<()> {
        let full = key.placement.bounds;
        let eff = WeatherKey::effective_scale(key.placement.edge, self.hover_scale);
        let scaled = WeatherKey::hover_bounds_for(key.placement, key.screen, eff);
        let visible = key
            .visible_bounds()
            .ok_or_else(|| anyhow::anyhow!("clock outside monitor"))?;
        let base_w = (full.right - full.left).max(1) as f32;
        let base_h = (full.bottom - full.top).max(1) as f32;
        self.target.Root()?.SetOffset(Vector3::new(
            (scaled.left - visible.left) as f32 + base_w * (eff - 1.0) * 0.5,
            (scaled.top - visible.top) as f32 + base_h * (eff - 1.0) * 0.5,
            0.0,
        ))?;
        Ok(())
    }

    fn caption(&self, model: &Model) -> Result<()> {
        unsafe {
            SetWindowTextW(
                self.hwnd,
                &HSTRING::from(format!("{} · {}", model.time, model.date_full)),
            )?;
        }
        Ok(())
    }

    #[must_use]
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn track_after_menu(&self, inside: bool) -> bool {
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            if inside {
                let mut tracking = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: self.hwnd,
                    dwHoverTime: 0,
                };
                if TrackMouseEvent(&mut tracking).is_ok() {
                    SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 1);
                    return true;
                }
            }
        }
        false
    }

    pub fn raise(&self) {
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
            );
        }
    }

    pub fn refresh_backdrops(&self, gfx: &Gfx) -> Result<()> {
        if let Ok(root) = self.target.Root() {
            gfx.refresh_backdrops(&root.cast()?)?;
        }
        Ok(())
    }
}

impl Drop for Card {
    fn drop(&mut self) {
        let previous = self
            .target
            .Root()
            .and_then(|v| v.cast::<ContainerVisual>())
            .ok();
        let _ = self.target.SetRoot(None::<&Visual>);
        let _ = self.target.Close();
        if let Some(root) = previous {
            close_tree(&root);
        }
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn add_label(
    gfx: &Gfx,
    root: &ContainerVisual,
    brush: LabelBrush,
    x: f32,
    y: f32,
    opacity: f32,
) -> Result<()> {
    let sprite = gfx.compositor.CreateSpriteVisual()?;
    sprite.SetBrush(&brush.brush)?;
    sprite.SetSize(Vector2::new(brush.width, brush.height))?;
    sprite.SetOffset(Vector3::new(x, y, 0.0))?;
    sprite.SetOpacity(opacity)?;
    root.Children()?.InsertAtTop(&sprite)?;
    Ok(())
}

fn close_tree(root: &ContainerVisual) {
    use windows::UI::Composition::{
        CompositionDrawingSurface, CompositionSurfaceBrush, SpriteVisual,
    };
    fn close(visual: &Visual) {
        if let Ok(container) = visual.cast::<ContainerVisual>()
            && let Ok(collection) = container.Children()
        {
            let children: Vec<_> = (&collection).into_iter().collect();
            let _ = collection.RemoveAll();
            for child in children {
                close(&child);
            }
        }
        if let Ok(sprite) = visual.cast::<SpriteVisual>()
            && let Ok(brush) = sprite.Brush()
        {
            let _ = sprite.SetBrush(None::<&windows::UI::Composition::CompositionBrush>);
            if let Ok(surface_brush) = brush.cast::<CompositionSurfaceBrush>()
                && let Ok(surface) = surface_brush.Surface()
                && let Ok(drawing) = surface.cast::<CompositionDrawingSurface>()
            {
                let _ = drawing.Close();
            }
            let _ = brush.Close();
        }
        let _ = visual.Close();
    }
    if let Ok(visual) = root.cast::<Visual>() {
        close(&visual);
    }
}

fn surface(gfx: &Gfx, key: Key, model: &Model) -> Result<ContainerVisual> {
    let r = key.placement.bounds;
    let (width, height) = ((r.right - r.left) as f32, (r.bottom - r.top) as f32);
    let style = key.style;
    let theme = style.theme();
    let dark_ink = style.prefers_dark_ink();
    let ink = if dark_ink { Ink::Dark } else { Ink::Light };
    let container = gfx.compositor.CreateContainerVisual()?;
    container.SetSize(Vector2::new(width, height))?;

    if key.placement.standalone {
        let radius = style.corner_radius(height.min(width), key.scale);
        let pod = theme.dock_capsule(
            gfx,
            Vector2::new(width, height),
            radius,
            key.scale,
            key.placement.edge,
        )?;
        container.Children()?.InsertAtTop(&pod)?;
    }

    let pad = if key.placement.standalone {
        (8.0 * key.scale).min(width.min(height) * 0.2)
    } else {
        0.0
    };
    let cw = (width - 2.0 * pad).max(12.0);
    let ch = (height - 2.0 * pad).max(12.0);

    if key.placement.compact {
        let u = (cw / 48.0).max(0.4);
        let top_band = ch * 0.54;
        let time_b =
            gfx.text_brush_fitted(&model.time, u, 13.5, true, ink, (cw - 8.0 * u).max(8.0))?;
        let tx = pad + ((cw - time_b.width) * 0.5).max(0.0);
        let ty = pad + ((top_band - time_b.height) * 0.5).max(1.0);
        add_label(gfx, &container, time_b, tx, ty, 0.96)?;

        let div = gfx.compositor.CreateSpriteVisual()?;
        div.SetBrush(&gfx.compositor.CreateColorBrushWithColor(Color {
            A: if dark_ink { 36 } else { 42 },
            R: if dark_ink { 24 } else { 255 },
            G: if dark_ink { 28 } else { 255 },
            B: if dark_ink { 36 } else { 255 },
        })?)?;
        div.SetSize(Vector2::new((cw - 14.0 * u).max(8.0), (1.0 * u).max(1.0)))?;
        div.SetOffset(Vector3::new(pad + 7.0 * u, pad + top_band.round(), 0.0))?;
        container.Children()?.InsertAtTop(&div)?;

        let date_b = gfx.text_brush_fitted(
            &model.date_short,
            u,
            9.5,
            false,
            ink,
            (cw - 8.0 * u).max(8.0),
        )?;
        let dx = pad + ((cw - date_b.width) * 0.5).max(0.0);
        let dy = pad + top_band + ((ch - top_band - date_b.height) * 0.5).max(1.0);
        add_label(gfx, &container, date_b, dx, dy, 0.72)?;
    } else {
        let u = (ch / 48.0).max(0.4);
        let max_w = (cw - 16.0 * u).max(12.0);
        let time_b = gfx.text_brush_fitted(&model.time, u, 18.0, true, ink, max_w)?;
        let date_b = gfx.text_brush_fitted(&model.date_full, u, 10.5, false, ink, max_w)?;
        let gap = 1.5 * u;
        let time_h = time_b.height;
        let group_h = time_h + gap + date_b.height;
        let top_y = pad + ((ch - group_h) * 0.5).max(1.0);
        let tx = pad + ((cw - time_b.width) * 0.5).max(0.0);
        let dx = pad + ((cw - date_b.width) * 0.5).max(0.0);
        add_label(gfx, &container, time_b, tx, top_y, 0.97)?;
        add_label(gfx, &container, date_b, dx, top_y + time_h + gap, 0.70)?;
    }

    Ok(container)
}

fn create(r: RECT) -> Result<HWND> {
    static CLASS: OnceLock<()> = OnceLock::new();
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = w!("MuelleDockClock");
        CLASS.get_or_init(|| {
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(procedure),
                hInstance: instance.into(),
                lpszClassName: class,
                ..Default::default()
            });
        });
        let hwnd = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class,
            w!("Clock"),
            WS_POPUP,
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            None,
            None,
            Some(instance.into()),
            None,
        )?;
        // Required on Windows 11 so HostBackdropBrush samples the desktop wallpaper
        // identically to the main Dock bar instead of falling back to black.
        let enable = BOOL::from(true);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_HOSTBACKDROPBRUSH,
            (&raw const enable).cast(),
            size_of::<BOOL>() as u32,
        );
        // Suppress default DWM window outline so the clock rim matches the Dock glass rim cleanly.
        let border_none = COLORREF(0xffff_fffe);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&raw const border_none).cast(),
            size_of::<COLORREF>() as u32,
        );
        Ok(hwnd)
    }
}

unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE => unsafe {
            if GetWindowLongPtrW(hwnd, GWLP_USERDATA) & 1 == 0 {
                let mut tracked = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                if TrackMouseEvent(&mut tracked).is_ok() {
                    SetWindowLongPtrW(
                        hwnd,
                        GWLP_USERDATA,
                        GetWindowLongPtrW(hwnd, GWLP_USERDATA) | 1,
                    );
                    crate::app::dock_clock_signal(hwnd, 1);
                }
            }
        },
        WM_MOUSELEAVE => unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            crate::app::dock_clock_signal(hwnd, 0);
        },
        WM_LBUTTONDOWN | WM_RBUTTONDOWN => unsafe {
            let bit = if msg == WM_LBUTTONDOWN { 2 } else { 4 };
            SetWindowLongPtrW(
                hwnd,
                GWLP_USERDATA,
                GetWindowLongPtrW(hwnd, GWLP_USERDATA) | bit,
            );
        },
        WM_LBUTTONUP | WM_RBUTTONUP => unsafe {
            let bit = if msg == WM_LBUTTONUP { 2 } else { 4 };
            let flags = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, flags & !bit);
            if flags & bit != 0 {
                crate::app::dock_clock_signal(hwnd, if bit == 2 { 2 } else { 3 });
            }
        },
        WM_SETCURSOR => {
            unsafe {
                if let Ok(cursor) = LoadCursorW(None, IDC_HAND) {
                    SetCursor(Some(cursor));
                }
            }
            return LRESULT(1);
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::appearance::{Look, Material};

    #[test]
    fn dock_style_tracks_background_opacity_radius_and_ink_luminance() {
        let dark_glass = DockStyle {
            look: Look {
                material: Material::LiquidGlass,
                light: false,
                glass: true,
            },
            corner_radius_px: 20.0,
            glass_opacity: 0.75,
            hiding_bg: None,
            hiding_opacity: None,
        };
        assert!(!dark_glass.prefers_dark_ink());
        assert_eq!(dark_glass.corner_radius(64.0, 1.5), 30.0);

        let bright_custom = DockStyle {
            hiding_bg: Some([245, 248, 250]),
            hiding_opacity: Some(80),
            ..dark_glass
        };
        assert!(bright_custom.prefers_dark_ink());
        assert_eq!(bright_custom.theme().group_style().fill.R, 245);

        let faint_custom = DockStyle {
            hiding_bg: Some([245, 248, 250]),
            hiding_opacity: Some(15),
            ..dark_glass
        };
        assert!(!faint_custom.prefers_dark_ink());
    }
}
