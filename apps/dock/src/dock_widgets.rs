//! Shared geometry coordinator placing Dock Weather and Dock Clock across all four
//! Dock/monitor slots (`FarLeft`, `DockLeft`, `DockRight`, `FarRight`) with zero overlap.

use muelle_config::DockWidgetPosition;
use muelle_core::{
    frame::{DockEdge, Frame},
    layout::{Layout, Metrics, Rect},
};

use crate::weather::{
    Placement, WidgetAnchor, clock_extra_length, clock_length, extra_length, place_rect,
    weather_length,
};

/// Active widget toggles and requested Dock/corner placements.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WidgetsSpec {
    pub weather: bool,
    pub weather_pos: DockWidgetPosition,
    pub clock: bool,
    pub clock_pos: DockWidgetPosition,
}

impl WidgetsSpec {
    #[must_use]
    pub const fn has_in_dock(self) -> bool {
        (self.weather
            && matches!(
                self.weather_pos,
                DockWidgetPosition::DockLeft | DockWidgetPosition::DockRight
            ))
            || (self.clock
                && matches!(
                    self.clock_pos,
                    DockWidgetPosition::DockLeft | DockWidgetPosition::DockRight
                ))
    }
}

/// Computed screen placements and hover expansion offsets along the Dock axis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacedWidgets {
    pub weather: Option<Placement>,
    pub clock: Option<Placement>,
    pub extra_left: f32,
    pub extra_right: f32,
}

fn slot_span(lengths: &[f32], gap: f32) -> f32 {
    if lengths.is_empty() {
        return 0.0;
    }
    let sum: f32 = lengths.iter().sum();
    sum + gap * (lengths.len() - 1) as f32
}

/// Reserves Dock-internal leading (`DockLeft`) and trailing (`DockRight`) fixed widget space.
pub fn reserve_dock_widgets(
    spec: WidgetsSpec,
    layout: &mut Layout,
    metrics: &Metrics,
    edge: DockEdge,
) {
    let mut left = Vec::with_capacity(2);
    if spec.clock && spec.clock_pos == DockWidgetPosition::DockLeft {
        left.push(clock_length(metrics.icon, edge));
    }
    if spec.weather && spec.weather_pos == DockWidgetPosition::DockLeft {
        left.push(weather_length(metrics.icon, edge));
    }
    layout.reserve_leading(slot_span(&left, metrics.gap), metrics);

    let mut right = Vec::with_capacity(2);
    if spec.weather && spec.weather_pos == DockWidgetPosition::DockRight {
        right.push(weather_length(metrics.icon, edge));
    }
    if spec.clock && spec.clock_pos == DockWidgetPosition::DockRight {
        right.push(clock_length(metrics.icon, edge));
    }
    layout.reserve_trailing(slot_span(&right, metrics.gap), metrics);
}

/// Returns total screen-edge clearance reserved by `FarLeft` and `FarRight` corner capsules
/// (including outer corner margin, pod padding, hover expansion, and buffer gap before Dock).
#[must_use]
pub fn corner_clearances(
    spec: WidgetsSpec,
    metrics: &Metrics,
    edge: DockEdge,
    corner_margin: f32,
    hover_cap: f32,
) -> (f32, f32) {
    let pad = metrics.padding;
    let gap = metrics.gap;
    let measure = |pos: DockWidgetPosition| -> f32 {
        let mut pods = Vec::with_capacity(2);
        let mut max_growth = 0.0f32;
        if spec.clock && spec.clock_pos == pos {
            let len = clock_length(metrics.icon, edge) + 2.0 * pad;
            pods.push(len);
            max_growth = max_growth.max(len * (hover_cap - 1.0));
        }
        if spec.weather && spec.weather_pos == pos {
            let len = weather_length(metrics.icon, edge) + 2.0 * pad;
            pods.push(len);
            max_growth = max_growth.max(len * (hover_cap - 1.0));
        }
        if pods.is_empty() {
            0.0
        } else {
            corner_margin + slot_span(&pods, gap) + max_growth + gap
        }
    };
    (
        measure(DockWidgetPosition::FarLeft),
        measure(DockWidgetPosition::FarRight),
    )
}

