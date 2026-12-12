//! Dock Clock lifecycle, minute-aligned Win32 timer, hover zoom spring, and menu actions.
use std::time::Instant;

use anyhow::Result;
use chrono::Timelike;
use muelle_config::DockWidgetPosition;
use muelle_shell::system;
use windows::Win32::{
    Foundation::{HWND, LPARAM, POINT, WPARAM},
    UI::WindowsAndMessaging::{KillTimer, PostMessageW, SetTimer, WM_APP},
};

use super::{
    App, HIDE_DELAY_MS, HIDE_TIMER, MAIN_WINDOW, MenuItem, MenuRequest, MenuTarget, Outside,
};
use crate::{
    clock_widget::{Card, Key, Model},
    dock_widgets, menu,
};

pub(super) const EVENT: u32 = WM_APP + 148;
pub(super) const TIMER: usize = 27;

const SETTINGS: u32 = 2;
const DISABLE: u32 = 3;

pub(super) struct State {
    pub(super) card: Option<Card>,
    pub(super) hovering: bool,
    pub(super) hover_zoom: muelle_core::spring::Spring,
    locked: bool,
    sleeping: bool,
    revision: u64,
    last_text: Option<(String, String, String)>,
    armed: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            card: None,
            hovering: false,
            hover_zoom: muelle_core::spring::Spring::at(1.0, super::HOVER_OMEGA),
            locked: false,
            sleeping: false,
            revision: 0,
            last_text: None,
            armed: false,
        }
    }
}

pub(crate) fn signal(source: HWND, event: usize) {
    // SAFETY: Posts message safely onto main Dock thread without re-entering handlers.
    unsafe {
        let _ = PostMessageW(
            Some(HWND(
                MAIN_WINDOW.load(std::sync::atomic::Ordering::Relaxed) as *mut _
            )),
            EVENT,
            WPARAM(event),
            LPARAM(source.0 as isize),
        );
    }
}

fn persist_dock_clock_enabled(enabled: bool) -> Result<()> {
    muelle_config::update_preferences(
        &muelle_config::default_path(),
        serde_json::Map::from_iter([("dockClock".to_owned(), serde_json::Value::Bool(enabled))]),
    )?;
    Ok(())
}

fn persist_dock_clock_position(position: DockWidgetPosition) -> Result<()> {
    let val = serde_json::to_value(position)?;
    muelle_config::update_preferences(
        &muelle_config::default_path(),
        serde_json::Map::from_iter([("dockClockPosition".to_owned(), val)]),
    )?;
    Ok(())
}

impl App {
    pub(super) fn dock_clock_holds_open(&self) -> bool {
        self.dock_clock.hovering
    }

    pub(super) fn dock_clock_locked(&mut self, locked: bool) {
        self.dock_clock.locked = locked;
        self.sync_dock_clock();
    }

    pub(super) fn dock_clock_suspended(&mut self, sleeping: bool) {
        self.dock_clock.sleeping = sleeping;
        if sleeping {
            self.suspend_dock_clock_view();
        } else {
            self.dock_clock.revision = self.dock_clock.revision.wrapping_add(1);
            self.sync_dock_clock();
        }
    }

    pub(super) fn dock_clock_resumed(&mut self) -> Result<()> {
        self.dock_clock.last_text = None;
        self.dock_clock.revision = self.dock_clock.revision.wrapping_add(1);
        self.sync_dock_clock();
        Ok(())
    }

    pub(super) fn suspend_dock_clock_view(&mut self) {
        let hovered = std::mem::take(&mut self.dock_clock.hovering);
        self.dock_clock.hover_zoom = muelle_core::spring::Spring::at(1.0, super::HOVER_OMEGA);
        self.dock_clock.card = None;
        self.arm_dock_clock_timer(false);
        if hovered && self.config.hides_automatically() {
            // SAFETY: Valid input HWND owned by this UI thread.
            unsafe {
                SetTimer(Some(self.input), HIDE_TIMER, HIDE_DELAY_MS, None);
            }
        }
    }

