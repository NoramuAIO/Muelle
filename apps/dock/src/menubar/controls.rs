//! Pointer gestures inside the popups: seeking, volume dragging and
//! scrolling the usage list.

use anyhow::Result;
use muelle_shell::status::Volume;
use std::time::{Duration, Instant};
use windows::Win32::{
    Foundation::POINT,
    UI::{
        Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture},
        WindowsAndMessaging::{KillTimer, SetTimer},
    },
};
use windows_numerics::Vector3;

use crate::gfx::Gfx;

use super::{
    Action, Island, IslandAction, MenuBar, PANEL_GAP, PROGRESS_TIMER, SeekGesture, Span,
    VOLUME_HUD_TIMEOUT_MS, VOLUME_HUD_TIMER, VOLUME_TIMER, VolumeTrack,
};

const VOLUME_WHEEL_UNITS_PER_STEP: i32 = 30;

/// Area where mouse-wheel scrolling adjusts the system volume instead of
/// passing through to background apps.
pub(super) struct VolumeWheelTarget {
    pub(super) bar_height: f32,
    pub(super) panel: Option<Island>,
    pub(super) panel_span: Span,
    pub(super) panel_top: f32,
    pub(super) panel_bottom: f32,
    pub(super) volume_capsule: Option<(f32, f32, f32, f32)>,
    pub(super) sound_zone: Option<(f32, f32)>,
    pub(super) music_triggers: [Option<Span>; 2],
}

impl VolumeWheelTarget {
    pub(super) fn contains(&self, x: f32, y: f32) -> bool {
        if !x.is_finite() || !y.is_finite() || y < 0.0 {
            return false;
        }
        if let Some((left, top, right, bottom)) = self.volume_capsule
            && x >= left
            && x < right
            && y >= top
            && y < bottom
        {
            return true;
        }
        if matches!(self.panel, Some(Island::Music | Island::Volume))
            && self.panel_span.width() > 0.0
            && x >= self.panel_span.left
            && x < self.panel_span.right
            && y >= self.panel_top
            && y < self.panel_bottom
        {
            return true;
        }
        if y < self.bar_height {
            if let Some((left, right)) = self.sound_zone
                && x >= left
                && x < right
            {
                return true;
            }
            if self
                .music_triggers
                .iter()
                .flatten()
                .any(|span| x >= span.left && x < span.right)
            {
                return true;
            }
        }
        false
    }
}

pub(super) fn wheel_volume_step(accum: &mut i32, delta: i16) -> i32 {
    if delta == 0 {
        return 0;
    }
    if (*accum > 0 && delta < 0) || (*accum < 0 && delta > 0) {
        *accum = 0;
    }
    *accum += i32::from(delta);
    let steps = *accum / VOLUME_WHEEL_UNITS_PER_STEP;
    *accum %= VOLUME_WHEEL_UNITS_PER_STEP;
    steps
}

#[cfg(test)]
pub(super) fn next_wheel_volume(current: u8, accum: &mut i32, delta: i16) -> Option<u8> {
    next_wheel_volume_step(current, accum, delta, 1)
}

pub(super) fn next_wheel_volume_step(
    current: u8,
    accum: &mut i32,
    delta: i16,
    step_percent: u8,
) -> Option<u8> {
    let steps = wheel_volume_step(accum, delta);
    if steps == 0 {
        return None;
    }
    let step = i32::from(step_percent.clamp(1, 20));
    Some((i32::from(current) + steps * step).clamp(0, 100) as u8)
}

fn volume_level(percent: u8) -> u8 {
    match percent {
        0 => 0,
        1..=33 => 1,
        34..=66 => 2,
        _ => 3,
    }
}

