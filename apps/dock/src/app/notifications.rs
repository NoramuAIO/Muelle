//! Dock integration for Muelle Notification, Calendar & Focus Center.

use anyhow::Result;
use chrono::Utc;
use muelle_core::calendar::FocusState;
use muelle_shell::{
    notifications::{self, NotificationState},
    system::monitor_at,
};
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

    pub(super) fn open_notification_center_from_dock(&mut self) -> Result<Option<Outside>> {
        if self.config.menu_bar_notification_center
            && let Some(mon) = muelle_shell::system::primary_monitor()
        {
            if self.notif_center.take().is_some() {
                return Ok(None);
            }
            self.dismiss_floating_panels(false);
            self.focus_timer
                .set_default_minutes(self.detailed.calendar.focus_default_minutes);
            let bar_bounds = self.menubar.as_ref().map_or(
                RECT {
                    left: mon.screen.left,
                    top: mon.screen.top,
                    right: mon.screen.right,
                    bottom: mon.screen.top + 8,
                },
                |bar| bar.bounds(),
            );
            let center = NotificationCenter::open(
                &self.gfx,
                mon.screen,
                bar_bounds,
                mon.scale,
                crate::appearance::notification_center(),
                self.center_config(),
                &self.notif_state,
                &self.focus_timer,
            )?;
            self.notif_center = Some(center);
            return Ok(None);
        }
        let target = self
            .config
            .menu_bar_clock_target
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("ms-settings:dateandtime")
            .to_owned();
        Ok(Some(Outside::Open(target)))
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
            DecodedEvent::CancelPress => {
                if let Some(center) = &mut self.notif_center {
                    center.cancel_press();
                }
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
                        if let Some(center) = &self.notif_center {
                            for item in center.visible_items(&self.notif_state) {
                                if item.is_alarm_like() {
                                    notifications::invoke_toast_action_async(item, None);
                                }
                            }
                        }
                        let latest = self
                            .notif_center
                            .as_ref()
                            .map_or(0, NotificationCenter::latest_arrival)
                            .max(Utc::now().timestamp());
                        self.notif_state.clear_all(latest);
                        notifications::prune_non_alarm_history(&self.notif_state);
                        self.persist_notif_state();
                        self.toast_overlay = None;
                        crate::toast_notifications::arm_timer(self.input, false);
                        if let Some(center) = &mut self.notif_center {
                            center.rebuild(&self.gfx, &self.notif_state, &self.focus_timer)?;
                        }
                    }
                    CenterAction::DismissItem(id) => {
                        let dismissed_item = self
                            .notif_center
                            .as_ref()
                            .and_then(|center| center.find_item(id));
                        if let Some(item) = dismissed_item
                            && item.is_alarm_like()
                        {
                            notifications::invoke_toast_action_async(item, None);
                        }
                        self.dismiss_notification_locally(id)?;
                    }
                    CenterAction::InvokeAction(id, action_idx) => {
                        let target_item = self
                            .notif_center
                            .as_ref()
                            .and_then(|center| center.find_item(id));
                        if let Some(item) = target_item
                            && let Some(btn) = item.actions.get(action_idx).cloned()
                        {
                            notifications::invoke_toast_action_async(item, Some(btn.clone()));
                            let closes_item =
                                btn.arguments.to_ascii_lowercase().contains("dismiss")
                                    || btn.arguments.to_ascii_lowercase().contains("snooze")
                                    || btn.activation_type.eq_ignore_ascii_case("background")
                                    || btn.activation_type.eq_ignore_ascii_case("system");
                            if closes_item {
                                self.dismiss_notification_locally(id)?;
                            }
                        }
                    }
                    CenterAction::DismissEmpty => {
                        self.notif_center = None;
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

    fn dismiss_notification_locally(&mut self, id: i64) -> Result<()> {
        self.notif_state.dismiss(id);
        notifications::prune_non_alarm_history(&self.notif_state);
        self.persist_notif_state();
        if let Some(overlay) = &mut self.toast_overlay
            && !overlay.dismiss(&self.gfx, id)?
        {
            self.toast_overlay = None;
            crate::toast_notifications::arm_timer(self.input, false);
        }
        if let Some(center) = &mut self.notif_center {
            center.rebuild(&self.gfx, &self.notif_state, &self.focus_timer)?;
        }
        Ok(())
    }

    pub(super) fn sync_toast_watcher(&mut self) {
        if self.config.notifications_custom_toasts {
            if self.toast_watch.is_none() {
                self.toast_watch =
                    crate::toast_notifications::ToastWatch::start(self.input.0 as isize);
            }
        } else {
            self.toast_watch = None;
            self.toast_overlay = None;
            crate::toast_notifications::arm_timer(self.input, false);
        }
    }

    pub(super) fn toast_arrived(&mut self, ptr: isize) -> Result<()> {
        let update = crate::toast_notifications::take_arrived(ptr);
        if let Some(overlay) = &mut self.toast_overlay
            && !overlay.sync_live_ids(&self.gfx, &update.live_ids)?
        {
            self.toast_overlay = None;
            crate::toast_notifications::arm_timer(self.input, false);
        }
        if let Some(center) = &self.notif_center {
            center.reload_async();
        }
        if !self.config.notifications_custom_toasts || self.notif_state.dnd || self.fullscreen {
            return Ok(());
        }
        let filtered: Vec<_> = update
            .fresh
            .into_iter()
            .filter(|i| {
                i.arrival_unix > self.notif_state.cleared_before
                    && !self.notif_state.dismissed_ids.contains(&i.id)
            })
            .collect();
        if filtered.is_empty() {
            return Ok(());
        }
        let top_inset = self
            .menubar
            .as_ref()
            .map_or(0, |b| b.bounds().bottom - b.bounds().top);
        let look = crate::appearance::notification_center();
        let next = crate::toast_notifications::ToastOverlay::push(
            self.toast_overlay.take(),
            &self.gfx,
            filtered,
            look,
            top_inset,
        )?;
        self.toast_overlay = next;
        crate::toast_notifications::arm_timer(self.input, self.toast_overlay.is_some());
        Ok(())
    }

    pub(super) fn toast_tick(&mut self) -> Result<()> {
        let mut pt = POINT::default();
        // SAFETY: Read-only cursor query for toast hover pause.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt);
        }
        if let Some(overlay) = &mut self.toast_overlay
            && !overlay.prune_expired(&self.gfx, pt)?
        {
            self.toast_overlay = None;
            crate::toast_notifications::arm_timer(self.input, false);
        }
        Ok(())
    }

    pub(super) fn toast_event(&mut self, hwnd: HWND, raw: isize) -> Result<Option<Outside>> {
        if !self
            .toast_overlay
            .as_ref()
            .is_some_and(|o| o.hwnd() == hwnd)
        {
            return Ok(None);
        }
        match crate::toast_notifications::decode(raw) {
            crate::start_menu::DecodedEvent::Close | crate::start_menu::DecodedEvent::CloseAll => {
                self.toast_overlay = None;
                crate::toast_notifications::arm_timer(self.input, false);
            }
            crate::start_menu::DecodedEvent::Press(point) => {
                if let Some(overlay) = &mut self.toast_overlay {
                    overlay.handle_press(point);
                }
            }
            crate::start_menu::DecodedEvent::Release(point) => {
                let action = self
                    .toast_overlay
                    .as_mut()
                    .and_then(|o| o.handle_release(point));
                match action {
                    Some(crate::toast_notifications::ToastAction::DismissToast(id)) => {
                        let dismissed_item = self
                            .toast_overlay
                            .as_ref()
                            .and_then(|o| o.item(id))
                            .cloned();
                        if let Some(item) = dismissed_item
                            && item.is_alarm_like()
                        {
                            notifications::invoke_toast_action_async(item, None);
                        }
                        self.dismiss_notification_locally(id)?;
                    }
                    Some(crate::toast_notifications::ToastAction::InvokeAction(id, btn)) => {
                        let target_item = self
                            .toast_overlay
                            .as_ref()
                            .and_then(|o| o.item(id))
                            .cloned();
                        if let Some(item) = target_item {
                            notifications::invoke_toast_action_async(item, Some(btn.clone()));
                        }
                        let closes_item = btn.arguments.to_ascii_lowercase().contains("dismiss")
                            || btn.arguments.to_ascii_lowercase().contains("snooze")
                            || btn.activation_type.eq_ignore_ascii_case("background")
                            || btn.activation_type.eq_ignore_ascii_case("system");
                        if closes_item {
                            self.dismiss_notification_locally(id)?;
                        } else if let Some(overlay) = &mut self.toast_overlay
                            && !overlay.dismiss(&self.gfx, id)?
                        {
                            self.toast_overlay = None;
                            crate::toast_notifications::arm_timer(self.input, false);
                        }
                    }
                    Some(crate::toast_notifications::ToastAction::DismissAll) => {
                        self.toast_overlay = None;
                        crate::toast_notifications::arm_timer(self.input, false);
                    }
                    Some(crate::toast_notifications::ToastAction::OpenCenter) => {
                        self.toast_overlay = None;
                        crate::toast_notifications::arm_timer(self.input, false);
                        if self.config.menu_bar_notification_center
                            && let Some(bar) = &self.menubar
                            && let Some(mon) = muelle_shell::system::primary_monitor()
                        {
                            return Ok(Some(Outside::ToggleNotificationCenter {
                                screen: mon.screen,
                                bar: bar.bounds(),
                            }));
                        }
                        return self.open_notification_center_from_dock();
                    }
                    None => {}
                }
            }
            _ => {}
        }
        Ok(None)
    }
}
