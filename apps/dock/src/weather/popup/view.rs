//! Retained Composition UI for the redesigned Weather Forecast popup.
//! Separates the outer frosted glass frame (`root`) from the animated inner
//! `content` container so switching days/hours glides smoothly with zero flash.

use super::{Context, data::Data, layout::Layout, text};
use crate::{
    gfx::{Gfx, Ink, WeatherGlyph},
    scene::Theme,
};
use anyhow::Result;
use muelle_shell::system::{accent_color, animations_enabled};
use windows::{
    Foundation::TimeSpan,
    UI::{
        Color,
        Composition::{
            AnimationIterationBehavior, CompositionMappingMode, CompositionSurfaceBrush,
            ContainerVisual,
        },
    },
    core::{Interface, h},
};
use windows_numerics::{Vector2, Vector3};

pub struct View {
    pub root: ContainerVisual,
    pub content: ContainerVisual,
}

impl Drop for View {
    fn drop(&mut self) {
        crate::weather::close_tree(&self.root);
    }
}

struct Painter<'a> {
    gfx: &'a Gfx,
    root: &'a ContainerVisual,
    scale: f32,
    ink: Ink,
    icons: Vec<(WeatherGlyph, CompositionSurfaceBrush)>,
}

impl Painter<'_> {
    fn label(&self, b: crate::gfx::LabelBrush, x: f32, y: f32, opacity: f32) -> Result<()> {
        let sprite = self.gfx.compositor.CreateSpriteVisual()?;
        sprite.SetBrush(&b.brush)?;
        sprite.SetSize(Vector2::new(b.width, b.height))?;
        sprite.SetOffset(Vector3::new(x * self.scale, y * self.scale, 0.0))?;
        sprite.SetOpacity(opacity)?;
        self.root.Children()?.InsertAtTop(&sprite)?;
        Ok(())
    }

    fn text(
        &self,
        text: &str,
        position: (f32, f32),
        width: f32,
        font: f32,
        bold: bool,
        opacity: f32,
    ) -> Result<()> {
        self.text_with_ink(text, position, width, font, bold, self.ink, opacity)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Positioned typography helper requires font size, weight, ink override, and opacity"
    )]
    fn text_with_ink(
        &self,
        text: &str,
        position: (f32, f32),
        width: f32,
        font: f32,
        bold: bool,
        ink: Ink,
        opacity: f32,
    ) -> Result<()> {
        let (x, y) = position;
        let b =
            self.gfx
                .text_brush_fitted(text, self.scale, font, bold, ink, width * self.scale)?;
        self.label(b, x, y, opacity)
    }

    fn centered(
        &self,
        text: &str,
        position: (f32, f32),
        width: f32,
        font: f32,
        bold: bool,
        opacity: f32,
    ) -> Result<()> {
        let (center, y) = position;
        let b = self.gfx.text_brush_fitted(
            text,
            self.scale,
            font,
            bold,
            self.ink,
            width * self.scale,
        )?;
        let x = center - b.width / self.scale / 2.0;
        self.label(b, x, y, opacity)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Centered glyph helper takes box dimensions, glyph scale factor, and opacity"
    )]
    fn glyph(
        &self,
        glyph: char,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        factor: f32,
        opacity: f32,
    ) -> Result<()> {
        let b = self
            .gfx
            .glyph_brush(&[(glyph, factor)], self.scale, self.ink)?;
        let gx = x + (w - b.width / self.scale) * 0.5;
        let gy = y + (h - b.height / self.scale) * 0.5;
        self.label(b, gx, gy, opacity)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Rounded shape painter takes rectangle geometry, radius, fill, and optional border color"
    )]
    fn rounded(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        fill: Color,
        border: Option<Color>,
    ) -> Result<()> {
        let c = &self.gfx.compositor;
        let rect = c.CreateRoundedRectangleGeometry()?;
        let inset = if border.is_some() { 0.5 } else { 0.0 };
        rect.SetOffset(Vector2::new(inset, inset))?;
        rect.SetSize(Vector2::new(
            (w * self.scale - inset * 2.0).max(0.0),
            (h * self.scale - inset * 2.0).max(0.0),
        ))?;
        let r = (radius * self.scale)
            .min(w * self.scale * 0.5)
            .min(h * self.scale * 0.5);
        rect.SetCornerRadius(Vector2::new(r, r))?;
        let shape = c.CreateSpriteShapeWithGeometry(&rect)?;
        shape.SetFillBrush(&c.CreateColorBrushWithColor(fill)?)?;
        if let Some(stroke) = border {
            shape.SetStrokeBrush(&c.CreateColorBrushWithColor(stroke)?)?;
            shape.SetStrokeThickness(1.0)?;
        }
        let visual = c.CreateShapeVisual()?;
        visual.SetSize(Vector2::new(w * self.scale, h * self.scale))?;
        visual.SetOffset(Vector3::new(x * self.scale, y * self.scale, 0.0))?;
        visual.Shapes()?.Append(&shape)?;
        self.root.Children()?.InsertAtTop(&visual)?;
        Ok(())
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Gradient rounded shape painter takes rectangle geometry, radius, stop colors, and optional border"
    )]
    fn rounded_gradient(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        start: Color,
        end: Color,
        border: Option<Color>,
    ) -> Result<()> {
        let c = &self.gfx.compositor;
        let rect = c.CreateRoundedRectangleGeometry()?;
        let inset = if border.is_some() { 0.5 } else { 0.0 };
        rect.SetOffset(Vector2::new(inset, inset))?;
        rect.SetSize(Vector2::new(
            (w * self.scale - inset * 2.0).max(0.0),
            (h * self.scale - inset * 2.0).max(0.0),
        ))?;
        let r = (radius * self.scale)
            .min(w * self.scale * 0.5)
            .min(h * self.scale * 0.5);
        rect.SetCornerRadius(Vector2::new(r, r))?;
        let brush = c.CreateLinearGradientBrush()?;
        brush.SetMappingMode(CompositionMappingMode::Relative)?;
        brush.SetStartPoint(Vector2::new(0.0, 0.0))?;
        brush.SetEndPoint(Vector2::new(1.0, 1.0))?;
        let stops = brush.ColorStops()?;
        stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(0.0, start)?)?;
        stops.Append(&c.CreateColorGradientStopWithOffsetAndColor(1.0, end)?)?;
        let shape = c.CreateSpriteShapeWithGeometry(&rect)?;
        shape.SetFillBrush(&brush)?;
        if let Some(stroke) = border {
            shape.SetStrokeBrush(&c.CreateColorBrushWithColor(stroke)?)?;
            shape.SetStrokeThickness(1.0)?;
        }
        let visual = c.CreateShapeVisual()?;
        visual.SetSize(Vector2::new(w * self.scale, h * self.scale))?;
        visual.SetOffset(Vector3::new(x * self.scale, y * self.scale, 0.0))?;
        visual.Shapes()?.Append(&shape)?;
        self.root.Children()?.InsertAtTop(&visual)?;
        Ok(())
    }

    fn icon(&mut self, glyph: WeatherGlyph, x: f32, y: f32, size: f32) -> Result<()> {
        let sprite = self.icon_sprite(glyph, x, y, size)?;
        self.root.Children()?.InsertAtTop(&sprite)?;
        Ok(())
    }

    fn icon_sprite(
        &mut self,
        glyph: WeatherGlyph,
        x: f32,
        y: f32,
        size: f32,
    ) -> Result<windows::UI::Composition::SpriteVisual> {
        let brush = match self.icons.iter().find(|(g, _)| *g == glyph) {
            Some((_, brush)) => brush.clone(),
            None => {
                let brush = self.gfx.weather_icon(glyph, 1.45 * self.scale)?;
                self.icons.push((glyph, brush.clone()));
                brush
            }
        };
        let sprite = self.gfx.compositor.CreateSpriteVisual()?;
        sprite.SetBrush(&brush)?;
        sprite.SetSize(Vector2::new(size * self.scale, size * self.scale))?;
        sprite.SetOffset(Vector3::new(x * self.scale, y * self.scale, 0.0))?;
        Ok(sprite)
    }
}