impl MenuBar {
    pub(super) fn sync_progress_watch(&mut self) {
        let shown = self.music_popup_shown() || self.mirrors.iter().any(MenuBar::music_popup_shown);
        if let Some(media) = &self.media {
            media.show_progress(shown);
        }
        let ticking = shown
            && self.progress_controls.is_some()
            && (self
                .seek_gesture
                .as_ref()
                .is_some_and(|gesture| gesture.pending.is_some())
                || self
                    .look
                    .as_ref()
                    .and_then(|look| look.track.as_ref())
                    .and_then(|track| track.timeline)
                    .is_some_and(|timeline| timeline.advancing(Instant::now())));
        if ticking != self.progress_timer {
            // This timer only advances cached position/time labels while the
            // player popup is visible. No API calls, artwork reads or polling.
            unsafe {
                self.progress_timer = if ticking {
                    SetTimer(Some(self.hwnd), PROGRESS_TIMER, 250, None) != 0
                } else {
                    let _ = KillTimer(Some(self.hwnd), PROGRESS_TIMER);
                    false
                };
            }
        }
    }

    /// Whether this bar shows the music popup now.
    pub(super) fn music_popup_shown(&self) -> bool {
        self.panel == Some(Island::Music) && self.visible && (!self.auto_hide || self.revealed)
    }

    pub fn progress_tick(&mut self, gfx: &Gfx) -> Result<()> {
        let stale = self.seek_gesture.as_ref().is_some_and(|gesture| {
            self.look
                .as_ref()
                .and_then(|look| look.track.as_ref())
                .is_none_or(|track| !track.same_seek_target(&gesture.track))
                || gesture.pending.is_some_and(|(serial, until)| {
                    Instant::now() >= until
                        || self.media.as_ref().is_none_or(|watch| {
                            gesture.settled(
                                self.look.as_ref().and_then(|look| look.track.as_ref()),
                                watch.seek_result(serial),
                                Instant::now(),
                            )
                        })
                })
        });
        if stale {
            self.cancel_progress();
        }
        if let Some(track) = self
            .look
            .as_ref()
            .and_then(|look| look.track.as_ref())
            .cloned()
            && let Some(timeline) = track.timeline
            && let Some(controls) = &mut self.progress_controls
        {
            let preview = self
                .seek_gesture
                .as_ref()
                .and_then(|gesture| {
                    gesture
                        .track
                        .timeline
                        .map(|timeline| timeline.preview(gesture.fraction))
                })
                .unwrap_or(timeline);
            controls.paint(gfx, preview, Instant::now())?;
            if let Some(frac) = controls.fraction {
                self.last_progress = Some((track, frac));
            }
        }
        self.sync_progress_watch();
        Ok(())
    }

    pub(super) fn seeking(&self) -> bool {
        self.seek_gesture
            .as_ref()
            .is_some_and(|gesture| gesture.pending.is_none())
    }
    pub fn press_progress(&mut self, gfx: &Gfx, x: f32, y: f32) -> Result<bool> {
        self.suppress_seek_release = false;
        let Some(span) = self.island_hits.iter().find_map(|hit| match hit.action {
            IslandAction::Seek(span) if hit.at(x, y) => Some(span),
            _ => None,
        }) else {
            return Ok(false);
        };
        let Some(track) = self
            .look
            .as_ref()
            .and_then(|look| look.track.as_ref())
            .filter(|track| track.seekable())
            .cloned()
        else {
            return Ok(false);
        };
        let Some(fraction) = span.fraction(x) else {
            return Ok(false);
        };
        self.release_volume(None)?;
        self.seek_gesture = Some(SeekGesture {
            span,
            track,
            fraction,
            pending: None,
        });
        unsafe {
            SetCapture(self.hwnd);
        }
        self.progress_tick(gfx)?;
        Ok(true)
    }
    pub(super) fn move_progress(&mut self, x: f32) {
        if let Some(gesture) = &mut self.seek_gesture
            && gesture.pending.is_none()
            && let Some(fraction) = gesture.span.fraction(x)
        {
            gesture.fraction = fraction;
        }
    }
    pub fn release_progress(&mut self, x: Option<f32>) -> bool {
        if !self.seeking() {
            return x.is_some() && std::mem::take(&mut self.suppress_seek_release);
        }
        if let Some(x) = x {
            self.move_progress(x);
        }
        let gesture = self.seek_gesture.take();
        self.suppress_seek_release = true;
        // Clear the gesture before ReleaseCapture can notify its owner.
        unsafe {
            if GetCapture() == self.hwnd {
                let _ = ReleaseCapture();
            }
        }
        if x.is_some_and(f32::is_finite)
            && let Some(mut gesture) = gesture
            && self
                .look
                .as_ref()
                .and_then(|look| look.track.as_ref())
                .is_some_and(|track| track.same_seek_target(&gesture.track))
            && let Some(serial) = self
                .media
                .as_ref()
                .and_then(|watch| watch.seek(&gesture.track, gesture.fraction))
        {
            gesture.pending = Some((serial, Instant::now() + Duration::from_secs(5)));
            self.seek_gesture = Some(gesture);
        }
        true
    }
    pub(super) fn cancel_progress(&mut self) {
        self.release_progress(None);
        self.seek_gesture = None;
    }

