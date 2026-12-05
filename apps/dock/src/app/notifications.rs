//! Dock integration for Muelle Notification, Calendar & Focus Center.

use anyhow::Result;
use chrono::Utc;
use muelle_core::calendar::FocusState;
use muelle_shell::{notifications::NotificationState, system::monitor_at};
use windows::Win32::{
    Foundation::{HWND, POINT, RECT},
    UI::WindowsAndMessaging::{KillTimer, SetTimer},
};

use crate::notification_center::{
    CenterAction, CenterConfig, DecodedEvent, FOCUS_TIMER, NotificationCenter, decode_event,
};

use super::{App, Outside};

impl App {
    fn center_config(&self) -> CenterConfig {
        CenterConfig::from_configs(&self.config, &self.detailed.calendar)
    }

    pub(super) fn toggle_notification_center(
        &mut self,
        screen: RECT,
        bar_bounds: RECT,
    ) -> Result<()> {
        if self.notif_center.take().is_some() {
            return Ok(());
        }
        if !self.config.menu_bar || !self.config.menu_bar_notification_center {
            return Ok(());
        }
        self.dismiss_floating_panels(false);
        self.focus_timer
            .set_default_minutes(self.detailed.calendar.focus_default_minutes);
        let scale = monitor_at(POINT {
            x: bar_bounds.left + 8,
            y: bar_bounds.top + 8,
        })
        .map_or(1.0, |monitor| monitor.scale);
        let center = NotificationCenter::open(
            &self.gfx,
            screen,
            bar_bounds,
            scale,
            crate::appearance::notification_center(),
            self.center_config(),
            &self.notif_state,
            &self.focus_timer,
        )?;
        self.notif_center = Some(center);
        Ok(())
    }

    pub(super) fn sync_notification_center(&mut self) -> Result<()> {
        if !self.config.menu_bar || !self.config.menu_bar_notification_center {
            self.notif_center = None;
            return Ok(());
        }
        self.focus_timer
            .set_default_minutes(self.detailed.calendar.focus_default_minutes);
        let cfg = self.center_config();
        let look = crate::appearance::notification_center();
        if let Some(center) = &mut self.notif_center {
            center.cfg = cfg;
            center.look = look;
            center.rebuild(&self.gfx, &self.notif_state, &self.focus_timer)?;
        }
        Ok(())
    }

    pub(super) fn notification_center_loaded(&mut self, hwnd: HWND, ptr: isize) -> Result<()> {
        let items = crate::notification_center::take_loaded_items(ptr);
        if let Some(center) = &mut self.notif_center
            && center.hwnd() == hwnd
        {
            center.set_items(&self.gfx, items, &self.notif_state, &self.focus_timer)?;
        }
        Ok(())
    }

