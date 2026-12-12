//! Showing and hiding the bar: hover, auto-hide and its animation, the
//! pointer at the screen edge and the strip the bar reserves.

use anyhow::Result;
use muelle_shell::{appbar::Edge, system};
use std::{
    sync::atomic::Ordering,
    time::{Duration, Instant},
};
use windows::{
    Foundation::{TimeSpan, TypedEventHandler},
    UI::Composition::CompositionBatchTypes,
    Win32::{
        Foundation::{HWND, LPARAM, POINT, RECT, WPARAM},
        Graphics::Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent},
            WindowsAndMessaging::{
                GetCursorPos, HWND_TOPMOST, KillTimer, PostMessageW, SWP_HIDEWINDOW,
                SWP_NOACTIVATE, SWP_SHOWWINDOW, SetTimer, SetWindowPos, SetWindowsHookExW,
                UnhookWindowsHookEx, WH_MOUSE_LL,
            },
        },
    },
    core::{BOOL, h},
};
use windows_future::AsyncActionCompletedHandler;
use windows_numerics::{Vector2, Vector3};

use crate::{edge_watch, gfx::Gfx};

use super::{
    ExitAnimation, HIDE_ANIMATION_DONE, HIDE_ANIMATION_TIMER, HIDE_FALLBACK_MS, HIDE_MS,
    ISLAND_HOVER_DELAY_MS, ISLAND_HOVER_TIMER, Island, IslandAction, MenuBar, PANEL_CLOSE_DONE,
    PANEL_CLOSE_FALLBACK_MS, PANEL_CLOSE_MS, PANEL_CLOSE_TIMER, POINTER_CHECK_MS, POINTER_TIMER,
    REVEAL_COMMIT, REVEAL_COMMIT_TIMEOUT_MS, REVEAL_MS, SLIDE_ANIM_TIMER, SLIDE_TIMER_MS,
    SlideAnim, VOLUME_HUD_TIMER,
    controls::primary_button_pressed,
    window::{ISLAND_HOOK_WINDOW, hit_zones, outside_click_proc},
};

