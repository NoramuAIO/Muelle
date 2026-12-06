use muelle_core::frame::DockEdge;
use windows::Win32::Foundation::{POINT, RECT};

use crate::cursor::HoverCursor;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Day(usize),
    Hour(usize),
    PreviousHours,
    NextHours,
    ToggleUnit,
    OpenSettings,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub bounds: RECT,
    pub scale: f32,
    pub width: f32,
    pub height: f32,
}

impl Layout {
    fn scaled_rect(&self, x: f32, y: f32, w: f32, h: f32) -> RECT {
        RECT {
            left: (x * self.scale).round() as i32,
            top: (y * self.scale).round() as i32,
            right: ((x + w) * self.scale).round() as i32,
            bottom: ((y + h) * self.scale).round() as i32,
        }
    }

    pub fn interactive_zones_for(
        &self,
        has_data: bool,
        previous_hours: bool,
        next_hours: bool,
        hours_count: usize,
        days_count: usize,
    ) -> Vec<(RECT, HoverCursor)> {
        let mut zones = vec![
            (self.scaled_rect(326.0, 14.0, 36.0, 24.0), HoverCursor::Hand),
            (self.scaled_rect(368.0, 14.0, 28.0, 24.0), HoverCursor::Hand),
        ];
        if !has_data {
            return zones;
        }
        if previous_hours {
            zones.push((
                self.scaled_rect(228.0, 172.0, 26.0, 24.0),
                HoverCursor::Hand,
            ));
        }
        if next_hours {
            zones.push((
                self.scaled_rect(258.0, 172.0, 26.0, 24.0),
                HoverCursor::Hand,
            ));
        }
        for i in 0..hours_count.min(6) {
            let x = 18.0 + i as f32 * 64.0;
            zones.push((self.scaled_rect(x, 202.0, 60.0, 96.0), HoverCursor::Hand));
        }
        for i in 0..days_count.min(5) {
            let y = 350.0 + i as f32 * 30.0;
            zones.push((self.scaled_rect(24.0, y, 368.0, 29.0), HoverCursor::Hand));
        }
        zones
    }

    pub fn hit(self, point: POINT, has_data: bool) -> Option<Hit> {
        let (x, y) = (point.x as f32 / self.scale, point.y as f32 / self.scale);
        if (14.0..38.0).contains(&y) {
            if (326.0..362.0).contains(&x) {
                return Some(Hit::ToggleUnit);
            }
            if (368.0..396.0).contains(&x) {
                return Some(Hit::OpenSettings);
            }
        }
        if !has_data {
            return None;
        }
        if (24.0..392.0).contains(&x) && (350.0..500.0).contains(&y) {
            Some(Hit::Day(((y - 350.0) / 30.0) as usize))
        } else if (18.0..398.0).contains(&x) && (202.0..298.0).contains(&y) {
            let offset = x - 18.0;
            ((offset % 64.0) < 60.0).then_some(Hit::Hour((offset / 64.0) as usize))
        } else if (172.0..196.0).contains(&y) {
            if (228.0..254.0).contains(&x) {
                Some(Hit::PreviousHours)
            } else if (258.0..284.0).contains(&x) {
                Some(Hit::NextHours)
            } else {
                None
            }
        } else {
            None
        }
    }

