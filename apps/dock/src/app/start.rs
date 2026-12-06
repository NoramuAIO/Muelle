//! Dock coordinator integration for Start Menu & native Windows Start overlap protection.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use anyhow::Result;
use muelle_config::StartMenuLayout as ConfigLayout;
use muelle_core::layout::Rect;
use muelle_shell::icons::IconImage;
use windows::Win32::{
    Foundation::HWND,
    UI::Input::KeyboardAndMouse::{
        VK_BACK, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_UP,
    },
};

use crate::{
    appearance,
    category_widget::{CategoryAction, decode as decode_cat_event},
    start_menu::{DecodedEvent, StartAction, StartMenu, StartMenuConfig, decode_event},
};

use super::{App, Outside};

impl App {
    pub(super) fn toggle_start_menu(&mut self) -> Result<()> {
        if self.start_menu.take().is_some() {
            return self.hide_if_unused();
        }
        let Some((screen, edge, top_inset, scale, dock_rect)) = self.stage.as_ref().map(|stage| {
            (
                stage.key.screen,
                stage.frame.edge,
                stage.key.top_inset,
                stage.scale,
                stage.screen_rect(Rect {
                    x: 0.0,
                    y: 0.0,
                    width: stage.layout.width,
                    height: stage.layout.height,
                }),
            )
        }) else {
            return Ok(());
        };
        self.dismiss_floating_panels(true);

        let pinned = self.start_pinned_ids();
        let pinned_names = self.start_pinned_names(&pinned);
        let cfg = StartMenuConfig::from_configs(&self.config, &self.detailed.start);
        let catalog = self.start_apps.clone().unwrap_or_default();
        let icons = self.start_icons.clone();
        let (usage_scores, pinned_boost) = self.start_usage_scores();
        let menu = StartMenu::open(
            &self.gfx,
            screen,
            dock_rect,
            edge,
            top_inset,
            scale,
            appearance::start_menu(),
            cfg,
            pinned,
            pinned_names,
            catalog,
            icons,
            usage_scores,
            pinned_boost,
        )?;
        self.start_menu = Some(menu);
        // Bring a smart-hidden or auto-hidden Dock into view cleanly under Start.
        self.hide_if_unused()?;
        self.render()
    }

    pub(super) fn preload_start_menu(&mut self) {
        if !self.config.start_menu_custom {
            return;
        }
        if self.start_apps.is_none() {
            crate::start_menu::spawn_apps_loader(HWND::default());
        } else {
            self.preload_missing_start_icons();
        }
    }

    fn preload_missing_start_icons(&mut self) {
        let scale = self.stage.as_ref().map_or(1.0, |stage| stage.scale);
        let side = (40.0 * scale).round().max(24.0) as u32;
        let mut needed: Vec<String> = Vec::new();
        for id in self.start_pinned_ids() {
            if !self.start_icons.contains_key(&id) && self.start_icons_loading.insert(id.clone()) {
                needed.push(id);
            }
        }
        if let Some(catalog) = &self.start_apps {
            for app in catalog {
                if !self.start_icons.contains_key(&app.id)
                    && self.start_icons_loading.insert(app.id.clone())
                {
                    needed.push(app.id.clone());
                }
            }
        }
        if !needed.is_empty() {
            crate::start_menu::spawn_icon_loader(HWND::default(), needed, side);
        }
    }

    pub(super) fn sync_start_menu(&mut self) -> Result<()> {
        if !self.config.start_menu_custom {
            self.start_menu = None;
            self.start_apps = None;
            self.start_icons.clear();
            self.start_icons_loading.clear();
            return Ok(());
        }
        if self.start_apps.is_none() {
            self.preload_start_menu();
        }
        let pins = self.start_pinned_ids();
        let names = self.start_pinned_names(&pins);
        let (usage_scores, pinned_boost) = self.start_usage_scores();
        if let Some(menu) = &mut self.start_menu {
            let cfg = StartMenuConfig::from_configs(&self.config, &self.detailed.start);
            menu.cfg = cfg;
            menu.look = appearance::start_menu();
            menu.set_usage(&self.gfx, usage_scores, pinned_boost)?;
            menu.set_pinned_ids(&self.gfx, pins, names)?;
        }
        Ok(())
    }