/// Centers the Dock along `[span_start .. span_start + length_room]` while keeping both
/// `FarLeft` and `FarRight` corner capsules free of overlap with magnified Dock bounds.
#[must_use]
pub fn fit_dock_along(
    span_start: f32,
    length_room: f32,
    dock_len: f32,
    spread_before: f32,
    spread_after: f32,
    far_left_clear: f32,
    far_right_clear: f32,
) -> f32 {
    let min_origin = span_start
        + if far_left_clear > 0.0 {
            far_left_clear + spread_before
        } else {
            0.0
        };
    let max_origin = span_start + length_room
        - dock_len
        - if far_right_clear > 0.0 {
            far_right_clear + spread_after
        } else {
            0.0
        };
    let centered = span_start + (length_room - dock_len) * 0.5;
    if min_origin <= max_origin {
        centered.clamp(min_origin, max_origin)
    } else {
        // Not enough span for full spread; center between both reserved corners.
        let free_start = span_start + far_left_clear;
        let free_len = (length_room - far_left_clear - far_right_clear).max(dock_len);
        free_start + (free_len - dock_len) * 0.5
    }
}

pub struct PlaceInput {
    pub spec: WidgetsSpec,
    pub frame: Frame,
    pub dock_height: f32,
    pub icon: f32,
    pub gap: f32,
    pub rest_left: f32,
    pub rest_right: f32,
    pub span_start: f32,
    pub span_end: f32,
    pub dock_origin_along: f32,
    pub corner_margin: f32,
    pub slide: f32,
    pub weather_scale: f32,
    pub clock_scale: f32,
}