    pub fn new(
        anchor: RECT,
        screen: RECT,
        edge: DockEdge,
        requested: f32,
        has_data: bool,
    ) -> Option<Self> {
        if !requested.is_finite() || requested <= 0.0 {
            return None;
        }
        let (width, height) = (416.0_f32, if has_data { 526.0_f32 } else { 198.0 });
        // Fit into the space away from the Dock, not the whole screen.
        let (room_width, room_height) = match edge {
            DockEdge::Bottom => (screen.right - screen.left, anchor.top - screen.top),
            DockEdge::Left => (screen.right - anchor.right, screen.bottom - screen.top),
            DockEdge::Right => (anchor.left - screen.left, screen.bottom - screen.top),
        };
        let scale = requested
            .min(room_width as f32 / (width + 24.0))
            .min(room_height as f32 / (height + 24.0));
        if scale < 0.5 {
            return None;
        }
        let (w, h, gap) = (
            (width * scale).round() as i32,
            (height * scale).round() as i32,
            (12.0 * scale).round() as i32,
        );
        let (x, y) = match edge {
            DockEdge::Bottom => ((anchor.left + anchor.right - w) / 2, anchor.top - gap - h),
            DockEdge::Left => (anchor.right + gap, (anchor.top + anchor.bottom - h) / 2),
            DockEdge::Right => (anchor.left - gap - w, (anchor.top + anchor.bottom - h) / 2),
        };
        let x = x.clamp(
            screen.left + gap,
            (screen.right - gap - w).max(screen.left + gap),
        );
        let y = y.clamp(
            screen.top + gap,
            (screen.bottom - gap - h).max(screen.top + gap),
        );
        Some(Self {
            bounds: RECT {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            },
            scale,
            width,
            height,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forecast_panel_fits_negative_monitors_side_docks_and_scaling() -> Result<(), &'static str> {
        for (w, h) in [(800, 600), (1920, 1080), (3840, 2160)] {
            for scale in [1.0, 1.25, 1.5, 2.0, 3.0] {
                for edge in [DockEdge::Bottom, DockEdge::Left, DockEdge::Right] {
                    let screen = RECT {
                        left: -w,
                        top: -h,
                        right: 0,
                        bottom: 0,
                    };
                    let anchor = match edge {
                        DockEdge::Bottom => RECT {
                            left: -250,
                            top: -80,
                            right: -20,
                            bottom: -20,
                        },
                        DockEdge::Left => RECT {
                            left: -w + 10,
                            top: -200,
                            right: -w + 70,
                            bottom: -70,
                        },
                        DockEdge::Right => RECT {
                            left: -70,
                            top: -200,
                            right: -10,
                            bottom: -70,
                        },
                    };
                    for has_data in [false, true] {
                        let l = Layout::new(anchor, screen, edge, scale, has_data)
                            .ok_or("missing popup layout")?;
                        assert!(l.bounds.left >= screen.left && l.bounds.top >= screen.top);
                        assert!(l.bounds.right <= screen.right && l.bounds.bottom <= screen.bottom);
                        match edge {
                            DockEdge::Bottom => assert!(l.bounds.bottom < anchor.top),
                            DockEdge::Left => assert!(l.bounds.left > anchor.right),
                            DockEdge::Right => assert!(l.bounds.right < anchor.left),
                        }
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn interactive_zones_only_cover_buttons_hours_and_days() {
        let screen = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let anchor = RECT {
            left: 1000,
            top: 980,
            right: 1220,
            bottom: 1030,
        };
        let Some(layout) = Layout::new(anchor, screen, DockEdge::Bottom, 1.0, true) else {
            panic!("layout should exist");
        };
        // Static hero card background is NOT a hit target.
        assert_eq!(layout.hit(POINT { x: 140, y: 110 }, true), None);
        // Static header title is NOT a hit target.
        assert_eq!(layout.hit(POINT { x: 40, y: 24 }, true), None);
        // Header unit pill & settings button ARE hit targets.
        assert_eq!(
            layout.hit(POINT { x: 340, y: 24 }, true),
            Some(Hit::ToggleUnit)
        );
        assert_eq!(
            layout.hit(POINT { x: 382, y: 24 }, true),
            Some(Hit::OpenSettings)
        );
        // Hours & Days remain clickable.
        assert_eq!(
            layout.hit(POINT { x: 40, y: 240 }, true),
            Some(Hit::Hour(0))
        );
        assert_eq!(layout.hit(POINT { x: 40, y: 383 }, true), Some(Hit::Day(1)));
        // Exact zone count: 2 header + 1 prev + 1 next + 6 hours + 5 days = 15 zones.
        assert_eq!(
            layout.interactive_zones_for(true, true, true, 6, 5).len(),
            15
        );
    }
}