    pub fn press_volume(&mut self, gfx: &Gfx, x: f32, y: f32) -> Result<()> {
        self.suppress_volume_release = false;
        let Some(hit) = self
            .island_hits
            .iter()
            .find(|hit| hit.at(x, y) && matches!(hit.action, IslandAction::Volume(_)))
        else {
            return Ok(());
        };
        let IslandAction::Volume(span) = hit.action else {
            return Ok(());
        };
        self.volume_drag = Some(span);
        self.volume_hud_open = false;
        // SAFETY: Capture only for a live slider drag, never to activate the bar.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), VOLUME_HUD_TIMER);
            SetCapture(self.hwnd);
        }
        self.queue_volume(span, y);
        self.paint_volume_preview(gfx)
    }

    pub fn scroll_at(&mut self, gfx: &Gfx, point: POINT, delta: i16) -> Result<bool> {
        if self.scroll_usage_at(point, delta)? {
            return Ok(true);
        }
        self.scroll_volume_at(gfx, point, delta)
    }

    pub fn scroll_volume_at(&mut self, gfx: &Gfx, point: POINT, delta: i16) -> Result<bool> {
        if !self.visible
            || (self.auto_hide && !self.revealed)
            || delta == 0
            || self.volume_drag.is_some()
        {
            return Ok(false);
        }
        let Some(current) = self.status.volume else {
            return Ok(false);
        };
        let (x, y) = (
            (point.x - self.bounds.left) as f32,
            (point.y - self.bounds.top) as f32,
        );
        if !self.volume_wheel_target().contains(x, y) {
            return Ok(false);
        }
        let base = self
            .volume_target
            .or(self.pending_volume)
            .unwrap_or(current.percent);
        let Some(next) = next_wheel_volume_step(
            base,
            &mut self.volume_wheel_accum,
            delta,
            self.widgets.volume_wheel_step_percent,
        ) else {
            return Ok(true);
        };
        if next == base && (!current.muted || next == 0) {
            return Ok(true);
        }
        self.set_wheel_volume(gfx, next)?;
        Ok(true)
    }

    fn volume_wheel_target(&self) -> VolumeWheelTarget {
        let scale = self.look.as_ref().map_or(1.0, |look| look.scale);
        let px = |value: f32| (value * scale).round();
        let bar_height = px(self.bar_height_logical());
        let panel_top = bar_height + px(PANEL_GAP);
        let panel_height = self
            .look
            .as_ref()
            .map_or(0.0, |look| px(look.panel_height()));
        let volume_capsule = self.volume_controls.as_ref().map(|controls| {
            let g = controls.geometry;
            (g.left, g.top, g.left + g.width, g.top + panel_height)
        });
        let sound_zone = self
            .zones
            .iter()
            .find(|(_, _, action)| *action == Action::Sound)
            .map(|&(left, right, _)| (left, right));
        let mut music_triggers = [None, None];
        for hit in &self.island_hits {
            if matches!(
                hit.action,
                IslandAction::Toggle(Island::Music | Island::Volume)
            ) {
                let slot = if music_triggers[0].is_none() { 0 } else { 1 };
                music_triggers[slot] = Some(Span {
                    left: hit.bounds.0,
                    right: hit.bounds.2,
                });
            }
        }
        VolumeWheelTarget {
            bar_height,
            panel: self.panel,
            panel_span: self.panel_span,
            panel_top,
            panel_bottom: panel_top + panel_height,
            volume_capsule,
            sound_zone,
            music_triggers,
        }
    }

    fn set_wheel_volume(&mut self, gfx: &Gfx, percent: u8) -> Result<()> {
        if self.panel.is_none() && self.status.volume.is_some() {
            self.volume_hud_open = true;
            self.open_volume_panel(gfx)?;
        }
        if let Some(controls) = &mut self.volume_controls {
            controls.paint(gfx, percent)?;
            self.last_volume_scale = controls.scale_y;
        }
        if let Some(volume) = &mut self.status.volume {
            volume.percent = percent;
            volume.level = volume_level(percent);
            if percent > 0 {
                volume.muted = false;
            }
        }
        if self.volume_hud_open {
            // SAFETY: Auto-dismisses the scroll-triggered volume HUD after brief idle.
            unsafe {
                SetTimer(
                    Some(self.hwnd),
                    VOLUME_HUD_TIMER,
                    VOLUME_HUD_TIMEOUT_MS,
                    None,
                );
            }
        }
        if self.pending_volume == Some(percent) {
            return Ok(());
        }
        let arm = self.pending_volume.is_none();
        self.pending_volume = Some(percent);
        if arm {
            // At most 30 endpoint writes/second during fast scrolling; no idle timer.
            unsafe {
                SetTimer(Some(self.hwnd), VOLUME_TIMER, 33, None);
            }
        }
        Ok(())
    }

    pub fn volume_hud_tick(&mut self, gfx: &Gfx) -> Result<()> {
        // SAFETY: Kills one-shot volume HUD idle timer owned by our live window.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), VOLUME_HUD_TIMER);
        }
        if !self.volume_hud_open {
            return Ok(());
        }
        self.volume_hud_open = false;
        if self.volume_drag.is_none() && self.panel == Some(Island::Volume) {
            self.dismiss_island(gfx)?;
        }
        Ok(())
    }

    pub fn scroll_usage_at(&mut self, point: POINT, delta: i16) -> Result<bool> {
        if !self.visible || (self.auto_hide && !self.revealed) || delta == 0 {
            return Ok(false);
        }
        let Some(viewport) = &self.usage_viewport else {
            return Ok(false);
        };
        let (x, y) = (
            (point.x - self.bounds.left) as f32,
            (point.y - self.bounds.top) as f32,
        );
        let (left, top, right, bottom) = viewport.bounds;
        if x < left || x >= right || y < top || y >= bottom {
            return Ok(false);
        }
        self.scroll_usage(-f32::from(delta) / 120.0 * 48.0)
    }

    pub(super) fn scroll_usage(&mut self, delta: f32) -> Result<bool> {
        let Some(viewport) = &self.usage_viewport else {
            return Ok(false);
        };
        let next = (self.usage_scroll + delta).clamp(0.0, viewport.maximum);
        if next != self.usage_scroll {
            self.usage_scroll = next;
            self.position_usage_body()?;
        }
        Ok(true)
    }

    pub(super) fn position_usage_body(&mut self) -> Result<()> {
        let Some(viewport) = &self.usage_viewport else {
            return Ok(());
        };
        let offset = (self.usage_scroll * viewport.scale).round();
        viewport
            .content
            .SetOffset(Vector3::new(0.0, -offset, 0.0))?;
        viewport
            .up
            .SetOpacity(if self.usage_scroll > 0.0 { 0.8 } else { 0.22 })?;
        viewport
            .down
            .SetOpacity(if self.usage_scroll < viewport.maximum {
                0.8
            } else {
                0.22
            })?;
        Ok(())
    }

    pub(super) fn paint_volume_preview(&mut self, gfx: &Gfx) -> Result<()> {
        if let Some(percent) = self.volume_target
            && let Some(controls) = &mut self.volume_controls
        {
            controls.paint(gfx, percent)?;
            self.last_volume_scale = controls.scale_y;
        }
        Ok(())
    }

    pub(super) fn queue_volume(&mut self, span: VolumeTrack, y: f32) {
        let percent = volume_percent(span, y);
        self.volume_target = Some(percent);
        if let Some(controls) = &mut self.volume_controls {
            // Optimistic GPU-only feedback is independent of endpoint latency.
            // Audio writes still proceed if device loss interrupts this paint;
            // the existing graphics heartbeat owns recovery.
            let _ = controls.move_to(percent);
        }
        if self.pending_volume == Some(percent)
            || (self.pending_volume.is_none()
                && self
                    .status
                    .volume
                    .is_some_and(|v| v.percent == percent && !v.muted))
        {
            return;
        }
        let arm = self.pending_volume.is_none();
        self.pending_volume = Some(percent);
        if arm {
            // At most 30 endpoint writes/second during dragging; no idle timer.
            unsafe {
                SetTimer(Some(self.hwnd), VOLUME_TIMER, 33, None);
            }
        }
    }

    pub fn flush_volume(&mut self) -> Result<()> {
        // SAFETY: Our own short-lived drag timer.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), VOLUME_TIMER);
        }
        if let Some(percent) = self.pending_volume.take()
            && let Some(audio) = &mut self.audio
        {
            audio.set_percent(percent)?;
        }
        Ok(())
    }

    pub fn release_volume(&mut self, y: Option<f32>) -> Result<bool> {
        let Some(span) = self.volume_drag.take() else {
            return Ok(y.is_some() && std::mem::take(&mut self.suppress_volume_release));
        };
        self.suppress_volume_release = true;
        if let Some(y) = y {
            self.queue_volume(span, y);
        }
        // Clear state first: ReleaseCapture posts a capture-lost notification.
        unsafe {
            if GetCapture() == self.hwnd {
                let _ = ReleaseCapture();
            }
        }
        if let Err(error) = self.flush_volume() {
            muelle_shell::log::line(&format!("ajustar volumen: {error:#}"));
        }
        self.volume_target = None;
        Ok(true)
    }
}

