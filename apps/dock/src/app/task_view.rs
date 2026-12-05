//! Dock integration for redesigned custom `Win+Tab` Task View overlay.

use anyhow::Result;
use muelle_shell::{launcher, task_view as shell_tv, tracker};
use windows::Win32::{
    Foundation::HWND,
    UI::{
        Input::KeyboardAndMouse::{
            GetAsyncKeyState, VK_BACK, VK_CONTROL, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT,
        },
        WindowsAndMessaging::SetTimer,
    },
};

use crate::{
    appearance, strings,
    task_view::{
        TaskView, TaskViewEntry, TaskViewHit, TaskViewWindowEvent, decode_task_view_event,
    },
};

use super::{App, Outside, SYNC_TIMER};

impl App {
    pub(super) fn win_tab_active(&self) -> bool {
        self.config.win_tab_custom && self.detailed.win_tab.custom_enabled
    }

    pub(super) fn toggle_task_view(&mut self) -> Result<()> {
        if !self.win_tab_active() {
            return Ok(());
        }
        if self.task_view.take().is_some() {
            let _ = self.stop_following();
            self.hide_if_unused()?;
            return Ok(());
        }
        self.open_task_view()
    }

    pub(super) fn refresh_task_view(&mut self) -> Result<()> {
        if self.task_view.is_some() {
            let query = self
                .task_view
                .as_ref()
                .map(|v| v.query.clone())
                .unwrap_or_default();
            self.task_view = None;
            self.open_task_view()?;
            if !query.is_empty()
                && let Some(view) = &mut self.task_view
            {
                view.query = query;
                view.rebuild(&self.gfx)?;
            }
        }
        Ok(())
    }

