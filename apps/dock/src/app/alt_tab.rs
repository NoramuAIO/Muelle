//! Dock integration for Muelle's redesigned custom Alt+Tab window switcher
//! and live detailed-config reloading (`%APPDATA%\Muelle\configs\*.json`).

use anyhow::Result;
use muelle_config::DetailedConfigs;
use muelle_shell::{
    system::primary_monitor,
    tracker,
    winkey::{ALT_TAB_CANCEL, ALT_TAB_COMMIT, ALT_TAB_NAV, ALT_TAB_STEP, set_alt_tab_active},
};
use windows::Win32::Foundation::HWND;

use crate::alt_tab::{
    AltTabSwitcher, SwitcherEntry, SwitcherHit, SwitcherWindowEvent, decode_switcher_event,
};

use super::{App, Outside, preferences::save_settings};

impl App {
    pub(super) fn alt_tab_key_event(
        &mut self,
        kind: usize,
        param: isize,
    ) -> Result<Option<Outside>> {
        if !self.config.alt_tab_custom || !self.detailed.alt_tab.custom_enabled {
            set_alt_tab_active(false);
            self.alt_tab = None;
            return Ok(None);
        }
        match kind {
            ALT_TAB_STEP => {
                let backward = param != 0;
                if let Some(switcher) = &mut self.alt_tab {
                    switcher.step(&self.gfx, !backward)?;
                } else {
                    self.open_alt_tab_switcher(backward)?;
                }
                if let Some(hwnd) = self.alt_tab.as_ref().and_then(|s| s.selected_hwnd()) {
                    let _ = self.point_dock_at_hwnd(hwnd);
                }
            }
            ALT_TAB_NAV => {
                if let Some(switcher) = &mut self.alt_tab {
                    switcher.move_dir(&self.gfx, param as u16)?;
                }
                if let Some(hwnd) = self.alt_tab.as_ref().and_then(|s| s.selected_hwnd()) {
                    let _ = self.point_dock_at_hwnd(hwnd);
                }
            }
            ALT_TAB_COMMIT => {
                return self.commit_alt_tab_switcher();
            }
            ALT_TAB_CANCEL => {
                self.alt_tab = None;
                set_alt_tab_active(false);
                self.switching = false;
                let _ = self.stop_following();
                self.hide_if_unused()?;
            }
            _ => {}
        }
        Ok(None)
    }

    pub(super) fn alt_tab_window_event(
        &mut self,
        hwnd: HWND,
        raw: isize,
    ) -> Result<Option<Outside>> {
        if !self.alt_tab.as_ref().is_some_and(|s| s.hwnd() == hwnd) {
            return Ok(None);
        }
        let Some(event) = decode_switcher_event(raw) else {
            return Ok(None);
        };
        match event {
            SwitcherWindowEvent::Hover(point) => {
                if let Some(switcher) = &mut self.alt_tab {
                    switcher.handle_hover(&self.gfx, point)?;
                }
                if let Some(hwnd) = self.alt_tab.as_ref().and_then(|s| s.selected_hwnd()) {
                    let _ = self.point_dock_at_hwnd(hwnd);
                }
            }
            SwitcherWindowEvent::Click(point) => {
                let hit = self
                    .alt_tab
                    .as_mut()
                    .and_then(|switcher| switcher.handle_click(point));
                match hit {
                    Some(SwitcherHit::Select(idx)) => {
                        if let Some(switcher) = &mut self.alt_tab {
                            switcher.selected = idx;
                        }
                        return self.commit_alt_tab_switcher();
                    }
                    Some(SwitcherHit::Close(idx)) => {
                        if let Some(switcher) = &mut self.alt_tab
                            && let Some(entry) = switcher.entries.get(idx)
                        {
                            let target = entry.hwnd;
                            muelle_shell::tracker::request_close_window(target);
                            switcher.remove_hwnd(&self.gfx, target)?;
                            if switcher.entries.is_empty() {
                                self.alt_tab = None;
                                set_alt_tab_active(false);
                                self.switching = false;
                                let _ = self.stop_following();
                            } else if let Some(hwnd) = switcher.selected_hwnd() {
                                let _ = self.point_dock_at_hwnd(hwnd);
                            }
                        }
                    }
                    None => {}
                }
            }
        }
        Ok(None)
    }