    fn dock_clock_visible(&self) -> bool {
        self.config.dock_clock
            && !self.dock_clock.locked
            && !self.dock_clock.sleeping
            && !self.fullscreen
            && self.moving_since.is_none()
            && self.slide.value < 1.0
    }

    fn arm_dock_clock_timer(&mut self, enable: bool) {
        if !enable {
            if self.dock_clock.armed {
                // SAFETY: Valid HWND on this UI thread.
                unsafe {
                    let _ = KillTimer(Some(self.input), TIMER);
                }
                self.dock_clock.armed = false;
            }
            return;
        }
        let now = chrono::Local::now();
        let secs = u64::from(now.second());
        let ms_into_sec = u64::from(now.timestamp_subsec_millis());
        let delay = 60_050u64
            .saturating_sub(secs * 1000 + ms_into_sec)
            .clamp(250, 60_050) as u32;
        // SAFETY: Valid HWND on this UI thread.
        unsafe {
            SetTimer(Some(self.input), TIMER, delay, None);
        }
        self.dock_clock.armed = true;
    }

    pub(super) fn dock_clock_tick(&mut self) -> Result<()> {
        self.dock_clock.armed = false;
        if self.dock_clock_visible() {
            self.sync_dock_clock();
        }
        Ok(())
    }

    pub(super) fn sync_dock_clock(&mut self) {
        if !self.dock_clock_visible() {
            self.suspend_dock_clock_view();
            return;
        }
        let Some(stage) = self.stage.as_ref() else {
            self.suspend_dock_clock_view();
            return;
        };
        let Some(placement) = stage.clock_place else {
            self.suspend_dock_clock_view();
            return;
        };

        let parts = system::clock_parts();
        if self.dock_clock.last_text.as_ref() != Some(&parts) {
            self.dock_clock.last_text = Some(parts.clone());
            self.dock_clock.revision = self.dock_clock.revision.wrapping_add(1);
        }
        let (date_full, date_short, time) = parts;
        let key = Key {
            placement,
            screen: stage.key.screen,
            style: stage.key.dock_style(),
            scale: stage.scale,
            revision: self.dock_clock.revision,
        };
        if key.visible_bounds().is_none() {
            self.suspend_dock_clock_view();
            return;
        }

        if let Some(view) = &mut self.dock_clock.card
            && view.key.same_surface(key)
        {
            let _ = view.set_hover_scale(self.dock_clock.hover_zoom.value);
            if let Err(error) = view.reposition(key) {
                muelle_shell::log::line(&format!("reloj del dock: {error:#}"));
                self.suspend_dock_clock_view();
            } else {
                self.arm_dock_clock_timer(true);
            }
            return;
        }

        let model = Model {
            time,
            date_full,
            date_short,
        };
        let is_new = self.dock_clock.card.is_none();
        let result = if let Some(view) = &mut self.dock_clock.card {
            view.update(&self.gfx, key, &model)
        } else {
            Card::new(&self.gfx, key, &model).map(|view| self.dock_clock.card = Some(view))
        };
        if is_new
            && self.config.hides_automatically()
            && let Some(view) = &self.dock_clock.card
            && self.pointer_window_at_cursor() == Some(view.hwnd())
        {
            let _ = self.adopt_card_hover(view.hwnd());
        }
        if let Some(view) = &mut self.dock_clock.card {
            let _ = view.set_hover_scale(self.dock_clock.hover_zoom.value);
        }
        if let Err(error) = result {
            muelle_shell::log::line(&format!("tarjeta de reloj: {error:#}"));
            self.suspend_dock_clock_view();
            return;
        }
        self.arm_dock_clock_timer(true);
    }