/// Computes exact screen placements for both Weather and Dock Clock across all four slots.
#[must_use]
pub fn place_widgets(input: &PlaceInput) -> PlacedWidgets {
    let padding = ((input.dock_height - input.icon) * 0.5).max(0.0);
    let edge = input.frame.edge;
    let w_len = weather_length(input.icon, edge);
    let c_len = clock_length(input.icon, edge);
    let w_extra = if input.spec.weather {
        extra_length(input.icon, edge, input.weather_scale)
    } else {
        0.0
    };
    let c_extra = if input.spec.clock {
        clock_extra_length(input.icon, edge, input.clock_scale)
    } else {
        0.0
    };

    let extra_left =
        (if input.spec.clock && input.spec.clock_pos == DockWidgetPosition::DockLeft {
            c_extra
        } else {
            0.0
        }) + (if input.spec.weather && input.spec.weather_pos == DockWidgetPosition::DockLeft {
            w_extra
        } else {
            0.0
        });

    let extra_right =
        (if input.spec.weather && input.spec.weather_pos == DockWidgetPosition::DockRight {
            w_extra
        } else {
            0.0
        }) + (if input.spec.clock && input.spec.clock_pos == DockWidgetPosition::DockRight {
            c_extra
        } else {
            0.0
        });

    let mut weather_rect = None;
    let mut clock_rect = None;

    // DockLeft: [Clock (outer)] [gap] [Weather (inner)] before apps.
    // Anchored at End so left edge expands outward smoothly without colliding with icons or each other.
    let mut dock_left_cursor = input.rest_left + padding;
    if input.spec.clock && input.spec.clock_pos == DockWidgetPosition::DockLeft {
        let w_growth =
            if input.spec.weather && input.spec.weather_pos == DockWidgetPosition::DockLeft {
                w_extra
            } else {
                0.0
            };
        clock_rect = Some((
            Rect {
                x: dock_left_cursor - w_growth,
                y: padding,
                width: c_len,
                height: input.icon,
            },
            WidgetAnchor::End,
            false,
        ));
        dock_left_cursor += c_len + input.gap;
    }
    if input.spec.weather && input.spec.weather_pos == DockWidgetPosition::DockLeft {
        weather_rect = Some((
            Rect {
                x: dock_left_cursor,
                y: padding,
                width: w_len,
                height: input.icon,
            },
            WidgetAnchor::End,
            false,
        ));
    }

    // DockRight: [Weather (inner)] [gap] [Clock (outer)] after apps.
    // Anchored at Start so right edge expands outward smoothly without colliding with icons or each other.
    let dock_clock_right =
        input.spec.clock && input.spec.clock_pos == DockWidgetPosition::DockRight;
    let dock_weather_right =
        input.spec.weather && input.spec.weather_pos == DockWidgetPosition::DockRight;
    let mut dock_right_cursor = input.rest_right - padding;
    if dock_clock_right {
        let w_growth = if dock_weather_right { w_extra } else { 0.0 };
        clock_rect = Some((
            Rect {
                x: dock_right_cursor - c_len + w_growth,
                y: padding,
                width: c_len,
                height: input.icon,
            },
            WidgetAnchor::Start,
            false,
        ));
        dock_right_cursor -= c_len + input.gap;
    }
    if dock_weather_right {
        weather_rect = Some((
            Rect {
                x: dock_right_cursor - w_len,
                y: padding,
                width: w_len,
                height: input.icon,
            },
            WidgetAnchor::Start,
            false,
        ));
    }

    // FarLeft standalone capsules at monitor start corner.
    let mut far_left_u = input.span_start - input.dock_origin_along + input.corner_margin;
    if input.spec.clock && input.spec.clock_pos == DockWidgetPosition::FarLeft {
        let outer = c_len + 2.0 * padding;
        clock_rect = Some((
            Rect {
                x: far_left_u,
                y: 0.0,
                width: outer,
                height: input.dock_height,
            },
            WidgetAnchor::Start,
            true,
        ));
        far_left_u += outer + input.gap;
    }
    if input.spec.weather && input.spec.weather_pos == DockWidgetPosition::FarLeft {
        let outer = w_len + 2.0 * padding;
        weather_rect = Some((
            Rect {
                x: far_left_u,
                y: 0.0,
                width: outer,
                height: input.dock_height,
            },
            WidgetAnchor::Start,
            true,
        ));
    }

    // FarRight standalone capsules at monitor end corner.
    let mut far_right_u = input.span_end - input.dock_origin_along - input.corner_margin;
    if input.spec.clock && input.spec.clock_pos == DockWidgetPosition::FarRight {
        let outer = c_len + 2.0 * padding;
        clock_rect = Some((
            Rect {
                x: far_right_u - outer,
                y: 0.0,
                width: outer,
                height: input.dock_height,
            },
            WidgetAnchor::End,
            true,
        ));
        far_right_u -= outer + input.gap;
    }
    if input.spec.weather && input.spec.weather_pos == DockWidgetPosition::FarRight {
        let outer = w_len + 2.0 * padding;
        weather_rect = Some((
            Rect {
                x: far_right_u - outer,
                y: 0.0,
                width: outer,
                height: input.dock_height,
            },
            WidgetAnchor::End,
            true,
        ));
    }

    let materialize = |entry: Option<(Rect, WidgetAnchor, bool)>| {
        entry.and_then(|(rect, anchor, standalone)| {
            place_rect(input.frame, rect, input.slide, anchor, standalone)
        })
    };

    PlacedWidgets {
        weather: materialize(weather_rect),
        clock: materialize(clock_rect),
        extra_left,
        extra_right,
    }
}

pub const CMD_POS_FAR_LEFT: u32 = 101;
pub const CMD_POS_DOCK_LEFT: u32 = 102;
pub const CMD_POS_DOCK_RIGHT: u32 = 103;
pub const CMD_POS_FAR_RIGHT: u32 = 104;