    fn open_alt_tab_switcher(&mut self, backward: bool) -> Result<()> {
        let windows = self
            .tracker
            .list_with_workspaces(self.config.show_other_workspaces);
        let entries: Vec<SwitcherEntry> = windows
            .into_iter()
            .filter(|w| !tracker::is_switch_transient(HWND(w.hwnd as *mut _)))
            .map(|w| {
                let title = tracker::title(w.hwnd);
                let app_name = self
                    .names
                    .get(&w.app_id)
                    .cloned()
                    .unwrap_or_else(|| muelle_shell::names::display_name(&w.app_id));
                let icon = self.resolve_switcher_icon(w.hwnd, &w.app_id);
                SwitcherEntry {
                    hwnd: w.hwnd,
                    title,
                    app_name,
                    icon,
                }
            })
            .collect();
        if entries.is_empty() {
            set_alt_tab_active(false);
            return Ok(());
        }

        let initial = if entries.len() <= 1 {
            0
        } else if backward {
            entries.len() - 1
        } else {
            1
        };

        let (screen, scale) = if let Some(stage) = &self.stage {
            (stage.key.screen, stage.scale)
        } else if let Some(monitor) = primary_monitor() {
            (monitor.screen, monitor.scale)
        } else {
            return Ok(());
        };

        self.dismiss_floating_panels(false);
        let switcher = AltTabSwitcher::open(
            &self.gfx,
            screen,
            scale,
            crate::appearance::alt_tab(),
            self.detailed.alt_tab.clone(),
            entries,
            initial,
        )?;
        self.alt_tab = Some(switcher);
        self.switching = true;
        set_alt_tab_active(true);
        if self.config.hides_automatically() && !self.fullscreen {
            self.slide.target = 0.0;
            self.last_frame = std::time::Instant::now();
            self.place_windows()?;
            self.render()?;
        }
        Ok(())
    }

    fn commit_alt_tab_switcher(&mut self) -> Result<Option<Outside>> {
        set_alt_tab_active(false);
        self.switching = false;
        let selected = self
            .alt_tab
            .take()
            .and_then(|switcher| switcher.selected_hwnd());
        self.hide_if_unused()?;
        let _ = self.stop_following();
        Ok(selected.and_then(|hwnd| self.activating_switched(vec![hwnd])))
    }

    pub(super) fn sync_alt_tab(&mut self) -> Result<()> {
        if !self.config.alt_tab_custom || !self.detailed.alt_tab.custom_enabled {
            self.alt_tab = None;
            set_alt_tab_active(false);
            return Ok(());
        }
        let look = crate::appearance::alt_tab();
        let cfg = self.detailed.alt_tab.clone();
        if let Some(switcher) = &mut self.alt_tab {
            switcher.look = look;
            switcher.cfg = cfg;
            switcher.rebuild(&self.gfx)?;
        }
        Ok(())
    }

    /// Hot-reloads `%APPDATA%\Muelle\configs\*.json` immediately when saved on disk,
    /// without any Save button or restart.
    pub(super) fn detailed_configs_changed(&mut self) -> Result<()> {
        let next =
            DetailedConfigs::load_or_init_dir(&self.configs_dir, &self.detailed, &self.config);
        if next == self.detailed {
            return Ok(());
        }
        let prev = std::mem::replace(&mut self.detailed, next);
        let top_changed = self.detailed.apply_diff_to_config(&prev, &mut self.config);
        if top_changed {
            save_settings(&self.roster, &self.config);
        }
        crate::appearance::set_control_center(self.config.control_center_appearance);
        crate::appearance::set_alt_tab(self.config.alt_tab_appearance);
        crate::appearance::set_win_tab(self.config.win_tab_appearance);
        crate::appearance::set_accessories(self.config.accessory_widget_appearance);
        muelle_shell::winkey::set_alt_tab_enabled(
            self.config.alt_tab_custom && self.detailed.alt_tab.custom_enabled,
        );
        muelle_shell::winkey::set_win_tab_enabled(self.win_tab_active());
        muelle_shell::winkey::set_enabled(self.config.start_menu_custom);
        let zoom_omega =
            (4200.0 / self.detailed.dock.weather_hover_ms.max(40) as f32).clamp(8.0, 80.0);
        self.weather.hover_zoom.omega = zoom_omega;
        if self.weather.hovering {
            self.weather.hover_zoom.target =
                self.detailed.dock.weather_hover_scale.clamp(1.0, 1.25);
        }
        self.dock_clock.hover_zoom.omega = zoom_omega;
        if self.dock_clock.hovering {
            self.dock_clock.hover_zoom.target =
                self.detailed.dock.weather_hover_scale.clamp(1.0, 1.25);
        }
        self.apply_menu_bar_setting();
        self.sync_notification_center()?;
        self.sync_start_menu()?;
        self.sync_control_center()?;
        self.sync_accessory_widget()?;
        self.sync_alt_tab()?;
        self.sync_task_view()?;
        self.refresh()
    }
}