    pub(super) fn start_menu_apps_ready(&mut self, hwnd: HWND, ptr: isize) -> Result<()> {
        let apps = crate::start_menu::take_loaded_apps(ptr);
        self.start_apps = Some(apps.clone());
        if let Some(menu) = &mut self.start_menu
            && (hwnd.0.is_null() || menu.hwnd() == hwnd)
        {
            menu.set_catalog(&self.gfx, apps)?;
        } else if self.config.start_menu_custom {
            self.preload_missing_start_icons();
        }
        Ok(())
    }

    pub(super) fn start_menu_icons_ready(&mut self, _hwnd: HWND, ptr: isize) -> Result<()> {
        let icons: Vec<(String, Arc<IconImage>)> = crate::start_menu::take_loaded_icons(ptr);
        for (id, img) in &icons {
            self.start_icons_loading.remove(id);
            self.start_icons.insert(id.clone(), img.clone());
        }
        if let Some(menu) = &mut self.start_menu {
            menu.merge_icons(&self.gfx, icons)?;
        }
        Ok(())
    }

    pub(super) fn start_menu_event(&mut self, hwnd: HWND, raw: isize) -> Result<Option<Outside>> {
        if !self
            .start_menu
            .as_ref()
            .is_some_and(|menu| menu.hwnd() == hwnd)
        {
            return Ok(None);
        }
        match decode_event(raw) {
            DecodedEvent::Close | DecodedEvent::CloseAll => {
                self.start_menu = None;
                self.hide_if_unused()?;
            }
            DecodedEvent::Scroll(delta) => {
                if let Some(menu) = &mut self.start_menu {
                    menu.scroll(delta)?;
                }
            }
            DecodedEvent::Char(ch) => {
                if let Some(menu) = &mut self.start_menu {
                    menu.push_char(&self.gfx, ch)?;
                }
            }
            DecodedEvent::Key(vk) => {
                if vk == VK_ESCAPE.0 {
                    self.start_menu = None;
                    self.hide_if_unused()?;
                } else if vk == VK_BACK.0 {
                    if let Some(menu) = &mut self.start_menu {
                        menu.backspace(&self.gfx)?;
                    }
                } else if vk == VK_RETURN.0 {
                    let target = self
                        .start_menu
                        .as_ref()
                        .and_then(StartMenu::launch_selected);
                    if let Some(id) = target {
                        self.start_menu = None;
                        self.hide_if_unused()?;
                        return Ok(Some(Outside::Open(id)));
                    }
                } else if let Some(menu) = &mut self.start_menu {
                    if vk == VK_LEFT.0 {
                        menu.move_selection(&self.gfx, -1, 0)?;
                    } else if vk == VK_RIGHT.0 {
                        menu.move_selection(&self.gfx, 1, 0)?;
                    } else if vk == VK_UP.0 {
                        menu.move_selection(&self.gfx, 0, -1)?;
                    } else if vk == VK_DOWN.0 {
                        menu.move_selection(&self.gfx, 0, 1)?;
                    }
                }
            }
            DecodedEvent::Press(point) => {
                if let Some(menu) = &mut self.start_menu {
                    if menu.category_widget.is_some() {
                        let hit = menu.hit_action(point);
                        if !matches!(hit, Some(StartAction::OpenCategory(_))) {
                            menu.category_widget = None;
                            menu.focus_from_widget();
                            if hit.is_none() {
                                menu.clear_pressed();
                                return Ok(None);
                            }
                        }
                    }
                    menu.handle_press(point);
                }
            }
            DecodedEvent::RightClick(point) => {
                if let Some((entry, anchor)) = self
                    .start_menu
                    .as_ref()
                    .and_then(|menu| menu.app_entry_at(point))
                {
                    let is_pinned_start = self
                        .start_pinned_ids()
                        .iter()
                        .any(|p| p.eq_ignore_ascii_case(&entry.id));
                    let is_pinned_dock = self.roster.is_pinned(&entry.id)
                        || muelle_shell::pins::canonical_desktop_id(&entry.id)
                            .is_some_and(|c| self.roster.is_pinned(&c));
                    let app_icon = self
                        .start_icons
                        .get(&entry.id)
                        .map(|arc| (**arc).clone())
                        .or_else(|| muelle_shell::apps::cached_app_icon(&entry.id, 20));
                    return Ok(Some(Outside::StartAppMenu {
                        gfx: self.gfx.clone(),
                        app_id: entry.id,
                        app_name: entry.name,
                        app_icon,
                        anchor,
                        look: appearance::start_menu(),
                        ctx_cfg: self.config.start_menu_context_menu,
                        pins_enabled: self.config.start_menu_show_pinned
                            && self.detailed.start.enable_pins,
                        is_pinned_start,
                        is_pinned_dock,
                    }));
                }
            }
            DecodedEvent::Hover(point) => {
                if let Some(menu) = &mut self.start_menu {
                    menu.handle_hover(point)?;
                }
            }
            DecodedEvent::Release(point) => {
                let action = self
                    .start_menu
                    .as_mut()
                    .and_then(|menu| menu.handle_release(point));
                let Some(action) = action else {
                    if let Some(menu) = &mut self.start_menu
                        && menu.has_power_menu_open()
                    {
                        menu.close_power_menu(&self.gfx)?;
                    }
                    return Ok(None);
                };
                match action {
                    StartAction::Launch(id) => {
                        self.start_menu = None;
                        self.hide_if_unused()?;
                        return Ok(Some(Outside::Open(id)));
                    }
                    StartAction::FocusSearch => {
                        if let Some(menu) = &mut self.start_menu {
                            menu.focus_search(&self.gfx)?;
                        }
                    }
                    StartAction::ClearSearch => {
                        if let Some(menu) = &mut self.start_menu {
                            menu.clear_search(&self.gfx)?;
                        }
                    }
                    StartAction::SwitchLayout(mode) => {
                        self.config.start_menu_layout = mode;
                        if let Some(menu) = &mut self.start_menu {
                            menu.set_layout_mode(&self.gfx, mode)?;
                        }
                        persist_start_layout(mode);
                    }
                    StartAction::OpenCategory(key) => {
                        if let Some(menu) = &mut self.start_menu {
                            menu.open_category(&self.gfx, key)?;
                        }
                    }
                    StartAction::OpenSettings => {
                        self.start_menu = None;
                        self.hide_if_unused()?;
                        return Ok(Some(Outside::OpenSettings));
                    }
                    StartAction::TogglePowerMenu => {
                        if let Some(menu) = &mut self.start_menu {
                            menu.toggle_power_menu(&self.gfx)?;
                        }
                    }
                    StartAction::ExecutePower(act) => {
                        self.start_menu = None;
                        self.hide_if_unused()?;
                        std::thread::Builder::new()
                            .name("muelle-power".into())
                            .spawn(move || muelle_shell::apps::execute_power_action(act))
                            .ok();
                    }
                }
            }
        }
        Ok(None)
    }

