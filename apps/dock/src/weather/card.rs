use super::{Placement, WidgetAnchor};
use crate::{
    gfx::{Gfx, Ink, LabelBrush, WeatherGlyph},
    scene::DockStyle,
};
use anyhow::Result;
use std::sync::OnceLock;
use windows::{
    UI::{
        Color,
        Composition::{CompositionSurfaceBrush, ContainerVisual, Desktop::DesktopWindowTarget},
    },
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Dwm::{DWMWA_USE_HOSTBACKDROPBRUSH, DwmSetWindowAttribute},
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
const WM_MOUSELEAVE: u32 = 0x02A3; // Not exported by this Windows metadata version.

#[derive(Clone, Copy, PartialEq)]
pub struct Key {
    pub placement: Placement,
    pub screen: RECT,
    pub style: DockStyle,
    pub scale: f32,
    pub revision: u64,
    pub language: muelle_config::Language,
    pub temperature_unit: muelle_config::WeatherTemperatureUnit,
}

impl Key {
    pub fn visible_bounds(self) -> Option<RECT> {
        Self::intersect(self.placement.bounds, self.screen)
    }
    fn intersect(r: RECT, screen: RECT) -> Option<RECT> {
        let visible = RECT {
            left: r.left.max(screen.left),
            top: r.top.max(screen.top),
            right: r.right.min(screen.right),
            bottom: r.bottom.min(screen.bottom),
        };
        (visible.left < visible.right && visible.top < visible.bottom).then_some(visible)
    }
    #[cfg(test)]
    pub(crate) fn scaled_bounds(bounds: RECT, scale: f32) -> RECT {
        Self::scaled_bounds_for_anchor(
            bounds,
            scale,
            muelle_core::frame::DockEdge::Bottom,
            WidgetAnchor::Center,
        )
    }

    #[cfg(test)]
    pub(crate) fn scaled_bounds_anchored(bounds: RECT, scale: f32, anchor_left: bool) -> RECT {
        Self::scaled_bounds_for_anchor(
            bounds,
            scale,
            muelle_core::frame::DockEdge::Bottom,
            if anchor_left {
                WidgetAnchor::Start
            } else {
                WidgetAnchor::Center
            },
        )
    }

    pub(crate) const fn effective_scale(edge: muelle_core::frame::DockEdge, scale: f32) -> f32 {
        let cap = if edge.is_vertical() { 1.06 } else { 1.08 };
        if !scale.is_finite() || scale < 1.0 {
            1.0
        } else if scale > cap {
            cap
        } else {
            scale
        }
    }

    pub(crate) fn scaled_bounds_for_anchor(
        bounds: RECT,
        scale: f32,
        edge: muelle_core::frame::DockEdge,
        anchor: WidgetAnchor,
    ) -> RECT {
        if (scale - 1.0).abs() <= 0.0005 {
            return bounds;
        }
        let w = (bounds.right - bounds.left) as f32;
        let h = (bounds.bottom - bounds.top) as f32;
        let nw = (w * scale).round() as i32;
        let nh = (h * scale).round() as i32;
        let left = match edge {
            muelle_core::frame::DockEdge::Left | muelle_core::frame::DockEdge::Right => {
                // Keep side-dock pills centered horizontally so margins stay inside the glass rim.
                bounds.left - (nw - (bounds.right - bounds.left)) / 2
            }
            muelle_core::frame::DockEdge::Bottom => match anchor {
                WidgetAnchor::Start => bounds.left,
                WidgetAnchor::End => bounds.right - nw,
                WidgetAnchor::Center => bounds.left - (nw - (bounds.right - bounds.left)) / 2,
            },
        };
        let top = if edge.is_vertical() {
            match anchor {
                WidgetAnchor::Start => bounds.top,
                WidgetAnchor::End => bounds.bottom - nh,
                WidgetAnchor::Center => bounds.top - (nh - (bounds.bottom - bounds.top)) / 2,
            }
        } else {
            bounds.top - (nh - (bounds.bottom - bounds.top)) / 2
        };
        RECT {
            left,
            top,
            right: left + nw,
            bottom: top + nh,
        }
    }

    pub(crate) fn hover_bounds_for(placement: Placement, screen: RECT, scale: f32) -> RECT {
        let eff = Self::effective_scale(placement.edge, scale);
        let mut r =
            Self::scaled_bounds_for_anchor(placement.bounds, eff, placement.edge, placement.anchor);
        let sw = r.right - r.left;
        let sh = r.bottom - r.top;
        if r.right > screen.right {
            r.right = screen.right;
            r.left = (r.right - sw).max(screen.left);
        }
        if r.bottom > screen.bottom {
            r.bottom = screen.bottom;
            r.top = (r.bottom - sh).max(screen.top);
        }
        if r.left < screen.left {
            r.left = screen.left;
            r.right = (r.left + sw).min(screen.right);
        }
        if r.top < screen.top {
            r.top = screen.top;
            r.bottom = (r.top + sh).min(screen.bottom);
        }
        r
    }

    fn hover_bounds(key: Key, scale: f32) -> RECT {
        Self::hover_bounds_for(key.placement, key.screen, scale)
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
            && (!self.placement.standalone || self.style == other.style)
            && self.scale == other.scale
            && self.revision == other.revision
            && self.language == other.language
            && self.temperature_unit == other.temperature_unit
    }
}

pub struct Model {
    pub degrees: String,
    pub title: String,
    pub subtitle: String,
    pub glyph: WeatherGlyph,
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
            .ok_or_else(|| anyhow::anyhow!("weather outside monitor"))?;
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
        view.caption(key, model)?;
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        Ok(view)
    }

    pub fn update(&mut self, gfx: &Gfx, key: Key, model: &Model) -> Result<()> {
        if !self.key.same_surface(key) {
            let previous = self.target.Root()?.cast()?;
            self.target.SetRoot(&surface(gfx, key, model)?)?;
            super::close_tree(&previous);
            self.key = key;
            self.apply_hover_transform()?;
        }
        if self.key.revision != key.revision
            || self.key.language != key.language
            || self.key.temperature_unit != key.temperature_unit
        {
            self.caption(key, model)?;
        }
        self.reposition(key)
    }

    /// Smoothly updates hover zoom (`1.0..=1.25`) around center via GPU Composition
    /// without re-rasterizing text or art.
    pub fn set_hover_scale(&mut self, scale: f32) -> Result<()> {
        let clamped = scale.clamp(1.0, 1.3);
        if (self.hover_scale - clamped).abs() <= 0.0005 {
            return Ok(());
        }
        self.hover_scale = clamped;
        self.apply_hover_transform()
    }

    /// Only translate the retained window during the Dock's existing animation.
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
        let eff = Key::effective_scale(self.key.placement.edge, self.hover_scale);
        let scaled = Key::hover_bounds(self.key, eff);
        let r = Key::intersect(scaled, self.key.screen)
            .ok_or_else(|| anyhow::anyhow!("weather outside monitor"))?;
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
        let eff = Key::effective_scale(key.placement.edge, self.hover_scale);
        let scaled = Key::hover_bounds(key, eff);
        let visible = Key::intersect(scaled, key.screen)
            .ok_or_else(|| anyhow::anyhow!("weather outside monitor"))?;
        let base_w = (full.right - full.left).max(1) as f32;
        let base_h = (full.bottom - full.top).max(1) as f32;
        self.target.Root()?.SetOffset(Vector3::new(
            (scaled.left - visible.left) as f32 + base_w * (eff - 1.0) * 0.5,
            (scaled.top - visible.top) as f32 + base_h * (eff - 1.0) * 0.5,
            0.0,
        ))?;
        Ok(())
    }
    fn caption(&self, key: Key, model: &Model) -> Result<()> {
        unsafe {
            SetWindowTextW(
                self.hwnd,
                &HSTRING::from(format!(
                    "{}{} · {} · {}",
                    model.degrees.trim_end_matches('°'),
                    if model.degrees == "—" {
                        ""
                    } else {
                        key.temperature_unit.symbol()
                    },
                    model.title,
                    model.subtitle
                )),
            )?;
        }
        Ok(())
    }
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }
    pub fn track_after_menu(&self, inside: bool) -> bool {
        // A modal menu held capture. Re-arm leave tracking once after it closes,
        // so a stationary pointer does not either hide or pin the Dock forever.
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
        // The Dock's larger invisible magnification window must not sit over
        // this card's input. Only called with existing Dock placement work.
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

#[cfg(test)]
mod hover_tests {
    use super::*;

    #[test]
    fn weather_hover_scaled_bounds_expands_symmetrically_without_drift() {
        let base = RECT {
            left: 1000,
            top: 900,
            right: 1220,
            bottom: 948,
        };
        assert_eq!(Key::scaled_bounds(base, 1.0), base);
        let zoomed = Key::scaled_bounds(base, 1.1);
        assert_eq!(zoomed.right - zoomed.left, 242);
        assert_eq!(zoomed.bottom - zoomed.top, 53);
        let center_base_x = (base.left + base.right) / 2;
        let center_zoom_x = (zoomed.left + zoomed.right) / 2;
        assert!((center_base_x - center_zoom_x).abs() <= 1);

        let anchored = Key::scaled_bounds_anchored(base, 1.08, true);
        assert_eq!(anchored.left, base.left);
        assert!(anchored.right > base.right);

        let vertical = RECT {
            left: 1864,
            top: 800,
            right: 1912,
            bottom: 906,
        };
        let left_hover = Key::scaled_bounds_for_anchor(
            vertical,
            1.06,
            muelle_core::frame::DockEdge::Left,
            WidgetAnchor::Start,
        );
        assert!(left_hover.left <= vertical.left && left_hover.right >= vertical.right);
        assert_eq!(left_hover.top, vertical.top);
        assert!(left_hover.bottom > vertical.bottom);

        let right_hover = Key::scaled_bounds_for_anchor(
            vertical,
            1.06,
            muelle_core::frame::DockEdge::Right,
            WidgetAnchor::Start,
        );
        assert!(right_hover.left <= vertical.left && right_hover.right >= vertical.right);
        assert_eq!(right_hover.top, vertical.top);
        assert!(right_hover.bottom > vertical.bottom);

        let end_bottom = Key::scaled_bounds_for_anchor(
            base,
            1.08,
            muelle_core::frame::DockEdge::Bottom,
            WidgetAnchor::End,
        );
        assert_eq!(end_bottom.right, base.right);
        assert!(end_bottom.left < base.left);

        let end_vert = Key::scaled_bounds_for_anchor(
            vertical,
            1.06,
            muelle_core::frame::DockEdge::Left,
            WidgetAnchor::End,
        );
        assert_eq!(end_vert.bottom, vertical.bottom);
        assert!(end_vert.top < vertical.top);
    }
}

impl Drop for Card {
    fn drop(&mut self) {
        let previous = self
            .target
            .Root()
            .and_then(|v| v.cast::<ContainerVisual>())
            .ok();
        let _ = self
            .target
            .SetRoot(None::<&windows::UI::Composition::Visual>);
        let _ = self.target.Close();
        if let Some(root) = previous {
            super::close_tree(&root);
        }
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn add(
    gfx: &Gfx,
    root: &ContainerVisual,
    brush: &CompositionSurfaceBrush,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
) -> Result<()> {
    let sprite = gfx.compositor.CreateSpriteVisual()?;
    sprite.SetBrush(brush)?;
    sprite.SetSize(Vector2::new(w, h))?;
    sprite.SetOffset(Vector3::new(x, y, 0.0))?;
    root.Children()?.InsertAtTop(&sprite)?;
    Ok(())
}
fn label(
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

fn surface(gfx: &Gfx, key: Key, model: &Model) -> Result<ContainerVisual> {
    let r = key.placement.bounds;
    let (outer_w, outer_h) = ((r.right - r.left) as f32, (r.bottom - r.top) as f32);
    let container = gfx.compositor.CreateContainerVisual()?;
    container.SetSize(Vector2::new(outer_w, outer_h))?;
    let pad = if key.placement.standalone {
        (9.0 * key.scale).min(outer_w.min(outer_h) * 0.22)
    } else {
        0.0
    };
    if key.placement.standalone {
        let outer_radius = key.style.corner_radius(outer_h.min(outer_w), key.scale);
        let pod = key.style.theme().dock_capsule(
            gfx,
            Vector2::new(outer_w, outer_h),
            outer_radius,
            key.scale,
            key.placement.edge,
        )?;
        container.Children()?.InsertAtTop(&pod)?;
    }
    let width = (outer_w - 2.0 * pad).max(1.0);
    let height = (outer_h - 2.0 * pad).max(1.0);
    let root = gfx.compositor.CreateContainerVisual()?;
    root.SetSize(Vector2::new(width, height))?;
    root.SetOffset(Vector3::new(pad, pad, 0.0))?;
    let radius = (height.min(width) * 0.28).min(18.0 * key.scale);
    let round = gfx.compositor.CreateRoundedRectangleGeometry()?;
    round.SetSize(Vector2::new(width, height))?;
    round.SetCornerRadius(Vector2::new(radius, radius))?;
    root.SetClip(&gfx.compositor.CreateGeometricClipWithGeometry(&round)?)?;
    // A deliberate opaque blue weather tile inside the Dock's chosen glass:
    // one static gradient, no extra backdrop, capture, shaders or animation.
    let tint = gfx.compositor.CreateLinearGradientBrush()?;
    tint.SetStartPoint(Vector2::new(0.0, 0.0))?;
    tint.SetEndPoint(Vector2::new(1.0, 1.0))?;
    let night = matches!(model.glyph, WeatherGlyph::Moon | WeatherGlyph::NightCloud);
    let colors = if night {
        [(0.0, (54, 105, 174)), (1.0, (28, 53, 112))]
    } else {
        [(0.0, (81, 174, 233)), (1.0, (39, 112, 211))]
    };
    for (at, (red, green, blue)) in colors {
        tint.ColorStops()?
            .Append(&gfx.compositor.CreateColorGradientStopWithOffsetAndColor(
                at,
                Color {
                    A: 255,
                    R: red,
                    G: green,
                    B: blue,
                },
            )?)?;
    }
    let sky = gfx.compositor.CreateSpriteVisual()?;
    sky.SetSize(Vector2::new(width, height))?;
    sky.SetBrush(&tint)?;
    root.Children()?.InsertAtTop(&sky)?;
    if key.placement.compact {
        // Side docks frame Meteocons artwork cleanly above a hairline and bold degrees.
        let u = width / 48.0;
        let top_band = height * 0.54;
        let side = (width * 0.68).min(top_band * 0.80);
        let icon = gfx.weather_icon(model.glyph, side / 40.0)?;
        add(
            gfx,
            &root,
            &icon,
            (width - side) * 0.5,
            ((top_band - side) * 0.5).max(3.0 * u),
            side,
            side,
        )?;
        let div = gfx.compositor.CreateSpriteVisual()?;
        div.SetBrush(&gfx.compositor.CreateColorBrushWithColor(Color {
            A: 42,
            R: 255,
            G: 255,
            B: 255,
        })?)?;
        div.SetSize(Vector2::new(
            (width - 16.0 * u).max(8.0),
            (1.0 * u).max(1.0),
        ))?;
        div.SetOffset(Vector3::new(8.0 * u, top_band.round(), 0.0))?;
        root.Children()?.InsertAtTop(&div)?;
        let degrees = gfx.text_brush_fitted(
            &model.degrees,
            u,
            16.5,
            true,
            Ink::Light,
            (width - 10.0 * u).max(1.0),
        )?;
        let bottom_band = height - top_band;
        let x = ((width - degrees.width) / 2.0).max(0.0);
        let deg_top = top_band + ((bottom_band - degrees.height) * 0.5).max(2.0 * u);
        label(gfx, &root, degrees, x, deg_top, 1.0)?;
    } else {
        let u = height / 48.0;
        let side = height * 0.84;
        let icon_x = width - side - 7.0 * u;
        let degrees_x = (icon_x - 62.0 * u).max(width - 110.0 * u);
        let text_width = (degrees_x - 21.0 * u).max(1.0);
        label(
            gfx,
            &root,
            gfx.text_brush_fitted(&model.title, u, 11.5, true, Ink::Light, text_width)?,
            13.0 * u,
            7.0 * u,
            1.0,
        )?;
        label(
            gfx,
            &root,
            gfx.text_brush_fitted(&model.subtitle, u, 10.5, false, Ink::Light, text_width)?,
            13.0 * u,
            26.5 * u,
            0.84,
        )?;
        let font = match model.degrees.chars().count() {
            5.. => 22.0,
            4 => 28.0,
            _ => 34.0,
        };
        let degrees =
            gfx.text_brush_fitted(&model.degrees, u, font, false, Ink::Light, 58.0 * u)?;
        let y = ((height - degrees.height) / 2.0).max(0.0);
        label(gfx, &root, degrees, degrees_x, y, 1.0)?;
        let icon = gfx.weather_icon(model.glyph, side / 40.0)?;
        add(gfx, &root, &icon, icon_x, (height - side) * 0.5, side, side)?;
    }
    // Crisp specular glass rim inside the Weather card boundary.
    let rim_geo = gfx.compositor.CreateRoundedRectangleGeometry()?;
    rim_geo.SetOffset(Vector2::new(0.5, 0.5))?;
    rim_geo.SetSize(Vector2::new(
        (width - 1.0).max(1.0),
        (height - 1.0).max(1.0),
    ))?;
    rim_geo.SetCornerRadius(Vector2::new(radius, radius))?;
    let rim_shape = gfx.compositor.CreateSpriteShapeWithGeometry(&rim_geo)?;
    rim_shape.SetStrokeBrush(&gfx.compositor.CreateColorBrushWithColor(Color {
        A: 48,
        R: 255,
        G: 255,
        B: 255,
    })?)?;
    rim_shape.SetStrokeThickness(1.0)?;
    let rim = gfx.compositor.CreateShapeVisual()?;
    rim.SetSize(Vector2::new(width, height))?;
    rim.Shapes()?.Append(&rim_shape)?;
    root.Children()?.InsertAtTop(&rim)?;
    if key.placement.standalone {
        container.Children()?.InsertAtTop(&root)?;
        Ok(container)
    } else {
        Ok(root)
    }
}

fn create(r: RECT) -> Result<HWND> {
    static CLASS: OnceLock<()> = OnceLock::new();
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = w!("MuelleWeather");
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
            w!("Weather"),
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
        crate::menu::apply_popup_frame(hwnd);
        let enable = BOOL::from(true);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_HOSTBACKDROPBRUSH,
            (&raw const enable).cast(),
            size_of::<BOOL>() as u32,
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
                    crate::app::weather_signal(hwnd, 1);
                }
            }
        },
        WM_MOUSELEAVE => unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            crate::app::weather_signal(hwnd, 0);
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
            // An outside click can dismiss the popup on button-down. Its
            // later release over the card must not immediately reopen it.
            if flags & bit != 0 {
                crate::app::weather_signal(hwnd, if bit == 2 { 2 } else { 3 });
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
    use windows::{
        UI::Composition::{CompositionBackdropBrush, SpriteVisual},
        Win32::{
            Foundation::RECT,
            System::WinRT::{
                CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
                DispatcherQueueOptions,
            },
            UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowRect, IsWindow},
        },
    };

    fn backdrops(root: &ContainerVisual) -> Result<usize> {
        let mut count = 0;
        if let Ok(sprite) = root.cast::<SpriteVisual>()
            && let Ok(brush) = sprite.Brush()
            && brush.cast::<CompositionBackdropBrush>().is_ok()
        {
            count += 1;
        }
        for visual in root.Children()? {
            if let Ok(child) = visual.cast::<ContainerVisual>() {
                count += backdrops(&child)?;
            }
        }
        Ok(count)
    }

    #[test]
    #[ignore = "Offscreen weather cards only; no location, network, real Dock or focus changes"]
    fn native_weather_cards_retain_windows_clip_the_sky_and_bound_materials() -> Result<()> {
        let _queue = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })?
        };
        let gfx = Gfx::new()?;
        for scale in [1.0, 1.25, 1.5, 2.0] {
            for material in Material::ALL {
                for light in [false, true] {
                    for glass in [false, true] {
                        for compact in [false, true] {
                            let width = if compact { 48.0 } else { 220.8 };
                            let height = if compact { 105.6 } else { 48.0 };
                            let bounds = RECT {
                                left: -32000,
                                top: -32000,
                                right: -32000 + (width * scale) as i32,
                                bottom: -32000 + (height * scale) as i32,
                            };
                            let key = Key {
                                placement: Placement {
                                    bounds,
                                    compact,
                                    edge: if compact {
                                        muelle_core::frame::DockEdge::Left
                                    } else {
                                        muelle_core::frame::DockEdge::Bottom
                                    },
                                    anchor: WidgetAnchor::Start,
                                    standalone: false,
                                },
                                screen: RECT {
                                    left: -33000,
                                    top: -33000,
                                    right: -30000,
                                    bottom: -30000,
                                },
                                style: DockStyle::from_look(Look {
                                    material,
                                    light,
                                    glass,
                                }),
                                scale,
                                revision: 0,
                                language: muelle_config::Language::Es,
                                temperature_unit: Default::default(),
                            };
                            let model = Model {
                                degrees: "-100°".into(),
                                title: "Parcialmente nublado".into(),
                                subtitle: "Ubicación actual".into(),
                                glyph: WeatherGlyph::PartlyCloudy,
                            };
                            let mut card = Card::new(&gfx, key, &model)?;
                            let hwnd = card.hwnd();
                            assert_ne!(
                                unsafe { GetForegroundWindow() },
                                hwnd,
                                "the non-activating card must not take focus"
                            );
                            let root: ContainerVisual = card.target.Root()?.cast()?;
                            assert_eq!(backdrops(&root)?, 0, "the blue tile adds no backdrop");
                            assert!(root.Clip().is_ok());
                            // The weather illustration deliberately bleeds past
                            // the right edge; the root's rounded clip bounds it.
                            let retained = root.clone();
                            let moved = Key {
                                placement: Placement {
                                    bounds: RECT {
                                        left: bounds.left + 1,
                                        right: bounds.right + 1,
                                        ..bounds
                                    },
                                    compact,
                                    edge: key.placement.edge,
                                    anchor: WidgetAnchor::Center,
                                    standalone: false,
                                },
                                ..key
                            };
                            card.update(&gfx, moved, &model)?;
                            assert!(
                                card.target.Root()?
                                    == retained.cast::<windows::UI::Composition::Visual>()?,
                                "moving the Dock must not rasterize weather text or art"
                            );
                            let clipped = Key {
                                screen: RECT {
                                    left: bounds.left + 10,
                                    ..key.screen
                                },
                                ..key
                            };
                            card.update(&gfx, clipped, &model)?;
                            let mut native_bounds = RECT::default();
                            unsafe { GetWindowRect(hwnd, &mut native_bounds)? };
                            assert_eq!(
                                Some(native_bounds),
                                clipped.visible_bounds(),
                                "the input window must not leak onto an adjacent monitor"
                            );
                            assert_eq!(card.target.Root()?.Offset()?.X, -10.0);
                            assert!(
                                card.target.Root()?
                                    == retained.cast::<windows::UI::Composition::Visual>()?
                            );
                            card.update(
                                &gfx,
                                Key { revision: 1, ..key },
                                &Model {
                                    degrees: "17°".into(),
                                    title: "Clear".into(),
                                    subtitle: "Current location".into(),
                                    glyph: WeatherGlyph::Sun,
                                },
                            )?;
                            assert_eq!(
                                card.hwnd(),
                                hwnd,
                                "a data update must keep the input window"
                            );
                            assert!(unsafe { IsWindow(Some(hwnd)) }.as_bool());
                            assert_ne!(
                                unsafe { GetForegroundWindow() },
                                hwnd,
                                "updating or moving the card must not take focus"
                            );
                            drop(card);
                            assert!(!unsafe { IsWindow(Some(hwnd)) }.as_bool());
                        }
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn weather_hover_scaled_bounds_expands_symmetrically_without_drift() {
        let base = RECT {
            left: 1000,
            top: 900,
            right: 1220,
            bottom: 948,
        };
        assert_eq!(Key::scaled_bounds(base, 1.0), base);
        let zoomed = Key::scaled_bounds(base, 1.1);
        assert_eq!(zoomed.right - zoomed.left, 242);
        assert_eq!(zoomed.bottom - zoomed.top, 53);
        let center_base_x = (base.left + base.right) / 2;
        let center_zoom_x = (zoomed.left + zoomed.right) / 2;
        assert!((center_base_x - center_zoom_x).abs() <= 1);

        let anchored = Key::scaled_bounds_anchored(base, 1.08, true);
        assert_eq!(anchored.left, base.left);
        assert!(anchored.right > base.right);

        let vertical = RECT {
            left: 1864,
            top: 800,
            right: 1912,
            bottom: 906,
        };
        let left_hover = Key::scaled_bounds_for_anchor(
            vertical,
            1.06,
            muelle_core::frame::DockEdge::Left,
            WidgetAnchor::Start,
        );
        assert!(left_hover.left <= vertical.left && left_hover.right >= vertical.right);
        assert_eq!(left_hover.top, vertical.top);
        assert!(left_hover.bottom > vertical.bottom);

        let right_hover = Key::scaled_bounds_for_anchor(
            vertical,
            1.06,
            muelle_core::frame::DockEdge::Right,
            WidgetAnchor::Start,
        );
        assert!(right_hover.left <= vertical.left && right_hover.right >= vertical.right);
        assert_eq!(right_hover.top, vertical.top);
        assert!(right_hover.bottom > vertical.bottom);

        let end_bottom = Key::scaled_bounds_for_anchor(
            base,
            1.08,
            muelle_core::frame::DockEdge::Bottom,
            WidgetAnchor::End,
        );
        assert_eq!(end_bottom.right, base.right);
        assert!(end_bottom.left < base.left);

        let end_vert = Key::scaled_bounds_for_anchor(
            vertical,
            1.06,
            muelle_core::frame::DockEdge::Left,
            WidgetAnchor::End,
        );
        assert_eq!(end_vert.bottom, vertical.bottom);
        assert!(end_vert.top < vertical.top);
    }
}