/// Appends the four widget position options (`En sol`, `Dock solu`, `Dock sağı`, `En sağ`)
/// to a context menu, prefixing the active choice with `• `.
pub fn append_position_menu_items(
    items: &mut Vec<crate::menu::MenuItem>,
    current: DockWidgetPosition,
) {
    let t = crate::strings::text();
    let choices = [
        (
            DockWidgetPosition::FarLeft,
            CMD_POS_FAR_LEFT,
            t.dock_pos_far_left,
        ),
        (
            DockWidgetPosition::DockLeft,
            CMD_POS_DOCK_LEFT,
            t.dock_pos_left,
        ),
        (
            DockWidgetPosition::DockRight,
            CMD_POS_DOCK_RIGHT,
            t.dock_pos_right,
        ),
        (
            DockWidgetPosition::FarRight,
            CMD_POS_FAR_RIGHT,
            t.dock_pos_far_right,
        ),
    ];
    for (pos, id, label) in choices {
        let text = if pos == current {
            format!("● {label}")
        } else {
            format!("  {label}")
        };
        items.push(crate::menu::MenuItem::action(id, text));
    }
}

#[must_use]
pub const fn position_from_command(command: u32) -> Option<DockWidgetPosition> {
    match command {
        CMD_POS_FAR_LEFT => Some(DockWidgetPosition::FarLeft),
        CMD_POS_DOCK_LEFT => Some(DockWidgetPosition::DockLeft),
        CMD_POS_DOCK_RIGHT => Some(DockWidgetPosition::DockRight),
        CMD_POS_FAR_RIGHT => Some(DockWidgetPosition::FarRight),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use muelle_core::{
        layout::{ItemKind, layout},
        magnify::{Magnifier, magnify},
    };

    #[test]
    fn clock_and_weather_never_overlap_in_any_of_all_16_position_combinations() {
        let metrics = Metrics::DEFAULT;
        let mag = Magnifier {
            range: 210.0,
            max_scale: 1.6,
        };
        let all = [
            DockWidgetPosition::FarLeft,
            DockWidgetPosition::DockLeft,
            DockWidgetPosition::DockRight,
            DockWidgetPosition::FarRight,
        ];
        for edge in [DockEdge::Bottom, DockEdge::Left, DockEdge::Right] {
            for &w_pos in &all {
                for &c_pos in &all {
                    let spec = WidgetsSpec {
                        weather: true,
                        weather_pos: w_pos,
                        clock: true,
                        clock_pos: c_pos,
                    };
                    let mut dock = layout(&[ItemKind::Icon; 6], &metrics);
                    reserve_dock_widgets(spec, &mut dock, &metrics, edge);
                    let state = magnify(&dock, dock.width * 0.5, 1.0, &mag);
                    let (fl, fr) = corner_clearances(spec, &metrics, edge, 14.0, 1.08);
                    let origin = fit_dock_along(0.0, 1920.0, dock.width, 60.0, 60.0, fl, fr);
                    let frame = Frame::new(edge, (origin, 980.0), dock.height);
                    let placed = place_widgets(&PlaceInput {
                        spec,
                        frame,
                        dock_height: dock.height,
                        icon: metrics.icon,
                        gap: metrics.gap,
                        rest_left: state.left,
                        rest_right: state.right,
                        span_start: 0.0,
                        span_end: 1920.0,
                        dock_origin_along: origin,
                        corner_margin: 14.0,
                        slide: 0.0,
                        weather_scale: 1.08,
                        clock_scale: 1.08,
                    });
                    let (Some(w), Some(c)) = (placed.weather, placed.clock) else {
                        panic!("missing placement on edge={edge:?} w={w_pos:?} c={c_pos:?}");
                    };
                    let disjoint_x =
                        w.bounds.right <= c.bounds.left || c.bounds.right <= w.bounds.left;
                    let disjoint_y =
                        w.bounds.bottom <= c.bounds.top || c.bounds.bottom <= w.bounds.top;
                    assert!(
                        disjoint_x || disjoint_y,
                        "overlap on edge={edge:?} w={w_pos:?} c={c_pos:?}: w={:?} c={:?}",
                        w.bounds,
                        c.bounds
                    );
                }
            }
        }
    }

    #[test]
    fn fit_dock_along_keeps_center_clear_of_far_corner_widgets() {
        let origin = fit_dock_along(0.0, 1080.0, 700.0, 40.0, 40.0, 260.0, 0.0);
        assert!(origin >= 260.0 + 40.0 - 1.0);
    }
}