    pub(super) fn start_category_event(
        &mut self,
        hwnd: HWND,
        raw: isize,
    ) -> Result<Option<Outside>> {
        let matches = self
            .start_menu
            .as_ref()
            .and_then(|menu| menu.category_widget.as_ref())
            .is_some_and(|widget| widget.hwnd() == hwnd);
        if !matches {
            return Ok(None);
        }
        match decode_cat_event(raw) {
            DecodedEvent::Close => {
                if let Some(menu) = &mut self.start_menu {
                    menu.category_widget = None;
                    menu.focus_from_widget();
                }
            }
            DecodedEvent::CloseAll => {
                self.start_menu = None;
                self.hide_if_unused()?;
            }
            DecodedEvent::Scroll(delta) => {
                if let Some(menu) = &mut self.start_menu
                    && let Some(widget) = &mut menu.category_widget
                {
                    widget.scroll(delta)?;
                }
            }
            DecodedEvent::Char(ch) => {
                if let Some(menu) = &mut self.start_menu
                    && let Some(widget) = &mut menu.category_widget
                {
                    widget.push_char(&self.gfx, ch)?;
                }
            }
            DecodedEvent::Key(vk) => {
                if vk == VK_ESCAPE.0 {
                    let close_widget = if let Some(menu) = &mut self.start_menu
                        && let Some(widget) = &mut menu.category_widget
                    {
                        if !widget.query.is_empty() {
                            widget.clear_search(&self.gfx)?;
                            false
                        } else if widget.search_open {
                            widget.toggle_search(&self.gfx)?;
                            false
                        } else {
                            true
                        }
                    } else {
                        false
                    };
                    if close_widget && let Some(menu) = &mut self.start_menu {
                        menu.category_widget = None;
                        menu.focus_from_widget();
                    }
                } else if vk == VK_BACK.0 {
                    if let Some(menu) = &mut self.start_menu
                        && let Some(widget) = &mut menu.category_widget
                    {
                        widget.backspace(&self.gfx)?;
                    }
                } else if vk == VK_RETURN.0 {
                    let target = self
                        .start_menu
                        .as_ref()
                        .and_then(|menu| menu.category_widget.as_ref())
                        .and_then(|widget| widget.launch_selected());
                    if let Some(id) = target {
                        self.start_menu = None;
                        self.hide_if_unused()?;
                        return Ok(Some(Outside::Open(id)));
                    }
                } else if let Some(menu) = &mut self.start_menu
                    && let Some(widget) = &mut menu.category_widget
                {
                    if vk == VK_LEFT.0 {
                        widget.move_selection(&self.gfx, -1, 0)?;
                    } else if vk == VK_RIGHT.0 {
                        widget.move_selection(&self.gfx, 1, 0)?;
                    } else if vk == VK_UP.0 {
                        widget.move_selection(&self.gfx, 0, -1)?;
                    } else if vk == VK_DOWN.0 {
                        widget.move_selection(&self.gfx, 0, 1)?;
                    }
                }
            }
            DecodedEvent::Press(point) => {
                if let Some(menu) = &mut self.start_menu
                    && let Some(widget) = &mut menu.category_widget
                {
                    widget.handle_press(point);
                }
            }
            DecodedEvent::RightClick(point) => {
                if let Some((entry, anchor)) = self
                    .start_menu
                    .as_ref()
                    .and_then(|menu| menu.category_widget.as_ref())
                    .and_then(|widget| widget.app_entry_at(point))
                {
                    let is_pinned_start = self
                        .start_pinned_ids()
                        .iter()
                        .any(|p| p.eq_ignore_ascii_case(&entry.id));
                    let is_pinned_dock = self.roster.is_pinned(&entry.id)
                        || muelle_shell::pins::canonical_desktop_id(&entry.id)
                            .is_some_and(|c| self.roster.is_pinned(&c));
                    let app_icon = self
                        .start_icons
                        .get(&entry.id)
                        .map(|arc| (**arc).clone())
                        .or_else(|| muelle_shell::apps::cached_app_icon(&entry.id, 20));
                    return Ok(Some(Outside::StartAppMenu {
                        gfx: self.gfx.clone(),
                        app_id: entry.id,
                        app_name: entry.name,
                        app_icon,
                        anchor,
                        look: appearance::start_menu(),
                        ctx_cfg: self.config.start_menu_context_menu,
                        pins_enabled: self.config.start_menu_show_pinned
                            && self.detailed.start.enable_pins,
                        is_pinned_start,
                        is_pinned_dock,
                    }));
                }
            }
            DecodedEvent::Release(point) => {
                let action = self
                    .start_menu
                    .as_mut()
                    .and_then(|menu| menu.category_widget.as_mut())
                    .and_then(|widget| widget.handle_release(point));
                let Some(action) = action else {
                    return Ok(None);
                };
                match action {
                    CategoryAction::Back => {
                        if let Some(menu) = &mut self.start_menu {
                            menu.category_widget = None;
                            menu.focus_from_widget();
                        }
                    }
                    CategoryAction::CloseAll => {
                        self.start_menu = None;
                        self.hide_if_unused()?;
                    }
                    CategoryAction::ToggleSearch => {
                        if let Some(menu) = &mut self.start_menu
                            && let Some(widget) = &mut menu.category_widget
                        {
                            widget.toggle_search(&self.gfx)?;
                        }
                    }
                    CategoryAction::FocusSearch => {
                        if let Some(menu) = &mut self.start_menu
                            && let Some(widget) = &mut menu.category_widget
                        {
                            widget.focus_search(&self.gfx)?;
                        }
                    }
                    CategoryAction::ClearSearch => {
                        if let Some(menu) = &mut self.start_menu
                            && let Some(widget) = &mut menu.category_widget
                        {
                            widget.clear_search(&self.gfx)?;
                        }
                    }
                    CategoryAction::Launch(id) => {
                        self.start_menu = None;
                        self.hide_if_unused()?;
                        return Ok(Some(Outside::Open(id)));
                    }
                }
            }
            DecodedEvent::Hover(_) => {}
        }
        Ok(None)
    }