    fn collect_task_view_entries(
        &mut self,
        desktops: &[shell_tv::VirtualDesktopInfo],
    ) -> Vec<TaskViewEntry> {
        let windows = self.tracker.list_with_workspaces(true);
        let current_guid = desktops
            .iter()
            .find(|d| d.is_current)
            .map(|d| d.guid.as_str())
            .filter(|g| !g.is_empty());
        let mut entries: Vec<(usize, TaskViewEntry)> = windows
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
                let desktop_guid = shell_tv::window_desktop_guid(w.hwnd);
                let desktop = desktop_guid
                    .as_deref()
                    .and_then(|g| desktops.iter().find(|d| d.guid.eq_ignore_ascii_case(g)));
                let desktop_name = desktop.map(|d| d.name.clone());
                let order_bucket = match (current_guid, desktop_guid.as_deref(), desktop) {
                    (Some(cur), Some(win_g), _) if win_g.eq_ignore_ascii_case(cur) => 0,
                    (_, _, Some(d)) => d.index + 1,
                    _ => 0,
                };
                (
                    order_bucket,
                    TaskViewEntry {
                        hwnd: w.hwnd,
                        title,
                        app_id: w.app_id,
                        app_name,
                        icon,
                        desktop_guid,
                        desktop_name,
                    },
                )
            })
            .collect();
        entries.sort_by_key(|(bucket, _)| *bucket);
        entries.into_iter().map(|(_, entry)| entry).collect()
    }

    fn open_task_view(&mut self) -> Result<()> {
        self.dismiss_floating_panels(false);
        self.alt_tab = None;
        muelle_shell::winkey::set_alt_tab_active(false);
        self.switching = false;

        let desktops = if self.config.win_tab_show_desktops && self.detailed.win_tab.show_desktops {
            shell_tv::list_virtual_desktops(strings::text().task_view_desktop)
        } else {
            Vec::new()
        };
        let entries = self.collect_task_view_entries(&desktops);

        let (screen, dock_rect, scale) = if let Some(stage) = &self.stage {
            (stage.key.screen, Some(stage.window_zone), stage.scale)
        } else if let Some(monitor) = muelle_shell::system::primary_monitor() {
            (monitor.screen, None, monitor.scale)
        } else {
            return Ok(());
        };

        let mut cfg = self.detailed.win_tab.clone();
        cfg.show_desktops = self.config.win_tab_show_desktops && cfg.show_desktops;
        cfg.show_thumbnails = self.config.win_tab_show_thumbnails && cfg.show_thumbnails;

        if self.config.hides_automatically() && !self.fullscreen {
            self.slide.target = 0.0;
            self.last_frame = std::time::Instant::now();
        }

        let view = TaskView::open(
            &self.gfx,
            screen,
            dock_rect,
            scale,
            crate::appearance::win_tab(),
            cfg,
            desktops,
            entries,
        )?;
        let initial_hwnd = view.selected_hwnd();
        self.task_view = Some(view);
        if let Some(hwnd) = initial_hwnd {
            let _ = self.point_dock_at_hwnd(hwnd);
        }
        Ok(())
    }

    pub(super) fn sync_task_view(&mut self) -> Result<()> {
        if !self.win_tab_active() {
            if self.task_view.take().is_some() {
                let _ = self.stop_following();
            }
            return Ok(());
        }
        let look = crate::appearance::win_tab();
        let mut cfg = self.detailed.win_tab.clone();
        cfg.show_desktops = self.config.win_tab_show_desktops && cfg.show_desktops;
        cfg.show_thumbnails = self.config.win_tab_show_thumbnails && cfg.show_thumbnails;
        if let Some(view) = &mut self.task_view {
            view.look = look;
            view.cfg = cfg;
            view.rebuild(&self.gfx)?;
        }
        Ok(())
    }

    pub(super) fn task_view_window_event(
        &mut self,
        hwnd: HWND,
        raw: isize,
    ) -> Result<Option<Outside>> {
        if !self
            .task_view
            .as_ref()
            .is_some_and(|view| view.hwnd() == hwnd)
        {
            return Ok(None);
        }
        let Some(event) = decode_task_view_event(raw) else {
            return Ok(None);
        };
        match event {
            TaskViewWindowEvent::Close => {
                self.task_view = None;
                let _ = self.stop_following();
                self.hide_if_unused()?;
            }
            TaskViewWindowEvent::Scroll(delta) => {
                if let Some(view) = &mut self.task_view {
                    view.scroll(&self.gfx, delta)?;
                }
            }
            TaskViewWindowEvent::Char(ch) => {
                if let Some(view) = &mut self.task_view {
                    view.push_char(&self.gfx, ch)?;
                }
                if let Some(sel) = self.task_view.as_ref().and_then(TaskView::selected_hwnd) {
                    let _ = self.point_dock_at_hwnd(sel);
                }
            }
            TaskViewWindowEvent::Key(vk) => {
                let ctrl = unsafe { GetAsyncKeyState(i32::from(VK_CONTROL.0)) < 0 };
                match vk {
                    v if v == VK_ESCAPE.0 => {
                        self.task_view = None;
                        let _ = self.stop_following();
                        self.hide_if_unused()?;
                    }
                    v if v == VK_RETURN.0 => {
                        let target = self.task_view.as_ref().and_then(TaskView::selected_hwnd);
                        let outside = target.and_then(|h| self.activating_switched(vec![h]));
                        if let Some(Outside::ActivateSwitched(hwnds)) = &outside {
                            launcher::activate_switched(hwnds);
                        }
                        self.task_view = None;
                        let _ = self.stop_following();
                        self.hide_if_unused()?;
                        return Ok(if matches!(outside, Some(Outside::ActivateSwitched(_))) {
                            None
                        } else {
                            outside
                        });
                    }
                    v if ctrl && (v == VK_LEFT.0 || v == VK_RIGHT.0) => {
                        if let Some((cur, len)) = self.task_view.as_ref().and_then(|v_ref| {
                            v_ref
                                .desktops
                                .iter()
                                .find(|d| d.is_current)
                                .map(|d| (d.index, v_ref.desktops.len()))
                        }) && len > 1
                        {
                            let target_idx = if v == VK_RIGHT.0 {
                                (cur + 1).min(len - 1)
                            } else {
                                cur.saturating_sub(1)
                            };
                            if target_idx != cur {
                                self.task_view = None;
                                let _ = self.stop_following();
                                self.hide_if_unused()?;
                                shell_tv::switch_virtual_desktop(cur, target_idx);
                                unsafe {
                                    SetTimer(Some(self.input), SYNC_TIMER, 160, None);
                                }
                            }
                        }
                    }
                    v if v == VK_BACK.0 => {
                        if let Some(view) = &mut self.task_view {
                            view.pop_char(&self.gfx)?;
                        }
                        if let Some(sel) = self.task_view.as_ref().and_then(TaskView::selected_hwnd)
                        {
                            let _ = self.point_dock_at_hwnd(sel);
                        }
                    }
                    _ => {
                        if let Some(view) = &mut self.task_view {
                            view.move_dir(&self.gfx, vk)?;
                        }
                        if let Some(sel) = self.task_view.as_ref().and_then(TaskView::selected_hwnd)
                        {
                            let _ = self.point_dock_at_hwnd(sel);
                        }
                    }
                }
            }
            TaskViewWindowEvent::Hover(point) => {
                let mut sel_changed = false;
                if let Some(view) = &mut self.task_view {
                    sel_changed = view.handle_hover(&self.gfx, point)?;
                }
                if sel_changed
                    && let Some(sel) = self.task_view.as_ref().and_then(TaskView::selected_hwnd)
                {
                    let _ = self.point_dock_at_hwnd(sel);
                }
            }
            TaskViewWindowEvent::Press(point) => {
                if let Some(view) = &mut self.task_view {
                    view.handle_press(point);
                }
            }
            TaskViewWindowEvent::RightClick(point) => {
                if let Some(TaskViewHit::ContextMenu {
                    hwnd: target_hwnd,
                    screen_anchor,
                }) = self
                    .task_view
                    .as_ref()
                    .and_then(|view| view.handle_right_click(point))
                    && let Some(view) = &self.task_view
                {
                    let current_desktop_guid = view
                        .entries
                        .iter()
                        .find(|e| e.hwnd == target_hwnd)
                        .and_then(|e| e.desktop_guid.clone());
                    return Ok(Some(Outside::TaskViewWindowMenu {
                        gfx: self.gfx.clone(),
                        hwnd: target_hwnd,
                        anchor: screen_anchor,
                        look: appearance::win_tab(),
                        desktops: view.desktops.clone(),
                        current_desktop_guid,
                    }));
                }
            }
            TaskViewWindowEvent::Click(point) => {
                let hit = match &mut self.task_view {
                    Some(view) => view.handle_release_or_click(&self.gfx, point)?,
                    None => None,
                };
                match hit {
                    Some(TaskViewHit::Dismiss) => {
                        self.task_view = None;
                        let _ = self.stop_following();
                        self.hide_if_unused()?;
                    }
                    Some(TaskViewHit::FocusSearch) => {
                        if let Some(view) = &mut self.task_view {
                            view.focus_search(&self.gfx)?;
                        }
                    }
                    Some(TaskViewHit::ClearSearch) => {
                        if let Some(view) = &mut self.task_view {
                            view.clear_search(&self.gfx)?;
                        }
                        if let Some(sel) = self.task_view.as_ref().and_then(TaskView::selected_hwnd)
                        {
                            let _ = self.point_dock_at_hwnd(sel);
                        }
                    }
                    Some(TaskViewHit::SelectDesktop(target_idx)) => {
                        let cur_idx = self.task_view.as_ref().and_then(|view| {
                            view.desktops.iter().find(|d| d.is_current).map(|d| d.index)
                        });
                        self.task_view = None;
                        let _ = self.stop_following();
                        self.hide_if_unused()?;
                        if let Some(cur) = cur_idx {
                            shell_tv::switch_virtual_desktop(cur, target_idx);
                            unsafe {
                                SetTimer(Some(self.input), SYNC_TIMER, 160, None);
                            }
                        }
                    }
                    Some(TaskViewHit::NewDesktop) => {
                        self.task_view = None;
                        let _ = self.stop_following();
                        self.hide_if_unused()?;
                        shell_tv::create_virtual_desktop();
                        unsafe {
                            SetTimer(Some(self.input), SYNC_TIMER, 180, None);
                        }
                    }
                    Some(TaskViewHit::CloseDesktop) => {
                        self.task_view = None;
                        let _ = self.stop_following();
                        self.hide_if_unused()?;
                        shell_tv::close_current_virtual_desktop();
                        unsafe {
                            SetTimer(Some(self.input), SYNC_TIMER, 180, None);
                        }
                    }
                    Some(TaskViewHit::SelectWindow(win_hwnd)) => {
                        let outside = self.activating_switched(vec![win_hwnd]);
                        if let Some(Outside::ActivateSwitched(hwnds)) = &outside {
                            launcher::activate_switched(hwnds);
                        }
                        self.task_view = None;
                        let _ = self.stop_following();
                        self.hide_if_unused()?;
                        return Ok(if matches!(outside, Some(Outside::ActivateSwitched(_))) {
                            None
                        } else {
                            outside
                        });
                    }
                    Some(TaskViewHit::CloseWindow(win_hwnd)) => {
                        muelle_shell::tracker::request_close_window(win_hwnd);
                        if let Some(view) = &mut self.task_view {
                            view.remove_hwnd(&self.gfx, win_hwnd)?;
                        }
                        if let Some(sel) = self.task_view.as_ref().and_then(TaskView::selected_hwnd)
                        {
                            let _ = self.point_dock_at_hwnd(sel);
                        } else {
                            let _ = self.stop_following();
                        }
                    }
                    Some(TaskViewHit::MoveToNextDesktop(win_hwnd)) => {
                        let target_guid = self.task_view.as_ref().and_then(|view| {
                            let len = view.desktops.len();
                            if len < 2 {
                                return None;
                            }
                            let cur_win_guid = view
                                .entries
                                .iter()
                                .find(|e| e.hwnd == win_hwnd)
                                .and_then(|e| e.desktop_guid.as_deref());
                            let cur_idx = cur_win_guid
                                .and_then(|g| {
                                    view.desktops
                                        .iter()
                                        .position(|d| d.guid.eq_ignore_ascii_case(g))
                                })
                                .unwrap_or(0);
                            let next_idx = (cur_idx + 1) % len;
                            view.desktops.get(next_idx).map(|d| d.guid.clone())
                        });
                        if let Some(guid) = target_guid
                            && shell_tv::move_window_to_desktop(win_hwnd, &guid).is_ok()
                        {
                            self.refresh_task_view()?;
                        }
                    }
                    Some(TaskViewHit::MoveWindowToDesktop {
                        hwnd: win_hwnd,
                        desktop_index,
                    }) => {
                        let target_guid = self
                            .task_view
                            .as_ref()
                            .and_then(|view| view.desktops.get(desktop_index))
                            .map(|d| d.guid.clone());
                        if let Some(guid) = target_guid
                            && shell_tv::move_window_to_desktop(win_hwnd, &guid).is_ok()
                        {
                            self.refresh_task_view()?;
                        }
                    }
                    Some(TaskViewHit::MoveWindowToNewDesktop(_win_hwnd)) => {
                        self.task_view = None;
                        let _ = self.stop_following();
                        self.hide_if_unused()?;
                        shell_tv::create_virtual_desktop();
                        unsafe {
                            SetTimer(Some(self.input), SYNC_TIMER, 180, None);
                        }
                    }
                    Some(TaskViewHit::ContextMenu { .. }) | None => {}
                }
            }
        }
        Ok(None)
    }
}