impl MenuBar {
    /// The pointer reached the top edge or left the bar.
    pub fn hover(&mut self, gfx: &Gfx, inside: bool) -> Result<()> {
        if (self.volume_drag.is_some() || self.seeking()) && !inside {
            return Ok(());
        }
        if !inside {
            self.cancel_island_hover();
        }
        if !inside && self.panel.is_some() {
            self.dismiss_island(gfx)?;
        }
        if !self.auto_hide || self.revealed == inside {
            return Ok(());
        }
        let was_shown = self.shown();
        let was_hiding = self.hide_until.is_some();
        let animated = self.visible && system::animations_enabled();
        if inside {
            // Refresh visual content while still hidden/parked so `build()` never runs
            // during or right after starting the slide-down reveal animation.
            self.refresh(gfx)?;
        }
        self.animation_epoch = self.animation_epoch.wrapping_add(1);
        self.slide_anim = None;
        // SAFETY: Valid bar window handle; harmless when no timer is armed.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), SLIDE_ANIM_TIMER);
            let _ = KillTimer(Some(self.hwnd), HIDE_ANIMATION_TIMER);
        }
        self.revealed = inside;
        self.hide_until = (!inside && animated)
            .then(|| Instant::now() + Duration::from_millis(u64::from(HIDE_FALLBACK_MS)));
        let from_hidden = inside && !was_hiding && !was_shown;
        if !animated {
            self.set_cloaked(false);
            if inside {
                self.reset_surface()?;
            } else {
                self.park_surface()?;
            }
            self.place_inner(true)?;
        } else {
            if from_hidden {
                self.park_surface()?;
                self.set_cloaked(true);
            }
            // Start the slide animation before placing so `slide_animating` genuinely
            // defers synchronous Explorer ABM_SETPOS / push_windows_below on reveal Frame 0.
            let anim_result = self
                .animate_visibility(gfx, inside, from_hidden)
                .and_then(|()| self.place_inner(false));
            if let Err(error) = anim_result {
                muelle_shell::log::line(&format!("animación de barra superior: {error:#}"));
                self.hide_until = None;
                self.slide_anim = None;
                self.set_cloaked(false);
                if inside {
                    self.reset_surface()?;
                } else {
                    self.park_surface()?;
                }
                self.place()?;
            }
        }
        if inside {
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            // SAFETY: `track` is a valid structure with its size initialized.
            unsafe { TrackMouseEvent(&mut track)? };
        }
        Ok(())
    }

    pub(super) fn reveal_lift(&self) -> f32 {
        (self.bounds.bottom - self.bounds.top) as f32
    }

    pub fn is_animating(&self) -> bool {
        self.slide_anim.is_some() || self.mirrors.iter().any(MenuBar::is_animating)
    }

    pub(super) fn set_cloaked(&mut self, cloaked: bool) {
        if self.cloaked == cloaked {
            return;
        }
        let flag = BOOL::from(cloaked);
        // SAFETY: `self.hwnd` is a valid top-level window owned by the UI thread.
        let _ = unsafe {
            DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_CLOAK,
                (&raw const flag).cast(),
                size_of::<BOOL>() as u32,
            )
        };
        self.cloaked = cloaked;
    }

    fn apply_slide_frame(&mut self, progress: f32) -> Result<()> {
        let clamped = progress.clamp(0.0, 1.0);
        self.slide_progress = clamped;
        let offset_y = -self.reveal_lift() * (1.0 - clamped);
        self.surface.SetOffset(Vector3::new(0.0, offset_y, 0.0))?;
        self.surface.SetOpacity(clamped)?;
        Ok(())
    }

    pub(super) fn animate_visibility(
        &mut self,
        gfx: &Gfx,
        shown: bool,
        from_hidden: bool,
    ) -> Result<()> {
        let from = if from_hidden {
            0.0
        } else {
            self.slide_progress
        };
        let to = if shown { 1.0 } else { 0.0 };
        let full_ms = if shown { REVEAL_MS } else { HIDE_MS } as f32;
        let span = (to - from).abs();
        let ms = (full_ms * span).max(16.0).round() as u64;
        let now = Instant::now();
        let waiting_commit = shown && from_hidden;
        self.slide_anim = Some(SlideAnim {
            from,
            to,
            started: now,
            duration: Duration::from_millis(ms),
            waiting_commit,
            commit_requested_at: now,
        });
        self.apply_slide_frame(from)?;
        if waiting_commit {
            let raw_hwnd = self.hwnd.0 as isize;
            let epoch = self.animation_epoch;
            if let Ok(action) = gfx.compositor.RequestCommitAsync() {
                let handler = AsyncActionCompletedHandler::new(move |_, _| {
                    // SAFETY: Only scalar state is posted to the bar HWND on commit.
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(raw_hwnd as *mut _)),
                            REVEAL_COMMIT,
                            WPARAM(epoch),
                            LPARAM(0),
                        );
                    }
                    Ok(())
                });
                let _ = action.SetCompleted(&handler);
            }
        }
        // SAFETY: Valid bar window handle; timers serve as backup for modal loops or tests.
        unsafe {
            SetTimer(Some(self.hwnd), SLIDE_ANIM_TIMER, SLIDE_TIMER_MS, None);
        }
        Ok(())
    }

    pub fn on_reveal_commit(&mut self, epoch: usize) -> Result<()> {
        if epoch != self.animation_epoch {
            return Ok(());
        }
        if let Some(anim) = &mut self.slide_anim
            && anim.waiting_commit
        {
            anim.waiting_commit = false;
            anim.started = Instant::now();
            self.set_cloaked(false);
            let _ = self.step_animation()?;
            return Ok(());
        }
        if self.cloaked && self.shown() {
            self.set_cloaked(false);
        }
        Ok(())
    }

    pub fn step_animation(&mut self) -> Result<bool> {
        let mut active = false;
        for mirror in &mut self.mirrors {
            active |= mirror.step_animation()?;
        }
        let Some(mut anim) = self.slide_anim.take() else {
            return Ok(active);
        };
        if anim.waiting_commit {
            if anim.commit_requested_at.elapsed() >= Duration::from_millis(REVEAL_COMMIT_TIMEOUT_MS)
            {
                anim.waiting_commit = false;
                anim.started = Instant::now();
                self.set_cloaked(false);
            } else {
                self.slide_anim = Some(anim);
                return Ok(true);
            }
        }
        let elapsed = anim.started.elapsed().as_secs_f32();
        let total = anim.duration.as_secs_f32().max(0.001);
        let raw = (elapsed / total).clamp(0.0, 1.0);
        let eased = if anim.to > anim.from {
            1.0 - (1.0 - raw).powi(3)
        } else if raw < 0.5 {
            4.0 * raw * raw * raw
        } else {
            1.0 - (-2.0 * raw + 2.0).powi(3) / 2.0
        };
        let progress = anim.from + (anim.to - anim.from) * eased;
        self.apply_slide_frame(progress)?;
        if raw < 1.0 {
            self.slide_anim = Some(anim);
            return Ok(true);
        }
        // SAFETY: Valid bar window handle; animation reached 1.0.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), SLIDE_ANIM_TIMER);
        }
        if anim.to >= 1.0 {
            self.set_cloaked(false);
            self.reset_surface()?;
            if should_place_after_reveal(
                self.auto_hide,
                self.covered,
                self.reserves(),
                self.was_reserving,
            ) {
                self.place()?;
            }
        } else {
            let raw_hwnd = self.hwnd.0 as isize;
            let epoch = self.animation_epoch;
            // SAFETY: Valid bar window handle; notifies completion handler cleanly.
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(raw_hwnd as *mut _)),
                    HIDE_ANIMATION_DONE,
                    WPARAM(epoch),
                    LPARAM(0),
                );
            }
        }
        Ok(active)
    }

    pub(super) fn park_surface(&mut self) -> Result<()> {
        self.surface.StopAnimation(h!("Offset.Y"))?;
        self.surface.StopAnimation(h!("Opacity"))?;
        self.apply_slide_frame(0.0)
    }

    pub(super) fn reset_surface(&mut self) -> Result<()> {
        self.surface.StopAnimation(h!("Offset.Y"))?;
        self.surface.StopAnimation(h!("Opacity"))?;
        self.apply_slide_frame(1.0)
    }

    pub fn finish_hide(&mut self, gfx: &Gfx, completed_epoch: Option<usize>) -> Result<()> {
        let mut point = POINT::default();
        // SAFETY: Read-only cursor query before completing an exit transition.
        unsafe { GetCursorPos(&mut point)? };
        self.finish_hide_at(gfx, Instant::now(), point, completed_epoch)
    }

    pub(super) fn finish_hide_at(
        &mut self,
        gfx: &Gfx,
        now: Instant,
        point: POINT,
        completed_epoch: Option<usize>,
    ) -> Result<()> {
        // A queued timer from a cancelled transition cannot hide a reopened bar.
        if completed_epoch.is_some_and(|epoch| epoch != self.animation_epoch) {
            return Ok(());
        }
        let Some(deadline) = self.hide_until else {
            return Ok(());
        };
        self.pointer_left_at(gfx, point)?;
        if self.hide_until.is_none() {
            return Ok(());
        }
        if completed_epoch.is_some() || now >= deadline {
            self.hide_until = None;
            self.slide_anim = None;
            self.set_cloaked(false);
            // SAFETY: Valid bar window handle.
            unsafe {
                let _ = KillTimer(Some(self.hwnd), SLIDE_ANIM_TIMER);
            }
        }
        self.place()
    }

    /// A leave notification can already be queued when the hidden window is
    /// shown. Check the pointer rather than hiding a newly revealed bar on it.
    pub fn check_pointer(&mut self, gfx: &Gfx) -> Result<()> {
        if self.panel.is_some() {
            // SAFETY: Read-only Escape state; checked only while a popup is open.
            if unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(0x1B) } < 0 {
                return self.dismiss_island(gfx);
            }
        }
        let mut point = POINT::default();
        // SAFETY: Read-only cursor query in the same DPI context as `bounds`.
        unsafe { GetCursorPos(&mut point)? };
        self.pointer_left_at(gfx, point)
    }

    pub(super) fn pointer_left_at(&mut self, gfx: &Gfx, point: POINT) -> Result<()> {
        let x = (point.x - self.bounds.left) as f32;
        if self.seeking() {
            self.move_progress(x);
            if !primary_button_pressed() {
                self.release_progress(Some(x));
            }
            return self.progress_tick(gfx);
        }
        if let Some(span) = self.volume_drag {
            let y = (point.y - self.bounds.top) as f32;
            self.queue_volume(span, y);
            // A nonactivating background window may not receive mouse-up
            // outside its visible bounds. Reuse the existing popup pointer
            // check to finish the gesture without ever stealing app focus.
            let pressed = primary_button_pressed();
            if pressed {
                return self.paint_volume_preview(gfx);
            }
            self.release_volume(Some(y))?;
        }
        let within_bar = point.x >= self.bounds.left
            && point.x < self.bounds.right
            && point.y >= self.bounds.top
            && point.y < self.bounds.bottom;
        // Include the gap between the island and its popup so crossing it
        // does not close the popup before the pointer reaches its controls.
        let within_panel = self.panel.is_some()
            && x >= self.panel_span.left
            && x < self.panel_span.right
            && point.y >= self.bounds.bottom
            && point.y < hit_zones(self.hwnd.0 as isize).panel_bottom;
        if (within_bar || within_panel) && self.hide_until.is_some() {
            self.hover(gfx, true)?;
        } else if !within_bar && !within_panel {
            self.hover(gfx, false)?;
        }
        Ok(())
    }

    /// Leaving the island sideways still stays inside the full-width bar window.
    pub fn pointer_moved(&mut self, gfx: &Gfx, x: f32, y: f32) -> Result<()> {
        if self.seeking() {
            self.move_progress(x);
            return self.progress_tick(gfx);
        }
        if let Some(span) = self.volume_drag {
            self.queue_volume(span, y);
            return self.paint_volume_preview(gfx);
        }
        let span = if y >= (self.bounds.bottom - self.bounds.top) as f32 {
            self.panel_span
        } else if self.panel == Some(Island::Volume) {
            // Opened from the speaker, not the island: resting on it, or above
            // the slider, keeps it open; moving along the bar closes it.
            self.volume_row_span
        } else {
            self.triggers_span
        };
        if self.panel.is_some() && (x < span.left || x >= span.right) {
            self.dismiss_island(gfx)?;
        } else if self.panel_exit.is_some() && self.panel.is_some() {
            // Pointer moved back into the island/panel while it was closing:
            // catch it mid-air and spring it smoothly back to full scale!
            self.catch_closing_panel(gfx)?;
        }
        self.update_island_hover(x, y)?;
        self.hover(gfx, true)
    }

    pub(super) fn cancel_island_hover(&mut self) {
        if self.hover_island.take().is_some() {
            // SAFETY: Killing a timer owned by our live window.
            unsafe {
                let _ = KillTimer(Some(self.hwnd), ISLAND_HOVER_TIMER);
            }
        }
    }

    fn hovered_island_trigger(&self, x: f32, y: f32) -> Option<Island> {
        self.island_hits.iter().find_map(|hit| match hit.action {
            IslandAction::Toggle(island) if hit.at(x, y) => Some(island),
            _ => None,
        })
    }

    fn update_island_hover(&mut self, x: f32, y: f32) -> Result<()> {
        if !self.widgets.island_hover_expand || self.panel == Some(Island::Volume) {
            self.cancel_island_hover();
            return Ok(());
        }
        let target = self.hovered_island_trigger(x, y);
        match target {
            Some(island) if self.panel != Some(island) => {
                if self.hover_island != Some(island) {
                    self.hover_island = Some(island);
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: self.hwnd,
                        dwHoverTime: 0,
                    };
                    // SAFETY: `track` describes our live window, and the timer belongs to it.
                    unsafe {
                        let _ = TrackMouseEvent(&mut track);
                        SetTimer(
                            Some(self.hwnd),
                            ISLAND_HOVER_TIMER,
                            ISLAND_HOVER_DELAY_MS,
                            None,
                        );
                    }
                }
            }
            _ => self.cancel_island_hover(),
        }
        Ok(())
    }

    /// Expands the island after the pointer dwells on its trigger.
    pub fn island_hover_tick(&mut self, gfx: &Gfx) -> Result<()> {
        let Some(island) = self.hover_island.take() else {
            return Ok(());
        };
        // SAFETY: One-shot timer owned by our live window.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), ISLAND_HOVER_TIMER);
        }
        if !self.widgets.island_hover_expand
            || !self.visible
            || (self.auto_hide && !self.revealed)
            || self.seeking()
            || self.volume_drag.is_some()
            || self.panel == Some(island)
            || self.panel == Some(Island::Volume)
        {
            return Ok(());
        }
        let mut point = POINT::default();
        // SAFETY: Read-only cursor query in the same DPI context as `bounds`.
        unsafe { GetCursorPos(&mut point)? };
        self.island_hover_expand_at(gfx, island, point)
    }

    pub(super) fn island_hover_expand_at(
        &mut self,
        gfx: &Gfx,
        island: Island,
        point: POINT,
    ) -> Result<()> {
        let x = (point.x - self.bounds.left) as f32;
        let y = (point.y - self.bounds.top) as f32;
        if self.hovered_island_trigger(x, y) != Some(island) {
            return Ok(());
        }
        self.panel = Some(island);
        let mut track = TRACKMOUSEEVENT {
            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: self.hwnd,
            dwHoverTime: 0,
        };
        // SAFETY: `track` describes our live window.
        unsafe { TrackMouseEvent(&mut track)? };
        self.refresh(gfx)
    }

    pub(super) fn cancel_panel_close(&mut self) {
        self.panel_epoch = self.panel_epoch.wrapping_add(1);
        self.panel_exit = None;
        // SAFETY: Killing a timer owned by our live window.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), PANEL_CLOSE_TIMER);
        }
    }

    fn catch_closing_panel(&mut self, gfx: &Gfx) -> Result<()> {
        self.cancel_panel_close();
        let Some(visual) = &self.panel_visual else {
            return Ok(());
        };
        let c = &gfx.compositor;
        let ease =
            c.CreateCubicBezierEasingFunction(Vector2::new(0.16, 1.0), Vector2::new(0.3, 1.0))?;
        let duration = TimeSpan {
            Duration: 180 * 10_000,
        };
        let scale = c.CreateVector3KeyFrameAnimation()?;
        scale.SetDuration(duration)?;
        scale.InsertExpressionKeyFrame(0.0, h!("this.StartingValue"))?;
        scale.InsertKeyFrameWithEasingFunction(1.0, Vector3::new(1.0, 1.0, 1.0), &ease)?;

        let slide = c.CreateScalarKeyFrameAnimation()?;
        slide.SetDuration(duration)?;
        slide.InsertExpressionKeyFrame(0.0, h!("this.StartingValue"))?;
        slide.InsertKeyFrameWithEasingFunction(1.0, 0.0, &ease)?;

        let fade = c.CreateScalarKeyFrameAnimation()?;
        fade.SetDuration(duration)?;
        fade.InsertExpressionKeyFrame(0.0, h!("this.StartingValue"))?;
        fade.InsertKeyFrameWithEasingFunction(1.0, 1.0, &ease)?;

        visual.StartAnimation(h!("Scale"), &scale)?;
        visual.StartAnimation(h!("Offset.Y"), &slide)?;
        visual.StartAnimation(h!("Opacity"), &fade)?;
        Ok(())
    }

    pub fn finish_panel_close(&mut self, gfx: &Gfx, completed_epoch: Option<usize>) -> Result<()> {
        if completed_epoch.is_some_and(|epoch| epoch != self.panel_epoch) {
            return Ok(());
        }
        if self.panel_exit.is_none() {
            return Ok(());
        }
        self.cancel_panel_close();
        self.panel_visual = None;
        if self.panel.take().is_some() {
            self.refresh(gfx)?;
        }
        Ok(())
    }

    pub fn dismiss_island(&mut self, gfx: &Gfx) -> Result<()> {
        self.volume_hud_open = false;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), VOLUME_HUD_TIMER);
        }
        self.cancel_island_hover();
        self.cancel_progress();
        self.release_volume(None)?;
        if self.panel.is_none() {
            return Ok(());
        }
        if self.panel_exit.is_some() {
            return Ok(());
        }
        if self.visible
            && system::animations_enabled()
            && let Some(visual) = self.panel_visual.clone()
        {
            self.panel_epoch = self.panel_epoch.wrapping_add(1);
            let epoch = self.panel_epoch;
            let scale_f = self.look.as_ref().map_or(1.0, |look| look.scale);
            let lift = (10.0 * scale_f).round();
            let c = &gfx.compositor;
            let ease =
                c.CreateCubicBezierEasingFunction(Vector2::new(0.4, 0.0), Vector2::new(1.0, 1.0))?;
            let motion = TimeSpan {
                Duration: i64::from(PANEL_CLOSE_MS) * 10_000,
            };
            let fade_dur = TimeSpan {
                Duration: i64::from(PANEL_CLOSE_MS.saturating_sub(20)) * 10_000,
            };

            let scale = c.CreateVector3KeyFrameAnimation()?;
            scale.SetDuration(motion)?;
            scale.InsertExpressionKeyFrame(0.0, h!("this.StartingValue"))?;
            scale.InsertKeyFrameWithEasingFunction(1.0, Vector3::new(0.90, 0.78, 1.0), &ease)?;

            let slide = c.CreateScalarKeyFrameAnimation()?;
            slide.SetDuration(motion)?;
            slide.InsertExpressionKeyFrame(0.0, h!("this.StartingValue"))?;
            slide.InsertKeyFrameWithEasingFunction(1.0, -lift, &ease)?;

            let fade = c.CreateScalarKeyFrameAnimation()?;
            fade.SetDuration(fade_dur)?;
            fade.InsertExpressionKeyFrame(0.0, h!("this.StartingValue"))?;
            fade.InsertKeyFrameWithEasingFunction(1.0, 0.0, &ease)?;

            let batch = c.CreateScopedBatch(CompositionBatchTypes::Animation)?;
            let started = (|| -> Result<()> {
                visual.StartAnimation(h!("Scale"), &scale)?;
                visual.StartAnimation(h!("Offset.Y"), &slide)?;
                visual.StartAnimation(h!("Opacity"), &fade)?;
                Ok(())
            })();
            let window = self.hwnd.0 as isize;
            let completed = batch.Completed(&TypedEventHandler::new(move |_, _| {
                // SAFETY: Posting scalar epoch to our live window on the UI thread.
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(window as *mut _)),
                        PANEL_CLOSE_DONE,
                        WPARAM(epoch),
                        LPARAM(0),
                    );
                }
                Ok(())
            }));
            let ended = batch.End();
            if started.is_ok()
                && ended.is_ok()
                && let Ok(completed) = completed
            {
                self.panel_exit = Some(ExitAnimation { batch, completed });
                // SAFETY: Fallback timer in case the compositor drops the batch completion.
                unsafe {
                    SetTimer(
                        Some(self.hwnd),
                        PANEL_CLOSE_TIMER,
                        PANEL_CLOSE_FALLBACK_MS,
                        None,
                    );
                }
                return Ok(());
            }
        }
        self.cancel_panel_close();
        self.panel_visual = None;
        if self.panel.take().is_some() {
            self.refresh(gfx)?;
        }
        Ok(())
    }

    /// The strip of the screen the bar covers right now: only when visible
    /// in Always Visible mode, or when revealed on screen with `keep_windows_below`.
    pub fn reserved_strip(&self) -> Option<RECT> {
        self.reserves().then_some(self.bounds)
    }

    /// Positions the window and reserves (or frees) its strip of the screen.
    pub(super) fn place(&mut self) -> Result<()> {
        self.place_inner(true)
    }

    pub(super) fn place_inner(&mut self, reset_if_steady: bool) -> Result<()> {
        self.sync_progress_watch();
        let bounds = self.bounds;
        let bar_height = bounds.bottom - bounds.top;
        if bar_height <= 0 {
            return Ok(());
        }
        let hidden = self.auto_hide && !self.revealed;
        if !self.visible || !self.auto_hide {
            self.hide_until = None;
            if !self.visible {
                self.slide_anim = None;
            }
        }
        let slide_animating = self.slide_anim.is_some();
        let on_screen = self.visible && (!hidden || self.hide_until.is_some());
        if let Some(monitor) = &self.accessories {
            monitor.set_visible(on_screen && !hidden);
        }
        self.sync_monitor(self.visible && !hidden);
        if !on_screen {
            self.animation_epoch = self.animation_epoch.wrapping_add(1);
            self.slide_anim = None;
            self.set_cloaked(false);
            // SAFETY: Valid bar window handle.
            unsafe {
                let _ = KillTimer(Some(self.hwnd), SLIDE_ANIM_TIMER);
            }
            // Keep the hidden tree transparent. Restoring opacity here races
            // HWND hiding and flashes its last opaque frame on the next show.
            self.park_surface()?;
        } else if !self.auto_hide && reset_if_steady && !slide_animating {
            self.set_cloaked(false);
            self.reset_surface()?;
        }
        // Reserve top clearance only while the bar actually shows and `reserves()`
        // is true; while hidden, free the strip and restore windows to full height.
        // While revealing via `slide_anim`, defer Explorer `ABM_SETPOS` until settled
        // so synchronous shell RPC never stalls Frame 0.
        let reserving = self.reserves();
        let strip = if reserving { bar_height } else { 0 };
        if (!slide_animating || !reserving)
            && let Some(appbar) = &mut self.appbar
        {
            appbar.reserve(Edge::Top, bounds, strip);
        }
        let prev_reserving = self.was_reserving;
        let first_sync = !self.clearance_synced;
        if !slide_animating || !reserving {
            self.was_reserving = reserving;
            self.clearance_synced = true;
            if !prev_reserving && reserving && (self.hide_setting || self.smart) {
                self.pushed_windows = muelle_shell::tracker::push_windows_below(bounds);
            } else if !reserving
                && (prev_reserving || (first_sync && (self.hide_setting || self.smart)))
            {
                muelle_shell::tracker::restore_windows_above(bounds, &mut self.pushed_windows);
            }
        }
        // Hidden, the bar keeps no window on screen, not even a thin strip:
        // a strip along the top edge took the clicks meant for the close
        // button of maximized windows and for browser tabs. The edge watcher
        // watches the pointer instead.
        let show = if on_screen {
            SWP_SHOWWINDOW
        } else {
            SWP_HIDEWINDOW
        };
        // SAFETY: Our own live window.
        unsafe {
            SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                bounds.left,
                bounds.top,
                bounds.right - bounds.left,
                self.visual_height,
                SWP_NOACTIVATE | show,
            )?;
            if on_screen && (self.auto_hide || self.panel.is_some()) {
                // TrackMouseEvent may report a leave immediately after showing
                // a window. Check real geometry while revealed, including if
                // no further WM_MOUSEMOVE reaches this window.
                SetTimer(Some(self.hwnd), POINTER_TIMER, POINTER_CHECK_MS, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), POINTER_TIMER);
            }
            let _ = KillTimer(Some(self.hwnd), HIDE_ANIMATION_TIMER);
            if let Some(deadline) = self.hide_until {
                let wait = deadline.saturating_duration_since(Instant::now());
                SetTimer(
                    Some(self.hwnd),
                    HIDE_ANIMATION_TIMER,
                    (wait.as_millis() as u32).max(1),
                    None,
                );
            }
        }
        edge_watch::set_menu_bar(self.hwnd, (self.visible && hidden).then_some(bounds));
        self.release_music_if_hidden();
        self.sync_outside_click_hook()
    }

    /// The edge watcher has verified the pointer's dwell on this bar.
    pub fn edge_rested(&mut self, gfx: &Gfx, point: POINT) -> Result<()> {
        if self.visible && self.auto_hide && !self.revealed {
            if muelle_shell::tracker::caption_button_at(point, self.bounds) {
                edge_watch::retry_on_move(edge_watch::Target::MenuBar(self.hwnd.0 as isize));
            } else {
                self.hover(gfx, true)?;
            }
        }
        Ok(())
    }

    pub(super) fn sync_outside_click_hook(&mut self) -> Result<()> {
        let needed =
            self.panel_span.width() > 0.0 && self.visible && (!self.auto_hide || self.revealed);
        if needed && self.outside_click_hook.is_none() {
            // SAFETY: This process owns the hook procedure and installs the hook
            // only while the panel is visible.
            let module = unsafe { GetModuleHandleW(None)? };
            let hook = unsafe {
                SetWindowsHookExW(
                    WH_MOUSE_LL,
                    Some(outside_click_proc),
                    Some(module.into()),
                    0,
                )?
            };
            ISLAND_HOOK_WINDOW.store(self.hwnd.0 as isize, Ordering::Relaxed);
            self.outside_click_hook = Some(hook);
        } else if !needed && let Some(hook) = self.outside_click_hook {
            // SAFETY: This hook was installed by this MenuBar.
            unsafe { UnhookWindowsHookEx(hook)? };
            self.outside_click_hook = None;
            let _ = ISLAND_HOOK_WINDOW.compare_exchange(
                self.hwnd.0 as isize,
                0,
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
        }
        Ok(())
    }
}