pub(super) fn primary_button_pressed() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SWAPBUTTON};
    unsafe {
        let primary = if GetSystemMetrics(SM_SWAPBUTTON) == 0 {
            0x01
        } else {
            0x02
        };
        windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(primary) < 0
    }
}

pub(super) fn volume_percent(span: VolumeTrack, y: f32) -> u8 {
    let height = span.bottom - span.top;
    if height <= 0.0 || !y.is_finite() {
        return 0;
    }
    (((span.bottom - y) / height).clamp(0.0, 1.0) * 100.0).round() as u8
}

/// The volume capsule centred under the speaker icon at `center`, kept on
/// screen.
pub(super) fn volume_span_under(center: f32, width: f32, scale: f32) -> Span {
    let px = |value: f32| (value * scale).round();
    let capsule = px(44.0);
    let margin = px(8.0);
    let left = (center - capsule / 2.0)
        .round()
        .clamp(margin, (width - margin - capsule).max(margin));
    Span {
        left,
        right: left + capsule,
    }
}

/// Prefer the player's right edge, then its left. On narrow displays reserve
/// space for the capsule instead of covering the progress or playback buttons.
pub(super) fn volume_popover_layout(panel: Span, width: f32, scale: f32) -> (Span, Span) {
    let px = |value: f32| (value * scale).round();
    let margin = px(12.0).min(width / 10.0);
    let available = (width - margin * 2.0).max(0.0);
    let capsule = px(44.0).min(available / 3.0);
    let gap = px(8.0).min(available / 10.0);
    let player_width = panel.width().min((available - capsule - gap).max(0.0));
    let mut left = panel
        .left
        .clamp(margin, (width - margin - player_width).max(margin));
    let volume_left = if left + player_width + gap + capsule <= width - margin {
        left + player_width + gap
    } else if left - gap - capsule >= margin {
        left - gap - capsule
    } else {
        left = (width - margin - player_width - gap - capsule).max(margin);
        left + player_width + gap
    };
    (
        Span {
            left,
            right: left + player_width,
        },
        Span {
            left: volume_left,
            right: volume_left + capsule,
        },
    )
}

pub(super) fn media_time(seconds: u64) -> String {
    if seconds >= 3600 {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    } else {
        format!("{}:{:02}", seconds / 60, seconds % 60)
    }
}

pub(super) fn same_volume_indicator(old: Option<Volume>, new: Option<Volume>) -> bool {
    old.map(|v| (v.level, v.muted)) == new.map(|v| (v.level, v.muted))
}