    pub(super) fn notification_center_event(
        &mut self,
        hwnd: HWND,
        raw: isize,
    ) -> Result<Option<Outside>> {
        if !self
            .notif_center
            .as_ref()
            .is_some_and(|center| center.hwnd() == hwnd)
        {
            return Ok(None);
        }
        match decode_event(raw) {
            DecodedEvent::Close => {
                self.notif_center = None;
            }
            DecodedEvent::Scroll(delta) => {
                if let Some(center) = &mut self.notif_center {
                    center.scroll(delta)?;
                }
            }
            DecodedEvent::Press(point) => {
                if let Some(center) = &mut self.notif_center {
                    center.handle_press(point, &self.notif_state);
                }
            }
            DecodedEvent::Release(point) => {
                let action = self
                    .notif_center
                    .as_mut()
                    .and_then(|center| center.handle_release(point, &self.notif_state));
                let Some(action) = action else {
                    return Ok(None);
                };
                match action {
                    CenterAction::OpenSettings => {
                        self.notif_center = None;
                        return Ok(Some(Outside::Open("ms-settings:notifications".into())));
                    }
                    CenterAction::ToggleDnd => {
                        self.notif_state.dnd = !self.notif_state.dnd;
                        self.persist_notif_state();
                        if let Some(center) = &mut self.notif_center {
                            center.rebuild(&self.gfx, &self.notif_state, &self.focus_timer)?;
                        }
                    }
                    CenterAction::ClearAll => {
                        let latest = self
                            .notif_center
                            .as_ref()
                            .map_or(0, NotificationCenter::latest_arrival)
                            .max(Utc::now().timestamp());
                        self.notif_state.clear_all(latest);
                        self.persist_notif_state();
                        if let Some(center) = &mut self.notif_center {
                            center.rebuild(&self.gfx, &self.notif_state, &self.focus_timer)?;
                        }
                    }
                    CenterAction::DismissItem(id) => {
                        self.notif_state.dismiss(id);
                        self.persist_notif_state();
                        if let Some(center) = &mut self.notif_center {
                            center.rebuild(&self.gfx, &self.notif_state, &self.focus_timer)?;
                        }
                    }
                    CenterAction::PrevMonth => {
                        if let Some(center) = &mut self.notif_center {
                            center.shift_month(
                                &self.gfx,
                                -1,
                                &self.notif_state,
                                &self.focus_timer,
                            )?;
                        }
                    }
                    CenterAction::NextMonth => {
                        if let Some(center) = &mut self.notif_center {
                            center.shift_month(
                                &self.gfx,
                                1,
                                &self.notif_state,
                                &self.focus_timer,
                            )?;
                        }
                    }
                    CenterAction::JumpToday => {
                        if let Some(center) = &mut self.notif_center {
                            center.jump_today(&self.gfx, &self.notif_state, &self.focus_timer)?;
                        }
                    }
                    CenterAction::FocusMinus => {
                        let step = self.detailed.calendar.focus_step_minutes.max(1) as i32;
                        self.focus_timer.adjust_minutes(-step);
                        if let Some(center) = &mut self.notif_center {
                            center.rebuild(&self.gfx, &self.notif_state, &self.focus_timer)?;
                        }
                    }
                    CenterAction::FocusPlus => {
                        let step = self.detailed.calendar.focus_step_minutes.max(1) as i32;
                        self.focus_timer.adjust_minutes(step);
                        if let Some(center) = &mut self.notif_center {
                            center.rebuild(&self.gfx, &self.notif_state, &self.focus_timer)?;
                        }
                    }
                    CenterAction::FocusToggle => {
                        self.focus_timer.toggle();
                        self.sync_focus_timer();
                        if let Some(center) = &mut self.notif_center {
                            center.rebuild(&self.gfx, &self.notif_state, &self.focus_timer)?;
                        }
                    }
                    CenterAction::FocusReset => {
                        self.focus_timer.reset();
                        self.sync_focus_timer();
                        if let Some(center) = &mut self.notif_center {
                            center.rebuild(&self.gfx, &self.notif_state, &self.focus_timer)?;
                        }
                    }
                }
            }
        }
        Ok(None)
    }

    pub(super) fn focus_timer_tick(&mut self) -> Result<()> {
        let finished = self.focus_timer.tick_second();
        if finished || self.focus_timer.state() != FocusState::Running {
            self.sync_focus_timer();
        }
        if let Some(center) = &mut self.notif_center {
            center.rebuild(&self.gfx, &self.notif_state, &self.focus_timer)?;
        }
        Ok(())
    }

    fn sync_focus_timer(&self) {
        // Active 1s timer only while Focus countdown runs; zero idle polling otherwise.
        unsafe {
            if self.focus_timer.state() == FocusState::Running {
                SetTimer(Some(self.input), FOCUS_TIMER, 1000, None);
            } else {
                let _ = KillTimer(Some(self.input), FOCUS_TIMER);
            }
        }
    }

    fn persist_notif_state(&self) {
        let state = self.notif_state.clone();
        std::thread::Builder::new()
            .name("muelle-notif-state".into())
            .spawn(move || {
                let _ = state.save(&NotificationState::default_path());
            })
            .ok();
    }
}