    pub(super) fn refresh_start_menu_backdrop(&self) -> Result<()> {
        if let Some(menu) = &self.start_menu {
            menu.refresh_backdrops(&self.gfx)?;
        }
        Ok(())
    }

    pub(super) fn start_pinned_ids(&self) -> Vec<String> {
        if let Some(pinned) = &self.config.start_menu_pinned {
            pinned.clone()
        } else {
            self.roster
                .pinned_apps()
                .iter()
                .map(|s| (*s).to_owned())
                .collect()
        }
    }

    pub(super) fn start_pinned_names(&self, pinned: &[String]) -> HashMap<String, String> {
        pinned
            .iter()
            .filter_map(|id| self.names.get(id).map(|name| (id.clone(), name.clone())))
            .collect()
    }

    pub(super) fn record_app_launch(&mut self, id: &str) {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return;
        }
        let alias = self.canonical_desktop_alias(trimmed);
        self.app_usage.record_launch(trimmed, alias.as_deref());
        let mut copy = self.app_usage.clone();
        std::thread::Builder::new()
            .name("muelle-app-usage".into())
            .spawn(move || {
                let _ = copy.save(&muelle_config::default_usage_path());
            })
            .ok();
    }

    pub(super) fn start_usage_scores(&self) -> (HashMap<String, (u64, u64)>, HashSet<String>) {
        let mut scores = self.app_usage.score_map();
        let mut pinned_boost: HashSet<String> = self
            .start_pinned_ids()
            .into_iter()
            .chain(self.roster.pinned_apps().iter().map(|s| (*s).to_owned()))
            .map(|id| muelle_config::normalize_usage_key(&id))
            .filter(|id| !id.is_empty())
            .collect();
        for (start_id, alias) in &self.desktop_pin_aliases {
            let Some(canon) = alias.as_deref() else {
                continue;
            };
            let start_key = muelle_config::normalize_usage_key(start_id);
            let canon_key = muelle_config::normalize_usage_key(canon);
            if pinned_boost.contains(&canon_key) {
                pinned_boost.insert(start_key.clone());
            } else if pinned_boost.contains(&start_key) {
                pinned_boost.insert(canon_key.clone());
            }
            let best = match (
                scores.get(&start_key).copied(),
                scores.get(&canon_key).copied(),
            ) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            };
            if let Some(score) = best {
                scores.insert(start_key, score);
                scores.insert(canon_key, score);
            }
        }
        (scores, pinned_boost)
    }

    pub(super) fn toggle_start_pin(&mut self, id: &str) -> Result<()> {
        let mut pins = self.start_pinned_ids();
        if let Some(pos) = pins.iter().position(|p| p.eq_ignore_ascii_case(id)) {
            pins.remove(pos);
        } else {
            pins.push(id.to_owned());
        }
        self.config.start_menu_pinned = Some(pins.clone());
        self.detailed.start.pinned_apps = Some(pins.clone());
        let names = self.start_pinned_names(&pins);
        let (usage_scores, pinned_boost) = self.start_usage_scores();
        if let Some(menu) = &mut self.start_menu {
            menu.set_usage(&self.gfx, usage_scores, pinned_boost)?;
            menu.set_pinned_ids(&self.gfx, pins, names)?;
        }
        super::preferences::save_settings(&self.roster, &self.config);
        let dir = self.configs_dir.clone();
        let detailed_copy = self.detailed.clone();
        std::thread::Builder::new()
            .name("muelle-start-pins".into())
            .spawn(move || {
                let _ = muelle_config::save_section(&dir, "start", &detailed_copy);
            })
            .ok();
        Ok(())
    }
}

fn persist_start_layout(mode: ConfigLayout) {
    let Ok(value) = serde_json::to_value(mode) else {
        return;
    };
    std::thread::Builder::new()
        .name("muelle-start-pref".into())
        .spawn(move || {
            let mut patch = serde_json::Map::new();
            patch.insert("startMenuLayout".into(), value);
            let _ = muelle_config::update_preferences(&muelle_config::default_path(), patch);
        })
        .ok();
}