#[derive(Clone, Copy)]
struct LoopAnim {
    from: f32,
    mid: f32,
    to: f32,
    duration_ms: i64,
    delay_ms: i64,
    linear: bool,
}

fn loop_scalar_anim(
    c: &windows::UI::Composition::Compositor,
    visual: &windows::UI::Composition::Visual,
    prop: &windows::core::HSTRING,
    spec: LoopAnim,
) -> Result<()> {
    let anim = c.CreateScalarKeyFrameAnimation()?;
    anim.SetDuration(TimeSpan {
        Duration: spec.duration_ms * 10_000,
    })?;
    if spec.delay_ms > 0 {
        anim.SetDelayTime(TimeSpan {
            Duration: spec.delay_ms * 10_000,
        })?;
    }
    anim.SetIterationBehavior(AnimationIterationBehavior::Forever)?;
    if spec.linear {
        let lin = c.CreateLinearEasingFunction()?;
        anim.InsertKeyFrameWithEasingFunction(0.0, spec.from, &lin)?;
        anim.InsertKeyFrameWithEasingFunction(1.0, spec.to, &lin)?;
    } else {
        let ease =
            c.CreateCubicBezierEasingFunction(Vector2::new(0.42, 0.0), Vector2::new(0.58, 1.0))?;
        anim.InsertKeyFrameWithEasingFunction(0.0, spec.from, &ease)?;
        anim.InsertKeyFrameWithEasingFunction(0.5, spec.mid, &ease)?;
        anim.InsertKeyFrameWithEasingFunction(1.0, spec.to, &ease)?;
    }
    visual.StartAnimation(prop, &anim)?;
    Ok(())
}