    pub(super) fn dock_clock_event(
        &mut self,
        source: HWND,
        event: usize,
    ) -> Result<Option<Outside>> {
        let Some(card) = &self.dock_clock.card else {
            return Ok(None);
        };
        if card.hwnd() != source {
            return Ok(None);
        }
        if event < 2 {
            self.dock_clock.hovering = event == 1;
            self.dock_clock.hover_zoom.omega =
                (4200.0 / self.detailed.dock.weather_hover_ms.max(40) as f32).clamp(8.0, 80.0);
            self.dock_clock.hover_zoom.target = if event == 1 {
                let cap = if card.key.placement.edge.is_vertical() {
                    1.06
                } else {
                    1.08
                };
                self.detailed.dock.weather_hover_scale.clamp(1.0, cap)
            } else {
                1.0
            };
            if self.drag.is_some() || self.drag_over || self.switching {
                return Ok(None);
            }
            self.last_frame = Instant::now();
            if event == 1
                && (self.hovering
                    || self.pointed
                    || self.amount.target != 0.0
                    || self.slide.target != 0.0
                    || self.preview.is_some())
            {
                self.hovering = false;
                self.pointed = false;
                self.hovered = None;
                self.amount.target = 0.0;
                self.slide.target = 0.0;
                self.close_preview();
                self.place_windows()?;
                self.render()?;
            } else {
                self.sync_dock_clock();
            }
            if event == 1 {
                unsafe {
                    let _ = KillTimer(Some(self.input), HIDE_TIMER);
                }
            }
            if event == 0 && self.config.hides_automatically() {
                unsafe {
                    SetTimer(Some(self.input), HIDE_TIMER, HIDE_DELAY_MS, None);
                }
            }
            return Ok(None);
        }
        if self.drag.is_some() || self.drag_over || self.switching {
            return Ok(None);
        }
        if event == 2 {
            return self.open_notification_center_from_dock();
        }

        let r = card.key.placement.bounds;
        let placement = self
            .stage
            .as_ref()
            .map_or(menu::Placement::Above, super::Stage::menu_placement);
        let anchor = match placement {
            menu::Placement::Left => POINT {
                x: r.left,
                y: (r.top + r.bottom) / 2,
            },
            menu::Placement::Right => POINT {
                x: r.right,
                y: (r.top + r.bottom) / 2,
            },
            _ => POINT {
                x: (r.left + r.right) / 2,
                y: r.top,
            },
        };
        let (date_full, _, time) = system::clock_parts();
        let t = crate::strings::text();
        let mut items = vec![
            MenuItem::Header(format!("{} · {time} · {date_full}", t.dock_clock_title)),
            MenuItem::Separator,
        ];
        dock_widgets::append_position_menu_items(&mut items, self.config.dock_clock_position);
        items.extend([
            MenuItem::Separator,
            MenuItem::action(SETTINGS, t.dock_clock_settings),
            MenuItem::action(DISABLE, t.dock_clock_hide),
        ]);
        Ok(Some(Outside::Menu(MenuRequest {
            gfx: self.gfx.clone(),
            target: MenuTarget::Clock,
            items,
            anchor,
            placement,
            look: card.key.style.look,
        })))
    }

    pub(super) fn dock_clock_command(&mut self, command: u32) -> Result<Option<Outside>> {
        if let Some(pos) = dock_widgets::position_from_command(command) {
            if pos != self.config.dock_clock_position {
                persist_dock_clock_position(pos)?;
                self.config.dock_clock_position = pos;
                self.detailed.dock.clock_position = pos;
                self.refresh_dock()?;
                self.place_windows()?;
                self.render()?;
            }
            return Ok(None);
        }
        Ok(match command {
            SETTINGS => Some(Outside::OpenSettings),
            DISABLE => {
                persist_dock_clock_enabled(false)?;
                self.config.dock_clock = false;
                self.detailed.dock.show_clock = false;
                self.sync_dock_clock();
                self.refresh_dock()?;
                self.hide_if_unused()?;
                None
            }
            _ => None,
        })
    }

    pub(super) fn dock_clock_after_menu(&mut self, pointer: HWND) {
        self.dock_clock.hovering = self
            .dock_clock
            .card
            .as_ref()
            .is_some_and(|card| card.track_after_menu(pointer == card.hwnd()));
    }
}
