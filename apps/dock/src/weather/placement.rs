//! Shared Dock-axis sizing and placement primitives for fixed Dock widgets (Weather & Clock).
#[cfg(test)]
use muelle_core::layout::{Layout, Metrics};
use muelle_core::{
    frame::{DockEdge, Frame},
    layout::Rect,
};
use windows::Win32::Foundation::RECT;

/// Expansion anchor for hover zoom so widgets never overlap adjacent icons or clip off-screen.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum WidgetAnchor {
    /// Fixed at leading/top edge; expands toward +along (rightward on bottom, downward on sides).
    #[default]
    Start,
    /// Fixed at center; expands symmetrically along both sides.
    #[cfg_attr(not(test), allow(dead_code))]
    Center,
    /// Fixed at trailing/bottom edge; expands toward -along (leftward on bottom, upward on sides).
    End,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Placement {
    pub bounds: RECT,
    pub compact: bool,
    pub edge: DockEdge,
    pub anchor: WidgetAnchor,
    pub standalone: bool,
}

#[must_use]
pub fn weather_length(icon: f32, edge: DockEdge) -> f32 {
    icon * if edge.is_vertical() { 1.78 } else { 4.6 }
}

#[must_use]
pub fn clock_length(icon: f32, edge: DockEdge) -> f32 {
    icon * if edge.is_vertical() { 1.18 } else { 2.35 }
}

/// Extra slot length consumed along the dock axis when hovering expands a widget.
#[must_use]
pub fn extra_length_for(base_length: f32, edge: DockEdge, hover_scale: f32) -> f32 {
    let max_scale = if edge.is_vertical() { 1.06 } else { 1.08 };
    base_length * (hover_scale.clamp(1.0, max_scale) - 1.0)
}

/// Extra slot length consumed along the dock axis when hovering expands the weather pill.
#[must_use]
pub fn extra_length(icon: f32, edge: DockEdge, hover_scale: f32) -> f32 {
    extra_length_for(weather_length(icon, edge), edge, hover_scale)
}

#[must_use]
pub fn clock_extra_length(icon: f32, edge: DockEdge, hover_scale: f32) -> f32 {
    extra_length_for(clock_length(icon, edge), edge, hover_scale)
}

/// Reserves space for a trailing Weather pill at the end of the Dock (`DockRight`).
#[cfg(test)]
pub fn reserve(layout: &mut Layout, metrics: &Metrics, edge: DockEdge) {
    layout.reserve_trailing(weather_length(metrics.icon, edge), metrics);
}

/// Places a Weather card inside the trailing end of the Dock (legacy entry point).
#[cfg(test)]
pub fn place(
    frame: Frame,
    layout: &Layout,
    icon: f32,
    right: f32,
    slide: f32,
) -> Option<Placement> {
    if !icon.is_finite() || icon < 1.0 || !right.is_finite() || !slide.is_finite() {
        return None;
    }
    let padding = (layout.height - icon) / 2.0;
    let width = weather_length(icon, frame.edge);
    place_rect(
        frame,
        Rect {
            x: right - padding - width,
            y: padding,
            width,
            height: icon,
        },
        slide,
        WidgetAnchor::Start,
        false,
    )
}

/// Maps dock-local coordinates `(x, y, width, height)` to screen `Placement` with slide offset.
#[must_use]
pub fn place_rect(
    frame: Frame,
    dock_rect: Rect,
    slide: f32,
    anchor: WidgetAnchor,
    standalone: bool,
) -> Option<Placement> {
    if !dock_rect.width.is_finite()
        || dock_rect.width < 1.0
        || !dock_rect.height.is_finite()
        || dock_rect.height < 1.0
        || !slide.is_finite()
    {
        return None;
    }
    let rect = frame.rect(dock_rect);
    let (dx, dy) = frame.outward(slide);
    Some(Placement {
        bounds: RECT {
            left: (rect.x + dx).round() as i32,
            top: (rect.y + dy).round() as i32,
            // Stable size through fractional spring positions: rounding each
            // end separately can cause a one-pixel rerasterization every frame.
            right: (rect.x + dx).round() as i32 + rect.width.round() as i32,
            bottom: (rect.y + dy).round() as i32 + rect.height.round() as i32,
        },
        compact: frame.edge.is_vertical(),
        edge: frame.edge,
        anchor,
        standalone,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use muelle_core::{
        layout::{ItemKind, layout},
        magnify::{Magnifier, magnify},
    };

    #[test]
    fn weather_only_dock_has_no_phantom_magnification() {
        let metrics = Metrics::DEFAULT;
        let mut dock = layout(&[], &metrics);
        reserve(&mut dock, &metrics, DockEdge::Bottom);
        for cursor in [0.0, dock.width / 2.0, dock.width] {
            let state = magnify(
                &dock,
                cursor,
                1.0,
                &Magnifier {
                    range: 210.0,
                    max_scale: 1.6,
                },
            );
            assert_eq!((state.left, state.right), (0.0, dock.width));
        }
    }

    #[test]
    fn weather_stays_inside_glass_without_overlapping_magnified_icons() -> Result<(), &'static str>
    {
        for scale in [0.6, 1.0, 1.25, 1.5, 2.0, 3.0] {
            for edge in [DockEdge::Bottom, DockEdge::Left, DockEdge::Right] {
                let metrics = Metrics::DEFAULT.scaled(scale);
                let mut dock = layout(&[ItemKind::Icon; 12], &metrics);
                let apps = dock.clone();
                reserve(&mut dock, &metrics, edge);
                assert_eq!(dock.elastic_width, apps.width);
                let frame = Frame::new(edge, (-2400.0, -1000.0), dock.height);
                let mag = Magnifier {
                    range: 210.0 * scale,
                    max_scale: 1.6,
                };
                for cursor in (0..dock.width as usize).step_by(11) {
                    let state = magnify(&dock, cursor as f32, 1.0, &mag);
                    let app_state = magnify(&apps, cursor as f32, 1.0, &mag);
                    assert_eq!(
                        state.rects, app_state.rects,
                        "a fixed card cannot stretch empty space or change app geometry"
                    );
                    assert_eq!(state.left, app_state.left);
                    assert!(state.right >= app_state.right);
                    let weather = place(frame, &dock, metrics.icon, state.right, 0.0)
                        .ok_or("missing weather placement")?;
                    let (left_px, top_px) = frame.point(state.left, 0.0);
                    let (right_px, bottom_px) = frame.point(state.right, dock.height);
                    assert!(weather.bounds.left >= left_px.min(right_px).round() as i32 - 1);
                    assert!(weather.bounds.right <= right_px.max(left_px).round() as i32 + 1);
                    assert!(weather.bounds.top >= top_px.min(bottom_px).round() as i32 - 1);
                    assert!(weather.bounds.bottom <= bottom_px.max(top_px).round() as i32 + 1);
                }
            }
        }
        Ok(())
    }
}