fn add_hero_sky_effects(
    gfx: &Gfx,
    root: &ContainerVisual,
    s: f32,
    glyph: WeatherGlyph,
    light: bool,
) -> Result<()> {
    let animate = animations_enabled();
    if !animate && !matches!(glyph, WeatherGlyph::Moon | WeatherGlyph::NightCloud) {
        return Ok(());
    }
    let c = &gfx.compositor;
    let card_w = 380.0 * s;
    let card_h = 98.0 * s;
    let layer = c.CreateContainerVisual()?;
    layer.SetSize(Vector2::new(card_w, card_h))?;
    layer.SetOffset(Vector3::new(18.0 * s, 64.0 * s, 0.0))?;
    let clip_geo = c.CreateRoundedRectangleGeometry()?;
    clip_geo.SetSize(Vector2::new(card_w, card_h))?;
    clip_geo.SetCornerRadius(Vector2::new(16.0 * s, 16.0 * s))?;
    layer.SetClip(&c.CreateGeometricClipWithGeometry(&clip_geo)?)?;
    let children = layer.Children()?;

    let add_dot = |sz: f32, fill: Color| -> Result<windows::UI::Composition::SpriteVisual> {
        let geo = c.CreateEllipseGeometry()?;
        geo.SetRadius(Vector2::new(sz * 0.5, sz * 0.5))?;
        geo.SetCenter(Vector2::new(sz * 0.5, sz * 0.5))?;
        let shape = c.CreateSpriteShapeWithGeometry(&geo)?;
        shape.SetFillBrush(&c.CreateColorBrushWithColor(fill)?)?;
        let v = c.CreateShapeVisual()?;
        v.SetSize(Vector2::new(sz, sz))?;
        v.Shapes()?.Append(&shape)?;
        let container = c.CreateSpriteVisual()?;
        container.SetSize(Vector2::new(sz, sz))?;
        container.Children()?.InsertAtTop(&v)?;
        Ok(container)
    };

    match glyph {
        // Only crisp pinpoint stars in open night sky zones (never obscuring text or stat pills).
        WeatherGlyph::Moon | WeatherGlyph::NightCloud => {
            let star_color = if light {
                rgba(66, 98, 162, 165)
            } else {
                rgba(232, 244, 255, 190)
            };
            for (idx, (sx, sy, sz, dur)) in [
                (176.0, 14.0, 2.2, 2800),
                (204.0, 24.0, 1.8, 3400),
                (192.0, 82.0, 2.0, 3100),
                (160.0, 18.0, 1.6, 3800),
            ]
            .into_iter()
            .enumerate()
            {
                let star = add_dot(sz * s, star_color)?;
                star.SetOffset(Vector3::new(sx * s, sy * s, 0.0))?;
                children.InsertAtTop(&star)?;
                if animate {
                    let vis: windows::UI::Composition::Visual = star.cast()?;
                    let _ = loop_scalar_anim(
                        c,
                        &vis,
                        h!("Opacity"),
                        LoopAnim {
                            from: 0.25,
                            mid: 0.95,
                            to: 0.25,
                            duration_ms: dur,
                            delay_ms: (idx as i64) * 520,
                            linear: false,
                        },
                    );
                }
            }
        }
        WeatherGlyph::Rain | WeatherGlyph::Storm if animate => {
            for (idx, (rx, rw, rh, dur, delay)) in [
                (150.0, 1.3, 14.0, 920, 0),
                (178.0, 1.2, 12.0, 840, 240),
                (206.0, 1.3, 15.0, 960, 480),
                (224.0, 1.1, 12.0, 880, 160),
            ]
            .into_iter()
            .enumerate()
            {
                let drop_v = c.CreateSpriteVisual()?;
                drop_v.SetSize(Vector2::new(rw * s, rh * s))?;
                drop_v.SetBrush(&c.CreateColorBrushWithColor(rgba(
                    188,
                    226,
                    255,
                    if idx % 2 == 0 { 78 } else { 54 },
                ))?)?;
                drop_v.SetRotationAngleInDegrees(15.0)?;
                drop_v.SetOffset(Vector3::new(rx * s, -rh * s, 0.0))?;
                children.InsertAtTop(&drop_v)?;
                let vis: windows::UI::Composition::Visual = drop_v.cast()?;
                let _ = loop_scalar_anim(
                    c,
                    &vis,
                    h!("Offset.Y"),
                    LoopAnim {
                        from: -rh * s,
                        mid: card_h * 0.5,
                        to: card_h + 10.0 * s,
                        duration_ms: dur,
                        delay_ms: delay,
                        linear: true,
                    },
                );
                let _ = loop_scalar_anim(
                    c,
                    &vis,
                    h!("Offset.X"),
                    LoopAnim {
                        from: rx * s,
                        mid: (rx - 7.0) * s,
                        to: (rx - 14.0) * s,
                        duration_ms: dur,
                        delay_ms: delay,
                        linear: true,
                    },
                );
            }
        }
        WeatherGlyph::Snow if animate => {
            for (idx, (fx, sz, dur, delay)) in [
                (148.0, 3.0, 2800, 0),
                (174.0, 2.5, 3200, 620),
                (198.0, 3.2, 2600, 1240),
                (218.0, 2.4, 3000, 420),
            ]
            .into_iter()
            .enumerate()
            {
                let flake = add_dot(sz * s, rgba(244, 250, 255, 130))?;
                flake.SetOffset(Vector3::new(fx * s, -6.0 * s, 0.0))?;
                children.InsertAtTop(&flake)?;
                let vis: windows::UI::Composition::Visual = flake.cast()?;
                let _ = loop_scalar_anim(
                    c,
                    &vis,
                    h!("Offset.Y"),
                    LoopAnim {
                        from: -6.0 * s,
                        mid: card_h * 0.5,
                        to: card_h + 8.0 * s,
                        duration_ms: dur,
                        delay_ms: delay,
                        linear: true,
                    },
                );
                let sway = if idx % 2 == 0 { 6.0 } else { -6.0 };
                let _ = loop_scalar_anim(
                    c,
                    &vis,
                    h!("Offset.X"),
                    LoopAnim {
                        from: fx * s,
                        mid: (fx + sway) * s,
                        to: fx * s,
                        duration_ms: dur,
                        delay_ms: delay,
                        linear: false,
                    },
                );
            }
        }
        _ => {}
    }

    root.Children()?.InsertAtTop(&layer)?;
    Ok(())
}

fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
    Color {
        A: a,
        R: r,
        G: g,
        B: b,
    }
}

pub fn build(gfx: &Gfx, context: Context, layout: Layout, data: &Data) -> Result<View> {
    let s = layout.scale;
    let theme = Theme::for_popup_look(context.look);
    let root = theme.panel(
        gfx,
        Vector2::new(layout.width * s, layout.height * s),
        22.0 * s,
        s,
    )?;
    let content = build_content(gfx, context, layout, data, theme.light)?;
    root.Children()?.InsertAtTop(&content)?;
    Ok(View { root, content })
}

pub fn build_content(
    gfx: &Gfx,
    context: Context,
    layout: Layout,
    data: &Data,
    light: bool,
) -> Result<ContainerVisual> {
    let s = layout.scale;
    let content = gfx.compositor.CreateContainerVisual()?;
    content.SetSize(Vector2::new(layout.width * s, layout.height * s))?;
    let ink = if light { Ink::Dark } else { Ink::Light };
    let sys_accent = accent_color().unwrap_or(if light { [0, 103, 192] } else { [96, 205, 255] });
    let accent_soft = rgba(
        sys_accent[0],
        sys_accent[1],
        sys_accent[2],
        if light { 46 } else { 52 },
    );
    let accent_rim = rgba(
        sys_accent[0],
        sys_accent[1],
        sys_accent[2],
        if light { 130 } else { 150 },
    );
    let card_fill = if light {
        rgba(0, 0, 0, 12)
    } else {
        rgba(255, 255, 255, 16)
    };
    let card_border = if light {
        rgba(0, 0, 0, 20)
    } else {
        rgba(255, 255, 255, 28)
    };
    let (hero_start, hero_end) = match (data.glyph, light) {
        (WeatherGlyph::Moon | WeatherGlyph::NightCloud, true) => {
            (rgba(52, 82, 146, 46), rgba(32, 54, 108, 30))
        }
        (WeatherGlyph::Moon | WeatherGlyph::NightCloud, false) => {
            (rgba(28, 52, 104, 155), rgba(16, 30, 66, 130))
        }
        (WeatherGlyph::Cloud | WeatherGlyph::Fog, true) => {
            (rgba(74, 106, 148, 42), rgba(56, 82, 118, 28))
        }
        (WeatherGlyph::Cloud | WeatherGlyph::Fog, false) => {
            (rgba(48, 70, 98, 138), rgba(30, 44, 66, 118))
        }
        (WeatherGlyph::Rain | WeatherGlyph::Storm, true) => {
            (rgba(54, 92, 148, 46), rgba(38, 66, 116, 30))
        }
        (WeatherGlyph::Rain | WeatherGlyph::Storm, false) => {
            (rgba(30, 56, 98, 148), rgba(18, 34, 64, 128))
        }
        (WeatherGlyph::Snow, true) => (rgba(82, 136, 198, 44), rgba(58, 106, 166, 28)),
        (WeatherGlyph::Snow, false) => (rgba(46, 86, 138, 136), rgba(28, 58, 102, 116)),
        (_, true) => (rgba(46, 132, 224, 48), rgba(26, 98, 188, 30)),
        (_, false) => (rgba(32, 98, 178, 146), rgba(18, 62, 124, 124)),
    };
    let (hero_stat_fill, hero_stat_border) = if light {
        (rgba(255, 255, 255, 150), rgba(255, 255, 255, 210))
    } else {
        (rgba(255, 255, 255, 18), rgba(255, 255, 255, 34))
    };
    let pill_fill = if light {
        rgba(0, 0, 0, 18)
    } else {
        rgba(255, 255, 255, 26)
    };
    let bar_track = if light {
        rgba(0, 0, 0, 24)
    } else {
        rgba(255, 255, 255, 26)
    };

    let mut p = Painter {
        gfx,
        root: &content,
        scale: s,
        ink,
        icons: Vec::with_capacity(8),
    };
    let words = text::text(context.language);

    // 1. Header with title, live location badge, clickable °C/°F unit pill & Settings gear
    let title_clean = crate::weather::text::text(context.language).title;
    p.glyph('\u{E707}', 16.0, 15.0, 20.0, 20.0, 0.72, 0.72)?;
    p.text(title_clean, (38.0, 15.0), 180.0, 14.0, true, 0.96)?;
    let unit_label = context.temperature_unit.symbol();
    p.rounded(326.0, 14.0, 36.0, 24.0, 12.0, pill_fill, Some(card_border))?;
    p.centered(unit_label, (344.0, 17.0), 32.0, 11.5, true, 0.92)?;
    p.rounded(368.0, 14.0, 28.0, 24.0, 12.0, pill_fill, Some(card_border))?;
    p.glyph('\u{E713}', 368.0, 14.0, 28.0, 24.0, 0.75, 0.88)?;

    p.text(
        &data.location,
        (18.0, 39.0),
        if data.status.is_empty() { 380.0 } else { 220.0 },
        11.0,
        false,
        0.68,
    )?;
    if !data.status.is_empty() && context.has_data {
        p.text(data.status, (244.0, 40.0), 152.0, 10.0, false, 0.62)?;
    }

    // 2. Hero Current Weather Glass Card + crisp gradient + subtle ambient sky layer
    p.rounded_gradient(
        18.0,
        64.0,
        380.0,
        98.0,
        16.0,
        hero_start,
        hero_end,
        Some(card_border),
    )?;
    add_hero_sky_effects(gfx, &content, s, data.glyph, light)?;
    let hero_icon = p.icon_sprite(data.glyph, 28.0, 82.0, 62.0)?;
    if animations_enabled() {
        let icon_vis: windows::UI::Composition::Visual = hero_icon.cast()?;
        let _ = loop_scalar_anim(
            &gfx.compositor,
            &icon_vis,
            h!("Offset.Y"),
            LoopAnim {
                from: 80.5 * s,
                mid: 83.5 * s,
                to: 80.5 * s,
                duration_ms: 3400,
                delay_ms: 0,
                linear: false,
            },
        );
    }
    content.Children()?.InsertAtTop(&hero_icon)?;
    p.text(&data.degrees, (98.0, 72.0), 126.0, 38.0, false, 1.0)?;
    p.text(data.condition, (100.0, 123.0), 132.0, 12.5, true, 0.95)?;

    // Side-by-side wind & feels-like micro stat pills inside Hero card
    for (py, label, val) in [
        (74.0, words.wind, data.wind.as_str()),
        (116.0, words.feels, data.feels.as_str()),
    ] {
        p.rounded(
            238.0,
            py,
            146.0,
            36.0,
            10.0,
            hero_stat_fill,
            Some(hero_stat_border),
        )?;
        p.text(label, (248.0, py + 4.0), 126.0, 9.5, false, 0.68)?;
        p.text(val, (248.0, py + 17.0), 126.0, 11.5, true, 0.98)?;
    }

    if context.has_data {
        // 3. Next Hours section + pager controls + 6 glass pill columns
        p.text(&data.hourly_title, (18.0, 174.0), 200.0, 12.0, true, 0.92)?;
        for (x, arrow, enabled) in [
            (228.0, "‹", data.previous_hours),
            (258.0, "›", data.next_hours),
        ] {
            p.rounded(
                x,
                172.0,
                26.0,
                24.0,
                12.0,
                if enabled { pill_fill } else { card_fill },
                enabled.then_some(card_border),
            )?;
            p.centered(
                arrow,
                (x + 13.0, 172.0),
                22.0,
                17.0,
                false,
                if enabled { 0.94 } else { 0.28 },
            )?;
        }
        p.rounded(322.0, 173.0, 76.0, 22.0, 11.0, card_fill, None)?;
        p.centered(
            &format!("{} %", words.rain),
            (360.0, 176.0),
            68.0,
            10.0,
            false,
            0.70,
        )?;

        for (i, hour) in data.hours.iter().enumerate() {
            let x = 18.0 + i as f32 * 64.0;
            let (fill, rim) = if hour.selected {
                (accent_soft, Some(accent_rim))
            } else {
                (card_fill, Some(card_border))
            };
            p.rounded(x, 202.0, 60.0, 96.0, 14.0, fill, rim)?;
            p.centered(
                &hour.label,
                (x + 30.0, 209.0),
                54.0,
                10.0,
                hour.selected,
                if hour.selected { 0.96 } else { 0.72 },
            )?;
            p.icon(hour.glyph, x + 16.0, 226.0, 28.0)?;
            p.centered(&hour.degrees, (x + 30.0, 255.0), 54.0, 13.5, true, 1.0)?;
            p.centered(&hour.rain, (x + 30.0, 276.0), 54.0, 10.0, false, 0.72)?;
        }
        if data.hours.is_empty() {
            p.text(
                crate::weather::text::text(context.language).unavailable,
                (20.0, 236.0),
                376.0,
                12.0,
                false,
                0.65,
            )?;
        }

        // 4. Next Days grouped frosted container + gradient thermal range bars
        p.text(words.days, (18.0, 314.0), 376.0, 12.0, true, 0.92)?;
        p.rounded(
            18.0,
            342.0,
            380.0,
            166.0,
            16.0,
            card_fill,
            Some(card_border),
        )?;

        for (i, day) in data.days.iter().enumerate() {
            let y = 350.0 + i as f32 * 30.0;
            if day.selected {
                p.rounded(24.0, y, 368.0, 29.0, 10.0, accent_soft, Some(accent_rim))?;
            }
            p.text(&day.label, (32.0, y + 5.0), 66.0, 11.5, day.selected, 0.94)?;
            p.icon(day.glyph, 100.0, y + 2.0, 24.0)?;
            p.text(&day.low, (132.0, y + 5.0), 40.0, 11.5, false, 0.60)?;
            p.rounded(176.0, y + 12.0, 138.0, 5.0, 2.5, bar_track, None)?;
            if let Some((lo, hi)) = data.range {
                let span = (hi - lo).max(1.0);
                let rx = (176.0 + (day.range.0 - lo) / span * 138.0).clamp(176.0, 310.0);
                let rw = ((day.range.1 - day.range.0) / span * 138.0)
                    .max(6.0)
                    .min(314.0 - rx);
                let bar_color = if i == 0 || day.selected {
                    rgba(96, 198, 255, 245)
                } else {
                    rgba(82, 162, 232, 215)
                };
                p.rounded(rx, y + 12.0, rw, 5.0, 2.5, bar_color, None)?;
                if i == 0 {
                    p.rounded(
                        rx + rw - 6.0,
                        y + 10.5,
                        8.0,
                        8.0,
                        4.0,
                        rgba(255, 255, 255, 245),
                        None,
                    )?;
                }
            }
            p.text(&day.high, (326.0, y + 5.0), 60.0, 11.5, true, 0.98)?;
        }
    } else {
        p.rounded(18.0, 168.0, 380.0, 22.0, 8.0, card_fill, None)?;
        p.text(data.status, (24.0, 171.0), 368.0, 10.5, false, 0.68)?;
    }

    drop(p);
    Ok(content)
}