pub(super) const fn reserves_clearance(
    visible: bool,
    hide_setting: bool,
    smart: bool,
    auto_hide: bool,
    revealed: bool,
    keep_windows_below: bool,
) -> bool {
    visible && ((!hide_setting && !smart) || (keep_windows_below && (!auto_hide || revealed)))
}

pub(super) const fn should_place_after_reveal(
    auto_hide: bool,
    covered: bool,
    reserves: bool,
    was_reserving: bool,
) -> bool {
    (!auto_hide && !covered) || (reserves && !was_reserving)
}

#[cfg(test)]
mod clearance_tests {
    use super::{reserves_clearance, should_place_after_reveal};

    #[test]
    fn automatic_and_intelligent_reserve_only_while_bar_is_open() {
        // Always visible reserves while visible, never during fullscreen (`!visible`).
        assert!(reserves_clearance(true, false, false, false, false, false));
        assert!(!reserves_clearance(false, false, false, false, false, true));

        // Automatic hiding + keep_windows_below: hidden => full screen, opened => reserves strip.
        assert!(!reserves_clearance(true, true, false, true, false, true));
        assert!(reserves_clearance(true, true, false, true, true, true));
        assert!(!reserves_clearance(true, true, false, true, true, false));

        // Intelligent hiding + keep_windows_below: covered/hidden => full screen, shown/hovered => reserves.
        assert!(!reserves_clearance(true, false, true, true, false, true));
        assert!(reserves_clearance(true, false, true, true, true, true));
        assert!(reserves_clearance(true, false, true, false, false, true));

        // Automatic reveal commits deferred clearance once its slide finishes.
        assert!(should_place_after_reveal(true, false, true, false));
        assert!(!should_place_after_reveal(true, false, false, false));
        assert!(should_place_after_reveal(false, false, false, false));
    }
}
